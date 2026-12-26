//! Runs the parts of test262 that are simple enough to read without a JS
//! engine: one-line assertions on regex literals, generated `v` flag cases and
//! negative syntax tests. Skipped without `refs/`.

use nw_regexp::{Input, Regex, validate};
use std::path::{Path, PathBuf};

fn files(dir: &str) -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../refs/test262/test");
    let Ok(entries) = std::fs::read_dir(root.join(dir)) else {
        return vec![];
    };
    entries
        .map(|e| e.unwrap().path())
        .flat_map(|p| {
            if p.is_dir() {
                files(&format!("{dir}/{}", p.file_name().unwrap().display()))
            } else {
                vec![p]
            }
        })
        .collect()
}

fn has_refs() -> bool {
    !files("built-ins/RegExp").is_empty()
}

/// Reads a regex literal: (source, flags, rest).
fn regex_literal(s: &str) -> Option<(&str, &str, &str)> {
    let s = s.strip_prefix('/')?;
    let (mut in_class, mut escaped) = (false, false);
    let end = s.find(|c| {
        let was_escaped = std::mem::take(&mut escaped);
        match c {
            _ if was_escaped => {}
            '\\' => escaped = true,
            '[' => in_class = true,
            ']' => in_class = false,
            '/' => return !in_class,
            _ => {}
        }
        false
    })?;
    let (source, rest) = (&s[..end], &s[end + 1..]);
    let flags = rest
        .find(|c: char| !c.is_ascii_alphabetic())
        .unwrap_or(rest.len());
    (!source.contains(['\n', '\r', '\u{2028}', '\u{2029}'])).then_some((
        source,
        &rest[..flags],
        &rest[flags..],
    ))
}

/// Reads a string literal: (value, rest).
fn string_literal(s: &str) -> Option<(Vec<u16>, &str)> {
    let quote = s.chars().next().filter(|c| "'\"".contains(*c))?;
    let mut rest = &s[1..];
    let mut out = Vec::new();
    loop {
        let c = rest.chars().next()?;
        rest = &rest[c.len_utf8()..];
        if c == quote {
            return Some((out, rest));
        }
        if c != '\\' {
            out.extend_from_slice(c.encode_utf16(&mut [0; 2]));
            continue;
        }
        let e = rest.chars().next()?;
        rest = &rest[e.len_utf8()..];
        let (digits, skip) = match e {
            'x' => (rest.get(..2)?, 2),
            'u' if rest.starts_with('{') => {
                let end = rest.find('}')?;
                (&rest[1..end], end + 1)
            }
            'u' => (rest.get(..4)?, 4),
            _ => {
                out.push(match e {
                    'n' => 10,
                    'r' => 13,
                    't' => 9,
                    'v' => 11,
                    'f' => 12,
                    'b' => 8,
                    '0' => 0,
                    _ => e as u16,
                });
                continue;
            }
        };
        rest = &rest[skip..];
        match u32::from_str_radix(digits, 16).ok()? {
            c @ ..0x10000 => out.push(c as u16),
            c => out.extend_from_slice(char::from_u32(c)?.encode_utf16(&mut [0; 2])),
        }
    }
}

type Captures = Vec<Option<Vec<u16>>>;

fn exec(source: &str, flags: &str, input: &[u16]) -> Option<Captures> {
    let source_units: Vec<u16> = source.encode_utf16().collect();
    let re = Regex::compile(&source_units, flags)
        .unwrap_or_else(|e| panic!("/{source}/{flags} does not compile: {e}"));
    let captures = re.exec(Input::Utf16(input), 0, &mut || false).unwrap()?;
    Some(
        captures
            .iter()
            .map(|c| c.map(|(s, e)| input[s..e].to_vec()))
            .collect(),
    )
}

/// Reads `[a, undefined, ...]` or `null`.
fn expected_captures(s: &str) -> Option<Option<Captures>> {
    if s.starts_with("null") {
        return Some(None);
    }
    let mut s = s.strip_prefix('[')?;
    let mut out = Vec::new();
    loop {
        if let Some(rest) = s.strip_prefix("undefined") {
            out.push(None);
            s = rest;
        } else {
            let (value, rest) = string_literal(s)?;
            out.push(Some(value));
            s = rest;
        }
        match s.strip_prefix(',') {
            Some(rest) => s = rest.trim_start(),
            None => return s.starts_with(']').then_some(Some(out)),
        }
    }
}

enum Outcome {
    Captures(Option<Captures>),
    Test(bool),
}

/// Evaluates `"s".match(/r/)`, `/r/.exec("s")` or `/r/.test("s")`.
fn evaluate(s: &str) -> Option<(Outcome, &str)> {
    if let Some((source, flags, rest)) = regex_literal(s) {
        let (method, rest) = rest.strip_prefix('.')?.split_once('(')?;
        let (input, rest) = string_literal(rest)?;
        let rest = rest.strip_prefix(')')?;
        return match method {
            "exec" => Some((Outcome::Captures(exec(source, flags, &input)), rest)),
            "test" => Some((Outcome::Test(exec(source, flags, &input).is_some()), rest)),
            _ => None,
        };
    }
    let (input, rest) = string_literal(s)?;
    let (source, flags, rest) = regex_literal(rest.strip_prefix(".match(")?)?;
    if flags.contains('g') {
        return None;
    }
    Some((
        Outcome::Captures(exec(source, flags, &input)),
        rest.strip_prefix(')')?,
    ))
}

/// Returns whether the line was understood.
fn check_line(line: &str) -> Option<()> {
    if let Some(s) = line.strip_prefix("assert(") {
        let (s, negate) = s.strip_prefix('!').map_or((s, false), |s| (s, true));
        let (Outcome::Test(result), rest) = evaluate(s)? else {
            return None;
        };
        if !rest.starts_with([',', ')']) {
            return None;
        }
        assert_ne!(result, negate, "{line}");
        return Some(());
    }
    let s = line
        .strip_prefix("assert.sameValue(")
        .or_else(|| line.strip_prefix("assert.compareArray("))?;
    let (outcome, rest) = evaluate(s)?;
    let rest = rest.strip_prefix(',')?.trim_start();
    match outcome {
        Outcome::Test(result) => {
            let expected = rest.starts_with("true");
            if !expected && !rest.starts_with("false") {
                return None;
            }
            assert_eq!(result, expected, "{line}");
        }
        Outcome::Captures(result) => assert_eq!(result, expected_captures(rest)?, "{line}"),
    }
    Some(())
}

#[test]
fn one_line_assertions() {
    if !has_refs() {
        return;
    }
    let mut count = 0;
    for path in files("built-ins/RegExp")
        .into_iter()
        .chain(files("language/literals/regexp"))
    {
        // Some files contain invalid UTF-8 or raw line separators on purpose.
        let Ok(source) = std::fs::read_to_string(&path) else {
            continue;
        };
        count += source
            .lines()
            .filter(|l| check_line(l.trim()).is_some())
            .count();
    }
    assert!(count > 300, "only {count} assertions understood");
}

/// The string literals of the array following a key.
fn string_list(source: &str, key: &str) -> Vec<Vec<u16>> {
    let start = source.find(key).unwrap() + key.len();
    let list = source[start..].lines().skip(1).map(str::trim);
    list.map_while(|l| string_literal(l).map(|(s, _)| s))
        .collect()
}

#[test]
fn generated_unicode_sets() {
    let mut count = 0;
    let dirs = [
        "unicodeSets/generated",
        "property-escapes/generated/strings",
    ];
    for path in dirs
        .iter()
        .flat_map(|d| files(&format!("built-ins/RegExp/{d}")))
    {
        let source = std::fs::read_to_string(&path).unwrap();
        let Some((_, literal)) = source.split_once("regExp: ") else {
            continue;
        };
        let (pattern, flags, _) = regex_literal(literal).unwrap();
        let units: Vec<u16> = pattern.encode_utf16().collect();
        let re = Regex::compile(&units, flags).unwrap();
        let test = |s: &[u16]| {
            re.exec(Input::Utf16(s), 0, &mut || false)
                .unwrap()
                .is_some()
        };
        for s in string_list(&source, "\n  matchStrings:") {
            assert!(test(&s), "{path:?} {}", String::from_utf16_lossy(&s));
            count += 1;
        }
        // Like testPropertyOfStrings: with `+`, some of these match on their own.
        if source.contains("nonMatchStrings:") {
            let strings = string_list(&source, "nonMatchStrings:");
            assert!(
                !test(&strings.concat()) || !strings.iter().any(|s| test(s)),
                "{path:?}"
            );
            count += strings.len();
        }
    }
    assert!(count > 5000 || !has_refs(), "only {count} strings checked");
}

#[test]
fn negative_syntax() {
    let mut count = 0;
    let dirs = ["language/literals/regexp", "built-ins/RegExp"];
    for path in dirs.iter().flat_map(|d| files(d)) {
        let Ok(source) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Some((meta, code)) = source.split_once("---*/") else {
            continue;
        };
        if !meta.contains("negative:") || !meta.contains("phase: parse") {
            continue;
        }
        for line in code
            .lines()
            .filter(|l| !l.starts_with("//") && !l.starts_with("/*"))
        {
            // What is left are errors in the literal, not in the pattern.
            let Some((pattern, flags, rest)) = regex_literal(line) else {
                continue;
            };
            if rest.starts_with(['\\', '.']) || rest.starts_with("/.") {
                continue;
            }
            let units: Vec<u16> = pattern.encode_utf16().collect();
            assert!(
                validate(&units, flags).is_err(),
                "{path:?}: /{pattern}/{flags}"
            );
            count += 1;
        }
    }
    assert!(count > 200 || !has_refs(), "only {count} patterns checked");
}
