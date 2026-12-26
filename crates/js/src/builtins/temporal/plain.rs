//! Dates and times without a time zone.

use super::options::*;
use super::parse::{Goal, Parsed, date_time};
use super::relative::Origin;
use super::zone::Disambiguation;
use super::*;
use crate::builtins::intl::date_to_locale_string;

pub(super) fn init(ctx: &mut Context, temporal: &Object) {
    date_class(ctx, temporal);
    time_class(ctx, temporal);
    date_time_class(ctx, temporal);
    year_month_class(ctx, temporal);
    month_day_class(ctx, temporal);
}

/// Parses a string for something without a time zone.
fn parse_plain(ctx: &mut Context, s: &JsStr, goal: Goal) -> JsResult<Parsed> {
    let p = ctx.ranged(date_time(&s.to_string(), goal))?;
    if p.z {
        return Err(ctx.range_error("Z stands for an instant, which this is not"));
    }
    if goal != Goal::Time {
        check_calendar(ctx, p.calendar.as_deref().unwrap_or("iso8601"))?;
    }
    Ok(p)
}
/// Object to read parts from; its calendar has been checked.
fn bag<'a>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a Object> {
    let Value::Object(o) = v else { return Err(ctx.type_error("Value must be an object or a string")) };
    check_bag_calendar(ctx, o)?;
    Ok(o)
}
pub(super) fn check_bag_calendar(ctx: &mut Context, o: &Object) -> JsResult<()> {
    let c = ctx.get(o, "calendar")?;
    if c.is_undefined() { Ok(()) } else { to_calendar(ctx, &c) }
}
/// Reads `overflow` from an options argument.
fn overflow(ctx: &mut Context, options: &Value) -> JsResult<bool> {
    Options::new(ctx, options)?.constrain(ctx)
}

fn to_date(ctx: &mut Context, v: &Value, options: &Value) -> JsResult<Date> {
    let known = match item(v) {
        Some(Item::Date(d)) => Some(*d),
        Some(Item::DateTime(t)) => Some(t.date),
        Some(Item::Zoned(z)) => Some(z.local().date),
        _ => None,
    };
    let date = if let Some(d) = known {
        overflow(ctx, options)?;
        d
    } else if let Value::String(s) = v {
        let p = parse_plain(ctx, s, Goal::DateTime)?;
        overflow(ctx, options)?;
        p.date()
    } else {
        let o = bag(ctx, v)?;
        let f = Fields::read(ctx, o, Has::Date)?;
        let constrain = overflow(ctx, options)?;
        f.date(ctx, constrain, Has::Date)?
    };
    ctx.ranged(date.check())
}

pub(super) fn to_time(ctx: &mut Context, v: &Value, options: &Value) -> JsResult<i128> {
    let known = match item(v) {
        Some(Item::Time(t)) => Some(*t),
        Some(Item::DateTime(t)) => Some(t.time),
        Some(Item::Zoned(z)) => Some(z.local().time),
        _ => None,
    };
    if let Some(t) = known {
        overflow(ctx, options)?;
        return Ok(t);
    }
    if let Value::String(s) = v {
        let p = parse_plain(ctx, s, Goal::Time)?;
        overflow(ctx, options)?;
        return Ok(p.time.unwrap_or(0));
    }
    let Value::Object(o) = v else { return Err(ctx.type_error("Value must be an object or a string")) };
    let f = Fields::read(ctx, o, Has::Time)?;
    if f.is_empty() {
        return Err(ctx.type_error("Object has no parts of a time"));
    }
    let constrain = overflow(ctx, options)?;
    f.time(ctx, constrain)
}
/// A time argument that may be left out for midnight.
fn time_or_midnight(ctx: &mut Context, v: &Value) -> JsResult<i128> {
    if v.is_undefined() { Ok(0) } else { to_time(ctx, v, &Value::Undefined) }
}

fn to_date_time(ctx: &mut Context, v: &Value, options: &Value) -> JsResult<DateTime> {
    let known = match item(v) {
        Some(Item::Date(d)) => Some(d.at(0)),
        Some(Item::DateTime(t)) => Some(*t),
        Some(Item::Zoned(z)) => Some(z.local()),
        _ => None,
    };
    let t = if let Some(t) = known {
        overflow(ctx, options)?;
        t
    } else if let Value::String(s) = v {
        let p = parse_plain(ctx, s, Goal::DateTime)?;
        overflow(ctx, options)?;
        p.date().at(p.time.unwrap_or(0))
    } else {
        let o = bag(ctx, v)?;
        let f = Fields::read(ctx, o, Has::DateTime)?;
        let constrain = overflow(ctx, options)?;
        f.date(ctx, constrain, Has::Date)?.at(f.time(ctx, constrain)?)
    };
    ctx.ranged(t.check())
}

fn to_year_month(ctx: &mut Context, v: &Value, options: &Value) -> JsResult<Date> {
    let date = if let Some(Item::YearMonth(d)) = item(v) {
        overflow(ctx, options)?;
        *d
    } else if let Value::String(s) = v {
        let p = parse_plain(ctx, s, Goal::YearMonth)?;
        overflow(ctx, options)?;
        Date { day: 1, ..p.date() }
    } else {
        let o = bag(ctx, v)?;
        let f = Fields::read(ctx, o, Has::YearMonth)?;
        let constrain = overflow(ctx, options)?;
        f.date(ctx, constrain, Has::YearMonth)?
    };
    // Checks the range.
    Item::YearMonth(date).value(ctx).map(|_| date)
}

fn to_month_day(ctx: &mut Context, v: &Value, options: &Value) -> JsResult<Date> {
    if let Some(Item::MonthDay(d)) = item(v) {
        overflow(ctx, options)?;
        return Ok(*d);
    }
    let date = if let Value::String(s) = v {
        let p = parse_plain(ctx, s, Goal::MonthDay)?;
        overflow(ctx, options)?;
        p.date()
    } else {
        let o = bag(ctx, v)?;
        let f = Fields::read(ctx, o, Has::Date)?;
        let constrain = overflow(ctx, options)?;
        f.date(ctx, constrain, Has::MonthDay)?
    };
    Ok(Date { year: 1972, ..date })
}

// ---------------------------------------------------------------- arithmetic

/// The duration argument of `add` and `subtract`.
fn change(ctx: &mut Context, v: &Value, sign: i64) -> JsResult<Duration> {
    let d = duration::to_duration(ctx, v)?;
    Ok(if sign < 0 { d.negated() } else { d })
}
fn add_to_date(ctx: &mut Context, d: Date, args: &[Value], sign: i64) -> JsResult<Value> {
    let mut span = change(ctx, args.at(0), sign)?.span();
    span.date.days += (span.time / DAY) as i64;
    let constrain = overflow(ctx, args.at(1))?;
    let r = ctx.ranged(d.add(&span.date, constrain))?;
    Item::Date(r).value(ctx)
}
fn add_to_date_time(ctx: &mut Context, t: DateTime, args: &[Value], sign: i64) -> JsResult<Value> {
    let mut span = change(ctx, args.at(0), sign)?.span();
    let constrain = overflow(ctx, args.at(1))?;
    let time = t.time + span.time;
    span.date.days += time.div_euclid(DAY) as i64;
    let date = ctx.ranged(t.date.add(&span.date, constrain))?;
    Item::DateTime(date.at(time.rem_euclid(DAY))).value(ctx)
}
fn add_to_year_month(ctx: &mut Context, d: Date, args: &[Value], sign: i64) -> JsResult<Value> {
    let span = change(ctx, args.at(0), sign)?.span();
    let constrain = overflow(ctx, args.at(1))?;
    if span.date.weeks != 0 || span.date.days != 0 || span.time != 0 {
        return Err(ctx.range_error("Only years and months can be added to a month"));
    }
    ctx.ranged(d.check())?;
    let r = ctx.ranged(d.add(&span.date, constrain))?;
    Item::YearMonth(r).value(ctx)
}

fn finish(ctx: &mut Context, span: Res<Span>, largest: Unit, since: bool) -> JsResult<Value> {
    let span = ctx.ranged(span)?;
    let d = ctx.ranged(Duration::from_span(&span, largest))?;
    Item::Duration(if since { d.negated() } else { d }).value(ctx)
}
fn date_difference(ctx: &mut Context, d: Date, args: &[Value], since: bool) -> JsResult<Value> {
    let other = to_date(ctx, args.at(0), &Value::Undefined)?;
    let p = Options::new(ctx, args.at(1))?.difference(ctx, since, Group::Date, Unit::Day, Unit::Day)?;
    let origin = Origin { at: d.at(0), zone: None };
    finish(ctx, origin.until(d.at(0).utc(), other.at(0).utc(), &p), Unit::Day, since)
}
fn date_time_difference(ctx: &mut Context, t: DateTime, args: &[Value], since: bool) -> JsResult<Value> {
    let other = to_date_time(ctx, args.at(0), &Value::Undefined)?;
    let p = Options::new(ctx, args.at(1))?.difference(ctx, since, Group::DateTime, Unit::Nanosecond, Unit::Day)?;
    let origin = Origin { at: t, zone: None };
    finish(ctx, origin.until(t.utc(), other.utc(), &p), p.largest, since)
}
fn time_difference(ctx: &mut Context, t: i128, args: &[Value], since: bool) -> JsResult<Value> {
    let other = to_time(ctx, args.at(0), &Value::Undefined)?;
    let p = Options::new(ctx, args.at(1))?.difference(ctx, since, Group::Time, Unit::Nanosecond, Unit::Hour)?;
    finish(ctx, Ok(Span::time(round(other - t, p.step(), p.mode))), p.largest, since)
}
fn year_month_difference(ctx: &mut Context, d: Date, args: &[Value], since: bool) -> JsResult<Value> {
    let other = to_year_month(ctx, args.at(0), &Value::Undefined)?;
    let mut p = Options::new(ctx, args.at(1))?.difference(ctx, since, Group::Date, Unit::Month, Unit::Year)?;
    if p.smallest == Unit::Month && p.increment == 1 {
        // Differences of months need no rounding, which would look at the month after.
        p.smallest = Unit::Nanosecond;
    }
    if d != other {
        ctx.ranged(d.check().and(other.check()))?;
    }
    let origin = Origin { at: d.at(0), zone: None };
    finish(ctx, origin.until(d.at(0).utc(), other.at(0).utc(), &p), Unit::Day, since)
}

/// Unit, increment and mode for `round`, as nanoseconds and mode.
fn round_to(ctx: &mut Context, v: &Value, group: Group) -> JsResult<(i128, Rounding)> {
    let o = Options::or_unit(ctx, v, "smallestUnit")?;
    let increment = o.increment(ctx)?;
    let mode = o.rounding_mode(ctx, Rounding::HalfExpand)?;
    let smallest = o.unit(ctx, "smallestUnit")?;
    let unit = match smallest {
        UnitOption::Unit(Unit::Day) if group == Group::DateTime => Unit::Day,
        u => Options::smallest(ctx, u, Group::Time)?,
    };
    match unit.per_next() {
        Some(max) => check_increment(ctx, increment, max, false)?,
        None => check_increment(ctx, increment, 1, true)?,
    }
    Ok((unit.len() * increment as i128, mode))
}

// ---------------------------------------------------------------- PlainDate

fn date_of(ctx: &mut Context, this: &Value) -> JsResult<DateTime> {
    Ok(this!(ctx, this, Date).at(0))
}

fn date_class(ctx: &mut Context, temporal: &Object) {
    let ctor: NativeCtor = |ctx, a, nt| {
        require_new(ctx, nt)?;
        let [y, m, d] = integers(ctx, a)?;
        calendar_argument(ctx, a.at(3))?;
        let d = ctx.ranged(Date::new(y, m, d).regulate(false))?;
        Item::Date(d).create(ctx, nt)
    };
    let proto = class(
        ctx,
        temporal,
        "PlainDate",
        I::TemporalPlainDateP,
        (3, ctor),
        &[
            ("from", 1, |ctx, _, a| {
                let d = to_date(ctx, a.at(0), a.at(1))?;
                Item::Date(d).value(ctx)
            }),
            ("compare", 2, |ctx, _, a| {
                let x = to_date(ctx, a.at(0), &Value::Undefined)?;
                let y = to_date(ctx, a.at(1), &Value::Undefined)?;
                Ok((x.cmp(&y) as i32).into())
            }),
        ],
        &[
            ("toPlainYearMonth", 0, |ctx, t, _| {
                let d = this!(ctx, t, Date);
                Item::YearMonth(Date { day: 1, ..d }).value(ctx)
            }),
            ("toPlainMonthDay", 0, |ctx, t, _| {
                let d = this!(ctx, t, Date);
                Item::MonthDay(Date { year: 1972, ..d }).value(ctx)
            }),
            ("add", 1, |ctx, t, a| {
                let d = this!(ctx, t, Date);
                add_to_date(ctx, d, a, 1)
            }),
            ("subtract", 1, |ctx, t, a| {
                let d = this!(ctx, t, Date);
                add_to_date(ctx, d, a, -1)
            }),
            ("with", 1, |ctx, t, a| {
                let d = this!(ctx, t, Date);
                let f = Fields::of(d.at(0)).merge(partial(ctx, a.at(0), Has::Date)?);
                let constrain = overflow(ctx, a.at(1))?;
                let d = f.date(ctx, constrain, Has::Date)?;
                Item::Date(d).value(ctx)
            }),
            ("withCalendar", 1, |ctx, t, a| {
                let d = this!(ctx, t, Date);
                to_calendar(ctx, a.at(0))?;
                Item::Date(d).value(ctx)
            }),
            ("until", 1, |ctx, t, a| {
                let d = this!(ctx, t, Date);
                date_difference(ctx, d, a, false)
            }),
            ("since", 1, |ctx, t, a| {
                let d = this!(ctx, t, Date);
                date_difference(ctx, d, a, true)
            }),
            ("equals", 1, |ctx, t, a| {
                let d = this!(ctx, t, Date);
                Ok((to_date(ctx, a.at(0), &Value::Undefined)? == d).into())
            }),
            ("toPlainDateTime", 0, |ctx, t, a| {
                let d = this!(ctx, t, Date);
                let time = time_or_midnight(ctx, a.at(0))?;
                Item::DateTime(d.at(time)).value(ctx)
            }),
            ("toZonedDateTime", 1, date_to_zoned),
            ("toString", 0, |ctx, t, a| {
                let d = this!(ctx, t, Date);
                let calendar = Options::new(ctx, a.at(0))?.calendar_name(ctx)?;
                Ok(format!("{}{calendar}", date_text(d)).into())
            }),
            ("toLocaleString", 0, |ctx, t, a| {
                let d = this!(ctx, t, Date);
                locale_text(ctx, d.at(DAY / 2), a, true, false)
            }),
            ("toJSON", 0, |ctx, t, _| Ok(date_text(this!(ctx, t, Date)).into())),
        ],
    );
    date_getters!(ctx, proto, date_of);
}

/// Takes a time zone, or an object of one and a time.
fn date_to_zoned(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let d = this!(ctx, this, Date);
    let v = args.at(0);
    let (mut zone, mut time) = (None, Value::Undefined);
    if let Value::Object(o) = v {
        let z = ctx.get(o, "timeZone")?;
        if !z.is_undefined() {
            zone = Some(zoned::to_zone(ctx, &z)?);
            time = ctx.get(o, "plainTime")?;
        }
    }
    let zone = match zone {
        Some(z) => z,
        None => zoned::to_zone(ctx, v)?,
    };
    let ns = if time.is_undefined() {
        zone.start_of_day(d)
    } else {
        let t = d.at(to_time(ctx, &time, &Value::Undefined)?);
        t.check().and_then(|t| zone.instant(t, Disambiguation::Compatible))
    };
    let ns = ctx.ranged(ns)?;
    Item::Zoned(Zoned { ns, zone }).value(ctx)
}

/// Formats as `Date` does, as if the time were in UTC.
fn locale_text(ctx: &mut Context, t: DateTime, args: &[Value], date: bool, time: bool) -> JsResult<Value> {
    let ms = t.utc().div_euclid(Unit::Millisecond.len()) as f64;
    date_to_locale_string(ctx, ms, args.at(0), args.at(1), (date, time), Some(&TimeZone::utc().id()))
}
/// Formats an instant, in its own time zone if it has one.
pub(super) fn instant_locale_text(ctx: &mut Context, ns: i128, args: &[Value], zone: Option<&TimeZone>) -> JsResult<Value> {
    let ms = ns.div_euclid(Unit::Millisecond.len()) as f64;
    let zone = zone.map(TimeZone::id);
    date_to_locale_string(ctx, ms, args.at(0), args.at(1), (true, true), zone.as_deref())
}

// ---------------------------------------------------------------- PlainTime

fn time_of(ctx: &mut Context, this: &Value) -> JsResult<DateTime> {
    Ok(Date::new(1970, 1, 1).at(this!(ctx, this, Time)))
}

fn time_class(ctx: &mut Context, temporal: &Object) {
    let ctor: NativeCtor = |ctx, a, nt| {
        require_new(ctx, nt)?;
        let parts = time_arguments(ctx, a, 0)?;
        let t = ctx.ranged(time_from_parts(parts, false))?;
        Item::Time(t).create(ctx, nt)
    };
    let proto = class(
        ctx,
        temporal,
        "PlainTime",
        I::TemporalPlainTimeP,
        (0, ctor),
        &[
            ("from", 1, |ctx, _, a| {
                let t = to_time(ctx, a.at(0), a.at(1))?;
                Item::Time(t).value(ctx)
            }),
            ("compare", 2, |ctx, _, a| {
                let x = to_time(ctx, a.at(0), &Value::Undefined)?;
                let y = to_time(ctx, a.at(1), &Value::Undefined)?;
                Ok((x.cmp(&y) as i32).into())
            }),
        ],
        &[
            ("add", 1, |ctx, t, a| {
                let t = this!(ctx, t, Time);
                let d = change(ctx, a.at(0), 1)?;
                Item::Time((t + d.time()).rem_euclid(DAY)).value(ctx)
            }),
            ("subtract", 1, |ctx, t, a| {
                let t = this!(ctx, t, Time);
                let d = change(ctx, a.at(0), -1)?;
                Item::Time((t + d.time()).rem_euclid(DAY)).value(ctx)
            }),
            ("with", 1, |ctx, t, a| {
                let t = time_of(ctx, t)?;
                let f = Fields::of(t).merge(partial(ctx, a.at(0), Has::Time)?);
                let constrain = overflow(ctx, a.at(1))?;
                let t = f.time(ctx, constrain)?;
                Item::Time(t).value(ctx)
            }),
            ("until", 1, |ctx, t, a| {
                let t = this!(ctx, t, Time);
                time_difference(ctx, t, a, false)
            }),
            ("since", 1, |ctx, t, a| {
                let t = this!(ctx, t, Time);
                time_difference(ctx, t, a, true)
            }),
            ("round", 1, |ctx, t, a| {
                let t = this!(ctx, t, Time);
                let (step, mode) = round_to(ctx, a.at(0), Group::Time)?;
                Item::Time(round(t, step, mode) % DAY).value(ctx)
            }),
            ("equals", 1, |ctx, t, a| {
                let t = this!(ctx, t, Time);
                Ok((to_time(ctx, a.at(0), &Value::Undefined)? == t).into())
            }),
            ("toString", 0, |ctx, t, a| {
                let t = this!(ctx, t, Time);
                let o = Options::new(ctx, a.at(0))?;
                let digits = o.digits(ctx)?;
                let mode = o.rounding_mode(ctx, Rounding::Trunc)?;
                let smallest = o.unit(ctx, "smallestUnit")?;
                let p = seconds_precision(ctx, smallest, digits)?;
                Ok(time_text(round(t, p.step, mode) % DAY, p.digits).into())
            }),
            ("toLocaleString", 0, |ctx, t, a| {
                let t = time_of(ctx, t)?;
                locale_text(ctx, t, a, false, true)
            }),
            ("toJSON", 0, |ctx, t, _| Ok(time_text(this!(ctx, t, Time), Digits::Auto).into())),
        ],
    );
    time_getters!(ctx, proto, time_of);
}

// ---------------------------------------------------------------- PlainDateTime

fn date_time_of(ctx: &mut Context, this: &Value) -> JsResult<DateTime> {
    Ok(this!(ctx, this, DateTime))
}

fn date_time_class(ctx: &mut Context, temporal: &Object) {
    let ctor: NativeCtor = |ctx, a, nt| {
        require_new(ctx, nt)?;
        let [y, m, d] = integers(ctx, a)?;
        let time = time_arguments(ctx, a, 3)?;
        calendar_argument(ctx, a.at(9))?;
        let d = ctx.ranged(Date::new(y, m, d).regulate(false))?;
        let t = ctx.ranged(time_from_parts(time, false))?;
        Item::DateTime(d.at(t)).create(ctx, nt)
    };
    let proto = class(
        ctx,
        temporal,
        "PlainDateTime",
        I::TemporalPlainDateTimeP,
        (3, ctor),
        &[
            ("from", 1, |ctx, _, a| {
                let t = to_date_time(ctx, a.at(0), a.at(1))?;
                Item::DateTime(t).value(ctx)
            }),
            ("compare", 2, |ctx, _, a| {
                let x = to_date_time(ctx, a.at(0), &Value::Undefined)?;
                let y = to_date_time(ctx, a.at(1), &Value::Undefined)?;
                Ok((x.cmp(&y) as i32).into())
            }),
        ],
        &[
            ("with", 1, |ctx, t, a| {
                let t = this!(ctx, t, DateTime);
                let f = Fields::of(t).merge(partial(ctx, a.at(0), Has::DateTime)?);
                let constrain = overflow(ctx, a.at(1))?;
                let t = f.date(ctx, constrain, Has::Date)?.at(f.time(ctx, constrain)?);
                Item::DateTime(t).value(ctx)
            }),
            ("withPlainTime", 0, |ctx, t, a| {
                let t = this!(ctx, t, DateTime);
                let time = time_or_midnight(ctx, a.at(0))?;
                Item::DateTime(t.date.at(time)).value(ctx)
            }),
            ("withCalendar", 1, |ctx, t, a| {
                let t = this!(ctx, t, DateTime);
                to_calendar(ctx, a.at(0))?;
                Item::DateTime(t).value(ctx)
            }),
            ("add", 1, |ctx, t, a| {
                let t = this!(ctx, t, DateTime);
                add_to_date_time(ctx, t, a, 1)
            }),
            ("subtract", 1, |ctx, t, a| {
                let t = this!(ctx, t, DateTime);
                add_to_date_time(ctx, t, a, -1)
            }),
            ("until", 1, |ctx, t, a| {
                let t = this!(ctx, t, DateTime);
                date_time_difference(ctx, t, a, false)
            }),
            ("since", 1, |ctx, t, a| {
                let t = this!(ctx, t, DateTime);
                date_time_difference(ctx, t, a, true)
            }),
            ("round", 1, |ctx, t, a| {
                let t = this!(ctx, t, DateTime);
                let (step, mode) = round_to(ctx, a.at(0), Group::DateTime)?;
                Item::DateTime(t.round(step, mode)).value(ctx)
            }),
            ("equals", 1, |ctx, t, a| {
                let t = this!(ctx, t, DateTime);
                Ok((to_date_time(ctx, a.at(0), &Value::Undefined)? == t).into())
            }),
            ("toString", 0, |ctx, t, a| {
                let t = this!(ctx, t, DateTime);
                let o = Options::new(ctx, a.at(0))?;
                let calendar = o.calendar_name(ctx)?;
                let digits = o.digits(ctx)?;
                let mode = o.rounding_mode(ctx, Rounding::Trunc)?;
                let smallest = o.unit(ctx, "smallestUnit")?;
                let p = seconds_precision(ctx, smallest, digits)?;
                let t = ctx.ranged(t.round(p.step, mode).check())?;
                Ok(format!("{}T{}{calendar}", date_text(t.date), time_text(t.time, p.digits)).into())
            }),
            ("toLocaleString", 0, |ctx, t, a| {
                let t = this!(ctx, t, DateTime);
                locale_text(ctx, t, a, true, true)
            }),
            ("toJSON", 0, |ctx, t, _| {
                let t = this!(ctx, t, DateTime);
                Ok(format!("{}T{}", date_text(t.date), time_text(t.time, Digits::Auto)).into())
            }),
            ("toZonedDateTime", 1, |ctx, t, a| {
                let t = this!(ctx, t, DateTime);
                let zone = zoned::to_zone(ctx, a.at(0))?;
                let d = Options::new(ctx, a.at(1))?.disambiguation(ctx)?;
                let ns = ctx.ranged(zone.instant(t, d))?;
                Item::Zoned(Zoned { ns, zone }).value(ctx)
            }),
            ("toPlainDate", 0, |ctx, t, _| {
                let t = this!(ctx, t, DateTime);
                Item::Date(t.date).value(ctx)
            }),
            ("toPlainTime", 0, |ctx, t, _| {
                let t = this!(ctx, t, DateTime);
                Item::Time(t.time).value(ctx)
            }),
        ],
    );
    date_getters!(ctx, proto, date_time_of);
    time_getters!(ctx, proto, date_time_of);
}

// ---------------------------------------------------------------- PlainYearMonth

fn year_month_of(ctx: &mut Context, this: &Value) -> JsResult<DateTime> {
    Ok(this!(ctx, this, YearMonth).at(0))
}
fn year_month_text(d: Date, calendar: &str) -> String {
    match calendar {
        "" => format!("{}-{:02}", year_text(d.year), d.month),
        _ => format!("{}{calendar}", date_text(d)),
    }
}

fn year_month_class(ctx: &mut Context, temporal: &Object) {
    let ctor: NativeCtor = |ctx, a, nt| {
        require_new(ctx, nt)?;
        let [y, m] = integers(ctx, a)?;
        calendar_argument(ctx, a.at(2))?;
        let day = if a.at(3).is_undefined() { 1 } else { integer(ctx, a.at(3))? };
        let d = ctx.ranged(Date::new(y, m, day).regulate(false))?;
        Item::YearMonth(d).create(ctx, nt)
    };
    let proto = class(
        ctx,
        temporal,
        "PlainYearMonth",
        I::TemporalPlainYearMonthP,
        (2, ctor),
        &[
            ("from", 1, |ctx, _, a| {
                let d = to_year_month(ctx, a.at(0), a.at(1))?;
                Item::YearMonth(d).value(ctx)
            }),
            ("compare", 2, |ctx, _, a| {
                let x = to_year_month(ctx, a.at(0), &Value::Undefined)?;
                let y = to_year_month(ctx, a.at(1), &Value::Undefined)?;
                Ok((x.cmp(&y) as i32).into())
            }),
        ],
        &[
            ("with", 1, |ctx, t, a| {
                let t = year_month_of(ctx, t)?;
                let f = Fields { day: None, ..Fields::of(t) }.merge(partial(ctx, a.at(0), Has::YearMonth)?);
                let constrain = overflow(ctx, a.at(1))?;
                let d = f.date(ctx, constrain, Has::YearMonth)?;
                Item::YearMonth(d).value(ctx)
            }),
            ("add", 1, |ctx, t, a| {
                let d = this!(ctx, t, YearMonth);
                add_to_year_month(ctx, d, a, 1)
            }),
            ("subtract", 1, |ctx, t, a| {
                let d = this!(ctx, t, YearMonth);
                add_to_year_month(ctx, d, a, -1)
            }),
            ("until", 1, |ctx, t, a| {
                let d = this!(ctx, t, YearMonth);
                year_month_difference(ctx, d, a, false)
            }),
            ("since", 1, |ctx, t, a| {
                let d = this!(ctx, t, YearMonth);
                year_month_difference(ctx, d, a, true)
            }),
            ("equals", 1, |ctx, t, a| {
                let d = this!(ctx, t, YearMonth);
                Ok((to_year_month(ctx, a.at(0), &Value::Undefined)? == d).into())
            }),
            ("toString", 0, |ctx, t, a| {
                let d = this!(ctx, t, YearMonth);
                let calendar = Options::new(ctx, a.at(0))?.calendar_name(ctx)?;
                Ok(year_month_text(d, calendar).into())
            }),
            ("toLocaleString", 0, |ctx, t, a| {
                let d = this!(ctx, t, YearMonth);
                locale_text(ctx, d.at(DAY / 2), a, true, false)
            }),
            ("toJSON", 0, |ctx, t, _| Ok(year_month_text(this!(ctx, t, YearMonth), "").into())),
            ("toPlainDate", 1, |ctx, t, a| {
                let t = year_month_of(ctx, t)?;
                let Value::Object(o) = a.at(0) else { return Err(ctx.type_error("Argument must be an object")) };
                let new = Fields::read(ctx, o, Has::Day)?;
                let d = Fields { day: None, ..Fields::of(t) }.merge(new).date(ctx, true, Has::Date)?;
                Item::Date(d).value(ctx)
            }),
        ],
    );
    month_getters!(ctx, proto, year_month_of);
}

// ---------------------------------------------------------------- PlainMonthDay

fn month_day_of(ctx: &mut Context, this: &Value) -> JsResult<DateTime> {
    Ok(this!(ctx, this, MonthDay).at(0))
}
fn month_day_text(d: Date, calendar: &str) -> String {
    match calendar {
        "" => format!("{:02}-{:02}", d.month, d.day),
        _ => format!("{}{calendar}", date_text(d)),
    }
}

fn month_day_class(ctx: &mut Context, temporal: &Object) {
    let ctor: NativeCtor = |ctx, a, nt| {
        require_new(ctx, nt)?;
        let [m, d] = integers(ctx, a)?;
        calendar_argument(ctx, a.at(2))?;
        let year = if a.at(3).is_undefined() { 1972 } else { integer(ctx, a.at(3))? };
        let d = ctx.ranged(Date::new(year, m, d).regulate(false))?;
        Item::MonthDay(d).create(ctx, nt)
    };
    let proto = class(
        ctx,
        temporal,
        "PlainMonthDay",
        I::TemporalPlainMonthDayP,
        (2, ctor),
        &[("from", 1, |ctx, _, a| {
            let d = to_month_day(ctx, a.at(0), a.at(1))?;
            Item::MonthDay(d).value(ctx)
        })],
        &[
            ("with", 1, |ctx, t, a| {
                let t = month_day_of(ctx, t)?;
                let f = Fields { year: None, ..Fields::of(t) }.merge(partial(ctx, a.at(0), Has::Date)?);
                let constrain = overflow(ctx, a.at(1))?;
                let d = f.date(ctx, constrain, Has::MonthDay)?;
                Item::MonthDay(Date { year: 1972, ..d }).value(ctx)
            }),
            ("equals", 1, |ctx, t, a| {
                let d = this!(ctx, t, MonthDay);
                Ok((to_month_day(ctx, a.at(0), &Value::Undefined)? == d).into())
            }),
            ("toString", 0, |ctx, t, a| {
                let d = this!(ctx, t, MonthDay);
                let calendar = Options::new(ctx, a.at(0))?.calendar_name(ctx)?;
                Ok(month_day_text(d, calendar).into())
            }),
            ("toLocaleString", 0, |ctx, t, a| {
                let d = this!(ctx, t, MonthDay);
                locale_text(ctx, d.at(DAY / 2), a, true, false)
            }),
            ("toJSON", 0, |ctx, t, _| Ok(month_day_text(this!(ctx, t, MonthDay), "").into())),
            ("toPlainDate", 1, |ctx, t, a| {
                let t = month_day_of(ctx, t)?;
                let Value::Object(o) = a.at(0) else { return Err(ctx.type_error("Argument must be an object")) };
                let new = Fields::read(ctx, o, Has::Year)?;
                let d = Fields { year: None, ..Fields::of(t) }.merge(new).date(ctx, true, Has::Date)?;
                Item::Date(d).value(ctx)
            }),
        ],
    );
    getters!(ctx, proto, month_day_of,
        "calendarId" |_| "iso8601".into();
        "monthCode" |t| month_code(t.date).into();
        "day" |t| t.date.day.into();
    );
}
