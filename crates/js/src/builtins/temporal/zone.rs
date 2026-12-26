//! Time zones as `Temporal` sees them: local time to instants and back.

use super::iso::*;
use super::parse::{self, Offset};
use crate::builtins::tz::{Zone, primary_name, proper_name};
use std::rc::Rc;

#[derive(Clone)]
pub(super) enum TimeZone {
    /// Always the same number of minutes from UTC.
    Fixed(i64),
    /// With its identifier, which may be an old name of the zone.
    Named(String, Rc<Zone>),
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Disambiguation {
    Compatible,
    Earlier,
    Later,
    Reject,
}

/// What to do with an offset given together with a time zone.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum OffsetUse {
    Prefer,
    Use,
    Ignore,
    Reject,
}

pub(super) fn offset_text(ns: i128) -> String {
    let [h, m, s, ..] = time_parts(ns.abs());
    let mut r = format!("{}{h:02}:{m:02}", if ns < 0 { '-' } else { '+' });
    if ns % Unit::Minute.len() != 0 {
        r += &format!(":{s:02}");
    }
    r
}

impl TimeZone {
    pub fn utc() -> TimeZone {
        TimeZone::Named("UTC".into(), Zone::named("UTC").unwrap_or_else(Zone::local))
    }
    pub fn local() -> TimeZone {
        let zone = Zone::local();
        proper_name(&zone.name).map_or_else(TimeZone::utc, |name| TimeZone::Named(name, zone))
    }
    /// From an identifier such as `Europe/Berlin` or `+01:00`.
    pub fn from_id(id: &str) -> Res<TimeZone> {
        match parse::zone_id(id).ok_or("Invalid time zone")? {
            Ok(minutes) => Ok(TimeZone::Fixed(minutes)),
            Err(name) => {
                let name = proper_name(&name).ok_or("Unknown time zone")?;
                let zone = Zone::named(&name).ok_or("Unknown time zone")?;
                Ok(TimeZone::Named(name, zone))
            }
        }
    }
    /// From an identifier, or a date and time that has one or an offset.
    pub fn parse(s: &str) -> Res<TimeZone> {
        if parse::zone_id(s).is_some() {
            return TimeZone::from_id(s);
        }
        let goals = [parse::Goal::Time, parse::Goal::YearMonth, parse::Goal::MonthDay];
        let p = goals.into_iter().find_map(|g| parse::date_time(s, g).ok()).ok_or("Invalid time zone")?;
        match (p.zone, p.offset) {
            (Some(z), _) => TimeZone::from_id(&z),
            _ if p.z => Ok(TimeZone::utc()),
            (None, Some(Offset { ns, seconds: false })) => Ok(TimeZone::Fixed((ns / Unit::Minute.len()) as i64)),
            _ => Err("Invalid time zone"),
        }
    }
    pub fn id(&self) -> String {
        match self {
            TimeZone::Fixed(m) => offset_text(*m as i128 * Unit::Minute.len()),
            TimeZone::Named(name, _) => name.clone(),
        }
    }
    pub fn same(&self, other: &TimeZone) -> bool {
        match (self, other) {
            (TimeZone::Fixed(a), TimeZone::Fixed(b)) => a == b,
            (TimeZone::Named(a, _), TimeZone::Named(b, _)) => a == b || primary_name(a) == primary_name(b),
            _ => false,
        }
    }

    /// Nanoseconds that local time is ahead of UTC.
    pub fn offset(&self, ns: i128) -> i128 {
        match self {
            TimeZone::Fixed(m) => *m as i128 * Unit::Minute.len(),
            TimeZone::Named(_, z) => z.at(ns.div_euclid(Unit::Second.len()) as i64).offset as i128 * Unit::Second.len(),
        }
    }
    pub fn local_time(&self, ns: i128) -> DateTime {
        DateTime::from_utc(ns + self.offset(ns))
    }
    /// Offsets a day before and a day after a local time, between which there is at most one change.
    fn around(&self, t: DateTime) -> (i128, i128) {
        (self.offset(t.utc() - DAY), self.offset(t.utc() + DAY))
    }
    /// The instants when local clocks show `t`: none, one or two.
    pub fn instants(&self, t: DateTime) -> Res<Vec<i128>> {
        let (before, after) = self.around(t);
        let mut list = vec![t.utc() - before];
        if after != before {
            list.push(t.utc() - after);
        }
        list.retain(|&ns| self.offset(ns) == t.utc() - ns);
        list.sort_unstable();
        list.iter().try_for_each(|&ns| check_instant(ns).map(drop))?;
        Ok(list)
    }
    pub fn instant(&self, t: DateTime, d: Disambiguation) -> Res<i128> {
        let list = self.instants(t)?;
        let (first, last) = match list[..] {
            [one] => return Ok(one),
            [first, .., last] => (first, last),
            // Skipped: later means as if clocks had not changed yet.
            [] => {
                let (before, after) = self.around(t);
                (t.utc() - after, t.utc() - before)
            }
        };
        check_instant(match d {
            Disambiguation::Reject => return Err("Local time is ambiguous or does not exist"),
            Disambiguation::Earlier => first,
            Disambiguation::Compatible if !list.is_empty() => first,
            _ => last,
        })
    }
    /// The first instant of a day, which is not midnight if clocks skip that.
    pub fn start_of_day(&self, d: Date) -> Res<i128> {
        let midnight = d.at(0);
        if let Some(&ns) = self.instants(midnight)?.first() {
            return Ok(ns);
        }
        let after = midnight.utc() - self.around(midnight).1;
        check_instant(self.change(after, true).unwrap_or(after))
    }
    /// The first change of the offset after an instant, or the last before it.
    pub fn change(&self, ns: i128, after: bool) -> Option<i128> {
        let TimeZone::Named(_, z) = self else { return None };
        let second = Unit::Second.len();
        let t = if after { ns.div_euclid(second) } else { -(-ns).div_euclid(second) };
        let at = z.change(t as i64, after)? as i128 * second;
        check_instant(at).ok()
    }

    /// The instant of a local time that came with an offset. `exact` offsets match only themselves;
    /// others may be rounded to minutes.
    pub fn instant_with_offset(
        &self,
        t: DateTime,
        offset: i128,
        how: OffsetUse,
        d: Disambiguation,
        exact: bool,
    ) -> Res<i128> {
        match how {
            OffsetUse::Ignore => return self.instant(t, d),
            OffsetUse::Use => return check_instant(check_days(DateTime::from_utc(t.utc() - offset))?.utc()),
            _ => check_days(t)?,
        };
        let minute = Unit::Minute.len();
        let matching = self.instants(t)?.into_iter().find(|ns| {
            let o = t.utc() - ns;
            o == offset || !exact && round(o, minute, Rounding::HalfExpand) == offset
        });
        match matching {
            Some(ns) => Ok(ns),
            None if how == OffsetUse::Reject => Err("Offset is wrong for the time zone"),
            None => self.instant(t, d),
        }
    }
}

/// Within the days that instants can be on.
pub(super) fn check_days(t: DateTime) -> Res<DateTime> {
    if t.date.year.abs() < 400_000 && t.date.days().abs() <= 100_000_000 { Ok(t) } else { Err(RANGE) }
}
