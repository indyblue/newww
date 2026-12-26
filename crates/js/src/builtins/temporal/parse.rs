//! Strings such as `2020-01-01T12:00+01:00[Europe/Berlin][u-ca=iso8601]` (RFC 9557) and `P1DT2H`.

use super::iso::*;

/// What a string of a date, a time or both says.
#[derive(Default)]
pub(super) struct Parsed {
    /// Missing in month-days and times.
    pub year: Option<i64>,
    pub month: i64,
    /// Missing in year-months.
    pub day: Option<i64>,
    /// Nanoseconds from midnight.
    pub time: Option<i128>,
    pub z: bool,
    pub offset: Option<Offset>,
    /// Time zone in brackets.
    pub zone: Option<String>,
    pub calendar: Option<String>,
}
impl Parsed {
    pub fn date(&self) -> Date {
        Date::new(self.year.unwrap_or(1972), self.month, self.day.unwrap_or(1))
    }
}

/// An offset from UTC in nanoseconds, and whether it was given with seconds.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Offset {
    pub ns: i128,
    pub seconds: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Goal {
    DateTime,
    Time,
    YearMonth,
    MonthDay,
}

const BAD: &str = "Invalid ISO 8601 string";

#[derive(Clone)]
struct Reader<'a> {
    rest: &'a [u8],
}

impl Reader<'_> {
    fn peek(&self) -> u8 {
        self.rest.first().copied().unwrap_or(0)
    }
    fn eat(&mut self, c: u8) -> bool {
        self.eat_any(&[c]).is_some()
    }
    fn eat_any(&mut self, set: &[u8]) -> Option<u8> {
        let c = *self.rest.first()?;
        set.contains(&c).then(|| {
            self.rest = &self.rest[1..];
            c
        })
    }
    fn digits(&mut self, n: usize) -> Option<i64> {
        let d = self.rest.get(..n).filter(|d| d.iter().all(u8::is_ascii_digit))?;
        self.rest = &self.rest[n..];
        Some(d.iter().fold(0, |v, c| v * 10 + (c - b'0') as i64))
    }
    /// Two digits up to `max`.
    fn two(&mut self, min: i64, max: i64) -> Option<i64> {
        self.digits(2).filter(|v| (min..=max).contains(v))
    }
    /// A fraction as billionths, if there is one.
    fn fraction(&mut self) -> Option<Option<i64>> {
        if self.eat_any(b".,").is_none() {
            return Some(None);
        }
        let n = self.rest.iter().take_while(|c| c.is_ascii_digit()).count();
        if n > 9 {
            return None;
        }
        Some(Some(self.digits(n).filter(|_| n > 0)? * 10i64.pow(9 - n as u32)))
    }

    fn year(&mut self) -> Option<i64> {
        match self.eat_any(b"+-") {
            Some(b'-') => self.digits(6).filter(|&y| y != 0).map(|y| -y),
            Some(_) => self.digits(6),
            None => self.digits(4),
        }
    }
    fn date(&mut self) -> Option<Date> {
        let year = self.year()?;
        let dash = self.eat(b'-');
        let month = self.two(1, 12)?;
        if self.eat(b'-') != dash {
            return None;
        }
        Some(Date::new(year, month, self.two(1, 31)?)).filter(|d| d.is_valid())
    }
    fn year_month(&mut self) -> Option<(i64, i64)> {
        let year = self.year()?;
        self.eat(b'-');
        Some((year, self.two(1, 12)?))
    }
    fn month_day(&mut self) -> Option<(i64, i64)> {
        if self.eat(b'-') && !self.eat(b'-') {
            return None;
        }
        let month = self.two(1, 12)?;
        self.eat(b'-');
        let day = self.two(1, 31)?;
        Date::new(1972, month, day).is_valid().then_some((month, day))
    }

    /// Hours, minutes and seconds with a fraction, in nanoseconds; and whether there were seconds.
    fn clock(&mut self, max_second: i64) -> Option<(i128, bool)> {
        let h = self.two(0, 23)? as i128 * HOUR;
        let colon = self.peek() == b':';
        let more = |s: &mut Self| if colon { s.eat(b':') } else { s.peek().is_ascii_digit() };
        if !more(self) {
            return Some((h, false));
        }
        let m = self.two(0, 59)? as i128 * Unit::Minute.len();
        if !more(self) {
            return Some((h + m, false));
        }
        // Leap seconds count as the one before.
        let s = self.two(0, max_second)?.min(59) as i128 * Unit::Second.len();
        Some((h + m + s + self.fraction()?.unwrap_or(0) as i128, true))
    }
    fn offset(&mut self) -> Option<Offset> {
        let sign = if self.eat_any(b"+-")? == b'-' { -1 } else { 1 };
        let (ns, seconds) = self.clock(59)?;
        Some(Offset { ns: sign * ns, seconds })
    }
    /// A time with the offset that may follow it.
    fn time(&mut self, p: &mut Parsed) -> Option<()> {
        p.time = Some(self.clock(60)?.0);
        if self.eat_any(b"Zz").is_some() {
            p.z = true;
        } else if matches!(self.peek(), b'+' | b'-') {
            p.offset = Some(self.offset()?);
        }
        Some(())
    }

    /// `[Europe/Berlin][!u-ca=iso8601]` and the end of the string.
    fn annotations(&mut self, p: &mut Parsed) -> Option<()> {
        let (mut first, mut calendars, mut critical_calendar) = (true, 0, false);
        while self.eat(b'[') {
            let critical = self.eat(b'!');
            let end = self.rest.iter().position(|&c| c == b']')?;
            let text = &self.rest[..end];
            self.rest = &self.rest[end + 1..];
            match text.iter().position(|&c| c == b'=') {
                None if first && is_zone_name(text) => p.zone = Some(String::from_utf8_lossy(text).into()),
                None => return None,
                Some(at) => {
                    let (key, value) = (&text[..at], &text[at + 1..]);
                    let start = |c: &u8| c.is_ascii_lowercase() || *c == b'_';
                    if !key.first().is_some_and(start)
                        || !key.iter().all(|c| start(c) || c.is_ascii_digit() || *c == b'-')
                        || !value.split(|&c| c == b'-').all(|p| !p.is_empty() && p.iter().all(u8::is_ascii_alphanumeric))
                    {
                        return None;
                    }
                    if key == b"u-ca" {
                        calendars += 1;
                        critical_calendar |= critical;
                        p.calendar.get_or_insert_with(|| String::from_utf8_lossy(value).into());
                    } else if critical {
                        return None;
                    }
                }
            }
            first = false;
        }
        (self.rest.is_empty() && !(critical_calendar && calendars > 1)).then_some(())
    }
}

/// `Europe/Berlin`, `Etc/GMT+5` or `+05:30`.
fn is_zone_name(s: &[u8]) -> bool {
    let lead = |c: &u8| c.is_ascii_alphabetic() || matches!(c, b'.' | b'_');
    parse_minutes(s).is_some()
        || s.split(|&c| c == b'/').all(|p| {
            p.first().is_some_and(lead) && p.iter().all(|c| lead(c) || c.is_ascii_digit() || matches!(c, b'-' | b'+'))
        })
}
/// `+05:30`, `-08` or `+0530`, in minutes.
fn parse_minutes(s: &[u8]) -> Option<i64> {
    let mut r = Reader { rest: s };
    let o = r.offset().filter(|o| !o.seconds && r.rest.is_empty())?;
    Some((o.ns / Unit::Minute.len()) as i64)
}

/// A time zone's own name: minutes from UTC, or a name still to be looked up.
pub(super) fn zone_id(s: &str) -> Option<Result<i64, String>> {
    match parse_minutes(s.as_bytes()) {
        Some(m) => Some(Ok(m)),
        None => is_zone_name(s.as_bytes()).then(|| Err(s.into())),
    }
}

/// An offset alone, with as much precision as one wants.
pub(super) fn offset(s: &str) -> Res<Offset> {
    let mut r = Reader { rest: s.as_bytes() };
    r.offset().filter(|_| r.rest.is_empty()).ok_or("Invalid offset")
}

pub(super) fn date_time(s: &str, goal: Goal) -> Res<Parsed> {
    let start = Reader { rest: s.as_bytes() };
    let long = |r: &mut Reader| {
        let d = r.date()?;
        let mut p = Parsed { year: Some(d.year), month: d.month, day: Some(d.day), ..Parsed::default() };
        if r.eat_any(b"Tt ").is_some() {
            r.time(&mut p)?;
        }
        r.annotations(&mut p)?;
        (goal != Goal::Time || p.time.is_some()).then_some(p)
    };
    if let Some(p) = long(&mut start.clone()) {
        return Ok(p);
    }
    let short = |r: &mut Reader| {
        let mut p = Parsed::default();
        match goal {
            Goal::DateTime => return None,
            Goal::YearMonth => {
                let (y, m) = r.year_month()?;
                (p.year, p.month) = (Some(y), m);
            }
            Goal::MonthDay => {
                let (m, d) = r.month_day()?;
                (p.month, p.day) = (m, Some(d));
            }
            Goal::Time => {
                let t = r.eat_any(b"Tt").is_some();
                let from = r.rest;
                r.time(&mut p)?;
                // `2021-12` and `12-14` would also be a month.
                let whole = Reader { rest: &from[..from.len() - r.rest.len()] };
                let is = |f: fn(&mut Reader) -> Option<(i64, i64)>| {
                    let mut r = whole.clone();
                    f(&mut r).is_some() && r.rest.is_empty()
                };
                if !t && (is(|r| r.year_month()) || is(|r| r.month_day())) {
                    return None;
                }
            }
        }
        r.annotations(&mut p)?;
        // Without the rest of the date, other calendars could not be converted to.
        let iso = p.calendar.as_ref().is_none_or(|c| c.eq_ignore_ascii_case("iso8601"));
        (goal == Goal::Time || iso).then_some(p)
    };
    short(&mut start.clone()).ok_or(BAD)
}

pub(super) fn duration(s: &str) -> Res<Duration> {
    let read = || {
        let mut r = Reader { rest: s.as_bytes() };
        let sign = if r.eat_any(b"+-") == Some(b'-') { -1.0 } else { 1.0 };
        r.eat_any(b"Pp")?;
        let mut v = [0.0; 10];
        let (mut next, mut any, mut in_time) = (0, false, false);
        while !r.rest.is_empty() {
            if !in_time && r.eat_any(b"Tt").is_some() {
                (in_time, next, any) = (true, 4, false);
                continue;
            }
            let n = r.rest.iter().take_while(|c| c.is_ascii_digit()).count();
            let whole: f64 = std::str::from_utf8(&r.rest[..n]).ok()?.parse().ok()?;
            r.rest = &r.rest[n..];
            let fraction = r.fraction()?;
            let unit = r.peek().to_ascii_uppercase();
            r.rest = r.rest.get(1..)?;
            let letters: &[u8] = if in_time { b"....HMS" } else { b"YMWD" };
            let at = letters.iter().position(|&c| c == unit).filter(|&at| at >= next)?;
            v[at] = sign * whole;
            (next, any) = (at + 1, true);
            if let Some(f) = fraction {
                if !in_time || !r.rest.is_empty() {
                    return None;
                }
                let ns = f as i128 * UNITS[at].0.len() / Unit::Second.len();
                for (slot, part) in v[at + 1..].iter_mut().zip(&time_parts(ns)[at - 3..]) {
                    *slot = sign * *part as f64;
                }
            }
        }
        any.then_some(v)
    };
    Duration(read().ok_or("Invalid duration string")?).check()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_that_look_like_dates() {
        let time = |s| date_time(s, Goal::Time).ok().and_then(|p| p.time).map(|t| t / Unit::Minute.len());
        assert_eq!(time("T1214"), Some(12 * 60 + 14));
        assert_eq!(time("1214"), None);
        assert_eq!(time("1232"), Some(12 * 60 + 32));
        assert_eq!(time("2021-12"), None);
        assert_eq!(time("2021-13"), Some(20 * 60 + 21));
        assert_eq!(time("0631"), Some(6 * 60 + 31));
        assert_eq!(time("2020-01-01"), None);
        assert_eq!(time("2020-01-01T09:05[UTC][u-ca=hebrew]"), Some(545));
    }

    #[test]
    fn durations() {
        assert_eq!(duration("-P1Y2DT1.5H"), Ok(Duration([-1.0, 0.0, 0.0, -2.0, -1.0, -30.0, 0.0, 0.0, 0.0, 0.0])));
        assert_eq!(duration("PT0.000000001S").map(|d| d.0[9]), Ok(1.0));
        for bad in ["P", "PT", "P1DT", "P1H", "PT1H1H", "PT1.5H1M", "P1.5D"] {
            assert!(duration(bad).is_err(), "{bad}");
        }
    }
}
