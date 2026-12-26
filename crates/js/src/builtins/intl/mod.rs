//! `Intl` (ECMA-402) for some sixty locales, with data from CLDR.

mod case;
mod collate;
mod data;
mod date;
mod display;
mod duration;
mod list;
mod locale;
mod number;
mod plural;
mod relative;
mod segment;
mod skeleton;

use crate::function::{NativeCtor, NativeDataFn, NativeFn};
use crate::*;
use std::rc::Rc;

pub(super) use case::prepare_case;
pub(super) use collate::locale_compare;
pub(super) use date::{Moment, date_to_locale_string};
pub(super) use duration::duration_to_locale_string;
pub use locale::default_locale;
pub(super) use number::number_to_locale_string;

pub(super) fn create(ctx: &mut Context) -> Object {
    let intl = ctx.new_object();
    ctx.realm.set_intr(I::Intl, &intl);
    ctx.def(&intl, Sym::ToStringTag, "Intl", CONFIG);
    ctx.method(&intl, "getCanonicalLocales", 1, |ctx, _, a| {
        let l = locale::locale_list(ctx, a.at(0))?;
        Ok(ctx.new_array(l.into_iter().map(|t| t.to_string().into()).collect()).into())
    });
    ctx.method(&intl, "supportedValuesOf", 1, display::supported_values);
    collate::init(ctx, &intl);
    date::init(ctx, &intl);
    display::init(ctx, &intl);
    duration::init(ctx, &intl);
    list::init(ctx, &intl);
    locale::init(ctx, &intl);
    number::init(ctx, &intl);
    plural::init(ctx, &intl);
    relative::init(ctx, &intl);
    segment::init(ctx, &intl);
    intl
}

/// Makes a class with its prototype. All but `Locale` tell which locales they support.
fn class(
    ctx: &mut Context,
    intl: &Object,
    name: &str,
    id: I,
    (len, ctor): (u32, NativeCtor),
    methods: &[(&str, u32, NativeFn)],
) -> Object {
    let proto = Object::new(Kind::Ordinary, Some(ctx.intr(I::ObjectP)));
    ctx.realm.set_intr(id, &proto);
    let ctor = ctx.new_ctor(name, len, ctor);
    ctx.link_class(&ctor, &proto);
    ctx.def(intl, name, &ctor, HIDDEN);
    ctx.methods(&proto, methods);
    ctx.def(&proto, Sym::ToStringTag, format!("Intl.{name}"), CONFIG);
    if id != I::IntlLocaleP {
        ctx.method(&ctor, "supportedLocalesOf", 1, |ctx, _, a| locale::supported(ctx, a.at(0), a.at(1)));
    }
    proto
}

/// Formatted output as (type, text) pairs, as `formatToParts` reports them.
type Parts = Vec<(&'static str, String)>;

fn join(p: &Parts) -> String {
    p.iter().map(|p| p.1.as_str()).collect()
}
fn record(ctx: &Context, fields: Vec<(&str, Value)>) -> Value {
    let o = ctx.new_object();
    for (k, v) in fields {
        ctx.def(&o, k, v, ALL);
    }
    o.into()
}
fn parts_array(ctx: &Context, parts: &Parts) -> Value {
    let list = parts.iter().map(|(t, v)| record(ctx, vec![("type", (*t).into()), ("value", v.into())]));
    ctx.new_array(list.collect()).into()
}
/// Parts of a range, each with where it comes from: `startRange`, `endRange` or `shared`.
type RangeParts = Vec<(&'static str, String, &'static str)>;

fn range_array(ctx: &Context, parts: RangeParts) -> Value {
    let part = |(t, v, s): (&'static str, String, &'static str)| {
        record(ctx, vec![("type", t.into()), ("value", v.into()), ("source", s.into())])
    };
    ctx.new_array(parts.into_iter().map(part).collect()).into()
}
/// Puts texts or parts in the places `{0}` and `{1}` of a pattern.
fn fill(pattern: &str, literal: &'static str, args: [Parts; 2]) -> Parts {
    let mut args = args.map(Some);
    let mut out: Parts = Vec::new();
    let mut rest = pattern;
    while let Some(i) = rest.find('{') {
        if i > 0 {
            out.push((literal, rest[..i].into()));
        }
        out.extend(args[(rest.as_bytes()[i + 1] == b'1') as usize].take().unwrap_or_default());
        rest = &rest[i + 3..];
    }
    if !rest.is_empty() {
        out.push((literal, rest.into()));
    }
    out
}

impl From<&String> for Value {
    fn from(s: &String) -> Value {
        Value::str(s)
    }
}

fn instance(ctx: &mut Context, nt: Option<&Object>, id: I, host: impl Host) -> JsResult<Value> {
    let proto = ctx.proto_from_ctor(nt, id)?;
    Ok(ctx.new_host(host, proto).into())
}
fn require_new(ctx: &mut Context, nt: Option<&Object>) -> JsResult<()> {
    if nt.is_none() {
        return Err(ctx.type_error("Constructor requires 'new'"));
    }
    Ok(())
}
fn this_host<'a, T: Host>(ctx: &mut Context, this: &'a Value) -> JsResult<&'a T> {
    match this.as_object().and_then(|o| o.host::<T>()) {
        Some(h) => Ok(h),
        None => Err(ctx.type_error("Method called on incompatible receiver")),
    }
}

/// Holds the function that a getter such as `format` returns, once made.
#[derive(Default)]
struct Bound(std::cell::OnceCell<Value>);
impl Bound {
    /// A function tied to a formatter, so it can be passed around on its own.
    fn get(&self, ctx: &Context, this: &Value, len: u32, f: NativeDataFn) -> Value {
        self.0.get_or_init(|| ctx.new_data_function("", len, f, vec![this.clone()]).into()).clone()
    }
    fn trace(&self, t: &mut heap::Tracer) {
        self.0.get().and_then(Value::as_object).iter().for_each(|o| t.object(o));
    }
}

// ---------------------------------------------------------------- options

fn options(ctx: &mut Context, v: &Value) -> JsResult<Option<Object>> {
    if v.is_undefined() { Ok(None) } else { ctx.to_object(v).map(Some) }
}
/// As newer classes have it: options must be an object.
fn options_object(ctx: &mut Context, v: &Value) -> JsResult<Option<Object>> {
    match v {
        Value::Undefined => Ok(None),
        Value::Object(o) => Ok(Some(o.clone())),
        _ => Err(ctx.type_error("Options must be an object")),
    }
}
fn option(ctx: &mut Context, o: &Option<Object>, name: &str) -> JsResult<Value> {
    match o {
        Some(o) => ctx.get(o, name),
        None => Ok(Value::Undefined),
    }
}
fn out_of_range(ctx: &mut Context, name: &str, value: &str) -> Value {
    ctx.range_error(&format!("Value {value} out of range for Intl options property {name}"))
}
/// String option; an empty `allowed` accepts anything.
fn string_option(ctx: &mut Context, o: &Option<Object>, name: &str, allowed: &[&str]) -> JsResult<Option<String>> {
    let v = option(ctx, o, name)?;
    if v.is_undefined() {
        return Ok(None);
    }
    let s = ctx.to_string(&v)?.to_string();
    if !allowed.is_empty() && !allowed.contains(&s.as_str()) {
        return Err(out_of_range(ctx, name, &s));
    }
    Ok(Some(s))
}
/// One of a few values, if given.
fn pick(ctx: &mut Context, o: &Option<Object>, name: &str, allowed: &[&'static str]) -> JsResult<Option<&'static str>> {
    let v = string_option(ctx, o, name, allowed)?;
    Ok(v.and_then(|v| allowed.iter().find(|a| **a == v).copied()))
}
fn choice(ctx: &mut Context, o: &Option<Object>, name: &str, allowed: &[&'static str], default: &'static str) -> JsResult<&'static str> {
    Ok(pick(ctx, o, name, allowed)?.unwrap_or(default))
}
fn bool_option(ctx: &mut Context, o: &Option<Object>, name: &str) -> JsResult<Option<bool>> {
    let v = option(ctx, o, name)?;
    Ok(if v.is_undefined() { None } else { Some(v.truthy()) })
}
/// DefaultNumberOption
fn in_range(ctx: &mut Context, v: &Value, name: &str, min: u32, max: u32) -> JsResult<Option<u32>> {
    if v.is_undefined() {
        return Ok(None);
    }
    let n = ctx.to_number(v)?;
    if !(min as f64..=max as f64).contains(&n) {
        return Err(ctx.range_error(&format!("{name} value is out of range")));
    }
    Ok(Some(n as u32))
}
fn number_option(ctx: &mut Context, o: &Option<Object>, name: &str, min: u32, max: u32) -> JsResult<Option<u32>> {
    let v = option(ctx, o, name)?;
    in_range(ctx, &v, name, min, max)
}

/// Reads the option `numberingSystem`.
fn numbers_wish(ctx: &mut Context, o: &Option<Object>) -> JsResult<locale::Wish> {
    let option = string_option(ctx, o, "numberingSystem", &[])?;
    if let Some(s) = option.as_ref().filter(|s| !locale::is_type(s)) {
        return Err(out_of_range(ctx, "numberingSystem", s));
    }
    Ok(locale::Wish { key: "nu", option, valid: number::is_numbering_system })
}
