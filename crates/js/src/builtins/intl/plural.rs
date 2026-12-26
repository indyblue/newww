//! `Intl.PluralRules`, and the choice of plural forms for all others.

use super::data::Data;
use super::locale::{self, Tag};
use super::number::{Digits, Num, NumberFormat, Rounded};
use super::*;

pub(super) const CATEGORIES: [&str; 6] = ["zero", "one", "two", "few", "many", "other"];

/// The rules of a language: `one:i = 1 and v = 0|few:...`.
pub(super) struct Rules {
    text: String,
    ranges: String,
}

/// What rules look at in a number: digits before the point, those after it with and without zeros at
/// the end, and how many places a compact form moved the point.
struct Operands<'a> {
    integer: u64,
    fraction: &'a str,
    exponent: u32,
}
/// Large numbers keep only their last digits, which is all that rules ask for.
fn small(digits: &str) -> u64 {
    match digits.len().checked_sub(15) {
        Some(more) if digits[..more].bytes().any(|c| c != b'0') => 10u64.pow(15) + digits[more..].parse().unwrap_or(0),
        Some(more) => digits[more..].parse().unwrap_or(0),
        None => digits.parse().unwrap_or(0),
    }
}

impl Operands<'_> {
    /// The value of an operand; None for one that is not an integer.
    fn value(&self, name: &str) -> Option<u64> {
        let without_zeros = self.fraction.trim_end_matches('0');
        Some(match name {
            "n" if !without_zeros.is_empty() => return None,
            "n" | "i" => self.integer,
            "v" => self.fraction.len() as u64,
            "w" => without_zeros.len() as u64,
            "f" => small(self.fraction),
            "t" => small(without_zeros),
            _ => self.exponent as u64,
        })
    }
    /// A relation such as `i % 10 = 2..4,7`.
    fn holds(&self, relation: &str) -> bool {
        let (left, right, equal) = match relation.split_once(" != ") {
            Some((l, r)) => (l, r, false),
            None => relation.split_once(" = ").map_or(("n", "", true), |(l, r)| (l, r, true)),
        };
        let (name, modulus) = left.split_once(" % ").unwrap_or((left, ""));
        let value = self.value(name).map(|v| modulus.parse().map_or(v, |m: u64| v % m));
        let number = |s: &str| s.trim().parse::<u64>().unwrap_or(u64::MAX);
        let found = value.is_some_and(|v| {
            right.split(',').any(|r| match r.split_once("..") {
                Some((a, b)) => (number(a)..=number(b)).contains(&v),
                None => number(r) == v,
            })
        });
        found == equal
    }
}

impl Rules {
    pub fn new(tag: &Tag, ordinal: bool) -> Rules {
        let common = Data::common();
        let language = Data::language(&tag.language);
        let kind = if ordinal { "ordinal" } else { "plural" };
        let text = common.get(&format!("{kind}.{language}-{}", tag.region));
        Rules {
            text: text.unwrap_or(common.text(&format!("{kind}.{language}"))).into(),
            ranges: common.text(&format!("pluralrange.{language}")).into(),
        }
    }
    /// The category of a number as formatted.
    pub fn select(&self, n: &Rounded, exponent: u32) -> &'static str {
        // A compact form such as 1.2M counts as 1200000.
        let moved = (exponent as usize).min(n.fraction.len());
        let digits = format!("{}{}{}", n.integer, &n.fraction[..moved], "0".repeat(exponent as usize - moved));
        let o = Operands { integer: small(&digits), fraction: &n.fraction[moved..], exponent };
        let rule = |r: &str| {
            let (name, conditions) = r.split_once(':')?;
            let holds = conditions.split(" or ").any(|c| c.split(" and ").all(|c| o.holds(c)));
            if holds { CATEGORIES.into_iter().find(|c| *c == name) } else { None }
        };
        self.text.split('|').find_map(rule).unwrap_or("other")
    }
    /// The category of a range between numbers of these categories.
    pub fn range(&self, from: &str, to: &str) -> &'static str {
        let find = |name: &str| CATEGORIES.into_iter().find(|c| *c == name);
        let special = self.ranges.split('|').find_map(|r| r.strip_prefix(from)?.strip_prefix('-')?.strip_prefix(to)?.strip_prefix('-'));
        special.and_then(find).or_else(|| find(to)).unwrap_or("other")
    }
    fn categories(&self) -> Vec<&'static str> {
        let has = |c: &str| c == "other" || self.text.split('|').any(|r| r.split(':').next() == Some(c));
        CATEGORIES.into_iter().filter(|c| has(c)).collect()
    }
}

struct PluralRules {
    ordinal: bool,
    /// The number format whose results the categories are for.
    number: NumberFormat,
}
impl Host for PluralRules {}

pub(super) fn init(ctx: &mut Context, intl: &Object) {
    let ctor: NativeCtor = |ctx, a, nt| {
        require_new(ctx, nt)?;
        let list = locale::locale_list(ctx, a.at(0))?;
        let o = options(ctx, a.at(1))?;
        locale::matcher(ctx, &o)?;
        let ordinal = choice(ctx, &o, "type", &["cardinal", "ordinal"], "cardinal")? == "ordinal";
        let notation = choice(ctx, &o, "notation", &["standard", "scientific", "engineering", "compact"], "standard")?;
        let compact_display = choice(ctx, &o, "compactDisplay", &["short", "long"], "short")?;
        let digits = Digits::read(ctx, &o, (0, 3), notation == "compact")?;
        let r = locale::resolve(&list, Vec::new());
        let mut number = NumberFormat::plain(r.locale, &r.tag, r.data, None, digits);
        (number.notation, number.compact_display, number.rules) = (notation, compact_display, Rules::new(&r.tag, ordinal));
        instance(ctx, nt, I::IntlPluralRulesP, PluralRules { ordinal, number })
    };
    class(
        ctx,
        intl,
        "PluralRules",
        I::IntlPluralRulesP,
        (0, ctor),
        &[
            ("select", 1, |ctx, t, a| {
                let p = this_host::<PluralRules>(ctx, t)?;
                Ok(p.number.category(&Num::from_value(ctx, a.at(0))?).into())
            }),
            ("selectRange", 2, |ctx, t, a| {
                let p = this_host::<PluralRules>(ctx, t)?;
                if a.at(0).is_undefined() || a.at(1).is_undefined() {
                    return Err(ctx.type_error("Both ends of the range are required"));
                }
                let (x, y) = (Num::from_value(ctx, a.at(0))?, Num::from_value(ctx, a.at(1))?);
                if matches!(x, Num::NaN) || matches!(y, Num::NaN) {
                    return Err(ctx.range_error("Invalid number"));
                }
                Ok(p.number.rules.range(p.number.category(&x), p.number.category(&y)).into())
            }),
            ("resolvedOptions", 0, |ctx, t, _| {
                let p = this_host::<PluralRules>(ctx, t)?;
                let mut list = vec![
                    ("locale", p.number.locale.as_str().into()),
                    ("type", if p.ordinal { "ordinal" } else { "cardinal" }.into()),
                    ("notation", p.number.notation.into()),
                ];
                if p.number.notation == "compact" {
                    list.push(("compactDisplay", p.number.compact_display.into()));
                }
                p.number.digits.list_digits(&mut list);
                let names = p.number.rules.categories().into_iter().map(Value::from).collect();
                list.push(("pluralCategories", ctx.new_array(names).into()));
                p.number.digits.list_rounding(&mut list);
                Ok(record(ctx, list))
            }),
        ],
    );
}
