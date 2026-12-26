//! `Object` and `Object.prototype`.

use crate::context::*;
use crate::object::*;
use crate::shape::*;
use crate::*;
use std::collections::HashMap;
use std::rc::Rc;
use thin_vec::thin_vec;

pub(crate) fn init(ctx: &mut Context) {
    let proto = ctx.intr(I::ObjectP);
    let ctor = ctx.new_ctor("Object", 1, object_ctor);
    ctx.link_class(&ctor, &proto);
    ctx.def(&ctx.global(), "Object", &ctor, HIDDEN);
    ctx.realm.set_intr(I::Object, &ctor);

    ctx.methods(
        &ctor,
        &[
            ("assign", 2, assign),
            ("create", 2, create),
            ("defineProperties", 2, define_properties_fn),
            ("defineProperty", 3, define_property),
            ("entries", 1, |ctx, _, a| list_props(ctx, a.at(0), Want::Entries)),
            ("freeze", 1, |ctx, _, a| set_integrity(ctx, a.at(0), true)),
            ("fromEntries", 1, from_entries),
            ("getOwnPropertyDescriptor", 2, get_own_descriptor),
            ("getOwnPropertyDescriptors", 1, get_own_descriptors),
            ("getOwnPropertyNames", 1, |ctx, _, a| own_key_list(ctx, a.at(0), false)),
            ("getOwnPropertySymbols", 1, |ctx, _, a| own_key_list(ctx, a.at(0), true)),
            ("getPrototypeOf", 1, get_prototype_of),
            ("groupBy", 2, group_by),
            ("hasOwn", 2, has_own),
            ("is", 2, |_, _, a| Ok(a.at(0).same_value(a.at(1)).into())),
            ("isExtensible", 1, is_extensible),
            ("isFrozen", 1, |ctx, _, a| test_integrity(ctx, a.at(0), true)),
            ("isSealed", 1, |ctx, _, a| test_integrity(ctx, a.at(0), false)),
            ("keys", 1, |ctx, _, a| list_props(ctx, a.at(0), Want::Keys)),
            ("preventExtensions", 1, prevent_extensions),
            ("seal", 1, |ctx, _, a| set_integrity(ctx, a.at(0), false)),
            ("setPrototypeOf", 2, set_prototype_of),
            ("values", 1, |ctx, _, a| list_props(ctx, a.at(0), Want::Values)),
        ],
    );

    let to_string = ctx.method(&proto, K::toString, 0, to_string);
    ctx.realm.set_intr(I::ObjectToString, &to_string);
    ctx.methods(
        &proto,
        &[
            ("toLocaleString", 0, |ctx, this, _| ctx.invoke(this, K::toString, &[])),
            ("valueOf", 0, |ctx, this, _| Ok(ctx.to_object(this)?.into())),
            ("hasOwnProperty", 1, has_own_property),
            ("isPrototypeOf", 1, is_prototype_of),
            ("propertyIsEnumerable", 1, property_is_enumerable),
            ("__defineGetter__", 2, |ctx, this, a| define_accessor(ctx, this, a, true)),
            ("__defineSetter__", 2, |ctx, this, a| define_accessor(ctx, this, a, false)),
            ("__lookupGetter__", 1, |ctx, this, a| lookup_accessor(ctx, this, a.at(0), true)),
            ("__lookupSetter__", 1, |ctx, this, a| lookup_accessor(ctx, this, a.at(0), false)),
        ],
    );
    ctx.accessor(&proto, K::proto, Some(get_proto), Some(set_proto), CONFIG);
}

fn object_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    if let Some(nt) = nt
        && *nt != ctx.intr(I::Object)
    {
        let proto = ctx.proto_from_ctor(Some(nt), I::ObjectP)?;
        return Ok(ctx.new_object_with_proto(Some(proto)).into());
    }
    let v = args.at(0);
    if v.is_nullish() {
        return Ok(ctx.new_object().into());
    }
    Ok(ctx.to_object(v)?.into())
}

/// `[[Get]]` of an own property just fetched by `get_own`, without a second lookup when that
/// is unobservable.
fn prop_value(ctx: &mut Context, o: &Object, key: &PropKey, p: &Prop) -> JsResult<Value> {
    match (o.kind(), &p.slot) {
        (Kind::Proxy(_), _) => ctx.get(o, key),
        (_, Slot::Value(v)) => Ok(v.clone()),
        (_, s) => ctx.slot_value(s, None, o),
    }
}

fn assign(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let to = ctx.to_object(args.at(0))?;
    for src in args.iter().skip(1).filter(|s| !s.is_nullish()) {
        let from = ctx.to_object(src)?;
        for key in ctx.own_keys(&from)? {
            ctx.poll()?;
            if let Some(p) = ctx.get_own(&from, &key)?
                && p.enumerable()
            {
                let v = prop_value(ctx, &from, &key, &p)?;
                ctx.put(&to, &key, v)?;
            }
        }
    }
    Ok(to.into())
}

fn create(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let proto = match args.at(0) {
        Value::Object(o) => Some(o.clone()),
        Value::Null => None,
        _ => return Err(ctx.type_error("Object prototype may only be an Object or null")),
    };
    let o = ctx.new_object_with_proto(proto);
    if !args.at(1).is_undefined() {
        define_properties(ctx, &o, args.at(1))?;
    }
    Ok(o.into())
}

fn define_properties(ctx: &mut Context, o: &Object, props: &Value) -> JsResult<()> {
    let props = ctx.to_object(props)?;
    let mut list = Vec::new();
    for key in ctx.own_keys(&props)? {
        if let Some(p) = ctx.get_own(&props, &key)?
            && p.enumerable()
        {
            let v = prop_value(ctx, &props, &key, &p)?;
            let d = ctx.to_desc(&v)?;
            list.push((key, d));
        }
    }
    for (key, d) in list {
        ctx.define_or_throw(o, key, d)?;
    }
    Ok(())
}

fn define_properties_fn(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let Value::Object(o) = args.at(0) else {
        return Err(ctx.type_error("Object.defineProperties called on non-object"));
    };
    define_properties(ctx, o, args.at(1))?;
    Ok(o.into())
}

fn define_property(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let Value::Object(o) = args.at(0) else {
        return Err(ctx.type_error("Object.defineProperty called on non-object"));
    };
    let key = ctx.to_key(args.at(1))?;
    let d = ctx.to_desc(args.at(2))?;
    ctx.define_or_throw(o, key, d)?;
    Ok(o.into())
}

#[derive(Clone, Copy, PartialEq)]
enum Want {
    Keys,
    Values,
    Entries,
}

/// EnumerableOwnProperties.
fn list_props(ctx: &mut Context, v: &Value, want: Want) -> JsResult<Value> {
    let o = ctx.to_object(v)?;
    let mut out = Vec::new();
    for key in ctx.own_keys(&o)? {
        if !key.is_string() {
            continue;
        }
        let Some(p) = ctx.get_own(&o, &key)?.filter(|p| p.enumerable()) else { continue };
        out.push(match want {
            Want::Keys => key.to_value(),
            Want::Values => prop_value(ctx, &o, &key, &p)?,
            Want::Entries => {
                let v = prop_value(ctx, &o, &key, &p)?;
                ctx.array_of(thin_vec![key.to_value(), v]).into()
            }
        });
    }
    Ok(ctx.new_array(out).into())
}

/// SetIntegrityLevel: `frozen` or sealed.
fn set_integrity(ctx: &mut Context, v: &Value, frozen: bool) -> JsResult<Value> {
    let Value::Object(o) = v else { return Ok(v.clone()) };
    let what = if frozen { "freeze" } else { "seal" };
    if !ctx.prevent_extensions(o)? {
        return Err(ctx.type_error(&format!("Cannot {what} object")));
    }
    for key in ctx.own_keys(o)? {
        let mut d = Desc { configurable: Some(false), ..Desc::default() };
        if frozen {
            match ctx.get_own(o, &key)? {
                None => continue,
                Some(p) if matches!(p.slot, Slot::Accessor(_)) => {}
                Some(_) => d.writable = Some(false),
            }
        }
        if !ctx.define_own(o, &key, d)? {
            return Err(ctx.type_error(&format!("Cannot {what} property '{key:?}'")));
        }
    }
    Ok(v.clone())
}

/// TestIntegrityLevel.
fn test_integrity(ctx: &mut Context, v: &Value, frozen: bool) -> JsResult<Value> {
    let Value::Object(o) = v else { return Ok(Value::TRUE) };
    if ctx.is_extensible(o)? {
        return Ok(Value::FALSE);
    }
    for key in ctx.own_keys(o)? {
        if let Some(p) = ctx.get_own(o, &key)?
            && (p.configurable() || (frozen && !matches!(p.slot, Slot::Accessor(_)) && p.writable()))
        {
            return Ok(Value::FALSE);
        }
    }
    Ok(Value::TRUE)
}

fn from_entries(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let it = args.at(0);
    if it.is_nullish() {
        return Err(ctx.type_error("Object.fromEntries requires an iterable"));
    }
    let o = ctx.new_object();
    ctx.for_each_of(it, |ctx, e| {
        let Value::Object(e) = &e else {
            return Err(ctx.type_error(&format!("Iterator value {e:?} is not an entry object")));
        };
        let k = ctx.get(e, 0u32)?;
        let v = ctx.get(e, 1u32)?;
        let k = ctx.to_key(&k)?;
        ctx.create_data_or_throw(&o, k, v)
    })?;
    Ok(o.into())
}

fn get_own_descriptor(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let o = ctx.to_object(args.at(0))?;
    let key = ctx.to_key(args.at(1))?;
    Ok(ctx.get_own(&o, &key)?.map(|p| ctx.from_prop(&p)).into())
}

fn get_own_descriptors(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let o = ctx.to_object(args.at(0))?;
    let out = ctx.new_object();
    for key in ctx.own_keys(&o)? {
        if let Some(p) = ctx.get_own(&o, &key)? {
            let d = ctx.from_prop(&p);
            ctx.create_data(&out, &key, d)?;
        }
    }
    Ok(out.into())
}

fn own_key_list(ctx: &mut Context, v: &Value, symbols: bool) -> JsResult<Value> {
    let o = ctx.to_object(v)?;
    let keys = ctx.own_keys(&o)?;
    let list = keys.iter().filter(|k| k.is_symbol() == symbols).map(|k| k.to_value()).collect();
    Ok(ctx.new_array(list).into())
}

fn proto_value(ctx: &mut Context, v: &Value) -> JsResult<Value> {
    let o = ctx.to_object(v)?;
    Ok(ctx.get_proto(&o)?.map_or(Value::Null, Value::Object))
}

fn get_prototype_of(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    proto_value(ctx, args.at(0))
}

fn get_proto(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    proto_value(ctx, this)
}

/// The value as a `[[Prototype]]`, None when it is neither an object nor null.
fn as_proto(v: &Value) -> Option<Option<Object>> {
    match v {
        Value::Object(o) => Some(Some(o.clone())),
        Value::Null => Some(None),
        _ => None,
    }
}

fn change_proto(ctx: &mut Context, o: &Object, proto: Option<Object>) -> JsResult<()> {
    if !ctx.set_proto(o, proto)? {
        return Err(ctx.type_error("Cannot set prototype: object is not extensible or the chain would be cyclic"));
    }
    Ok(())
}

fn set_prototype_of(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let v = args.at(0);
    if v.is_nullish() {
        return Err(ctx.type_error("Object.setPrototypeOf called on null or undefined"));
    }
    let Some(proto) = as_proto(args.at(1)) else {
        return Err(ctx.type_error("Object prototype may only be an Object or null"));
    };
    if let Value::Object(o) = v {
        change_proto(ctx, o, proto)?;
    }
    Ok(v.clone())
}

fn set_proto(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    if this.is_nullish() {
        return Err(ctx.type_error("Object.prototype.__proto__ called on null or undefined"));
    }
    if let (Some(proto), Value::Object(o)) = (as_proto(args.at(0)), this) {
        change_proto(ctx, o, proto)?;
    }
    Ok(Value::Undefined)
}

fn group_by(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let (items, f) = (args.at(0), args.at(1));
    if items.is_nullish() {
        return Err(ctx.type_error("Object.groupBy called on null or undefined"));
    }
    if !f.is_callable() {
        return Err(ctx.type_error("Object.groupBy callback is not a function"));
    }
    let mut groups: Vec<(PropKey, Vec<Value>)> = Vec::new();
    let mut index: HashMap<PropKey, usize> = HashMap::new();
    let mut k = 0usize;
    ctx.for_each_of(items, |ctx, v| {
        let key = ctx.call(f, &Value::Undefined, &[v.clone(), k.into()])?;
        let key = ctx.to_key(&key)?;
        let at = *index.entry(key.clone()).or_insert_with(|| {
            groups.push((key, Vec::new()));
            groups.len() - 1
        });
        groups[at].1.push(v);
        k += 1;
        Ok(())
    })?;
    let out = ctx.new_object_with_proto(None);
    for (key, list) in groups {
        let list = ctx.new_array(list);
        ctx.create_data(&out, key, list)?;
    }
    Ok(out.into())
}

fn has_own(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let o = ctx.to_object(args.at(0))?;
    let key = ctx.to_key(args.at(1))?;
    Ok(ctx.has_own(&o, key)?.into())
}

fn is_extensible(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    Ok(match args.at(0) {
        Value::Object(o) => ctx.is_extensible(o)?,
        _ => false,
    }
    .into())
}

fn prevent_extensions(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    if let Value::Object(o) = args.at(0)
        && !ctx.prevent_extensions(o)?
    {
        return Err(ctx.type_error("Cannot prevent extensions"));
    }
    Ok(args.at(0).clone())
}

// ------------------------------------------------------------ prototype

fn to_string(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let o = match this {
        Value::Undefined => return Ok("[object Undefined]".into()),
        Value::Null => return Ok("[object Null]".into()),
        v => ctx.to_object(v)?,
    };
    let base = if ctx.is_array(&Value::Object(o.clone()))? {
        "Array"
    } else {
        match o.kind() {
            _ if o.is_callable() => "Function",
            Kind::Arguments | Kind::MappedArguments(_) => "Arguments",
            Kind::Error => "Error",
            Kind::Boolean(_) => "Boolean",
            Kind::Number(_) => "Number",
            Kind::String(_) => "String",
            Kind::Date(_) => "Date",
            Kind::RegExp(_) => "RegExp",
            _ => "Object",
        }
    };
    Ok(match ctx.get(&o, Sym::ToStringTag)? {
        Value::String(tag) => JsStr::from("[object ").concat(&tag).concat(&JsStr::from("]")).into(),
        _ => format!("[object {base}]").into(),
    })
}

fn has_own_property(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let key = ctx.to_key(args.at(0))?;
    let o = ctx.to_object(this)?;
    Ok(ctx.has_own(&o, key)?.into())
}

fn is_prototype_of(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let Value::Object(v) = args.at(0) else { return Ok(Value::FALSE) };
    let o = ctx.to_object(this)?;
    let mut cur = ctx.get_proto(v)?;
    while let Some(p) = cur {
        if p == o {
            return Ok(Value::TRUE);
        }
        cur = ctx.get_proto(&p)?;
    }
    Ok(Value::FALSE)
}

fn property_is_enumerable(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let key = ctx.to_key(args.at(0))?;
    let o = ctx.to_object(this)?;
    Ok(ctx.get_own(&o, &key)?.is_some_and(|p| p.enumerable()).into())
}

fn define_accessor(ctx: &mut Context, this: &Value, args: &[Value], getter: bool) -> JsResult<Value> {
    let o = ctx.to_object(this)?;
    let f = match args.at(1) {
        Value::Object(f) if f.is_callable() => f.clone(),
        _ => return Err(ctx.type_error("Accessor must be a function")),
    };
    let mut d = Desc { enumerable: Some(true), configurable: Some(true), ..Desc::default() };
    *(if getter { &mut d.get } else { &mut d.set }) = Some(Some(f));
    let key = ctx.to_key(args.at(0))?;
    ctx.define_or_throw(&o, key, d)?;
    Ok(Value::Undefined)
}

fn lookup_accessor(ctx: &mut Context, this: &Value, key: &Value, getter: bool) -> JsResult<Value> {
    let o = ctx.to_object(this)?;
    let key = ctx.to_key(key)?;
    let mut cur = Some(o);
    while let Some(o) = cur {
        if let Some(p) = ctx.get_own(&o, &key)? {
            return Ok(match &p.slot {
                Slot::Accessor(a) => (if getter { a.get.clone() } else { a.set.clone() }).into(),
                _ => Value::Undefined,
            });
        }
        cur = ctx.get_proto(&o)?;
    }
    Ok(Value::Undefined)
}

/// SetterThatIgnoresPrototypeProperties.
pub(super) fn set_ignoring_proto(ctx: &mut Context, this: &Value, home: &Object, key: impl ToKey, v: &Value) -> JsResult<Value> {
    let Value::Object(o) = this else {
        return Err(ctx.type_error("Setter called on non-object"));
    };
    if o == home {
        return Err(ctx.type_error("Cannot assign to this property of a built-in prototype"));
    }
    let key = key.to_key(ctx);
    if ctx.get_own(o, &key)?.is_none() {
        ctx.create_data_or_throw(o, key, v.clone())?;
    } else {
        ctx.put(o, key, v.clone())?;
    }
    Ok(Value::Undefined)
}

/// Defines an accessor from existing function objects.
pub(super) fn def_accessor(ctx: &Context, o: &Object, key: impl ToKey, get: Option<Object>, set: Option<Object>, flags: u8) {
    o.raw_put(&key.to_key(ctx), Slot::Accessor(Rc::new(Accessor { get, set })), flags | ACCESSOR);
}
