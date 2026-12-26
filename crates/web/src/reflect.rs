//! Properties that mirror content attributes, described in a small table language.

use crate::bind::*;
use crate::shared::*;
use nw_js::{Args, Context, Object, Value};

/// Defines reflecting accessors on `proto`. Each word is `kind:property[=attribute][~default]`;
/// the attribute defaults to the lower-cased property name. Kinds:
/// - `s` string, `o` string or null, `u` URL (resolved when read), `b` boolean
/// - `i` integer, `n` non-negative integer, `f` number
/// - `e` lower-cased keyword with a default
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
            "i" | "n" => (get_int, set_number),
            "f" => (get_float, set_number),
            "e" => (get_keyword, set_string),
            _ => panic!("reflect kind {kind}"),
        };
        let default = if default.parse::<f64>().is_ok() { Value::num(default.parse().unwrap()) } else { js_str(default) };
        data_accessor(ctx, proto, name, get, Some(set), vec![js_str(&attr), default]);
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
    let s = &this_element(ctx, this)?.s;
    Ok(js_str(&s.resolve_url(&v)))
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
fn get_int(ctx: &mut Context, this: &Value, _: &[Value], data: &[Value]) -> R {
    let n = read(ctx, this, data)?.and_then(|v| parse_int(&v)).and_then(|n| i32::try_from(n).ok());
    Ok(n.map_or_else(|| Value::num(data[1].as_f64().unwrap_or(0.0)), Value::Int))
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
    Ok(match read(ctx, this, data)?.filter(|v| !v.is_empty()) {
        Some(v) => js_str(&v.to_ascii_lowercase()),
        None => data[1].clone(),
    })
}
