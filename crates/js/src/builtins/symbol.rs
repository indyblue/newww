//! `Symbol`.

use crate::context::*;
use crate::object::*;
use crate::*;

pub(crate) fn init(ctx: &mut Context) {
    let (ctor, proto) = ctx.new_class("Symbol", 0, symbol_ctor, I::ObjectP, Some(I::SymbolP));
    ctx.methods(&ctor, &[("for", 1, symbol_for), ("keyFor", 1, key_for)]);
    for (i, name) in SYMBOL_NAMES.iter().enumerate() {
        ctx.def(&ctor, *name, Value::Symbol(ctx.well_known_symbols()[i].clone()), 0);
    }
    ctx.method(&proto, K::toString, 0, |ctx, this, _| {
        let s = this_symbol(ctx, this)?;
        Ok(descriptive_string(&s).into())
    });
    ctx.method(&proto, K::valueOf, 0, value_of);
    ctx.getter(&proto, "description", |ctx, this, _| Ok(this_symbol(ctx, this)?.description().into()));
    let f = ctx.method(&proto, Sym::ToPrimitive, 1, value_of);
    ctx.def(&proto, Sym::ToPrimitive, f, CONFIG);
    ctx.def(&proto, Sym::ToStringTag, "Symbol", CONFIG);
}

/// `Symbol(description)`
pub(crate) fn descriptive_string(s: &Atom) -> JsStr {
    let d = s.description().unwrap_or_else(JsStr::empty);
    JsStr::from("Symbol(").concat(&d).concat(&JsStr::from(")"))
}

fn symbol_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    if nt.is_some() {
        return Err(ctx.type_error("Symbol is not a constructor"));
    }
    let desc = match args.at(0) {
        Value::Undefined => None,
        v => Some(ctx.to_string(v)?),
    };
    Ok(Value::Symbol(Atom::new_symbol(desc.as_ref())))
}

fn this_symbol(ctx: &mut Context, this: &Value) -> JsResult<Atom> {
    match this {
        Value::Symbol(s) => return Ok(s.clone()),
        Value::Object(o) => {
            if let Kind::Symbol(s) = o.kind() {
                return Ok(s.clone());
            }
        }
        _ => {}
    }
    Err(ctx.type_error("not a symbol"))
}

fn value_of(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    Ok(Value::Symbol(this_symbol(ctx, this)?))
}

fn symbol_for(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let key = ctx.to_string(args.at(0))?;
    let s = ctx.symbol_registry.borrow_mut().entry(key).or_insert_with_key(Atom::new_registered_symbol).clone();
    Ok(Value::Symbol(s))
}

fn key_for(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let Value::Symbol(s) = args.at(0) else {
        return Err(ctx.type_error("Symbol.keyFor called on a value that is not a symbol"));
    };
    Ok(if s.is_registered_symbol() { s.description().into() } else { Value::Undefined })
}
