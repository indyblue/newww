//! The display list: a flat, comparable recording of what to paint.

use crate::blur::Filter;
use crate::geom::{Affine, Color, IRect, RRect, Rect};
use crate::image::Image;
use crate::paint::Brush;
use crate::pixel::BlendMode;
use crate::raster::FillRule;
use crate::text::GlyphRun;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::Arc;
use tiny_skia_path::{Path, Stroke};

#[derive(Clone, Debug, PartialEq)]
pub enum ClipShape {
    /// Snapped to device pixels, so it costs nothing.
    Rect(Rect),
    RRect(RRect),
    Path(Arc<Path>, FillRule),
}

impl ClipShape {
    fn bounds(&self) -> Rect {
        match self {
            ClipShape::Rect(r) => *r,
            ClipShape::RRect(r) => r.rect,
            ClipShape::Path(p, _) => path_bounds(p),
        }
    }
}

/// A group painted off-screen and then composited as one.
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub opacity: f32,
    pub blend: BlendMode,
    pub filters: Vec<Filter>,
    /// Filters applied to what is behind `backdrop_shape`.
    pub backdrop: Vec<Filter>,
    pub backdrop_shape: RRect,
    /// Alpha mask painted over `Rect` and multiplied in.
    pub mask: Vec<(Rect, Brush)>,
}

impl Default for Layer {
    fn default() -> Self {
        Self {
            opacity: 1.0,
            blend: BlendMode::Normal,
            filters: vec![],
            backdrop: vec![],
            backdrop_shape: RRect::default(),
            mask: vec![],
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shadow {
    /// The border box (outset) or padding box (inset) casting the shadow.
    pub shape: RRect,
    pub dx: f32,
    pub dy: f32,
    /// CSS blur radius: twice the standard deviation.
    pub blur: f32,
    pub spread: f32,
    pub color: Color,
    pub inset: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BorderStyle {
    #[default]
    None,
    Solid,
    Dashed,
    Dotted,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
}

/// Sides are ordered top, right, bottom, left.
#[derive(Clone, Debug, PartialEq)]
pub struct Border {
    pub outer: RRect,
    pub widths: [f32; 4],
    pub colors: [Color; 4],
    pub styles: [BorderStyle; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    PushTransform(Affine),
    PopTransform,
    PushClip(ClipShape),
    PopClip,
    PushLayer(Box<Layer>),
    PopLayer,
    /// Edges snap to device pixels unless the transform rotates or scales.
    Rect { rect: Rect, brush: Brush },
    RRect { rrect: RRect, brush: Brush },
    Shadow(Box<Shadow>),
    Border(Box<Border>),
    Fill { path: Arc<Path>, rule: FillRule, brush: Brush },
    Stroke { path: Arc<Path>, stroke: Box<Stroke>, brush: Brush },
    /// `x, y` is the baseline origin. `blur` is a CSS blur radius, for text shadows.
    Text { run: Arc<GlyphRun>, x: f32, y: f32, brush: Brush, blur: f32 },
    /// `src` is in image pixels.
    Image { image: Arc<Image>, src: Rect, dst: Rect, nearest: bool },
}

pub(crate) fn path_bounds(p: &Path) -> Rect {
    let b = p.bounds();
    Rect::new(b.x(), b.y(), b.width(), b.height())
}

impl Cmd {
    /// Bounds in the current user space. `None` for state changes.
    pub fn bounds(&self) -> Option<Rect> {
        Some(match self {
            Cmd::Rect { rect, .. } => *rect,
            Cmd::RRect { rrect, .. } => rrect.rect,
            Cmd::Border(b) => b.outer.rect,
            Cmd::Shadow(s) if s.inset => s.shape.rect,
            Cmd::Shadow(s) => {
                let d = s.spread + s.blur * 1.5 + 2.0;
                s.shape.rect.translate(s.dx, s.dy).inflate(d, d)
            }
            Cmd::Fill { path, .. } => path_bounds(path),
            Cmd::Stroke { path, stroke, .. } => {
                let miter = if stroke.line_join == tiny_skia_path::LineJoin::Miter { stroke.miter_limit } else { 1.0 };
                let d = stroke.width * 0.5 * miter.max(1.5);
                path_bounds(path).inflate(d, d)
            }
            Cmd::Text { run, x, y, blur, .. } => run.bounds().translate(*x, *y).inflate(blur * 1.5, blur * 1.5),
            Cmd::Image { dst, .. } => *dst,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DisplayList {
    pub cmds: Vec<Cmd>,
}

/// Device-space facts about each command, computed once per render.
pub(crate) struct Prepared {
    /// For pushes, the union of everything inside.
    pub bounds: Vec<IRect>,
    /// For pushes, the index of the matching pop.
    pub pop: Vec<u32>,
}

impl DisplayList {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn push(&mut self, c: Cmd) {
        self.cmds.push(c);
    }
    pub fn append(&mut self, mut o: DisplayList) {
        self.cmds.append(&mut o.cmds);
    }
    pub fn len(&self) -> usize {
        self.cmds.len()
    }
    pub fn is_empty(&self) -> bool {
        self.cmds.is_empty()
    }

    pub fn fill_rect(&mut self, rect: Rect, brush: impl Into<Brush>) {
        let brush = brush.into();
        if !rect.is_empty() && !brush.is_transparent() {
            self.push(Cmd::Rect { rect, brush });
        }
    }
    pub fn fill_rrect(&mut self, rrect: RRect, brush: impl Into<Brush>) {
        let brush = brush.into();
        if rrect.is_rect() {
            self.fill_rect(rrect.rect, brush);
        } else if !rrect.rect.is_empty() && !brush.is_transparent() {
            self.push(Cmd::RRect { rrect, brush });
        }
    }
    pub fn push_clip(&mut self, r: RRect) {
        self.push(Cmd::PushClip(if r.is_rect() { ClipShape::Rect(r.rect) } else { ClipShape::RRect(r) }));
    }
    pub fn text(&mut self, run: Arc<GlyphRun>, x: f32, y: f32, brush: impl Into<Brush>) {
        self.push(Cmd::Text { run, x, y, brush: brush.into(), blur: 0.0 });
    }

    /// Union of everything painted, in device pixels under `base`.
    pub fn bounds(&self, base: &Affine) -> IRect {
        self.walk(base, None).bounds.iter().fold(IRect::default(), |a, b| a.union(b))
    }

    pub(crate) fn prepare(&self, base: &Affine) -> Prepared {
        self.walk(base, None)
    }

    /// Computes bounds, and context hashes when asked for.
    fn walk(&self, base: &Affine, mut ctx: Option<&mut Vec<u64>>) -> Prepared {
        struct Frame {
            index: usize,
            ctm: Affine,
            clip: IRect,
            bounds: IRect,
            ext: i32,
            hash: u64,
        }
        const ALL: IRect = IRect::new(i32::MIN / 4, i32::MIN / 4, i32::MAX / 4, i32::MAX / 4);
        let n = self.cmds.len();
        let mut out = Prepared { bounds: vec![IRect::default(); n], pop: vec![0; n] };
        let mut st = vec![Frame { index: usize::MAX, ctm: *base, clip: ALL, bounds: IRect::default(), ext: 0, hash: 0 }];
        for (i, c) in self.cmds.iter().enumerate() {
            let top = st.last_mut().expect("the root frame is never popped");
            if let Some(v) = ctx.as_deref_mut() {
                v.push(top.hash);
            }
            let hash = |h: u64, v: u64| {
                let mut s = crate::font::FastHash.build_hasher();
                (h, v).hash(&mut s);
                s.finish()
            };
            let hash_rect = |b: IRect| ((b.x0 as u64) << 48) ^ ((b.y0 as u64) << 32) ^ ((b.x1 as u64) << 16) ^ b.y1 as u64;
            match c {
                Cmd::PushTransform(t) => {
                    let ctm = top.ctm.then(t);
                    let m = [ctm.a, ctm.b, ctm.c, ctm.d, ctm.e, ctm.f];
                    let h = m.iter().fold(top.hash ^ 1, |h, v| hash(h, v.to_bits() as u64));
                    let f = Frame { index: i, ctm, clip: top.clip, bounds: IRect::default(), ext: top.ext, hash: h };
                    st.push(f);
                }
                Cmd::PushClip(s) => {
                    let b = top.ctm.map_rect(&s.bounds()).round_out();
                    let h = match s {
                        ClipShape::Rect(_) => 2,
                        ClipShape::RRect(r) => {
                            r.radii.0.iter().fold(3, |h, r| hash(h, (r.0.to_bits() as u64) << 32 | r.1.to_bits() as u64))
                        }
                        ClipShape::Path(p, _) => p.points().iter().fold(4, |h, p| {
                            hash(h, (p.x.to_bits() as u64) << 32 | p.y.to_bits() as u64)
                        }),
                    };
                    let h = hash(hash(top.hash, h), hash_rect(b));
                    let f = Frame {
                        index: i,
                        ctm: top.ctm,
                        clip: top.clip.intersect(&b),
                        bounds: IRect::default(),
                        ext: top.ext,
                        hash: h,
                    };
                    st.push(f);
                }
                Cmd::PushLayer(l) => {
                    let s = top.ctm.mean_scale();
                    let ext: i32 = l.filters.iter().map(|f| f.extent(s)).sum();
                    let mut bounds = IRect::default();
                    if !l.backdrop.is_empty() {
                        bounds = top.ctm.map_rect(&l.backdrop_shape.rect).round_out().intersect(&top.clip);
                    }
                    let mut h = hash(top.hash ^ 5, (l.opacity.to_bits() as u64) << 8 | l.blend as u64);
                    if ctx.is_some() && !(l.filters.is_empty() && l.backdrop.is_empty() && l.mask.is_empty()) {
                        let mut s = crate::font::FastHash.build_hasher();
                        format!("{:?}{:?}{:?}", l.filters, l.backdrop, l.mask).hash(&mut s);
                        h = hash(h, s.finish());
                    }
                    // Content outside the clip can blur into it.
                    let clip = top.clip.outset(ext);
                    let f = Frame { index: i, ctm: top.ctm, clip, bounds, ext: top.ext + ext, hash: h };
                    st.push(f);
                }
                Cmd::PopTransform | Cmd::PopClip | Cmd::PopLayer => {
                    if st.len() == 1 {
                        continue;
                    }
                    let f = st.pop().expect("checked above");
                    let mut b = f.bounds;
                    if let Cmd::PushLayer(l) = &self.cmds[f.index] {
                        if l.blend.clears_outside() {
                            b = st[st.len() - 1].clip;
                        } else if !b.is_empty() {
                            b = b.outset(f.ext - st[st.len() - 1].ext);
                        }
                    }
                    out.bounds[f.index] = b;
                    out.pop[f.index] = i as u32;
                    let top = st.last_mut().expect("the root frame is never popped");
                    top.bounds = top.bounds.union(&b.intersect(&top.clip));
                }
                _ => {
                    let r = c.bounds().unwrap_or_default();
                    // One pixel of slack covers snapping and anti-aliasing.
                    let b = top.ctm.map_rect(&r).round_out().outset(1).intersect(&top.clip);
                    if !b.is_empty() {
                        out.bounds[i] = b;
                        top.bounds = top.bounds.union(&b);
                    }
                }
            }
        }
        // Unbalanced pushes behave as if popped at the end.
        while st.len() > 1 {
            let f = st.pop().expect("len checked");
            out.bounds[f.index] = f.bounds;
            out.pop[f.index] = n as u32;
            let top = st.last_mut().expect("the root frame is never popped");
            top.bounds = top.bounds.union(&f.bounds);
        }
        out
    }

    /// Device rects that differ between two lists. Merged so that few remain.
    pub fn damage(&self, old: &DisplayList, scale: f32) -> Vec<IRect> {
        let base = Affine::scale(scale, scale);
        let (mut ha, mut hb) = (Vec::with_capacity(old.len()), Vec::with_capacity(self.len()));
        let pa = old.walk(&base, Some(&mut ha));
        let pb = self.walk(&base, Some(&mut hb));
        let (a, b) = (&old.cmds, &self.cmds);
        let same = |i: usize, j: usize| ha[i] == hb[j] && pa.bounds[i] == pb.bounds[j] && a[i] == b[j];
        // Push bounds depend on their contents, so only the command itself matters there.
        let is_state = |c: &Cmd| c.bounds().is_none();
        let eq = |i: usize, j: usize| if is_state(&b[j]) { ha[i] == hb[j] && a[i] == b[j] } else { same(i, j) };
        let mut lo = 0;
        while lo < a.len() && lo < b.len() && eq(lo, lo) {
            lo += 1;
        }
        let (mut ea, mut eb) = (a.len(), b.len());
        while ea > lo && eb > lo && eq(ea - 1, eb - 1) {
            ea -= 1;
            eb -= 1;
        }
        let mut rects: Vec<IRect> = Vec::new();
        let mut add = |r: IRect| {
            if !r.is_empty() {
                rects.push(r);
            }
        };
        let mut index: HashMap<(u64, IRect), Vec<usize>, crate::font::FastHash> = HashMap::default();
        for i in lo..ea {
            if !is_state(&a[i]) {
                index.entry((ha[i], pa.bounds[i])).or_default().push(i);
            }
        }
        let mut next = lo;
        for j in lo..eb {
            let Cmd::PushLayer(l) = &b[j] else {
                if is_state(&b[j]) {
                    continue;
                }
                let hit = index
                    .get(&(hb[j], pb.bounds[j]))
                    .and_then(|v| v.iter().copied().find(|&i| i >= next && a[i] == b[j]));
                match hit {
                    Some(i) => {
                        (next..i).for_each(|k| if !is_state(&a[k]) { add(pa.bounds[k]) });
                        next = i + 1;
                    }
                    None => add(pb.bounds[j]),
                }
                continue;
            };
            // A backdrop filter shows even without any content of its own.
            if !l.backdrop.is_empty() {
                add(pb.bounds[j]);
            }
        }
        (next..ea).for_each(|k| {
            let backdrop = matches!(&a[k], Cmd::PushLayer(l) if !l.backdrop.is_empty());
            if backdrop || !is_state(&a[k]) {
                add(pa.bounds[k])
            }
        });
        // Damage inside a filtered layer spreads outwards.
        let spread = [&pa, &pb].iter().zip([a, b]).fold(0, |m, (_, l)| {
            l.iter().fold(m, |m, c| match c {
                Cmd::PushLayer(l) => m.max(l.filters.iter().map(|f| f.extent(scale)).sum()),
                _ => m,
            })
        });
        if spread > 0 {
            rects.iter_mut().for_each(|r| *r = r.outset(spread));
        }
        merge(rects)
    }
}

/// Greedily joins rects whose union wastes little, leaving at most eight.
fn merge(rects: Vec<IRect>) -> Vec<IRect> {
    let mut out: Vec<IRect> = Vec::new();
    for mut r in rects {
        while let Some(i) = out.iter().position(|o| {
            let u = o.union(&r);
            u.area() <= (o.area() + r.area()) * 5 / 4 + 4096
        }) {
            r = r.union(&out.swap_remove(i));
        }
        out.push(r);
        if out.len() > 8 {
            let all = out.iter().fold(IRect::default(), |a, b| a.union(b));
            out = vec![all];
        }
    }
    out
}
