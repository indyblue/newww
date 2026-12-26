//! Tokenizer. The parser drives it one token at a time, so regex and template
//! tokens are scanned only where the grammar allows them.

use std::rc::Rc;

use crate::ParseError;
use crate::ast::{Name, WStr};

pub(crate) type PResult<T> = Result<T, Box<ParseError>>;

pub(crate) fn err<T>(pos: u32, message: impl Into<String>) -> PResult<T> {
    Err(Box::new(ParseError {
        message: message.into(),
        pos,
        is_reference_error: false,
    }))
}

macro_rules! tokens {
    ($($name:ident $text:literal,)*; $($kw:ident $kwtext:literal,)*; $($special:ident $sptext:literal,)*) => {
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub(crate) enum T { $($name,)* $($kw,)* }

        impl T {
            pub fn text(self) -> &'static str {
                match self { $(T::$name => $text,)* $(T::$kw => $kwtext,)* }
            }
        }

        /// Reserved words, in the order they are interned.
        const KEYWORDS: &[(&str, T)] = &[$(($kwtext, T::$kw),)*];
        const SPECIAL: &[&str] = &[$($sptext,)*];

        #[allow(non_camel_case_types, clippy::upper_case_acronyms, dead_code)]
        #[repr(u32)]
        enum SymId { $($kw,)* $($special,)* }

        /// Ids of names interned up front.
        #[allow(dead_code)]
        pub(crate) mod sym {
            use super::SymId;
            $(pub const $special: u32 = SymId::$special as u32;)*
        }
    };
}

tokens! {
    Eof "end of input",
    // Any identifier that is not always reserved, including `yield`, `let`...
    Ident "identifier",
    // Reserved word written with an escape; only valid as a property name.
    EscapedKeyword "keyword",
    PrivateName "private name",
    Number "number",
    BigInt "bigint",
    String "string",
    Template "`",
    LBrace "{", RBrace "}", LParen "(", RParen ")", LBracket "[", RBracket "]",
    Dot ".", Ellipsis "...", Semi ";", Comma ",", Question "?", QDot "?.", Colon ":",
    Arrow "=>",
    Assign "=", AddAssign "+=", SubAssign "-=", MulAssign "*=", DivAssign "/=",
    ModAssign "%=", ExpAssign "**=", ShlAssign "<<=", ShrAssign ">>=", UShrAssign ">>>=",
    AndAssign "&=", OrAssign "|=", XorAssign "^=",
    LogAndAssign "&&=", LogOrAssign "||=", NullishAssign "??=",
    Add "+", Sub "-", Mul "*", Div "/", Mod "%", Exp "**", Shl "<<", Shr ">>", UShr ">>>",
    BitAnd "&", BitOr "|", BitXor "^", LogAnd "&&", LogOr "||", Nullish "??",
    Lt "<", Le "<=", Gt ">", Ge ">=", EqEq "==", Ne "!=", StrictEq "===", StrictNe "!==",
    Not "!", BitNot "~", Inc "++", Dec "--",
    ;
    Break "break", Case "case", Catch "catch", Class "class", Const "const",
    Continue "continue", Debugger "debugger", Default "default", Delete "delete", Do "do",
    Else "else", Enum "enum", Export "export", Extends "extends", False "false",
    Finally "finally", For "for", Function "function", If "if", Import "import", In "in",
    InstanceOf "instanceof", New "new", Null "null", Return "return", Super "super",
    Switch "switch", This "this", Throw "throw", True "true", Try "try", TypeOf "typeof",
    Var "var", Void "void", While "while", With "with",
    ;
    // Reserved in some contexts. `YIELD..=ARGUMENTS` is the range needing a check.
    YIELD "yield", AWAIT "await", LET "let", STATIC "static", IMPLEMENTS "implements",
    INTERFACE "interface", PACKAGE "package", PRIVATE "private", PROTECTED "protected",
    PUBLIC "public", EVAL "eval", ARGUMENTS "arguments",
    ASYNC "async", USING "using", OF "of", GET "get", SET "set", AS "as", FROM "from", TARGET "target",
    META "meta", CONSTRUCTOR "constructor", PROTOTYPE "prototype", PROTO "__proto__",
    DEFAULT_EXPORT "*default*", ANONYMOUS "anonymous",
}

/// Interned identifier names; ids index `names`.
pub(crate) struct Interner {
    pub names: Vec<Name>,
    hashes: Vec<u32>,
    /// Open addressing, id + 1, zero when free. Length is a power of two.
    slots: Vec<u32>,
}

#[inline(always)]
fn hash_step(h: u32, b: u8) -> u32 {
    (h ^ b as u32).wrapping_mul(0x0100_0193)
}

#[inline(always)]
fn hash_finish(h: u32) -> u32 {
    h ^ (h >> 15)
}

const HASH_SEED: u32 = 0x811c_9dc5;

impl Interner {
    fn new() -> Self {
        let mut it = Interner {
            names: Vec::with_capacity(256),
            hashes: Vec::with_capacity(256),
            slots: vec![0; 512],
        };
        for (text, _) in KEYWORDS {
            it.intern(text);
        }
        for text in SPECIAL {
            it.intern(text);
        }
        it
    }

    pub fn intern(&mut self, s: &str) -> u32 {
        let h = s.bytes().fold(HASH_SEED, hash_step);
        self.intern_hashed(s.as_bytes(), hash_finish(h))
    }

    #[inline]
    fn intern_hashed(&mut self, bytes: &[u8], hash: u32) -> u32 {
        let mask = self.slots.len() - 1;
        let mut i = hash as usize & mask;
        loop {
            let slot = self.slots[i];
            if slot == 0 {
                break;
            }
            let id = slot as usize - 1;
            if self.hashes[id] == hash && self.names[id].as_bytes() == bytes {
                return slot - 1;
            }
            i = (i + 1) & mask;
        }
        self.insert(bytes, hash, i)
    }

    #[cold]
    fn insert(&mut self, bytes: &[u8], hash: u32, slot: usize) -> u32 {
        let id = self.names.len() as u32;
        self.names
            .push(String::from_utf8_lossy(bytes).as_ref().into());
        self.hashes.push(hash);
        self.slots[slot] = id + 1;
        if self.names.len() * 2 > self.slots.len() {
            let len = self.slots.len() * 4;
            self.slots.clear();
            self.slots.resize(len, 0);
            for (id, h) in self.hashes.iter().enumerate() {
                let mut i = *h as usize & (len - 1);
                while self.slots[i] != 0 {
                    i = (i + 1) & (len - 1);
                }
                self.slots[i] = id as u32 + 1;
            }
        }
        id
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Token {
    pub kind: T,
    /// A line terminator precedes the token.
    pub nl: bool,
    /// Identifier with escapes, or string with escapes or line continuations.
    pub escaped: bool,
    /// Legacy octal (or `08`) number.
    pub octal: bool,
    pub start: u32,
    pub end: u32,
    /// Interned name, for identifiers, keywords and private names.
    pub sym: u32,
    pub num: f64,
}

pub(crate) struct Lexer<'a> {
    pub src: &'a [u8],
    pub pos: usize,
    pub names: Interner,
    /// HTML-like comments are not allowed in modules.
    pub html_comments: bool,
    buf: Vec<u16>,
}

const ID_START: u8 = 1;
const ID_PART: u8 = 2;
const DIGIT: u8 = 4;

static CLASS: [u8; 256] = {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 128 {
        let c = i as u8;
        if c.is_ascii_alphabetic() || c == b'_' || c == b'$' {
            t[i] = ID_START | ID_PART;
        } else if c.is_ascii_digit() {
            t[i] = ID_PART | DIGIT;
        }
        i += 1;
    }
    t
};

/// In ID_Start/ID_Continue but not in the XID variants `unicode-ident` provides.
fn id_extra(c: u32) -> bool {
    matches!(
        c,
        0x37A | 0x309B | 0x309C | 0xFC5E
            ..=0xFC63
                | 0xFDFA
                | 0xFDFB
                | 0xFE70
                | 0xFE72
                | 0xFE74
                | 0xFE76
                | 0xFE78
                | 0xFE7A
                | 0xFE7C
                | 0xFE7E
    )
}

pub(crate) fn is_id_start(c: u32) -> bool {
    if c < 128 {
        return CLASS[c as usize] & ID_START != 0;
    }
    char::from_u32(c).is_some_and(unicode_ident::is_xid_start)
        || id_extra(c)
        || matches!(c, 0xE33 | 0xEB3 | 0xFF9E | 0xFF9F)
}

pub(crate) fn is_id_part(c: u32) -> bool {
    if c < 128 {
        return CLASS[c as usize] & ID_PART != 0;
    }
    char::from_u32(c).is_some_and(unicode_ident::is_xid_continue)
        || id_extra(c)
        || matches!(c, 0x200C | 0x200D)
}

fn is_unicode_space(c: u32) -> bool {
    matches!(
        c,
        0xA0 | 0x1680 | 0x2000..=0x200A | 0x202F | 0x205F | 0x3000 | 0xFEFF
    )
}

/// Decodes one WTF-8 character; malformed bytes give U+FFFD and length 1.
pub(crate) fn decode(src: &[u8], pos: usize) -> (u32, usize) {
    let at = |i: usize| -> Option<u32> {
        src.get(pos + i)
            .filter(|b| **b & 0xC0 == 0x80)
            .map(|b| (*b & 0x3F) as u32)
    };
    let Some(&b0) = src.get(pos) else {
        return (0xFFFD, 1);
    };
    let b = b0 as u32;
    let r = match b0 {
        0..=0x7F => return (b, 1),
        0xC2..=0xDF => at(1).map(|c1| ((b & 0x1F) << 6 | c1, 2)),
        0xE0..=0xEF => match (at(1), at(2)) {
            (Some(c1), Some(c2)) => {
                Some(((b & 0xF) << 12 | c1 << 6 | c2, 3)).filter(|r| r.0 >= 0x800)
            }
            _ => None,
        },
        0xF0..=0xF4 => match (at(1), at(2), at(3)) {
            (Some(c1), Some(c2), Some(c3)) => Some(((b & 7) << 18 | c1 << 12 | c2 << 6 | c3, 4))
                .filter(|r| (0x10000..0x110000).contains(&r.0)),
            _ => None,
        },
        _ => None,
    };
    r.unwrap_or((0xFFFD, 1))
}

fn push_utf16(out: &mut Vec<u16>, c: u32) {
    if c < 0x10000 {
        out.push(c as u16);
    } else {
        let c = c - 0x10000;
        out.push(0xD800 | (c >> 10) as u16);
        out.push(0xDC00 | (c & 0x3FF) as u16);
    }
}

pub(crate) fn to_utf16(src: &[u8]) -> WStr {
    if src.is_ascii() {
        return src.iter().map(|b| *b as u16).collect();
    }
    let mut out = Vec::with_capacity(src.len());
    let mut i = 0;
    while i < src.len() {
        let (c, n) = decode(src, i);
        push_utf16(&mut out, c);
        i += n;
    }
    out.into()
}

pub(crate) struct TemplateChunk {
    pub cooked: Option<WStr>,
    pub raw: WStr,
    /// Ends the template (as opposed to starting a `${`).
    pub tail: bool,
    /// Position and message of an invalid escape, when `cooked` is None.
    pub bad_escape: (u32, &'static str),
}

const BAD_TOKEN: &str = "Invalid or unexpected token";
const OCTAL_TEMPLATE: &str = "Octal escape sequences are not allowed in template strings";
pub(crate) const OCTAL_STRICT: &str = "Octal escape sequences are not allowed in strict mode.";

impl<'a> Lexer<'a> {
    pub fn new(src: &'a [u8], html_comments: bool) -> Self {
        Lexer {
            src,
            pos: 0,
            names: Interner::new(),
            html_comments,
            buf: Vec::new(),
        }
    }

    #[inline(always)]
    fn at(&self, i: usize) -> u8 {
        if i < self.src.len() { self.src[i] } else { 0 }
    }

    pub fn skip_hashbang(&mut self) {
        if self.src.starts_with(b"#!") {
            self.skip_line();
        }
    }

    fn skip_line(&mut self) {
        while self.pos < self.src.len() {
            match self.src[self.pos] {
                b'\n' | b'\r' => return,
                0xE2 if self.is_ls_ps(self.pos) => return,
                _ => self.pos += 1,
            }
        }
    }

    /// U+2028 or U+2029.
    #[inline]
    fn is_ls_ps(&self, i: usize) -> bool {
        self.at(i) == 0xE2 && self.at(i + 1) == 0x80 && matches!(self.at(i + 2), 0xA8 | 0xA9)
    }

    /// Skips whitespace and comments; returns whether a newline was crossed.
    fn skip_trivia(&mut self) -> PResult<bool> {
        let mut nl = self.pos == 0;
        loop {
            match self.at(self.pos) {
                b' ' | b'\t' | 0x0B | 0x0C => self.pos += 1,
                b'\n' | b'\r' => {
                    nl = true;
                    self.pos += 1;
                }
                b'/' => match self.at(self.pos + 1) {
                    b'/' => self.skip_line(),
                    b'*' => {
                        let start = self.pos;
                        let mut i = self.pos + 2;
                        loop {
                            if i >= self.src.len() {
                                return err(start as u32, BAD_TOKEN);
                            }
                            match self.src[i] {
                                b'*' if self.at(i + 1) == b'/' => break,
                                b'\n' | b'\r' => nl = true,
                                0xE2 if self.is_ls_ps(i) => nl = true,
                                _ => {}
                            }
                            i += 1;
                        }
                        self.pos = i + 2;
                    }
                    _ => return Ok(nl),
                },
                b'<' if self.html_comments && self.src[self.pos..].starts_with(b"<!--") => {
                    self.skip_line()
                }
                b'-' if nl && self.html_comments && self.src[self.pos..].starts_with(b"-->") => {
                    self.skip_line()
                }
                b if b >= 0x80 => {
                    let (c, n) = decode(self.src, self.pos);
                    if matches!(c, 0x2028 | 0x2029) {
                        nl = true;
                    } else if !is_unicode_space(c) {
                        return Ok(nl);
                    }
                    self.pos += n;
                }
                _ => return Ok(nl),
            }
        }
    }

    pub fn next_token(&mut self) -> PResult<Token> {
        let nl = self.skip_trivia()?;
        let start = self.pos;
        let mut tok = Token {
            kind: T::Eof,
            nl,
            escaped: false,
            octal: false,
            start: start as u32,
            end: start as u32,
            sym: 0,
            num: 0.0,
        };
        if start >= self.src.len() {
            return Ok(tok);
        }
        let b = self.src[start];
        let b1 = self.at(start + 1);
        let b2 = self.at(start + 2);
        // Kind and length for punctuators.
        let (kind, len) = match b {
            _ if CLASS[b as usize] & ID_START != 0 => {
                self.ident(&mut tok)?;
                return Ok(tok);
            }
            b'\\' | 0x80.. => {
                self.ident(&mut tok)?;
                return Ok(tok);
            }
            b'0'..=b'9' => {
                self.number(&mut tok)?;
                return Ok(tok);
            }
            b'"' | b'\'' => {
                self.string(&mut tok, b)?;
                return Ok(tok);
            }
            b'#' => {
                self.pos += 1;
                self.ident(&mut tok)?;
                tok.kind = T::PrivateName;
                return Ok(tok);
            }
            b'.' if b1.is_ascii_digit() => {
                self.number(&mut tok)?;
                return Ok(tok);
            }
            b'`' => (T::Template, 1),
            b'{' => (T::LBrace, 1),
            b'}' => (T::RBrace, 1),
            b'(' => (T::LParen, 1),
            b')' => (T::RParen, 1),
            b'[' => (T::LBracket, 1),
            b']' => (T::RBracket, 1),
            b';' => (T::Semi, 1),
            b',' => (T::Comma, 1),
            b':' => (T::Colon, 1),
            b'~' => (T::BitNot, 1),
            b'.' if b1 == b'.' && b2 == b'.' => (T::Ellipsis, 3),
            b'.' => (T::Dot, 1),
            b'?' => match (b1, b2) {
                (b'?', b'=') => (T::NullishAssign, 3),
                (b'?', _) => (T::Nullish, 2),
                (b'.', d) if !d.is_ascii_digit() => (T::QDot, 2),
                _ => (T::Question, 1),
            },
            b'=' => match (b1, b2) {
                (b'=', b'=') => (T::StrictEq, 3),
                (b'=', _) => (T::EqEq, 2),
                (b'>', _) => (T::Arrow, 2),
                _ => (T::Assign, 1),
            },
            b'!' => match (b1, b2) {
                (b'=', b'=') => (T::StrictNe, 3),
                (b'=', _) => (T::Ne, 2),
                _ => (T::Not, 1),
            },
            b'+' => match b1 {
                b'+' => (T::Inc, 2),
                b'=' => (T::AddAssign, 2),
                _ => (T::Add, 1),
            },
            b'-' => match b1 {
                b'-' => (T::Dec, 2),
                b'=' => (T::SubAssign, 2),
                _ => (T::Sub, 1),
            },
            b'*' => match (b1, b2) {
                (b'*', b'=') => (T::ExpAssign, 3),
                (b'*', _) => (T::Exp, 2),
                (b'=', _) => (T::MulAssign, 2),
                _ => (T::Mul, 1),
            },
            b'/' if b1 == b'=' => (T::DivAssign, 2),
            b'/' => (T::Div, 1),
            b'%' if b1 == b'=' => (T::ModAssign, 2),
            b'%' => (T::Mod, 1),
            b'^' if b1 == b'=' => (T::XorAssign, 2),
            b'^' => (T::BitXor, 1),
            b'&' => match (b1, b2) {
                (b'&', b'=') => (T::LogAndAssign, 3),
                (b'&', _) => (T::LogAnd, 2),
                (b'=', _) => (T::AndAssign, 2),
                _ => (T::BitAnd, 1),
            },
            b'|' => match (b1, b2) {
                (b'|', b'=') => (T::LogOrAssign, 3),
                (b'|', _) => (T::LogOr, 2),
                (b'=', _) => (T::OrAssign, 2),
                _ => (T::BitOr, 1),
            },
            b'<' => match (b1, b2) {
                (b'<', b'=') => (T::ShlAssign, 3),
                (b'<', _) => (T::Shl, 2),
                (b'=', _) => (T::Le, 2),
                _ => (T::Lt, 1),
            },
            b'>' => match (b1, b2) {
                (b'>', b'>') if self.at(start + 3) == b'=' => (T::UShrAssign, 4),
                (b'>', b'>') => (T::UShr, 3),
                (b'>', b'=') => (T::ShrAssign, 3),
                (b'>', _) => (T::Shr, 2),
                (b'=', _) => (T::Ge, 2),
                _ => (T::Gt, 1),
            },
            _ => return err(start as u32, BAD_TOKEN),
        };
        tok.kind = kind;
        self.pos = start + len;
        tok.end = self.pos as u32;
        Ok(tok)
    }

    #[inline]
    fn ident(&mut self, tok: &mut Token) -> PResult<()> {
        let start = self.pos;
        let mut i = start;
        let mut h = HASH_SEED;
        while i < self.src.len() && CLASS[self.src[i] as usize] & ID_PART != 0 {
            h = hash_step(h, self.src[i]);
            i += 1;
        }
        let next = self.at(i);
        if i == start || next == b'\\' || next >= 0x80 || self.src[start].is_ascii_digit() {
            return self.ident_slow(tok);
        }
        self.pos = i;
        tok.end = i as u32;
        tok.sym = self
            .names
            .intern_hashed(&self.src[start..i], hash_finish(h));
        tok.kind = match KEYWORDS.get(tok.sym as usize) {
            Some((_, kind)) => *kind,
            None => T::Ident,
        };
        Ok(())
    }

    #[cold]
    fn ident_slow(&mut self, tok: &mut Token) -> PResult<()> {
        let start = self.pos;
        let mut text = String::new();
        while self.pos < self.src.len() {
            let at = self.pos;
            let c = if self.src[at] == b'\\' {
                if self.at(at + 1) != b'u' {
                    return err(at as u32, BAD_TOKEN);
                }
                self.pos += 2;
                tok.escaped = true;
                let Some(c) = self.unicode_escape() else {
                    return err(at as u32, "Invalid Unicode escape sequence");
                };
                c
            } else {
                let (c, n) = decode(self.src, at);
                self.pos += n;
                c
            };
            let ok = if text.is_empty() {
                is_id_start(c)
            } else {
                is_id_part(c)
            };
            if !ok {
                if self.src[at] == b'\\' {
                    return err(at as u32, "Invalid Unicode escape sequence");
                }
                self.pos = at;
                break;
            }
            text.extend(char::from_u32(c));
        }
        if text.is_empty() {
            return err(start as u32, BAD_TOKEN);
        }
        tok.end = self.pos as u32;
        tok.sym = self.names.intern(&text);
        tok.kind = match KEYWORDS.get(tok.sym as usize) {
            Some(_) if tok.escaped => T::EscapedKeyword,
            Some((_, kind)) => *kind,
            None => T::Ident,
        };
        Ok(())
    }

    /// After `\u`: four hex digits or `{...}`.
    fn unicode_escape(&mut self) -> Option<u32> {
        if self.at(self.pos) != b'{' {
            return self.hex_digits(4);
        }
        self.pos += 1;
        let mut value = 0u32;
        let start = self.pos;
        while let Some(d) = (self.at(self.pos) as char).to_digit(16) {
            value = value * 16 + d;
            if value > 0x10FFFF {
                return None;
            }
            self.pos += 1;
        }
        if self.pos == start || self.at(self.pos) != b'}' {
            return None;
        }
        self.pos += 1;
        Some(value)
    }

    fn hex_digits(&mut self, n: usize) -> Option<u32> {
        let mut value = 0;
        for _ in 0..n {
            value = value * 16 + (self.at(self.pos) as char).to_digit(16)?;
            self.pos += 1;
        }
        Some(value)
    }

    fn number(&mut self, tok: &mut Token) -> PResult<()> {
        let start = self.pos;
        let b1 = self.at(start + 1);
        tok.kind = T::Number;
        if self.src[start] == b'0' {
            let radix = match b1 {
                b'x' | b'X' => 16,
                b'o' | b'O' => 8,
                b'b' | b'B' => 2,
                _ => 0,
            };
            if radix != 0 {
                self.pos += 2;
                self.digits(radix, true)?;
                tok.num = radix_value(&self.src[start + 2..self.pos], radix);
                return self.number_end(tok, true);
            }
            if b1 == b'_' {
                return err(
                    start as u32 + 1,
                    "Numeric separator can not be used after leading 0.",
                );
            }
            if b1.is_ascii_digit() {
                tok.octal = true;
                self.digits(10, false)?;
                let text = &self.src[start..self.pos];
                if !text.iter().any(|b| *b >= b'8') {
                    tok.num = radix_value(text, 8);
                    return self.number_end(tok, false);
                }
            }
        }
        if !tok.octal && self.src[start] != b'.' {
            self.digits(10, true)?;
            // Plain short integers skip the general conversion.
            let next = self.at(self.pos);
            if self.pos - start <= 15 && !matches!(next, b'.' | b'e' | b'E') {
                let text = &self.src[start..self.pos];
                let digits = text.iter().filter(|b| **b != b'_');
                tok.num = digits.fold(0u64, |v, b| v * 10 + (b - b'0') as u64) as f64;
                return self.number_end(tok, true);
            }
        }
        let mut integer = true;
        if self.at(self.pos) == b'.' {
            integer = false;
            self.pos += 1;
            if self.at(self.pos) == b'_' {
                return err(self.pos as u32, BAD_TOKEN);
            }
            if self.at(self.pos).is_ascii_digit() {
                self.digits(10, true)?;
            }
        }
        if matches!(self.at(self.pos), b'e' | b'E') {
            integer = false;
            self.pos += 1;
            if matches!(self.at(self.pos), b'+' | b'-') {
                self.pos += 1;
            }
            self.digits(10, true)?;
        }
        let text: String = self.src[start..self.pos]
            .iter()
            .filter(|b| **b != b'_')
            .map(|b| *b as char)
            .collect();
        tok.num = text.parse().unwrap_or(f64::NAN);
        let octal = tok.octal;
        self.number_end(tok, integer && !octal)
    }

    /// One or more digits, with `_` between digits if `sep`.
    fn digits(&mut self, radix: u32, sep: bool) -> PResult<()> {
        let mut last_digit = false;
        loop {
            let b = self.at(self.pos);
            if (b as char).is_digit(radix) {
                last_digit = true;
            } else if b == b'_' && sep && last_digit {
                last_digit = false;
            } else {
                break;
            }
            self.pos += 1;
        }
        if !last_digit {
            return err(self.pos as u32, BAD_TOKEN);
        }
        Ok(())
    }

    fn number_end(&mut self, tok: &mut Token, bigint: bool) -> PResult<()> {
        if bigint && self.at(self.pos) == b'n' {
            tok.kind = T::BigInt;
            self.pos += 1;
        }
        tok.end = self.pos as u32;
        let b = self.at(self.pos);
        let bad = match b {
            b'\\' => true,
            0x80.. => is_id_start(decode(self.src, self.pos).0),
            _ => CLASS[b as usize] & (ID_START | DIGIT) != 0,
        };
        if bad {
            return err(tok.start, BAD_TOKEN);
        }
        Ok(())
    }

    /// A BigInt token without separators and suffix.
    pub fn bigint_text(&self, tok: &Token) -> String {
        let text = &self.src[tok.start as usize..tok.end as usize - 1];
        text.iter().filter(|b| **b != b'_').map(|b| *b as char).collect()
    }

    /// Decimal digits of a BigInt token.
    pub fn bigint_digits(&self, tok: &Token) -> String {
        let text = self.bigint_text(tok);
        let radix = match text.as_bytes().get(1) {
            Some(b'x' | b'X') => 16,
            Some(b'o' | b'O') => 8,
            Some(b'b' | b'B') => 2,
            _ => return text,
        };
        // Little-endian limbs in base 10^9.
        let mut limbs = vec![0u32];
        for c in text[2..].chars() {
            let mut carry = c.to_digit(radix).unwrap_or(0) as u64;
            for limb in limbs.iter_mut() {
                let v = *limb as u64 * radix as u64 + carry;
                *limb = (v % 1_000_000_000) as u32;
                carry = v / 1_000_000_000;
            }
            if carry != 0 {
                limbs.push(carry as u32);
            }
        }
        let mut out = String::new();
        for (i, limb) in limbs.iter().rev().enumerate() {
            use std::fmt::Write;
            let _ = if i == 0 {
                write!(out, "{limb}")
            } else {
                write!(out, "{limb:09}")
            };
        }
        out
    }

    /// Finds the end of a string. Escapes are checked when the value is taken.
    fn string(&mut self, tok: &mut Token, quote: u8) -> PResult<()> {
        let mut i = self.pos + 1;
        loop {
            if i >= self.src.len() {
                return err(tok.start, BAD_TOKEN);
            }
            let b = self.src[i];
            if b == quote {
                break;
            }
            match b {
                b'\\' => {
                    tok.escaped = true;
                    i += if self.at(i + 1) == b'\r' && self.at(i + 2) == b'\n' {
                        3
                    } else {
                        2
                    };
                }
                b'\n' | b'\r' => return err(tok.start, BAD_TOKEN),
                _ => i += 1,
            }
        }
        self.pos = i + 1;
        tok.kind = T::String;
        tok.end = self.pos as u32;
        Ok(())
    }

    /// Value of a string token, and the position of a legacy octal escape if it has one.
    pub fn string_value(&mut self, tok: &Token) -> PResult<(WStr, Option<u32>)> {
        let (start, end) = (tok.start as usize + 1, tok.end as usize - 1);
        if !tok.escaped {
            return Ok((to_utf16(&self.src[start..end]), None));
        }
        let saved = std::mem::replace(&mut self.pos, start);
        self.buf.clear();
        let mut octal = None;
        while self.pos < end {
            if self.src[self.pos] == b'\\' {
                let at = self.pos as u32;
                match self.escape(false) {
                    Ok(true) => octal = octal.or(Some(at)),
                    Ok(false) => {}
                    Err(message) => return err(at, message),
                }
            } else {
                let (c, n) = decode(self.src, self.pos);
                push_utf16(&mut self.buf, c);
                self.pos += n;
            }
        }
        self.pos = saved;
        Ok((self.buf.as_slice().into(), octal))
    }

    /// Decodes the escape at `pos` into `buf`; returns whether it is a legacy octal one.
    fn escape(&mut self, template: bool) -> Result<bool, &'static str> {
        let b = self.at(self.pos + 1);
        self.pos += 2;
        let c = match b {
            b'n' => 10,
            b't' => 9,
            b'r' => 13,
            b'b' => 8,
            b'v' => 11,
            b'f' => 12,
            b'\r' => {
                if self.at(self.pos) == b'\n' {
                    self.pos += 1;
                }
                return Ok(false);
            }
            b'\n' => return Ok(false),
            b'x' => self
                .hex_digits(2)
                .ok_or("Invalid hexadecimal escape sequence")?,
            b'u' => self
                .unicode_escape()
                .ok_or("Invalid Unicode escape sequence")?,
            b'0' if !self.at(self.pos).is_ascii_digit() => 0,
            b'0'..=b'9' if template => return Err(OCTAL_TEMPLATE),
            b'0'..=b'7' => {
                let mut v = (b - b'0') as u32;
                let max = if b <= b'3' { 2 } else { 1 };
                for _ in 0..max {
                    let d = self.at(self.pos);
                    if !matches!(d, b'0'..=b'7') {
                        break;
                    }
                    v = v * 8 + (d - b'0') as u32;
                    self.pos += 1;
                }
                push_utf16(&mut self.buf, v);
                return Ok(true);
            }
            b'8' | b'9' => {
                self.buf.push(b as u16);
                return Ok(true);
            }
            0x80.. => {
                let (c, n) = decode(self.src, self.pos - 1);
                self.pos += n - 1;
                if matches!(c, 0x2028 | 0x2029) {
                    return Ok(false);
                }
                c
            }
            _ => b as u32,
        };
        push_utf16(&mut self.buf, c);
        Ok(false)
    }

    /// Scans template characters from `pos` up to and including "`" or `${`.
    pub fn template_chunk(&mut self) -> PResult<TemplateChunk> {
        let start = self.pos;
        let mut bad: Option<(u32, &'static str)> = None;
        self.buf.clear();
        let mut has_cr = false;
        let mut simple = true;
        let (end, tail) = loop {
            if self.pos >= self.src.len() {
                return err(self.src.len() as u32, "Unterminated template literal");
            }
            match self.src[self.pos] {
                b'`' => break (self.pos, true),
                b'$' if self.at(self.pos + 1) == b'{' => break (self.pos, false),
                b'\\' => {
                    simple = false;
                    let at = self.pos;
                    has_cr |= self.at(at + 1) == b'\r';
                    if let Err(message) = self.escape(true) {
                        bad = bad.or(Some((at as u32, message)));
                        // Resume right after the escaped character.
                        self.pos = at + 2;
                    }
                }
                b'\r' => {
                    has_cr = true;
                    self.pos += if self.at(self.pos + 1) == b'\n' { 2 } else { 1 };
                    self.buf.push(10);
                }
                b if b < 0x80 => {
                    self.buf.push(b as u16);
                    self.pos += 1;
                }
                _ => {
                    let (c, n) = decode(self.src, self.pos);
                    push_utf16(&mut self.buf, c);
                    self.pos += n;
                }
            }
        };
        self.pos = end + if tail { 1 } else { 2 };
        let raw = if simple {
            self.buf.as_slice().into()
        } else if has_cr {
            let mut text = Vec::with_capacity(end - start);
            let mut i = start;
            while i < end {
                let b = self.src[i];
                i += if b == b'\r' && self.src[i + 1] == b'\n' {
                    2
                } else {
                    1
                };
                text.push(if b == b'\r' { b'\n' } else { b });
            }
            to_utf16(&text)
        } else {
            to_utf16(&self.src[start..end])
        };
        let cooked: Option<WStr> = match bad {
            Some(_) => None,
            None if simple => Some(Rc::clone(&raw)),
            None => Some(self.buf.as_slice().into()),
        };
        Ok(TemplateChunk {
            cooked,
            raw,
            tail,
            bad_escape: bad.unwrap_or((0, "")),
        })
    }

    /// Scans a regex literal whose `/` is at `start`; returns pattern and flags.
    pub fn regex(&mut self, start: u32) -> PResult<(WStr, Rc<str>)> {
        const UNTERMINATED: &str = "Invalid regular expression: missing /";
        let body = start as usize + 1;
        let mut i = body;
        let mut in_class = false;
        loop {
            if i >= self.src.len() {
                return err(start, UNTERMINATED);
            }
            match self.src[i] {
                b'/' if !in_class => break,
                b'[' => in_class = true,
                b']' => in_class = false,
                // The escaped character is checked for line terminators next.
                b'\\' if !matches!(self.at(i + 1), b'\n' | b'\r' | 0x80..) => i += 1,
                b'\n' | b'\r' => return err(start, UNTERMINATED),
                0xE2 if self.is_ls_ps(i) => return err(start, UNTERMINATED),
                _ => {}
            }
            i += 1;
        }
        let pattern = to_utf16(&self.src[body..i]);
        i += 1;
        let flags_start = i;
        while CLASS[self.at(i) as usize] & ID_PART != 0 {
            i += 1;
        }
        let flags = &self.src[flags_start..i];
        let dup = flags
            .iter()
            .enumerate()
            .any(|(n, f)| flags[..n].contains(f));
        let known = flags.iter().all(|f| b"dgimsuvy".contains(f));
        let next = self.at(i);
        let continues = next == b'\\' || (next >= 0x80 && is_id_part(decode(self.src, i).0));
        if dup || !known || continues || (flags.contains(&b'u') && flags.contains(&b'v')) {
            return err(start, "Invalid regular expression flags");
        }
        self.pos = i;
        Ok((pattern, String::from_utf8_lossy(flags).as_ref().into()))
    }
}

/// Value of digits in a power-of-two radix, correctly rounded.
fn radix_value(digits: &[u8], radix: u32) -> f64 {
    let bits = radix.trailing_zeros();
    let mut mantissa = 0u64;
    let mut dropped = 0i32;
    for b in digits {
        let Some(d) = (*b as char).to_digit(radix) else {
            continue;
        };
        if mantissa >> (64 - bits) == 0 {
            mantissa = mantissa << bits | d as u64;
        } else {
            // Beyond 60 bits only the exponent and a sticky bit matter.
            dropped = dropped.saturating_add(bits as i32);
            mantissa |= (d != 0) as u64;
        }
    }
    if dropped == 0 {
        mantissa as f64
    } else {
        mantissa as f64 * 2f64.powi(dropped)
    }
}
