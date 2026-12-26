//! The Proxy constructor and Reflect. Proxy internal methods are in `crate::proxy`.

use crate::object::*;
use crate::*;
use std::cell::RefCell;

/// ProxyCreate.
fn create(ctx: &mut Context, target: &Value, handler: &Value) -> JsResult<Object> {
    let (Value::Object(t), Value::Object(h)) = (target, handler) else {
        return Err(ctx.type_error("Cannot create proxy with a non-object as target or handler"));
    };
    let data = ProxyData {
        callable: t.is_callable(),
        constructor: t.is_constructor(),
        pair: RefCell::new(Some((t.clone(), h.clone()))),
    };
    Ok(Object::new(Kind::Proxy(Box::new(data)), None))
}

fn proxy_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    if nt.is_none() {
        return Err(ctx.type_error("Constructor Proxy requires 'new'"));
    }
    Ok(create(ctx, args.at(0), args.at(1))?.into())
}

fn revocable(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let p = create(ctx, args.at(0), args.at(1))?;
    let revoke = ctx.new_data_function("", 0, revoke, vec![p.clone().into()]);
    let r = ctx.new_object();
    ctx.def(&r, K::proxy, p, ALL);
    ctx.def(&r, K::revoke, revoke, ALL);
    Ok(r.into())
}
fn revoke(_: &mut Context, _: &Value, _: &[Value], data: &[Value]) -> JsResult<Value> {
    if let Value::Object(o) = data.at(0)
        && let Kind::Proxy(p) = o.kind()
    {
        let old = p.pair.take();
        drop(old);
    }
    Ok(Value::Undefined)
}

// ---------------------------------------------------------------- Reflect

fn target<'a>(ctx: &mut Context, args: &'a [Value], name: &str) -> JsResult<&'a Object> {
    match args.at(0) {
        Value::Object(o) => Ok(o),
        _ => Err(ctx.type_error(&format!("Reflect.{name} called on non-object"))),
    }
}
fn ctor_arg<'a>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a Object> {
    match v {
        Value::Object(o) if o.is_constructor() => Ok(o),
        _ => Err(ctx.type_error(&format!("{v:?} is not a constructor"))),
    }
}

fn apply(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    super::collections::callable(ctx, args.at(0))?;
    let list = ctx.list_from_array_like(args.at(2))?;
    ctx.call(args.at(0), args.at(1), &list)
}
fn construct(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let f = ctor_arg(ctx, args.at(0))?;
    let nt = if args.len() > 2 { ctor_arg(ctx, args.at(2))? } else { f };
    let list = ctx.list_from_array_like(args.at(1))?;
    ctx.construct(f, &list, Some(nt))
}
fn define_property(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let o = target(ctx, args, "defineProperty")?;
    let key = ctx.to_key(args.at(1))?;
    let d = ctx.to_desc(args.at(2))?;
    Ok(ctx.define_own(o, &key, d)?.into())
}
fn delete_property(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let o = target(ctx, args, "deleteProperty")?;
    let key = ctx.to_key(args.at(1))?;
    Ok(ctx.delete(o, key)?.into())
}
fn get(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let o = target(ctx, args, "get")?;
    let key = ctx.to_key(args.at(1))?;
    ctx.get_with(o, &key, args.get(2))
}
fn get_own_property_descriptor(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let o = target(ctx, args, "getOwnPropertyDescriptor")?;
    let key = ctx.to_key(args.at(1))?;
    let p = ctx.get_own(o, &key)?;
    Ok(p.map(|p| ctx.from_prop(&p)).into())
}
fn get_prototype_of(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let o = target(ctx, args, "getPrototypeOf")?;
    Ok(ctx.get_proto(o)?.map_or(Value::Null, Value::Object))
}
fn has(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let o = target(ctx, args, "has")?;
    let key = ctx.to_key(args.at(1))?;
    Ok(ctx.has_property(o, key)?.into())
}
fn is_extensible(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let o = target(ctx, args, "isExtensible")?;
    Ok(ctx.is_extensible(o)?.into())
}
fn own_keys(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let o = target(ctx, args, "ownKeys")?;
    let keys = ctx.own_keys(o)?.iter().map(PropKey::to_value).collect();
    Ok(ctx.new_array(keys).into())
}
fn prevent_extensions(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let o = target(ctx, args, "preventExtensions")?;
    Ok(ctx.prevent_extensions(o)?.into())
}
fn set(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let o = target(ctx, args, "set")?;
    let key = ctx.to_key(args.at(1))?;
    Ok(ctx.set_with(o, &key, args.at(2).clone(), args.get(3))?.into())
}
fn set_prototype_of(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let o = target(ctx, args, "setPrototypeOf")?;
    let proto = match args.at(1) {
        Value::Object(p) => Some(p.clone()),
        Value::Null => None,
        _ => return Err(ctx.type_error("Object prototype may only be an Object or null")),
    };
    Ok(ctx.set_proto(o, proto)?.into())
}

pub(crate) fn init(ctx: &mut Context) {
    let ctor = ctx.new_ctor("Proxy", 2, proxy_ctor);
    ctx.method(&ctor, "revocable", 2, revocable);
    ctx.def(&ctx.global(), "Proxy", ctor, HIDDEN);

    let r = ctx.new_object();
    ctx.methods(
        &r,
        &[
            ("apply", 3, apply),
            ("construct", 2, construct),
            ("defineProperty", 3, define_property),
            ("deleteProperty", 2, delete_property),
            ("get", 2, get),
            ("getOwnPropertyDescriptor", 2, get_own_property_descriptor),
            ("getPrototypeOf", 1, get_prototype_of),
            ("has", 2, has),
            ("isExtensible", 1, is_extensible),
            ("ownKeys", 1, own_keys),
            ("preventExtensions", 1, prevent_extensions),
            ("set", 3, set),
            ("setPrototypeOf", 2, set_prototype_of),
        ],
    );
    ctx.def(&r, Sym::ToStringTag, "Reflect", CONFIG);
    ctx.def(&ctx.global(), "Reflect", r, HIDDEN);
}
