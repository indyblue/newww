//! Text and binary encodings: `TextEncoder`, `TextDecoder`, `atob`, `btoa`, base64 and hex.

use crate::util::{bytes_arg, dom_exception, string_arg, uint8_array, utf8, with_bytes, with_bytes_mut};
use nw_js::{Args, CONFIG, Context, Host, I, JsResult, JsStr, Object, Sym, Value};
use std::cell::{Cell, RefCell};

const STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Base64; the URL-safe form has no padding.
pub fn base64_encode(b: &[u8], url: bool) -> String {
    let table = if url { URL } else { STD };
    let mut out = Vec::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        let digits = [18, 12, 6, 0].map(|s| table[(n >> s) as usize & 63]);
        out.extend_from_slice(&digits[..c.len() + 1]);
        if !url {
            out.extend_from_slice(&b"=="[..3 - c.len()]);
        }
    }
    String::from_utf8(out).unwrap_or_default()
}
/// Decodes either alphabet, skipping anything else and stopping at `=`, as Node does.
pub fn base64_decode(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3 + 2);
    let (mut acc, mut bits) = (0u32, 0);
    for &c in s {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}
pub fn hex_encode(b: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let v: Vec<u8> = b.iter().flat_map(|b| [HEX[(b >> 4) as usize], HEX[(b & 15) as usize]]).collect();
    String::from_utf8(v).unwrap_or_default()
}
/// Decodes up to the first invalid pair.
pub fn hex_decode(s: &[u8]) -> Vec<u8> {
    s.as_chunks::<2>().0.iter()
        .map_while(|p| Some(((p[0] as char).to_digit(16)? * 16 + (p[1] as char).to_digit(16)?) as u8))
        .collect()
}

/// UTF-8 bytes to a string, replacing invalid sequences.
pub fn utf8_to_js(b: &[u8]) -> JsStr {
    if b.is_ascii() { JsStr::from_latin1(b) } else { JsStr::from(&*String::from_utf8_lossy(b)) }
}
/// Length of the incomplete UTF-8 sequence at the end of `b`, which more input may complete.
pub fn incomplete_tail(b: &[u8]) -> usize {
    for n in 1..=b.len().min(3) {
        let c = b[b.len() - n];
        if c & 0xC0 == 0x80 {
            continue;
        }
        let need = match c {
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => 1,
        };
        // A bad second byte makes the sequence invalid rather than incomplete.
        return if n < need && std::str::from_utf8(&b[b.len() - n..]).is_err_and(|e| e.error_len().is_none()) { n } else { 0 };
    }
    0
}
pub fn utf16_to_js(b: &[u8], big_endian: bool) -> JsStr {
    let f = if big_endian { u16::from_be_bytes } else { u16::from_le_bytes };
    JsStr::from_utf16_vec(b.as_chunks::<2>().0.iter().map(|c| f(*c)).collect())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Enc {
    Utf8,
    Utf16Le,
    Utf16Be,
    /// windows-1252, which the web also uses for "latin1".
    Win1252,
}
const WIN1252_HIGH: [u16; 32] = [
    0x20AC, 0x81, 0x201A, 0x192, 0x201E, 0x2026, 0x2020, 0x2021, 0x2C6, 0x2030, 0x160, 0x2039, 0x152, 0x8D, 0x17D, 0x8F, 0x90,
    0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x2DC, 0x2122, 0x161, 0x203A, 0x153, 0x9D, 0x17E, 0x178,
];

struct Decoder {
    enc: Enc,
    fatal: bool,
    ignore_bom: bool,
    pending: RefCell<Vec<u8>>,
    bom_done: Cell<bool>,
}
impl Host for Decoder {
    fn class_name(&self) -> &'static str {
        "TextDecoder"
    }
}
struct Encoder;
impl Host for Encoder {
    fn class_name(&self) -> &'static str {
        "TextEncoder"
    }
}

fn decoder<'a>(ctx: &mut Context, this: &'a Value) -> JsResult<&'a Decoder> {
    match this.as_object().and_then(|o| o.host::<Decoder>()) {
        Some(d) => Ok(d),
        None => Err(ctx.type_error("Illegal invocation: not a TextDecoder")),
    }
}
fn decode(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let d = decoder(ctx, this)?;
    let stream = match args.at(1) {
        Value::Object(o) => ctx.get(o, "stream")?.truthy(),
        _ => false,
    };
    let mut b = d.pending.take();
    if !args.at(0).is_undefined() {
        let Some(()) = with_bytes(args.at(0), |x| b.extend_from_slice(x)) else {
            return Err(ctx.type_error("The provided value is not of type '(ArrayBuffer or ArrayBufferView)'"));
        };
    }
    if stream {
        let tail = match d.enc {
            Enc::Utf8 => incomplete_tail(&b),
            Enc::Win1252 => 0,
            _ => b.len() % 2,
        };
        *d.pending.borrow_mut() = b.split_off(b.len() - tail);
    }
    if d.fatal && d.enc == Enc::Utf8 && std::str::from_utf8(&b).is_err() {
        return Err(ctx.type_error("The encoded data was not valid for encoding utf-8"));
    }
    let mut s = match d.enc {
        Enc::Utf8 => utf8_to_js(&b),
        Enc::Win1252 => JsStr::from_utf16_vec(
            b.iter().map(|&c| if (0x80..0xA0).contains(&c) { WIN1252_HIGH[c as usize - 0x80] } else { c as u16 }).collect(),
        ),
        e => {
            let s = utf16_to_js(&b, e == Enc::Utf16Be);
            if b.len() % 2 == 1 { s.concat(&JsStr::from("\u{FFFD}")) } else { s }
        }
    };
    if !d.bom_done.get() && !s.is_empty() {
        if !d.ignore_bom && s.at(0) == 0xFEFF {
            s = s.substring(1, s.len());
        }
        d.bom_done.set(true);
    }
    if !stream {
        d.bom_done.set(false);
    }
    Ok(s.into())
}

/// `isomorphic decode`: each byte becomes one code unit.
fn atob(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let s = string_arg(ctx, args.at(0))?;
    let mut s: Vec<u8> = s.into_bytes().into_iter().filter(|b| !b" \t\n\x0C\r".contains(b)).collect();
    if s.len() % 4 == 0 {
        for _ in 0..2 {
            if s.last() == Some(&b'=') {
                s.pop();
            }
        }
    }
    if s.len() % 4 == 1 || !s.iter().all(|b| STD.contains(b)) {
        return Err(dom_exception(ctx, "InvalidCharacterError", "The string to be decoded is not correctly encoded."));
    }
    Ok(JsStr::from_latin1(base64_decode(&s)).into())
}
fn btoa(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let s = ctx.to_string(args.at(0))?;
    let bytes: Option<Vec<u8>> = s.units().iter().map(|u| u8::try_from(*u).ok()).collect();
    match bytes {
        Some(b) => Ok(base64_encode(&b, false).into()),
        None => Err(dom_exception(ctx, "InvalidCharacterError", "The string contains characters outside of the Latin1 range.")),
    }
}

pub(crate) fn install(ctx: &mut Context) {
    let (_, p) = ctx.new_class("TextEncoder", 0, |ctx, _, nt| {
        if nt.is_none() {
            return Err(ctx.type_error("Class constructor TextEncoder cannot be invoked without 'new'"));
        }
        let proto = ctx.proto_from_ctor(nt, I::ObjectP)?;
        Ok(ctx.new_host(Encoder, proto).into())
    }, I::ObjectP, None);
    ctx.def(&p, Sym::ToStringTag, "TextEncoder", CONFIG);
    ctx.getter(&p, "encoding", |_, _, _| Ok("utf-8".into()));
    ctx.method(&p, "encode", 0, |ctx, _, args| {
        let b = match args.at(0) {
            Value::Undefined => Vec::new(),
            v => utf8(&ctx.to_string(v)?),
        };
        Ok(uint8_array(ctx, b))
    });
    ctx.method(&p, "encodeInto", 2, |ctx, _, args| {
        let s = ctx.to_string(args.at(0))?;
        let text = s.to_string();
        let done = with_bytes_mut(args.at(1), |out| {
            let mut n = text.len().min(out.len());
            while !text.is_char_boundary(n) {
                n -= 1;
            }
            out[..n].copy_from_slice(&text.as_bytes()[..n]);
            (text[..n].encode_utf16().count(), n)
        });
        let Some((read, written)) = done else { return Err(ctx.type_error("destination must be a Uint8Array")) };
        let o = ctx.new_object();
        ctx.def(&o, "read", read, nw_js::ALL);
        ctx.def(&o, "written", written, nw_js::ALL);
        Ok(o.into())
    });

    let (_, p) = ctx.new_class("TextDecoder", 0, |ctx, args, nt| {
        if nt.is_none() {
            return Err(ctx.type_error("Class constructor TextDecoder cannot be invoked without 'new'"));
        }
        let label = match args.at(0) {
            Value::Undefined => "utf-8".to_string(),
            v => string_arg(ctx, v)?,
        };
        let enc = match label.trim().to_ascii_lowercase().as_str() {
            "utf-8" | "utf8" | "unicode-1-1-utf-8" => Enc::Utf8,
            "utf-16le" | "utf-16" | "ucs-2" | "utf16le" => Enc::Utf16Le,
            "utf-16be" => Enc::Utf16Be,
            "latin1" | "iso-8859-1" | "windows-1252" | "ascii" | "us-ascii" | "l1" | "cp1252" => Enc::Win1252,
            _ => return Err(ctx.range_error(&format!("The encoding label provided ('{label}') is invalid."))),
        };
        let (mut fatal, mut ignore_bom) = (false, false);
        if let Value::Object(o) = args.at(1) {
            fatal = ctx.get(o, "fatal")?.truthy();
            ignore_bom = ctx.get(o, "ignoreBOM")?.truthy();
        }
        let proto = ctx.proto_from_ctor(nt, I::ObjectP)?;
        let d = Decoder { enc, fatal, ignore_bom, pending: RefCell::default(), bom_done: Cell::new(false) };
        Ok(ctx.new_host(d, proto).into())
    }, I::ObjectP, None);
    ctx.def(&p, Sym::ToStringTag, "TextDecoder", CONFIG);
    ctx.method(&p, "decode", 0, decode);
    ctx.getter(&p, "encoding", |ctx, this, _| {
        Ok(match decoder(ctx, this)?.enc {
            Enc::Utf8 => "utf-8",
            Enc::Utf16Le => "utf-16le",
            Enc::Utf16Be => "utf-16be",
            Enc::Win1252 => "windows-1252",
        }
        .into())
    });
    ctx.getter(&p, "fatal", |ctx, this, _| Ok(decoder(ctx, this)?.fatal.into()));
    ctx.getter(&p, "ignoreBOM", |ctx, this, _| Ok(decoder(ctx, this)?.ignore_bom.into()));
    let g = ctx.global();
    ctx.methods(&g, &[("atob", 1, atob), ("btoa", 1, btoa)]);
}

/// Bytes of a string in one of Node's `Buffer` encodings.
pub fn encode_string(s: &JsStr, enc: &str) -> Vec<u8> {
    match enc {
        "utf16le" | "ucs2" | "utf-16le" | "ucs-2" => s.units().iter().flat_map(|u| u.to_le_bytes()).collect(),
        "latin1" | "binary" | "ascii" => s.units().iter().map(|u| *u as u8).collect(),
        "base64" | "base64url" => base64_decode(&s.units().iter().map(|u| u8::try_from(*u).unwrap_or(b' ')).collect::<Vec<_>>()),
        "hex" => hex_decode(&s.units().iter().map(|u| u8::try_from(*u).unwrap_or(b'x')).collect::<Vec<_>>()),
        _ => utf8(s),
    }
}
/// The reverse of [`encode_string`].
pub fn decode_bytes(b: &[u8], enc: &str) -> JsStr {
    match enc {
        "utf16le" | "ucs2" | "utf-16le" | "ucs-2" => utf16_to_js(b, false),
        "latin1" | "binary" => JsStr::from_latin1(b),
        "ascii" => JsStr::from_latin1(b.iter().map(|b| b & 127).collect::<Vec<_>>()),
        "base64" => base64_encode(b, false).into(),
        "base64url" => base64_encode(b, true).into(),
        "hex" => hex_encode(b).into(),
        _ => utf8_to_js(b),
    }
}

/// Binding for `Buffer` and other JS code.
pub(crate) fn native(ctx: &mut Context) -> JsResult<Object> {
    Ok(crate::util::functions(ctx, &[
        ("fromString", 2, |ctx, _, args| {
            let (s, enc) = (ctx.to_string(args.at(0))?, string_arg(ctx, args.at(1))?);
            Ok(uint8_array(ctx, encode_string(&s, &enc)))
        }),
        // (bytes, encoding, start, end)
        ("toString", 4, |ctx, _, args| {
            let enc = string_arg(ctx, args.at(1))?;
            let (start, end) = (ctx.to_index(args.at(2))? as usize, args.at(3).as_f64());
            let r = with_bytes(args.at(0), |b| {
                let end = end.map_or(b.len(), |e| (e.max(0.0) as usize).min(b.len()));
                decode_bytes(b.get(start..end).unwrap_or(&[]), &enc)
            });
            Ok(r.unwrap_or_else(JsStr::empty).into())
        }),
        ("byteLength", 2, |ctx, _, args| {
            let (s, enc) = (ctx.to_string(args.at(0))?, string_arg(ctx, args.at(1))?);
            Ok(match enc.as_str() {
                "utf8" => s.to_string().len(),
                _ => encode_string(&s, &enc).len(),
            }
            .into())
        }),
        ("incompleteTail", 1, |_, _, args| Ok(with_bytes(args.at(0), incomplete_tail).unwrap_or(0).into())),
        ("isUtf8", 1, |_, _, args| Ok(with_bytes(args.at(0), |b| std::str::from_utf8(b).is_ok()).unwrap_or(false).into())),
        ("compare", 2, |ctx, _, args| {
            let b = bytes_arg(ctx, args.at(1))?;
            Ok(with_bytes(args.at(0), |a| a.cmp(&b) as i32).unwrap_or(0).into())
        }),
        // (haystack, needle, from, last)
        ("indexOf", 4, |ctx, _, args| {
            let needle = bytes_arg(ctx, args.at(1))?;
            let from = ctx.to_index(args.at(2))? as usize;
            let last = args.at(3).truthy();
            let at = with_bytes(args.at(0), |b| {
                if last {
                    let end = (from + needle.len()).min(b.len());
                    return if needle.is_empty() { Some(end) } else { b[..end].windows(needle.len()).rposition(|w| w == needle) };
                }
                if from > b.len() {
                    return None;
                }
                match needle.as_slice() {
                    [] => Some(from),
                    [c] => b[from..].iter().position(|x| x == c).map(|i| i + from),
                    [c, ..] => {
                        let mut i = from;
                        while let Some(j) = b[i..].iter().position(|x| x == c) {
                            i += j;
                            if b[i..].starts_with(&needle) {
                                return Some(i);
                            }
                            i += 1;
                        }
                        None
                    }
                }
            });
            Ok(at.flatten().map_or(Value::Int(-1), Value::from))
        }),
        // (target, value bytes, start, end)
        ("fill", 4, |ctx, _, args| {
            let v = bytes_arg(ctx, args.at(1))?;
            let (start, end) = (ctx.to_index(args.at(2))? as usize, ctx.to_index(args.at(3))? as usize);
            with_bytes_mut(args.at(0), |b| {
                let end = end.min(b.len());
                if start < end && !v.is_empty() {
                    b[start..end].iter_mut().zip(v.iter().cycle()).for_each(|(b, v)| *b = *v);
                }
            });
            Ok(Value::Undefined)
        }),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codecs() {
        for (s, b) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v")] {
            assert_eq!(base64_encode(s.as_bytes(), false), b);
            assert_eq!(base64_decode(b.as_bytes()), s.as_bytes());
        }
        assert_eq!(base64_encode(&[0xFB, 0xFF], true), "-_8");
        assert_eq!(hex_decode(b"0aFFzz"), [10, 255]);
        assert_eq!(incomplete_tail("é€".as_bytes()), 0);
        assert_eq!(incomplete_tail(&"€".as_bytes()[..2]), 2);
        assert_eq!(incomplete_tail(&[b'a', 0xF0]), 1);
        assert_eq!(incomplete_tail(&[0xFF]), 0);
    }
}
