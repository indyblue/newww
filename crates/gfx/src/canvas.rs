//! The drawing model of the HTML canvas 2D context as a plain struct.
//!
//! Drawing is recorded in a display list and rasterized when pixels are needed.

use crate::blur::Filter;
use crate::display::{ClipShape, Cmd, DisplayList, Layer};
use crate::font::{FontContext, FontDesc, FontSet, FontStyle, Metrics};
use crate::geom::{Affine, Color, IRect, Point, RRect, Rect, pt};
use crate::image::Image;
use crate::paint::{Brush, Gradient, Pattern, PatternSource};
use crate::pixel::{self, BlendMode};
use crate::raster::FillRule;
use crate::render::{Canvas, render_over, rrect_path, stroke_path};
use crate::text::{GlyphRun, shape_line};
use std::sync::Arc;
use tiny_skia_path::{LineCap, LineJoin, Path, PathBuilder, Stroke, StrokeDash, Transform};

fn matrix(m: &Affine) -> Transform {
    Transform::from_row(m.a, m.b, m.c, m.d, m.e, m.f)
}

/// A path under construction, as in `Path2D`. Points are transformed as they are added.
#[derive(Clone, Debug, Default)]
pub struct PathData {
    b: PathBuilder,
    /// Applied to what is added next.
    pub transform: Affine,
    last: Option<Point>,
    start: Point,
}

impl PathData {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn from_svg(d: &str) -> Self {
        let mut p = Self::default();
        if let Some(q) = crate::svg::parse_path(d) {
            p.add_path(&q);
        }
        p
    }
    fn at(&self, x: f32, y: f32) -> Point {
        self.transform.apply(x, y)
    }
    fn ensure(&mut self, x: f32, y: f32) {
        if self.last.is_none() {
            self.move_to(x, y);
        }
    }
    pub fn move_to(&mut self, x: f32, y: f32) {
        let p = self.at(x, y);
        self.b.move_to(p.x, p.y);
        (self.last, self.start) = (Some(p), p);
    }
    pub fn line_to(&mut self, x: f32, y: f32) {
        self.ensure(x, y);
        let p = self.at(x, y);
        self.b.line_to(p.x, p.y);
        self.last = Some(p);
    }
    pub fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.ensure(cx, cy);
        let (c, p) = (self.at(cx, cy), self.at(x, y));
        self.b.quad_to(c.x, c.y, p.x, p.y);
        self.last = Some(p);
    }
    pub fn cubic_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.ensure(ax, ay);
        let (a, b, p) = (self.at(ax, ay), self.at(bx, by), self.at(x, y));
        self.b.cubic_to(a.x, a.y, b.x, b.y, p.x, p.y);
        self.last = Some(p);
    }
    pub fn close(&mut self) {
        if self.last.is_some() {
            self.b.close();
            self.last = Some(self.start);
        }
    }
    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.move_to(x, y);
        self.line_to(x + w, y);
        self.line_to(x + w, y + h);
        self.line_to(x, y + h);
        self.close();
        self.move_to(x, y);
    }
    pub fn round_rect(&mut self, r: &RRect) {
        self.add_path(&rrect_path(r));
        self.move_to(r.rect.x, r.rect.y);
    }
    pub fn arc(&mut self, x: f32, y: f32, r: f32, a0: f32, a1: f32, ccw: bool) {
        self.ellipse(x, y, r, r, 0.0, a0, a1, ccw);
    }
    #[allow(clippy::too_many_arguments)]
    pub fn ellipse(&mut self, x: f32, y: f32, rx: f32, ry: f32, rotation: f32, a0: f32, a1: f32, ccw: bool) {
        use std::f64::consts::{FRAC_PI_2, TAU};
        let (a0, a1) = (a0 as f64, a1 as f64);
        // More than a full turn is one turn; otherwise go the asked way around.
        let mut sweep = if ccw { a0 - a1 } else { a1 - a0 };
        if sweep >= TAU - 1e-6 {
            sweep = TAU;
        } else {
            sweep = sweep.rem_euclid(TAU);
        }
        let dir = if ccw { -1.0 } else { 1.0 };
        let (rs, rc) = (rotation as f64).sin_cos();
        let p = |a: f64, k: f64| {
            let (s, c) = a.sin_cos();
            let (ex, ey) = (rx as f64 * (c - k * s), ry as f64 * (s + k * c));
            ((x as f64 + ex * rc - ey * rs) as f32, (y as f64 + ex * rs + ey * rc) as f32)
        };
        let s = p(a0, 0.0);
        if self.last.is_some() { self.line_to(s.0, s.1) } else { self.move_to(s.0, s.1) }
        let n = (sweep / FRAC_PI_2 - 1e-6).ceil().max(0.0) as usize;
        let step = if n > 0 { dir * sweep / n as f64 } else { 0.0 };
        let k = 4.0 / 3.0 * (step / 4.0).tan();
        for i in 0..n {
            let (a, b) = (a0 + step * i as f64, a0 + step * (i + 1) as f64);
            let (c1, c2, e) = (p(a, k), p(b, -k), p(b, 0.0));
            self.cubic_to(c1.0, c1.1, c2.0, c2.1, e.0, e.1);
        }
    }
    pub fn arc_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, r: f32) {
        self.ensure(x1, y1);
        let last = self.last.unwrap_or_default();
        let Some(p0) = self.transform.invert().map(|m| m.apply(last.x, last.y)) else { return };
        let (ax, ay) = (p0.x - x1, p0.y - y1);
        let (bx, by) = (x2 - x1, y2 - y1);
        let (la, lb) = (ax.hypot(ay), bx.hypot(by));
        let cross = ax * by - ay * bx;
        if la == 0.0 || lb == 0.0 || r == 0.0 || cross.abs() < 1e-6 * la * lb {
            return self.line_to(x1, y1);
        }
        let half = ((ax * bx + ay * by) / (la * lb)).clamp(-1.0, 1.0).acos() / 2.0;
        let d = r / half.tan();
        let (t0, t1) = ((x1 + ax / la * d, y1 + ay / la * d), (x1 + bx / lb * d, y1 + by / lb * d));
        let m = (ax / la + bx / lb, ay / la + by / lb);
        let k = r / half.sin() / m.0.hypot(m.1);
        let c = (x1 + m.0 * k, y1 + m.1 * k);
        let a0 = (t0.1 - c.1).atan2(t0.0 - c.0);
        let a1 = (t1.1 - c.1).atan2(t1.0 - c.0);
        self.arc(c.0, c.1, r, a0, a1, cross > 0.0);
    }
    pub fn add_path(&mut self, p: &Path) {
        if let Some(p) = p.clone().transform(matrix(&self.transform)) {
            self.b.push_path(&p);
            if let Some(l) = p.points().last() {
                self.last = Some(pt(l.x, l.y));
            }
        }
    }
    pub fn finish(&self) -> Option<Arc<Path>> {
        self.b.clone().finish().map(Arc::new)
    }
}

/// Is the point inside the path? Open subpaths count as closed.
pub fn path_contains(p: &Path, rule: FillRule, x: f32, y: f32) -> bool {
    use tiny_skia_path::PathSegment as S;
    let mut wind = 0i32;
    let mut edge = |a: Point, b: Point| {
        if (a.y <= y) != (b.y <= y) && a.x + (y - a.y) / (b.y - a.y) * (b.x - a.x) < x {
            wind += if b.y > a.y { 1 } else { -1 };
        }
    };
    let (mut start, mut cur) = (pt(0.0, 0.0), pt(0.0, 0.0));
    for s in p.segments() {
        match s {
            S::MoveTo(q) => {
                edge(cur, start);
                (start, cur) = (pt(q.x, q.y), pt(q.x, q.y));
            }
            S::LineTo(q) => {
                edge(cur, pt(q.x, q.y));
                cur = pt(q.x, q.y);
            }
            S::QuadTo(c, q) => {
                let a = cur;
                for i in 1..=12 {
                    let t = i as f32 / 12.0;
                    let f = |a: f32, c: f32, q: f32| (1.0 - t) * ((1.0 - t) * a + 2.0 * t * c) + t * t * q;
                    let n = pt(f(a.x, c.x, q.x), f(a.y, c.y, q.y));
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
        FillRule::EvenOdd => wind % 2 != 0,
        FillRule::NonZero => wind != 0,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextAlign {
    #[default]
    Start,
    End,
    Left,
    Right,
    Center,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextBaseline {
    Top,
    Hanging,
    Middle,
    #[default]
    Alphabetic,
    Ideographic,
    Bottom,
}

/// What `save` and `restore` keep. The fields are public: setting one is all it takes.
#[derive(Clone, Debug)]
pub struct CanvasState {
    pub transform: Affine,
    pub fill: Brush,
    pub stroke: Brush,
    pub alpha: f32,
    pub blend: BlendMode,
    pub filters: Vec<Filter>,
    pub line_width: f32,
    pub line_cap: LineCap,
    pub line_join: LineJoin,
    pub miter_limit: f32,
    pub dash: Vec<f32>,
    pub dash_offset: f32,
    pub shadow_color: Color,
    pub shadow_blur: f32,
    pub shadow_offset: (f32, f32),
    pub smoothing: bool,
    pub font: FontDesc,
    pub align: TextAlign,
    pub baseline: TextBaseline,
    pub rtl: bool,
    /// Device space, with an id that tells equal clips apart cheaply.
    clips: Vec<(u64, ClipShape)>,
}

impl Default for CanvasState {
    fn default() -> Self {
        Self {
            transform: Affine::IDENTITY,
            fill: Color::BLACK.into(),
            stroke: Color::BLACK.into(),
            alpha: 1.0,
            blend: BlendMode::Normal,
            filters: vec![],
            line_width: 1.0,
            line_cap: LineCap::Butt,
            line_join: LineJoin::Miter,
            miter_limit: 10.0,
            dash: vec![],
            dash_offset: 0.0,
            shadow_color: Color::TRANSPARENT,
            shadow_blur: 0.0,
            shadow_offset: (0.0, 0.0),
            smoothing: true,
            font: FontDesc { families: vec!["sans-serif".into()], size: 10.0, ..FontDesc::default() },
            align: TextAlign::Start,
            baseline: TextBaseline::Alphabetic,
            rtl: false,
            clips: vec![],
        }
    }
}

/// `measureText`. Distances are positive in the direction their name says.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextMetrics {
    pub width: f32,
    pub left: f32,
    pub right: f32,
    pub ascent: f32,
    pub descent: f32,
    pub font_ascent: f32,
    pub font_descent: f32,
}

pub struct Canvas2d {
    pub state: CanvasState,
    /// The current path, in canvas pixels.
    path: PathData,
    stack: Vec<CanvasState>,
    canvas: Canvas,
    list: DisplayList,
    /// Clips currently pushed onto `list`.
    pushed: Vec<u64>,
    next_clip: u64,
    fonts: FontContext,
    /// The pixels as an image, until something is drawn.
    shot: Option<Arc<Image>>,
}

/// Rasterize once this many commands are waiting, to bound memory.
const MAX_PENDING: usize = 20_000;

impl Canvas2d {
    pub fn new(w: u32, h: u32, fonts: FontContext) -> Self {
        Self {
            state: CanvasState::default(),
            path: PathData::new(),
            stack: vec![],
            canvas: Canvas::new(w, h),
            list: DisplayList::new(),
            pushed: vec![],
            next_clip: 1,
            fonts,
            shot: None,
        }
    }

    pub fn width(&self) -> u32 {
        self.canvas.w
    }
    pub fn height(&self) -> u32 {
        self.canvas.h
    }

    /// Setting the size also clears the canvas and resets all state.
    pub fn resize(&mut self, w: u32, h: u32) {
        *self = Self::new(w, h, self.fonts.clone());
    }

    /// Removes the pixels and keeps the state.
    pub fn clear(&mut self) {
        self.list = DisplayList::new();
        self.pushed.clear();
        self.canvas = Canvas::new(self.canvas.w, self.canvas.h);
        self.shot = None;
    }

    pub fn save(&mut self) {
        self.stack.push(self.state.clone());
    }
    pub fn restore(&mut self) {
        if let Some(s) = self.stack.pop() {
            self.state = s;
            self.path.transform = self.state.transform;
        }
    }

    // Transforms

    pub fn set_transform(&mut self, m: Affine) {
        self.state.transform = m;
        self.path.transform = m;
    }
    pub fn transform(&mut self, m: Affine) {
        self.set_transform(self.state.transform.then(&m));
    }
    pub fn translate(&mut self, x: f32, y: f32) {
        self.transform(Affine::translate(x, y));
    }
    pub fn scale(&mut self, x: f32, y: f32) {
        self.transform(Affine::scale(x, y));
    }
    pub fn rotate(&mut self, radians: f32) {
        self.transform(Affine::rotate(radians));
    }

    // Paths

    pub fn begin_path(&mut self) {
        self.path = PathData { transform: self.state.transform, ..PathData::default() };
    }
    /// Add to the current path through this.
    pub fn path(&mut self) -> &mut PathData {
        &mut self.path
    }
    pub fn fill(&mut self, rule: FillRule) {
        if let Some(p) = self.path.finish() {
            let brush = placed(&self.state.fill, &self.state.transform);
            self.draw(None, brush, |brush| Cmd::Fill { path: p, rule, brush });
        }
    }
    pub fn stroke(&mut self) {
        let Some(inv) = self.state.transform.invert() else { return };
        if let Some(p) = self.path.finish().and_then(|p| (*p).clone().transform(matrix(&inv))) {
            self.stroke_path(&Arc::new(p));
        }
    }
    pub fn clip(&mut self, rule: FillRule) {
        let shape = self.path.finish().map_or(ClipShape::Rect(Rect::default()), |p| ClipShape::Path(p, rule));
        self.push_clip(shape);
    }
    fn push_clip(&mut self, shape: ClipShape) {
        self.state.clips.push((self.next_clip, shape));
        self.next_clip += 1;
    }
    /// The same operations for a separate `Path2D`, in user space.
    pub fn fill_path(&mut self, p: &Arc<Path>, rule: FillRule) {
        let brush = self.state.fill.clone();
        self.draw(Some(self.state.transform), brush, |brush| Cmd::Fill { path: p.clone(), rule, brush });
    }
    pub fn stroke_path(&mut self, p: &Arc<Path>) {
        let stroke = self.pen();
        let brush = self.state.stroke.clone();
        self.draw(Some(self.state.transform), brush, |brush| Cmd::Stroke { path: p.clone(), stroke: Box::new(stroke), brush });
    }
    pub fn clip_path(&mut self, p: &Path, rule: FillRule) {
        let p = p.clone().transform(matrix(&self.state.transform));
        self.push_clip(p.map_or(ClipShape::Rect(Rect::default()), |p| ClipShape::Path(Arc::new(p), rule)));
    }
    /// `x` and `y` are canvas pixels, not transformed. `path` is in user space; without one the current path is used.
    pub fn is_point_in_path(&self, path: Option<&Path>, x: f32, y: f32, rule: FillRule) -> bool {
        match path {
            None => self.path.finish().is_some_and(|p| path_contains(&p, rule, x, y)),
            Some(p) => self.state.transform.invert().map(|m| m.apply(x, y)).is_some_and(|q| path_contains(p, rule, q.x, q.y)),
        }
    }
    pub fn is_point_in_stroke(&self, path: Option<&Path>, x: f32, y: f32) -> bool {
        let Some(inv) = self.state.transform.invert() else { return false };
        let own = if path.is_none() { self.path.finish().and_then(|p| (*p).clone().transform(matrix(&inv))) } else { None };
        let q = inv.apply(x, y);
        path.or(own.as_ref())
            .and_then(|p| stroke_path(p, &self.pen(), self.state.transform.mean_scale()))
            .is_some_and(|p| path_contains(&p, FillRule::NonZero, q.x, q.y))
    }

    fn pen(&self) -> Stroke {
        let s = &self.state;
        let mut dash = s.dash.clone();
        if dash.len() % 2 == 1 {
            dash.extend_from_within(..);
        }
        Stroke { width: s.line_width, miter_limit: s.miter_limit, line_cap: s.line_cap, line_join: s.line_join, dash: StrokeDash::new(dash, s.dash_offset) }
    }

    // Rectangles

    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.rect(x, y, w, h, self.state.fill.clone());
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, brush: Brush) {
        let r = Rect::from_edges(x.min(x + w), y.min(y + h), x.max(x + w), y.max(y + h));
        if r.is_empty() {
            return;
        }
        let m = self.state.transform;
        let d = m.map_rect(&r);
        let whole = |v: f32| v.fract() == 0.0;
        if m.is_scale_translate() && whole(d.x) && whole(d.y) && whole(d.w) && whole(d.h) {
            // The fast path snaps to pixels, so only take it where that changes nothing.
            return self.draw(None, placed(&brush, &m), |brush| Cmd::Rect { rect: d, brush });
        }
        let path = Arc::new(rrect_path(&r.into()));
        self.draw(Some(m), brush, |brush| Cmd::Fill { path, rule: FillRule::NonZero, brush });
    }

    pub fn stroke_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let mut p = PathBuilder::new();
        p.move_to(x, y);
        for (x, y) in [(x + w, y), (x + w, y + h), (x, y + h)] {
            p.line_to(x, y);
        }
        p.close();
        if let Some(p) = p.finish() {
            self.stroke_path(&Arc::new(p));
        }
    }

    pub fn clear_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let all = self.state.transform.map_rect(&Rect::new(x, y, w, h));
        if self.state.clips.is_empty()
            && self.state.transform.is_scale_translate()
            && all.x <= 0.0
            && all.y <= 0.0
            && all.right() >= self.canvas.w as f32
            && all.bottom() >= self.canvas.h as f32
        {
            // Everything drawn so far is gone.
            self.list = DisplayList::new();
            self.pushed.clear();
            self.canvas.data.fill(0);
            self.shot = None;
            return;
        }
        // Only the transform and the clip matter.
        let plain = CanvasState { transform: self.state.transform, clips: self.state.clips.clone(), blend: BlendMode::DestinationOut, ..CanvasState::default() };
        let old = std::mem::replace(&mut self.state, plain);
        self.rect(x, y, w, h, Color::BLACK.into());
        self.state = old;
    }

    // Images

    /// Draws the part `src` of an image (in its pixels) into `dst`.
    pub fn draw_image(&mut self, image: &Arc<Image>, src: Rect, dst: Rect) {
        if src.is_empty() || dst.w == 0.0 || dst.h == 0.0 {
            return;
        }
        // Negative sizes mirror.
        let flip = Affine::new(dst.w.signum(), 0.0, 0.0, dst.h.signum(), dst.x, dst.y);
        let dst = Rect::new(0.0, 0.0, dst.w.abs(), dst.h.abs());
        let nearest = !self.state.smoothing;
        self.draw(Some(self.state.transform.then(&flip)), Color::BLACK.into(), |_| Cmd::Image { image: image.clone(), src, dst, nearest });
    }

    // Text

    fn runs(&self, text: &str) -> (Vec<Arc<GlyphRun>>, f32, Arc<FontSet>) {
        let set = self.fonts.resolve(&self.state.font);
        // Control characters are spaces here.
        let text: String = text.chars().map(|c| if matches!(c, '\t' | '\n' | '\r' | '\x0c' | '\x0b') { ' ' } else { c }).collect();
        let (runs, w) = shape_line(&self.fonts, &set, &text, Some(self.state.rtl));
        (runs, w, set)
    }

    /// Baseline origin relative to the anchor.
    fn anchor(&self, w: f32, m: &Metrics) -> (f32, f32) {
        let rtl = self.state.rtl;
        let x = match self.state.align {
            TextAlign::Left => 0.0,
            TextAlign::Right => -w,
            TextAlign::Center => -w / 2.0,
            TextAlign::Start => if rtl { -w } else { 0.0 },
            TextAlign::End => if rtl { 0.0 } else { -w },
        };
        let y = match self.state.baseline {
            TextBaseline::Alphabetic => 0.0,
            TextBaseline::Top => m.ascent,
            TextBaseline::Hanging => m.ascent * 0.8,
            TextBaseline::Middle => (m.ascent - m.descent) / 2.0,
            TextBaseline::Ideographic | TextBaseline::Bottom => -m.descent,
        };
        (x, y)
    }

    pub fn fill_text(&mut self, text: &str, x: f32, y: f32, max_width: Option<f32>) {
        self.text(text, x, y, max_width, false);
    }
    pub fn stroke_text(&mut self, text: &str, x: f32, y: f32, max_width: Option<f32>) {
        self.text(text, x, y, max_width, true);
    }

    fn text(&mut self, text: &str, x: f32, y: f32, max_width: Option<f32>, stroke: bool) {
        let (runs, w, set) = self.runs(text);
        let (dx, dy) = self.anchor(w, &set.metrics);
        let squeeze = max_width.filter(|m| w > *m).map_or(1.0, |m| m.max(0.0) / w);
        if squeeze <= 0.0 {
            return;
        }
        let m = self.state.transform.then(&Affine::translate(x, y)).then(&Affine::scale(squeeze, 1.0));
        let style = if stroke { &self.state.stroke } else { &self.state.fill };
        let brush = placed(style, &Affine::new(1.0 / squeeze, 0.0, 0.0, 1.0, -x / squeeze, -y));
        for run in runs {
            if !stroke {
                self.draw(Some(m), brush.clone(), |brush| Cmd::Text { run, x: dx, y: dy, brush, blur: 0.0 });
                continue;
            }
            let mut p = PathBuilder::new();
            for g in &run.glyphs {
                if let Some(o) = run.font.glyph_path(g.id, run.size).and_then(|o| o.transform(Transform::from_translate(dx + g.x, dy + g.y))) {
                    p.push_path(&o);
                }
            }
            if let Some(p) = p.finish() {
                let pen = self.pen();
                self.draw(Some(m), brush.clone(), |brush| Cmd::Stroke { path: Arc::new(p), stroke: Box::new(pen), brush });
            }
        }
    }

    pub fn measure_text(&self, text: &str) -> TextMetrics {
        let (runs, width, set) = self.runs(text);
        let (dx, dy) = self.anchor(width, &set.metrics);
        let mut ink: Option<Rect> = None;
        for r in &runs {
            for g in &r.glyphs {
                if let Some(p) = r.font.glyph_path(g.id, r.size) {
                    let b = p.bounds();
                    let b = Rect::new(b.x() + g.x + dx, b.y() + g.y + dy, b.width(), b.height());
                    ink = Some(ink.map_or(b, |i| i.union(&b)));
                }
            }
        }
        let i = ink.unwrap_or_default();
        TextMetrics {
            width,
            left: -i.x,
            right: i.right(),
            ascent: -i.y,
            descent: i.bottom(),
            font_ascent: set.metrics.ascent - dy,
            font_descent: set.metrics.descent + dy,
        }
    }

    // Pixels

    /// Straight-alpha RGBA. Outside the canvas is transparent.
    pub fn get_image_data(&mut self, x: i32, y: i32, w: u32, h: u32) -> Vec<u8> {
        self.flush();
        let mut out = vec![0u8; w as usize * h as usize * 4];
        let r = IRect::new(x, y, x.saturating_add(w as i32), y.saturating_add(h as i32)).intersect(&self.canvas.rect());
        for py in r.y0..r.y1 {
            for px in r.x0..r.x1 {
                let o = ((py - y) as usize * w as usize + (px - x) as usize) * 4;
                let v = self.canvas.data[py as usize * self.canvas.w as usize + px as usize];
                out[o..o + 4].copy_from_slice(&pixel::unpremul(v));
            }
        }
        out
    }

    /// Replaces pixels at `(x, y)` by the `dirty` part of a `w` pixels wide RGBA image, ignoring all state.
    pub fn put_image_data(&mut self, rgba: &[u8], w: u32, x: i32, y: i32, dirty: Option<IRect>) {
        self.flush();
        let px = rgba.as_chunks::<4>().0;
        if w == 0 || px.is_empty() {
            return;
        }
        let size = IRect::new(0, 0, w as i32, (px.len() / w as usize) as i32);
        let d = dirty.unwrap_or(size).intersect(&size);
        for sy in d.y0..d.y1 {
            for sx in d.x0..d.x1 {
                let (tx, ty) = (x + sx, y + sy);
                if tx >= 0 && ty >= 0 && tx < self.canvas.w as i32 && ty < self.canvas.h as i32 {
                    let [r, g, b, a] = px[sy as usize * w as usize + sx as usize];
                    self.canvas.data[ty as usize * self.canvas.w as usize + tx as usize] = Color::rgba(r, g, b, a).premul();
                }
            }
        }
        self.shot = None;
    }

    /// Current contents, for painting the page, `drawImage` or patterns. Cheap while nothing changes.
    pub fn image(&mut self) -> Arc<Image> {
        self.flush();
        let c = &self.canvas;
        self.shot.get_or_insert_with(|| Arc::new(Image::from_premul(c.w, c.h, c.data.clone()))).clone()
    }

    /// What is drawn, for encoding.
    pub fn finished(&mut self) -> &Canvas {
        self.flush();
        &self.canvas
    }

    /// Rasterizes what is pending.
    pub fn flush(&mut self) {
        if self.list.is_empty() {
            return;
        }
        for _ in self.pushed.drain(..) {
            self.list.push(Cmd::PopClip);
        }
        render_over(&self.list, &mut self.canvas);
        self.list = DisplayList::new();
    }

    /// Records one command with everything the state asks for. `m` is the space of the command and
    /// its brush; without one both are in canvas pixels.
    fn draw(&mut self, m: Option<Affine>, brush: Brush, cmd: impl FnOnce(Brush) -> Cmd) {
        if m.is_some_and(|m| m.invert().is_none()) {
            return;
        }
        self.shot = None;
        let s = &self.state;
        let same = self.pushed.iter().zip(&s.clips).take_while(|(a, b)| **a == b.0).count();
        for _ in self.pushed.drain(same..) {
            self.list.push(Cmd::PopClip);
        }
        for (id, c) in &s.clips[same..] {
            self.list.push(Cmd::PushClip(c.clone()));
            self.pushed.push(*id);
        }
        let shadow = s.shadow_color.a > 0 && (s.shadow_blur > 0.0 || s.shadow_offset != (0.0, 0.0));
        let mut filters = s.filters.clone();
        if shadow {
            filters.push(Filter::DropShadow { dx: s.shadow_offset.0, dy: s.shadow_offset.1, sigma: s.shadow_blur / 2.0, color: s.shadow_color });
        }
        let mut opacity = s.alpha;
        let mut brush = brush;
        let c = cmd(Color::BLACK.into());
        let image = matches!(c, Cmd::Image { .. });
        if !image && let Brush::Solid(c) = &mut brush {
            *c = c.mul_alpha(opacity);
            opacity = 1.0;
        }
        let c = with_brush(c, brush);
        let layer = opacity < 1.0 || !filters.is_empty() || s.blend != BlendMode::Normal;
        if layer {
            self.list.push(Cmd::PushLayer(Box::new(Layer { opacity, blend: s.blend, filters, ..Layer::default() })));
        }
        if let Some(m) = m {
            self.list.push(Cmd::PushTransform(m));
        }
        self.list.push(c);
        if m.is_some() {
            self.list.push(Cmd::PopTransform);
        }
        if layer {
            self.list.push(Cmd::PopLayer);
        }
        if self.list.len() > MAX_PENDING {
            self.flush();
        }
    }
}

fn with_brush(c: Cmd, b: Brush) -> Cmd {
    match c {
        Cmd::Rect { rect, .. } => Cmd::Rect { rect, brush: b },
        Cmd::Fill { path, rule, .. } => Cmd::Fill { path, rule, brush: b },
        Cmd::Stroke { path, stroke, .. } => Cmd::Stroke { path, stroke, brush: b },
        Cmd::Text { run, x, y, blur, .. } => Cmd::Text { run, x, y, brush: b, blur },
        c => c,
    }
}

/// A brush from user space as seen after `m`.
fn placed(b: &Brush, m: &Affine) -> Brush {
    match b {
        Brush::Solid(c) => Brush::Solid(*c),
        Brush::Gradient(g) => Brush::Gradient(Arc::new(Gradient { transform: m.then(&g.transform), ..(**g).clone() })),
        Brush::Pattern(p) => Brush::Pattern(Arc::new(Pattern { transform: m.then(&p.transform), ..(**p).clone() })),
    }
}

/// `createPattern`. `None` for an unknown repetition.
pub fn image_pattern(image: Arc<Image>, repetition: &str) -> Option<Pattern> {
    let (repeat_x, repeat_y) = match repetition {
        "" | "repeat" => (true, true),
        "repeat-x" => (true, false),
        "repeat-y" => (false, true),
        "no-repeat" => (false, false),
        _ => return None,
    };
    Some(Pattern { source: PatternSource::Image(image), transform: Affine::IDENTITY, repeat_x, repeat_y, nearest: false })
}

/// The CSS `font` shorthand with absolute sizes: `italic 600 16px/1.2 "Some Font", serif`.
pub fn parse_font(s: &str) -> Option<FontDesc> {
    let mut f = FontDesc::default();
    let mut rest = s.trim();
    loop {
        let (word, tail) = rest.split_once(char::is_whitespace)?;
        match word.to_ascii_lowercase().as_str() {
            "normal" | "small-caps" => {}
            "italic" => f.style = FontStyle::Italic,
            "oblique" => f.style = FontStyle::Oblique(14.0),
            "bold" => f.weight = 700.0,
            "bolder" => f.weight = 700.0,
            "lighter" => f.weight = 300.0,
            w => {
                if let Ok(n) = w.parse::<f32>() {
                    f.weight = Some(n).filter(|n| (1.0..=1000.0).contains(n))?;
                } else {
                    let size = w.split('/').next()?;
                    f.size = crate::svg::length(size, 16.0, 16.0).filter(|v| *v >= 0.0)?;
                    f.families = split_families(tail);
                    return (!f.families.is_empty()).then_some(f);
                }
            }
        }
        rest = tail.trim_start();
    }
}

fn split_families(s: &str) -> Vec<String> {
    s.split(',').map(|p| p.trim().trim_matches(['"', '\'']).to_string()).filter(|p| !p.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new() -> Canvas2d {
        Canvas2d::new(100, 100, FontContext::new())
    }
    fn at(c: &mut Canvas2d, x: i32, y: i32) -> [u8; 4] {
        c.get_image_data(x, y, 1, 1).try_into().unwrap()
    }
    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];
    const NONE: [u8; 4] = [0; 4];

    #[test]
    fn state_paths_and_clips() {
        let mut c = new();
        c.state.fill = Color::rgb(255, 0, 0).into();
        c.save();
        c.translate(10.0, 10.0);
        c.scale(2.0, 2.0);
        c.fill_rect(0.0, 0.0, 10.0, 10.0);
        c.restore();
        assert_eq!((at(&mut c, 29, 29), at(&mut c, 30, 30), at(&mut c, 9, 9)), (RED, NONE, NONE));
        c.save();
        c.begin_path();
        c.path().arc(70.0, 70.0, 20.0, 0.0, 7.0, false);
        assert!(c.is_point_in_path(None, 80.0, 80.0, FillRule::NonZero));
        assert!(!c.is_point_in_path(None, 86.0, 86.0, FillRule::NonZero));
        assert!(c.is_point_in_stroke(None, 90.0, 70.0));
        c.clip(FillRule::NonZero);
        c.state.fill = Color::rgb(0, 0, 255).into();
        c.fill_rect(0.0, 0.0, 100.0, 100.0);
        c.restore();
        assert_eq!((at(&mut c, 70, 70), at(&mut c, 51, 51)), (BLUE, NONE));
        c.fill_rect(50.0, 50.0, 5.0, 5.0);
        assert_eq!(at(&mut c, 51, 51), RED);
        c.clear_rect(0.0, 0.0, 60.0, 100.0);
        assert_eq!((at(&mut c, 20, 20), at(&mut c, 70, 70)), (NONE, BLUE));
        c.clear_rect(0.0, 0.0, 100.0, 100.0);
        assert_eq!(at(&mut c, 70, 70), NONE);
    }

    #[test]
    fn compositing() {
        let mut c = new();
        c.state.fill = Color::rgb(255, 0, 0).into();
        c.fill_rect(0.0, 0.0, 50.0, 50.0);
        c.state.blend = BlendMode::SourceIn;
        c.state.fill = Color::rgb(0, 0, 255).into();
        c.fill_rect(25.0, 25.0, 50.0, 50.0);
        assert_eq!((at(&mut c, 30, 30), at(&mut c, 10, 10), at(&mut c, 60, 60)), (BLUE, NONE, NONE));
        c.state.blend = BlendMode::Normal;
        c.state.alpha = 0.5;
        c.fill_rect(80.0, 80.0, 10.0, 10.0);
        assert_eq!(at(&mut c, 85, 85), [0, 0, 255, 128]);
        let img = c.image();
        assert!(Arc::ptr_eq(&img, &c.image()));
        c.state.alpha = 1.0;
        c.draw_image(&img, Rect::new(25.0, 25.0, 10.0, 10.0), Rect::new(10.0, 90.0, -10.0, 10.0));
        assert_eq!(at(&mut c, 5, 95), BLUE);
    }

    #[test]
    fn shadows_gradients_and_text() {
        let mut c = new();
        c.state.shadow_color = Color::rgb(255, 0, 0);
        c.state.shadow_offset = (20.0, 0.0);
        // Shadows ignore the transform.
        c.scale(2.0, 2.0);
        c.fill_rect(5.0, 5.0, 5.0, 5.0);
        assert_eq!((at(&mut c, 35, 15), at(&mut c, 15, 15), at(&mut c, 45, 15)), (RED, [0, 0, 0, 255], NONE));
        c.state = CanvasState { font: parse_font("bold 40px sans-serif").unwrap(), ..Default::default() };
        c.path().transform = Affine::IDENTITY;
        let g = crate::GradientKind::Linear { p0: pt(0.0, 0.0), p1: pt(100.0, 0.0) };
        let stop = |offset, color| crate::Stop { offset, color };
        c.state.fill = Brush::Gradient(Arc::new(Gradient::new(g, vec![stop(0.0, Color::rgb(255, 0, 0)), stop(1.0, Color::rgb(0, 0, 255))])));
        c.clear_rect(0.0, 0.0, 100.0, 100.0);
        c.state.align = TextAlign::Center;
        c.state.baseline = TextBaseline::Middle;
        c.fill_text("HHH", 50.0, 50.0, Some(90.0));
        let px = c.get_image_data(0, 0, 100, 100);
        let ink: Vec<usize> = (0..10_000).filter(|i| px[i * 4 + 3] > 200).collect();
        let (l, r) = (ink.iter().map(|i| i % 100).min().unwrap(), ink.iter().map(|i| i % 100).max().unwrap());
        assert!((4..15).contains(&l) && (85..97).contains(&r), "{l} {r}");
        let (first, last) = (ink.iter().find(|i| **i % 100 == l).unwrap() * 4, ink.iter().find(|i| **i % 100 == r).unwrap() * 4);
        assert!(px[first] > 200 && px[last + 2] > 200);
        assert!(c.measure_text("HHH").width > 80.0);
    }

    #[test]
    fn arcs() {
        let mut p = PathData::new();
        p.move_to(0.0, 0.0);
        p.arc_to(50.0, 0.0, 50.0, 50.0, 20.0);
        p.line_to(50.0, 50.0);
        p.line_to(0.0, 50.0);
        let p = p.finish().unwrap();
        assert!(path_contains(&p, FillRule::NonZero, 40.0, 10.0));
        assert!(!path_contains(&p, FillRule::NonZero, 48.0, 2.0));
        assert!(path_contains(&p, FillRule::NonZero, 49.0, 25.0));
    }
}
