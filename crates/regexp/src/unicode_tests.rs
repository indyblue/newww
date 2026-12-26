//! Property sets against the data in test262, plus case and normalization.

use super::*;
use std::path::Path;

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim().trim_start_matches("0x"), 16).unwrap()
}

/// The set in `const matchSymbols = buildString({...})` of a generated test.
fn match_symbols(source: &str) -> CharSet {
    let start = source.find("const matchSymbols").unwrap();
    let source = &source[start..start + source[start..].find("});").unwrap()];
    let (lone, ranges) = source.split_once("ranges:").unwrap();
    let numbers = |s: &str| -> Vec<u32> {
        s.split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| w.starts_with("0x"))
            .map(hex)
            .collect()
    };
    let lone = numbers(lone).into_iter().map(|c| (c, c + 1));
    let ranges = numbers(ranges);
    let ranges = ranges.as_chunks::<2>().0.iter().map(|&[s, e]| (s, e + 1));
    CharSet::from_ranges(lone.chain(ranges).collect())
}

/// Skipped without `refs/`.
#[test]
fn properties_match_test262() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../refs/test262/test/built-ins/RegExp/property-escapes/generated");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut count = 0;
    for path in entries
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some())
    {
        let source = std::fs::read_to_string(&path).unwrap();
        let expected = match_symbols(&source);
        // Every spelling tested, such as `\p{sc=Grek}` and `\p{Script=Greek}`.
        for property in source
            .split("/^\\p{")
            .skip(1)
            .map(|s| s.split_once('}').unwrap().0)
        {
            let set = match property.split_once('=') {
                Some(("Script" | "sc", v)) => script(v, false),
                Some(("Script_Extensions" | "scx", v)) => script(v, true),
                Some((_, v)) => general_category(v),
                None => general_category(property).or_else(|| binary_property(property)),
            };
            assert!(set.as_ref() == Some(&expected), "{property}");
            count += 1;
        }
    }
    assert!(count > 1000, "only {count} properties found");
}

#[test]
fn identifiers() {
    let agree = |f: fn(u32) -> bool, name| {
        let set = binary_property(name).unwrap();
        (0..LIMIT).find(|&c| f(c) != set.contains(c))
    };
    assert_eq!(agree(is_id_start, "ID_Start"), None);
    assert_eq!(agree(is_id_continue, "ID_Continue"), None);
    assert_eq!(agree(is_case_ignorable, "Case_Ignorable"), None);
    assert_eq!(agree(is_cased, "Cased"), None);
}

/// The standard library may know a newer Unicode version, so only mappings among
/// characters assigned in ours are compared.
#[test]
fn case_mappings_match_std() {
    let assigned = binary_property("Assigned").unwrap();
    let known = |m: &[u32]| m.iter().all(|&c| assigned.contains(c));
    let mut compared = 0;
    for c in (0..LIMIT).filter_map(char::from_u32) {
        let upper: Vec<u32> = c.to_uppercase().map(u32::from).collect();
        let lower: Vec<u32> = c.to_lowercase().map(u32::from).collect();
        if known(&upper) && known(&lower) {
            assert_eq!(*to_upper(c.into()), upper[..], "{c:?}");
            assert_eq!(*to_lower(c.into()), lower[..], "{c:?}");
            compared += 1;
        }
    }
    assert!(compared > 150_000);
}

#[test]
fn case_sets_agree_with_canonicalize() {
    for unicode in [false, true] {
        let mut classes = std::collections::HashMap::<u32, Vec<u32>>::new();
        for c in 0..LIMIT {
            classes.entry(canonicalize(c, unicode)).or_default().push(c);
        }
        for (&k, members) in classes.iter().filter(|(_, m)| m.len() > 1) {
            assert_eq!(canonicalize(k, unicode), k);
            for &c in members {
                let variants = case_variants(c, unicode);
                assert_eq!(variants.chars().collect::<Vec<_>>(), *members);
                let closed = CharSet::single(c)
                    .canonicalize(unicode)
                    .close_over_case(unicode);
                assert_eq!(closed, variants);
            }
        }
    }
}

fn norm(s: &str, form: Normalization) -> String {
    String::from_utf16(&normalize(&s.encode_utf16().collect::<Vec<_>>(), form)).unwrap()
}

#[test]
fn normalization() {
    use Normalization::*;
    let check = |s: &str, nfc: &str, nfd: &str, nfkc: &str, nfkd: &str| {
        assert_eq!(norm(s, Nfc), nfc, "NFC {s:?}");
        assert_eq!(norm(s, Nfd), nfd, "NFD {s:?}");
        assert_eq!(norm(s, Nfkc), nfkc, "NFKC {s:?}");
        assert_eq!(norm(s, Nfkd), nfkd, "NFKD {s:?}");
    };
    check("", "", "", "", "");
    check("é", "é", "e\u{301}", "é", "e\u{301}");
    // test262 String/prototype/normalize
    check(
        "\u{1e9b}\u{323}",
        "\u{1e9b}\u{323}",
        "\u{17f}\u{323}\u{307}",
        "\u{1e69}",
        "s\u{323}\u{307}",
    );
    // Hangul, singletons, composition exclusions, compatibility forms
    check(
        "각",
        "각",
        "\u{1100}\u{1161}\u{11a8}",
        "각",
        "\u{1100}\u{1161}\u{11a8}",
    );
    check(
        "\u{1100}\u{1161}\u{11a7}",
        "가\u{11a7}",
        "\u{1100}\u{1161}\u{11a7}",
        "가\u{11a7}",
        "\u{1100}\u{1161}\u{11a7}",
    );
    check("\u{212b}", "\u{c5}", "A\u{30a}", "\u{c5}", "A\u{30a}");
    check(
        "\u{958}",
        "\u{915}\u{93c}",
        "\u{915}\u{93c}",
        "\u{915}\u{93c}",
        "\u{915}\u{93c}",
    );
    check("ﬁ①㍿", "ﬁ①㍿", "ﬁ①㍿", "fi1株式会社", "fi1株式会社");
    // Reordering and blocking of marks
    check(
        "a\u{315}\u{300}\u{5ae}\u{300}b",
        "\u{e0}\u{5ae}\u{300}\u{315}b",
        "a\u{5ae}\u{300}\u{300}\u{315}b",
        "\u{e0}\u{5ae}\u{300}\u{315}b",
        "a\u{5ae}\u{300}\u{300}\u{315}b",
    );
    check(
        "\u{1d15e}",
        "\u{1d157}\u{1d165}",
        "\u{1d157}\u{1d165}",
        "\u{1d157}\u{1d165}",
        "\u{1d157}\u{1d165}",
    );
    assert_eq!(
        normalize(&[0xd800, 0xe9, 0xdc00], Nfd),
        [0xd800, 0x65, 0x301, 0xdc00]
    );
}

#[test]
fn normalization_invariants() {
    use Normalization::*;
    for c in (0x80..LIMIT).filter_map(char::from_u32) {
        let s = c.to_string();
        let (d, kd) = (norm(&s, Nfd), norm(&s, Nfkd));
        let (nfc, nfkc) = (norm(&s, Nfc), norm(&s, Nfkc));
        assert_eq!(norm(&d, Nfc), nfc);
        assert_eq!(norm(&nfc, Nfd), d);
        assert_eq!(norm(&nfc, Nfc), nfc);
        assert_eq!(norm(&kd, Nfkc), nfkc);
        assert_eq!(norm(&d, Nfkd), kd);
    }
}
