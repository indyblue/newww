//! Differences between two points in time, and rounding and totals of durations counted from one.

use super::iso::*;
use super::zone::{Disambiguation, TimeZone};

/// How a difference or duration is to be rounded.
#[derive(Clone, Copy)]
pub(super) struct Precision {
    pub largest: Unit,
    pub smallest: Unit,
    pub increment: i64,
    pub mode: Rounding,
}
impl Precision {
    fn is_exact(&self) -> bool {
        self.smallest == Unit::Nanosecond && self.increment == 1
    }
    /// Nanoseconds to round times to.
    pub fn step(&self) -> i128 {
        self.smallest.len() * self.increment as i128
    }
}

/// Where durations start: a local time, in a time zone or in none.
pub(super) struct Origin<'a> {
    pub at: DateTime,
    pub zone: Option<&'a TimeZone>,
}

/// A rounded duration, the instant it reaches, and whether a larger unit may have become full.
struct Nudged {
    span: Span,
    end: i128,
    expanded: bool,
}

impl Origin<'_> {
    fn instant(&self, t: DateTime) -> Res<i128> {
        match self.zone {
            Some(z) => z.instant(t, Disambiguation::Compatible),
            None => Ok(t.utc()),
        }
    }
    /// The instant some years, months, weeks and days from here.
    fn after(&self, d: &DateDuration) -> Res<i128> {
        let t = self.at.date.add(d, true)?.at(self.at.time);
        self.instant(if self.zone.is_some() { t.check()? } else { t })
    }

    /// The end of `span`, starting here at the instant `start`.
    pub fn add(&self, start: i128, span: &Span) -> Res<i128> {
        let from = if span.date.sign() == 0 { start } else { self.after(&span.date)? };
        check_instant(from + span.time)
    }

    /// The unrounded time from the instant `start` to `end`.
    fn difference(&self, start: i128, end: i128, largest: Unit) -> Res<Span> {
        let Some(zone) = self.zone else { return Ok(difference(self.at, DateTime::from_utc(end), largest)) };
        let to = zone.local_time(end);
        if to.date == self.at.date {
            return Ok(Span::time(end - start));
        }
        let sign = if end < start { -1 } else { 1 };
        // Days as long as they are not too many; a clock change may cost one more.
        let mut back = ((to.time - self.at.time).signum() as i64 == -sign) as i64;
        loop {
            let between = to.date.plus(-back * sign).at(self.at.time);
            let time = end - self.instant(between)?;
            if time.signum() as i64 != -sign || back > 2 {
                let date = self.at.date.until(between.date, largest.min(Unit::Day));
                return Ok(Span { date, time });
            }
            back += 1;
        }
    }

    pub fn until(&self, start: i128, end: i128, p: &Precision) -> Res<Span> {
        if self.zone.is_some() && !p.largest.is_date() {
            return Ok(Span::time(round(end - start, p.step(), p.mode)));
        }
        if self.zone.is_none() && start == end {
            return Ok(Span::default());
        }
        let span = self.difference(start, end, p.largest)?;
        if p.is_exact() { Ok(span) } else { self.round(span, start, end, p) }
    }

    pub fn total(&self, start: i128, end: i128, unit: Unit) -> Res<f64> {
        if self.zone.is_some() && !unit.is_date() {
            return Ok(ratio(end - start, unit.len()));
        }
        let span = self.difference(start, end, unit)?;
        if unit.is_calendar() || self.zone.is_some() && unit == Unit::Day {
            let sign = if span.sign() < 0 { -1 } else { 1 };
            let w = self.window(sign, &span, start, end, 1, unit)?;
            let length = w.instants[1] - w.instants[0];
            return Ok(ratio(w.counts[0] as i128 * length.abs() + (end - w.instants[0]).abs() * sign as i128, length.abs()));
        }
        Ok(ratio(span.time + span.date.days as i128 * DAY, unit.len()))
    }

    /// Rounds `span`, which goes from the instant `start` to `end`.
    pub fn round(&self, span: Span, start: i128, end: i128, p: &Precision) -> Res<Span> {
        let sign = if span.sign() < 0 { -1 } else { 1 };
        let by_day = self.zone.is_some() && p.smallest == Unit::Day;
        let n = if p.smallest.is_calendar() || by_day {
            self.nudge_date(sign, &span, start, end, p)?
        } else if self.zone.is_some() {
            self.nudge_zoned_time(sign, &span, p)?
        } else {
            nudge_time(&span, end, p)
        };
        if n.expanded && p.smallest != Unit::Week {
            return self.bubble(sign, n, p.largest, p.smallest.min(Unit::Day));
        }
        Ok(n.span)
    }

    /// The two multiples of `unit` around the end of a duration.
    fn window(&self, sign: i64, span: &Span, start: i128, end: i128, increment: i64, unit: Unit) -> Res<Window> {
        let first = self.window_from(sign, span, start, increment, unit, false)?;
        let [a, b] = first.instants;
        if if sign > 0 { a <= end && end <= b } else { b <= end && end <= a } {
            return Ok(first);
        }
        Ok(Window { shifted: true, ..self.window_from(sign, span, start, increment, unit, true)? })
    }
    fn window_from(&self, sign: i64, span: &Span, start: i128, increment: i64, unit: Unit, shift: bool) -> Res<Window> {
        let d = span.date;
        let step = increment * sign;
        let low = |n: i64| n / increment * increment + if shift { step } else { 0 };
        let (count, make): (i64, fn(DateDuration, i64) -> DateDuration) = match unit {
            Unit::Year => (d.years, |_, years| DateDuration { years, ..Default::default() }),
            Unit::Month => (d.months, |d, months| DateDuration { months, weeks: 0, days: 0, ..d }),
            Unit::Week => {
                let from = self.at.date.add(&DateDuration { weeks: 0, days: 0, ..d }, true)?;
                let more = from.until(from.plus(d.days), Unit::Week).weeks;
                (d.weeks + more, |d, weeks| DateDuration { weeks, days: 0, ..d })
            }
            _ => (d.days, |d, days| DateDuration { days, ..d }),
        };
        let counts = [low(count), low(count) + step];
        let dates = counts.map(|n| make(d, n));
        let first = if dates[0].sign() == 0 { start } else { self.after(&dates[0])? };
        Ok(Window { counts, dates, instants: [first, self.after(&dates[1])?], shifted: false })
    }

    /// Rounds to years, months, weeks, or days that may have any length.
    fn nudge_date(&self, sign: i64, span: &Span, start: i128, end: i128, p: &Precision) -> Res<Nudged> {
        let w = self.window(sign, span, start, end, p.increment, p.smallest)?;
        let (done, all) = ((end - w.instants[0]).abs(), (w.instants[1] - w.instants[0]).abs());
        let odd = (w.counts[0] / p.increment) % 2 != 0;
        let up = done == all || done != 0 && p.mode.up(sign < 0, (done * 2).cmp(&all), odd);
        let i = up as usize;
        Ok(Nudged { span: Span::date(w.dates[i]), end: w.instants[i], expanded: up || w.shifted })
    }

    /// Rounds a time within a day of any length.
    fn nudge_zoned_time(&self, sign: i64, span: &Span, p: &Precision) -> Res<Nudged> {
        let day = self.at.date.add(&span.date, true)?;
        let start = self.instant(day.at(self.at.time).check()?)?;
        let end = self.instant(day.plus(sign).at(self.at.time).check()?)?;
        let time = round(span.time, p.step(), p.mode);
        let beyond = time - (end - start);
        if beyond.signum() as i64 == -sign {
            return Ok(Nudged { span: Span { time, ..*span }, end: start + time, expanded: false });
        }
        let time = round(beyond, p.step(), p.mode);
        let date = DateDuration { days: span.date.days + sign, ..span.date };
        Ok(Nudged { span: Span { date, time }, end: end + time, expanded: true })
    }

    /// Turns units that rounding filled up into larger ones, such as 12 months into a year.
    fn bubble(&self, sign: i64, n: Nudged, largest: Unit, smallest: Unit) -> Res<Span> {
        let mut span = n.span;
        for &(unit, _) in UNITS[..smallest as usize].iter().rev().take_while(|u| u.0 >= largest) {
            if unit == Unit::Week && largest != Unit::Week {
                continue;
            }
            let d = span.date;
            let next = match unit {
                Unit::Year => DateDuration { years: d.years + sign, ..Default::default() },
                Unit::Month => DateDuration { months: d.months + sign, weeks: 0, days: 0, ..d },
                _ => DateDuration { weeks: d.weeks + sign, days: 0, ..d },
            };
            let beyond = n.end - self.after(&next)?;
            if beyond.signum() as i64 == -sign {
                break;
            }
            span = Span::date(next);
        }
        Ok(span)
    }
}

struct Window {
    counts: [i64; 2],
    dates: [DateDuration; 2],
    instants: [i128; 2],
    /// The duration ended after the window its own numbers give.
    shifted: bool,
}

/// Rounds days of 24 hours and time.
fn nudge_time(span: &Span, end: i128, p: &Precision) -> Nudged {
    let all = span.time + span.date.days as i128 * DAY;
    let rounded = round(all, p.step(), p.mode);
    let (days, before) = (rounded / DAY, all / DAY);
    let (days_kept, time) = if p.largest.is_date() { (days, rounded % DAY) } else { (0, rounded) };
    Nudged {
        span: Span { date: DateDuration { days: days_kept as i64, ..span.date }, time },
        end: end + rounded - all,
        expanded: (days - before).signum() == all.signum(),
    }
}

/// The time between two local times, all days having 24 hours.
fn difference(a: DateTime, b: DateTime, largest: Unit) -> Span {
    let mut time = b.time - a.time;
    let mut to = b.date;
    if time.signum() as i64 == a.date.cmp(&b.date) as i64 {
        to = to.plus(time.signum() as i64);
        time -= time.signum() * DAY;
    }
    let mut date = a.date.until(to, largest.min(Unit::Day));
    if !largest.is_date() {
        time += date.days as i128 * DAY;
        date.days = 0;
    }
    Span { date, time }
}
