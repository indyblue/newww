//! Cases ported from QuickJS tests/test_builtin.js and test262
//! test/built-ins/RegExp and test/language/literals/regexp.

use nw_regexp::{ExecError, Input, Regex, unicode, validate};

/// Decodes `\uXXXX` so that lone surrogates can be written in inputs; all other
/// characters stand for themselves.
fn units(s: &str) -> Vec<u16> {
    let mut parts = s.split("\\u");
    let mut out: Vec<u16> = parts.next().unwrap_or_default().encode_utf16().collect();
    for part in parts {
        out.push(u16::from_str_radix(&part[..4], 16).unwrap());
        out.extend(part[4..].encode_utf16());
    }
    out
}

type Captures = Vec<Option<(usize, usize)>>;

/// Matches against every applicable input encoding and checks that they agree.
fn exec_at(pattern: &str, flags: &str, input: &str, start: usize) -> Option<Captures> {
    let source: Vec<u16> = pattern.encode_utf16().collect();
    let re = Regex::compile(&source, flags)
        .unwrap_or_else(|e| panic!("/{pattern}/{flags} does not compile: {e}"));
    let input = units(input);
    let run = |i| re.exec(i, start, &mut || false).unwrap();
    let result = run(Input::Utf16(&input));
    if let Ok(latin1) = input
        .iter()
        .map(|&u| u8::try_from(u))
        .collect::<Result<Vec<_>, _>>()
    {
        assert_eq!(
            result,
            run(Input::Latin1(&latin1)),
            "/{pattern}/{flags}: Latin-1 differs"
        );
    }
    result
}

/// The captured strings of the first match.
fn exec(pattern: &str, flags: &str, input: &str) -> Option<Vec<Option<String>>> {
    let text = units(input);
    exec_at(pattern, flags, input, 0).map(|captures| {
        captures
            .into_iter()
            .map(|c| c.map(|(s, e)| String::from_utf16_lossy(&text[s..e])))
            .collect()
    })
}

fn test(pattern: &str, flags: &str, input: &str) -> bool {
    exec_at(pattern, flags, input, 0).is_some()
}

/// `input.replace(/pattern/g, "X")` for matches that are not empty.
fn replace(pattern: &str, flags: &str, input: &str) -> String {
    let text = units(input);
    let (mut out, mut pos) = (Vec::new(), 0);
    while let Some(captures) = exec_at(pattern, flags, input, pos) {
        let (start, end) = captures[0].unwrap();
        out.extend_from_slice(&text[pos..start]);
        out.push(u16::from(b'X'));
        assert!(end > start);
        pos = end;
    }
    out.extend_from_slice(&text[pos..]);
    String::from_utf16_lossy(&out)
}

/// Checks the captures; `_` is an unset group.
macro_rules! captures {
    ($pattern:expr, $flags:expr, $input:expr, [$($capture:tt),*]) => {
        assert_eq!(
            exec($pattern, $flags, $input),
            Some(vec![$(captures!(@ $capture)),*]),
            "/{}/{} on {:?}", $pattern, $flags, $input
        )
    };
    (@ _) => { None };
    (@ $capture:expr) => { Some(String::from($capture)) };
}

#[track_caller]
fn matched(pattern: &str, flags: &str, input: &str) {
    assert!(
        test(pattern, flags, input),
        "/{pattern}/{flags} should match {input:?}"
    );
}

#[track_caller]
fn no_match(pattern: &str, flags: &str, input: &str) {
    assert!(
        !test(pattern, flags, input),
        "/{pattern}/{flags} should not match {input:?}"
    );
}

#[track_caller]
fn invalid(pattern: &str, flags: &str) {
    let source: Vec<u16> = pattern.encode_utf16().collect();
    assert!(
        validate(&source, flags).is_err(),
        "/{pattern}/{flags} should be invalid"
    );
    assert!(Regex::compile(&source, flags).is_err());
}

#[track_caller]
fn valid(pattern: &str, flags: &str) {
    let source: Vec<u16> = pattern.encode_utf16().collect();
    if let Err(e) = validate(&source, flags).and(Regex::compile(&source, flags)) {
        panic!("/{pattern}/{flags} should be valid: {e}");
    }
}

#[test]
fn quickjs_basics() {
    captures!("(b+)c", "", "abbbbbc", ["bbbbbc", "bbbbb"]);
    captures!(r"\x61", "", "a", ["a"]);
    captures!(r"\u0061", "", "a", ["a"]);
    captures!(r"\ca", "", "\x01", ["\x01"]);
    captures!(r"\\a", "", r"\a", [r"\a"]);
    captures!(r"\c0", "", r"\c0", [r"\c0"]);
    captures!(r"(\.(?=com|org)|\/)", "", "ah.com", [".", "."]);
    no_match(r"(\.(?!com|org)|\/)", "", "ah.com");
    assert_eq!(
        exec_at("(?=(a+))", "", "baaabac", 0),
        Some(vec![Some((1, 1)), Some((1, 4))])
    );
    captures!(
        "(z)((a+)?(b+)?(c))*",
        "",
        "zaacbbbcac",
        ["zaacbbbcac", "z", "ac", "a", _, "c"]
    );
    captures!("\0a", "", "\0a", ["\0a"]);
    captures!("{1a}", "", "{1a}", ["{1a}"]);
    captures!("a{1+", "", "a{11", ["a{11"]);
}

#[test]
fn quickjs_zero_length_iterations() {
    captures!("(?:(?=(abc)))a", "", "abc", ["a", "abc"]);
    captures!("(?:(?=(abc)))?a", "", "abc", ["a", _]);
    captures!("(?:(?=(abc))){0,2}a", "", "abc", ["a", _]);
    captures!("(?:(?=(abc))){1,1}a", "", "abc", ["a", "abc"]);
    captures!("(?:(?=(abc))){2,}a", "", "abc", ["a", "abc"]);
    captures!(r"(?:|[\w])+([0-9])", "", "123a23", ["123a23", "3"]);
    no_match("()*?a", "", ",");
    captures!("(a?b??)*", "", "ab", ["ab", "b"]);
    captures!("(?:a*?)*?b", "", "aab", ["aab"]);
    captures!("(?:a?){3}b", "", "aab", ["aab"]);
    captures!("(a*)*", "", "b", ["", _]);
    captures!("(a*)+", "", "b", ["", ""]);
    captures!("(?:a*?){2,4}?c", "", "aaac", ["aaac"]);
}

#[test]
fn quickjs_ignore_case() {
    let s = "aAbBcC#4";
    assert_eq!(replace(r"\p{Lower}", "gu", s), "XAXBXC#4");
    assert_eq!(replace(r"\p{Lower}", "gui", s), "XXXXXX#4");
    assert_eq!(replace(r"\p{Upper}", "gui", s), "XXXXXX#4");
    assert_eq!(replace(r"\P{Lower}", "gui", s), "XXXXXXXX");
    assert_eq!(replace(r"\P{Upper}", "gui", s), "XXXXXXXX");
    assert_eq!(replace("[^b]", "gui", "aAbBcC"), "XXbBXX");
    assert_eq!(replace("[^A-B]", "gui", "aAbBcC"), "aAbBXX");
    assert_eq!(replace(r"\p{Lower}", "gvi", s), "XXXXXX#4");
    assert_eq!(replace(r"\P{Lower}", "gvi", s), "aAbBcCXX");
    assert_eq!(replace(r"[^\P{Lower}]", "gvi", s), "XXXXXX#4");
    assert_eq!(replace(r"\P{Upper}", "gvi", s), "aAbBcCXX");
    assert_eq!(replace("[^b]", "gvi", "aAbBcC"), "XXbBXX");
    assert_eq!(replace("[^A-B]", "gvi", "aAbBcC"), "aAbBXX");
    assert_eq!(replace("[[a-c]&&B]", "gvi", "aAbBcC"), "aAXXcC");
    assert_eq!(replace("[[a-c]--B]", "gvi", "aAbBcC"), "XXbBXX");
    assert_eq!(replace(r"[\q{AbC}]", "gvi", "abcAbC"), "XX");
    assert_eq!(replace(r"[\q{BC|A}]", "gvi", "abcAbC"), "XXXX");
    assert_eq!(replace(r"[\q{BC|A}--a]", "gvi", "abcAbC"), "aXAX");
}

#[test]
fn case_folding_follows_the_flags() {
    // u-case-mapping.js
    no_match(r"\u212a", "i", "k");
    no_match(r"\u212a", "i", "K");
    no_match(r"\u212a", "u", "k");
    matched(r"\u212a", "iu", "k");
    matched(r"\u212a", "iu", "K");
    matched("k", "iu", r"\u212a");
    matched("S", "iv", r"\u017f");
    no_match("S", "i", r"\u017f");
    // unicode_full_case_folding.js
    matched(r"\u0390", "ui", r"\u1fd3");
    matched(r"\u1fd3", "ui", r"\u0390");
    matched(r"\u03b0", "ui", r"\u1fe3");
    matched(r"\ufb05", "ui", r"\ufb06");
    matched(r"\ufb06", "ui", r"\ufb05");
    // Not simple case folding: upper casing gives two characters.
    no_match("\u{df}", "i", "\u{1e9e}");
    matched("\u{df}", "iu", "\u{1e9e}");
    matched("[^x]", "iu", "\u{17f}");
    // Word characters gain U+017F and U+212A only with u and i.
    matched(r"\w", "ui", r"\u017f");
    no_match(r"\w", "u", r"\u017f");
    no_match(r"\w", "i", r"\u017f");
    no_match(r"\W", "ui", r"\u212a");
    no_match(r"[\W]", "ui", "k");
    matched(r"[^\W]", "vi", r"\u212a");
    matched(r"\b", "ui", r"\u017f");
    no_match(r"\b", "u", r"\u017f");
    matched(r"\B", "u", r"\u017f");
    matched(r"\u{10400}", "ui", "\u{10428}");
    captures!("(aB)\\1", "i", "abAB", ["abAB", "ab"]);
}

#[test]
fn last_index_inside_a_surrogate_pair() {
    assert_eq!(exec_at("(?:)", "gu", "🐱", 1), Some(vec![Some((0, 0))]));
    assert_eq!(
        exec_at("(?:)", "gu", r"a\udc00", 1),
        Some(vec![Some((1, 1))])
    );
    assert_eq!(
        exec_at(r"\u{10000}", "vgd", "\u{10000}_\u{10000}", 1),
        Some(vec![Some((0, 2))])
    );
    assert_eq!(exec_at(r"\udf06", "u", r"\ud834\udf06", 0), None);
    assert_eq!(
        exec_at(r"\udf06", "", r"\ud834\udf06", 0),
        Some(vec![Some((1, 2))])
    );
    assert_eq!(exec_at("a", "", "a", 2), None);
    assert_eq!(exec_at("", "", "a", 1), Some(vec![Some((1, 1))]));
}

#[test]
fn sticky() {
    assert_eq!(exec_at("a", "y", "ba", 0), None);
    assert_eq!(exec_at("a", "y", "ba", 1), Some(vec![Some((1, 2))]));
    // y-assertion-start.js
    assert_eq!(exec_at("^a", "y", "ba", 1), None);
    assert_eq!(exec_at("^a", "my", "\na", 1), Some(vec![Some((1, 2))]));
    assert_eq!(
        exec_at("(?<=^(\\w+))def", "y", "abcdefdef", 3).unwrap()[0],
        Some((3, 6))
    );
}

#[test]
fn surrogate_pairs() {
    matched(r"^[\ud834\udf06]$", "u", r"\ud834\udf06");
    no_match(r"[\ud800\udc00]", "u", r"\ud800");
    no_match(r"[\ud800\udc00]", "u", r"\udc00");
    matched("^.$", "u", r"\ud800\udc00");
    no_match("^.$", "", r"\ud800\udc00");
    matched(r"^\S$", "u", r"\ud800\udc00");
    no_match(r"(.+).*\1", "u", r"\ud800\udc00\ud800");
    matched("𝌆{2}", "u", "𝌆𝌆");
    matched("^[💩-💫]$", "u", "💪");
    no_match("^[^🧡]", "u", "🧡");
    matched(r"^[^x]$", "u", "💩");
    no_match(r"\ud83d", "u", "💩");
    matched(r"\ud83d", "", "💩");
    matched(r"(?<=\ud83d)\udca9", "", "💩");
    no_match(r"(?<=\ud83d)", "u", "💩");
    matched("(?<=^💩)x", "u", "💩x");
    captures!("(.*)(.)", "u", "a💩💩", ["a💩💩", "a💩", "💩"]);
    captures!("(.*?)(💩+)$", "u", "a💩💩", ["a💩💩", "a", "💩💩"]);
    // u-unicode-esc.js
    matched(r"\u{0}", "u", "\0");
    matched(r"^\u{03f}$", "u", "?");
    matched(r"^\u{000000003f}$", "u", "?");
    matched(r"^\u{3}$", "", "uuu");
}

#[test]
fn quantifiers() {
    captures!("a{2,3}", "", "aaaa", ["aaa"]);
    captures!("a{2,3}?", "", "aaaa", ["aa"]);
    captures!("(ab){2,3}?b?", "", "abababab", ["abab", "ab"]);
    captures!("(a[ab]?){2,3}c", "", "aabac", ["aabac", "a"]);
    captures!("a*?$", "", "aaa", ["aaa"]);
    captures!("^a*?b", "", "aaab", ["aaab"]);
    captures!("a+?a{2}b", "", "aaaab", ["aaaab"]);
    captures!("[a-z]+ing", "", "singinging!", ["singinging"]);
    captures!("[a-z]+?ing", "", "singinging!", ["sing"]);
    captures!("(aa|aabaac|ba|b|c)*", "", "aabaac", ["aaba", "ba"]);
    captures!("(a*)b\\1+", "", "baaaac", ["b", ""]);
    captures!("a{0}b", "", "ab", ["b"]);
    captures!("(a){0}b", "", "ab", ["b", _]);
    captures!("x*y+$", "", "xxxyyyzyy", ["yy"]);
    captures!("\"[^\"]*?\"", "", "a \"bc\" \"", ["\"bc\""]);
    no_match("b{9007199254740991}", "u", "");
    no_match("b{9007199254740991,}?", "", "a");
    no_match("b{9007199254740991,9007199254740991}", "", "b");
    captures!("(?:){4294967295}a", "", "ba", ["a"]);
    invalid("a{2,1}", "");
    invalid("a{9007199254740991,9007199254740990}", "");
    for p in [
        "*", "+a", "a**", "?", "{2}", "{2,}", "{2,3}", "^*", r"\b+", "a|*", "(?:+)",
    ] {
        invalid(p, "");
        invalid(p, "u");
    }
    for p in [".(?<=.)?", ".(?<!.)?", ".(?<=.){2,3}", ".(?<!.){2,3}"] {
        invalid(p, "");
        invalid(p, "u");
    }
    for p in ["(?=a)*", "(?!a)?b", "(?=.){2,3}"] {
        valid(p, "");
        invalid(p, "u");
    }
}

#[test]
fn annex_b() {
    for p in [
        "{", "}", "]", "a{", "a{b", "a{,5}", r"\_", "x{1", "^{", r"\a", r"\8", r"\M", r"\-",
    ] {
        valid(p, "");
        invalid(p, "u");
        invalid(p, "v");
    }
    captures!("x{1}{", "", "x{", ["x{"]);
    captures!("a{,5}", "", "a{,5}", ["a{,5}"]);
    captures!(r"\1(a)", "", "aa", ["a", "a"]);
    captures!(r"\2(a)", "", "\x02a", ["\x02a", "a"]);
    captures!(r"\101", "", "A", ["A"]);
    captures!(r"\400", "", "\x200", ["\x200"]);
    captures!(r"\08", "", "\x008", ["\x008"]);
    captures!(r"[\101\8]+", "", "A8", ["A8"]);
    captures!(r"\8", "", "8", ["8"]);
    captures!(r"[\c1\c_\ca]+", "", "\x11\x1f\x01", ["\x11\x1f\x01"]);
    captures!(r"[\c]+", "", r"c\", [r"c\"]);
    captures!(r"[\w-a]+", "", "-", ["-"]);
    captures!(r"[\d-\s]+", "", "1- x", ["1- "]);
    captures!(r"[\w--a]", "", "-", ["-"]);
    no_match(r"[\w--a]", "", ".");
    captures!(r"\p{Lu}", "", "p{Lu}", ["p{Lu}"]);
    captures!(r"\k<a>", "", "k<a>", ["k<a>"]);
    captures!(r"\u{2}", "", "uu", ["uu"]);
    captures!(r"\xg\u12", "", "xgu12", ["xgu12"]);
    for p in [
        r"\00", r"\01", r"\1", r"[\1]", r"[\d-a]", r"[%-\d]", r"\c0", r"\c", r"[\c]", r"\x1",
    ] {
        valid(p, "");
        invalid(p, "u");
    }
    for p in [
        r"\u",
        r"\u{",
        r"\u{}",
        r"\u{110000}",
        r"\u{1F_639}",
        r"\u{1,}",
        r"\u12",
        r"[\b-\B]",
    ] {
        invalid(p, "u");
    }
    valid(r"[\-]", "u");
    valid(r"\/\^\$\\\.\*\+\?\(\)\[\]\{\}\|", "u");
    invalid(r"\", "");
    invalid("[", "");
    invalid("[a", "");
    invalid("[b-a]", "");
    invalid(r"[a-\", "");
    invalid("(", "");
    invalid(")", "");
    invalid("(?", "");
    invalid("(?a", "");
}

#[test]
fn classes() {
    no_match("[]", "", "a");
    matched("[^]", "", "\n");
    no_match("[]a", "", "a");
    no_match("[]a]", "", "a]");
    captures!("a[^b-d\\]]", "", "ab a] ae", ["ae"]);
    captures!(r"[\b]", "", "\x08", ["\x08"]);
    captures!("[^\u{100}-\u{ffff}]+", "", "ab\u{ff}\u{100}", ["ab\u{ff}"]);
    captures!("[α-ω]+", "i", "xΑΒγ", ["ΑΒγ"]);
    for c in [
        '\t', '\n', '\u{b}', '\u{c}', '\r', ' ', '\u{a0}', '\u{1680}', '\u{2000}', '\u{200a}',
        '\u{2028}', '\u{2029}', '\u{202f}', '\u{205f}', '\u{3000}', '\u{feff}',
    ] {
        matched(r"^\s$", "", &c.to_string());
        no_match(r"\S", "u", &c.to_string());
    }
    for c in ['\u{180e}', '\u{200b}', '\u{85}', 'a'] {
        no_match(r"\s", "", &c.to_string());
    }
    for c in ['\n', '\r', '\u{2028}', '\u{2029}'] {
        no_match(".", "", &c.to_string());
        matched(".", "s", &c.to_string());
    }
    matched(".", "", "\u{85}");
}

#[test]
fn assertions() {
    assert_eq!(exec_at("^b", "m", "a\nb", 0), Some(vec![Some((2, 3))]));
    no_match("^b", "", "a\nb");
    assert_eq!(
        exec_at("a$", "m", "a\u{2028}b", 0),
        Some(vec![Some((0, 1))])
    );
    no_match("a$", "", "a\n");
    assert_eq!(replace(r"\b\w", "", "foo bar-baz"), "Xoo Xar-Xaz");
    captures!(r"\Bo\B", "", "o oo ooo", ["o"]);
    captures!("(?=(a+))a*b\\1", "", "baaabac", ["aba", "a"]);
    captures!(
        r"(.*?)a(?!(a+)b\2c)\2(.*)",
        "",
        "baaabaac",
        ["baaabaac", "ba", _, "abaac"]
    );
    captures!("(?!(a)b)a", "", "ac", ["a", _]);
    captures!("(?=(?=(a))a)(?!b)", "", "a", ["", "a"]);
    // Backtracking into a lookahead is not possible.
    no_match(r"(?=(a+?))\1b", "", "aaxb");
    captures!("(?:(?=(a))a|b)+c", "", "abc", ["abc", _]);
}

#[test]
fn lookbehind() {
    captures!("(?<=^[a-c]{3})def$", "", "abcdef", ["def"]);
    captures!("(?<=a+)b", "", "caab", ["b"]);
    captures!("(?<=(\\w){3})def", "", "abcdef", ["def", "a"]);
    captures!("(?<=(bc)|(cd)).", "", "abcdCd", ["d", "bc", _]);
    captures!("(?<=([ab]{1,2})\\D|(abc))\\w", "", "abcdCd", ["c", "a", _]);
    captures!("(?<=\\D([ab]+))(\\w)", "", "abcdabcd", ["c", "b", "c"]);
    captures!("(?<=(\\d+)(\\d+))$", "", "1053", ["", "1", "053"]);
    captures!("(?<=\\1(\\w))d", "i", "abcCd", ["d", "C"]);
    captures!("(?<=\\1([abx]))d", "", "abxxd", ["d", "x"]);
    captures!("(?<=\\1(\\w+))c", "", "ababc", ["c", "ab"]);
    captures!("(?<=\\1(\\w+))c", "", "ababbc", ["c", "b"]);
    no_match("(?<=\\1(\\w+))c", "", "ababdc");
    captures!("(?<=(?<a>\\w){3})f", "", "abcdef", ["f", "c"]);
    captures!("(?<=(?<a>\\w)+)f", "", "abcdef", ["f", "a"]);
    captures!("(?<!abc)\\w\\w\\w", "", "abcdef", ["abc"]);
    captures!("(?<!a(b)c)d", "", "abd", ["d", _]);
    captures!("(?<=a(.\\2)b(\\1)).{4}", "", "aabcacbc", ["cacb", "a", ""]);
    captures!("(?<=ab(?=c)\\wd)\\w\\w", "", "abcdef", ["ef"]);
    captures!("(?<=^ab(?:c|d){2,3})e", "", "abcdce", ["e"]);
    captures!("(?<=(?:ab)*?x)y", "", "ababxy", ["y"]);
    no_match("(?<=a$)", "", "b");
    no_match("(?<=\\b)[c-f]{3}", "", "abcdef");
    captures!("(?<=\\B)[c-f]{3}", "", "abcdef", ["cde"]);
    assert_eq!(replace("(?<=^|b)a", "", "aaba"), "XabX");
}

#[test]
fn named_groups() {
    let re = |p: &str| Regex::compile(&p.encode_utf16().collect::<Vec<_>>(), "").unwrap();
    let names = |p| -> Vec<(String, u32)> {
        re(p)
            .group_names()
            .iter()
            .map(|(n, i)| (n.to_string(), *i))
            .collect()
    };
    let expect = |v: &[(&str, u32)]| {
        v.iter()
            .map(|&(n, i)| (n.to_string(), i))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names("(?<y>a)(?<x>a)|(b)(?<x>b)(?<y>b)"),
        expect(&[("y", 1), ("x", 2), ("x", 4), ("y", 5)])
    );
    assert_eq!(re("(a)(?<n>b)").capture_count(), 3);
    assert_eq!(
        names(r"(?<𝒜>.)(?<\u{1d49c}b>.)(?<\ud835\udc9cc>.)(?<$_\u200c>.)").len(),
        4
    );
    captures!(r"\k<a>(?<a>x)", "", "x", ["x", "x"]);
    captures!(r"(?<b>.).\k<b>", "", "aba", ["aba", "a"]);
    captures!(
        r"(?<a>.)(?<b>.)(?<c>.)\k<c>\k<b>\k<a>",
        "u",
        "abccba",
        ["abccba", "a", "b", "c"]
    );
    for p in [
        "(?<>a)",
        "(?<aa)",
        "(?<42a>a)",
        "(?<:a>a)",
        "(?<a:>a)",
        "(?<a",
        "(?<a>a)(?<a>a)",
        "(?<a>a)(?<b>b)(?<a>a)",
        r"(?<a>.)\k",
        r"(?<a>.)\k<a",
        r"(?<a>.)\k<b>",
        r"\k<a>(?<b>x)",
        r"(?<a>\k)",
        r"(?<a>a)[\k]",
        r"(?<\ud835>.)",
        r"(?<\u{110000}>.)",
        "(?<❤>a)",
        r"(?<a\uD801>.)",
    ] {
        invalid(p, "");
        invalid(p, "u");
    }
    for p in [r"\k", r"\k<a", r"\k<a>", r"\k<>"] {
        valid(p, "");
        invalid(p, "u");
    }
}

#[test]
fn duplicate_named_groups() {
    captures!("(?<x>a)|(?<x>b)", "", "bab", ["b", _, "b"]);
    captures!("(?<x>b)|(?<x>a)", "", "bab", ["b", "b", _]);
    captures!(r"(?:(?<x>a)|(?<x>b))\k<x>", "", "aa", ["aa", "a", _]);
    captures!(r"(?:(?<x>a)|(?<x>b))\k<x>", "", "bb", ["bb", _, "b"]);
    captures!(
        r"(?:(?:(?<x>a)|(?<x>b))\k<x>){2}",
        "",
        "aabb",
        ["aabb", _, "b"]
    );
    no_match(r"(?:(?:(?<x>a)|(?<x>b))\k<x>){2}", "", "abab");
    captures!(r"^(?:(?<a>x)|(?<a>y)|z)\k<a>$", "", "z", ["z", _, _]);
    no_match(r"^(?:(?<a>x)|(?<a>y)|z)\k<a>$", "", "zz");
    captures!(r"(?<a>x)|(?:zy\k<a>)", "", "zy", ["zy", _]);
    captures!(r"^(?:(?<a>x)|(?<a>y)|z){2}\k<a>$", "", "xz", ["xz", _, _]);
    no_match(r"^(?:(?<a>x)|(?<a>y)|z){2}\k<a>$", "", "xzx");
    valid("(?:(?<a>x)|(?<b>y))|(?<a>z)", "");
    valid("(?:(?<a>x)|(?<a>y)(?<b>z))|(?<a>z)(?<b>z)", "");
    invalid("(?:(?<a>x)|(?<a>y))(?<a>z)", "");
    invalid("(?<a>(?<a>x))", "");
    invalid("(?<a>x)(?:y|(?<a>z))", "");
    invalid("(?:(?<a>x)|(?<a>y)|(?:q(?<a>z)(?<a>r)))", "");
}

#[test]
fn modifiers() {
    captures!("a(?i:b)c", "", "aBc", ["aBc"]);
    no_match("a(?i:b)c", "", "ABc");
    no_match("a(?i:b)c", "", "aBC");
    matched("(?-i:a)b", "i", "aB");
    no_match("(?-i:a)b", "i", "AB");
    matched("(?m:^b)", "", "a\nb");
    no_match("(?-m:^b)", "m", "a\nb");
    matched("(?s:.)b", "", "\nb");
    no_match("(?-s:.)b", "s", "\nb");
    matched("(?ms-i:^A.b$)", "i", "x\nA\nb\n");
    matched("(?i:a(?-i:b)c)", "", "AbC");
    no_match("(?i:a(?-i:b)c)", "", "ABC");
    matched(r"(a)(?i:\1)", "", "aA");
    no_match(r"(a)(?-i:\1)", "i", "aA");
    matched(r"(?i:\b)", "u", r"\u017f");
    matched(r"(?i:\p{Lu})", "u", "a");
    matched("(?i:[^x])y", "", "zy");
    matched("(?i-:a)", "", "A");
    for p in [
        "(?-:a)",
        "(?i-i:a)",
        "(?ii:a)",
        "(?-ii:a)",
        "(?ims-m:a)",
        "(?ms-i)",
        "(?-s)",
        "(?i-)",
        "(?1:a)",
        "(?d:a)",
        "(?I:a)",
        "(?iͥ:a)",
        "(?ſ:a)",
        r"(?\u{0073}-s:a)",
        "(?i--m:a)",
    ] {
        invalid(p, "");
        invalid(p, "u");
    }
}

#[test]
fn buffer_boundaries() {
    matched(r"\Ab", "u", "b");
    no_match(r"\Ab", "um", "a\nb");
    no_match(r"a\z", "um", "a\n");
    for end in ["", "\n", "\r", "\u{2028}", "\r\n"] {
        matched(r"x\Z", "um", &format!("x{end}"));
        no_match(r"x\Z", "u", &format!("x{end}y"));
    }
    no_match(r"x\Z", "u", "x\n\n");
    matched(r"x\r\Z\n", "v", "x\r\n");
    captures!(r"\Az", "", "Az", ["Az"]);
    invalid(r"\A*", "u");
}

#[test]
fn flags() {
    valid("", "dgimsuy");
    valid("", "v");
    for f in ["gg", "uv", "G", "gig", "x", "g ", "é"] {
        assert!(validate(&[], f).is_err(), "{f}");
    }
}

#[test]
fn unicode_sets_syntax() {
    for p in [
        "[(]",
        "[)]",
        "[[]",
        "[{]",
        "[}]",
        "[/]",
        "[-]",
        "[|]",
        "[&&]",
        "[!!]",
        "[a##]",
        "[$$]",
        "[%%]",
        "[**]",
        "[++]",
        "[,,]",
        "[..]",
        "[::]",
        "[;;]",
        "[<<]",
        "[==]",
        "[>>]",
        "[??]",
        "[@@]",
        "[``]",
        "[~~]",
        "[a^^b]",
        "[a-z&&b]",
        "[a&&b--c]",
        "[ab--c]",
        "[a&&]",
        "[a&&&b]",
        "[a--b&&c]",
        r"[\d-z]",
        "[z-a]",
        "[a-]",
        r"[^\q{ab}]",
        r"[^\p{RGI_Emoji}]",
        r"\P{RGI_Emoji}",
        r"[^[\p{RGI_Emoji}--a]]",
        r"[\q{a]",
        r"\q{a}",
        r"[\q{\d}]",
    ] {
        invalid(p, "v");
    }
    for p in [
        r"[\(\)\[\]\{\}\/\-\|]",
        r"[\&\-\!\#\%\,\:\;\<\=\>\@\`\~]",
        "[^^a]",
        "[a&b]",
        "[_^]",
        "[[a-z]&&[aeiou]&&e]",
        r"[^\q{a|b}]",
        r"[^\q{ab}&&a]",
        r"[^a--\q{ab}]",
        r"[\q{}]",
        "[]",
        r"[\p{RGI_Emoji}--\q{👍}]",
        "-&&",
        r"[\b]",
    ] {
        valid(p, "v");
    }
    invalid(r"\p{RGI_Emoji}", "u");
}

#[test]
fn unicode_sets_matching() {
    assert_eq!(replace(r"[\p{L}--[a-z]]", "v", "aÀbZ1"), "aXbX1");
    assert_eq!(replace(r"[\w&&\d]", "v", "a1_2"), "aX_X");
    assert_eq!(replace(r"[[0-9]\q{ab|abc|z}]", "v", "abcab9zc"), "XXXXc");
    captures!(r"^[\q{a|ab|abc|}]", "v", "abd", ["ab"]);
    captures!(r"^[\q{ab|}]$", "v", "", [""]);
    captures!(r"[\q{abc|ab|a}]c", "v", "abc", ["abc"]);
    captures!(r"(?<=[\q{abc|bc|c|x}])$", "v", "abc", [""]);
    captures!(
        r"(?<=^([\q{abc|bc|xbc|}]+))$",
        "v",
        "abcxbc",
        ["", "abcxbc"]
    );
    captures!(r"[\q{aB|Ac}]+", "vi", "ABACab", ["ABACab"]);
    captures!(r"[\q{a\b}]", "v", "a\x08", ["a\x08"]);
    captures!(r"[\q{a|bc|de}--\q{bc}]+", "v", "bcade", ["ade"]);
    captures!(r"[\q{a|bc|de}&&\q{bc|a}]+", "v", "debca", ["bca"]);
    captures!(r"[^\d]", "v", "1💩", ["💩"]);
    // character-class-complement-ignorecase.js
    no_match(r"[^\x4b]", "vi", "k");
    matched(r"^\p{Emoji_Keycap_Sequence}$", "v", "#\u{fe0f}\u{20e3}");
    matched(r"^\p{RGI_Emoji_Flag_Sequence}$", "v", "🇫🇷");
    no_match(r"^\p{RGI_Emoji_Flag_Sequence}$", "v", "🇦🇧");
    matched(r"^\p{RGI_Emoji}$", "v", "👩🏽‍❤️‍💋‍👨🏻");
    matched(r"^\p{RGI_Emoji}$", "v", "🏴󠁧󠁢󠁳󠁣󠁴󠁿");
    captures!(r"\p{RGI_Emoji}", "v", "x👨‍👩‍👧‍👦👍", ["👨‍👩‍👧‍👦"]);
    captures!(r"(?<=(\p{RGI_Emoji}))$", "v", "x👨‍👩‍👧‍👦", ["", "👨‍👩‍👧‍👦"]);
}

#[test]
fn property_syntax() {
    for p in [
        r"\p{ASCII}",
        r"\p{Script=Greek}",
        r"\p{sc=Grek}",
        r"\p{scx=Zzzz}",
        r"\p{Lu}",
        r"\p{gc=Lu}",
        r"\p{General_Category=Uppercase_Letter}",
        r"[\p{L}\P{Nd}]",
        r"\p{Any}",
    ] {
        valid(p, "u");
        valid(p, "v");
    }
    for p in [
        r"\p",
        r"\p{",
        r"\p{}",
        r"\p{ASCII",
        r"\pL",
        r"\p{ascii}",
        r"\p{ASCII=Yes}",
        r"\p{Script}",
        r"\p{sc}",
        r"\p{Script=}",
        r"\p{=Greek}",
        r"\p{General_Category}",
        r"\p{gc=}",
        r"\p{Greek}",
        r"\p{InGreek}",
        r"\p{ Lu}",
        r"\p{lu}",
        r"\p{^Lu}",
        r"\p{Hyphen}",
        r"\p{Other_Math}",
        r"\p{Block=Basic_Latin}",
        r"\p{Line_Break}",
        r"\p{IDS_Unary_Operator}",
        r"\p{Prepended_Concatenation_Mark}",
        r"\p{Script=greek}",
        r"[\p{Lu}-z]",
        r"[a-\p{Lu}]",
        r"\p{InCB}",
        r"\p{Cased1}",
        r"\p{Lu,Uppercase_Letter}",
    ] {
        invalid(p, "u");
        invalid(p, "v");
        invalid(&p.replace(r"\p", r"\P"), "u");
    }
}

#[test]
fn interrupts_and_limits() {
    let exec = |pattern: &str, input: &str, mut budget: u32| {
        let re = Regex::compile(&pattern.encode_utf16().collect::<Vec<_>>(), "").unwrap();
        re.exec(Input::Latin1(input.as_bytes()), 0, &mut || {
            budget = budget.saturating_sub(1);
            budget == 0
        })
    };
    let long = "a".repeat(40_000);
    assert_eq!(
        exec("(a+)+b", &"a".repeat(64), 100),
        Err(ExecError::Interrupted)
    );
    assert_eq!(
        exec("(?:a|a?)+b", &"a".repeat(64), 100),
        Err(ExecError::Interrupted)
    );
    assert_eq!(exec("a*?b", &long, 1000), Err(ExecError::Interrupted));
    assert_eq!(exec("a*ab", &long, 1000), Err(ExecError::Interrupted));
    assert_eq!(
        exec("(?:a?){4294967295}", "", 3),
        Err(ExecError::Interrupted)
    );
    assert_eq!(
        exec("(?:|a){4294967294}", "", u32::MAX),
        Err(ExecError::OutOfMemory)
    );
    assert_eq!(
        exec("(?:a)+$", &long, 1000).unwrap(),
        Some(vec![Some((0, 40_000))])
    );
}

#[test]
fn deep_nesting_does_not_overflow_the_stack() {
    const N: usize = 50_000;
    let nest_n = |n: usize, open: &str, inner: &str, close: &str| {
        [&open.repeat(n), inner, &close.repeat(n)].concat()
    };
    let nest = |open: &str, inner: &str, close: &str| nest_n(N, open, inner, close);
    matched(&nest("(", "a", ")"), "", "a");
    // Matching nested quantifiers takes quadratic time.
    for close in [")*", "){1,2}"] {
        valid(&nest("(?:", "ab", close), "");
        matched(&nest_n(1000, "(?:", "ab", close), "", "ab");
    }
    matched(&nest("(?:a|", "b", ")"), "", "b");
    matched(&nest("(?=", "a", ")"), "", "a");
    matched(&nest("(?<=", "a", ")"), "", "a");
    matched(&nest("(?!", "a", ")"), "", "a");
    matched(&nest("[", "a", "]"), "v", "a");
    invalid(&"(".repeat(N), "");
    invalid(&"[".repeat(N), "v");
    let long = "a".repeat(N);
    matched(&format!(r"^[\q{{{long}}}]$"), "v", &long);
    matched(&"a|b".repeat(N), "", "a");
}

/// A callback may itself run regular expressions.
#[test]
fn reentrant_interrupt() {
    let compile = |p: &str| Regex::compile(&p.encode_utf16().collect::<Vec<_>>(), "").unwrap();
    let (outer, inner) = (compile("(a?b?)*c"), compile("(x+)y"));
    let text = "ab".repeat(20_000);
    let mut calls = 0;
    let result = outer.exec(Input::Latin1(format!("{text}c").as_bytes()), 0, &mut || {
        calls += 1;
        assert!(
            inner
                .exec(Input::Latin1(b"xxy"), 0, &mut || false)
                .unwrap()
                .is_some()
        );
        false
    });
    assert_eq!(result.unwrap().unwrap()[0], Some((0, 40_001)));
    assert!(calls > 0);
}

#[test]
fn canonicalize_matches_the_spec() {
    assert_eq!(unicode::canonicalize('a' as u32, false), 'A' as u32);
    assert_eq!(unicode::canonicalize('A' as u32, true), 'a' as u32);
    assert_eq!(unicode::canonicalize(0x131, false), 0x131);
    assert_eq!(unicode::canonicalize(0x130, true), 0x130);
    assert_eq!(unicode::canonicalize(0xdf, false), 0xdf);
    assert_eq!(unicode::canonicalize(0x1e9e, true), 0xdf);
}
