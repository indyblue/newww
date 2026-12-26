//! Painting and hit testing. Both walk the boxes in CSS painting order (CSS 2.1 appendix E),
//! one emitting display list commands, the other remembering the last box under a point.

use crate::background::{Frame, blend_mode, fit};
use crate::boxes::*;
use crate::convert;
use crate::geometry::{inset, rounded};
use crate::inline::{Frag, FragKind, InlineContent};
use crate::scene::{BEYOND, PropKind, Scene};
use crate::{Picture, Resources, controls, table};
use nw_dom::style::ComputedStyle;
use nw_dom::values::*;
use nw_dom::{Document, NodeId, NodeKind, PseudoElement, StyleEngine};
use nw_gfx as gfx;
use nw_gfx::{Brush, Cmd, Color, DisplayList, FontContext, GlyphRun, RRect, Rect};
use rustc_hash::FxHashMap;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

/// A position in the document: UTF-16 offset in a text node, or child index in an element.
pub type Position = (NodeId, u32);

/// A selected stretch of the document, `start` before `end` in document order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextRange {
    pub start: Position,
    pub end: Position,
}

/// How a highlight looks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mark {
    /// A color for the text, if it changes, and one for the background.
    Colors(Option<Color>, Color),
    /// What the style sheets say for this pseudo-element.
    Styled(PseudoElement),
}

/// What to paint besides the document itself.
#[derive(Clone, Debug)]
pub struct PaintOptions {
    /// Selected text outside of form controls. Controls show their own selection when focused.
    /// Ranges in the others may be in the value of a control.
    pub selection: Option<TextRange>,
    /// Marked text such as search results. Later ones cover earlier ones, the selection covers all.
    pub highlights: Vec<(TextRange, Mark)>,
    /// Caret in editable content. The focused text control's caret is found automatically.
    pub caret: Option<Position>,
    /// Off half of the time while blinking.
    pub caret_visible: bool,
    pub scrollbars: bool,
    /// Shown where the page has no background. Transparent for see-through windows.
    pub base: Color,
    /// The user prefers dark colors.
    pub dark: bool,
    /// Paints this stacking context, and nothing around it.
    pub only: Option<NodeId>,
    /// Stacking contexts to leave out, unless it is that one.
    pub hidden: Vec<NodeId>,
}

impl Default for PaintOptions {
    fn default() -> Self {
        Self { selection: None, highlights: Vec::new(), caret: None, caret_visible: true, scrollbars: true, base: Color::WHITE, dark: false, only: None, hidden: Vec::new() }
    }
}

/// What a point landed on.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub node: NodeId,
    /// The point in the border box of `node`, with transforms undone.
    pub x: f32,
    pub y: f32,
    pub text: Option<Position>,
    pub scrollbar: Option<ScrollbarHit>,
}

/// The scrollbar part under a point. Lengths are along the scrollbar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollbarHit {
    pub vertical: bool,
    /// Distance from the start of the track, and the thumb's extent there.
    pub at: f32,
    pub thumb: (f32, f32),
    pub track: f32,
}

pub(crate) struct Probe {
    pub x: f32,
    pub y: f32,
    /// The point as seen inside each clip/transform state.
    cache: Vec<Option<Option<(f32, f32)>>>,
    pub hit: Option<(BoxId, Option<Position>, Option<ScrollbarHit>)>,
}

type InkKey = (u32, u32, u32, i32, i32);
/// Horizontal extent of glyph ink inside a band, for `text-decoration-skip-ink`.
pub(crate) type InkCache = RefCell<FxHashMap<InkKey, Option<(f32, f32)>>>;

struct Decoration {
    line: TextDecorationLine,
    style: TextDecorationStyle,
    color: Color,
    thickness: f32,
    offset: Option<f32>,
    under: bool,
    size: f32,
    skip: bool,
}

pub(crate) struct Painter<'a> {
    pub t: &'a Tree,
    pub s: &'a Scene,
    pub doc: &'a Document,
    pub styles: &'a StyleEngine,
    pub res: &'a dyn Resources,
    pub fonts: &'a FontContext,
    pub viewport: (f32, f32),
    pub scale: f32,
    pub opts: &'a PaintOptions,
    pub ink: &'a InkCache,
    pub list: DisplayList,
    /// Selected offsets per text node, and the focused control with its caret.
    selected: FxHashMap<NodeId, (u32, u32)>,
    /// Offsets per text node, and which of `opts.highlights` it is.
    marked: FxHashMap<NodeId, Vec<(u32, u32, usize)>>,
    field: Option<(NodeId, u32, u32, u32)>,
    /// Clip/transform nodes pushed onto the list, and how many belong to an outer layer.
    pushed: Vec<u32>,
    floor: usize,
    probe: Option<Probe>,
}

/// Text selected per node between two positions.
pub(crate) fn selected_text(doc: &Document, r: &TextRange) -> FxHashMap<NodeId, (u32, u32)> {
    let mut out = FxHashMap::default();
    // Within the text of a control or an entry of a list box.
    if r.start.0 == r.end.0 && doc.element(r.start.0).is_some_and(|e| e.is("input") || e.is("textarea") || e.is("option")) {
        out.insert(r.start.0, (r.start.1, r.end.1));
        return out;
    }
    let len = |n: NodeId| doc.text(n).map_or(0, |t| t.encode_utf16().count() as u32);
    // An element position means "before that child".
    let at = |p: Position| -> (Option<NodeId>, u32) {
        match &doc.node(p.0).kind {
            NodeKind::Text(_) => (Some(p.0), p.1),
            _ => match doc.children(p.0).nth(p.1 as usize) {
                Some(c) => (Some(c), 0),
                None => (doc.next_skipping_children(doc.root(), p.0), 0),
            },
        }
    };
    let ((start, so), (end, eo)) = (at(r.start), at(r.end));
    let mut cur = start;
    while let Some(n) = cur {
        let last = Some(n) == end;
        if doc.node(n).is_text() {
            let a = if Some(n) == start { so } else { 0 };
            let b = if last { eo } else { len(n) };
            if b > a {
                out.insert(n, (a, b));
            }
        }
        if last {
            break;
        }
        cur = doc.next_in(doc.root(), n);
    }
    out
}

impl<'a> Painter<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        t: &'a Tree,
        s: &'a Scene,
        doc: &'a Document,
        styles: &'a StyleEngine,
        res: &'a dyn Resources,
        fonts: &'a FontContext,
        viewport: (f32, f32),
        scale: f32,
        opts: &'a PaintOptions,
        ink: &'a InkCache,
    ) -> Self {
        let field = doc.focused().and_then(|n| {
            let f = doc.element(n)?.form()?;
            let caret = if f.selection_direction == nw_dom::SelectionDirection::Backward { f.selection_start } else { f.selection_end };
            Some((n, f.selection_start, f.selection_end, caret))
        });
        let mut marked: FxHashMap<NodeId, Vec<_>> = FxHashMap::default();
        for (i, h) in opts.highlights.iter().enumerate() {
            for (n, (a, z)) in selected_text(doc, &h.0) {
                marked.entry(n).or_default().push((a, z, i));
            }
        }
        Self {
            t,
            s,
            doc,
            styles,
            res,
            fonts,
            viewport,
            scale,
            opts,
            ink,
            list: DisplayList::new(),
            selected: opts.selection.map(|r| selected_text(doc, &r)).unwrap_or_default(),
            marked,
            field,
            pushed: vec![],
            floor: 0,
            probe: None,
        }
    }

    pub fn paint(mut self) -> DisplayList {
        self.walk();
        self.state(0);
        self.list
    }

    pub fn probe(mut self, x: f32, y: f32) -> Option<(BoxId, Option<Position>, Option<ScrollbarHit>)> {
        self.probe = Some(Probe { x, y, cache: vec![None; self.s.props.len()], hit: None });
        self.walk();
        self.probe?.hit
    }

    fn walk(&mut self) {
        if self.t.boxes.is_empty() {
            return;
        }
        if let Some(only) = self.opts.only {
            if let Some(&id) = self.t.by_node.get(&only) {
                self.context(id);
            }
            return;
        }
        self.canvas();
        let root = BoxId::ROOT;
        self.lists(root, true);
        self.blocks(root);
        self.floats(root);
        self.fore(root);
        self.outlines(root);
        self.lists(root, false);
        self.bars(root);
        for i in 0..self.s.top_layer.len() {
            self.context(self.s.top_layer[i]);
        }
    }

    /// Make `target` the current clip/transform state.
    fn state(&mut self, target: u32) {
        if self.probe.is_some() {
            return;
        }
        let mut path = Vec::new();
        let mut at = target;
        let base = if self.floor > 0 { self.pushed[self.floor - 1] } else { 0 };
        let keep = loop {
            if at == 0 || at == base {
                break self.floor;
            }
            if let Some(i) = self.pushed[self.floor..].iter().rposition(|p| *p == at) {
                break self.floor + i + 1;
            }
            path.push(at);
            at = self.s.props[at as usize].parent;
        };
        while self.pushed.len() > keep {
            if let Some(p) = self.pushed.pop() {
                self.list.push(match &self.s.props[p as usize].kind {
                    PropKind::Transform(_) => Cmd::PopTransform,
                    _ => Cmd::PopClip,
                });
            }
        }
        for p in path.into_iter().rev() {
            match &self.s.props[p as usize].kind {
                PropKind::Transform(m) => self.list.push(Cmd::PushTransform(*m)),
                PropKind::Clip(c) => self.list.push(Cmd::PushClip(c.clone())),
                PropKind::Root => continue,
            }
            self.pushed.push(p);
        }
    }

    /// The probed point inside a state.
    fn point(&mut self, state: u32) -> Option<(f32, f32)> {
        let p = self.probe.as_mut()?;
        let i = state as usize;
        if p.cache[i].is_none() {
            p.cache[i] = Some(self.s.view_to_state(state, p.x, p.y));
        }
        p.cache[i].flatten()
    }

    /// Could anything in `r` matter for this walk?
    fn sees(&mut self, state: u32, r: &Rect) -> bool {
        if self.probe.is_some() {
            return self.point(state).is_some_and(|(x, y)| r.contains(x, y));
        }
        self.s.sees(state, r)
    }

    fn sees_box(&mut self, id: BoxId) -> bool {
        let g = self.s.at(id);
        let r = self.t[id].d.overflow.translate(g.x, g.y);
        self.sees(g.own, &r)
    }

    fn rect(&self, id: BoxId) -> Rect {
        let (g, d) = (self.s.at(id), &self.t[id].d);
        Rect { x: g.x, y: g.y, w: d.w, h: d.h }
    }

    fn try_hit(&mut self, id: BoxId, state: u32, shape: &RRect, text: Option<Position>) {
        let b = &self.t[id];
        if b.style.inherited.pointer_events == PointerEvents::None || b.style.inherited.visibility != Visibility::Visible {
            return;
        }
        if self.point(state).is_some_and(|(x, y)| shape.contains(x, y))
            && !self.doc.flat_ancestors(b.node).any(|n| self.doc.attr(n, "inert").is_some())
            && let Some(p) = &mut self.probe
        {
            p.hit = Some((id, text, None));
        }
    }

    // -----------------------------------------------------------------------------------------
    // Order

    fn canvas(&mut self) {
        let view = Rect { x: 0.0, y: 0.0, w: self.viewport.0, h: self.viewport.1 };
        if self.probe.is_some() {
            return;
        }
        self.list.fill_rect(view, self.opts.base);
        let Some(src) = self.t.canvas_source else { return };
        let style = self.t[src].style.clone();
        self.list.fill_rect(view, convert::color(&style, style.background.color));
        // Positioned against the root element, painted everywhere.
        let html = self.doc.document_element().and_then(|e| self.t.by_node.get(&e)).copied().unwrap_or(src);
        let f = Frame::of(&self.t[html], self.rect(html));
        for l in style.background.layers().rev() {
            if let Some(mut p) = self.place(&l, &style, &f) {
                // One tile may cover the element but not the viewport.
                p.repeat = (l.repeat.x != RepeatStyle::NoRepeat, l.repeat.y != RepeatStyle::NoRepeat);
                let t = p.tile;
                if t.x <= 0.0 && t.right() >= view.w {
                    p.repeat.0 = false;
                }
                if t.y <= 0.0 && t.bottom() >= view.h {
                    p.repeat.1 = false;
                }
                self.draw_placed(&p, view.into());
            }
        }
    }

    /// Positioned and z-ordered descendants of a stacking context.
    fn lists(&mut self, sc: BoxId, negative: bool) {
        let s = self.s;
        for &(z, id) in s.lists.get(&sc).map_or(&[][..], |l| l) {
            if (z < 0) == negative {
                self.context(id);
                for &b in s.late_bars.get(&id).map_or(&[][..], |l| l) {
                    self.draw_bars(b);
                }
            }
        }
    }

    /// The state a group has to be opened in so that all of its members can be painted.
    fn common_state(&self, sc: BoxId, mut state: u32) -> u32 {
        for (_, id) in self.s.lists.get(&sc).map_or(&[][..], |l| l) {
            let mut own = self.s.at(*id).own;
            if self.t[*id].stacking() {
                own = self.common_state(*id, own);
            }
            state = self.s.common(state, own);
        }
        state
    }

    /// Paint a box and everything in it as one unit.
    fn context(&mut self, id: BoxId) {
        let t = self.t;
        let b = &t[id];
        let stacking = b.stacking() && b.kind != Kind::Inline;
        let own = self.s.at(id).own;
        let e = &b.style.effects;
        if self.opts.hidden.contains(&b.node) && self.opts.only != Some(b.node) {
            return;
        }
        if e.opacity <= 0.0 && self.probe.is_none() {
            return;
        }
        let visible = self.sees_box(id);
        if !visible && !(stacking && self.s.lists.contains_key(&id)) {
            return;
        }
        let mut layer = None;
        if stacking && self.probe.is_none() {
            layer = self.layer(id);
            if layer.is_some() {
                let st = self.common_state(id, own);
                self.state(st);
            }
        }
        let floor = self.floor;
        let start = self.list.len();
        let backdrop = layer.as_ref().is_some_and(|l| !l.backdrop.is_empty());
        if let Some(l) = layer.clone() {
            self.list.push(Cmd::PushLayer(Box::new(l)));
            self.floor = self.pushed.len();
        }
        if visible {
            self.decor(id);
        }
        if stacking {
            self.lists(id, true);
        }
        if visible {
            if !matches!(b.kind, Kind::Inline | Kind::Text(_)) {
                self.blocks(id);
                self.floats(id);
            }
            self.fore(id);
            self.outlines(id);
        }
        if stacking {
            self.lists(id, false);
        }
        self.bars(id);
        if layer.is_some() {
            let st = if self.floor > 0 { self.pushed[self.floor - 1] } else { 0 };
            self.state(st);
            self.floor = floor;
            if self.list.len() == start + 1 && !backdrop {
                self.list.cmds.pop();
            } else {
                self.list.push(Cmd::PopLayer);
            }
        }
    }

    fn layer(&self, id: BoxId) -> Option<gfx::Layer> {
        let b = &self.t[id];
        let e = &b.style.effects;
        let blend = blend_mode(e.mix_blend_mode);
        let by_id = |u: &str| {
            let n = self.doc.get_element_by_id(u).filter(|&n| self.doc.element(n).is_some_and(|e| e.is_svg() && e.local_name() == "filter"))?;
            Some(gfx::Filter::Graph(Arc::new(gfx::svgfilter::FilterGraph::parse(&crate::svgdom::plain(self.doc, n)))))
        };
        let (filters, backdrop) = (filters(&b.style, &e.filter, by_id), filters(&b.style, &e.backdrop_filter, by_id));
        let r = self.rect(id);
        let mask = if e.mask_layers().next().is_some() { self.mask(&b.style, &Frame::of(b, r)) } else { vec![] };
        // An isolated group only matters to blend modes inside it.
        let isolate = e.isolation == Isolation::Isolate
            && self.s.lists.get(&id).is_some_and(|l| l.iter().any(|(_, c)| self.t[*c].style.effects.mix_blend_mode != BlendMode::Normal));
        if e.opacity >= 1.0 && blend == gfx::BlendMode::Normal && filters.is_empty() && backdrop.is_empty() && mask.is_empty() && !isolate {
            return None;
        }
        // A box without descendants to overlap could skip the group, but text over background is common.
        Some(gfx::Layer { opacity: e.opacity, blend, filters, backdrop, backdrop_shape: rounded(&b.style, r), mask })
    }

    /// Children that take part in the parent's phases instead of being painted as a unit.
    fn part_of_flow(&self, id: BoxId) -> bool {
        let b = &self.t[id];
        !self.s.at(id).listed && !b.floats() && !b.abspos() && !b.is_text()
    }

    /// Backgrounds of in-flow blocks.
    fn blocks(&mut self, id: BoxId) {
        let t = self.t;
        let b = &t[id];
        if b.ifc {
            return;
        }
        for &c in &b.children {
            let k = &t[c];
            if k.item || !self.part_of_flow(c) || k.kind == Kind::Inline || !self.sees_box(c) {
                continue;
            }
            self.decor(c);
            self.blocks(c);
        }
        if b.kind == Kind::Table && b.style.inherited.border_collapse == BorderCollapse::Collapse {
            self.collapsed(id);
        }
    }

    fn floats(&mut self, id: BoxId) {
        let t = self.t;
        if !self.s.at(id).floats {
            return;
        }
        for &c in &t[id].children {
            if self.s.at(c).listed {
                continue;
            }
            if t[c].floats() {
                self.context(c);
            } else if self.part_of_flow(c) && !t[c].item {
                self.floats(c);
            }
        }
    }

    /// Inline content, items and replaced content.
    fn fore(&mut self, id: BoxId) {
        let t = self.t;
        let b = &t[id];
        match &b.kind {
            Kind::Replaced(r) => self.replaced(id, r),
            Kind::Bullet(k) => {
                if self.shown(b) && self.probe.is_none() {
                    let r = self.rect(id);
                    self.state(self.s.at(id).own);
                    self.bullet(*k, r, convert::color(&b.style, b.style.text.color));
                }
            }
            Kind::Control(c) => {
                if self.shown(b) && self.probe.is_none() {
                    let r = self.rect(id);
                    self.state(self.s.at(id).own);
                    self.control(id, c, r);
                }
            }
            Kind::Text(s) if b.part == Part::Marker => {
                let _ = s;
            }
            _ => {}
        }
        if let Some(m) = b.marker
            && !self.s.at(m).listed
        {
            self.context(m);
        }
        if b.ifc {
            return self.lines(id);
        }
        if matches!(b.kind, Kind::Flex | Kind::Grid) {
            let mut kids: Vec<BoxId> = b.children.iter().copied().filter(|&c| !self.s.at(c).listed && !t[c].abspos()).collect();
            if kids.iter().any(|&c| t[c].style.flex.order != 0) {
                kids.sort_by_key(|&c| t[c].style.flex.order);
            }
            kids.into_iter().for_each(|c| self.context(c));
            return;
        }
        for &c in &b.children {
            if self.part_of_flow(c) && self.sees_box(c) {
                if t[c].item || t[c].kind == Kind::Inline { self.context(c) } else { self.fore(c) }
                if !t[c].item && t[c].scrolls() {
                    self.bars(c);
                }
            }
        }
    }

    fn outlines(&mut self, id: BoxId) {
        if self.probe.is_some() {
            return;
        }
        let t = self.t;
        self.outline(id);
        if t[id].ifc || matches!(t[id].kind, Kind::Flex | Kind::Grid) {
            return;
        }
        for &c in &t[id].children {
            if self.part_of_flow(c) && !t[c].item && self.sees_box(c) {
                self.outlines(c);
            }
        }
    }

    fn outline(&mut self, id: BoxId) {
        let b = &self.t[id];
        let s = &b.style.border;
        if s.outline_width <= 0.0 || !s.outline_style.is_visible() || !self.shown(b) || b.is_text() || b.kind == Kind::Inline {
            return;
        }
        let r = self.rect(id);
        self.state(self.s.at(id).own);
        self.draw_outline(&b.style.clone(), rounded(&b.style, r), controls_native(self, id));
    }

    fn draw_outline(&mut self, style: &ComputedStyle, shape: RRect, native: bool) {
        let s = &style.border;
        let auto = s.outline_style == BorderStyle::Auto;
        let w = if auto { s.outline_width.max(2.0) } else { s.outline_width };
        let mut shape = shape;
        if auto && shape.is_rect() {
            shape = RRect::uniform(shape.rect, if native { 3.0 } else { 1.5 });
        }
        let off = if auto { s.outline_offset.max(0.0) } else { s.outline_offset };
        let outer = shape.outset(off + w);
        let color = convert::color(style, s.outline_color);
        let st = if auto { gfx::BorderStyle::Solid } else { border_style(s.outline_style) };
        self.list.push(Cmd::Border(Box::new(gfx::Border { outer, widths: [w; 4], colors: [color; 4], styles: [st; 4] })));
    }

    fn bars(&mut self, id: BoxId) {
        if !self.s.at(id).late_bars {
            self.draw_bars(id);
        }
    }

    fn draw_bars(&mut self, id: BoxId) {
        if !self.opts.scrollbars || id != BoxId::ROOT && !self.t[id].scrolls() && !matches!(self.t[id].kind, Kind::Control(_)) {
            return;
        }
        if !self.shown(&self.t[id]) {
            return;
        }
        let own = self.s.at(id).own;
        if self.probe.is_none() {
            let bars = self.scrollbars(id);
            if !bars.is_empty() {
                self.state(own);
                self.draw_scrollbars(id);
            }
            return;
        }
        let Some((x, y)) = self.point(own) else { return };
        for (vertical, track, thumb) in self.scrollbars(id) {
            // Easier to grab than it looks.
            if track.inflate(3.0, 3.0).contains(x, y)
                && let Some(p) = &mut self.probe
            {
                let bar = if vertical {
                    ScrollbarHit { vertical, at: y - track.y, thumb: (thumb.y - track.y, thumb.h), track: track.h }
                } else {
                    ScrollbarHit { vertical, at: x - track.x, thumb: (thumb.x - track.x, thumb.w), track: track.w }
                };
                p.hit = Some((id, None, Some(bar)));
            }
        }
    }

    // -----------------------------------------------------------------------------------------
    // Boxes

    pub(crate) fn shown(&self, b: &LBox) -> bool {
        b.style.inherited.visibility == Visibility::Visible
    }

    /// Shadows, background and border of a block-level or atomic box.
    fn decor(&mut self, id: BoxId) {
        let t = self.t;
        let b = &t[id];
        if matches!(b.kind, Kind::Text(_) | Kind::Br | Kind::Bullet(_) | Kind::Inline | Kind::Col | Kind::ColGroup) {
            return;
        }
        let own = self.s.at(id).own;
        let mut r = self.rect(id);
        if self.probe.is_some() {
            if b.part != Part::Marker {
                self.try_hit(id, own, &rounded(&b.style, r), None);
            }
            return;
        }
        if !self.shown(b) || b.part == Part::Anon {
            return;
        }
        let style = &b.style;
        if b.kind == Kind::Table {
            // Captions sit outside of the table's own box.
            if let Some(i) = &b.d.table {
                (r.y, r.h) = (r.y + i.y, i.h);
            }
        }
        if b.kind == Kind::Cell && style.inherited.empty_cells == EmptyCells::Hide && style.inherited.border_collapse == BorderCollapse::Separate && b.children.is_empty() {
            return;
        }
        let bg = style.background.color != nw_dom::color::Color::TRANSPARENT || style.background.layers().next().is_some();
        let bd = &style.border;
        let has_border = bd.width != Sides::all(0.0) || bd.image_source != Image::None;
        if !style.misc.column_rule_style.is_visible() && !bg && !has_border && bd.shadow.is_empty() && b.kind != Kind::Table {
            return;
        }
        self.state(own);
        let mut notch = false;
        if let Some(l) = b.legend {
            // The border runs through the middle of the legend and stops beside it.
            let lr = self.rect(l);
            let dy = ((lr.h - b.d.border.top) / 2.0).max(0.0);
            (r.y, r.h) = (r.y + dy, r.h - dy);
            let mut p = gfx::PathBuilder::new();
            for q in [r.inflate(1.0, 1.0), lr] {
                p.move_to(q.x, q.y);
                p.line_to(q.right(), q.y);
                p.line_to(q.right(), q.bottom());
                p.line_to(q.x, q.bottom());
                p.close();
            }
            if let Some(p) = p.finish() {
                notch = true;
                self.background(&b.style, &Frame::of(b, r));
                self.list.push(Cmd::PushClip(gfx::ClipShape::Path(Arc::new(p), gfx::FillRule::EvenOdd)));
                self.border(&b.style, &Frame::of(b, r), 15);
                self.list.push(Cmd::PopClip);
            }
        }
        if notch {
            return;
        }
        let mut f = Frame::of(b, r);
        for l in style.background.layers() {
            match l.attachment {
                Attachment::Scroll => {}
                Attachment::Local => {
                    let (at, (x, y)) = (f.area(GeometryBox::PaddingBox), crate::scene::scroll_of(self.t, self.doc, id, self.viewport));
                    f.content = b.scrolls().then(|| Rect { x: at.x - x, y: at.y - y, w: b.d.scroll_w.max(at.w), h: b.d.scroll_h.max(at.h) });
                }
                Attachment::Fixed => f.unfixed = std::iter::successors(Some(id), |&i| (i != BoxId::ROOT).then(|| self.t[i].parent)).any(|i| self.t[i].is(Is::TRANSFORMED)),
            }
        }
        if controls_native(self, id) {
            let shape = RRect::uniform(r, 3.0);
            self.shadows(style, &shape, false);
            self.native_frame(id, shape);
            return;
        }
        let shape = rounded(style, r);
        self.shadows(style, &shape, false);
        if bg && self.t.canvas_source != Some(id) {
            match b.kind {
                Kind::Row | Kind::RowGroup if style.inherited.border_collapse == BorderCollapse::Separate => self.row_background(id, &f),
                _ => self.background(style, &f),
            }
        }
        if b.kind == Kind::Table {
            self.columns(id);
        }
        if style.misc.column_rule_style.is_visible() && style.misc.column_rule_width > 0.0 {
            self.column_rules(id, &f);
        }
        self.shadows(style, &shape.inset(f.border.top, f.border.right, f.border.bottom, f.border.left), true);
        if b.cell_border.is_none() && has_border && !matches!(b.kind, Kind::Row | Kind::RowGroup) && !self.border_image(style, &f) {
            self.border(style, &f, 15);
        }
    }

    fn native_frame(&mut self, id: BoxId, shape: RRect) {
        let b = &self.t[id];
        let th = self.theme(b);
        let mut c = convert::color(&b.style, b.style.background.color);
        // Drop-downs look like fields until the page styles them.
        if matches!(b.kind, Kind::Control(controls::Control::Select(_))) && [Color::rgb(239, 239, 239), Color::rgb(107, 107, 107)].contains(&c) {
            c = th.field;
        }
        if self.doc.element(b.node).is_some_and(controls::is_button) || matches!(b.kind, Kind::Control(controls::Control::Color)) {
            let st = self.doc.element(b.node).map(|e| e.state()).unwrap_or_default();
            if !self.doc.is_disabled(b.node) {
                if st.contains(nw_dom::ElementState::ACTIVE) {
                    c = c.lerp(Color::WHITE, 0.3);
                } else if st.contains(nw_dom::ElementState::HOVER) {
                    c = c.lerp(Color::BLACK, 0.05);
                }
            }
        }
        self.list.fill_rrect(shape, c);
        self.frame_line(shape, 1.0, th.line);
    }

    /// Without border collapsing, rows only paint behind their cells.
    fn row_background(&mut self, id: BoxId, f: &Frame) {
        let t = self.t;
        let mut cells = Vec::new();
        let mut stack = vec![id];
        while let Some(x) = stack.pop() {
            match t[x].kind {
                Kind::Cell => cells.push(x),
                _ => stack.extend(&t[x].children),
            }
        }
        for c in cells {
            let r = self.rect(c);
            self.list.push(Cmd::PushClip(gfx::ClipShape::Rect(r)));
            self.background(&t[id].style, f);
            self.list.push(Cmd::PopClip);
        }
    }

    fn column_rules(&mut self, id: BoxId, f: &Frame) {
        let b = &self.t[id];
        let (m, r) = (&b.style.misc, f.area(GeometryBox::ContentBox));
        let Some((n, w, gap)) = crate::columns::columns_of(b, r.w).filter(|_| m.column_rule_style.is_visible()) else { return };
        let c = convert::color(&b.style, m.column_rule_color);
        let own = b.d.lines.as_ref().map_or(0.0, |l| l.lines.iter().map(|l| l.x0).fold(0.0, f32::max));
        let top = f.rect.y;
        let mut y0 = r.y;
        let kids = crate::columns::column_children(self.t, id);
        let mut kids = &kids[..];
        // Wrappers are looked through.
        let y_of = |k: BoxId| {
            let (mut y, mut at) = (self.t[k].d.y, self.t[k].parent);
            while at != id && at != BoxId::ROOT {
                y += self.t[at].d.y;
                at = self.t[at].parent;
            }
            y
        };
        loop {
            // Up to the next element across all columns.
            let k = kids.iter().position(|&c| self.t[c].spans_columns());
            let group = &kids[..k.unwrap_or(kids.len())];
            let span = k.map(|k| (y_of(kids[k]), &self.t[kids[k]].d));
            let y1 = span.map_or(r.bottom(), |(y, d)| top + y - d.margin.top);
            // Only between columns that have something in them.
            let right = group.iter().map(|&c| &self.t[c].d).map(|d| d.x.max(d.lines.as_ref().map_or(0.0, |l| l.w))).fold(own, f32::max);
            for i in 1..n {
                let x = i as f32 * (w + gap) - gap / 2.0;
                if x > right {
                    break;
                }
                let rule = Rect { x: r.x + x - m.column_rule_width / 2.0, y: y0, w: m.column_rule_width, h: y1 - y0 };
                self.list.push(Cmd::Border(Box::new(gfx::Border { outer: rule.into(), widths: [0.0, 0.0, 0.0, rule.w], colors: [c; 4], styles: [border_style(m.column_rule_style); 4] })));
            }
            let (Some(k), Some((y, d))) = (k, span) else { return };
            y0 = top + y + d.h + d.margin.bottom;
            kids = &kids[k + 1..];
        }
    }

    fn columns(&mut self, id: BoxId) {
        let t = self.t;
        let Some(info) = t[id].d.table.clone() else { return };
        let r = self.rect(id);
        let (Some(first), Some(last)) = (info.rows.first(), info.rows.last()) else { return };
        let (y, h) = (r.y + first.0, last.0 + last.1 - first.0);
        let mut col = 0usize;
        let each = |me: &mut Self, c: BoxId, from: usize, n: usize| {
            let end = (from + n).min(info.cols.len());
            if from < end {
                let (a, z) = (info.cols[from], info.cols[end - 1]);
                let (a, z) = if a.0 <= z.0 { (a, z) } else { (z, a) };
                let rect = Rect { x: r.x + a.0, y, w: z.0 + z.1 - a.0, h };
                me.background(&t[c].style, &Frame { rect, ..Frame::default() });
            }
        };
        for &c in &t[id].children {
            match t[c].kind {
                Kind::Col => {
                    each(self, c, col, t[c].span.0 as usize);
                    col += t[c].span.0 as usize;
                }
                Kind::ColGroup => {
                    let n: usize = t[c].children.iter().map(|&k| t[k].span.0 as usize).sum();
                    let n = if n > 0 { n } else { t[c].span.0 as usize };
                    each(self, c, col, n);
                    let mut k0 = col;
                    for &k in &t[c].children {
                        each(self, k, k0, t[k].span.0 as usize);
                        k0 += t[k].span.0 as usize;
                    }
                    col += n;
                }
                _ => {}
            }
        }
    }

    fn collapsed(&mut self, id: BoxId) {
        if self.probe.is_some() {
            return;
        }
        let g = self.s.at(id);
        self.state(g.own);
        let view = self.s.props[g.own as usize].bounds;
        for (r, b, side) in table::collapsed_lines(self.t, id, view.y - g.y - BEYOND, view.bottom() - g.y + BEYOND) {
            let (st, c) = table::border_of(self.t, b, side);
            let r = r.translate(g.x, g.y);
            let style = match border_style(st) {
                // Relief borders look the other way around in collapsed tables.
                gfx::BorderStyle::Inset => gfx::BorderStyle::Ridge,
                gfx::BorderStyle::Outset => gfx::BorderStyle::Groove,
                s => s,
            };
            if style == gfx::BorderStyle::Solid {
                self.list.fill_rect(r, c);
                continue;
            }
            let horizontal = side % 2 == 0;
            let widths = if horizontal { [r.h, 0.0, 0.0, 0.0] } else { [0.0, 0.0, 0.0, r.w] };
            self.list.push(Cmd::Border(Box::new(gfx::Border { outer: r.into(), widths, colors: [c; 4], styles: [style; 4] })));
        }
    }

    pub(crate) fn shadows(&mut self, style: &ComputedStyle, shape: &RRect, inner: bool) {
        for s in style.border.shadow.iter().rev().filter(|s| s.inset == inner) {
            let color = convert::color(style, s.color);
            if color.a > 0 {
                self.list.push(Cmd::Shadow(Box::new(gfx::Shadow { shape: *shape, dx: s.x, dy: s.y, blur: s.blur, spread: s.spread, color, inset: inner })));
            }
        }
    }

    /// `sides` is a bit set, top first.
    pub(crate) fn border(&mut self, style: &ComputedStyle, f: &Frame, sides: u8) {
        let b = &style.border;
        let mut widths = [f.border.top, f.border.right, f.border.bottom, f.border.left];
        for (i, w) in widths.iter_mut().enumerate() {
            if sides >> i & 1 == 0 {
                *w = 0.0;
            }
        }
        if widths == [0.0; 4] {
            return;
        }
        let colors = [b.color.top, b.color.right, b.color.bottom, b.color.left].map(|c| convert::color(style, c));
        let styles = [b.style.top, b.style.right, b.style.bottom, b.style.left].map(border_style);
        let mut outer = rounded(style, f.rect);
        for (i, c) in outer.radii.0.iter_mut().enumerate() {
            // Corners belong to fragments that have both adjoining sides.
            let (h, v) = ([0, 0, 2, 2][i], [3, 1, 1, 3][i]);
            if sides >> h & 1 == 0 || sides >> v & 1 == 0 {
                *c = (0.0, 0.0);
            }
        }
        self.list.push(Cmd::Border(Box::new(gfx::Border { outer, widths, colors, styles })));
    }

    fn replaced(&mut self, id: BoxId, r: &Replaced) {
        let b = &self.t[id];
        if !self.shown(b) || self.probe.is_some() {
            return;
        }
        let g = self.s.at(id);
        let content = inset(self.rect(id), &b.d.border.plus(&b.d.padding));
        if content.is_empty() {
            return;
        }
        let picture = match r {
            Replaced::Image(..) if b.part == Part::Main => self.res.element_image(self.doc, b.node),
            Replaced::Image(u, density) => self.res.image(u).map(|p| p.with_density(*density)),
            Replaced::Node => self.res.node_image(b.node).map(|image| Picture::Bitmap { image, density: 1.0 }),
            Replaced::Svg => {
                self.state(g.inner);
                let (svg, base, _) = crate::svgdom::build(self.doc, self.styles, self.res, b.node, &b.style);
                svg.draw(&mut self.list, content, &base, self.fonts);
                return;
            }
            Replaced::Frame => {
                if let Some(inner) = self.res.frame(b.node) {
                    self.state(g.inner);
                    self.list.push(Cmd::PushClip(gfx::ClipShape::Rect(content)));
                    self.list.push(Cmd::PushTransform(gfx::Affine::translate(content.x, content.y)));
                    self.list.append((*inner).clone());
                    self.list.push(Cmd::PopTransform);
                    self.list.push(Cmd::PopClip);
                }
                return;
            }
        };
        let Some(p) = picture else {
            if let Replaced::Image(u, _) = r
                && b.part == Part::Main
            {
                self.state(g.inner);
                self.missing(id, u, content);
            }
            return;
        };
        let n = p.natural();
        let l = &b.style.layout;
        let (nw, nh) = (n.w.unwrap_or(content.w), n.h.unwrap_or(content.h));
        let ratio = n.ratio.unwrap_or(content.w / content.h);
        let (w, h) = match l.object_fit {
            ObjectFit::Fill => (content.w, content.h),
            ObjectFit::Contain => fit(content.w, content.h, ratio, false),
            ObjectFit::Cover => fit(content.w, content.h, ratio, true),
            ObjectFit::None => (nw, nh),
            ObjectFit::ScaleDown => {
                let c = fit(content.w, content.h, ratio, false);
                if c.0 < nw { c } else { (nw, nh) }
            }
        };
        let dst = Rect { x: content.x + l.object_position.x.resolve(content.w - w), y: content.y + l.object_position.y.resolve(content.h - h), w, h };
        let around = content.inflate(0.01, 0.01);
        let inside = around.intersect(&dst) == dst;
        self.state(if inside && b.style.border.radius == Corners::default() { g.own } else { g.inner });
        match p {
            Picture::Bitmap { image, .. } => {
                let src = Rect { x: 0.0, y: 0.0, w: image.w as f32, h: image.h as f32 };
                let nearest = matches!(b.style.inherited.image_rendering, ImageRendering::Pixelated | ImageRendering::CrispEdges);
                self.list.push(Cmd::Image { image, src, dst, nearest });
            }
            Picture::Svg(s) => s.draw(&mut self.list, dst, &gfx::SvgStyle::default(), self.fonts),
        }
    }

    /// Alternative text of an image that is not available.
    fn missing(&mut self, id: BoxId, url: &str, r: Rect) {
        let b = &self.t[id];
        let alt = self.doc.attr(b.node, "alt").unwrap_or("").to_string();
        if r.w < 16.0 || r.h < 16.0 || url.is_empty() && alt.is_empty() {
            return;
        }
        // A small torn picture.
        let page = Rect { x: r.x + 1.0, y: r.y + 1.0, w: 14.0, h: 14.0 };
        self.frame_line(RRect::uniform(page, 2.0), 1.0, Color::rgb(160, 160, 160));
        let mut p = gfx::PathBuilder::new();
        p.move_to(page.x + 2.0, page.y + 12.0);
        p.line_to(page.x + 5.5, page.y + 6.0);
        p.line_to(page.x + 8.0, page.y + 9.5);
        p.line_to(page.x + 9.5, page.y + 7.5);
        p.line_to(page.x + 12.0, page.y + 12.0);
        p.close();
        if let Some(p) = p.finish() {
            self.list.push(Cmd::Fill { path: Arc::new(p), rule: gfx::FillRule::NonZero, brush: Color::rgb(120, 170, 120).into() });
        }
        let set = self.fonts.resolve(&convert::font_desc(&b.style.font, ""));
        let (runs, _) = gfx::shape_line(self.fonts, &set, &alt, None);
        self.list.push(Cmd::PushClip(gfx::ClipShape::Rect(r)));
        for run in runs {
            self.list.text(run, r.x + 18.0, r.y + set.metrics.ascent, convert::color(&b.style, b.style.text.color));
        }
        self.list.push(Cmd::PopClip);
    }

    // -----------------------------------------------------------------------------------------
    // Text

    /// Selected range of a text box in offsets of its node or control value.
    fn selection_of(&self, b: &LBox) -> Option<(u32, u32)> {
        match b.part {
            Part::Main => self.selected.get(&b.node).copied(),
            Part::Value => self.field.filter(|f| f.0 == b.node && f.1 < f.2).map(|f| (f.1, f.2)),
            _ => None,
        }
    }

    fn lines(&mut self, id: BoxId) {
        let t = self.t;
        let b = &t[id];
        let (Some(content), Some(lines)) = (&b.d.content, &b.d.lines) else { return };
        let g = self.s.at(id);
        let (ox, oy) = (g.x + b.d.border.left + b.d.padding.left - g.scroll.0, g.y + b.d.border.top + b.d.padding.top + b.d.shift - g.scroll.1);
        let mut outer = self.block_decorations(id);
        let caret = self.caret_in(id, content);
        let all = content;
        // Lines are in order, so skip straight to the visible ones.
        for (li, l) in lines.lines.iter().enumerate() {
            let content = lines.content(li, all);
            let first = b.first_line.as_ref().filter(|_| li == 0 && lines.first.is_some());
            let area = Rect { x: ox - 1e4, y: oy + l.y - l.h, w: 2e4 + b.d.w, h: l.h * 3.0 };
            let frags = lines.frags(l);
            if self.probe.is_none() && !self.s.sees(g.inner, &area.inflate(0.0, 40.0)) {
                continue;
            }
            if li == 1 && lines.first.is_some() {
                outer = self.block_decorations(id);
            }
            if let Some(s) = first.filter(|_| self.probe.is_none() && self.shown(b)) {
                self.decoration(s, s.font.size, &mut outer);
                let texts = frags.iter().filter(|f| matches!(f.kind, FragKind::Text { .. }));
                let (y0, y1) = texts.fold((f32::MAX, f32::MIN), |(a, z), f| (a.min(f.y), z.max(f.y + f.h)));
                if y1 > y0 {
                    self.state(g.inner);
                    let rect = Rect { x: ox + l.x0, y: oy + y0, w: l.x1 - l.x0, h: y1 - y0 };
                    self.background(s, &Frame { rect, ..Frame::default() });
                }
            }
            let mut group: Option<BoxId> = None;
            for f in frags {
                let bx = if f.bx == u32::MAX { id } else { b.inline_boxes[f.bx as usize] };
                let fb = &t[bx];
                // `opacity` on inline boxes.
                if self.probe.is_none() {
                    let o = if bx == id { None } else { self.faded(bx, id) };
                    if o != group {
                        // Ends the clips of what was inside the group first.
                        self.state(g.inner);
                        if group.is_some() {
                            self.list.push(Cmd::PopLayer);
                        }
                        if let Some(o) = o {
                            self.list.push(Cmd::PushLayer(Box::new(gfx::Layer { opacity: t[o].style.effects.opacity, ..Default::default() })));
                        }
                        group = o;
                    }
                }
                let off = if bx == id { (0.0, 0.0) } else { self.s.at(bx).off };
                let (x, y) = (ox + f.x + off.0, oy + f.y + off.1);
                match &f.kind {
                    FragKind::Atomic => {
                        if !self.s.at(bx).listed && !fb.floats() {
                            self.context(bx);
                        }
                    }
                    FragKind::Box { first, last } => {
                        let r = Rect { x, y, w: f.w, h: f.h };
                        let mut joined = None;
                        if !(*first && *last) && fb.style.background.layers().next().is_some() {
                            let part = |o: &&Frag| o.bx == f.bx && matches!(o.kind, FragKind::Box { .. });
                            let parts = || lines.lines.iter().flat_map(|l| lines.frags(l)).filter(part);
                            let before: f32 = parts().take_while(|o| !std::ptr::eq(*o, f)).map(|o| o.w).sum();
                            joined = Some((x - before, parts().map(|o| o.w).sum()));
                        }
                        self.inline_decor(bx, r, *first, *last, joined, g.inner);
                    }
                    FragKind::Around => {}
                    FragKind::Text { start, end, run, .. } => {
                        if self.probe.is_some() {
                            // Text fills its line for the purpose of clicking.
                            let r = Rect { x, y: oy + l.y + off.1, w: f.w, h: l.h };
                            let r = r.union(&Rect { x, y, w: f.w, h: f.h });
                            if let Some((px, _)) = self.point(g.inner) {
                                let node = text_node(fb).map(|n| (n, content.to_dom(f.bx, content.byte_at(f, px - x))));
                                self.try_hit(bx, g.inner, &r.into(), node);
                            }
                            continue;
                        }
                        if !self.shown(fb) {
                            continue;
                        }
                        let _ = (start, end);
                        let line = Rect { x, y: oy + l.y + off.1, w: f.w, h: l.h };
                        self.state(g.inner);
                        let own = first.map(|s| crate::inline::rebase(&fb.style, &b.style, s));
                        self.text(id, bx, own.as_ref().unwrap_or(&fb.style), content, f, run.as_ref(), (x, oy + f.base + off.1), line, &outer);
                    }
                }
            }
            if group.is_some() {
                self.state(g.inner);
                self.list.push(Cmd::PopLayer);
            }
            // Outlines of inline boxes go above the text.
            if self.probe.is_none() {
                for (i, f) in frags.iter().enumerate() {
                    let Some(&own) = b.inline_boxes.get(f.bx as usize) else { continue };
                    let fb = &t[own];
                    let f = match f.kind {
                        FragKind::Box { .. } => f,
                        // Around the block itself rather than its line.
                        FragKind::Around => frags[i..].iter().find(|f| matches!(f.kind, FragKind::Atomic)).unwrap_or(f),
                        _ => continue,
                    };
                    if fb.style.border.outline_width > 0.0 && self.shown(fb) {
                        let off = self.s.at(own).off;
                        self.state(g.inner);
                        let r = Rect { x: ox + f.x + off.0, y: oy + f.y + off.1, w: f.w, h: f.h };
                        self.draw_outline(&fb.style, rounded(&fb.style, r), false);
                    }
                }
            }
        }
        if let Some((r, c)) = caret
            && self.probe.is_none()
        {
            self.state(g.inner);
            self.list.fill_rect(r.translate(ox, oy), c);
        }
    }

    /// Closest inline ancestor (or self) below `stop` that is translucent.
    fn faded(&self, mut id: BoxId, stop: BoxId) -> Option<BoxId> {
        while id != stop && id != BoxId::ROOT {
            let b = &self.t[id];
            if b.kind == Kind::Inline && b.style.effects.opacity < 1.0 {
                return Some(id);
            }
            id = b.parent;
        }
        None
    }

    /// The caret, relative to the content box of `id`.
    fn caret_in(&self, id: BoxId, content: &InlineContent) -> Option<(Rect, Color)> {
        if !self.opts.caret_visible || self.probe.is_some() {
            return None;
        }
        let b = &self.t[id];
        let (node, at) = match self.field {
            Some((n, a, z, caret)) if b.part == Part::Anon && b.node == n && a == z => (n, caret),
            _ => {
                let c = self.opts.caret?;
                let tb = self.t.text_box(c.0, c.1)?;
                if self.t[tb].container != id {
                    return None;
                }
                c
            }
        };
        let r = caret_rect(self.t, id, content, node, at)?;
        let owner = &self.t[if b.part == Part::Anon { b.parent } else { id }].style;
        if owner.misc.appearance == Appearance::None && b.part == Part::Anon && self.doc.is_disabled(node) {
            return None;
        }
        let c = owner.inherited.caret_color.map_or(owner.color(), |c| owner.resolve_color(c));
        Some((Rect { w: 1.0, ..r }, convert::abs_color(c)))
    }

    fn inline_decor(&mut self, id: BoxId, r: Rect, first: bool, last: bool, joined: Option<(f32, f32)>, state: u32) {
        let t = self.t;
        let b = &t[id];
        let style = &b.style;
        if self.probe.is_some() {
            return self.try_hit(id, state, &rounded(style, r), None);
        }
        let bg = &style.background;
        let bd = &style.border;
        if !self.shown(b) || bg.color.is_transparent() && bg.layers().next().is_none() && bd.width == Sides::all(0.0) && bd.shadow.is_empty() {
            return;
        }
        self.state(state);
        let ltr = style.text.direction == Direction::Ltr;
        let (left, right) = if ltr { (first, last) } else { (last, first) };
        let mut f = Frame::of(b, r);
        // Without the border and padding at the real ends.
        f.joined = joined.map(|(x, w)| match style.background.layers().next().map(|l| l.origin) {
            Some(GeometryBox::PaddingBox) => (x + f.border.left, w - f.border.w()),
            Some(GeometryBox::ContentBox) => (x + f.border.left + f.padding.left, w - f.border.w() - f.padding.w()),
            _ => (x, w),
        });
        if !left {
            (f.border.left, f.padding.left) = (0.0, 0.0);
        }
        if !right {
            (f.border.right, f.padding.right) = (0.0, 0.0);
        }
        // Sliced boxes only round their real ends.
        let cut = !(left && right) && *style.border != Default::default();
        let mut sliced = None;
        if cut {
            let mut s = (**style).clone();
            let b = Rc::make_mut(&mut s.border);
            if !left {
                (b.radius.top_left, b.radius.bottom_left) = Default::default();
            }
            if !right {
                (b.radius.top_right, b.radius.bottom_right) = Default::default();
            }
            sliced = Some(s);
        }
        let style = sliced.as_ref().unwrap_or(style);
        let shape = rounded(style, r);
        self.shadows(style, &shape, false);
        self.background(style, &f);
        self.shadows(style, &shape, true);
        self.border(style, &f, 0b0101 | (right as u8) << 1 | (left as u8) << 3);
    }

    /// `size` is the font size of the inline box or block the lines are drawn for.
    fn decoration(&self, style: &ComputedStyle, size: f32, out: &mut Vec<Decoration>) {
        let m = &style.misc;
        if m.decoration_line.is_empty() {
            return;
        }
        let thickness = match &m.decoration_thickness {
            TextDecorationThickness::Length(l) => l.resolve(size),
            _ => size / 10.0,
        };
        out.push(Decoration {
            line: m.decoration_line,
            style: m.decoration_style,
            color: convert::color(style, if m.decoration_color == nw_dom::color::Color::CurrentColor { style.text.fill_color } else { m.decoration_color }),
            thickness: thickness.max(1.0),
            offset: style.text.underline_offset.as_ref().map(|o| o.resolve(size)),
            under: style.text.underline_position == UnderlinePosition::Under,
            size,
            skip: style.text.skip_ink != SkipInk::None,
        });
    }

    /// Decorations that a block container inherits from itself and its block ancestors.
    fn block_decorations(&self, mut id: BoxId) -> Vec<Decoration> {
        let mut out = Vec::new();
        let size = self.t[id].style.font.size;
        loop {
            let b = &self.t[id];
            self.decoration(&b.style, size, &mut out);
            if id == BoxId::ROOT || b.inline_level && b.kind != Kind::Inline || !b.in_flow() {
                return out;
            }
            id = b.parent;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, id: BoxId, bx: BoxId, style: &ComputedStyle, content: &InlineContent, f: &Frag, run: Option<&Arc<GlyphRun>>, at: (f32, f32), line: Rect, outer: &[Decoration]) {
        let b = &self.t[bx];
        let (x, y) = at;
        let mut decos = Vec::new();
        let mut p = b.parent;
        if bx != id {
            while p != id && p != BoxId::ROOT && self.t[p].kind == Kind::Inline {
                let style = &self.t[p].style;
                self.decoration(style, style.font.size, &mut decos);
                p = self.t[p].parent;
            }
        }
        let fill = convert::color(style, style.text.fill_color);
        // Highlights and selection, with the color of the text on them.
        let mut picked: Vec<(Rect, Color)> = Vec::new();
        let mut lines: Vec<(Rect, Vec<Decoration>)> = Vec::new();
        let el = if b.part == Part::Main { self.doc.flat_parent_element(b.node) } else { Some(b.node) };
        // The place of offsets into the node that fall into this fragment.
        let part = |a: u32, z: u32| {
            let FragKind::Text { start, end, .. } = &f.kind else { return None };
            let (a, z) = (content.byte_of_dom(f.bx, a).unwrap_or(0), content.byte_of_dom(f.bx, z).unwrap_or(0));
            let (a, z) = (a.clamp(*start, *end), z.clamp(*start, *end));
            let (x0, x1) = (content.x_in(f, a), content.x_in(f, z));
            let (x0, x1) = (x0.min(x1), x0.max(x1));
            // Selected line breaks show as a sliver.
            let w = if x1 - x0 < 0.5 && run.is_none() { style.font.size * 0.25 } else { x1 - x0 };
            (a < z).then_some(Rect { x: x + x0, w, ..line })
        };
        if matches!(b.part, Part::Main | Part::Value)
            && let Some(marks) = self.marked.get(&b.node)
        {
            for &(a, z, i) in marks {
                if let Some(mut r) = part(a, z) {
                    let (fg, bg) = match self.opts.highlights[i].1 {
                        Mark::Colors(fg, bg) => (fg, bg),
                        Mark::Styled(which) => {
                            let Some(s) = el.and_then(|e| self.styles.pseudo_style(e, which)) else { continue };
                            // As high as the text, not the line.
                            (r.y, r.h) = (y - f.base + f.y, f.h);
                            let mut list = Vec::new();
                            self.decoration(&s, style.font.size, &mut list);
                            lines.push((r, list));
                            (Some(convert::color(&s, s.text.color)), convert::color(&s, s.background.color))
                        }
                    };
                    self.list.fill_rect(r, bg);
                    picked.extend(fg.filter(|&c| c != fill || !picked.is_empty()).map(|c| (r, c)));
                }
            }
        }
        if let Some((a, z)) = self.selection_of(b)
            && let Some(r) = part(a, z)
        {
            let custom = el.and_then(|e| self.styles.pseudo_style(e, PseudoElement::Selection));
            let dark = fill.luminance() > 0.6;
            let (bg, fg) = match &custom {
                Some(s) => (convert::color(s, s.background.color), convert::color(s, s.text.color)),
                None => (if dark { Color::rgba(76, 133, 214, 140) } else { Color::rgba(51, 144, 255, 90) }, fill),
            };
            self.list.fill_rect(r, bg);
            if fg != fill || !picked.is_empty() {
                picked.push((r, fg));
            }
        }
        for s in style.text.shadow.iter().rev() {
            if let Some(run) = run {
                self.list.push(Cmd::Text { run: run.clone(), x: x + s.x, y: y + s.y, brush: Brush::Solid(convert::color(style, s.color)), blur: s.blur });
            }
        }
        for d in outer.iter().chain(&decos).rev() {
            for (l, k) in [(TextDecorationLine::UNDERLINE, 0), (TextDecorationLine::OVERLINE, 1)] {
                if d.line.contains(l) {
                    self.decorate(d, k, style, run, x, y, f.w);
                }
            }
        }
        if let Some(run) = run {
            if let Some(t) = self.s.at(bx).text_bg {
                let tb = &self.t[t];
                let fr = Frame::of(tb, self.rect(t));
                for br in self.text_brushes(&tb.style, &fr) {
                    self.list.text(run.clone(), x, y, br);
                }
            }
            // The color of highlighted text replaces that of the text: from where to where which one goes.
            let k = self.scale;
            let snap = |x: f32| (x * k).round() / k;
            let mut parts = vec![(x - 1e5, x + 1e5, fill)];
            for (r, fg) in &picked {
                let (a, z) = (snap(r.x), snap(r.x + r.w));
                parts = parts.iter().flat_map(|&(from, to, c)| [(from, to.min(a), c), (from.max(z), to, c)]).filter(|p| p.0 < p.1).collect();
                parts.push((a, z, *fg));
            }
            for (from, to, color) in parts.into_iter().filter(|p| p.2.a > 0) {
                if picked.is_empty() {
                    self.list.text(run.clone(), x, y, color);
                } else {
                    let clip = Rect { x: from, y: line.y - line.h, w: to - from, h: 3.0 * line.h };
                    self.list.push(Cmd::PushClip(gfx::ClipShape::Rect(clip)));
                    self.list.text(run.clone(), x, y, color);
                    self.list.push(Cmd::PopClip);
                }
            }
            let sw = style.text.stroke_width;
            if sw > 0.0 {
                let c = convert::color(style, style.text.stroke_color);
                for g in &run.glyphs {
                    let m = gfx::PathTransform::from_translate(x + g.x, y + g.y);
                    if let Some(p) = run.font.glyph_path(g.id, run.size).and_then(|p| p.transform(m)) {
                        self.list.push(Cmd::Stroke { path: Arc::new(p), stroke: Box::new(gfx::Stroke { width: sw, ..Default::default() }), brush: Brush::Solid(c) });
                    }
                }
            }
        }
        for d in outer.iter().chain(&decos).rev() {
            if d.line.contains(TextDecorationLine::LINE_THROUGH) {
                self.decorate(d, 2, style, run, x, y, f.w);
            }
        }
        for (r, list) in lines {
            self.list.push(Cmd::PushClip(gfx::ClipShape::Rect(Rect { y: r.y - r.h, h: 3.0 * r.h, ..r })));
            for d in &list {
                for (l, k) in [(TextDecorationLine::UNDERLINE, 0), (TextDecorationLine::OVERLINE, 1), (TextDecorationLine::LINE_THROUGH, 2)] {
                    if d.line.contains(l) {
                        self.decorate(d, k, style, run, x, y, f.w);
                    }
                }
            }
            self.list.push(Cmd::PopClip);
        }
    }

    /// One decoration line: 0 under, 1 over, 2 through.
    #[allow(clippy::too_many_arguments)]
    fn decorate(&mut self, d: &Decoration, kind: u8, style: &ComputedStyle, run: Option<&Arc<GlyphRun>>, x: f32, base: f32, w: f32) {
        if w <= 0.0 || d.color.a == 0 {
            return;
        }
        let k = self.scale;
        let t = ((d.thickness * k).floor().max(1.0)) / k;
        let m = run.map(|r| r.font.metrics(d.size));
        let y = match kind {
            0 => match d.offset {
                Some(o) => base + o,
                None if d.under => base + m.map_or(d.size * 0.25, |m| m.descent),
                None => base + (t / 2.0).ceil().max(1.0),
            },
            1 => base - m.map_or(d.size * 0.9, |m| m.ascent),
            _ => base - m.map_or(d.size * 0.3, |m| m.x_height / 2.0).max(1.0) - t / 2.0,
        };
        let y = (y * k).round() / k;
        // Leave gaps around descenders.
        let mut spans = vec![(x, x + w)];
        if kind == 0
            && d.skip
            && matches!(d.style, TextDecorationStyle::Solid | TextDecorationStyle::Double | TextDecorationStyle::Wavy)
            && let Some(run) = run
            && !run.font.is_color()
        {
            let pad = t.max(1.0);
            for g in &run.glyphs {
                if let Some((a, b)) = self.ink_in(run, g.id, y - base - g.y - 0.5, y - base - g.y + t + 0.5) {
                    let (a, b) = (x + g.x + a - pad, x + g.x + b + pad);
                    if let Some(last) = spans.pop() {
                        if a > last.0 {
                            spans.push((last.0, a.min(last.1)));
                        }
                        if b < last.1 {
                            spans.push((b.max(last.0), last.1));
                        } else {
                            // The rest of the run is covered by this glyph.
                            spans.push((last.1, last.1));
                        }
                    }
                }
            }
        }
        let _ = style;
        for (a, b) in spans {
            if b - a < 0.3 {
                continue;
            }
            let r = Rect { x: a, y, w: b - a, h: t };
            match d.style {
                TextDecorationStyle::Solid => self.list.fill_rect(r, d.color),
                TextDecorationStyle::Double => {
                    self.list.fill_rect(r, d.color);
                    self.list.fill_rect(Rect { y: y + 2.0 * t, ..r }, d.color);
                }
                TextDecorationStyle::Wavy => self.wave(a, y + t, b - a, t, Brush::Solid(d.color)),
                TextDecorationStyle::Dotted | TextDecorationStyle::Dashed => {
                    // Dash phase follows the page so that neighbouring fragments join up.
                    let (on, off) = if d.style == TextDecorationStyle::Dotted { (t, t) } else { (t * 3.0, t * 2.0) };
                    let mut p = (a / (on + off)).floor() * (on + off);
                    while p < b {
                        let q = Rect::from_edges(p.max(a), y, (p + on).min(b), y + t);
                        if q.w > 0.0 {
                            let dot = d.style == TextDecorationStyle::Dotted && t >= 2.0;
                            self.list.fill_rrect(RRect::uniform(q, if dot { t / 2.0 } else { 0.0 }), d.color);
                        }
                        p += on + off;
                    }
                }
            }
        }
    }

    fn ink_in(&self, run: &GlyphRun, glyph: u32, y0: f32, y1: f32) -> Option<(f32, f32)> {
        let key = (run.font.id, glyph, run.size.to_bits(), (y0 * 4.0) as i32, (y1 * 4.0) as i32);
        if let Some(v) = self.ink.borrow().get(&key) {
            return *v;
        }
        let v = run.font.glyph_path(glyph, run.size).and_then(|p| {
            let b = p.bounds();
            if b.bottom() <= y0 || b.top() >= y1 {
                return None;
            }
            let (mut lo, mut hi) = (f32::MAX, f32::MIN);
            let mut add = |a: (f32, f32), b: (f32, f32)| {
                let (a, b) = if a.1 <= b.1 { (a, b) } else { (b, a) };
                if b.1 < y0 || a.1 > y1 {
                    return;
                }
                let at = |y: f32| if b.1 - a.1 < 1e-6 { a.0 } else { a.0 + (b.0 - a.0) * ((y - a.1) / (b.1 - a.1)).clamp(0.0, 1.0) };
                for x in [at(y0.max(a.1)), at(y1.min(b.1)), if a.1 >= y0 { a.0 } else { at(y0) }] {
                    lo = lo.min(x);
                    hi = hi.max(x);
                }
            };
            let mut cur = (0.0, 0.0);
            let mut start = cur;
            for s in p.segments() {
                use gfx::PathSegment as S;
                match s {
                    S::MoveTo(q) => {
                        cur = (q.x, q.y);
                        start = cur;
                    }
                    S::LineTo(q) => {
                        add(cur, (q.x, q.y));
                        cur = (q.x, q.y);
                    }
                    S::QuadTo(c, q) => {
                        let a = cur;
                        for i in 1..=6 {
                            let t = i as f32 / 6.0;
                            let u = 1.0 - t;
                            let n = (u * u * a.0 + 2.0 * u * t * c.x + t * t * q.x, u * u * a.1 + 2.0 * u * t * c.y + t * t * q.y);
                            add(cur, n);
                            cur = n;
                        }
                    }
                    S::CubicTo(c, e, q) => {
                        let a = cur;
                        for i in 1..=8 {
                            let t = i as f32 / 8.0;
                            let u = 1.0 - t;
                            let f = |a: f32, c: f32, e: f32, q: f32| u * u * u * a + 3.0 * u * u * t * c + 3.0 * u * t * t * e + t * t * t * q;
                            let n = (f(a.0, c.x, e.x, q.x), f(a.1, c.y, e.y, q.y));
                            add(cur, n);
                            cur = n;
                        }
                    }
                    S::Close => {
                        add(cur, start);
                        cur = start;
                    }
                }
            }
            (hi > lo).then_some((lo, hi))
        });
        self.ink.borrow_mut().insert(key, v);
        v
    }
}

/// The DOM node that positions inside a text box refer to.
pub(crate) fn text_node(b: &LBox) -> Option<NodeId> {
    matches!(b.part, Part::Main | Part::Value).then_some(b.node)
}

/// The filters of a canvas, whose font has the size `em`. `url(#…)` finds nothing.
pub fn parse_filter(css: &str, em: f32) -> Option<Vec<gfx::Filter>> {
    Some(filters(&ComputedStyle::initial(), &nw_dom::effects::parse_filter(css, em)?, |_| None))
}
/// `find` looks for `url(#…)`.
pub(crate) fn filters(style: &ComputedStyle, f: &[FilterOp], find: impl Fn(&str) -> Option<gfx::Filter>) -> Vec<gfx::Filter> {
    use gfx::Filter as F;
    f.iter()
        .filter_map(|f| {
            Some(match f {
                FilterOp::Blur(r) if *r <= 0.0 => return None,
                FilterOp::Blur(r) => F::Blur(*r),
                FilterOp::Brightness(v) => F::Brightness(*v),
                FilterOp::Contrast(v) => F::Contrast(*v),
                FilterOp::Grayscale(v) => F::Grayscale(*v),
                FilterOp::HueRotate(d) => F::HueRotate(d.to_radians()),
                FilterOp::Invert(v) => F::Invert(*v),
                FilterOp::Opacity(v) => F::Opacity(*v),
                FilterOp::Saturate(v) => F::Saturate(*v),
                FilterOp::Sepia(v) => F::Sepia(*v),
                FilterOp::DropShadow(s) => F::DropShadow { dx: s.x, dy: s.y, sigma: s.blur, color: convert::color(style, s.color) },
                FilterOp::Url(u) => find(u.trim_start_matches('#'))?,
            })
        })
        .collect()
}

fn controls_native(p: &Painter, id: BoxId) -> bool {
    let b = &p.t[id];
    let picker = b.part == Part::Value && b.kind == Kind::Block && b.inline_level;
    let button = picker || b.center && p.doc.element(b.node).is_some_and(controls::is_button);
    (button || matches!(b.kind, Kind::Control(_))) && crate::widgets::untouched(b, button)
}

pub(crate) fn border_style(s: BorderStyle) -> gfx::BorderStyle {
    use gfx::BorderStyle as B;
    match s {
        BorderStyle::None | BorderStyle::Hidden => B::None,
        BorderStyle::Dotted => B::Dotted,
        BorderStyle::Dashed => B::Dashed,
        BorderStyle::Solid | BorderStyle::Auto => B::Solid,
        BorderStyle::Double => B::Double,
        BorderStyle::Groove => B::Groove,
        BorderStyle::Ridge => B::Ridge,
        BorderStyle::Inset => B::Inset,
        BorderStyle::Outset => B::Outset,
    }
}

/// Where a caret at `at` goes inside an inline formatting context, relative to its content box.
pub(crate) fn caret_rect(t: &Tree, id: BoxId, content: &InlineContent, node: NodeId, at: u32) -> Option<Rect> {
    let b = &t[id];
    let lines = b.d.lines.as_ref()?;
    let tb = t.text_box(node, at)?;
    let bx = b.inline_boxes.iter().position(|&k| k == tb)? as u32;
    let empty = t[b.inline_boxes[bx as usize]].part == Part::Placeholder;
    let all = content;
    let mut best: Option<Rect> = None;
    for (li, l) in lines.lines.iter().enumerate() {
        let content = lines.content(li, all);
        let byte = if empty { content.byte_of_dom(bx, 0)? } else { content.byte_of_dom(bx, at)? };
        for f in lines.frags(l) {
            let FragKind::Text { start, end, .. } = &f.kind else { continue };
            if f.bx != bx || byte < *start || byte > *end {
                continue;
            }
            // At a boundary prefer the fragment that starts here: the next line after a break.
            let newline = *end > *start && content.text.as_bytes().get(*start as usize) == Some(&b'\n');
            if newline && byte == *end {
                continue;
            }
            best = Some(Rect { x: f.x + content.x_in(f, byte), y: f.y, w: 0.0, h: f.h });
        }
    }
    best
}
