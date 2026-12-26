//! `Temporal.Duration`.

use super::options::*;
use super::relative::{Origin, Precision};
use super::zoned::{Relative, relative_to};
use super::*;
use crate::builtins::intl::duration_to_locale_string;

/// Names of the parts and where they are, in alphabetical order.
const PARTS: [(&str, usize); 10] = [
    ("days", 3),
    ("hours", 4),
    ("microseconds", 8),
    ("milliseconds", 7),
    ("minutes", 5),
    ("months", 1),
    ("nanoseconds", 9),
    ("seconds", 6),
    ("weeks", 2),
    ("years", 0),
];

fn whole(ctx: &mut Context, v: &Value) -> JsResult<f64> {
    let n = ctx.to_number(v)?;
    if n.is_finite() && n.fract() == 0.0 { Ok(n) } else { Err(ctx.range_error("Parts of durations must be integers")) }
}

/// The parts that an object has, over those of `d`.
fn read_parts(ctx: &mut Context, v: &Value, mut d: Duration) -> JsResult<Duration> {
    let Value::Object(o) = v else { return Err(ctx.type_error("Value must be a duration, an object or a string")) };
    let mut any = false;
    for (name, i) in PARTS {
        let v = ctx.get(o, name)?;
        if !v.is_undefined() {
            d.0[i] = whole(ctx, &v)?;
            any = true;
        }
    }
    if !any {
        return Err(ctx.type_error("Object has no parts of a duration"));
    }
    ctx.ranged(d.check())
}

pub(super) fn to_duration(ctx: &mut Context, v: &Value) -> JsResult<Duration> {
    match v {
        _ if let Some(Item::Duration(d)) = item(v) => Ok(*d),
        Value::String(s) => ctx.ranged(parse::duration(&s.to_string())),
        _ => read_parts(ctx, v, Duration::default()),
    }
}

/// Without a point to count from, years, months and weeks have no length.
fn no_calendar(ctx: &mut Context, units: &[Unit]) -> JsResult<()> {
    if units.iter().any(|u| u.is_calendar()) {
        return Err(ctx.range_error("Years, months and weeks need the option relativeTo"));
    }
    Ok(())
}

fn add(ctx: &mut Context, d: Duration, other: &Value, sign: i64) -> JsResult<Value> {
    let other = to_duration(ctx, other)?;
    let other = if sign < 0 { other.negated() } else { other };
    let largest = d.largest().min(other.largest());
    no_calendar(ctx, &[largest])?;
    let all = |d: Duration| d.time() + d.0[3] as i128 * DAY;
    let sum = check_time(all(d) + all(other)).and_then(|t| Duration::from_span(&Span::time(t), largest));
    let sum = ctx.ranged(sum)?;
    Item::Duration(sum).value(ctx)
}

fn compare(ctx: &mut Context, args: &[Value]) -> JsResult<Value> {
    let a = to_duration(ctx, args.at(0))?;
    let b = to_duration(ctx, args.at(1))?;
    let o = Options::new(ctx, args.at(2))?;
    let relative = relative_to(ctx, &o)?;
    if a == b {
        return Ok(0.into());
    }
    let calendar = a.largest().is_calendar() || b.largest().is_calendar();
    let length = |d: &Duration| -> Res<i128> {
        let span = d.span();
        match &relative {
            Some(Relative::Zoned(z)) if a.largest().is_date() || b.largest().is_date() => {
                Origin { at: z.local(), zone: Some(&z.zone) }.add(z.ns, &span)
            }
            Some(Relative::Date(from)) if calendar => {
                check_time((from.add(&span.date, true)?.days() - from.days()) as i128 * DAY + span.time)
            }
            _ => Ok(span.date.days as i128 * DAY + span.time),
        }
    };
    if calendar && relative.is_none() {
        no_calendar(ctx, &[Unit::Year])?;
    }
    let (x, y) = (length(&a), length(&b));
    let (x, y) = (ctx.ranged(x)?, ctx.ranged(y)?);
    Ok((x.cmp(&y) as i32).into())
}

fn round_duration(ctx: &mut Context, d: Duration, to: &Value) -> JsResult<Value> {
    let o = Options::or_unit(ctx, to, "smallestUnit")?;
    let largest = o.unit(ctx, "largestUnit")?;
    let relative = relative_to(ctx, &o)?;
    let increment = o.increment(ctx)?;
    let mode = o.rounding_mode(ctx, Rounding::HalfExpand)?;
    let smallest = unit_of_option(ctx, &o)?;
    if smallest.is_none() && largest == UnitOption::Missing {
        return Err(ctx.range_error("smallestUnit or largestUnit is required"));
    }
    let smallest = smallest.unwrap_or(Unit::Nanosecond);
    let largest = match largest {
        UnitOption::Auto => None,
        u => unit_of(ctx, u, Group::DateTime)?,
    };
    let largest = largest.unwrap_or(d.largest().min(smallest));
    if largest > smallest {
        return Err(ctx.range_error("largestUnit is smaller than smallestUnit"));
    }
    if let Some(max) = smallest.per_next() {
        check_increment(ctx, increment, max, false)?;
    }
    if increment > 1 && smallest.is_date() && largest != smallest {
        return Err(ctx.range_error("roundingIncrement needs largestUnit to be the same as smallestUnit"));
    }
    let p = Precision { largest, smallest, increment, mode };
    if relative.is_none() {
        no_calendar(ctx, &[d.largest(), largest])?;
    }
    let r = round_relative(&d, relative, &p);
    let r = ctx.ranged(r)?;
    Item::Duration(r).value(ctx)
}
fn unit_of_option(ctx: &mut Context, o: &Options) -> JsResult<Option<Unit>> {
    let u = o.unit(ctx, "smallestUnit")?;
    unit_of(ctx, u, Group::DateTime)
}
fn round_relative(d: &Duration, relative: Option<Relative>, p: &Precision) -> Res<Duration> {
    match relative {
        Some(Relative::Zoned(z)) => {
            let origin = Origin { at: z.local(), zone: Some(&z.zone) };
            let end = origin.add(z.ns, &d.span())?;
            Duration::from_span(&origin.until(z.ns, end, p)?, p.largest.max(Unit::Hour))
        }
        Some(Relative::Date(from)) => {
            let (origin, end) = plain_end(d, from)?;
            Duration::from_span(&origin.until(origin.at.utc(), end, p)?, p.largest)
        }
        None => {
            let all = d.span().days_as_time()?.time;
            Duration::from_span(&Span::time(check_time(round(all, p.step(), p.mode))?), p.largest)
        }
    }
}
/// The start of a day, and when `d` ends that starts then.
fn plain_end(d: &Duration, from: Date) -> Res<(Origin<'static>, i128)> {
    let span = d.span().days_as_time()?;
    let days = span.time.div_euclid(DAY) as i64;
    let end = from.add(&DateDuration { days, ..span.date }, true)?.at(span.time.rem_euclid(DAY));
    let origin = Origin { at: from.at(0), zone: None };
    if from != end.date || end.time != 0 {
        origin.at.check()?;
        end.check()?;
    }
    Ok((origin, end.utc()))
}

fn total(ctx: &mut Context, d: Duration, of: &Value) -> JsResult<Value> {
    let o = Options::or_unit(ctx, of, "unit")?;
    let relative = relative_to(ctx, &o)?;
    let unit = o.unit(ctx, "unit")?;
    let Some(unit) = unit_of(ctx, unit, Group::DateTime)? else { return Err(ctx.range_error("unit is required")) };
    if relative.is_none() {
        no_calendar(ctx, &[d.largest(), unit])?;
    }
    let total = || match relative {
        Some(Relative::Zoned(z)) => {
            let origin = Origin { at: z.local(), zone: Some(&z.zone) };
            origin.total(z.ns, origin.add(z.ns, &d.span())?, unit)
        }
        Some(Relative::Date(from)) => {
            let (origin, end) = plain_end(&d, from)?;
            origin.total(origin.at.utc(), end, unit)
        }
        None => Ok(ratio(d.span().days_as_time()?.time, unit.len())),
    };
    let total = total();
    Ok(ctx.ranged(total)?.into())
}

/// `P1DT2H`, with a number of digits after the seconds.
fn text(d: &Duration, digits: Digits) -> String {
    let mut s = String::from(if d.sign() < 0 { "-P" } else { "P" });
    let part = |s: &mut String, i: usize, letter: char| {
        if d.0[i] != 0.0 {
            *s += &format!("{}{letter}", d.0[i].abs());
        }
    };
    for (i, letter) in "YMWD".chars().enumerate() {
        part(&mut s, i, letter);
    }
    let date = s.len();
    s.push('T');
    part(&mut s, 4, 'H');
    part(&mut s, 5, 'M');
    let rest = Duration([0.0, 0.0, 0.0, 0.0, 0.0, 0.0, d.0[6], d.0[7], d.0[8], d.0[9]]).time().abs();
    if rest != 0 || d.largest() >= Unit::Second || digits != Digits::Auto {
        let second = Unit::Second.len();
        s += &format!("{}{}S", rest / second, fraction_text((rest % second) as i64, digits));
    }
    if s.len() == date + 1 {
        s.pop();
    }
    s
}
fn to_text(ctx: &mut Context, d: Duration, options: &Value) -> JsResult<Value> {
    let o = Options::new(ctx, options)?;
    let digits = o.digits(ctx)?;
    let mode = o.rounding_mode(ctx, Rounding::Trunc)?;
    let smallest = o.unit(ctx, "smallestUnit")?;
    if smallest == UnitOption::Unit(Unit::Minute) {
        return Err(ctx.range_error("smallestUnit cannot be minute here"));
    }
    let p = seconds_precision(ctx, smallest, digits)?;
    if p.step == 1 {
        return Ok(text(&d, p.digits).into());
    }
    let span = d.span();
    let rounded = check_time(round(span.time, p.step, mode));
    let rounded = rounded.and_then(|time| Duration::from_span(&Span { time, ..span }, d.largest().min(Unit::Second)));
    Ok(text(&ctx.ranged(rounded)?, p.digits).into())
}

pub(super) fn init(ctx: &mut Context, temporal: &Object) {
    let ctor: NativeCtor = |ctx, a, nt| {
        require_new(ctx, nt)?;
        let mut d = Duration::default();
        for (i, part) in d.0.iter_mut().enumerate() {
            if !a.at(i).is_undefined() {
                *part = whole(ctx, a.at(i))?;
            }
        }
        let d = ctx.ranged(d.check())?;
        Item::Duration(d).create(ctx, nt)
    };
    let proto = class(
        ctx,
        temporal,
        "Duration",
        I::TemporalDurationP,
        (0, ctor),
        &[
            ("from", 1, |ctx, _, a| {
                let d = to_duration(ctx, a.at(0))?;
                Item::Duration(d).value(ctx)
            }),
            ("compare", 2, |ctx, _, a| compare(ctx, a)),
        ],
        &[
            ("with", 1, |ctx, t, a| {
                let d = this!(ctx, t, Duration);
                let d = read_parts(ctx, a.at(0), d)?;
                Item::Duration(d).value(ctx)
            }),
            ("negated", 0, |ctx, t, _| {
                let d = this!(ctx, t, Duration);
                Item::Duration(d.negated()).value(ctx)
            }),
            ("abs", 0, |ctx, t, _| {
                let d = this!(ctx, t, Duration);
                Item::Duration(Duration(d.0.map(f64::abs))).value(ctx)
            }),
            ("add", 1, |ctx, t, a| {
                let d = this!(ctx, t, Duration);
                add(ctx, d, a.at(0), 1)
            }),
            ("subtract", 1, |ctx, t, a| {
                let d = this!(ctx, t, Duration);
                add(ctx, d, a.at(0), -1)
            }),
            ("round", 1, |ctx, t, a| {
                let d = this!(ctx, t, Duration);
                round_duration(ctx, d, a.at(0))
            }),
            ("total", 1, |ctx, t, a| {
                let d = this!(ctx, t, Duration);
                total(ctx, d, a.at(0))
            }),
            ("toString", 0, |ctx, t, a| {
                let d = this!(ctx, t, Duration);
                to_text(ctx, d, a.at(0))
            }),
            ("toJSON", 0, |ctx, t, _| Ok(text(&this!(ctx, t, Duration), Digits::Auto).into())),
            ("toLocaleString", 0, |ctx, t, a| {
                this!(ctx, t, Duration);
                duration_to_locale_string(ctx, t, a.at(0), a.at(1))
            }),
        ],
    );
    macro_rules! parts {
        ($($name:literal $i:literal;)*) => {
            $(ctx.getter(&proto, $name, |ctx, t, _| Ok(this!(ctx, t, Duration).0[$i].into()));)*
        };
    }
    parts! {
        "years" 0; "months" 1; "weeks" 2; "days" 3; "hours" 4;
        "minutes" 5; "seconds" 6; "milliseconds" 7; "microseconds" 8; "nanoseconds" 9;
    }
    ctx.getter(&proto, "sign", |ctx, t, _| Ok(this!(ctx, t, Duration).sign().into()));
    ctx.getter(&proto, "blank", |ctx, t, _| Ok((this!(ctx, t, Duration).sign() == 0).into()));
}
