//! `var()` and `env()` substitution, and typed values of registered custom properties.

use crate::color::Color;
use crate::css::{Mix, combine, Css, Cx, Res, angle, bad, custom_ident, integer, length, number, parse_all, percent, time, to_css};
use crate::effects::Transform;
use crate::grammar::Grammar;
use crate::values::{Image, LengthPercentage, Str, TransformOp};
use cssparser::{Delimiter, Parser, Token};
use std::rc::Rc;

/// End of the block opened just before `from`: the index of its `)`, or the end of input.
fn closing(css: &str, from: usize) -> usize {
    let (mut depth, mut i, b) = (0, from, css.as_bytes());
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            q @ (b'"' | b'\'') => {
                i += 1;
                while i < b.len() && b[i] != q {
                    i += 1 + (b[i] == b'\\') as usize;
                }
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' if depth == 0 => return i,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    b.len()
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_') || b >= 0x80
}

/// Braces can wrap an entire argument, including commas. Only the fallback may be empty.
pub(crate) fn arguments<'i>(p: &mut Parser<'i>) -> Res<(&'i str, Option<&'i str>)> {
    fn argument<'i>(p: &mut Parser<'i>) -> Res<&'i str> {
        p.skip_whitespace();
        let start = p.position();
        if p.try_parse(|p| p.expect_curly_bracket_block()).is_ok() {
            let inner = p.parse_nested_block(|p| {
                let start = p.position();
                while p.next().is_ok() {}
                Res::Ok(p.slice_from(start).trim())
            })?;
            p.expect_exhausted()?;
            return Ok(inner);
        }
        while let Ok(token) = p.next() {
            if matches!(token, Token::CurlyBracketBlock) {
                return bad();
            }
        }
        Ok(p.slice_from(start).trim())
    }
    let name = p.parse_until_before(Delimiter::Comma, argument)?;
    if Parser::new(name).is_exhausted() {
        return bad();
    }
    let fallback = if p.expect_comma().is_ok() { Some(argument(p)?) } else { None };
    Ok((name, fallback))
}

pub(crate) fn serialize(value: &str) -> String {
    if value.is_empty() { " ".into() } else { value.into() }
}

/// Replace every `var()` and `env()`. `lookup` gets a custom property name or `env:name`.
/// `None` if a reference is missing without fallback, or the result grows absurdly.
pub(crate) fn substitute(css: &str, lookup: &mut dyn FnMut(&str) -> Option<Str>) -> Option<String> {
    let b = css.as_bytes();
    let mut out = String::with_capacity(css.len() + 16);
    // Keep substituted text from merging with its neighbours into one token.
    let push = |out: &mut String, s: &str| {
        if let (Some(&l), Some(&f)) = (out.as_bytes().last(), s.as_bytes().first())
            && is_word(l)
            && is_word(f)
        {
            out.push_str("/**/");
        }
        out.push_str(s);
    };
    let (mut i, mut start) = (0, 0);
    let mut after_reference = false;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            q @ (b'"' | b'\'') => {
                i += 1;
                while i < b.len() && b[i] != q {
                    i += 1 + (b[i] == b'\\') as usize;
                }
                i += 1;
            }
            b'(' if i >= 3 && (i == 3 || !is_word(b[i - 4])) => {
                let name = &b[i - 3..i];
                let env = name.eq_ignore_ascii_case(b"env");
                if !env && !name.eq_ignore_ascii_case(b"var") {
                    i += 1;
                    continue;
                }
                let before = &css[start..i - 3];
                if after_reference {
                    push(&mut out, before)
                } else {
                    out.push_str(before)
                }
                let end = closing(css, i + 1);
                let args = &css[i + 1..end];
                let (name, fallback) = arguments(&mut Parser::new(args)).ok()?;
                let found = if env {
                    let name = Parser::new(name).expect_ident_cloned().ok()?;
                    lookup(&format!("env:{name}"))
                } else {
                    // A nested var() can supply the name. Parse after substitution to decode escapes.
                    let resolved;
                    let name = if crate::stylesheet::has_substitution(name) {
                        resolved = substitute(name, lookup);
                        resolved.as_deref()
                    } else {
                        Some(name)
                    };
                    name.and_then(|s| parse_all(s, |p| Ok(p.expect_ident_cloned()?)).ok())
                        .filter(|s| s.starts_with("--") && s.len() > 2)
                        .and_then(|s| lookup(&s))
                };
                let text = match (found, fallback) {
                    (Some(v), _) => v,
                    (None, Some(f)) => substitute(f, lookup)?.as_str().into(),
                    (None, None) => return None,
                };
                push(&mut out, &text);
                if out.len() > 1 << 20 {
                    return None;
                }
                after_reference = true;
                i = end + 1;
                start = i.min(b.len());
            }
            _ => i += 1,
        }
    }
    let rest = &css[start..];
    if after_reference {
        push(&mut out, rest)
    } else {
        out.push_str(rest)
    }
    Some(out)
}

// ---------------------------------------------------------------------------------------------
// `@property` syntaxes

#[derive(Clone, PartialEq)]
enum Typed {
    Length(LengthPercentage),
    Number(f32),
    Integer(i32),
    Angle(f32),
    Time(f32),
    Color(Color),
    Transform(Rc<[TransformOp]>),
    Text(String),
}

impl Typed {
    fn parse(kind: &str, p: &mut Parser, cx: &Cx) -> Res<Self> {
        Ok(match kind {
            "<length>" => Self::Length(LengthPercentage::Px(length(p, cx)?)),
            "<percentage>" => Self::Length(LengthPercentage::Percent(percent(p, cx)?)),
            "<length-percentage>" => Self::Length(LengthPercentage::parse(p, cx)?),
            "<number>" => Self::Number(number(p, cx)?),
            "<integer>" => Self::Integer(integer(p, cx)?),
            "<angle>" => Self::Angle(angle(p, cx)?),
            "<time>" => Self::Time(time(p, cx)?),
            "<color>" => Self::Color(Color::parse(p, cx)?),
            "<transform-function>" | "<transform-list>" => Self::Transform(Transform::parse(p, cx)?),
            "<image>" => Self::Text(to_css(&Image::parse(p, cx)?)),
            "<url>" => Self::Text(to_css(&Image::Url((&*p.expect_url()?).into()))),
            "<string>" => {
                let mut s = String::new();
                crate::css::write_string(&mut s, p.expect_string()?);
                Self::Text(s)
            }
            "<custom-ident>" => Self::Text(custom_ident(p)?.to_string()),
            word => {
                p.expect_ident_matching(word)?;
                Self::Text(word.to_owned())
            }
        })
    }

    fn write(&self, out: &mut String) {
        match self {
            Self::Length(v) => v.write(out),
            Self::Number(v) => v.write(out),
            Self::Integer(v) => v.write(out),
            Self::Angle(v) => crate::css::write_unit(out, *v, "deg"),
            Self::Time(v) => crate::css::write_unit(out, *v, "s"),
            Self::Color(v) => v.write(out),
            Self::Transform(v) => Transform::write(v, out),
            Self::Text(s) => out.push_str(s),
        }
    }

    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        let mix = |a: f32, b: f32| combine(a, b, t);
        Some(match (a, b) {
            (Self::Length(a), Self::Length(b)) => Self::Length(LengthPercentage::combine(a, b, t)?),
            (Self::Number(a), Self::Number(b)) => Self::Number(mix(*a, *b)),
            (Self::Integer(a), Self::Integer(b)) => Self::Integer(mix(*a as f32, *b as f32).round() as i32),
            (Self::Angle(a), Self::Angle(b)) => Self::Angle(mix(*a, *b)),
            (Self::Time(a), Self::Time(b)) => Self::Time(mix(*a, *b)),
            (Self::Color(a), Self::Color(b)) => Self::Color(Color::combine(a, b, t)?),
            (Self::Transform(a), Self::Transform(b)) => Self::Transform(Transform::combine(a, b, t)?),
            _ => return None,
        })
    }
}

/// The separator of the matched alternative (empty for single values) and its parts.
fn parse(syntax: &str, css: &str, cx: &Cx) -> Option<(&'static str, Vec<Typed>)> {
    syntax.split('|').find_map(|alternative| {
        let alternative = alternative.trim();
        let (kind, separator) = match alternative {
            a if a.ends_with('+') => (&a[..a.len() - 1], " "),
            a if a.ends_with('#') => (&a[..a.len() - 1], ", "),
            a => (a, ""),
        };
        let parsed = parse_all(css, |p| match separator {
            "" => Ok(vec![Typed::parse(kind, p, cx)?]),
            ", " => p.parse_comma_separated(|p| Typed::parse(kind, p, cx)),
            _ => {
                let mut v = Vec::new();
                while !p.is_exhausted() {
                    v.push(Typed::parse(kind, p, cx)?);
                }
                if v.is_empty() { bad() } else { Ok(v) }
            }
        });
        parsed.ok().map(|v| (separator, v))
    })
}

fn write((separator, parts): (&str, Vec<Typed>)) -> Str {
    let mut out = String::new();
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            out.push_str(separator);
        }
        p.write(&mut out);
    }
    out.as_str().into()
}

/// The computed value of a registered custom property; `None` if it does not match.
pub(crate) fn compute(syntax: &str, css: &str, cx: &Cx) -> Option<Str> {
    if syntax.trim() == "*" { Some(css.into()) } else { parse(syntax, css, cx).map(write) }
}

/// Combine two computed values of a registered custom property.
pub(crate) fn combine_values(syntax: &str, a: &str, b: &str, t: Mix) -> Option<Str> {
    if syntax.trim() == "*" {
        return None;
    }
    let cx = Cx::new(Default::default());
    let ((sep, a), (_, b)) = (parse(syntax, a, &cx)?, parse(syntax, b, &cx)?);
    if a.len() != b.len() {
        return None;
    }
    let parts: Option<Vec<Typed>> = a.iter().zip(&b).map(|(a, b)| Typed::combine(a, b, t)).collect();
    parts.map(|p| write((sep, p)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn substitution() {
        let mut vars = |n: &str| -> Option<Str> {
            Some(match n {
                "--a" => "1px".into(),
                "--n" => "10".into(),
                "--empty" => "".into(),
                "env:safe-area-inset-top" => "0px".into(),
                _ => return None,
            })
        };
        let mut sub = |s: &str| substitute(s, &mut vars);
        assert_eq!(sub("calc(var(--a) + VAR( --a ))").as_deref(), Some("calc(1px + 1px)"));
        assert_eq!(sub("var(--x, var(--y, rgb(1, 2, 3))) x").as_deref(), Some("rgb(1, 2, 3) x"));
        assert_eq!(sub("var(--n)px").as_deref(), Some("10/**/px"));
        assert_eq!(sub(r"var(--\61, red)").as_deref(), Some("1px"));
        assert_eq!(sub(r"var(--x\,y, red)").as_deref(), Some("red"));
        assert_eq!(sub("a var(--empty) b").as_deref(), Some("a  b"));
        assert_eq!(sub("var(--x,)").as_deref(), Some(""));
        assert_eq!(sub("var(--x)"), None);
        assert_eq!(sub("'var(--a)' my-var(--a)").as_deref(), Some("'var(--a)' my-var(--a)"));
        assert_eq!(sub("env(safe-area-inset-top, 9px) env(nope, 2px)").as_deref(), Some("0px 2px"));
    }

    #[test]
    fn registered() {
        let cx = Cx::new(Default::default());
        assert_eq!(compute("<length>", "2em", &cx).as_deref(), Some("32px"));
        assert_eq!(compute("<length>", "red", &cx), None);
        assert_eq!(compute("<color> | none", "none", &cx).as_deref(), Some("none"));
        assert_eq!(compute("<number>#", "1, 2", &cx).as_deref(), Some("1, 2"));
        assert_eq!(combine_values("<angle>", "0deg", "360deg", Mix::At(0.25)).as_deref(), Some("90deg"));
        assert_eq!(combine_values("<color>", "rgb(0, 0, 0)", "rgb(255, 255, 255)", Mix::At(0.0)).as_deref(), Some("rgb(0, 0, 0)"));
    }
}
