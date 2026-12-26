//! `Intl.Collator`: an order by letters, then accents, then case, with the alphabets of common languages.
//! Han characters sort by code point.

use super::locale::{Tag, Wish};
use super::*;
use nw_regexp::unicode::{self, Normalization};
use std::cmp::Ordering;

struct Collator {
    locale: String,
    usage: &'static str,
    sensitivity: &'static str,
    collation: String,
    numeric: bool,
    case_first: String,
    ignore_punctuation: bool,
    letters: Vec<Letter>,
    bound: Bound,
}
impl Host for Collator {
    fn trace(&self, t: &mut heap::Tracer) {
        self.bound.trace(t);
    }
}

/// Letters that languages sort on their own: each comes after the one before it; `=` joins those
/// that only differ like accents.
#[rustfmt::skip]
const ALPHABETS: [(&str, &str); 17] = [
    ("bg ru sr", "и<й"),
    ("bs hr sl sr-Latn", "c<č<ć d<dž<đ l<lj n<nj s<š z<ž"),
    ("cs", "c<č h<ch r<ř s<š z<ž"),
    ("da nb nn no", "z<æ=ä<ø=ö<å=aa y=ü"),
    ("et", "s<š z<ž w<õ<ä<ö<ü"),
    ("es", "n<ñ"),
    ("fi sv", "z<å<ä=æ<ö=ø y=ü"),
    ("hu", "c<cs d<dz<dzs g<gy l<ly n<ny o<ö=ő s<sz t<ty u<ü=ű z<zs"),
    ("is", "a<á d<ð e<é i<í o<ó u<ú y<ý z<þ<æ=ä<ö=ø<å"),
    ("lt", "c<č i=y s<š z<ž"),
    ("lv", "c<č g<ģ i=y k<ķ l<ļ n<ņ r<ŗ s<š z<ž"),
    ("pl", "a<ą c<ć e<ę l<ł n<ń o<ó s<ś z<ź<ż"),
    ("ro", "a<ă<â i<î s<ș=ş t<ț=ţ"),
    ("sk", "a<ä c<č h<ch o<ô r<ř s<š z<ž"),
    ("tr", "c<ç g<ğ h<ı o<ö s<ş u<ü"),
    ("uk", "г<ґ е<є и<і<ї<й"),
    ("vi", "a<ă<â d<đ e<ê o<ô<ơ u<ư"),
];

struct Letter {
    /// In lower case.
    text: Vec<u32>,
    primary: u32,
    /// Zero for the first of those that only differ like accents.
    secondary: u32,
}
fn alphabet(tag: &Tag) -> Vec<Letter> {
    let names = [tag.language.clone(), format!("{}-{}", tag.language, tag.script)];
    let rules = ALPHABETS.iter().rfind(|a| a.0.split(' ').any(|n| names.iter().any(|m| m == n)));
    let mut out = Vec::new();
    for group in rules.map_or("", |a| a.1).split_whitespace() {
        let mut primary = 0;
        for (i, letters) in group.split('<').enumerate() {
            for (j, letter) in letters.split('=').enumerate() {
                let text: Vec<u32> = letter.chars().map(u32::from).collect();
                if i == 0 && j == 0 {
                    primary = primary_weight(text[0]);
                    continue;
                }
                out.push(Letter { text, primary: primary + i as u32, secondary: j as u32 });
            }
        }
    }
    // The longest first.
    out.sort_by_key(|l| std::cmp::Reverse(l.text.len()));
    out
}

/// ASCII punctuation in its usual collation order, before digits and letters.
const PUNCTUATION: &str = "\t\n\u{B}\u{C}\r _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

const fn ascii_weights() -> [u8; 128] {
    let mut t = [0; 128];
    let p = PUNCTUATION.as_bytes();
    let mut i = 0;
    while i < p.len() {
        t[p[i] as usize] = i as u8 + 1;
        i += 1;
    }
    i = 0;
    while i < 10 {
        t[i + 48] = i as u8 + 60;
        i += 1;
    }
    i = 0;
    while i < 26 {
        t[i + 65] = i as u8 + 70;
        t[i + 97] = i as u8 + 70;
        i += 1;
    }
    t
}
/// Primary weights of ASCII; zero is ignored.
const ASCII_WEIGHTS: [u8; 128] = ascii_weights();
const DIGIT: u32 = 60 << 8;
const LETTER: u32 = 70 << 8;

/// One collation element. Marks have no primary weight.
struct Element {
    primary: u32,
    secondary: u32,
    upper: bool,
}

/// The weight of a letter or other character in lower case; zero is ignored.
fn primary_weight(c: u32) -> u32 {
    match c {
        0..128 => (ASCII_WEIGHTS[c as usize] as u32) << 8,
        // Room for letters in between.
        _ if unicode::is_id_start(c) => (0x100 + c) << 8,
        _ if c < 0x10000 && convert::is_space(c as u16) => 6 << 8,
        // Other symbols go right before the digits.
        _ => DIGIT - 1,
    }
}

fn elements(s: &JsStr, letters: &[Letter]) -> Vec<Element> {
    let mut out: Vec<Element> = Vec::new();
    let chars = |form| -> Vec<u32> {
        let text = unicode::normalize(&s.units(), form);
        char::decode_utf16(text).map(|c| c.map_or_else(|e| e.unpaired_surrogate() as u32, u32::from)).collect()
    };
    if letters.is_empty() {
        chars(Normalization::Nfd).into_iter().for_each(|c| push_element(&mut out, c));
        return out;
    }
    let text = chars(Normalization::Nfc);
    let lower: Vec<u32> = text.iter().map(|&c| unicode::to_lower(c)[0]).collect();
    let mut i = 0;
    while i < text.len() {
        if let Some(l) = letters.iter().find(|l| lower[i..].starts_with(&l.text)) {
            out.push(Element { primary: l.primary, secondary: l.secondary, upper: lower[i] != text[i] });
            i += l.text.len();
            continue;
        }
        let one: Vec<u16> = char::from_u32(text[i]).map_or(vec![text[i] as u16], |c| c.encode_utf16(&mut [0; 2]).to_vec());
        for c in char::decode_utf16(unicode::normalize(&one, Normalization::Nfd)) {
            push_element(&mut out, c.map_or_else(|e| e.unpaired_surrogate() as u32, u32::from));
        }
        i += 1;
    }
    out
}
fn push_element(out: &mut Vec<Element>, c: u32) {
    if matches!(c, 0x300..=0x36F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF) {
        match out.last_mut() {
            Some(e) => e.secondary = e.secondary.wrapping_mul(0x400).wrapping_add(c - 0x2FF),
            None => out.push(Element { primary: 0, secondary: c, upper: false }),
        }
        return;
    }
    let l = unicode::to_lower(c)[0];
    let upper = l != c;
    // Letters that sort as variants of plain ones.
    let expansion = match l {
        0xDF => "ss",
        0xE6 => "ae",
        0x153 => "oe",
        0xF8 => "o",
        0x111 | 0xF0 => "d",
        0x142 => "l",
        0x131 => "i",
        0xFE => "th",
        _ => "",
    };
    if !expansion.is_empty() {
        out.extend(expansion.bytes().map(|b| Element { primary: primary_weight(b as u32), secondary: 0x3FF, upper }));
        return;
    }
    let primary = primary_weight(l);
    let secondary = if primary == DIGIT - 1 { l } else { 0 };
    if primary != 0 {
        out.push(Element { primary, secondary, upper });
    }
}

impl Collator {
    fn new(ctx: &mut Context, locales: &Value, opts: &Value) -> JsResult<Collator> {
        let list = locale::locale_list(ctx, locales)?;
        let o = options(ctx, opts)?;
        let usage = choice(ctx, &o, "usage", &["sort", "search"], "sort")?;
        locale::matcher(ctx, &o)?;
        let collation = string_option(ctx, &o, "collation", &[])?;
        if let Some(s) = collation.as_ref().filter(|s| !locale::is_type(s)) {
            return Err(out_of_range(ctx, "collation", s));
        }
        let numeric = bool_option(ctx, &o, "numeric")?.map(|n| n.to_string());
        let case_first = string_option(ctx, &o, "caseFirst", &["upper", "lower", "false"])?;
        let wishes = vec![
            Wish { key: "co", option: collation, valid: |s| s == "eor" },
            Wish { key: "kn", option: numeric, valid: |s| matches!(s, "true" | "false") },
            Wish { key: "kf", option: case_first, valid: |s| matches!(s, "upper" | "lower" | "false") },
        ];
        let r = locale::resolve(&list, wishes);
        let [collation, numeric, case_first] = r.values.try_into().unwrap_or_default();
        let sensitivity = choice(ctx, &o, "sensitivity", &["base", "accent", "case", "variant"], "variant")?;
        let ignore_punctuation = bool_option(ctx, &o, "ignorePunctuation")?.unwrap_or(r.tag.language == "th");
        let collation = collation.unwrap_or_else(|| "default".into());
        Ok(Collator {
            letters: alphabet(&r.tag),
            locale: r.locale,
            usage,
            sensitivity,
            collation,
            numeric: numeric.as_deref() == Some("true"),
            case_first: case_first.unwrap_or_else(|| "false".into()),
            ignore_punctuation,
            bound: Bound::default(),
        })
    }

    fn compare(&self, a: &JsStr, b: &JsStr) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        let case = matches!(self.sensitivity, "case" | "variant");
        let upper_first = self.case_first == "upper";
        if let (Flat::Latin1(x), Flat::Latin1(y)) = (a.flat(), b.flat())
            && !self.numeric
            && !self.ignore_punctuation
            && self.letters.is_empty()
            && x.is_ascii()
            && y.is_ascii()
        {
            return compare_ascii(x, y, case, upper_first);
        }
        let list = |s: &JsStr| {
            let mut v = elements(s, &self.letters);
            if self.ignore_punctuation {
                v.retain(|e| e.primary >= DIGIT || e.primary == 0);
            }
            v
        };
        let (x, y) = (list(a), list(b));
        let accent = matches!(self.sensitivity, "accent" | "variant");
        self.compare_primary(&x, &y)
            .then_with(|| match accent {
                true => x.iter().map(|e| e.secondary).cmp(y.iter().map(|e| e.secondary)),
                false => Ordering::Equal,
            })
            .then_with(|| {
                let o = match case {
                    true => x.iter().map(|e| e.upper).cmp(y.iter().map(|e| e.upper)),
                    false => Ordering::Equal,
                };
                if upper_first { o.reverse() } else { o }
            })
    }

    fn compare_primary(&self, x: &[Element], y: &[Element]) -> Ordering {
        let primaries = |v: &[Element]| v.iter().map(|e| e.primary).filter(|&p| p != 0).collect::<Vec<_>>();
        let (x, y) = (primaries(x), primaries(y));
        if !self.numeric {
            return x.cmp(&y);
        }
        let is_digit = |p: &&u32| (DIGIT..LETTER).contains(*p);
        let (mut x, mut y) = (&x[..], &y[..]);
        loop {
            let (Some(a), Some(b)) = (x.first(), y.first()) else { return x.len().cmp(&y.len()) };
            if is_digit(&a) && is_digit(&b) {
                let take = |v: &[u32]| {
                    let n = v.iter().take_while(is_digit).count();
                    let zeros = v[..n].iter().take_while(|&&p| p == DIGIT).count();
                    (zeros, n)
                };
                let ((zx, nx), (zy, ny)) = (take(x), take(y));
                let o = (nx - zx).cmp(&(ny - zy)).then_with(|| x[zx..nx].cmp(&y[zy..ny]));
                if o != Ordering::Equal {
                    return o;
                }
                (x, y) = (&x[nx..], &y[ny..]);
            } else if a != b {
                return a.cmp(b);
            } else {
                (x, y) = (&x[1..], &y[1..]);
            }
        }
    }
}

/// Lower case sorts first among otherwise equal strings.
fn compare_ascii(x: &[u8], y: &[u8], case: bool, upper_first: bool) -> Ordering {
    let visible = |s: &[u8]| s.iter().copied().filter(|&c| ASCII_WEIGHTS[c as usize] != 0).collect::<Vec<_>>();
    let (tx, ty);
    let control = |s: &[u8]| s.iter().any(|&c| ASCII_WEIGHTS[c as usize] == 0);
    let (x, y) = if control(x) || control(y) {
        (tx, ty) = (visible(x), visible(y));
        (&tx[..], &ty[..])
    } else {
        (x, y)
    };
    let mut tie = Ordering::Equal;
    for (&a, &b) in x.iter().zip(y) {
        if a == b {
            continue;
        }
        let o = ASCII_WEIGHTS[a as usize].cmp(&ASCII_WEIGHTS[b as usize]);
        if o != Ordering::Equal {
            return o;
        }
        if tie == Ordering::Equal {
            tie = a.is_ascii_uppercase().cmp(&b.is_ascii_uppercase());
        }
    }
    if upper_first {
        tie = tie.reverse();
    }
    x.len().cmp(&y.len()).then(if case { tie } else { Ordering::Equal })
}

/// `String.prototype.localeCompare` after its string conversions.
pub(in crate::builtins) fn locale_compare(ctx: &mut Context, a: &JsStr, b: &JsStr, locales: &Value, opts: &Value) -> JsResult<Value> {
    if locales.is_undefined()
        && opts.is_undefined()
        && let (Flat::Latin1(x), Flat::Latin1(y)) = (a.flat(), b.flat())
        && x.is_ascii()
        && y.is_ascii()
    {
        return Ok((compare_ascii(x, y, true, false) as i32).into());
    }
    Ok((Collator::new(ctx, locales, opts)?.compare(a, b) as i32).into())
}

pub(super) fn init(ctx: &mut Context, intl: &Object) {
    let ctor: NativeCtor = |ctx, a, nt| {
        let c = Collator::new(ctx, a.at(0), a.at(1))?;
        instance(ctx, nt, I::IntlCollatorP, c)
    };
    let methods: [(&str, u32, NativeFn); 1] = [("resolvedOptions", 0, |ctx, t, _| {
        let c = this_host::<Collator>(ctx, t)?;
        Ok(record(
            ctx,
            vec![
                ("locale", c.locale.as_str().into()),
                ("usage", c.usage.into()),
                ("sensitivity", c.sensitivity.into()),
                ("ignorePunctuation", c.ignore_punctuation.into()),
                ("collation", c.collation.as_str().into()),
                ("numeric", c.numeric.into()),
                ("caseFirst", c.case_first.as_str().into()),
            ],
        ))
    })];
    let p = class(ctx, intl, "Collator", I::IntlCollatorP, (0, ctor), &methods);
    ctx.getter(&p, "compare", |ctx, t, _| {
        let c = this_host::<Collator>(ctx, t)?;
        Ok(c.bound.get(ctx, t, 2, |ctx, _, a, d| {
            let c = this_host::<Collator>(ctx, &d[0])?;
            let (x, y) = (ctx.to_string(a.at(0))?, ctx.to_string(a.at(1))?);
            Ok((c.compare(&x, &y) as i32).into())
        }))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collation() {
        let mut ctx = Context::new();
        let mut cmp = |a: &str, b: &str, locale: &str, o: &str| {
            let o = if o.is_empty() { Value::Undefined } else { crate::builtins::json::parse_plain(&mut ctx, &o.into()).unwrap() };
            Collator::new(&mut ctx, &locale.into(), &o).unwrap().compare(&a.into(), &b.into()) as i32
        };
        assert_eq!(cmp("a", "B", "en", ""), -1);
        assert_eq!(cmp("a", "A", "en", ""), -1);
        assert_eq!(cmp("A", "b", "en", ""), -1);
        assert_eq!(cmp("résumé", "resume", "en", ""), 1);
        assert_eq!(cmp("résumé", "resumf", "en", ""), -1);
        assert_eq!(cmp("résumé", "RESUME", "en", r#"{"sensitivity":"base"}"#), 0);
        assert_eq!(cmp("a", "A", "en", r#"{"sensitivity":"accent"}"#), 0);
        assert_eq!(cmp("item 10", "item 9", "en", ""), -1);
        assert_eq!(cmp("item 10", "item 9", "en", r#"{"numeric":true}"#), 1);
        assert_eq!(cmp("item 10", "item 9", "en-u-kn", ""), 1);
        assert_eq!(cmp("a_b", "a-b", "en", ""), -1);
        assert_eq!(cmp("\u{e9}", "e\u{301}", "en", ""), 0);
        assert_eq!(cmp("1", "a", "en", ""), -1);
        assert_eq!(cmp("ä", "z", "de", ""), -1);
        assert_eq!(cmp("ä", "z", "sv", ""), 1);
        assert_eq!(cmp("Ä", "ö", "sv", ""), -1);
        assert_eq!(cmp("ch", "d", "cs", ""), 1);
        assert_eq!(cmp("ñu", "nz", "es", ""), 1);
        assert_eq!(cmp("й", "к", "ru", ""), -1);
    }
}
