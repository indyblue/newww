//! Absolute geometry: where every box ends up on screen, with scrolling, sticky offsets,
//! transforms and clips, and which stacking context paints it.

use crate::boxes::*;
use crate::geometry::{self, M4};
use crate::svgdom;
use nw_dom::Document;
use nw_dom::values::*;
use nw_gfx::{Affine, ClipShape, FontContext, RRect, Rect};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(crate) enum PropKind {
    Root,
    Transform(Affine),
    Clip(ClipShape),
}

/// A node of the clip/transform tree.
#[derive(Clone, Debug)]
pub(crate) struct Prop {
    pub parent: u32,
    pub kind: PropKind,
    /// Visible area in the coordinates that apply inside this node.
    pub bounds: Rect,
}

#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Geo {
    /// Border box origin.
    pub x: f32,
    pub y: f32,
    /// Accumulated relative offsets of inline ancestors, already part of `x` and `y`.
    pub off: (f32, f32),
    /// Clip/transform state for the box itself and for its content.
    pub own: u32,
    pub inner: u32,
    pub scroll: (f32, f32),
    /// How far `position: sticky` moved the box, already part of `x` and `y`.
    pub stuck: (f32, f32),
    /// Painted through its stacking context's lists instead of in tree order.
    pub listed: bool,
    /// There are floats somewhere inside.
    pub floats: bool,
    /// Scrollbars are painted after a listed box, see `Scene::late_bars`.
    pub late_bars: bool,
    /// The box whose `background-clip: text` shows through this text.
    pub text_bg: Option<BoxId>,
    /// For `transform-style: preserve-3d`: one more than the index in `Scene::spaces`.
    space: u32,
    /// Distance to the viewer among the boxes of a 3D space.
    depth: f32,
}

/// How far beyond its box something can draw, as shadows do.
pub(crate) const BEYOND: f32 = 120.0;

#[derive(Clone)]
pub(crate) struct Scene {
    /// Those in view and some others. The first one stands for all that are not here.
    geo: Vec<Geo>,
    /// Where each box is in `geo`.
    index: Vec<u32>,
    pub props: Vec<Prop>,
    /// Per stacking context: (z-index, box), in painting order.
    pub lists: rustc_hash::FxHashMap<BoxId, Vec<(i32, BoxId)>>,
    pub top_layer: Vec<BoxId>,
    /// Scroll containers whose scrollbars go on top of this box, the last of the listed ones they contain.
    pub late_bars: rustc_hash::FxHashMap<BoxId, Vec<BoxId>>,
    /// Geometry inside `<svg>` boxes, filled on demand.
    pub svg: std::cell::RefCell<rustc_hash::FxHashMap<BoxId, SvgShapes>>,
    /// Transforms that children go on from without being flattened first, and the state outside.
    spaces: Vec<(M4, u32)>,
}

pub(crate) type SvgShapes = std::rc::Rc<Vec<(nw_dom::NodeId, nw_gfx::SvgShape)>>;

/// Current scroll offset of a box, clamped to what its content allows.
pub(crate) fn scroll_of(t: &Tree, doc: &Document, id: BoxId, viewport: (f32, f32)) -> (f32, f32) {
    let b = &t[id];
    let (node, w, h) = if id == BoxId::ROOT {
        let Some(e) = doc.document_element() else { return (0.0, 0.0) };
        (e, viewport.0, viewport.1)
    } else if b.scrolls() || matches!(b.kind, Kind::Control(_)) {
        // The root element's own offset is the viewport's.
        if Some(b.node) == doc.document_element() || b.part != Part::Main {
            return (0.0, 0.0);
        }
        (b.node, b.d.w - b.d.border.w(), b.d.h - b.d.border.h())
    } else {
        return (0.0, 0.0);
    };
    let Some(e) = doc.element(node) else { return (0.0, 0.0) };
    let (x, y) = e.scroll();
    if x == 0.0 && y == 0.0 {
        return (0.0, 0.0);
    }
    let (rx, ry) = scroll_limits(t, id, w, h);
    (x.clamp(rx.0, rx.1), y.clamp(ry.0, ry.1))
}

/// The smallest and largest scroll offsets on both axes, for a view of `w` by `h`.
pub(crate) fn scroll_limits(t: &Tree, id: BoxId, w: f32, h: f32) -> ((f32, f32), (f32, f32)) {
    let d = &t[id].d;
    let l = &t[id].style.layout;
    // The text of a field scrolls whatever the field says.
    let field = matches!(t[id].kind, Kind::Control(_));
    let room = |o: Overflow, v: f32| if o == Overflow::Clip && !field { 0.0 } else { v.round().max(0.0) };
    let (mx, my) = (room(l.overflow_x, d.scroll_w - w), room(l.overflow_y, d.scroll_h - h));
    (if t.scrolls_left(id) { (-mx, 0.0) } else { (0.0, mx) }, (0.0, my))
}

fn clip_shape(r: RRect) -> ClipShape {
    if r.is_rect() { ClipShape::Rect(r.rect) } else { ClipShape::RRect(r) }
}

/// What a [`Scene`] is made from.
#[derive(Clone, Copy)]
pub(crate) struct Stage<'a> {
    pub t: &'a Tree,
    pub doc: &'a Document,
    pub fonts: &'a FontContext,
    pub viewport: (f32, f32),
}

impl Scene {
    /// With `all` also the boxes that are out of view.
    pub fn build(from: Stage, all: bool) -> Scene {
        let Stage { t, doc, viewport, .. } = from;
        let view = Rect { x: 0.0, y: 0.0, w: viewport.0, h: viewport.1 };
        let mut s = Scene {
            geo: vec![Geo::default()],
            index: vec![0; t.boxes.len()],
            props: vec![Prop { parent: 0, kind: PropKind::Root, bounds: view }],
            lists: Default::default(),
            top_layer: Vec::new(),
            late_bars: Default::default(),
            svg: Default::default(),
            spaces: Vec::new(),
        };
        if t.boxes.is_empty() {
            return s;
        }
        s.put(BoxId::ROOT, Geo { scroll: scroll_of(t, doc, BoxId::ROOT, viewport), ..Geo::default() });
        s.walk(from, BoxId::ROOT, BoxId::ROOT, true, all);
        for (&sc, l) in s.lists.iter_mut() {
            l.sort_by_key(|e| e.0);
            if s.geo[s.index[sc.ix()] as usize].space > 0 {
                l.sort_by(|a, b| s.geo[s.index[a.1.ix()] as usize].depth.total_cmp(&s.geo[s.index[b.1.ix()] as usize].depth));
            }
            // From the top down, so that the first box seen inside a scroll container is the last one painted.
            for &(_, id) in l.iter().rev().take_while(|e| e.0 >= 0) {
                let mut c = t[id].container;
                while c != sc && c != BoxId::ROOT {
                    if t[c].scrolls() && !std::mem::replace(&mut s.geo[s.index[c.ix()] as usize].late_bars, true) {
                        s.late_bars.entry(id).or_default().push(c);
                    }
                    c = t[c].container;
                }
            }
        }
        s
    }

    pub fn has(&self, id: BoxId) -> bool {
        self.index[id.ix()] != 0
    }

    pub fn at(&self, id: BoxId) -> &Geo {
        debug_assert!(self.has(id));
        &self.geo[self.index[id.ix()] as usize]
    }

    fn put(&mut self, id: BoxId, g: Geo) {
        self.index[id.ix()] = self.geo.len() as u32;
        self.geo.push(g);
    }

    /// Adds a box that was out of view, with the others around it.
    pub fn add(&mut self, from: Stage, id: BoxId) {
        let t = from.t;
        let mut top = id;
        while !self.has(top) {
            top = t[top].parent;
        }
        let mut scroller = top;
        while scroller != BoxId::ROOT && !t[scroller].scrolls() {
            scroller = t[scroller].parent;
        }
        self.walk(from, top, scroller, false, true);
    }

    /// Goes through what is in the box `top`. `listed` fills the lists of stacking contexts.
    fn walk(&mut self, from: Stage, top: BoxId, scroller: BoxId, listed: bool, all: bool) {
        let Stage { t, doc, fonts, viewport } = from;
        let s = self;
        // (box, stacking context, nearest scroll container)
        let mut stack: Vec<(BoxId, BoxId, BoxId)> = t[top].children.iter().rev().chain(&t[top].marker).map(|&c| (c, top, scroller)).collect();
        while let Some((id, mut sc, mut scroller)) = stack.pop() {
            let b = &t[id];
            let pg = *s.at(b.parent);
            let parent_inline = t[b.parent].kind == Kind::Inline;
            let c = b.container;
            let cg = *s.at(c);
            let off = if parent_inline { pg.off } else { (0.0, 0.0) };
            let mut g = Geo { text_bg: pg.text_bg, ..Geo::default() };
            if b.floats() {
                let mut p = b.parent;
                while !std::mem::replace(&mut s.geo[s.index[p.ix()] as usize].floats, true) {
                    p = t[p].parent;
                }
            }
            if b.is_text() {
                (g.x, g.y, g.off, g.own, g.inner) = (cg.x, cg.y, off, pg.inner, pg.inner);
                s.put(id, g);
                continue;
            }
            let scroll = if b.fixed() && c == BoxId::ROOT { (0.0, 0.0) } else { cg.scroll };
            g.x = cg.x + b.d.x + b.d.rel.0 + off.0 - scroll.0;
            g.y = cg.y + b.d.y + b.d.rel.1 + off.1 - scroll.1;
            if b.kind == Kind::Inline {
                g.off = (off.0 + b.d.rel.0, off.1 + b.d.rel.1);
            }
            if b.is(Is::STICKY) {
                let (dx, dy) = s.sticky(t, id, (g.x, g.y), scroller, viewport);
                (g.x, g.y) = (g.x + dx, g.y + dy);
                g.stuck = (dx, dy);
            }
            let mut own = if c == BoxId::ROOT && b.abspos() { 0 } else { cg.inner };
            if b.kind != Kind::Inline {
                if b.is(Is::TRANSFORMED) || b.is(Is::SPACE) || cg.space > 0 {
                    own = s.transform(t, id, &mut g, own);
                }
                if b.is(Is::CLIP_PATH)
                    && let Some(c) = clip_path(b, (g.x, g.y), viewport, doc, fonts)
                {
                    own = s.push(own, PropKind::Clip(c));
                }
            }
            (g.own, g.inner) = (own, own);
            let (cx, cy) = b.clips();
            if cx || cy {
                let r = Rect { x: g.x, y: g.y, w: b.d.w, h: b.d.h };
                let l = &b.style.layout;
                let beyond = if b.scrolls() || matches!(b.kind, Kind::Replaced(_) | Kind::Control(_)) { Default::default() } else { l.overflow_clip_margin };
                let mut p = geometry::rounded(&b.style, r);
                if beyond.edge != GeometryBox::BorderBox {
                    p = p.inset(b.d.border.top, b.d.border.right, b.d.border.bottom, b.d.border.left);
                }
                if beyond.edge == GeometryBox::ContentBox || matches!(b.kind, Kind::Replaced(_)) {
                    p = p.inset(b.d.padding.top, b.d.padding.right, b.d.padding.bottom, b.d.padding.left);
                }
                p = p.outset(beyond.margin);
                if !(cx && cy) {
                    const FAR: f32 = 1e5;
                    let mut r = p.rect;
                    if !cx {
                        (r.x, r.w) = (r.x - FAR, r.w + 2.0 * FAR);
                    }
                    if !cy {
                        (r.y, r.h) = (r.y - FAR, r.h + 2.0 * FAR);
                    }
                    p = r.into();
                }
                g.inner = s.push(own, PropKind::Clip(clip_shape(p)));
            }
            g.scroll = scroll_of(t, doc, id, viewport);
            if b.is(Is::TEXT_BG) {
                g.text_bg = Some(id);
            } else if b.abspos() || b.floats() {
                g.text_bg = None;
            }
            let stacking = b.stacking() && b.kind != Kind::Inline;
            let on_top = b.top_layer || b.part == Part::Backdrop;
            g.listed = on_top || stacking || b.positioned() && b.kind != Kind::Inline;
            if listed && on_top {
                s.top_layer.push(id);
            } else if listed && g.listed {
                s.lists.entry(sc).or_default().push((b.z(), id));
            }
            s.put(id, g);
            let flat = g.space == 0 && b.style.effects.perspective.is_none();
            if !all && flat && b.kind != Kind::Inline && !b.d.escapes && !s.sees(own, &b.d.overflow.translate(g.x, g.y)) {
                continue;
            }
            if stacking {
                sc = id;
            }
            if b.scrolls() {
                scroller = id;
            }
            for &c in b.children.iter().rev().chain(&b.marker) {
                stack.push((c, sc, scroller));
            }
        }
    }

    /// The state of a box that is transformed or takes part in a 3D space.
    fn transform(&mut self, t: &Tree, id: BoxId, g: &mut Geo, own: u32) -> u32 {
        let b = &t[id];
        let e = &b.style.effects;
        let c = b.container;
        let (cg, ce) = (self.at(c), &t[c].style.effects);
        let (mut m, base) = if cg.space > 0 { self.spaces[cg.space as usize - 1] } else { (M4::ID, own) };
        let transformed = b.is(Is::TRANSFORMED);
        if let Some(d) = ce.perspective.filter(|_| transformed) {
            let (d_, o) = (&t[c].d, &ce.perspective_origin);
            m = m.mul(&M4::perspective(d, cg.x + o.x.resolve(d_.w), cg.y + o.y.resolve(d_.h)));
        }
        let (x, y) = (g.x + b.d.w / 2.0, g.y + b.d.h / 2.0);
        let mut state = own;
        if transformed {
            m = m.mul(&geometry::transform_of(b, (g.x, g.y)));
            state = self.push(base, PropKind::Transform(m.flatten(x, y)));
        }
        // Rounded so that planes in the same place keep their order.
        g.depth = (m.depth(x, y) * 64.0).round();
        if e.backface_visibility == BackfaceVisibility::Hidden && m.shows_back() {
            state = self.push(state, PropKind::Clip(ClipShape::Rect(Rect::default())));
        }
        if b.is(Is::SPACE) {
            self.spaces.push((m, base));
            g.space = self.spaces.len() as u32;
        }
        state
    }

    fn push(&mut self, parent: u32, kind: PropKind) -> u32 {
        let pb = self.props[parent as usize].bounds;
        let bounds = match &kind {
            PropKind::Root => pb,
            PropKind::Transform(m) => m.invert().map_or(Rect::default(), |i| i.map_rect(&pb)),
            PropKind::Clip(ClipShape::Rect(r)) => r.intersect(&pb),
            PropKind::Clip(ClipShape::RRect(r)) => r.rect.intersect(&pb),
            PropKind::Clip(ClipShape::Path(p, _)) => {
                let b = p.bounds();
                Rect { x: b.x(), y: b.y(), w: b.width(), h: b.height() }.intersect(&pb)
            }
        };
        self.props.push(Prop { parent, kind, bounds });
        self.props.len() as u32 - 1
    }

    fn sticky(&self, t: &Tree, id: BoxId, at: (f32, f32), scroller: BoxId, viewport: (f32, f32)) -> (f32, f32) {
        let b = &t[id];
        let i = &b.style.layout.inset;
        let view = if scroller == BoxId::ROOT {
            Rect { x: 0.0, y: 0.0, w: viewport.0, h: viewport.1 }
        } else {
            let (g, d) = (self.at(scroller), &t[scroller].d);
            geometry::inset(Rect { x: g.x, y: g.y, w: d.w, h: d.h }, &d.border.plus(&d.padding))
        };
        let mut around = b.container;
        // Parts of a table stay in the whole of it.
        while matches!(t[around].kind, Kind::Row | Kind::RowGroup) {
            around = t[around].container;
        }
        let (cg, cd) = (self.at(around), &t[around].d);
        let mut area = geometry::inset(Rect { x: cg.x, y: cg.y, w: cd.w, h: cd.h }, &cd.border.plus(&cd.padding));
        if around == scroller {
            // The whole scrolled content is available.
            let w = area.w.max(cd.scroll_w);
            let x = if t.scrolls_left(around) { area.right() - w } else { area.x };
            area = Rect { x: x - cg.scroll.0, y: area.y - cg.scroll.1, w, h: area.h.max(cd.scroll_h) };
        }
        let axis = |pos: f32, size: f32, m0: f32, m1: f32, v0: f32, v1: f32, a0: f32, a1: f32, s: Option<f32>, e: Option<f32>| {
            let mut p = pos;
            if let Some(e) = e {
                p = p.min((v1 - e - size).max(a0 + m0));
            }
            if let Some(s) = s {
                p = p.max((v0 + s).min(a1 - m1 - size).max(pos.min(p)));
            }
            p - pos
        };
        let (mut m, own) = (b.d.margin, &b.style.layout.margin);
        // Automatic margins may shrink.
        for (m, own) in [(&mut m.left, &own.left), (&mut m.right, &own.right), (&mut m.top, &own.top), (&mut m.bottom, &own.bottom)] {
            if own.is_auto() {
                *m = 0.0;
            }
        }
        (
            axis(at.0, b.d.w, m.left, m.right, view.x, view.right(), area.x, area.right(), i.left.resolve(view.w), i.right.resolve(view.w)),
            axis(at.1, b.d.h, m.top, m.bottom, view.y, view.bottom(), area.y, area.bottom(), i.top.resolve(view.h), i.bottom.resolve(view.h)),
        )
    }

    /// Is anything that a box draws around `r` possibly visible?
    pub fn sees(&self, state: u32, r: &Rect) -> bool {
        r.inflate(BEYOND, BEYOND).intersects(&self.props[state as usize].bounds)
    }

    /// Transform from inside `state` to the viewport.
    pub fn to_view(&self, mut state: u32) -> Affine {
        let mut m = Affine::default();
        while state != 0 {
            let p = &self.props[state as usize];
            if let PropKind::Transform(t) = &p.kind {
                m = t.then(&m);
            }
            state = p.parent;
        }
        m
    }

    /// Map a viewport point into `state`. `None` when clipped away.
    pub fn view_to_state(&self, state: u32, x: f32, y: f32) -> Option<(f32, f32)> {
        if state == 0 {
            return Some((x, y));
        }
        let p = &self.props[state as usize];
        let (x, y) = self.view_to_state(p.parent, x, y)?;
        match &p.kind {
            PropKind::Root => Some((x, y)),
            PropKind::Transform(t) => {
                let q = t.invert()?.apply(x, y);
                Some((q.x, q.y))
            }
            PropKind::Clip(c) => match c {
                ClipShape::Rect(r) => r.contains(x, y),
                ClipShape::RRect(r) => r.contains(x, y),
                ClipShape::Path(p, rule) => nw_gfx::path_contains(p, *rule, x, y),
            }
            .then_some((x, y)),
        }
    }
}

fn clip_path(b: &LBox, at: (f32, f32), viewport: (f32, f32), doc: &Document, fonts: &FontContext) -> Option<ClipShape> {
    let border = Rect { x: at.0, y: at.1, w: b.d.w, h: b.d.h };
    let reference = |g: GeometryBox| match g {
        GeometryBox::PaddingBox => geometry::inset(border, &b.d.border),
        GeometryBox::ContentBox | GeometryBox::FillBox => geometry::inset(border, &b.d.border.plus(&b.d.padding)),
        GeometryBox::MarginBox => {
            let m = b.d.margin;
            geometry::inset(border, &Edges { top: -m.top, right: -m.right, bottom: -m.bottom, left: -m.left })
        }
        GeometryBox::ViewBox => Rect { x: 0.0, y: 0.0, w: viewport.0, h: viewport.1 },
        _ => border,
    };
    match &b.style.effects.clip_path {
        ClipPath::None => None,
        ClipPath::Url(u) => {
            let id = doc.get_element_by_id(u.trim_start_matches('#')).filter(|&n| doc.element(n).is_some_and(|e| e.is_svg() && e.local_name() == "clipPath"))?;
            let svg = nw_gfx::Svg { root: svgdom::plain(doc, id), ..Default::default() };
            let (p, rule) = svg.clip_path((border.w, border.h), fonts)?;
            let p = (*p).clone().transform(nw_gfx::PathTransform::from_translate(border.x, border.y))?;
            Some(ClipShape::Path(Arc::new(p), rule))
        }
        ClipPath::Box(g) => Some(clip_shape(geometry::rounded(&b.style, reference(*g)))),
        ClipPath::Shape(s, g) => Some(shape(s, reference(if *g == GeometryBox::ViewBox { GeometryBox::BorderBox } else { *g }))),
    }
}

fn shape(s: &BasicShape, r: Rect) -> ClipShape {
    use nw_gfx::{FillRule as R, Radii};
    let radius = |v: &ShapeRadius, near: f32, far: f32, basis: f32| match v {
        ShapeRadius::ClosestSide => near,
        ShapeRadius::FarthestSide => far,
        ShapeRadius::Length(l) => l.resolve(basis).max(0.0),
    };
    let ellipse = |cx: f32, cy: f32, rx: f32, ry: f32| {
        clip_shape(RRect::new(Rect { x: cx - rx, y: cy - ry, w: rx * 2.0, h: ry * 2.0 }, Radii([(rx, ry); 4])))
    };
    match s {
        BasicShape::Inset { sides, radius } => {
            let q = Rect::from_edges(
                r.x + sides.left.resolve(r.w),
                r.y + sides.top.resolve(r.h),
                r.right() - sides.right.resolve(r.w),
                r.bottom() - sides.bottom.resolve(r.h),
            );
            clip_shape(RRect::new(Rect { w: q.w.max(0.0), h: q.h.max(0.0), ..q }, geometry::radii_of(radius, r)))
        }
        BasicShape::Circle { radius: v, position } => {
            let (px, py) = (position.x.resolve(r.w), position.y.resolve(r.h));
            let d = [px, py, r.w - px, r.h - py].map(f32::abs);
            let k = radius(v, d.into_iter().fold(f32::MAX, f32::min), d.into_iter().fold(0.0, f32::max), (r.w * r.w + r.h * r.h).sqrt() / 2f32.sqrt());
            ellipse(r.x + px, r.y + py, k, k)
        }
        BasicShape::Ellipse { x, y, position } => {
            let (px, py) = (position.x.resolve(r.w), position.y.resolve(r.h));
            let (a, b) = (px.abs(), (r.w - px).abs());
            let (c, d) = (py.abs(), (r.h - py).abs());
            ellipse(r.x + px, r.y + py, radius(x, a.min(b), a.max(b), r.w), radius(y, c.min(d), c.max(d), r.h))
        }
        BasicShape::Polygon { even_odd, points } => {
            let mut p = nw_gfx::PathBuilder::new();
            for (i, q) in points.iter().enumerate() {
                let (x, y) = (r.x + q.x.resolve(r.w), r.y + q.y.resolve(r.h));
                if i == 0 { p.move_to(x, y) } else { p.line_to(x, y) }
            }
            p.close();
            match p.finish() {
                Some(p) => ClipShape::Path(Arc::new(p), if *even_odd { R::EvenOdd } else { R::NonZero }),
                None => ClipShape::Rect(Rect::default()),
            }
        }
        BasicShape::Path { even_odd, data } => match nw_gfx::svg::parse_path(data).and_then(|p| p.transform(nw_gfx::PathTransform::from_translate(r.x, r.y))) {
            Some(p) => ClipShape::Path(Arc::new(p), if *even_odd { R::EvenOdd } else { R::NonZero }),
            None => ClipShape::Rect(Rect::default()),
        },
    }
}

impl Scene {
    /// Closest common ancestor of two clip/transform states.
    pub fn common(&self, mut a: u32, mut b: u32) -> u32 {
        // Parents always have smaller numbers.
        while a != b {
            if a > b { a = self.props[a as usize].parent } else { b = self.props[b as usize].parent }
        }
        a
    }
}
