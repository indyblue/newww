//! `Temporal.ZonedDateTime`.

use super::instant::offset_rounded;
use super::options::*;
use super::parse::{Goal, date_time};
use super::relative::Origin;
use super::zone::{Disambiguation, OffsetUse};
use super::*;

pub(super) fn to_zone(ctx: &mut Context, v: &Value) -> JsResult<TimeZone> {
    if let Some(Item::Zoned(z)) = item(v) {
        return Ok(z.zone.clone());
    }
    let Value::String(s) = v else { return Err(ctx.type_error("Time zone must be a string")) };
    ctx.ranged(TimeZone::parse(&s.to_string()))
}

/// A date and time that may have a time zone, from a string or property bag.
pub(super) struct Given {
    date: Date,
    /// None is the start of the day.
    time: Option<i128>,
    zone: Option<TimeZone>,
    offset: Option<parse::Offset>,
    /// The time is in UTC.
    z: bool,
    /// Whether an offset may stand for one with seconds.
    exact: bool,
}
impl Given {
    pub fn from_text(ctx: &mut Context, s: &JsStr) -> JsResult<Given> {
        let p = ctx.ranged(date_time(&s.to_string(), Goal::DateTime))?;
        let zone = p.zone.as_ref().map(|z| TimeZone::from_id(z)).transpose();
        let zone = ctx.ranged(zone)?;
        if zone.is_none() && p.z {
            return Err(ctx.range_error("Z without a time zone stands for an instant"));
        }
        check_calendar(ctx, p.calendar.as_deref().unwrap_or("iso8601"))?;
        let exact = p.offset.is_some_and(|o| o.seconds);
        Ok(Given { date: p.date(), time: p.time, zone, offset: p.offset, z: p.z, exact })
    }
    pub fn plain(&self) -> Option<Date> {
        self.zone.is_none().then_some(self.date)
    }
    pub fn zoned(self, d: Disambiguation, offset: OffsetUse) -> Res<Zoned> {
        let zone = self.zone.unwrap_or_else(TimeZone::utc);
        let Some(time) = self.time else { return Ok(Zoned { ns: zone.start_of_day(self.date)?, zone }) };
        let t = self.date.at(time);
        let ns = match self.offset {
            _ if self.z => zone.instant_with_offset(t, 0, OffsetUse::Use, d, true),
            None => zone.instant(t, d),
            Some(o) => zone.instant_with_offset(t, o.ns, offset, d, self.exact),
        }?;
        Ok(Zoned { ns, zone })
    }
}

fn to_zoned(ctx: &mut Context, v: &Value, options: &Value) -> JsResult<Zoned> {
    let read = |ctx: &mut Context| {
        let o = Options::new(ctx, options)?;
        let d = o.disambiguation(ctx)?;
        let offset = o.offset(ctx, OffsetUse::Reject)?;
        o.constrain(ctx).map(|constrain| (d, offset, constrain))
    };
    if let Some(Item::Zoned(z)) = item(v) {
        read(ctx)?;
        return Ok(z.clone());
    }
    let (given, d, offset) = if let Value::String(s) = v {
        let g = Given::from_text(ctx, s)?;
        if g.zone.is_none() {
            return Err(ctx.range_error("Time zone is missing"));
        }
        let (d, offset, _) = read(ctx)?;
        (g, d, offset)
    } else {
        let Value::Object(o) = v else { return Err(ctx.type_error("Value must be an object or a string")) };
        bag_calendar(ctx, v, o)?;
        let f = Fields::read(ctx, o, Has::Zoned(true))?;
        if f.zone.is_none() {
            return Err(ctx.type_error("timeZone is missing"));
        }
        let (d, offset, constrain) = read(ctx)?;
        (given(ctx, f, constrain)?, d, offset)
    };
    ctx.ranged(given.zoned(d, offset))
}
/// Other objects of `Temporal` have the only calendar there is.
fn bag_calendar(ctx: &mut Context, v: &Value, o: &Object) -> JsResult<()> {
    if item(v).is_some_and(|i| !matches!(i, Item::Instant(_) | Item::Time(_) | Item::Duration(_))) {
        return Ok(());
    }
    plain::check_bag_calendar(ctx, o)
}
fn given(ctx: &mut Context, f: Fields, constrain: bool) -> JsResult<Given> {
    let date = f.date(ctx, constrain, Has::Date)?;
    let time = Some(f.time(ctx, constrain)?);
    Ok(Given { date, time, zone: f.zone, offset: f.offset, z: false, exact: true })
}

/// Where durations count from, for `relativeTo`.
pub(super) enum Relative {
    Date(Date),
    Zoned(Zoned),
}
pub(super) fn relative_to(ctx: &mut Context, o: &Options) -> JsResult<Option<Relative>> {
    let v = o.get(ctx, "relativeTo")?;
    let given = match (&v, item(&v)) {
        (Value::Undefined, _) => return Ok(None),
        (_, Some(Item::Zoned(z))) => return Ok(Some(Relative::Zoned(z.clone()))),
        (_, Some(Item::Date(d))) => return Ok(Some(Relative::Date(*d))),
        (_, Some(Item::DateTime(t))) => return Ok(Some(Relative::Date(t.date))),
        (Value::String(s), _) => Given::from_text(ctx, s)?,
        (Value::Object(o), _) => {
            bag_calendar(ctx, &v, o)?;
            let f = Fields::read(ctx, o, Has::Zoned(true))?;
            given(ctx, f, true)?
        }
        _ => return Err(ctx.type_error("relativeTo must be an object or a string")),
    };
    Ok(Some(match given.plain() {
        Some(d) => Relative::Date(ctx.ranged(d.check())?),
        None => Relative::Zoned(ctx.ranged(given.zoned(Disambiguation::Compatible, OffsetUse::Reject))?),
    }))
}

fn change(ctx: &mut Context, z: Zoned, args: &[Value], sign: i64) -> JsResult<Value> {
    let d = duration::to_duration(ctx, args.at(0))?;
    let span = if sign < 0 { d.negated() } else { d }.span();
    let constrain = Options::new(ctx, args.at(1))?.constrain(ctx)?;
    let ns = if span.date.sign() == 0 {
        Ok(z.ns)
    } else {
        let t = z.local();
        let date = t.date.add(&span.date, constrain);
        date.and_then(|d| z.zone.instant(d.at(t.time).check()?, Disambiguation::Compatible))
    };
    let ns = ctx.ranged(ns)? + span.time;
    Item::Zoned(Zoned { ns, zone: z.zone }).value(ctx)
}

fn difference(ctx: &mut Context, z: Zoned, args: &[Value], since: bool) -> JsResult<Value> {
    let other = to_zoned(ctx, args.at(0), &Value::Undefined)?;
    let p = Options::new(ctx, args.at(1))?.difference(ctx, since, Group::DateTime, Unit::Nanosecond, Unit::Hour)?;
    if p.largest.is_date() && !z.zone.same(&other.zone) {
        return Err(ctx.range_error("Time zones differ, so days cannot be counted"));
    }
    if z.ns == other.ns {
        return Item::Duration(Duration::default()).value(ctx);
    }
    let span = Origin { at: z.local(), zone: Some(&z.zone) }.until(z.ns, other.ns, &p);
    let span = ctx.ranged(span)?;
    // Days are not all of 24 hours, so time stays time.
    let d = ctx.ranged(Duration::from_span(&span, p.largest.max(Unit::Hour)))?;
    Item::Duration(if since { d.negated() } else { d }).value(ctx)
}

fn round_zoned(ctx: &mut Context, z: Zoned, v: &Value) -> JsResult<Value> {
    let o = Options::or_unit(ctx, v, "smallestUnit")?;
    let increment = o.increment(ctx)?;
    let mode = o.rounding_mode(ctx, Rounding::HalfExpand)?;
    let t = z.local();
    let ns = match o.unit(ctx, "smallestUnit")? {
        UnitOption::Unit(Unit::Day) => {
            check_increment(ctx, increment, 1, true)?;
            let start = ctx.ranged(z.zone.start_of_day(t.date))?;
            let end = ctx.ranged(z.zone.start_of_day(t.date.plus(1)))?;
            start + round(z.ns - start, end - start, mode)
        }
        u => {
            let unit = Options::smallest(ctx, u, Group::Time)?;
            check_increment(ctx, increment, unit.per_next().unwrap_or(1), false)?;
            let t = t.round(unit.len() * increment as i128, mode);
            let offset = z.zone.offset(z.ns);
            let how = OffsetUse::Prefer;
            ctx.ranged(z.zone.instant_with_offset(t, offset, how, Disambiguation::Compatible, true))?
        }
    };
    Item::Zoned(Zoned { ns, zone: z.zone }).value(ctx)
}

fn with(ctx: &mut Context, z: Zoned, args: &[Value]) -> JsResult<Value> {
    let new = partial(ctx, args.at(0), Has::Zoned(false))?;
    let old = Fields {
        offset: Some(parse::Offset { ns: z.zone.offset(z.ns), seconds: true }),
        zone: Some(z.zone.clone()),
        ..Fields::of(z.local())
    };
    let o = Options::new(ctx, args.at(1))?;
    let d = o.disambiguation(ctx)?;
    let offset = o.offset(ctx, OffsetUse::Prefer)?;
    let constrain = o.constrain(ctx)?;
    let g = given(ctx, old.merge(new), constrain)?;
    let z = ctx.ranged(g.zoned(d, offset))?;
    Item::Zoned(z).value(ctx)
}

fn to_text(ctx: &mut Context, z: Zoned, o: &Options) -> JsResult<Value> {
    let calendar = o.calendar_name(ctx)?;
    let digits = o.digits(ctx)?;
    let show_offset = o.show_offset(ctx)?;
    let mode = o.rounding_mode(ctx, Rounding::Trunc)?;
    let smallest = o.unit(ctx, "smallestUnit")?;
    let name = o.time_zone_name(ctx)?;
    let p = seconds_precision(ctx, smallest, digits)?;
    let ns = ctx.ranged(check_instant(round_instant(z.ns, p.step, mode)))?;
    let t = z.zone.local_time(ns);
    let offset = if show_offset { offset_rounded(z.zone.offset(ns)) } else { String::new() };
    let name = name.map_or(String::new(), |bracket| format!("{bracket}{}]", z.zone.id()));
    Ok(format!("{}T{}{offset}{name}{calendar}", date_text(t.date), time_text(t.time, p.digits)).into())
}

fn local_of(ctx: &mut Context, this: &Value) -> JsResult<DateTime> {
    Ok(this!(ctx, this, Zoned).local())
}

pub(super) fn init(ctx: &mut Context, temporal: &Object) {
    let ctor: NativeCtor = |ctx, a, nt| {
        require_new(ctx, nt)?;
        let ns = from_bigint(&*ctx.to_bigint(a.at(0))?);
        ctx.ranged(check_instant(ns))?;
        let Value::String(s) = a.at(1) else { return Err(ctx.type_error("Time zone must be a string")) };
        let zone = ctx.ranged(TimeZone::from_id(&s.to_string()))?;
        calendar_argument(ctx, a.at(2))?;
        Item::Zoned(Zoned { ns, zone }).create(ctx, nt)
    };
    let proto = class(
        ctx,
        temporal,
        "ZonedDateTime",
        I::TemporalZonedDateTimeP,
        (2, ctor),
        &[
            ("from", 1, |ctx, _, a| {
                let z = to_zoned(ctx, a.at(0), a.at(1))?;
                Item::Zoned(z).value(ctx)
            }),
            ("compare", 2, |ctx, _, a| {
                let x = to_zoned(ctx, a.at(0), &Value::Undefined)?;
                let y = to_zoned(ctx, a.at(1), &Value::Undefined)?;
                Ok((x.ns.cmp(&y.ns) as i32).into())
            }),
        ],
        &[
            ("with", 1, |ctx, t, a| {
                let z = this!(ctx, t, Zoned);
                with(ctx, z, a)
            }),
            ("withPlainTime", 0, |ctx, t, a| {
                let z = this!(ctx, t, Zoned);
                let date = z.local().date;
                let ns = if a.at(0).is_undefined() {
                    z.zone.start_of_day(date)
                } else {
                    let t = date.at(plain::to_time(ctx, a.at(0), &Value::Undefined)?);
                    z.zone.instant(t, Disambiguation::Compatible)
                };
                let ns = ctx.ranged(ns)?;
                Item::Zoned(Zoned { ns, ..z }).value(ctx)
            }),
            ("withTimeZone", 1, |ctx, t, a| {
                let z = this!(ctx, t, Zoned);
                let zone = to_zone(ctx, a.at(0))?;
                Item::Zoned(Zoned { zone, ..z }).value(ctx)
            }),
            ("withCalendar", 1, |ctx, t, a| {
                let z = this!(ctx, t, Zoned);
                to_calendar(ctx, a.at(0))?;
                Item::Zoned(z).value(ctx)
            }),
            ("add", 1, |ctx, t, a| {
                let z = this!(ctx, t, Zoned);
                change(ctx, z, a, 1)
            }),
            ("subtract", 1, |ctx, t, a| {
                let z = this!(ctx, t, Zoned);
                change(ctx, z, a, -1)
            }),
            ("until", 1, |ctx, t, a| {
                let z = this!(ctx, t, Zoned);
                difference(ctx, z, a, false)
            }),
            ("since", 1, |ctx, t, a| {
                let z = this!(ctx, t, Zoned);
                difference(ctx, z, a, true)
            }),
            ("round", 1, |ctx, t, a| {
                let z = this!(ctx, t, Zoned);
                round_zoned(ctx, z, a.at(0))
            }),
            ("equals", 1, |ctx, t, a| {
                let z = this!(ctx, t, Zoned);
                let other = to_zoned(ctx, a.at(0), &Value::Undefined)?;
                Ok((z.ns == other.ns && z.zone.same(&other.zone)).into())
            }),
            ("toString", 0, |ctx, t, a| {
                let z = this!(ctx, t, Zoned);
                let o = Options::new(ctx, a.at(0))?;
                to_text(ctx, z, &o)
            }),
            ("toLocaleString", 0, |ctx, t, a| {
                let z = this!(ctx, t, Zoned);
                if let Value::Object(o) = a.at(1)
                    && !ctx.get(o, "timeZone")?.is_undefined()
                {
                    return Err(ctx.type_error("The time zone is that of the date and time"));
                }
                plain::instant_locale_text(ctx, z.ns, a, Some(&z.zone))
            }),
            ("toJSON", 0, |ctx, t, _| {
                let z = this!(ctx, t, Zoned);
                let o = Options::new(ctx, &Value::Undefined)?;
                to_text(ctx, z, &o)
            }),
            ("startOfDay", 0, |ctx, t, _| {
                let z = this!(ctx, t, Zoned);
                let ns = ctx.ranged(z.zone.start_of_day(z.local().date))?;
                Item::Zoned(Zoned { ns, ..z }).value(ctx)
            }),
            ("getTimeZoneTransition", 1, |ctx, t, a| {
                let z = this!(ctx, t, Zoned);
                let o = Options::or_unit(ctx, a.at(0), "direction")?;
                let direction = o.get(ctx, "direction")?;
                if direction.is_undefined() {
                    return Err(ctx.range_error("direction is required"));
                }
                let after = match ctx.to_string(&direction)?.to_string().as_str() {
                    "next" => true,
                    "previous" => false,
                    _ => return Err(ctx.range_error("direction must be next or previous")),
                };
                match z.zone.change(z.ns, after) {
                    Some(ns) => Item::Zoned(Zoned { ns, ..z }).value(ctx),
                    None => Ok(Value::Null),
                }
            }),
            ("toInstant", 0, |ctx, t, _| {
                let z = this!(ctx, t, Zoned);
                Item::Instant(z.ns).value(ctx)
            }),
            ("toPlainDate", 0, |ctx, t, _| Item::Date(local_of(ctx, t)?.date).value(ctx)),
            ("toPlainTime", 0, |ctx, t, _| Item::Time(local_of(ctx, t)?.time).value(ctx)),
            ("toPlainDateTime", 0, |ctx, t, _| Item::DateTime(local_of(ctx, t)?).value(ctx)),
        ],
    );
    date_getters!(ctx, proto, local_of);
    time_getters!(ctx, proto, local_of);
    let getters: [(&str, NativeFn); 6] = [
        ("timeZoneId", |ctx, t, _| Ok(this!(ctx, t, Zoned).zone.id().into())),
        ("epochMilliseconds", |ctx, t, _| {
            Ok((this!(ctx, t, Zoned).ns.div_euclid(Unit::Millisecond.len()) as f64).into())
        }),
        ("epochNanoseconds", |ctx, t, _| Ok(bigint(this!(ctx, t, Zoned).ns))),
        ("offsetNanoseconds", |ctx, t, _| {
            let z = this!(ctx, t, Zoned);
            Ok((z.zone.offset(z.ns) as f64).into())
        }),
        ("offset", |ctx, t, _| {
            let z = this!(ctx, t, Zoned);
            Ok(zone::offset_text(z.zone.offset(z.ns)).into())
        }),
        ("hoursInDay", |ctx, t, _| {
            let z = this!(ctx, t, Zoned);
            let today = z.local().date;
            let day = z.zone.start_of_day(today).and_then(|start| Ok(z.zone.start_of_day(today.plus(1))? - start));
            Ok(ratio(ctx.ranged(day)?, HOUR).into())
        }),
    ];
    for (name, f) in getters {
        ctx.getter(&proto, name, f);
    }
}
