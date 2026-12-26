//! The backtracking matcher, after `lre_exec_backtrack` in QuickJS libregexp.c.
//! Backtrack points and undo records share one explicit stack.
//! Copyright (c) 2017-2018 Fabrice Bellard. MIT license, see LICENSE-QUICKJS.

use crate::ExecError;
use crate::compiler::{Inst, Prefilter, Program, Repeat, Single};
use crate::parser::INFINITE;
use crate::unicode::{self, canonicalize, from_surrogates, is_high_surrogate, is_low_surrogate};
use std::cell::Cell;

/// Steps between two calls of the interrupt callback.
const INTERRUPT_STEPS: i32 = 10_000;
/// Backtrack stack limit in entries (12 bytes each).
const MAX_STACK: usize = 1 << 25;
/// Scratch memory above this many entries is not kept for the next match.
const MAX_KEPT_STACK: usize = 1 << 14;

/// Value of a slot that is not set.
const UNSET: u32 = u32::MAX;

/// Input text; positions are in code units.
pub trait Text: Copy {
    fn len(self) -> usize;
    fn unit(self, pos: usize) -> Option<u32>;
    /// Reads the character at `*pos` and moves past it.
    fn next(self, pos: &mut usize) -> Option<u32>;
    /// Reads the character before `*pos` and moves to its start.
    fn prev(self, pos: &mut usize) -> Option<u32>;
    fn has_literal(self, pos: usize, literal: &[u16]) -> bool;
    /// Finds a unit at or after `pos`.
    fn find_unit(self, pos: usize, unit: u16) -> Option<usize>;
    /// Moves past at most `max` characters accepted by the predicate and
    /// returns how many there were.
    fn skip_while(self, pos: &mut usize, max: u32, accept: impl Fn(u32) -> bool) -> u32;
}

fn find<T: Copy + PartialEq>(s: &[T], pos: usize, unit: T) -> Option<usize> {
    // Testing whole chunks lets the compiler vectorize the common case.
    const CHUNK: usize = 32;
    let mut pos = pos;
    let (chunks, _) = s.get(pos..)?.as_chunks::<CHUNK>();
    for chunk in chunks {
        if chunk.iter().fold(false, |found, &u| found | (u == unit)) {
            break;
        }
        pos += CHUNK;
    }
    s[pos..].iter().position(|&u| u == unit).map(|i| pos + i)
}

/// Text where every unit is a character.
macro_rules! unit_text {
    ($name:ident, $unit:ty) => {
        #[derive(Clone, Copy)]
        pub struct $name<'a>(pub &'a [$unit]);

        impl Text for $name<'_> {
            #[inline(always)]
            fn len(self) -> usize {
                self.0.len()
            }
            #[inline(always)]
            fn unit(self, pos: usize) -> Option<u32> {
                self.0.get(pos).map(|&u| u.into())
            }
            #[inline(always)]
            fn next(self, pos: &mut usize) -> Option<u32> {
                let c = *self.0.get(*pos)?;
                *pos += 1;
                Some(c.into())
            }
            #[inline(always)]
            fn prev(self, pos: &mut usize) -> Option<u32> {
                let before = pos.checked_sub(1)?;
                let c = *self.0.get(before)?;
                *pos = before;
                Some(c.into())
            }
            #[inline(always)]
            fn has_literal(self, pos: usize, literal: &[u16]) -> bool {
                match self.0.get(pos..pos + literal.len()) {
                    Some(s) => s.iter().zip(literal).all(|(&a, &b)| u16::from(a) == b),
                    None => false,
                }
            }
            fn find_unit(self, pos: usize, unit: u16) -> Option<usize> {
                find(self.0, pos, unit.try_into().ok()?)
            }
            #[inline(always)]
            fn skip_while(self, pos: &mut usize, max: u32, accept: impl Fn(u32) -> bool) -> u32 {
                let rest = &self.0[*pos..];
                let rest = &rest[..rest.len().min(max as usize)];
                let n = rest
                    .iter()
                    .position(|&u| !accept(u.into()))
                    .unwrap_or(rest.len());
                *pos += n;
                n as u32
            }
        }
    };
}

unit_text!(Latin1Text, u8);
unit_text!(Utf16Units, u16);

/// UTF-16 text matched by code points.
#[derive(Clone, Copy)]
pub struct Utf16CodePoints<'a>(pub &'a [u16]);

impl Text for Utf16CodePoints<'_> {
    #[inline(always)]
    fn len(self) -> usize {
        self.0.len()
    }
    #[inline(always)]
    fn unit(self, pos: usize) -> Option<u32> {
        Utf16Units(self.0).unit(pos)
    }
    #[inline(always)]
    fn next(self, pos: &mut usize) -> Option<u32> {
        unicode::next_code_point(self.0, pos)
    }
    #[inline(always)]
    fn prev(self, pos: &mut usize) -> Option<u32> {
        let units = Utf16Units(self.0);
        let c = units.prev(pos)?;
        if is_low_surrogate(c) {
            let mut before = *pos;
            if let Some(high) = units.prev(&mut before)
                && is_high_surrogate(high)
            {
                *pos = before;
                return Some(from_surrogates(high, c));
            }
        }
        Some(c)
    }
    #[inline(always)]
    fn has_literal(self, pos: usize, literal: &[u16]) -> bool {
        Utf16Units(self.0).has_literal(pos, literal)
    }
    fn find_unit(self, pos: usize, unit: u16) -> Option<usize> {
        find(self.0, pos, unit)
    }
    #[inline(always)]
    fn skip_while(self, pos: &mut usize, max: u32, accept: impl Fn(u32) -> bool) -> u32 {
        let mut n = 0;
        while n < max {
            let mut next = *pos;
            match self.next(&mut next) {
                Some(c) if accept(c) => *pos = next,
                _ => break,
            }
            n += 1;
        }
        n
    }
}

fn is_line_terminator(c: u32) -> bool {
    matches!(c, 0x0a | 0x0d | 0x2028 | 0x2029)
}

#[inline(always)]
fn is_word_char(c: Option<u32>, fold: bool) -> bool {
    match c {
        Some(c @ 0..0x80) => (c as u8).is_ascii_alphanumeric() || c == '_' as u32,
        // These fold to `s` and `k`.
        Some(0x17f | 0x212a) => fold,
        _ => false,
    }
}

/// A backtrack stack entry. The top bits of `tag` hold the kind, the rest a
/// slot, instruction or repeat index.
#[derive(Clone, Copy)]
struct Entry {
    tag: u32,
    a: u32,
    b: u32,
}

const KIND_SHIFT: u32 = 29;
const INDEX_MASK: u32 = (1 << KIND_SHIFT) - 1;
/// Restore slot `index` to `a`.
const UNDO: u32 = 0;
/// Go on at instruction `index`, position `a`.
const SPLIT: u32 = 1;
/// The loop at instruction `index` ended at `a` and may shrink to `b`.
const GREEDY: u32 = 2;
/// The loop at instruction `index` ended at `a` and may take `b` more characters.
const LAZY: u32 = 3;
/// A lookaround that started at `a` and continues at instruction `index`.
const LOOK: u32 = 4;
const NEGATIVE_LOOK: u32 = 5;

impl Entry {
    fn new(kind: u32, index: usize, a: usize, b: u32) -> Entry {
        Entry {
            tag: kind << KIND_SHIFT | index as u32,
            a: a as u32,
            b,
        }
    }
    #[inline(always)]
    fn kind(self) -> u32 {
        self.tag >> KIND_SHIFT
    }
    #[inline(always)]
    fn index(self) -> usize {
        (self.tag & INDEX_MASK) as usize
    }
}

#[derive(Default)]
struct Scratch {
    stack: Vec<Entry>,
    /// Captures, then loop counters and positions.
    slots: Vec<u32>,
}

thread_local! {
    /// Reused between matches; a nested match just starts with an empty one.
    static SCRATCH: Cell<Scratch> = Cell::default();
}

struct Matcher<'a, T> {
    program: &'a Program,
    text: T,
    stack: Vec<Entry>,
    slots: Vec<u32>,
    /// Steps left until the next interrupt check.
    fuel: i32,
    interrupt: &'a mut dyn FnMut() -> bool,
}

type Captures = Vec<Option<(usize, usize)>>;

pub fn exec<T: Text>(
    program: &Program,
    text: T,
    start: usize,
    interrupt: &mut dyn FnMut() -> bool,
) -> Result<Option<Captures>, ExecError> {
    if text.len() >= UNSET as usize {
        return Err(ExecError::OutOfMemory);
    }
    let Scratch {
        mut stack,
        mut slots,
    } = SCRATCH.take();
    stack.clear();
    slots.clear();
    slots.resize(program.slot_count as usize, UNSET);
    let mut m = Matcher {
        program,
        text,
        stack,
        slots,
        fuel: INTERRUPT_STEPS,
        interrupt,
    };
    let result = m.search(start);
    let Matcher {
        mut stack,
        mut slots,
        ..
    } = m;
    if stack.capacity() > MAX_KEPT_STACK {
        stack = Vec::new();
    }
    if slots.capacity() > MAX_KEPT_STACK {
        slots = Vec::new();
    }
    SCRATCH.set(Scratch { stack, slots });
    result
}

impl<T: Text> Matcher<'_, T> {
    fn search(&mut self, start: usize) -> Result<Option<Captures>, ExecError> {
        let (program, text) = (self.program, self.text);
        let mut at = start;
        if at > text.len() {
            return Ok(None);
        }
        loop {
            if !program.sticky {
                match self.next_candidate(at) {
                    Some(candidate) => {
                        self.spend(candidate - at)?;
                        at = candidate;
                    }
                    None => return Ok(None),
                }
            }
            if let Some(end) = self.run(at)? {
                let groups = self.slots[2..2 * program.capture_count as usize]
                    .as_chunks::<2>()
                    .0;
                let mut captures = Vec::with_capacity(program.capture_count as usize);
                captures.push(Some((at, end)));
                captures.extend(
                    groups.iter().map(|&[s, e]| {
                        (s != UNSET && e != UNSET).then_some((s as usize, e as usize))
                    }),
                );
                return Ok(Some(captures));
            }
            if program.sticky || text.next(&mut at).is_none() {
                return Ok(None);
            }
            self.slots[2..2 * program.capture_count as usize].fill(UNSET);
            self.spend(1)?;
        }
    }

    /// The first position from `at` on where a match could start.
    fn next_candidate(&self, mut at: usize) -> Option<usize> {
        let text = self.text;
        match self.program.prefilter {
            Prefilter::None => Some(at),
            Prefilter::InputStart => (at == 0).then_some(0),
            Prefilter::Literal { start, len } => {
                let literal = &self.program.literals[start as usize..(start + len) as usize];
                loop {
                    at = text.find_unit(at, literal[0])?;
                    if text.has_literal(at, literal) {
                        return Some(at);
                    }
                    at += 1;
                }
            }
            Prefilter::Class(index) => {
                let class = &self.program.classes[index as usize];
                text.skip_while(&mut at, u32::MAX, |c| !class.contains(c));
                (at < text.len()).then_some(at)
            }
        }
    }

    /// Accounts for work done and polls the interrupt callback when due.
    #[inline(always)]
    fn spend(&mut self, steps: usize) -> Result<(), ExecError> {
        self.fuel -= steps.min(INTERRUPT_STEPS as usize) as i32;
        if self.fuel <= 0 { self.poll() } else { Ok(()) }
    }

    #[cold]
    fn poll(&mut self) -> Result<(), ExecError> {
        self.fuel = INTERRUPT_STEPS;
        if (self.interrupt)() {
            Err(ExecError::Interrupted)
        } else {
            Ok(())
        }
    }

    #[inline(always)]
    fn push(&mut self, entry: Entry) -> Result<(), ExecError> {
        if self.stack.len() == self.stack.capacity() {
            self.grow()?;
        }
        self.stack.push(entry);
        Ok(())
    }

    #[cold]
    fn grow(&mut self) -> Result<(), ExecError> {
        let len = self.stack.len();
        if len >= MAX_STACK {
            return Err(ExecError::OutOfMemory);
        }
        self.stack
            .try_reserve_exact(len.max(64))
            .map_err(|_| ExecError::OutOfMemory)
    }

    /// Changes a slot so that backtracking restores it.
    #[inline(always)]
    fn set_slot(&mut self, slot: u32, value: u32) -> Result<(), ExecError> {
        // Without a backtrack point nothing is ever restored. Otherwise skip
        // the record if one was made since the last backtrack point; looking
        // at a few entries catches most repetitions.
        if !self.stack.is_empty() {
            let mut recent = self
                .stack
                .iter()
                .rev()
                .take(4)
                .take_while(|e| e.kind() == UNDO);
            if !recent.any(|e| e.tag == slot) {
                let old = self.slots[slot as usize];
                self.push(Entry {
                    tag: slot,
                    a: old,
                    b: 0,
                })?;
            }
        }
        self.slots[slot as usize] = value;
        Ok(())
    }

    #[inline(always)]
    fn accepts(&self, single: Single, c: u32) -> bool {
        match single {
            Single::Char(x) => c == x,
            Single::Any => true,
            Single::Dot => !is_line_terminator(c),
            Single::Class(i) => self.program.classes[i as usize].contains(c),
        }
    }

    fn skip_single(&self, single: Single, pos: &mut usize, max: u32) -> u32 {
        let text = self.text;
        match single {
            Single::Char(x) => text.skip_while(pos, max, |c| c == x),
            Single::Any => text.skip_while(pos, max, |_| true),
            Single::Dot => text.skip_while(pos, max, |c| !is_line_terminator(c)),
            Single::Class(i) => {
                let class = &self.program.classes[i as usize];
                text.skip_while(pos, max, |c| class.contains(c))
            }
        }
    }

    /// Runs the first pass of a single-character loop.
    fn repeat(&mut self, r: Repeat, pc: usize, pos: &mut usize) -> Result<bool, ExecError> {
        let start = *pos;
        let mut count = 0;
        if r.min > 0 {
            count = self.skip_single(r.single, pos, r.min);
            if count < r.min {
                self.spend(*pos - start)?;
                return Ok(false);
            }
        }
        let min_pos = *pos;
        if r.greedy {
            if r.max > count {
                let more = if r.max == INFINITE {
                    INFINITE
                } else {
                    r.max - count
                };
                self.skip_single(r.single, pos, more);
            }
            if !r.possessive && *pos > min_pos {
                self.push(Entry::new(GREEDY, pc, *pos, min_pos as u32))?;
            }
        } else if r.max > count {
            let more = if r.max == INFINITE {
                INFINITE
            } else {
                r.max - count
            };
            self.push(Entry::new(LAZY, pc, *pos, more))?;
        }
        self.spend(*pos - start)?;
        Ok(true)
    }

    /// Restores the state of the last backtrack point: (instruction, position).
    fn backtrack(&mut self) -> Result<Option<(usize, usize)>, ExecError> {
        loop {
            let Some(top) = self.stack.pop() else {
                return Ok(None);
            };
            let index = top.index();
            let start = top.a as usize;
            match top.kind() {
                UNDO => self.slots[index] = top.a,
                SPLIT | NEGATIVE_LOOK => return Ok(Some((index, start))),
                LOOK => {}
                kind => {
                    let Inst::Repeat(repeat) = self.program.insts[index] else {
                        continue;
                    };
                    let r = self.program.repeats[repeat as usize];
                    let mut pos = start;
                    let more = if kind == GREEDY {
                        self.shrink(r, top, &mut pos)
                    } else {
                        self.extend(r, top, &mut pos)
                    };
                    self.spend(pos.abs_diff(start))?;
                    if let Some(more) = more {
                        // The entry was just popped, so there is room.
                        self.stack.extend(more);
                        return Ok(Some((index + 1, pos)));
                    }
                }
            }
        }
    }

    /// Gives back characters of a greedy loop until what follows could match.
    /// Returns the remaining backtrack point, if any, or `None` on failure.
    #[inline(always)]
    fn shrink(&self, r: Repeat, top: Entry, pos: &mut usize) -> Option<Option<Entry>> {
        let min = top.b as usize;
        while *pos > min {
            self.text.prev(pos);
            if r.follow
                .is_none_or(|unit| self.text.unit(*pos) == Some(unit.into()))
            {
                return Some((*pos > min).then_some(Entry {
                    a: *pos as u32,
                    ..top
                }));
            }
        }
        None
    }

    /// Takes more characters in a lazy loop until what follows could match.
    #[inline(always)]
    fn extend(&self, r: Repeat, top: Entry, pos: &mut usize) -> Option<Option<Entry>> {
        let mut left = top.b;
        while left > 0 {
            let c = self.text.next(pos)?;
            if !self.accepts(r.single, c) {
                return None;
            }
            if left != INFINITE {
                left -= 1;
            }
            if r.follow
                .is_none_or(|unit| self.text.unit(*pos) == Some(unit.into()))
            {
                let more = Entry {
                    a: *pos as u32,
                    b: left,
                    ..top
                };
                return Some((left > 0).then_some(more));
            }
        }
        None
    }

    /// Ends a positive lookaround: drops its backtrack points but keeps the undo
    /// records, and returns where to go on.
    fn accept_look(&mut self) -> Option<(usize, usize)> {
        let base = self.stack.iter().rposition(|e| e.kind() == LOOK)?;
        let look = self.stack[base];
        let mut kept = base;
        if base > 0 {
            for i in base + 1..self.stack.len() {
                if self.stack[i].kind() == UNDO {
                    self.stack[kept] = self.stack[i];
                    kept += 1;
                }
            }
        }
        self.stack.truncate(kept);
        Some((look.index(), look.a as usize))
    }

    /// Undoes everything done inside a negative lookaround whose body matched.
    fn reject_negative_look(&mut self) {
        while let Some(top) = self.stack.pop() {
            match top.kind() {
                UNDO => self.slots[top.index()] = top.a,
                NEGATIVE_LOOK => break,
                _ => {}
            }
        }
    }

    fn back_ref(&self, groups: &[u32], fold: bool, back: bool, pos: &mut usize) -> Option<usize> {
        let text = self.text;
        let bounds = groups.iter().find_map(|&g| {
            let (s, e) = (self.slots[2 * g as usize], self.slots[2 * g as usize + 1]);
            (s != UNSET && e != UNSET).then_some((s as usize, e as usize))
        });
        // An unset group matches the empty string.
        let Some((start, end)) = bounds else {
            return Some(0);
        };
        let unicode = self.program.unicode;
        let same = |a: Option<u32>, b: Option<u32>| match (a, b) {
            (Some(a), Some(b)) => {
                a == b || fold && canonicalize(a, unicode) == canonicalize(b, unicode)
            }
            _ => false,
        };
        if back {
            let mut p = end;
            while p > start {
                if !same(text.prev(&mut p), text.prev(pos)) {
                    return None;
                }
            }
        } else {
            let mut p = start;
            while p < end {
                if !same(text.next(&mut p), text.next(pos)) {
                    return None;
                }
            }
        }
        Some(end - start)
    }

    /// Tries to match at one position and returns the end of the match. Leaves
    /// the backtrack stack empty unless there was a match.
    fn run(&mut self, start: usize) -> Result<Option<usize>, ExecError> {
        let (program, text) = (self.program, self.text);
        let insts = &program.insts[..];
        let mut pc = 0;
        let mut pos = start;
        loop {
            // Each arm either continues with the next instruction or falls out
            // of the match, which means failure.
            match insts[pc] {
                Inst::Single(single) => {
                    let mut next = pos;
                    if let Some(c) = text.next(&mut next)
                        && self.accepts(single, c)
                    {
                        pos = next;
                        pc += 1;
                        continue;
                    }
                }
                Inst::Literal { start, len } => {
                    let literal = &program.literals[start as usize..(start + len) as usize];
                    if text.has_literal(pos, literal) {
                        pos += literal.len();
                        pc += 1;
                        continue;
                    }
                }
                Inst::Repeat(index) => {
                    if self.repeat(program.repeats[index as usize], pc, &mut pos)? {
                        pc += 1;
                        continue;
                    }
                }
                Inst::Prev => {
                    if text.prev(&mut pos).is_some() {
                        pc += 1;
                        continue;
                    }
                }
                Inst::LineStart { multiline } => {
                    let before = |mut p| text.prev(&mut p).is_some_and(is_line_terminator);
                    if pos == 0 || multiline && before(pos) {
                        pc += 1;
                        continue;
                    }
                }
                Inst::LineEnd { multiline } => {
                    if pos == text.len()
                        || multiline && text.unit(pos).is_some_and(is_line_terminator)
                    {
                        pc += 1;
                        continue;
                    }
                }
                Inst::LastLineEnd => {
                    let left = text.len() - pos;
                    let terminator = text.unit(pos).is_some_and(is_line_terminator);
                    let crlf = || (text.unit(pos), text.unit(pos + 1)) == (Some(0x0d), Some(0x0a));
                    if left == 0 || left == 1 && terminator || left == 2 && crlf() {
                        pc += 1;
                        continue;
                    }
                }
                Inst::WordBoundary { negate, fold } => {
                    let before = is_word_char(text.prev(&mut { pos }), fold);
                    let after = is_word_char(text.next(&mut { pos }), fold);
                    if (before != after) != negate {
                        pc += 1;
                        continue;
                    }
                }
                Inst::Save(slot) => {
                    self.set_slot(slot, pos as u32)?;
                    pc += 1;
                    continue;
                }
                Inst::Clear { from, to } => {
                    for slot in from..to {
                        if self.slots[slot as usize] != UNSET {
                            self.set_slot(slot, UNSET)?;
                        }
                    }
                    pc += 1;
                    continue;
                }
                Inst::SplitNext(target) => {
                    self.push(Entry::new(SPLIT, target as usize, pos, 0))?;
                    pc += 1;
                    continue;
                }
                Inst::SplitJump(target) => {
                    self.push(Entry::new(SPLIT, pc + 1, pos, 0))?;
                    self.spend(1)?;
                    pc = target as usize;
                    continue;
                }
                Inst::Jump(target) => {
                    pc = target as usize;
                    continue;
                }
                Inst::ZeroCounter(slot) => {
                    self.set_slot(slot, 0)?;
                    pc += 1;
                    continue;
                }
                Inst::CheckAdvance(slot) => {
                    if self.slots[slot as usize] != pos as u32 {
                        pc += 1;
                        continue;
                    }
                }
                Inst::Loop(index) => {
                    let l = program.loops[index as usize];
                    let count = self.slots[l.slot as usize].saturating_add(1);
                    self.set_slot(l.slot, count)?;
                    self.spend(1)?;
                    if count < l.min {
                        pc = l.body as usize;
                        continue;
                    }
                    // An optional iteration must consume something.
                    let empty = l.check_advance && self.slots[l.slot as usize + 1] == pos as u32;
                    if !(empty && count > l.min) {
                        let (body, next) = (l.body as usize, pc + 1);
                        if count >= l.max {
                            pc = next;
                        } else if l.greedy {
                            self.push(Entry::new(SPLIT, next, pos, 0))?;
                            pc = body;
                        } else {
                            self.push(Entry::new(SPLIT, body, pos, 0))?;
                            pc = next;
                        }
                        continue;
                    }
                }
                Inst::Look { negate, end } => {
                    let kind = if negate { NEGATIVE_LOOK } else { LOOK };
                    self.push(Entry::new(kind, end as usize, pos, 0))?;
                    pc += 1;
                    continue;
                }
                Inst::LookMatch => {
                    if let Some(next) = self.accept_look() {
                        (pc, pos) = next;
                        continue;
                    }
                }
                Inst::NegativeLookMatch => self.reject_negative_look(),
                Inst::BackRef {
                    start,
                    len,
                    fold,
                    back,
                } => {
                    let groups = &program.group_lists[start as usize..(start + len) as usize];
                    let steps = self.back_ref(groups, fold, back, &mut pos);
                    self.spend(steps.unwrap_or(0))?;
                    if steps.is_some() {
                        pc += 1;
                        continue;
                    }
                }
                Inst::Switch { index, fold } => {
                    let targets = &program.switches[index as usize];
                    if let Some(c) = text.next(&mut pos) {
                        let c = if fold {
                            canonicalize(c, program.unicode)
                        } else {
                            c
                        };
                        if let Ok(i) = targets.binary_search_by_key(&c, |&(c, _)| c) {
                            pc = targets[i].1 as usize;
                            continue;
                        }
                    }
                }
                Inst::Fail => {}
                Inst::Match => return Ok(Some(pos)),
            }
            self.spend(1)?;
            match self.backtrack()? {
                Some(state) => (pc, pos) = state,
                None => return Ok(None),
            }
        }
    }
}
