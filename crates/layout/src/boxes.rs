//! The box tree: an arena that lives as long as the page. Every layout rebuilds the boxes on the
//! way to whatever the DOM marked dirty and takes the other subtrees over as they are. Expensive
//! results (sizes, shaped text, lines) also move from old to new boxes that turn out the same.

use crate::controls::Control;
use crate::counters::Counters;
use crate::inline::{FirstLine, InlineContent, Lines};
use crate::table::{Grid, TableInfo};
use nw_dom::style::{ComputedStyle, FlexGridStyle};
use nw_dom::values::*;
use nw_dom::{Document, Element, ElementState, NodeFlags, NodeId, NodeKind, PseudoElement, StyleEngine};
use nw_gfx::Rect;
use rustc_hash::FxHashMap;
use std::cell::OnceCell;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub(crate) struct BoxId(pub u32);

impl BoxId {
    pub const ROOT: BoxId = BoxId(0);
    pub fn ix(self) -> usize {
        self.0 as usize
    }
}

/// Which part of its node a box stands for.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Part {
    Main,
    Before,
    After,
    Marker,
    Backdrop,
    /// Text inside a form control: value, label or placeholder.
    Value,
    Placeholder,
    /// `::first-letter`
    Letter,
    Anon,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Bullet {
    Disc,
    Circle,
    Square,
    Closed,
    Open,
}

#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Replaced {
    /// `<img>`, or generated content. The url as written, and pixels per CSS pixel if CSS
    /// tells them.
    Image(Rc<str>, f32),
    /// Pixels supplied per node: `<canvas>`, `<video>`.
    Node,
    /// Inline `<svg>`.
    Svg,
    /// `<iframe>` and friends: an empty box.
    Frame,
}

#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Kind {
    Block,
    Flex,
    Grid,
    Table,
    RowGroup,
    Row,
    Cell,
    ColGroup,
    Col,
    Caption,
    Inline,
    Text(Rc<str>),
    Br,
    Bullet(Bullet),
    Replaced(Replaced),
    Control(Control),
}

impl Kind {
    fn same(&self, o: &Kind) -> bool {
        self == o
    }
    fn tag(&self) -> std::mem::Discriminant<Kind> {
        std::mem::discriminant(self)
    }
}

/// Where an out-of-flow box would have been, relative to its parent box.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(crate) struct StaticAxis {
    pub start: f32,
    pub end: f32,
    pub align: StaticAlign,
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(crate) enum StaticAlign {
    #[default]
    Start,
    Center,
    End,
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(crate) struct Edges {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Edges {
    pub fn w(&self) -> f32 {
        self.left + self.right
    }
    pub fn h(&self) -> f32 {
        self.top + self.bottom
    }
    pub fn plus(&self, o: &Edges) -> Edges {
        Edges { top: self.top + o.top, right: self.right + o.right, bottom: self.bottom + o.bottom, left: self.left + o.left }
    }
}

/// Everything layout computes for a box. Moved between trees when a subtree is unchanged.
#[derive(Default)]
pub(crate) struct Data {
    /// Border box, relative to the border box of `LBox::container`.
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Offset from `position: relative`.
    pub rel: (f32, f32),
    pub border: Edges,
    pub padding: Edges,
    pub margin: Edges,
    pub static_x: StaticAxis,
    pub static_y: StaticAxis,
    /// First baseline from the top border edge.
    pub baseline: Option<f32>,
    /// Size of the scrollable overflow area, measured from the padding box origin.
    pub scroll_w: f32,
    pub scroll_h: f32,
    /// Ink and content overflow, relative to the border box.
    pub overflow: Rect,
    /// Offset applied to the content for vertical centering or cell alignment.
    pub shift: f32,
    /// `overflow`, `scroll_w` and `scroll_h` of the box and all it contains are up to date.
    pub settled: bool,
    /// Holds a positioned box that `overflow` does not cover, because its place depends on
    /// something further up.
    pub escapes: bool,
    pub content: Option<Rc<InlineContent>>,
    /// The same in the style of `LBox::first_line`.
    pub first: Option<Rc<FirstLine>>,
    pub lines: Option<Rc<Lines>>,
    pub table: Option<Rc<TableInfo>>,
    /// Tracks and lines of a grid container.
    pub grid: Option<Box<taffy::DetailedGridInfo<Rc<str>>>>,
    pub cache: crate::cache::Cache,
}

const NEW: u32 = u32::MAX;
const FREE: u32 = 0;

bitflags::bitflags! {
    /// Reasons why boxes can be out of date though their nodes did not change.
    #[derive(Clone, Copy, Default, PartialEq, Debug)]
    struct Marks: u8 {
        /// Shows counters or quotes.
        const READS = 1;
        /// Changes them.
        const WRITES = 2;
        /// Depends on a picture that may still arrive or change its size.
        const VOLATILE = 4;
        /// Holds the first letter or line of an element further up that styles it.
        const FIRST = 8;
    }
}

bitflags::bitflags! {
    /// Answers about the style of a box that every pass over the tree asks for.
    #[derive(Clone, Copy, Default, PartialEq, Debug)]
    pub(crate) struct Is: u16 {
        /// The others are valid.
        const KNOWN = 1;
        const ABSPOS = 2;
        const FLOATS = 4;
        const FIXED = 8;
        const POSITIONED = 16;
        const HOLDS_FIXED = 32;
        const CLIPS_X = 64;
        const CLIPS_Y = 128;
        const SCROLLS = 256;
        const STACKING = 512;
        const STICKY = 1024;
        const TRANSFORMED = 2048;
        const CLIP_PATH = 4096;
        /// `background-clip: text`
        const TEXT_BG = 8192;
        /// `transform-style: preserve-3d`, where nothing prevents it.
        const SPACE = 16384;
    }
}

/// Intrinsic dimensions of an image or similar, in CSS px.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(crate) struct Natural {
    pub w: Option<f32>,
    pub h: Option<f32>,
    pub ratio: Option<f32>,
}

pub(crate) struct LBox {
    /// The element, or text node, that generated the box. Anonymous boxes use the closest element.
    pub node: NodeId,
    pub part: Part,
    pub kind: Kind,
    pub style: Rc<ComputedStyle>,
    pub parent: BoxId,
    /// The box whose padding box (or content) this one is positioned in.
    pub container: BoxId,
    pub children: Vec<BoxId>,
    /// Outside list marker.
    pub marker: Option<BoxId>,
    /// Children are inline-level and laid out in lines.
    pub ifc: bool,
    pub inline_level: bool,
    /// Child of a flex or grid container.
    pub item: bool,
    /// Buttons center their content vertically.
    pub center: bool,
    pub top_layer: bool,
    /// The `<legend>` of a `<fieldset>`.
    pub legend: Option<BoxId>,
    /// A float somewhere below, in the same block formatting context.
    pub has_floats: bool,
    /// Some box below is absolutely positioned.
    pub holds_abs: bool,
    is: Is,
    /// What decides whether the subtree can be reused.
    marks: Marks,
    /// The last build that visited this box, which leaves out what is inside unchanged ones.
    /// `FREE` for unused slots, `NEW` before it is linked.
    build: u32,
    /// Colspan and rowspan of cells; span of columns.
    pub span: (u16, u16),
    /// Intrinsic size of replaced boxes.
    pub natural: Natural,
    /// Half of the winning borders of a collapsed table or cell.
    pub cell_border: Option<Edges>,
    /// The cells of a table.
    grid: Option<Rc<Grid>>,
    /// The boxes of an inline formatting context, see `inline::inline_boxes`.
    pub inline_boxes: Vec<BoxId>,
    /// Where the text of the box starts in its node, in UTF-16 units.
    pub from: u32,
    /// The box with the other part of a text node whose first letter this is.
    pub rest: Option<BoxId>,
    /// Style of `::first-line`, on the box whose line it is.
    pub first_line: Option<Rc<ComputedStyle>>,
    pub d: Data,
    pub taffy: OnceCell<Box<taffy::Style<Rc<str>>>>,
}

impl LBox {
    fn new(node: NodeId, part: Part, kind: Kind, style: Rc<ComputedStyle>) -> LBox {
        LBox {
            node,
            part,
            kind,
            style,
            parent: BoxId::ROOT,
            container: BoxId::ROOT,
            children: Vec::new(),
            marker: None,
            ifc: false,
            inline_level: false,
            item: false,
            center: false,
            top_layer: false,
            legend: None,
            has_floats: false,
            holds_abs: false,
            is: Is::empty(),
            marks: Marks::empty(),
            build: NEW,
            span: (1, 1),
            natural: Natural::default(),
            cell_border: None,
            grid: None,
            inline_boxes: Vec::new(),
            from: 0,
            rest: None,
            first_line: None,
            d: Data::default(),
            taffy: OnceCell::new(),
        }
    }
    /// Look at the style. While the box is being built this happens on every question.
    fn find_out(&self) -> Is {
        let (l, e) = (&self.style.layout, &self.style.effects);
        if self.is_text() {
            let mut is = Is::KNOWN;
            is.set(Is::ABSPOS, self.part == Part::Backdrop);
            is.set(Is::FIXED | Is::POSITIONED, self.top_layer);
            return is;
        }
        let backdrop = self.part == Part::Backdrop;
        let mut is = Is::KNOWN;
        let abspos = backdrop || matches!(l.position, PositionKind::Absolute | PositionKind::Fixed);
        is.set(Is::ABSPOS, abspos);
        is.set(Is::FLOATS, l.float != Float::None && !abspos);
        is.set(Is::FIXED, self.top_layer || backdrop || l.position == PositionKind::Fixed);
        is.set(Is::POSITIONED, l.position != PositionKind::Static || self.top_layer);
        is.set(Is::STICKY, l.position == PositionKind::Sticky);
        is.set(Is::TRANSFORMED, e.has_transform());
        is.set(Is::CLIP_PATH, e.clip_path != ClipPath::None);
        is.set(Is::TEXT_BG, self.style.background.color_clip() == GeometryBox::Text);
        let holds_fixed = e.has_transform()
            || !e.filter.is_empty()
            || !e.backdrop_filter.is_empty()
            || e.perspective.is_some()
            || e.transform_style == TransformStyle::Preserve3d
            || e.will_change.intersects(WillChange::TRANSFORM | WillChange::FILTER)
            || l.containment().intersects(Contain::LAYOUT | Contain::PAINT);
        is.set(Is::HOLDS_FIXED, holds_fixed);
        let inline = self.kind == Kind::Inline;
        if !matches!(self.kind, Kind::Inline | Kind::Row | Kind::RowGroup | Kind::Col | Kind::ColGroup) {
            let paint = l.containment().contains(Contain::PAINT) || matches!(self.kind, Kind::Control(_) | Kind::Replaced(_));
            is.set(Is::CLIPS_X, paint || l.overflow_x != Overflow::Visible);
            is.set(Is::CLIPS_Y, paint || l.overflow_y != Overflow::Visible);
            let s = |o| matches!(o, Overflow::Scroll | Overflow::Auto | Overflow::Hidden);
            is.set(Is::SCROLLS, s(l.overflow_x) || s(l.overflow_y));
        }
        let stacking = self.top_layer
            || backdrop
            || matches!(l.position, PositionKind::Fixed | PositionKind::Sticky)
            || l.z_index != ZIndex::Auto && (l.position != PositionKind::Static || self.item)
            || e.opacity < 1.0
            || e.mix_blend_mode != BlendMode::Normal
            || e.isolation == Isolation::Isolate
            // The root is one in any case.
            || e.transition_name.first().is_some_and(|n| **n != *"root")
            || e.clip_path != ClipPath::None
            || e.mask_images.iter().any(|i| *i != Image::None)
            || e.will_change.intersects(WillChange::TRANSFORM | WillChange::FILTER | WillChange::OPACITY)
            || !inline && holds_fixed;
        is.set(Is::STACKING, stacking);
        let flat = inline
            || is.intersects(Is::CLIPS_X | Is::CLIPS_Y | Is::CLIP_PATH)
            || e.opacity < 1.0
            || !e.filter.is_empty()
            || !e.backdrop_filter.is_empty()
            || e.mix_blend_mode != BlendMode::Normal
            || e.isolation == Isolation::Isolate
            || e.mask_images.iter().any(|i| *i != Image::None);
        is.set(Is::SPACE, e.transform_style == TransformStyle::Preserve3d && !flat);
        is
    }
    pub fn is(&self, what: Is) -> bool {
        if self.is.contains(Is::KNOWN) { self.is.contains(what) } else { self.find_out().contains(what) }
    }
    pub fn floats(&self) -> bool {
        self.is(Is::FLOATS)
    }
    pub fn abspos(&self) -> bool {
        self.is(Is::ABSPOS)
    }
    pub fn fixed(&self) -> bool {
        self.is(Is::FIXED)
    }
    pub fn is_text(&self) -> bool {
        matches!(self.kind, Kind::Text(_) | Kind::Br)
    }
    /// Text and anonymous boxes carry no box properties of their own.
    pub fn in_flow(&self) -> bool {
        !self.abspos() && !self.floats()
    }
    pub fn positioned(&self) -> bool {
        self.is(Is::POSITIONED)
    }
    /// Contains absolutely positioned descendants.
    pub fn holds_abspos(&self) -> bool {
        self.positioned() || self.holds_fixed()
    }
    pub fn holds_fixed(&self) -> bool {
        self.is(Is::HOLDS_FIXED)
    }
    /// Clips its overflow. The root's overflow is moved to the viewport by the builder.
    pub fn clips(&self) -> (bool, bool) {
        (self.is(Is::CLIPS_X), self.is(Is::CLIPS_Y))
    }
    pub fn scrolls(&self) -> bool {
        self.is(Is::SCROLLS)
    }
    /// `column-span: all`, if there are columns.
    pub fn spans_columns(&self) -> bool {
        self.style.misc.column_span == ColumnSpan::All && self.in_flow() && !self.inline_level
    }
    /// Starts a new block formatting context.
    pub fn bfc_root(&self) -> bool {
        let l = &self.style.layout;
        match self.kind {
            Kind::Block => {}
            _ => return true,
        }
        self.item
            // The root element, and the viewport itself.
            || self.parent == BoxId::ROOT
            || self.legend.is_some()
            || self.style.misc.column_count.is_some()
            || self.style.misc.column_width.is_some()
            || self.inline_level
            || self.spans_columns()
            || self.center
            || self.floats()
            || self.abspos()
            || self.part == Part::Marker
            || l.display == Display::FlowRoot
            || !matches!(l.overflow_x, Overflow::Visible | Overflow::Clip)
            || !matches!(l.overflow_y, Overflow::Visible | Overflow::Clip)
            || l.containment().intersects(Contain::LAYOUT | Contain::PAINT)
            || self.style.misc.line_clamp.is_some()
    }
    pub fn stacking(&self) -> bool {
        self.is(Is::STACKING)
    }
    pub fn z(&self) -> i32 {
        match self.style.layout.z_index {
            ZIndex::Index(z) if self.positioned() || self.item => z,
            _ => 0,
        }
    }
}

#[derive(Default)]
pub(crate) struct Tree {
    pub boxes: Vec<LBox>,
    /// Main box of each element, first text box of each text node.
    pub by_node: FxHashMap<NodeId, BoxId>,
    /// Out-of-flow boxes, ancestors first.
    pub abspos: Vec<BoxId>,
    /// Inline content boxes in document order, for text queries.
    pub viewport_overflow: (Overflow, Overflow),
    /// The element whose background covers the canvas.
    pub canvas_source: Option<BoxId>,
    /// `calc()` expressions the boxes' taffy styles refer to.
    pub calcs: crate::convert::Calcs,
    /// Slots of `boxes` that are not in use.
    free: Vec<BoxId>,
    build: u32,
    /// Some box shows a counter, so all elements that change counters must be visited.
    reads: bool,
    /// Pictures may still arrive.
    volatile: bool,
}

impl Tree {
    /// Would another build give the same?
    pub fn is_current(&self, doc: &Document) -> bool {
        self.build > 0 && !self.volatile && !doc.needs_relayout()
    }

    pub fn grid(&self, table: BoxId) -> Rc<Grid> {
        self[table].grid.clone().unwrap_or_default()
    }

    /// Forget the layout of a box that is used again, and with it that of all boxes around it up
    /// to `top`.
    pub fn renew(&mut self, id: BoxId, top: BoxId) {
        let mut at = id;
        while at != top {
            self[at].d = Data::default();
            self[at].build = NEW;
            at = self[at].parent;
        }
    }

    /// Does content that is too wide stick out to the left?
    pub fn scrolls_left(&self, id: BoxId) -> bool {
        let id = if id == BoxId::ROOT { self[id].children.first().copied().unwrap_or(id) } else { id };
        self[id].style.text.direction == Direction::Rtl
    }

    /// The text box at an offset into a text node, or the one in a text control.
    pub fn text_box(&self, node: NodeId, at: u32) -> Option<BoxId> {
        let id = *self.by_node.get(&node)?;
        let b = &self[id];
        if matches!(b.kind, Kind::Control(_)) {
            let inner = &self[*b.children.first()?];
            return inner.inline_boxes.iter().copied().find(|&k| self[k].node == node && self[k].is_text());
        }
        Some(b.rest.filter(|&r| at >= self[r].from).unwrap_or(id))
    }
}

impl std::ops::Index<BoxId> for Tree {
    type Output = LBox;
    fn index(&self, i: BoxId) -> &LBox {
        &self.boxes[i.ix()]
    }
}
impl std::ops::IndexMut<BoxId> for Tree {
    fn index_mut(&mut self, i: BoxId) -> &mut LBox {
        &mut self.boxes[i.ix()]
    }
}

pub(crate) fn is_collapsible_ws(s: &str, style: &ComputedStyle) -> bool {
    match style.text.white_space_collapse {
        WhiteSpaceCollapse::Collapse => s.bytes().all(|b| matches!(b, b' ' | b'\n' | b'\t' | b'\r' | 12)),
        WhiteSpaceCollapse::PreserveBreaks => s.bytes().all(|b| matches!(b, b' ' | b'\t')),
        _ => s.is_empty(),
    }
}

pub(crate) struct Builder<'a> {
    pub doc: &'a Document,
    pub styles: &'a StyleEngine,
    pub res: &'a dyn crate::Resources,
    /// Device pixels per CSS pixel.
    scale: f32,
    pub tree: Tree,
    counters: Counters,
    /// For the element being built and its content.
    marks: Marks,
    /// Reused something that changes counters.
    skipped: bool,
    /// Shared by anonymous boxes whose parent has the same style.
    anon: Option<(Rc<ComputedStyle>, Rc<ComputedStyle>)>,
    /// Still looking for the first text of an element that styles its first letter or line.
    first: bool,
    /// All boxes made in this build.
    made: Vec<BoxId>,
}

impl<'a> Builder<'a> {
    /// Brings `tree` up to date with the document.
    pub fn update(tree: &mut Tree, doc: &'a Document, styles: &'a StyleEngine, res: &'a dyn crate::Resources, scale: f32) {
        let mut b = Builder {
            doc,
            styles,
            res,
            scale,
            tree: std::mem::take(tree),
            counters: Counters::default(),
            marks: Marks::empty(),
            skipped: false,
            anon: None,
            first: false,
            made: Vec::new(),
        };
        if b.tree.calcs.len() > 10_000 {
            b.tree.calcs = Default::default();
            b.tree.boxes.iter_mut().for_each(|b| b.taffy = OnceCell::new());
        }
        b.tree.build += 1;
        let root_style = doc.document_element().and_then(|e| styles.style_of(e)).cloned().unwrap_or_default();
        let mut icb = root_style.inherit();
        Rc::make_mut(&mut icb.layout).display = Display::Block;
        // The root has a fixed place, so an old one has to move.
        let old = b.push(doc.root(), Part::Main, Kind::Block, Rc::new(icb));
        b.tree.boxes.swap(old.ix(), BoxId::ROOT.ix());
        b.document();
        if b.marks.contains(Marks::READS) && !b.tree.reads && b.skipped {
            // The first counter to be shown: count again, leaving nothing out.
            b.tree.reads = true;
            b.counters = Counters::default();
            b.document();
        }
        b.tree.reads = b.marks.contains(Marks::READS);
        b.tree.volatile = b.marks.contains(Marks::VOLATILE);
        b.propagate_viewport();
        if old != BoxId::ROOT {
            carry_over(&mut b.tree, BoxId::ROOT, old);
        }
        b.link();
        b.free(old);
        *tree = b.tree;
    }

    fn document(&mut self) {
        self.marks = Marks::empty();
        let mut kids = Vec::new();
        if let Some(e) = self.doc.document_element() {
            self.element(e, false, &mut kids);
        }
        self.finish(BoxId::ROOT, kids);
    }

    /// The box of an element from the previous build, if it is still right.
    fn reuse(&mut self, id: NodeId, item: bool) -> Option<BoxId> {
        if self.first || self.doc.node(id).flags().intersects(NodeFlags::LAYOUT_ANY) {
            return None;
        }
        let b = *self.tree.by_node.get(&id)?;
        let x = &self.tree[b];
        let avoid = Marks::READS | Marks::VOLATILE | Marks::FIRST | if self.tree.reads { Marks::WRITES } else { Marks::empty() };
        // The boxes of the root and the body give their overflow to the viewport.
        let special = self.doc.document_element() == Some(id) || self.doc.element(id)?.is("body");
        if x.item != item || x.top_layer || special || x.marks.intersects(avoid) {
            return None;
        }
        self.skipped |= x.marks.contains(Marks::WRITES);
        self.marks |= x.marks;
        Some(b)
    }

    /// Free the boxes that are no longer part of the tree: those of the previous one, starting
    /// at its root `old`, and those of this build that were not needed.
    fn free(&mut self, old: BoxId) {
        let t = &mut self.tree;
        let style = t[BoxId::ROOT].style.clone();
        let mut stack = std::mem::take(&mut self.made);
        stack.push(old);
        while let Some(id) = stack.pop() {
            let b = &mut t.boxes[id.ix()];
            if b.build == t.build || b.build == FREE {
                continue;
            }
            stack.extend(b.children.iter().chain(&b.marker));
            if let std::collections::hash_map::Entry::Occupied(e) = t.by_node.entry(b.node)
                && *e.get() == id
            {
                e.remove();
            }
            *b = LBox::new(b.node, Part::Anon, Kind::Block, style.clone());
            b.build = FREE;
            t.free.push(id);
        }
    }

    /// Overflow and background of the root (or body) belong to the viewport.
    fn propagate_viewport(&mut self) {
        let t = &mut self.tree;
        t.viewport_overflow = (Overflow::Auto, Overflow::Auto);
        let Some(html) = self.doc.document_element().and_then(|e| t.by_node.get(&e)).copied() else { return };
        let body = self.doc.body().and_then(|e| t.by_node.get(&e)).copied();
        let visible = |b: &LBox| b.style.layout.overflow_x == Overflow::Visible && b.style.layout.overflow_y == Overflow::Visible;
        let src = if visible(&t[html]) { body } else { Some(html) };
        if let Some(src) = src.filter(|&s| !visible(&t[s])) {
            let l = &t[src].style.layout;
            let map = |o| if matches!(o, Overflow::Visible) { Overflow::Auto } else { o };
            t.viewport_overflow = (map(l.overflow_x), map(l.overflow_y));
            let mut s = (*t[src].style).clone();
            let l = Rc::make_mut(&mut s.layout);
            l.overflow_x = Overflow::Visible;
            l.overflow_y = Overflow::Visible;
            t[src].style = Rc::new(s);
        }
        let has_bg = |b: &LBox| !b.style.background.color.is_transparent() || b.style.background.layers().next().is_some();
        t.canvas_source = if has_bg(&t[html]) { Some(html) } else { body.filter(|&b| has_bg(&t[b])) };
    }

    /// Fill in containing blocks and abspos order.
    fn link(&mut self) {
        let t = &mut self.tree;
        // Parents were pushed before or after their children, so walk explicitly.
        let mut stack = vec![(BoxId::ROOT, BoxId::ROOT, BoxId::ROOT, BoxId::ROOT)];
        t.abspos.clear();
        let build = t.build;
        while let Some((id, block, abs, fixed)) = stack.pop() {
            let b = &mut t[id];
            let new = b.build == NEW;
            if new {
                b.is = b.find_out();
            }
            b.build = build;
            let container = if !b.abspos() {
                block
            } else if b.top_layer || b.part == Part::Backdrop {
                BoxId::ROOT
            } else if b.fixed() {
                fixed
            } else {
                abs
            };
            let moved = std::mem::replace(&mut b.container, container) != container;
            if b.abspos() && id != BoxId::ROOT {
                t.abspos.push(id);
            }
            let b = &t[id];
            if !new && !moved && !b.holds_abs {
                continue;
            }
            let abs = if b.holds_abspos() { id } else { abs };
            let fixed = if b.holds_fixed() { id } else { fixed };
            let block = if b.kind == Kind::Inline { block } else { id };
            for &c in b.children.iter().rev().chain(&b.marker) {
                stack.push((c, block, abs, fixed));
            }
        }
    }

    pub fn push(&mut self, node: NodeId, part: Part, kind: Kind, style: Rc<ComputedStyle>) -> BoxId {
        let b = LBox::new(node, part, kind, style);
        let id = if let Some(id) = self.tree.free.pop() {
            self.tree[id] = b;
            id
        } else {
            self.tree.boxes.push(b);
            BoxId(self.tree.boxes.len() as u32 - 1)
        };
        self.made.push(id);
        id
    }

    pub fn anon_style(&mut self, of: &Rc<ComputedStyle>) -> Rc<ComputedStyle> {
        if let Some((k, v)) = &self.anon
            && Rc::ptr_eq(k, of)
        {
            return v.clone();
        }
        let mut s = of.inherit();
        Rc::make_mut(&mut s.layout).display = Display::Block;
        let s = Rc::new(s);
        self.anon = Some((of.clone(), s.clone()));
        s
    }

    pub fn text(&mut self, node: NodeId, part: Part, text: &str, style: &Rc<ComputedStyle>) -> BoxId {
        let id = self.push(node, part, Kind::Text(text.into()), style.clone());
        self.tree[id].inline_level = true;
        id
    }

    fn kind_for(d: Display, clamp: bool) -> Kind {
        use Display::*;
        match d {
            Inline => Kind::Inline,
            Flex | InlineFlex => Kind::Flex,
            WebkitBox | WebkitInlineBox if !clamp => Kind::Flex,
            Grid | InlineGrid => Kind::Grid,
            Table | InlineTable => Kind::Table,
            TableRowGroup | TableHeaderGroup | TableFooterGroup => Kind::RowGroup,
            TableRow => Kind::Row,
            TableCell => Kind::Cell,
            TableColumn => Kind::Col,
            TableColumnGroup => Kind::ColGroup,
            TableCaption => Kind::Caption,
            _ => Kind::Block,
        }
    }

    /// Boxes for one element, appended to `out`. `item` when the parent is a flex or grid container.
    fn element(&mut self, id: NodeId, item: bool, out: &mut Vec<BoxId>) {
        let Some(style) = self.styles.style_of(id).cloned() else { return };
        let Some(el) = self.doc.element(id) else { return };
        if style.layout.display == Display::None {
            return;
        }
        if let Some(b) = self.reuse(id, item) {
            out.push(b);
            return;
        }
        let outer = std::mem::take(&mut self.marks);
        self.counters.enter(el, &style);
        if Counters::changed_by(el, &style) {
            self.marks |= Marks::WRITES;
        }
        self.element_boxes(id, el, style, item, out);
        self.counters.leave();
        self.marks |= outer;
    }

    fn element_boxes(&mut self, id: NodeId, el: &Element, style: Rc<ComputedStyle>, item: bool, out: &mut Vec<BoxId>) {
        let mut display = style.layout.display;
        if display == Display::Contents {
            // Replaced elements and controls with `contents` generate nothing.
            if !el.is_svg() && !crate::controls::is_atomic(el) {
                self.child_nodes(id, &style, item, out);
            }
            return;
        }
        let out_of_flow = matches!(style.layout.position, PositionKind::Absolute | PositionKind::Fixed);
        if item || out_of_flow || style.layout.float != Float::None || self.doc.document_element() == Some(id) {
            display = display.blockify();
        }
        if el.is("br") {
            let b = self.push(id, Part::Main, Kind::Br, style);
            self.tree[b].inline_level = true;
            out.push(b);
            self.tree.by_node.insert(id, b);
            return;
        }
        if el.is("wbr") {
            let b = self.text(id, Part::Main, "\u{200b}", &style);
            out.push(b);
            return;
        }
        let top = el.is_html() && el.state().intersects(ElementState::MODAL | ElementState::POPOVER_OPEN);
        if top && let Some(s) = self.styles.pseudo_style(id, PseudoElement::Backdrop) {
            let b = self.push(id, Part::Backdrop, Kind::Block, s);
            out.push(b);
        }
        let (kind, atomic) = match crate::controls::classify(self.doc, id, el, &style) {
            Some(k) => (k, true),
            None => (Self::kind_for(display, style.misc.line_clamp.is_some()), false),
        };
        // A row or cell on its own still works as a block.
        let b = self.push(id, Part::Main, kind, style.clone());
        self.tree.by_node.insert(id, b);
        self.tree[b].natural = self.natural(b, id);
        let x = &mut self.tree[b];
        x.inline_level = display.is_inline_level();
        x.item = item;
        x.top_layer = top;
        if el.is("input") && x.kind == Kind::Inline {
            x.kind = Kind::Block;
        }
        if crate::controls::is_button(el) {
            if x.kind == Kind::Inline {
                x.kind = Kind::Block;
            }
            x.center = x.kind == Kind::Block;
        }
        // `display: inline` makes no difference to replaced elements and controls.
        x.center |= matches!(&x.kind, Kind::Control(c) if c.is_line());
        if matches!(x.kind, Kind::Cell | Kind::Col | Kind::ColGroup) {
            let n = |a: &str| el.attr(a).and_then(|v| v.trim().parse::<u16>().ok()).unwrap_or(1);
            x.span = if x.kind == Kind::Cell { (n("colspan").clamp(1, 1000), n("rowspan")) } else { (n("span").clamp(1, 1000), 1) };
        }
        let mut kids = Vec::new();
        let first = [PseudoElement::FirstLine, PseudoElement::FirstLetter].map(|p| self.styles.pseudo_style(id, p));
        let outer_first = self.first;
        self.first |= first.iter().any(|f| f.is_some());
        if atomic {
            self.control_content(b, id, &style, &mut kids);
        } else {
            let is_item_parent = matches!(self.tree[b].kind, Kind::Flex | Kind::Grid);
            if display == Display::ListItem {
                self.list_marker(b, id, &style, &mut kids);
            }
            if style.layout.content_visibility != ContentVisibility::Hidden {
                self.child_nodes(id, &style, is_item_parent, &mut kids);
            }
            if el.is("fieldset") && self.tree[b].kind == Kind::Block {
                self.tree[b].legend = kids.iter().copied().find(|&k| {
                    let k = &self.tree[k];
                    k.part == Part::Main && k.kind == Kind::Block && k.in_flow() && self.doc.element(k.node).is_some_and(|e| e.is("legend"))
                });
            }
        }
        self.finish(b, kids);
        // Text beside the flow is not what is looked for.
        self.first = outer_first && (self.first || !self.tree[b].in_flow());
        if let Some(s) = &first[0] {
            self.first_line(b, s);
        }
        if let Some(s) = &first[1] {
            self.first_letter(b, s);
        }
        self.tree[b].marks = self.marks;
        out.push(b);
    }

    /// Give the box with the first line of the block `b` a style for it.
    fn first_line(&mut self, b: BoxId, style: &Rc<ComputedStyle>) {
        let mut at = b;
        loop {
            let x = &self.tree[at];
            if x.kind != Kind::Block && !(at == b && matches!(x.kind, Kind::Cell | Kind::Caption)) {
                return;
            }
            if x.ifc {
                break;
            }
            let Some(&k) = x.children.iter().find(|&&k| self.tree[k].in_flow()) else { return };
            self.tree[k].marks |= Marks::FIRST;
            at = k;
        }
        self.tree[at].first_line.get_or_insert_with(|| style.clone());
    }

    /// Split the first letter of the block `b` off into a box of its own.
    fn first_letter(&mut self, b: BoxId, style: &Rc<ComputedStyle>) {
        if !matches!(self.tree[b].kind, Kind::Block | Kind::Cell | Kind::Caption) {
            return;
        }
        let Some(Some((parent, i))) = self.first_text(b) else { return };
        let t = self.tree[parent].children[i];
        let Kind::Text(text) = self.tree[t].kind.clone() else { return };
        let n = first_letter_len(&text);
        let (node, part) = (self.tree[t].node, self.tree[t].part);
        // The letter inherits from what it is in.
        let own = crate::inline::rebase(style, &self.tree[b].style, &self.tree[parent].style);
        let style = &Rc::new(own);
        let letter = self.text(node, part, &text[..n], style);
        let floats = style.layout.float != Float::None;
        let wrap = self.push(self.tree[parent].node, Part::Letter, if floats { Kind::Block } else { Kind::Inline }, style.clone());
        self.tree[wrap].inline_level = !floats;
        self.finish(wrap, vec![letter]);
        self.tree[wrap].parent = parent;
        let mut new = vec![wrap];
        if n < text.len() {
            self.tree[t].kind = Kind::Text(text[n..].into());
            self.tree[t].from = text[..n].encode_utf16().count() as u32;
            self.tree[letter].rest = Some(t);
            new.push(t);
        }
        if let Some(e) = self.tree.by_node.get_mut(&node).filter(|e| **e == t) {
            *e = letter;
        }
        self.tree[parent].children.splice(i..=i, new);
        // The boxes in between can only be used again together with `b`.
        let mut at = parent;
        let mut flow = floats;
        let mut lines = false;
        loop {
            let x = &mut self.tree[at];
            x.has_floats |= flow;
            if x.ifc && !lines {
                lines = true;
                let mut v = Vec::new();
                crate::inline::inline_boxes(&self.tree.boxes, &self.tree[at].children, &mut v);
                self.tree[at].inline_boxes = v;
            }
            if at == b {
                return;
            }
            let x = &mut self.tree[at];
            x.marks |= Marks::FIRST;
            flow &= x.kind == Kind::Inline || !x.bfc_root();
            at = x.parent;
        }
    }

    /// Where the text a first letter comes from is: its parent and place there. `Some(None)` when
    /// something else comes first.
    fn first_text(&self, b: BoxId) -> Option<Option<(BoxId, usize)>> {
        for (i, &k) in self.tree[b].children.iter().enumerate() {
            let x = &self.tree[k];
            match &x.kind {
                _ if x.part == Part::Letter => return Some(None),
                _ if !x.in_flow() || x.part == Part::Marker => {}
                Kind::Text(t) if t.trim().is_empty() => {}
                Kind::Text(_) => return Some(Some((b, i))),
                Kind::Inline => {
                    if let r @ Some(_) = self.first_text(k) {
                        return r;
                    }
                }
                Kind::Block if !x.inline_level => {
                    if let r @ Some(_) = self.first_text(k) {
                        return r;
                    }
                }
                _ => return Some(None),
            }
        }
        None
    }

    fn natural(&mut self, b: BoxId, id: NodeId) -> Natural {
        let Kind::Replaced(r) = &self.tree[b].kind else {
            if self.tree[b].kind != Kind::Control(crate::controls::Control::Range) {
                return Natural::default();
            }
            // A slider without native look is as tall as the track the page drew.
            let h = |p| self.styles.pseudo_style(id, p)?.layout.height.length().filter(|l| !l.has_percent()).map(|l| l.resolve(0.0));
            return Natural { h: h(PseudoElement::SliderTrack).or(h(PseudoElement::SliderThumb)), ..Natural::default() };
        };
        let fixed = |w: f32, h: f32| Natural { w: Some(w), h: Some(h), ratio: (w > 0.0 && h > 0.0).then_some(w / h) };
        let attr = |a: &str| self.doc.attr(id, a).and_then(|v| v.trim().trim_end_matches("px").parse::<f32>().ok());
        match r {
            Replaced::Image(u, density) => match if self.tree[b].part == Part::Main { self.res.element_image(self.doc, id) } else { self.res.image(u).map(|p| p.with_density(*density)) } {
                Some(p) => p.natural(),
                None => {
                    self.marks |= Marks::VOLATILE;
                    // Keep the space described by the attributes while loading.
                    let ratio = attr("width").zip(attr("height")).filter(|(_, h)| *h > 0.0).map(|(w, h)| w / h);
                    Natural { w: Some(0.0), h: Some(0.0), ratio }
                }
            },
            Replaced::Node => {
                self.marks |= Marks::VOLATILE;
                let img = self.res.node_image(id).filter(|_| self.doc.element(id).is_some_and(|e| !e.is("canvas")));
                let (dw, dh) = img.map_or((300.0, 150.0), |i| (i.w as f32, i.h as f32));
                fixed(attr("width").unwrap_or(dw), attr("height").unwrap_or(dh))
            }
            Replaced::Frame => Natural { w: Some(attr("width").unwrap_or(300.0)), h: Some(attr("height").unwrap_or(150.0)), ratio: None },
            Replaced::Svg => {
                let vb: Vec<f32> = self
                    .doc
                    .attr(id, "viewBox")
                    .unwrap_or("")
                    .split([' ', ',', '\n', '\t'])
                    .filter_map(|v| v.parse().ok())
                    .collect();
                let (w, h) = (attr("width"), attr("height"));
                let ratio = match (&vb[..], w, h) {
                    (_, Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some(w / h),
                    ([_, _, w, h], ..) if *w > 0.0 && *h > 0.0 => Some(w / h),
                    _ => None,
                };
                Natural { w, h, ratio }
            }
        }
    }

    fn child_nodes(&mut self, id: NodeId, style: &Rc<ComputedStyle>, item: bool, out: &mut Vec<BoxId>) {
        self.pseudo(id, PseudoElement::Before, style, item, out);
        let closed = self.doc.element(id).is_some_and(|e| e.is("details") && !e.has_attr("open"));
        for c in self.doc.flat_children(id) {
            match &self.doc.node(c).kind {
                NodeKind::Element(e) if !closed || e.is("summary") => self.element(c, item, out),
                NodeKind::Text(t) if !closed && !t.is_empty() => {
                    self.first = self.first && t.trim().is_empty();
                    let b = self.text(c, Part::Main, t, style);
                    self.tree.by_node.insert(c, b);
                    out.push(b);
                }
                _ => {}
            }
        }
        self.pseudo(id, PseudoElement::After, style, item, out);
    }

    fn pseudo(&mut self, id: NodeId, which: PseudoElement, parent: &Rc<ComputedStyle>, item: bool, out: &mut Vec<BoxId>) {
        let Some(style) = self.styles.pseudo_style(id, which) else { return };
        let Content::Items(items) = &style.misc.content else { return };
        let mut display = style.layout.display;
        if display == Display::None {
            return;
        }
        let part = if which == PseudoElement::Before { Part::Before } else { Part::After };
        self.counters.enter_pseudo(&style);
        if Counters::set_by(&style) {
            self.marks |= Marks::WRITES;
        }
        let mut kids = Vec::new();
        for it in items {
            self.marks |= marks_of(it);
            if let ContentItem::Image(i) = it
                && let (Image::Url(u), density) = i.for_screen(self.scale)
            {
                let mut s = style.inherit();
                Rc::make_mut(&mut s.layout).display = Display::InlineBlock;
                let b = self.push(id, part, Kind::Replaced(Replaced::Image(u.clone(), density)), Rc::new(s));
                self.tree[b].inline_level = true;
                self.tree[b].natural = self.natural(b, id);
                kids.push(b);
                continue;
            }
            let t = self.counters.content_text(it, &style, parent);
            if !t.is_empty() {
                let b = self.text(id, part, &t, &style);
                kids.push(b);
            }
        }
        self.counters.leave();
        if display == Display::Contents {
            out.extend(kids);
            return;
        }
        if item || matches!(style.layout.position, PositionKind::Absolute | PositionKind::Fixed) || style.layout.float != Float::None {
            display = display.blockify();
        }
        let b = self.push(id, part, Self::kind_for(display, false), style);
        self.tree[b].inline_level = display.is_inline_level();
        self.tree[b].item = item;
        self.finish(b, kids);
        out.push(b);
    }

    fn list_marker(&mut self, li: BoxId, id: NodeId, style: &Rc<ComputedStyle>, kids: &mut Vec<BoxId>) {
        let mstyle = self.styles.pseudo_style(id, PseudoElement::Marker).unwrap_or_else(|| self.anon_style(style));
        let inside = style.inherited.list_style_position == ListStylePosition::Inside;
        let content = if let Content::Items(items) = &mstyle.misc.content {
            items.iter().for_each(|i| self.marks |= marks_of(i));
            let t: String = items.iter().map(|i| self.counters.content_text(i, &mstyle, style)).collect();
            Kind::Text(t.into())
        } else if let (Image::Url(u), density) = style.inherited.list_style_image.for_screen(self.scale) {
            Kind::Replaced(Replaced::Image(u.clone(), density))
        } else {
            match crate::counters::marker(&style.inherited.list_style_type, self.counters.list_item()) {
                Some(k) => {
                    if matches!(k, Kind::Text(_)) {
                        self.marks |= Marks::READS;
                    }
                    k
                }
                None => return,
            }
        };
        let mut s = (*mstyle).clone();
        let t = Rc::make_mut(&mut s.text);
        t.white_space_collapse = WhiteSpaceCollapse::Preserve;
        t.wrap_mode = TextWrapMode::NoWrap;
        t.transform = TextTransform::None;
        t.indent = Default::default();
        t.align = TextAlign::Start;
        Rc::make_mut(&mut s.layout).display = Display::InlineBlock;
        let s = Rc::new(s);
        let c = self.push(id, Part::Marker, content, s.clone());
        self.tree[c].inline_level = true;
        self.tree[c].natural = self.natural(c, id);
        if inside {
            kids.push(c);
        } else {
            let anon = self.anon_style(&s);
            let b = self.push(id, Part::Marker, Kind::Block, anon);
            self.finish(b, vec![c]);
            self.tree[b].parent = li;
            self.tree[li].marker = Some(b);
        }
    }

    /// Attach children, adding the anonymous boxes CSS asks for.
    pub fn finish(&mut self, b: BoxId, kids: Vec<BoxId>) {
        let style = self.tree[b].style.clone();
        let node = self.tree[b].node;
        let kids = match self.tree[b].kind {
            Kind::Inline => self.wrap_stray_table_parts(node, &style, kids, true),
            Kind::Flex | Kind::Grid => self.wrap_items(b, node, &style, kids),
            Kind::Table => self.wrap_table(node, &style, kids),
            Kind::RowGroup => self.wrap_in(node, &style, kids, Kind::Row, Display::TableRow, |k| *k == Kind::Row),
            Kind::Row => self.wrap_in(node, &style, kids, Kind::Cell, Display::TableCell, |k| *k == Kind::Cell),
            Kind::Block | Kind::Cell | Kind::Caption => {
                let kids = self.wrap_stray_table_parts(node, &style, kids, false);
                self.wrap_blocks(b, node, &style, kids)
            }
            _ => kids,
        };
        let (mut floats, mut abs) = (false, false);
        for &k in &kids {
            let before = std::mem::replace(&mut self.tree[k].parent, b);
            if self.tree[before].kind.tag() != self.tree[b].kind.tag() {
                self.tree[k].taffy = OnceCell::new();
            }
            let k = &self.tree[k];
            floats |= k.floats() || (k.has_floats && (k.kind == Kind::Inline || !k.bfc_root()));
            abs |= k.abspos() || k.holds_abs;
        }
        let x = &mut self.tree[b];
        x.has_floats = floats;
        x.holds_abs = abs;
        x.children = kids;
        if x.ifc {
            let mut v = Vec::with_capacity(self.tree[b].children.len());
            crate::inline::inline_boxes(&self.tree.boxes, &self.tree[b].children, &mut v);
            self.tree[b].inline_boxes = v;
        }
        if self.tree[b].kind == Kind::Table {
            let mut g = crate::table::grid(&self.tree, b);
            if self.tree[b].style.inherited.border_collapse == BorderCollapse::Collapse {
                crate::table::collapse_borders(&mut self.tree, b, &mut g);
            }
            self.tree[b].grid = Some(Rc::new(g));
        }
    }

    fn droppable(&self, k: BoxId) -> bool {
        matches!(&self.tree[k].kind, Kind::Text(t) if is_collapsible_ws(t, &self.tree[k].style))
    }

    fn wrap_blocks(&mut self, b: BoxId, node: NodeId, style: &Rc<ComputedStyle>, kids: Vec<BoxId>) -> Vec<BoxId> {
        let t = &self.tree;
        let any_block = kids.iter().any(|&k| !t[k].inline_level && t[k].in_flow());
        let any_inline = kids.iter().any(|&k| t[k].inline_level && t[k].in_flow() && !self.droppable(k));
        if !any_block {
            if any_inline {
                self.tree[b].ifc = true;
                return kids;
            }
            return kids.into_iter().filter(|&k| !self.droppable(k)).collect();
        }
        if !any_inline {
            return kids.into_iter().filter(|&k| !self.droppable(k)).collect();
        }
        let mut out = Vec::new();
        let mut run: Vec<BoxId> = Vec::new();
        let anon = self.anon_style(style);
        for k in kids.into_iter().map(Some).chain([None]) {
            if let Some(k) = k
                && (self.tree[k].inline_level || !self.tree[k].in_flow() && !run.is_empty())
            {
                run.push(k);
                continue;
            }
            if !run.is_empty() {
                let r = std::mem::take(&mut run);
                if r.iter().any(|&c| self.tree[c].in_flow() && !self.droppable(c)) {
                    let a = self.push(node, Part::Anon, Kind::Block, anon.clone());
                    self.finish(a, r);
                    out.push(a);
                } else {
                    out.extend(r.into_iter().filter(|&c| !self.droppable(c)));
                }
            }
            out.extend(k);
        }
        out
    }

    fn wrap_items(&mut self, b: BoxId, node: NodeId, style: &Rc<ComputedStyle>, kids: Vec<BoxId>) -> Vec<BoxId> {
        let mut out = Vec::with_capacity(kids.len());
        let mut run: Vec<BoxId> = Vec::new();
        for k in kids.into_iter().map(Some).chain([None]) {
            if let Some(k) = k
                && self.tree[k].is_text()
            {
                run.push(k);
                continue;
            }
            if !run.is_empty() {
                let r = std::mem::take(&mut run);
                if r.iter().any(|&c| !self.droppable(c)) {
                    let anon = self.anon_style(style);
                    let a = self.push(node, Part::Anon, Kind::Block, anon);
                    self.tree[a].item = true;
                    self.finish(a, r);
                    out.push(a);
                }
            }
            out.extend(k);
        }
        if out.iter().any(|&k| self.tree[k].style.flex.order != 0) {
            out.sort_by_key(|&k| self.tree[k].style.flex.order);
        }
        let _ = b;
        out
    }

    fn wrap_in(&mut self, node: NodeId, style: &Rc<ComputedStyle>, kids: Vec<BoxId>, kind: Kind, display: Display, ok: fn(&Kind) -> bool) -> Vec<BoxId> {
        let mut out = Vec::with_capacity(kids.len());
        let mut run: Vec<BoxId> = Vec::new();
        for k in kids.into_iter().map(Some).chain([None]) {
            if let Some(k) = k
                && !ok(&self.tree[k].kind)
            {
                if self.tree[k].abspos() {
                    out.push(k);
                } else if !run.is_empty() || !self.droppable(k) {
                    run.push(k);
                }
                continue;
            }
            while run.last().is_some_and(|&l| self.droppable(l)) {
                run.pop();
            }
            if !run.is_empty() {
                let r = std::mem::take(&mut run);
                let mut s = style.inherit();
                Rc::make_mut(&mut s.layout).display = display;
                let a = self.push(node, Part::Anon, kind.clone(), Rc::new(s));
                self.finish(a, r);
                out.push(a);
            }
            out.extend(k);
        }
        out
    }

    fn wrap_table(&mut self, node: NodeId, style: &Rc<ComputedStyle>, kids: Vec<BoxId>) -> Vec<BoxId> {
        // First gather everything that is not a proper table child into rows, then rows into groups.
        let rows = self.wrap_in(node, style, kids, Kind::Row, Display::TableRow, |k| {
            matches!(k, Kind::Row | Kind::RowGroup | Kind::ColGroup | Kind::Col | Kind::Caption)
        });
        self.wrap_in(node, style, rows, Kind::RowGroup, Display::TableRowGroup, |k| {
            matches!(k, Kind::RowGroup | Kind::ColGroup | Kind::Col | Kind::Caption)
        })
    }

    /// Rows, cells and groups outside a table get an anonymous one.
    fn wrap_stray_table_parts(&mut self, node: NodeId, style: &Rc<ComputedStyle>, kids: Vec<BoxId>, inline: bool) -> Vec<BoxId> {
        let part = |k: &Kind| matches!(k, Kind::Row | Kind::RowGroup | Kind::Cell | Kind::ColGroup | Kind::Col | Kind::Caption);
        if !kids.iter().any(|&k| part(&self.tree[k].kind)) {
            return kids;
        }
        let mut out = Vec::new();
        let mut run: Vec<BoxId> = Vec::new();
        for k in kids.into_iter().map(Some).chain([None]) {
            if let Some(k) = k
                && (part(&self.tree[k].kind) || !run.is_empty() && self.droppable(k))
            {
                run.push(k);
                continue;
            }
            if !run.is_empty() {
                let r = std::mem::take(&mut run);
                let mut s = style.inherit();
                Rc::make_mut(&mut s.layout).display = if inline { Display::InlineTable } else { Display::Table };
                let a = self.push(node, Part::Anon, Kind::Table, Rc::new(s));
                self.tree[a].inline_level = inline;
                self.finish(a, r);
                out.push(a);
            }
            out.extend(k);
        }
        out
    }
}

/// Length in bytes of what `::first-letter` covers, with punctuation around the letter.
fn first_letter_len(t: &str) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    let mark = |g: &str| {
        let c = g.chars().next().unwrap();
        c.is_ascii_punctuation() && !"$+<=>^`|~-_".contains(c)
            || matches!(c, '¡' | '§' | '«' | '¶' | '·' | '»' | '¿' | '\u{2016}'..='\u{2027}' | '\u{2030}'..='\u{205e}' | '\u{3001}'..='\u{3003}' | '\u{3008}'..='\u{3011}' | '\u{3014}'..='\u{301f}')
    };
    let mut seen = false;
    let mut end = 0;
    for (i, g) in t.grapheme_indices(true) {
        if g.trim().is_empty() {
            if end > 0 {
                break;
            }
            continue;
        }
        if !mark(g) {
            if seen {
                break;
            }
            seen = true;
        } else if seen && "([{‘“«".contains(g) {
            break;
        }
        end = i + g.len();
    }
    end
}

fn marks_of(c: &ContentItem) -> Marks {
    match c {
        ContentItem::Counter { .. } | ContentItem::Counters { .. } => Marks::READS,
        ContentItem::OpenQuote | ContentItem::CloseQuote | ContentItem::NoOpenQuote | ContentItem::NoCloseQuote => Marks::READS | Marks::WRITES,
        _ => Marks::empty(),
    }
}

fn same<T: PartialEq>(a: &Rc<T>, b: &Rc<T>) -> bool {
    Rc::ptr_eq(a, b) || a == b
}

fn same_flex(a: &Rc<FlexGridStyle>, b: &Rc<FlexGridStyle>) -> bool {
    same(a, b)
}

/// Do two styles give the same geometry? Colors and other paint-only fields are ignored.
pub(crate) fn same_layout(a: &Rc<ComputedStyle>, b: &Rc<ComputedStyle>) -> bool {
    if Rc::ptr_eq(a, b) {
        return true;
    }
    if !same(&a.font, &b.font) || !same_flex(&a.flex, &b.flex) || !same(&a.layout, &b.layout) {
        return false;
    }
    if !Rc::ptr_eq(&a.text, &b.text) {
        let (x, y) = (&a.text, &b.text);
        if x.align != y.align
            || x.align_last != y.align_last
            || x.matched_align_last != y.matched_align_last
            || x.transform != y.transform
            || x.casing != y.casing
            || x.indent != y.indent
            || x.white_space_collapse != y.white_space_collapse
            || x.wrap_mode != y.wrap_mode
            || x.wrap_style != y.wrap_style
            || x.word_break != y.word_break
            || x.overflow_wrap != y.overflow_wrap
            || x.line_break != y.line_break
            || x.hyphens != y.hyphens
            || x.hyphenate_character != y.hyphenate_character
            || x.tab_size != y.tab_size
            || x.direction != y.direction
            || x.writing_mode != y.writing_mode
        {
            return false;
        }
    }
    if !Rc::ptr_eq(&a.inherited, &b.inherited) {
        let (x, y) = (&a.inherited, &b.inherited);
        if x.border_collapse != y.border_collapse || x.border_spacing != y.border_spacing || x.caption_side != y.caption_side {
            return false;
        }
    }
    if !Rc::ptr_eq(&a.border, &b.border) && (a.border.width != b.border.width || a.border.style != b.border.style) {
        return false;
    }
    if !Rc::ptr_eq(&a.misc, &b.misc) {
        let (x, y) = (&a.misc, &b.misc);
        if x.column_count != y.column_count
            || x.column_width != y.column_width
            || x.column_fill != y.column_fill
            || x.column_span != y.column_span
            || x.text_overflow != y.text_overflow
            || x.line_clamp != y.line_clamp
            || x.unicode_bidi != y.unicode_bidi
            || x.table_layout != y.table_layout
            || x.field_sizing != y.field_sizing
            || x.appearance != y.appearance
        {
            return false;
        }
    }
    // Out-of-flow containers depend on these.
    let e = |s: &ComputedStyle| {
        let e = &s.effects;
        e.has_transform() || !e.filter.is_empty() || !e.backdrop_filter.is_empty() || e.perspective.is_some() || e.transform_style == TransformStyle::Preserve3d
    };
    Rc::ptr_eq(&a.effects, &b.effects) || e(a) == e(b)
}

/// Move layout results from the old box `o` to the new `n`, and likewise for what is inside, for
/// every unchanged subtree. Boxes that did change start from scratch, but their unchanged children
/// keep their caches.
fn carry_over(t: &mut Tree, n: BoxId, o: BoxId) -> bool {
    let own = {
        let (a, b) = (&t[n], &t[o]);
        a.kind.same(&b.kind)
            && a.ifc == b.ifc
            && a.inline_level == b.inline_level
            && a.item == b.item
            && a.center == b.center
            && a.span == b.span
            && a.natural == b.natural
            && a.part == b.part
            && a.cell_border == b.cell_border
            && a.from == b.from
            && match (&a.first_line, &b.first_line) {
                (None, None) => true,
                (Some(a), Some(b)) => same_layout(a, b),
                _ => false,
            }
            && same_layout(&a.style, &b.style)
            && a.children.len() == b.children.len()
            && a.marker.is_some() == b.marker.is_some()
    };
    let mut all = own;
    if let (Some(a), Some(b)) = (t[n].marker, t[o].marker) {
        all &= carry_over(t, a, b);
    }
    let (nk, ok) = (std::mem::take(&mut t[n].children), std::mem::take(&mut t[o].children));
    let key = |b: &LBox| (b.node, b.part, b.kind.tag());
    let mut j = 0;
    type Key = (NodeId, Part, std::mem::Discriminant<Kind>);
    let mut index: Option<FxHashMap<Key, usize>> = None;
    for &k in &nk {
        // A reused box brings its results along.
        if ok.get(j) == Some(&k) {
            all &= t[k].build != NEW;
            j += 1;
            continue;
        }
        let kk = key(&t[k]);
        let hit = if j < ok.len() && key(&t[ok[j]]) == kk {
            Some(j)
        } else {
            all = false;
            let ix = index.get_or_insert_with(|| ok.iter().enumerate().map(|(i, &c)| (key(&t[c]), i)).collect());
            ix.get(&kk).copied().filter(|&i| i >= j)
        };
        match hit {
            Some(i) => {
                all &= if k == ok[i] { t[k].build != NEW } else { carry_over(t, k, ok[i]) };
                j = i + 1;
            }
            None => all = false,
        }
    }
    (t[n].children, t[o].children) = (nk, ok);
    if all {
        t[n].d = std::mem::take(&mut t[o].d);
        // Transforms may be others.
        t[n].d.settled = false;
    }
    all
}
