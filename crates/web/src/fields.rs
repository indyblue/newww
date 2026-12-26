//! Values of `<input>`s that stand for numbers: numbers themselves, dates and times.

use crate::forms::control_type;
use nw_dom::Element;
use nw_js::convert::number_to_string;

const DAY: f64 = 864e5;

/// Whether the values of a type are numbers or dates.
pub fn is_numeric(ty: &str) -> bool {
    matches!(ty, "number" | "range") || is_date(ty)
}
pub fn is_date(ty: &str) -> bool {
    matches!(ty, "date" | "month" | "week" | "time" | "datetime-local")
}

/// `n` ASCII digits at the start as a number, and the rest.
fn digits(s: &str, n: usize) -> Option<(i64, &str)> {
    let (a, b) = s.split_at_checked(n)?;
    if a.bytes().all(|c| c.is_ascii_digit()) { Some((a.parse().ok()?, b)) } else { None }
}
fn year(s: &str) -> Option<(i64, &str)> {
    let (y, rest) = digits(s, s.find('-').filter(|&n| n >= 4)?)?;
    if y > 0 { Some((y, &rest[1..])) } else { None }
}
/// Days since 1970
fn day_number(y: i64, m: i64, d: i64) -> i64 {
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    let (era, yoe) = (y.div_euclid(400), y.rem_euclid(400));
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + (153 * m + 2) / 5 + d - 1 - 719_468
}
/// The Monday of the first week of a year
fn first_monday(y: i64) -> i64 {
    let fourth = day_number(y, 1, 4);
    fourth - (fourth + 3).rem_euclid(7)
}
/// Months since 1970
fn month(s: &str) -> Option<(i64, &str)> {
    let (y, rest) = year(s)?;
    let (m, rest) = digits(rest, 2).filter(|m| (1..=12).contains(&m.0))?;
    Some(((y - 1970) * 12 + m - 1, rest))
}
/// Days since 1970
fn date(s: &str) -> Option<i64> {
    let (m, rest) = month(s)?;
    let (d, "") = digits(rest.strip_prefix('-')?, 2)? else { return None };
    let first = |m: i64| day_number(1970 + m.div_euclid(12), m.rem_euclid(12) + 1, 1);
    (d >= 1 && d <= first(m + 1) - first(m)).then(|| first(m) + d - 1)
}
fn week(s: &str) -> Option<i64> {
    let (y, rest) = year(s)?;
    let (w, "") = digits(rest.strip_prefix('W')?, 2)? else { return None };
    let monday = first_monday(y) + (w - 1) * 7;
    (w >= 1 && monday < first_monday(y + 1)).then_some(monday)
}
/// Milliseconds since midnight
fn time(s: &str) -> Option<i64> {
    let (h, rest) = digits(s, 2)?;
    let (m, rest) = digits(rest.strip_prefix(':')?, 2)?;
    let (s, rest) = if rest.is_empty() { (0, "") } else { digits(rest.strip_prefix(':')?, 2)? };
    let ms = match rest.strip_prefix('.') {
        Some(f) if (1..=3).contains(&f.len()) => digits(f, f.len())?.0 * 10i64.pow(3 - f.len() as u32),
        None if rest.is_empty() => 0,
        _ => return None,
    };
    (h < 24 && m < 60 && s < 60).then_some(((h * 60 + m) * 60 + s) * 1000 + ms)
}

/// What a value stands for: months since 1970 for `month`, milliseconds for other dates.
pub fn parse(ty: &str, v: &str) -> Option<f64> {
    match ty {
        "date" => Some(date(v)? as f64 * DAY),
        "month" => month(v).filter(|m| m.1.is_empty()).map(|m| m.0 as f64),
        "week" => Some(week(v)? as f64 * DAY),
        "time" => time(v).map(|t| t as f64),
        "datetime-local" => {
            let (d, t) = v.split_once(['T', ' '])?;
            Some(date(d)? as f64 * DAY + time(t)? as f64)
        }
        _ => {
            let plain = v.bytes().all(|c| c.is_ascii_digit() || b"-+.eE".contains(&c));
            v.parse().ok().filter(|n: &f64| plain && n.is_finite() && !v.starts_with('+') && !v.ends_with('.'))
        }
    }
}

/// The value that stands for a number; empty if there is none.
pub fn format(ty: &str, n: f64) -> String {
    if !is_date(ty) {
        // Undo binary rounding such as 0.30000000000000004.
        return if n.is_nan() { String::new() } else { number_to_string(if n.abs() < 1e6 { (n * 1e9).round() / 1e9 } else { n }) };
    }
    if n.is_nan() || n.abs() > 864e13 {
        return String::new();
    }
    let ymd = |days: i64| {
        // Counted from March, so that the leap day is the last one.
        let z = days + 719_468;
        let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        (yoe + era * 400 + (m <= 2) as i64, m, doy - (153 * mp + 2) / 5 + 1)
    };
    let days = (n / DAY).floor();
    let clock = || {
        let ms = (n - days * DAY) as i64;
        let (s, f) = (ms / 1000, ms % 1000);
        let seconds = if ms % 60_000 == 0 { String::new() } else { format!(":{:02}", s % 60) };
        let fraction = if f == 0 { String::new() } else { format!(".{f:03}").trim_end_matches('0').to_owned() };
        format!("{:02}:{:02}{seconds}{fraction}", s / 3600, s / 60 % 60)
    };
    let months = n.floor() as i64;
    let (y, m, d) = if ty == "month" { (1970 + months.div_euclid(12), months.rem_euclid(12) + 1, 1) } else { ymd(days as i64) };
    if y < 1 {
        return String::new();
    }
    match ty {
        "date" => format!("{y:04}-{m:02}-{d:02}"),
        "month" => format!("{y:04}-{m:02}"),
        "week" => {
            let day = days as i64;
            // The year of a week is that of its Thursday.
            let y = ymd(day - (day + 3).rem_euclid(7) + 3).0;
            format!("{y:04}-W{:02}", (day - first_monday(y)) / 7 + 1)
        }
        "time" => clock(),
        _ => format!("{y:04}-{m:02}-{d:02}T{}", clock()),
    }
}

/// Which values an input allows.
pub struct Limits {
    pub ty: &'static str,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// None for `step=any`
    pub step: Option<f64>,
    default_step: f64,
    /// A value that is allowed; the others are steps away.
    base: f64,
}
pub fn limits(e: &Element) -> Limits {
    let ty = control_type(e);
    let get = |name: &str| e.attr(name).and_then(|v| parse(ty, v.trim()));
    let range = ty == "range";
    let (scale, default) = match ty {
        "date" => (DAY, 1.0),
        "week" => (7.0 * DAY, 1.0),
        "time" | "datetime-local" => (1000.0, 60.0),
        _ => (1.0, 1.0),
    };
    let step = e.attr("step").unwrap_or("").trim();
    let min = get("min").or(range.then_some(0.0));
    let max = get("max").or(range.then_some(100.0));
    Limits {
        ty,
        min,
        max: if range { min.zip(max).map(|(a, b)| b.max(a)) } else { max },
        step: if step.eq_ignore_ascii_case("any") { None } else { Some(parse("number", step).filter(|s| *s > 0.0).unwrap_or(default) * scale) },
        default_step: default * scale,
        // Weeks start on Mondays; 1970 did not.
        base: min.or_else(|| get("value")).unwrap_or(if ty == "week" { -3.0 * DAY } else { 0.0 }),
    }
}
impl Limits {
    /// How many steps from the base a number is.
    fn steps(&self, n: f64, step: f64) -> f64 {
        let k = (n - self.base) / step;
        if (k - k.round()).abs() < 1e-7 { k.round() } else { k }
    }
    pub fn is_step(&self, n: f64) -> bool {
        self.step.is_none_or(|s| self.steps(n, s).fract() == 0.0)
    }
    /// The closest allowed number.
    pub fn closest(&self, n: f64) -> f64 {
        let (min, max) = (self.min.unwrap_or(f64::MIN), self.max.unwrap_or(f64::MAX));
        let n = n.min(max).max(min);
        let Some(step) = self.step else { return n };
        let n = self.base + (self.steps(n, step) + 0.5).floor() * step;
        if n > max && n - step >= min { n - step } else { n.max(min) }
    }
    /// The number `n` steps away, as `stepUp()` counts them. None if there is none in that direction.
    pub fn stepped(&self, from: f64, n: f64) -> Option<f64> {
        let step = self.step.unwrap_or(self.default_step);
        let k = self.steps(from, step);
        // From between two steps, go to the next one.
        let k = if k.fract() == 0.0 { k + n } else if n > 0.0 { k.floor() + n } else { k.ceil() + n };
        let mut to = self.base + k * step;
        if let Some(min) = self.min.filter(|&m| to < m) {
            to = self.base + self.steps(min, step).ceil() * step;
        }
        if let Some(max) = self.max.filter(|&m| to > m) {
            to = self.base + self.steps(max, step).floor() * step;
        }
        let allowed = self.min.is_none_or(|m| to >= m);
        (allowed && if n > 0.0 { to > from } else { to < from }).then_some(to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        for (ty, v, n) in [
            ("date", "1970-01-01", 0.0),
            ("date", "2024-02-29", 1_709_164_800_000.0),
            ("date", "0001-01-01", -62_135_596_800_000.0),
            ("month", "1969-12", -1.0),
            ("month", "1968-01", -24.0),
            ("month", "2013-07", 522.0),
            ("week", "1970-W01", -3.0 * DAY),
            ("week", "2020-W53", 18_624.0 * DAY),
            ("time", "23:59:01.5", 86_341_500.0),
            ("time", "10:00", 36_000_000.0),
            ("datetime-local", "2022-04-19T12:34:56.01", 1_650_371_696_010.0),
            ("number", "-1.5", -1.5),
        ] {
            assert_eq!((parse(ty, v), format(ty, n)), (Some(n), v.to_owned()), "{ty} {v}");
        }
        for (ty, v) in [
            ("date", "2023-02-29"),
            ("date", "0000-01-01"),
            ("date", "2023-1-01"),
            ("month", "2013-13"),
            ("week", "2021-W53"),
            ("time", "24:00"),
            ("time", "10:00:0"),
            ("time", "10:00:00.0000"),
            ("datetime-local", "2022-04-19"),
            ("number", "+1"),
            ("number", "1."),
            ("number", "inf"),
        ] {
            assert_eq!(parse(ty, v), None, "{ty} {v}");
        }
    }
}
