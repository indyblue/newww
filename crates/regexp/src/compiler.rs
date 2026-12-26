//! AST to backtracking bytecode. The instruction set is derived from QuickJS
//! libregexp-opcode.h, with fused single-character loops and literals.
//! Copyright (c) 2017-2018 Fabrice Bellard. MIT license, see LICENSE-QUICKJS.

use crate::charset::{CharSet, LIMIT};
use crate::parser::{Ast, Flags, INFINITE, Node, NodeId, dot_set};
use crate::unicode;

/// Matches one character, moving forward.
#[derive(Clone, Copy, Debug)]
pub enum Single {
    Char(u32),
    Any,
    Dot,
    /// Index into `Program::classes`.
    Class(u32),
}

/// Jump targets hold label numbers until `resolve_labels` turns them into
/// instruction indices.
#[derive(Clone, Copy, Debug)]
pub enum Inst {
    Single(Single),
    /// Range of `Program::literals`, in code units.
    Literal {
        start: u32,
        len: u32,
    },
    /// Index into `Program::repeats`.
    Repeat(u32),
    /// Steps back one character. Backward matching of X is `Prev X Prev`.
    Prev,
    LineStart {
        multiline: bool,
    },
    LineEnd {
        multiline: bool,
    },
    LastLineEnd,
    WordBoundary {
        negate: bool,
        fold: bool,
    },
    /// Stores the position in a slot.
    Save(u32),
    /// Clears the slots `from..to`.
    Clear {
        from: u32,
        to: u32,
    },
    /// Continues with the next instruction, then tries the target.
    SplitNext(u32),
    /// Continues with the target, then tries the next instruction.
    SplitJump(u32),
    Jump(u32),
    /// Sets a loop counter to zero.
    ZeroCounter(u32),
    /// Fails if the position still equals the slot.
    CheckAdvance(u32),
    /// Index into `Program::loops`.
    Loop(u32),
    /// The target is where to go on after the assertion holds.
    Look {
        negate: bool,
        end: u32,
    },
    LookMatch,
    NegativeLookMatch,
    /// Range of `Program::group_lists`.
    BackRef {
        start: u32,
        len: u32,
        fold: bool,
        back: bool,
    },
    /// Consumes a character and jumps by `Program::switches[index]`.
    Switch {
        index: u32,
        fold: bool,
    },
    Fail,
    Match,
}

/// A greedy or lazy loop over a single character.
#[derive(Clone, Copy, Debug)]
pub struct Repeat {
    pub single: Single,
    pub min: u32,
    pub max: u32,
    pub greedy: bool,
    /// Giving back characters can never help, so no backtrack point is needed.
    pub possessive: bool,
    /// Code unit that must follow the loop, if known.
    pub follow: Option<u16>,
}

#[derive(Clone, Copy, Debug)]
pub struct Loop {
    /// Iteration counter; the next slot holds the iteration's start position.
    pub slot: u32,
    pub min: u32,
    pub max: u32,
    pub greedy: bool,
    /// The body may match the empty string.
    pub check_advance: bool,
    pub body: u32,
}

/// A character class with a bitmap for the first 256 code points.
#[derive(Debug)]
pub struct Class {
    low: [u32; 8],
    /// Boundaries of the intervals from 256 up.
    high: Box<[u32]>,
}

impl Class {
    fn new(set: &CharSet) -> Class {
        let mut low = [0; 8];
        for c in set.intersect(&CharSet::from_points(&[0, 256])).chars() {
            low[c as usize / 32] |= 1 << (c % 32);
        }
        let high = set.intersect(&CharSet::from_points(&[256, LIMIT]));
        Class {
            low,
            high: high.points().into(),
        }
    }

    #[inline(always)]
    pub fn contains(&self, c: u32) -> bool {
        if c < 256 {
            self.low[c as usize / 32] >> (c % 32) & 1 != 0
        } else {
            self.high.partition_point(|&p| p <= c) & 1 != 0
        }
    }
}

/// How to find positions worth trying.
#[derive(Debug)]
pub enum Prefilter {
    None,
    /// Only the start of the input can match.
    InputStart,
    /// Every match starts with this range of `Program::literals`.
    Literal {
        start: u32,
        len: u32,
    },
    /// Every match starts with a member of this class.
    Class(u32),
}

#[derive(Debug)]
pub struct Program {
    pub insts: Vec<Inst>,
    pub literals: Vec<u16>,
    pub classes: Vec<Class>,
    pub repeats: Vec<Repeat>,
    pub loops: Vec<Loop>,
    pub group_lists: Vec<u32>,
    /// Sorted by character.
    pub switches: Vec<Vec<(u32, u32)>>,
    pub prefilter: Prefilter,
    pub capture_count: u32,
    /// Captures take the first `2 * capture_count` slots, loops the rest.
    pub slot_count: u32,
    pub unicode: bool,
    pub sticky: bool,
}

enum Task {
    Node(NodeId, bool),
    Emit(Inst),
    Label(u32),
    Trie(TrieRange),
}

/// Strings `from..to` of a sorted list, equal in their first `depth` characters.
#[derive(Clone, Copy)]
struct TrieRange {
    list: u32,
    from: u32,
    to: u32,
    depth: u32,
    end: u32,
    back: bool,
    fold: bool,
}

struct Compiler {
    ast: Ast,
    program: Program,
    /// Instruction index of each label.
    labels: Vec<u32>,
    string_lists: Vec<Vec<Vec<u32>>>,
    /// Pending work, last item first.
    work: Vec<Task>,
}

pub fn compile(ast: Ast, root: NodeId, flags: &Flags) -> Program {
    let program = Program {
        insts: Vec::new(),
        literals: Vec::new(),
        classes: Vec::new(),
        repeats: Vec::new(),
        loops: Vec::new(),
        group_lists: ast.kids.clone(),
        switches: Vec::new(),
        prefilter: Prefilter::None,
        capture_count: ast.capture_count,
        slot_count: ast.capture_count * 2,
        unicode: flags.unicode,
        sticky: flags.sticky,
    };
    let mut c = Compiler {
        ast,
        program,
        labels: Vec::new(),
        string_lists: Vec::new(),
        work: Vec::new(),
    };
    c.work
        .extend([Task::Emit(Inst::Match), Task::Node(root, false)]);
    while let Some(task) = c.work.pop() {
        match task {
            Task::Node(id, back) => c.node(id, back),
            Task::Emit(inst) => c.program.insts.push(inst),
            Task::Label(label) => c.labels[label as usize] = c.program.insts.len() as u32,
            Task::Trie(range) => c.trie(range),
        }
    }
    c.resolve_labels();
    c.optimize_repeats();
    c.program.prefilter = c.prefilter(root);
    c.program.classes = c.ast.sets.iter().map(Class::new).collect();
    c.program
}

impl Compiler {
    fn label(&mut self) -> u32 {
        self.labels.push(0);
        (self.labels.len() - 1) as u32
    }

    /// Schedules tasks to run in the given order, before all other work.
    fn schedule(&mut self, tasks: impl IntoIterator<Item = Task, IntoIter: DoubleEndedIterator>) {
        self.work.extend(tasks.into_iter().rev());
    }

    fn literal_units(&self, c: u32) -> bool {
        // A lone surrogate must not match half of a pair, so it needs decoding.
        !(self.program.unicode && (0xd800..0xe000).contains(&c))
    }

    fn char_inst(&mut self, c: u32) -> Inst {
        if c < 0x10000 {
            return Inst::Single(Single::Char(c));
        }
        let start = self.program.literals.len() as u32;
        unicode::push_utf16(&mut self.program.literals, c);
        Inst::Literal { start, len: 2 }
    }

    fn set_inst(&mut self, set: CharSet) -> Inst {
        if set.is_empty() {
            return Inst::Fail;
        }
        if let Some(c) = set.as_single() {
            return self.char_inst(c);
        }
        self.ast.sets.push(set);
        Inst::Single(Single::Class((self.ast.sets.len() - 1) as u32))
    }

    fn schedule_single(&mut self, inst: Inst, back: bool) {
        if back {
            self.schedule([Inst::Prev, inst, Inst::Prev].map(Task::Emit));
        } else {
            self.schedule([Task::Emit(inst)]);
        }
    }

    fn single(&self, node: Node) -> Option<Single> {
        Some(match node {
            Node::Char(c) => Single::Char(c),
            Node::Any => Single::Any,
            Node::Dot => Single::Dot,
            Node::Set(i) => Single::Class(i),
            _ => return None,
        })
    }

    fn node(&mut self, id: NodeId, back: bool) {
        let node = self.ast.nodes[id as usize].0;
        let assertion = match node {
            Node::Empty => return,
            Node::Char(c) => {
                let inst = self.char_inst(c);
                return self.schedule_single(inst, back);
            }
            Node::Any => return self.schedule_single(Inst::Single(Single::Any), back),
            Node::Dot => return self.schedule_single(Inst::Single(Single::Dot), back),
            Node::Set(i) => {
                let empty = self.ast.sets[i as usize].is_empty();
                let inst = if empty {
                    Inst::Fail
                } else {
                    Inst::Single(Single::Class(i))
                };
                return self.schedule_single(inst, back);
            }
            Node::Strings { index, fold } => return self.strings(index, fold, back),
            Node::Capture { child, index } => {
                let (first, last) = (2 * index + back as u32, 2 * index + !back as u32);
                return self.schedule([
                    Task::Emit(Inst::Save(first)),
                    Task::Node(child, back),
                    Task::Emit(Inst::Save(last)),
                ]);
            }
            Node::Look {
                child,
                negate,
                behind,
            } => {
                let end = self.label();
                let done = if negate {
                    Inst::NegativeLookMatch
                } else {
                    Inst::LookMatch
                };
                return self.schedule([
                    Task::Emit(Inst::Look { negate, end }),
                    Task::Node(child, behind),
                    Task::Emit(done),
                    Task::Label(end),
                ]);
            }
            Node::Concat { start, len } => return self.concat(start, len, back),
            Node::Alt { start, len } => {
                let end = self.label();
                let mut tasks = Vec::with_capacity(len as usize * 4);
                for i in start..start + len {
                    let child = Task::Node(self.ast.kids[i as usize], back);
                    if i + 1 == start + len {
                        tasks.push(child);
                    } else {
                        let next = self.label();
                        tasks.extend([
                            Task::Emit(Inst::SplitNext(next)),
                            child,
                            Task::Emit(Inst::Jump(end)),
                            Task::Label(next),
                        ]);
                    }
                }
                tasks.push(Task::Label(end));
                return self.schedule(tasks);
            }
            Node::Repeat {
                child,
                min,
                max,
                greedy,
                captures,
            } => {
                return self.repeat(child, (min, max, greedy), captures, back);
            }
            Node::LineStart { multiline } => Inst::LineStart { multiline },
            Node::LineEnd { multiline } => Inst::LineEnd { multiline },
            Node::LastLineEnd => Inst::LastLineEnd,
            Node::WordBoundary { negate, fold } => Inst::WordBoundary { negate, fold },
            Node::BackRef { start, len, fold } => Inst::BackRef {
                start,
                len,
                fold,
                back,
            },
        };
        self.program.insts.push(assertion);
    }

    fn concat(&mut self, start: u32, len: u32, back: bool) {
        let kids: Vec<NodeId> = self.ast.kids[start as usize..(start + len) as usize].to_vec();
        if back {
            return self.schedule(kids.into_iter().rev().map(|k| Task::Node(k, true)));
        }
        let mut tasks = Vec::with_capacity(kids.len());
        let char_at = |c: &Compiler, i: usize| match c.ast.nodes[*kids.get(i)? as usize].0 {
            Node::Char(ch) if c.literal_units(ch) => Some(ch),
            _ => None,
        };
        let mut i = 0;
        while i < kids.len() {
            // Two or more literal characters in a row become one instruction.
            if char_at(self, i).is_none() || char_at(self, i + 1).is_none() {
                tasks.push(Task::Node(kids[i], false));
                i += 1;
                continue;
            }
            let start = self.program.literals.len() as u32;
            while let Some(c) = char_at(self, i) {
                unicode::push_utf16(&mut self.program.literals, c);
                i += 1;
            }
            let len = self.program.literals.len() as u32 - start;
            tasks.push(Task::Emit(Inst::Literal { start, len }));
        }
        self.schedule(tasks);
    }

    fn repeat(
        &mut self,
        child: NodeId,
        (min, max, greedy): (u32, u32, bool),
        (first_capture, end_capture): (u32, u32),
        back: bool,
    ) {
        let (node, info) = self.ast.nodes[child as usize];
        // Repeating an assertion changes nothing, and optional iterations may
        // not be empty.
        let (min, max) = if info.zero_width {
            (min.min(1), min.min(1))
        } else {
            (min, max)
        };
        match (min, max) {
            (_, 0) => return,
            (1, 1) => return self.schedule([Task::Node(child, back)]),
            _ => {}
        }
        if !back && let Some(single) = self.single(node) {
            self.program.repeats.push(Repeat {
                single,
                min,
                max,
                greedy,
                possessive: min == max,
                follow: None,
            });
            let index = (self.program.repeats.len() - 1) as u32;
            return self.program.insts.push(Inst::Repeat(index));
        }

        let split = |target| {
            if greedy {
                Inst::SplitNext(target)
            } else {
                Inst::SplitJump(target)
            }
        };
        let split_back = |target| {
            if greedy {
                Inst::SplitJump(target)
            } else {
                Inst::SplitNext(target)
            }
        };
        let end = self.label();
        let body = self.label();
        let mut tasks = Vec::new();
        if min == 0 {
            tasks.push(Task::Emit(split(end)));
        }
        let slot = self.program.slot_count;
        self.program.slot_count += 2;
        let counted = !(min <= 1 && (max == INFINITE && !(info.nullable && min == 1) || max == 1));
        if counted {
            tasks.push(Task::Emit(Inst::ZeroCounter(slot)));
        }
        tasks.push(Task::Label(body));
        if info.nullable {
            tasks.push(Task::Emit(Inst::Save(slot + 1)));
        }
        // Captures are reset on each iteration unless that cannot be observed.
        if max > 1 && info.has_captures && (!info.sets_captures || info.has_back_ref) {
            let (from, to) = (first_capture * 2, end_capture * 2);
            tasks.push(Task::Emit(Inst::Clear { from, to }));
        }
        tasks.push(Task::Node(child, back));
        if counted {
            let check_advance = info.nullable;
            self.program.loops.push(Loop {
                slot,
                min,
                max,
                greedy,
                check_advance,
                body,
            });
            tasks.push(Task::Emit(Inst::Loop(
                (self.program.loops.len() - 1) as u32,
            )));
        } else {
            if info.nullable {
                tasks.push(Task::Emit(Inst::CheckAdvance(slot + 1)));
            }
            if max == INFINITE {
                tasks.push(Task::Emit(split_back(body)));
            }
        }
        tasks.push(Task::Label(end));
        self.schedule(tasks);
    }

    /// A class with strings: the strings, longest first, then the single
    /// characters, then the empty string.
    fn strings(&mut self, index: u32, fold: bool, back: bool) {
        let set = std::mem::take(&mut self.ast.string_sets[index as usize]);
        let has_empty = set.strings.contains(&[][..]);
        let mut strings: Vec<Vec<u32>> =
            set.strings.into_iter().filter(|s| !s.is_empty()).collect();
        if back {
            strings.iter_mut().for_each(|s| s.reverse());
            strings.sort_unstable();
        }
        let end = self.label();
        let mut tasks = Vec::new();
        let split = |c: &mut Compiler, tasks: &mut Vec<Task>| {
            let next = c.label();
            tasks.push(Task::Emit(Inst::SplitNext(next)));
            next
        };
        if !strings.is_empty() {
            let last = set.chars.is_empty() && !has_empty;
            let next = if last {
                None
            } else {
                Some(split(self, &mut tasks))
            };
            let list = self.string_lists.len() as u32;
            let to = strings.len() as u32;
            self.string_lists.push(strings);
            tasks.push(Task::Trie(TrieRange {
                list,
                from: 0,
                to,
                depth: 0,
                end,
                back,
                fold,
            }));
            tasks.extend(next.map(Task::Label));
        }
        if !set.chars.is_empty() {
            let next = if has_empty {
                Some(split(self, &mut tasks))
            } else {
                None
            };
            let inst = self.set_inst(set.chars);
            if back {
                tasks.extend([Inst::Prev, inst, Inst::Prev].map(Task::Emit));
            } else {
                tasks.push(Task::Emit(inst));
            }
            if let Some(next) = next {
                tasks.extend([Task::Emit(Inst::Jump(end)), Task::Label(next)]);
            }
        }
        tasks.push(Task::Label(end));
        self.schedule(tasks);
    }

    /// Emits a trie so that at most one path is followed, trying the longest
    /// string on it first.
    fn trie(&mut self, r: TrieRange) {
        let list = std::mem::take(&mut self.string_lists[r.list as usize]);
        let depth = r.depth as usize;
        let mut from = r.from;
        let mut tasks = Vec::new();
        let mut accept = None;
        if list[from as usize].len() == depth {
            from += 1;
            if from == r.to {
                self.string_lists[r.list as usize] = list;
                return self.program.insts.push(Inst::Jump(r.end));
            }
            let label = self.label();
            accept = Some(label);
            tasks.push(Task::Emit(Inst::SplitNext(label)));
        }
        let strings = &list[from as usize..r.to as usize];
        let mut children = Vec::new();
        for group in strings.chunk_by(|a, b| a[depth] == b[depth]) {
            let to = from + group.len() as u32;
            children.push((
                group[0][depth],
                TrieRange {
                    from,
                    to,
                    depth: r.depth + 1,
                    ..r
                },
            ));
            from = to;
        }
        let prev = || r.back.then_some(Task::Emit(Inst::Prev));
        tasks.extend(prev());
        if let [(c, child)] = children[..] {
            let inst = if r.fold {
                self.set_inst(unicode::case_variants(c, self.program.unicode))
            } else {
                self.char_inst(c)
            };
            tasks.push(Task::Emit(inst));
            tasks.extend(prev());
            tasks.push(Task::Trie(child));
        } else {
            let index = self.program.switches.len() as u32;
            tasks.push(Task::Emit(Inst::Switch {
                index,
                fold: r.fold,
            }));
            let mut targets = Vec::with_capacity(children.len());
            for (c, child) in children {
                let label = self.label();
                targets.push((c, label));
                tasks.push(Task::Label(label));
                tasks.extend(prev());
                tasks.push(Task::Trie(child));
            }
            self.program.switches.push(targets);
        }
        if let Some(label) = accept {
            tasks.extend([Task::Label(label), Task::Emit(Inst::Jump(r.end))]);
        }
        self.string_lists[r.list as usize] = list;
        self.schedule(tasks);
    }

    // ---- After emission ----

    fn resolve_labels(&mut self) {
        let labels = &self.labels;
        let resolve = |target: &mut u32| *target = labels[*target as usize];
        for inst in &mut self.program.insts {
            match inst {
                Inst::SplitNext(t) | Inst::SplitJump(t) | Inst::Jump(t) => resolve(t),
                Inst::Look { end, .. } => resolve(end),
                _ => {}
            }
        }
        self.program
            .loops
            .iter_mut()
            .for_each(|l| resolve(&mut l.body));
        self.program
            .switches
            .iter_mut()
            .flatten()
            .for_each(|(_, t)| resolve(t));
    }

    fn single_set(&self, single: Single) -> CharSet {
        match single {
            Single::Char(c) => CharSet::single(c),
            Single::Any => CharSet::from_points(&[0, LIMIT]),
            Single::Dot => dot_set(),
            Single::Class(i) => self.ast.sets[i as usize].clone(),
        }
    }

    /// The first instruction from `pc` on that can fail or consume input.
    fn next_test(&self, mut pc: usize) -> Option<Inst> {
        for _ in 0..8 {
            match self.program.insts[pc] {
                Inst::Save(_) | Inst::ZeroCounter(_) => pc += 1,
                Inst::Jump(target) => pc = target as usize,
                inst => return Some(inst),
            }
        }
        None
    }

    /// Uses what follows each single-character loop to avoid backtracking.
    fn optimize_repeats(&mut self) {
        for pc in 0..self.program.insts.len() {
            let Inst::Repeat(index) = self.program.insts[pc] else {
                continue;
            };
            let Some(next) = self.next_test(pc + 1) else {
                continue;
            };
            let mut repeat = self.program.repeats[index as usize];
            let literals = &self.program.literals;
            let (disjoint, follow) = match next {
                // The first attempt succeeds, or needs the end of the input.
                Inst::Match
                | Inst::LookMatch
                | Inst::NegativeLookMatch
                | Inst::LineEnd { multiline: false } => (repeat.greedy, None),
                Inst::Single(Single::Char(c)) => (
                    !self.single_set(repeat.single).contains(c),
                    u16::try_from(c).ok(),
                ),
                Inst::Literal { start, .. } => {
                    let mut pos = start as usize;
                    let unit = literals[pos];
                    let c = if self.program.unicode {
                        unicode::next_code_point(literals, &mut pos)
                    } else {
                        Some(unit.into())
                    };
                    let set = self.single_set(repeat.single);
                    (c.is_some_and(|c| !set.contains(c)), Some(unit))
                }
                Inst::Single(single) => (
                    self.single_set(repeat.single)
                        .is_disjoint(&self.single_set(single)),
                    None,
                ),
                Inst::Repeat(next) if self.program.repeats[next as usize].min > 0 => {
                    let next = self.single_set(self.program.repeats[next as usize].single);
                    (self.single_set(repeat.single).is_disjoint(&next), None)
                }
                _ => (false, None),
            };
            repeat.follow = follow;
            if disjoint {
                // The next character ends the loop, greedy or not.
                repeat.greedy = true;
                repeat.possessive = true;
            }
            self.program.repeats[index as usize] = repeat;
        }
    }

    fn prefilter(&mut self, root: NodeId) -> Prefilter {
        match self.next_test(0) {
            Some(Inst::LineStart { multiline: false }) => return Prefilter::InputStart,
            Some(Inst::Literal { start, len }) => return Prefilter::Literal { start, len },
            Some(Inst::Single(Single::Char(c))) if self.literal_units(c) => {
                let start = self.program.literals.len() as u32;
                self.program.literals.push(c as u16);
                return Prefilter::Literal { start, len: 1 };
            }
            _ => {}
        }
        let mut first = CharSet::new();
        let mut budget = 200;
        match self.first_chars(root, &mut first, &mut budget, 0) {
            Some(false) if first.points() != [0, LIMIT] => {
                self.ast.sets.push(first);
                Prefilter::Class((self.ast.sets.len() - 1) as u32)
            }
            _ => Prefilter::None,
        }
    }

    /// Adds all characters a match of the node can start with, and tells whether
    /// it can be empty. Gives up (`None`) on back references and big patterns,
    /// which also bounds the recursion.
    fn first_chars(
        &self,
        id: NodeId,
        out: &mut CharSet,
        budget: &mut u32,
        depth: u32,
    ) -> Option<bool> {
        *budget = budget.checked_sub(1)?;
        if depth > 30 {
            return None;
        }
        let (node, info) = self.ast.nodes[id as usize];
        let kids = |start: u32, len: u32| &self.ast.kids[start as usize..(start + len) as usize];
        match node {
            Node::BackRef { .. } | Node::Strings { .. } => return None,
            Node::Capture { child, .. } => return self.first_chars(child, out, budget, depth + 1),
            Node::Concat { start, len } => {
                for &kid in kids(start, len) {
                    if !self.first_chars(kid, out, budget, depth + 1)? {
                        return Some(false);
                    }
                }
            }
            Node::Alt { start, len } => {
                let mut empty = false;
                for &kid in kids(start, len) {
                    empty |= self.first_chars(kid, out, budget, depth + 1)?;
                }
                return Some(empty);
            }
            Node::Repeat {
                child, min, max, ..
            } => {
                if max == 0 {
                    return Some(true);
                }
                return Some(self.first_chars(child, out, budget, depth + 1)? || min == 0);
            }
            _ => {
                if let Some(single) = self.single(node) {
                    *out = out.union(&self.single_set(single));
                }
            }
        }
        Some(info.nullable)
    }
}
