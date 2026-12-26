//! Unicode 17 data shared by the regex engine and the JS engine: identifiers,
//! case conversion and folding, normalization and property sets.
//!
//! Ported from QuickJS libunicode.c.
//! Copyright (c) 2017-2018 Fabrice Bellard. MIT license, see LICENSE-QUICKJS.

use crate::charset::{CharSet, LIMIT};
use crate::tables as t;
use std::collections::BTreeSet;
use std::sync::OnceLock;

// ---- UTF-16 helpers ----

pub fn is_high_surrogate(c: u32) -> bool {
    c & !0x3ff == 0xd800
}

pub fn is_low_surrogate(c: u32) -> bool {
    c & !0x3ff == 0xdc00
}

pub fn from_surrogates(high: u32, low: u32) -> u32 {
    0x10000 + ((high & 0x3ff) << 10) + (low & 0x3ff)
}

/// Appends the UTF-16 encoding of a code point; lone surrogates pass through.
pub fn push_utf16(out: &mut Vec<u16>, c: u32) {
    if c < 0x10000 {
        out.push(c as u16);
    } else {
        let c = c - 0x10000;
        out.extend([0xd800 | (c >> 10) as u16, 0xdc00 | (c & 0x3ff) as u16]);
    }
}

/// Decodes the code point at `*pos` and advances past it; a lone surrogate is
/// returned as itself.
pub(crate) fn next_code_point(s: &[u16], pos: &mut usize) -> Option<u32> {
    let c = u32::from(*s.get(*pos)?);
    *pos += 1;
    if is_high_surrogate(c)
        && let Some(&low) = s.get(*pos)
        && is_low_surrogate(low.into())
    {
        *pos += 1;
        return Some(from_surrogates(c, low.into()));
    }
    Some(c)
}

// ---- Case conversion ----

const RUN_U: u32 = 0;
const RUN_L: u32 = 1;
const RUN_UF: u32 = 2;
const RUN_LF: u32 = 3;
const RUN_UL: u32 = 4;
const RUN_LSU: u32 = 5;
const RUN_U2L_399_EXT2: u32 = 6;
const RUN_UF_D20: u32 = 7;
const RUN_UF_D1_EXT: u32 = 8;
const RUN_U_EXT: u32 = 9;
const RUN_LF_EXT: u32 = 10;
const RUN_UF_EXT2: u32 = 11;
const RUN_LF_EXT2: u32 = 12;
const RUN_UF_EXT3: u32 = 13;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Conv {
    Upper,
    Lower,
    Fold,
}

/// Up to three code points produced by a full case mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaseMapping {
    chars: [u32; 3],
    len: u8,
}

impl CaseMapping {
    fn one(c: u32) -> CaseMapping {
        CaseMapping {
            chars: [c, 0, 0],
            len: 1,
        }
    }
}

impl std::ops::Deref for CaseMapping {
    type Target = [u32];
    fn deref(&self) -> &[u32] {
        &self.chars[..self.len as usize]
    }
}

/// Splits a run of the case table into (first code point, length, run type).
fn case_run(idx: usize) -> (u32, u32, u32) {
    let v = t::CASE_CONV_TABLE1[idx];
    (v >> 15, (v >> 8) & 0x7f, (v >> 4) & 0xf)
}

fn find_case_run(c: u32) -> Option<usize> {
    let idx = t::CASE_CONV_TABLE1
        .partition_point(|v| v >> 15 <= c)
        .checked_sub(1)?;
    let (code, len, _) = case_run(idx);
    (c < code + len).then_some(idx)
}

fn case_convert_run(c: u32, conv: Conv, idx: usize) -> CaseMapping {
    let ext = |i: u32| u32::from(t::CASE_CONV_EXT[i as usize]);
    let (code, _, kind) = case_run(idx);
    let data = ((t::CASE_CONV_TABLE1[idx] & 0xf) << 8) | u32::from(t::CASE_CONV_TABLE2[idx]);
    let offset = c - code;
    let lower = conv != Conv::Upper;
    let fold = conv == Conv::Fold;
    // The table stores upper case forms; folding lowers them.
    let folded = |c: u32| {
        if fold {
            convert(c, Conv::Lower).chars[0]
        } else {
            c
        }
    };
    let single = match kind {
        RUN_U | RUN_L | RUN_UF | RUN_LF
            if (kind & 1 == 1) == (conv == Conv::Lower) && !fold || kind >= RUN_UF && fold =>
        {
            offset + (t::CASE_CONV_TABLE1[data as usize] >> 15)
        }
        RUN_UL if (offset & 1 == 0) == lower => (offset ^ 1) + code,
        RUN_LSU => match (offset, lower) {
            (1, true) => c + 1,
            (1, false) => c - 1,
            (0, true) => c + 2,
            (2, false) => c - 2,
            _ => c,
        },
        RUN_U2L_399_EXT2 if lower => offset + ext(data & 0x3f),
        RUN_U2L_399_EXT2 => {
            return CaseMapping {
                chars: [offset + ext(data >> 6), 0x399, 0],
                len: 2,
            };
        }
        RUN_UF_D20 if conv != Conv::Lower => data + if fold { 0x20 } else { 0 },
        RUN_UF_D1_EXT if conv != Conv::Lower => ext(data) + fold as u32,
        RUN_U_EXT if !lower => ext(data),
        RUN_LF_EXT if lower => ext(data),
        RUN_LF_EXT2 if lower => {
            return CaseMapping {
                chars: [offset + ext(data >> 6), ext(data & 0x3f), 0],
                len: 2,
            };
        }
        RUN_UF_EXT2 if conv != Conv::Lower => {
            let chars = [folded(offset + ext(data >> 6)), folded(ext(data & 0x3f)), 0];
            return CaseMapping { chars, len: 2 };
        }
        RUN_UF_EXT3 if conv != Conv::Lower => {
            let chars = [ext(data >> 8), ext((data >> 4) & 0xf), ext(data & 0xf)].map(folded);
            return CaseMapping { chars, len: 3 };
        }
        _ => c,
    };
    CaseMapping::one(single)
}

fn convert(c: u32, conv: Conv) -> CaseMapping {
    if c < 128 {
        let b = c as u8;
        let b = if conv == Conv::Upper {
            b.to_ascii_uppercase()
        } else {
            b.to_ascii_lowercase()
        };
        return CaseMapping::one(b.into());
    }
    match find_case_run(c) {
        Some(idx) => case_convert_run(c, conv, idx),
        None => CaseMapping::one(c),
    }
}

/// Full, locale-independent upper case mapping (`ß` gives `SS`).
pub fn to_upper(c: u32) -> CaseMapping {
    convert(c, Conv::Upper)
}

/// Full, locale-independent lower case mapping. Final sigma depends on context
/// and is left to the caller; see [`is_cased`] and [`is_case_ignorable`].
pub fn to_lower(c: u32) -> CaseMapping {
    convert(c, Conv::Lower)
}

/// The spec's `Canonicalize` for case-insensitive matching: simple case
/// folding with `u`/`v`, otherwise the legacy single-unit upper casing.
pub fn canonicalize(c: u32, unicode: bool) -> u32 {
    if c < 128 {
        let b = c as u8;
        return if unicode {
            b.to_ascii_lowercase()
        } else {
            b.to_ascii_uppercase()
        }
        .into();
    }
    let Some(idx) = find_case_run(c) else {
        return c;
    };
    if unicode {
        let m = case_convert_run(c, Conv::Fold, idx);
        match (m.len, c) {
            (1, _) => m.chars[0],
            // Multi-character foldings that also have a simple folding.
            (_, 0xfb06) => 0xfb05,
            (_, 0x1fd3) => 0x390,
            (_, 0x1fe3) => 0x3b0,
            _ => c,
        }
    } else {
        let m = case_convert_run(c, Conv::Upper, idx);
        if m.len == 1 && m.chars[0] >= 128 {
            m.chars[0]
        } else {
            c
        }
    }
}

/// Every `(c, canonicalize(c))` with `c != canonicalize(c)`, sorted by `c`.
fn folding_pairs(unicode: bool) -> &'static [(u32, u32)] {
    static PAIRS: [OnceLock<Vec<(u32, u32)>>; 2] = [OnceLock::new(), OnceLock::new()];
    PAIRS[unicode as usize].get_or_init(|| {
        let table = (0..t::CASE_CONV_TABLE1.len()).map(case_run);
        (0..128)
            .chain(
                table
                    .flat_map(|(code, len, _)| code..code + len)
                    .filter(|&c| c >= 128),
            )
            .map(|c| (c, canonicalize(c, unicode)))
            .filter(|(c, k)| c != k)
            .collect()
    })
}

/// The same pairs the other way round, `(canonicalize(c), c)`, sorted.
fn unfolding_pairs(unicode: bool) -> &'static [(u32, u32)] {
    static PAIRS: [OnceLock<Vec<(u32, u32)>>; 2] = [OnceLock::new(), OnceLock::new()];
    PAIRS[unicode as usize].get_or_init(|| {
        let mut v: Vec<_> = folding_pairs(unicode)
            .iter()
            .map(|&(c, k)| (k, c))
            .collect();
        v.sort_unstable();
        v
    })
}

impl CharSet {
    /// The second halves of the sorted `pairs` whose first half is in the set.
    fn mapped(&self, pairs: &[(u32, u32)]) -> CharSet {
        let mut found = Vec::new();
        for (start, end) in self.ranges() {
            let from = pairs.partition_point(|p| p.0 < start);
            let inside = pairs[from..].iter().take_while(|p| p.0 < end);
            found.extend(inside.map(|p| (p.1, p.1 + 1)));
        }
        CharSet::from_ranges(found)
    }

    /// Without `u`, ASCII and the rest of Unicode never match each other.
    fn is_plain_ascii(&self, unicode: bool) -> bool {
        !unicode && self.points().last().is_none_or(|&end| end <= 128)
    }

    /// Adds the canonical form of every member. Non-canonical members stay but
    /// are never consulted again, see [`CharSet::close_over_case`].
    pub(crate) fn canonicalize(&self, unicode: bool) -> CharSet {
        if self.is_plain_ascii(unicode) {
            return self.union(&self.shifted('a', 'A'));
        }
        self.union(&self.mapped(folding_pairs(unicode)))
    }

    /// Given a set whose canonical members are significant, returns all code
    /// points whose canonical form is in the set, so that matching needs no
    /// folding at run time.
    pub(crate) fn close_over_case(&self, unicode: bool) -> CharSet {
        if self.is_plain_ascii(unicode) {
            let lower = CharSet::from_points(&['a' as u32, 'z' as u32 + 1]);
            return self.subtract(&lower).union(&self.shifted('A', 'a'));
        }
        static FOLDED: [OnceLock<CharSet>; 2] = [OnceLock::new(), OnceLock::new()];
        let folded = FOLDED[unicode as usize].get_or_init(|| {
            let pairs = folding_pairs(unicode).iter();
            CharSet::from_ranges(pairs.map(|&(c, _)| (c, c + 1)).collect())
        });
        self.subtract(folded).union(&self.mapped(unfolding_pairs(unicode)))
    }

    /// The members among the 26 letters from `first`, moved to those from `to`.
    fn shifted(&self, first: char, to: char) -> CharSet {
        let (first, to) = (first as u32, to as u32);
        let letters = self.intersect(&CharSet::from_points(&[first, first + 26]));
        CharSet::from_ranges(letters.ranges().map(|(s, e)| (s - first + to, e - first + to)).collect())
    }
}

/// All code points that match `c` case-insensitively.
pub(crate) fn case_variants(c: u32, unicode: bool) -> CharSet {
    CharSet::single(canonicalize(c, unicode)).close_over_case(unicode)
}

// ---- Compressed boolean tables ----

fn le24(table: &[u8], idx: usize) -> u32 {
    let e = &table[idx * 3..];
    u32::from(e[0]) | u32::from(e[1]) << 8 | u32::from(e[2]) << 16
}

/// Finds the block of a run-length table holding `c`: (first code point, offset).
fn index_pos(c: u32, index: &[u8]) -> Option<(u32, usize)> {
    const CODE_MASK: u32 = (1 << 21) - 1;
    const BLOCK_LEN: usize = 32;
    let len = index.len() / 3;
    if c < le24(index, 0) & CODE_MASK {
        return Some((0, 0));
    }
    if c >= le24(index, len - 1) {
        return None;
    }
    let (mut min, mut max) = (0, len - 1);
    while max - min > 1 {
        let mid = (min + max) / 2;
        if c < le24(index, mid) & CODE_MASK {
            max = mid
        } else {
            min = mid
        }
    }
    let v = le24(index, min);
    Some((v & CODE_MASK, (min + 1) * BLOCK_LEN + (v >> 21) as usize))
}

/// Decodes one entry of a boolean run-length table into one or two run lengths.
fn bool_runs(table: &[u8], pos: &mut usize) -> (u32, Option<u32>) {
    let mut byte = || {
        *pos += 1;
        u32::from(table[*pos - 1])
    };
    match byte() {
        b @ ..0x40 => ((b >> 3) + 1, Some((b & 7) + 1)),
        b @ 0x40..0x60 => (((b - 0x40) << 8 | byte()) + 1, None),
        b @ 0x60..0x80 => (((b - 0x60) << 16 | byte() << 8 | byte()) + 1, None),
        b => (b - 0x80 + 1, None),
    }
}

fn in_table(c: u32, table: &[u8], index: &[u8]) -> bool {
    let Some((mut code, mut pos)) = index_pos(c, index) else {
        return false;
    };
    let mut bit = false;
    loop {
        let (first, second) = bool_runs(table, &mut pos);
        for run in [Some(first), second].into_iter().flatten() {
            code += run;
            if c < code {
                return bit;
            }
            bit = !bit;
        }
    }
}

/// The `Cased` property, for the Final_Sigma condition.
pub fn is_cased(c: u32) -> bool {
    find_case_run(c).is_some() || in_table(c, &t::PROP_CASED1_TABLE, &t::PROP_CASED1_INDEX)
}

/// The `Case_Ignorable` property, for the Final_Sigma condition.
pub fn is_case_ignorable(c: u32) -> bool {
    in_table(
        c,
        &t::PROP_CASE_IGNORABLE_TABLE,
        &t::PROP_CASE_IGNORABLE_INDEX,
    )
}

/// The `ID_Start` property. Does not include `$` and `_`.
pub fn is_id_start(c: u32) -> bool {
    if c < 128 {
        return (c as u8).is_ascii_alphabetic();
    }
    in_table(c, &t::PROP_ID_START_TABLE, &t::PROP_ID_START_INDEX)
}

/// The `ID_Continue` property. Does not include `$`, ZWNJ and ZWJ.
pub fn is_id_continue(c: u32) -> bool {
    if c < 128 {
        return (c as u8).is_ascii_alphanumeric() || c == '_' as u32;
    }
    is_id_start(c) || in_table(c, &t::PROP_ID_CONTINUE1_TABLE, &t::PROP_ID_CONTINUE1_INDEX)
}

// ---- Normalization ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Normalization {
    Nfc,
    Nfd,
    Nfkc,
    Nfkd,
}

const DECOMP_LEN_MAX: usize = 18;

fn short_code(b: u8) -> u32 {
    match u32::from(b) {
        c @ ..0x80 => c,
        c @ 0x80..0xd0 => c - 0x80 + 0x300,
        0xd0 => 0x2044,
        _ => 0x2215,
    }
}

/// Decodes the decomposition of `c` from table entry `idx`; returns its length,
/// or 0 if there is none.
fn decomp_entry(res: &mut [u32; DECOMP_LEN_MAX], c: u32, idx: usize) -> usize {
    let v = t::DECOMP_TABLE1[idx];
    let (code, run_len, kind) = (v >> 14, (v >> 7 & 0x7f) as usize, v >> 1 & 0x3f);
    let start = t::DECOMP_TABLE2[idx];
    if kind == 0 {
        res[0] = start.into();
        return 1;
    }
    let d = &t::DECOMP_DATA[start as usize..];
    let get16 = |i: usize| u32::from(d[i]) | u32::from(d[i + 1]) << 8;
    let n = (c - code) as usize;
    let kind = kind as usize;
    match kind {
        // 16-bit characters
        1..=7 => {
            for (i, r) in res.iter_mut().enumerate().take(kind) {
                *r = get16((n * kind + i) * 2);
                if *r == 0 {
                    return 0;
                }
            }
            kind
        }
        // 18-bit characters: low halves, then packed high bits
        8 | 9 => {
            let l = kind - 7;
            for (i, r) in res.iter_mut().enumerate().take(l) {
                let k = n * l + i;
                let high = d[run_len * l * 2 + k / 4] >> (k % 4 * 2) & 3;
                *r = get16(2 * k) | u32::from(high) << 16;
                if *r == 0 {
                    return 0;
                }
            }
            l
        }
        // 8-bit short codes
        10..=14 => {
            let l = kind - 9;
            for (i, r) in res.iter_mut().enumerate().take(l) {
                *r = short_code(d[n * l + i]);
                if *r == 0 {
                    return 0;
                }
            }
            l
        }
        // One fixed sequence with one character incremented by the offset
        15..=21 => {
            let (l, p) = match kind {
                15 => (1, 0),
                _ => {
                    let l = 2 + ((kind - 16) >> 1);
                    (l, ((kind - 16) & 1) + (l > 2) as usize)
                }
            };
            for (i, r) in res.iter_mut().enumerate().take(l) {
                *r = get16(2 * i) + if i == p { n as u32 } else { 0 };
            }
            l
        }
        // 16-bit base plus 8-bit offsets
        22..=30 => {
            let l = if kind == 30 { 18 } else { kind - 21 };
            let base = get16(0);
            for (i, r) in res.iter_mut().enumerate().take(l) {
                *r = match d[2 + n * l + i] {
                    0xff => 0x20,
                    b => base + u32::from(b),
                };
            }
            l
        }
        31 => {
            res[0] = get16(n * 3);
            if res[0] == 0 {
                return 0;
            }
            res[1] = short_code(d[n * 3 + 2]);
            2
        }
        32 => {
            res[..3].copy_from_slice(&[get16(0), get16(4 + n * 2), get16(2)]);
            3
        }
        // Upper/lower case pairs sharing one entry
        33 | 34 => {
            let (base, mark) = if kind == 33 {
                (short_code(d[n & !1]), d[(n & !1) + 1])
            } else {
                (get16((n >> 1) * 3), d[(n >> 1) * 3 + 2])
            };
            res[0] = match base {
                c if n & 1 == 0 => c,
                c @ (..0x100 | 0x410..=0x42f) => c + 0x20,
                c => c + 1,
            };
            res[1] = short_code(mark);
            2
        }
        _ => 0,
    }
}

fn decomp_char(res: &mut [u32; DECOMP_LEN_MAX], c: u32, compat: bool) -> usize {
    let Some(idx) = t::DECOMP_TABLE1
        .partition_point(|v| v >> 14 <= c)
        .checked_sub(1)
    else {
        return 0;
    };
    let v = t::DECOMP_TABLE1[idx];
    if c >= (v >> 14) + (v >> 7 & 0x7f) || (v & 1 == 1 && !compat) {
        return 0;
    }
    decomp_entry(res, c, idx)
}

/// Appends the full decomposition of `c`. The recursion depth is bounded by
/// the Unicode data (a few levels).
fn decompose(out: &mut Vec<u32>, c: u32, compat: bool) {
    if let 0xac00..0xd7a4 = c {
        let s = c - 0xac00;
        out.extend([0x1100 + s / 588, 0x1161 + s % 588 / 28]);
        if s % 28 != 0 {
            out.push(0x11a7 + s % 28);
        }
        return;
    }
    let mut res = [0; DECOMP_LEN_MAX];
    match if c < 0x80 {
        0
    } else {
        decomp_char(&mut res, c, compat)
    } {
        0 => out.push(c),
        len => res[..len].iter().for_each(|&c| decompose(out, c, compat)),
    }
}

fn compose_pair(c0: u32, c1: u32) -> Option<u32> {
    if let (0x1100..0x1113, 0x1161..0x1176) = (c0, c1) {
        return Some(0xac00 + (c0 - 0x1100) * 588 + (c1 - 0x1161) * 28);
    }
    if let (0xac00..0xd7a4, 0x11a8..0x11c3) = (c0, c1)
        && (c0 - 0xac00).is_multiple_of(28)
    {
        return Some(c0 + c1 - 0x11a7);
    }
    let mut pair = [0; DECOMP_LEN_MAX];
    // Each entry names a decomposition; the table is sorted by decomposed pair.
    let mut decode = |&entry: &u16| {
        let idx = (entry >> 6) as usize;
        let c = (t::DECOMP_TABLE1[idx] >> 14) + u32::from(entry & 0x3f);
        decomp_entry(&mut pair, c, idx);
        ((pair[0], pair[1]), c)
    };
    let i = t::COMP_TABLE
        .binary_search_by_key(&(c0, c1), |e| decode(e).0)
        .ok()?;
    Some(decode(&t::COMP_TABLE[i]).1)
}

/// Whether a dot above disappears when an accent is added, as with `i`.
pub fn is_soft_dotted(c: u32) -> bool {
    binary_property("Soft_Dotted").is_some_and(|s| s.contains(c))
}

/// Canonical combining class.
pub fn combining_class(c: u32) -> u8 {
    if c < 0x300 {
        return 0;
    }
    let Some((mut code, mut pos)) = index_pos(c, &t::CC_INDEX) else {
        return 0;
    };
    let mut byte = || {
        pos += 1;
        t::CC_TABLE[pos - 1]
    };
    loop {
        let b = byte();
        let len = match u32::from(b & 0x3f) {
            n @ ..48 => n,
            n @ 48..56 => ((n - 48) << 8 | u32::from(byte())) + 48,
            n => ((n - 56) << 16 | u32::from(byte()) << 8 | u32::from(byte())) + 48 + (1 << 11),
        };
        let kind = b >> 6;
        let class = match kind {
            0 | 1 => byte(),
            2 => 0,
            _ => 230,
        };
        if c <= code + len {
            return if kind == 1 {
                class + (c - code) as u8
            } else {
                class
            };
        }
        code += len + 1;
    }
}

/// `String.prototype.normalize`. Lone surrogates are kept.
pub fn normalize(s: &[u16], form: Normalization) -> Vec<u16> {
    normalize_within(s, form, usize::MAX).unwrap_or_default()
}

/// `None` if it takes more than `max` code points: one can become 18.
pub fn normalize_within(s: &[u16], form: Normalization, max: usize) -> Option<Vec<u16>> {
    use Normalization::*;
    // ASCII is unaffected by every form, Latin-1 by NFC.
    let unchanged_below = if form == Nfc { 0x100 } else { 0x80 };
    if s.iter().all(|&c| c < unchanged_below) {
        return Some(s.to_vec());
    }
    let compat = matches!(form, Nfkc | Nfkd);
    let mut chars = Vec::with_capacity(s.len());
    let mut pos = 0;
    while let Some(c) = next_code_point(s, &mut pos) {
        decompose(&mut chars, c, compat);
        if chars.len() > max {
            return None;
        }
    }

    // Canonical ordering: stable sort of each run of non-starters.
    let mut classes: Vec<u8> = chars.iter().map(|&c| combining_class(c)).collect();
    let mut run: Vec<(u8, u32)> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let len = classes[i..].iter().take_while(|&&cc| cc != 0).count();
        if len > 1 && !classes[i..i + len].is_sorted() {
            run.clear();
            run.extend(
                classes[i..i + len]
                    .iter()
                    .copied()
                    .zip(chars[i..i + len].iter().copied()),
            );
            run.sort_by_key(|&(cc, _)| cc);
            for (k, &(cc, c)) in run.iter().enumerate() {
                (classes[i + k], chars[i + k]) = (cc, c);
            }
        }
        i += len + 1;
    }

    if matches!(form, Nfc | Nfkc) {
        // `starter` is the last starter kept in chars[..len].
        let mut starter = None;
        let mut len = 0;
        for i in 0..chars.len() {
            let (c, cc) = (chars[i], classes[i]);
            if let Some(s) = starter {
                let blocked = len - 1 != s && classes[len - 1] >= cc;
                if !blocked && let Some(composed) = compose_pair(chars[s], c) {
                    chars[s] = composed;
                    continue;
                }
            }
            if cc == 0 {
                starter = Some(len);
            }
            (chars[len], classes[len]) = (c, cc);
            len += 1;
        }
        chars.truncate(len);
    }

    let mut out = Vec::with_capacity(chars.len());
    chars.iter().for_each(|&c| push_utf16(&mut out, c));
    Some(out)
}

// ---- Property sets for \p{...} ----

/// Finds an entry of a table whose items are comma-separated aliases.
fn find_name(table: &[&str], name: &str) -> Option<usize> {
    table
        .iter()
        .position(|aliases| aliases.split(',').any(|a| a == name))
}

pub(crate) fn script(name: &str, extensions: bool) -> Option<CharSet> {
    const UNKNOWN: usize = 0;
    let script = find_name(t::SCRIPT_NAME_TABLE, name)?;
    // Scripts whose members are replaced, not extended, by Script_Extensions.
    let common = matches!(
        t::SCRIPT_NAME_TABLE[script],
        "Common,Zyyy" | "Inherited,Zinh,Qaai"
    );

    let mut set = CharSet::new();
    let mut bytes = t::SCRIPT_TABLE.iter().map(|&b| u32::from(b));
    let mut c = 0;
    while let Some(b) = bytes.next() {
        let mut byte = || bytes.next().unwrap_or(0);
        let len = match b & 0x7f {
            n @ ..96 => n,
            n @ 96..112 => ((n - 96) << 8 | byte()) + 96,
            n => ((n - 112) << 16 | byte() << 8 | byte()) + 96 + (1 << 12),
        };
        let end = c + len + 1;
        if b >> 7 != 0 {
            let value = byte() as usize;
            if value == script || script == UNKNOWN {
                set.push(c, end);
            }
        }
        c = end;
    }
    if script == UNKNOWN {
        set = set.invert();
    }
    if !extensions {
        return Some(set);
    }

    let mut ext = CharSet::new();
    let mut rest = &t::SCRIPT_EXT_TABLE[..];
    let mut c = 0;
    while let [b, tail @ ..] = rest {
        let at = |i: usize| u32::from(tail[i]);
        let (len, used) = match u32::from(*b) {
            b @ ..128 => (b, 0),
            b @ 128..192 => (((b - 128) << 8 | at(0)) + 128, 1),
            b => (((b - 192) << 16 | at(0) << 8 | at(1)) + 128 + (1 << 14), 2),
        };
        let (scripts, next) = tail[used + 1..].split_at(tail[used] as usize);
        let end = c + len + 1;
        if if common {
            !scripts.is_empty()
        } else {
            scripts.contains(&(script as u8))
        } {
            ext.push(c, end);
        }
        c = end;
        rest = next;
    }
    Some(if common {
        set.subtract(&ext)
    } else {
        set.union(&ext)
    })
}

macro_rules! gc_masks {
    ($($name:ident)*) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        enum GcIndex { $($name),* }
        $(#[allow(non_upper_case_globals)] const $name: u32 = 1 << GcIndex::$name as u32;)*
    };
}
// Same order as GC_NAME_TABLE.
gc_masks!(Cn Lu Ll Lt Lm Lo Mn Mc Me Nd Nl No Sm Sc Sk So Pc Pd Ps Pe Pi Pf Po Zs Zl Zp Cc Cf Cs Co);

/// Masks for the grouped categories following the simple ones in GC_NAME_TABLE.
const GC_GROUPS: [u32; 8] = [
    Lu | Ll | Lt,
    Lu | Ll | Lt | Lm | Lo,
    Mn | Mc | Me,
    Nd | Nl | No,
    Sm | Sc | Sk | So,
    Pc | Pd | Ps | Pe | Pi | Pf | Po,
    Zs | Zl | Zp,
    Cc | Cf | Cs | Co | Cn,
];

fn gc(mask: u32) -> CharSet {
    let mut set = CharSet::new();
    let mut bytes = t::GC_TABLE.iter().map(|&b| u32::from(b));
    let mut c = 0;
    while let Some(b) = bytes.next() {
        let mut byte = || bytes.next().unwrap_or(0);
        let len = match b >> 5 {
            7 => match byte() {
                n @ ..128 => n + 7,
                n @ 128..192 => ((n - 128) << 8 | byte()) + 7 + 128,
                n => ((n - 192) << 16 | byte() << 8 | byte()) + 7 + 128 + (1 << 14),
            },
            n => n,
        };
        let start = c;
        c += len + 1;
        match b & 0x1f {
            // Alternating Lu / Ll
            31 => match mask & (Lu | Ll) {
                0 => {}
                m if m == Lu | Ll => set.push(start, c),
                m => (start + (m == Ll) as u32..c)
                    .step_by(2)
                    .for_each(|c| set.push(c, c + 1)),
            },
            v if mask >> v & 1 == 1 => set.push(start, c),
            _ => {}
        }
    }
    set
}

pub(crate) fn general_category(name: &str) -> Option<CharSet> {
    let idx = find_name(t::GC_NAME_TABLE, name)?;
    let simple = t::GC_NAME_TABLE.len() - GC_GROUPS.len();
    Some(gc(if idx < simple {
        1 << idx
    } else {
        GC_GROUPS[idx - simple]
    }))
}

fn prop_table(idx: usize) -> CharSet {
    let table = t::PROP_TABLE[idx];
    let mut set = CharSet::new();
    let (mut pos, mut c, mut bit) = (0, 0, false);
    while pos < table.len() {
        let (first, second) = bool_runs(table, &mut pos);
        for run in [Some(first), second].into_iter().flatten() {
            if bit {
                set.push(c, c + run);
            }
            c += run;
            bit = !bit;
        }
    }
    set
}

/// Code points changed by any of the given conversions.
fn case_changed(upper: bool, lower: bool, fold: bool) -> CharSet {
    const fn mask(kinds: &[u32]) -> u32 {
        let (mut m, mut i) = (0, 0);
        while i < kinds.len() {
            m |= 1 << kinds[i];
            i += 1;
        }
        m
    }
    const UPPER: u32 = mask(&[
        RUN_U,
        RUN_UF,
        RUN_UL,
        RUN_LSU,
        RUN_U2L_399_EXT2,
        RUN_UF_D20,
        RUN_UF_D1_EXT,
        RUN_U_EXT,
        RUN_UF_EXT2,
        RUN_UF_EXT3,
    ]);
    const LOWER: u32 = mask(&[
        RUN_L,
        RUN_LF,
        RUN_UL,
        RUN_LSU,
        RUN_U2L_399_EXT2,
        RUN_LF_EXT,
        RUN_LF_EXT2,
    ]);
    const FOLD: u32 = mask(&[
        RUN_UF,
        RUN_LF,
        RUN_UL,
        RUN_LSU,
        RUN_U2L_399_EXT2,
        RUN_LF_EXT,
        RUN_LF_EXT2,
        RUN_UF_D20,
        RUN_UF_D1_EXT,
        RUN_UF_EXT2,
        RUN_UF_EXT3,
    ]);
    let mask =
        if upper { UPPER } else { 0 } | if lower { LOWER } else { 0 } | if fold { FOLD } else { 0 };
    let down = lower || fold;
    let mut set = CharSet::new();
    for (code, len, kind) in (0..t::CASE_CONV_TABLE1.len()).map(case_run) {
        if mask >> kind & 1 == 0 {
            continue;
        }
        match kind {
            // Alternating upper / lower
            RUN_UL if !(upper && down) => {
                (0..len).step_by(2).for_each(|i| {
                    let c = code + upper as u32 + i;
                    set.push(c, c + 1);
                });
            }
            // Upper, title, lower
            RUN_LSU if !(upper && down) => {
                let start = code + upper as u32;
                set.push(start, start + 2);
            }
            _ => set.push(code, code + len),
        }
    }
    set
}

/// A binary property of ECMA-262's table 67, by name or alias.
pub(crate) fn binary_property(name: &str) -> Option<CharSet> {
    let idx = find_name(t::PROP_NAME_TABLE, name)? + t::PROP_ASCII_HEX_DIGIT;
    let prop = prop_table;
    Some(match idx {
        // Known to the tables but not to ECMA-262.
        t::PROP_IDS_UNARY_OPERATOR | t::PROP_MODIFIER_COMBINING_MARK => return None,
        t::PROP_ASCII => CharSet::from_points(&[0, 0x80]),
        t::PROP_ANY => CharSet::from_points(&[0, LIMIT]),
        t::PROP_ASSIGNED => gc(Cn).invert(),
        t::PROP_MATH => gc(Sm).union(&prop(t::PROP_OTHER_MATH)),
        t::PROP_LOWERCASE => gc(Ll).union(&prop(t::PROP_OTHER_LOWERCASE)),
        t::PROP_UPPERCASE => gc(Lu).union(&prop(t::PROP_OTHER_UPPERCASE)),
        t::PROP_CASED => gc(Lu | Ll | Lt)
            .union(&prop(t::PROP_OTHER_UPPERCASE))
            .union(&prop(t::PROP_OTHER_LOWERCASE)),
        t::PROP_ALPHABETIC => gc(Lu | Ll | Lt | Lm | Lo | Nl)
            .union(&prop(t::PROP_OTHER_UPPERCASE))
            .union(&prop(t::PROP_OTHER_LOWERCASE))
            .union(&prop(t::PROP_OTHER_ALPHABETIC)),
        t::PROP_GRAPHEME_BASE => gc(Cc | Cf | Cs | Co | Cn | Zl | Zp | Me | Mn)
            .union(&prop(t::PROP_OTHER_GRAPHEME_EXTEND))
            .invert(),
        t::PROP_GRAPHEME_EXTEND => gc(Me | Mn).union(&prop(t::PROP_OTHER_GRAPHEME_EXTEND)),
        t::PROP_XID_START => gc(Lu | Ll | Lt | Lm | Lo | Nl)
            .union(&prop(t::PROP_OTHER_ID_START))
            .subtract(&prop(t::PROP_PATTERN_SYNTAX))
            .subtract(&prop(t::PROP_PATTERN_WHITE_SPACE))
            .subtract(&prop(t::PROP_XID_START1)),
        t::PROP_XID_CONTINUE => gc(Lu | Ll | Lt | Lm | Lo | Nl | Mn | Mc | Nd | Pc)
            .union(&prop(t::PROP_OTHER_ID_START))
            .union(&prop(t::PROP_OTHER_ID_CONTINUE))
            .subtract(&prop(t::PROP_PATTERN_SYNTAX))
            .subtract(&prop(t::PROP_PATTERN_WHITE_SPACE))
            .subtract(&prop(t::PROP_XID_CONTINUE1)),
        t::PROP_CHANGES_WHEN_UPPERCASED => case_changed(true, false, false),
        t::PROP_CHANGES_WHEN_LOWERCASED => case_changed(false, true, false),
        t::PROP_CHANGES_WHEN_CASEMAPPED => case_changed(true, true, true),
        t::PROP_CHANGES_WHEN_TITLECASED => {
            case_changed(true, false, false).xor(&prop(t::PROP_CHANGES_WHEN_TITLECASED1))
        }
        t::PROP_CHANGES_WHEN_CASEFOLDED => {
            case_changed(false, false, true).xor(&prop(t::PROP_CHANGES_WHEN_CASEFOLDED1))
        }
        t::PROP_CHANGES_WHEN_NFKC_CASEFOLDED => {
            case_changed(false, false, true).xor(&prop(t::PROP_CHANGES_WHEN_NFKC_CASEFOLDED1))
        }
        t::PROP_ID_CONTINUE => prop(t::PROP_ID_START).xor(&prop(t::PROP_ID_CONTINUE1)),
        _ if idx < t::PROP_TABLE.len() => prop(idx),
        _ => return None,
    })
}

/// A set of code points plus strings whose length is not one code point.
#[derive(Clone, Debug, Default)]
pub(crate) struct StringSet {
    pub chars: CharSet,
    pub strings: BTreeSet<Vec<u32>>,
}

/// A property of strings (`v` flag only).
pub(crate) fn sequence_property(name: &str) -> Option<StringSet> {
    let mut set = StringSet::default();
    if name == "RGI_Emoji" {
        for part in t::SEQUENCE_PROP_NAME_TABLE
            .iter()
            .filter(|n| **n != "RGI_Emoji")
        {
            let part = sequence_property(part)?;
            set.chars = set.chars.union(&part.chars);
            set.strings.extend(part.strings);
        }
        return Some(set);
    }
    let strings = &mut set.strings;
    match name {
        "Basic_Emoji" => {
            set.chars = prop_table(t::PROP_BASIC_EMOJI1);
            strings.extend(
                prop_table(t::PROP_BASIC_EMOJI2)
                    .chars()
                    .map(|c| vec![c, 0xfe0f]),
            );
        }
        "Emoji_Keycap_Sequence" => {
            let keys = prop_table(t::PROP_EMOJI_KEYCAP_SEQUENCE);
            strings.extend(keys.chars().map(|c| vec![c, 0xfe0f, 0x20e3]));
        }
        "RGI_Emoji_Modifier_Sequence" => {
            for c in prop_table(t::PROP_EMOJI_MODIFIER_BASE).chars() {
                strings.extend((0x1f3fb..=0x1f3ff).map(|m| vec![c, m]));
            }
        }
        "RGI_Emoji_Flag_Sequence" => {
            let flags = prop_table(t::PROP_RGI_EMOJI_FLAG_SEQUENCE);
            strings.extend(
                flags
                    .chars()
                    .map(|c| vec![0x1f1e6 + c / 26, 0x1f1e6 + c % 26]),
            );
        }
        "RGI_Emoji_Tag_Sequence" => {
            for tag in t::RGI_EMOJI_TAG_SEQUENCE
                .split(|&b| b == 0)
                .filter(|t| !t.is_empty())
            {
                let tag = tag.iter().map(|&b| 0xe0000 + u32::from(b));
                strings.insert([0x1f3f4].into_iter().chain(tag).chain([0xe007f]).collect());
            }
        }
        "RGI_Emoji_ZWJ_Sequence" => zwj_sequences(strings),
        _ => return None,
    }
    Some(set)
}

fn zwj_sequences(out: &mut BTreeSet<Vec<u32>>) {
    const HAIR: u32 = 0x1f9b0;
    const SKIN: u32 = 0x1f3fb;
    let mut table = &t::RGI_EMOJI_ZWJ_SEQUENCE[..];
    while let [len, rest @ ..] = table {
        let (items, next) = rest.split_at(*len as usize * 2);
        table = next;
        let mut seq = Vec::new();
        let mut modifiers = 0;
        let mut modifier_pos = Vec::new();
        let mut hair_pos = None;
        for (i, item) in items.as_chunks::<2>().0.iter().enumerate() {
            let code = u32::from(u16::from_le_bytes(*item));
            if i != 0 {
                seq.push(0x200d);
            }
            let c = match code & 0x1fff {
                low @ ..0x1000 => low + 0x2000,
                high => high - 0x1000 + 0x1f000,
            };
            if c == HAIR {
                hair_pos = Some(seq.len());
            }
            seq.push(c);
            if code >> 13 & 3 != 0 {
                modifiers = code >> 13 & 3;
                modifier_pos.push(seq.len());
                seq.push(0); // skin tone, filled in below
            }
            if code >> 15 != 0 {
                seq.push(0xfe0f);
            }
        }
        // 1: one skin tone; 2: two independent ones; 3: two different ones
        let tones: Vec<[u32; 2]> = match modifiers {
            0 => vec![[0, 0]],
            1 => (0..5).map(|a| [a, 0]).collect(),
            kind => (0..25)
                .map(|i| [i / 5, i % 5])
                .filter(|[a, b]| kind == 2 || a != b)
                .collect(),
        };
        for hair in 0..if hair_pos.is_some() { 4 } else { 1 } {
            if let Some(p) = hair_pos {
                seq[p] = HAIR + hair;
            }
            for tone in &tones {
                for (&p, tone) in modifier_pos.iter().zip(tone) {
                    seq[p] = SKIN + tone;
                }
                out.insert(seq.clone());
            }
        }
    }
}

#[cfg(test)]
#[path = "unicode_tests.rs"]
mod tests;
