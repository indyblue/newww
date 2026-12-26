//! `Function` and `Function.prototype`.

use super::object::def_accessor;
use crate::context::*;
use crate::function::*;
use crate::object::*;
use crate::shape::*;
use crate::*;
use thin_vec::ThinVec;

pub(crate) fn init(ctx: &mut Context) {
    // Function.prototype is itself a function, and the prototype of every other one.
    let f = NativeFunc {
        f: NativeKind::Fn(|_, _, _| Ok(Value::Undefined)),
        data: Box::new([]),
        realm: ctx.realm.clone(),
        name: JsStr::empty(),
        length: 0,
    };
    let proto = Object::with_layout(
        Kind::Native(Box::new(f)),
        Some(ctx.intr(I::ObjectP)),
        ctx.realm.fn_shapes[0].clone(),
        ThinVec::new(),
        ThinVec::new(),
    );
    ctx.realm.set_intr(I::FunctionP, &proto);

    let ctor = ctx.new_ctor("Function", 1, |ctx, args, nt| ctx.dynamic_function(args, nt, false, false));
    ctx.link_class(&ctor, &proto);
    ctx.def(&ctx.global(), "Function", &ctor, HIDDEN);
    ctx.realm.set_intr(I::Function, &ctor);

    ctx.methods(&proto, &[("apply", 2, apply), ("bind", 1, bind), ("call", 1, call), ("toString", 0, to_string)]);
    let has = ctx.method(&proto, Sym::HasInstance, 1, has_instance);
    ctx.def(&proto, Sym::HasInstance, &has, 0);

    let thrower = ctx.new_function("", 0, |ctx, this, args| {
        // Sloppy functions answer null instead, as in browsers.
        if let (Value::Object(f), []) = (this, args)
            && let Kind::Function(c) = f.kind()
            && !c.code.strict
            && c.code.is_constructor()
        {
            return Ok(caller(ctx, f).map_or(Value::Null, Value::Object));
        }
        Err(ctx.type_error(
            "'caller', 'callee', and 'arguments' properties may not be accessed on strict mode functions or the arguments objects for calls to them",
        ))
    });
    ctx.def(&thrower, K::length, 0, 0);
    ctx.def(&thrower, K::name, "", 0);
    thrower.set_flag(NOT_EXTENSIBLE);
    ctx.realm.set_intr(I::ThrowTypeError, &thrower);
    for k in [K::caller, K::arguments] {
        def_accessor(ctx, &proto, k, Some(thrower.clone()), Some(thrower.clone()), CONFIG);
    }
}

/// `f.caller`. Its getter is that of `arguments` too, as specified, so look at the access.
fn caller(ctx: &Context, f: &Object) -> Option<Object> {
    let (code, pc) = ctx.active_calls().next()?;
    if code.field_name(pc)? != ctx.atom(K::caller) {
        return None;
    }
    let mut calls = ctx.activations.iter().rev().map(|a| (&a.func, a.code()));
    calls.find(|(g, _)| *g == f)?;
    let (g, code) = calls.find(|(_, code)| !code.is_program)?;
    let hidden = code.strict || code.is_generator || code.is_async;
    (!hidden).then(|| g.clone())
}

fn this_function(ctx: &mut Context, this: &Value, method: &str) -> JsResult<Object> {
    match this {
        Value::Object(o) if o.is_callable() => Ok(o.clone()),
        _ => Err(ctx.type_error(&format!("Function.prototype.{method} was called on a value that is not a function"))),
    }
}

fn apply(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    this_function(ctx, this, "apply")?;
    if args.at(1).is_nullish() {
        return ctx.call(this, args.at(0), &[]);
    }
    let list = ctx.list_from_array_like(args.at(1))?;
    ctx.call(this, args.at(0), &list)
}

fn call(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    this_function(ctx, this, "call")?;
    ctx.call(this, args.at(0), args.get(1..).unwrap_or(&[]))
}

fn bind(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let target = this_function(ctx, this, "bind")?;
    let bound_args = args.get(1..).unwrap_or(&[]);
    let f = ctx.new_bound(&target, args.at(0).clone(), bound_args.to_vec())?;
    let mut len = 0.0;
    if ctx.has_own(&target, K::length)? {
        let n = ctx.get(&target, K::length)?;
        if n.is_number() {
            len = (ctx.to_integer(&n)? - bound_args.len() as f64).max(0.0);
        }
    }
    ctx.def(&f, K::length, len, CONFIG);
    let name = match ctx.get(&target, K::name)? {
        Value::String(s) => s,
        _ => JsStr::empty(),
    };
    ctx.def(&f, K::name, JsStr::from("bound ").concat(&name), CONFIG);
    Ok(f.into())
}

fn to_string(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let f = this_function(ctx, this, "toString")?;
    if let Kind::Function(c) = f.kind() {
        return Ok(c.code.text().into());
    }
    let name = match (f.kind(), f.raw_get(&K::name.to_key(ctx))) {
        (Kind::Native(_), Some(Prop { slot: Slot::Value(Value::String(s)), .. })) => s.to_string(),
        _ => String::new(),
    };
    // Only names that keep the text a valid NativeFunction.
    let bare = name.strip_prefix("get ").or(name.strip_prefix("set ")).unwrap_or(&name);
    let word = |s: &str| {
        !s.starts_with(|c: char| c.is_ascii_digit())
            && s.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
    };
    let ok = word(bare)
        || bare
            .strip_prefix("[Symbol.")
            .and_then(|s| s.strip_suffix(']'))
            .is_some_and(word);
    Ok(format!("function {}() {{ [native code] }}", if ok { &name } else { "" }).into())
}

fn has_instance(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    Ok(match this {
        Value::Object(c) => ctx.ordinary_has_instance(c, args.at(0))?,
        _ => false,
    }
    .into())
}
