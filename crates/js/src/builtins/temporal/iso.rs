//! Dates and times of the ISO calendar, without anything of JS.

use crate::builtins::date::{civil_from_days, days_from_civil};
use std::cmp::Ordering;

pub(super) const HOUR: i128 = 3_600_000_000_000;
pub(super) const DAY: i128 = 24 * HOUR;
/// Farthest instant from 1970, in nanoseconds.
pub(super) const MAX_INSTANT: i128 = 100_000_000 * DAY;
/// Longest time in a duration, exclusive.
const MAX_TIME: i128 = (1 << 53) * 1_000_000_000;

/// Something out of range, with the reason.
pub(super) type Res<T> = Result<T, &'static str>;
pub(super) const RANGE: &str = "Date is outside of the supported range";

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) struct Date {
    pub year: i64,
    pub month: i64,
    pub day: i64,
}

/// `time` counts nanoseconds from midnight.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) struct DateTime {
    pub date: Date,
    pub time: i128,
}

/// From largest to smallest.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum Unit {
    Year,
    Month,
    Week,
    Day,
    Hour,
    Minute,
    Second,
    Millisecond,
    Microsecond,
    Nanosecond,
}
pub(super) const UNITS: [(Unit, &str); 10] = [
    (Unit::Year, "year"),
    (Unit::Month, "month"),
    (Unit::Week, "week"),
    (Unit::Day, "day"),
    (Unit::Hour, "hour"),
    (Unit::Minute, "minute"),
    (Unit::Second, "second"),
    (Unit::Millisecond, "millisecond"),
    (Unit::Microsecond, "microsecond"),
    (Unit::Nanosecond, "nanosecond"),
];

impl Unit {
    /// Years, months and weeks.
    pub fn is_calendar(self) -> bool {
        self < Unit::Day
    }
    /// Days and longer.
    pub fn is_date(self) -> bool {
        self <= Unit::Day
    }
    /// Length in nanoseconds, of days and shorter.
    pub fn len(self) -> i128 {
        match self {
            Unit::Hour => HOUR,
            Unit::Minute => 60_000_000_000,
            Unit::Second => 1_000_000_000,
            Unit::Millisecond => 1_000_000,
            Unit::Microsecond => 1000,
            Unit::Nanosecond => 1,
            _ => DAY,
        }
    }
    /// How many make up the next unit, for times.
    pub fn per_next(self) -> Option<i128> {
        match self {
            Unit::Hour => Some(24),
            Unit::Minute | Unit::Second => Some(60),
            _ if self.is_date() => None,
            _ => Some(1000),
        }
    }
}

// ---------------------------------------------------------------- rounding

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::builtins) enum Rounding {
    Ceil,
    Floor,
    Expand,
    Trunc,
    HalfCeil,
    HalfFloor,
    HalfExpand,
    HalfTrunc,
    HalfEven,
}
impl Rounding {
    pub const NAMES: [&str; 9] =
        ["ceil", "floor", "expand", "trunc", "halfCeil", "halfFloor", "halfExpand", "halfTrunc", "halfEven"];
    pub const ALL: [Rounding; 9] = [
        Rounding::Ceil,
        Rounding::Floor,
        Rounding::Expand,
        Rounding::Trunc,
        Rounding::HalfCeil,
        Rounding::HalfFloor,
        Rounding::HalfExpand,
        Rounding::HalfTrunc,
        Rounding::HalfEven,
    ];
    /// The mode that treats `-x` as this one does `x`.
    pub fn negate(self) -> Rounding {
        match self {
            Rounding::Ceil => Rounding::Floor,
            Rounding::Floor => Rounding::Ceil,
            Rounding::HalfCeil => Rounding::HalfFloor,
            Rounding::HalfFloor => Rounding::HalfCeil,
            m => m,
        }
    }
    /// Whether an amount between two steps goes away from zero. `half` compares it with the middle,
    /// `odd` tells whether the step nearer to zero is odd.
    pub fn up(self, negative: bool, half: Ordering, odd: bool) -> bool {
        match if negative { self.negate() } else { self } {
            Rounding::Ceil | Rounding::Expand => true,
            Rounding::Floor | Rounding::Trunc => false,
            Rounding::HalfCeil | Rounding::HalfExpand => half.is_ge(),
            Rounding::HalfFloor | Rounding::HalfTrunc => half.is_gt(),
            Rounding::HalfEven => half.is_gt() || half.is_eq() && odd,
        }
    }
}

/// Rounds to a multiple of `step`.
pub(super) fn round(x: i128, step: i128, mode: Rounding) -> i128 {
    let (q, r) = (x / step, x % step);
    if r == 0 {
        return x;
    }
    let up = mode.up(x < 0, (r.abs() * 2).cmp(&step), q % 2 != 0);
    (q + if up { x.signum() } else { 0 }) * step
}
/// As if time began at the earliest instant: "toward zero" is toward the past.
pub(super) fn round_instant(x: i128, step: i128, mode: Rounding) -> i128 {
    let r = x.rem_euclid(step);
    let q = x.div_euclid(step);
    let up = r != 0 && mode.up(false, (r * 2).cmp(&step), q % 2 != 0);
    (q + up as i128) * step
}

/// `n / d` as the nearest double.
pub(super) fn ratio(n: i128, d: i128) -> f64 {
    let (a, d2) = (n.unsigned_abs(), d.unsigned_abs());
    let (mut q, mut r, mut shift) = (a / d2, a % d2, 0);
    while q < 1 << 62 && r != 0 {
        (q, r, shift) = (q * 2, r * 2, shift + 1);
        if r >= d2 {
            (q, r) = (q + 1, r - d2);
        }
    }
    // The last bit stands for everything cut off, so that ties are told apart.
    let v = (q | (r != 0) as u128) as f64 * 0.5f64.powi(shift);
    if (n < 0) != (d < 0) && n != 0 { -v } else { v }
}

// ---------------------------------------------------------------- dates

pub(super) fn is_leap(y: i64) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}
pub(super) fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        2 => 28 + is_leap(y) as i64,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

impl Date {
    pub fn new(year: i64, month: i64, day: i64) -> Date {
        Date { year, month, day }
    }
    pub fn is_valid(self) -> bool {
        (1..=12).contains(&self.month) && (1..=days_in_month(self.year, self.month)).contains(&self.day)
    }
    /// Moves month and day into range, or fails if that is not wanted.
    pub fn regulate(self, constrain: bool) -> Res<Date> {
        if !constrain && !self.is_valid() {
            return Err("Date does not exist");
        }
        let month = self.month.clamp(1, 12);
        Ok(Date { month, day: self.day.clamp(1, days_in_month(self.year, month)), ..self })
    }
    /// Days since 1970-01-01.
    pub fn days(self) -> i64 {
        days_from_civil(self.year, self.month, self.day)
    }
    pub fn from_days(d: i64) -> Date {
        let (year, month, day) = civil_from_days(d);
        Date { year, month, day }
    }
    /// The date some days later. Far outside of the range is far outside of the range.
    pub fn plus(self, days: i64) -> Date {
        Date::from_days(self.days().saturating_add(days).clamp(-1_000_000_000, 1_000_000_000))
    }
    /// If noon of the day is within a day of the range of instants.
    pub fn check(self) -> Res<Date> {
        let ok = self.year.abs() < 400_000 && (-100_000_001..=100_000_000).contains(&self.days());
        if ok { Ok(self) } else { Err(RANGE) }
    }
    pub fn at(self, time: i128) -> DateTime {
        DateTime { date: self, time }
    }
    /// From Monday, which is 1.
    pub fn weekday(self) -> i64 {
        (self.days() + 3).rem_euclid(7) + 1
    }
    pub fn day_of_year(self) -> i64 {
        self.days() - Date::new(self.year, 1, 1).days() + 1
    }
    pub fn days_in_year(self) -> i64 {
        365 + is_leap(self.year) as i64
    }
    /// ISO week and the year it belongs to.
    pub fn week(self) -> (i64, i64) {
        // The week belongs to the year its Thursday is in.
        let thursday = Date::from_days(self.days() + 4 - self.weekday());
        ((thursday.day_of_year() - 1) / 7 + 1, thursday.year)
    }

    /// CalendarDateAdd
    pub fn add(self, d: &DateDuration, constrain: bool) -> Res<Date> {
        let m = (self.year + d.years) * 12 + self.month - 1 + d.months;
        let date = Date::new(m.div_euclid(12), m.rem_euclid(12) + 1, self.day);
        if date.year.abs() > 400_000 {
            return Err(RANGE);
        }
        date.regulate(constrain)?.plus(d.days.saturating_add(d.weeks * 7)).check()
    }
    /// CalendarDateUntil, with units up to `largest`.
    pub fn until(self, other: Date, largest: Unit) -> DateDuration {
        let mut r = DateDuration::default();
        let sign = other.cmp(&self) as i64;
        let mut from = self;
        if largest <= Unit::Month && sign != 0 {
            let mut months = (other.year - self.year) * 12 + other.month - self.month;
            // One less if that passes the day.
            if (self.day - other.day).signum() == sign {
                months -= sign;
            }
            let add = DateDuration { months, ..r };
            from = self.add(&add, true).unwrap_or(self);
            (r.years, r.months) = if largest == Unit::Year { (months / 12, months % 12) } else { (0, months) };
        }
        r.days = other.days() - from.days();
        if largest == Unit::Week {
            (r.weeks, r.days) = (r.days / 7, r.days % 7);
        }
        r
    }
}

impl DateTime {
    /// Nanoseconds since 1970 if this is in UTC.
    pub fn utc(self) -> i128 {
        self.date.days() as i128 * DAY + self.time
    }
    /// `ns` may be outside of the day.
    pub fn from_utc(ns: i128) -> DateTime {
        Date::from_days(ns.div_euclid(DAY) as i64).at(ns.rem_euclid(DAY))
    }
    pub fn check(self) -> Res<DateTime> {
        let ok = self.date.year.abs() < 400_000 && self.utc().abs() < MAX_INSTANT + DAY;
        if ok { Ok(self) } else { Err(RANGE) }
    }
    pub fn round(self, step: i128, mode: Rounding) -> DateTime {
        DateTime::from_utc(self.date.days() as i128 * DAY + round(self.time, step, mode))
    }
}

pub(super) fn check_instant(ns: i128) -> Res<i128> {
    if ns.abs() <= MAX_INSTANT { Ok(ns) } else { Err("Instant is outside of the supported range") }
}

/// Hour, minute, second, millisecond, microsecond and nanosecond of a time of day.
pub(super) fn time_parts(t: i128) -> [i64; 6] {
    let mut rest = t;
    [Unit::Hour, Unit::Minute, Unit::Second, Unit::Millisecond, Unit::Microsecond, Unit::Nanosecond].map(|u| {
        let n = rest / u.len();
        rest %= u.len();
        n as i64
    })
}
/// The opposite; parts out of range are moved into it, or refused.
pub(super) fn time_from_parts(parts: [i64; 6], constrain: bool) -> Res<i128> {
    let mut t = 0;
    for ((unit, _), v) in UNITS[4..].iter().zip(parts) {
        let max = if *unit == Unit::Hour { 23 } else { unit.per_next().unwrap_or(1000) as i64 - 1 };
        if !constrain && !(0..=max).contains(&v) {
            return Err("Time does not exist");
        }
        t += v.clamp(0, max) as i128 * unit.len();
    }
    Ok(t)
}

// ---------------------------------------------------------------- durations

#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub(super) struct DateDuration {
    pub years: i64,
    pub months: i64,
    pub weeks: i64,
    pub days: i64,
}
impl DateDuration {
    pub fn sign(&self) -> i64 {
        [self.years, self.months, self.weeks, self.days].into_iter().find(|&v| v != 0).map_or(0, i64::signum)
    }
}

/// A date part, and a time in nanoseconds.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub(super) struct Span {
    pub date: DateDuration,
    pub time: i128,
}
impl Span {
    pub fn time(time: i128) -> Span {
        Span { time, ..Default::default() }
    }
    pub fn date(date: DateDuration) -> Span {
        Span { date, time: 0 }
    }
    pub fn sign(&self) -> i64 {
        match self.date.sign() {
            0 => self.time.signum() as i64,
            s => s,
        }
    }
    /// Days counted as 24 hours of time.
    pub fn days_as_time(self) -> Res<Span> {
        let time = check_time(self.time + self.date.days as i128 * DAY)?;
        Ok(Span { date: DateDuration { days: 0, ..self.date }, time })
    }
}
pub(super) fn check_time(t: i128) -> Res<i128> {
    if t.abs() < MAX_TIME { Ok(t) } else { Err("Duration is out of range") }
}

/// Years to nanoseconds, all integers and none of a different sign.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub(super) struct Duration(pub [f64; 10]);

impl Duration {
    pub fn check(self) -> Res<Duration> {
        let bad = Err("Duration is out of range");
        let v = self.0.map(|v| v + 0.0);
        if v.iter().any(|v| !v.is_finite()) {
            return bad;
        }
        if v.iter().any(|&v| v < 0.0) && v.iter().any(|&v| v > 0.0) {
            return Err("Duration has parts with different signs");
        }
        if v[..3].iter().any(|v| v.abs() >= 4_294_967_296.0) {
            return bad;
        }
        // Far too long to add up exactly.
        if (3..10).any(|i| v[i].abs() * UNITS[i].0.len() as f64 > 1e26) {
            return bad;
        }
        let d = Duration(v);
        d.span().days_as_time().map(|_| d)
    }
    pub fn sign(&self) -> i64 {
        self.0.iter().find(|v| **v != 0.0).map_or(0, |v| v.signum() as i64)
    }
    pub fn negated(&self) -> Duration {
        Duration(self.0.map(|v| 0.0 - v))
    }
    /// The largest unit that is not zero.
    pub fn largest(&self) -> Unit {
        self.0.iter().position(|v| *v != 0.0).map_or(Unit::Nanosecond, |i| UNITS[i].0)
    }
    pub fn time(&self) -> i128 {
        (4..10).map(|i| self.0[i] as i128 * UNITS[i].0.len()).sum()
    }
    pub fn span(&self) -> Span {
        let [years, months, weeks, days] = [0, 1, 2, 3].map(|i| self.0[i] as i64);
        Span { date: DateDuration { years, months, weeks, days }, time: self.time() }
    }
    /// With time in units up to `largest`; whole days move to the date if that is a date unit.
    pub fn from_span(s: &Span, largest: Unit) -> Res<Duration> {
        let d = &s.date;
        let mut v = [d.years, d.months, d.weeks, d.days, 0, 0, 0, 0, 0, 0].map(|v| v as f64);
        let mut rest = s.time;
        let first = (largest as usize).max(Unit::Day as usize);
        for (unit, _) in &UNITS[first..] {
            v[*unit as usize] += (rest / unit.len()) as f64;
            rest %= unit.len();
        }
        Duration(v).check()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ratios_round_once() {
        assert_eq!(ratio(1, 3), 1.0 / 3.0);
        assert_eq!(ratio(-7, 2), -3.5);
        assert_eq!(ratio((1 << 54) + 3, 2), ((1u64 << 53) + 2) as f64);
        assert_eq!(ratio(0, -5), 0.0);
    }

    #[test]
    fn differences_add_up() {
        let jan = Date::new(2020, 1, 31);
        let d = jan.until(Date::new(2021, 3, 1), Unit::Year);
        assert_eq!((d.years, d.months, d.days), (1, 1, 1));
        let back = jan.until(Date::new(2019, 11, 30), Unit::Month);
        assert_eq!((back.months, back.days), (-2, 0));
        assert_eq!(Date::new(2021, 1, 3).week(), (53, 2020));
    }

    #[test]
    fn rounding() {
        assert_eq!(round(-15, 10, Rounding::HalfEven), -20);
        assert_eq!(round(-15, 10, Rounding::HalfCeil), -10);
        assert_eq!(round_instant(-15, 10, Rounding::Trunc), -20);
        assert_eq!(round_instant(-15, 10, Rounding::HalfExpand), -10);
    }
}
