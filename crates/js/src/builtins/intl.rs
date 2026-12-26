//! A small `Intl` with en-US behaviour: enough for typical application code, not ECMA-402.
//! Other locales format like en-US, except for the date order of a few common ones.

use super::date::{DAYS, Fields, MONTHS, fields, now};
use super::string::lower;
use super::tz::{LocalType, Zone, gmt_name};
use crate::convert::shortest_digits;
use crate::function::{NativeCtor, NativeDataFn, NativeFn};
use crate::*;
use num_bigint::Sign;
use nw_regexp::unicode::{self, Normalization};
use std::cell::Cell;
use std::cmp::Ordering;
use std::rc::Rc;
use unicode_segmentation::UnicodeSegmentation;

pub(super) fn create(ctx: &mut Context) -> Object {
    let intl = ctx.new_object();
    ctx.realm.set_intr(I::Intl, &intl);
    ctx.def(&intl, Sym::ToStringTag, "Intl", CONFIG);
    ctx.method(&intl, "getCanonicalLocales", 1, |ctx, _, a| {
        let l = locale_list(ctx, a.at(0))?;
        Ok(ctx.new_array(l.into_iter().map(Value::from).collect()).into())
    });

    let class = |ctx: &Context, name: &str, id: I, ctor: NativeCtor, methods: &[(&str, u32, NativeFn)]| {
        let proto = Object::new(Kind::Ordinary, Some(ctx.intr(I::ObjectP)));
        ctx.realm.set_intr(id, &proto);
        let ctor = ctx.new_ctor(name, 0, ctor);
        ctx.link_class(&ctor, &proto);
        ctx.def(&intl, name, &ctor, HIDDEN);
        ctx.methods(&proto, methods);
        ctx.def(&proto, Sym::ToStringTag, format!("Intl.{name}"), CONFIG);
        ctx.method(&ctor, "supportedLocalesOf", 1, |ctx, _, a| {
            let l = locale_list(ctx, a.at(0))?;
            let l = l.into_iter().filter(|l| l.split('-').next() == Some("en"));
            Ok(ctx.new_array(l.map(Value::from).collect()).into())
        });
        proto
    };
    let p = class(
        ctx,
        "NumberFormat",
        I::IntlNumberFormatP,
        |ctx, a, nt| {
            let f = NumberFormat::new(ctx, a.at(0), a.at(1))?;
            instance(ctx, nt, I::IntlNumberFormatP, f)
        },
        &[
            ("formatToParts", 1, |ctx, t, a| {
                let f = this_host::<NumberFormat>(ctx, t)?;
                let n = Num::from_value(ctx, a.at(0))?;
                Ok(parts_array(ctx, &f.parts(&n)))
            }),
            ("formatRange", 2, |ctx, t, a| {
                let f = this_host::<NumberFormat>(ctx, t)?;
                let x = join(&f.parts(&Num::from_value(ctx, a.at(0))?));
                let y = join(&f.parts(&Num::from_value(ctx, a.at(1))?));
                Ok(if x == y { format!("~{x}") } else { format!("{x}\u{2013}{y}") }.into())
            }),
            ("resolvedOptions", 0, number_options),
        ],
    );
    ctx.getter(&p, "format", |ctx, t, _| {
        this_host::<NumberFormat>(ctx, t)?;
        Ok(bound(ctx, t, 1, |ctx, _, a, d| {
            let f = this_host::<NumberFormat>(ctx, &d[0])?;
            let n = Num::from_value(ctx, a.at(0))?;
            Ok(join(&f.parts(&n)).into())
        }))
    });
    let p = class(
        ctx,
        "DateTimeFormat",
        I::IntlDateTimeFormatP,
        |ctx, a, nt| {
            let f = DateFormat::new(ctx, a.at(0), a.at(1), (true, true), (true, false))?;
            instance(ctx, nt, I::IntlDateTimeFormatP, f)
        },
        &[
            ("formatToParts", 1, |ctx, t, a| {
                let f = this_host::<DateFormat>(ctx, t)?;
                let t = date_arg(ctx, a.at(0))?;
                Ok(parts_array(ctx, &f.parts(t)))
            }),
            ("formatRange", 2, |ctx, t, a| {
                let f = this_host::<DateFormat>(ctx, t)?;
                if a.at(0).is_undefined() || a.at(1).is_undefined() {
                    return Err(ctx.type_error("startDate or endDate cannot be undefined"));
                }
                let x = join(&f.parts(date_arg(ctx, a.at(0))?));
                let y = join(&f.parts(date_arg(ctx, a.at(1))?));
                Ok(if x == y { x } else { format!("{x} \u{2013} {y}") }.into())
            }),
            ("resolvedOptions", 0, date_options),
        ],
    );
    ctx.getter(&p, "format", |ctx, t, _| {
        this_host::<DateFormat>(ctx, t)?;
        Ok(bound(ctx, t, 1, |ctx, _, a, d| {
            let f = this_host::<DateFormat>(ctx, &d[0])?;
            let t = date_arg(ctx, a.at(0))?;
            Ok(join(&f.parts(t)).into())
        }))
    });
    let p = class(
        ctx,
        "Collator",
        I::IntlCollatorP,
        |ctx, a, nt| {
            let c = Collator::new(ctx, a.at(0), a.at(1))?;
            instance(ctx, nt, I::IntlCollatorP, c)
        },
        &[("resolvedOptions", 0, |ctx, t, _| {
            let c = this_host::<Collator>(ctx, t)?;
            Ok(record(
                ctx,
                vec![
                    ("locale", c.locale.as_str().into()),
                    ("usage", c.usage.as_str().into()),
                    ("sensitivity", c.sensitivity.as_str().into()),
                    ("ignorePunctuation", c.ignore_punctuation.into()),
                    ("collation", "default".into()),
                    ("numeric", c.numeric.into()),
                    ("caseFirst", if c.upper_first { "upper" } else { "false" }.into()),
                ],
            ))
        })],
    );
    ctx.getter(&p, "compare", |ctx, t, _| {
        this_host::<Collator>(ctx, t)?;
        Ok(bound(ctx, t, 2, |ctx, _, a, d| {
            let c = this_host::<Collator>(ctx, &d[0])?;
            let (x, y) = (ctx.to_string(a.at(0))?, ctx.to_string(a.at(1))?);
            Ok((c.compare(&x, &y) as i32).into())
        }))
    });
    class(
        ctx,
        "PluralRules",
        I::IntlPluralRulesP,
        |ctx, a, nt| {
            require_new(ctx, nt)?;
            let o = options(ctx, a.at(1))?;
            let ordinal = choice(ctx, &o, "type", &["cardinal", "ordinal"], "cardinal")? == "ordinal";
            let digits = NumberFormat::new(ctx, a.at(0), a.at(1))?;
            instance(ctx, nt, I::IntlPluralRulesP, PluralRules { ordinal, digits })
        },
        &[
            ("select", 1, |ctx, t, a| {
                let p = this_host::<PluralRules>(ctx, t)?;
                let n = ctx.to_number(a.at(0))?;
                Ok(p.select(n).into())
            }),
            ("resolvedOptions", 0, |ctx, t, _| {
                let p = this_host::<PluralRules>(ctx, t)?;
                let names: &[&str] = if p.ordinal { &["few", "one", "two", "other"] } else { &["one", "other"] };
                let names = ctx.new_array(names.iter().map(|&n| n.into()).collect());
                Ok(record(
                    ctx,
                    vec![
                        ("locale", p.digits.locale.as_str().into()),
                        ("type", if p.ordinal { "ordinal" } else { "cardinal" }.into()),
                        ("minimumIntegerDigits", p.digits.min_int.into()),
                        ("minimumFractionDigits", p.digits.frac.0.into()),
                        ("maximumFractionDigits", p.digits.frac.1.into()),
                        ("pluralCategories", names.into()),
                    ],
                ))
            }),
        ],
    );
    class(
        ctx,
        "RelativeTimeFormat",
        I::IntlRelativeTimeFormatP,
        |ctx, a, nt| {
            require_new(ctx, nt)?;
            let locale = resolve_locale(ctx, a.at(0))?;
            let o = options(ctx, a.at(1))?;
            let style = choice(ctx, &o, "style", &["long", "short", "narrow"], "long")?;
            let auto = choice(ctx, &o, "numeric", &["always", "auto"], "always")? == "auto";
            instance(ctx, nt, I::IntlRelativeTimeFormatP, RelativeFormat { locale, style, auto })
        },
        &[
            ("format", 2, |ctx, t, a| Ok(join(&relative_parts(ctx, t, a)?).into())),
            ("formatToParts", 2, |ctx, t, a| {
                let p = relative_parts(ctx, t, a)?;
                Ok(parts_array(ctx, &p))
            }),
            ("resolvedOptions", 0, |ctx, t, _| {
                let f = this_host::<RelativeFormat>(ctx, t)?;
                Ok(record(
                    ctx,
                    vec![
                        ("locale", f.locale.as_str().into()),
                        ("style", f.style.as_str().into()),
                        ("numeric", if f.auto { "auto" } else { "always" }.into()),
                        ("numberingSystem", "latn".into()),
                    ],
                ))
            }),
        ],
    );
    class(
        ctx,
        "ListFormat",
        I::IntlListFormatP,
        |ctx, a, nt| {
            require_new(ctx, nt)?;
            let locale = resolve_locale(ctx, a.at(0))?;
            let o = options(ctx, a.at(1))?;
            let ty = choice(ctx, &o, "type", &["conjunction", "disjunction", "unit"], "conjunction")?;
            let style = choice(ctx, &o, "style", &["long", "short", "narrow"], "long")?;
            instance(ctx, nt, I::IntlListFormatP, ListFormat { locale, ty, style })
        },
        &[
            ("format", 1, |ctx, t, a| Ok(join(&list_parts(ctx, t, a)?).into())),
            ("formatToParts", 1, |ctx, t, a| {
                let p = list_parts(ctx, t, a)?;
                Ok(parts_array(ctx, &p))
            }),
            ("resolvedOptions", 0, |ctx, t, _| {
                let f = this_host::<ListFormat>(ctx, t)?;
                Ok(record(
                    ctx,
                    vec![
                        ("locale", f.locale.as_str().into()),
                        ("type", f.ty.as_str().into()),
                        ("style", f.style.as_str().into()),
                    ],
                ))
            }),
        ],
    );
    class(
        ctx,
        "Segmenter",
        I::IntlSegmenterP,
        |ctx, a, nt| {
            require_new(ctx, nt)?;
            let locale = resolve_locale(ctx, a.at(0))?;
            let o = options(ctx, a.at(1))?;
            let granularity = choice(ctx, &o, "granularity", &["grapheme", "word", "sentence"], "grapheme")?;
            instance(ctx, nt, I::IntlSegmenterP, Segmenter { locale, granularity })
        },
        &[
            ("segment", 1, |ctx, t, a| {
                let f = this_host::<Segmenter>(ctx, t)?;
                let s = ctx.to_string(a.at(0))?;
                let segments = Segments::new(s, &f.granularity);
                Ok(ctx.new_host(segments, ctx.intr(I::IntlSegmentsP)).into())
            }),
            ("resolvedOptions", 0, |ctx, t, _| {
                let f = this_host::<Segmenter>(ctx, t)?;
                let fields =
                    vec![("locale", f.locale.as_str().into()), ("granularity", f.granularity.as_str().into())];
                Ok(record(ctx, fields))
            }),
        ],
    );
    let segments = Object::new(Kind::Ordinary, Some(ctx.intr(I::ObjectP)));
    ctx.realm.set_intr(I::IntlSegmentsP, &segments);
    ctx.method(&segments, "containing", 1, |ctx, t, a| {
        let s = this_host::<Segments>(ctx, t)?;
        let i = ctx.to_integer(a.at(0))?;
        if i < 0.0 || i >= s.text.len() as f64 {
            return Ok(Value::Undefined);
        }
        Ok(s.get(ctx, s.ends.partition_point(|&(end, _)| end as f64 <= i)))
    });
    ctx.method(&segments, Sym::Iterator, 0, |ctx, t, _| {
        this_host::<Segments>(ctx, t)?;
        let it = SegmentIterator { segments: t.clone(), next: Cell::new(0) };
        Ok(ctx.new_host(it, ctx.intr(I::IntlSegmentIteratorP)).into())
    });
    let it = Object::new(Kind::Ordinary, Some(ctx.intr(I::IteratorP)));
    ctx.realm.set_intr(I::IntlSegmentIteratorP, &it);
    ctx.method(&it, "next", 0, |ctx, t, _| {
        let it = this_host::<SegmentIterator>(ctx, t)?;
        let s = this_host::<Segments>(ctx, &it.segments)?;
        let i = it.next.get();
        if i == s.ends.len() {
            return Ok(ctx.iter_result(Value::Undefined, true).into());
        }
        it.next.set(i + 1);
        Ok(ctx.iter_result(s.get(ctx, i), false).into())
    });
    ctx.def(&it, Sym::ToStringTag, "Segmenter String Iterator", CONFIG);
    intl
}

// ---------------------------------------------------------------- shared helpers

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
/// Function tied to a formatter, so it can be passed around on its own.
fn bound(ctx: &Context, this: &Value, len: u32, f: NativeDataFn) -> Value {
    ctx.new_data_function("", len, f, vec![this.clone()]).into()
}

fn locale_list(ctx: &mut Context, v: &Value) -> JsResult<Vec<String>> {
    let list = match v {
        Value::Undefined => return Ok(Vec::new()),
        Value::String(_) => vec![v.clone()],
        v => {
            let o = ctx.to_object(v)?;
            ctx.list_from_array_like(&o.into())?
        }
    };
    let mut out = Vec::new();
    for v in list {
        if !v.is_string() && !v.is_object() {
            return Err(ctx.type_error("Incorrect locale information provided"));
        }
        let s = ctx.to_string(&v)?.to_string();
        let mut parts = s.split('-');
        let language = parts.next().unwrap_or("");
        let valid = matches!(language.len(), 2..=8)
            && language.bytes().all(|c| c.is_ascii_alphabetic())
            && s.split('-').all(|p| matches!(p.len(), 1..=8) && p.bytes().all(|c| c.is_ascii_alphanumeric()));
        if !valid {
            return Err(ctx.range_error(&format!("Incorrect locale information provided: {s}")));
        }
        let mut tag = language.to_ascii_lowercase();
        let mut extension = false;
        for p in parts {
            extension |= p.len() == 1;
            tag.push('-');
            tag += &match p.len() {
                2 if !extension => p.to_ascii_uppercase(),
                4 if !extension => format!("{}{}", p[..1].to_ascii_uppercase(), p[1..].to_ascii_lowercase()),
                _ => p.to_ascii_lowercase(),
            };
        }
        if !out.contains(&tag) {
            out.push(tag);
        }
    }
    Ok(out)
}

/// The first requested locale we have any support for.
fn resolve_locale(ctx: &mut Context, v: &Value) -> JsResult<String> {
    let list = locale_list(ctx, v)?;
    let known = |l: &&String| matches!(l.split('-').next(), Some("en" | "sv"));
    Ok(list.iter().find(known).map_or("en-US".into(), |l| l.split("-u-").next().unwrap_or(l).into()))
}

fn options(ctx: &mut Context, v: &Value) -> JsResult<Option<Object>> {
    if v.is_undefined() { Ok(None) } else { ctx.to_object(v).map(Some) }
}
/// String option; an empty `allowed` accepts anything.
fn string_option(ctx: &mut Context, o: &Option<Object>, name: &str, allowed: &[&str]) -> JsResult<Option<String>> {
    let Some(o) = o else { return Ok(None) };
    let v = ctx.get(o, name)?;
    if v.is_undefined() {
        return Ok(None);
    }
    let s = ctx.to_string(&v)?.to_string();
    if !allowed.is_empty() && !allowed.contains(&s.as_str()) {
        return Err(ctx.range_error(&format!("Value {s} out of range for Intl options property {name}")));
    }
    Ok(Some(s))
}
fn choice(ctx: &mut Context, o: &Option<Object>, name: &str, allowed: &[&str], default: &str) -> JsResult<String> {
    Ok(string_option(ctx, o, name, allowed)?.unwrap_or_else(|| default.into()))
}
fn bool_option(ctx: &mut Context, o: &Option<Object>, name: &str) -> JsResult<Option<bool>> {
    let Some(o) = o else { return Ok(None) };
    let v = ctx.get(o, name)?;
    Ok(if v.is_undefined() { None } else { Some(v.truthy()) })
}
fn number_option(ctx: &mut Context, o: &Option<Object>, name: &str, min: u32, max: u32) -> JsResult<Option<u32>> {
    let Some(o) = o else { return Ok(None) };
    let v = ctx.get(o, name)?;
    if v.is_undefined() {
        return Ok(None);
    }
    let n = ctx.to_number(&v)?;
    if !(min as f64..=max as f64).contains(&n) {
        return Err(ctx.range_error(&format!("{name} value is out of range")));
    }
    Ok(Some(n as u32))
}

// ---------------------------------------------------------------- numbers

/// A decimal number: `0.d1d2d3... * 10^exp`, without leading zeros. Zero has no digits.
#[derive(Clone)]
struct Decimal {
    digits: Vec<u8>,
    exp: i32,
}
impl Decimal {
    /// Keeps `n` digits (possibly negative), rounding halves up.
    fn round(&mut self, n: i32) {
        if n >= self.digits.len() as i32 {
            return;
        }
        let up = n >= 0 && self.digits[n as usize] >= b'5';
        self.digits.truncate(n.max(0) as usize);
        if up {
            while self.digits.last() == Some(&b'9') {
                self.digits.pop();
            }
            match self.digits.last_mut() {
                Some(d) => *d += 1,
                None => {
                    self.digits.push(b'1');
                    self.exp += 1;
                }
            }
        }
        while self.digits.last() == Some(&b'0') {
            self.digits.pop();
        }
    }
    fn digit(&self, i: i32) -> char {
        if i < 0 { '0' } else { self.digits.get(i as usize).map_or('0', |&d| d as char) }
    }
    /// Integer digits, at least `min`.
    fn integer(&self, min: u32) -> String {
        let n = if self.digits.is_empty() { 0 } else { self.exp.max(0) };
        let s: String = (0..n).map(|i| self.digit(i)).collect();
        format!("{s:0>width$}", width = min as usize)
    }
    fn fraction_len(&self) -> i32 {
        if self.digits.is_empty() { 0 } else { (self.digits.len() as i32 - self.exp).max(0) }
    }
    fn fraction(&self, min: i32) -> String {
        (0..self.fraction_len().max(min)).map(|i| self.digit(self.exp + i)).collect()
    }
}

enum Num {
    NaN,
    Infinity(bool),
    Finite(bool, Decimal),
}
impl Num {
    fn from_value(ctx: &mut Context, v: &Value) -> JsResult<Num> {
        Ok(match ctx.to_numeric(v)? {
            Value::BigInt(b) => {
                let mut digits = b.magnitude().to_string().into_bytes();
                let exp = digits.len() as i32;
                while digits.last() == Some(&b'0') {
                    digits.pop();
                }
                Num::Finite(b.sign() == Sign::Minus, Decimal { digits, exp })
            }
            v => Num::new(v.as_f64().unwrap_or(f64::NAN)),
        })
    }
    fn new(n: f64) -> Num {
        if n.is_nan() {
            return Num::NaN;
        }
        if n.is_infinite() {
            return Num::Infinity(n < 0.0);
        }
        let (digits, exp) = if n == 0.0 { (String::new(), 0) } else { shortest_digits(n.abs()) };
        Num::Finite(n.is_sign_negative(), Decimal { digits: digits.into_bytes(), exp })
    }
}

struct NumberFormat {
    locale: String,
    style: String,
    currency: String,
    currency_display: String,
    accounting: bool,
    unit: String,
    unit_display: String,
    notation: String,
    compact_long: bool,
    sign: String,
    /// "auto", "always", "min2" or "false".
    grouping: String,
    min_int: u32,
    frac: (u32, u32),
    significant: Option<(u32, u32)>,
    /// Compact notation without digit options: two significant digits, or whole numbers.
    compact_rounding: bool,
}
impl Host for NumberFormat {}

const NO_DECIMALS: [&str; 16] = [
    "BIF", "CLP", "DJF", "GNF", "ISK", "JPY", "KMF", "KRW", "PYG", "RWF", "UGX", "VND", "VUV", "XAF", "XOF", "XPF",
];
const THREE_DECIMALS: [&str; 7] = ["BHD", "IQD", "JOD", "KWD", "LYD", "OMR", "TND"];

/// Code, symbol, narrow symbol, singular and plural name.
const CURRENCIES: [(&str, &str, &str, &str, &str); 22] = [
    ("USD", "$", "$", "US dollar", "US dollars"),
    ("EUR", "€", "€", "euro", "euros"),
    ("GBP", "£", "£", "British pound", "British pounds"),
    ("JPY", "¥", "¥", "Japanese yen", "Japanese yen"),
    ("CNY", "CN¥", "¥", "Chinese yuan", "Chinese yuan"),
    ("INR", "₹", "₹", "Indian rupee", "Indian rupees"),
    ("KRW", "₩", "₩", "South Korean won", "South Korean won"),
    ("CAD", "CA$", "$", "Canadian dollar", "Canadian dollars"),
    ("AUD", "A$", "$", "Australian dollar", "Australian dollars"),
    ("NZD", "NZ$", "$", "New Zealand dollar", "New Zealand dollars"),
    ("MXN", "MX$", "$", "Mexican peso", "Mexican pesos"),
    ("BRL", "R$", "R$", "Brazilian real", "Brazilian reals"),
    ("HKD", "HK$", "$", "Hong Kong dollar", "Hong Kong dollars"),
    ("TWD", "NT$", "$", "New Taiwan dollar", "New Taiwan dollars"),
    ("ILS", "₪", "₪", "Israeli new shekel", "Israeli new shekels"),
    ("VND", "₫", "₫", "Vietnamese dong", "Vietnamese dong"),
    ("PHP", "₱", "₱", "Philippine peso", "Philippine pesos"),
    ("CHF", "CHF", "CHF", "Swiss franc", "Swiss francs"),
    ("SEK", "SEK", "kr", "Swedish krona", "Swedish kronor"),
    ("NOK", "NOK", "kr", "Norwegian krone", "Norwegian kroner"),
    ("DKK", "DKK", "kr", "Danish krone", "Danish kroner"),
    ("PLN", "PLN", "zł", "Polish zloty", "Polish zlotys"),
];

/// Unit, short form (after a space unless it starts with `°` or `%`), irregular plural.
const UNITS: [(&str, &str, &str); 43] = [
    ("acre", "ac", ""),
    ("bit", "bit", ""),
    ("byte", "byte", ""),
    ("celsius", "°C", "degrees Celsius"),
    ("centimeter", "cm", ""),
    ("day", "day", ""),
    ("degree", "deg", ""),
    ("fahrenheit", "°F", "degrees Fahrenheit"),
    ("fluid-ounce", "fl oz", "fluid ounces"),
    ("foot", "ft", "feet"),
    ("gallon", "gal", ""),
    ("gigabit", "Gb", ""),
    ("gigabyte", "GB", ""),
    ("gram", "g", ""),
    ("hectare", "ha", ""),
    ("hour", "hr", ""),
    ("inch", "in", "inches"),
    ("kilobit", "kb", ""),
    ("kilobyte", "kB", ""),
    ("kilogram", "kg", ""),
    ("kilometer", "km", ""),
    ("liter", "L", ""),
    ("megabit", "Mb", ""),
    ("megabyte", "MB", ""),
    ("meter", "m", ""),
    ("microsecond", "μs", ""),
    ("mile", "mi", ""),
    ("mile-scandinavian", "smi", "miles-scandinavian"),
    ("milliliter", "mL", ""),
    ("millimeter", "mm", ""),
    ("millisecond", "ms", ""),
    ("minute", "min", ""),
    ("month", "mth", ""),
    ("nanosecond", "ns", ""),
    ("ounce", "oz", ""),
    ("percent", "%", "percent"),
    ("petabyte", "PB", ""),
    ("pound", "lb", ""),
    ("second", "sec", ""),
    ("stone", "st", "stones"),
    ("terabit", "Tb", ""),
    ("terabyte", "TB", ""),
    ("week", "wk", ""),
];
const MORE_UNITS: [(&str, &str, &str); 2] = [("yard", "yd", ""), ("year", "yr", "")];

fn unit_info(name: &str) -> Option<&'static (&'static str, &'static str, &'static str)> {
    UNITS.iter().chain(&MORE_UNITS).find(|u| u.0 == name)
}
fn unit_long(name: &str, one: bool) -> String {
    match unit_info(name) {
        Some((_, _, "degrees Celsius")) if one => "degree Celsius".into(),
        Some((_, _, "degrees Fahrenheit")) if one => "degree Fahrenheit".into(),
        _ if one => name.replace('-', " "),
        Some((_, _, p)) if !p.is_empty() => (*p).into(),
        _ => format!("{name}s"),
    }
}

impl NumberFormat {
    fn default_format() -> NumberFormat {
        NumberFormat {
            locale: "en-US".into(),
            style: "decimal".into(),
            currency: String::new(),
            currency_display: "symbol".into(),
            accounting: false,
            unit: String::new(),
            unit_display: "short".into(),
            notation: "standard".into(),
            compact_long: false,
            sign: "auto".into(),
            grouping: "auto".into(),
            min_int: 1,
            frac: (0, 3),
            significant: None,
            compact_rounding: false,
        }
    }

    fn new(ctx: &mut Context, locales: &Value, opts: &Value) -> JsResult<NumberFormat> {
        let mut f = NumberFormat::default_format();
        f.locale = resolve_locale(ctx, locales)?;
        let o = options(ctx, opts)?;
        if o.is_none() {
            return Ok(f);
        }
        f.style = choice(ctx, &o, "style", &["decimal", "percent", "currency", "unit"], "decimal")?;
        let currency = string_option(ctx, &o, "currency", &[])?;
        f.currency_display =
            choice(ctx, &o, "currencyDisplay", &["code", "symbol", "narrowSymbol", "name"], "symbol")?;
        f.accounting = choice(ctx, &o, "currencySign", &["standard", "accounting"], "standard")? == "accounting";
        if let Some(c) = currency {
            if c.len() != 3 || !c.bytes().all(|c| c.is_ascii_alphabetic()) {
                return Err(ctx.range_error(&format!("Invalid currency code : {c}")));
            }
            f.currency = c.to_ascii_uppercase();
        } else if f.style == "currency" {
            return Err(ctx.type_error("Currency code is required with currency style."));
        }
        let unit = string_option(ctx, &o, "unit", &[])?;
        f.unit_display = choice(ctx, &o, "unitDisplay", &["short", "narrow", "long"], "short")?;
        if let Some(u) = unit {
            let known = match u.split_once("-per-") {
                Some((a, b)) => unit_info(a).is_some() && unit_info(b).is_some(),
                None => unit_info(&u).is_some(),
            };
            if !known {
                return Err(ctx.range_error(&format!("Invalid unit argument for Intl.NumberFormat() '{u}'")));
            }
            f.unit = u;
        } else if f.style == "unit" {
            return Err(ctx.type_error("Required option \"unit\" must not be undefined"));
        }
        let notations = ["standard", "scientific", "engineering", "compact"];
        f.notation = choice(ctx, &o, "notation", &notations, "standard")?;
        let compact = f.notation == "compact";
        let defaults = match f.style.as_str() {
            "currency" if NO_DECIMALS.contains(&f.currency.as_str()) => (0, 0),
            "currency" if THREE_DECIMALS.contains(&f.currency.as_str()) => (3, 3),
            "currency" if !compact => (2, 2),
            "percent" => (0, 0),
            _ if compact => (0, 0),
            _ => (0, 3),
        };
        f.min_int = number_option(ctx, &o, "minimumIntegerDigits", 1, 21)?.unwrap_or(1);
        let min = number_option(ctx, &o, "minimumFractionDigits", 0, 100)?;
        let max = number_option(ctx, &o, "maximumFractionDigits", 0, 100)?;
        let min_sig = number_option(ctx, &o, "minimumSignificantDigits", 1, 21)?;
        let max_sig = number_option(ctx, &o, "maximumSignificantDigits", 1, 21)?;
        f.frac = match (min, max) {
            (Some(a), Some(b)) => (a, b),
            (Some(a), None) => (a, defaults.1.max(a)),
            (None, Some(b)) => (defaults.0.min(b), b),
            (None, None) => defaults,
        };
        if min_sig.is_some() || max_sig.is_some() {
            f.significant = Some((min_sig.unwrap_or(1), max_sig.unwrap_or(21)));
        }
        if f.frac.0 > f.frac.1 || f.significant.is_some_and(|(a, b)| a > b) {
            return Err(ctx.range_error("maximum digits value is out of range."));
        }
        f.compact_rounding = compact && f.significant.is_none() && min.is_none() && max.is_none();
        f.compact_long = choice(ctx, &o, "compactDisplay", &["short", "long"], "short")? == "long";
        f.grouping = if compact { "min2" } else { "auto" }.into();
        if let Some(o) = &o {
            let v = ctx.get(o, "useGrouping")?;
            if !v.is_undefined() {
                let s = ctx.to_string(&v)?.to_string();
                f.grouping = match s.as_str() {
                    _ if !v.truthy() => "false".into(),
                    "min2" | "auto" | "always" => s,
                    _ if v.is_string() && s != "true" && s != "false" => {
                        return Err(ctx.range_error(&format!("Value {s} out of range for useGrouping")));
                    }
                    "true" if !v.is_string() => "always".into(),
                    _ => f.grouping,
                };
            }
        }
        let signs = ["auto", "never", "always", "exceptZero", "negative"];
        f.sign = choice(ctx, &o, "signDisplay", &signs, "auto")?;
        Ok(f)
    }

    fn round(&self, d: &mut Decimal) {
        if let Some((_, max)) = self.significant {
            d.round(max as i32);
        } else if self.compact_rounding {
            d.round(d.exp.max(2));
        } else {
            d.round(d.exp + self.frac.1 as i32);
        }
    }

    /// Integer and fraction parts of a rounded number.
    fn digits(&self, d: &Decimal, out: &mut Parts) {
        let int = d.integer(self.min_int);
        let n = int.len();
        let group = match self.grouping.as_str() {
            "false" => false,
            "min2" => n > 4,
            _ => n > 3,
        };
        if group {
            let first = (n - 1) % 3 + 1;
            out.push(("integer", int[..first].into()));
            for i in (first..n).step_by(3) {
                out.push(("group", ",".into()));
                out.push(("integer", int[i..i + 3].into()));
            }
        } else {
            out.push(("integer", int));
        }
        let min = match self.significant {
            Some((min, _)) => min as i32 - d.exp.max(if d.digits.is_empty() { 1 } else { d.exp }),
            None => self.frac.0 as i32,
        };
        let fraction = d.fraction(min);
        if !fraction.is_empty() {
            out.push(("decimal", ".".into()));
            out.push(("fraction", fraction));
        }
    }

    fn parts(&self, n: &Num) -> Parts {
        let mut body: Parts = Vec::new();
        let (negative, zero) = match n {
            Num::NaN => {
                body.push(("nan", "NaN".into()));
                (false, false)
            }
            Num::Infinity(neg) => {
                body.push(("infinity", "∞".into()));
                (*neg, false)
            }
            Num::Finite(neg, d) => {
                let zero = self.finite(d.clone(), &mut body);
                (*neg, zero)
            }
        };
        let one = matches!(&body[..], [("integer", s)] if s == "1");
        let sign = match self.sign.as_str() {
            "never" => "",
            "always" if !negative => "+",
            "exceptZero" if zero || matches!(n, Num::NaN) => "",
            "exceptZero" if !negative => "+",
            "negative" if zero => "",
            _ if negative => "-",
            _ => "",
        };
        let mut out: Parts = Vec::new();
        let paren = sign == "-" && self.accounting && self.style == "currency";
        match sign {
            "-" if paren => out.push(("literal", "(".into())),
            "-" => out.push(("minusSign", "-".into())),
            "+" => out.push(("plusSign", "+".into())),
            _ => {}
        }
        match self.style.as_str() {
            "currency" => {
                let info = CURRENCIES.iter().find(|c| c.0 == self.currency);
                if self.currency_display == "name" {
                    out.append(&mut body);
                    let name = info.map_or(self.currency.as_str(), |c| if one { c.3 } else { c.4 });
                    out.push(("literal", " ".into()));
                    out.push(("currency", name.into()));
                } else {
                    let symbol = match (self.currency_display.as_str(), info) {
                        ("symbol", Some(c)) => c.1,
                        ("narrowSymbol", Some(c)) => c.2,
                        _ => &self.currency,
                    };
                    out.push(("currency", symbol.into()));
                    if symbol.ends_with(|c: char| c.is_alphabetic()) {
                        out.push(("literal", "\u{A0}".into()));
                    }
                    out.append(&mut body);
                }
            }
            "percent" => {
                out.append(&mut body);
                out.push(("percentSign", "%".into()));
            }
            "unit" => {
                out.append(&mut body);
                self.unit_parts(one, &mut out);
            }
            _ => out.append(&mut body),
        }
        if paren {
            out.push(("literal", ")".into()));
        }
        out
    }

    /// Digits with their exponent or compact suffix. True when the result is zero.
    fn finite(&self, mut d: Decimal, body: &mut Parts) -> bool {
        if self.style == "percent" && !d.digits.is_empty() {
            d.exp += 2;
        }
        match self.notation.as_str() {
            "compact" => {
                const NAMES: [(&str, &str); 5] =
                    [("", ""), ("K", "thousand"), ("M", "million"), ("B", "billion"), ("T", "trillion")];
                let exp = d.exp;
                let mut step = ((exp - 1) / 3).clamp(0, 4);
                d.exp -= step * 3;
                self.round(&mut d);
                if d.exp > 3 && step < 4 {
                    // Rounded up to the next thousand.
                    step += 1;
                    d.exp -= 3;
                }
                self.digits(&d, body);
                if step > 0 {
                    let (short, long) = NAMES[step as usize];
                    if self.compact_long {
                        body.push(("literal", " ".into()));
                    }
                    body.push(("compact", if self.compact_long { long } else { short }.into()));
                }
            }
            n @ ("scientific" | "engineering") => {
                let mut exp = 0;
                if !d.digits.is_empty() {
                    let step = if n == "scientific" { 1 } else { 3 };
                    for _ in 0..2 {
                        // Again when rounding carried into another digit.
                        let e = (d.exp - 1).div_euclid(step) * step;
                        exp += e;
                        d.exp -= e;
                        self.round(&mut d);
                    }
                }
                self.digits(&d, body);
                body.push(("exponentSeparator", "E".into()));
                if exp < 0 {
                    body.push(("exponentMinusSign", "-".into()));
                }
                body.push(("exponentInteger", exp.abs().to_string()));
            }
            _ => {
                self.round(&mut d);
                self.digits(&d, body);
            }
        }
        d.digits.is_empty()
    }

    fn unit_parts(&self, one: bool, out: &mut Parts) {
        let (unit, per) = match self.unit.split_once("-per-") {
            Some((a, b)) => (a, Some(b)),
            None => (self.unit.as_str(), None),
        };
        if self.unit_display == "long" {
            let per = per.map_or(String::new(), |p| format!(" per {}", unit_long(p, true)));
            out.push(("literal", " ".into()));
            out.push(("unit", unit_long(unit, one) + &per));
            return;
        }
        let narrow = self.unit_display == "narrow";
        let short = |u: &str| unit_info(u).map_or(u, |i| i.1).to_string();
        let text = match (unit, per) {
            ("mile", Some("hour")) => "mph".into(),
            ("mile", Some("gallon")) => "mpg".into(),
            (u, Some("hour")) => format!("{}/h", short(u)),
            (u, Some("second")) => format!("{}/s", short(u)),
            (u, Some(p)) => format!("{}/{}", short(u), short(p)),
            ("byte", None) if narrow => "B".into(),
            ("hour" | "day" | "week" | "month" | "year" | "minute" | "second", None) if narrow => unit[..1].into(),
            ("day" | "week" | "month" | "year", None) if !one => short(unit) + "s",
            (u, None) => short(u),
        };
        if !narrow && !text.starts_with(['°', '%']) {
            out.push(("literal", " ".into()));
        }
        let text = if narrow && text.starts_with('°') { "°".into() } else { text };
        out.push(("unit", text));
    }
}

fn number_options(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let f = this_host::<NumberFormat>(ctx, this)?;
    let s = |s: &str| Value::str(s);
    let mut list = vec![("locale", s(&f.locale)), ("numberingSystem", s("latn")), ("style", s(&f.style))];
    if f.style == "currency" {
        list.push(("currency", s(&f.currency)));
        list.push(("currencyDisplay", s(&f.currency_display)));
        list.push(("currencySign", s(if f.accounting { "accounting" } else { "standard" })));
    }
    if f.style == "unit" {
        list.push(("unit", s(&f.unit)));
        list.push(("unitDisplay", s(&f.unit_display)));
    }
    list.push(("minimumIntegerDigits", f.min_int.into()));
    if let Some((min, max)) = f.significant {
        list.push(("minimumSignificantDigits", min.into()));
        list.push(("maximumSignificantDigits", max.into()));
    } else {
        list.push(("minimumFractionDigits", f.frac.0.into()));
        list.push(("maximumFractionDigits", f.frac.1.into()));
    }
    list.push(("useGrouping", if f.grouping == "false" { Value::FALSE } else { s(&f.grouping) }));
    list.push(("notation", s(&f.notation)));
    if f.notation == "compact" {
        list.push(("compactDisplay", s(if f.compact_long { "long" } else { "short" })));
    }
    list.push(("signDisplay", s(&f.sign)));
    list.push(("roundingIncrement", Value::int(1)));
    list.push(("roundingMode", s("halfExpand")));
    list.push(("roundingPriority", s("auto")));
    list.push(("trailingZeroDisplay", s("auto")));
    Ok(record(ctx, list))
}

/// `toLocaleString` of numbers and BigInts.
pub(super) fn number_to_locale_string(ctx: &mut Context, n: &Value, locales: &Value, opts: &Value) -> JsResult<Value> {
    let f = NumberFormat::new(ctx, locales, opts)?;
    let n = Num::from_value(ctx, n)?;
    Ok(join(&f.parts(&n)).into())
}

// ---------------------------------------------------------------- dates

/// Order and separator of numeric dates.
#[derive(Clone, Copy, PartialEq)]
enum DateOrder {
    MonthFirst,
    DayFirst,
    YearFirst,
}

#[derive(Default)]
struct DateParts {
    weekday: Option<String>,
    era: Option<String>,
    year: Option<String>,
    month: Option<String>,
    day: Option<String>,
    hour: Option<String>,
    minute: Option<String>,
    second: Option<String>,
    fraction: Option<u32>,
    zone_name: Option<String>,
}

struct DateFormat {
    locale: String,
    order: DateOrder,
    p: DateParts,
    date_style: Option<String>,
    time_style: Option<String>,
    /// "h11", "h12", "h23" or "h24".
    cycle: String,
    zone: Rc<Zone>,
}
impl Host for DateFormat {}

impl DateFormat {
    /// `required` and `defaults` say whether date and time fields count as given, and which to
    /// add when none are.
    fn new(
        ctx: &mut Context,
        locales: &Value,
        opts: &Value,
        required: (bool, bool),
        defaults: (bool, bool),
    ) -> JsResult<DateFormat> {
        let locale = resolve_locale(ctx, locales)?;
        let order = match locale.as_str() {
            "en" | "en-US" => DateOrder::MonthFirst,
            "en-CA" => DateOrder::YearFirst,
            l if l.starts_with("sv") => DateOrder::YearFirst,
            "en-GB" | "en-AU" | "en-NZ" | "en-IE" | "en-IN" | "en-ZA" => DateOrder::DayFirst,
            _ => DateOrder::MonthFirst,
        };
        let o = options(ctx, opts)?;
        let hour12 = bool_option(ctx, &o, "hour12")?;
        let cycle = string_option(ctx, &o, "hourCycle", &["h11", "h12", "h23", "h24"])?;
        let zone = match string_option(ctx, &o, "timeZone", &[])? {
            None => Zone::local(),
            Some(z) => match Zone::named(&z) {
                Some(z) => z,
                None => return Err(ctx.range_error(&format!("Invalid time zone specified: {z}"))),
            },
        };
        let text = ["narrow", "short", "long"];
        let digits = ["2-digit", "numeric"];
        let month = ["2-digit", "numeric", "narrow", "short", "long"];
        let names = ["short", "long", "shortOffset", "longOffset", "shortGeneric", "longGeneric"];
        let mut p = DateParts {
            weekday: string_option(ctx, &o, "weekday", &text)?,
            era: string_option(ctx, &o, "era", &text)?,
            year: string_option(ctx, &o, "year", &digits)?,
            month: string_option(ctx, &o, "month", &month)?,
            day: string_option(ctx, &o, "day", &digits)?,
            hour: string_option(ctx, &o, "hour", &digits)?,
            minute: string_option(ctx, &o, "minute", &digits)?,
            second: string_option(ctx, &o, "second", &digits)?,
            fraction: number_option(ctx, &o, "fractionalSecondDigits", 1, 3)?,
            zone_name: string_option(ctx, &o, "timeZoneName", &names)?,
        };
        let styles = ["full", "long", "medium", "short"];
        let date_style = string_option(ctx, &o, "dateStyle", &styles)?;
        let time_style = string_option(ctx, &o, "timeStyle", &styles)?;
        let has_date = p.weekday.is_some() || p.year.is_some() || p.month.is_some() || p.day.is_some();
        let has_time = p.hour.is_some() || p.minute.is_some() || p.second.is_some() || p.fraction.is_some();
        let set = |v: &str| Some(v.to_string());
        if date_style.is_some() || time_style.is_some() {
            if has_date || has_time || p.zone_name.is_some() {
                return Err(ctx.type_error("Can't set fields when dateStyle or timeStyle is used"));
            }
            if (date_style.is_some() && !required.0) || (time_style.is_some() && !required.1) {
                return Err(ctx.type_error("Invalid option : dateStyle or timeStyle"));
            }
            match date_style.as_deref() {
                Some("short") => {
                    (p.year, p.month, p.day) = (set("2-digit"), set("numeric"), set("numeric"));
                }
                Some(s) => {
                    let month = if s == "medium" { "short" } else { "long" };
                    (p.year, p.month, p.day) = (set("numeric"), set(month), set("numeric"));
                    p.weekday = if s == "full" { set("long") } else { None };
                }
                None => {}
            }
            if let Some(s) = time_style.as_deref() {
                (p.hour, p.minute) = (set("numeric"), set("2-digit"));
                p.second = if s == "short" { None } else { set("2-digit") };
                p.zone_name = match s {
                    "full" => set("long"),
                    "long" => set("short"),
                    _ => None,
                };
            }
        } else if !(required.0 && has_date || required.1 && has_time) {
            if defaults.0 {
                (p.year, p.month, p.day) = (set("numeric"), set("numeric"), set("numeric"));
            }
            if defaults.1 {
                (p.hour, p.minute, p.second) = (set("numeric"), set("2-digit"), set("2-digit"));
            }
        }
        let half_day = !matches!(locale.as_str(), "en-GB" | "en-IE") && !locale.starts_with("sv");
        let default = if half_day { "h12" } else { "h23" };
        let cycle = match hour12 {
            Some(true) => "h12".into(),
            Some(false) => "h23".into(),
            None => cycle.unwrap_or_else(|| default.into()),
        };
        Ok(DateFormat { locale, order, p, date_style, time_style, cycle, zone })
    }

    fn parts(&self, t: f64) -> Parts {
        let ty = self.zone.at((t / 1000.0).floor() as i64);
        let f = fields(t + ty.offset as f64 * 1000.0);
        let date = self.date_parts(&f);
        let mut time = self.time_parts(&f);
        if let Some(style) = &self.p.zone_name {
            if !time.is_empty() {
                time.push(("literal", " ".into()));
            }
            time.push(("timeZoneName", zone_name(&self.zone, ty, style)));
        }
        let mut out = date;
        if !out.is_empty() && !time.is_empty() {
            let at = matches!(self.date_style.as_deref(), Some("full" | "long"));
            let comma = if self.locale.starts_with("sv") { " " } else { ", " };
            out.push(("literal", if at { " at " } else { comma }.into()));
        }
        out.append(&mut time);
        out
    }

    fn date_parts(&self, f: &Fields) -> Parts {
        let p = &self.p;
        let mut out: Parts = Vec::new();
        let two = |n: i64| format!("{:02}", n.rem_euclid(100));
        // With an era, years count from 1 on both sides.
        let y = if p.era.is_some() && f.year <= 0 { 1 - f.year } else { f.year };
        let year = p.year.as_ref().map(|s| if s == "2-digit" { two(y) } else { y.to_string() });
        let text_month = matches!(p.month.as_deref(), Some("narrow" | "short" | "long"));
        let pad = |s: &Option<String>, n: i64, force: bool| {
            s.as_ref().map(|s| if force || s == "2-digit" { two(n) } else { n.to_string() })
        };
        let weekday = p.weekday.as_ref().map(|s| named(DAYS[f.weekday as usize], s));
        if text_month {
            let name = p.month.as_ref().map(|s| named(MONTHS[f.month as usize - 1], s)).unwrap_or_default();
            let day = pad(&p.day, f.day, false);
            if let Some(w) = weekday {
                out.push(("weekday", w));
                out.push(("literal", ", ".into()));
            }
            if self.order == DateOrder::MonthFirst {
                out.push(("month", name));
                if let Some(d) = &day {
                    out.push(("literal", " ".into()));
                    out.push(("day", d.clone()));
                }
            } else {
                if let Some(d) = &day {
                    out.push(("day", d.clone()));
                    out.push(("literal", " ".into()));
                }
                out.push(("month", name));
            }
            if let Some(y) = year {
                let comma = day.is_some() && self.order == DateOrder::MonthFirst;
                out.push(("literal", if comma { ", " } else { " " }.into()));
                out.push(("year", y));
            }
        } else {
            let force = self.order != DateOrder::MonthFirst && p.month.is_some() && p.day.is_some();
            let month = pad(&p.month, f.month, force).map(|s| ("month", s));
            let day = pad(&p.day, f.day, force).map(|s| ("day", s));
            let year = year.map(|s| ("year", s));
            let (list, sep) = match self.order {
                DateOrder::MonthFirst => ([month, day, year], "/"),
                DateOrder::DayFirst => ([day, month, year], "/"),
                DateOrder::YearFirst => ([year, month, day], "-"),
            };
            let numeric = list.iter().flatten().count();
            if let Some(w) = weekday {
                if numeric == 1 && p.day.is_some() {
                    // "2 Thursday"
                    out.extend(list.into_iter().flatten());
                    out.push(("literal", " ".into()));
                    out.push(("weekday", w));
                    return out;
                }
                out.push(("weekday", w));
                if numeric > 0 {
                    out.push(("literal", ", ".into()));
                }
            }
            for (i, part) in list.into_iter().flatten().enumerate() {
                if i > 0 {
                    out.push(("literal", sep.into()));
                }
                out.push(part);
            }
        }
        if let Some(e) = &p.era {
            let bc = f.year <= 0;
            let name = match (e.as_str(), bc) {
                ("long", true) => "Before Christ",
                ("long", false) => "Anno Domini",
                ("narrow", true) => "B",
                ("narrow", false) => "A",
                (_, true) => "BC",
                (_, false) => "AD",
            };
            out.push(("literal", " ".into()));
            out.push(("era", name.into()));
        }
        out
    }

    fn time_parts(&self, f: &Fields) -> Parts {
        let p = &self.p;
        let mut out: Parts = Vec::new();
        let half = matches!(self.cycle.as_str(), "h11" | "h12");
        if let Some(s) = &p.hour {
            let h = match self.cycle.as_str() {
                "h11" => f.hour % 12,
                "h12" => (f.hour + 11) % 12 + 1,
                "h24" if f.hour == 0 => 24,
                _ => f.hour,
            };
            let pad = s == "2-digit" || !half;
            out.push(("hour", if pad { format!("{h:02}") } else { h.to_string() }));
        }
        if let Some(s) = &p.minute {
            let pad = p.hour.is_some() || p.second.is_some() || s == "2-digit" && p.hour.is_some();
            if !out.is_empty() {
                out.push(("literal", ":".into()));
            }
            out.push(("minute", if pad { format!("{:02}", f.minute) } else { f.minute.to_string() }));
        }
        if p.second.is_some() {
            let pad = !out.is_empty();
            if pad {
                out.push(("literal", ":".into()));
            }
            out.push(("second", if pad { format!("{:02}", f.second) } else { f.second.to_string() }));
        }
        if let Some(n) = p.fraction {
            if p.second.is_some() {
                out.push(("literal", ".".into()));
            }
            out.push(("fractionalSecond", format!("{:03}", f.ms)[..n as usize].into()));
        }
        if p.hour.is_some() && half {
            out.push(("literal", " ".into()));
            out.push(("dayPeriod", if f.hour < 12 { "AM" } else { "PM" }.into()));
        }
        out
    }
}

fn named(name: &str, style: &str) -> String {
    match style {
        "long" => name.into(),
        "narrow" => name[..1].into(),
        _ => name[..3].into(),
    }
}

fn zone_name(zone: &Zone, ty: &LocalType, style: &str) -> String {
    let long = style.starts_with("long");
    if !style.ends_with("Offset") {
        if long && let Some(n) = zone.long_name(ty) {
            return if style == "longGeneric" { n.replace("Standard ", "").replace("Daylight ", "") } else { n };
        }
        let american = matches!(
            ty.abbr.as_str(),
            "UTC" | "EST" | "EDT" | "CDT" | "MST" | "MDT" | "PDT" | "AKST" | "AKDT" | "HST" | "HDT" | "AST" | "ADT"
        ) || matches!(ty.abbr.as_str(), "CST" | "PST") && !zone.name.starts_with("Asia/");
        if !long && american {
            return ty.abbr.clone();
        }
    }
    gmt_name(ty.offset, long)
}

fn date_arg(ctx: &mut Context, v: &Value) -> JsResult<f64> {
    let t = match v {
        Value::Undefined => now(),
        v => ctx.to_number(v)?,
    };
    if t.abs() <= 8.64e15 { Ok(t.trunc()) } else { Err(ctx.range_error("Invalid time value")) }
}

fn date_options(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let f = this_host::<DateFormat>(ctx, this)?;
    let s = |s: &str| Value::str(s);
    let mut list = vec![
        ("locale", s(&f.locale)),
        ("calendar", s("gregory")),
        ("numberingSystem", s("latn")),
        ("timeZone", s(&f.zone.name)),
    ];
    if f.p.hour.is_some() {
        list.push(("hourCycle", s(&f.cycle)));
        list.push(("hour12", matches!(f.cycle.as_str(), "h11" | "h12").into()));
    }
    if f.date_style.is_none() && f.time_style.is_none() {
        let p = &f.p;
        for (name, v) in [
            ("weekday", &p.weekday),
            ("era", &p.era),
            ("year", &p.year),
            ("month", &p.month),
            ("day", &p.day),
            ("hour", &p.hour),
            ("minute", &p.minute),
            ("second", &p.second),
            ("timeZoneName", &p.zone_name),
        ] {
            if let Some(v) = v {
                list.push((name, s(v)));
            }
        }
        if let Some(n) = p.fraction {
            list.push(("fractionalSecondDigits", n.into()));
        }
    }
    for (name, v) in [("dateStyle", &f.date_style), ("timeStyle", &f.time_style)] {
        if let Some(v) = v {
            list.push((name, s(v)));
        }
    }
    Ok(record(ctx, list))
}

/// `toLocaleString` and its date-only and time-only variants. A `zone` goes before that of `opts`.
pub(super) fn date_to_locale_string(
    ctx: &mut Context,
    t: f64,
    locales: &Value,
    opts: &Value,
    parts: (bool, bool),
    zone: Option<&str>,
) -> JsResult<Value> {
    let mut f = DateFormat::new(ctx, locales, opts, parts, parts)?;
    if let Some(z) = zone.and_then(Zone::named) {
        f.zone = z;
    }
    if t.is_nan() {
        return Ok("Invalid Date".into());
    }
    Ok(join(&f.parts(t)).into())
}

// ---------------------------------------------------------------- collation

struct Collator {
    locale: String,
    usage: String,
    sensitivity: String,
    numeric: bool,
    upper_first: bool,
    ignore_punctuation: bool,
}
impl Host for Collator {}

/// ASCII punctuation in its usual collation order, before digits and letters.
const PUNCTUATION: &str = "\t\n\u{B}\u{C}\r _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

const fn ascii_weights() -> [u8; 128] {
    let mut t = [0; 128];
    let p = PUNCTUATION.as_bytes();
    let mut i = 0;
    while i < p.len() {
        t[p[i] as usize] = i as u8 + 1;
        i += 1;
    }
    i = 0;
    while i < 10 {
        t[i + 48] = i as u8 + 60;
        i += 1;
    }
    i = 0;
    while i < 26 {
        t[i + 65] = i as u8 + 70;
        t[i + 97] = i as u8 + 70;
        i += 1;
    }
    t
}
/// Primary weights of ASCII; zero is ignored.
const ASCII_WEIGHTS: [u8; 128] = ascii_weights();
const DIGIT: u32 = 60 << 8;
const LETTER: u32 = 70 << 8;

/// One collation element. Marks have no primary weight.
struct Element {
    primary: u32,
    secondary: u32,
    upper: bool,
}

fn elements(s: &JsStr) -> Vec<Element> {
    let mut out: Vec<Element> = Vec::new();
    let text = unicode::normalize(&s.units(), Normalization::Nfd);
    for c in char::decode_utf16(text) {
        let c = c.map_or_else(|e| e.unpaired_surrogate() as u32, |c| c as u32);
        if matches!(c, 0x300..=0x36F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF) {
            match out.last_mut() {
                Some(e) => e.secondary = e.secondary.wrapping_mul(0x400).wrapping_add(c - 0x2FF),
                None => out.push(Element { primary: 0, secondary: c, upper: false }),
            }
            continue;
        }
        let l = unicode::to_lower(c)[0];
        let upper = l != c;
        // Letters that sort as variants of plain ones.
        let expansion = match l {
            0xDF => "ss",
            0xE6 => "ae",
            0x153 => "oe",
            0xF8 => "o",
            0x111 | 0xF0 => "d",
            0x142 => "l",
            0x131 => "i",
            0xFE => "th",
            _ => "",
        };
        if !expansion.is_empty() {
            for b in expansion.bytes() {
                out.push(Element { primary: (ASCII_WEIGHTS[b as usize] as u32) << 8, secondary: 0x3FF, upper });
            }
            continue;
        }
        let primary = match l {
            0..128 => (ASCII_WEIGHTS[l as usize] as u32) << 8,
            _ if unicode::is_id_start(l) => LETTER + 0x10000 + l,
            _ if convert::is_space(l as u16) && l < 0x10000 => 6 << 8,
            // Other symbols go right before the digits.
            _ => DIGIT - 1,
        };
        let secondary = if primary == DIGIT - 1 { l } else { 0 };
        if primary != 0 {
            out.push(Element { primary, secondary, upper });
        }
    }
    out
}

impl Collator {
    fn new(ctx: &mut Context, locales: &Value, opts: &Value) -> JsResult<Collator> {
        let locale = resolve_locale(ctx, locales)?;
        // The numeric option can also come from the locale, as in "en-u-kn".
        let tag = locale_list(ctx, locales)?.first().is_some_and(|l| l.contains("-u-") && l.contains("-kn"));
        let o = options(ctx, opts)?;
        Ok(Collator {
            locale,
            usage: choice(ctx, &o, "usage", &["sort", "search"], "sort")?,
            numeric: bool_option(ctx, &o, "numeric")?.unwrap_or(tag),
            upper_first: choice(ctx, &o, "caseFirst", &["upper", "lower", "false"], "false")? == "upper",
            sensitivity: choice(ctx, &o, "sensitivity", &["base", "accent", "case", "variant"], "variant")?,
            ignore_punctuation: bool_option(ctx, &o, "ignorePunctuation")?.unwrap_or(false),
        })
    }

    fn compare(&self, a: &JsStr, b: &JsStr) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        let case = matches!(self.sensitivity.as_str(), "case" | "variant");
        if let (Flat::Latin1(x), Flat::Latin1(y)) = (a.flat(), b.flat())
            && !self.numeric
            && !self.ignore_punctuation
            && x.is_ascii()
            && y.is_ascii()
        {
            return compare_ascii(x, y, case, self.upper_first);
        }
        let list = |s: &JsStr| {
            let mut v = elements(s);
            if self.ignore_punctuation {
                v.retain(|e| e.primary >= DIGIT || e.primary == 0);
            }
            v
        };
        let (x, y) = (list(a), list(b));
        let accent = matches!(self.sensitivity.as_str(), "accent" | "variant");
        self.compare_primary(&x, &y)
            .then_with(|| match accent {
                true => x.iter().map(|e| e.secondary).cmp(y.iter().map(|e| e.secondary)),
                false => Ordering::Equal,
            })
            .then_with(|| {
                let o = match case {
                    true => x.iter().map(|e| e.upper).cmp(y.iter().map(|e| e.upper)),
                    false => Ordering::Equal,
                };
                if self.upper_first { o.reverse() } else { o }
            })
    }

    fn compare_primary(&self, x: &[Element], y: &[Element]) -> Ordering {
        let primaries = |v: &[Element]| v.iter().map(|e| e.primary).filter(|&p| p != 0).collect::<Vec<_>>();
        let (x, y) = (primaries(x), primaries(y));
        if !self.numeric {
            return x.cmp(&y);
        }
        let is_digit = |p: &&u32| (DIGIT..LETTER).contains(*p);
        let (mut x, mut y) = (&x[..], &y[..]);
        loop {
            let (Some(a), Some(b)) = (x.first(), y.first()) else { return x.len().cmp(&y.len()) };
            if is_digit(&a) && is_digit(&b) {
                let take = |v: &[u32]| {
                    let n = v.iter().take_while(is_digit).count();
                    let zeros = v[..n].iter().take_while(|&&p| p == DIGIT).count();
                    (zeros, n)
                };
                let ((zx, nx), (zy, ny)) = (take(x), take(y));
                let o = (nx - zx).cmp(&(ny - zy)).then_with(|| x[zx..nx].cmp(&y[zy..ny]));
                if o != Ordering::Equal {
                    return o;
                }
                (x, y) = (&x[nx..], &y[ny..]);
            } else if a != b {
                return a.cmp(b);
            } else {
                (x, y) = (&x[1..], &y[1..]);
            }
        }
    }
}

/// Lower case sorts first among otherwise equal strings.
fn compare_ascii(x: &[u8], y: &[u8], case: bool, upper_first: bool) -> Ordering {
    let visible = |s: &[u8]| s.iter().copied().filter(|&c| ASCII_WEIGHTS[c as usize] != 0).collect::<Vec<_>>();
    let (tx, ty);
    let control = |s: &[u8]| s.iter().any(|&c| ASCII_WEIGHTS[c as usize] == 0);
    let (x, y) = if control(x) || control(y) {
        (tx, ty) = (visible(x), visible(y));
        (&tx[..], &ty[..])
    } else {
        (x, y)
    };
    let mut tie = Ordering::Equal;
    for (&a, &b) in x.iter().zip(y) {
        if a == b {
            continue;
        }
        let o = ASCII_WEIGHTS[a as usize].cmp(&ASCII_WEIGHTS[b as usize]);
        if o != Ordering::Equal {
            return o;
        }
        if tie == Ordering::Equal {
            tie = a.is_ascii_uppercase().cmp(&b.is_ascii_uppercase());
        }
    }
    if upper_first {
        tie = tie.reverse();
    }
    x.len().cmp(&y.len()).then(if case { tie } else { Ordering::Equal })
}

/// `String.prototype.localeCompare` after its string conversions.
pub(super) fn locale_compare(ctx: &mut Context, a: &JsStr, b: &JsStr, locales: &Value, opts: &Value) -> JsResult<Value> {
    if locales.is_undefined()
        && opts.is_undefined()
        && let (Flat::Latin1(x), Flat::Latin1(y)) = (a.flat(), b.flat())
        && x.is_ascii()
        && y.is_ascii()
    {
        return Ok((compare_ascii(x, y, true, false) as i32).into());
    }
    Ok((Collator::new(ctx, locales, opts)?.compare(a, b) as i32).into())
}

// ---------------------------------------------------------------- plurals, relative times, lists

struct PluralRules {
    ordinal: bool,
    digits: NumberFormat,
}
impl Host for PluralRules {}

impl PluralRules {
    fn select(&self, n: f64) -> &'static str {
        if self.ordinal {
            return match (n.abs() % 10.0, n.abs() % 100.0) {
                (1.0, r) if r != 11.0 => "one",
                (2.0, r) if r != 12.0 => "two",
                (3.0, r) if r != 13.0 => "few",
                _ => "other",
            };
        }
        // "1.0" is plural, so go by the formatted text.
        if join(&self.digits.parts(&Num::new(n.abs()))) == "1" { "one" } else { "other" }
    }
}

struct RelativeFormat {
    locale: String,
    style: String,
    auto: bool,
}
impl Host for RelativeFormat {}

fn relative_parts(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Parts> {
    let f = this_host::<RelativeFormat>(ctx, this)?;
    let n = ctx.to_number(args.at(0))?;
    let unit = lower(&ctx.to_string(args.at(1))?).to_string();
    let unit = unit.strip_suffix('s').unwrap_or(&unit);
    // Unit, short singular and plural, narrow.
    let (_, short, shorts, narrow) = match unit {
        "second" => ("", "sec.", "sec.", "s"),
        "minute" => ("", "min.", "min.", "min"),
        "hour" => ("", "hr.", "hr.", "h"),
        "day" => ("", "day", "days", "d"),
        "week" => ("", "wk.", "wk.", "w"),
        "month" => ("", "mo.", "mo.", "mo"),
        "quarter" => ("", "qtr.", "qtrs.", "q"),
        "year" => ("", "yr.", "yr.", "y"),
        _ => return Err(ctx.range_error(&format!("Invalid unit argument for format() '{unit}'"))),
    };
    if !n.is_finite() {
        return Err(ctx.range_error("Invalid time value"));
    }
    let name = if f.style == "long" { unit } else { short };
    if f.auto {
        let special = match (unit, n) {
            ("second", 0.0) => Some("now".into()),
            ("day", -1.0) => Some("yesterday".into()),
            ("day", 0.0) => Some("today".into()),
            ("day", 1.0) => Some("tomorrow".into()),
            ("hour" | "minute", 0.0) => Some(format!("this {unit}")),
            ("second" | "hour" | "minute", _) => None,
            (_, -1.0) => Some(format!("last {name}")),
            (_, 0.0) => Some(format!("this {name}")),
            (_, 1.0) => Some(format!("next {name}")),
            _ => None,
        };
        if let Some(s) = special {
            return Ok(vec![("literal", s)]);
        }
    }
    let digits = NumberFormat::default_format().parts(&Num::new(n.abs()));
    let one = join(&digits) == "1";
    let unit = match f.style.as_str() {
        "long" => format!(" {unit}{}", if one { "" } else { "s" }),
        "short" => format!(" {}", if one { short } else { shorts }),
        _ => narrow.into(),
    };
    let past = n.is_sign_negative();
    let mut out: Parts = Vec::new();
    if !past {
        out.push(("literal", "in ".into()));
    }
    out.extend(digits);
    out.push(("literal", if past { format!("{unit} ago") } else { unit }));
    Ok(out)
}

struct Segmenter {
    locale: String,
    granularity: String,
}
impl Host for Segmenter {}

/// A string cut into pieces: where each one ends, and for words whether it is one.
struct Segments {
    text: JsStr,
    ends: Vec<(u32, Option<bool>)>,
}
impl Host for Segments {}

impl Segments {
    fn new(text: JsStr, granularity: &str) -> Segments {
        // Lone surrogates turn into U+FFFD, which is one unit as well.
        let s = String::from_utf16_lossy(&text.units());
        let mut end = 0;
        let mut piece = |p: &str, word| {
            end += p.encode_utf16().count() as u32;
            (end, word)
        };
        let ends = match granularity {
            "word" => {
                s.split_word_bounds().map(|p| piece(p, Some(p.chars().any(char::is_alphanumeric)))).collect()
            }
            "sentence" => s.split_sentence_bounds().map(|p| piece(p, None)).collect(),
            _ => s.graphemes(true).map(|p| piece(p, None)).collect(),
        };
        Segments { text, ends }
    }

    fn get(&self, ctx: &Context, i: usize) -> Value {
        let start = if i == 0 { 0 } else { self.ends[i - 1].0 };
        let (end, word) = self.ends[i];
        let mut fields = vec![
            ("segment", self.text.substring(start as usize, end as usize).into()),
            ("index", start.into()),
            ("input", self.text.clone().into()),
        ];
        fields.extend(word.map(|w| ("isWordLike", w.into())));
        record(ctx, fields)
    }
}

struct SegmentIterator {
    segments: Value,
    next: Cell<usize>,
}
impl Host for SegmentIterator {
    fn trace(&self, t: &mut heap::Tracer) {
        self.segments.as_object().iter().for_each(|o| t.object(o));
    }
}

struct ListFormat {
    locale: String,
    ty: String,
    style: String,
}
impl Host for ListFormat {}

fn list_parts(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Parts> {
    let f = this_host::<ListFormat>(ctx, this)?;
    let mut items = Vec::new();
    if !args.at(0).is_undefined() {
        ctx.for_each_of(args.at(0), |ctx, v| match &v {
            Value::String(s) => {
                items.push(s.to_string());
                Ok(())
            }
            _ => Err(ctx.type_error("Iterable yielded a value that is not a string")),
        })?;
    }
    let word = match (f.ty.as_str(), f.style.as_str()) {
        ("disjunction", _) => "or ",
        ("conjunction", "long") => "and ",
        ("conjunction", "short") => "& ",
        _ => "",
    };
    let comma = if f.ty == "unit" && f.style == "narrow" { " " } else { ", " };
    let n = items.len();
    let mut out: Parts = Vec::new();
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            out.push(("literal", match i + 1 == n {
                true if n == 2 && !word.is_empty() => format!(" {word}"),
                true => format!("{comma}{word}"),
                false => comma.into(),
            }));
        }
        out.push(("element", item));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(ctx: &mut Context, s: &str) -> Value {
        if s.is_empty() {
            return Value::Undefined;
        }
        super::super::json::parse_plain(ctx, &s.into()).unwrap()
    }
    fn number(n: f64, opts: &str) -> String {
        let mut ctx = Context::new();
        let o = json(&mut ctx, opts);
        number_to_locale_string(&mut ctx, &n.into(), &Value::Undefined, &o).unwrap().as_str().unwrap().to_string()
    }
    fn date(locale: &str, opts: &str) -> String {
        let mut ctx = Context::new();
        let o = json(&mut ctx, opts);
        // 2024-01-05T18:04:09.012Z
        let t = 1704477849012.0;
        let f = DateFormat::new(&mut ctx, &locale.into(), &o, (true, true), (true, true)).unwrap();
        join(&f.parts(t))
    }

    #[test]
    fn numbers() {
        for (n, o, want) in [
            (1234567.891, "", "1,234,567.891"),
            (-0.0, "", "-0"),
            (0.0005, "", "0.001"),
            (1.005, r#"{"maximumFractionDigits":2}"#, "1.01"),
            (999.5, r#"{"maximumFractionDigits":0}"#, "1,000"),
            (1234.5, r#"{"style":"currency","currency":"USD"}"#, "$1,234.50"),
            (-5.0, r#"{"style":"currency","currency":"USD","currencySign":"accounting"}"#, "($5.00)"),
            (1.0, r#"{"style":"currency","currency":"CHF"}"#, "CHF\u{A0}1.00"),
            (5.0, r#"{"style":"currency","currency":"USD","currencyDisplay":"name"}"#, "5.00 US dollars"),
            (0.256, r#"{"style":"percent"}"#, "26%"),
            (1234.0, r#"{"notation":"compact"}"#, "1.2K"),
            (12345.0, r#"{"notation":"compact"}"#, "12K"),
            (999999.0, r#"{"notation":"compact"}"#, "1M"),
            (1.5e9, r#"{"notation":"compact","compactDisplay":"long"}"#, "1.5 billion"),
            (0.0, r#"{"notation":"compact"}"#, "0"),
            (0.0123, r#"{"notation":"compact"}"#, "0.012"),
            (123456.0, r#"{"notation":"scientific"}"#, "1.235E5"),
            (0.00012, r#"{"notation":"engineering"}"#, "120E-6"),
            (123456.0, r#"{"maximumSignificantDigits":3}"#, "123,000"),
            (1.5, r#"{"minimumSignificantDigits":4}"#, "1.500"),
            (0.0, r#"{"minimumSignificantDigits":3}"#, "0.00"),
            (0.05, r#"{"minimumSignificantDigits":3}"#, "0.0500"),
            (5.0, r#"{"minimumIntegerDigits":2}"#, "05"),
            (1234.0, r#"{"useGrouping":false}"#, "1234"),
            (5.0, r#"{"signDisplay":"always"}"#, "+5"),
            (16.0, r#"{"style":"unit","unit":"kilometer-per-hour"}"#, "16 km/h"),
            (16.0, r#"{"style":"unit","unit":"liter","unitDisplay":"long"}"#, "16 liters"),
            (21.5, r#"{"style":"unit","unit":"celsius"}"#, "21.5°C"),
            (3.0, r#"{"style":"unit","unit":"day"}"#, "3 days"),
        ] {
            assert_eq!(number(n, o), want, "{n} {o}");
        }
    }

    #[test]
    fn dates() {
        for (l, o, want) in [
            ("en-US", r#"{"timeZone":"UTC"}"#, "1/5/2024, 6:04:09 PM"),
            ("en-GB", r#"{"timeZone":"UTC"}"#, "05/01/2024, 18:04:09"),
            ("sv-SE", r#"{"timeZone":"UTC"}"#, "2024-01-05 18:04:09"),
            ("en-CA", r#"{"timeZone":"UTC","year":"numeric","month":"2-digit","day":"2-digit"}"#, "2024-01-05"),
            ("en-US", r#"{"timeZone":"America/New_York","dateStyle":"full","timeStyle":"short"}"#, "Friday, January 5, 2024 at 1:04 PM"),
            ("en-US", r#"{"timeZone":"America/New_York","timeStyle":"long"}"#, "1:04:09 PM EST"),
            ("en-US", r#"{"timeZone":"Europe/Paris","dateStyle":"medium"}"#, "Jan 5, 2024"),
            ("en-US", r#"{"timeZone":"Asia/Kolkata","hour":"numeric","minute":"2-digit","timeZoneName":"short"}"#, "11:34 PM GMT+5:30"),
            ("en-US", r#"{"timeZone":"UTC","month":"long","year":"numeric"}"#, "January 2024"),
            ("en-US", r#"{"timeZone":"UTC","weekday":"short","month":"short","day":"numeric"}"#, "Fri, Jan 5"),
            ("en-US", r#"{"timeZone":"UTC","hour":"2-digit","minute":"2-digit","hour12":false}"#, "18:04"),
            ("en-US", r#"{"timeZone":"UTC","minute":"numeric","second":"numeric","fractionalSecondDigits":3}"#, "04:09.012"),
            ("en-US", r#"{"timeZone":"UTC","dateStyle":"short"}"#, "1/5/24"),
        ] {
            assert_eq!(date(l, o), want, "{l} {o}");
        }
    }

    #[test]
    fn collation() {
        let mut ctx = Context::new();
        let mut cmp = |a: &str, b: &str, o: &str| {
            let o = json(&mut ctx, o);
            Collator::new(&mut ctx, &Value::Undefined, &o).unwrap().compare(&a.into(), &b.into()) as i32
        };
        assert_eq!(cmp("a", "B", ""), -1);
        assert_eq!(cmp("a", "A", ""), -1);
        assert_eq!(cmp("A", "b", ""), -1);
        assert_eq!(cmp("résumé", "resume", ""), 1);
        assert_eq!(cmp("résumé", "resumf", ""), -1);
        assert_eq!(cmp("résumé", "RESUME", r#"{"sensitivity":"base"}"#), 0);
        assert_eq!(cmp("a", "A", r#"{"sensitivity":"accent"}"#), 0);
        assert_eq!(cmp("item 10", "item 9", ""), -1);
        assert_eq!(cmp("item 10", "item 9", r#"{"numeric":true}"#), 1);
        assert_eq!(cmp("a_b", "a-b", ""), -1);
        assert_eq!(cmp("\u{e9}", "e\u{301}", ""), 0);
        assert_eq!(cmp("1", "a", ""), -1);
    }
}
