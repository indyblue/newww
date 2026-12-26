//! Lists declarations and selectors of real stylesheets that the parser rejects, and times
//! parsing: `cargo run --release --example css_report -- file.css...`

use nw_dom::properties::PropertyId;
use nw_dom::selector::parse_selector;
use nw_dom::stylesheet::{Origin, StyleSheet, supports};
use std::collections::BTreeMap;

/// Rough scan: enough structure to find preludes and declarations.
fn scan(css: &str, bad: &mut BTreeMap<String, usize>) {
    let b = css.as_bytes();
    let (mut start, mut i, mut depth) = (0, 0, 0);
    let mut blocks: Vec<bool> = Vec::new();
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let end = css[i + 2..].find("*/").map_or(b.len(), |e| i + 4 + e);
                if css[start..i].trim().is_empty() {
                    start = end;
                }
                i = end;
                continue;
            }
            b'\\' => i += 1,
            q @ (b'"' | b'\'') => {
                i += 1;
                while i < b.len() && b[i] != q {
                    i += 1 + (b[i] == b'\\') as usize;
                }
            }
            b'(' => depth += 1,
            b')' => depth -= 1,
            b'{' | b'}' | b';' if depth == 0 => {
                let text = css[start..i].trim();
                let skip = blocks.last() == Some(&true);
                if b[i] == b'{' {
                    let descriptors = ["@font-face", "@property", "@keyframes", "@-", "@page", "@counter-style"].iter().any(|a| text.starts_with(a));
                    if !text.starts_with('@') && !skip && parse_selector(text).is_err() {
                        *bad.entry(format!("selector {text}")).or_default() += 1;
                    }
                    blocks.push(descriptors || skip);
                } else if let Some((name, value)) = text.split_once(':').filter(|_| !skip && !text.starts_with('@')) {
                    let value = value.trim().trim_end_matches("!important").trim();
                    let name = name.trim();
                    if !name.starts_with("--") && !supports(name, value) {
                        let known = PropertyId::from_name(name).is_some();
                        *bad.entry(if known { format!("value {name}: {value}") } else { format!("property {name}") }).or_default() += 1;
                    }
                }
                if b[i] == b'}' {
                    blocks.pop();
                }
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
}

fn main() {
    let mut bad = BTreeMap::new();
    for path in std::env::args().skip(1) {
        let css = std::fs::read_to_string(&path).expect(&path);
        let t = std::time::Instant::now();
        let sheet = StyleSheet::parse(&css, Origin::Author);
        println!("{path}: {} KB, {} rules, {:.1?}", css.len() / 1024, sheet.rules.len(), t.elapsed());
        scan(&css, &mut bad);
    }
    for (what, n) in bad {
        println!("{n:5} {}", what.chars().take(160).collect::<String>());
    }
}
