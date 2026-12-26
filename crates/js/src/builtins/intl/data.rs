//! Data of locales from CLDR, made by `tools/locales.js` and unpacked when a locale is first used.
//! It consists of lines `key value`. In the files of locales the keys are left out: they are the same
//! for all, and in a file of their own.

use super::locale::Tag;
use rustc_hash::FxHashMap;
use super::skeleton::Candidate;
use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

macro_rules! files {
    ($($name:literal)*) => { &[$(($name, include_bytes!(concat!("data/", $name, ".z")))),*] };
}
#[rustfmt::skip]
const FILES: &[(&str, &[u8])] = files![
    "common" "root" "ar" "ar-EG" "bg" "bn" "ca" "cs" "da" "de" "de-AT" "de-CH" "el" "en" "en-001" "en-AU" "en-CA"
    "en-GB" "en-IE" "en-IN" "en-NZ" "en-ZA" "es" "es-419" "es-AR" "es-MX" "es-US" "et" "fa" "fi" "fr" "fr-CA" "fr-CH"
    "he" "hi" "hr" "hu" "id" "is" "it" "ja" "ko" "lt" "lv" "ms" "nl" "no" "pl" "pt" "pt-PT" "ro" "ru" "sk" "sl" "sr"
    "sr-Latn" "sv" "th" "tr" "uk" "vi" "zh" "zh-Hant" "zh-Hant-HK"
];

fn unpack(packed: &[u8]) -> String {
    let bytes = miniz_oxide::inflate::decompress_to_vec(packed).unwrap_or_default();
    String::from_utf8(bytes).unwrap_or_default()
}

pub(super) struct Data {
    text: String,
    /// Where each line starts, where its value does and where it ends, sorted by key.
    lines: Vec<[u32; 3]>,
    parent: Option<Rc<Data>>,
    /// Date patterns, once parsed.
    pub patterns: OnceCell<Vec<Candidate>>,
}

impl Data {
    fn named(name: &'static str, packed: &[u8]) -> Rc<Data> {
        thread_local! {
            static LOADED: RefCell<FxHashMap<&'static str, Rc<Data>>> = RefCell::default();
        }
        if let Some(d) = LOADED.with_borrow(|l| l.get(name).cloned()) {
            return d;
        }
        let mut text = unpack(packed);
        if name != "common" {
            let keys = unpack(include_bytes!("data/keys.z"));
            let both = keys.lines().zip(text.lines()).filter(|(_, value)| !value.is_empty());
            text = both.flat_map(|(key, value)| [key, " ", value, "\n"]).collect();
        }
        let mut lines = Vec::new();
        let mut at = 0;
        for line in text.split_inclusive('\n') {
            let value = line.find(' ').unwrap_or(0) + 1;
            lines.push([at, at + value as u32, at + line.len() as u32 - 1]);
            at += line.len() as u32;
        }
        let mut data = Data { text, lines, parent: None, patterns: OnceCell::new() };
        data.parent = match name {
            "common" | "root" => None,
            _ => Some(Data::find(match data.get("parent") {
                Some(p) => p,
                None => name.split_once('-').map_or("root", |n| n.0),
            })),
        };
        let data = Rc::new(data);
        LOADED.with_borrow_mut(|l| l.insert(name, data.clone()));
        data
    }
    fn exact(name: &str) -> Option<Rc<Data>> {
        FILES.iter().find(|f| f.0 == name).map(|f| Data::named(f.0, f.1))
    }
    /// What belongs to no locale.
    pub fn common() -> Rc<Data> {
        Data::exact("common").expect("is in the list")
    }
    /// The only one that names all regions and currencies.
    pub fn english() -> Rc<Data> {
        Data::exact("en").expect("is in the list")
    }
    /// The closest there is to a locale.
    fn find(name: &str) -> Rc<Data> {
        if let Some(d) = Data::exact(name) {
            return d;
        }
        let up = Data::common().get(&format!("up.{name}")).map(String::from);
        Data::find(&up.unwrap_or_else(|| name.rsplit_once('-').map_or("root", |n| n.0).into()))
    }
    /// The language as the names of the data have it.
    pub fn language(l: &str) -> &str {
        if matches!(l, "nb" | "nn") { "no" } else { l }
    }
    pub fn knows(language: &str) -> bool {
        !matches!(language, "root" | "common") && FILES.iter().any(|f| f.0 == Data::language(language))
    }
    pub fn of(tag: &Tag) -> Rc<Data> {
        if !Data::knows(&tag.language) {
            return Data::english();
        }
        let mut name = Data::language(&tag.language).to_string();
        let usual = tag.with(&tag.language, "", "").maximize().script;
        let script = tag.maximize().script;
        for part in [if script == usual { "" } else { &script }, &tag.region] {
            if !part.is_empty() {
                name += &format!("-{part}");
            }
        }
        Data::find(&name)
    }

    fn own(&self, key: &str) -> Option<&str> {
        let part = |a: u32, b: u32| &self.text[a as usize..b as usize];
        let i = self.lines.binary_search_by(|&[at, value, _]| part(at, value - 1).cmp(key)).ok()?;
        Some(part(self.lines[i][1], self.lines[i][2]))
    }
    /// The value of a key, here or in a parent.
    pub fn get(&self, key: &str) -> Option<&str> {
        let mut d = Some(self);
        while let Some(data) = d {
            if let Some(v) = data.own(key) {
                return Some(v);
            }
            d = data.parent.as_deref();
        }
        // Keys that would have the same value as another one are left out.
        if key.contains("narrow") {
            return self.get(&key.replacen("narrow", "short", 1));
        }
        match key.split_once(".s.") {
            Some((kind @ ("mon" | "day"), width)) => self.get(&format!("{kind}.f.{width}")),
            _ => None,
        }
    }
    /// The value of a key, or nothing.
    pub fn text(&self, key: &str) -> &str {
        self.get(key).unwrap_or("")
    }
    /// One part of a list.
    pub fn item(&self, key: &str, i: usize) -> &str {
        self.text(key).split('|').nth(i).unwrap_or("")
    }
    /// The value of `name` in a list of `name=value`.
    pub fn field(&self, key: &str, name: &str) -> Option<&str> {
        self.text(key).split('|').find_map(|f| f.strip_prefix(name)?.strip_prefix('='))
    }
    /// The form of a text for a plural category.
    pub fn form(&self, key: &str, category: &str) -> &str {
        self.field(key, category).or_else(|| self.field(key, "other")).unwrap_or("")
    }
    /// A symbol of a numbering system: decimal, group, percent, plus, minus, exponential, infinity, NaN,
    /// then the patterns for approximations and ranges.
    pub fn symbol(&self, numbers: &str, i: usize) -> &str {
        let own = format!("sym.{numbers}");
        self.item(if self.get(&own).is_some() { &own } else { "sym.latn" }, i)
    }
    pub fn keys<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = &'a str> {
        self.lines.iter().filter_map(move |&[at, value, _]| self.text[at as usize..value as usize - 1].strip_prefix(prefix))
    }
    /// The keys with a prefix here and in all parents.
    pub fn all_keys(&self, prefix: &str) -> Vec<String> {
        let mut list: Vec<String> = self.keys(prefix).map(String::from).collect();
        if let Some(p) = &self.parent {
            list.extend(p.all_keys(prefix));
        }
        list.sort_unstable();
        list.dedup();
        list
    }
}
