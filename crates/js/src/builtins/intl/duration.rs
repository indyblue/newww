//! `Intl.DurationFormat`.

use super::data::Data;
use super::list::ListFormat;
use super::locale::{Resolved, Tag};
use super::number::{Digits, Num, NumberFormat};
use super::relative::parts_with_unit;
use super::*;
use crate::builtins::temporal::{Rounding, duration_record};

/// Units with the names of the options for them. Those from `hours` on can be shown as `1:02:03`.
const UNITS: [(&str, &str, &str); 10] = [
    ("years", "yearsDisplay", "year"),
    ("months", "monthsDisplay", "month"),
    ("weeks", "weeksDisplay", "week"),
    ("days", "daysDisplay", "day"),
    ("hours", "hoursDisplay", "hour"),
    ("minutes", "minutesDisplay", "minute"),
    ("seconds", "secondsDisplay", "second"),
    ("milliseconds", "millisecondsDisplay", "millisecond"),
    ("microseconds", "microsecondsDisplay", "microsecond"),
    ("nanoseconds", "nanosecondsDisplay", "nanosecond"),
];
const HOURS: usize = 4;
const MINUTES: usize = 5;
const SECONDS: usize = 6;
const NANOSECONDS: usize = 9;

#[derive(Clone, Copy)]
struct UnitStyle {
    /// "long", "short", "narrow", "numeric", "2-digit" or "fractional".
    style: &'static str,
    /// Also if it is zero.
    always: bool,
}

struct DurationFormat {
    locale: String,
    tag: Tag,
    data: Rc<Data>,
    numbers: String,
    style: &'static str,
    units: [UnitStyle; 10],
    fractional_digits: Option<u32>,
}
impl Host for DurationFormat {}

/// Parts, each with the unit it is of, if any.
type UnitParts = Vec<(&'static str, String, &'static str)>;

fn is_numeric(style: &str) -> bool {
    matches!(style, "numeric" | "2-digit")
}

impl DurationFormat {
    fn new(ctx: &mut Context, locales: &Value, opts: &Value) -> JsResult<DurationFormat> {
        let list = locale::locale_list(ctx, locales)?;
        let o = options_object(ctx, opts)?;
        locale::matcher(ctx, &o)?;
        let wish = numbers_wish(ctx, &o)?;
        let Resolved { locale, data, tag, values } = locale::resolve(&list, vec![wish]);
        let style = choice(ctx, &o, "style", &["long", "short", "narrow", "digital"], "short")?;
        let mut units = [UnitStyle { style: "", always: false }; 10];
        let mut previous = "";
        for (i, (name, display, _)) in UNITS.into_iter().enumerate() {
            let allowed = match i {
                0..HOURS => &["long", "short", "narrow"][..],
                HOURS..=SECONDS => &["long", "short", "narrow", "numeric", "2-digit"],
                _ => &["long", "short", "narrow", "numeric"],
            };
            let given = pick(ctx, &o, name, allowed)?;
            let after_number = is_numeric(previous) || previous == "fractional";
            let clock = (HOURS..=SECONDS).contains(&i);
            let mut always = given.is_some();
            let mut unit = given.unwrap_or_else(|| match style {
                "digital" => {
                    always = clock;
                    if i < HOURS { "short" } else { "numeric" }
                }
                _ if after_number => {
                    always = i == MINUTES || i == SECONDS;
                    "numeric"
                }
                style => style,
            });
            if unit == "numeric" && i > SECONDS {
                (unit, always) = ("fractional", false);
            }
            always = choice(ctx, &o, display, &["auto", "always"], if always { "always" } else { "auto" })? == "always";
            let wrong = always && unit == "fractional"
                || previous == "fractional" && unit != "fractional"
                || is_numeric(previous) && !is_numeric(unit) && unit != "fractional";
            if wrong {
                return Err(ctx.range_error(&format!("Invalid option {name} after the units before it")));
            }
            if (i == MINUTES || i == SECONDS) && is_numeric(previous) {
                unit = "2-digit";
            }
            units[i] = UnitStyle { style: unit, always };
            if i >= HOURS {
                previous = unit;
            }
        }
        let fractional_digits = number_option(ctx, &o, "fractionalDigits", 0, 9)?;
        let numbers = values.into_iter().next().flatten().unwrap_or_else(|| tag.digits(&data));
        Ok(DurationFormat { locale, tag, data, numbers, style, units, fractional_digits })
    }

    fn number(&self, digits: Digits) -> NumberFormat {
        NumberFormat::plain(self.locale.clone(), &self.tag, self.data.clone(), Some(self.numbers.clone()), digits)
    }
    /// A unit with the smaller ones as its fraction.
    fn with_fraction(&self, d: &[f64; 10], unit: usize) -> (Num, Digits) {
        let mut ns = 0i128;
        for v in &d[unit..] {
            ns = ns * 1000 + *v as i128;
        }
        let places = 3 * (NANOSECONDS - unit);
        let digits = Digits { mode: Rounding::Trunc, ..Digits::fraction(self.fractional_digits.unwrap_or(0), self.fractional_digits.unwrap_or(9)) };
        let text = format!("{:0>width$}", ns.abs(), width = places + 1);
        let (integer, fraction) = text.split_at(text.len() - places);
        let sign = if ns < 0 { "-" } else { "" };
        (Num::parse(&format!("{sign}{integer}.{fraction}")).unwrap_or(Num::NaN), digits)
    }

    fn parts(&self, d: &[f64; 10]) -> UnitParts {
        let negative = d.iter().any(|v| *v < 0.0);
        let mut sign = "auto";
        let mut items: Vec<UnitParts> = Vec::new();
        for (i, (_, _, name)) in UNITS.into_iter().enumerate() {
            let UnitStyle { style, always } = self.units[i];
            if is_numeric(style) {
                items.push(self.clock(d, i, sign));
                break;
            }
            let joined = i >= SECONDS && self.units.get(i + 1).is_some_and(|u| u.style == "fractional");
            let (n, digits) = if joined { self.with_fraction(d, i) } else { (Num::new(d[i]), Digits::fraction(0, 0)) };
            let zero = matches!(&n, Num::Finite(_, d) if d.is_zero());
            if always || !zero {
                let mut f = self.number(digits);
                (f.style, f.unit, f.unit_display, f.sign) = ("unit", name.into(), style, sign);
                let n = if zero && negative && sign == "auto" { Num::new(-0.0) } else { n };
                sign = "never";
                items.push(f.parts(&n).into_iter().map(|(t, v)| (t, v, name)).collect());
            }
            if joined {
                break;
            }
        }
        items.retain(|i| !i.is_empty());
        // Lists know nothing of units, so they get numbers for the items.
        let style = if self.style == "digital" { "short" } else { self.style };
        let list = ListFormat::units(self.locale.clone(), self.data.clone(), style);
        let joined = list.join((0..items.len()).map(|i| vec![("element", i.to_string())]).collect());
        let mut out = Vec::new();
        for (ty, text) in joined {
            match text.parse::<usize>() {
                Ok(i) if ty == "element" => out.append(&mut items[i]),
                _ => out.push((ty, text, "")),
            }
        }
        out
    }

    /// Hours, minutes and seconds such as `1:02:03`, from the unit `first` on.
    fn clock(&self, d: &[f64; 10], first: usize, mut sign: &'static str) -> UnitParts {
        let negative = d.iter().any(|v| *v < 0.0);
        let (seconds, fraction) = self.with_fraction(d, SECONDS);
        let shown = |i: usize| i >= first && (d[i] != 0.0 || self.units[i].always);
        let hours = shown(HOURS);
        let has_seconds = !matches!(&seconds, Num::Finite(_, d) if d.is_zero()) || self.units[SECONDS].always;
        let minutes = first <= MINUTES && (hours && has_seconds || shown(MINUTES));
        let mut out: UnitParts = Vec::new();
        let whole = Digits::fraction(0, 0);
        let units = [
            (hours, HOURS, Num::new(d[HOURS]), whole.clone()),
            (minutes, MINUTES, Num::new(d[MINUTES]), whole),
            (has_seconds, SECONDS, seconds, fraction),
        ];
        for (shown, i, n, mut digits) in units {
            if !shown {
                continue;
            }
            if !out.is_empty() {
                out.push(("literal", ":".into(), ""));
            }
            if self.units[i].style == "2-digit" {
                digits.min_int = 2;
            }
            let mut f = self.number(digits);
            (f.grouping, f.sign) = ("false", sign);
            let zero = matches!(&n, Num::Finite(_, d) if d.is_zero());
            let n = if zero && negative && sign == "auto" { Num::new(-0.0) } else { n };
            sign = "never";
            out.extend(f.parts(&n).into_iter().map(|(t, v)| (t, v, UNITS[i].2)));
        }
        out
    }
}

pub(in crate::builtins) fn duration_to_locale_string(ctx: &mut Context, d: &Value, locales: &Value, opts: &Value) -> JsResult<Value> {
    let f = DurationFormat::new(ctx, locales, opts)?;
    let d = duration_record(ctx, d)?;
    Ok(f.parts(&d).into_iter().map(|p| p.1).collect::<String>().into())
}

pub(super) fn init(ctx: &mut Context, intl: &Object) {
    let ctor: NativeCtor = |ctx, a, nt| {
        require_new(ctx, nt)?;
        let f = DurationFormat::new(ctx, a.at(0), a.at(1))?;
        instance(ctx, nt, I::IntlDurationFormatP, f)
    };
    class(
        ctx,
        intl,
        "DurationFormat",
        I::IntlDurationFormatP,
        (0, ctor),
        &[
            ("format", 1, |ctx, t, a| {
                let f = this_host::<DurationFormat>(ctx, t)?;
                let d = duration_record(ctx, a.at(0))?;
                Ok(f.parts(&d).into_iter().map(|p| p.1).collect::<String>().into())
            }),
            ("formatToParts", 1, |ctx, t, a| {
                let f = this_host::<DurationFormat>(ctx, t)?;
                let d = duration_record(ctx, a.at(0))?;
                Ok(parts_with_unit(ctx, f.parts(&d).into_iter()))
            }),
            ("resolvedOptions", 0, |ctx, t, _| {
                let f = this_host::<DurationFormat>(ctx, t)?;
                let mut list = vec![
                    ("locale", f.locale.as_str().into()),
                    ("numberingSystem", f.numbers.as_str().into()),
                    ("style", f.style.into()),
                ];
                for ((name, display, _), u) in UNITS.into_iter().zip(&f.units) {
                    list.push((name, if u.style == "fractional" { "numeric" } else { u.style }.into()));
                    list.push((display, if u.always { "always" } else { "auto" }.into()));
                }
                list.extend(f.fractional_digits.map(|n| ("fractionalDigits", n.into())));
                Ok(record(ctx, list))
            }),
        ],
    );
}
