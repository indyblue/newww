//! Media queries and container size conditions.

use crate::css::{Cx, Env, Kind, Res, bad, ident, num};
use crate::engine::MediaContext;
use cssparser::{ParseError, Parser, Token};

/// A comma-separated media query list. Empty matches everything.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaQueryList {
    queries: Vec<MediaQuery>,
    text: String,
}

#[derive(Clone, Debug, PartialEq)]
struct MediaQuery {
    not: bool,
    /// `None` for `all`.
    media_type: Option<String>,
    condition: Option<Condition>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Condition {
    Not(Box<Condition>),
    And(Vec<Condition>),
    Or(Vec<Condition>),
    Feature(Feature),
    /// `style()` and other things we parse but cannot evaluate.
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Feature {
    name: String,
    /// Comparisons that must all hold; empty for a boolean feature.
    tests: Vec<(Cmp, FeatureValue)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Cmp {
    Lt,
    Le,
    Eq,
    Ge,
    Gt,
}

#[derive(Clone, Debug, PartialEq)]
enum FeatureValue {
    Ident(String),
    /// px, dppx, a plain number or a ratio.
    Number(f32),
}

/// What a feature evaluates to right now.
enum Actual {
    Number(f32),
    Ident(&'static str),
    /// Boolean features such as `grid`.
    Bool(bool),
}

pub(crate) fn squeeze(s: &str) -> String {
    s.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

impl MediaQueryList {
    /// Never fails: an invalid query becomes `not all`.
    pub fn parse(css: &str) -> Self {
        Self::parse_from(&mut Parser::new(css))
    }

    pub(crate) fn parse_from(p: &mut Parser) -> Self {
        p.skip_whitespace();
        let start = p.position();
        let mut queries = Vec::new();
        if !p.is_exhausted() {
            loop {
                let q = p.parse_until_before(cssparser::Delimiter::Comma, media_query);
                queries.push(q.unwrap_or(MediaQuery { not: true, media_type: None, condition: None }));
                if p.next().is_err() {
                    break;
                }
            }
        }
        Self { queries, text: squeeze(p.slice_from(start)) }
    }

    pub fn matches(&self, media: &MediaContext) -> bool {
        self.queries.is_empty()
            || self.queries.iter().any(|q| {
                let kind = q.media_type.as_deref().is_none_or(|t| t == if media.print { "print" } else { "screen" });
                let ok = kind && q.condition.as_ref().is_none_or(|c| c.eval(&|f| media_feature(f, media)) == Some(true));
                ok != q.not
            })
    }

    pub fn css_text(&self) -> &str {
        &self.text
    }
}

/// Evaluates the `sizes` attribute of an image to CSS px.
pub fn source_size(sizes: &str, media: &MediaContext) -> f32 {
    let cx = Cx::new(Env { vw: media.width, vh: media.height, cqw: media.width, cqh: media.height, ..Env::default() });
    let mut depth = 0;
    let mut parts = sizes.split(|c| {
        depth += (c == '(') as i32 - (c == ')') as i32;
        c == ',' && depth == 0
    });
    parts
        .find_map(|part| {
            // The length comes last, after an optional condition.
            let part = part.trim();
            let start = std::iter::once(0).chain(part.char_indices().filter(|(_, c)| c.is_ascii_whitespace()).map(|(i, _)| i));
            let (condition, length) = start.filter_map(|i| {
                let p = &mut Parser::new(&part[i..]);
                let v = crate::css::length(p, &cx).ok().filter(|_| p.is_exhausted())?;
                Some((&part[..i], v))
            }).next()?;
            MediaQueryList::parse(condition).matches(media).then_some(length)
        })
        .unwrap_or(media.width)
}

fn media_query(p: &mut Parser) -> Res<MediaQuery> {
    let typed = p.try_parse(|p| -> Res<(bool, Option<String>)> {
        let not = ident(p, "not");
        if !not {
            let _ = ident(p, "only");
        }
        let name = p.expect_ident()?.to_ascii_lowercase();
        if matches!(name.as_str(), "and" | "or" | "not" | "only" | "layer") {
            return bad();
        }
        Ok((not, (name != "all").then_some(name)))
    });
    match typed {
        Ok((not, media_type)) => {
            let condition = if ident(p, "and") { Some(condition(p)?) } else { None };
            Ok(MediaQuery { not, media_type, condition })
        }
        Err(_) => Ok(MediaQuery { not: false, media_type: None, condition: Some(condition(p)?) }),
    }
}

/// `not X`, `X and Y ...`, `X or Y ...`
pub(crate) fn condition(p: &mut Parser) -> Res<Condition> {
    if ident(p, "not") {
        return Ok(Condition::Not(Box::new(in_parens(p)?)));
    }
    let first = in_parens(p)?;
    for (word, make) in [("and", Condition::And as fn(Vec<Condition>) -> Condition), ("or", Condition::Or)] {
        if ident(p, word) {
            let mut v = vec![first, in_parens(p)?];
            while ident(p, word) {
                v.push(in_parens(p)?);
            }
            return Ok(make(v));
        }
    }
    Ok(first)
}

fn in_parens(p: &mut Parser) -> Res<Condition> {
    match p.next()?.clone() {
        Token::ParenthesisBlock => p.parse_nested_block(|p| {
            if let Ok(c) = p.try_parse(|p| {
                let c = condition(p)?;
                p.expect_exhausted()?;
                Res::Ok(c)
            }) {
                return Ok(c);
            }
            match p.try_parse(feature) {
                Ok(f) => Ok(Condition::Feature(f)),
                Err(_) => {
                    while p.next().is_ok() {}
                    Ok(Condition::Unknown)
                }
            }
        }),
        Token::Function(_) => p.parse_nested_block(|p| {
            while p.next().is_ok() {}
            Ok(Condition::Unknown)
        }),
        _ => bad(),
    }
}

fn comparison(p: &mut Parser) -> Res<Cmp> {
    p.try_parse(|p| {
        let c = match p.next()? {
            Token::Delim('<') => Cmp::Lt,
            Token::Delim('>') => Cmp::Gt,
            Token::Delim('=') => return Ok(Cmp::Eq),
            _ => return bad(),
        };
        // `<=` is two adjacent tokens.
        let equal = p.try_parse(|p| match p.next_including_whitespace()? {
            Token::Delim('=') => Ok(()),
            _ => bad(),
        });
        Ok(match (c, equal.is_ok()) {
            (Cmp::Lt, true) => Cmp::Le,
            (Cmp::Gt, true) => Cmp::Ge,
            (c, _) => c,
        })
    })
}

fn feature_value(p: &mut Parser) -> Res<FeatureValue> {
    if let Ok(name) = p.try_parse(|p| p.expect_ident_cloned()) {
        return Ok(FeatureValue::Ident(name.to_ascii_lowercase()));
    }
    let cx = Cx::new(Env::default());
    let n = num(p, &cx)?;
    let v = n.scalar().ok_or_else(ParseError::<()>::unexpected_token)?;
    if n.kind == Kind::Number && crate::css::slash(p) {
        let d = num(p, &cx)?.scalar().unwrap_or(1.0);
        return Ok(FeatureValue::Number(v / d));
    }
    Ok(FeatureValue::Number(v))
}

fn feature(p: &mut Parser) -> Res<Feature> {
    // `width`, `min-width: 1px`, `width >= 1px`
    let named = p.try_parse(|p| -> Res<Feature> {
        let name = p.expect_ident()?.to_ascii_lowercase();
        if p.is_exhausted() {
            return Ok(Feature { name, tests: vec![] });
        }
        if p.try_parse(|p| p.expect_colon()).is_ok() {
            let v = feature_value(p)?;
            p.expect_exhausted()?;
            let webkit = name.strip_prefix("-webkit-").unwrap_or(&name);
            let (name, cmp) = match (webkit.strip_prefix("min-"), webkit.strip_prefix("max-")) {
                (Some(n), _) => (n, Cmp::Ge),
                (_, Some(n)) => (n, Cmp::Le),
                _ => (webkit, Cmp::Eq),
            };
            return Ok(Feature { name: name.to_owned(), tests: vec![(cmp, v)] });
        }
        let cmp = comparison(p)?;
        let v = feature_value(p)?;
        p.expect_exhausted()?;
        Ok(Feature { name, tests: vec![(cmp, v)] })
    });
    if named.is_ok() {
        return named;
    }
    // `1px <= width [< 2px]`
    let low = feature_value(p)?;
    let flipped = match comparison(p)? {
        Cmp::Lt => Cmp::Gt,
        Cmp::Le => Cmp::Ge,
        Cmp::Gt => Cmp::Lt,
        Cmp::Ge => Cmp::Le,
        Cmp::Eq => Cmp::Eq,
    };
    let name = p.expect_ident()?.to_ascii_lowercase();
    let mut tests = vec![(flipped, low)];
    if !p.is_exhausted() {
        tests.push((comparison(p)?, feature_value(p)?));
        p.expect_exhausted()?;
    }
    Ok(Feature { name, tests })
}

impl Condition {
    /// Three-valued logic: `None` is unknown.
    fn eval(&self, feature: &dyn Fn(&str) -> Option<Actual>) -> Option<bool> {
        match self {
            Self::Not(c) => c.eval(feature).map(|b| !b),
            Self::And(v) => v
                .iter()
                .try_fold(true, |a, c| match (a, c.eval(feature)) {
                    (_, Some(false)) => Err(Some(false)),
                    (a, Some(true)) => Ok(a),
                    (_, None) => Err(v.iter().any(|c| c.eval(feature) == Some(false)).then_some(false)),
                })
                .map_or_else(|e| e, Some),
            Self::Or(v) => {
                let all: Vec<_> = v.iter().map(|c| c.eval(feature)).collect();
                if all.contains(&Some(true)) {
                    Some(true)
                } else if all.contains(&None) {
                    None
                } else {
                    Some(false)
                }
            }
            Self::Feature(f) => Some(f.eval(feature(&f.name)?)),
            Self::Unknown => None,
        }
    }

    /// Evaluate as a container condition. `None` for an axis the container does not contain.
    pub(crate) fn eval_container(&self, width: Option<f32>, height: Option<f32>) -> bool {
        let feature = |name: &str| {
            let (w, h) = (width, height);
            Some(match name {
                "width" | "inline-size" => Actual::Number(w?),
                "height" | "block-size" => Actual::Number(h?),
                "aspect-ratio" => Actual::Number(w? / h?),
                "orientation" => Actual::Ident(if h? >= w? { "portrait" } else { "landscape" }),
                _ => return None,
            })
        };
        self.eval(&feature) == Some(true)
    }

    pub(crate) fn needs_height(&self) -> bool {
        match self {
            Self::Not(c) => c.needs_height(),
            Self::And(v) | Self::Or(v) => v.iter().any(Self::needs_height),
            Self::Feature(f) => matches!(f.name.as_str(), "height" | "block-size" | "aspect-ratio" | "orientation"),
            Self::Unknown => false,
        }
    }
}

impl Feature {
    fn eval(&self, actual: Actual) -> bool {
        if self.tests.is_empty() {
            return match actual {
                Actual::Number(v) => v != 0.0,
                Actual::Ident(s) => !matches!(s, "none" | "no-preference"),
                Actual::Bool(b) => b,
            };
        }
        self.tests.iter().all(|(cmp, v)| match (&actual, v) {
            (Actual::Ident(a), FeatureValue::Ident(b)) => *cmp == Cmp::Eq && a == b,
            (Actual::Bool(a), FeatureValue::Number(b)) => (*b != 0.0) == *a,
            (Actual::Number(a), FeatureValue::Number(b)) => match cmp {
                Cmp::Lt => a < b,
                Cmp::Le => a <= b,
                Cmp::Eq => (a - b).abs() < 1e-3,
                Cmp::Ge => a >= b,
                Cmp::Gt => a > b,
            },
            _ => false,
        })
    }
}

fn media_feature(name: &str, m: &MediaContext) -> Option<Actual> {
    use Actual::*;
    Some(match name {
        "width" | "device-width" => Number(m.width),
        "height" | "device-height" => Number(m.height),
        "aspect-ratio" | "device-aspect-ratio" => Number(m.width / m.height),
        "orientation" => Ident(if m.height >= m.width { "portrait" } else { "landscape" }),
        "resolution" | "device-pixel-ratio" | "-webkit-device-pixel-ratio" => Number(m.scale),
        "prefers-color-scheme" => Ident(if m.dark { "dark" } else { "light" }),
        "prefers-reduced-motion" => Ident(if m.reduced_motion { "reduce" } else { "no-preference" }),
        "prefers-contrast" | "prefers-reduced-transparency" | "prefers-reduced-data" => Ident("no-preference"),
        "hover" | "any-hover" => Ident("hover"),
        "pointer" | "any-pointer" => Ident("fine"),
        "forced-colors" | "inverted-colors" => Ident("none"),
        "color-gamut" => Ident("srgb"),
        "display-mode" => Ident("standalone"),
        "scripting" => Ident("enabled"),
        "update" => Ident("fast"),
        "overflow-block" | "overflow-inline" => Ident("scroll"),
        "dynamic-range" | "video-dynamic-range" => Ident("standard"),
        "color" => Number(8.0),
        "monochrome" | "color-index" => Number(0.0),
        "grid" => Bool(false),
        "transform-3d" => Bool(true),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries() {
        let m = MediaContext { width: 800.0, height: 600.0, dark: true, ..Default::default() };
        for (q, want) in [
            ("", true),
            ("screen", true),
            ("print", false),
            ("not print", true),
            ("only screen and (min-width: 640px)", true),
            ("(max-width: 799.98px)", false),
            ("(width >= 50rem)", true),
            ("(width>=40em) and (width < 800px)", false),
            ("(400px <= width <= 800px)", true),
            ("(orientation: landscape) and (prefers-color-scheme: dark)", true),
            ("(prefers-reduced-motion: reduce)", false),
            ("not all and (min-width: 640px)", false),
            ("print, (hover: hover)", true),
            ("(hover) and (pointer: fine)", true),
            ("(-webkit-min-device-pixel-ratio: 2), (min-resolution: 192dpi)", false),
            ("not (width > 900px)", true),
            ("((width > 900px) or (height = 600px))", true),
            ("(min-aspect-ratio: 4/3)", true),
            ("(nonsense: 1)", false),
            ("not (nonsense: 1)", false),
        ] {
            assert_eq!(MediaQueryList::parse(q).matches(&m), want, "{q}");
        }
    }
}
