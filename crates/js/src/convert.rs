//! Type conversions and number formatting.

use crate::atom::PropKey;
use crate::context::*;
use crate::object::*;
use crate::ops::MAX_BIGINT_BITS;
use crate::string::{Flat, JsStr};
use crate::value::{JsResult, Value};
use num_bigint::{BigInt, BigUint, Sign};
use num_traits::ToPrimitive;
use std::cmp::Ordering;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Hint {
    Default,
    Number,
    String,
}

/// ToInt32 on a double.
#[inline]
pub fn f64_to_i32(f: f64) -> i32 {
    let i = f as i32;
    if i as f64 == f {
        return i;
    }
    if !f.is_finite() {
        return 0;
    }
    let m = f.trunc() % 4294967296.0;
    (if m < 0.0 { m + 4294967296.0 } else { m }) as u32 as i32
}

/// Low 64 bits in two's complement.
pub fn bigint_to_u64(b: &BigInt) -> u64 {
    let low = b.iter_u64_digits().next().unwrap_or(0);
    if b.sign() == Sign::Minus { low.wrapping_neg() } else { low }
}

pub fn number_to_js(n: f64) -> JsStr {
    JsStr::from(number_to_string(n))
}

/// Shortest digits and decimal exponent: `0.d1d2d3... * 10^exp`. `n` finite and positive.
pub fn shortest_digits(n: f64) -> (String, i32) {
    let s = format!("{n:e}");
    let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
    (m.replace('.', ""), e.parse::<i32>().unwrap_or(0) + 1)
}

/// Number::toString(10).
pub fn number_to_string(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n == 0.0 {
        return "0".into();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if n.fract() == 0.0 && n.abs() < 1e15 {
        return (n as i64).to_string();
    }
    let sign = if n < 0.0 { "-" } else { "" };
    let (d, e) = shortest_digits(n.abs());
    let k = d.len() as i32;
    if k <= e && e <= 21 {
        format!("{sign}{d}{}", "0".repeat((e - k) as usize))
    } else if 0 < e && e <= 21 {
        format!("{sign}{}.{}", &d[..e as usize], &d[e as usize..])
    } else if -6 < e && e <= 0 {
        format!("{sign}0.{}{d}", "0".repeat(-e as usize))
    } else {
        let x = e - 1;
        let es = if x < 0 { '-' } else { '+' };
        if k == 1 {
            format!("{sign}{d}e{es}{}", x.abs())
        } else {
            format!("{sign}{}.{}e{es}{}", &d[..1], &d[1..], x.abs())
        }
    }
}

/// JS white space and line terminators.
pub fn is_space(c: u16) -> bool {
    matches!(c, 9..=13 | 32 | 0xA0 | 0x1680 | 0x2000..=0x200A | 0x2028 | 0x2029 | 0x202F | 0x205F | 0x3000 | 0xFEFF)
}

pub fn trim_range(s: &JsStr) -> (usize, usize) {
    let (mut a, mut b) = (0, s.len());
    while a < b && is_space(s.at(a)) {
        a += 1;
    }
    while b > a && is_space(s.at(b - 1)) {
        b -= 1;
    }
    (a, b)
}

/// StringToNumber.
pub fn string_to_number(s: &JsStr) -> f64 {
    let (a, b) = trim_range(s);
    if a == b {
        return 0.0;
    }
    let t: Vec<u8> = match s.flat() {
        Flat::Latin1(v) => v[a..b].to_vec(),
        Flat::Utf16(v) => {
            if v[a..b].iter().any(|&c| c > 127) {
                return f64::NAN;
            }
            v[a..b].iter().map(|&c| c as u8).collect()
        }
    };
    let Ok(t) = std::str::from_utf8(&t) else { return f64::NAN };
    let by = t.as_bytes();
    if by.len() > 2 && by[0] == b'0' {
        let radix = match by[1] | 32 {
            b'x' => 16,
            b'o' => 8,
            b'b' => 2,
            _ => 0,
        };
        if radix != 0 {
            return parse_radix(&t[2..], radix).unwrap_or(f64::NAN);
        }
    }
    let (sign, body) = match by[0] {
        b'-' => (-1.0, &t[1..]),
        b'+' => (1.0, &t[1..]),
        _ => (1.0, t),
    };
    if body == "Infinity" {
        return sign * f64::INFINITY;
    }
    // Rust also accepts "inf", "nan" and "infinity", so check the alphabet first.
    if !body.bytes().all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'E' | b'+' | b'-'))
        || !body.bytes().any(|c| c.is_ascii_digit())
        || matches!(body.as_bytes()[0], b'+' | b'-' | b'e' | b'E')
    {
        return f64::NAN;
    }
    body.parse::<f64>().map_or(f64::NAN, |v| sign * v)
}

/// Digits in a power-of-two or any other radix to double, correctly rounded.
pub fn parse_radix(s: &str, radix: u32) -> Option<f64> {
    if s.is_empty() || !s.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    if s.len() <= 10 {
        return u64::from_str_radix(s, radix).ok().map(|v| v as f64);
    }
    let s = s.trim_start_matches('0');
    if s.len() > f64::MAX_EXP as usize {
        return Some(f64::INFINITY);
    }
    if s.is_empty() {
        return Some(0.0);
    }
    BigInt::parse_bytes(s.as_bytes(), radix)?.to_f64()
}

/// StringToBigInt.
pub fn string_to_bigint(s: &JsStr) -> Option<BigInt> {
    let (a, b) = trim_range(s);
    if a == b {
        return Some(BigInt::ZERO);
    }
    let t = s.substring(a, b).to_string();
    match t.strip_prefix(['-', '+']) {
        Some(digits) if !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()) => {
            let n = parse_bigint(digits)?;
            Some(if t.starts_with('-') { -n } else { n })
        }
        Some(_) => None,
        None => parse_bigint(&t),
    }
}

/// Digits, with `0x`, `0o` or `0b` before them if they are not decimal. `None` also if it gets too big.
pub(crate) fn parse_bigint(s: &str) -> Option<BigInt> {
    let (radix, digits) = match s.as_bytes() {
        [b'0', b'x' | b'X', d @ ..] => (16, d),
        [b'0', b'o' | b'O', d @ ..] => (8, d),
        [b'0', b'b' | b'B', d @ ..] => (2, d),
        d => (10, d),
    };
    if digits.is_empty()
        || !digits.iter().all(|&c| (c as char).is_digit(radix))
        || digits.len() as u64 * radix.ilog2() as u64 > MAX_BIGINT_BITS
    {
        return None;
    }
    Some(if radix == 10 { parse_decimal(digits)? } else { BigUint::parse_bytes(digits, radix)? }.into())
}
/// In halves, because num-bigint takes quadratic time.
fn parse_decimal(digits: &[u8]) -> Option<BigUint> {
    if digits.len() < 2000 {
        return BigUint::parse_bytes(digits, 10);
    }
    let (high, low) = digits.split_at(digits.len() / 2);
    Some(parse_decimal(high)? * BigUint::from(10u32).pow(low.len() as u32) + parse_decimal(low)?)
}

/// Compares a BigInt with a finite or infinite double.
pub fn cmp_bigint_f64(b: &BigInt, f: f64) -> Option<Ordering> {
    if f.is_nan() {
        return None;
    }
    if f.is_infinite() {
        return Some(if f > 0.0 { Ordering::Less } else { Ordering::Greater });
    }
    let t = f.trunc();
    let whole = <BigInt as num_traits::FromPrimitive>::from_f64(t)?;
    Some(b.cmp(&whole).then_with(|| {
        if f > t {
            Ordering::Less
        } else if f < t {
            Ordering::Greater
        } else {
            Ordering::Equal
        }
    }))
}

impl Context {
    pub fn to_primitive(&mut self, v: &Value, hint: Hint) -> JsResult<Value> {
        let Value::Object(o) = v else { return Ok(v.clone()) };
        if let Some(f) = self.get_method(v, Sym::ToPrimitive)? {
            let h = match hint {
                Hint::Default => K::default,
                Hint::Number => K::number,
                Hint::String => K::string,
            };
            let h = Value::String(self.atom(h).as_str().clone());
            let r = self.call(&Value::Object(f), v, &[h])?;
            if r.is_object() {
                return Err(self.type_error("Cannot convert object to primitive value"));
            }
            return Ok(r);
        }
        let order = if hint == Hint::String {
            [K::toString, K::valueOf]
        } else {
            [K::valueOf, K::toString]
        };
        for k in order {
            let f = self.get(o, k)?;
            if f.is_callable() {
                let r = self.call(&f, v, &[])?;
                if !r.is_object() {
                    return Ok(r);
                }
            }
        }
        Err(self.type_error("Cannot convert object to primitive value"))
    }

    #[inline]
    pub fn to_string(&mut self, v: &Value) -> JsResult<JsStr> {
        match v {
            Value::String(s) => Ok(s.clone()),
            _ => self.to_string_slow(v),
        }
    }
    fn to_string_slow(&mut self, v: &Value) -> JsResult<JsStr> {
        Ok(match v {
            Value::String(s) => s.clone(),
            Value::Int(i) => JsStr::from(*i as i32),
            Value::Float(f) => number_to_js(f.get()),
            Value::Undefined | Value::Uninit => self.atom(K::undefined).as_str().clone(),
            Value::Null => JsStr::from("null"),
            Value::Bool(b) => JsStr::from(if b.get() { "true" } else { "false" }),
            Value::BigInt(b) => JsStr::from(b.to_string()),
            Value::Symbol(_) => {
                return Err(self.type_error("Cannot convert a Symbol value to a string"));
            }
            Value::Object(_) => {
                let p = self.to_primitive(v, Hint::String)?;
                return self.to_string(&p);
            }
        })
    }

    /// ToPropertyKey.
    #[inline]
    pub fn to_key(&mut self, v: &Value) -> JsResult<PropKey> {
        match v {
            Value::Int(i) if *i >= 0 => Ok(PropKey::Index(*i as u32)),
            Value::String(s) => Ok(PropKey::from_js(s)),
            Value::Symbol(a) => Ok(PropKey::Atom(a.clone())),
            Value::Object(_) => {
                let p = self.to_primitive(v, Hint::String)?;
                self.to_key(&p)
            }
            _ => Ok(PropKey::from_js(&self.to_string(v)?)),
        }
    }

    #[inline]
    pub fn to_number(&mut self, v: &Value) -> JsResult<f64> {
        match v {
            Value::Int(i) => Ok(*i as f64),
            Value::Float(f) => Ok(f.get()),
            Value::Undefined | Value::Uninit => Ok(f64::NAN),
            Value::Null => Ok(0.0),
            Value::Bool(b) => Ok(b.get() as i32 as f64),
            Value::String(s) => Ok(string_to_number(s)),
            Value::Symbol(_) => Err(self.type_error("Cannot convert a Symbol value to a number")),
            Value::BigInt(_) => Err(self.type_error("Cannot convert a BigInt value to a number")),
            Value::Object(_) => {
                let p = self.to_primitive(v, Hint::Number)?;
                self.to_number(&p)
            }
        }
    }

    /// ToNumeric: a number or a BigInt.
    pub fn to_numeric(&mut self, v: &Value) -> JsResult<Value> {
        match v {
            Value::Int(_) | Value::Float(_) | Value::BigInt(_) => Ok(v.clone()),
            Value::Object(_) => {
                let p = self.to_primitive(v, Hint::Number)?;
                self.to_numeric(&p)
            }
            _ => Ok(Value::num(self.to_number(v)?)),
        }
    }

    pub fn to_i32(&mut self, v: &Value) -> JsResult<i32> {
        match v {
            Value::Int(i) => Ok(*i as i32),
            _ => Ok(f64_to_i32(self.to_number(v)?)),
        }
    }
    pub fn to_u32(&mut self, v: &Value) -> JsResult<u32> {
        Ok(self.to_i32(v)? as u32)
    }
    /// ToIntegerOrInfinity. NaN gives 0, never returns -0.
    pub fn to_integer(&mut self, v: &Value) -> JsResult<f64> {
        if let Value::Int(i) = v {
            return Ok(*i as f64);
        }
        let n = self.to_number(v)?;
        Ok(if n.is_nan() { 0.0 } else { n.trunc() + 0.0 })
    }
    /// ToLength, up to 2^53 - 1.
    pub fn to_length(&mut self, v: &Value) -> JsResult<f64> {
        Ok(self.to_integer(v)?.clamp(0.0, 9007199254740991.0))
    }
    /// ToIndex.
    pub fn to_index(&mut self, v: &Value) -> JsResult<f64> {
        let n = self.to_integer(v)?;
        if !(0.0..=9007199254740991.0).contains(&n) {
            return Err(self.range_error("Invalid index"));
        }
        Ok(n)
    }
    /// Resolves a relative index argument (negative counts from the end) against `len`;
    /// undefined gives `default`.
    pub fn to_relative(&mut self, v: &Value, len: f64, default: f64) -> JsResult<f64> {
        if v.is_undefined() {
            return Ok(default);
        }
        let n = self.to_integer(v)?;
        Ok(if n < 0.0 { (len + n).max(0.0) } else { n.min(len) })
    }

    pub fn to_bigint(&mut self, v: &Value) -> JsResult<Rc<BigInt>> {
        let p = self.to_primitive(v, Hint::Number)?;
        match &p {
            Value::BigInt(b) => Ok(b.clone()),
            Value::Bool(b) => Ok(Rc::new(BigInt::from(b.get() as i32))),
            Value::String(s) => match string_to_bigint(s) {
                Some(b) => Ok(Rc::new(b)),
                None => Err(self.syntax_error(&format!("Cannot convert {s} to a BigInt"))),
            },
            _ => Err(self.type_error(&format!("Cannot convert {p:?} to a BigInt"))),
        }
    }

    pub fn to_object(&mut self, v: &Value) -> JsResult<Object> {
        Ok(match v {
            Value::Object(o) => o.clone(),
            Value::Undefined | Value::Null | Value::Uninit => {
                return Err(self.type_error("Cannot convert undefined or null to object"));
            }
            Value::Bool(b) => Object::new(Kind::Boolean(b.get()), Some(self.intr(I::BooleanP))),
            Value::Int(i) => Object::new(Kind::Number(*i as f64), Some(self.intr(I::NumberP))),
            Value::Float(f) => Object::new(Kind::Number(f.get()), Some(self.intr(I::NumberP))),
            Value::String(s) => Object::new(Kind::String(s.clone()), Some(self.intr(I::StringP))),
            Value::Symbol(s) => Object::new(Kind::Symbol(s.clone()), Some(self.intr(I::SymbolP))),
            Value::BigInt(b) => Object::new(Kind::BigInt(b.clone()), Some(self.intr(I::BigIntP))),
        })
    }

    /// `==`.
    pub fn loose_eq(&mut self, a: &Value, b: &Value) -> JsResult<bool> {
        use Value::*;
        Ok(match (a, b) {
            (Undefined | Null, Undefined | Null) => true,
            (Undefined | Null, Object(o)) | (Object(o), Undefined | Null) => o.is_htmldda(),
            (Undefined | Null, _) | (_, Undefined | Null) => false,
            (Int(_) | Float(_), String(s)) => a.as_f64() == Some(string_to_number(s)),
            (String(s), Int(_) | Float(_)) => b.as_f64() == Some(string_to_number(s)),
            (BigInt(x), String(s)) | (String(s), BigInt(x)) => {
                string_to_bigint(s).is_some_and(|y| **x == y)
            }
            (BigInt(x), Int(_) | Float(_)) => {
                cmp_bigint_f64(x, b.as_f64().unwrap_or(f64::NAN)) == Some(Ordering::Equal)
            }
            (Int(_) | Float(_), BigInt(_)) => self.loose_eq(b, a)?,
            (Bool(x), Bool(y)) => x == y,
            (Bool(x), _) => self.loose_eq(&Value::int(x.get() as i32), b)?,
            (_, Bool(y)) => self.loose_eq(a, &Value::int(y.get() as i32))?,
            (Object(_), Object(_)) => a.strict_eq(b),
            (Object(_), _) => {
                let p = self.to_primitive(a, Hint::Default)?;
                self.loose_eq(&p, b)?
            }
            (_, Object(_)) => {
                let p = self.to_primitive(b, Hint::Default)?;
                self.loose_eq(a, &p)?
            }
            _ => a.strict_eq(b),
        })
    }

    /// Relational comparison after converting `a` first. None when undefined (NaN).
    pub fn compare(&mut self, a: &Value, b: &Value) -> JsResult<Option<Ordering>> {
        let a = self.to_primitive(a, Hint::Number)?;
        let b = self.to_primitive(b, Hint::Number)?;
        if let (Value::String(x), Value::String(y)) = (&a, &b) {
            return Ok(Some(x.cmp(y)));
        }
        if let (Value::BigInt(x), Value::String(s)) = (&a, &b) {
            return Ok(string_to_bigint(s).map(|y| (**x).cmp(&y)));
        }
        if let (Value::String(s), Value::BigInt(y)) = (&a, &b) {
            return Ok(string_to_bigint(s).map(|x| x.cmp(y)));
        }
        let a = self.to_numeric(&a)?;
        let b = self.to_numeric(&b)?;
        Ok(match (&a, &b) {
            (Value::BigInt(x), Value::BigInt(y)) => Some(x.cmp(y)),
            (Value::BigInt(x), _) => cmp_bigint_f64(x, b.as_f64().unwrap_or(f64::NAN)),
            (_, Value::BigInt(y)) => {
                cmp_bigint_f64(y, a.as_f64().unwrap_or(f64::NAN)).map(Ordering::reverse)
            }
            _ => a.as_f64().and_then(|x| x.partial_cmp(&b.as_f64()?)),
        })
    }

    /// `instanceof`.
    pub fn instance_of(&mut self, v: &Value, target: &Value) -> JsResult<bool> {
        let Value::Object(t) = target else {
            return Err(self.type_error("Right-hand side of 'instanceof' is not an object"));
        };
        if let Some(f) = self.get_method(target, Sym::HasInstance)? {
            return Ok(self.call(&Value::Object(f), target, &[v.clone()])?.truthy());
        }
        if !t.is_callable() {
            return Err(self.type_error("Right-hand side of 'instanceof' is not callable"));
        }
        self.ordinary_has_instance(t, v)
    }
    pub fn ordinary_has_instance(&mut self, c: &Object, v: &Value) -> JsResult<bool> {
        if !c.is_callable() {
            return Ok(false);
        }
        if let Kind::Bound(b) = c.kind() {
            return self.instance_of(v, &Value::Object(b.target.clone()));
        }
        let Value::Object(o) = v else { return Ok(false) };
        let Value::Object(proto) = self.get(c, K::prototype)? else {
            return Err(self.type_error("Function has non-object prototype in instanceof check"));
        };
        let mut cur = self.get_proto(o)?;
        while let Some(p) = cur {
            if p == proto {
                return Ok(true);
            }
            cur = self.get_proto(&p)?;
        }
        Ok(false)
    }
}
