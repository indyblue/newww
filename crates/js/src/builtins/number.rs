//! Number and number formatting.

use crate::convert::*;
use crate::*;
use num_bigint::BigUint;
use num_traits::ToPrimitive;

pub(crate) fn init(ctx: &mut Context) {
    let proto = Object::new(Kind::Number(0.0), Some(ctx.intr(I::ObjectP)));
    ctx.realm.set_intr(I::NumberP, &proto);
    let ctor = ctx.new_ctor("Number", 1, number_ctor);
    ctx.link_class(&ctor, &proto);
    ctx.def(&ctx.global(), "Number", &ctor, HIDDEN);
    for (name, v) in [
        ("MAX_SAFE_INTEGER", 9007199254740991.0),
        ("MIN_SAFE_INTEGER", -9007199254740991.0),
        ("MAX_VALUE", f64::MAX),
        ("MIN_VALUE", 5e-324),
        ("EPSILON", f64::EPSILON),
        ("NaN", f64::NAN),
        ("NEGATIVE_INFINITY", f64::NEG_INFINITY),
        ("POSITIVE_INFINITY", f64::INFINITY),
    ] {
        ctx.def(&ctor, name, v, 0);
    }
    // The same function objects as the globals.
    for name in ["parseFloat", "parseInt"] {
        if let Some(Prop { slot: Slot::Value(f), .. }) = ctx.global().raw_get(&PropKey::from(name)) {
            ctx.def(&ctor, name, f, HIDDEN);
        }
    }
    ctx.methods(
        &ctor,
        &[
            ("isFinite", 1, |_, _, a| Ok(a.at(0).as_f64().is_some_and(f64::is_finite).into())),
            ("isInteger", 1, |_, _, a| Ok(a.at(0).as_f64().is_some_and(is_integer).into())),
            ("isNaN", 1, |_, _, a| Ok(a.at(0).as_f64().is_some_and(f64::is_nan).into())),
            ("isSafeInteger", 1, |_, _, a| {
                Ok(a.at(0).as_f64().is_some_and(|n| is_integer(n) && n.abs() <= 9007199254740991.0).into())
            }),
        ],
    );
    ctx.methods(
        &proto,
        &[
            ("toExponential", 1, to_exponential),
            ("toFixed", 1, to_fixed),
            ("toLocaleString", 0, to_locale_string),
            ("toPrecision", 1, to_precision),
            ("toString", 1, to_string),
            ("valueOf", 0, |c, t, _| Ok(this_number(c, t)?.into())),
        ],
    );
}

fn is_integer(n: f64) -> bool {
    n.is_finite() && n.fract() == 0.0
}

fn number_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    let n = match args.first() {
        None => 0.0,
        Some(v) => match ctx.to_numeric(v)? {
            Value::BigInt(b) => b.to_f64().unwrap_or(f64::NAN),
            v => v.as_f64().unwrap_or(f64::NAN),
        },
    };
    if nt.is_none() {
        return Ok(n.into());
    }
    let proto = ctx.proto_from_ctor(nt, I::NumberP)?;
    Ok(Object::new(Kind::Number(n), Some(proto)).into())
}

fn this_number(ctx: &mut Context, this: &Value) -> JsResult<f64> {
    match this {
        Value::Int(i) => Ok(*i as f64),
        Value::Float(f) => Ok(f.get()),
        Value::Object(o) if let Kind::Number(n) = o.kind() => Ok(*n),
        _ => Err(ctx.type_error("Number.prototype method called on incompatible receiver")),
    }
}

fn to_string(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let n = this_number(ctx, this)?;
    let radix = match args.at(0) {
        Value::Undefined => 10.0,
        v => ctx.to_integer(v)?,
    };
    if !(2.0..=36.0).contains(&radix) {
        return Err(ctx.range_error("toString() radix must be between 2 and 36"));
    }
    if radix == 10.0 {
        return Ok(ctx.to_string(&n.into())?.into());
    }
    Ok(to_radix(n, radix as u32).into())
}

fn to_locale_string(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let n = this_number(ctx, this)?;
    super::intl::number_to_locale_string(ctx, &n.into(), args.at(0), args.at(1))
}

/// Number::toString for radixes other than 10. The fraction gets as many digits as needed to
/// tell the number from its neighbours. V8 does the same with rounded arithmetic, so that the
/// last digits can differ.
pub(super) fn to_radix(n: f64, radix: u32) -> String {
    if !n.is_finite() {
        return number_to_string(n);
    }
    let digit = |d: u32| char::from_digit(d, radix).unwrap_or('0');
    let v = n.abs();
    let mut int = v.trunc();
    let r = radix as f64;
    let mut tail: Vec<u32> = Vec::new();
    if v > int {
        // The fraction and half the distance to the next double, in units of `2^-bits`.
        let exponent = ((v.to_bits() >> 52) as u32).max(1);
        let bits = 1076 - exponent;
        let m = v.to_bits() & ((1 << 52) - 1);
        let m = if v < f64::MIN_POSITIVE { m } else { m | 1 << 52 };
        let one = BigUint::from(1u32) << bits;
        let mask = &one - 1u32;
        // `v` is a multiple of `2^(1 - bits)`.
        let mut frac = (BigUint::from(m) << 1u32) & &mask;
        let mut delta = BigUint::from(1u32);
        while frac >= delta {
            frac *= radix;
            delta *= radix;
            let d = (&frac >> bits).to_u32().unwrap_or(0);
            tail.push(d);
            frac &= &mask;
            let twice = &frac << 1u32;
            if (twice > one || (twice == one && d & 1 == 1)) && &frac + &delta > one {
                // Round up, carrying as far as needed.
                loop {
                    match tail.pop() {
                        None => {
                            int += 1.0;
                            break;
                        }
                        Some(d) if d + 1 < radix => {
                            tail.push(d + 1);
                            break;
                        }
                        Some(_) => {}
                    }
                }
                break;
            }
        }
    }
    let mut out = Vec::new();
    // Digits below the precision of a double are zero.
    while (int.to_bits() >> 52) as i32 - 1075 > 0 {
        int /= r;
        out.push('0');
    }
    loop {
        let rest = int % r;
        out.push(digit(rest as u32));
        int = (int - rest) / r;
        if int <= 0.0 {
            break;
        }
    }
    if n < 0.0 {
        out.push('-');
    }
    let mut s: String = out.into_iter().rev().collect();
    if !tail.is_empty() {
        s.push('.');
        s.extend(tail.into_iter().map(digit));
    }
    s
}

/// `n` (finite, not negative) with `digits` decimals; exact ties round up.
pub(super) fn fixed(n: f64, digits: usize) -> String {
    let bits = n.to_bits();
    let e = ((bits >> 52) & 0x7FF) as i32;
    let frac = bits & ((1 << 52) - 1);
    let (m, e) = if e == 0 { (frac, -1074) } else { (frac | 1 << 52, e - 1075) };
    let mut s = if e >= 0 {
        let mut s = (BigUint::from(m) << e as usize).to_string();
        s.push_str(&"0".repeat(digits));
        s
    } else {
        let shift = -e as u32;
        if digits <= 22 {
            // m * 10^22 < 2^127.
            let v = m as u128 * 10u128.pow(digits as u32);
            let q = if shift > 127 { 0 } else { (v + (1 << (shift - 1))) >> shift };
            q.to_string()
        } else {
            let v = BigUint::from(m) * BigUint::from(10u32).pow(digits as u32);
            ((v + (BigUint::from(1u32) << (shift - 1) as usize)) >> shift as usize).to_string()
        }
    };
    if digits > 0 {
        if s.len() <= digits {
            s = format!("{}{s}", "0".repeat(digits + 1 - s.len()));
        }
        s.insert(s.len() - digits, '.');
    }
    s
}

/// The first `p` significant digits of `n` (finite, positive), exact ties rounded up, and the
/// decimal exponent of the first digit.
pub(super) fn significant(n: f64, p: usize) -> (String, i32) {
    fn parts(s: &str) -> (String, i32) {
        let (m, e) = s.split_once('e').unwrap_or((s, "0"));
        (m.replace('.', ""), e.parse().unwrap_or(0))
    }
    // One digit more than needed ending in 5 may be an exact tie, which Rust rounds to even.
    let (d, e) = parts(&format!("{n:.p$e}"));
    if d.ends_with('5') {
        // No double has more than 767 significant digits.
        let (all, _) = parts(&format!("{n:.770e}"));
        if all[..p + 1] == d && all[p + 1..].bytes().all(|c| c == b'0') {
            let mut v = d.as_bytes()[..p].to_vec();
            for i in (0..p).rev() {
                if v[i] < b'9' {
                    v[i] += 1;
                    return (String::from_utf8_lossy(&v).into_owned(), e);
                }
                v[i] = b'0';
            }
            v.insert(0, b'1');
            v.truncate(p);
            return (String::from_utf8_lossy(&v).into_owned(), e + 1);
        }
    }
    parts(&format!("{n:.*e}", p - 1))
}

fn to_fixed(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let n = this_number(ctx, this)?;
    let f = ctx.to_integer(args.at(0))?;
    if !(0.0..=100.0).contains(&f) {
        return Err(ctx.range_error("toFixed() digits argument must be between 0 and 100"));
    }
    if !n.is_finite() || n.abs() >= 1e21 {
        return Ok(number_to_js(n).into());
    }
    let s = fixed(n.abs(), f as usize);
    Ok(if n < 0.0 { format!("-{s}") } else { s }.into())
}

fn exponential(negative: bool, digits: &str, e: i32) -> String {
    let sign = if negative { "-" } else { "" };
    let (a, b) = digits.split_at(1);
    let dot = if b.is_empty() { "" } else { "." };
    format!("{sign}{a}{dot}{b}e{}{}", if e < 0 { '-' } else { '+' }, e.abs())
}

fn to_exponential(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let n = this_number(ctx, this)?;
    let f = ctx.to_integer(args.at(0))?;
    if !n.is_finite() {
        return Ok(number_to_js(n).into());
    }
    if !(0.0..=100.0).contains(&f) {
        return Err(ctx.range_error("toExponential() argument must be between 0 and 100"));
    }
    let (d, e) = if n == 0.0 {
        ("0".repeat(f as usize + 1), 0)
    } else if args.at(0).is_undefined() {
        let (d, e) = shortest_digits(n.abs());
        (d, e - 1)
    } else {
        significant(n.abs(), f as usize + 1)
    };
    Ok(exponential(n < 0.0, &d, e).into())
}

fn to_precision(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let n = this_number(ctx, this)?;
    if args.at(0).is_undefined() {
        return Ok(number_to_js(n).into());
    }
    let p = ctx.to_integer(args.at(0))?;
    if !n.is_finite() {
        return Ok(number_to_js(n).into());
    }
    if !(1.0..=100.0).contains(&p) {
        return Err(ctx.range_error("toPrecision() argument must be between 1 and 100"));
    }
    let p = p as usize;
    let (d, e) = if n == 0.0 { ("0".repeat(p), 0) } else { significant(n.abs(), p) };
    if e < -6 || e >= p as i32 {
        return Ok(exponential(n < 0.0, &d, e).into());
    }
    let sign = if n < 0.0 { "-" } else { "" };
    let e1 = (e + 1).max(0) as usize;
    Ok(if e < 0 {
        format!("{sign}0.{}{d}", "0".repeat((-e - 1) as usize))
    } else if e1 == p {
        format!("{sign}{d}")
    } else {
        format!("{sign}{}.{}", &d[..e1], &d[e1..])
    }
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(fixed(2.5, 0), "3");
        assert_eq!(fixed(1.005, 2), "1.00");
        assert_eq!(fixed(0.000001, 7), "0.0000010");
        assert_eq!(fixed(123.456, 30), "123.456000000000003069544618483633");
        assert_eq!(fixed(1e20, 2), "100000000000000000000.00");
        assert_eq!(significant(1.25, 2), ("13".into(), 0));
        assert_eq!(significant(9.5, 1), ("1".into(), 1));
        assert_eq!(significant(123.456, 4), ("1235".into(), 2));
        assert_eq!(to_radix(0.5, 2), "0.1");
        assert_eq!(to_radix(-255.0, 16), "-ff");
        // Within half an ulp of 0.1, so no more digits are needed.
        assert_eq!(to_radix(0.1, 3), "0.0022002200220022002200220022002201");
        assert_eq!(to_radix(1.3, 7), "1.2046204620462046205");
        assert_eq!(to_radix(1.3, 35), "1.ahhhhhhhhhm");
        assert_eq!(to_radix(5e-324, 2).len(), 1076);
        assert_eq!(to_radix(1e21, 16), "3635c9adc5dea00000");
    }
}
