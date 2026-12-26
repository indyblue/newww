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
    /// Of a class that knows how: a name for [`revive`] and its arguments.
    Made(Str, Vec<Val>),
}

/// Objects with a method under this registered symbol say themselves how they are cloned. It
/// gets whether the object is being transferred, and returns the name of what can rebuild it,
/// followed by primitive values, bytes and ports.
const CLONE: &str = "newww.clone";
/// Finds the functions that rebuild objects of embedders by name.
pub struct Revivers(pub fn(&mut Context, &str) -> JsResult<Value>);

fn method(ctx: &mut Context, o: &Object) -> JsResult<Option<Value>> {
    let key = PropKey::from(ctx.symbol_for(CLONE.into()));
    let f = ctx.get(o, key)?;
    Ok(f.is_callable().then_some(f))
}
fn revive(ctx: &mut Context, name: &str, args: &[Value]) -> JsResult<Object> {
    let f = match (name, ctx.data::<Revivers>()) {
        ("blob", _) => crate::builtin::require_member(ctx, "internal/blob", "revive")?,
        (_, Some(r)) => r.0(ctx, name)?,
        _ => Value::Undefined,
    };
    if !f.is_callable() {
        return Err(clone_error(ctx, &format!("#<{name}>")));
    }
    object(ctx, |ctx| ctx.call(&f, &Value::Undefined, args))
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
/// Registered symbols of what `markAsUncloneable` and `markAsUntransferable` leave on an object.
pub const UNCLONEABLE: &str = "newww.uncloneable";
pub const UNTRANSFERABLE: &str = "newww.untransferable";
pub fn is_marked(ctx: &mut Context, o: &Object, mark: &str) -> JsResult<bool> {
    let key = PropKey::from(ctx.symbol_for(mark.into()));
    ctx.has_own(o, key)
}

impl Writer {
    fn val(&mut self, ctx: &mut Context, v: &Value) -> JsResult<Val> {
        ctx.poll()?;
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
        if !matches!(o.kind(), Kind::ArrayBuffer(_) | Kind::TypedArray(_) | Kind::Proxy(_)) && is_marked(ctx, o, UNCLONEABLE)? {
            return Err(clone_error(ctx, "#<Object>"));
        }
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
                "MessagePort" => {
                    let text = if ports::is_port(o) {
                        "Object that needs transfer was found in message but not listed in transferList"
                    } else {
                        "Cannot clone object of unsupported type."
                    };
                    return Err(dom_exception(ctx, "DataCloneError", text));
                }
                name => match self.made(ctx, o, false)? {
                    Some(made) => made,
                    None => return Err(clone_error(ctx, &format!("[object {name}]"))),
                },
            },
            Kind::Function(_) | Kind::Native(_) | Kind::Bound(_) => {
                let s = ctx.to_string(&o.into())?.to_string();
                return Err(clone_error(ctx, &s));
            }
            Kind::Proxy(_) => return Err(clone_error(ctx, "#<Object>")),
            Kind::Promise(_) | Kind::Generator(_) | Kind::Namespace(_) | Kind::Symbol(_) => {
                return Err(clone_error(ctx, &format!("#<{}>", o.class_name())));
            }
            _ => match self.made(ctx, o, false)? {
                Some(made) => made,
                None => Obj::Plain(self.props(ctx, o)?),
            },
        })
    }
    /// What the object's own method says.
    fn made(&mut self, ctx: &mut Context, o: &Object, transfer: bool) -> JsResult<Option<Obj>> {
        let Some(f) = method(ctx, o)? else { return Ok(None) };
        let list = ctx.call(&f, &o.into(), &[transfer.into()])?;
        let mut list = ctx.iterate_to_vec(&list)?.into_iter();
        let Some(Value::String(name)) = list.next() else { return Err(clone_error(ctx, "An object")) };
        let mut args = Vec::new();
        for v in list {
            args.push(match v.as_object().filter(|o| ports::is_port(o)).and_then(ports::take) {
                Some(port) => {
                    self.objects.push(Obj::Port(port));
                    Val::Obj(self.objects.len() - 1)
                }
                None => self.val(ctx, &v)?,
            });
        }
        Ok(Some(Obj::Made(units(&name), args)))
    }
    /// Clones what has been found so far.
    fn finish(&mut self, ctx: &mut Context, keep: &mut Vec<Object>) -> JsResult<()> {
        while let Some((i, o)) = self.work.pop() {
            self.objects[i] = self.fill(ctx, &o)?;
            keep.push(o);
        }
        Ok(())
    }
}

/// Clones `v`. Objects in `transfer` (ArrayBuffers and MessagePorts) move instead and become
/// unusable here.
pub fn serialize(ctx: &mut Context, v: &Value, transfer: &[Value]) -> JsResult<Message> {
    let mut w = Writer { seen: HashMap::new(), objects: Vec::new(), work: Vec::new() };
    // Transferred objects get the first indexes, and move once everything else succeeded.
    for t in transfer {
        let ok = match t.as_object() {
            Some(o) => match o.kind() {
                Kind::ArrayBuffer(b) => !b.shared && !b.detached.get(),
                _ => ports::is_port(o) || method(ctx, o)?.is_some(),
            }
            .then_some(o),
            None => None,
        };
        let Some(o) = ok else {
            if t.as_object().is_some_and(|o| o.class_name() == "MessagePort") {
                return Err(dom_exception(ctx, "DataCloneError", "MessagePort in transfer list is already detached"));
            }
            return Err(clone_error(ctx, "Value in transfer list"));
        };
        if is_marked(ctx, o, UNTRANSFERABLE)? {
            return Err(clone_error(ctx, "An untransferable object"));
        }
        if w.seen.contains_key(&o.addr()) {
            return Err(dom_exception(ctx, "DataCloneError", &format!("Transfer list contains duplicate {}", o.class_name())));
        }
        w.obj(o);
    }
    w.work.clear();
    let root = w.val(ctx, v)?;
    let mut keep = Vec::new();
    w.finish(ctx, &mut keep)?;
    for (i, t) in transfer.iter().enumerate() {
        let Some(o) = t.as_object() else { continue };
        w.objects[i] = match ports::take(o) {
            Some(p) => Obj::Port(p),
            None if matches!(o.kind(), Kind::ArrayBuffer(_)) => Obj::Buffer(ctx.detach_buffer(t)?),
            None => w.made(ctx, o, true)?.unwrap_or(Obj::Pending),
        };
    }
    w.finish(ctx, &mut keep)?;
    Ok(Message { root, objects: w.objects })
}

impl Message {
    /// Whether this carries the port that `core` sends to, so that nobody could ever get it.
    pub fn carries_target(&self, core: &PortCore) -> bool {
        self.objects.iter().any(|o| matches!(o, Obj::Port(p) if p.is_peer(core)))
    }
    /// Rebuilds the value in a context, which may be on another thread. Also returns the
    /// transferred ports, for `MessageEvent.ports`.
    pub fn deserialize(self, ctx: &mut Context) -> JsResult<(Value, Vec<Value>)> {
        let mut made: Vec<Object> = Vec::with_capacity(self.objects.len());
        let mut ports = Vec::new();
        // Ports that are part of something else.
        let inner = |o: &Obj| match o {
            Obj::Made(_, args) => args.iter().filter_map(|v| if let Val::Obj(i) = v { Some(*i) } else { None }).collect(),
            _ => vec![],
        };
        let hidden: Vec<usize> = self.objects.iter().flat_map(inner).collect();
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
                    if !hidden.contains(&made.len()) {
                        ports.push((&o).into());
                    }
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
        for i in 0..made.len() {
            if let Obj::Made(name, args) = &rest[i] {
                let args: Vec<Value> = args.iter().map(|v| if let Val::Obj(i) = v { (&made[*i]).into() } else { plain(v) }).collect();
                made[i] = revive(ctx, &String::from_utf16_lossy(name), &args)?;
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

impl Message {
    /// For files. `None` if there is something in it that only exists while the program runs.
    pub fn to_bytes(&self) -> Option<Vec<u8>> {
        let mut out = Out(vec![1]);
        out.val(&self.root);
        out.number(self.objects.len());
        for o in &self.objects {
            out.obj(o)?;
        }
        Some(out.0)
    }
    pub fn from_bytes(bytes: &[u8]) -> Option<Message> {
        let mut b = In(bytes);
        if b.byte()? != 1 {
            return None;
        }
        let root = b.val()?;
        let n = b.number()?;
        let objects = (0..n).map(|_| b.obj()).collect::<Option<Vec<_>>>()?;
        let known = |v: &Val| !matches!(v, Val::Obj(i) if *i >= n);
        let sound = |o: &Obj| match o {
            Obj::Plain(p) | Obj::Array(_, p) => p.iter().all(|(_, v)| known(v)),
            Obj::Map(l) => l.iter().all(|(k, v)| known(k) && known(v)),
            Obj::Set(l) | Obj::Made(_, l) => l.iter().all(known),
            Obj::Error { cause: Some(c), .. } => known(c),
            Obj::View { ty, data_view, buffer, offset, length } => match objects.get(*buffer) {
                Some(Obj::Buffer(b)) => {
                    let size = if *data_view { 1 } else { ty.size() };
                    offset % size == 0 && length.unwrap_or(0).checked_mul(size).and_then(|n| n.checked_add(*offset)).is_some_and(|end| end <= b.len())
                }
                _ => false,
            },
            _ => true,
        };
        (known(&root) && objects.iter().all(sound)).then_some(())?;
        Some(Message { root, objects })
    }
}
struct Out(Vec<u8>);
impl Out {
    /// Seven bits at a time.
    fn number(&mut self, mut n: usize) {
        while n > 127 {
            self.0.push(n as u8 | 128);
            n >>= 7;
        }
        self.0.push(n as u8);
    }
    fn bytes(&mut self, b: &[u8]) {
        self.number(b.len());
        self.0.extend_from_slice(b);
    }
    fn str(&mut self, s: &Str) {
        // Half of the size if it is Latin-1.
        let wide = s.iter().any(|&c| c > 255);
        self.number(s.len() << 1 | wide as usize);
        if wide {
            self.0.extend(s.iter().flat_map(|c| c.to_le_bytes()));
        } else {
            self.0.extend(s.iter().map(|&c| c as u8));
        }
    }
    fn some(&mut self, s: &Option<Str>) {
        self.0.push(s.is_some() as u8);
        if let Some(s) = s {
            self.str(s);
        }
    }
    fn val(&mut self, v: &Val) {
        match v {
            Val::Undefined => self.0.push(0),
            Val::Null => self.0.push(1),
            Val::Bool(b) => self.0.push(2 + *b as u8),
            Val::Num(n) if *n >= 0.0 && *n < 1e9 && n.fract() == 0.0 && n.is_sign_positive() => {
                self.0.push(4);
                self.number(*n as usize);
            }
            Val::Num(n) => {
                self.0.push(5);
                self.0.extend(n.to_le_bytes());
            }
            Val::Str(s) => {
                self.0.push(6);
                self.str(s);
            }
            Val::BigInt(s) => {
                self.0.push(7);
                self.bytes(s.as_bytes());
            }
            Val::Obj(i) => {
                self.0.push(8);
                self.number(*i);
            }
        }
    }
    fn vals(&mut self, l: &[Val]) {
        self.number(l.len());
        l.iter().for_each(|v| self.val(v));
    }
    fn props(&mut self, l: &[(Str, Val)]) {
        self.number(l.len());
        for (k, v) in l {
            self.str(k);
            self.val(v);
        }
    }
    fn obj(&mut self, o: &Obj) -> Option<()> {
        match o {
            Obj::Plain(p) => {
                self.0.push(0);
                self.props(p);
            }
            Obj::Array(len, p) => {
                self.0.push(1);
                self.number(*len as usize);
                self.props(p);
            }
            Obj::Date(t) => {
                self.0.push(2);
                self.0.extend(t.to_le_bytes());
            }
            Obj::RegExp(s, f) => {
                self.0.push(3);
                self.str(s);
                self.str(f);
            }
            Obj::Boxed(v) => {
                self.0.push(4);
                self.val(v);
            }
            Obj::Map(l) => {
                self.0.push(5);
                self.number(l.len());
                for (k, v) in l {
                    self.val(k);
                    self.val(v);
                }
            }
            Obj::Set(l) => {
                self.0.push(6);
                self.vals(l);
            }
            Obj::Buffer(b) => {
                self.0.push(7);
                self.bytes(b);
            }
            Obj::View { ty, data_view, buffer, offset, length } => {
                self.0.push(8);
                self.0.push(ElemType::ALL.iter().position(|t| t == ty)? as u8 | (*data_view as u8) << 7);
                self.number(*buffer);
                self.number(*offset);
                self.number(length.map_or(0, |n| n + 1));
            }
            Obj::Error { name, message, stack, cause } => {
                self.0.push(9);
                self.str(name);
                self.some(message);
                self.some(stack);
                self.vals(cause.as_slice());
            }
            Obj::Made(name, args) => {
                self.0.push(10);
                self.str(name);
                self.vals(args);
            }
            Obj::Pending | Obj::Shared(_) | Obj::Port(_) => return None,
        }
        Some(())
    }
}
struct In<'a>(&'a [u8]);
impl<'a> In<'a> {
    fn byte(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(a)
    }
    fn number(&mut self) -> Option<usize> {
        let mut n = 0;
        for shift in (0..63).step_by(7) {
            let b = self.byte()?;
            n |= ((b & 127) as usize) << shift;
            if b < 128 {
                return Some(n);
            }
        }
        None
    }
    fn float(&mut self) -> Option<f64> {
        Some(f64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.number()?;
        self.take(n)
    }
    fn str(&mut self) -> Option<Str> {
        let n = self.number()?;
        Some(if n & 1 == 1 {
            self.take((n >> 1).checked_mul(2)?)?.as_chunks().0.iter().copied().map(u16::from_le_bytes).collect()
        } else {
            self.take(n >> 1)?.iter().map(|&b| b as u16).collect()
        })
    }
    fn some(&mut self) -> Option<Option<Str>> {
        Some(if self.byte()? == 1 { Some(self.str()?) } else { None })
    }
    fn val(&mut self) -> Option<Val> {
        Some(match self.byte()? {
            0 => Val::Undefined,
            1 => Val::Null,
            b @ (2 | 3) => Val::Bool(b == 3),
            4 => Val::Num(self.number()? as f64),
            5 => Val::Num(self.float()?),
            6 => Val::Str(self.str()?),
            7 => Val::BigInt(String::from_utf8(self.bytes()?.to_vec()).ok()?),
            8 => Val::Obj(self.number()?),
            _ => return None,
        })
    }
    fn vals(&mut self) -> Option<Vec<Val>> {
        (0..self.number()?).map(|_| self.val()).collect()
    }
    fn props(&mut self) -> Option<Vec<(Str, Val)>> {
        (0..self.number()?).map(|_| Some((self.str()?, self.val()?))).collect()
    }
    fn obj(&mut self) -> Option<Obj> {
        Some(match self.byte()? {
            0 => Obj::Plain(self.props()?),
            1 => Obj::Array(self.number()? as u32, self.props()?),
            2 => Obj::Date(self.float()?),
            3 => Obj::RegExp(self.str()?, self.str()?),
            4 => Obj::Boxed(self.val()?),
            5 => Obj::Map((0..self.number()?).map(|_| Some((self.val()?, self.val()?))).collect::<Option<_>>()?),
            6 => Obj::Set(self.vals()?),
            7 => Obj::Buffer(self.bytes()?.to_vec()),
            8 => {
                let ty = self.byte()?;
                let (buffer, offset, length) = (self.number()?, self.number()?, self.number()?);
                Obj::View { ty: *ElemType::ALL.get((ty & 127) as usize)?, data_view: ty > 127, buffer, offset, length: length.checked_sub(1) }
            }
            9 => Obj::Error { name: self.str()?, message: self.some()?, stack: self.some()?, cause: self.vals()?.pop() },
            10 => Obj::Made(self.str()?, self.vals()?),
            _ => return None,
        })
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
