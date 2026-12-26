//! `Temporal.Instant` and `Temporal.Now`.

use super::options::*;
use super::parse::{Goal, date_time};
use super::*;
use num_traits::FromPrimitive;

pub(super) fn to_instant(ctx: &mut Context, v: &Value) -> JsResult<i128> {
    match item(v) {
        Some(Item::Instant(ns)) => return Ok(*ns),
        Some(Item::Zoned(z)) => return Ok(z.ns),
        _ => {}
    }
    let v = if v.is_object() { ctx.to_primitive(v, crate::convert::Hint::String)? } else { v.clone() };
    let Value::String(s) = &v else { return Err(ctx.type_error("Value must be an Instant or a string")) };
    let read = || {
        let p = date_time(&s.to_string(), Goal::Time)?;
        let offset = match p.offset {
            _ if p.year.is_none() => return Err("Instants need a date"),
            Some(o) => o.ns,
            None if p.z => 0,
            None => return Err("Instants need an offset or Z"),
        };
        let local = p.date().at(p.time.unwrap_or(0));
        check_instant(local.utc() - offset)
    };
    ctx.ranged(read())
}

/// The duration argument of `add` and `subtract` for points in time.
fn change(ctx: &mut Context, ns: i128, v: &Value, sign: i128) -> JsResult<Value> {
    let d = duration::to_duration(ctx, v)?;
    if d.largest().is_date() && d.sign() != 0 {
        return Err(ctx.range_error("Days and longer have no fixed length for instants"));
    }
    Item::Instant(ns + sign * d.time()).value(ctx)
}
fn difference(ctx: &mut Context, ns: i128, args: &[Value], since: bool) -> JsResult<Value> {
    let other = to_instant(ctx, args.at(0))?;
    let p = Options::new(ctx, args.at(1))?.difference(ctx, since, Group::Time, Unit::Nanosecond, Unit::Second)?;
    let span = Span::time(round(other - ns, p.step(), p.mode));
    let d = ctx.ranged(Duration::from_span(&span, p.largest))?;
    Item::Duration(if since { d.negated() } else { d }).value(ctx)
}

fn instant_text(ctx: &mut Context, ns: i128, digits: Digits, zone: Option<&TimeZone>) -> JsResult<Value> {
    let local = match zone {
        Some(z) => z.local_time(ns),
        None => DateTime::from_utc(ns),
    };
    let offset = zone.map_or("Z".into(), |z| offset_rounded(z.offset(ns)));
    ctx.ranged(check_instant(ns))?;
    Ok(format!("{}T{}{offset}", date_text(local.date), time_text(local.time, digits)).into())
}
/// An offset without seconds.
pub(super) fn offset_rounded(offset: i128) -> String {
    zone::offset_text(round(offset, Unit::Minute.len(), Rounding::HalfExpand))
}

pub(super) fn init(ctx: &mut Context, temporal: &Object) {
    let ctor: NativeCtor = |ctx, a, nt| {
        require_new(ctx, nt)?;
        let ns = from_bigint(&*ctx.to_bigint(a.at(0))?);
        Item::Instant(ns).create(ctx, nt)
    };
    let proto = class(
        ctx,
        temporal,
        "Instant",
        I::TemporalInstantP,
        (1, ctor),
        &[
            ("from", 1, |ctx, _, a| {
                let ns = to_instant(ctx, a.at(0))?;
                Item::Instant(ns).value(ctx)
            }),
            ("fromEpochMilliseconds", 1, |ctx, _, a| {
                let ms = ctx.to_number(a.at(0))?;
                let Some(ms) = BigInt::from_f64(ms).filter(|_| ms.fract() == 0.0) else {
                    return Err(ctx.range_error("Milliseconds must be an integer"));
                };
                Item::Instant(from_bigint(&(ms * 1_000_000))).value(ctx)
            }),
            ("fromEpochNanoseconds", 1, |ctx, _, a| {
                let ns = from_bigint(&*ctx.to_bigint(a.at(0))?);
                Item::Instant(ns).value(ctx)
            }),
            ("compare", 2, |ctx, _, a| {
                let x = to_instant(ctx, a.at(0))?;
                let y = to_instant(ctx, a.at(1))?;
                Ok((x.cmp(&y) as i32).into())
            }),
        ],
        &[
            ("add", 1, |ctx, t, a| {
                let ns = this!(ctx, t, Instant);
                change(ctx, ns, a.at(0), 1)
            }),
            ("subtract", 1, |ctx, t, a| {
                let ns = this!(ctx, t, Instant);
                change(ctx, ns, a.at(0), -1)
            }),
            ("until", 1, |ctx, t, a| {
                let ns = this!(ctx, t, Instant);
                difference(ctx, ns, a, false)
            }),
            ("since", 1, |ctx, t, a| {
                let ns = this!(ctx, t, Instant);
                difference(ctx, ns, a, true)
            }),
            ("round", 1, |ctx, t, a| {
                let ns = this!(ctx, t, Instant);
                let o = Options::or_unit(ctx, a.at(0), "smallestUnit")?;
                let increment = o.increment(ctx)?;
                let mode = o.rounding_mode(ctx, Rounding::HalfExpand)?;
                let smallest = o.unit(ctx, "smallestUnit")?;
                let unit = Options::smallest(ctx, smallest, Group::Time)?;
                check_increment(ctx, increment, DAY / unit.len(), true)?;
                Item::Instant(round_instant(ns, unit.len() * increment as i128, mode)).value(ctx)
            }),
            ("equals", 1, |ctx, t, a| {
                let ns = this!(ctx, t, Instant);
                Ok((to_instant(ctx, a.at(0))? == ns).into())
            }),
            ("toString", 0, |ctx, t, a| {
                let ns = this!(ctx, t, Instant);
                let o = Options::new(ctx, a.at(0))?;
                let digits = o.digits(ctx)?;
                let mode = o.rounding_mode(ctx, Rounding::Trunc)?;
                let smallest = o.unit(ctx, "smallestUnit")?;
                let zone = o.get(ctx, "timeZone")?;
                let p = seconds_precision(ctx, smallest, digits)?;
                let zone = if zone.is_undefined() { None } else { Some(zoned::to_zone(ctx, &zone)?) };
                instant_text(ctx, round_instant(ns, p.step, mode), p.digits, zone.as_ref())
            }),
            ("toLocaleString", 0, |ctx, t, a| {
                let ns = this!(ctx, t, Instant);
                plain::locale_text(ctx, Item::Instant(ns), a, true, true)
            }),
            ("toJSON", 0, |ctx, t, _| {
                let ns = this!(ctx, t, Instant);
                instant_text(ctx, ns, Digits::Auto, None)
            }),
            ("toZonedDateTimeISO", 1, |ctx, t, a| {
                let ns = this!(ctx, t, Instant);
                let zone = zoned::to_zone(ctx, a.at(0))?;
                Item::Zoned(Zoned { ns, zone }).value(ctx)
            }),
        ],
    );
    ctx.getter(&proto, "epochMilliseconds", |ctx, t, _| {
        Ok((this!(ctx, t, Instant).div_euclid(Unit::Millisecond.len()) as f64).into())
    });
    ctx.getter(&proto, "epochNanoseconds", |ctx, t, _| Ok(bigint(this!(ctx, t, Instant))));

    let now_object = ctx.new_object();
    ctx.def(temporal, "Now", &now_object, HIDDEN);
    ctx.def(&now_object, Sym::ToStringTag, "Temporal.Now", CONFIG);
    ctx.methods(
        &now_object,
        &[
            ("timeZoneId", 0, |_, _, _| Ok(TimeZone::local().id().into())),
            ("instant", 0, |ctx, _, _| Item::Instant(now()).value(ctx)),
            ("plainDateTimeISO", 0, |ctx, _, a| Item::DateTime(local(ctx, a.at(0))?.local()).value(ctx)),
            ("zonedDateTimeISO", 0, |ctx, _, a| Item::Zoned(local(ctx, a.at(0))?).value(ctx)),
            ("plainDateISO", 0, |ctx, _, a| Item::Date(local(ctx, a.at(0))?.local().date).value(ctx)),
            ("plainTimeISO", 0, |ctx, _, a| Item::Time(local(ctx, a.at(0))?.local().time).value(ctx)),
        ],
    );
}
/// Now, in a zone or the system's.
fn local(ctx: &mut Context, zone: &Value) -> JsResult<Zoned> {
    let zone = if zone.is_undefined() { TimeZone::local() } else { zoned::to_zone(ctx, zone)? };
    Ok(Zoned { ns: now(), zone })
}
