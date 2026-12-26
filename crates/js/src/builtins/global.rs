//! Properties of the global object that belong to no class. `eval` lives with the compiler.

use crate::context::*;
use crate::convert::{is_space, parse_radix};
use crate::shape::*;
use crate::string::{Flat, StrBuilder};
use crate::*;

pub(crate) fn init(ctx: &mut Context) {
    let g = ctx.global();
    let eval = ctx.method(&g, K::eval, 1, |ctx, _, a| ctx.indirect_eval(a.at(0)));
    ctx.realm.set_intr(I::Eval, &eval);
    ctx.def(&g, K::globalThis, &g, HIDDEN);
    ctx.def(&g, K::Infinity, f64::INFINITY, 0);
    ctx.def(&g, K::NaN, f64::NAN, 0);
    ctx.def(&g, K::undefined, Value::Undefined, 0);
    ctx.methods(
        &g,
        &[
            ("parseInt", 2, parse_int),
            ("parseFloat", 1, parse_float),
            ("isNaN", 1, |ctx, _, a| Ok(ctx.to_number(a.at(0))?.is_nan().into())),
            ("isFinite", 1, |ctx, _, a| Ok(ctx.to_number(a.at(0))?.is_finite().into())),
            ("decodeURI", 1, |ctx, _, a| decode(ctx, a.at(0), RESERVED)),
            ("decodeURIComponent", 1, |ctx, _, a| decode(ctx, a.at(0), b"")),
            ("encodeURI", 1, |ctx, _, a| encode(ctx, a.at(0), RESERVED)),
            ("encodeURIComponent", 1, |ctx, _, a| encode(ctx, a.at(0), b"")),
            ("escape", 1, escape),
            ("unescape", 1, unescape),
        ],
    );
}

/// Longest ASCII run after leading white space; both parsers stop at anything else anyway.
fn trimmed_ascii(s: &JsStr) -> String {
    let start = (0..s.len()).find(|&i| !is_space(s.at(i))).unwrap_or(s.len());
    match s.flat() {
        Flat::Latin1(b) => b[start..].iter().take_while(|c| c.is_ascii()).map(|&c| c as char).collect(),
        Flat::Utf16(u) => u[start..].iter().take_while(|&&c| c < 128).map(|&c| c as u8 as char).collect(),
    }
}

fn parse_int(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    if let (Value::Int(_), Value::Undefined | Value::Int(0 | 10)) = (args.at(0), args.at(1)) {
        return Ok(args[0].clone());
    }
    let s = ctx.to_string(args.at(0))?;
    let mut radix = ctx.to_i32(args.at(1))?;
    let s = trimmed_ascii(&s);
    let (sign, mut t) = match s.as_bytes().first() {
        Some(b'-') => (-1.0, &s[1..]),
        Some(b'+') => (1.0, &s[1..]),
        _ => (1.0, &s[..]),
    };
    if radix != 0 && !(2..=36).contains(&radix) {
        return Ok(Value::float(f64::NAN));
    }
    if (radix == 0 || radix == 16)
        && let Some(hex) = t.strip_prefix("0x").or(t.strip_prefix("0X"))
    {
        t = hex;
        radix = 16;
    }
    let radix = if radix == 0 { 10 } else { radix as u32 };
    let t = &t[..t.find(|c: char| !c.is_digit(radix)).unwrap_or(t.len())];
    let n = if radix == 10 { t.parse().ok() } else { parse_radix(t, radix) };
    Ok(Value::num(n.map_or(f64::NAN, |n: f64| sign * n)))
}

/// Length of the longest prefix that is a StrDecimalLiteral other than Infinity.
fn decimal_prefix(b: &[u8]) -> usize {
    let digits = |mut i: usize| {
        while b.get(i).is_some_and(|c| c.is_ascii_digit()) {
            i += 1;
        }
        i
    };
    let start = matches!(b.first(), Some(b'+' | b'-')) as usize;
    let mut end = digits(start);
    let mut any = end > start;
    if b.get(end) == Some(&b'.') {
        let e = digits(end + 1);
        any |= e > end + 1;
        end = e;
    }
    if !any {
        return 0;
    }
    if matches!(b.get(end), Some(b'e' | b'E')) {
        let s = end + 1 + matches!(b.get(end + 1), Some(b'+' | b'-')) as usize;
        let e = digits(s);
        if e > s {
            end = e;
        }
    }
    end
}

fn parse_float(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    match args.at(0) {
        Value::Int(i) => return Ok(Value::Int(*i)),
        // Through a string and back; only -0 changes.
        Value::Float(f) => return Ok(Value::num(f.get() + 0.0)),
        _ => {}
    }
    let s = ctx.to_string(args.at(0))?;
    let s = trimmed_ascii(&s);
    let body = s.strip_prefix(['+', '-']).unwrap_or(&s);
    let n = if body.starts_with("Infinity") {
        if s.starts_with('-') { f64::NEG_INFINITY } else { f64::INFINITY }
    } else {
        s[..decimal_prefix(s.as_bytes())].parse().unwrap_or(f64::NAN)
    };
    Ok(Value::num(n))
}

// ------------------------------------------------------------ URIs

const RESERVED: &[u8] = b";/?:@&=+$,#";
const HEX: &[u8; 16] = b"0123456789ABCDEF";

#[cold]
fn uri_error(ctx: &mut Context) -> Value {
    ctx.new_error(I::UriErrorP, "URI malformed").into()
}

fn encode(ctx: &mut Context, v: &Value, extra: &[u8]) -> JsResult<Value> {
    let s = ctx.to_string(v)?;
    let keep = |c: u16| {
        c < 128 && {
            let c = c as u8;
            c.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&c) || extra.contains(&c)
        }
    };
    if (0..s.len()).all(|i| keep(s.at(i))) {
        return Ok(s.into());
    }
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let (c, n) = s.code_point_at(i);
        i += n;
        if c < 128 && keep(c as u16) {
            out.push(c as u8 as char);
            continue;
        }
        let Some(c) = char::from_u32(c) else { return Err(uri_error(ctx)) };
        for b in c.encode_utf8(&mut [0; 4]).bytes() {
            out.push('%');
            out.push(HEX[b as usize >> 4] as char);
            out.push(HEX[b as usize & 15] as char);
        }
        ctx.check_string_len(out.len())?;
        ctx.poll()?;
    }
    Ok(out.into())
}

/// `n` hex digits at `i`.
fn hex(s: &JsStr, i: usize, n: usize) -> Option<u32> {
    if i + n > s.len() {
        return None;
    }
    (i..i + n).try_fold(0, |v, i| Some(v * 16 + char::from_u32(s.at(i) as u32)?.to_digit(16)?))
}

fn decode(ctx: &mut Context, v: &Value, keep: &[u8]) -> JsResult<Value> {
    let s = ctx.to_string(v)?;
    let percent = b'%' as u16;
    let byte = |i: usize| if i < s.len() && s.at(i) == percent { hex(&s, i + 1, 2) } else { None };
    let mut out = StrBuilder::new();
    let mut i = 0;
    while i < s.len() {
        if s.at(i) != percent {
            out.push_unit(s.at(i));
            i += 1;
            continue;
        }
        let Some(b) = byte(i) else { return Err(uri_error(ctx)) };
        let n = match b {
            0..0x80 => {
                if keep.contains(&(b as u8)) {
                    out.push_range(&s, i, i + 3);
                } else {
                    out.push_unit(b as u16);
                }
                i += 3;
                continue;
            }
            0xC2..0xE0 => 2,
            0xE0..0xF0 => 3,
            0xF0..0xF5 => 4,
            _ => return Err(uri_error(ctx)),
        };
        let mut bytes = [b as u8, 0, 0, 0];
        for (k, slot) in bytes.iter_mut().enumerate().take(n).skip(1) {
            let Some(b) = byte(i + 3 * k) else { return Err(uri_error(ctx)) };
            *slot = b as u8;
        }
        // Rejects overlong forms and surrogates.
        let Ok(c) = std::str::from_utf8(&bytes[..n]) else { return Err(uri_error(ctx)) };
        out.push_str(c);
        i += 3 * n;
    }
    Ok(out.finish().into())
}

fn escape(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let s = ctx.to_string(args.at(0))?;
    let mut out = String::with_capacity(s.len());
    for i in 0..s.len() {
        let c = s.at(i);
        if c < 128 && ((c as u8).is_ascii_alphanumeric() || b"@*_+-./".contains(&(c as u8))) {
            out.push(c as u8 as char);
        } else if c < 256 {
            out.push_str(&format!("%{c:02X}"));
        } else {
            out.push_str(&format!("%u{c:04X}"));
        }
        ctx.check_string_len(out.len())?;
        ctx.poll()?;
    }
    Ok(out.into())
}

fn unescape(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let s = ctx.to_string(args.at(0))?;
    let mut out = StrBuilder::new();
    let mut i = 0;
    while i < s.len() {
        let c = s.at(i);
        let hit = if c != b'%' as u16 {
            None
        } else if i + 1 < s.len() && s.at(i + 1) == b'u' as u16 {
            hex(&s, i + 2, 4).map(|v| (v, 6))
        } else {
            hex(&s, i + 1, 2).map(|v| (v, 3))
        };
        let (c, n) = hit.map_or((c, 1), |(v, n)| (v as u16, n));
        out.push_unit(c);
        i += n;
    }
    Ok(out.finish().into())
}
