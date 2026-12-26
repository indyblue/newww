//! Language tags: their grammar and canonical form (UTS 35), the choice of a locale, `Intl.Locale`.

use super::data::Data;
use super::*;
use crate::builtins::tz;
use std::sync::OnceLock;

/// A parsed language tag in canonical form. Parts that are missing are empty.
#[derive(Clone, Default, PartialEq, Debug)]
pub(super) struct Tag {
    pub language: String,
    pub script: String,
    pub region: String,
    pub variants: Vec<String>,
    /// Extensions other than `u`, sorted.
    extensions: Vec<String>,
    attributes: Vec<String>,
    /// Those of the extension `u`, sorted.
    keywords: Vec<(String, String)>,
    private: String,
}

fn is_alpha(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_alphabetic())
}
fn is_alnum(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_alphanumeric())
}
pub(super) fn is_language(s: &str) -> bool {
    is_alpha(s, 2, 3) || is_alpha(s, 5, 8)
}
pub(super) fn is_script(s: &str) -> bool {
    is_alpha(s, 4, 4)
}
pub(super) fn is_region(s: &str) -> bool {
    is_alpha(s, 2, 2) || s.len() == 3 && s.bytes().all(|c| c.is_ascii_digit())
}
fn is_variant(s: &str) -> bool {
    is_alnum(s, 5, 8) || is_alnum(s, 4, 4) && s.as_bytes()[0].is_ascii_digit()
}
/// A value of the extension `u`, or one of `Intl`'s options that end up in it.
pub(super) fn is_type(s: &str) -> bool {
    s.split('-').all(|p| is_alnum(p, 3, 8))
}
fn title(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    lower[..1].to_ascii_uppercase() + &lower[1..]
}

type Parts<'a> = std::iter::Peekable<std::str::Split<'a, char>>;

impl Tag {
    /// Parses a Unicode BCP 47 locale identifier.
    pub fn parse(s: &str) -> Option<Tag> {
        if !s.is_ascii() {
            return None;
        }
        let mut parts = s.split('-').peekable();
        let mut tag = Tag::parse_language(&mut parts)?;
        let mut seen = Vec::new();
        while let Some(p) = parts.next() {
            let singleton = p.to_ascii_lowercase();
            if !is_alnum(p, 1, 1) || seen.contains(&singleton) {
                return None;
            }
            match singleton.as_str() {
                "x" => {
                    let rest: Vec<_> = parts.by_ref().collect();
                    if rest.is_empty() || !rest.iter().all(|p| is_alnum(p, 1, 8)) {
                        return None;
                    }
                    tag.private = format!("x-{}", rest.join("-").to_ascii_lowercase());
                }
                "u" => tag.parse_unicode(&mut parts)?,
                "t" => tag.extensions.push(Tag::parse_transform(&mut parts)?),
                _ => {
                    let list = take(&mut parts, |p| is_alnum(p, 2, 8));
                    if list.is_empty() {
                        return None;
                    }
                    tag.extensions.push(format!("{singleton}-{}", list.join("-")));
                }
            }
            seen.push(singleton);
        }
        tag.extensions.sort();
        Some(tag)
    }

    /// The part before all extensions.
    fn parse_language(parts: &mut Parts) -> Option<Tag> {
        let mut tag = Tag { language: parts.next().filter(|p| is_language(p))?.to_ascii_lowercase(), ..Tag::default() };
        if let Some(s) = parts.next_if(|p| is_script(p)) {
            tag.script = title(s);
        }
        if let Some(r) = parts.next_if(|p| is_region(p)) {
            tag.region = r.to_ascii_uppercase();
        }
        tag.variants = take(parts, is_variant);
        tag.sort_variants()?;
        tag.replace_aliases();
        Some(tag)
    }
    /// Fails if there are duplicates.
    fn sort_variants(&mut self) -> Option<()> {
        self.variants.sort();
        self.variants.is_sorted_by(|a, b| a < b).then_some(())
    }

    fn replace_aliases(&mut self) {
        let common = Data::common();
        for _ in 0..4 {
            // The parts of a tag that together mean something else.
            let l = &self.language;
            let variants = self.variants.iter().flat_map(|v| [(format!("{l}-{v}"), vec![v.clone()]), (format!("und-{v}"), vec![v.clone()])]);
            let keys = variants.chain([
                (format!("und-{}", self.variants.join("-")), self.variants.clone()),
                (format!("{l}-{}", self.region), vec![self.region.clone()]),
                (l.clone(), Vec::new()),
            ]);
            let Some((to, used)) = keys.into_iter().find_map(|(k, v)| Some((common.get(&format!("language.{k}"))?, v))) else { break };
            let mut new = to.split('-').peekable();
            self.language = new.next().filter(|l| *l != "und").unwrap_or(l).into();
            if used.contains(&self.region) {
                self.region.clear();
            }
            for (part, is) in [(&mut self.script, is_script as fn(&str) -> bool), (&mut self.region, is_region)] {
                if let Some(p) = new.next_if(|p| is(p))
                    && part.is_empty()
                {
                    *part = p.into();
                }
            }
            self.variants.retain(|v| !used.contains(v));
            self.variants.extend(new.map(String::from));
        }
        if let Some(s) = common.get(&format!("script.{}", self.script)) {
            self.script = s.into();
        }
        if let Some(to) = common.get(&format!("territory.{}", self.region)) {
            // Of several countries, the one where the language is at home.
            let home = Tag { region: String::new(), variants: Vec::new(), ..self.clone() }.maximize().region;
            let list: Vec<_> = to.split(' ').collect();
            self.region = if list.contains(&home.as_str()) { home } else { list[0].into() };
        }
        for v in &mut self.variants {
            if let Some(to) = common.get(&format!("variant.{v}")) {
                *v = to.into();
            }
        }
        self.variants.sort();
        self.variants.dedup();
    }

    fn parse_unicode(&mut self, parts: &mut Parts) -> Option<()> {
        self.attributes = take(parts, |p| is_alnum(p, 3, 8));
        self.attributes.sort();
        self.attributes.dedup();
        let is_key = |p: &str| is_alnum(p, 2, 2) && p.as_bytes()[1].is_ascii_alphabetic();
        while let Some(key) = parts.next_if(|p| is_key(p)) {
            let key = key.to_ascii_lowercase();
            let value = take(parts, |p| is_alnum(p, 3, 8)).join("-");
            if self.keyword(&key).is_none() {
                let value = canonical_type(&key, &value);
                self.keywords.push((key, value));
            }
        }
        self.keywords.sort();
        (!self.attributes.is_empty() || !self.keywords.is_empty()).then_some(())
    }

    fn parse_transform(parts: &mut Parts) -> Option<String> {
        let mut out = String::from("t");
        if parts.peek().is_some_and(|p| is_language(p)) {
            out += &format!("-{}", Tag::parse_language(parts)?.base()).to_ascii_lowercase();
        }
        let is_key = |p: &str| is_alnum(p, 2, 2) && p.as_bytes()[0].is_ascii_alphabetic() && p.as_bytes()[1].is_ascii_digit();
        let mut fields = Vec::new();
        while let Some(key) = parts.next_if(|p| is_key(p)) {
            let value = take(parts, |p| is_alnum(p, 3, 8)).join("-");
            if value.is_empty() {
                return None;
            }
            let value = if value == "names" { "prprname" } else { &value };
            fields.push(format!("-{}-{value}", key.to_ascii_lowercase()));
        }
        fields.sort();
        out += &fields.concat();
        (out.len() > 1).then_some(out)
    }

    /// Language, script, region and variants.
    pub fn base(&self) -> String {
        let mut s = self.language.clone();
        for p in [&self.script, &self.region].into_iter().chain(&self.variants) {
            if !p.is_empty() {
                s += &format!("-{p}");
            }
        }
        s
    }
    pub fn keyword(&self, key: &str) -> Option<&str> {
        self.keywords.iter().find(|k| k.0 == key).map(|k| k.1.as_str())
    }
    pub fn set_keyword(&mut self, key: &str, value: &str) {
        self.keywords.retain(|k| k.0 != key);
        self.keywords.push((key.into(), canonical_type(key, value)));
        self.keywords.sort();
    }
    fn without_extensions(&self) -> Tag {
        Tag { extensions: Vec::new(), attributes: Vec::new(), keywords: Vec::new(), private: String::new(), ..self.clone() }
    }

    pub fn with(&self, language: &str, script: &str, region: &str) -> Tag {
        Tag { language: language.into(), script: script.into(), region: region.into(), ..self.clone() }
    }
    /// The usual numbering system.
    pub fn digits(&self, data: &Data) -> String {
        let common = Data::common();
        let own = common.get(&format!("nu.{}-{}", self.language, self.region));
        own.unwrap_or(data.text("nu")).into()
    }
    /// Adds the script and region that are most likely.
    pub fn maximize(&self) -> Tag {
        let (l, s, r) = (self.language.as_str(), self.script.as_str(), self.region.as_str());
        if l != "und" && !s.is_empty() && !r.is_empty() {
            return self.clone();
        }
        let common = Data::common();
        let look = |parts: &[&str]| {
            if parts.iter().any(|p| p.is_empty()) { None } else { common.get(&format!("likely.{}", parts.join("-"))) }
        };
        let found = look(&[l, s, r]).or_else(|| look(&[l, r])).or_else(|| look(&[l, s])).or_else(|| look(&[l]));
        let Some(found) = found.or_else(|| look(&["und", s])).filter(|_| l == "und" || found.is_some()) else {
            return self.clone();
        };
        let mut new = found.split('-');
        let mut or = |old: &str| {
            let new = new.next().unwrap_or("");
            if old.is_empty() || old == "und" { new.to_string() } else { old.to_string() }
        };
        let (l, s, r) = (or(l), or(s), or(r));
        self.with(&l, &s, &r)
    }
    /// Leaves out script and region if they are the likely ones.
    pub fn minimize(&self) -> Tag {
        let max = self.maximize();
        let (l, s, r) = (max.language.as_str(), max.script.as_str(), max.region.as_str());
        [("", ""), ("", r), (s, "")]
            .into_iter()
            .map(|(s, r)| max.with(l, s, r))
            .find(|t| t.maximize() == max)
            .unwrap_or(max.clone())
    }
}

impl std::fmt::Display for Tag {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let mut unicode = String::new();
        if !self.attributes.is_empty() || !self.keywords.is_empty() {
            unicode.push('u');
            for a in &self.attributes {
                unicode += &format!("-{a}");
            }
            for (k, v) in &self.keywords {
                unicode += &if v.is_empty() { format!("-{k}") } else { format!("-{k}-{v}") };
            }
        }
        let mut all: Vec<&str> = self.extensions.iter().map(String::as_str).chain([unicode.as_str()]).collect();
        all.sort_unstable();
        all.push(&self.private);
        f.write_str(&self.base())?;
        all.iter().filter(|e| !e.is_empty()).try_for_each(|e| write!(f, "-{e}"))
    }
}

/// The next parts as long as they fit, in lower case.
fn take(parts: &mut Parts, fits: fn(&str) -> bool) -> Vec<String> {
    std::iter::from_fn(|| parts.next_if(|p| fits(p))).map(str::to_ascii_lowercase).collect()
}

/// The canonical form of the value of a key in the extension `u`.
pub(super) fn canonical_type(key: &str, value: &str) -> String {
    let value = value.to_ascii_lowercase();
    let new = match (key, value.as_str()) {
        (_, "true") => "",
        ("kb" | "kc" | "kh" | "kk" | "kn", "yes") => "",
        ("ca", "ethiopic-amete-alem") => "ethioaa",
        ("ca", "gregorian") => "gregory",
        ("ca", "islamicc") => "islamic-civil",
        ("co", "dictionary") => "dict",
        ("co", "phonebook") => "phonebk",
        ("co", "traditional") => "trad",
        ("co", "gb2312han") => "gb2312",
        ("ks", "primary") => "level1",
        ("ks", "secondary") => "level2",
        ("ks", "tertiary") => "level3",
        ("ks", "quaternary" | "quarternary") => "level4",
        ("ks", "identical") => "identic",
        ("ka", "non-ignorable") => "noignore",
        ("nu", "traditional") => "traditio",
        ("ms", "imperial") => "uksystem",
        ("tz", "cnckg") => "cnsha",
        ("tz", "eire") => "iedub",
        ("tz", "est") => "papty",
        ("tz", "gmt0") => "gmt",
        ("tz", "uct" | "zulu") => "utc",
        ("rg" | "sd", v) => {
            let Some(to) = Data::common().get(&format!("subdivision.{v}")).map(|t| t.split(' ').next().unwrap_or(t).to_ascii_lowercase())
            else {
                return value;
            };
            return if to.len() == 2 { to + "zzzz" } else { to };
        }
        _ => return value,
    };
    new.into()
}

// ---------------------------------------------------------------- choosing a locale

/// CanonicalizeLocaleList
pub(super) fn locale_list(ctx: &mut Context, v: &Value) -> JsResult<Vec<Tag>> {
    if v.is_undefined() {
        return Ok(Vec::new());
    }
    if v.is_string() || v.as_object().is_some_and(|o| o.host::<Tag>().is_some()) {
        return Ok(vec![to_tag(ctx, v)?]);
    }
    let o = ctx.to_object(v)?;
    let mut out = Vec::new();
    for i in 0..ctx.length_of(&o)? as usize {
        ctx.poll()?;
        if ctx.has_property(&o, i)? {
            let v = ctx.get(&o, i)?;
            let tag = to_tag(ctx, &v)?;
            if !out.contains(&tag) {
                out.push(tag);
            }
        }
    }
    Ok(out)
}
fn to_tag(ctx: &mut Context, v: &Value) -> JsResult<Tag> {
    if let Some(t) = v.as_object().and_then(|o| o.host::<Tag>()) {
        return Ok(t.clone());
    }
    if !v.is_string() && !v.is_object() {
        return Err(ctx.type_error("Incorrect locale information provided"));
    }
    let s = ctx.to_string(v)?.to_string();
    Tag::parse(&s).ok_or_else(|| ctx.range_error(&format!("Incorrect locale information provided: {s}")))
}

/// The user's locale, as the environment had it when it was first asked for.
pub fn default_locale() -> &'static str {
    static LOCALE: OnceLock<String> = OnceLock::new();
    LOCALE.get_or_init(|| {
        let names = ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().filter_map(|v| std::env::var(v).ok());
        names.into_iter().find(|n| !n.is_empty()).and_then(|n| from_posix(&n)).unwrap_or_else(|| "en-US".into())
    })
}
/// Such as `sr_RS.UTF-8@latin`. None for `C` and all that is no language.
fn from_posix(name: &str) -> Option<String> {
    let (name, modifier) = name.split_once('@').unwrap_or((name, ""));
    let mut parts = name.split('.').next()?.split('_');
    let language = parts.next().filter(|l| is_language(l) && *l != "POSIX")?.to_ascii_lowercase();
    let script = match modifier {
        "latin" => "-Latn",
        "cyrillic" => "-Cyrl",
        "devanagari" => "-Deva",
        _ => "",
    };
    let region = parts.next().filter(|r| is_region(r)).map(|r| format!("-{}", r.to_ascii_uppercase()));
    Some(format!("{language}{script}{}", region.unwrap_or_default()))
}
fn default_tag() -> Tag {
    Tag::parse(default_locale()).unwrap_or_default()
}
/// The longest beginning of a tag that is a known locale.
fn best_available(tag: &Tag) -> Option<Tag> {
    if !Data::knows(&tag.language) {
        return None;
    }
    let mut t = tag.without_extensions();
    t.variants.clear();
    let likely = Tag { script: String::new(), ..t.clone() }.maximize().script;
    let has_scripts = matches!((t.language.as_str(), t.script.as_str()), ("zh", "Hans" | "Hant") | ("sr", "Cyrl" | "Latn"));
    if !t.script.is_empty() && t.script != likely && !has_scripts {
        t = t.with(&t.language, "", "");
    }
    if Data::english().get(&format!("r.{}", t.region)).is_none() {
        t.region.clear();
    }
    Some(t)
}
pub(super) fn supported(ctx: &mut Context, locales: &Value, opts: &Value) -> JsResult<Value> {
    let list = locale_list(ctx, locales)?;
    let o = options(ctx, opts)?;
    matcher(ctx, &o)?;
    let list = list.into_iter().filter(|t| best_available(t).is_some()).map(|t| t.to_string().into());
    Ok(ctx.new_array(list.collect()).into())
}
/// Reads the option `localeMatcher`, which makes no difference.
pub(super) fn matcher(ctx: &mut Context, o: &Option<Object>) -> JsResult<()> {
    string_option(ctx, o, "localeMatcher", &["lookup", "best fit"]).map(drop)
}

/// A key of the extension `u` that matters to a service, and what an option asks for instead.
pub(super) struct Wish {
    pub key: &'static str,
    pub option: Option<String>,
    pub valid: fn(&str) -> bool,
}
pub(super) struct Resolved {
    /// The locale with the keywords that were used.
    pub locale: String,
    pub data: Rc<Data>,
    pub tag: Tag,
    /// What was chosen for each wish, None for the default.
    pub values: Vec<Option<String>>,
}
/// ResolveLocale
pub(super) fn resolve(list: &[Tag], wishes: Vec<Wish>) -> Resolved {
    let (requested, found) = match list.iter().find_map(|t| Some((t.clone(), best_available(t)?))) {
        Some(f) => f,
        None => (default_tag(), default_tag()),
    };
    let mut tag = found;
    let values = wishes.into_iter().map(|w| {
        let asked = requested.keyword(w.key).map(|v| if v.is_empty() { "true" } else { v });
        let asked = asked.filter(|v| (w.valid)(v)).map(String::from);
        let option = w.option.map(|o| canonical_type(w.key, &o)).map(|o| if o.is_empty() { "true".into() } else { o });
        let option = option.filter(|o| (w.valid)(o));
        if let Some(v) = &asked
            && option.as_ref().is_none_or(|o| o == v)
        {
            tag.set_keyword(w.key, v);
        }
        option.or(asked)
    });
    let values = values.collect();
    Resolved { locale: tag.to_string(), data: Data::of(&tag), tag, values }
}

// ---------------------------------------------------------------- Intl.Locale

impl Host for Tag {}

/// Applies the options of the constructor.
fn build(ctx: &mut Context, tag: &Value, opts: &Value) -> JsResult<Tag> {
    if !tag.is_string() && !tag.is_object() {
        return Err(ctx.type_error("First argument to Intl.Locale constructor can't be empty or missing"));
    }
    let mut tag = to_tag(ctx, tag)?;
    let o = options(ctx, opts)?;
    let checked = |ctx: &mut Context, name: &str, ok: fn(&str) -> bool| -> JsResult<Option<String>> {
        let v = string_option(ctx, &o, name, &[])?;
        match v {
            Some(s) if !ok(&s) => Err(ctx.range_error(&format!("Incorrect {name} information provided"))),
            v => Ok(v),
        }
    };
    let language = checked(ctx, "language", is_language)?;
    let script = checked(ctx, "script", is_script)?;
    let region = checked(ctx, "region", is_region)?;
    let variants = checked(ctx, "variants", |s| {
        let mut list: Vec<_> = s.split('-').map(str::to_ascii_lowercase).collect();
        list.sort();
        list.iter().all(|p| is_variant(p)) && list.is_sorted_by(|a, b| a < b)
    })?;
    if language.is_some() || script.is_some() || region.is_some() || variants.is_some() {
        let part = |new: Option<String>, old: &str| new.unwrap_or_else(|| old.into());
        let base = tag.with(&part(language, &tag.language), &part(script, &tag.script), &part(region, &tag.region));
        let variants = variants.map_or(base.variants.clone(), |v| v.split('-').map(String::from).collect());
        let base = Tag { variants, ..base }.base();
        let new = Tag::parse(&base).ok_or_else(|| ctx.range_error("Incorrect locale information provided"))?;
        tag = Tag { variants: new.variants, ..tag.with(&new.language, &new.script, &new.region) };
    }
    let calendar = checked(ctx, "calendar", is_type)?;
    let collation = checked(ctx, "collation", is_type)?;
    let first_day = match string_option(ctx, &o, "firstDayOfWeek", &[])? {
        Some(d) => {
            let names = ["sun", "mon", "tue", "wed", "thu", "fri", "sat", "sun"];
            let d = d.parse::<usize>().ok().and_then(|i| names.get(i)).map_or(d, |n| n.to_string());
            if !is_type(&d) {
                return Err(ctx.range_error("Incorrect firstDayOfWeek information provided"));
            }
            Some(d)
        }
        None => None,
    };
    let cycle = string_option(ctx, &o, "hourCycle", &["h11", "h12", "h23", "h24"])?;
    let case_first = string_option(ctx, &o, "caseFirst", &["upper", "lower", "false"])?;
    let numeric = bool_option(ctx, &o, "numeric")?.map(|n| n.to_string());
    let numbers = string_option(ctx, &o, "numberingSystem", &[])?;
    if numbers.as_ref().is_some_and(|s| !is_type(s)) {
        return Err(ctx.range_error("Incorrect numberingSystem information provided"));
    }
    let all = [("ca", calendar), ("co", collation), ("fw", first_day), ("hc", cycle), ("kf", case_first), ("kn", numeric), ("nu", numbers)];
    for (key, v) in all {
        if let Some(v) = v {
            tag.set_keyword(key, &v);
        }
    }
    Ok(tag)
}

fn this_tag<'a>(ctx: &mut Context, this: &'a Value) -> JsResult<&'a Tag> {
    this_host::<Tag>(ctx, this)
}
fn new_locale(ctx: &mut Context, tag: Tag) -> Value {
    ctx.new_host(tag, ctx.intr(I::IntlLocaleP)).into()
}
fn strings<S: AsRef<str>>(ctx: &Context, list: impl IntoIterator<Item = S>) -> Value {
    ctx.new_array(list.into_iter().map(|s| Value::str(s.as_ref())).collect()).into()
}

/// A line of the common data for the region of a locale.
fn by_region(tag: &Tag, key: &str) -> Vec<String> {
    let common = Data::common();
    let of_part = |key: &str| tag.keyword(key).and_then(|r| r.get(..2)).map(str::to_ascii_uppercase);
    let region = match (of_part("rg"), of_part("sd")) {
        (Some(r), _) if tag.keyword("rg").is_some_and(|r| r.ends_with("zzzz")) => r,
        (_, Some(r)) if tag.region.is_empty() => r,
        _ => tag.maximize().region,
    };
    let of = |region: &str| common.get(&format!("{key}.{region}"));
    let v = of(&format!("{}-{region}", tag.language)).or_else(|| of(&region)).or_else(|| of("001"));
    v.unwrap_or("").split('|').map(String::from).collect()
}
/// First day, minimal days in the first week, first and last day of the weekend. Sunday is 1.
fn week(tag: &Tag) -> [i32; 4] {
    let v = by_region(tag, "week");
    [0, 1, 2, 3].map(|i| v.get(i).and_then(|v| v.parse().ok()).unwrap_or(1))
}
/// The usual hour cycle of a region, then all that are in use.
pub(super) fn hour_cycles(tag: &Tag) -> Vec<&'static str> {
    let mut out = Vec::new();
    for v in by_region(tag, "hours") {
        let c = match v.as_bytes().first() {
            Some(b'h') => "h12",
            Some(b'K') => "h11",
            Some(b'k') => "h24",
            _ => "h23",
        };
        if !out.contains(&c) {
            out.push(c);
        }
    }
    out
}

pub(super) fn init(ctx: &mut Context, intl: &Object) {
    let ctor: NativeCtor = |ctx, a, nt| {
        require_new(ctx, nt)?;
        let tag = build(ctx, a.at(0), a.at(1))?;
        instance(ctx, nt, I::IntlLocaleP, tag)
    };
    let p = class(
        ctx,
        intl,
        "Locale",
        I::IntlLocaleP,
        (1, ctor),
        &[
            ("maximize", 0, |ctx, t, _| {
                let t = this_tag(ctx, t)?.maximize();
                Ok(new_locale(ctx, t))
            }),
            ("minimize", 0, |ctx, t, _| {
                let t = this_tag(ctx, t)?.minimize();
                Ok(new_locale(ctx, t))
            }),
            ("toString", 0, |ctx, t, _| Ok(this_tag(ctx, t)?.to_string().into())),
            ("getCalendars", 0, |ctx, t, _| {
                let ca = this_tag(ctx, t)?.keyword("ca").unwrap_or("gregory");
                Ok(strings(ctx, [ca]))
            }),
            ("getCollations", 0, |ctx, t, _| {
                let t = this_tag(ctx, t)?;
                Ok(match t.keyword("co") {
                    Some(co) => strings(ctx, [co]),
                    None => strings(ctx, ["eor"]),
                })
            }),
            ("getHourCycles", 0, |ctx, t, _| {
                let t = this_tag(ctx, t)?;
                Ok(match t.keyword("hc") {
                    Some(hc) => strings(ctx, [hc]),
                    None => strings(ctx, hour_cycles(t)),
                })
            }),
            ("getNumberingSystems", 0, |ctx, t, _| {
                let t = this_tag(ctx, t)?;
                let data = Data::of(t);
                let mut list = match t.keyword("nu") {
                    Some(nu) => vec![nu.into()],
                    None => vec![t.digits(&data), data.text("native").into()],
                };
                list.dedup();
                Ok(strings(ctx, list))
            }),
            ("getTimeZones", 0, |ctx, t, _| {
                let region = this_tag(ctx, t)?.region.clone();
                Ok(if region.is_empty() { Value::Undefined } else { strings(ctx, tz::of_country(&region)) })
            }),
            ("getTextInfo", 0, |ctx, t, _| {
                let script = this_tag(ctx, t)?.maximize().script;
                let rtl = matches!(script.as_str(), "Arab" | "Hebr" | "Syrc" | "Thaa" | "Nkoo" | "Adlm" | "Rohg" | "Mand" | "Samr" | "Mend" | "Yezi");
                let known = script == "Latn" || Data::common().get(&format!("likely.und-{script}")).is_some();
                let direction = match (rtl, known) {
                    (true, _) => "rtl".into(),
                    (_, true) => "ltr".into(),
                    _ => Value::Undefined,
                };
                Ok(record(ctx, vec![("direction", direction)]))
            }),
            ("getWeekInfo", 0, |ctx, t, _| {
                let t = this_tag(ctx, t)?;
                let [mut first, _, from, to] = week(t);
                let names = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
                if let Some(i) = t.keyword("fw").and_then(|d| names.iter().position(|n| *n == d)) {
                    first = i as i32 + 1;
                }
                // From Monday, which is 1.
                let iso = |d: i32| (d + 5) % 7 + 1;
                let mut weekend = vec![iso(from)];
                while weekend.last() != Some(&iso(to)) {
                    weekend.push(weekend.last().unwrap_or(&0) % 7 + 1);
                }
                weekend.sort_unstable();
                let weekend = ctx.new_array(weekend.into_iter().map(Value::from).collect());
                Ok(record(ctx, vec![("firstDay", iso(first).into()), ("weekend", weekend.into())]))
            }),
        ],
    );
    macro_rules! getters {
        ($($name:literal $f:expr;)*) => {
            $(ctx.getter(&p, $name, |ctx, t, _| {
                let f: fn(&Tag) -> Option<String> = $f;
                Ok(f(this_tag(ctx, t)?).map_or(Value::Undefined, Value::from))
            });)*
        };
    }
    fn some(s: &str) -> Option<String> {
        if s.is_empty() { None } else { Some(s.into()) }
    }
    fn keyword(t: &Tag, key: &str) -> Option<String> {
        t.keyword(key).map(String::from)
    }
    getters! {
        "baseName" |t| Some(t.base());
        "language" |t| some(&t.language);
        "script" |t| some(&t.script);
        "region" |t| some(&t.region);
        "variants" |t| some(&t.variants.join("-"));
        "calendar" |t| keyword(t, "ca");
        "collation" |t| keyword(t, "co");
        "firstDayOfWeek" |t| keyword(t, "fw");
        "hourCycle" |t| keyword(t, "hc");
        "caseFirst" |t| keyword(t, "kf");
        "numberingSystem" |t| keyword(t, "nu");
    }
    ctx.getter(&p, "numeric", |ctx, t, _| Ok(matches!(this_tag(ctx, t)?.keyword("kn"), Some("" | "true")).into()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_the_environment() {
        for (name, want) in [
            ("de_DE.UTF-8", Some("de-DE")),
            ("sv", Some("sv")),
            ("sr_RS.UTF-8@latin", Some("sr-Latn-RS")),
            ("de_AT@euro", Some("de-AT")),
            ("C.UTF-8", None),
            ("POSIX", None),
        ] {
            assert_eq!(from_posix(name).as_deref(), want, "{name}");
        }
    }
}
