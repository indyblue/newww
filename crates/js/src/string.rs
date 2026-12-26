//! JS strings: immutable Latin-1 or UTF-16, with lazy concatenation (ropes).
//!
//! Invariant: a flat string is `Utf16` only if it holds a code unit above 0xFF, so two equal
//! strings always have the same representation.

use std::borrow::Cow;
use std::cell::{Cell, OnceCell};
use std::fmt;
use std::rc::Rc;

/// Latin-1 text. Short text needs no allocation of its own.
pub struct Latin1(Repr);
enum Repr {
    Short(u8, [u8; SHORT_MAX]),
    Long(Box<[u8]>),
}
const SHORT_MAX: usize = 22;

impl Latin1 {
    fn new(b: impl AsRef<[u8]> + Into<Box<[u8]>>) -> Latin1 {
        let bytes = b.as_ref();
        if bytes.len() > SHORT_MAX {
            return Latin1(Repr::Long(b.into()));
        }
        let mut short = [0; SHORT_MAX];
        short[..bytes.len()].copy_from_slice(bytes);
        Latin1(Repr::Short(bytes.len() as u8, short))
    }
    fn join(a: &[u8], b: &[u8]) -> Latin1 {
        let len = a.len() + b.len();
        if len > SHORT_MAX {
            return Latin1(Repr::Long([a, b].concat().into()));
        }
        let mut short = [0; SHORT_MAX];
        short[..a.len()].copy_from_slice(a);
        short[a.len()..len].copy_from_slice(b);
        Latin1(Repr::Short(len as u8, short))
    }
}
impl std::ops::Deref for Latin1 {
    type Target = [u8];
    #[inline]
    fn deref(&self) -> &[u8] {
        match &self.0 {
            Repr::Short(n, b) => &b[..*n as usize],
            Repr::Long(b) => b,
        }
    }
}
impl fmt::Debug for Latin1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        (**self).fmt(f)
    }
}

#[derive(Debug)]
pub enum Flat {
    Latin1(Latin1),
    Utf16(Box<[u16]>),
}

pub(crate) const KIND_STRING_ATOM: u8 = 1;
pub(crate) const KIND_SYMBOL: u8 = 2;
pub(crate) const KIND_REGISTERED: u8 = 4;
pub(crate) const KIND_NO_DESC: u8 = 8;
pub(crate) const KIND_PRIVATE: u8 = 16;
pub(crate) const KIND_BITS: u32 = 5;

pub struct StrInner {
    flat: OnceCell<Flat>,
    rope: Cell<Option<Box<Rope>>>,
    len: u32,
    /// `KIND_*` bits, which plain strings have none of, and above them the hash once known.
    tag: Cell<u32>,
}

/// Texts to join: two strings, and the Latin-1 text added to them since.
struct Rope {
    pair: [JsStr; 2],
    tail: Vec<u8>,
}

/// Reference-counted JS string.
#[derive(Clone)]
pub struct JsStr(pub(crate) Rc<StrInner>);

/// Longest string allowed, as in V8.
pub const MAX_LEN: usize = (1 << 29) - 24;
const ROPE_MIN: u32 = 256;

thread_local! {
    static CHARS: [OnceCell<JsStr>; 256] = const { [const { OnceCell::new() }; 256] };
    static EMPTY: JsStr = JsStr::from_latin1([]);
}

impl Drop for StrInner {
    fn drop(&mut self) {
        // Take ropes apart iteratively: they can be millions of nodes deep.
        if let Some(rope) = self.rope.take() {
            let mut stack = Vec::from(rope.pair);
            while let Some(s) = stack.pop() {
                if let Some(inner) = Rc::into_inner(s.0)
                    && let Some(rope) = inner.rope.take()
                {
                    stack.extend(rope.pair);
                }
            }
        }
    }
}

impl JsStr {
    fn from_flat(flat: Flat) -> JsStr {
        let len = match &flat {
            Flat::Latin1(b) => b.len(),
            Flat::Utf16(b) => b.len(),
        } as u32;
        let cell = OnceCell::new();
        let _ = cell.set(flat);
        JsStr(Rc::new(StrInner {
            flat: cell,
            rope: Cell::new(None),
            len,
            tag: Cell::new(0),
        }))
    }

    pub fn empty() -> JsStr {
        EMPTY.with(|e| e.clone())
    }

    pub fn from_latin1(bytes: impl AsRef<[u8]> + Into<Box<[u8]>>) -> JsStr {
        JsStr::from_flat(Flat::Latin1(Latin1::new(bytes)))
    }

    pub fn from_utf16(units: &[u16]) -> JsStr {
        if units.iter().all(|&c| c < 256) {
            JsStr::from_latin1(units.iter().map(|&c| c as u8).collect::<Vec<_>>())
        } else {
            JsStr::from_flat(Flat::Utf16(units.into()))
        }
    }

    pub fn from_utf16_vec(units: Vec<u16>) -> JsStr {
        if units.iter().all(|&c| c < 256) {
            JsStr::from_latin1(units.iter().map(|&c| c as u8).collect::<Vec<_>>())
        } else {
            JsStr::from_flat(Flat::Utf16(units.into()))
        }
    }

    /// Decodes WTF-8: UTF-8 in which lone surrogates may be encoded as three bytes. Other
    /// invalid sequences become U+FFFD.
    pub fn from_wtf8(bytes: &[u8]) -> JsStr {
        if bytes.is_ascii() {
            return JsStr::from_latin1(bytes);
        }
        if let Ok(s) = std::str::from_utf8(bytes) {
            return JsStr::from(s);
        }
        let mut out: Vec<u16> = Vec::with_capacity(bytes.len());
        let mut rest = bytes;
        while !rest.is_empty() {
            match std::str::from_utf8(rest) {
                Ok(s) => {
                    out.extend(s.encode_utf16());
                    break;
                }
                Err(e) => {
                    let (good, bad) = rest.split_at(e.valid_up_to());
                    if let Ok(s) = std::str::from_utf8(good) {
                        out.extend(s.encode_utf16());
                    }
                    if bad.len() >= 3
                        && bad[0] == 0xED
                        && (0xA0..=0xBF).contains(&bad[1])
                        && (0x80..=0xBF).contains(&bad[2])
                    {
                        out.push(0xD000 | ((bad[1] as u16 & 0x3F) << 6) | (bad[2] as u16 & 0x3F));
                        rest = &bad[3..];
                    } else {
                        out.push(0xFFFD);
                        rest = &bad[e.error_len().unwrap_or(bad.len())..];
                    }
                }
            }
        }
        JsStr::from_utf16_vec(out)
    }

    /// Encodes as WTF-8, keeping lone surrogates. This is the parser's input format.
    pub fn to_wtf8(&self) -> Vec<u8> {
        match self.flat() {
            Flat::Latin1(b) if b.is_ascii() => b.to_vec(),
            Flat::Latin1(b) => b.iter().map(|&c| c as char).collect::<String>().into_bytes(),
            Flat::Utf16(u) => {
                let mut out = Vec::with_capacity(u.len() + u.len() / 2);
                for c in char::decode_utf16(u.iter().copied()) {
                    match c {
                        Ok(c) => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
                        Err(e) => {
                            let s = e.unpaired_surrogate();
                            out.extend_from_slice(&[
                                0xE0 | (s >> 12) as u8,
                                0x80 | ((s >> 6) & 0x3F) as u8,
                                0x80 | (s & 0x3F) as u8,
                            ]);
                        }
                    }
                }
                out
            }
        }
    }

    /// One-unit string, cached for Latin-1.
    pub fn from_unit(c: u16) -> JsStr {
        if c < 256 {
            CHARS.with(|t| {
                t[c as usize]
                    .get_or_init(|| JsStr::from_latin1([c as u8]))
                    .clone()
            })
        } else {
            JsStr::from_flat(Flat::Utf16(Box::new([c])))
        }
    }

    pub fn from_code_point(c: u32) -> JsStr {
        if c < 0x10000 {
            JsStr::from_unit(c as u16)
        } else {
            let c = c - 0x10000;
            JsStr::from_utf16(&[0xD800 | (c >> 10) as u16, 0xDC00 | (c & 0x3FF) as u16])
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.0.len as usize
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.0.len == 0
    }

    /// Contiguous contents. Flattens a rope on first use.
    #[inline]
    pub fn flat(&self) -> &Flat {
        match self.0.flat.get() {
            Some(f) => f,
            None => self.flatten(),
        }
    }

    #[cold]
    fn flatten(&self) -> &Flat {
        let mut stack: Vec<JsStr> = Vec::new();
        let push = |stack: &mut Vec<JsStr>, rope: &Rope| {
            if !rope.tail.is_empty() {
                stack.push(JsStr::from_latin1(rope.tail.as_slice()));
            }
            stack.extend(rope.pair.iter().rev().cloned());
        };
        if let Some(rope) = self.0.rope.take() {
            push(&mut stack, &rope);
        }
        let mut latin: Vec<u8> = Vec::with_capacity(self.len());
        let mut wide: Option<Vec<u16>> = None;
        while let Some(s) = stack.pop() {
            if s.0.flat.get().is_none() {
                if let Some(rope) = s.0.rope.take() {
                    push(&mut stack, &rope);
                    s.0.rope.set(Some(rope));
                    continue;
                }
            }
            match (s.flat(), &mut wide) {
                (Flat::Latin1(b), None) => latin.extend_from_slice(b),
                (Flat::Latin1(b), Some(w)) => w.extend(b.iter().map(|&c| c as u16)),
                (Flat::Utf16(u), None) => {
                    let mut w: Vec<u16> = Vec::with_capacity(self.len());
                    w.extend(latin.iter().map(|&c| c as u16));
                    w.extend_from_slice(u);
                    latin = Vec::new();
                    wide = Some(w);
                }
                (Flat::Utf16(u), Some(w)) => w.extend_from_slice(u),
            }
        }
        self.0.flat.get_or_init(|| match wide {
            Some(w) => Flat::Utf16(w.into()),
            None => Flat::Latin1(Latin1::new(latin)),
        })
    }

    /// Code unit at `i`; panics when out of range.
    #[inline]
    pub fn at(&self, i: usize) -> u16 {
        match self.flat() {
            Flat::Latin1(b) => b[i] as u16,
            Flat::Utf16(u) => u[i],
        }
    }

    /// Code point at `i` and its length in units.
    pub fn code_point_at(&self, i: usize) -> (u32, usize) {
        let c = self.at(i);
        if (0xD800..0xDC00).contains(&c) && i + 1 < self.len() {
            let d = self.at(i + 1);
            if (0xDC00..0xE000).contains(&d) {
                return ((((c as u32) & 0x3FF) << 10) + ((d as u32) & 0x3FF) + 0x10000, 2);
            }
        }
        (c as u32, 1)
    }

    pub fn units(&self) -> Cow<'_, [u16]> {
        match self.flat() {
            Flat::Latin1(b) => Cow::Owned(b.iter().map(|&c| c as u16).collect()),
            Flat::Utf16(u) => Cow::Borrowed(u),
        }
    }

    pub fn substring(&self, start: usize, end: usize) -> JsStr {
        if start >= end {
            return JsStr::empty();
        }
        if start == 0 && end == self.len() {
            return self.clone();
        }
        if end - start == 1 {
            return JsStr::from_unit(self.at(start));
        }
        match self.flat() {
            Flat::Latin1(b) => JsStr::from_latin1(&b[start..end]),
            Flat::Utf16(u) => JsStr::from_utf16(&u[start..end]),
        }
    }

    /// Concatenation. The caller checks the result against [`MAX_LEN`].
    pub fn concat(&self, other: &JsStr) -> JsStr {
        if self.is_empty() {
            return other.clone();
        }
        if other.is_empty() {
            return self.clone();
        }
        let len = self.0.len + other.0.len;
        if len >= ROPE_MIN {
            return JsStr(Rc::new(StrInner {
                flat: OnceCell::new(),
                rope: Cell::new(Some(Box::new(Rope { pair: [self.clone(), other.clone()], tail: Vec::new() }))),
                len,
                tag: Cell::new(0),
            }));
        }
        match (self.flat(), other.flat()) {
            (Flat::Latin1(a), Flat::Latin1(b)) => JsStr::from_flat(Flat::Latin1(Latin1::join(a, b))),
            _ => {
                let mut v = Vec::with_capacity(len as usize);
                v.extend_from_slice(&self.units());
                v.extend_from_slice(&other.units());
                JsStr::from_flat(Flat::Utf16(v.into()))
            }
        }
    }

    /// Adds to the end, in place if nothing else has this string. False if it made a new one. The
    /// caller checks the length.
    pub(crate) fn append(&mut self, other: &JsStr) -> bool {
        if let Some(Flat::Latin1(b)) = other.0.flat.get()
            && let Some(s) = Rc::get_mut(&mut self.0)
            && let Some(rope) = s.rope.get_mut()
        {
            rope.tail.extend_from_slice(b);
            s.len += other.0.len;
            true
        } else {
            *self = self.concat(other);
            false
        }
    }

    /// Finds `needle` at or after `from`.
    pub fn index_of(&self, needle: &JsStr, from: usize) -> Option<usize> {
        let (n, m) = (self.len(), needle.len());
        if m == 0 {
            return (from <= n).then_some(from);
        }
        if from >= n || m > n - from {
            return None;
        }
        fn find<T: PartialEq + Copy>(h: &[T], n: &[T], from: usize) -> Option<usize> {
            let first = n[0];
            let last = h.len() - n.len();
            let mut i = from;
            while i <= last {
                i += h[i..=last].iter().position(|&c| c == first)?;
                if h[i..i + n.len()] == *n {
                    return Some(i);
                }
                i += 1;
            }
            None
        }
        match (self.flat(), needle.flat()) {
            (Flat::Latin1(h), Flat::Latin1(n)) => find(h, n, from),
            (Flat::Latin1(_), Flat::Utf16(_)) => None,
            (Flat::Utf16(h), _) => find(h, &needle.units(), from),
        }
    }

    pub fn last_index_of(&self, needle: &JsStr, from: usize) -> Option<usize> {
        let (n, m) = (self.len(), needle.len());
        if m > n {
            return None;
        }
        (0..=from.min(n - m)).rev().find(|&i| self.starts_with_at(needle, i))
    }

    pub fn starts_with_at(&self, needle: &JsStr, at: usize) -> bool {
        let end = at + needle.len();
        if end > self.len() {
            return false;
        }
        match (self.flat(), needle.flat()) {
            (Flat::Latin1(h), Flat::Latin1(n)) => h[at..end] == **n,
            (Flat::Utf16(h), Flat::Utf16(n)) => h[at..end] == **n,
            (Flat::Utf16(h), Flat::Latin1(n)) => h[at..end].iter().zip(n.iter()).all(|(&a, &b)| a == b as u16),
            (Flat::Latin1(_), Flat::Utf16(_)) => false,
        }
    }

    pub(crate) fn hash(&self) -> u32 {
        let h = self.0.tag.get() >> KIND_BITS;
        if h != 0 {
            return h;
        }
        let h = match self.flat() {
            Flat::Latin1(b) => hash_units(b.iter().map(|&c| c as u16)),
            Flat::Utf16(u) => hash_units(u.iter().copied()),
        };
        self.set_hash(h);
        self.0.tag.get() >> KIND_BITS
    }

    /// Its lowest bits are not kept, and the rest must not be zero.
    pub(crate) fn set_hash(&self, h: u32) {
        self.0.tag.set(h >> KIND_BITS << KIND_BITS | self.kind() as u32);
    }
    #[inline]
    pub(crate) fn kind(&self) -> u8 {
        self.0.tag.get() as u8 & ((1 << KIND_BITS) - 1)
    }
    pub(crate) fn set_kind(&self, kind: u8) {
        self.0.tag.set(self.0.tag.get() >> KIND_BITS << KIND_BITS | kind as u32);
    }

    /// Array index value (0..=2^32-2) when this is a canonical index string.
    pub fn as_index(&self) -> Option<u32> {
        let n = self.len();
        if n == 0 || n > 10 {
            return None;
        }
        match self.flat() {
            Flat::Latin1(b) => parse_index(b),
            Flat::Utf16(_) => None,
        }
    }

    pub fn eq_str(&self, s: &str) -> bool {
        match self.flat() {
            Flat::Latin1(b) if s.is_ascii() => **b == *s.as_bytes(),
            Flat::Latin1(b) => s.chars().map(|c| c as u32).eq(b.iter().map(|&c| c as u32)),
            Flat::Utf16(u) => s.encode_utf16().eq(u.iter().copied()),
        }
    }

    pub fn ptr_eq(&self, o: &JsStr) -> bool {
        Rc::ptr_eq(&self.0, &o.0)
    }
}

pub(crate) fn parse_index(b: &[u8]) -> Option<u32> {
    if b.is_empty() || b.len() > 10 || (b[0] == b'0' && b.len() > 1) {
        return None;
    }
    let mut v: u64 = 0;
    for &c in b {
        if !c.is_ascii_digit() {
            return None;
        }
        v = v * 10 + (c - b'0') as u64;
    }
    (v < u32::MAX as u64).then_some(v as u32)
}

pub(crate) fn hash_units(it: impl Iterator<Item = u16>) -> u32 {
    // FxHash-style mixing, finished so that both high and low bits are usable.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for c in it {
        h = (h.rotate_left(5) ^ c as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    ((h >> 32) as u32 ^ h as u32) | 1 << KIND_BITS
}

impl PartialEq for JsStr {
    fn eq(&self, o: &JsStr) -> bool {
        if Rc::ptr_eq(&self.0, &o.0) {
            return true;
        }
        // Different atoms are different strings.
        if self.0.len != o.0.len || (self.kind() == KIND_STRING_ATOM && o.kind() == KIND_STRING_ATOM) {
            return false;
        }
        match (self.flat(), o.flat()) {
            (Flat::Latin1(a), Flat::Latin1(b)) => **a == **b,
            (Flat::Utf16(a), Flat::Utf16(b)) => a == b,
            _ => false,
        }
    }
}
impl Eq for JsStr {}
impl std::hash::Hash for JsStr {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        h.write_u32(JsStr::hash(self))
    }
}

impl PartialOrd for JsStr {
    fn partial_cmp(&self, o: &JsStr) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for JsStr {
    fn cmp(&self, o: &JsStr) -> std::cmp::Ordering {
        match (self.flat(), o.flat()) {
            (Flat::Latin1(a), Flat::Latin1(b)) => (**a).cmp(&**b),
            (Flat::Utf16(a), Flat::Utf16(b)) => a.cmp(b),
            _ => self.units().cmp(&o.units()),
        }
    }
}

impl From<&str> for JsStr {
    fn from(s: &str) -> JsStr {
        if s.is_empty() {
            JsStr::empty()
        } else if s.is_ascii() {
            JsStr::from_latin1(s.as_bytes())
        } else {
            JsStr::from_utf16_vec(s.encode_utf16().collect())
        }
    }
}
impl From<String> for JsStr {
    fn from(s: String) -> JsStr {
        if s.is_ascii() && !s.is_empty() {
            JsStr::from_latin1(s.into_bytes())
        } else {
            JsStr::from(s.as_str())
        }
    }
}
impl From<i32> for JsStr {
    fn from(i: i32) -> JsStr {
        if let 0..=9 = i {
            return JsStr::from_unit(48 + i as u16);
        }
        // Digits from the end; no number is longer than `i32::MIN`.
        let mut buf = [0; 11];
        let (mut at, mut n) = (buf.len(), i.unsigned_abs());
        while n > 0 {
            at -= 1;
            buf[at] = b'0' + (n % 10) as u8;
            n /= 10;
        }
        if i < 0 {
            at -= 1;
            buf[at] = b'-';
        }
        JsStr::from_latin1(&buf[at..])
    }
}
impl From<&String> for JsStr {
    fn from(s: &String) -> JsStr {
        JsStr::from(s.as_str())
    }
}

/// Lossy conversion: lone surrogates print as U+FFFD.
impl fmt::Display for JsStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.flat() {
            Flat::Latin1(b) => match std::str::from_utf8(b) {
                Ok(s) if b.is_ascii() => f.write_str(s),
                _ => b.iter().try_for_each(|&c| fmt::Write::write_char(f, c as char)),
            },
            Flat::Utf16(u) => char::decode_utf16(u.iter().copied())
                .try_for_each(|c| fmt::Write::write_char(f, c.unwrap_or('\u{FFFD}'))),
        }
    }
}
impl fmt::Debug for JsStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.to_string())
    }
}

/// Incremental string builder that stays Latin-1 as long as it can.
pub struct StrBuilder {
    latin: Vec<u8>,
    wide: Vec<u16>,
    is_wide: bool,
}

impl Default for StrBuilder {
    fn default() -> Self {
        StrBuilder::new()
    }
}

impl StrBuilder {
    pub fn new() -> StrBuilder {
        StrBuilder { latin: Vec::new(), wide: Vec::new(), is_wide: false }
    }
    pub fn len(&self) -> usize {
        if self.is_wide { self.wide.len() } else { self.latin.len() }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn widen(&mut self) {
        if !self.is_wide {
            self.wide = self.latin.iter().map(|&c| c as u16).collect();
            self.latin = Vec::new();
            self.is_wide = true;
        }
    }
    #[inline]
    pub fn push_unit(&mut self, c: u16) {
        if !self.is_wide {
            if c < 256 {
                self.latin.push(c as u8);
                return;
            }
            self.widen();
        }
        self.wide.push(c);
    }
    pub fn push_code_point(&mut self, c: u32) {
        if c < 0x10000 {
            self.push_unit(c as u16);
        } else {
            let c = c - 0x10000;
            self.push_unit(0xD800 | (c >> 10) as u16);
            self.push_unit(0xDC00 | (c & 0x3FF) as u16);
        }
    }
    pub fn push(&mut self, s: &JsStr) {
        match s.flat() {
            Flat::Latin1(b) if !self.is_wide => self.latin.extend_from_slice(b),
            Flat::Latin1(b) => self.wide.extend(b.iter().map(|&c| c as u16)),
            Flat::Utf16(u) => {
                self.widen();
                self.wide.extend_from_slice(u);
            }
        }
    }
    pub fn push_range(&mut self, s: &JsStr, start: usize, end: usize) {
        if start >= end {
            return;
        }
        match s.flat() {
            Flat::Latin1(b) if !self.is_wide => self.latin.extend_from_slice(&b[start..end]),
            Flat::Latin1(b) => self.wide.extend(b[start..end].iter().map(|&c| c as u16)),
            Flat::Utf16(u) => u[start..end].iter().for_each(|&c| self.push_unit(c)),
        }
    }
    pub fn push_latin1(&mut self, b: &[u8]) {
        if self.is_wide {
            self.wide.extend(b.iter().map(|&c| c as u16));
        } else {
            self.latin.extend_from_slice(b);
        }
    }
    pub fn push_str(&mut self, s: &str) {
        if s.is_ascii() && !self.is_wide {
            self.latin.extend_from_slice(s.as_bytes());
        } else {
            s.encode_utf16().for_each(|c| self.push_unit(c));
        }
    }
    pub fn finish(self) -> JsStr {
        if self.is_wide {
            JsStr::from_flat(Flat::Utf16(self.wide.into()))
        } else if self.latin.is_empty() {
            JsStr::empty()
        } else {
            JsStr::from_latin1(self.latin)
        }
    }
}
