//! `Intl.DateTimeFormat`, with the Gregorian calendar and those that only count years differently.

use super::data::Data;
use super::locale::{self, Tag, Wish, hour_cycles};
use super::number::to_numbers;
use super::skeleton::{self, DAY, DAY_PERIOD, ERA, FRACTION, Field, HOUR, MINUTE, MONTH, Pattern, Patterns, Piece, SECOND, WEEKDAY, YEAR, ZONE};
use super::*;
use crate::builtins::date::{fields, now};
use crate::builtins::temporal;
use crate::builtins::tz::{self, Zone};

pub(super) const CALENDARS: [&str; 5] = ["buddhist", "gregory", "iso8601", "japanese", "roc"];

/// What a time to format came from, which decides on the fields that can be shown.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(in crate::builtins) enum Moment {
    /// A `Date` or number.
    Date,
    Instant,
    Zoned,
    // The others have no time zone.
    PlainDate,
    PlainYearMonth,
    PlainMonthDay,
    PlainTime,
    PlainDateTime,
}
impl Moment {
    /// The kinds of fields that count as given, then those to show if none are.
    fn fields(self) -> (&'static [usize], &'static [usize]) {
        const ALL: &[usize] = &[WEEKDAY, YEAR, MONTH, DAY, DAY_PERIOD, HOUR, MINUTE, SECOND, FRACTION];
        const USUAL: &[usize] = &[YEAR, MONTH, DAY, HOUR, MINUTE, SECOND];
        match self {
            Moment::Date => (ALL, &[YEAR, MONTH, DAY]),
            Moment::Instant | Moment::Zoned | Moment::PlainDateTime => (ALL, USUAL),
            Moment::PlainDate => (&[WEEKDAY, YEAR, MONTH, DAY], &[YEAR, MONTH, DAY]),
            Moment::PlainYearMonth => (&[YEAR, MONTH], &[YEAR, MONTH]),
            Moment::PlainMonthDay => (&[MONTH, DAY], &[MONTH, DAY]),
            Moment::PlainTime => (&[DAY_PERIOD, HOUR, MINUTE, SECOND, FRACTION], &[HOUR, MINUTE, SECOND]),
        }
    }
    fn is_plain(self) -> bool {
        !matches!(self, Moment::Date | Moment::Instant | Moment::Zoned)
    }
}

/// The options for fields, in the order they are read, with the pattern letter and the repetitions of it
/// that the values stand for.
type FieldOption = (&'static str, usize, char, &'static [(&'static str, usize)]);
const TEXT: &[(&str, usize)] = &[("narrow", 5), ("short", 3), ("long", 4)];
const NUMBER: &[(&str, usize)] = &[("2-digit", 2), ("numeric", 1)];
const FIELDS: [FieldOption; 9] = [
    ("weekday", WEEKDAY, 'E', TEXT),
    ("era", ERA, 'G', TEXT),
    ("year", YEAR, 'y', NUMBER),
    ("month", MONTH, 'M', &[("2-digit", 2), ("numeric", 1), ("narrow", 5), ("short", 3), ("long", 4)]),
    ("day", DAY, 'd', NUMBER),
    ("dayPeriod", DAY_PERIOD, 'B', TEXT),
    ("hour", HOUR, 'h', NUMBER),
    ("minute", MINUTE, 'm', NUMBER),
    ("second", SECOND, 's', NUMBER),
];
const ZONE_NAMES: [(&str, char, usize); 6] = [
    ("short", 'z', 1),
    ("long", 'z', 4),
    ("shortOffset", 'O', 1),
    ("longOffset", 'O', 4),
    ("shortGeneric", 'v', 1),
    ("longGeneric", 'v', 4),
];
const STYLES: [&str; 4] = ["full", "long", "medium", "short"];
const HALF_YEAR: i64 = 182 * 86400;

struct DateFormat {
    locale: String,
    tag: Tag,
    data: Rc<Data>,
    calendar: String,
    numbers: String,
    zone: Rc<Zone>,
    /// The fields that were asked for.
    wanted: Vec<Field>,
    date_style: Option<&'static str>,
    time_style: Option<&'static str>,
    /// "h11", "h12", "h23" or "h24".
    cycle: &'static str,
    /// For Dates.
    pattern: Pattern,
    bound: Bound,
}
impl Host for DateFormat {
    fn trace(&self, t: &mut heap::Tracer) {
        self.bound.trace(t);
    }
}

/// A time and what it came from.
#[derive(Clone, Copy)]
struct Time {
    ms: f64,
    kind: Moment,
}

/// The parts of a time that patterns can show.
struct Shown {
    f: crate::builtins::date::Fields,
    offset: i32,
    seconds: i64,
}

impl DateFormat {
    /// `required` and `defaults` say whether date and time fields count as given, and which to add when
    /// none are.
    fn new(
        ctx: &mut Context,
        locales: &Value,
        opts: &Value,
        moment: Moment,
        (date, time): (bool, bool),
        own_zone: Option<&str>,
    ) -> JsResult<DateFormat> {
        let list = locale::locale_list(ctx, locales)?;
        let o = options(ctx, opts)?;
        locale::matcher(ctx, &o)?;
        let calendar = string_option(ctx, &o, "calendar", &[])?;
        if let Some(c) = calendar.as_ref().filter(|c| !locale::is_type(c)) {
            return Err(out_of_range(ctx, "calendar", c));
        }
        let numbers = numbers_wish(ctx, &o)?;
        let hour12 = bool_option(ctx, &o, "hour12")?;
        let cycles = ["h11", "h12", "h23", "h24"];
        let cycle = pick(ctx, &o, "hourCycle", &cycles)?.filter(|_| hour12.is_none());
        let is_cycle = |s: &str| matches!(s, "h11" | "h12" | "h23" | "h24");
        let wishes = vec![
            Wish { key: "ca", option: calendar, valid: |c| CALENDARS.contains(&c) },
            numbers,
            Wish { key: "hc", option: cycle.map(String::from), valid: if hour12.is_some() { |_| false } else { is_cycle } },
        ];
        let r = locale::resolve(&list, wishes);
        let [calendar, numbers, cycle] = r.values.try_into().unwrap_or_default();
        let given = option(ctx, &o, "timeZone")?;
        let zone = match (own_zone, given) {
            (Some(_), v) if !v.is_undefined() => {
                return Err(ctx.type_error("The option timeZone does not go with a time that has its own"));
            }
            (Some(z), _) => Zone::named(z).unwrap_or_else(Zone::local),
            (None, Value::Undefined) => Zone::local(),
            (None, v) => {
                let name = ctx.to_string(&v)?.to_string();
                match Zone::named(&name) {
                    Some(z) => z,
                    None => return Err(ctx.range_error(&format!("Invalid time zone specified: {name}"))),
                }
            }
        };

        let mut wanted = Vec::new();
        for (name, _, letter, values) in FIELDS {
            let names: Vec<_> = values.iter().map(|v| v.0).collect();
            if let Some(v) = pick(ctx, &o, name, &names)? {
                let len = values.iter().find(|x| x.0 == v).map_or(1, |x| x.1);
                wanted.push(Field { letter, len });
            }
        }
        if let Some(n) = number_option(ctx, &o, "fractionalSecondDigits", 1, 3)? {
            wanted.push(Field { letter: 'S', len: n as usize });
        }
        if let Some(v) = pick(ctx, &o, "timeZoneName", &ZONE_NAMES.map(|z| z.0))? {
            wanted.extend(ZONE_NAMES.iter().filter(|z| z.0 == v).map(|z| Field { letter: z.1, len: z.2 }));
        }
        string_option(ctx, &o, "formatMatcher", &["basic", "best fit"])?;
        let date_style = pick(ctx, &o, "dateStyle", &STYLES)?;
        let time_style = pick(ctx, &o, "timeStyle", &STYLES)?;

        let all = hour_cycles(&r.tag);
        let half = |c: &&&str| matches!(**c, "h11" | "h12");
        let cycle = match (hour12, cycle) {
            (Some(true), _) => all.iter().find(half).unwrap_or(&"h12"),
            (Some(false), _) => all.iter().find(|c| !half(c)).unwrap_or(&"h23"),
            (None, Some(c)) => cycles.iter().find(|x| **x == c).unwrap_or(&"h23"),
            (None, None) => all.first().unwrap_or(&"h23"),
        };
        let usual = if r.tag.language == "th" { "buddhist" } else { "gregory" };
        let mut f = DateFormat {
            locale: r.locale,
            numbers: numbers.unwrap_or_else(|| r.tag.digits(&r.data)),
            calendar: calendar.unwrap_or_else(|| usual.into()),
            tag: r.tag,
            data: r.data,
            zone,
            wanted,
            date_style,
            time_style,
            cycle,
            pattern: Vec::new(),
            bound: Bound::default(),
        };
        if date_style.is_some() || time_style.is_some() {
            if !f.wanted.is_empty() {
                return Err(ctx.type_error("Can't set fields when dateStyle or timeStyle is used"));
            }
            if date_style.is_some() && !date || time_style.is_some() && !time {
                return Err(ctx.type_error("Invalid option : dateStyle or timeStyle"));
            }
        }
        f.pattern = match moment {
            Moment::Date if date_style.is_none() && time_style.is_none() => {
                // Such as `toLocaleDateString`: only dates count as given, and are added.
                let (dates, times) = (Moment::PlainDate.fields(), Moment::PlainTime.fields());
                let kinds = |d: &[usize], t: &[usize]| [if date { d } else { &[] }, if time { t } else { &[] }].concat();
                let required = kinds(dates.0, times.0);
                let defaults = kinds(dates.1, times.1);
                f.choose(f.wanted.clone(), &required, &defaults)
            }
            m => match f.pattern_for(m) {
                Some(p) => p,
                None => return Err(ctx.type_error("The options have no fields for this kind of time")),
            },
        };
        Ok(f)
    }

    /// The best pattern for `fields`, with defaults if it has none of the required ones.
    fn choose(&self, mut fields: Vec<Field>, required: &[usize], defaults: &[usize]) -> Pattern {
        let kind = |f: &Field| f.kind().unwrap_or(ERA);
        if !fields.iter().any(|f| required.contains(&kind(f))) {
            for (_, k, letter, _) in FIELDS {
                if defaults.contains(&k) {
                    fields.push(Field { letter, len: 1 });
                }
            }
            fields.sort_by_key(kind);
        }
        self.best(fields)
    }
    fn best(&self, mut fields: Vec<Field>) -> Pattern {
        let letter = if matches!(self.cycle, "h11" | "h12") { 'h' } else { 'H' };
        fields.iter_mut().filter(|f| f.kind() == Some(HOUR)).for_each(|f| f.letter = letter);
        if letter == 'H' {
            fields.retain(|f| f.letter != 'B' || !self.wanted.iter().any(|w| w.kind() == Some(HOUR)));
        }
        fields.sort_by_key(|f| f.kind());
        if self.lacks_era(&fields) {
            fields.insert(0, Field { letter: 'G', len: 1 });
        }
        self.with_cycle(self.patterns().best(&fields))
    }
    /// Years of other calendars are not understood without the era.
    fn lacks_era(&self, fields: &[Field]) -> bool {
        let needed = match self.calendar.as_str() {
            "buddhist" => self.tag.language != "th",
            c => matches!(c, "japanese" | "roc"),
        };
        let has = |kind: usize| fields.iter().any(|f| f.kind() == Some(kind));
        needed && has(YEAR) && !has(ERA)
    }
    fn patterns(&self) -> Patterns<'_> {
        Patterns::new(&self.data, &self.numbers)
    }
    fn with_cycle(&self, mut p: Pattern) -> Pattern {
        let letter = match self.cycle {
            "h11" => 'K',
            "h12" => 'h',
            "h24" => 'k',
            _ => 'H',
        };
        for piece in &mut p {
            if let Piece::Field(f) = piece
                && f.kind() == Some(HOUR)
            {
                f.letter = letter;
            }
        }
        p
    }

    fn styled(&self, date: Option<&str>, time: Option<&str>) -> Pattern {
        let index = |s: &str| STYLES.iter().position(|x| *x == s).unwrap_or(0);
        let pattern = |i: usize| skeleton::parse(self.data.item("formats", i));
        let date = date.map(|s| {
            let p = pattern(4 + index(s));
            let mut fields = skeleton::fields(&p);
            if !self.lacks_era(&fields) {
                return (index(s), p);
            }
            // Months can be numbers in long formats too, as in Japanese.
            let names = |f: &&mut Field| f.kind() == Some(MONTH) && index(s) < 2;
            fields.iter_mut().filter(names).for_each(|f| f.len = 4);
            (index(s), self.best(fields))
        });
        let time = time.map(|s| {
            let p = pattern(index(s));
            let half = skeleton::fields(&p).iter().any(|f| matches!(f.letter, 'h' | 'K'));
            // The locale's pattern may be for the other kind of clock.
            if half == matches!(self.cycle, "h11" | "h12") { self.with_cycle(p) } else { self.best(skeleton::fields(&p)) }
        });
        match (date, time) {
            (Some((i, d)), Some(t)) => skeleton::join(self.data.item("formats", 12 + i), t, d),
            (d, t) => d.map(|d| d.1).or(t).unwrap_or_default(),
        }
    }

    /// The pattern for a kind of time, or None if the options have nothing to show of it.
    fn pattern_for(&self, m: Moment) -> Option<Pattern> {
        let (required, defaults) = m.fields();
        let kind = |f: &Field| f.kind().unwrap_or(ERA);
        if self.date_style.is_some() || self.time_style.is_some() {
            return match m {
                Moment::PlainDate => self.date_style.map(|s| self.styled(Some(s), None)),
                Moment::PlainTime => {
                    let p = self.styled(None, Some(self.time_style?));
                    let fields = skeleton::fields(&p);
                    let has_zone = fields.iter().any(|f| kind(f) == ZONE);
                    Some(if has_zone { self.best(fields.into_iter().filter(|f| kind(f) != ZONE).collect()) } else { p })
                }
                Moment::PlainYearMonth | Moment::PlainMonthDay => {
                    let mut fields = skeleton::fields(&self.styled(Some(self.date_style?), None));
                    fields.retain(|f| required.contains(&kind(f)));
                    Some(self.best(fields))
                }
                Moment::PlainDateTime => {
                    // Time zones are left out by a shorter style.
                    let time = self.time_style.map(|s| if s == "full" || s == "long" { "medium" } else { s });
                    Some(self.styled(self.date_style, time))
                }
                _ => Some(self.styled(self.date_style, self.time_style)),
            };
        }
        let given = |f: &&Field| Moment::Date.fields().0.contains(&kind(f));
        let has_required = self.wanted.iter().any(|f| required.contains(&kind(f)));
        if !m.is_plain() {
            let mut fields = self.wanted.clone();
            if m == Moment::Zoned && !has_required && !fields.iter().any(|f| kind(f) == ZONE) {
                fields.push(Field { letter: 'z', len: 1 });
            }
            return Some(self.choose(fields, required, defaults));
        }
        if !has_required && self.wanted.iter().any(|f| given(&f)) {
            return None;
        }
        let mut fields = self.wanted.clone();
        let era = matches!(m, Moment::PlainDate | Moment::PlainYearMonth | Moment::PlainDateTime);
        fields.retain(|f| required.contains(&kind(f)) || era && kind(f) == ERA);
        Some(self.choose(fields, required, defaults))
    }

    fn shown(&self, t: Time) -> Shown {
        let seconds = (t.ms / 1000.0).floor() as i64;
        let offset = if t.kind.is_plain() { 0 } else { self.zone.at(seconds).offset };
        Shown { f: fields(t.ms + offset as f64 * 1000.0), offset, seconds }
    }

    fn field(&self, f: Field, s: &Shown) -> (&'static str, String) {
        let d = &s.f;
        let number = |n: i64| {
            let n = if f.len == 2 { n % 100 } else { n };
            to_numbers(&format!("{n:0>width$}", width = f.len), &self.numbers)
        };
        let width = match f.len {
            4 => 'w',
            5 => 'n',
            _ => 'a',
        };
        let name = |key: &str, i: usize| self.data.item(&format!("{key}.{width}"), i).to_string();
        match f.letter {
            'G' => ("era", self.era(d).1.map_or_else(|| name("era", (d.year > 0) as usize), |(calendar, i)| name(&format!("era.{calendar}"), i))),
            'y' | 'u' | 'r' | 'U' => ("year", number(self.era(d).0)),
            'M' | 'L' if f.len < 3 => ("month", number(d.month)),
            'M' => ("month", name("mon.f", d.month as usize - 1)),
            'L' => ("month", name("mon.s", d.month as usize - 1)),
            'E' => ("weekday", name("day.f", d.weekday as usize)),
            'c' | 'e' => ("weekday", name("day.s", d.weekday as usize)),
            'd' => ("day", number(d.day)),
            'h' => ("hour", number((d.hour + 11) % 12 + 1)),
            'K' => ("hour", number(d.hour % 12)),
            'k' => ("hour", number((d.hour + 23) % 24 + 1)),
            'H' => ("hour", number(d.hour)),
            'm' => ("minute", number(d.minute)),
            's' => ("second", number(d.second)),
            'S' => ("fractionalSecond", to_numbers(&format!("{:03}", d.ms)[..f.len.min(3)], &self.numbers)),
            'a' => ("dayPeriod", name("ampm", (d.hour >= 12) as usize)),
            'B' => ("dayPeriod", self.day_period(d, width)),
            _ => ("timeZoneName", self.zone_name(f, s)),
        }
    }
    /// The year as its era counts, and where the name of an era is that is not Gregorian.
    fn era(&self, d: &crate::builtins::date::Fields) -> (i64, Option<(&'static str, usize)>) {
        // The first day of Meiji, Taisho, Showa, Heisei and Reiwa.
        const JAPANESE: [(i64, i64, i64); 5] = [(1868, 9, 8), (1912, 7, 30), (1926, 12, 25), (1989, 1, 8), (2019, 5, 1)];
        match self.calendar.as_str() {
            "buddhist" => return (d.year + 543, Some(("buddhist", 0))),
            "roc" if d.year > 1911 => return (d.year - 1911, Some(("roc", 1))),
            "roc" => return (1912 - d.year, Some(("roc", 0))),
            "japanese" => {
                if let Some(i) = JAPANESE.iter().rposition(|&start| start <= (d.year, d.month, d.day)) {
                    return (d.year - JAPANESE[i].0 + 1, Some(("japanese", i)));
                }
            }
            "iso8601" => return (d.year, None),
            _ => {}
        }
        (if d.year > 0 { d.year } else { 1 - d.year }, None)
    }
    /// Such as "in the morning".
    fn day_period(&self, d: &crate::builtins::date::Fields, width: char) -> String {
        let common = Data::common();
        let rules = common.text(&format!("dayperiod.{}", Data::language(&self.tag.language)));
        let exact = d.minute == 0 && d.second == 0;
        let number = |s: &str| s.parse::<i64>().unwrap_or(-1);
        let applies = |rule: &str| match rule.split_once('-') {
            Some((from, to)) if number(from) > number(to) => d.hour >= number(from) || d.hour < number(to),
            Some((from, to)) => (number(from)..number(to)).contains(&d.hour),
            None => exact && d.hour == number(rule),
        };
        let mut names: Vec<&str> = rules.split('|').filter_map(|r| r.split_once('=')).filter(|r| applies(r.1)).map(|r| r.0).collect();
        // Those for one moment go first.
        names.sort_by_key(|n| !matches!(*n, "noon" | "midnight"));
        let key = format!("dp.{width}");
        let name = names.iter().filter(|n| **n != "midnight").find_map(|n| self.data.field(&key, n));
        name.unwrap_or_else(|| self.data.item(&format!("ampm.{width}"), (d.hour >= 12) as usize)).into()
    }

    fn zone_name(&self, f: Field, s: &Shown) -> String {
        let long = f.len >= 4;
        let dst = self.zone.at(s.seconds).dst;
        let common = Data::common();
        let name = match f.letter {
            'O' => None,
            _ if self.zone.name == "UTC" => Some(self.data.item("utc", !long as usize)).filter(|n| !n.is_empty()),
            letter => {
                let i = if letter == 'v' { 0 } else { 1 + dst as usize };
                let own = self.data.item(&format!("zone.{}", self.zone.name), if long { i } else { 3 + i });
                let find = || {
                    let primary = tz::primary_name(&self.zone.name)?;
                    let zones = common.all_keys("zones.");
                    let same = |z: &str| z == self.zone.name || tz::primary_name(z).is_some_and(|p| p == primary);
                    let m = zones.into_iter().find(|m| common.text(&format!("zones.{m}")).split('|').any(same))?;
                    let key = format!("z.{m}");
                    let kind = |i: usize| Some(self.data.item(&key, if long { i } else { 3 + i })).filter(|n| !n.is_empty());
                    // Without a name for both, that of the standard time will do if there is no other.
                    let always = |t: &i64| !self.zone.at(s.seconds + t).dst;
                    kind(i).or_else(|| kind(1).filter(|_| i == 0 && [0, HALF_YEAR, -HALF_YEAR].iter().all(always)))
                };
                Some(own).filter(|n| !n.is_empty()).or_else(find)
            }
        };
        if let Some(n) = name {
            return n.into();
        }
        let minutes = s.offset.abs() / 60;
        if s.offset == 0 {
            return self.data.item("gmt", 1).into();
        }
        let hours = self.data.item("gmt", 2);
        let (plus, minus) = hours.split_once(';').unwrap_or(("+HH:mm", "-HH:mm"));
        let pattern = if s.offset < 0 { minus } else { plus };
        let (h, m) = (minutes / 60, minutes % 60);
        let text = if long {
            pattern.replace("HH", &format!("{h:02}")).replace('H', &h.to_string()).replace("mm", &format!("{m:02}"))
        } else {
            let sign = pattern.split('H').next().unwrap_or("+");
            if m == 0 { format!("{sign}{h}") } else { format!("{sign}{h}:{m:02}") }
        };
        self.data.item("gmt", 0).replace("{0}", &to_numbers(&text, &self.numbers))
    }

    fn apply(&self, p: &Pattern, t: Time) -> Parts {
        let s = self.shown(t);
        let part = |p: &Piece| match p {
            Piece::Field(f) => self.field(*f, &s),
            Piece::Text(s) => ("literal", s.clone()),
        };
        p.iter().map(part).collect()
    }

    fn parts(&self, ctx: &mut Context, t: Time) -> JsResult<Parts> {
        let p = self.pattern_of(ctx, t.kind)?;
        Ok(self.apply(&p, t))
    }
    fn pattern_of(&self, ctx: &mut Context, kind: Moment) -> JsResult<Pattern> {
        if kind == Moment::Date {
            return Ok(self.pattern.clone());
        }
        self.pattern_for(kind).ok_or_else(|| ctx.type_error("The format has no fields for this kind of time"))
    }

    fn range(&self, ctx: &mut Context, args: &[Value]) -> JsResult<RangeParts> {
        if args.at(0).is_undefined() || args.at(1).is_undefined() {
            return Err(ctx.type_error("startDate or endDate cannot be undefined"));
        }
        let given = [plain_value(ctx, args.at(0))?, plain_value(ctx, args.at(1))?];
        let kinds = [0, 1].map(|i| temporal::moment(&given[i]).map(|m| m.1));
        if kinds[0] != kinds[1] {
            return Err(ctx.type_error("Both ends of the range must be of the same kind"));
        }
        let [x, y] = [self.time(ctx, &given[0])?, self.time(ctx, &given[1])?];
        let p = self.pattern_of(ctx, x.kind)?;
        let all = |parts: Parts, source| parts.into_iter().map(move |(t, v)| (t, v, source));
        let (a, b) = (self.shown(x), self.shown(y));
        let fields = skeleton::fields(&p);
        let values = |s: &Shown| {
            let d = &s.f;
            [self.era(d).1.map_or(d.year > 0, |e| e.1 > 0) as i64, d.year, d.month, 0, d.day, (d.hour >= 12) as i64, d.hour, d.minute, d.second, d.ms, 0]
        };
        let (va, vb) = (values(&a), values(&b));
        let Some(differs) = (0..va.len()).find(|&i| va[i] != vb[i]) else { return Ok(all(self.apply(&p, x), "shared").collect()) };
        // The smallest field that is shown decides whether the difference can be seen.
        let smallest = fields.iter().filter_map(|f| f.kind()).filter(|k| !matches!(*k, WEEKDAY | ZONE)).max().unwrap_or(ZONE);
        let smallest = if fields.iter().any(|f| f.kind() == Some(WEEKDAY)) { smallest.max(DAY) } else { smallest };
        if differs > smallest || differs == DAY_PERIOD && smallest < HOUR {
            return Ok(all(self.apply(&p, x), "shared").collect());
        }
        let (date, time): (Vec<Field>, Vec<Field>) = fields.iter().partition(|f| f.kind() < Some(DAY_PERIOD));
        let mut interval = None;
        if differs < DAY_PERIOD && time.is_empty() {
            interval = self.patterns().interval(&date, differs);
        } else if differs >= DAY_PERIOD {
            interval = self.patterns().interval(&time, differs).map(|t| self.with_cycle(t));
            if !date.is_empty() {
                let time = interval.unwrap_or_else(|| {
                    let one = self.best(time);
                    skeleton::join(self.data.text("range"), one.clone(), one)
                });
                interval = Some(skeleton::join(self.data.item("formats", 11), time, self.best(date)));
            }
        }
        let Some(p) = interval else {
            let mut out: RangeParts = all(self.apply(&p, x), "startRange").collect();
            let pattern = self.data.text("range").replace("{0}", "").replace("{1}", "");
            out.push(("literal", pattern, "shared"));
            out.extend(all(self.apply(&p, y), "endRange"));
            return Ok(out);
        };
        // Fields that the pattern has twice are of the start, then of the end.
        let kind = |p: &Piece| if let Piece::Field(f) = p { Some(f.kind().unwrap_or(DAY_PERIOD)) } else { None };
        let kinds: Vec<_> = p.iter().map(kind).collect();
        let twice: Vec<usize> = (0..p.len()).filter(|&i| kinds[i].is_some() && kinds.iter().filter(|k| **k == kinds[i]).count() > 1).collect();
        let second = twice.iter().copied().find(|&i| kinds[..i].contains(&kinds[i])).unwrap_or(p.len());
        let firsts = twice.iter().copied().filter(|&i| i < second);
        let (from, to) = (firsts.clone().min().unwrap_or(0), firsts.max().unwrap_or(0));
        let end = twice.iter().copied().max().unwrap_or(0);
        let (px, py) = (self.apply(&p, x), self.apply(&p, y));
        let part = |(i, (x, y)): (usize, (_, _))| match i {
            i if (from..=to).contains(&i) => with_source(x, "startRange"),
            i if (second..=end).contains(&i) => with_source(y, "endRange"),
            _ => with_source(x, "shared"),
        };
        Ok(px.into_iter().zip(py).enumerate().map(part).collect())
    }

    /// The time of an argument.
    fn time(&self, ctx: &mut Context, v: &Value) -> JsResult<Time> {
        if let Some((ms, kind)) = temporal::moment(v) {
            if kind == Moment::Zoned {
                return Err(ctx.type_error("Intl.DateTimeFormat does not format a ZonedDateTime; use its toLocaleString()"));
            }
            if matches!(kind, Moment::PlainYearMonth | Moment::PlainMonthDay) && self.calendar != "iso8601" {
                return Err(ctx.range_error("The calendar is not that of the format"));
            }
            return Ok(Time { ms, kind });
        }
        let ms = match v {
            Value::Undefined => now(),
            v => ctx.to_number(v)?,
        };
        if ms.abs() <= 8.64e15 { Ok(Time { ms: ms.trunc(), kind: Moment::Date }) } else { Err(ctx.range_error("Invalid time value")) }
    }

    fn resolved(&self, ctx: &Context) -> Value {
        let s = Value::str;
        let mut list = vec![
            ("locale", s(&self.locale)),
            ("calendar", s(&self.calendar)),
            ("numberingSystem", s(&self.numbers)),
            ("timeZone", s(&self.zone.name)),
        ];
        let shown = skeleton::fields(&self.pattern);
        if shown.iter().any(|f| f.kind() == Some(HOUR)) {
            list.push(("hourCycle", self.cycle.into()));
            list.push(("hour12", matches!(self.cycle, "h11" | "h12").into()));
        }
        if self.date_style.is_none() && self.time_style.is_none() {
            for (name, kind, _, values) in FIELDS {
                let Some(f) = shown.iter().find(|f| f.kind() == Some(kind)) else { continue };
                let len = if !f.is_numeric() && f.len < 3 { 3 } else { f.len };
                list.push((name, values.iter().find(|v| v.1 == len).map_or("numeric", |v| v.0).into()));
            }
            if let Some(f) = shown.iter().find(|f| f.letter == 'S') {
                list.push(("fractionalSecondDigits", (f.len as u32).into()));
            }
            if let Some(f) = shown.iter().find(|f| f.kind() == Some(ZONE)) {
                list.extend(ZONE_NAMES.iter().filter(|z| (z.1, z.2) == (f.letter, f.len)).map(|z| ("timeZoneName", z.0.into())));
            }
        }
        list.extend(self.date_style.map(|v| ("dateStyle", v.into())));
        list.extend(self.time_style.map(|v| ("timeStyle", v.into())));
        record(ctx, list)
    }
}

fn with_source((t, v): (&'static str, String), source: &'static str) -> (&'static str, String, &'static str) {
    (t, v, source)
}
/// ToDateTimeFormattable: numbers, but Temporal objects as they are.
fn plain_value(ctx: &mut Context, v: &Value) -> JsResult<Value> {
    if temporal::moment(v).is_some() { Ok(v.clone()) } else { ctx.to_number(v).map(Value::from) }
}

pub(super) fn init(ctx: &mut Context, intl: &Object) {
    let ctor: NativeCtor = |ctx, a, nt| {
        let mut f = DateFormat::new(ctx, a.at(0), a.at(1), Moment::Date, (true, true), None)?;
        if f.date_style.is_none() && f.time_style.is_none() {
            let (required, defaults) = Moment::Date.fields();
            f.pattern = f.choose(f.wanted.clone(), required, defaults);
        }
        instance(ctx, nt, I::IntlDateTimeFormatP, f)
    };
    let p = class(
        ctx,
        intl,
        "DateTimeFormat",
        I::IntlDateTimeFormatP,
        (0, ctor),
        &[
            ("formatToParts", 1, |ctx, t, a| {
                let f = this_host::<DateFormat>(ctx, t)?;
                let t = f.time(ctx, a.at(0))?;
                let p = f.parts(ctx, t)?;
                Ok(parts_array(ctx, &p))
            }),
            ("formatRange", 2, |ctx, t, a| {
                let f = this_host::<DateFormat>(ctx, t)?;
                let p = f.range(ctx, a)?;
                Ok(p.into_iter().map(|p| p.1).collect::<String>().into())
            }),
            ("formatRangeToParts", 2, |ctx, t, a| {
                let f = this_host::<DateFormat>(ctx, t)?;
                let p = f.range(ctx, a)?;
                Ok(range_array(ctx, p))
            }),
            ("resolvedOptions", 0, |ctx, t, _| Ok(this_host::<DateFormat>(ctx, t)?.resolved(ctx))),
        ],
    );
    ctx.getter(&p, "format", |ctx, t, _| {
        let f = this_host::<DateFormat>(ctx, t)?;
        Ok(f.bound.get(ctx, t, 1, |ctx, _, a, d| {
            let f = this_host::<DateFormat>(ctx, &d[0])?;
            let t = f.time(ctx, a.at(0))?;
            Ok(join(&f.parts(ctx, t)?).into())
        }))
    });
}

/// `toLocaleString` and its date-only and time-only variants, for all that has a date or time. A `zone`
/// goes before that of `opts`.
pub(in crate::builtins) fn date_to_locale_string(
    ctx: &mut Context,
    (ms, kind): (f64, Moment),
    locales: &Value,
    opts: &Value,
    parts: (bool, bool),
    zone: Option<&str>,
) -> JsResult<Value> {
    let f = DateFormat::new(ctx, locales, opts, kind, parts, zone)?;
    if ms.is_nan() {
        return Ok("Invalid Date".into());
    }
    if matches!(kind, Moment::PlainYearMonth | Moment::PlainMonthDay) && f.calendar != "iso8601" {
        return Err(ctx.range_error("The calendar is not that of the locale"));
    }
    Ok(join(&f.apply(&f.pattern, Time { ms, kind })).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        for (l, o, want) in [
            ("en-US", r#"{"timeZone":"UTC"}"#, "1/5/2024, 6:04:09 PM"),
            ("en-GB", r#"{"timeZone":"UTC"}"#, "05/01/2024, 18:04:09"),
            ("sv-SE", r#"{"timeZone":"UTC"}"#, "2024-01-05 18:04:09"),
            ("de-DE", r#"{"timeZone":"UTC"}"#, "5.1.2024, 18:04:09"),
            ("ja", r#"{"timeZone":"UTC"}"#, "2024/1/5 18:04:09"),
            ("en-CA", r#"{"timeZone":"UTC","year":"numeric","month":"2-digit","day":"2-digit"}"#, "2024-01-05"),
            ("en-US", r#"{"timeZone":"America/New_York","dateStyle":"full","timeStyle":"short"}"#, "Friday, January 5, 2024 at 1:04 PM"),
            ("fr", r#"{"timeZone":"UTC","dateStyle":"full"}"#, "vendredi 5 janvier 2024"),
            ("en-US", r#"{"timeZone":"America/New_York","timeStyle":"long"}"#, "1:04:09 PM EST"),
            ("en-US", r#"{"timeZone":"Europe/Paris","dateStyle":"medium"}"#, "Jan 5, 2024"),
            ("en-US", r#"{"timeZone":"Asia/Kolkata","hour":"numeric","minute":"2-digit","timeZoneName":"short"}"#, "11:34 PM GMT+5:30"),
            ("en-US", r#"{"timeZone":"UTC","month":"long","year":"numeric"}"#, "January 2024"),
            ("en-US", r#"{"timeZone":"UTC","weekday":"short","month":"short","day":"numeric"}"#, "Fri, Jan 5"),
            ("en-US", r#"{"timeZone":"UTC","hour":"2-digit","minute":"2-digit","hour12":false}"#, "18:04"),
            ("en-US", r#"{"timeZone":"UTC","minute":"numeric","second":"numeric","fractionalSecondDigits":3}"#, "04:09.012"),
            ("en-US", r#"{"timeZone":"UTC","dateStyle":"short"}"#, "1/5/24"),
        ] {
            let mut ctx = Context::new();
            let o = crate::builtins::json::parse_plain(&mut ctx, &o.into()).unwrap();
            // 2024-01-05T18:04:09.012Z
            let t = (1704477849012.0, Moment::Date);
            let got = date_to_locale_string(&mut ctx, t, &l.into(), &o, (true, true), None).unwrap();
            assert_eq!(got.as_str().unwrap().to_string(), want, "{l} {o:?}");
        }
    }
}
