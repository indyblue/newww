//! BigInt.

use crate::ops::MAX_BIGINT_BITS;
use crate::*;
use num_bigint::{BigInt, Sign};
use num_traits::{FromPrimitive, One, Zero};

pub(crate) fn init(ctx: &mut Context) {
    let (ctor, proto) = ctx.new_class("BigInt", 1, bigint_ctor, I::ObjectP, Some(I::BigIntP));
    ctx.methods(
        &ctor,
        &[("asIntN", 2, |c, _, a| as_n(c, a, true)), ("asUintN", 2, |c, _, a| as_n(c, a, false))],
    );
    ctx.methods(
        &proto,
        &[
            ("toLocaleString", 0, to_locale_string),
            ("toString", 0, to_string),
            ("valueOf", 0, |c, t, _| this_bigint(c, t).map(Value::BigInt)),
        ],
    );
    ctx.def(&proto, Sym::ToStringTag, "BigInt", CONFIG);
}

fn bigint_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    if nt.is_some() {
        return Err(ctx.type_error("BigInt is not a constructor"));
    }
    let v = ctx.to_primitive(args.at(0), convert::Hint::Number)?;
    if let Some(n) = v.as_f64() {
        let whole = if n.fract() == 0.0 { BigInt::from_f64(n) } else { None };
        return match whole {
            Some(b) => Ok(Value::bigint(b)),
            None => {
                let n = convert::number_to_string(n);
                Err(ctx.range_error(&format!("The number {n} cannot be converted to a BigInt because it is not an integer")))
            }
        };
    }
    ctx.to_bigint(&v).map(Value::BigInt)
}

fn this_bigint(ctx: &mut Context, this: &Value) -> JsResult<std::rc::Rc<BigInt>> {
    match this {
        Value::BigInt(b) => Ok(b.clone()),
        Value::Object(o) if let Kind::BigInt(b) = o.kind() => Ok(b.clone()),
        _ => Err(ctx.type_error("BigInt.prototype method called on incompatible receiver")),
    }
}

fn as_n(ctx: &mut Context, args: &[Value], signed: bool) -> JsResult<Value> {
    let bits = ctx.to_index(args.at(0))?;
    let b = ctx.to_bigint(args.at(1))?;
    if bits == 0.0 {
        return Ok(Value::bigint(BigInt::zero()));
    }
    // Already in range: nothing to wrap.
    let size = b.bits() as f64;
    if size < bits && (signed || b.sign() != Sign::Minus) {
        return Ok(Value::BigInt(b));
    }
    if bits > MAX_BIGINT_BITS as f64 {
        return if signed { Ok(Value::BigInt(b)) } else { Err(ctx.range_error("Maximum BigInt size exceeded")) };
    }
    let bits = bits as usize;
    let modulus = BigInt::one() << bits;
    // Two's complement `and`, so negative values wrap.
    let r: BigInt = &*b & (&modulus - 1);
    let negative = signed && r.bit(bits as u64 - 1);
    Ok(Value::bigint(if negative { r - modulus } else { r }))
}

fn to_string(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let b = this_bigint(ctx, this)?;
    let radix = match args.at(0) {
        Value::Undefined => 10.0,
        v => ctx.to_integer(v)?,
    };
    if !(2.0..=36.0).contains(&radix) {
        return Err(ctx.range_error("toString() radix must be between 2 and 36"));
    }
    Ok(b.to_str_radix(radix as u32).into())
}

fn to_locale_string(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let b = this_bigint(ctx, this)?;
    super::intl::number_to_locale_string(ctx, &Value::BigInt(b), args.at(0), args.at(1))
}
