//! Small helpers for defining classes and converting arguments.

use crate::shared::Shared;
use nw_dom::NodeId;
use nw_js::function::{NativeCtor, NativeDataFn, NativeFn};
use nw_js::{Args, CONFIGURABLE, Context, Desc, ENUMERABLE, HIDDEN, JsResult, JsStr, K, Object, PropKey, ToKey, Value, WRITABLE};
use std::rc::Rc;

pub type R = JsResult<Value>;
pub const U: Value = Value::Undefined;
const ACCESSOR: u8 = ENUMERABLE | CONFIGURABLE;

pub type Methods<'a> = &'a [(&'a str, u32, NativeFn)];
pub type Getters<'a> = &'a [(&'a str, NativeFn)];
pub type Accessors<'a> = &'a [(&'a str, NativeFn, NativeFn)];

/// Class members are enumerable in Web IDL, unlike in ECMAScript.
pub fn methods(ctx: &Context, o: &Object, list: Methods) {
    for (name, len, f) in list {
        ctx.def(o, *name, ctx.new_function(name, *len, *f), WRITABLE | ACCESSOR);
    }
}
pub fn getters(ctx: &Context, o: &Object, list: Getters) {
    for (name, get) in list {
        ctx.accessor(o, *name, Some(*get), None, ACCESSOR);
    }
}
pub fn accessors(ctx: &Context, o: &Object, list: Accessors) {
    for (name, get, set) in list {
        ctx.accessor(o, *name, Some(*get), Some(*set), ACCESSOR);
    }
}
/// Accessor whose functions share `data`.
pub fn data_accessor(ctx: &mut Context, o: &Object, name: &str, get: NativeDataFn, set: Option<NativeDataFn>, data: Vec<Value>) {
    let set = set.map(|f| ctx.new_data_function(&format!("set {name}"), 1, f, data.clone()));
    let get = ctx.new_data_function(&format!("get {name}"), 0, get, data);
    let _ = ctx.define_own(o, &PropKey::from(name), Desc::accessor(Some(get), set, ACCESSOR));
}
pub fn constants(ctx: &Context, ctor: &Object, proto: &Object, list: &[(&str, u32)]) {
    for (name, v) in list {
        ctx.def(ctor, *name, *v, ENUMERABLE);
        ctx.def(proto, *name, *v, ENUMERABLE);
    }
}
pub fn tag(ctx: &Context, proto: &Object, name: &str) {
    ctx.def(proto, nw_js::Sym::ToStringTag, name, CONFIGURABLE);
}
/// Makes `ctor` inherit from `parent`, and both visible as a class.
pub fn class(ctx: &mut Context, name: &str, parent: Option<(&Object, &Object)>, len: u32, f: NativeCtor) -> (Object, Object) {
    let base = parent.map_or_else(|| ctx.intr(nw_js::I::ObjectP), |p| p.1.clone());
    let proto = ctx.new_object_with_proto(Some(base));
    let ctor = ctx.new_ctor(name, len, f);
    if let Some((pc, _)) = parent {
        let _ = ctx.set_proto(&ctor, Some(pc.clone()));
    }
    ctx.link_class(&ctor, &proto);
    tag(ctx, &proto, name);
    ctx.def(&ctx.global(), name, &ctor, HIDDEN);
    (ctor, proto)
}
pub fn illegal(ctx: &mut Context, _: &[Value], _: Option<&Object>) -> R {
    Err(ctx.type_error("Illegal constructor"))
}
/// Prototype for `new C()`, honouring subclasses. Errors when called without `new`.
pub fn ctor_proto(ctx: &mut Context, new_target: Option<&Object>) -> JsResult<Object> {
    let Some(nt) = new_target else {
        return Err(ctx.type_error("Class constructor cannot be invoked without 'new'"));
    };
    match ctx.get(nt, K::prototype)? {
        Value::Object(p) => Ok(p),
        _ => Ok(ctx.intr(nw_js::I::ObjectP)),
    }
}

/// The window state of this context. Panics if the context has no window.
pub fn shared(ctx: &Context) -> Rc<Shared> {
    ctx.data::<Shared>().expect("no window in this context")
}

pub fn string(ctx: &mut Context, v: &Value) -> JsResult<String> {
    Ok(match v {
        Value::String(s) => s.to_string(),
        v => ctx.to_string(v)?.to_string(),
    })
}
/// `[LegacyNullToEmptyString]`
pub fn string_or_empty(ctx: &mut Context, v: &Value) -> JsResult<String> {
    if v.is_null() { Ok(String::new()) } else { string(ctx, v) }
}
pub fn str_arg(ctx: &mut Context, args: &[Value], i: usize) -> JsResult<String> {
    need(ctx, args, i + 1)?;
    string(ctx, args.at(i))
}
pub fn need(ctx: &mut Context, args: &[Value], n: usize) -> JsResult<()> {
    if args.len() < n {
        return Err(ctx.type_error(&format!("{n} argument{} required, but only {} present", if n == 1 { "" } else { "s" }, args.len())));
    }
    Ok(())
}
pub fn num(ctx: &mut Context, v: &Value) -> JsResult<f64> {
    let n = ctx.to_number(v)?;
    Ok(if n.is_finite() { n } else { 0.0 })
}
pub fn u32_arg(ctx: &mut Context, args: &[Value], i: usize) -> JsResult<u32> {
    let n = num(ctx, args.at(i))?;
    Ok(nw_js::convert::f64_to_i32(n) as u32)
}
/// Member of an options dictionary; undefined when `o` is not an object.
pub fn opt(ctx: &mut Context, o: &Value, key: impl ToKey) -> R {
    match o {
        Value::Object(o) => ctx.get(o, key),
        _ => Ok(U),
    }
}
pub fn opt_bool(ctx: &mut Context, o: &Value, key: &str) -> JsResult<bool> {
    Ok(opt(ctx, o, key)?.truthy())
}

/// Converts UTF-16 offsets into byte ranges of a UTF-8 string, clamping to the end. An offset
/// inside a surrogate pair moves to the start of the character.
pub fn byte_at(s: &str, utf16: usize) -> usize {
    if s.is_ascii() {
        return utf16.min(s.len());
    }
    let mut n = 0;
    for (i, c) in s.char_indices() {
        if n + c.len_utf16() > utf16 {
            return i;
        }
        n += c.len_utf16();
    }
    s.len()
}
pub fn utf16_len(s: &str) -> usize {
    if s.is_ascii() { s.len() } else { s.encode_utf16().count() }
}

pub fn node_value(s: &Rc<Shared>, id: Option<NodeId>) -> Value {
    id.map_or(Value::Null, |id| s.wrap(id).into())
}
pub fn js_str(s: &str) -> Value {
    Value::String(JsStr::from(s))
}
/// `EventTarget`, as a parent for [`class`].
pub fn event_target(ctx: &mut Context) -> (Object, Object) {
    let proto = nw_node::events::event_target_proto(ctx);
    let ctor = ctx.get(&proto, K::constructor).ok().and_then(|c| c.as_object().cloned());
    (ctor.unwrap_or_else(|| proto.clone()), proto)
}
