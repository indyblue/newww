//! Properties that mirror content attributes, described in a small table language.

use crate::bind::*;
use crate::shared::*;
use nw_js::{Args, Context, Object, Value};

/// Keywords that several attributes share.
const LISTS: &[(&str, &str)] = &[
    (
        "@referrer",
        "no-referrer,no-referrer-when-downgrade,same-origin,origin,strict-origin,origin-when-cross-origin,strict-origin-when-cross-origin,unsafe-url",
    ),
    ("@enctype", "application/x-www-form-urlencoded,multipart/form-data,text/plain"),
];

/// Defines reflecting accessors on `proto`. Each word is `kind:property[=attribute][~default]`;
/// the attribute defaults to the lower-cased property name. Kinds:
/// - `s` string, `o` string or null, `u` URL (resolved when read), `b` boolean
/// - `i` integer, `l` integer that scripts cannot set below zero, `f` number
/// - `n` non-negative integer, `p` one that scripts cannot set to zero, both with `~default|least|most` if limited
/// - `e` keyword: `~other|missing|words`, what it reads as when unknown and when there is none, and the known words.
///   `c` is the same, but null when missing.
pub fn define(ctx: &mut Context, proto: &Object, spec: &str) {
    for word in spec.split_ascii_whitespace() {
        let (kind, rest) = word.split_once(':').expect("kind:name");
        let (rest, default) = rest.split_once('~').unwrap_or((rest, ""));
        let (name, attr) = match rest.split_once('=') {
            Some((n, a)) => (n, a.to_owned()),
            None => (rest, rest.to_ascii_lowercase()),
        };
        let (get, set): (nw_js::function::NativeDataFn, nw_js::function::NativeDataFn) = match kind {
            "s" => (get_string, set_string),
            "o" => (get_nullable, set_nullable),
            "u" => (get_url, set_string),
            "b" => (get_bool, set_bool),
            "i" | "l" | "n" | "p" => (get_int, set_int),
            "f" => (get_float, set_number),
            "e" => (get_keyword, set_string),
            "c" => (get_keyword, set_nullable),
            _ => panic!("reflect kind {kind}"),
        };
        let mut data = vec![js_str(&attr)];
        if let "e" | "c" = kind {
            let mut parts = default.splitn(3, '|');
            let mut part = || parts.next().unwrap_or("");
            let (other, missing, words) = (part(), part(), part());
            let words = LISTS.iter().find(|l| l.0 == words).map_or(words, |l| l.1);
            data.extend([js_str(other), if kind == "c" { Value::Null } else { js_str(missing) }, js_str(words)]);
        } else {
            let mut limits = default.split('|').map(|n| n.parse().unwrap_or(0.0));
            let (default, least, most) = (limits.next().unwrap_or(0.0), limits.next(), limits.next());
            let least = least.unwrap_or(match kind {
                "i" => f64::NEG_INFINITY,
                "p" => 1.0,
                _ => 0.0,
            });
            data.extend([default.into(), least.into(), most.unwrap_or(f64::INFINITY).into(), js_str(kind)]);
        }
        data_accessor(ctx, proto, name, get, Some(set), data);
    }
}

fn name(data: &[Value]) -> String {
    data[0].as_str().unwrap().to_string()
}
fn read(ctx: &mut Context, this: &Value, data: &[Value]) -> nw_js::JsResult<Option<String>> {
    let h = this_element(ctx, this)?;
    Ok(h.s.attr(h.id, &name(data)))
}
fn write(ctx: &mut Context, this: &Value, data: &[Value], v: Option<&str>) -> R {
    let h = this_element(ctx, this)?;
    h.s.set_attr(ctx, h.id, &name(data), v);
    Ok(U)
}

fn get_string(ctx: &mut Context, this: &Value, _: &[Value], data: &[Value]) -> R {
    Ok(js_str(&read(ctx, this, data)?.unwrap_or_default()))
}
fn set_string(ctx: &mut Context, this: &Value, args: &[Value], data: &[Value]) -> R {
    let v = string(ctx, args.at(0))?;
    write(ctx, this, data, Some(&v))
}
fn get_nullable(ctx: &mut Context, this: &Value, _: &[Value], data: &[Value]) -> R {
    Ok(read(ctx, this, data)?.map_or(Value::Null, |v| js_str(&v)))
}
fn set_nullable(ctx: &mut Context, this: &Value, args: &[Value], data: &[Value]) -> R {
    if args.at(0).is_nullish() {
        return write(ctx, this, data, None);
    }
    set_string(ctx, this, args, data)
}
fn get_url(ctx: &mut Context, this: &Value, _: &[Value], data: &[Value]) -> R {
    let Some(v) = read(ctx, this, data)? else { return Ok(js_str("")) };
    let h = this_element(ctx, this)?;
    Ok(js_str(&h.s.resolve_at(h.id, &v)))
}
fn get_bool(ctx: &mut Context, this: &Value, _: &[Value], data: &[Value]) -> R {
    Ok(read(ctx, this, data)?.is_some().into())
}
fn set_bool(ctx: &mut Context, this: &Value, args: &[Value], data: &[Value]) -> R {
    write(ctx, this, data, args.at(0).truthy().then_some(""))
}
/// "Rules for parsing integers": leading spaces, a sign, digits, then anything.
pub fn parse_int(s: &str) -> Option<i64> {
    let s = s.trim_start_matches(|c: char| c.is_ascii_whitespace());
    let end = s.char_indices().find(|(i, c)| !(c.is_ascii_digit() || *i == 0 && matches!(c, '-' | '+'))).map_or(s.len(), |(i, _)| i);
    s[..end].parse().ok()
}
/// The numbers of an entry: default, least and most.
fn limits(data: &[Value]) -> [f64; 3] {
    [1, 2, 3].map(|i| data[i].as_f64().unwrap_or(0.0))
}
fn get_int(ctx: &mut Context, this: &Value, _: &[Value], data: &[Value]) -> R {
    let [default, least, most] = limits(data);
    let n = read(ctx, this, data)?.and_then(|v| parse_int(&v)).map(|n| n as f64);
    let n = if most.is_finite() {
        // Out of these limits is as good as the nearest one inside.
        n.filter(|n| *n >= 0.0).map(|n| n.clamp(least, most))
    } else {
        n.filter(|n| (least.max(i32::MIN as f64)..=i32::MAX as f64).contains(n))
    };
    Ok(Value::num(n.unwrap_or(default)))
}
fn set_int(ctx: &mut Context, this: &Value, args: &[Value], data: &[Value]) -> R {
    let [default, least, most] = limits(data);
    let kind = data[4].as_str().unwrap().to_string();
    let v = u32_arg(ctx, args, 0)? as i32;
    let n = if matches!(kind.as_str(), "i" | "l") { v as f64 } else { v as u32 as f64 };
    if kind == "l" && n < 0.0 || kind == "p" && n == 0.0 {
        return Err(exception(ctx, "IndexSizeError", &format!("The value provided ({n}) is out of range.")));
    }
    // Too large for the attribute, or nothing it can be.
    let fits = matches!(kind.as_str(), "i" | "l") || n <= i32::MAX as f64 && (n >= least || most.is_finite());
    write(ctx, this, data, Some(&nw_js::convert::number_to_string(if fits { n } else { default })))
}
fn get_float(ctx: &mut Context, this: &Value, _: &[Value], data: &[Value]) -> R {
    let n = read(ctx, this, data)?.and_then(|v| v.trim().parse::<f64>().ok()).filter(|n| n.is_finite());
    Ok(Value::num(n.unwrap_or(data[1].as_f64().unwrap_or(0.0))))
}
fn set_number(ctx: &mut Context, this: &Value, args: &[Value], data: &[Value]) -> R {
    let n = num(ctx, args.at(0))?;
    write(ctx, this, data, Some(&nw_js::convert::number_to_string(n)))
}
fn get_keyword(ctx: &mut Context, this: &Value, _: &[Value], data: &[Value]) -> R {
    let Some(v) = read(ctx, this, data)? else { return Ok(data[2].clone()) };
    let words = data[3].as_str().unwrap().to_string();
    Ok(words.split(',').find(|w| w.eq_ignore_ascii_case(&v)).map_or_else(|| data[1].clone(), js_str))
}
