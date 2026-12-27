//! Inline formatting: whitespace processing, shaping, line breaking and line layout.

use crate::boxes::{Part, BoxId, Edges, Kind, StaticAlign, StaticAxis};
use crate::convert;
use crate::flow::{Bfc, Layouter};
use nw_dom::style::ComputedStyle;
use nw_dom::values::*;
use nw_gfx::{FontSet, GlyphRun, Metrics, PosGlyph, ShapedRun};
use std::rc::Rc;
use std::sync::Arc;
use taffy::tree::CollapsibleMarginSet as Margins;
use unicode_segmentation::UnicodeSegmentation;

/// `text` byte offset where a run of characters taken one-to-one from the DOM starts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MapSeg {
    pub text: u32,
    /// UTF-16 offset in the text node (or control value).
    pub dom: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ItemKind {
    Text,
    Tab,
    /// A forced break; covers the newline character when there is one.
    Newline,
    Open,
    Close,
    Atomic,
    /// A block-level box inside an inline one: gets a line to itself.
    Block,
    Float,
    Abs,
    /// Bidi control characters.
    Control,
}

#[derive(Clone, Debug)]
pub(crate) struct Item {
    pub kind: ItemKind,
    /// Index into `LBox::inline_boxes`.
    pub bx: u32,
    pub start: u32,
    pub end: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Brk {
    No,
    Allow,
    Must,
}

/// The smallest unit line filling works with.
#[derive(Clone, Copy, Debug)]
struct Piece {
    kind: ItemKind,
    bx: u32,
    start: u32,
    end: u32,
    /// Where trailing spaces that may hang start.
    ws: u32,
    brk: Brk,
    /// May be split anywhere if it does not fit on a line of its own.
    emergency: bool,
}

/// Text of a block container, processed and shaped. Independent of the available width.
pub(crate) struct InlineContent {
    pub text: String,
    pub items: Vec<Item>,
    /// DOM mapping per text box, by index into `LBox::inline_boxes`.
    pub maps: Vec<(u32, Vec<MapSeg>)>,
    pieces: Vec<Piece>,
    /// Logical advance before each byte of `text`.
    pub pos: Vec<f32>,
    runs: Vec<ShapedRun>,
    levels: Option<Vec<unicode_bidi::Level>>,
    /// Ends of the paragraphs, and whether they run from right to left.
    paragraphs: Vec<(u32, bool)>,
    /// Font of each inline box, by index into `LBox::inline_boxes`.
    fonts: Vec<Option<Arc<FontSet>>>,
}

/// Content of a block container as its first line shows it.
pub(crate) struct FirstLine {
    pub content: Rc<InlineContent>,
    /// Style of each inline box on that line.
    styles: Vec<Rc<ComputedStyle>>,
}

pub(crate) enum FragKind {
    Text { start: u32, end: u32, run: Option<Arc<GlyphRun>>, rtl: bool, extra: f32 },
    /// Decorations of an inline box on this line; `first`/`last` own the start and end edges.
    Box { first: bool, last: bool },
    /// An inline box around a block-level child: counts for geometry, paints nothing.
    Around,
    Atomic,
}

/// Positioned piece of a line, relative to the content box of the block container.
pub(crate) struct Frag {
    pub kind: FragKind,
    /// Index into `LBox::inline_boxes`; `u32::MAX` for the block container itself.
    pub bx: u32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub base: f32,
}

pub(crate) struct Line {
    pub y: f32,
    pub h: f32,
    pub x0: f32,
    pub x1: f32,
    pub frags: std::ops::Range<u32>,
}

#[derive(Default)]
pub(crate) struct Lines {
    pub lines: Vec<Line>,
    pub frags: Vec<Frag>,
    pub h: f32,
    /// Left-most and right-most content edges.
    pub x0: f32,
    pub w: f32,
    /// What the first line refers to, if it has a style of its own.
    pub first: Option<Rc<InlineContent>>,
}

impl Lines {
    pub fn measure(&mut self) {
        self.x0 = self.lines.iter().map(|l| l.x0).fold(0.0, f32::min);
        self.w = self.lines.iter().map(|l| l.x1).fold(0.0, f32::max);
    }

    /// The content that the fragments of a line refer to; `all` is that of the other lines.
    pub fn content<'a>(&'a self, line: usize, all: &'a InlineContent) -> &'a InlineContent {
        self.first.as_deref().filter(|_| line == 0).unwrap_or(all)
    }
    /// The parts of an inline box, in order.
    pub fn box_rects(&self, bx: u32) -> impl Iterator<Item = nw_gfx::Rect> {
        let own = self.frags.iter().filter(move |f| f.bx == bx && matches!(f.kind, FragKind::Box { .. } | FragKind::Around));
        own.map(|f| nw_gfx::Rect { x: f.x, y: f.y, w: f.w, h: f.h })
    }
    pub fn frags(&self, l: &Line) -> &[Frag] {
        &self.frags[l.frags.start as usize..l.frags.end as usize]
    }
}

pub(crate) struct InlineResult {
    pub h: f32,
    pub first_base: Option<f32>,
    pub last_base: Option<f32>,
    /// Bottom margin of a block at the end.
    pub trailing: Margins,
}

pub(crate) const NONE: u32 = u32::MAX;
const EPS: f32 = 0.02;

fn preserves(s: &ComputedStyle) -> bool {
    matches!(s.text.white_space_collapse, WhiteSpaceCollapse::Preserve | WhiteSpaceCollapse::BreakSpaces | WhiteSpaceCollapse::PreserveSpaces)
}

pub(crate) fn no_wrap(s: &ComputedStyle) -> bool {
    s.text.wrap_mode == TextWrapMode::NoWrap
}

/// Do spaces at the end of a line take no room?
fn hangs(s: &ComputedStyle) -> bool {
    s.text.white_space_collapse != WhiteSpaceCollapse::BreakSpaces && !(preserves(s) && no_wrap(s))
}

/// Spaces, apart from those that forbid a line break.
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\u{1680}' | '\u{2000}'..='\u{2006}' | '\u{2008}'..='\u{200a}' | '\u{205f}' | '\u{3000}')
}

/// Is there nothing instead of a space for a newline in the source between these characters?
fn joins(before: char, after: char) -> bool {
    let wide = |c| is_cjk(c) && !matches!(c, '\u{3130}'..='\u{318f}' | '\u{ac00}'..='\u{d7ff}' | '\u{ffa0}'..='\u{ffdc}' | '\u{ffe8}'..='\u{ffef}');
    before == '\u{200b}' || after == '\u{200b}' || wide(before) && wide(after)
}

/// Does the character stick to a box next to it?
fn is_glue(c: char) -> bool {
    use unicode_linebreak::BreakClass::*;
    c != '\u{a0}' && matches!(unicode_linebreak::break_property(c as u32), NonBreakingGlue | WordJoiner | ZeroWidthJoiner)
}

// ---------------------------------------------------------------------------------------------
// Collecting text

struct Collector<'a> {
    boxes: &'a [crate::boxes::LBox],
    /// Styles on the first line, if that is what the text is for.
    first: Option<&'a [Rc<ComputedStyle>]>,
    text: String,
    items: Vec<Item>,
    maps: Vec<(u32, Vec<MapSeg>)>,
    /// The last character was a collapsible space, or nothing visible came before.
    after_space: bool,
    word: bool,
    n: u32,
}

impl Collector<'_> {
    fn item(&mut self, kind: ItemKind, bx: u32, start: usize) {
        self.items.push(Item { kind, bx, start: start as u32, end: self.text.len() as u32 });
    }

    fn walk(&mut self, id: BoxId) {
        let b = &self.boxes[id.ix()];
        let bx = self.n;
        self.n += 1;
        let at = self.text.len();
        if b.abspos() {
            return self.item(ItemKind::Abs, bx, at);
        }
        if b.floats() {
            return self.item(ItemKind::Float, bx, at);
        }
        match &b.kind {
            Kind::Text(t) => {
                let transform = self.first.map_or(&b.style, |f| &f[bx as usize]).text.transform;
                self.text_box(bx, t, b.from, &b.style, transform);
            }
            Kind::Br => {
                self.text.push('\n');
                self.maps.push((bx, vec![MapSeg { text: at as u32, dom: 0 }]));
                self.item(ItemKind::Newline, bx, at);
                self.after_space = true;
                self.word = false;
            }
            Kind::Inline => {
                self.item(ItemKind::Open, bx, at);
                let (open, close) = bidi_controls(&b.style);
                if !open.is_empty() {
                    self.text.push_str(open);
                    self.item(ItemKind::Control, bx, at);
                }
                for &c in &b.children {
                    self.walk(c);
                }
                let at = self.text.len();
                if !close.is_empty() {
                    self.text.push_str(close);
                    self.item(ItemKind::Control, bx, at);
                }
                let at = self.text.len();
                self.item(ItemKind::Close, bx, at);
            }
            _ if b.inline_level => {
                self.text.push('\u{fffc}');
                self.item(ItemKind::Atomic, bx, at);
                self.after_space = false;
                self.word = false;
            }
            _ => {
                self.text.push('\u{fffc}');
                self.item(ItemKind::Block, bx, at);
                self.after_space = true;
                self.word = false;
            }
        }
    }

    fn text_box(&mut self, bx: u32, t: &str, from: u32, style: &ComputedStyle, transform: TextTransform) {
        let collapse = style.text.white_space_collapse;
        let keep = preserves(style);
        let mut map: Vec<MapSeg> = Vec::new();
        let mut dom = from;
        self.word |= from > 0;
        // Expected DOM offset if the mapping stays linear.
        let mut expect = u32::MAX;
        let mut start = self.text.len();
        // The white space before this character has a newline.
        let mut newline = false;
        let mut chars = t.chars();
        while let Some(c) = chars.next() {
            let at = dom;
            dom += c.len_utf16() as u32;
            // CRs left after parsing act as spaces. Other controls need a visible glyph.
            let c = match c {
                '\r' => ' ',
                '\t' | '\n' => c,
                _ if c.is_control() => char::REPLACEMENT_CHARACTER,
                _ => c,
            };
            let is_ws = matches!(c, ' ' | '\t' | '\n');
            if is_ws && !keep {
                if c == '\n' && collapse == WhiteSpaceCollapse::PreserveBreaks {
                    if self.text.len() > start {
                        self.item(ItemKind::Text, bx, start);
                    }
                    let p = self.text.len();
                    map.push(MapSeg { text: p as u32, dom: at });
                    self.text.push('\n');
                    self.item(ItemKind::Newline, bx, p);
                    start = self.text.len();
                    self.after_space = true;
                    self.word = false;
                    expect = dom;
                    continue;
                }
                newline |= c == '\n';
                if self.after_space {
                    continue;
                }
                if at != expect {
                    map.push(MapSeg { text: self.text.len() as u32, dom: at });
                }
                self.text.push(' ');
                self.after_space = true;
                self.word = false;
                expect = dom;
                continue;
            }
            if keep && matches!(c, '\n' | '\t') {
                if self.text.len() > start {
                    self.item(ItemKind::Text, bx, start);
                }
                let p = self.text.len();
                if at != expect {
                    map.push(MapSeg { text: p as u32, dom: at });
                }
                self.text.push(c);
                self.item(if c == '\n' { ItemKind::Newline } else { ItemKind::Tab }, bx, p);
                start = self.text.len();
                self.word = false;
                self.after_space = false;
                expect = dom;
                continue;
            }
            if std::mem::take(&mut newline)
                && self.text.len() > start
                && self.text.ends_with(' ')
                && self.text.chars().rev().nth(1).is_some_and(|before| joins(before, c))
            {
                self.text.pop();
                expect = u32::MAX;
            }
            if at != expect {
                map.push(MapSeg { text: self.text.len() as u32, dom: at });
            }
            expect = dom;
            self.after_space = false;
            let was_word = self.word;
            self.word = c.is_alphanumeric() || (was_word && matches!(c, '\'' | '\u{2019}' | '_'));
            if transform == TextTransform::None {
                self.text.push(c);
            } else {
                let before = self.text.len();
                dom += transform.apply(c, !was_word, style.text.casing, &mut chars, |c| self.text.push(c));
                expect = if self.text[before..].encode_utf16().count() == (dom - at) as usize { dom } else { u32::MAX };
            }
        }
        if self.text.len() > start {
            self.item(ItemKind::Text, bx, start);
        }
        if map.is_empty() {
            map.push(MapSeg { text: self.text.len() as u32, dom: from });
        }
        self.maps.push((bx, map));
    }
}

fn bidi_controls(s: &ComputedStyle) -> (&'static str, &'static str) {
    let rtl = s.text.direction == Direction::Rtl;
    match (s.misc.unicode_bidi, rtl) {
        (UnicodeBidi::Normal, _) => ("", ""),
        (UnicodeBidi::Embed, false) => ("\u{202a}", "\u{202c}"),
        (UnicodeBidi::Embed, true) => ("\u{202b}", "\u{202c}"),
        (UnicodeBidi::Isolate, false) => ("\u{2066}", "\u{2069}"),
        (UnicodeBidi::Isolate, true) => ("\u{2067}", "\u{2069}"),
        (UnicodeBidi::BidiOverride, false) => ("\u{202d}", "\u{202c}"),
        (UnicodeBidi::BidiOverride, true) => ("\u{202e}", "\u{202c}"),
        (UnicodeBidi::IsolateOverride, false) => ("\u{2068}\u{202d}", "\u{202c}\u{2069}"),
        (UnicodeBidi::IsolateOverride, true) => ("\u{2068}\u{202e}", "\u{202c}\u{2069}"),
        (UnicodeBidi::Plaintext, _) => ("\u{2068}", "\u{2069}"),
    }
}

/// Boxes taking part in an inline formatting context, in document order. Atomic boxes are
/// included, their contents are not.
pub(crate) fn inline_boxes(boxes: &[crate::boxes::LBox], roots: &[BoxId], out: &mut Vec<BoxId>) {
    for &r in roots {
        out.push(r);
        let b = &boxes[r.ix()];
        if b.kind == Kind::Inline && b.in_flow() {
            inline_boxes(boxes, &b.children, out);
        }
    }
}

/// The style of an inline box that inherits from `line` instead of `block`. Whatever is the same
/// as in the block counts as inherited.
pub(crate) fn rebase(own: &ComputedStyle, block: &ComputedStyle, line: &ComputedStyle) -> ComputedStyle {
    let mut s = own.clone();
    macro_rules! inherit {
        ($group:ident: $($f:ident)*) => {
            if Rc::ptr_eq(&own.$group, &block.$group) {
                s.$group = line.$group.clone();
            } else {
                let (g, b, l) = (Rc::make_mut(&mut s.$group), &block.$group, &line.$group);
                $(if g.$f == b.$f && b.$f != l.$f {
                    g.$f = l.$f.clone();
                })*
            }
        };
    }
    inherit!(font: family size weight style stretch line_height letter_spacing word_spacing kerning variant_caps variant_ligatures variant_numeric feature_settings variation_settings);
    inherit!(text: color transform shadow fill_color stroke_width stroke_color);
    s
}

fn may_be_rtl(t: &str) -> bool {
    !t.is_ascii() && t.chars().any(|c| matches!(c as u32, 0x590..=0x8ff | 0xfb1d..=0xfdff | 0xfe70..=0xfeff | 0x10800..=0x10fff | 0x1e800..=0x1efff | 0x200f | 0x202b | 0x202e | 0x2067))
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x2e80..=0x9fff | 0xac00..=0xd7ff | 0xf900..=0xfaff | 0xff00..=0xffef | 0x20000..=0x3ffff)
}

fn keep_word(mode: WordBreak, a: char, b: char) -> bool {
    let hangul = |c: char| matches!(c as u32, 0x1100..=0x11ff | 0x3130..=0x318f | 0xa960..=0xa97f | 0xac00..=0xd7ff | 0xffa0..=0xffdc);
    match mode {
        WordBreak::KeepAll => is_cjk(a) && is_cjk(b) && a.is_alphanumeric() && b.is_alphanumeric(),
        WordBreak::KeepHangul => {
            let word = |c| hangul(c) || matches!(unicode_linebreak::break_property(c as u32), unicode_linebreak::BreakClass::Alphabetic | unicode_linebreak::BreakClass::Numeric);
            (hangul(a) || hangul(b)) && word(a) && word(b)
        }
        _ => false,
    }
}

impl Layouter<'_> {
    pub(crate) fn font(&mut self, style: &ComputedStyle) -> Arc<FontSet> {
        let key = Rc::as_ptr(&style.font) as usize;
        if let Some((_, f)) = self.font_cache.get(&key) {
            return f.clone();
        }
        let set = self.fonts.resolve(&convert::font_desc(&style.font, self.lang));
        if self.font_cache.len() > 2048 {
            self.font_cache.clear();
        }
        self.font_cache.insert(key, (style.font.clone(), set.clone()));
        set
    }

    /// Process and shape the text of a block container, reusing the last result if there is one.
    pub(crate) fn inline_content(&mut self, id: BoxId) -> Rc<InlineContent> {
        if let Some(c) = &self.t[id].d.content {
            return c.clone();
        }
        let c = Rc::new(self.make_content(id, None));
        self.t[id].d.content = Some(c.clone());
        c
    }

    /// What the first line shows if it has a style of its own.
    fn first_line(&mut self, id: BoxId, all: &InlineContent) -> Option<Rc<FirstLine>> {
        let b = &self.t[id];
        let line = b.first_line.as_ref()?;
        if b.d.first.is_none() {
            let styles: Vec<_> = b.inline_boxes.iter().map(|&k| Rc::new(rebase(&self.t[k].style, &b.style, line))).collect();
            let content = Rc::new(self.make_content(id, Some(&styles)));
            self.t[id].d.first = Some(Rc::new(FirstLine { content, styles }));
        }
        // Lines continue at the same piece, so there must be equally many.
        self.t[id].d.first.clone().filter(|f| f.content.pieces.len() == all.pieces.len())
    }

    fn make_content(&mut self, id: BoxId, first: Option<&[Rc<ComputedStyle>]>) -> InlineContent {
        let b = &self.t[id];
        let style = b.style.clone();
        let mut col = Collector {
            boxes: &self.t.boxes,
            first,
            text: String::new(),
            items: Vec::new(),
            maps: Vec::new(),
            after_space: true,
            word: false,
            n: 0,
        };
        for &c in &b.children {
            col.walk(c);
        }
        let Collector { text, items, maps, .. } = col;
        let boxes = b.inline_boxes.clone();

        let base_rtl = style.text.direction == Direction::Rtl;
        let mut paragraphs = Vec::new();
        let levels = (base_rtl || may_be_rtl(&text)).then(|| {
            let level = if base_rtl { unicode_bidi::Level::rtl() } else { unicode_bidi::Level::ltr() };
            let base = (style.misc.unicode_bidi != UnicodeBidi::Plaintext).then_some(level);
            let info = unicode_bidi::BidiInfo::new(&text, base);
            paragraphs.extend(info.paragraphs.iter().map(|p| (p.range.end as u32, p.level.is_rtl())));
            info.levels
        });
        if paragraphs.is_empty() {
            paragraphs.push((0, base_rtl));
        }

        let mut fonts: Vec<Option<Arc<FontSet>>> = vec![None; boxes.len()];
        for (i, &b) in boxes.iter().enumerate() {
            if matches!(self.t[b].kind, Kind::Text(_) | Kind::Br | Kind::Inline) {
                let s = first.map_or(&self.t[b].style, |f| &f[i]).clone();
                fonts[i] = Some(self.font(&s));
            }
        }

        // Letters do not join across the edges of inline boxes that have a width.
        let edges = items.iter().filter(|i| levels.is_some() && matches!(i.kind, ItemKind::Open | ItemKind::Close));
        let edges: Vec<usize> = edges.filter(|i| self.edge_width(boxes[i.bx as usize], i.kind == ItemKind::Open, None) != 0.0).map(|i| i.start as usize).collect();
        // Shape each text item, split where the direction changes.
        let mut adv = vec![0f32; text.len() + 1];
        let mut runs: Vec<ShapedRun> = Vec::new();
        for it in items.iter().filter(|i| i.kind == ItemKind::Text) {
            let style = first.map_or(&self.t[boxes[it.bx as usize]].style, |f| &f[it.bx as usize]);
            let set = fonts[it.bx as usize].as_ref().unwrap();
            let (ls, ws) = (style.font.letter_spacing, style.font.word_spacing);
            let (mut s, end) = (it.start as usize, it.end as usize);
            let around = edges.iter().rfind(|e| **e <= s).map_or(0, |e| *e)..edges.iter().find(|e| **e >= end).map_or(text.len(), |e| *e);
            while s < end {
                let (e, r) = match &levels {
                    None => (end, false),
                    Some(l) => {
                        let lv = l[s];
                        let e = (s..end).find(|&i| l[i] != lv).unwrap_or(end);
                        (e, lv.is_rtl())
                    }
                };
                for mut run in nw_gfx::shape(self.fonts, set, &text, s..e, around.clone(), r, ls == 0.0) {
                    if ls != 0.0 || ws != 0.0 {
                        let n = run.glyphs.len();
                        for i in 0..n {
                            // Spacing goes after the last glyph of each cluster.
                            let g = run.glyphs[i];
                            if i + 1 < n && run.glyphs[i + 1].cluster == g.cluster {
                                continue;
                            }
                            let c = text[g.cluster as usize..].chars().next();
                            if matches!(c, Some('\u{ad}' | '\u{200b}'..='\u{200f}' | '\u{2060}' | '\u{feff}')) {
                                continue;
                            }
                            let sp = matches!(text.as_bytes()[g.cluster as usize], b' ') || text[g.cluster as usize..].starts_with('\u{a0}');
                            run.glyphs[i].advance += ls + if sp { ws } else { 0.0 };
                        }
                    }
                    for g in &run.glyphs {
                        adv[g.cluster as usize] += g.advance;
                    }
                    spread_ligatures(&text, &run, &mut adv);
                    runs.push(run);
                }
                s = e;
            }
        }
        let mut pos = Vec::with_capacity(text.len() + 1);
        let mut x = 0.0;
        for a in &adv {
            pos.push(x);
            x += a;
        }

        let pieces = self.pieces(id, &boxes, &text, &items);
        InlineContent { text, items, maps, pieces, pos, runs, levels, paragraphs, fonts }
    }

    fn pieces(&self, id: BoxId, boxes: &[BoxId], text: &str, items: &[Item]) -> Vec<Piece> {
        let mut breaks = unicode_linebreak::linebreaks(text).peekable();
        let mut out: Vec<Piece> = Vec::with_capacity(items.len() * 4);
        // Does the text wrap right after item `i`? What encloses both sides of that place decides.
        let wraps_after = |i: usize| {
            let closed = items[i + 1..].iter().take_while(|n| n.kind == ItemKind::Close).last();
            let own = boxes[items[i].bx as usize];
            let own = if self.t[own].kind == Kind::Inline { own } else { self.t[own].parent };
            !no_wrap(&self.t[closed.map_or(own, |n| self.t[boxes[n.bx as usize]].parent)].style)
        };
        for (i, it) in items.iter().enumerate() {
            let (bx, start, end) = (it.bx, it.start, it.end);
            let plain = Piece { kind: it.kind, bx, start, end, ws: end, brk: Brk::No, emergency: false };
            match it.kind {
                ItemKind::Newline => {
                    while breaks.next_if(|b| b.0 as u32 <= end).is_some() {}
                    out.push(Piece { ws: start, brk: Brk::Must, ..plain });
                }
                ItemKind::Block => {
                    while breaks.next_if(|b| b.0 as u32 <= end).is_some() {}
                    if let Some(p) = out.iter_mut().rev().find(|p| !matches!(p.kind, ItemKind::Open | ItemKind::Float | ItemKind::Abs)) {
                        p.brk = Brk::Must;
                    }
                    out.push(Piece { brk: Brk::Must, ..plain });
                }
                ItemKind::Atomic | ItemKind::Control => {
                    let mut allowed = text[end as usize..].starts_with(|c: char| !is_glue(c) && !c.is_whitespace() && !c.is_control() || c == '\u{a0}');
                    while let Some(b) = breaks.next_if(|b| b.0 as u32 <= end) {
                        allowed |= b.0 as u32 == end;
                    }
                    // Markers stick to what follows.
                    let marker = self.t[boxes[bx as usize]].part == crate::boxes::Part::Marker;
                    let brk = if allowed && it.kind == ItemKind::Atomic && !marker && wraps_after(i) { Brk::Allow } else { Brk::No };
                    out.push(Piece { brk, ..plain });
                }
                ItemKind::Text | ItemKind::Tab => {
                    let style = &self.t[boxes[bx as usize]].style;
                    let tx = &style.text;
                    let wrap = !no_wrap(style);
                    let break_spaces = wrap && tx.white_space_collapse == WhiteSpaceCollapse::BreakSpaces;
                    let break_all = tx.word_break == WordBreak::BreakAll || tx.line_break == LineBreak::Anywhere;
                    let emergency = wrap
                        && (tx.overflow_wrap != OverflowWrap::Normal || tx.word_break == WordBreak::BreakWord || break_all);
                    let hang = hangs(style);
                    let before_box = text[end as usize..].starts_with('\u{fffc}') && !text[..end as usize].ends_with(is_glue);
                    let mut cut = |mut s: u32, e: u32, brk: Brk| {
                        let t = &text[s as usize..e as usize];
                        // Unicode line breaking groups spaces. break-spaces allows a
                        // break after each preserved separator, including inside a run.
                        if break_spaces {
                            let from = s;
                            for (offset, space) in t.match_indices(is_space) {
                                let end = from + (offset + space.len()) as u32;
                                if end < e {
                                    out.push(Piece { start: s, end, ws: end, brk: Brk::Allow, emergency, ..plain });
                                    s = end;
                                }
                            }
                        }
                        let ws = if hang { s + t.trim_end_matches(is_space).len() as u32 } else { e };
                        out.push(Piece { start: s, end: e, ws, brk, emergency, ..plain });
                    };
                    let mut s = start;
                    if break_all && wrap && it.kind == ItemKind::Text {
                        while breaks.next_if(|b| b.0 as u32 <= end).is_some() {}
                        for (i, g) in text[start as usize..end as usize].grapheme_indices(true) {
                            let e = start + (i + g.len()) as u32;
                            let next_space = tx.line_break != LineBreak::Anywhere && !g.ends_with(is_space) && text[e as usize..].starts_with(is_space);
                            cut(s, e, if next_space { Brk::No } else { Brk::Allow });
                            s = e;
                        }
                        continue;
                    }
                    let mut last = before_box || break_spaces && (it.kind == ItemKind::Tab || text[..end as usize].ends_with(is_space));
                    while let Some(b) = breaks.next_if(|b| b.0 as u32 <= end) {
                        let e = b.0 as u32;
                        if tx.hyphens == Hyphens::None && text[..e as usize].ends_with('\u{ad}') {
                            continue;
                        }
                        if matches!(tx.word_break, WordBreak::KeepAll | WordBreak::KeepHangul)
                            && let Some((a, b)) = text[..e as usize].chars().next_back().zip(text[e as usize..].chars().next())
                            && keep_word(tx.word_break, a, b)
                        {
                            continue;
                        }
                        if e == end {
                            last |= e < text.len() as u32;
                            continue;
                        }
                        if !wrap || e <= s {
                            continue;
                        }
                        cut(s, e, Brk::Allow);
                        s = e;
                    }
                    if s < end {
                        cut(s, end, if last && wraps_after(i) { Brk::Allow } else { Brk::No });
                    }
                }
                _ => out.push(plain),
            }
        }
        let _ = id;
        out
    }

    /// Min-content and max-content widths of the content box.
    pub(crate) fn inline_min_max(&mut self, id: BoxId, h: Option<f32>) -> (f32, f32) {
        let c = self.inline_content(id);
        let boxes = self.t[id].inline_boxes.clone();
        let ti = &self.t[id].style.text.indent;
        let length = match &ti.length {
            LengthPercentage::Px(v) => *v,
            _ => 0.0,
        };
        // Indents of the first line, of lines after a forced break, and of other lines.
        let [indent, forced, soft] = [true, ti.each_line, false].map(|applies| if applies != ti.hanging { length } else { 0.0 });
        // The spaces at the end only hang if there is no room for them.
        let mut preserved = false;
        let (mut min, mut max) = (0f32, 0f32);
        // Current unbreakable unit, current line, and the hanging space at its end.
        let (mut unit, mut line, mut hang, mut floats) = (indent, indent, 0f32, 0f32);
        // What the unit and the line show while they are in the first line, if that differs: the
        // smallest width breaks after the first unit.
        let first = self.first_line(id, &c);
        let first = first.as_ref().map(|f| &*f.content);
        let (mut unit_first, mut line_first) = (first, first);
        for (i, p) in c.pieces.iter().enumerate() {
            let (mut w, mut trail) = (0.0, 0.0);
            // The same in the unit.
            let mut in_unit = None;
            match p.kind {
                ItemKind::Text => {
                    let size = |c: &InlineContent| {
                        let p = &c.pieces[i];
                        (c.width(p.start, p.end), c.width(p.ws, p.end))
                    };
                    (w, trail) = size(line_first.unwrap_or(&c));
                    if first.is_some() {
                        in_unit = Some(size(unit_first.unwrap_or(&c)));
                    }
                    preserved = preserves(&self.t[boxes[p.bx as usize]].style);
                    if p.emergency && !matches!(self.t[boxes[p.bx as usize]].style.text.overflow_wrap, OverflowWrap::BreakWord) {
                        for (i, g) in c.text[p.start as usize..p.ws as usize].grapheme_indices(true) {
                            let s = p.start + i as u32;
                            min = min.max(c.width(s, s + g.len() as u32));
                        }
                        (unit, unit_first) = (0.0, None);
                        line += w;
                        hang = trail;
                        max = max.max(line - hang);
                        continue;
                    }
                }
                ItemKind::Tab => w = self.tab_advance(&c, p.bx, &boxes, line),
                ItemKind::Open | ItemKind::Close => w = self.edge_width(boxes[p.bx as usize], p.kind == ItemKind::Open, None),
                ItemKind::Atomic => {
                    let (a, b) = self.contribution(boxes[p.bx as usize], h);
                    unit += a;
                    line += b;
                    hang = 0.0;
                    min = min.max(unit);
                    max = max.max(line);
                    if p.brk != Brk::No {
                        (unit, unit_first) = (soft, None);
                    }
                    continue;
                }
                ItemKind::Block => {
                    let (a, b) = self.contribution(boxes[p.bx as usize], h);
                    min = min.max(a);
                    max = max.max(b);
                    (unit, line, hang) = (soft, forced, 0.0);
                    (unit_first, line_first) = (None, None);
                    continue;
                }
                ItemKind::Float => {
                    let (a, b) = self.contribution(boxes[p.bx as usize], h);
                    min = min.max(a);
                    floats += b;
                    continue;
                }
                _ => {}
            }
            let (unit_w, unit_trail) = in_unit.unwrap_or((w, trail));
            unit += unit_w;
            line += w;
            if w > 0.0 {
                hang = trail;
            }
            min = min.max(unit - unit_trail);
            max = max.max(line - hang);
            if p.brk != Brk::No {
                (unit, unit_first) = (soft, None);
            }
            if preserved && (p.brk == Brk::Must || i + 1 == c.pieces.len()) {
                max = max.max(line);
            }
            if p.brk == Brk::Must {
                (line, hang, line_first) = (forced, 0.0, None);
            }
        }
        // Avoid wrapping from rounding when the result comes back as the available width.
        (min.min(max.max(min)), (max + floats).max(min))
    }

    /// Margin, border and padding at the start or end of an inline box.
    fn edge_width(&self, b: BoxId, open: bool, basis: Option<f32>) -> f32 {
        let s = &self.t[b].style;
        let left = open == (s.text.direction == Direction::Ltr);
        let basis = basis.unwrap_or(0.0);
        let (m, p, bw) = if left {
            (&s.layout.margin.left, &s.layout.padding.left, s.border.width.left)
        } else {
            (&s.layout.margin.right, &s.layout.padding.right, s.border.width.right)
        };
        m.resolve(basis).unwrap_or(0.0) + p.resolve(basis) + bw
    }

    fn tab_advance(&self, c: &InlineContent, bx: u32, boxes: &[BoxId], x: f32) -> f32 {
        let s = &self.t[boxes[bx as usize]].style;
        let space = c.fonts[bx as usize].as_ref().map_or(4.0, |f| f.metrics.space_width) + s.font.letter_spacing + s.font.word_spacing;
        let stop = match s.text.tab_size {
            TabSize::Spaces(n) => n * space,
            TabSize::Px(v) => v,
        };
        if stop <= 0.0 {
            return 0.0;
        }
        let next = ((x + space * 0.5) / stop).floor() * stop + stop;
        next - x
    }
}

/// Share the advance of a ligature between the characters it stands for.
fn spread_ligatures(text: &str, run: &ShapedRun, adv: &mut [f32]) {
    if run.glyphs.len() >= run.range.len() {
        return;
    }
    let mut starts: Vec<u32> = run.glyphs.iter().map(|g| g.cluster).collect();
    starts.sort_unstable();
    starts.dedup();
    starts.push(run.range.end as u32);
    for w in starts.windows(2) {
        let s = &text[w[0] as usize..w[1] as usize];
        if s.len() < 2 || s.chars().count() < 2 {
            continue;
        }
        let g: Vec<usize> = s.grapheme_indices(true).map(|g| g.0).collect();
        if g.len() > 1 {
            let each = adv[w[0] as usize] / g.len() as f32;
            for i in g {
                adv[w[0] as usize + i] = each;
            }
        }
    }
}

impl InlineContent {
    /// Does the paragraph at a byte offset run from right to left?
    fn rtl_at(&self, byte: u32) -> bool {
        let i = self.paragraphs.partition_point(|p| p.0 <= byte);
        self.paragraphs.get(i).or(self.paragraphs.last()).is_some_and(|p| p.1)
    }

    pub fn width(&self, a: u32, b: u32) -> f32 {
        self.pos[b as usize] - self.pos[a as usize]
    }

    /// DOM position for a byte offset: (inline box index, UTF-16 offset).
    pub fn to_dom(&self, bx: u32, byte: u32) -> u32 {
        let Ok(i) = self.maps.binary_search_by_key(&bx, |m| m.0) else { return 0 };
        let map = &self.maps[i].1;
        let k = map.partition_point(|s| s.text <= byte);
        if k == 0 {
            return map[0].dom;
        }
        let seg = map[k - 1];
        let n = self.text[seg.text as usize..byte as usize].encode_utf16().count() as u32;
        // Never run into the next segment's characters.
        map.get(k).map_or(seg.dom + n, |next| (seg.dom + n).min(next.dom))
    }

    /// Byte offset for a DOM offset in an inline box's text.
    pub fn byte_of_dom(&self, bx: u32, dom: u32) -> Option<u32> {
        let i = self.maps.binary_search_by_key(&bx, |m| m.0).ok()?;
        let map = &self.maps[i].1;
        let k = map.partition_point(|s| s.dom <= dom);
        if k == 0 {
            return Some(map[0].text);
        }
        let seg = map[k - 1];
        let limit = map.get(k).map_or_else(
            || self.items.iter().filter(|it| it.bx == bx).map(|it| it.end).max().unwrap_or(seg.text),
            |n| n.text,
        );
        let mut left = dom - seg.dom;
        let mut at = seg.text;
        for c in self.text[seg.text as usize..limit.max(seg.text) as usize].chars() {
            if left == 0 {
                break;
            }
            left = left.saturating_sub(c.len_utf16() as u32);
            at += c.len_utf8() as u32;
        }
        Some(at)
    }

    /// Horizontal offset of a byte position from the left edge of a text fragment.
    pub fn x_in(&self, f: &Frag, byte: u32) -> f32 {
        let FragKind::Text { start, end, rtl, extra, .. } = &f.kind else { return 0.0 };
        let b = byte.clamp(*start, *end);
        let mut x = self.width(*start, b);
        if *extra != 0.0 {
            x += extra * spaces(&self.text[*start as usize..b as usize]) as f32;
        }
        if *start == *end || self.text.as_bytes().get(*start as usize) == Some(&b'\t') {
            x = if b > *start { f.w } else { 0.0 };
        }
        if *rtl { f.w - x } else { x }
    }

    /// Byte offset closest to `x` in a text fragment.
    pub fn byte_at(&self, f: &Frag, x: f32) -> u32 {
        let FragKind::Text { start, end, .. } = &f.kind else { return 0 };
        let mut best = (*start, (self.x_in(f, *start) - x).abs());
        for (i, g) in self.text[*start as usize..*end as usize].grapheme_indices(true) {
            let b = *start + (i + g.len()) as u32;
            let d = (self.x_in(f, b) - x).abs();
            if d < best.1 {
                best = (b, d);
            }
        }
        best.0
    }
}

fn spaces(s: &str) -> usize {
    s.bytes().filter(|&b| b == b' ').count() + s.matches('\u{a0}').count()
}

// ---------------------------------------------------------------------------------------------
// Line layout

#[derive(Clone, Copy, PartialEq, Debug)]
struct Cur {
    p: usize,
    /// Byte offset inside the piece's range, or its start.
    off: u32,
}

#[derive(Clone, Copy)]
struct Atom {
    w: f32,
    h: f32,
    margin: Edges,
    /// Distance from the top border edge to the baseline.
    base: f32,
    /// Bottom margins of the content that collapse through the bottom of a block.
    trailing: Margins,
}

enum Fill {
    /// Line ends before this cursor.
    Done { end: Cur, w: f32 },
    /// A float that has not been placed yet; content so far is `w` wide.
    Float { p: usize, w: f32 },
}

/// How much of a cell an ellipsis leaves in sight.
#[derive(Clone, Copy, PartialEq)]
enum Shown {
    All,
    /// This part of the text, this wide.
    Part(u32, u32, f32),
    Nothing,
}

/// One entry of a line, in logical order.
#[derive(Clone, Copy)]
struct Cell {
    kind: ItemKind,
    bx: u32,
    start: u32,
    end: u32,
    w: f32,
    x: f32,
    level: u8,
    /// Added to every space for justified text.
    extra: f32,
    /// Edges at `Open`/`Close` really belong to this line.
    real: bool,
    shown: Shown,
}

/// Vertical metrics of a box on a line; `shift` moves its baseline down.
#[derive(Clone, Copy)]
struct Vert {
    asc: f32,
    desc: f32,
    top: f32,
    bottom: f32,
    shift: f32,
    size: f32,
    x_height: f32,
}

fn vert(m: &Metrics, style: &ComputedStyle, shift: f32) -> Vert {
    let (asc, desc) = (m.ascent.round(), m.descent.round());
    let lh = match style.font.line_height {
        LineHeight::Normal => asc + desc + m.line_gap,
        LineHeight::Number(n) => n * style.font.size,
        LineHeight::Px(v) => v,
    };
    let top = asc + ((lh - asc - desc) / 2.0).floor();
    Vert { asc, desc, top, bottom: lh - top, shift, size: style.font.size, x_height: m.x_height }
}

struct LineCtx<'c> {
    c: &'c InlineContent,
    /// Styles of the boxes on the first line, while that is being laid out.
    first: Option<&'c [Rc<ComputedStyle>]>,
    boxes: &'c [BoxId],
    atoms: Vec<Option<Atom>>,
    width: f32,
    /// Bottom of the lines so far, without the margin of a block that makes up the last one.
    y: f32,
    above: Margins,
    /// Nothing but margins so far, which collapse through the top of the container.
    at_top: bool,
}

impl LineCtx<'_> {
    /// Where the next line starts.
    fn here(&self) -> f32 {
        if self.at_top { self.y } else { self.y + self.above.resolve() }
    }
    fn style<'a>(&'a self, t: &'a crate::boxes::Tree, bx: u32) -> &'a ComputedStyle {
        self.first.map_or(&t[self.boxes[bx as usize]].style, |f| &f[bx as usize])
    }
}

impl Layouter<'_> {
    pub(crate) fn line_height(&mut self, style: &ComputedStyle) -> f32 {
        let f = self.font(style);
        let v = vert(&f.metrics, style, 0.0);
        v.top + v.bottom
    }

    /// First baseline of a line of text in this style.
    pub(crate) fn strut_baseline(&mut self, style: &ComputedStyle) -> f32 {
        let f = self.font(style);
        vert(&f.metrics, style, 0.0).top
    }

    /// Size and place of a list bullet, with Chrome's proportions.
    fn bullet_atom(&mut self, k: crate::boxes::Bullet, style: &ComputedStyle) -> Atom {
        use crate::boxes::Bullet;
        let ascent = self.font(style).metrics.ascent.round();
        let size = style.font.size;
        if matches!(k, Bullet::Closed | Bullet::Open) {
            let w = (size * 0.66).round();
            return Atom { w, h: w, margin: Edges { right: size * 0.4, ..Default::default() }, base: w, trailing: Margins::ZERO };
        }
        let third = (ascent * 2.0 / 3.0).floor();
        let w = ((third + 1.0) / 2.0).floor();
        let top = (3.0 * (ascent - third) / 2.0).floor();
        Atom { w, h: w, margin: Edges::default(), base: ascent - top, trailing: Margins::ZERO }
    }

    fn atom(&mut self, l: &mut LineCtx, bx: u32, h: Option<f32>, perform: bool) -> Atom {
        if let Some(a) = l.atoms[bx as usize] {
            return a;
        }
        let id = l.boxes[bx as usize];
        let style = self.t[id].style.clone();
        let block = !self.t[id].inline_level && !self.t[id].floats();
        if let Kind::Bullet(k) = self.t[id].kind {
            let mut a = self.bullet_atom(k, &style);
            // `list-style-position: inside`
            if self.t[self.t[id].parent].part != crate::boxes::Part::Marker && a.margin.right == 0.0 {
                a.margin.right = style.font.size + 1.0;
            }
            if perform {
                let d = &mut self.t[id].d;
                (d.w, d.h) = (a.w, a.h);
            }
            l.atoms[bx as usize] = Some(a);
            return a;
        }
        let margin = self.margins(&style, l.width);
        let avail = l.width - margin.w();
        let w = self.used_width(id, l.width, h, avail, block && self.fills_line(id));
        // Measuring alone gives no baseline for flex and grid containers, not even nested ones.
        let full = perform || !matches!(self.t[id].kind, Kind::Replaced(_) | Kind::Control(_));
        let out = self.sized(id, w, None, (l.width, h), full);
        let clipped = !matches!(style.layout.overflow_x, Overflow::Visible | Overflow::Clip) && matches!(self.t[id].kind, Kind::Block);
        let base = match self.t[id].kind {
            _ if clipped => None,
            Kind::Replaced(_) => None,
            Kind::Control(crate::controls::Control::Checkbox | crate::controls::Control::Radio | crate::controls::Control::Range) => Some(out.size.height),
            Kind::Block => out.baselines.last,
            _ => out.baselines.first,
        };
        let a = Atom { w, h: out.size.height, margin, base: base.unwrap_or(out.size.height + margin.bottom), trailing: out.bottom_margin };
        if perform {
            let d = &mut self.t[id].d;
            d.margin = margin;
        }
        l.atoms[bx as usize] = Some(a);
        a
    }

    /// Does the start or end edge of an inline box take part in making a line?
    fn edge_shows(&self, id: BoxId, start: bool, w: f32) -> bool {
        self.edge_width(id, start, Some(w)) != 0.0 || start && convert::border_edges(&self.t[id].style).w() > 0.0
    }

    /// Consume pieces from `from` until the line of width `avail` is full.
    #[allow(clippy::too_many_arguments)]
    fn fill(&mut self, l: &mut LineCtx, from: Cur, avail: f32, indent: f32, h: Option<f32>, perform: bool, placed: &[bool]) -> Fill {
        let c = l.c;
        let n = c.pieces.len();
        let mut w = indent;
        // Last place the line may end, and the width up to there.
        let mut last: Option<(Cur, f32)> = None;
        let mut i = from.p;
        while i < n {
            let p = &c.pieces[i];
            let start = if i == from.p { from.off.max(p.start) } else { p.start };
            // Closing edges cannot be separated from what they close.
            let tail = || {
                let mut t = 0.0;
                for q in &c.pieces[i + 1..] {
                    match q.kind {
                        ItemKind::Close => t += self.edge_width(l.boxes[q.bx as usize], false, Some(l.width)),
                        ItemKind::Control | ItemKind::Abs => {}
                        _ => break,
                    }
                }
                t
            };
            let (full, fits) = match p.kind {
                ItemKind::Text => (c.width(start, p.end), c.width(start, p.ws.max(start)) + tail()),
                ItemKind::Tab => {
                    let a = self.tab_advance(c, p.bx, l.boxes, w);
                    (a, if hangs(&self.t[l.boxes[p.bx as usize]].style) { 0.0 } else { a })
                }
                ItemKind::Newline => (0.0, 0.0),
                ItemKind::Open | ItemKind::Close => {
                    let e = self.edge_width(l.boxes[p.bx as usize], p.kind == ItemKind::Open, Some(l.width));
                    (e, 0.0)
                }
                ItemKind::Atomic => {
                    let t = tail();
                    let a = self.atom(l, p.bx, h, perform);
                    (a.w + a.margin.w(), a.w + a.margin.w() + t)
                }
                ItemKind::Block => {
                    let shows = |p: &Piece| match p.kind {
                        ItemKind::Open | ItemKind::Close => self.edge_shows(l.boxes[p.bx as usize], p.kind == ItemKind::Open, l.width),
                        ItemKind::Float | ItemKind::Abs | ItemKind::Control => false,
                        _ => true,
                    };
                    if c.pieces[from.p..i].iter().any(shows) {
                        return Fill::Done { end: Cur { p: i, off: 0 }, w };
                    }
                    (0.0, 0.0)
                }
                ItemKind::Float if !placed[i] => return Fill::Float { p: i, w },
                _ => (0.0, 0.0),
            };
            if w + fits > avail + EPS && fits > 0.0 {
                if p.emergency && p.kind == ItemKind::Text {
                    // Prefer the last regular opportunity, unless the word would not fit on any line.
                    if let Some((e, lw)) = last {
                        return Fill::Done { end: e, w: lw };
                    }
                    let mut at = start;
                    for (k, g) in c.text[start as usize..p.ws.max(start) as usize].grapheme_indices(true) {
                        let e = start + (k + g.len()) as u32;
                        if w + c.width(start, e) > avail + EPS && (at > start || w > indent) {
                            break;
                        }
                        at = e;
                    }
                    if at < p.ws {
                        return Fill::Done { end: Cur { p: i, off: at }, w: w + c.width(start, at) };
                    }
                } else if let Some((e, lw)) = last {
                    return Fill::Done { end: e, w: lw };
                }
            }
            w += full;
            i += 1;
            if p.brk != Brk::No {
                let must = p.brk == Brk::Must;
                // Trailing closing edges stay on this line, and what is positioned right after a word.
                while i < n && (c.pieces[i].kind == ItemKind::Close || c.pieces[i].kind == ItemKind::Abs && p.kind == ItemKind::Text) {
                    if c.pieces[i].kind == ItemKind::Abs {
                        i += 1;
                        continue;
                    }
                    if p.kind == ItemKind::Block && self.edge_shows(l.boxes[c.pieces[i].bx as usize], false, l.width) {
                        break;
                    }
                    w += self.edge_width(l.boxes[c.pieces[i].bx as usize], false, Some(l.width));
                    i += 1;
                }
                let end = Cur { p: i, off: 0 };
                if must {
                    return Fill::Done { end, w };
                }
                last = Some((end, w));
            }
        }
        Fill::Done { end: Cur { p: n, off: 0 }, w }
    }

    /// Lay out the inline content of a block container. Coordinates are relative to its
    /// content box, which sits at `(ox, oy)` in the block formatting context.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn inline_layout(&mut self, id: BoxId, width: f32, height: Option<f32>, perform: bool, bfc: &mut Bfc, ox: f32, oy: f32) -> InlineResult {
        let c = self.inline_content(id);
        let boxes = std::mem::take(&mut self.t[id].inline_boxes);
        let style = self.t[id].style.clone();
        let b = &self.t[id];
        let (border, padding) = self.frame(id, width);
        let at_top = !b.bfc_root() && border.top + padding.top == 0.0;
        let mut l = LineCtx { c: &c, first: None, boxes: &boxes, atoms: vec![None; boxes.len()], width, y: 0.0, above: Margins::ZERO, at_top };
        let has_floats = !bfc.is_empty() || c.pieces.iter().any(|p| p.kind == ItemKind::Float);
        let mut limit = width;
        if style.text.wrap_style == TextWrapStyle::Balance && !has_floats && !no_wrap(&style) {
            limit = self.balanced(&mut l, &style, width, height);
        }
        let clamp = style.misc.line_clamp.map(|n| n.max(1) as usize);
        // Lines beside blocks are in anonymous boxes.
        let owner = if self.t[id].part == Part::Anon && !self.t[id].item { self.t[self.t[id].parent].style.clone() } else { style.clone() };
        let ellipsis = owner.layout.overflow_x != Overflow::Visible && owner.misc.text_overflow != TextOverflow::Clip;
        let indent = style.text.indent.length.resolve(width);

        let mut lines = Lines::default();
        let mut cur = Cur { p: 0, off: 0 };
        let mut placed = vec![false; c.pieces.len()];
        let mut open: Vec<u32> = Vec::new();
        let (mut first_base, mut last_base) = (None, None);
        let strut_of = |me: &mut Self, style: &ComputedStyle| {
            let f = me.font(style);
            vert(&f.metrics, style, 0.0)
        };
        let mut strut = strut_of(self, &style);
        let mut first = None;
        if let Some(s) = self.t[id].first_line.clone() {
            self.t[id].inline_boxes = boxes.clone();
            first = self.first_line(id, &c);
            if first.is_some() {
                strut = strut_of(self, &s);
            }
        }
        if let Some(f) = &first {
            (l.c, l.first) = (&f.content, Some(&f.styles[..]));
            lines.first = Some(f.content.clone());
        }
        let n = c.pieces.len();
        let mut count = 0usize;
        let mut after_hard = false;
        let mut clamped_at = None;
        while cur.p < n {
            if count == 1 && l.first.take().is_some() {
                strut = strut_of(self, &style);
                if cur.off > 0 {
                    let bx = c.pieces[cur.p].bx;
                    cur.off = c.byte_of_dom(bx, l.c.to_dom(bx, cur.off)).unwrap_or(0);
                }
                l.c = &c;
            }
            let ti = &style.text.indent;
            let ind = if (count == 0 || ti.each_line && after_hard) != ti.hanging { indent } else { 0.0 };
            let (mut left, mut right);
            let mut later: Vec<usize> = Vec::new();
            let mut y = l.here();
            let end = loop {
                (left, right) = (0.0, limit);
                if has_floats {
                    let (a, b) = bfc.band(oy + y, strut.top + strut.bottom, ox, ox + width);
                    (left, right) = (a - ox, b - ox);
                }
                match self.fill(&mut l, cur, right - left, ind, height, perform, &placed) {
                    Fill::Done { end, w } => {
                        // Move below floats if not even the first unit fits beside them.
                        if has_floats && w > right - left + EPS && right - left < width - EPS
                            && let Some(ny) = bfc.next_bottom(oy + y)
                            && !self.breaks_inside(l.c, cur, end)
                        {
                            y = ny - oy;
                            (l.y, l.above, l.at_top) = (y, Margins::ZERO, false);
                            continue;
                        }
                        break end;
                    }
                    Fill::Float { p, w } => {
                        placed[p] = true;
                        let fid = boxes[c.pieces[p].bx as usize];
                        let fw = self.float_width(fid, width, height);
                        if w > ind && w + fw > right - left + EPS {
                            later.push(p);
                        } else {
                            self.place_float(fid, width, height, perform, bfc, ox, oy, y);
                        }
                    }
                }
            };
            let last_line = end.p >= n;
            let hard = last_line || end.off == 0 && end.p > 0 && c.pieces[..end.p].iter().rev().find(|p| p.kind != ItemKind::Close).is_some_and(|p| p.brk == Brk::Must);
            after_hard = hard;
            count += 1;
            let clamped = clamp == Some(count) && !last_line;
            let dots = if ellipsis { owner.misc.text_overflow.clone() } else { TextOverflow::Ellipsis };
            let cut = (clamped || ellipsis).then_some((clamped, dots));
            let r = self.line(id, &mut l, cur, end, &mut open, LineBox { y, left, right: if limit < width { width } else { right }, indent: ind, hard }, strut, height, perform, cut, &mut lines);
            if let Some(base) = r {
                first_base.get_or_insert(base);
                last_base = Some(base);
            } else {
                count -= 1;
            }
            let y = l.here();
            for p in later {
                let fid = boxes[c.pieces[p].bx as usize];
                self.place_float(fid, width, height, perform, bfc, ox, oy, y);
            }
            cur = end;
            if clamped {
                clamped_at = Some(end);
                if perform {
                    self.hide_rest(&mut l, end, &placed, y, height);
                }
                break;
            }
        }
        let y = l.y;
        let trailing = if l.at_top { Margins::ZERO } else { l.above };
        if perform {
            lines.h = match clamped_at {
                Some(from) => self.rest(id, &mut l, from, &mut open, strut, height),
                None => y,
            };
            lines.measure();
            // Inline boxes get the bounds of their fragments, for geometry queries and as
            // containing blocks.
            for (i, &b) in boxes.iter().enumerate() {
                if self.t[b].kind == Kind::Inline && self.t[b].in_flow() {
                    let r = lines.box_rects(i as u32).reduce(|a, b| a.union(&b));
                    let off = self.content_offset;
                    let rel = self.relative_offset(b, width, height);
                    let style = self.t[b].style.clone();
                    let d = &mut self.t[b].d;
                    let r = r.unwrap_or_default();
                    (d.x, d.y, d.w, d.h, d.rel) = (r.x + off.0, r.y + off.1, r.w, r.h, rel);
                    d.border = convert::border_edges(&style);
                    d.padding = convert::padding_edges(&style, width);
                }
            }
            self.t[id].d.lines = Some(Rc::new(lines));
        }
        self.t[id].inline_boxes = boxes;
        InlineResult { h: y, first_base, last_base, trailing }
    }

    /// Content after the last line of a clamped block is laid out, but out of sight.
    fn hide_rest(&mut self, l: &mut LineCtx, from: Cur, placed: &[bool], y: f32, h: Option<f32>) {
        for (i, p) in l.c.pieces.iter().enumerate().skip(from.p) {
            let Some(&b) = l.boxes.get(p.bx as usize) else { continue };
            match p.kind {
                ItemKind::Abs => self.static_position(b, 0.0, (y, y), l.width, false),
                ItemKind::Atomic | ItemKind::Block | ItemKind::Float if !placed[i] => {
                    self.atom(l, p.bx, h, true);
                    let y = self.content_offset.1 + y;
                    let d = &mut self.t[b].d;
                    (d.x, d.y, d.rel) = (-1e6, y, (0.0, 0.0));
                }
                _ => {}
            }
        }
    }

    /// Where the lines end that a clamped block hides. They can be scrolled to.
    fn rest(&mut self, id: BoxId, l: &mut LineCtx, mut cur: Cur, open: &mut Vec<u32>, strut: Vert, height: Option<f32>) -> f32 {
        let placed = vec![true; l.c.pieces.len()];
        while cur.p < placed.len()
            && let Fill::Done { end, .. } = self.fill(l, cur, l.width, 0.0, height, false, &placed)
        {
            let lb = LineBox { y: l.here(), left: 0.0, right: l.width, indent: 0.0, hard: false };
            self.line(id, l, cur, end, open, lb, strut, height, false, None, &mut Lines::default());
            cur = end;
        }
        l.y
    }

    /// Did the line already end at an ordinary opportunity inside the content?
    fn breaks_inside(&self, c: &InlineContent, from: Cur, end: Cur) -> bool {
        c.pieces[from.p..end.p].iter().filter(|p| p.brk != Brk::No).count() > 1
    }

    /// Narrowest width that keeps the number of lines, for `text-wrap: balance`.
    fn balanced(&mut self, l: &mut LineCtx, style: &ComputedStyle, width: f32, h: Option<f32>) -> f32 {
        let indent = style.text.indent.length.resolve(width);
        let mut count = |me: &mut Self, w: f32, max: usize| {
            let (mut cur, mut n) = (Cur { p: 0, off: 0 }, 0);
            let placed = vec![false; l.c.pieces.len()];
            while cur.p < l.c.pieces.len() && n <= max {
                let Fill::Done { end, .. } = me.fill(l, cur, w, if n == 0 { indent } else { 0.0 }, h, false, &placed) else { return usize::MAX };
                cur = end;
                n += 1;
            }
            n
        };
        let lines = count(self, width, 10);
        if !(2..=10).contains(&lines) {
            return width;
        }
        let (mut lo, mut hi) = (width / lines as f32 * 0.5, width);
        while hi - lo > 1.0 {
            let mid = (lo + hi) / 2.0;
            if count(self, mid, lines) <= lines { hi = mid } else { lo = mid }
        }
        hi
    }

    /// Position the content between two cursors and move on below it. Returns the baseline, or
    /// `None` for lines without content.
    #[allow(clippy::too_many_arguments)]
    fn line(&mut self, id: BoxId, l: &mut LineCtx, from: Cur, to: Cur, open: &mut Vec<u32>, lb: LineBox, strut: Vert, h: Option<f32>, perform: bool, cut: Option<(bool, TextOverflow)>, out: &mut Lines) -> Option<f32> {
        let c = l.c;
        let boxes = l.boxes;
        let mut cells: Vec<Cell> = Vec::new();
        let cell = |kind, bx, start, end, w, real| Cell { kind, bx, start, end, w, x: 0.0, level: 0, extra: 0.0, real, shown: Shown::All };
        for &b in open.iter() {
            cells.push(cell(ItemKind::Open, b, 0, 0, 0.0, false));
        }
        let mut visible = false;
        let mut ends_with_br = false;
        let mut block = false;
        let mut x = lb.indent;
        let rtl = c.rtl_at(from.off.max(c.pieces[from.p].start));
        let base_level = rtl as u8;
        let level_at = |b: u32| c.levels.as_ref().map_or(0, |l| l[b as usize].number());
        let mut last_byte = 0;
        for i in from.p..(to.p + (to.off > 0) as usize).min(c.pieces.len()) {
            let p = &c.pieces[i];
            let start = if i == from.p { from.off.max(p.start) } else { p.start };
            let end = if i == to.p && to.off > 0 { to.off } else { p.end };
            if end > start {
                last_byte = end;
            }
            match p.kind {
                ItemKind::Text => {
                    visible = true;
                    let w = c.width(start, end);
                    let lv = level_at(start);
                    match cells.last_mut() {
                        Some(q) if q.kind == ItemKind::Text && q.bx == p.bx && q.end == start && q.level == lv && c.levels.is_none() => {
                            q.end = end;
                            q.w += w;
                        }
                        _ if c.levels.is_some() => {
                            // Split at level changes.
                            let mut s = start;
                            while s < end {
                                let lv = level_at(s);
                                let e = (s..end).find(|&k| level_at(k) != lv).unwrap_or(end);
                                cells.push(Cell { level: lv, ..cell(ItemKind::Text, p.bx, s, e, c.width(s, e), true) });
                                s = e;
                            }
                        }
                        _ => cells.push(cell(ItemKind::Text, p.bx, start, end, w, true)),
                    }
                    x += w;
                }
                ItemKind::Tab => {
                    visible = true;
                    let w = self.tab_advance(c, p.bx, boxes, x);
                    cells.push(Cell { level: level_at(start), ..cell(ItemKind::Tab, p.bx, start, end, w, true) });
                    x += w;
                }
                ItemKind::Newline => {
                    visible = true;
                    ends_with_br = true;
                    cells.push(Cell { level: base_level, ..cell(ItemKind::Newline, p.bx, start, end, 0.0, true) });
                }
                ItemKind::Open => {
                    open.push(p.bx);
                    let w = self.edge_width(boxes[p.bx as usize], true, Some(l.width));
                    visible |= self.edge_shows(boxes[p.bx as usize], true, l.width);
                    cells.push(cell(ItemKind::Open, p.bx, start, start, w, true));
                    x += w;
                }
                ItemKind::Close => {
                    open.retain(|&b| b != p.bx);
                    let w = self.edge_width(boxes[p.bx as usize], false, Some(l.width));
                    visible |= self.edge_shows(boxes[p.bx as usize], false, l.width);
                    cells.push(cell(ItemKind::Close, p.bx, start, start, w, true));
                    x += w;
                }
                ItemKind::Atomic => {
                    visible = true;
                    let a = self.atom(l, p.bx, h, perform);
                    let w = a.w + a.margin.w();
                    cells.push(Cell { level: level_at(start), ..cell(ItemKind::Atomic, p.bx, start, end, w, true) });
                    x += w;
                }
                ItemKind::Block => {
                    block = true;
                    let a = self.atom(l, p.bx, h, perform);
                    cells.push(cell(ItemKind::Block, p.bx, start, end, a.w + a.margin.w(), true));
                }
                ItemKind::Abs => cells.push(Cell { level: base_level, ..cell(ItemKind::Abs, p.bx, start, end, 0.0, true) }),
                ItemKind::Float | ItemKind::Control => {}
            }
        }
        if block && !visible {
            return self.block_line(l, &cells, lb, h, perform, out);
        }
        if !visible {
            // Nothing to show, but positioned boxes still need their static position.
            if perform {
                let x = empty_line(&self.t[id].style, lb.left + lb.indent, lb.right);
                for q in cells.iter().filter(|q| q.kind == ItemKind::Abs) {
                    self.static_position(boxes[q.bx as usize], x, (lb.y, lb.y), l.width, rtl);
                }
            }
            return None;
        }

        // Spaces at the end of the line hang.
        let mut hang = 0.0;
        // They only do before a forced break if there is no room for them.
        let mut may_fit = false;
        // Where they start.
        let mut solid = u32::MAX;
        let mut split = None;
        for (i, q) in cells.iter_mut().enumerate().rev() {
            match q.kind {
                ItemKind::Close | ItemKind::Open | ItemKind::Abs | ItemKind::Newline => continue,
                ItemKind::Text => {
                    let s = &self.t[boxes[q.bx as usize]].style;
                    if !hangs(s) {
                        break;
                    }
                    let trimmed = |end: u32, f: fn(char) -> bool| q.start + c.text[q.start as usize..end as usize].trim_end_matches(f).len() as u32;
                    if preserves(s) {
                        may_fit = lb.hard;
                    } else {
                        let end = trimmed(q.end, |c| c == ' ');
                        q.w -= c.width(end, q.end);
                        q.end = end;
                    }
                    solid = trimmed(q.end, is_space);
                    hang += c.width(solid, q.end);
                    if solid > q.start {
                        if solid < q.end && q.level != base_level {
                            split = Some(i);
                        }
                        break;
                    }
                    q.level = base_level;
                }
                _ => break,
            }
        }
        if let Some(i) = split {
            let q = &mut cells[i];
            let w = c.width(solid, q.end);
            let rest = Cell { level: base_level, ..cell(ItemKind::Text, q.bx, solid, q.end, w, true) };
            q.end = solid;
            q.w -= w;
            cells.insert(i + 1, rest);
        }
        for &b in open.iter().rev() {
            cells.push(cell(ItemKind::Close, b, 0, 0, 0.0, false));
        }

        // Vertical metrics.
        let (mut asc, mut desc) = (strut.top, strut.bottom);
        let mut stack: Vec<(u32, Vert)> = vec![(NONE, strut)];
        let mut verts: Vec<Vert> = Vec::with_capacity(cells.len());
        // Boxes aligned to the line's own top or bottom wait until its height is known.
        let mut deferred: Vec<(usize, f32)> = Vec::new();
        for (i, q) in cells.iter().enumerate() {
            let parent = stack.last().unwrap().1;
            let v = match q.kind {
                ItemKind::Open => {
                    let s = l.style(self.t, q.bx);
                    let f = c.fonts[q.bx as usize].as_ref().unwrap();
                    let mut v = vert(&f.metrics, s, 0.0);
                    match align_shift(&s.layout.vertical_align, &parent, v.top, v.bottom, v.top + v.bottom) {
                        Some(sh) => {
                            v.shift = sh;
                            asc = asc.max(v.top - sh);
                            desc = desc.max(v.bottom + sh);
                        }
                        None => deferred.push((i, v.top + v.bottom)),
                    }
                    stack.push((q.bx, v));
                    v
                }
                ItemKind::Close => stack.pop().unwrap().1,
                ItemKind::Atomic => {
                    let a = l.atoms[q.bx as usize].unwrap();
                    let top = a.margin.top + a.base;
                    let bottom = a.h + a.margin.bottom - a.base;
                    let s = &self.t[boxes[q.bx as usize]].style;
                    let mut v = Vert { asc: a.base, desc: a.h - a.base, top, bottom, shift: 0.0, size: 0.0, x_height: 0.0 };
                    match align_shift(&s.layout.vertical_align, &parent, top, bottom, top + bottom) {
                        Some(sh) => {
                            v.shift = sh;
                            asc = asc.max(top - sh);
                            desc = desc.max(bottom + sh);
                        }
                        None => deferred.push((i, top + bottom)),
                    }
                    v
                }
                ItemKind::Text => {
                    // Fallback fonts make `normal` line heights grow.
                    if parent_normal(l.style(self.t, q.bx)) {
                        for r in c.runs_in(q.start, q.end) {
                            if Some(r.font.id) != c.fonts[q.bx as usize].as_ref().and_then(|f| f.primary()).map(|f| f.id) {
                                let m = r.font.metrics(r.size);
                                asc = asc.max(m.ascent.round() - parent.shift);
                                desc = desc.max(m.descent.round() + parent.shift);
                            }
                        }
                    }
                    parent
                }
                _ => parent,
            };
            verts.push(v);
        }
        for (i, dh) in deferred {
            let q = &cells[i];
            let s = &self.t[boxes[q.bx as usize]].style;
            let v = &mut verts[i];
            if s.layout.vertical_align == VerticalAlign::Bottom {
                asc = asc.max(dh - desc);
                v.shift = desc - v.bottom;
            } else {
                desc = desc.max(dh - asc);
                v.shift = v.top - asc;
            }
            if q.kind == ItemKind::Open {
                // Text directly inside moves along.
                let sh = v.shift;
                let mut depth = 0;
                for (k, r) in cells.iter().enumerate().skip(i + 1) {
                    match r.kind {
                        ItemKind::Open => depth += 1,
                        ItemKind::Close if depth == 0 => {
                            verts[k].shift = sh;
                            break;
                        }
                        ItemKind::Close => depth -= 1,
                        _ => {}
                    }
                    verts[k].shift += sh;
                }
            }
        }
        let height = asc + desc;
        (l.y, l.above, l.at_top) = (lb.y + height, Margins::ZERO, false);
        let base = lb.y + asc;
        if !perform {
            return Some(base);
        }

        // Horizontal positions.
        let mut hyphen = None;
        if !lb.hard
            && let Some(q) = cells.iter().rev().find(|q| !matches!(q.kind, ItemKind::Close | ItemKind::Abs))
            && q.kind == ItemKind::Text
            && c.text[..q.end as usize].ends_with('\u{ad}')
        {
            let set = c.fonts[q.bx as usize].clone().unwrap();
            let sign = match &l.style(self.t, q.bx).text.hyphenate_character {
                HyphenateCharacter::String(s) => s,
                HyphenateCharacter::Auto if set.primary().is_some_and(|f| f.has_char('\u{2010}')) => "\u{2010}",
                HyphenateCharacter::Auto => "-",
            };
            hyphen = Some((q.bx, nw_gfx::shape_line(self.fonts, &set, sign, Some(false))));
        }
        let style = self.t[id].style.clone();
        let avail = lb.right - lb.left - lb.indent;
        let total: f32 = cells.iter().map(|q| q.w).sum::<f32>() + hyphen.as_ref().map_or(0.0, |h| h.1.1);
        if may_fit {
            hang = (total - avail).clamp(0.0, hang.max(0.0));
        }
        let total = total - hang;
        let space = avail - total;
        let offset = match line_align(&style, lb.hard, rtl) {
            Align::Justify if space > 0.0 => {
                // What comes before a tab must not move it.
                let from = cells.iter().rposition(|q| q.kind == ItemKind::Tab).map_or(0, |i| i + 1);
                let counts = |q: &Cell| if q.kind == ItemKind::Text { spaces(&c.text[q.start as usize..q.end.min(solid).max(q.start) as usize]) } else { 0 };
                let n: usize = cells[from..].iter().map(counts).sum();
                if n > 0 {
                    for q in &mut cells[from..] {
                        q.extra = space / n as f32;
                        q.w += q.extra * counts(q) as f32;
                    }
                    0.0
                } else if lb.hard && !cells.iter().any(|q| q.kind == ItemKind::Text) {
                    // With only inline boxes there is no text to justify.
                    space / 2.0
                } else if rtl {
                    space
                } else {
                    0.0
                }
            }
            Align::Justify if rtl => space,
            Align::Justify | Align::Left => 0.0,
            Align::Right => space,
            Align::Center => space / 2.0,
        };
        // Overflowing lines start at the start edge.
        let offset = if space < 0.0 { if rtl { space } else { 0.0 } } else { offset };
        let indent = if rtl { 0.0 } else { lb.indent };
        let order = visual_order(&mut cells, c, base_level);
        let x0 = lb.left + indent + offset;
        let hyphen_w = hyphen.as_ref().map_or(0.0, |h| h.1.1);
        let mut x = if rtl { x0 - hang + hyphen_w } else { x0 };
        for &i in &order {
            cells[i].x = x;
            x += cells[i].w;
        }
        let x1 = if rtl { x } else { x - hang + hyphen_w };

        // Ellipsis: everything past the cut disappears, except the first character or box.
        let mut dots = None;
        if let Some((force, mark)) = cut
            && (force || total + lb.indent > lb.right - lb.left + 0.5)
        {
            let set = self.font(&style);
            let mark = match &mark {
                TextOverflow::String(s) => {
                    let breaks = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
                    s.split(breaks).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
                }
                _ => "\u{2026}".to_string(),
            };
            let shaped = nw_gfx::shape_line(self.fonts, &set, &mark, Some(false));
            // Room for the cells, from the side where lines start.
            let room = (lb.right - lb.left - shaped.1).max(0.0);
            let far = |q: &Cell, w: f32| if rtl { lb.right - (q.x + q.w - w) } else { q.x + w - lb.left };
            let mut at = lb.indent;
            let mut first = true;
            for q in cells.iter_mut() {
                let content = matches!(q.kind, ItemKind::Text | ItemKind::Atomic) && std::mem::replace(&mut first, false);
                if far(q, q.w) <= room + EPS || content && q.kind == ItemKind::Atomic {
                    at = at.max(far(q, q.w));
                } else if q.kind == ItemKind::Text && (content || far(q, 0.0) < room) {
                    // Text that runs against the line loses its beginning.
                    let forward = (q.level % 2 == 1) == rtl;
                    let part = |n: u32| if forward { (q.start, q.start + n) } else { (q.end - n, q.end) };
                    let text = &c.text[q.start as usize..q.end as usize];
                    let mut len = 0;
                    let mut fits = |g: &str| {
                        let (a, b) = part(len + g.len() as u32);
                        let ok = far(q, c.width(a, b)) <= room + EPS || content && len == 0;
                        len += if ok { g.len() as u32 } else { 0 };
                        ok
                    };
                    let mut graphemes = text.graphemes(true);
                    while if forward { graphemes.next() } else { graphemes.next_back() }.is_some_and(&mut fits) {}
                    // No space next to the dots.
                    let (a, b) = part(len);
                    let kept = &c.text[a as usize..b as usize];
                    let kept = if forward { kept.trim_end_matches(' ') } else { kept.trim_start_matches(' ') };
                    let (a, b) = part(kept.len() as u32);
                    let w = c.width(a, b);
                    at = at.max(far(q, w));
                    q.shown = Shown::Part(a, b, w);
                } else {
                    q.shown = Shown::Nothing;
                }
            }
            dots = Some((if rtl { lb.right - at - shaped.1 } else { lb.left + at }, shaped));
        }

        // Fragments: boxes first so that their backgrounds are below their content.
        let ff = out.frags.len() as u32;
        let mut stack: Vec<(usize, f32, f32, bool)> = Vec::new();
        for (i, q) in cells.iter().enumerate() {
            match q.kind {
                ItemKind::Open => {
                    let slot = out.frags.len();
                    out.frags.push(Frag { kind: FragKind::Box { first: q.real, last: false }, bx: q.bx, x: 0.0, y: 0.0, w: 0.0, h: 0.0, base: 0.0 });
                    let s = &self.t[boxes[q.bx as usize]].style;
                    let ltr = s.text.direction == Direction::Ltr;
                    let m = if ltr { &s.layout.margin.left } else { &s.layout.margin.right };
                    let m = if q.real { m.resolve(l.width).unwrap_or(0.0) } else { 0.0 };
                    let (a, b) = if ltr || c.levels.is_none() { (q.x + m, q.x + q.w) } else { (q.x, q.x + q.w - m) };
                    stack.push((slot, a.min(b), a.max(b), q.real));
                }
                ItemKind::Close => {
                    let (slot, mut a, mut b, _) = stack.pop().unwrap();
                    let s = &self.t[boxes[q.bx as usize]].style;
                    let ltr = s.text.direction == Direction::Ltr;
                    let m = if ltr { &s.layout.margin.right } else { &s.layout.margin.left };
                    let m = if q.real { m.resolve(l.width).unwrap_or(0.0) } else { 0.0 };
                    let (p, r) = if ltr || c.levels.is_none() { (q.x, q.x + q.w - m) } else { (q.x + m, q.x + q.w) };
                    a = a.min(p);
                    b = b.max(r);
                    let pad = convert::padding_edges(s, l.width);
                    let bw = convert::border_edges(s);
                    let v = verts[i];
                    let f = &mut out.frags[slot];
                    let top = base + v.shift - v.asc - pad.top - bw.top;
                    (f.x, f.w, f.y) = (a, b - a, top);
                    f.h = v.asc + v.desc + pad.h() + bw.h();
                    f.base = base + v.shift;
                    if let FragKind::Box { last, .. } = &mut f.kind {
                        *last = q.real;
                    }
                    if let Some(p) = stack.last_mut() {
                        p.1 = p.1.min(a);
                        p.2 = p.2.max(b);
                    }
                    continue;
                }
                ItemKind::Text | ItemKind::Tab | ItemKind::Newline if q.shown != Shown::Nothing => {
                    let v = verts[i];
                    let (y, h, fb) = (base + v.shift - v.asc, v.asc + v.desc, base + v.shift);
                    if q.kind != ItemKind::Text {
                        out.frags.push(Frag {
                            kind: FragKind::Text { start: q.start, end: q.end, run: None, rtl: q.level % 2 == 1, extra: 0.0 },
                            bx: q.bx, x: q.x, y, w: q.w, h, base: fb,
                        });
                    } else {
                        let (start, end, w) = if let Shown::Part(start, end, w) = q.shown { (start, end, w) } else { (q.start, q.end, q.w) };
                        let x = if rtl { q.x + q.w - w } else { q.x };
                        c.text_frags(&Cell { start, end, w, x, ..*q }, y, h, fb, out);
                    }
                }
                ItemKind::Atomic if q.shown != Shown::Nothing => {
                    let a = l.atoms[q.bx as usize].unwrap();
                    let v = verts[i];
                    let (ax, ay) = (q.x + a.margin.left, base + v.shift - a.base);
                    let b = boxes[q.bx as usize];
                    let off = self.content_offset;
                    let rel = self.relative_offset(b, l.width, h);
                    let d = &mut self.t[b].d;
                    (d.x, d.y, d.rel) = (off.0 + ax, off.1 + ay, rel);
                    out.frags.push(Frag { kind: FragKind::Atomic, bx: q.bx, x: ax, y: ay, w: a.w, h: a.h, base: base + v.shift });
                }
                ItemKind::Atomic => {
                    // Hidden by the ellipsis.
                    let b = boxes[q.bx as usize];
                    let y = self.content_offset.1 + lb.y;
                    let d = &mut self.t[b].d;
                    (d.x, d.y, d.rel) = (-1e6, y, (0.0, 0.0));
                }
                ItemKind::Abs => self.static_position(boxes[q.bx as usize], q.x, (lb.y, lb.y + height), l.width, rtl),
                _ => {}
            }
            if !matches!(q.kind, ItemKind::Open)
                && let Some(p) = stack.last_mut()
            {
                p.1 = p.1.min(q.x);
                p.2 = p.2.max(q.x + q.w.max(0.0));
            }
        }
        let mut extra_run = |bx: u32, runs: Vec<Arc<GlyphRun>>, x: f32, w: f32, v: Vert| {
            for r in runs {
                out.frags.push(Frag {
                    kind: FragKind::Text { start: last_byte, end: last_byte, run: Some(r), rtl: false, extra: 0.0 },
                    bx, x, y: base + v.shift - v.asc, w, h: v.asc + v.desc, base: base + v.shift,
                });
            }
        };
        if let Some((x, (runs, w))) = dots {
            extra_run(NONE, runs, x, w, strut);
        } else if let Some((bx, (runs, w))) = hyphen {
            extra_run(bx, runs, if rtl { x0 } else { x1 - w }, w, strut);
        }
        let _ = ends_with_br;
        out.lines.push(Line { y: lb.y, h: height, x0, x1, frags: ff..out.frags.len() as u32 });
        Some(base)
    }

    /// A line holding a block-level box.
    fn block_line(&mut self, l: &mut LineCtx, cells: &[Cell], lb: LineBox, h: Option<f32>, perform: bool, out: &mut Lines) -> Option<f32> {
        let q = cells.iter().find(|q| q.kind == ItemKind::Block).unwrap();
        let a = l.atoms[q.bx as usize].unwrap();
        // Vertical margins of neighbouring blocks collapse.
        let (lead, through) = self.leading(l.boxes[q.bx as usize], l.width);
        l.above = l.above.collapse_with_set(lead);
        let y = l.here();
        let base = y + a.base;
        let empty = through && a.h == 0.0;
        if !empty {
            (l.y, l.above, l.at_top) = (y + a.h, a.trailing.collapse_with_margin(a.margin.bottom), false);
        }
        if perform {
            let b = l.boxes[q.bx as usize];
            let style = self.t[b].style.clone();
            let free = l.width - a.w - a.margin.w();
            let auto = (style.layout.margin.left.is_auto(), style.layout.margin.right.is_auto());
            let dx = match auto {
                (true, true) => free / 2.0,
                (true, false) => free,
                _ => 0.0,
            }
            .max(0.0);
            let x = a.margin.left + dx;
            let off = self.content_offset;
            let rel = self.relative_offset(b, l.width, h);
            let d = &mut self.t[b].d;
            (d.x, d.y, d.rel) = (off.0 + x, off.1 + y, rel);
            for o in cells.iter().filter(|q| q.kind == ItemKind::Abs) {
                self.static_position(l.boxes[o.bx as usize], lb.left, (lb.y, lb.y), l.width, false);
            }
            let ff = out.frags.len() as u32;
            for o in cells.iter().filter(|q| q.kind == ItemKind::Open) {
                // The line is as wide as the block around, whatever the margins of the one in it.
                out.frags.push(Frag { kind: FragKind::Around, bx: o.bx, x: 0.0, y, w: l.width, h: a.h, base });
            }
            out.frags.push(Frag { kind: FragKind::Atomic, bx: q.bx, x, y, w: a.w, h: a.h, base });
            out.lines.push(Line { y, h: a.h, x0: x, x1: x + a.w, frags: ff..out.frags.len() as u32 });
        }
        (!empty).then_some(base)
    }

    fn static_position(&mut self, b: BoxId, x: f32, (top, bottom): (f32, f32), width: f32, rtl: bool) {
        let off = self.content_offset;
        // Blocks would have started a new line below; inline boxes continue the current one.
        let (x0, x1, y) = if self.t[b].style.layout.was_inline { (x, x, top) } else { (0.0, width, bottom) };
        let d = &mut self.t[b].d;
        d.static_x = StaticAxis { start: off.0 + x0, end: off.0 + x1, align: if rtl { StaticAlign::End } else { StaticAlign::Start } };
        d.static_y = StaticAxis { start: off.1 + y, end: off.1 + y, align: StaticAlign::Start };
    }
}

#[derive(Clone, Copy)]
struct LineBox {
    y: f32,
    left: f32,
    right: f32,
    indent: f32,
    /// Last line, or ended by a forced break.
    hard: bool,
}

#[derive(PartialEq, Clone, Copy)]
enum Align {
    Left,
    Right,
    Center,
    Justify,
}

fn line_align(s: &ComputedStyle, hard: bool, rtl: bool) -> Align {
    let (start, end) = if rtl { (Align::Right, Align::Left) } else { (Align::Left, Align::Right) };
    let a = match s.text.align {
        TextAlign::Start | TextAlign::MatchParent => start,
        TextAlign::End => end,
        TextAlign::Left | TextAlign::WebkitLeft => Align::Left,
        TextAlign::Right | TextAlign::WebkitRight => Align::Right,
        TextAlign::Center | TextAlign::WebkitCenter => Align::Center,
        TextAlign::Justify | TextAlign::JustifyAll => Align::Justify,
    };
    if !hard {
        return a;
    }
    let last = if s.text.align_last == TextAlignLast::MatchParent { s.text.matched_align_last } else { s.text.align_last };
    match last {
        TextAlignLast::Auto if s.text.align == TextAlign::Justify => start,
        TextAlignLast::Auto | TextAlignLast::MatchParent => a,
        TextAlignLast::Start => start,
        TextAlignLast::End => end,
        TextAlignLast::Left => Align::Left,
        TextAlignLast::Right => Align::Right,
        TextAlignLast::Center => Align::Center,
        TextAlignLast::Justify => Align::Justify,
    }
}

/// Where an empty line in this block starts.
pub(crate) fn empty_line(s: &ComputedStyle, left: f32, right: f32) -> f32 {
    let rtl = s.text.direction == Direction::Rtl;
    match line_align(s, true, rtl) {
        Align::Center => (left + right) / 2.0,
        Align::Right => right,
        Align::Justify if rtl => right,
        _ => left,
    }
}

fn parent_normal(s: &ComputedStyle) -> bool {
    s.font.line_height == LineHeight::Normal
}

/// Baseline shift for `vertical-align`, `None` for line-relative values.
fn align_shift(a: &VerticalAlign, p: &Vert, top: f32, bottom: f32, lh: f32) -> Option<f32> {
    Some(match a {
        VerticalAlign::Baseline => p.shift,
        VerticalAlign::Sub => p.shift + (p.size / 5.0 + 1.0).floor(),
        VerticalAlign::Super => p.shift - (p.size / 3.0 + 1.0).floor(),
        VerticalAlign::TextTop => p.shift - p.asc + top,
        VerticalAlign::TextBottom => p.shift + p.desc - bottom,
        VerticalAlign::Middle => p.shift - p.x_height / 2.0 + (top - bottom) / 2.0,
        VerticalAlign::Length(l) => p.shift - l.resolve(lh),
        VerticalAlign::Top | VerticalAlign::Bottom => return None,
    })
}

/// Bidi reordering (rule L2) over the cells of a line.
fn visual_order(cells: &mut [Cell], c: &InlineContent, base: u8) -> Vec<usize> {
    let mut order: Vec<usize> = (0..cells.len()).collect();
    if c.levels.is_none() {
        return order;
    }
    // Box edges go with the content they enclose.
    for i in (0..cells.len()).rev() {
        if cells[i].kind == ItemKind::Open {
            cells[i].level = cells.get(i + 1).map_or(base, |n| n.level);
        }
    }
    for i in 0..cells.len() {
        if cells[i].kind == ItemKind::Close {
            cells[i].level = if i > 0 { cells[i - 1].level } else { base };
        }
    }
    let max = cells.iter().map(|q| q.level).max().unwrap_or(0);
    let min_odd = cells.iter().map(|q| q.level).filter(|l| l % 2 == 1).min().unwrap_or(max + 1);
    for lv in (min_odd..=max).rev() {
        let mut i = 0;
        while i < order.len() {
            if cells[order[i]].level < lv {
                i += 1;
                continue;
            }
            let s = i;
            while i < order.len() && cells[order[i]].level >= lv {
                i += 1;
            }
            order[s..i].reverse();
        }
    }
    order
}

impl InlineContent {
    /// Shaped runs overlapping a byte range.
    fn runs_in(&self, start: u32, end: u32) -> &[ShapedRun] {
        let a = self.runs.partition_point(|r| r.range.end as u32 <= start);
        let b = self.runs.partition_point(|r| (r.range.start as u32) < end);
        &self.runs[a..b.max(a)]
    }

    /// Turn a text cell into paintable fragments, one per shaped run.
    fn text_frags(&self, q: &Cell, y: f32, h: f32, base: f32, out: &mut Lines) {
        let (rtl, extra) = (q.level % 2 == 1, q.extra);
        let runs = self.runs_in(q.start, q.end);
        let mut x = q.x;
        if runs.is_empty() || q.start == q.end {
            out.frags.push(Frag { kind: FragKind::Text { start: q.start, end: q.end, run: None, rtl, extra }, bx: q.bx, x, y, w: q.w, h, base });
            return;
        }
        let mut each = |r: &ShapedRun| {
            let (s, e) = (q.start.max(r.range.start as u32), q.end.min(r.range.end as u32));
            let g = &r.glyphs;
            // Clusters are monotonic within a run.
            let (a, b) = if r.rtl {
                (g.partition_point(|g| g.cluster >= e), g.partition_point(|g| g.cluster >= s))
            } else {
                (g.partition_point(|g| g.cluster < s), g.partition_point(|g| g.cluster < e))
            };
            let mut gx = 0.0;
            let mut glyphs = Vec::with_capacity(b - a);
            for g in &g[a..b.max(a)] {
                let space = extra != 0.0 && (self.text.as_bytes()[g.cluster as usize] == b' ' || self.text[g.cluster as usize..].starts_with('\u{a0}'));
                if rtl && space {
                    gx += extra;
                }
                glyphs.push(PosGlyph { id: g.id, x: gx + g.dx, y: g.dy });
                gx += g.advance;
                if !rtl && space {
                    gx += extra;
                }
            }
            let run = (!glyphs.is_empty()).then(|| Arc::new(GlyphRun { font: r.font.clone(), size: r.size, glyphs }));
            out.frags.push(Frag { kind: FragKind::Text { start: s, end: e, run, rtl, extra }, bx: q.bx, x, y, w: gx, h, base });
            x += gx;
        };
        if rtl { runs.iter().rev().for_each(&mut each) } else { runs.iter().for_each(&mut each) }
    }
}
