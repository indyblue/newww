//! Geometry questions scripts and input handling ask: rects, scroll metrics, carets, hits.

use crate::boxes::*;
use crate::columns::columns_of;
use crate::geometry::inset;
use crate::inline::{Frag, FragKind, InlineContent};
use crate::paint::{Hit, PaintOptions, Painter, Position, TextRange, caret_rect, selected_text, text_node};
use crate::scene::{Geo, Scene, Stage, SvgShapes};
use crate::{LayoutEngine, Resources};
use nw_dom::values::*;
use nw_dom::{Document, NodeId, StyleEngine};
use nw_gfx::{Affine, DisplayList, PageBreaks, Path, Rect};
use std::rc::Rc;
use std::sync::Arc;

/// Used values for `getComputedStyle`, in CSS px.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Used {
    /// Border box size.
    pub width: f32,
    pub height: f32,
    /// Top, right, bottom, left.
    pub margin: [f32; 4],
    pub border: [f32; 4],
    pub padding: [f32; 4],
}

/// An element inside an inline `<svg>`.
pub struct SvgBox {
    /// In the element's own coordinates, without strokes.
    pub bbox: Rect,
    /// From there to CSS px of the `<svg>`'s content box, and to those of the viewport.
    pub ctm: Affine,
    pub screen: Affine,
    /// In the viewport, with strokes.
    pub rect: Rect,
    /// Outline of basic shapes.
    pub path: Option<Arc<Path>>,
}

impl LayoutEngine {
    fn svg_content(&self, s: &Scene, id: BoxId) -> Rect {
        let (b, g) = (&self.tree[id], s.at(id));
        inset(Rect { x: g.x, y: g.y, w: b.d.w, h: b.d.h }, &b.d.border.plus(&b.d.padding))
    }
    fn svg_shapes(&self, s: &Scene, doc: &Document, styles: &StyleEngine, id: BoxId) -> SvgShapes {
        if let Some(v) = s.svg.borrow().get(&id) {
            return v.clone();
        }
        let b = &self.tree[id];
        let (svg, base, keys) = crate::svgdom::build(doc, styles, &(), b.node, &b.style);
        let shapes = svg.shapes(self.svg_content(s, id), &base, &self.fonts);
        let v = Rc::new(shapes.into_iter().map(|x| (keys[x.key as usize - 1], x)).collect::<Vec<_>>());
        s.svg.borrow_mut().insert(id, v.clone());
        v
    }

    /// Geometry of an `<svg>` element or one inside it, if it is rendered.
    pub fn svg_box(&self, doc: &Document, styles: &StyleEngine, node: NodeId) -> Option<SvgBox> {
        let id = doc.flat_ancestors(node).find_map(|n| self.tree.by_node.get(&n))?;
        if self.tree[*id].kind != Kind::Replaced(Replaced::Svg) {
            return None;
        }
        let s = self.scene_with(doc, *id);
        let all = self.svg_shapes(&s, doc, styles, *id);
        let shape = &all.iter().rev().find(|x| x.0 == node)?.1;
        let content = self.svg_content(&s, *id);
        let screen = s.to_view(s.at(*id).inner).then(&shape.ctm);
        Some(SvgBox {
            bbox: shape.bbox,
            ctm: Affine::translate(-content.x, -content.y).then(&shape.ctm),
            screen,
            rect: screen.map_rect(&shape.stroke_box),
            path: shape.path.clone(),
        })
    }

    /// The shape at a point given in the coordinates around the `<svg>`'s content.
    fn svg_hit(&self, s: &Scene, doc: &Document, styles: &StyleEngine, id: BoxId, (x, y): (f32, f32)) -> Option<NodeId> {
        let all = self.svg_shapes(s, doc, styles, id);
        let hit = all.iter().rev().find(|(n, shape)| {
            use PointerEvents as P;
            let p = styles.style_of(*n).map_or(P::Auto, |s| s.inherited.pointer_events);
            let (fill, stroke) = match p {
                P::None => return false,
                P::Auto | P::VisiblePainted | P::Painted => (shape.filled, shape.stroke.is_some()),
                P::VisibleFill | P::Fill => (true, false),
                P::VisibleStroke | P::Stroke => (false, true),
                P::Visible | P::All | P::BoundingBox => (true, true),
            };
            (shape.visible || matches!(p, P::Painted | P::Fill | P::Stroke | P::All)) && shape.hit(x, y, fill, stroke)
        });
        hit.map(|h| h.0)
    }

    fn stage<'a>(&'a self, doc: &'a Document) -> Stage<'a> {
        Stage { t: &self.tree, doc, fonts: &self.fonts, viewport: self.viewport }
    }

    /// Where the boxes in view are.
    fn scene(&self, doc: &Document) -> Rc<Scene> {
        let mut c = self.scene.borrow_mut();
        match &*c {
            Some((v, s)) if *v == doc.scroll_version() => s.clone(),
            _ => {
                let s = Rc::new(Scene::build(self.stage(doc), false));
                *c = Some((doc.scroll_version(), s.clone()));
                s
            }
        }
    }

    /// The same with the box `id`, wherever it is.
    fn scene_with(&self, doc: &Document, id: BoxId) -> Rc<Scene> {
        let s = self.scene(doc);
        if s.has(id) {
            return s;
        }
        drop(s);
        let mut c = self.scene.borrow_mut();
        let s = &mut c.as_mut().expect("just made").1;
        Rc::make_mut(s).add(self.stage(doc), id);
        s.clone()
    }

    /// Paint the visible part of the document. Call after `layout`.
    pub fn paint(&self, doc: &Document, styles: &StyleEngine, res: &dyn Resources, opts: &PaintOptions) -> DisplayList {
        let only = opts.only.and_then(|n| self.tree.by_node.get(&n));
        let s = self.scene_with(doc, only.copied().unwrap_or(BoxId::ROOT));
        Painter::new(&self.tree, &s, doc, styles, res, &self.fonts, self.viewport, self.scale, opts, &self.ink).paint()
    }

    /// Paint all of the document, scrolled to the top, on a canvas of its size, and tell where it
    /// may be cut. For paper.
    pub fn paint_whole(&self, doc: &Document, styles: &StyleEngine, res: &dyn Resources, opts: &PaintOptions) -> (DisplayList, (f32, f32), PageBreaks) {
        let d = &self.tree[BoxId::ROOT].d;
        let size = (self.viewport.0.max(d.scroll_w), self.viewport.1.max(d.scroll_h));
        let s = Scene::build(Stage { viewport: size, ..self.stage(doc) }, true);
        let mut breaks = PageBreaks::default();
        // Breaks before the first or after the last box of the document change nothing.
        self.page_breaks(&s, BoxId::ROOT, &mut breaks);
        (Painter::new(&self.tree, &s, doc, styles, res, &self.fonts, size, self.scale, opts, &self.ink).paint(), (size.0, d.scroll_h), breaks)
    }

    /// Collect what `break-*` ask for below a box. Returns where a page has to start before its
    /// first child and whether one ends after its last, which is up to the box around it.
    fn page_breaks(&self, s: &Scene, id: BoxId, out: &mut PageBreaks) -> (Option<f32>, bool) {
        let forced = |v| matches!(v, BreakValue::Page | BreakValue::Always | BreakValue::All | BreakValue::Left | BreakValue::Right);
        let avoid = |v| matches!(v, BreakValue::Avoid | BreakValue::AvoidPage);
        let place = |k: BoxId| {
            let (g, d) = (s.at(k), &self.tree[k].d);
            let r = s.to_view(g.own).map_rect(&Rect::new(g.x, g.y, d.w, d.h));
            (r.y, r.bottom())
        };
        let mut before = None;
        // The box above: its end, whether a page ends after it, and where the part to keep with
        // the next one starts.
        let mut last: Option<(f32, bool, Option<f32>)> = None;
        for &k in &self.tree[id].children {
            let b = &self.tree[k];
            if b.is_text() {
                continue;
            }
            let l = &b.style.layout;
            let (top, bottom) = place(k);
            if avoid(l.break_inside) && bottom > top {
                out.whole.push((top, bottom));
            }
            let inside = if columns_of(b, b.d.w).is_some() { (None, false) } else { self.page_breaks(s, k, out) };
            if !b.in_flow() || b.inline_level {
                continue;
            }
            // A few lines of a neighbour are enough to be together with it.
            let some = b.style.font.size * 2.5;
            // Margins below a break stay, also those of a first child that stick out.
            let edge = top - b.d.margin.top.max(0.0);
            let start = inside.0.map(|y| y.min(edge)).or(forced(l.break_before).then_some(edge));
            match last {
                None => before = start,
                Some((_, after, _)) if after || start.is_some() => out.forced.push(start.unwrap_or(edge)),
                Some((end, _, keep)) if keep.is_some() || avoid(l.break_before) => {
                    out.whole.push((keep.unwrap_or(end - some), bottom.min(top + some)));
                }
                _ => {}
            }
            last = Some((bottom, forced(l.break_after) || inside.1, avoid(l.break_after).then_some(top)));
        }
        (before, last.is_some_and(|l| l.1))
    }

    /// The topmost element at a viewport point, as mouse events see it.
    pub fn hit_test(&self, doc: &Document, styles: &StyleEngine, x: f32, y: f32) -> Option<Hit> {
        if x < 0.0 || y < 0.0 || x >= self.viewport.0 || y >= self.viewport.1 {
            return None;
        }
        let s = self.scene(doc);
        let opts = PaintOptions::default();
        let hit = Painter::new(&self.tree, &s, doc, styles, &(), &self.fonts, self.viewport, self.scale, &opts, &self.ink).probe(x, y);
        let (id, text, scrollbar) = hit.unwrap_or((BoxId::ROOT, None, None));
        let mut b = &self.tree[id];
        let mut bx = id;
        // Anonymous boxes and text belong to the element around them.
        while b.is_text() && b.part == Part::Main && b.parent != BoxId::ROOT && doc.node(b.node).is_text() {
            bx = b.parent;
            b = &self.tree[bx];
        }
        let node = if doc.element(b.node).is_some() {
            b.node
        } else {
            doc.flat_parent_element(self.tree[id].node).or(doc.document_element())?
        };
        if let Some(main) = self.tree.by_node.get(&node) {
            bx = *main;
        }
        let g = s.at(bx);
        let (px, py) = unclipped(&s, g.own, x, y);
        let svg = self.tree[bx].kind == Kind::Replaced(Replaced::Svg);
        let node = svg.then_some(bx).and_then(|b| self.svg_hit(&s, doc, styles, b, unclipped(&s, g.inner, x, y))).unwrap_or(node);
        Some(Hit { node, x: px - g.x, y: py - g.y, text, scrollbar })
    }

    fn view_rect(&self, s: &Scene, state: u32, r: Rect) -> Rect {
        if state == 0 { r } else { s.to_view(state).map_rect(&r) }
    }

    /// Top left of the content of a box, scrolled.
    fn content_origin(&self, g: &Geo, id: BoxId) -> (f32, f32) {
        let d = &self.tree[id].d;
        (g.x + d.border.left + d.padding.left - g.scroll.0, g.y + d.border.top + d.padding.top + d.shift - g.scroll.1)
    }

    /// `getClientRects`: one rect per line for inline boxes and text.
    pub fn client_rects(&self, doc: &Document, node: NodeId) -> Vec<Rect> {
        let Some(&id) = self.tree.by_node.get(&node) else {
            return vec![];
        };
        let s = self.scene_with(doc, id);
        let mut out = self.box_rects(&s, id);
        out.extend(self.tree[id].rest.into_iter().flat_map(|r| self.box_rects(&s, r)));
        out
    }

    fn box_rects(&self, s: &Scene, id: BoxId) -> Vec<Rect> {
        let b = &self.tree[id];
        let g = s.at(id);
        if !matches!(b.kind, Kind::Inline | Kind::Text(_) | Kind::Br) {
            return vec![self.view_rect(s, g.own, Rect { x: g.x, y: g.y, w: b.d.w, h: b.d.h })];
        }
        let c = &self.tree[b.container];
        let cg = s.at(b.container);
        let (ox, oy) = self.content_origin(cg, b.container);
        let (Some(lines), Some(bx)) = (&c.d.lines, c.inline_boxes.iter().position(|k| *k == id)) else { return vec![] };
        let mut out: Vec<Rect> = Vec::new();
        for l in &lines.lines {
            let mut r: Option<Rect> = None;
            for f in lines.frags(l).iter().filter(|f| f.bx == bx as u32) {
                let q = Rect { x: ox + f.x + g.off.0, y: oy + f.y + g.off.1, w: f.w, h: f.h };
                r = Some(r.map_or(q, |r| Rect::from_edges(r.x.min(q.x), r.y.min(q.y), r.right().max(q.right()), r.bottom().max(q.bottom()))));
            }
            out.extend(r.map(|r| self.view_rect(s, cg.inner, r)));
        }
        out
    }

    /// `getBoundingClientRect`
    pub fn bounding_rect(&self, doc: &Document, node: NodeId) -> Rect {
        let v = self.client_rects(doc, node);
        let mut it = v.iter().filter(|r| !r.is_empty());
        match it.next() {
            Some(f) => it.fold(*f, |a, b| a.union(b)),
            None => v.first().copied().unwrap_or_default(),
        }
    }

    /// The corners of the margin, border, padding and content box in the viewport, clockwise from
    /// the top left, with transforms. Boxes of inline elements only have their outer edge.
    pub fn quads(&self, doc: &Document, node: NodeId) -> Option<[[(f32, f32); 4]; 4]> {
        let id = *self.tree.by_node.get(&node)?;
        let (b, s) = (&self.tree[id], self.scene_with(doc, id));
        let g = s.at(id);
        let corners = |m: &Affine, r: Rect| [(r.x, r.y), (r.right(), r.y), (r.right(), r.bottom()), (r.x, r.bottom())].map(|(x, y)| m.apply(x, y)).map(|p| (p.x, p.y));
        if matches!(b.kind, Kind::Inline | Kind::Text(_) | Kind::Br) {
            return Some([corners(&Affine::IDENTITY, self.bounding_rect(doc, node)); 4]);
        }
        let border = Rect { x: g.x, y: g.y, w: b.d.w, h: b.d.h };
        let m = &b.d.margin;
        // What is left of the line is not part of what was asked for.
        let right = match &b.style.layout.margin.right {
            nw_dom::values::LengthPercentageAuto::Length(nw_dom::values::LengthPercentage::Px(v)) => *v,
            _ => m.right,
        };
        let margin = Rect::from_edges(border.x - m.left.max(0.0), border.y - m.top.max(0.0), border.right() + right.max(0.0), border.bottom() + m.bottom.max(0.0));
        let padding = inset(border, &b.d.border);
        let view = s.to_view(g.own);
        Some([margin, border, padding, inset(padding, &b.d.padding)].map(|r| corners(&view, r)))
    }

    /// The fonts that text in a style is drawn with, and how many glyphs of each.
    pub fn fonts_for(&self, style: &nw_dom::ComputedStyle, text: &str) -> Vec<(std::sync::Arc<nw_gfx::Font>, usize)> {
        let set = self.fonts.resolve(&crate::convert::font_desc(&style.font, ""));
        let mut out: Vec<(std::sync::Arc<nw_gfx::Font>, usize)> = Vec::new();
        for run in nw_gfx::shape(&self.fonts, &set, text, 0..text.len(), 0..text.len(), false, true) {
            match out.iter_mut().find(|f| f.0.id == run.font.id) {
                Some(f) => f.1 += run.glyphs.len(),
                None => out.push((run.font, run.glyphs.len())),
            }
        }
        out
    }

    /// Whether the node generates a box at all.
    pub fn has_box(&self, node: NodeId) -> bool {
        self.tree.by_node.contains_key(&node)
    }

    /// Border box in document coordinates, without transforms.
    fn page_rect(&self, s: &Scene, id: BoxId) -> Rect {
        let (mut x, mut y) = (0.0, 0.0);
        let mut at = id;
        while at != BoxId::ROOT {
            let b = &self.tree[at];
            let stuck = s.at(at).stuck;
            x += b.d.x + b.d.rel.0 + stuck.0;
            y += b.d.y + b.d.rel.1 + stuck.1;
            at = b.container;
        }
        Rect { x, y, w: self.tree[id].d.w, h: self.tree[id].d.h }
    }

    pub fn offset_parent(&self, doc: &Document, node: NodeId) -> Option<NodeId> {
        let b = &self.tree[*self.tree.by_node.get(&node)?];
        if b.style.layout.position == PositionKind::Fixed || Some(node) == doc.body() || Some(node) == doc.document_element() {
            return None;
        }
        let mut p = doc.flat_parent_element(node);
        while let Some(e) = p {
            if Some(e) == doc.body() {
                return p;
            }
            if let Some(k) = self.tree.by_node.get(&e) {
                let k = &self.tree[*k];
                let cell = matches!(k.kind, Kind::Cell | Kind::Table) && b.style.layout.position == PositionKind::Static;
                if k.positioned() || k.holds_fixed() || cell {
                    return p;
                }
            }
            p = doc.flat_parent_element(e);
        }
        None
    }

    /// `offsetLeft`, `offsetTop`, `offsetWidth`, `offsetHeight`.
    pub fn offset_box(&self, doc: &Document, node: NodeId) -> Rect {
        let Some(&id) = self.tree.by_node.get(&node) else { return Rect::default() };
        let s = self.scene_with(doc, id);
        let mut r = self.page_rect(&s, id);
        if let Some(p) = self.offset_parent(doc, node).filter(|p| Some(*p) != doc.body())
            && let Some(&p) = self.tree.by_node.get(&p)
        {
            let q = self.page_rect(&s, p);
            let b = &self.tree[p].d.border;
            (r.x, r.y) = (r.x - q.x - b.left, r.y - q.y - b.top);
        }
        r
    }

    /// `clientLeft`, `clientTop`, `clientWidth`, `clientHeight`.
    pub fn client_box(&self, doc: &Document, node: NodeId) -> Rect {
        if Some(node) == doc.document_element() {
            return Rect { x: 0.0, y: 0.0, w: self.viewport.0, h: self.viewport.1 };
        }
        let Some(b) = self.tree.by_node.get(&node).map(|i| &self.tree[*i]) else { return Rect::default() };
        if b.kind == Kind::Inline {
            return Rect::default();
        }
        inset(Rect { x: 0.0, y: 0.0, w: b.d.w, h: b.d.h }, &b.d.border)
    }

    /// `scrollWidth` and `scrollHeight`.
    pub fn scroll_size(&self, doc: &Document, node: NodeId) -> (f32, f32) {
        let id = if Some(node) == doc.document_element() { Some(BoxId::ROOT) } else { self.tree.by_node.get(&node).copied() };
        let Some(b) = id.map(|i| &self.tree[i]) else { return (0.0, 0.0) };
        if b.kind == Kind::Inline { (0.0, 0.0) } else { (b.d.scroll_w, b.d.scroll_h) }
    }

    /// Current scroll offset, clamped to what is possible.
    pub fn scroll_offset(&self, doc: &Document, node: NodeId) -> (f32, f32) {
        let id = if Some(node) == doc.document_element() { Some(BoxId::ROOT) } else { self.tree.by_node.get(&node).copied() };
        id.map_or((0.0, 0.0), |i| crate::scene::scroll_of(&self.tree, doc, i, self.viewport))
    }

    /// The smallest and largest offsets that `node` scrolls to by user input or by scripts:
    /// (horizontal, vertical).
    pub fn scroll_range(&self, doc: &Document, node: NodeId, user: bool) -> ((f32, f32), (f32, f32)) {
        let root = Some(node) == doc.document_element();
        let id = if root { Some(BoxId::ROOT) } else { self.tree.by_node.get(&node).copied() };
        let Some(id) = id else { return Default::default() };
        let b = &self.tree[id];
        let (ox, oy) = if root { self.tree.viewport_overflow } else { (b.style.layout.overflow_x, b.style.layout.overflow_y) };
        let field = matches!(b.kind, Kind::Control(_));
        let ok = |o| matches!(o, Overflow::Auto | Overflow::Scroll) || !user && o == Overflow::Hidden || field && o == Overflow::Clip;
        let c = self.client_box(doc, node);
        let (x, y) = crate::scene::scroll_limits(&self.tree, id, c.w, c.h);
        (if ok(ox) { x } else { (0.0, 0.0) }, if ok(oy) { y } else { (0.0, 0.0) })
    }

    /// `grid-template-columns` or `grid-template-rows` with the sizes the tracks of a grid have.
    pub fn grid_tracks(&self, node: NodeId, columns: bool) -> Option<String> {
        let grid = self.tree[*self.tree.by_node.get(&node)?].d.grid.as_ref()?;
        let axis = if columns { &grid.columns } else { &grid.rows };
        let mut out = String::new();
        for i in 0..=axis.positions.len() {
            let names = axis.names_for_line(i);
            if !names.is_empty() {
                out.push_str(&format!("[{}] ", names.join(" ")));
            }
            if let Some(p) = axis.positions.get(i) {
                nw_dom::css::write_px(&mut out, p.end - p.start);
                out.push(' ');
            }
        }
        out.pop();
        Some(if axis.positions.is_empty() { "none".into() } else { out })
    }

    pub fn used(&self, node: NodeId) -> Option<Used> {
        let b = &self.tree[*self.tree.by_node.get(&node)?];
        let e = |e: &Edges| [e.top, e.right, e.bottom, e.left];
        Some(Used { width: b.d.w, height: b.d.h, margin: e(&b.d.margin), border: e(&b.d.border), padding: e(&b.d.padding) })
    }

    /// Scroll offsets, innermost first, that bring `rect` (in viewport coordinates, belonging to
    /// `node`) into view. Pass each to `Document::set_scroll`. `align` is 0 for the start of
    /// the view, 1 for the end, `None` for the nearest edge.
    pub fn reveal(&self, doc: &Document, node: NodeId, rect: Rect, align: Option<f32>) -> Vec<(NodeId, f32, f32)> {
        let mut out = Vec::new();
        let mut rect = rect;
        let mut at = Some(node);
        let root = doc.document_element();
        while let Some(n) = at {
            at = doc.flat_parent_element(n);
            let is_root = Some(n) == root;
            let Some(id) = (if is_root { Some(BoxId::ROOT) } else { self.tree.by_node.get(&n).copied() }) else { continue };
            let b = &self.tree[id];
            let control = matches!(b.kind, Kind::Control(_));
            if !is_root && (!b.scrolls() && !control || n == node && !control) {
                continue;
            }
            let s = self.scene_with(doc, id);
            let g = s.at(id);
            let view = if is_root {
                Rect { x: 0.0, y: 0.0, w: self.viewport.0, h: self.viewport.1 }
            } else {
                self.view_rect(&s, g.own, inset(Rect { x: g.x, y: g.y, w: b.d.w, h: b.d.h }, &if control { b.d.border.plus(&b.d.padding) } else { b.d.border }))
            };
            let axis = |a: f32, z: f32, v0: f32, v1: f32| match align {
                Some(k) => (a - v0) * (1.0 - k) + (z - v1) * k,
                None if a < v0 || z - a > v1 - v0 => a - v0,
                None if z > v1 => z - v1,
                None => 0.0,
            };
            let nearest = |a: f32, z: f32, v0: f32, v1: f32| if a < v0 { a - v0 } else if z > v1 { (z - v1).min(a - v0) } else { 0.0 };
            let (dx, dy) = (nearest(rect.x, rect.right(), view.x, view.right()), axis(rect.y, rect.bottom(), view.y, view.bottom()));
            let pad = if control { (b.d.padding.w(), b.d.padding.h()) } else { (0.0, 0.0) };
            let (rx, ry) = crate::scene::scroll_limits(&self.tree, id, view.w + pad.0, view.h + pad.1);
            let (nx, ny) = ((g.scroll.0 + dx).clamp(rx.0, rx.1), (g.scroll.1 + dy).clamp(ry.0, ry.1));
            if (nx, ny) != g.scroll {
                out.push((n, nx, ny));
                (rect.x, rect.y) = (rect.x - (nx - g.scroll.0), rect.y - (ny - g.scroll.1));
            }
        }
        out
    }

    // -----------------------------------------------------------------------------------------
    // Text

    /// Formatting context and box index of a text box.
    fn text_context(&self, id: BoxId) -> Option<(BoxId, u32)> {
        let c = self.tree[id].container;
        let bx = self.tree[c].inline_boxes.iter().position(|&k| k == id)?;
        Some((c, bx as u32))
    }

    /// Where a caret at this position goes, in viewport coordinates with zero width. For text
    /// controls the position is the control and an offset into its value.
    pub fn caret_rect(&self, doc: &Document, at: Position) -> Option<Rect> {
        let c = self.tree[self.tree.text_box(at.0, at.1)?].container;
        let content = self.tree[c].d.content.as_ref()?;
        let r = caret_rect(&self.tree, c, content, at.0, at.1)?;
        let s = self.scene_with(doc, c);
        let g = s.at(c);
        let (x, y) = self.content_origin(g, c);
        Some(self.view_rect(&s, g.inner, r.translate(x, y)))
    }

    /// Rects covering a stretch of text, one or more per line.
    pub fn range_rects(&self, doc: &Document, range: &TextRange) -> Vec<Rect> {
        let mut parts: Vec<(NodeId, (u32, u32))> = selected_text(doc, range).into_iter().collect();
        parts.sort_by(|a, b| doc.compare_order(a.0, b.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut out = Vec::new();
        for (n, (a, z)) in parts {
            // A first letter with a style of its own is a separate box.
            let id = self.tree.text_box(n, 0);
            for id in id.into_iter().chain(id.and_then(|i| self.tree[i].rest)) {
                self.text_rects(&self.scene_with(doc, id), id, a, z, &mut out);
            }
        }
        out
    }

    fn text_rects(&self, s: &Scene, id: BoxId, a: u32, z: u32, out: &mut Vec<Rect>) {
        let Some((c, bx)) = self.text_context(id) else { return };
        let cb = &self.tree[c];
        let (Some(all), Some(lines)) = (&cb.d.content, &cb.d.lines) else { return };
        let g = s.at(c);
        let off = s.at(id).off;
        let (ox, oy) = self.content_origin(g, c);
        let bytes = |c: &InlineContent| c.byte_of_dom(bx, a).zip(c.byte_of_dom(bx, z));
        let (first, rest) = (bytes(lines.content(0, all)), bytes(all));
        for (li, l) in lines.lines.iter().enumerate() {
            let content = lines.content(li, all);
            let Some((a, z)) = (if li == 0 { first } else { rest }) else { return };
            for f in lines.frags(l).iter().filter(|f| f.bx == bx) {
                let FragKind::Text { start, end, .. } = &f.kind else { continue };
                let (p, q) = (a.max(*start), z.min(*end));
                if p < q {
                    let (x0, x1) = (content.x_in(f, p), content.x_in(f, q));
                    let r = Rect { x: ox + off.0 + f.x + x0.min(x1), y: oy + off.1 + f.y, w: (x1 - x0).abs(), h: f.h };
                    out.push(self.view_rect(s, g.inner, r));
                }
            }
        }
    }

    /// The text position closest to a viewport point, for placing the caret and selecting.
    /// `within` limits the search to one element, such as the control or editor being used.
    pub fn position_at(&self, doc: &Document, styles: &StyleEngine, x: f32, y: f32, within: Option<NodeId>) -> Option<Position> {
        let hit = self.hit_test(doc, styles, x, y);
        if let Some(p) = hit.as_ref().and_then(|h| h.text)
            && within.is_none_or(|w| doc.composed_ancestors(p.0).any(|n| n == w))
        {
            return Some(p);
        }
        let near = |s: &Scene| {
            let mut root = within.or(hit.as_ref().map(|h| h.node));
            while let Some(r) = root {
                if let Some(&id) = self.tree.by_node.get(&r)
                    && let Some(p) = self.closest(s, id, x, y)
                {
                    return Some(p);
                }
                if within.is_some() {
                    break;
                }
                root = doc.flat_parent_element(r);
            }
            None
        };
        // Without a hit the point is outside, and the text next to it can be out of view.
        let p = hit.is_some().then(|| near(&self.scene(doc))).flatten();
        p.or_else(|| near(&Scene::build(self.stage(doc), true)))
    }

    fn closest(&self, s: &Scene, root: BoxId, x: f32, y: f32) -> Option<Position> {
        let t = &self.tree;
        let mut best: Option<(f32, f32, BoxId, usize, f32)> = None;
        let mut stack = vec![if t[root].kind == Kind::Inline { t[root].container } else { root }];
        while let Some(id) = stack.pop() {
            if !s.has(id) {
                continue;
            }
            let b = &t[id];
            stack.extend(&b.children);
            let (true, Some(lines)) = (b.ifc, &b.d.lines) else { continue };
            let g = s.at(id);
            let (px, py) = unclipped(s, g.inner, x, y);
            let (ox, oy) = self.content_origin(g, id);
            for (li, l) in lines.lines.iter().enumerate() {
                let has_text = |f: &Frag| matches!(f.kind, FragKind::Text { .. }) && f.bx != u32::MAX && text_node(&t[b.inline_boxes[f.bx as usize]]).is_some();
                if !lines.frags(l).iter().any(has_text) {
                    continue;
                }
                let gap = |v: f32, a: f32, z: f32| (a - v).max(v - z).max(0.0);
                let d = (gap(py, oy + l.y, oy + l.y + l.h), gap(px, ox + l.x0, ox + l.x1));
                if best.as_ref().is_none_or(|b| d < (b.0, b.1)) {
                    best = Some((d.0, d.1, id, li, px - ox));
                }
            }
        }
        let (_, _, id, li, px) = best?;
        let b = &t[id];
        let lines = b.d.lines.as_ref()?;
        let content = lines.content(li, b.d.content.as_ref()?);
        let mut hit: Option<(f32, Position)> = None;
        for f in lines.frags(&lines.lines[li]) {
            if !matches!(f.kind, FragKind::Text { .. }) || f.bx == u32::MAX {
                continue;
            }
            let Some(n) = text_node(&t[b.inline_boxes[f.bx as usize]]) else { continue };
            let d = (f.x - px).max(px - f.x - f.w).max(0.0);
            if hit.as_ref().is_none_or(|h| d < h.0) {
                let mut byte = content.byte_at(f, px - f.x);
                // The caret stays in front of a line break.
                if let FragKind::Text { start, .. } = &f.kind
                    && content.text.as_bytes().get(*start as usize) == Some(&b'\n')
                {
                    byte = *start;
                }
                hit = Some((d, (n, content.to_dom(f.bx, byte))));
            }
        }
        hit.map(|h| h.1)
    }
}

/// Map a viewport point into a state, ignoring clips.
fn unclipped(s: &Scene, state: u32, x: f32, y: f32) -> (f32, f32) {
    match s.to_view(state).invert() {
        Some(m) if state != 0 => {
            let p = m.apply(x, y);
            (p.x, p.y)
        }
        _ => (x, y),
    }
}
