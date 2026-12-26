//! CSS counters, quotes, and list marker text.

use crate::boxes::{Bullet, Kind};
use nw_dom::style::ComputedStyle;
use nw_dom::values::{ContentItem, Display, ListStyleType, Quotes, Str};
use nw_dom::Element;
use rustc_hash::FxHashMap;
use std::rc::Rc;

#[derive(Default)]
pub(crate) struct Counters {
    depth: u32,
    /// Innermost scope last: (depth of the element that created it, value).
    scopes: FxHashMap<Str, Vec<(u32, i32)>>,
    quotes: usize,
    /// Step per list item for each open list (`-1` for `reversed`).
    steps: Vec<(u32, i32)>,
}

impl Counters {
    fn reset(&mut self, name: &Str, value: i32) {
        let d = self.depth;
        let s = self.scopes.entry(name.clone()).or_default();
        while s.last().is_some_and(|l| l.0 >= d) {
            s.pop();
        }
        s.push((d, value));
    }
    fn top(&mut self, name: &Str) -> &mut i32 {
        let d = self.depth;
        let s = self.scopes.entry(name.clone()).or_default();
        if s.is_empty() {
            s.push((d, 0));
        }
        &mut s.last_mut().unwrap().1
    }

    /// Whether [`Counters::enter`] does anything for this element.
    pub fn changed_by(el: &Element, style: &ComputedStyle) -> bool {
        style.layout.display == Display::ListItem || matches!(&**el.local_name(), "ol" | "ul" | "menu" | "li") || Self::set_by(style)
    }

    pub fn set_by(style: &ComputedStyle) -> bool {
        let m = &style.misc;
        !(m.counter_reset.is_empty() && m.counter_increment.is_empty() && m.counter_set.is_empty())
    }

    /// Apply an element's counter properties. Pair with [`Counters::leave`].
    pub fn enter(&mut self, el: &Element, style: &ComputedStyle) {
        self.depth += 1;
        if !Self::changed_by(el, style) {
            return;
        }
        let li: Str = "list-item".into();
        if el.is("ol") || el.is("ul") || el.is("menu") {
            let start = el.attr("start").and_then(|s| s.trim().parse::<i32>().ok());
            let rev = el.has_attr("reversed");
            self.reset(&li, start.map_or(0, |s| if rev { s + 1 } else { s - 1 }));
            self.steps.push((self.depth, if rev { -1 } else { 1 }));
        }
        self.apply(style, true);
        if style.layout.display == Display::ListItem && !style.misc.counter_increment.iter().any(|c| c.name == li) {
            let step = self.steps.last().map_or(1, |s| s.1);
            *self.top(&li) += step;
        }
        if el.is("li")
            && let Some(v) = el.attr("value").and_then(|s| s.trim().parse::<i32>().ok())
        {
            *self.top(&li) = v;
        }
    }

    pub fn enter_pseudo(&mut self, style: &ComputedStyle) {
        self.depth += 1;
        self.apply(style, false);
    }

    fn apply(&mut self, style: &ComputedStyle, _element: bool) {
        let m = &style.misc;
        for c in m.counter_reset.iter() {
            self.reset(&c.name, c.value);
        }
        for c in m.counter_increment.iter() {
            *self.top(&c.name) += c.value;
        }
        for c in m.counter_set.iter() {
            *self.top(&c.name) = c.value;
        }
    }

    /// Counters created by children go out of scope; the element's own stay for its siblings.
    pub fn leave(&mut self) {
        let d = self.depth;
        for s in self.scopes.values_mut() {
            while s.last().is_some_and(|l| l.0 > d) {
                s.pop();
            }
        }
        while self.steps.last().is_some_and(|s| s.0 >= d) {
            self.steps.pop();
        }
        self.depth -= 1;
    }

    pub fn list_item(&mut self) -> i32 {
        *self.top(&"list-item".into())
    }

    pub fn content_text(&mut self, item: &ContentItem, style: &ComputedStyle, parent: &Rc<ComputedStyle>) -> String {
        let _ = parent;
        match item {
            ContentItem::String(s) => s.to_string(),
            ContentItem::Attr { fallback, .. } => fallback.to_string(),
            ContentItem::Image(_) => String::new(),
            ContentItem::Counter { name, style } => format(style, *self.top(name)),
            ContentItem::Counters { name, separator, style } => {
                self.top(name);
                let all: Vec<_> = self.scopes[name].iter().map(|v| format(style, v.1)).collect();
                all.join(separator)
            }
            ContentItem::OpenQuote => {
                self.quotes += 1;
                quote(&style.inherited.quotes, self.quotes - 1, true)
            }
            ContentItem::CloseQuote => {
                self.quotes = self.quotes.saturating_sub(1);
                quote(&style.inherited.quotes, self.quotes, false)
            }
            ContentItem::NoOpenQuote => {
                self.quotes += 1;
                String::new()
            }
            ContentItem::NoCloseQuote => {
                self.quotes = self.quotes.saturating_sub(1);
                String::new()
            }
        }
    }
}

fn quote(q: &Quotes, depth: usize, open: bool) -> String {
    match q {
        Quotes::None => String::new(),
        Quotes::Auto => match (depth % 2, open) {
            (0, true) => "\u{201c}",
            (0, false) => "\u{201d}",
            (_, true) => "\u{2018}",
            (_, false) => "\u{2019}",
        }
        .into(),
        Quotes::Pairs(p) => match p.get(depth.min(p.len().wrapping_sub(1))) {
            Some((o, c)) => if open { o } else { c }.to_string(),
            None => String::new(),
        },
    }
}

/// Marker box content for a list item, `None` for `list-style-type: none`.
pub(crate) fn marker(t: &ListStyleType, value: i32) -> Option<Kind> {
    Some(match t {
        ListStyleType::None => return None,
        ListStyleType::Disc => Kind::Bullet(Bullet::Disc),
        ListStyleType::String(s) => Kind::Text(s.clone()),
        ListStyleType::Named(n) => match &**n {
            "circle" => Kind::Bullet(Bullet::Circle),
            "square" => Kind::Bullet(Bullet::Square),
            "disclosure-closed" => Kind::Bullet(Bullet::Closed),
            "disclosure-open" => Kind::Bullet(Bullet::Open),
            n if n.starts_with("cjk") || n.contains("hiragana") || n.contains("katakana") => {
                Kind::Text(std::format!("{}、", format(t, value)).into())
            }
            _ => Kind::Text(std::format!("{}.\u{a0}", format(t, value)).into()),
        },
    })
}

fn alphabetic(mut v: i32, first: char, count: u32) -> Option<String> {
    let mut out = Vec::new();
    while v > 0 {
        v -= 1;
        out.push(char::from_u32(first as u32 + v as u32 % count)?);
        v /= count as i32;
    }
    out.reverse();
    (!out.is_empty()).then(|| out.into_iter().collect())
}

fn letters(mut v: i32, set: &[char]) -> Option<String> {
    let mut out = Vec::new();
    while v > 0 {
        v -= 1;
        out.push(set[v as usize % set.len()]);
        v /= set.len() as i32;
    }
    out.reverse();
    (!out.is_empty()).then(|| out.into_iter().collect())
}

fn roman(mut v: i32) -> Option<String> {
    if !(1..4000).contains(&v) {
        return None;
    }
    let mut s = String::new();
    for (n, r) in [
        (1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i"),
    ] {
        while v >= n {
            s.push_str(r);
            v -= n;
        }
    }
    Some(s)
}

fn digits(v: i32, zero: char) -> String {
    v.to_string().chars().map(|c| c.to_digit(10).and_then(|d| char::from_u32(zero as u32 + d)).unwrap_or(c)).collect()
}

/// A counter value in a named style, without prefix or suffix.
pub(crate) fn format(t: &ListStyleType, v: i32) -> String {
    let name = match t {
        ListStyleType::None => return String::new(),
        ListStyleType::Disc => return "\u{2022}".into(),
        ListStyleType::String(s) => return s.to_string(),
        ListStyleType::Named(n) => &**n,
    };
    let hira: Vec<char>;
    let special = match name {
        "circle" => Some("\u{25e6}".into()),
        "square" => Some("\u{25aa}".into()),
        "disclosure-closed" => Some("\u{25b8}".into()),
        "disclosure-open" => Some("\u{25be}".into()),
        "decimal-leading-zero" => Some(if v < 0 { format!("-{:02}", -v) } else { format!("{v:02}") }),
        "lower-alpha" | "lower-latin" => alphabetic(v, 'a', 26),
        "upper-alpha" | "upper-latin" => alphabetic(v, 'A', 26),
        "lower-roman" => roman(v),
        "upper-roman" => roman(v).map(|s| s.to_uppercase()),
        "lower-greek" => letters(v, &"αβγδεζηθικλμνξοπρστυφχψω".chars().collect::<Vec<_>>()),
        "arabic-indic" => Some(digits(v, '٠')),
        "persian" => Some(digits(v, '۰')),
        "devanagari" => Some(digits(v, '०')),
        "bengali" => Some(digits(v, '০')),
        "thai" => Some(digits(v, '๐')),
        "fullwidth-decimal" => Some(digits(v, '0')),
        "cjk-decimal" => Some(v.to_string().chars().map(|c| c.to_digit(10).map_or(c, |d| "〇一二三四五六七八九".chars().nth(d as usize).unwrap())).collect()),
        "cjk-ideographic" | "trad-chinese-informal" | "simp-chinese-informal" | "japanese-informal" => cjk(v),
        "hiragana" => {
            hira = "あいうえおかきくけこさしすせそたちつてとなにぬねのはひふへほまみむめもやゆよらりるれろわゐゑをん".chars().collect();
            letters(v, &hira)
        }
        "katakana" => {
            hira = "アイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワヰヱヲン".chars().collect();
            letters(v, &hira)
        }
        _ => None,
    };
    special.unwrap_or_else(|| v.to_string())
}

fn cjk(v: i32) -> Option<String> {
    if !(0..10000).contains(&v) {
        return None;
    }
    let d: Vec<char> = "零一二三四五六七八九".chars().collect();
    if v == 0 {
        return Some("零".into());
    }
    let (mut out, mut gap) = (String::new(), false);
    for (unit, name) in [(1000, "千"), (100, "百"), (10, "十"), (1, "")] {
        let n = v / unit % 10;
        if n == 0 {
            gap = !out.is_empty();
            continue;
        }
        if std::mem::take(&mut gap) {
            out.push('零');
        }
        if !(unit == 10 && n == 1 && out.is_empty()) {
            out.push(d[n as usize]);
        }
        out.push_str(name);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styles() {
        let f = |n: &str, v| format(&ListStyleType::Named(n.into()), v);
        assert_eq!(f("lower-alpha", 28), "ab");
        assert_eq!(f("upper-roman", 1994), "MCMXCIV");
        assert_eq!(f("decimal", -3), "-3");
        assert_eq!(f("lower-roman", 0), "0");
        assert_eq!(f("cjk-ideographic", 105), "一百零五");
        assert_eq!(f("cjk-ideographic", 12), "十二");
    }
}
