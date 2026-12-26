//! `Intl.NumberFormat`.

use super::data::Data;
use super::locale::{self, Tag};
use super::plural::Rules;
use super::*;
use crate::builtins::temporal::Rounding;
use crate::convert::shortest_digits;
use num_bigint::{BigUint, Sign};
use std::cmp::Ordering;

// ---------------------------------------------------------------- decimal numbers

/// A decimal number: `0.d1d2d3... * 10^exp`, without zeros at either end. Zero has no digits.
#[derive(Clone, PartialEq, Debug)]
pub(super) struct Decimal {
    digits: Vec<u8>,
    exp: i32,
}
impl Decimal {
    fn new(digits: &str, exp: i32) -> Decimal {
        let start = digits.len() - digits.trim_start_matches('0').len();
        Decimal { digits: digits[start..].trim_end_matches('0').into(), exp: exp - start as i32 }
    }
    pub fn is_zero(&self) -> bool {
        self.digits.is_empty()
    }
    /// Times ten to the power of `n`.
    fn shift(&self, n: i32) -> Decimal {
        Decimal { digits: self.digits.clone(), exp: self.exp + n }
    }
    /// The power of ten of the first digit.
    fn magnitude(&self) -> i32 {
        if self.is_zero() { 0 } else { self.exp - 1 }
    }

    /// Keeps `n` digits, which can be negative.
    fn round(&self, n: i32, mode: Rounding, negative: bool) -> Decimal {
        if n >= self.digits.len() as i32 {
            return self.clone();
        }
        let kept = n.max(0) as usize;
        let half = if n < 0 { Ordering::Less } else { self.digits[kept..].cmp(b"5") };
        let odd = kept > 0 && self.digits[kept - 1] % 2 == 1;
        let mut digits = self.digits[..kept].to_vec();
        if !mode.up(negative, half, odd) {
            return Decimal::new(&String::from_utf8_lossy(&digits), self.exp);
        }
        while digits.last() == Some(&b'9') {
            digits.pop();
        }
        match digits.last_mut() {
            Some(d) => *d += 1,
            // The one goes before all digits, or to the place that was asked for.
            None => return Decimal { digits: vec![b'1'], exp: self.exp - n.min(0) + 1 },
        }
        Decimal { digits, exp: self.exp }
    }
    /// Rounds to a multiple of `increment` in the decimal place `places`.
    fn round_to(&self, places: i32, increment: u32, mode: Rounding, negative: bool) -> Decimal {
        // As an integer of the smallest unit in use.
        let more = (self.digits.len() as i32 - self.exp - places).max(0) as u32;
        let zeros = (self.exp + places + more as i32 - self.digits.len() as i32).max(0) as usize;
        let text = format!("0{}{}", String::from_utf8_lossy(&self.digits), "0".repeat(zeros));
        let n: BigUint = text.parse().unwrap_or_default();
        let step = BigUint::from(10u32).pow(more) * increment;
        let (q, r) = (&n / &step, &n % &step);
        let odd = q.bit(0);
        let up = r != BigUint::ZERO && mode.up(negative, (&r * 2u32).cmp(&step), odd);
        let n = ((q + up as u32) * increment).to_string();
        Decimal::new(&n, n.len() as i32 - places)
    }

    fn digit(&self, i: i32) -> char {
        if i < 0 { '0' } else { self.digits.get(i as usize).map_or('0', |&d| d as char) }
    }
    /// Texts with at least so many digits before and after the point.
    fn text(&self, integer: u32, fraction: i32) -> Rounded {
        let n = if self.is_zero() { 0 } else { self.exp.max(0) };
        let s: String = (0..n).map(|i| self.digit(i)).collect();
        let len = if self.is_zero() { 0 } else { (self.digits.len() as i32 - self.exp).max(0) };
        Rounded {
            integer: format!("{s:0>width$}", width = integer as usize),
            fraction: (0..len.max(fraction)).map(|i| self.digit(self.exp + i)).collect(),
        }
    }
}

/// The digits of a number before and after the point, as they are shown.
pub(super) struct Rounded {
    pub integer: String,
    pub fraction: String,
}
impl Rounded {
    fn is_zero(&self) -> bool {
        self.integer.bytes().chain(self.fraction.bytes()).all(|c| c == b'0')
    }
}

/// An "Intl mathematical value".
#[derive(Clone, PartialEq, Debug)]
pub(super) enum Num {
    NaN,
    Infinity(bool),
    /// Negative, and the absolute value.
    Finite(bool, Decimal),
}
impl Num {
    pub fn new(n: f64) -> Num {
        if n.is_nan() {
            return Num::NaN;
        }
        if n.is_infinite() {
            return Num::Infinity(n < 0.0);
        }
        let (digits, exp) = if n == 0.0 { (String::new(), 0) } else { shortest_digits(n.abs()) };
        Num::Finite(n.is_sign_negative(), Decimal::new(&digits, exp))
    }
    pub fn from_value(ctx: &mut Context, v: &Value) -> JsResult<Num> {
        let v = if v.is_object() { ctx.to_primitive(v, convert::Hint::Number)? } else { v.clone() };
        if let Value::String(s) = &v
            && let Some(n) = Num::parse(s.to_string().trim_matches(|c: char| convert::is_space(c as u32 as u16) && c < '\u{10000}'))
            && ctx.to_number(&v)?.is_finite()
        {
            return Ok(n);
        }
        Ok(match ctx.to_numeric(&v)? {
            Value::BigInt(b) => {
                let digits = b.magnitude().to_string();
                Num::Finite(b.sign() == Sign::Minus, Decimal::new(&digits, digits.len() as i32))
            }
            v => Num::new(v.as_f64().unwrap_or(f64::NAN)),
        })
    }
    /// Reads a decimal literal with all of its digits.
    pub fn parse(s: &str) -> Option<Num> {
        let rest = s.strip_prefix(['-', '+']).unwrap_or(s);
        let (number, exp) = match rest.split_once(['e', 'E']) {
            Some((n, e)) => {
                let digits = e.strip_prefix(['-', '+']).unwrap_or(e);
                if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
                    return None;
                }
                (n, e.parse::<i32>().ok().filter(|e| e.abs() < 100_000)?)
            }
            None => (rest, 0),
        };
        let (integer, fraction) = number.split_once('.').unwrap_or((number, ""));
        let digits = format!("{integer}{fraction}");
        let ok = !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit());
        ok.then(|| Num::Finite(s.starts_with('-'), Decimal::new(&digits, integer.len() as i32 + exp)))
    }
}

// ---------------------------------------------------------------- rounding options

/// How many digits to show, and how to get there.
#[derive(Clone)]
pub(super) struct Digits {
    pub min_int: u32,
    /// Smallest and largest number of digits after the point; unless only significant digits count.
    pub frac: Option<(u32, u32)>,
    pub significant: Option<(u32, u32)>,
    pub increment: u32,
    pub mode: Rounding,
    /// If both kinds of digits are given: whether the more precise result wins.
    pub more_precise: bool,
    pub priority: &'static str,
    /// "auto" or "stripIfInteger".
    pub trailing_zeros: &'static str,
}

const INCREMENTS: [u32; 15] = [1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000, 2000, 2500, 5000];

impl Digits {
    pub fn fraction(min: u32, max: u32) -> Digits {
        Digits {
            min_int: 1,
            frac: Some((min, max)),
            significant: None,
            increment: 1,
            mode: Rounding::HalfExpand,
            more_precise: true,
            priority: "auto",
            trailing_zeros: "auto",
        }
    }

    /// SetNumberFormatDigitOptions
    pub fn read(ctx: &mut Context, o: &Option<Object>, default: (u32, u32), compact: bool) -> JsResult<Digits> {
        let min_int = number_option(ctx, o, "minimumIntegerDigits", 1, 21)?.unwrap_or(1);
        let min_frac = option(ctx, o, "minimumFractionDigits")?;
        let max_frac = option(ctx, o, "maximumFractionDigits")?;
        let min_sig = option(ctx, o, "minimumSignificantDigits")?;
        let max_sig = option(ctx, o, "maximumSignificantDigits")?;
        let increment = number_option(ctx, o, "roundingIncrement", 1, 5000)?.unwrap_or(1);
        if !INCREMENTS.contains(&increment) {
            return Err(ctx.range_error("roundingIncrement value is out of range"));
        }
        let mode = pick(ctx, o, "roundingMode", &Rounding::NAMES)?;
        let mode = Rounding::NAMES.iter().position(|n| Some(*n) == mode).map_or(Rounding::HalfExpand, |i| Rounding::ALL[i]);
        let priority = choice(ctx, o, "roundingPriority", &["auto", "morePrecision", "lessPrecision"], "auto")?;
        let trailing_zeros = choice(ctx, o, "trailingZeroDisplay", &["auto", "stripIfInteger"], "auto")?;

        let default = if increment == 1 { default } else { (default.0, default.0) };
        let has_significant = !min_sig.is_undefined() || !max_sig.is_undefined();
        let has_fraction = !min_frac.is_undefined() || !max_frac.is_undefined();
        let auto = priority == "auto";
        let need_significant = !auto || has_significant;
        let need_fraction = !(auto && (has_significant || !has_fraction && compact));
        let significant = if !need_significant {
            None
        } else {
            let min = in_range(ctx, &min_sig, "minimumSignificantDigits", 1, 21)?.unwrap_or(1);
            Some((min, in_range(ctx, &max_sig, "maximumSignificantDigits", min, 21)?.unwrap_or(21)))
        };
        let frac = if !need_fraction {
            None
        } else {
            let min = in_range(ctx, &min_frac, "minimumFractionDigits", 0, 100)?;
            let max = in_range(ctx, &max_frac, "maximumFractionDigits", 0, 100)?;
            Some(match (min, max) {
                (None, None) => default,
                (None, Some(max)) => (default.0.min(max), max),
                (Some(min), None) => (min, default.1.max(min)),
                (Some(min), Some(max)) if min > max => {
                    return Err(ctx.range_error("maximumFractionDigits value is out of range"));
                }
                (Some(min), Some(max)) => (min, max),
            })
        };
        let mut d = Digits { min_int, frac, significant, increment, mode, more_precise: priority != "lessPrecision", priority, trailing_zeros };
        if frac.is_none() && significant.is_none() {
            // Compact numbers: whole ones, or two digits.
            (d.frac, d.significant, d.priority) = (Some((0, 0)), Some((1, 2)), "morePrecision");
        }
        if increment != 1 {
            if d.significant.is_some() {
                return Err(ctx.type_error("roundingIncrement only works with fraction digits"));
            }
            if d.frac.is_some_and(|f| f.0 != f.1) {
                return Err(ctx.range_error("roundingIncrement needs as many minimum as maximum fraction digits"));
            }
        }
        Ok(d)
    }

    pub fn round(&self, d: &Decimal, negative: bool) -> Rounded {
        let by_fraction = |(min, max): (u32, u32)| {
            let r = match self.increment {
                1 => d.round(d.exp + max as i32, self.mode, negative),
                n => d.round_to(max as i32, n, self.mode, negative),
            };
            (r, min as i32, -(max as i32))
        };
        let by_significant = |(min, max): (u32, u32)| {
            let r = d.round(max as i32, self.mode, negative);
            let fraction = min as i32 - 1 - r.magnitude();
            (r, fraction, d.magnitude() - max as i32 + 1)
        };
        let (number, fraction, _) = match (self.frac, self.significant) {
            (Some(f), None) => by_fraction(f),
            (None, Some(s)) => by_significant(s),
            (Some(f), Some(s)) => {
                let (f, s) = (by_fraction(f), by_significant(s));
                if (s.2 <= f.2) == self.more_precise { s } else { f }
            }
            (None, None) => (d.clone(), 0, 0),
        };
        let mut r = number.text(self.min_int, fraction);
        if self.trailing_zeros == "stripIfInteger" && r.fraction.bytes().all(|c| c == b'0') {
            r.fraction.clear();
        }
        r
    }

    pub fn list_digits(&self, list: &mut Vec<(&str, Value)>) {
        list.push(("minimumIntegerDigits", self.min_int.into()));
        if let Some((min, max)) = self.frac {
            list.extend([("minimumFractionDigits", min.into()), ("maximumFractionDigits", max.into())]);
        }
        if let Some((min, max)) = self.significant {
            list.extend([("minimumSignificantDigits", min.into()), ("maximumSignificantDigits", max.into())]);
        }
    }
    pub fn list_rounding(&self, list: &mut Vec<(&str, Value)>) {
        let mode = Rounding::ALL.iter().position(|m| *m == self.mode).map_or("", |i| Rounding::NAMES[i]);
        list.extend([
            ("roundingIncrement", self.increment.into()),
            ("roundingMode", mode.into()),
            ("roundingPriority", self.priority.into()),
            ("trailingZeroDisplay", self.trailing_zeros.into()),
        ]);
    }
}

// ---------------------------------------------------------------- numbering systems, currencies, units

pub(super) fn is_numbering_system(s: &str) -> bool {
    Data::common().get(&format!("digits.{s}")).is_some()
}
/// Replaces ASCII digits by those of a numbering system.
pub(super) fn to_numbers(s: &str, system: &str) -> String {
    if system == "latn" {
        return s.into();
    }
    let digits: Vec<char> = Data::common().text(&format!("digits.{system}")).chars().collect();
    s.chars().map(|c| c.to_digit(10).and_then(|d| digits.get(d as usize).copied()).unwrap_or(c)).collect()
}

fn currency_digits(code: &str) -> u32 {
    match code {
        "BIF" | "CLP" | "DJF" | "GNF" | "ISK" | "JPY" | "KMF" | "KRW" | "PYG" | "RWF" | "UGX" | "UYI" | "VND" | "VUV" | "XAF"
        | "XOF" | "XPF" => 0,
        "BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => 3,
        "CLF" | "UYW" => 4,
        _ => 2,
    }
}
/// The units that `Intl` knows; two of them can be joined with `-per-`.
#[rustfmt::skip]
pub(super) const UNITS: [&str; 45] = [
    "acre", "bit", "byte", "celsius", "centimeter", "day", "degree", "fahrenheit", "fluid-ounce", "foot", "gallon",
    "gigabit", "gigabyte", "gram", "hectare", "hour", "inch", "kilobit", "kilobyte", "kilogram", "kilometer", "liter",
    "megabit", "megabyte", "meter", "microsecond", "mile", "mile-scandinavian", "milliliter", "millimeter",
    "millisecond", "minute", "month", "nanosecond", "ounce", "percent", "petabyte", "pound", "second", "stone",
    "terabit", "terabyte", "week", "yard", "year",
];
fn is_unit(s: &str) -> bool {
    UNITS.contains(&s) || s.split_once("-per-").is_some_and(|(a, b)| UNITS.contains(&a) && UNITS.contains(&b))
}

// ---------------------------------------------------------------- patterns

#[derive(Clone, PartialEq)]
enum Token {
    Text(String),
    Minus,
    Plus,
    Percent,
    Currency,
}
/// What a pattern such as `¤#,##0.00` puts before and after the number.
struct Affixes {
    before: Vec<Token>,
    after: Vec<Token>,
}
/// Splits a pattern at the semicolon before the part for negative numbers.
fn split_pattern(p: &str) -> (&str, Option<&str>) {
    let mut quoted = false;
    for (i, c) in p.bytes().enumerate() {
        match c {
            b'\'' => quoted = !quoted,
            b';' if !quoted => return (&p[..i], Some(&p[i + 1..])),
            _ => {}
        }
    }
    (p, None)
}
impl Affixes {
    fn parse(pattern: &str) -> Affixes {
        let mut r = Affixes { before: Vec::new(), after: Vec::new() };
        let (mut quoted, mut after) = (false, false);
        let mut chars = pattern.chars().peekable();
        while let Some(c) = chars.next() {
            let list = if after { &mut r.after } else { &mut r.before };
            let token = match c {
                '\'' if chars.next_if_eq(&'\'').is_some() => Token::Text("'".into()),
                '\'' => {
                    quoted = !quoted;
                    continue;
                }
                c if quoted => Token::Text(c.into()),
                '#' | '0' | ',' | '.' => {
                    after = true;
                    continue;
                }
                '-' => Token::Minus,
                '+' => Token::Plus,
                '%' => Token::Percent,
                '¤' => Token::Currency,
                c => Token::Text(c.into()),
            };
            match (list.last_mut(), token) {
                (Some(Token::Text(s)), Token::Text(more)) => *s += &more,
                (_, t) => list.push(t),
            }
        }
        r
    }
}
/// Text next to a number, with the spaces around it as literals of their own.
fn push_trimmed(out: &mut Parts, ty: &'static str, s: &str) {
    let text = s.trim();
    let start = s.len() - s.trim_start().len();
    for (ty, s) in [("literal", &s[..start]), (ty, text), ("literal", &s[start + text.len()..])] {
        if !s.is_empty() {
            out.push((ty, s.into()));
        }
    }
}

// ---------------------------------------------------------------- the formatter

#[derive(Clone, Copy, PartialEq)]
enum Shown {
    No,
    Minus,
    Plus,
}

/// A formatted number, and what goes around it.
struct Pieces {
    before: Parts,
    number: Parts,
    after: Parts,
}

pub(super) struct NumberFormat {
    pub locale: String,
    pub data: Rc<Data>,
    pub numbers: String,
    pub style: &'static str,
    pub currency: String,
    pub currency_display: &'static str,
    accounting: bool,
    pub unit: String,
    pub unit_display: &'static str,
    pub notation: &'static str,
    pub compact_display: &'static str,
    pub digits: Digits,
    /// "auto", "always", "min2" or "false".
    pub grouping: &'static str,
    pub sign: &'static str,
    pub rules: Rules,
    bound: Bound,
}
impl Host for NumberFormat {
    fn trace(&self, t: &mut heap::Tracer) {
        self.bound.trace(t);
    }
}

impl NumberFormat {
    /// A plain format, to change as needed.
    pub fn plain(locale: String, tag: &Tag, data: Rc<Data>, numbers: Option<String>, digits: Digits) -> NumberFormat {
        NumberFormat {
            locale,
            numbers: numbers.unwrap_or_else(|| tag.digits(&data)),
            data,
            style: "decimal",
            currency: String::new(),
            currency_display: "symbol",
            accounting: false,
            unit: String::new(),
            unit_display: "short",
            notation: "standard",
            compact_display: "short",
            digits,
            grouping: "auto",
            sign: "auto",
            rules: Rules::new(tag, false),
            bound: Bound::default(),
        }
    }

    pub fn new(ctx: &mut Context, locales: &Value, opts: &Value) -> JsResult<NumberFormat> {
        let list = locale::locale_list(ctx, locales)?;
        let o = options(ctx, opts)?;
        locale::matcher(ctx, &o)?;
        let wish = numbers_wish(ctx, &o)?;
        let r = locale::resolve(&list, vec![wish]);
        let numbers = r.values.into_iter().next().flatten();
        let mut f = NumberFormat::plain(r.locale, &r.tag, r.data, numbers, Digits::fraction(0, 3));

        f.style = choice(ctx, &o, "style", &["decimal", "percent", "currency", "unit"], "decimal")?;
        let currency = string_option(ctx, &o, "currency", &[])?;
        if let Some(c) = currency.as_ref().filter(|c| c.len() != 3 || !c.bytes().all(|c| c.is_ascii_alphabetic())) {
            return Err(ctx.range_error(&format!("Invalid currency code : {c}")));
        }
        if f.style == "currency" && currency.is_none() {
            return Err(ctx.type_error("Currency code is required with currency style."));
        }
        f.currency = currency.unwrap_or_default().to_ascii_uppercase();
        f.currency_display = choice(ctx, &o, "currencyDisplay", &["code", "symbol", "narrowSymbol", "name"], "symbol")?;
        f.accounting = choice(ctx, &o, "currencySign", &["standard", "accounting"], "standard")? == "accounting";
        let unit = string_option(ctx, &o, "unit", &[])?;
        if let Some(u) = unit.as_ref().filter(|u| !is_unit(u)) {
            return Err(ctx.range_error(&format!("Invalid unit argument for Intl.NumberFormat() '{u}'")));
        }
        if f.style == "unit" && unit.is_none() {
            return Err(ctx.type_error("Required option \"unit\" is missing"));
        }
        f.unit = unit.unwrap_or_default();
        f.unit_display = choice(ctx, &o, "unitDisplay", &["short", "narrow", "long"], "short")?;
        f.notation = choice(ctx, &o, "notation", &["standard", "scientific", "engineering", "compact"], "standard")?;
        let compact = f.notation == "compact";
        let default = match f.style {
            "currency" if f.notation == "standard" => (currency_digits(&f.currency), currency_digits(&f.currency)),
            "percent" => (0, 0),
            _ => (0, 3),
        };
        f.digits = Digits::read(ctx, &o, default, compact)?;
        f.compact_display = choice(ctx, &o, "compactDisplay", &["short", "long"], "short")?;
        let usual = if compact { "min2" } else { "auto" };
        f.grouping = match option(ctx, &o, "useGrouping")? {
            Value::Undefined => usual,
            Value::Bool(b) if b.get() => "always",
            v if !v.truthy() => "false",
            v => {
                let s = ctx.to_string(&v)?.to_string();
                match ["min2", "auto", "always", "true", "false"].into_iter().find(|a| *a == s) {
                    Some("true" | "false") => usual,
                    Some(s) => s,
                    None => return Err(out_of_range(ctx, "useGrouping", &s)),
                }
            }
        };
        f.sign = choice(ctx, &o, "signDisplay", &["auto", "never", "always", "exceptZero", "negative"], "auto")?;
        Ok(f)
    }

    /// The symbols: decimal, group, percent, plus, minus, exponent, infinity, NaN, approximately, range.
    pub fn symbol(&self, i: usize) -> &str {
        self.data.symbol(&self.numbers, i)
    }
    /// The patterns: decimal, percent, currency, accounting, and the last two if letters are next to the number.
    fn pattern(&self, i: usize) -> &str {
        let own = format!("pat.{}", self.numbers);
        self.data.item(if self.data.get(&own).is_some() { &own } else { "pat.latn" }, i)
    }
    pub fn number_text(&self, s: &str) -> String {
        to_numbers(s, &self.numbers)
    }

    fn uses_symbol(&self) -> bool {
        self.style == "currency" && self.currency_display != "name"
    }
    /// The pattern of a compact number with this many digits, and the power of ten to divide it by.
    fn compact(&self, magnitude: i32, category: &str) -> Option<(i32, &str)> {
        if self.notation != "compact" || magnitude < 3 {
            return None;
        }
        let magnitude = magnitude.min(14);
        let kind = match self.compact_display {
            _ if self.uses_symbol() => "shortcur",
            d => d,
        };
        let i = magnitude as usize - 3;
        let of = |kind: &str, category: &str| Some(self.data.item(&format!("{kind}.{category}"), i)).filter(|p| !p.is_empty());
        let pattern = of(kind, category).or_else(|| of(kind, "other")).or_else(|| of("short", "other"))?;
        let (pattern, _) = split_pattern(pattern);
        let zeros = pattern.bytes().filter(|&c| c == b'0').count() as i32;
        let exponent = magnitude + 1 - zeros;
        (exponent > 0 && pattern.chars().any(|c| !matches!(c, '0' | '¤' | '\u{A0}' | ' '))).then_some((exponent, pattern))
    }
    /// The power of ten to divide a number of a magnitude by.
    fn exponent(&self, magnitude: i32) -> i32 {
        match self.notation {
            "scientific" => magnitude,
            "engineering" => magnitude.div_euclid(3) * 3,
            _ => self.compact(magnitude, "other").map_or(0, |c| c.0),
        }
    }

    /// The digits to show, the power of ten that goes with them, and the plural category.
    fn rounded(&self, d: &Decimal, negative: bool) -> (Rounded, i32, &'static str) {
        let mut exponent = self.exponent(d.magnitude());
        let mut r = self.digits.round(&d.shift(-exponent), negative);
        // Rounding can make the number one digit longer.
        let len = r.integer.trim_start_matches('0').len() as i32;
        if !d.is_zero() && len > 0 && len - 1 + exponent > d.magnitude() {
            exponent = self.exponent(d.magnitude() + 1);
            r = self.digits.round(&d.shift(-exponent), negative);
        }
        let moved = if self.notation == "compact" { exponent.max(0) as u32 } else { 0 };
        let category = self.rules.select(&r, moved);
        (r, exponent, category)
    }
    pub fn category(&self, n: &Num) -> &'static str {
        if let Num::Finite(negative, d) = n { self.rounded(d, *negative).2 } else { "other" }
    }

    fn pieces(&self, n: &Num) -> Pieces {
        let mut number: Parts = Vec::new();
        let mut category = "other";
        let mut compact = None;
        let (negative, zero) = match n {
            Num::NaN => {
                number.push(("nan", self.symbol(7).into()));
                (false, true)
            }
            Num::Infinity(negative) => {
                number.push(("infinity", self.symbol(6).into()));
                (*negative, false)
            }
            Num::Finite(negative, d) => {
                let d = if self.style == "percent" { d.shift(2) } else { d.clone() };
                let (r, exponent, of_number) = self.rounded(&d, *negative);
                category = of_number;
                if self.notation == "compact" && exponent > 0 {
                    let magnitude = r.integer.trim_start_matches('0').len().max(1) as i32 - 1 + exponent;
                    compact = self.compact(magnitude, category).map(|c| c.1);
                }
                self.push_digits(&mut number, &r);
                if matches!(self.notation, "scientific" | "engineering") {
                    number.push(("exponentSeparator", self.symbol(5).into()));
                    if exponent < 0 {
                        number.push(("exponentMinusSign", self.symbol(4).into()));
                    }
                    number.push(("exponentInteger", self.number_text(&exponent.abs().to_string())));
                }
                (*negative, r.is_zero())
            }
        };
        let sign = match (self.sign, negative) {
            ("auto", true) | ("always", true) => Shown::Minus,
            ("always", false) => Shown::Plus,
            ("exceptZero", true) | ("negative", true) if !zero => Shown::Minus,
            ("exceptZero", false) if !zero => Shown::Plus,
            _ => Shown::No,
        };
        let mut p = Pieces { before: Vec::new(), number, after: Vec::new() };
        self.surround(&mut p, sign, category, compact);
        p
    }

    fn push_digits(&self, out: &mut Parts, r: &Rounded) {
        let pattern = self.pattern(0);
        let integer = pattern.split('.').next().unwrap_or("");
        let mut groups = integer.rsplit(',');
        let first = groups.next().map_or(3, str::len);
        let next = groups.next().filter(|_| integer.matches(',').count() > 1).map_or(first, str::len);
        let min = self.data.text("mingroup").parse().unwrap_or(1);
        let min = match self.grouping {
            "false" => usize::MAX,
            "always" => 1,
            "min2" => 2.max(min),
            _ => min,
        };
        let digits = &r.integer;
        if min == usize::MAX || digits.len() < first + min {
            out.push(("integer", self.number_text(digits)));
        } else {
            let (mut rest, last) = digits.split_at(digits.len() - first);
            let mut list = vec![last];
            while rest.len() > next {
                let (a, b) = rest.split_at(rest.len() - next);
                list.push(b);
                rest = a;
            }
            list.push(rest);
            for (i, g) in list.iter().rev().enumerate() {
                if i > 0 {
                    out.push(("group", self.symbol(1).into()));
                }
                out.push(("integer", self.number_text(g)));
            }
        }
        if !r.fraction.is_empty() {
            out.push(("decimal", self.symbol(0).into()));
            out.push(("fraction", self.number_text(&r.fraction)));
        }
    }

    fn currency_symbol(&self) -> String {
        let i = match self.currency_display {
            "symbol" => 0,
            "narrowSymbol" => 1,
            _ => return self.currency.clone(),
        };
        let s = self.data.item(&format!("sign.{}", self.currency), i);
        if s.is_empty() { self.currency.clone() } else { s.into() }
    }

    /// Adds sign, currency, unit and the like.
    fn surround(&self, p: &mut Pieces, sign: Shown, category: &str, compact: Option<&str>) {
        let sign_part = match sign {
            Shown::Minus => Some(("minusSign", self.symbol(4).to_string())),
            Shown::Plus => Some(("plusSign", self.symbol(3).to_string())),
            Shown::No => None,
        };
        // The word of a compact number goes next to it, unless the pattern has the currency too.
        let whole = compact.filter(|_| self.uses_symbol());
        if let Some(pattern) = compact.filter(|_| whole.is_none()) {
            let a = Affixes::parse(pattern);
            for (tokens, out) in [(a.before, &mut p.before), (a.after, &mut p.after)] {
                for t in tokens {
                    if let Token::Text(s) = t {
                        push_trimmed(out, "compact", &s);
                    }
                }
            }
        }
        let pattern = match self.style {
            "percent" => self.pattern(1),
            "currency" if self.uses_symbol() => whole.unwrap_or_else(|| self.currency_pattern()),
            _ => {
                p.before.splice(0..0, sign_part);
                let around = match self.style {
                    "unit" => self.unit_pattern(category),
                    "currency" => self.data.form("curunit", category).replace("{1}", &self.currency_name(category)),
                    _ => return,
                };
                let (before, after) = around.split_once("{0}").unwrap_or(("", &around));
                let ty = if self.style == "unit" { "unit" } else { "currency" };
                let mut list = Vec::new();
                push_trimmed(&mut list, ty, before);
                p.before.splice(0..0, list);
                push_trimmed(&mut p.after, ty, after);
                return;
            }
        };
        let (positive, negative) = split_pattern(pattern);
        let own = negative.map(Affixes::parse);
        let has_sign = own.as_ref().is_some_and(|a| a.before.iter().chain(&a.after).any(|t| *t == Token::Minus));
        let (affixes, sign_first) = match own {
            Some(a) if sign == Shown::Minus || sign == Shown::Plus && has_sign => (a, None),
            _ => (Affixes::parse(positive), sign_part.clone()),
        };
        let symbol = self.currency_symbol();
        let part = |t: Token, out: &mut Parts| match t {
            Token::Text(s) if whole.is_some() => push_trimmed(out, "compact", &s),
            Token::Text(s) => out.push(("literal", s)),
            Token::Minus => out.extend(sign_part.clone()),
            Token::Plus => out.push(("plusSign", self.symbol(3).into())),
            Token::Percent => out.push(("percentSign", self.symbol(2).into())),
            Token::Currency => out.push(("currency", symbol.clone())),
        };
        let mut before: Parts = sign_first.into_iter().collect();
        affixes.before.into_iter().for_each(|t| part(t, &mut before));
        p.before.splice(0..0, before);
        affixes.after.into_iter().for_each(|t| part(t, &mut p.after));
    }
    fn currency_pattern(&self) -> &str {
        let i = if self.accounting { 3 } else { 2 };
        let usual = self.pattern(i);
        let symbol = self.currency_symbol();
        let next = if usual.trim_start_matches('\u{200F}').starts_with('¤') { symbol.chars().last() } else { symbol.chars().next() };
        if next.is_some_and(char::is_alphabetic) { self.pattern(i + 2) } else { usual }
    }
    fn currency_name(&self, category: &str) -> String {
        let key = format!("cur.{}", self.currency);
        let form = self.data.form(&key, category);
        let name = if form.is_empty() { self.data.item(&key, 0) } else { form };
        if name.is_empty() { self.currency.clone() } else { name.into() }
    }
    fn unit_pattern(&self, category: &str) -> String {
        let key = |unit: &str| format!("u.{}.{unit}", self.unit_display);
        let whole = self.data.form(&key(&self.unit), category);
        if !whole.is_empty() {
            return whole.into();
        }
        let Some((unit, per)) = self.unit.split_once("-per-") else { return "{0}".into() };
        let unit = self.data.form(&key(unit), category);
        if let Some(p) = self.data.field(&key(per), "per") {
            return p.replace("{0}", unit);
        }
        let per = self.data.form(&key(per), "one").replace("{0}", "");
        // The unit goes in last, as it has a place for the number.
        self.data.text(&format!("per.{}", self.unit_display)).replace("{1}", per.trim()).replace("{0}", unit)
    }

    pub fn parts(&self, n: &Num) -> Parts {
        let mut p = self.pieces(n);
        p.before.append(&mut p.number);
        p.before.append(&mut p.after);
        p.before
    }

    fn range(&self, ctx: &mut Context, args: &[Value]) -> JsResult<RangeParts> {
        if args.at(0).is_undefined() || args.at(1).is_undefined() {
            return Err(ctx.type_error("Both ends of the range are required"));
        }
        let (x, y) = (Num::from_value(ctx, args.at(0))?, Num::from_value(ctx, args.at(1))?);
        if x == Num::NaN || y == Num::NaN {
            return Err(ctx.range_error("Invalid number"));
        }
        let shared = |p: Parts| p.into_iter().map(|(t, v)| (t, v, "shared"));
        if self.parts(&x) == self.parts(&y) {
            let p = fill(self.symbol(8), "approximatelySign", [self.parts(&x), Vec::new()]);
            return Ok(shared(p).collect());
        }
        let (a, b) = (self.pieces(&x), self.pieces(&y));
        let around = join(&a.before) + &join(&a.after);
        // A single symbol is repeated, all else is only written once.
        let once = a.before == b.before && a.after == b.after && around.chars().count() > 1;
        let mut separator = self.symbol(9).replace("{0}", "").replace("{1}", "");
        if !once && !around.is_empty() && separator.trim() == separator {
            separator = format!(" {separator} ");
        }
        let mut out: RangeParts = Vec::new();
        out.extend(a.before.into_iter().map(|(t, v)| (t, v, if once { "shared" } else { "startRange" })));
        out.extend(a.number.into_iter().map(|(t, v)| (t, v, "startRange")));
        if !once {
            out.extend(a.after.into_iter().map(|(t, v)| (t, v, "startRange")));
        }
        out.push(("literal", separator, "shared"));
        if !once {
            out.extend(b.before.into_iter().map(|(t, v)| (t, v, "endRange")));
        }
        out.extend(b.number.into_iter().map(|(t, v)| (t, v, "endRange")));
        out.extend(b.after.into_iter().map(|(t, v)| (t, v, if once { "shared" } else { "endRange" })));
        Ok(out)
    }

    fn resolved(&self, ctx: &Context) -> Value {
        let s = Value::str;
        let mut list =
            vec![("locale", s(&self.locale)), ("numberingSystem", s(&self.numbers)), ("style", self.style.into())];
        if self.style == "currency" {
            list.extend([
                ("currency", s(&self.currency)),
                ("currencyDisplay", self.currency_display.into()),
                ("currencySign", if self.accounting { "accounting" } else { "standard" }.into()),
            ]);
        }
        if self.style == "unit" {
            list.extend([("unit", s(&self.unit)), ("unitDisplay", self.unit_display.into())]);
        }
        self.digits.list_digits(&mut list);
        list.push(("useGrouping", if self.grouping == "false" { false.into() } else { self.grouping.into() }));
        list.push(("notation", self.notation.into()));
        if self.notation == "compact" {
            list.push(("compactDisplay", self.compact_display.into()));
        }
        list.push(("signDisplay", self.sign.into()));
        self.digits.list_rounding(&mut list);
        record(ctx, list)
    }
}

pub(super) fn init(ctx: &mut Context, intl: &Object) {
    let ctor: NativeCtor = |ctx, a, nt| {
        let f = NumberFormat::new(ctx, a.at(0), a.at(1))?;
        instance(ctx, nt, I::IntlNumberFormatP, f)
    };
    let p = class(
        ctx,
        intl,
        "NumberFormat",
        I::IntlNumberFormatP,
        (0, ctor),
        &[
            ("formatToParts", 1, |ctx, t, a| {
                let f = this_host::<NumberFormat>(ctx, t)?;
                let n = Num::from_value(ctx, a.at(0))?;
                Ok(parts_array(ctx, &f.parts(&n)))
            }),
            ("formatRange", 2, |ctx, t, a| {
                let f = this_host::<NumberFormat>(ctx, t)?;
                let p = f.range(ctx, a)?;
                Ok(p.into_iter().map(|p| p.1).collect::<String>().into())
            }),
            ("formatRangeToParts", 2, |ctx, t, a| {
                let f = this_host::<NumberFormat>(ctx, t)?;
                let p = f.range(ctx, a)?;
                Ok(range_array(ctx, p))
            }),
            ("resolvedOptions", 0, |ctx, t, _| Ok(this_host::<NumberFormat>(ctx, t)?.resolved(ctx))),
        ],
    );
    ctx.getter(&p, "format", |ctx, t, _| {
        let f = this_host::<NumberFormat>(ctx, t)?;
        Ok(f.bound.get(ctx, t, 1, |ctx, _, a, d| {
            let f = this_host::<NumberFormat>(ctx, &d[0])?;
            let n = Num::from_value(ctx, a.at(0))?;
            Ok(join(&f.parts(&n)).into())
        }))
    });
}

/// `toLocaleString` of numbers.
pub(in crate::builtins) fn number_to_locale_string(ctx: &mut Context, n: &Value, locales: &Value, opts: &Value) -> JsResult<Value> {
    thread_local! {
        static USUAL: std::cell::OnceCell<NumberFormat> = const { std::cell::OnceCell::new() };
    }
    let num = Num::from_value(ctx, n)?;
    if !locales.is_undefined() || !opts.is_undefined() {
        return Ok(join(&NumberFormat::new(ctx, locales, opts)?.parts(&num)).into());
    }
    let make = || {
        let r = locale::resolve(&[], Vec::new());
        NumberFormat::plain(r.locale, &r.tag, r.data, None, Digits::fraction(0, 3))
    };
    Ok(USUAL.with(|f| join(&f.get_or_init(make).parts(&num))).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(n: f64, opts: &str) -> String {
        let mut ctx = Context::new();
        let o = if opts.is_empty() { Value::Undefined } else { crate::builtins::json::parse_plain(&mut ctx, &opts.into()).unwrap() };
        number_to_locale_string(&mut ctx, &n.into(), &Value::Undefined, &o).unwrap().as_str().unwrap().to_string()
    }

    #[test]
    fn numbers() {
        for (n, o, want) in [
            (1234567.891, "", "1,234,567.891"),
            (-0.0, "", "-0"),
            (0.0005, "", "0.001"),
            (1.005, r#"{"maximumFractionDigits":2}"#, "1.01"),
            (999.5, r#"{"maximumFractionDigits":0}"#, "1,000"),
            (1234.5, r#"{"style":"currency","currency":"USD"}"#, "$1,234.50"),
            (-5.0, r#"{"style":"currency","currency":"USD","currencySign":"accounting"}"#, "($5.00)"),
            (1.0, r#"{"style":"currency","currency":"CHF"}"#, "CHF\u{A0}1.00"),
            (5.0, r#"{"style":"currency","currency":"USD","currencyDisplay":"name"}"#, "5.00 US dollars"),
            (0.256, r#"{"style":"percent"}"#, "26%"),
            (1234.0, r#"{"notation":"compact"}"#, "1.2K"),
            (12345.0, r#"{"notation":"compact"}"#, "12K"),
            (999999.0, r#"{"notation":"compact"}"#, "1M"),
            (1.5e9, r#"{"notation":"compact","compactDisplay":"long"}"#, "1.5 billion"),
            (0.0, r#"{"notation":"compact"}"#, "0"),
            (0.0123, r#"{"notation":"compact"}"#, "0.012"),
            (123456.0, r#"{"notation":"scientific"}"#, "1.235E5"),
            (0.00012, r#"{"notation":"engineering"}"#, "120E-6"),
            (123456.0, r#"{"maximumSignificantDigits":3}"#, "123,000"),
            (1.5, r#"{"minimumSignificantDigits":4}"#, "1.500"),
            (0.0, r#"{"minimumSignificantDigits":3}"#, "0.00"),
            (0.05, r#"{"minimumSignificantDigits":3}"#, "0.0500"),
            (5.0, r#"{"minimumIntegerDigits":2}"#, "05"),
            (1234.0, r#"{"useGrouping":false}"#, "1234"),
            (5.0, r#"{"signDisplay":"always"}"#, "+5"),
            (16.0, r#"{"style":"unit","unit":"kilometer-per-hour"}"#, "16 km/h"),
            (16.0, r#"{"style":"unit","unit":"liter","unitDisplay":"long"}"#, "16 liters"),
            (21.5, r#"{"style":"unit","unit":"celsius"}"#, "21.5°C"),
            (3.0, r#"{"style":"unit","unit":"day"}"#, "3 days"),
        ] {
            assert_eq!(number(n, o), want, "{n} {o}");
        }
    }
}
