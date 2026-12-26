//! Time zones from the system's TZif files (RFC 8536) and POSIX `TZ` rules.

use super::date::{civil_from_days, days_from_civil};
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

/// A kind of local time, such as Eastern Daylight Time.
#[derive(Clone, Debug)]
pub(super) struct LocalType {
    /// Seconds east of UTC.
    pub offset: i32,
    pub dst: bool,
    pub abbr: String,
}

pub(super) struct Zone {
    pub name: String,
    /// Start of each period in Unix seconds, with an index into `types`.
    transitions: Vec<(i64, u8)>,
    types: Vec<LocalType>,
    /// Applies after the last transition.
    rule: Option<Rule>,
}

struct Rule {
    std: LocalType,
    dst: Option<(LocalType, When, When)>,
}

/// Yearly date of a clock change, and seconds after local midnight.
struct When {
    day: Day,
    time: i64,
}
enum Day {
    /// 1 to 365, never counting February 29.
    Julian(i64),
    /// 0 to 365.
    Ordinal(i64),
    /// Month, week (5 is the last), weekday.
    Weekday(i64, i64, i64),
}

const ZONE_DIR: &str = "/usr/share/zoneinfo/";

thread_local! {
    static LOCAL: RefCell<Option<Rc<Zone>>> = const { RefCell::new(None) };
}
/// Changes the local time zone of this thread to what `TZ=tz` means; without a value it is the system's.
pub fn set_time_zone(tz: Option<String>) {
    LOCAL.set(Some(Rc::new(Zone::detect(tz))));
}

impl Zone {
    fn fixed(name: &str, offset: i32, abbr: &str) -> Zone {
        let ty = LocalType { offset, dst: false, abbr: abbr.into() };
        Zone { name: name.into(), transitions: Vec::new(), types: vec![ty], rule: None }
    }

    /// The system's time zone: `TZ`, else `/etc/localtime`, else UTC. Read once per thread.
    pub fn local() -> Rc<Zone> {
        LOCAL.with_borrow_mut(|l| l.get_or_insert_with(|| Rc::new(Zone::detect(std::env::var("TZ").ok()))).clone())
    }

    fn detect(tz: Option<String>) -> Zone {
        let Some(tz) = tz else {
            let link = std::fs::canonicalize("/etc/localtime").ok();
            let name = link.as_ref().and_then(|p| p.to_str()?.split_once("zoneinfo/")).map_or("UTC", |p| p.1);
            return std::fs::read("/etc/localtime")
                .ok()
                .and_then(|d| Zone::parse(name, &d))
                .unwrap_or_else(|| Zone::fixed("UTC", 0, "UTC"));
        };
        let tz = tz.strip_prefix(':').unwrap_or(&tz);
        if let Some(path) = tz.strip_prefix('/') {
            let name = path.split_once("zoneinfo/").map_or(path, |p| p.1);
            if let Some(z) = std::fs::read(tz).ok().and_then(|d| Zone::parse(name, &d)) {
                return z;
            }
        }
        Zone::read(tz)
            .or_else(|| {
                let rule = Rule::parse(tz)?;
                Some(Zone { name: tz.into(), transitions: Vec::new(), types: vec![rule.std.clone()], rule: Some(rule) })
            })
            .unwrap_or_else(|| Zone::fixed("UTC", 0, "UTC"))
    }

    /// Zone by IANA name (in any case) or offset such as `+05:30`.
    pub fn named(name: &str) -> Option<Rc<Zone>> {
        thread_local! {
            static ZONES: RefCell<HashMap<String, Rc<Zone>>> = RefCell::default();
        }
        if let Some(z) = ZONES.with_borrow(|z| z.get(name).cloned()) {
            return Some(z);
        }
        let read = || Zone::read(name).filter(|_| !name.is_empty()).or_else(|| Zone::read(&proper_name(name)?));
        let z = Rc::new(Zone::offset_name(name).or_else(read)?);
        ZONES.with_borrow_mut(|m| m.insert(name.into(), z.clone()));
        Some(z)
    }

    fn offset_name(name: &str) -> Option<Zone> {
        let sign = match name.as_bytes().first()? {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let digits = match name[1..].split_once(':') {
            Some((h, m)) if h.len() == 2 && m.len() == 2 => format!("{h}{m}"),
            Some(_) => return None,
            None => name[1..].into(),
        };
        if !matches!(digits.len(), 2 | 4) || !digits.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        let n: i32 = format!("{digits:0<4}").parse().ok()?;
        let (h, m) = (n / 100, n % 100);
        let sign_char = if sign < 0 && n > 0 { '-' } else { '+' };
        let full = format!("{sign_char}{h:02}:{m:02}");
        (h < 24 && m < 60).then(|| Zone::fixed(&full, sign * (h * 3600 + m * 60), ""))
    }

    fn read(name: &str) -> Option<Zone> {
        if matches!(name, "" | "UTC" | "GMT" | "Etc/UTC" | "Etc/GMT") {
            return Some(Zone::fixed("UTC", 0, "UTC"));
        }
        let safe = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'/' | b'_' | b'-' | b'+');
        if name.starts_with('/') || !name.bytes().all(safe) {
            return None;
        }
        Zone::parse(name, &std::fs::read(format!("{ZONE_DIR}{name}")).ok()?)
    }

    fn parse(name: &str, data: &[u8]) -> Option<Zone> {
        let int = |at: usize| Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize);
        let mut at = 0;
        let mut wide = false;
        loop {
            if data.get(at..at + 4)? != b"TZif" {
                return None;
            }
            let version = data[at + 4];
            let [utc, std, leap, times, types, chars] =
                [int(at + 20)?, int(at + 24)?, int(at + 28)?, int(at + 32)?, int(at + 36)?, int(at + 40)?];
            at += 44;
            let size = if wide { 8 } else { 4 };
            let end = at + times * (size + 1) + types * 6 + chars + leap * (size + 4) + std + utc;
            if version != 0 && !wide {
                // Skip to the 64-bit copy.
                at = end;
                wide = true;
                continue;
            }
            let time = |i: usize| -> Option<i64> {
                let p = at + i * size;
                Some(match wide {
                    true => i64::from_be_bytes(data.get(p..p + 8)?.try_into().ok()?),
                    false => i32::from_be_bytes(data.get(p..p + 4)?.try_into().ok()?) as i64,
                })
            };
            let indexes = at + times * size;
            let table = indexes + times;
            let names = table + types * 6;
            let transitions = (0..times)
                .map(|i| Some((time(i)?, *data.get(indexes + i).filter(|&&t| (t as usize) < types)?)))
                .collect::<Option<Vec<_>>>()?;
            let types = (0..types)
                .map(|i| {
                    let r = data.get(table + i * 6..table + i * 6 + 6)?;
                    let abbr = data.get(names + r[5] as usize..names + chars)?;
                    let abbr = abbr.split(|&c| c == 0).next()?;
                    Some(LocalType {
                        offset: i32::from_be_bytes(r[..4].try_into().ok()?),
                        dst: r[4] != 0,
                        abbr: String::from_utf8_lossy(abbr).into_owned(),
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            if types.is_empty() {
                return None;
            }
            let footer = data.get(end..).and_then(|f| f.split(|&c| c == b'\n').nth(1));
            let rule = footer.and_then(|f| Rule::parse(std::str::from_utf8(f).ok()?));
            return Some(Zone { name: name.into(), transitions, types, rule });
        }
    }

    /// Local time type in effect at a Unix time in seconds.
    pub fn at(&self, t: i64) -> &LocalType {
        let i = self.transitions.partition_point(|&(at, _)| at <= t);
        if i == self.transitions.len()
            && let Some(r) = &self.rule
        {
            return r.at(t);
        }
        match i.checked_sub(1) {
            Some(i) => &self.types[self.transitions[i].1 as usize],
            None => self.types.iter().find(|t| !t.dst).unwrap_or(&self.types[0]),
        }
    }

    /// The first change of the offset after `t`, or the last before it.
    pub fn change(&self, t: i64, after: bool) -> Option<i64> {
        let differs = |at: &i64| self.at(*at - 1).offset != self.at(*at).offset;
        let last = self.transitions.last().map_or(i64::MIN, |t| t.0);
        let by_rule = |year: i64| self.rule.iter().flat_map(move |r| r.changes(year)).filter(|&at| at > last);
        let year_of = |t: i64| civil_from_days(t.div_euclid(86400)).0;
        let year = year_of(t);
        if after {
            let mut listed = self.transitions.iter().map(|x| x.0).filter(|&at| at > t);
            let from = if last > t { year_of(last) } else { year - 1 };
            let mut later = (from..=from + 3).flat_map(by_rule).filter(|&at| at > t);
            listed.find(differs).or_else(|| later.find(differs))
        } else {
            let mut listed = self.transitions.iter().rev().map(|x| x.0).filter(|&at| at < t);
            let mut years = (year - 2..=year + 1).flat_map(by_rule).filter(|&at| at < t);
            years.rfind(differs).or_else(|| listed.find(differs))
        }
    }

    /// Offset for a UTC time, both in milliseconds.
    pub fn offset_at(&self, t: f64) -> f64 {
        self.at((t / 1000.0).floor() as i64).offset as f64 * 1000.0
    }

    /// UTC(t): local to universal time. Skipped and repeated times use the offset from before
    /// the change.
    pub fn to_utc(&self, local: f64) -> f64 {
        const DAY: f64 = 86_400_000.0;
        let before = self.offset_at(local - DAY);
        let after = self.offset_at(local + DAY);
        if before == after || self.offset_at(local - before) == before || self.offset_at(local - after) != after {
            return local - before;
        }
        local - after
    }

    /// English name, or None for zones without a well-known one.
    pub fn long_name(&self, ty: &LocalType) -> Option<String> {
        let asia = self.name.starts_with("Asia/");
        let base = match ty.abbr.as_str() {
            "UTC" => return Some("Coordinated Universal Time".into()),
            "GMT" => return Some("Greenwich Mean Time".into()),
            "BST" if self.name.starts_with("Europe/") || self.name == "GB" => return Some("British Summer Time".into()),
            "IST" if self.name == "Europe/Dublin" => return Some("Irish Standard Time".into()),
            "IST" | "IDT" if matches!(self.name.as_str(), "Asia/Jerusalem" | "Asia/Tel_Aviv" | "Israel") => "Israel",
            "IST" => "India",
            "CST" | "CDT" if asia => "China",
            "PST" if asia => "Philippine",
            "EST" | "EDT" => "Eastern",
            "CST" | "CDT" => "Central",
            "MST" | "MDT" => "Mountain",
            "PST" | "PDT" => "Pacific",
            "AKST" | "AKDT" => "Alaska",
            "HST" | "HDT" => "Hawaii-Aleutian",
            "AST" | "ADT" => "Atlantic",
            "NST" | "NDT" => "Newfoundland",
            "WET" | "WEST" => "Western European",
            "CET" | "CEST" => "Central European",
            "EET" | "EEST" => "Eastern European",
            "MSK" => "Moscow",
            "JST" => "Japan",
            "KST" => "Korean",
            "HKT" => "Hong Kong",
            "PKT" => "Pakistan",
            "SAST" => "South Africa",
            "AEST" | "AEDT" => "Australian Eastern",
            "ACST" | "ACDT" => "Australian Central",
            "AWST" => "Australian Western",
            "NZST" | "NZDT" => "New Zealand",
            _ => return None,
        };
        let kind = match ty.dst {
            true if base.ends_with("European") => "Summer",
            true => "Daylight",
            false => "Standard",
        };
        Some(format!("{base} {kind} Time"))
    }
}

/// `GMT+5:30`, or `GMT+05:30` when `long`.
pub(super) fn gmt_name(offset: i32, long: bool) -> String {
    let m = offset.abs() / 60;
    let sign = if offset < 0 { '-' } else { '+' };
    match (m / 60, m % 60) {
        (0, 0) => "GMT".into(),
        (h, m) if long => format!("GMT{sign}{h:02}:{m:02}"),
        (h, 0) => format!("GMT{sign}{h}"),
        (h, m) => format!("GMT{sign}{h}:{m:02}"),
    }
}

/// Names of all zones that are not another name of one.
pub(super) fn primary_names() -> Vec<String> {
    let mut list: Vec<String> = names().values().filter(|(name, primary)| name == primary).map(|n| n.0.clone()).collect();
    list.sort_unstable();
    list
}
/// Names of the zones of a country, by its two letters.
pub(super) fn of_country(country: &str) -> Vec<String> {
    let file = std::fs::read_to_string(format!("{ZONE_DIR}zone.tab")).unwrap_or_default();
    let mut list: Vec<String> =
        file.lines().filter_map(|l| l.strip_prefix(country)?.strip_prefix('\t')?.split('\t').nth(1)).map(String::from).collect();
    list.sort_unstable();
    list
}

/// Names of the system's zones by their lower case, each with the zone it is another name of.
fn names() -> Rc<HashMap<String, (String, String)>> {
    thread_local! {
        static NAMES: OnceCell<Rc<HashMap<String, (String, String)>>> = const { OnceCell::new() };
    }
    let read = || {
        let file = |name: &str| std::fs::read_to_string(format!("{ZONE_DIR}{name}")).unwrap_or_default();
        let mut all = HashMap::new();
        for line in file("tzdata.zi").lines() {
            let mut words = line.split(' ');
            let (name, primary) = match (words.next(), words.next(), words.next()) {
                (Some("Z"), Some(z), _) => (z, z),
                (Some("L"), Some(z), Some(link)) => (link, z),
                _ => continue,
            };
            let primary = if matches!(primary, "Etc/UTC" | "Etc/GMT") { "UTC" } else { primary };
            all.insert(name.to_ascii_lowercase(), (name.to_string(), primary.to_string()));
        }
        // Every country has zones of its own, even where tzdata links them to a neighbour's.
        for name in file("zone.tab").lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split('\t').nth(2)) {
            all.insert(name.to_ascii_lowercase(), (name.to_string(), name.to_string()));
        }
        all.entry("utc".into()).or_insert_with(|| ("UTC".into(), "UTC".into()));
        Rc::new(all)
    };
    NAMES.with(|n| n.get_or_init(read).clone())
}
/// A zone's name in its usual capitalization.
pub(super) fn proper_name(name: &str) -> Option<String> {
    Some(names().get(&name.to_ascii_lowercase())?.0.clone())
}
/// The current name of a zone.
pub(super) fn primary_name(name: &str) -> Option<String> {
    Some(names().get(&name.to_ascii_lowercase())?.1.clone())
}

impl Rule {
    /// When summer time starts and ends in a year, in order.
    fn changes(&self, year: i64) -> Vec<i64> {
        let Some((dst, start, end)) = &self.dst else { return Vec::new() };
        let mut v = vec![start.seconds(year) - self.std.offset as i64, end.seconds(year) - dst.offset as i64];
        v.sort_unstable();
        v
    }

    fn at(&self, t: i64) -> &LocalType {
        let Some((dst, start, end)) = &self.dst else { return &self.std };
        let year = civil_from_days((t + self.std.offset as i64).div_euclid(86400)).0;
        let start = start.seconds(year) - self.std.offset as i64;
        let end = end.seconds(year) - dst.offset as i64;
        let summer = if start < end { start <= t && t < end } else { !(end <= t && t < start) };
        if summer { dst } else { &self.std }
    }

    /// Parses `EST5EDT,M3.2.0,M11.1.0`.
    fn parse(s: &str) -> Option<Rule> {
        let mut p = Cursor(s);
        let abbr = p.name()?;
        let std = LocalType { offset: -p.hms()? as i32, dst: false, abbr };
        if p.0.is_empty() {
            return Some(Rule { std, dst: None });
        }
        let abbr = p.name()?;
        let offset = if p.0.is_empty() || p.0.starts_with(',') { std.offset + 3600 } else { -p.hms()? as i32 };
        let dst = LocalType { offset, dst: true, abbr };
        let (start, end) = if p.0.is_empty() {
            // The usual default: United States rules.
            (When { day: Day::Weekday(3, 2, 0), time: 7200 }, When { day: Day::Weekday(11, 1, 0), time: 7200 })
        } else {
            (p.when()?, p.when()?)
        };
        p.0.is_empty().then_some(Rule { std, dst: Some((dst, start, end)) })
    }
}

impl When {
    /// Local seconds since the epoch in a given year.
    fn seconds(&self, year: i64) -> i64 {
        let first = days_from_civil(year, 1, 1);
        let day = match self.day {
            Day::Julian(n) => {
                let leap = days_from_civil(year, 3, 1) - first == 60;
                first + n - 1 + (leap && n > 59) as i64
            }
            Day::Ordinal(n) => first + n,
            Day::Weekday(m, week, weekday) => {
                let first = days_from_civil(year, m, 1);
                let next = if m == 12 { days_from_civil(year + 1, 1, 1) } else { days_from_civil(year, m + 1, 1) };
                let mut d = first + (weekday - (first + 4)).rem_euclid(7) + (week - 1) * 7;
                while d >= next {
                    d -= 7;
                }
                d
            }
        };
        day * 86400 + self.time
    }
}

struct Cursor<'a>(&'a str);

impl Cursor<'_> {
    fn eat(&mut self, c: char) -> bool {
        match self.0.strip_prefix(c) {
            Some(r) => {
                self.0 = r;
                true
            }
            None => false,
        }
    }
    fn name(&mut self) -> Option<String> {
        let quoted = self.eat('<');
        let end = |c: char| if quoted { c == '>' } else { !c.is_ascii_alphabetic() };
        let n = self.0.find(end).unwrap_or(self.0.len());
        let (name, rest) = self.0.split_at(n);
        self.0 = rest;
        if quoted && !self.eat('>') {
            return None;
        }
        (name.len() >= 3).then(|| name.into())
    }
    fn number(&mut self) -> Option<i64> {
        let n = self.0.find(|c: char| !c.is_ascii_digit()).unwrap_or(self.0.len());
        let (d, rest) = self.0.split_at(n);
        self.0 = rest;
        d.parse().ok().filter(|&n| n < 1000)
    }
    /// `[+-]h[:mm[:ss]]` in seconds.
    fn hms(&mut self) -> Option<i64> {
        let negative = self.eat('-');
        if !negative {
            self.eat('+');
        }
        let mut t = self.number()? * 3600;
        for unit in [60, 1] {
            if !self.eat(':') {
                break;
            }
            t += self.number()? * unit;
        }
        Some(if negative { -t } else { t })
    }
    fn when(&mut self) -> Option<When> {
        if !self.eat(',') {
            return None;
        }
        let day = if self.eat('M') {
            let m = self.number().filter(|m| (1..=12).contains(m))?;
            let w = self.eat('.').then(|| self.number())??;
            let d = self.eat('.').then(|| self.number())??;
            Day::Weekday(m, w, d)
        } else if self.eat('J') {
            Day::Julian(self.number()?)
        } else {
            Day::Ordinal(self.number()?)
        };
        let time = if self.eat('/') { self.hms()? } else { 7200 };
        Some(When { day, time })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_rules() {
        let r = Rule::parse("EST5EDT,M3.2.0,M11.1.0").unwrap();
        // 2024-03-10 07:00 UTC and 2024-11-03 06:00 UTC.
        assert_eq!(r.at(1710054000 - 1).abbr, "EST");
        assert_eq!(r.at(1710054000).abbr, "EDT");
        assert_eq!(r.at(1730613600 - 1).abbr, "EDT");
        assert_eq!(r.at(1730613600).abbr, "EST");
        // Southern hemisphere: summer spans the new year.
        let r = Rule::parse("AEST-10AEDT,M10.1.0,M4.1.0/3").unwrap();
        assert_eq!(r.at(1704067200).offset, 39600);
        assert_eq!(r.at(1719792000).offset, 36000);
        assert_eq!(Rule::parse("<+0530>-5:30").unwrap().std.offset, 19800);
        assert!(Rule::parse("nonsense/zone").is_none());
    }
}
