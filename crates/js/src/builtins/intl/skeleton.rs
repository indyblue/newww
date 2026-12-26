//! Patterns for dates such as `EEEE, d MMMM y`, and the choice of one for the fields that are wanted, the
//! way of UTS 35 and ICU: the nearest of a locale's patterns, with missing fields appended to it.

use super::data::Data;

/// A pattern letter and how often it is repeated.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Field {
    pub letter: char,
    pub len: usize,
}
#[derive(Clone, PartialEq, Debug)]
pub(super) enum Piece {
    Field(Field),
    Text(String),
}
pub(super) type Pattern = Vec<Piece>;

pub(super) const ERA: usize = 0;
pub(super) const YEAR: usize = 1;
pub(super) const MONTH: usize = 2;
pub(super) const WEEKDAY: usize = 3;
pub(super) const DAY: usize = 4;
pub(super) const DAY_PERIOD: usize = 5;
pub(super) const HOUR: usize = 6;
pub(super) const MINUTE: usize = 7;
pub(super) const SECOND: usize = 8;
pub(super) const FRACTION: usize = 9;
pub(super) const ZONE: usize = 10;

impl Field {
    /// What the field shows; None for AM and PM, which come with the hour.
    pub fn kind(self) -> Option<usize> {
        Some(match self.letter {
            'G' => ERA,
            'y' | 'u' | 'r' | 'U' => YEAR,
            'M' | 'L' => MONTH,
            'E' | 'c' | 'e' => WEEKDAY,
            'd' => DAY,
            'B' => DAY_PERIOD,
            'h' | 'H' | 'K' | 'k' => HOUR,
            'm' => MINUTE,
            's' => SECOND,
            'S' => FRACTION,
            'z' | 'v' | 'O' => ZONE,
            _ => return None,
        })
    }
    pub fn is_numeric(self) -> bool {
        match self.kind() {
            Some(ERA | WEEKDAY | DAY_PERIOD | ZONE) | None => false,
            Some(MONTH) => self.len < 3,
            _ => true,
        }
    }
    /// A number that is close to that of similar fields.
    fn code(self) -> i32 {
        if self.is_numeric() {
            let more = match self.letter {
                'K' => 0x10,
                'H' => 0xA0,
                'k' => 0xB0,
                _ => 0,
            };
            return 0x100 + self.len as i32 + more;
        }
        let more = match self.letter {
            'v' => 0x20,
            'O' => 0x30,
            _ => 0,
        };
        match self.len {
            0..=3 => -0x103 - more,
            4 => -0x104 - more,
            _ => -0x101 - more,
        }
    }
}

pub(super) fn parse(pattern: &str) -> Pattern {
    let mut out: Pattern = Vec::new();
    let mut quoted = false;
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' && chars.peek() != Some(&'\'') {
            quoted = !quoted;
        } else if c.is_ascii_alphabetic() && !quoted {
            let mut len = 1;
            while chars.next_if_eq(&c).is_some() {
                len += 1;
            }
            out.push(Piece::Field(Field { letter: c, len }));
        } else {
            if c == '\'' {
                chars.next();
            }
            match out.last_mut() {
                Some(Piece::Text(s)) => s.push(c),
                _ => out.push(Piece::Text(c.into())),
            }
        }
    }
    out
}
pub(super) fn fields(p: &Pattern) -> Vec<Field> {
    p.iter().filter_map(|p| if let Piece::Field(f) = p { Some(*f) } else { None }).filter(|f| f.kind().is_some()).collect()
}

const MISSING: i32 = 0x1000;
const EXTRA: i32 = 0x10000;
fn has(list: &[Field], kind: usize) -> Option<Field> {
    list.iter().find(|f| f.kind() == Some(kind)).copied()
}
fn distance(want: &[Field], have: &[Field]) -> i32 {
    // Patterns with AM and PM are no good for a clock of 24 hours, or the other way round.
    let halves = |f: Field| matches!(f.letter, 'h' | 'K');
    (0..=ZONE)
        .map(|k| match (has(want, k), has(have, k)) {
            (None, None) => 0,
            (Some(_), None) => MISSING,
            (None, Some(_)) => EXTRA,
            (Some(a), Some(b)) if k == HOUR && halves(a) != halves(b) => EXTRA,
            (Some(a), Some(b)) => (a.code() - b.code()).abs(),
        })
        .sum()
}

/// A pattern of a locale and the fields it is meant for.
pub(super) struct Candidate {
    skeleton: Vec<Field>,
    pattern: Pattern,
}

/// Gives the fields of a pattern the lengths that are wanted.
fn adjust(c: &Candidate, want: &[Field]) -> Pattern {
    let mut out = c.pattern.clone();
    for p in &mut out {
        let Piece::Field(f) = p else { continue };
        let Some(kind) = f.kind() else { continue };
        let Some(w) = has(want, kind) else { continue };
        // The locale has a reason if it writes a name where a number is asked for, or the other way round.
        let meant = has(&c.skeleton, kind).unwrap_or(*f);
        if meant.len != w.len && meant.is_numeric() == f.is_numeric() {
            f.len = w.len;
        }
        if kind == ZONE {
            *f = w;
        }
        // One digit is as good as two for minutes and seconds next to others.
        if matches!(kind, MINUTE | SECOND) && c.skeleton.len() > 1 {
            f.len = 2;
        }
    }
    out
}

/// The patterns of a locale.
pub(super) struct Patterns<'a> {
    data: &'a Data,
    decimal_point: &'a str,
    all: &'a [Candidate],
}

/// All that a locale has to choose from.
fn candidates(data: &Data) -> Vec<Candidate> {
    let mut all = Vec::new();
    for key in data.all_keys("f.") {
        all.push(Candidate { skeleton: fields(&parse(&key)), pattern: parse(data.text(&format!("f.{key}"))) });
    }
    for i in 4..8 {
        let pattern = parse(data.item("formats", i));
        all.push(Candidate { skeleton: fields(&pattern), pattern });
    }
    for letter in ['G', 'E', 'm', 's', 'S', 'z', 'B'] {
        let field = Field { letter, len: 1 };
        all.push(Candidate { skeleton: vec![field], pattern: vec![Piece::Field(field)] });
    }
    all
}

impl<'a> Patterns<'a> {
    pub fn new(data: &'a Data, numbers: &str) -> Patterns<'a> {
        Patterns { data, decimal_point: data.symbol(numbers, 0), all: data.patterns.get_or_init(|| candidates(data)) }
    }

    fn nearest(&self, want: &[Field]) -> Option<&Candidate> {
        self.all.iter().min_by_key(|c| distance(want, &c.skeleton))
    }

    /// The pattern for these fields, joined from several if needed.
    pub fn best(&self, want: &[Field]) -> Pattern {
        let complete = self.nearest(want).filter(|c| distance(want, &c.skeleton) < MISSING);
        if let Some(c) = complete {
            return adjust(c, want);
        }
        let (date, time): (Vec<Field>, Vec<Field>) = want.iter().partition(|f| f.kind() < Some(DAY_PERIOD));
        let (date_pattern, time_pattern) = (self.appended(&date), self.appended(&time));
        if date.is_empty() || time.is_empty() {
            return if time.is_empty() { date_pattern } else { time_pattern };
        }
        let month = has(&date, MONTH).map_or(0, |m| m.len);
        let style = match month {
            4 if has(&date, WEEKDAY).is_some() => 0,
            4 => 1,
            3 => 2,
            _ => 3,
        };
        join(self.data.item("formats", 12 + style), time_pattern, date_pattern)
    }

    fn appended(&self, want: &[Field]) -> Pattern {
        let mut missing = want.to_vec();
        let mut out: Pattern = Vec::new();
        while let Some(c) = self.nearest(&missing).filter(|_| !missing.is_empty()) {
            let found: Vec<Field> = missing.iter().filter(|f| f.kind().is_some_and(|k| has(&c.skeleton, k).is_some())).copied().collect();
            if found.is_empty() {
                break;
            }
            let more = adjust(c, &missing);
            missing.retain(|f| !found.contains(f));
            if out.is_empty() {
                out = more;
                // Fractions belong to the seconds.
                if let Some(fraction) = has(&missing, FRACTION)
                    && let Some(i) = out.iter().position(|p| matches!(p, Piece::Field(f) if f.letter == 's'))
                {
                    let point = self.decimal_point.to_string();
                    out.splice(i + 1..i + 1, [Piece::Text(point), Piece::Field(fraction)]);
                    missing.retain(|f| f.letter != 'S');
                }
                continue;
            }
            let glue = match found.last().and_then(|f| f.kind()) {
                Some(WEEKDAY) => self.data.item("append", 0),
                Some(ERA) => self.data.item("append", 1),
                Some(ZONE) => self.data.item("append", 2),
                _ => "{0} {1}",
            };
            out = join(glue, out, more);
        }
        out
    }

    /// The pattern for a range of these fields where `differs` is the largest field that changes.
    pub fn interval(&self, want: &[Field], differs: usize) -> Option<Pattern> {
        let keys = self.data.all_keys("i.");
        let near = keys.iter().map(|k| (fields(&parse(k)), k));
        let (skeleton, key) = near.min_by_key(|(s, _)| distance(want, s)).filter(|(s, _)| distance(want, s) < 0x80 + 0x200)?;
        if distance(want, &skeleton) >= MISSING {
            return None;
        }
        let letters: &[&str] = match differs {
            ERA => &["G", "y"],
            YEAR => &["y"],
            MONTH => &["M"],
            DAY => &["d"],
            DAY_PERIOD => &["a", "B", "H", "h"],
            HOUR => &["h", "H"],
            MINUTE => &["m"],
            _ => return None,
        };
        let pattern = letters.iter().find_map(|l| self.data.field(&format!("i.{key}"), l))?;
        Some(adjust(&Candidate { skeleton, pattern: parse(pattern) }, want))
    }
}

/// Puts patterns in the places `{0}` and `{1}` of another one.
pub(super) fn join(glue: &str, zero: Pattern, one: Pattern) -> Pattern {
    let mut out: Pattern = Vec::new();
    // Quotes keep the braces' digits apart from pattern letters already.
    let (mut zero, mut one) = (Some(zero), Some(one));
    let text = |out: &mut Pattern, s: &str| {
        for p in parse(s) {
            match (out.last_mut(), p) {
                (Some(Piece::Text(a)), Piece::Text(b)) => *a += &b,
                (_, p) => out.push(p),
            }
        }
    };
    let mut rest = glue;
    while let Some(i) = rest.find('{') {
        text(&mut out, &rest[..i]);
        let part = if rest[i..].starts_with("{0}") { zero.take() } else { one.take() };
        for p in part.unwrap_or_default() {
            match (out.last_mut(), p) {
                (Some(Piece::Text(a)), Piece::Text(b)) => *a += &b,
                (_, p) => out.push(p),
            }
        }
        rest = &rest[i + 3..];
    }
    text(&mut out, rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtins::intl::locale::Tag;

    #[test]
    fn best_patterns() {
        for (locale, want, pattern) in [
            ("en-US", "yMMMd", "MMM d, y"),
            ("en-US", "yMMMMEEEEd", "EEEE, MMMM d, y"),
            ("en-US", "yMdhmmss", "M/d/y, h:mm:ss a"),
            ("de", "yMMdd", "dd.MM.y"),
            ("de", "MMMMdHHmm", "d. MMMM um HH:mm"),
            ("ja", "yMMMMd", "y年M月d日"),
            ("en-US", "mmssSSS", "mm:ss.SSS"),
        ] {
            let data = Data::of(&Tag::parse(locale).unwrap());
            let got = Patterns::new(&data, "latn").best(&fields(&parse(want)));
            let quoted = pattern.replace("um", "'um'");
            assert_eq!(got, parse(&quoted), "{locale} {want}");
        }
    }
}
