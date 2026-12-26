//! What is special about upper and lower case in Turkish, Azerbaijani and Lithuanian.

use super::*;
use nw_regexp::unicode::{combining_class, is_soft_dotted, push_utf16};

const DOT_ABOVE: u32 = 0x307;

/// Whether the text after a letter puts a mark above it, and where the first one is.
fn mark_above(rest: &[u32]) -> Option<usize> {
    let i = rest.iter().position(|&c| matches!(combining_class(c), 0 | 230))?;
    (combining_class(rest[i]) != 0).then_some(i)
}

/// Replaces what the language treats in its own way. The usual rules do the rest.
pub(in crate::builtins) fn prepare_case(ctx: &mut Context, s: JsStr, locales: &Value, upper: bool) -> JsResult<JsStr> {
    let list = locale::locale_list(ctx, locales)?;
    let turkic = match list.first().map(|t| t.language.as_str()) {
        Some("tr" | "az") => true,
        Some("lt") => false,
        _ => return Ok(s),
    };
    let mut text = Vec::new();
    let mut at = 0;
    while at < s.len() {
        let (c, n) = s.code_point_at(at);
        text.push(c);
        at += n;
    }
    let mut out: Vec<u16> = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let c = text[i];
        i += 1;
        let above = mark_above(&text[i..]).map(|n| i + n);
        let dot = above.filter(|&n| text[n] == DOT_ABOVE);
        let is = |list: &str| list.chars().any(|l| l as u32 == c);
        let new: &[u32] = match (turkic, upper) {
            (true, true) if is("i") => &[0x130],
            (true, false) if is("İ") => &[0x69],
            (true, false) if is("I") => match dot {
                Some(n) => {
                    text.remove(n);
                    &[0x69]
                }
                None => &[0x131],
            },
            (false, true) if dot.is_some() && is_soft_dotted(c) => {
                text.remove(dot.unwrap_or(i));
                &[c]
            }
            (false, false) if is("IJĮ") && above.is_some() => &[c, DOT_ABOVE],
            (false, false) if is("Ì") => &[0x69, DOT_ABOVE, 0x300],
            (false, false) if is("Í") => &[0x69, DOT_ABOVE, 0x301],
            (false, false) if is("Ĩ") => &[0x69, DOT_ABOVE, 0x303],
            _ => &[c],
        };
        new.iter().for_each(|&c| push_utf16(&mut out, c));
    }
    Ok(JsStr::from_utf16_vec(out))
}
