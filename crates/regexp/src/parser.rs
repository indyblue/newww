//! Pattern parser: ECMA-262 `Pattern` with Annex B extensions, into a flat AST.
//!
//! The grammar decisions follow QuickJS libregexp.c, but groups and nested
//! classes use explicit stacks, so nesting depth is limited only by memory.
//! Copyright (c) 2017-2018 Fabrice Bellard. MIT license, see LICENSE-QUICKJS.

use crate::SyntaxError;
use crate::charset::{CharSet, LIMIT};
use crate::unicode::{self, StringSet, canonicalize};
use std::collections::HashMap;
use std::rc::Rc;

pub type NodeId = u32;

/// `max` value of an unbounded quantifier.
pub const INFINITE: u32 = u32::MAX;

const MAX_CAPTURES: u32 = 1 << 16;

#[derive(Clone, Copy, Debug)]
pub enum Node {
    Empty,
    /// One exact character (code point with `u`/`v`, code unit otherwise).
    Char(u32),
    /// Any character.
    Any,
    /// Any character except line terminators.
    Dot,
    /// Index into `Ast::sets`.
    Set(u32),
    /// Index into `Ast::string_sets`; `fold` if to be matched ignoring case.
    Strings {
        index: u32,
        fold: bool,
    },
    LineStart {
        multiline: bool,
    },
    LineEnd {
        multiline: bool,
    },
    /// `\Z`: end of input or before a final line terminator sequence.
    LastLineEnd,
    WordBoundary {
        negate: bool,
        fold: bool,
    },
    /// Range of `Ast::kids` holding group numbers.
    BackRef {
        start: u32,
        len: u32,
        fold: bool,
    },
    Capture {
        child: NodeId,
        index: u32,
    },
    Look {
        child: NodeId,
        negate: bool,
        behind: bool,
    },
    /// Range of `Ast::kids`.
    Concat {
        start: u32,
        len: u32,
    },
    Alt {
        start: u32,
        len: u32,
    },
    Repeat {
        child: NodeId,
        min: u32,
        max: u32,
        greedy: bool,
        captures: (u32, u32),
    },
}

/// Facts about a node, computed bottom-up.
#[derive(Clone, Copy, Debug)]
pub struct Info {
    /// May match without consuming anything.
    pub nullable: bool,
    /// Never consumes anything.
    pub zero_width: bool,
    pub has_captures: bool,
    /// Every contained capture is set whenever the node matches.
    pub sets_captures: bool,
    pub has_back_ref: bool,
}

impl Info {
    const CONSUMING: Info = Info {
        nullable: false,
        zero_width: false,
        has_captures: false,
        sets_captures: true,
        has_back_ref: false,
    };
    const ASSERTION: Info = Info {
        nullable: true,
        zero_width: true,
        ..Info::CONSUMING
    };

    fn sequence(self, o: Info) -> Info {
        Info {
            nullable: self.nullable && o.nullable,
            zero_width: self.zero_width && o.zero_width,
            has_captures: self.has_captures || o.has_captures,
            sets_captures: self.sets_captures && o.sets_captures,
            has_back_ref: self.has_back_ref || o.has_back_ref,
        }
    }
}

#[derive(Default)]
pub struct Ast {
    pub nodes: Vec<(Node, Info)>,
    pub kids: Vec<u32>,
    pub sets: Vec<CharSet>,
    pub string_sets: Vec<StringSet>,
    /// Including group 0.
    pub capture_count: u32,
    pub group_names: Vec<(Rc<str>, u32)>,
}

pub struct Flags {
    pub ignore_case: bool,
    pub multiline: bool,
    pub dot_all: bool,
    /// `u` or `v`
    pub unicode: bool,
    /// `v`
    pub sets: bool,
    pub sticky: bool,
}

pub fn dot_set() -> CharSet {
    CharSet::from_points(&[0, 0xa, 0xb, 0xd, 0xe, 0x2028, 0x202a, LIMIT])
}

const SPACES: [u32; 20] = [
    0x09, 0x0e, 0x20, 0x21, 0xa0, 0xa1, 0x1680, 0x1681, 0x2000, 0x200b, 0x2028, 0x202a, 0x202f,
    0x2030, 0x205f, 0x2060, 0x3000, 0x3001, 0xfeff, 0xff00,
];

type Result<T> = std::result::Result<T, SyntaxError>;

fn err<T>(message: &str) -> Result<T> {
    Err(SyntaxError {
        message: message.into(),
    })
}

#[derive(Clone, Copy)]
struct Modifiers {
    ignore_case: bool,
    multiline: bool,
    dot_all: bool,
}

enum GroupKind {
    Root,
    Plain,
    Capture(u32),
    Look { negate: bool, behind: bool },
}

/// An open group. Its finished alternatives and pending terms live in the
/// parser's shared stacks, from the given bases up.
struct Frame {
    kind: GroupKind,
    saved: Modifiers,
    alts_base: usize,
    terms_base: usize,
    first_capture: u32,
    /// Start of the current alternative's names in `Parser::live_names`.
    names_base: usize,
    /// Names from the already finished alternatives.
    other_names: Vec<Rc<str>>,
}

enum ClassAtom {
    Char(u32),
    /// The flag tells whether the set statically may contain strings.
    Set(StringSet, bool),
}

struct Parser<'a> {
    src: &'a [u16],
    pos: usize,
    unicode: bool,
    sets: bool,
    mods: Modifiers,
    ast: Ast,
    /// From a scan ahead of the actual parsing.
    total_captures: u32,
    named_groups: HashMap<Rc<str>, Vec<u32>>,
    /// Finished alternatives and terms of all open groups.
    alts: Vec<NodeId>,
    terms: Vec<NodeId>,
    /// Names that could take part in a match together with the current position.
    live_names: Vec<Rc<str>>,
    live_counts: HashMap<Rc<str>, u32>,
}

pub fn parse(src: &[u16], flags: &Flags) -> Result<(Ast, NodeId)> {
    let mut p = Parser {
        src,
        pos: 0,
        unicode: flags.unicode,
        sets: flags.sets,
        mods: Modifiers {
            ignore_case: flags.ignore_case,
            multiline: flags.multiline,
            dot_all: flags.dot_all,
        },
        ast: Ast {
            capture_count: 1,
            ..Ast::default()
        },
        total_captures: 1,
        named_groups: HashMap::new(),
        alts: Vec::new(),
        terms: Vec::new(),
        live_names: Vec::new(),
        live_counts: HashMap::new(),
    };
    p.scan_groups();
    let root = p.pattern()?;
    Ok((p.ast, root))
}

impl Parser<'_> {
    // ---- Input ----

    /// The unit at an offset if it is ASCII, otherwise 0xff.
    fn ascii(&self, offset: usize) -> u8 {
        match self.src.get(self.pos + offset) {
            Some(&c) if c < 0x80 => c as u8,
            _ => 0xff,
        }
    }

    fn at_end(&self) -> bool {
        self.pos >= self.src.len()
    }

    fn eat(&mut self, s: &[u8]) -> bool {
        let found = s.iter().enumerate().all(|(i, &b)| self.ascii(i) == b);
        if found {
            self.pos += s.len();
        }
        found
    }

    /// Consumes one source character: a code point in unicode mode, else a unit.
    fn source_char(&mut self) -> Option<u32> {
        if self.unicode {
            unicode::next_code_point(self.src, &mut self.pos)
        } else {
            let c = *self.src.get(self.pos)?;
            self.pos += 1;
            Some(c.into())
        }
    }

    /// Parses exactly `n` hex digits at `offset`, without consuming them.
    fn hex(&self, offset: usize, n: usize) -> Option<u32> {
        (0..n).try_fold(0, |v, i| {
            Some(v << 4 | char::from(self.ascii(offset + i)).to_digit(16)?)
        })
    }

    // ---- AST construction ----

    fn add(&mut self, node: Node, info: Info) -> NodeId {
        self.ast.nodes.push((node, info));
        (self.ast.nodes.len() - 1) as NodeId
    }

    fn info(&self, id: NodeId) -> Info {
        self.ast.nodes[id as usize].1
    }

    fn add_set(&mut self, set: CharSet) -> NodeId {
        let node = if let Some(c) = set.as_single() {
            Node::Char(c)
        } else if set.points() == [0, LIMIT] {
            Node::Any
        } else if set == dot_set() {
            Node::Dot
        } else {
            self.ast.sets.push(set);
            Node::Set((self.ast.sets.len() - 1) as u32)
        };
        self.add(node, Info::CONSUMING)
    }

    /// Adds a set given by its canonical members when ignoring case.
    fn add_canonical_set(&mut self, set: CharSet) -> NodeId {
        let set = if self.mods.ignore_case {
            set.close_over_case(self.unicode)
        } else {
            set
        };
        self.add_set(set)
    }

    fn add_char(&mut self, c: u32) -> NodeId {
        if self.mods.ignore_case {
            return self.add_set(unicode::case_variants(c, self.unicode));
        }
        self.add(Node::Char(c), Info::CONSUMING)
    }

    fn add_string_set(&mut self, set: StringSet) -> NodeId {
        if set.strings.is_empty() {
            return self.add_canonical_set(set.chars);
        }
        let fold = self.mods.ignore_case;
        let chars = if fold {
            set.chars.close_over_case(self.unicode)
        } else {
            set.chars
        };
        let nullable = set.strings.contains(&[][..]);
        self.ast.string_sets.push(StringSet {
            chars,
            strings: set.strings,
        });
        let index = (self.ast.string_sets.len() - 1) as u32;
        self.add(
            Node::Strings { index, fold },
            Info {
                nullable,
                ..Info::CONSUMING
            },
        )
    }

    /// The set matched by a node that always consumes one character.
    fn single_char_set(&self, id: NodeId) -> Option<CharSet> {
        Some(match self.ast.nodes[id as usize].0 {
            Node::Char(c) => CharSet::single(c),
            Node::Any => CharSet::from_points(&[0, LIMIT]),
            Node::Dot => dot_set(),
            Node::Set(i) => self.ast.sets[i as usize].clone(),
            _ => return None,
        })
    }

    /// Turns the pending terms from `base` up into one node.
    fn finish_concat(&mut self, base: usize) -> NodeId {
        match self.terms[base..] {
            [] => self.add(Node::Empty, Info::ASSERTION),
            [only] => {
                self.terms.truncate(base);
                only
            }
            _ => {
                let kids = self.terms.split_off(base);
                let info = kids.iter().map(|&k| self.info(k)).reduce(Info::sequence);
                let start = self.ast.kids.len() as u32;
                let len = kids.len() as u32;
                self.ast.kids.extend(kids);
                self.add(Node::Concat { start, len }, info.unwrap_or(Info::ASSERTION))
            }
        }
    }

    fn finish_alternatives(&mut self, base: usize) -> NodeId {
        if let [only] = self.alts[base..] {
            self.alts.truncate(base);
            return only;
        }
        let kids = self.alts.split_off(base);
        // Alternatives of one character each are just a set.
        if kids.iter().all(|&k| {
            matches!(
                self.ast.nodes[k as usize].0,
                Node::Char(_) | Node::Any | Node::Dot | Node::Set(_)
            )
        }) {
            let sets = kids.iter().filter_map(|&k| self.single_char_set(k));
            let ranges = sets.flat_map(|s| s.ranges().collect::<Vec<_>>()).collect();
            return self.add_set(CharSet::from_ranges(ranges));
        }
        let infos = || kids.iter().map(|&k| self.info(k));
        let has_captures = infos().any(|i| i.has_captures);
        let info = Info {
            nullable: infos().any(|i| i.nullable),
            zero_width: infos().all(|i| i.zero_width),
            has_captures,
            sets_captures: !has_captures,
            has_back_ref: infos().any(|i| i.has_back_ref),
        };
        let (start, len) = (self.ast.kids.len() as u32, kids.len() as u32);
        self.ast.kids.extend(kids);
        self.add(Node::Alt { start, len }, info)
    }

    // ---- Groups ----

    /// Finds all capture groups and their names up front: `\1`, `\k<x>` and the
    /// meaning of `\k` depend on groups that may follow.
    fn scan_groups(&mut self) {
        let mut class_depth = 0u32;
        while !self.at_end() {
            let c = self.ascii(0);
            self.pos += 1;
            match c {
                b'\\' => self.pos += 1,
                b'[' if class_depth == 0 || self.sets => class_depth += 1,
                b']' => class_depth = class_depth.saturating_sub(1),
                b'(' if class_depth == 0 => {
                    if self.ascii(0) == b'?' {
                        if self.ascii(1) != b'<' || matches!(self.ascii(2), b'=' | b'!') {
                            continue;
                        }
                        self.pos += 2;
                        let name = self.group_name().unwrap_or_default();
                        self.named_groups
                            .entry(name)
                            .or_default()
                            .push(self.total_captures);
                    }
                    self.total_captures = self.total_captures.saturating_add(1);
                }
                _ => {}
            }
        }
        self.pos = 0;
    }

    /// Parses a group name and the closing `>`; the position is after the `<`.
    fn group_name(&mut self) -> Result<Rc<str>> {
        let mut name = String::new();
        loop {
            if self.eat(b">") {
                break;
            }
            // Names consist of code points even without the u flag.
            let c = if self.eat(b"\\u") {
                self.unicode_escape(true)
            } else {
                unicode::next_code_point(self.src, &mut self.pos)
            };
            let valid = |&c: &u32| {
                c == '$' as u32
                    || if name.is_empty() {
                        c == '_' as u32 || unicode::is_id_start(c)
                    } else {
                        matches!(c, 0x200c | 0x200d) || unicode::is_id_continue(c)
                    }
            };
            match c.filter(valid).and_then(char::from_u32) {
                Some(c) => name.push(c),
                None => return err("invalid group name"),
            }
        }
        if name.is_empty() {
            err("invalid group name")
        } else {
            Ok(name.into())
        }
    }

    /// Records a group name, rejecting it if another group of the same name
    /// could take part in the same match.
    fn declare_name(&mut self, name: Rc<str>) -> Result<()> {
        let count = self.live_counts.entry(name.clone()).or_default();
        if *count != 0 {
            return err("duplicate group name");
        }
        *count = 1;
        self.live_names.push(name.clone());
        self.ast.group_names.push((name, self.ast.capture_count));
        Ok(())
    }

    fn open_frame(&self, kind: GroupKind, saved: Modifiers, first_capture: u32) -> Frame {
        Frame {
            kind,
            saved,
            alts_base: self.alts.len(),
            terms_base: self.terms.len(),
            first_capture,
            names_base: self.live_names.len(),
            other_names: Vec::new(),
        }
    }

    /// Parses everything between `(` and the group's body.
    fn open_group(&mut self) -> Result<Frame> {
        let saved = self.mods;
        let first_capture = self.ast.capture_count;
        self.pos += 1;
        let kind = if !self.eat(b"?") {
            self.new_capture()?
        } else if self.eat(b":") {
            GroupKind::Plain
        } else if self.eat(b"=") {
            GroupKind::Look {
                negate: false,
                behind: false,
            }
        } else if self.eat(b"!") {
            GroupKind::Look {
                negate: true,
                behind: false,
            }
        } else if self.eat(b"<=") {
            GroupKind::Look {
                negate: false,
                behind: true,
            }
        } else if self.eat(b"<!") {
            GroupKind::Look {
                negate: true,
                behind: true,
            }
        } else if self.eat(b"<") {
            let name = self.group_name()?;
            self.declare_name(name)?;
            self.new_capture()?
        } else {
            self.modifiers()?;
            GroupKind::Plain
        };
        Ok(self.open_frame(kind, saved, first_capture))
    }

    fn new_capture(&mut self) -> Result<GroupKind> {
        let index = self.ast.capture_count;
        if index >= MAX_CAPTURES {
            return err("too many captures");
        }
        self.ast.capture_count += 1;
        Ok(GroupKind::Capture(index))
    }

    /// `(?ims-ims:`, from after the `?` to after the `:`.
    fn modifiers(&mut self) -> Result<()> {
        let mut seen = [false; 3];
        let mut enable = true;
        loop {
            let (i, flag) = match self.ascii(0) {
                b'i' => (0, &mut self.mods.ignore_case),
                b'm' => (1, &mut self.mods.multiline),
                b's' => (2, &mut self.mods.dot_all),
                b'-' if enable => {
                    enable = false;
                    self.pos += 1;
                    continue;
                }
                b':' if seen != [false; 3] => {
                    self.pos += 1;
                    return Ok(());
                }
                _ => return err("invalid group"),
            };
            if std::mem::replace(&mut seen[i], true) {
                return err("invalid modifiers");
            }
            *flag = enable;
            self.pos += 1;
        }
    }

    fn pattern(&mut self) -> Result<NodeId> {
        let mut frame = self.open_frame(GroupKind::Root, self.mods, 1);
        let mut outer: Vec<Frame> = Vec::new();
        loop {
            if self.at_end() {
                if !outer.is_empty() {
                    return err("unterminated group");
                }
                self.end_alternative(&mut frame);
                return Ok(self.finish_alternatives(0));
            }
            match self.ascii(0) {
                b'|' => {
                    self.pos += 1;
                    self.end_alternative(&mut frame);
                }
                b'(' => {
                    let group = self.open_group()?;
                    outer.push(std::mem::replace(&mut frame, group));
                }
                b')' => {
                    let Some(parent) = outer.pop() else {
                        return err("unmatched ')'");
                    };
                    self.pos += 1;
                    let group = std::mem::replace(&mut frame, parent);
                    let first_capture = group.first_capture;
                    let (node, quantifiable) = self.close_group(group);
                    self.finish_term(node, quantifiable, first_capture)?;
                }
                _ => {
                    let first_capture = self.ast.capture_count;
                    let (node, quantifiable) = self.atom()?;
                    self.finish_term(node, quantifiable, first_capture)?;
                }
            }
        }
    }

    fn end_alternative(&mut self, frame: &mut Frame) {
        let node = self.finish_concat(frame.terms_base);
        self.alts.push(node);
        // The next alternative cannot match together with this one.
        for name in self.live_names.drain(frame.names_base..) {
            self.live_counts.insert(name.clone(), 0);
            frame.other_names.push(name);
        }
    }

    fn close_group(&mut self, mut frame: Frame) -> (NodeId, bool) {
        self.end_alternative(&mut frame);
        // Alternatives may share a name, so count each occurrence.
        for name in frame.other_names {
            *self.live_counts.entry(name.clone()).or_default() += 1;
            self.live_names.push(name);
        }
        let child = self.finish_alternatives(frame.alts_base);
        self.mods = frame.saved;
        let info = self.info(child);
        match frame.kind {
            GroupKind::Root | GroupKind::Plain => (child, true),
            GroupKind::Capture(index) => {
                let info = Info {
                    has_captures: true,
                    ..info
                };
                (self.add(Node::Capture { child, index }, info), true)
            }
            GroupKind::Look { negate, behind } => {
                let info = Info {
                    has_captures: info.has_captures,
                    sets_captures: info.sets_captures && !(negate && info.has_captures),
                    has_back_ref: info.has_back_ref,
                    ..Info::ASSERTION
                };
                // Annex B lets lookaheads be quantified without u/v.
                let quantifiable = !behind && !self.unicode;
                (
                    self.add(
                        Node::Look {
                            child,
                            negate,
                            behind,
                        },
                        info,
                    ),
                    quantifiable,
                )
            }
        }
    }

    // ---- Terms ----

    fn finish_term(&mut self, node: NodeId, quantifiable: bool, first_capture: u32) -> Result<()> {
        let quantifier = if quantifiable {
            self.quantifier()?
        } else {
            None
        };
        let node = match quantifier {
            None => node,
            Some((min, max, greedy)) => {
                let info = self.info(node);
                let info = Info {
                    nullable: min == 0 || info.nullable,
                    zero_width: max == 0 || info.zero_width,
                    sets_captures: !info.has_captures || min > 0 && info.sets_captures,
                    ..info
                };
                let captures = (first_capture, self.ast.capture_count);
                self.add(
                    Node::Repeat {
                        child: node,
                        min,
                        max,
                        greedy,
                        captures,
                    },
                    info,
                )
            }
        };
        self.terms.push(node);
        Ok(())
    }

    fn quantifier(&mut self) -> Result<Option<(u32, u32, bool)>> {
        let (min, max) = match self.ascii(0) {
            b'*' => (0, INFINITE),
            b'+' => (1, INFINITE),
            b'?' => (0, 1),
            b'{' => {
                let start = self.pos;
                match self.braced_quantifier() {
                    Some((min, max)) if min > max => return err("invalid repetition count"),
                    Some((min, max)) => {
                        self.pos -= 1;
                        let clamp = |n: u64| n.min(INFINITE.into()) as u32;
                        (clamp(min), clamp(max))
                    }
                    None if self.unicode => return err("invalid repetition count"),
                    None => {
                        self.pos = start;
                        return Ok(None);
                    }
                }
            }
            _ => return Ok(None),
        };
        self.pos += 1;
        Ok(Some((min, max, !self.eat(b"?"))))
    }

    /// `{n}`, `{n,}` or `{n,m}`. The position is unspecified on failure.
    fn braced_quantifier(&mut self) -> Option<(u64, u64)> {
        self.pos += 1;
        let min = self.digits()?;
        let max = if self.eat(b",") {
            self.digits().unwrap_or(u64::MAX)
        } else {
            min
        };
        self.eat(b"}").then_some((min, max))
    }

    fn digits(&mut self) -> Option<u64> {
        let mut value = None;
        while let d @ b'0'..=b'9' = self.ascii(0) {
            let v: u64 = value.unwrap_or(0);
            value = Some(v.saturating_mul(10).saturating_add((d - b'0').into()));
            self.pos += 1;
        }
        value
    }

    /// Parses an atom or assertion other than a group; the flag tells whether a
    /// quantifier may follow.
    fn atom(&mut self) -> Result<(NodeId, bool)> {
        let c = self.ascii(0);
        let node = match c {
            b'^' | b'$' => {
                self.pos += 1;
                let multiline = self.mods.multiline;
                let node = if c == b'^' {
                    Node::LineStart { multiline }
                } else {
                    Node::LineEnd { multiline }
                };
                return Ok((self.add(node, Info::ASSERTION), false));
            }
            b'.' => {
                self.pos += 1;
                self.add(
                    if self.mods.dot_all {
                        Node::Any
                    } else {
                        Node::Dot
                    },
                    Info::CONSUMING,
                )
            }
            b'[' if self.sets => {
                let (set, _) = self.class_with_sets()?;
                self.add_string_set(set)
            }
            b'[' => {
                let set = self.class()?;
                self.add_canonical_set(set)
            }
            b'\\' => return self.atom_escape(),
            b'*' | b'+' | b'?' => return err("nothing to repeat"),
            b'{' | b'}' | b']' if self.unicode => return err("syntax error"),
            b'{' => {
                let start = self.pos;
                if self.braced_quantifier().is_some() {
                    return err("nothing to repeat");
                }
                self.pos = start + 1;
                self.add_char(c.into())
            }
            _ => match self.source_char() {
                Some(c) => self.add_char(c),
                None => return err("unexpected end"),
            },
        };
        Ok((node, true))
    }

    fn atom_escape(&mut self) -> Result<(NodeId, bool)> {
        let c = self.ascii(1);
        let assertion = match c {
            b'b' | b'B' => Some(Node::WordBoundary {
                negate: c == b'B',
                fold: self.mods.ignore_case && self.unicode,
            }),
            // Buffer boundaries proposal
            b'A' if self.unicode => Some(Node::LineStart { multiline: false }),
            b'z' if self.unicode => Some(Node::LineEnd { multiline: false }),
            b'Z' if self.unicode => Some(Node::LastLineEnd),
            _ => None,
        };
        if let Some(node) = assertion {
            self.pos += 2;
            return Ok((self.add(node, Info::ASSERTION), false));
        }
        self.pos += 1;
        let groups = match c {
            b'k' if self.unicode || !self.named_groups.is_empty() => {
                self.pos += 1;
                if !self.eat(b"<") {
                    return err("expecting group name");
                }
                let name = self.group_name()?;
                match self.named_groups.get(&name) {
                    Some(groups) => groups.clone(),
                    None => return err("group name not defined"),
                }
            }
            b'1'..=b'9' => {
                let start = self.pos;
                match self.digits() {
                    Some(n) if n < self.total_captures.into() => vec![n as u32],
                    _ if self.unicode => return err("back reference out of range"),
                    _ => {
                        // Annex B: a legacy octal escape or plain digit
                        self.pos = start;
                        vec![]
                    }
                }
            }
            _ => vec![],
        };
        if !groups.is_empty() {
            let (start, len) = (self.ast.kids.len() as u32, groups.len() as u32);
            self.ast.kids.extend(groups);
            let node = Node::BackRef {
                start,
                len,
                fold: self.mods.ignore_case,
            };
            let info = Info {
                nullable: true,
                has_back_ref: true,
                ..Info::CONSUMING
            };
            return Ok((self.add(node, info), true));
        }
        let node = match self.class_escape(false)? {
            ClassAtom::Char(c) => self.add_char(c),
            ClassAtom::Set(set, _) => self.add_string_set(set),
        };
        Ok((node, true))
    }

    // ---- Escapes ----

    /// `\d`, `\p{...}`, `\q{...}` or a character escape, from after the `\`.
    fn class_escape(&mut self, in_class: bool) -> Result<ClassAtom> {
        let c = self.ascii(0);
        let set = match c.to_ascii_lowercase() {
            b'd' => CharSet::from_points(&[0x30, 0x3a]),
            b's' => CharSet::from_points(&SPACES),
            b'w' => CharSet::from_points(&[0x30, 0x3a, 0x41, 0x5b, 0x5f, 0x60, 0x61, 0x7b]),
            b'p' if self.unicode => {
                self.pos += 1;
                return self.property(c == b'P');
            }
            b'q' if c == b'q' && self.sets && in_class => {
                self.pos += 1;
                return self.string_disjunction();
            }
            _ => return Ok(ClassAtom::Char(self.character_escape(in_class)?)),
        };
        self.pos += 1;
        let chars = if c.is_ascii_uppercase() {
            set.invert()
        } else {
            set
        };
        Ok(ClassAtom::Set(
            StringSet {
                chars,
                ..Default::default()
            },
            false,
        ))
    }

    fn property_word(&mut self) -> String {
        let start = self.pos;
        while self.ascii(0).is_ascii_alphanumeric() || self.ascii(0) == b'_' {
            self.pos += 1;
        }
        String::from_utf16_lossy(&self.src[start..self.pos])
    }

    /// From after the `\p` or `\P`.
    fn property(&mut self, negate: bool) -> Result<ClassAtom> {
        if !self.eat(b"{") {
            return err("expecting '{' after \\p");
        }
        let name = self.property_word();
        let value = if self.eat(b"=") {
            Some(self.property_word())
        } else {
            None
        };
        if !self.eat(b"}") {
            return err("expecting '}'");
        }
        let chars = match (&*name, value.as_deref()) {
            ("Script" | "sc", Some(value)) => unicode::script(value, false),
            ("Script_Extensions" | "scx", Some(value)) => unicode::script(value, true),
            ("General_Category" | "gc", Some(value)) => unicode::general_category(value),
            (_, Some(_)) => None,
            (_, None) => {
                unicode::general_category(&name).or_else(|| unicode::binary_property(&name))
            }
        };
        let mut set = StringSet::default();
        let mut may_have_strings = false;
        if let Some(chars) = chars {
            set.chars = chars;
        } else if let Some(sequences) = unicode::sequence_property(&name)
            && value.is_none()
            && self.sets
        {
            if negate {
                return err("negated property of strings");
            }
            set = sequences;
            may_have_strings = true;
        } else {
            return err("unknown unicode property");
        }
        // Folding happens before the complement with v, after it with u.
        if self.sets {
            self.canonicalize_set(&mut set);
        }
        if negate {
            set.chars = set.chars.invert();
        }
        if !self.sets {
            self.canonicalize_set(&mut set);
        }
        Ok(ClassAtom::Set(set, may_have_strings))
    }

    /// `{abc|d}`, from after the `\q`.
    fn string_disjunction(&mut self) -> Result<ClassAtom> {
        if !self.eat(b"{") {
            return err("expecting '{' after \\q");
        }
        let mut set = StringSet::default();
        let mut chars = Vec::new();
        let mut may_have_strings = false;
        loop {
            let mut string = Vec::new();
            while !matches!(self.ascii(0), b'}' | b'|') {
                string.push(self.class_set_character()?);
            }
            if let [c] = string[..] {
                chars.push((c, c + 1));
            } else {
                may_have_strings = true;
                set.strings.insert(string);
            }
            if self.eat(b"}") {
                break;
            }
            self.pos += 1;
        }
        set.chars = CharSet::from_ranges(chars);
        self.canonicalize_set(&mut set);
        Ok(ClassAtom::Set(set, may_have_strings))
    }

    fn canonicalize_set(&self, set: &mut StringSet) {
        if !self.mods.ignore_case {
            return;
        }
        set.chars = set.chars.canonicalize(self.unicode);
        let fold = |s: Vec<u32>| s.iter().map(|&c| canonicalize(c, self.unicode)).collect();
        set.strings = std::mem::take(&mut set.strings)
            .into_iter()
            .map(fold)
            .collect();
    }

    /// Everything after a `\` that denotes a single character.
    fn character_escape(&mut self, in_class: bool) -> Result<u32> {
        const INVALID: &str = "invalid escape sequence in regular expression";
        let b = self.ascii(0);
        let simple = match b {
            b'f' => 0x0c,
            b'n' => 0x0a,
            b'r' => 0x0d,
            b't' => 0x09,
            b'v' => 0x0b,
            b'b' if in_class => 0x08,
            b'c' => {
                let l = self.ascii(1);
                let digit = l.is_ascii_digit() || l == b'_';
                if l.is_ascii_alphabetic() || digit && in_class && !self.unicode {
                    self.pos += 2;
                    return Ok(u32::from(l & 0x1f));
                }
                if self.unicode {
                    return err(INVALID);
                }
                // Annex B: the backslash stands for itself and `c` comes next.
                return Ok('\\' as u32);
            }
            b'0' if self.unicode && !self.ascii(1).is_ascii_digit() => 0,
            b'0'..=b'7' if !self.unicode => {
                let max_len = if b <= b'3' { 3 } else { 2 };
                let mut value = 0;
                for _ in 0..max_len {
                    let d @ b'0'..=b'7' = self.ascii(0) else {
                        break;
                    };
                    value = value * 8 + u32::from(d - b'0');
                    self.pos += 1;
                }
                return Ok(value);
            }
            b'x' if let Some(c) = self.hex(1, 2) => {
                self.pos += 3;
                return Ok(c);
            }
            b'u' => {
                let start = self.pos;
                self.pos += 1;
                if let Some(c) = self.unicode_escape(self.unicode) {
                    return Ok(c);
                }
                self.pos = start;
                if self.unicode {
                    return err(INVALID);
                }
                b.into()
            }
            _ if self.unicode => {
                let allowed = b"^$\\.*+?()[]{}|/".contains(&b)
                    || in_class && b == b'-'
                    || in_class && self.sets && b"&!#%,:;<=>@`~".contains(&b);
                if !allowed {
                    return err(INVALID);
                }
                b.into()
            }
            b'k' if !self.named_groups.is_empty() => return err(INVALID),
            _ => {
                return match self.source_char() {
                    Some(c) => Ok(c),
                    None => err("\\ at end of pattern"),
                };
            }
        };
        self.pos += 1;
        Ok(simple)
    }

    /// From after the `\u`. Consumes nothing unless the escape is valid.
    fn unicode_escape(&mut self, unicode: bool) -> Option<u32> {
        if unicode && self.ascii(0) == b'{' {
            let mut value = 0;
            let mut len = 1;
            loop {
                let b = self.ascii(len);
                if b == b'}' && len > 1 {
                    break;
                }
                value = value << 4 | char::from(b).to_digit(16)?;
                if value >= LIMIT {
                    return None;
                }
                len += 1;
            }
            self.pos += len + 1;
            return Some(value);
        }
        let c = self.hex(0, 4)?;
        self.pos += 4;
        if unicode
            && unicode::is_high_surrogate(c)
            && self.ascii(0) == b'\\'
            && self.ascii(1) == b'u'
            && let Some(low) = self.hex(2, 4)
            && unicode::is_low_surrogate(low)
        {
            self.pos += 6;
            return Some(unicode::from_surrogates(c, low));
        }
        Some(c)
    }

    // ---- Classes without the v flag ----

    fn class_atom(&mut self) -> Result<ClassAtom> {
        if self.eat(b"\\") {
            return self.class_escape(true);
        }
        match self.source_char() {
            Some(c) => Ok(ClassAtom::Char(c)),
            None => err("unterminated character class"),
        }
    }

    /// Returns the set in canonical form when ignoring case.
    fn class(&mut self) -> Result<CharSet> {
        self.pos += 1;
        let invert = self.eat(b"^");
        let mut ranges = Vec::new();
        let mut set = CharSet::new();
        while !self.eat(b"]") {
            let first = self.class_atom()?;
            let mut add = |atom| match atom {
                ClassAtom::Char(c) => ranges.push((c, c + 1)),
                ClassAtom::Set(s, _) => set = set.union(&s.chars),
            };
            if self.ascii(0) != b'-' || self.ascii(1) == b']' {
                add(first);
                continue;
            }
            self.pos += 1;
            match (first, self.class_atom()?) {
                (ClassAtom::Char(a), ClassAtom::Char(b)) if a <= b => ranges.push((a, b + 1)),
                (ClassAtom::Char(_), ClassAtom::Char(_)) => return err("invalid class range"),
                _ if self.unicode => return err("invalid class range"),
                // Annex B: the dash stands for itself.
                (a, b) => [a, ClassAtom::Char('-' as u32), b]
                    .into_iter()
                    .for_each(add),
            }
        }
        // Escaped sets are already canonical.
        let mut chars = CharSet::from_ranges(ranges);
        if self.mods.ignore_case {
            chars = chars.canonicalize(self.unicode);
        }
        set = set.union(&chars);
        Ok(if invert { set.invert() } else { set })
    }

    // ---- Classes with the v flag ----

    fn class_set_character(&mut self) -> Result<u32> {
        if self.eat(b"\\") {
            return self.character_escape(true);
        }
        let b = self.ascii(0);
        if b"()[]{}/-|".contains(&b) {
            return err("invalid character in class in regular expression");
        }
        if b"&!#$%*+,.:;<=>?@^`~".contains(&b) && self.ascii(1) == b {
            return err("invalid class set operation in regular expression");
        }
        self.source_char()
            .map_or_else(|| err("unterminated character class"), Ok)
    }

    fn open_class(&mut self) -> ClassLevel {
        self.pos += 1;
        ClassLevel {
            invert: self.eat(b"^"),
            op: ClassOp::Start,
            set: StringSet::default(),
            may_have_strings: false,
            ranges: Vec::new(),
        }
    }

    /// Merges the pending characters and ranges into the level's set.
    fn flush_ranges(&self, level: &mut ClassLevel) {
        if level.ranges.is_empty() {
            return;
        }
        let mut chars = CharSet::from_ranges(std::mem::take(&mut level.ranges));
        if self.mods.ignore_case {
            chars = chars.canonicalize(self.unicode);
        }
        level.set.chars = level.set.chars.union(&chars);
    }

    /// Returns the set in canonical form when ignoring case, and whether it may
    /// contain strings.
    fn class_with_sets(&mut self) -> Result<(StringSet, bool)> {
        const INVALID: &str = "invalid operation in regular expression";
        let mut outer: Vec<ClassLevel> = Vec::new();
        let mut level = self.open_class();
        loop {
            let operand = if self.eat(b"]") {
                self.flush_ranges(&mut level);
                if level.invert {
                    if level.may_have_strings {
                        return err("negated character class with strings in regular expression");
                    }
                    level.set.chars = level.set.chars.invert();
                }
                let closed = (level.set, level.may_have_strings);
                match outer.pop() {
                    None => return Ok(closed),
                    Some(parent) => level = parent,
                }
                ClassAtom::Set(closed.0, closed.1)
            } else {
                let intersect =
                    self.ascii(0) == b'&' && self.ascii(1) == b'&' && self.ascii(2) != b'&';
                let subtract = self.ascii(0) == b'-' && self.ascii(1) == b'-';
                match level.op {
                    ClassOp::Start | ClassOp::Union => {}
                    ClassOp::One if intersect || subtract => {
                        self.pos += 2;
                        self.flush_ranges(&mut level);
                        level.op = if intersect {
                            ClassOp::Intersect
                        } else {
                            ClassOp::Subtract
                        };
                    }
                    ClassOp::One => level.op = ClassOp::Union,
                    ClassOp::Intersect if intersect => self.pos += 2,
                    ClassOp::Subtract if subtract => self.pos += 2,
                    _ => return err(INVALID),
                }
                if self.ascii(0) == b'[' {
                    let inner = self.open_class();
                    outer.push(std::mem::replace(&mut level, inner));
                    continue;
                }
                if self.ascii(0) == b'\\' {
                    self.pos += 1;
                    self.class_escape(true)?
                } else {
                    ClassAtom::Char(self.class_set_character()?)
                }
            };
            match (operand, level.op) {
                (ClassAtom::Char(first), ClassOp::Start | ClassOp::Union) => {
                    let is_range = self.ascii(0) == b'-' && self.ascii(1) != b'-';
                    let last = if is_range {
                        self.pos += 1;
                        level.op = ClassOp::Union;
                        self.class_set_character()?
                    } else {
                        first
                    };
                    if last < first {
                        return err("invalid class range");
                    }
                    level.ranges.push((first, last + 1));
                }
                (operand, op) => {
                    let (set, may_have_strings) = match operand {
                        ClassAtom::Set(set, may) => (set, may),
                        ClassAtom::Char(c) => {
                            let chars = CharSet::single(c);
                            let mut set = StringSet {
                                chars,
                                ..Default::default()
                            };
                            self.canonicalize_set(&mut set);
                            (set, false)
                        }
                    };
                    let (into, may) = (&mut level.set, &mut level.may_have_strings);
                    match op {
                        ClassOp::Intersect => {
                            into.chars = into.chars.intersect(&set.chars);
                            into.strings.retain(|s| set.strings.contains(s));
                            *may &= may_have_strings;
                        }
                        ClassOp::Subtract => {
                            into.chars = into.chars.subtract(&set.chars);
                            into.strings.retain(|s| !set.strings.contains(s));
                        }
                        _ => {
                            into.chars = into.chars.union(&set.chars);
                            into.strings.extend(set.strings);
                            *may |= may_have_strings;
                        }
                    }
                }
            }
            if let ClassOp::Start = level.op {
                level.op = ClassOp::One;
            }
        }
    }
}

/// An open `[` with the v flag.
struct ClassLevel {
    invert: bool,
    op: ClassOp,
    set: StringSet,
    may_have_strings: bool,
    /// Characters and ranges not yet merged into `set`.
    ranges: Vec<(u32, u32)>,
}

#[derive(Clone, Copy)]
enum ClassOp {
    Start,
    /// One operand so far, so any operation may follow.
    One,
    Union,
    Intersect,
    Subtract,
}
