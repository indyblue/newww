//! Backgrounds, masks and border images: turning CSS image layers into brushes.

use crate::boxes::Edges;
use crate::convert;
use crate::geometry::{inset, rounded};
use crate::paint::Painter;
use crate::{Picture, boxes};
use nw_dom::color::{AbsoluteColor, ColorSpace, Interpolation};
use nw_dom::style::{ComputedStyle, Layer};
use nw_dom::values::*;
use nw_gfx as gfx;
use nw_gfx::{Affine, Brush, Cmd, Extend, Pattern, PatternSource, RRect, Rect, Stop, pt};
use std::sync::Arc;

/// The nested boxes that `background-origin` and `background-clip` choose from.
#[derive(Clone, Copy)]
#[derive(Default)]
pub(crate) struct Frame {
    pub rect: Rect,
    pub border: Edges,
    pub padding: Edges,
    /// The left edge and width of all parts of an inline box next to each other, which share pictures.
    pub joined: Option<(f32, f32)>,
    /// All of the padding box's content, scrolled: where `background-attachment: local` puts pictures.
    pub content: Option<Rect>,
    /// Something around it is transformed, so that `fixed` does not refer to the window.
    pub unfixed: bool,
}

impl Frame {
    pub fn of(b: &boxes::LBox, rect: Rect) -> Self {
        Self { rect, border: b.d.border, padding: b.d.padding, ..Self::default() }
    }
    pub fn area(&self, g: GeometryBox) -> Rect {
        match g {
            GeometryBox::PaddingBox => inset(self.rect, &self.border),
            GeometryBox::ContentBox | GeometryBox::FillBox => inset(self.rect, &self.border.plus(&self.padding)),
            _ => self.rect,
        }
    }
    pub fn shape(&self, style: &ComputedStyle, g: GeometryBox) -> RRect {
        let e = match g {
            GeometryBox::PaddingBox => self.border,
            GeometryBox::ContentBox | GeometryBox::FillBox => self.border.plus(&self.padding),
            _ => Edges::default(),
        };
        rounded(style, self.rect).inset(e.top, e.right, e.bottom, e.left)
    }
}

pub(crate) enum Source {
    Gradient(Arc<gfx::Gradient>),
    Bitmap(Arc<gfx::Image>),
    Svg(Arc<gfx::Svg>),
}

/// An image layer with its first tile positioned.
pub(crate) struct Placed {
    pub source: Source,
    pub tile: Rect,
    pub repeat: (bool, bool),
    /// Distance between tiles for `space`.
    pub gap: (f32, f32),
    pub nearest: bool,
}

fn stops(g: &Gradient, style: &ComputedStyle, len: f32) -> Vec<(f32, AbsoluteColor)> {
    let mut out: Vec<(Option<f32>, Option<AbsoluteColor>)> = g
        .stops
        .iter()
        .map(|s| match s {
            GradientStop::Color { color, position } => (position.as_ref().map(|p| p.resolve(len)), Some(style.resolve_color(*color))),
            GradientStop::Hint(p) => (Some(p.resolve(len)), None),
        })
        .collect();
    if out.is_empty() {
        return vec![];
    }
    let n = out.len();
    out[0].0.get_or_insert(0.0);
    out[n - 1].0.get_or_insert(len);
    let mut last = f32::MIN;
    for s in out.iter_mut() {
        if let Some(p) = &mut s.0 {
            *p = p.max(last);
            last = *p;
        }
    }
    let mut i = 0;
    while i < n {
        if out[i].0.is_none() {
            let from = i - 1;
            let to = (i..n).find(|&k| out[k].0.is_some()).unwrap_or(n - 1);
            let (a, b) = (out[from].0.unwrap_or(0.0), out[to].0.unwrap_or(len));
            for (k, s) in out.iter_mut().enumerate().take(to).skip(i) {
                s.0 = Some(a + (b - a) * (k - from) as f32 / (to - from) as f32);
            }
            i = to;
        }
        i += 1;
    }
    let mut how = g.interpolation;
    if how.space == ColorSpace::Legacy && out.iter().any(|s| s.1.is_some_and(|c| c.space != ColorSpace::Legacy)) {
        how = Interpolation { space: ColorSpace::Oklab, ..how };
    }
    let direct = matches!(how.space, ColorSpace::Legacy | ColorSpace::Srgb);
    let mut res: Vec<(f32, AbsoluteColor)> = Vec::new();
    for i in 0..n {
        let (p, c) = (out[i].0.unwrap_or(0.0), out[i].1);
        let Some(c) = c else {
            // A midpoint hint bends the ramp between its neighbours.
            if let (Some(&(a, ca)), Some(&(Some(b), Some(cb)))) = (res.last(), out.get(i + 1)) {
                let h = if b > a { ((p - a) / (b - a)).clamp(0.001, 0.999) } else { 0.5 };
                let e = 0.5f32.ln() / h.ln();
                for k in 1..16 {
                    let t = k as f32 / 16.0;
                    res.push((a + (b - a) * t, AbsoluteColor::mix(ca, cb, t.powf(e), how)));
                }
            }
            continue;
        };
        if !direct
            && i > 0
            && out[i - 1].1.is_some()
            && let Some(&(a, ca)) = res.last()
            && p > a
        {
            for k in 1..16 {
                let t = k as f32 / 16.0;
                res.push((a + (p - a) * t, AbsoluteColor::mix(ca, c, t, how)));
            }
        }
        res.push((p, c));
    }
    res
}

/// A CSS gradient filling a `w` by `h` box at the origin.
pub(crate) fn gradient(g: &Gradient, style: &ComputedStyle, w: f32, h: f32) -> gfx::Gradient {
    use gfx::GradientKind as K;
    let mut transform = Affine::IDENTITY;
    // Length of the gradient line, and what 0 and `len` map to.
    enum Shape {
        Line(gfx::Point, gfx::Point),
        Circle,
        Cone(gfx::Point, f32),
    }
    let (shape, len) = match &g.kind {
        GradientKind::Linear(d) => {
            let (dx, dy) = match *d {
                LinearDirection::Angle(a) => {
                    let (s, c) = a.to_radians().sin_cos();
                    (s, -c)
                }
                LinearDirection::To(x, 0) => (x as f32, 0.0),
                LinearDirection::To(0, y) => (0.0, y as f32),
                LinearDirection::To(x, y) => {
                    let (dx, dy) = (x as f32 * h, y as f32 * w);
                    let l = dx.hypot(dy).max(1e-6);
                    (dx / l, dy / l)
                }
            };
            let len = (w * dx).abs() + (h * dy).abs();
            let (cx, cy) = (w / 2.0, h / 2.0);
            (Shape::Line(pt(cx - dx * len / 2.0, cy - dy * len / 2.0), pt(dx, dy)), len)
        }
        GradientKind::Radial { shape, position } => {
            let (px, py) = (position.x.resolve(w), position.y.resolve(h));
            let (l, r, t, b) = (px.abs(), (w - px).abs(), py.abs(), (h - py).abs());
            let (near, far) = ((l.min(r), t.min(b)), (l.max(r), t.max(b)));
            let (rx, ry) = match shape {
                RadialShape::Circle(r) => (*r, *r),
                RadialShape::Ellipse(x, y) => (x.resolve(w), y.resolve(h)),
                RadialShape::Extent { circle, extent } => {
                    let side = if matches!(extent, RadialExtent::ClosestSide | RadialExtent::ClosestCorner) { near } else { far };
                    let corner = matches!(extent, RadialExtent::ClosestCorner | RadialExtent::FarthestCorner);
                    match (circle, corner) {
                        (true, true) => {
                            let r = side.0.hypot(side.1);
                            (r, r)
                        }
                        (true, false) => {
                            let r = if *extent == RadialExtent::ClosestSide { side.0.min(side.1) } else { side.0.max(side.1) };
                            (r, r)
                        }
                        (false, true) => (side.0 * 2f32.sqrt(), side.1 * 2f32.sqrt()),
                        (false, false) => side,
                    }
                }
            };
            let (rx, ry) = (rx.max(0.01), ry.max(0.01));
            transform = Affine::translate(px, py).then(&Affine::scale(1.0, ry / rx));
            (Shape::Circle, rx)
        }
        GradientKind::Conic { from, position } => {
            (Shape::Cone(pt(position.x.resolve(w), position.y.resolve(h)), from.to_radians()), 1.0)
        }
    };
    let mut st = stops(g, style, len);
    let (mut a, mut b) = (st.first().map_or(0.0, |s| s.0), st.last().map_or(len, |s| s.0));
    let cone = matches!(shape, Shape::Cone(..));
    if cone || b - a < 1e-4 {
        if cone && g.repeating && b - a > 1e-4 {
            let base = st.clone();
            let first = (-b / (b - a)).floor() as i32;
            let last = ((1.0 - a) / (b - a)).ceil() as i32;
            st = (first..=last.min(first + 1000)).flat_map(|k| base.iter().map(move |s| (s.0 + (b - a) * k as f32, s.1))).collect();
        }
        if !cone && g.repeating {
            // Zero-length repeats show the last color.
            let l = st.pop();
            st = l.into_iter().collect();
        }
        (a, b) = (0.0, if cone { 1.0 } else { len.max(1e-3) });
    }
    if matches!(shape, Shape::Circle) && a < 0.0 {
        if g.repeating {
            let k = (-a / (b - a)).ceil();
            (a, b) = (a + k * (b - a), b + k * (b - a));
            st.iter_mut().for_each(|s| s.0 += k * (b - a));
        } else {
            a = 0.0;
        }
    }
    let k = (b - a).max(1e-6);
    let stops = st.iter().map(|s| Stop { offset: (s.0 - a) / k, color: convert::abs_color(s.1) }).collect();
    let kind = match shape {
        Shape::Line(o, d) => K::Linear { p0: pt(o.x + d.x * a, o.y + d.y * a), p1: pt(o.x + d.x * b, o.y + d.y * b) },
        Shape::Circle => K::Radial { c0: pt(0.0, 0.0), r0: a, c1: pt(0.0, 0.0), r1: b },
        Shape::Cone(c, start) => K::Conic { center: c, start },
    };
    gfx::Gradient { kind, stops, extend: if g.repeating && !cone { Extend::Repeat } else { Extend::Pad }, transform, premultiplied: true }
}

/// Fit an object with the given natural size into a box, as `object-fit` and `background-size` do.
pub(crate) fn fit(w: f32, h: f32, ratio: f32, cover: bool) -> (f32, f32) {
    if (w / h > ratio) == cover { (w, w / ratio) } else { (h * ratio, h) }
}

impl Placed {
    /// A brush for the whole layer. `None` if it has to be drawn tile by tile.
    pub fn brush(&self) -> Option<Brush> {
        if self.gap != (0.0, 0.0) {
            return None;
        }
        let t = self.tile;
        match &self.source {
            Source::Gradient(g) => {
                if self.repeat == (false, false) {
                    let mut g = (**g).clone();
                    g.transform = Affine::translate(t.x, t.y).then(&g.transform);
                    return Some(Brush::Gradient(Arc::new(g)));
                }
                Some(Brush::Pattern(Arc::new(Pattern {
                    source: PatternSource::Gradient(g.clone(), t.w, t.h),
                    transform: Affine::translate(t.x, t.y),
                    repeat_x: self.repeat.0,
                    repeat_y: self.repeat.1,
                    nearest: false,
                })))
            }
            Source::Bitmap(i) => Some(Brush::Pattern(Arc::new(Pattern {
                source: PatternSource::Image(i.clone()),
                transform: Affine::translate(t.x, t.y).then(&Affine::scale(t.w / i.w as f32, t.h / i.h as f32)),
                repeat_x: self.repeat.0,
                repeat_y: self.repeat.1,
                nearest: self.nearest,
            }))),
            Source::Svg(_) => None,
        }
    }

    /// The part of `clip` that the layer covers.
    pub fn covered(&self, clip: Rect) -> Rect {
        let mut r = clip;
        if !self.repeat.0 {
            r = r.intersect(&Rect { x: self.tile.x, w: self.tile.w, ..r });
        }
        if !self.repeat.1 {
            r = r.intersect(&Rect { y: self.tile.y, h: self.tile.h, ..r });
        }
        r
    }

    /// Every tile touching `area`.
    pub fn tiles(&self, area: Rect) -> Vec<Rect> {
        let axis = |rep: bool, pos: f32, step: f32, a: f32, b: f32| -> Vec<f32> {
            if !rep || step <= 0.01 {
                return vec![pos];
            }
            let first = pos + ((a - pos) / step).floor() * step;
            (0..2000).map(|i| first + step * i as f32).take_while(|p| *p < b).collect()
        };
        let t = self.tile;
        let xs = axis(self.repeat.0, t.x, t.w + self.gap.0, area.x, area.right());
        let ys = axis(self.repeat.1, t.y, t.h + self.gap.1, area.y, area.bottom());
        ys.iter().flat_map(|y| xs.iter().map(|x| Rect { x: *x, y: *y, ..t })).collect()
    }
}

impl Painter<'_> {
    fn source(&self, image: &Image, style: &ComputedStyle, area: Rect, size: &BackgroundSize) -> Option<(Source, f32, f32, bool)> {
        let (image, density) = image.for_screen(self.scale);
        // Natural width, height and ratio.
        let pic = match image {
            Image::Url(u) => Some(self.res.image(u)?.with_density(density)),
            Image::Gradient(_) => None,
            _ => return None,
        };
        let n = pic.as_ref().map(|p| p.natural()).unwrap_or_default();
        let mut auto = false;
        let (w, h) = match size {
            BackgroundSize::Cover | BackgroundSize::Contain => match n.ratio {
                Some(r) => fit(area.w, area.h, r, *size == BackgroundSize::Cover),
                None => (area.w, area.h),
            },
            BackgroundSize::Size(w, h) => {
                let (w, h) = (w.as_ref().map(|w| w.resolve(area.w)), h.as_ref().map(|h| h.resolve(area.h)));
                auto = w.is_none() || h.is_none();
                match (w, h, n.ratio) {
                    (Some(w), Some(h), _) => (w, h),
                    (Some(w), None, Some(r)) => (w, w / r),
                    (None, Some(h), Some(r)) => (h * r, h),
                    (Some(w), None, None) => (w, n.h.unwrap_or(area.h)),
                    (None, Some(h), None) => (n.w.unwrap_or(area.w), h),
                    (None, None, r) => match (n.w, n.h, r) {
                        (Some(w), Some(h), _) => (w, h),
                        (Some(w), None, Some(r)) => (w, w / r),
                        (None, Some(h), Some(r)) => (h * r, h),
                        (None, None, Some(r)) => fit(area.w, area.h, r, false),
                        (w, h, _) => (w.unwrap_or(area.w), h.unwrap_or(area.h)),
                    },
                }
            }
        };
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        let src = match (pic, image) {
            (Some(Picture::Bitmap { image, .. }), _) if image.w > 0 && image.h > 0 => Source::Bitmap(image),
            (Some(Picture::Svg(s)), _) => Source::Svg(s),
            (None, Image::Gradient(g)) => Source::Gradient(Arc::new(gradient(g, style, w, h))),
            _ => return None,
        };
        Some((src, w, h, auto))
    }

    pub(crate) fn place(&self, l: &Layer, style: &ComputedStyle, f: &Frame) -> Option<Placed> {
        let area = match (l.attachment, f.content, f.joined) {
            (Attachment::Fixed, ..) if !f.unfixed => Rect { x: 0.0, y: 0.0, w: self.viewport.0, h: self.viewport.1 },
            (Attachment::Local, Some(r), _) if l.origin == GeometryBox::ContentBox => inset(r, &f.padding),
            (Attachment::Local, Some(r), _) => r,
            (_, _, Some((x, w))) => Rect { x, w, ..f.area(l.origin) },
            _ => f.area(l.origin),
        };
        let (mut source, mut w, mut h, auto) = self.source(l.image, style, area, l.size)?;
        let round = |v: f32, a: f32| a / (a / v).round().max(1.0);
        let (ow, oh) = (w, h);
        if l.repeat.x == RepeatStyle::Round {
            w = round(w, area.w);
            if auto && l.repeat.y != RepeatStyle::Round {
                h *= w / ow;
            }
        }
        if l.repeat.y == RepeatStyle::Round {
            h = round(h, area.h);
            if auto && l.repeat.x != RepeatStyle::Round {
                w *= h / oh;
            }
        }
        if (w, h) != (ow, oh)
            && let Image::Gradient(g) = l.image.for_screen(self.scale).0
        {
            source = Source::Gradient(Arc::new(gradient(g, style, w, h)));
        }
        let (mut x, mut y) = (l.x.resolve(area.w - w), l.y.resolve(area.h - h));
        let mut gap = (0.0, 0.0);
        let mut repeat = (l.repeat.x != RepeatStyle::NoRepeat, l.repeat.y != RepeatStyle::NoRepeat);
        let space = |size: f32, area: f32, pos: &mut f32, gap: &mut f32, rep: &mut bool| {
            let n = (area / size + 1e-3).floor();
            if n >= 2.0 {
                *gap = (area - n * size) / (n - 1.0);
                *pos = 0.0;
            } else {
                *rep = false;
            }
        };
        if l.repeat.x == RepeatStyle::Space {
            space(w, area.w, &mut x, &mut gap.0, &mut repeat.0);
        }
        if l.repeat.y == RepeatStyle::Space {
            space(h, area.h, &mut y, &mut gap.1, &mut repeat.1);
        }
        let tile = Rect { x: area.x + x, y: area.y + y, w, h };
        // Repeating is pointless when one tile covers everything.
        if gap.0 == 0.0 && tile.x <= f.rect.x + 0.01 && tile.right() >= f.rect.right() - 0.01 {
            repeat.0 = false;
        }
        if gap.1 == 0.0 && tile.y <= f.rect.y + 0.01 && tile.bottom() >= f.rect.bottom() - 0.01 {
            repeat.1 = false;
        }
        let nearest = matches!(style.inherited.image_rendering, ImageRendering::Pixelated | ImageRendering::CrispEdges);
        Some(Placed { source, tile, repeat, gap, nearest })
    }

    /// Paint one layer inside `clip`.
    pub(crate) fn draw_placed(&mut self, p: &Placed, clip: RRect) {
        let r = p.covered(clip.rect);
        if r.is_empty() {
            return;
        }
        let whole = r == clip.rect;
        if let Source::Bitmap(i) = &p.source
            && p.repeat == (false, false)
        {
            let inside = clip.is_rect() && p.tile.x >= clip.rect.x - 0.01 && p.tile.y >= clip.rect.y - 0.01 && p.tile.right() <= clip.rect.right() + 0.01 && p.tile.bottom() <= clip.rect.bottom() + 0.01;
            if !inside {
                self.list.push_clip(clip);
            }
            let src = Rect { x: 0.0, y: 0.0, w: i.w as f32, h: i.h as f32 };
            self.list.push(Cmd::Image { image: i.clone(), src, dst: p.tile, nearest: p.nearest });
            if !inside {
                self.list.push(Cmd::PopClip);
            }
            return;
        }
        match p.brush() {
            Some(b) if whole => self.list.fill_rrect(clip, b),
            Some(b) if clip.is_rect() => self.list.fill_rect(r, b),
            Some(b) => {
                self.list.push_clip(clip);
                self.list.fill_rect(r, b);
                self.list.push(Cmd::PopClip);
            }
            None => {
                self.list.push_clip(clip);
                for t in p.tiles(clip.rect) {
                    self.draw_source(&p.source, t, p.nearest);
                }
                self.list.push(Cmd::PopClip);
            }
        }
    }

    pub(crate) fn draw_source(&mut self, s: &Source, to: Rect, nearest: bool) {
        match s {
            Source::Gradient(g) => {
                let mut g = (**g).clone();
                g.transform = Affine::translate(to.x, to.y).then(&g.transform);
                self.list.fill_rect(to, Brush::Gradient(Arc::new(g)));
            }
            Source::Bitmap(i) => {
                let src = Rect { x: 0.0, y: 0.0, w: i.w as f32, h: i.h as f32 };
                self.list.push(Cmd::Image { image: i.clone(), src, dst: to, nearest });
            }
            Source::Svg(s) => {
                self.list.push(Cmd::PushClip(gfx::ClipShape::Rect(to)));
                s.draw(&mut self.list, to, &gfx::SvgStyle::default(), self.fonts);
                self.list.push(Cmd::PopClip);
            }
        }
    }

    pub(crate) fn background(&mut self, style: &ComputedStyle, f: &Frame) {
        let bg = &style.background;
        let clip_text = |c: GeometryBox| c == GeometryBox::Text;
        if !bg.color.is_transparent() && !clip_text(bg.color_clip()) {
            let mut shape = f.shape(style, bg.color_clip());
            // Avoid the background showing through an opaque rounded border.
            let b = &style.border;
            if !shape.is_rect() && bg.color_clip() == GeometryBox::BorderBox && b.width.top >= 1.0 && b.width == Sides::all(b.width.top) && b.style == Sides::all(BorderStyle::Solid) {
                let opaque = [b.color.top, b.color.right, b.color.bottom, b.color.left].iter().all(|c| convert::color(style, *c).a == 255);
                if opaque {
                    shape = shape.inset(0.5, 0.5, 0.5, 0.5);
                }
            }
            self.list.fill_rrect(shape, convert::color(style, bg.color));
        }
        for l in bg.layers().rev() {
            if clip_text(l.clip) {
                continue;
            }
            if let Some(p) = self.place(&l, style, f) {
                let blend = blend_mode(l.blend_mode);
                if blend != gfx::BlendMode::Normal {
                    self.list.push(Cmd::PushLayer(Box::new(gfx::Layer { blend, ..Default::default() })));
                }
                // The border does not scroll.
                let clip = if l.attachment == Attachment::Local && l.clip == GeometryBox::BorderBox { GeometryBox::PaddingBox } else { l.clip };
                self.draw_placed(&p, f.shape(style, clip));
                if blend != gfx::BlendMode::Normal {
                    self.list.push(Cmd::PopLayer);
                }
            }
        }
    }

    /// Brushes of the `background-clip: text` layers, bottom to top.
    pub(crate) fn text_brushes(&self, style: &ComputedStyle, f: &Frame) -> Vec<Brush> {
        let bg = &style.background;
        let mut out = Vec::new();
        if !bg.color.is_transparent() && bg.color_clip() == GeometryBox::Text {
            out.push(Brush::Solid(convert::color(style, bg.color)));
        }
        out.extend(bg.layers().rev().filter(|l| l.clip == GeometryBox::Text).filter_map(|l| self.place(&l, style, f)?.brush()));
        out
    }

    /// Mask layers as (area, brush).
    pub(crate) fn mask(&self, style: &ComputedStyle, f: &Frame) -> Vec<(Rect, Brush)> {
        let mut out = Vec::new();
        for (l, _, _) in style.effects.mask_layers() {
            if let Some(p) = self.place(&l, style, f) {
                let clip = f.area(l.clip);
                match p.brush() {
                    Some(b) => out.push((p.covered(clip), b)),
                    None => {
                        // Rasterize so that vector masks work like bitmaps.
                        let k = self.scale;
                        let (w, h) = ((p.tile.w * k).ceil().max(1.0) as u32, (p.tile.h * k).ceil().max(1.0) as u32);
                        if w > 4096 || h > 4096 {
                            continue;
                        }
                        let Source::Svg(s) = &p.source else { continue };
                        let mut dl = gfx::DisplayList::new();
                        s.draw(&mut dl, Rect { x: 0.0, y: 0.0, w: p.tile.w, h: p.tile.h }, &gfx::SvgStyle::default(), self.fonts);
                        let mut c = gfx::Canvas::new(w, h);
                        gfx::render(&dl, &mut c, k, None);
                        let q = Placed { source: Source::Bitmap(Arc::new(gfx::Image::from_premul(w, h, c.data))), gap: (0.0, 0.0), ..p };
                        if let Some(b) = q.brush() {
                            out.push((q.covered(clip), b));
                        }
                    }
                }
            } else {
                // A mask image that is missing hides the element.
                out.push((Rect::default(), Brush::Solid(gfx::Color::BLACK)));
            }
        }
        out
    }

    /// `border-image`. Returns false if there is none to paint.
    pub(crate) fn border_image(&mut self, style: &ComputedStyle, f: &Frame) -> bool {
        let b = &style.border;
        if b.image_source == Image::None {
            return false;
        }
        let bw = [f.border.top, f.border.right, f.border.bottom, f.border.left];
        let len = |l: &BorderImageLength, unit: f32, basis: f32, auto: f32| match l {
            BorderImageLength::Auto => auto,
            BorderImageLength::Number(n) => n * unit,
            BorderImageLength::Length(l) => l.resolve(basis),
        };
        let o = &b.image_outset;
        let out = [len(&o.top, bw[0], 0.0, 0.0), len(&o.right, bw[1], 0.0, 0.0), len(&o.bottom, bw[2], 0.0, 0.0), len(&o.left, bw[3], 0.0, 0.0)];
        let a = Rect::from_edges(f.rect.x - out[3], f.rect.y - out[0], f.rect.right() + out[1], f.rect.bottom() + out[2]);
        let Some((src, w, h, _)) = self.source(&b.image_source, style, a, &BackgroundSize::Size(None, None)) else { return false };
        let s = &b.image_slice.sides;
        let sl = [len(&s.top, 1.0, h, 0.0), len(&s.right, 1.0, w, 0.0), len(&s.bottom, 1.0, h, 0.0), len(&s.left, 1.0, w, 0.0)];
        let iw = &b.image_width;
        let mut wd = [len(&iw.top, bw[0], a.h, sl[0]), len(&iw.right, bw[1], a.w, sl[1]), len(&iw.bottom, bw[2], a.h, sl[2]), len(&iw.left, bw[3], a.w, sl[3])];
        let k = (a.w / (wd[1] + wd[3]).max(1e-3)).min(a.h / (wd[0] + wd[2]).max(1e-3)).min(1.0);
        wd.iter_mut().for_each(|v| *v *= k);
        // Slices may not overlap for the middle to have a size.
        let cut = |a: f32, b: f32, n: f32| (a.min(n), n - b.min(n));
        let (sx0, sx1) = cut(sl[3], sl[1], w);
        let (sy0, sy1) = cut(sl[0], sl[2], h);
        let xs = [(0.0, sx0, a.x, a.x + wd[3]), (sx0, sx1, a.x + wd[3], a.right() - wd[1]), (sx1, w, a.right() - wd[1], a.right())];
        let ys = [(0.0, sy0, a.y, a.y + wd[0]), (sy0, sy1, a.y + wd[0], a.bottom() - wd[2]), (sy1, h, a.bottom() - wd[2], a.bottom())];
        for (j, y) in ys.iter().enumerate() {
            for (i, x) in xs.iter().enumerate() {
                if i == 1 && j == 1 && !b.image_slice.fill || x.1 - x.0 <= 0.0 || y.1 - y.0 <= 0.0 || x.3 - x.2 <= 0.0 || y.3 - y.2 <= 0.0 {
                    continue;
                }
                let dst = Rect::from_edges(x.2, y.2, x.3, y.3);
                // Size of one tile along each axis.
                let (mut tw, mut th) = (dst.w, dst.h);
                let count = |mode: BorderImageRepeatStyle, natural: f32, len: f32| match mode {
                    BorderImageRepeatStyle::Stretch => len,
                    _ => len / (len / natural.max(1.0)).round().max(1.0),
                };
                if i == 1 {
                    let scale = if j == 1 { 1.0 } else { dst.h / (y.1 - y.0) };
                    tw = count(b.image_repeat.0, (x.1 - x.0) * scale, dst.w);
                }
                if j == 1 {
                    let scale = if i == 1 { 1.0 } else { dst.w / (x.1 - x.0) };
                    th = count(b.image_repeat.1, (y.1 - y.0) * scale, dst.h);
                }
                self.list.push(Cmd::PushClip(gfx::ClipShape::Rect(dst)));
                let (kx, ky) = (tw / (x.1 - x.0), th / (y.1 - y.0));
                let mut ty = dst.y;
                while ty < dst.bottom() - 0.01 {
                    let mut tx = dst.x;
                    while tx < dst.right() - 0.01 {
                        self.list.push(Cmd::PushTransform(Affine { a: kx, b: 0.0, c: 0.0, d: ky, e: tx - x.0 * kx, f: ty - y.0 * ky }));
                        self.draw_source(&src, Rect { x: 0.0, y: 0.0, w, h }, false);
                        self.list.push(Cmd::PopTransform);
                        tx += tw;
                    }
                    ty += th;
                }
                self.list.push(Cmd::PopClip);
            }
        }
        true
    }
}

pub(crate) fn blend_mode(b: BlendMode) -> gfx::BlendMode {
    gfx::BlendMode::parse(b.name()).unwrap_or_default()
}
