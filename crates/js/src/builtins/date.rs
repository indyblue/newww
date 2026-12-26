//! Date.

use super::tz::{Zone, gmt_name};
use crate::convert::Hint;
use crate::function::NativeFn;
use crate::*;
use std::cell::Cell;

const DAY: f64 = 86_400_000.0;
pub(super) const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
pub(super) const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October",
    "November", "December",
];

pub(crate) fn init(ctx: &mut Context) {
    let (ctor, proto) = ctx.new_class("Date", 7, date_ctor, I::ObjectP, Some(I::DateP));
    ctx.methods(
        &ctor,
        &[
            ("UTC", 7, utc),
            ("now", 0, |_, _, _| Ok(now().into())),
            ("parse", 1, |c, _, a| Ok(parse(&c.to_string(a.at(0))?).into())),
        ],
    );
    macro_rules! getters {
        ($($local:literal $utc:literal $f:expr;)*) => {
            $(
                ctx.method(&proto, $local, 0, |c, t, _| get_part(c, t, false, $f));
                ctx.method(&proto, $utc, 0, |c, t, _| get_part(c, t, true, $f));
            )*
        };
    }
    getters! {
        "getDate" "getUTCDate" |f| f.day;
        "getDay" "getUTCDay" |f| f.weekday;
        "getFullYear" "getUTCFullYear" |f| f.year;
        "getHours" "getUTCHours" |f| f.hour;
        "getMilliseconds" "getUTCMilliseconds" |f| f.ms;
        "getMinutes" "getUTCMinutes" |f| f.minute;
        "getMonth" "getUTCMonth" |f| f.month - 1;
        "getSeconds" "getUTCSeconds" |f| f.second;
    }
    // First component to set (year is 0) and the number of arguments.
    macro_rules! setters {
        ($($local:literal $utc:literal $first:literal $n:literal;)*) => {
            $(
                ctx.method(&proto, $local, $n, |c, t, a| set_parts(c, t, a, $first, $n, false));
                ctx.method(&proto, $utc, $n, |c, t, a| set_parts(c, t, a, $first, $n, true));
            )*
        };
    }
    setters! {
        "setDate" "setUTCDate" 2 1;
        "setFullYear" "setUTCFullYear" 0 3;
        "setHours" "setUTCHours" 3 4;
        "setMilliseconds" "setUTCMilliseconds" 6 1;
        "setMinutes" "setUTCMinutes" 4 3;
        "setMonth" "setUTCMonth" 1 2;
        "setSeconds" "setUTCSeconds" 5 2;
    }
    let list: [(&str, u32, NativeFn); 16] = [
        ("getTime", 0, |c, t, _| Ok(this_time(c, t)?.get().into())),
        ("getTimezoneOffset", 0, |c, t, _| {
            let t = this_time(c, t)?.get();
            Ok(if t.is_nan() { t } else { -Zone::local().offset_at(t) / 60000.0 + 0.0 }.into())
        }),
        ("getYear", 0, |c, t, _| get_part(c, t, false, |f| f.year - 1900)),
        ("setTime", 1, |c, t, a| {
            let d = this_time(c, t)?;
            let t = time_clip(c.to_number(a.at(0))?);
            d.set(t);
            Ok(t.into())
        }),
        ("setYear", 1, set_year),
        ("toDateString", 0, |c, t, _| Ok(text(this_time(c, t)?.get(), true, false).into())),
        ("toISOString", 0, to_iso),
        ("toJSON", 1, to_json),
        ("toLocaleDateString", 0, |c, t, a| to_locale(c, t, a, true, false)),
        ("toLocaleString", 0, |c, t, a| to_locale(c, t, a, true, true)),
        ("toLocaleTimeString", 0, |c, t, a| to_locale(c, t, a, false, true)),
        ("toString", 0, |c, t, _| Ok(text(this_time(c, t)?.get(), true, true).into())),
        ("toTimeString", 0, |c, t, _| Ok(text(this_time(c, t)?.get(), false, true).into())),
        ("toUTCString", 0, to_utc_string),
        ("valueOf", 0, |c, t, _| Ok(this_time(c, t)?.get().into())),
        ("toGMTString", 0, to_utc_string),
    ];
    ctx.method(&proto, "toTemporalInstant", 0, |c, t, _| {
        let t = this_time(c, t)?.get();
        super::temporal::instant_from_ms(c, t)
    });
    ctx.methods(&proto, &list[..15]);
    // The same function object under its old name.
    if let Some(p) = proto.raw_get(&PropKey::from("toUTCString")) {
        proto.raw_put(&PropKey::from("toGMTString"), p.slot, HIDDEN);
    }
    let f = ctx.method(&proto, Sym::ToPrimitive, 1, to_primitive);
    ctx.def(&proto, Sym::ToPrimitive, f, CONFIG);
}

// ---------------------------------------------------------------- calendar arithmetic

/// Days since 1970-01-01 in the proleptic Gregorian calendar; `m` is 1 to 12.
pub(super) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    // Years start in March, so that leap days come last.
    let y = y - (m <= 2) as i64;
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// `(year, month, day)`, the inverse of [`days_from_civil`].
pub(super) fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m, doy - (153 * mp + 2) / 5 + 1)
}

/// A time value broken down; `month` is 1 to 12 and `weekday` counts from Sunday.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Fields {
    pub year: i64,
    pub month: i64,
    pub day: i64,
    pub hour: i64,
    pub minute: i64,
    pub second: i64,
    pub ms: i64,
    pub weekday: i64,
}

/// `t` must be finite.
pub(super) fn fields(t: f64) -> Fields {
    let t = t as i64;
    let days = t.div_euclid(86_400_000);
    let ms = t.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    Fields {
        year,
        month,
        day,
        hour: ms / 3_600_000,
        minute: ms / 60_000 % 60,
        second: ms / 1000 % 60,
        ms: ms % 1000,
        weekday: (days + 4).rem_euclid(7),
    }
}

fn make_time(h: f64, m: f64, s: f64, ms: f64) -> f64 {
    if !(h.is_finite() && m.is_finite() && s.is_finite() && ms.is_finite()) {
        return f64::NAN;
    }
    h.trunc() * 3_600_000.0 + m.trunc() * 60_000.0 + s.trunc() * 1000.0 + ms.trunc()
}

fn make_day(y: f64, m: f64, d: f64) -> f64 {
    if !(y.is_finite() && m.is_finite() && d.is_finite()) {
        return f64::NAN;
    }
    let (y, m) = (y.trunc(), m.trunc());
    let ym = y + (m / 12.0).floor();
    if ym.abs() > 400_000.0 {
        return f64::NAN;
    }
    days_from_civil(ym as i64, m.rem_euclid(12.0) as i64 + 1, 1) as f64 + d.trunc() - 1.0
}

fn make_date(day: f64, time: f64) -> f64 {
    let t = day * DAY + time;
    if t.is_finite() { t } else { f64::NAN }
}

/// Date from year, month (from 0), day, hours, minutes, seconds and milliseconds.
fn make(c: &[f64; 7]) -> f64 {
    make_date(make_day(c[0], c[1], c[2]), make_time(c[3], c[4], c[5], c[6]))
}

fn time_clip(t: f64) -> f64 {
    if t.abs() <= 8.64e15 { t.trunc() + 0.0 } else { f64::NAN }
}

fn local_time(t: f64) -> f64 {
    t + Zone::local().offset_at(t)
}
/// Out-of-range input stays out of range.
fn to_utc(t: f64) -> f64 {
    if t.abs() < 8.65e15 { Zone::local().to_utc(t) } else { f64::NAN }
}

pub(super) fn now() -> f64 {
    let ms = match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_millis() as f64,
        Err(e) => -(e.duration().as_millis() as f64),
    };
    time_clip(ms)
}

// ---------------------------------------------------------------- construction

/// Years 0 to 99 mean 1900 to 1999.
fn full_year(y: f64) -> f64 {
    let t = y.trunc();
    if (0.0..=99.0).contains(&t) { 1900.0 + t } else { y }
}

/// Date components from constructor-style arguments.
fn components(ctx: &mut Context, args: &[Value]) -> JsResult<f64> {
    let mut c = [f64::NAN, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
    for (i, v) in args.iter().take(7).enumerate() {
        c[i] = ctx.to_number(v)?;
    }
    c[0] = full_year(c[0]);
    Ok(make(&c))
}

fn date_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    if nt.is_none() {
        return Ok(text(now(), true, true).into());
    }
    let t = match args {
        [] => now(),
        [Value::Object(o)] if let Kind::Date(d) = o.kind() => d.get(),
        [v] => match ctx.to_primitive(v, Hint::Default)? {
            Value::String(s) => parse(&s),
            v => time_clip(ctx.to_number(&v)?),
        },
        _ => time_clip(to_utc(components(ctx, args)?)),
    };
    let proto = ctx.proto_from_ctor(nt, I::DateP)?;
    Ok(Object::new(Kind::Date(Cell::new(t)), Some(proto)).into())
}

fn utc(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    Ok(time_clip(components(ctx, args)?).into())
}

// ---------------------------------------------------------------- getters and setters

fn this_time<'a>(ctx: &mut Context, this: &'a Value) -> JsResult<&'a Cell<f64>> {
    match this {
        Value::Object(o) if let Kind::Date(d) = o.kind() => Ok(d),
        _ => Err(ctx.type_error("this is not a Date object.")),
    }
}

fn get_part(ctx: &mut Context, this: &Value, utc: bool, f: fn(Fields) -> i64) -> JsResult<Value> {
    let t = this_time(ctx, this)?.get();
    if t.is_nan() {
        return Ok(t.into());
    }
    Ok(f(fields(if utc { t } else { local_time(t) })).into())
}

/// Sets components `first..first + args`, at most `max` of them.
fn set_parts(ctx: &mut Context, this: &Value, args: &[Value], first: usize, max: usize, utc: bool) -> JsResult<Value> {
    let cell = this_time(ctx, this)?;
    let t = cell.get();
    let mut new = [f64::NAN; 4];
    let n = args.len().clamp(1, max);
    for (i, slot) in new[..n].iter_mut().enumerate() {
        *slot = ctx.to_number(args.at(i))?;
    }
    Ok(store_parts(cell, t, &new[..n], first, utc).into())
}

/// Replaces components of time value `t` and stores the result.
fn store_parts(cell: &Cell<f64>, mut t: f64, new: &[f64], first: usize, utc: bool) -> f64 {
    if !t.is_nan() {
        t = if utc { t } else { local_time(t) };
    } else if first == 0 {
        t = 0.0;
    } else {
        return t;
    }
    let f = fields(t);
    let mut c = [f.year, f.month - 1, f.day, f.hour, f.minute, f.second, f.ms].map(|v| v as f64);
    c[first..first + new.len()].copy_from_slice(new);
    let r = make(&c);
    let r = time_clip(if utc { r } else { to_utc(r) });
    cell.set(r);
    r
}

fn set_year(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let cell = this_time(ctx, this)?;
    let t = cell.get();
    let y = full_year(ctx.to_number(args.at(0))?);
    Ok(store_parts(cell, t, &[y], 0, false).into())
}

// ---------------------------------------------------------------- formatting

fn year_text(y: i64) -> String {
    format!("{}{:04}", if y < 0 { "-" } else { "" }, y.abs())
}

/// `Date.prototype.toString` and its date-only and time-only variants.
fn text(t: f64, date: bool, time: bool) -> String {
    if t.is_nan() {
        return "Invalid Date".into();
    }
    let zone = Zone::local();
    let ty = zone.at((t / 1000.0).floor() as i64);
    let f = fields(t + ty.offset as f64 * 1000.0);
    let mut s = String::new();
    if date {
        let (w, m) = (DAYS[f.weekday as usize], MONTHS[f.month as usize - 1]);
        s = format!("{} {} {:02} {}", &w[..3], &m[..3], f.day, year_text(f.year));
    }
    if time {
        let sign = if ty.offset < 0 { '-' } else { '+' };
        let m = ty.offset.abs() / 60;
        let name = zone.long_name(ty).unwrap_or_else(|| gmt_name(ty.offset, true));
        s += &format!(
            "{}{:02}:{:02}:{:02} GMT{sign}{:02}{:02} ({name})",
            if date { " " } else { "" },
            f.hour,
            f.minute,
            f.second,
            m / 60,
            m % 60
        );
    }
    s
}

fn to_utc_string(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let t = this_time(ctx, this)?.get();
    if t.is_nan() {
        return Ok("Invalid Date".into());
    }
    let f = fields(t);
    let (w, m) = (DAYS[f.weekday as usize], MONTHS[f.month as usize - 1]);
    let year = year_text(f.year);
    Ok(format!(
        "{}, {:02} {} {year} {:02}:{:02}:{:02} GMT",
        &w[..3],
        f.day,
        &m[..3],
        f.hour,
        f.minute,
        f.second
    )
    .into())
}

fn to_iso(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let t = this_time(ctx, this)?.get();
    if t.is_nan() {
        return Err(ctx.range_error("Invalid time value"));
    }
    let f = fields(t);
    let year = match f.year {
        y @ 0..=9999 => format!("{y:04}"),
        y => format!("{}{:06}", if y < 0 { '-' } else { '+' }, y.abs()),
    };
    Ok(format!(
        "{year}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        f.month, f.day, f.hour, f.minute, f.second, f.ms
    )
    .into())
}

fn to_json(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let o = Value::Object(ctx.to_object(this)?);
    let tv = ctx.to_primitive(&o, Hint::Number)?;
    if tv.as_f64().is_some_and(|n| !n.is_finite()) {
        return Ok(Value::Null);
    }
    ctx.invoke(&o, "toISOString", &[])
}

fn to_locale(ctx: &mut Context, this: &Value, args: &[Value], date: bool, time: bool) -> JsResult<Value> {
    let t = this_time(ctx, this)?.get();
    super::intl::date_to_locale_string(ctx, (t, super::intl::Moment::Date), args.at(0), args.at(1), (date, time), None)
}

fn to_primitive(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let Value::Object(o) = this else {
        return Err(ctx.type_error("Date.prototype[Symbol.toPrimitive] called on non-object"));
    };
    let hint = args.at(0).as_str().map(|s| s.to_string());
    let order = match hint.as_deref() {
        Some("string" | "default") => [K::toString, K::valueOf],
        Some("number") => [K::valueOf, K::toString],
        _ => return Err(ctx.type_error("Invalid hint")),
    };
    for k in order {
        let f = ctx.get(o, k)?;
        if f.is_callable() {
            let r = ctx.call(&f, this, &[])?;
            if !r.is_object() {
                return Ok(r);
            }
        }
    }
    Err(ctx.type_error("Cannot convert object to primitive value"))
}

// ---------------------------------------------------------------- parsing

/// `Date.parse`: the ISO format, then a forgiving parser in the style of V8's that covers
/// `toString`, `toUTCString`, RFC 2822 and common American formats.
pub(super) fn parse(s: &JsStr) -> f64 {
    // Exotic spaces appear in localized output; anything else outside ASCII is an error.
    let text: String = s.to_string().trim().chars().map(|c| if c.is_whitespace() { ' ' } else { c }).collect();
    if !text.is_ascii() {
        return f64::NAN;
    }
    let mut p = Scanner { s: text.as_bytes(), i: 0 };
    let t = match iso(&mut p) {
        Some(t) => t,
        None => loose(&mut Scanner { s: text.as_bytes(), i: 0 }).unwrap_or(f64::NAN),
    };
    time_clip(t)
}

struct Scanner<'a> {
    s: &'a [u8],
    i: usize,
}

impl Scanner<'_> {
    fn peek(&self) -> u8 {
        self.s.get(self.i).copied().unwrap_or(0)
    }
    fn eat(&mut self, c: u8) -> bool {
        let r = self.peek() == c;
        self.i += (r && c != 0) as usize;
        r
    }
    fn done(&self) -> bool {
        self.i >= self.s.len()
    }
    /// Exactly `n` digits.
    fn fixed(&mut self, n: usize) -> Option<f64> {
        let d = self.s.get(self.i..self.i + n)?;
        if !d.iter().all(u8::is_ascii_digit) {
            return None;
        }
        self.i += n;
        Some(d.iter().fold(0.0, |v, c| v * 10.0 + (c - b'0') as f64))
    }
    /// A run of digits: value and length.
    fn number(&mut self) -> Option<(f64, usize)> {
        let n = self.s[self.i.min(self.s.len())..].iter().take_while(|c| c.is_ascii_digit()).count();
        if n == 0 { None } else { Some((self.fixed(n)?, n)) }
    }
    /// Digits after a decimal point, as milliseconds.
    fn fraction(&mut self) -> Option<f64> {
        let (v, n) = self.number()?;
        Some((v / 10f64.powi(n as i32 - 3)).floor())
    }
}

/// The ECMAScript date time format. None: some other format. NaN: right format, bad values.
fn iso(p: &mut Scanner) -> Option<f64> {
    let sign = p.peek();
    let extended = matches!(sign, b'+' | b'-');
    let mut c = [0.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0];
    c[0] = if extended {
        p.i += 1;
        let y = p.fixed(6)?;
        if sign == b'-' && y == 0.0 {
            return Some(f64::NAN);
        }
        if sign == b'-' { -y } else { y }
    } else {
        p.fixed(4)?
    };
    if p.eat(b'-') {
        c[1] = p.fixed(2)?;
        if p.eat(b'-') {
            c[2] = p.fixed(2)?;
        }
    }
    let mut offset = Some(0.0);
    if p.eat(b'T') || p.eat(b't') {
        offset = None;
        c[3] = p.fixed(2)?;
        if !p.eat(b':') {
            return None;
        }
        c[4] = p.fixed(2)?;
        if p.eat(b':') {
            c[5] = p.fixed(2)?;
            if p.eat(b'.') || p.eat(b',') {
                c[6] = p.fraction()?;
            }
        }
        if p.eat(b'Z') || p.eat(b'z') {
            offset = Some(0.0);
        } else if matches!(p.peek(), b'+' | b'-') {
            let sign = if p.peek() == b'-' { -1.0 } else { 1.0 };
            p.i += 1;
            let h = p.fixed(2)?;
            p.eat(b':');
            let m = p.fixed(2)?;
            if h > 23.0 || m > 59.0 {
                return Some(f64::NAN);
            }
            offset = Some(sign * (h * 60.0 + m) * 60_000.0);
        }
    }
    if !p.done() {
        return None;
    }
    let [y, month, d, ..] = c;
    if !(1.0..=12.0).contains(&month) || !valid_time(&c) {
        return Some(f64::NAN);
    }
    // The last day, counted back from the first of the next month.
    let (y, m) = (y as i64, month as i64);
    let next = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    let last = days_from_civil(next.0, next.1, 1) - days_from_civil(y, m, 1);
    if d < 1.0 || d > last as f64 {
        return Some(f64::NAN);
    }
    c[1] -= 1.0;
    Some(finish(&c, offset))
}

fn valid_time(c: &[f64; 7]) -> bool {
    let [.., h, m, s, ms] = *c;
    m < 60.0 && s < 60.0 && (h < 24.0 || (h == 24.0 && m == 0.0 && s == 0.0 && ms == 0.0))
}

/// Without an offset (in milliseconds) the time is local.
fn finish(c: &[f64; 7], offset: Option<f64>) -> f64 {
    let t = make(c);
    match offset {
        Some(o) => t - o,
        None => to_utc(t),
    }
}

fn loose(p: &mut Scanner) -> Option<f64> {
    let mut numbers: Vec<f64> = Vec::new();
    let mut month = None;
    let mut time: Option<[f64; 4]> = None;
    let mut afternoon = None;
    let mut offset = None;
    while !p.done() {
        let c = p.peek();
        if c == b'(' {
            // Comments nest.
            let mut depth = 0;
            while !p.done() {
                depth += (p.peek() == b'(') as i32 - (p.peek() == b')') as i32;
                p.i += 1;
                if depth == 0 {
                    break;
                }
            }
        } else if c.is_ascii_alphabetic() {
            let start = p.i;
            while p.peek().is_ascii_alphabetic() {
                p.i += 1;
            }
            let w = String::from_utf8_lossy(&p.s[start..p.i]).to_ascii_lowercase();
            let named = |list: &[&str]| w.get(..3).and_then(|w| list.iter().position(|m| m[..3].eq_ignore_ascii_case(w)));
            let hours = |h: f64| Some(h * 3_600_000.0);
            match w.as_str() {
                "am" | "pm" => afternoon = Some(w == "pm"),
                "z" | "ut" | "utc" | "gmt" => offset = Some(0.0),
                "edt" => offset = hours(-4.0),
                "est" | "cdt" => offset = hours(-5.0),
                "cst" | "mdt" => offset = hours(-6.0),
                "mst" | "pdt" => offset = hours(-7.0),
                "pst" => offset = hours(-8.0),
                _ => match named(&MONTHS) {
                    Some(m) => month = Some(m as f64 + 1.0),
                    None if named(&DAYS).is_some() || numbers.is_empty() => {}
                    None => return None,
                },
            }
        } else if matches!(c, b'+' | b'-') && (time.is_some() || offset.is_some()) {
            p.i += 1;
            let sign = if c == b'-' { -1.0 } else { 1.0 };
            let (n, len) = p.number()?;
            let minutes = if p.eat(b':') {
                n * 60.0 + p.number()?.0
            } else if len <= 2 {
                n * 60.0
            } else {
                (n / 100.0).floor() * 60.0 + n % 100.0
            };
            offset = Some(sign * minutes * 60_000.0);
        } else if c.is_ascii_digit() {
            let (n, _) = p.number()?;
            if p.peek() == b':' && time.is_none() {
                p.i += 1;
                let mut t = [n, p.number()?.0, 0.0, 0.0];
                if p.eat(b':') {
                    t[2] = p.number()?.0;
                    if p.eat(b'.') {
                        t[3] = p.fraction()?;
                    }
                }
                time = Some(t);
            } else {
                numbers.push(n);
            }
        } else if matches!(c, b' ' | b',' | b'/' | b'-' | b'.') || (c == b'+' && p.i == 0) {
            p.i += 1;
        } else {
            return None;
        }
    }
    if numbers.is_empty() || numbers.len() > if month.is_some() { 2 } else { 3 } {
        return None;
    }
    numbers.resize(3, 1.0);
    let is_day = |n: f64| (1.0..=31.0).contains(&n);
    let [a, b, c] = [numbers[0], numbers[1], numbers[2]];
    let (y, m, d) = match month {
        Some(m) if is_day(a) => (b, m, a),
        Some(m) => (a, m, b),
        None if is_day(a) => (c, a, b),
        None => (a, b, c),
    };
    let y = match y {
        0.0..50.0 => y + 2000.0,
        50.0..100.0 => y + 1900.0,
        _ => y,
    };
    let [mut h, min, s, ms] = time.unwrap_or_default();
    if let Some(pm) = afternoon {
        if !(1.0..=12.0).contains(&h) {
            return None;
        }
        h = h % 12.0 + if pm { 12.0 } else { 0.0 };
    }
    let parts = [y, m - 1.0, d, h, min, s, ms];
    if !(1.0..=12.0).contains(&m) || !is_day(d) || !valid_time(&parts) {
        return None;
    }
    Some(finish(&parts, offset))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendar() {
        for d in [-719468, -1, 0, 59, 60, 11016, 19782, 100_000_000, -100_000_000] {
            let (y, m, day) = civil_from_days(d);
            assert_eq!(days_from_civil(y, m, day), d);
        }
        assert_eq!(civil_from_days(100_000_000), (275760, 9, 13));
    }

    #[test]
    fn parsing() {
        let p = |s: &str| parse(&JsStr::from(s));
        let t = 1577934245000.0; // 2020-01-02T03:04:05Z
        for s in [
            "2020-01-02T03:04:05Z",
            "2020-01-02T03:04:05.000+00:00",
            "Thu Jan 02 2020 03:04:05 GMT+0000 (Coordinated Universal Time)",
            "Thu, 02 Jan 2020 03:04:05 GMT",
            "Wed, 01 Jan 2020 22:04:05 -0500",
            "January 2, 2020 3:04:05 AM UTC",
            "1/2/2020, 3:04:05 AM Z",
            "2020/01/02 03:04:05 GMT",
        ] {
            assert_eq!(p(s), t, "{s}");
        }
        assert_eq!(p("2020-01-02"), 1577923200000.0);
        assert_eq!(p("2020-01-01T24:00Z"), 1577923200000.0);
        for s in ["", "hello", "2020-02-30", "2020-13-01", "-000000-01-01T00:00:00Z", "12:00", "2020-01-01T25:00Z"] {
            assert!(p(s).is_nan(), "{s}");
        }
    }
}
