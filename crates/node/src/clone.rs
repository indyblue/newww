//! Structured clone: JS values to and from a form that can move between threads. Used by
//! `structuredClone`, `MessagePort`, workers and window IPC.

use crate::ports::{self, PortCore};
use crate::util::dom_exception;
use nw_js::typed::{BufferData, ElemType, SharedMem, ViewData};
use nw_js::{ALL, Context, HIDDEN, I, JsResult, JsStr, K, Kind, Object, PropKey, Value};
use std::collections::HashMap;
use std::sync::Arc;

type Str = Box<[u16]>;
fn units(s: &JsStr) -> Str {
    s.units().into()
}

enum Val {
    Undefined,
    Null,
    Bool(bool),
    Num(f64),
    Str(Str),
    BigInt(String),
    Obj(usize),
}

enum Obj {
    Pending,
    Plain(Vec<(Str, Val)>),
    Array(u32, Vec<(Str, Val)>),
    Date(f64),
    RegExp(Str, Str),
    /// `Object(primitive)`
    Boxed(Val),
    Map(Vec<(Val, Val)>),
    Set(Vec<Val>),
    Buffer(Vec<u8>),
    Shared(Arc<SharedMem>),
    View { ty: ElemType, data_view: bool, buffer: usize, offset: usize, length: Option<usize> },
    Error { name: Str, message: Option<Str>, stack: Option<Str>, cause: Option<Val> },
    Port(PortCore),
}

/// A cloned value, independent of any context.
pub struct Message {
    root: Val,
    objects: Vec<Obj>,
}

struct Writer {
    seen: HashMap<usize, usize>,
    objects: Vec<Obj>,
    /// Keeps the originals alive, so that addresses stay unique.
    work: Vec<(usize, Object)>,
}

fn clone_error(ctx: &mut Context, what: &str) -> Value {
    dom_exception(ctx, "DataCloneError", &format!("{what} could not be cloned."))
}

impl Writer {
    fn val(&mut self, ctx: &mut Context, v: &Value) -> JsResult<Val> {
        Ok(match v {
            Value::Undefined | Value::Uninit => Val::Undefined,
            Value::Null => Val::Null,
            Value::Bool(b) => Val::Bool(b.get()),
            Value::Int(i) => Val::Num(*i as f64),
            Value::Float(f) => Val::Num(f.get()),
            Value::String(s) => Val::Str(units(s)),
            Value::BigInt(b) => Val::BigInt(b.to_string()),
            Value::Symbol(s) => return Err(clone_error(ctx, &format!("{s:?}"))),
            Value::Object(o) => Val::Obj(self.obj(o)),
        })
    }
    fn obj(&mut self, o: &Object) -> usize {
        *self.seen.entry(o.addr()).or_insert_with(|| {
            self.objects.push(Obj::Pending);
            self.work.push((self.objects.len() - 1, o.clone()));
            self.objects.len() - 1
        })
    }
    fn props(&mut self, ctx: &mut Context, o: &Object) -> JsResult<Vec<(Str, Val)>> {
        let mut out = Vec::new();
        for k in ctx.enumerable_keys(o)? {
            let v = ctx.get(o, &k)?;
            out.push((units(&k.to_js_str()), self.val(ctx, &v)?));
        }
        Ok(out)
    }
    fn fill(&mut self, ctx: &mut Context, o: &Object) -> JsResult<Obj> {
        Ok(match o.kind() {
            Kind::Array(_) => Obj::Array(o.array_len().unwrap_or(0), self.props(ctx, o)?),
            Kind::Date(t) => Obj::Date(t.get()),
            Kind::RegExp(r) => Obj::RegExp(units(&r.source.borrow()), units(&r.flags.borrow())),
            Kind::Boolean(b) => Obj::Boxed(Val::Bool(*b)),
            Kind::Number(n) => Obj::Boxed(Val::Num(*n)),
            Kind::String(s) => Obj::Boxed(Val::Str(units(s))),
            Kind::BigInt(b) => Obj::Boxed(Val::BigInt(b.to_string())),
            Kind::ArrayBuffer(b) => match b.shared_mem() {
                Some(m) => Obj::Shared(m.clone()),
                None if b.detached.get() => return Err(clone_error(ctx, "A detached ArrayBuffer")),
                None => Obj::Buffer(b.with(|b| b.to_vec())),
            },
            Kind::TypedArray(v) | Kind::DataView(v) => Obj::View {
                ty: v.ty,
                data_view: matches!(o.kind(), Kind::DataView(_)),
                buffer: self.obj(&v.buffer),
                offset: v.offset,
                length: v.length,
            },
            Kind::Error => {
                let name = ctx.get(o, K::name)?;
                let name = ctx.to_string(&name)?;
                let text = |ctx: &mut Context, k: K| -> JsResult<Option<Str>> {
                    Ok(match ctx.get(o, k)? {
                        Value::Undefined => None,
                        v => Some(units(&ctx.to_string(&v)?)),
                    })
                };
                let (message, stack) = (text(ctx, K::message)?, text(ctx, K::stack)?);
                let cause = match ctx.has_own(o, K::cause)? {
                    true => {
                        let c = ctx.get(o, K::cause)?;
                        Some(self.val(ctx, &c)?)
                    }
                    false => None,
                };
                Obj::Error { name: units(&name), message, stack, cause }
            }
            Kind::Host(h) => match h.class_name() {
                "Map" => {
                    let mut out = Vec::new();
                    for e in ctx.iterate_to_vec(&o.into())? {
                        let (k, v) = (ctx.get_v(&e, 0u32)?, ctx.get_v(&e, 1u32)?);
                        out.push((self.val(ctx, &k)?, self.val(ctx, &v)?));
                    }
                    Obj::Map(out)
                }
                "Set" => {
                    let mut out = Vec::new();
                    for v in ctx.iterate_to_vec(&o.into())? {
                        out.push(self.val(ctx, &v)?);
                    }
                    Obj::Set(out)
                }
                name => return Err(clone_error(ctx, &format!("[object {name}]"))),
            },
            Kind::Function(_) | Kind::Native(_) | Kind::Bound(_) => {
                let s = ctx.to_string(&o.into())?.to_string();
                return Err(clone_error(ctx, &s));
            }
            Kind::Proxy(_) => return Err(clone_error(ctx, "#<Object>")),
            Kind::Promise(_) | Kind::Generator(_) | Kind::Namespace(_) | Kind::Symbol(_) => {
                return Err(clone_error(ctx, &format!("#<{}>", o.class_name())));
            }
            _ => Obj::Plain(self.props(ctx, o)?),
        })
    }
}

/// Clones `v`. Objects in `transfer` (ArrayBuffers and MessagePorts) move instead and become
/// unusable here.
pub fn serialize(ctx: &mut Context, v: &Value, transfer: &[Value]) -> JsResult<Message> {
    let mut w = Writer { seen: HashMap::new(), objects: Vec::new(), work: Vec::new() };
    // Transferred objects get the first indexes, and move once everything else succeeded.
    for t in transfer {
        let ok = t.as_object().filter(|o| match o.kind() {
            Kind::ArrayBuffer(b) => !b.shared && !b.detached.get(),
            _ => ports::is_port(o),
        });
        let Some(o) = ok else {
            return Err(clone_error(ctx, "Value in transfer list"));
        };
        if w.seen.contains_key(&o.addr()) {
            return Err(clone_error(ctx, "Duplicate value in transfer list"));
        }
        w.obj(o);
    }
    w.work.clear();
    let root = w.val(ctx, v)?;
    let mut keep = Vec::new();
    while let Some((i, o)) = w.work.pop() {
        w.objects[i] = w.fill(ctx, &o)?;
        keep.push(o);
    }
    for (i, t) in transfer.iter().enumerate() {
        w.objects[i] = match t.as_object().and_then(ports::take) {
            Some(p) => Obj::Port(p),
            None => Obj::Buffer(ctx.detach_buffer(t)?),
        };
    }
    Ok(Message { root, objects: w.objects })
}

impl Message {
    /// Rebuilds the value in a context, which may be on another thread. Also returns the
    /// transferred ports, for `MessageEvent.ports`.
    pub fn deserialize(self, ctx: &mut Context) -> JsResult<(Value, Vec<Value>)> {
        let mut made: Vec<Object> = Vec::with_capacity(self.objects.len());
        let mut ports = Vec::new();
        let mut rest = Vec::with_capacity(self.objects.len());
        // First every object, so that references can point anywhere; then the contents.
        for o in self.objects {
            let (obj, left) = match o {
                Obj::Array(len, props) => {
                    let a = ctx.new_array(Vec::new());
                    ctx.put(&a, K::length, len)?;
                    (a, Obj::Array(len, props))
                }
                Obj::Date(t) => (Object::new(Kind::Date(t.into()), Some(ctx.intr(I::DateP))), Obj::Pending),
                Obj::RegExp(s, f) => {
                    let c = ctx.intr(I::RegExp);
                    let args = [JsStr::from_utf16(&s).into(), JsStr::from_utf16(&f).into()];
                    (object(ctx, |ctx| ctx.construct(&c, &args, None))?, Obj::Pending)
                }
                Obj::Boxed(v) => {
                    let v = plain(&v);
                    (ctx.to_object(&v)?, Obj::Pending)
                }
                Obj::Map(l) => (construct(ctx, I::Map)?, Obj::Map(l)),
                Obj::Set(l) => (construct(ctx, I::Set)?, Obj::Set(l)),
                Obj::Buffer(b) => (ctx.new_array_buffer(b), Obj::Pending),
                Obj::Shared(m) => {
                    let p = ctx.intr(I::SharedArrayBufferP);
                    (Object::new(Kind::ArrayBuffer(Box::new(BufferData::new_shared(m))), Some(p)), Obj::Pending)
                }
                Obj::Error { name, message, stack, cause } => {
                    let e = ctx.new_error(error_proto(&JsStr::from_utf16(&name)), "");
                    ctx.delete(&e, K::message)?;
                    if let Some(m) = message {
                        ctx.def(&e, K::message, JsStr::from_utf16(&m), HIDDEN);
                    }
                    if let Some(s) = stack {
                        ctx.def(&e, K::stack, JsStr::from_utf16(&s), HIDDEN);
                    }
                    let left = Obj::Error { name, message: None, stack: None, cause };
                    (e, left)
                }
                Obj::Port(p) => {
                    let o = ports::wrap(ctx, p);
                    ports.push((&o).into());
                    (o, Obj::Pending)
                }
                // Views need their buffer; fixed up below.
                o => (ctx.new_object(), o),
            };
            made.push(obj);
            rest.push(left);
        }
        for i in 0..made.len() {
            if let Obj::View { ty, data_view, buffer, offset, length } = rest[i] {
                let view = Box::new(ViewData { buffer: made[buffer].clone(), ty, offset, length });
                made[i] = if data_view {
                    Object::new(Kind::DataView(view), Some(ctx.intr(I::DataViewP)))
                } else {
                    // Prototypes and constructors are looked up by name: rare enough.
                    let g = ctx.global();
                    let c = object(ctx, |ctx| ctx.get(&g, ty.name()))?;
                    let p = object(ctx, |ctx| ctx.get(&c, K::prototype))?;
                    Object::new(Kind::TypedArray(view), Some(p))
                };
            }
        }
        let get = |v: &Val| match v {
            Val::Obj(i) => Value::Object(made[*i].clone()),
            v => plain(v),
        };
        for (o, left) in made.iter().zip(rest) {
            match left {
                Obj::Plain(props) | Obj::Array(_, props) => {
                    for (k, v) in props {
                        ctx.def(o, PropKey::from_js(&JsStr::from_utf16(&k)), get(&v), ALL);
                    }
                }
                Obj::Map(l) => {
                    for (k, v) in l {
                        ctx.invoke(&o.into(), K::set, &[get(&k), get(&v)])?;
                    }
                }
                Obj::Set(l) => {
                    for v in l {
                        ctx.invoke(&o.into(), K::add, &[get(&v)])?;
                    }
                }
                Obj::Error { cause: Some(c), .. } => ctx.def(o, K::cause, get(&c), HIDDEN),
                _ => {}
            }
        }
        Ok((get(&self.root), ports))
    }
}

fn object(ctx: &mut Context, f: impl FnOnce(&mut Context) -> JsResult<Value>) -> JsResult<Object> {
    match f(ctx)? {
        Value::Object(o) => Ok(o),
        _ => Err(ctx.type_error("not an object")),
    }
}
fn construct(ctx: &mut Context, i: I) -> JsResult<Object> {
    let c = ctx.intr(i);
    object(ctx, |ctx| ctx.construct(&c, &[], None))
}
fn plain(v: &Val) -> Value {
    match v {
        Val::Undefined | Val::Obj(_) => Value::Undefined,
        Val::Null => Value::Null,
        Val::Bool(b) => Value::bool(*b),
        Val::Num(n) => Value::num(*n),
        Val::Str(s) => JsStr::from_utf16(s).into(),
        Val::BigInt(s) => nw_js::convert::string_to_bigint(&JsStr::from(s.as_str())).map_or(Value::Undefined, Value::bigint),
    }
}
fn error_proto(name: &JsStr) -> I {
    match name.to_string().as_str() {
        "TypeError" => I::TypeErrorP,
        "RangeError" => I::RangeErrorP,
        "SyntaxError" => I::SyntaxErrorP,
        "ReferenceError" => I::ReferenceErrorP,
        "EvalError" => I::EvalErrorP,
        "URIError" => I::UriErrorP,
        _ => I::ErrorP,
    }
}
