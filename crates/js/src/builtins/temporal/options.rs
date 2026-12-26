//! Options and property bags. The order in which properties are read is part of the standard.

use super::parse;
use super::relative::Precision;
use super::zone::{Disambiguation, OffsetUse};
use super::*;

/// An options argument, maybe missing.
pub(super) struct Options(Option<Object>);

/// How many digits follow the seconds.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Digits {
    /// No seconds at all.
    Minute,
    Auto,
    Fixed(usize),
}
/// Digits, and what to round to for them.
pub(super) struct SecondsPrecision {
    pub digits: Digits,
    pub step: i128,
}

/// Which units an option takes.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Group {
    Date,
    Time,
    DateTime,
}
impl Group {
    fn has(self, u: Unit) -> bool {
        self == Group::DateTime || u.is_date() == (self == Group::Date)
    }
}
/// A unit option as given. Whether the unit is of use is checked later than its name.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum UnitOption {
    Missing,
    Auto,
    Unit(Unit),
}

impl Options {
    pub fn new(ctx: &mut Context, v: &Value) -> JsResult<Options> {
        match v {
            Value::Undefined => Ok(Options(None)),
            Value::Object(o) => Ok(Options(Some(o.clone()))),
            _ => Err(ctx.type_error("Options must be an object")),
        }
    }
    /// Options that may be given as a string, meaning the property `name`.
    pub fn or_unit(ctx: &mut Context, v: &Value, name: &str) -> JsResult<Options> {
        match v {
            Value::Undefined => Err(ctx.type_error("Options are required")),
            Value::String(_) => {
                let o = ctx.new_object_with_proto(None);
                ctx.def(&o, name, v.clone(), ALL);
                Ok(Options(Some(o)))
            }
            _ => Options::new(ctx, v),
        }
    }
    pub fn get(&self, ctx: &mut Context, name: &str) -> JsResult<Value> {
        self.0.as_ref().map_or(Ok(Value::Undefined), |o| ctx.get(o, name))
    }
    /// The one of `values` that an option names, else the first.
    fn choice<T: Copy>(&self, ctx: &mut Context, name: &str, values: &[(&str, T)]) -> JsResult<T> {
        let v = self.get(ctx, name)?;
        if v.is_undefined() {
            return Ok(values[0].1);
        }
        let s = ctx.to_string(&v)?.to_string();
        match values.iter().find(|v| v.0 == s) {
            Some(v) => Ok(v.1),
            None => Err(ctx.range_error(&format!("Invalid value for option {name}: {s}"))),
        }
    }
    /// Whether to move dates that do not exist into range, rather than refusing them.
    pub fn constrain(&self, ctx: &mut Context) -> JsResult<bool> {
        self.choice(ctx, "overflow", &[("constrain", true), ("reject", false)])
    }
    pub fn disambiguation(&self, ctx: &mut Context) -> JsResult<Disambiguation> {
        use Disambiguation::*;
        let all = [("compatible", Compatible), ("earlier", Earlier), ("later", Later), ("reject", Reject)];
        self.choice(ctx, "disambiguation", &all)
    }
    pub fn offset(&self, ctx: &mut Context, default: OffsetUse) -> JsResult<OffsetUse> {
        let all = [
            ("prefer", OffsetUse::Prefer),
            ("use", OffsetUse::Use),
            ("ignore", OffsetUse::Ignore),
            ("reject", OffsetUse::Reject),
        ];
        let v = self.get(ctx, "offset")?;
        if v.is_undefined() {
            return Ok(default);
        }
        let s = ctx.to_string(&v)?.to_string();
        match all.iter().find(|a| a.0 == s) {
            Some(a) => Ok(a.1),
            None => Err(ctx.range_error(&format!("Invalid value for option offset: {s}"))),
        }
    }
    /// `[u-ca=iso8601]` if it is to be shown.
    pub fn calendar_name(&self, ctx: &mut Context) -> JsResult<&'static str> {
        let all = [("auto", ""), ("always", "[u-ca=iso8601]"), ("never", ""), ("critical", "[!u-ca=iso8601]")];
        self.choice(ctx, "calendarName", &all)
    }
    /// What precedes the name of the time zone, if that is to be shown.
    pub fn time_zone_name(&self, ctx: &mut Context) -> JsResult<Option<&'static str>> {
        self.choice(ctx, "timeZoneName", &[("auto", Some("[")), ("never", None), ("critical", Some("[!"))])
    }
    pub fn show_offset(&self, ctx: &mut Context) -> JsResult<bool> {
        self.choice(ctx, "offset", &[("auto", true), ("never", false)])
    }

    pub fn rounding_mode(&self, ctx: &mut Context, default: Rounding) -> JsResult<Rounding> {
        let v = self.get(ctx, "roundingMode")?;
        if v.is_undefined() {
            return Ok(default);
        }
        let s = ctx.to_string(&v)?.to_string();
        match Rounding::NAMES.iter().position(|n| *n == s) {
            Some(i) => Ok(Rounding::ALL[i]),
            None => Err(ctx.range_error(&format!("Invalid value for option roundingMode: {s}"))),
        }
    }
    pub fn increment(&self, ctx: &mut Context) -> JsResult<i64> {
        let v = self.get(ctx, "roundingIncrement")?;
        if v.is_undefined() {
            return Ok(1);
        }
        let n = ctx.to_number(&v)?.trunc();
        if !(1.0..=1e9).contains(&n) {
            return Err(ctx.range_error("roundingIncrement is out of range"));
        }
        Ok(n as i64)
    }
    pub fn unit(&self, ctx: &mut Context, name: &str) -> JsResult<UnitOption> {
        let v = self.get(ctx, name)?;
        if v.is_undefined() {
            return Ok(UnitOption::Missing);
        }
        let s = ctx.to_string(&v)?.to_string();
        if s == "auto" {
            return Ok(UnitOption::Auto);
        }
        match UNITS.iter().find(|u| s.strip_prefix(u.1).is_some_and(|rest| rest.is_empty() || rest == "s")) {
            Some(u) => Ok(UnitOption::Unit(u.0)),
            None => Err(ctx.range_error(&format!("Invalid value for option {name}: {s}"))),
        }
    }
    /// The unit to round to, which has to be there.
    pub fn smallest(ctx: &mut Context, u: UnitOption, group: Group) -> JsResult<Unit> {
        match u {
            UnitOption::Missing => Err(ctx.range_error("smallestUnit is required")),
            _ => Ok(unit_of(ctx, u, group)?.unwrap_or(Unit::Nanosecond)),
        }
    }

    /// `fractionalSecondDigits`
    pub fn digits(&self, ctx: &mut Context) -> JsResult<Digits> {
        let v = self.get(ctx, "fractionalSecondDigits")?;
        match v {
            Value::Undefined => Ok(Digits::Auto),
            Value::Int(_) | Value::Float(_) => {
                let n = ctx.to_number(&v)?.floor();
                if !(0.0..=9.0).contains(&n) {
                    return Err(ctx.range_error("fractionalSecondDigits is out of range"));
                }
                Ok(Digits::Fixed(n as usize))
            }
            _ => match ctx.to_string(&v)?.to_string().as_str() {
                "auto" => Ok(Digits::Auto),
                _ => Err(ctx.range_error("Invalid value for option fractionalSecondDigits")),
            },
        }
    }

    /// Reads what `until` and `since` round to.
    pub fn difference(
        &self,
        ctx: &mut Context,
        since: bool,
        group: Group,
        smallest_allowed: Unit,
        largest_default: Unit,
    ) -> JsResult<Precision> {
        let largest = self.unit(ctx, "largestUnit")?;
        let increment = self.increment(ctx)?;
        let mode = self.rounding_mode(ctx, Rounding::Trunc)?;
        let smallest = self.unit(ctx, "smallestUnit")?;
        // For year-months, days and weeks are no use although they are dates.
        let check = |ctx: &mut Context, u: Option<Unit>| match u {
            Some(u) if u > smallest_allowed => Err(ctx.range_error("Unit is not possible here")),
            u => Ok(u),
        };
        let largest = match largest {
            UnitOption::Auto => None,
            u => {
                let u = unit_of(ctx, u, group)?;
                check(ctx, u)?
            }
        };
        let smallest = unit_of(ctx, smallest, group)?;
        let smallest = check(ctx, smallest)?.unwrap_or(smallest_allowed);
        let largest = largest.unwrap_or(largest_default.min(smallest));
        if largest > smallest {
            return Err(ctx.range_error("largestUnit is smaller than smallestUnit"));
        }
        if let Some(max) = smallest.per_next() {
            check_increment(ctx, increment, max, false)?;
        }
        Ok(Precision { largest, smallest, increment, mode: if since { mode.negate() } else { mode } })
    }
}

/// The unit an option gives, if it is of the wanted kind.
pub(super) fn unit_of(ctx: &mut Context, u: UnitOption, group: Group) -> JsResult<Option<Unit>> {
    match u {
        UnitOption::Missing => Ok(None),
        UnitOption::Unit(u) if group.has(u) => Ok(Some(u)),
        _ => Err(ctx.range_error("Unit is not possible here")),
    }
}

/// Increments have to divide the next larger unit, and be smaller unless `inclusive`.
pub(super) fn check_increment(ctx: &mut Context, n: i64, max: i128, inclusive: bool) -> JsResult<()> {
    if n as i128 > (if inclusive { max } else { max - 1 }).max(1) || max % n as i128 != 0 {
        return Err(ctx.range_error("roundingIncrement does not divide the next larger unit"));
    }
    Ok(())
}

/// Digits and rounding from `smallestUnit` and `fractionalSecondDigits`.
pub(super) fn seconds_precision(ctx: &mut Context, smallest: UnitOption, digits: Digits) -> JsResult<SecondsPrecision> {
    let unit = unit_of(ctx, smallest, Group::Time)?;
    let digits = match unit {
        Some(Unit::Hour) => return Err(ctx.range_error("smallestUnit cannot be hour here")),
        Some(Unit::Minute) => return Ok(SecondsPrecision { digits: Digits::Minute, step: Unit::Minute.len() }),
        Some(Unit::Second) => Digits::Fixed(0),
        Some(Unit::Millisecond) => Digits::Fixed(3),
        Some(Unit::Microsecond) => Digits::Fixed(6),
        Some(_) => Digits::Fixed(9),
        None => digits,
    };
    Ok(SecondsPrecision { digits, step: if let Digits::Fixed(n) = digits { 10i128.pow(9 - n as u32) } else { 1 } })
}

/// `.5`, or as many digits as asked for.
pub(super) fn fraction_text(ns: i64, digits: Digits) -> String {
    let all = format!(".{ns:09}");
    match digits {
        Digits::Auto if ns == 0 => String::new(),
        Digits::Auto => all.trim_end_matches('0').into(),
        Digits::Fixed(n) if n > 0 => all[..=n].into(),
        _ => String::new(),
    }
}
pub(super) fn time_text(t: i128, digits: Digits) -> String {
    let [h, m, s, ..] = time_parts(t);
    let mut r = format!("{h:02}:{m:02}");
    if digits != Digits::Minute {
        r += &format!(":{s:02}{}", fraction_text((t % Unit::Second.len()) as i64, digits));
    }
    r
}
pub(super) fn year_text(y: i64) -> String {
    match y {
        0..=9999 => format!("{y:04}"),
        _ => format!("{}{:06}", if y < 0 { '-' } else { '+' }, y.abs()),
    }
}
pub(super) fn date_text(d: Date) -> String {
    format!("{}-{:02}-{:02}", year_text(d.year), d.month, d.day)
}

// ---------------------------------------------------------------- calendars

/// Checks the identifier of a calendar.
pub(super) fn check_calendar(ctx: &mut Context, id: &str) -> JsResult<()> {
    if id.eq_ignore_ascii_case("iso8601") {
        return Ok(());
    }
    Err(ctx.range_error(&format!("Calendar {id} is not supported")))
}
/// The calendar argument of constructors.
pub(super) fn calendar_argument(ctx: &mut Context, v: &Value) -> JsResult<()> {
    match v {
        Value::Undefined => Ok(()),
        Value::String(s) => check_calendar(ctx, &s.to_string()),
        _ => Err(ctx.type_error("Calendar must be a string")),
    }
}
/// A calendar as an identifier, an object that has one or a string of a date.
pub(super) fn to_calendar(ctx: &mut Context, v: &Value) -> JsResult<()> {
    if !matches!(item(v), None | Some(Item::Instant(_) | Item::Time(_) | Item::Duration(_))) {
        return Ok(());
    }
    let Value::String(s) = v else { return Err(ctx.type_error("Calendar must be a string")) };
    let s = s.to_string();
    let goals = [parse::Goal::Time, parse::Goal::YearMonth, parse::Goal::MonthDay, parse::Goal::DateTime];
    match goals.into_iter().find_map(|g| parse::date_time(&s, g).ok()) {
        Some(p) => check_calendar(ctx, p.calendar.as_deref().unwrap_or("iso8601")),
        None => check_calendar(ctx, &s),
    }
}

// ---------------------------------------------------------------- numbers

/// ToIntegerWithTruncation. Numbers too large for dates stay too large.
pub(super) fn integer(ctx: &mut Context, v: &Value) -> JsResult<i64> {
    let n = ctx.to_number(v)?;
    if !n.is_finite() {
        return Err(ctx.range_error("Number must be finite"));
    }
    Ok((n as i64).clamp(-1 << 53, 1 << 53))
}
fn positive(ctx: &mut Context, v: &Value) -> JsResult<i64> {
    let n = integer(ctx, v)?;
    if n > 0 { Ok(n) } else { Err(ctx.range_error("Number must be positive")) }
}
/// The first arguments, all integers.
pub(super) fn integers<const N: usize>(ctx: &mut Context, args: &[Value]) -> JsResult<[i64; N]> {
    let mut r = [0; N];
    for (i, slot) in r.iter_mut().enumerate() {
        *slot = integer(ctx, args.at(i))?;
    }
    Ok(r)
}
/// The arguments from `first` on that are parts of a time, 0 if missing.
pub(super) fn time_arguments(ctx: &mut Context, args: &[Value], first: usize) -> JsResult<[i64; 6]> {
    let mut r = [0; 6];
    for (i, slot) in r.iter_mut().enumerate() {
        let v = args.at(first + i);
        if !v.is_undefined() {
            *slot = integer(ctx, v)?;
        }
    }
    Ok(r)
}

// ---------------------------------------------------------------- property bags

/// Dates and times as given by the properties of an object.
#[derive(Clone, Default)]
pub(super) struct Fields {
    pub year: Option<i64>,
    pub month: Option<i64>,
    pub month_code: Option<String>,
    pub day: Option<i64>,
    /// Hours to nanoseconds.
    pub time: [Option<i64>; 6],
    pub offset: Option<parse::Offset>,
    pub zone: Option<TimeZone>,
}

/// Which properties to look at.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Has {
    Date,
    YearMonth,
    MonthDay,
    Year,
    Day,
    Time,
    DateTime,
    /// A date and time with an offset, and with a time zone if the flag is set.
    Zoned(bool),
}

impl Fields {
    pub fn of(t: DateTime) -> Fields {
        Fields {
            year: Some(t.date.year),
            month_code: Some(month_code(t.date)),
            day: Some(t.date.day),
            time: time_parts(t.time).map(Some),
            ..Default::default()
        }
    }

    /// PrepareCalendarFields. All may be missing.
    pub fn read(ctx: &mut Context, o: &Object, has: Has) -> JsResult<Fields> {
        let mut f = Fields::default();
        let year = !matches!(has, Has::Day | Has::Time);
        let month = year && has != Has::Year;
        let day = !matches!(has, Has::Year | Has::YearMonth | Has::Time);
        let time = matches!(has, Has::Time | Has::DateTime | Has::Zoned(_));
        let offset = matches!(has, Has::Zoned(_));
        // In alphabetical order
        type Read = fn(&mut Context, &Value, &mut Fields) -> JsResult<()>;
        let all: [(&str, bool, Read); 12] = [
            ("day", day, |c, v, f| { f.day = Some(positive(c, v)?); Ok(()) }),
            ("hour", time, |c, v, f| { f.time[0] = Some(integer(c, v)?); Ok(()) }),
            ("microsecond", time, |c, v, f| { f.time[4] = Some(integer(c, v)?); Ok(()) }),
            ("millisecond", time, |c, v, f| { f.time[3] = Some(integer(c, v)?); Ok(()) }),
            ("minute", time, |c, v, f| { f.time[1] = Some(integer(c, v)?); Ok(()) }),
            ("month", month, |c, v, f| { f.month = Some(positive(c, v)?); Ok(()) }),
            ("monthCode", month, |c, v, f| {
                let s = string(c, v)?;
                let b = s.as_bytes();
                let digits = b.len() >= 3 && b[0] == b'M' && b[1..3].iter().all(u8::is_ascii_digit);
                if !digits || !matches!(&b[3..], b"" | b"L") || s == "M00" {
                    return Err(c.range_error(&format!("Invalid month code {s}")));
                }
                f.month_code = Some(s);
                Ok(())
            }),
            ("nanosecond", time, |c, v, f| { f.time[5] = Some(integer(c, v)?); Ok(()) }),
            ("offset", offset, |c, v, f| {
                let s = string(c, v)?;
                let o = parse::offset(&s);
                f.offset = Some(c.ranged(o)?);
                Ok(())
            }),
            ("second", time, |c, v, f| { f.time[2] = Some(integer(c, v)?); Ok(()) }),
            ("timeZone", has == Has::Zoned(true), |c, v, f| { f.zone = Some(zoned::to_zone(c, v)?); Ok(()) }),
            ("year", year, |c, v, f| { f.year = Some(integer(c, v)?); Ok(()) }),
        ];
        for (name, wanted, read) in all {
            if wanted {
                let v = ctx.get(o, name)?;
                if !v.is_undefined() {
                    read(ctx, &v, &mut f)?;
                }
            }
        }
        Ok(f)
    }
    pub fn is_empty(&self) -> bool {
        self.year.or(self.month).or(self.day).is_none()
            && self.month_code.is_none()
            && self.time == [None; 6]
            && self.offset.is_none()
            && self.zone.is_none()
    }

    /// These fields, with those of `new` put over them.
    pub fn merge(self, new: Fields) -> Fields {
        let month = new.month.is_some() || new.month_code.is_some();
        let mut time = self.time;
        time.iter_mut().zip(new.time).for_each(|(old, new)| *old = new.or(*old));
        Fields {
            year: new.year.or(self.year),
            month: if month { new.month } else { self.month },
            month_code: if month { new.month_code } else { self.month_code },
            day: new.day.or(self.day),
            time,
            offset: new.offset.or(self.offset),
            zone: new.zone.or(self.zone),
        }
    }

    /// The date; a missing year is only fine for month-days, a missing day for year-months.
    pub fn date(&self, ctx: &mut Context, constrain: bool, has: Has) -> JsResult<Date> {
        let year = match self.year {
            None if has == Has::MonthDay => 1972,
            None => return Err(ctx.type_error("year is missing")),
            Some(y) => y,
        };
        let day = match self.day {
            None if has == Has::YearMonth => 1,
            None => return Err(ctx.type_error("day is missing")),
            Some(d) => d,
        };
        let month = match (&self.month_code, self.month) {
            (None, None) => return Err(ctx.type_error("month is missing")),
            (None, Some(m)) => m,
            (Some(code), m) => {
                let n = code[1..3].parse().unwrap_or(0);
                if code.len() > 3 || n > 12 || m.is_some_and(|m| m != n) {
                    return Err(ctx.range_error(&format!("Invalid month code {code}")));
                }
                n
            }
        };
        ctx.ranged(Date::new(year, month, day).regulate(constrain))
    }
    pub fn time(&self, ctx: &mut Context, constrain: bool) -> JsResult<i128> {
        ctx.ranged(time_from_parts(self.time.map(|v| v.unwrap_or(0)), constrain))
    }
}

/// Strings, and objects that turn into one.
fn string(ctx: &mut Context, v: &Value) -> JsResult<String> {
    match ctx.to_primitive(v, crate::convert::Hint::String)? {
        Value::String(s) => Ok(s.to_string()),
        _ => Err(ctx.type_error("Value must be a string")),
    }
}

/// The argument of `with`: an object of new parts, of no time zone or calendar of its own.
pub(super) fn partial(ctx: &mut Context, v: &Value, has: Has) -> JsResult<Fields> {
    let bad = |ctx: &mut Context| Err(ctx.type_error("Argument must be an object with parts to change"));
    let Value::Object(o) = v else { return bad(ctx) };
    if item(v).is_some_and(|i| !matches!(i, Item::Instant(_) | Item::Duration(_)))
        || !ctx.get(o, "calendar")?.is_undefined()
        || !ctx.get(o, "timeZone")?.is_undefined()
    {
        return bad(ctx);
    }
    let f = Fields::read(ctx, o, has)?;
    if f.is_empty() { bad(ctx) } else { Ok(f) }
}
