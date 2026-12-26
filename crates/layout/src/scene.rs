//! Absolute geometry: where every box ends up on screen, with scrolling, sticky offsets,
//! transforms and clips, and which stacking context paints it.

use crate::boxes::*;
use crate::geometry;
use nw_dom::Document;
use nw_dom::values::*;
use nw_gfx::{Affine, ClipShape, Path, RRect, Rect, pt};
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
    /// Painted through its stacking context's lists instead of in tree order.
    pub listed: bool,
    /// There are floats somewhere inside.
    pub floats: bool,
    /// Scrollbars are painted after a listed box, see `Scene::late_bars`.
    pub late_bars: bool,
    /// The box whose `background-clip: text` shows through this text.
    pub text_bg: Option<BoxId>,
}

pub(crate) struct Scene {
    pub geo: Vec<Geo>,
    pub props: Vec<Prop>,
    /// Per stacking context: (z-index, box), in painting order.
    pub lists: rustc_hash::FxHashMap<BoxId, Vec<(i32, BoxId)>>,
    pub top_layer: Vec<BoxId>,
    /// Scroll containers whose scrollbars go on top of this box, the last of the listed ones they contain.
    pub late_bars: rustc_hash::FxHashMap<BoxId, Vec<BoxId>>,
}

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
    let (mx, my) = ((b.d.scroll_w - w).max(0.0), (b.d.scroll_h - h).max(0.0));
    let rtl = b.style.text.direction == Direction::Rtl;
    (if rtl { x.clamp(-mx, 0.0) } else { x.clamp(0.0, mx) }, y.clamp(0.0, my))
}

fn clip_shape(r: RRect) -> ClipShape {
    if r.is_rect() { ClipShape::Rect(r.rect) } else { ClipShape::RRect(r) }
}

impl Scene {
    pub fn build(t: &Tree, doc: &Document, viewport: (f32, f32)) -> Scene {
        let view = Rect { x: 0.0, y: 0.0, w: viewport.0, h: viewport.1 };
        let mut s = Scene {
            geo: vec![Geo::default(); t.boxes.len()],
            props: vec![Prop { parent: 0, kind: PropKind::Root, bounds: view }],
            lists: Default::default(),
            top_layer: Vec::new(),
            late_bars: Default::default(),
        };
        if t.boxes.is_empty() {
            return s;
        }
        s.geo[0].scroll = scroll_of(t, doc, BoxId::ROOT, viewport);
        // (box, stacking context, nearest scroll container)
        let mut stack: Vec<(BoxId, BoxId, BoxId)> = t[BoxId::ROOT].children.iter().rev().map(|&c| (c, BoxId::ROOT, BoxId::ROOT)).collect();
        while let Some((id, mut sc, mut scroller)) = stack.pop() {
            let b = &t[id];
            let pg = s.geo[b.parent.ix()];
            let parent_inline = t[b.parent].kind == Kind::Inline;
            let c = b.container;
            let cg = s.geo[c.ix()];
            let off = if parent_inline { pg.off } else { (0.0, 0.0) };
            let mut g = Geo { text_bg: pg.text_bg, ..Geo::default() };
            if b.floats() {
                let mut p = b.parent;
                while !s.geo[p.ix()].floats {
                    s.geo[p.ix()].floats = true;
                    p = t[p].parent;
                }
            }
            if b.is_text() {
                (g.x, g.y, g.off, g.own, g.inner) = (cg.x, cg.y, off, pg.inner, pg.inner);
                s.geo[id.ix()] = g;
                continue;
            }
            let scroll = if b.fixed() && c == BoxId::ROOT { (0.0, 0.0) } else { cg.scroll };
            g.x = cg.x + b.d.x + b.d.rel.0 + off.0 - scroll.0;
            g.y = cg.y + b.d.y + b.d.rel.1 + off.1 - scroll.1;
            if b.kind == Kind::Inline {
                g.off = (off.0 + b.d.rel.0, off.1 + b.d.rel.1);
            }
            if b.style.layout.position == PositionKind::Sticky {
                let (dx, dy) = s.sticky(t, id, (g.x, g.y), scroller, viewport);
                (g.x, g.y) = (g.x + dx, g.y + dy);
            }
            let e = &b.style.effects;
            let mut own = if c == BoxId::ROOT && b.abspos() { 0 } else { cg.inner };
            if b.kind != Kind::Inline {
                if e.has_transform() {
                    own = s.push(own, PropKind::Transform(geometry::transform_of(b, (g.x, g.y))));
                }
                if let Some(c) = clip_path(b, (g.x, g.y), viewport) {
                    own = s.push(own, PropKind::Clip(c));
                }
            }
            (g.own, g.inner) = (own, own);
            let (cx, cy) = b.clips();
            if cx || cy {
                let r = Rect { x: g.x, y: g.y, w: b.d.w, h: b.d.h };
                let mut p = geometry::rounded(&b.style, r).inset(b.d.border.top, b.d.border.right, b.d.border.bottom, b.d.border.left);
                if matches!(b.kind, Kind::Replaced(_)) {
                    p = p.inset(b.d.padding.top, b.d.padding.right, b.d.padding.bottom, b.d.padding.left);
                }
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
            if b.style.background.color_clip() == GeometryBox::Text {
                g.text_bg = Some(id);
            } else if b.abspos() || b.floats() {
                g.text_bg = None;
            }
            let stacking = b.stacking() && b.kind != Kind::Inline;
            if b.top_layer || b.part == Part::Backdrop {
                g.listed = true;
                s.top_layer.push(id);
            } else if stacking || b.positioned() && b.kind != Kind::Inline {
                g.listed = true;
                s.lists.entry(sc).or_default().push((b.z(), id));
            }
            s.geo[id.ix()] = g;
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
        for (&sc, l) in s.lists.iter_mut() {
            l.sort_by_key(|e| e.0);
            // From the top down, so that the first box seen inside a scroll container is the last one painted.
            for &(_, id) in l.iter().rev().take_while(|e| e.0 >= 0) {
                let mut c = t[id].container;
                while c != sc && c != BoxId::ROOT {
                    if t[c].scrolls() && !std::mem::replace(&mut s.geo[c.ix()].late_bars, true) {
                        s.late_bars.entry(id).or_default().push(c);
                    }
                    c = t[c].container;
                }
            }
        }
        s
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
            let (g, d) = (self.geo[scroller.ix()], &t[scroller].d);
            geometry::inset(Rect { x: g.x, y: g.y, w: d.w, h: d.h }, &d.border)
        };
        let (cg, cd) = (self.geo[b.container.ix()], &t[b.container].d);
        let mut area = geometry::inset(Rect { x: cg.x, y: cg.y, w: cd.w, h: cd.h }, &cd.border.plus(&cd.padding));
        if b.container == scroller {
            // The whole scrolled content is available.
            area = Rect { x: area.x - cg.scroll.0, y: area.y - cg.scroll.1, w: area.w.max(cd.scroll_w), h: area.h.max(cd.scroll_h) };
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
        let m = b.d.margin;
        (
            axis(at.0, b.d.w, m.left, m.right, view.x, view.right(), area.x, area.right(), i.left.resolve(view.w), i.right.resolve(view.w)),
            axis(at.1, b.d.h, m.top, m.bottom, view.y, view.bottom(), area.y, area.bottom(), i.top.resolve(view.h), i.bottom.resolve(view.h)),
        )
    }

    /// Is any of `r` (in the box's own coordinates) possibly visible?
    pub fn sees(&self, state: u32, r: &Rect) -> bool {
        r.intersects(&self.props[state as usize].bounds)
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
                ClipShape::Path(p, rule) => path_contains(p, *rule, x, y),
            }
            .then_some((x, y)),
        }
    }
}

/// Point-in-path test by casting a ray to the left.
pub(crate) fn path_contains(p: &Path, rule: nw_gfx::FillRule, x: f32, y: f32) -> bool {
    use nw_gfx::PathSegment as S;
    let mut wind = 0i32;
    let mut edge = |a: nw_gfx::Point, b: nw_gfx::Point| {
        if (a.y <= y) != (b.y <= y) {
            let t = (y - a.y) / (b.y - a.y);
            if a.x + t * (b.x - a.x) < x {
                wind += if b.y > a.y { 1 } else { -1 };
            }
        }
    };
    let (mut start, mut cur) = (pt(0.0, 0.0), pt(0.0, 0.0));
    for s in p.segments() {
        match s {
            S::MoveTo(q) => {
                edge(cur, start);
                start = pt(q.x, q.y);
                cur = start;
            }
            S::LineTo(q) => {
                edge(cur, pt(q.x, q.y));
                cur = pt(q.x, q.y);
            }
            S::QuadTo(c, q) => {
                let a = cur;
                for i in 1..=12 {
                    let t = i as f32 / 12.0;
                    let u = 1.0 - t;
                    let n = pt(u * u * a.x + 2.0 * u * t * c.x + t * t * q.x, u * u * a.y + 2.0 * u * t * c.y + t * t * q.y);
                    edge(cur, n);
                    cur = n;
                }
            }
            S::CubicTo(c, d, q) => {
                let a = cur;
                for i in 1..=16 {
                    let t = i as f32 / 16.0;
                    let u = 1.0 - t;
                    let f = |a: f32, c: f32, d: f32, q: f32| u * u * u * a + 3.0 * u * u * t * c + 3.0 * u * t * t * d + t * t * t * q;
                    let n = pt(f(a.x, c.x, d.x, q.x), f(a.y, c.y, d.y, q.y));
                    edge(cur, n);
                    cur = n;
                }
            }
            S::Close => {
                edge(cur, start);
                cur = start;
            }
        }
    }
    edge(cur, start);
    match rule {
        nw_gfx::FillRule::EvenOdd => wind % 2 != 0,
        _ => wind != 0,
    }
}

fn clip_path(b: &LBox, at: (f32, f32), viewport: (f32, f32)) -> Option<ClipShape> {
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
        ClipPath::None | ClipPath::Url(_) => None,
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
