//! Brushes (what users describe) and shaders (what the renderer evaluates per row).

use crate::geom::{Affine, Color, Point, pt};
use crate::image::Image;
use crate::pixel;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Extend {
    #[default]
    Pad,
    Repeat,
    Reflect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stop {
    pub offset: f32,
    pub color: Color,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GradientKind {
    Linear { p0: Point, p1: Point },
    /// Two circles, as in canvas. CSS uses `r0 == 0` and equal centers.
    Radial { c0: Point, r0: f32, c1: Point, r1: f32 },
    /// Clockwise from `start` radians, where 0 points up.
    Conic { center: Point, start: f32 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub kind: GradientKind,
    /// Sorted by offset.
    pub stops: Vec<Stop>,
    pub extend: Extend,
    /// Gradient space to user space.
    pub transform: Affine,
    /// CSS interpolates premultiplied colors; canvas and SVG do not.
    pub premultiplied: bool,
}

impl Gradient {
    pub fn new(kind: GradientKind, stops: Vec<Stop>) -> Self {
        Self { kind, stops, extend: Extend::Pad, transform: Affine::IDENTITY, premultiplied: true }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PatternSource {
    Image(Arc<Image>),
    /// A gradient painted into a `w` by `h` tile.
    Gradient(Arc<Gradient>, f32, f32),
}

/// A repeated tile. The tile covers `0,0,w,h` in pattern space.
#[derive(Clone, Debug, PartialEq)]
pub struct Pattern {
    pub source: PatternSource,
    pub transform: Affine,
    pub repeat_x: bool,
    pub repeat_y: bool,
    pub nearest: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Brush {
    Solid(Color),
    Gradient(Arc<Gradient>),
    Pattern(Arc<Pattern>),
}

impl From<Color> for Brush {
    fn from(c: Color) -> Self {
        Brush::Solid(c)
    }
}

impl Brush {
    pub fn is_transparent(&self) -> bool {
        match self {
            Brush::Solid(c) => c.a == 0,
            Brush::Gradient(g) => g.stops.iter().all(|s| s.color.a == 0),
            Brush::Pattern(_) => false,
        }
    }
}

pub(crate) enum Shader {
    Solid(u32),
    Gradient(GradientShader),
    Image(ImageShader),
}

pub(crate) struct GradientShader {
    kind: GradientKind,
    inv: Affine,
    stops: Vec<(f32, [f32; 4])>,
    extend: Extend,
    premul: bool,
}

pub(crate) struct ImageShader {
    pub img: Arc<Image>,
    /// Device space to image pixels.
    pub inv: Affine,
    pub repeat: (bool, bool),
    pub nearest: bool,
    /// Outside the image: clamp to the edge, or transparent.
    pub clamp: bool,
    pub alpha: u32,
}

impl Shader {
    /// `ctm` maps user space to device space.
    pub fn new(brush: &Brush, ctm: &Affine, alpha: f32) -> Shader {
        match brush {
            Brush::Solid(c) => Shader::Solid(c.mul_alpha(alpha).premul()),
            Brush::Gradient(g) => GradientShader::build(g, ctm, alpha),
            Brush::Pattern(p) => {
                let m = ctm.then(&p.transform);
                match &p.source {
                    PatternSource::Image(img) => {
                        Shader::image(img, &m, (p.repeat_x, p.repeat_y), p.nearest, false, alpha)
                    }
                    PatternSource::Gradient(g, w, h) => {
                        // Render one tile at device resolution, then repeat it.
                        let sx = m.a.hypot(m.b);
                        let sy = m.c.hypot(m.d);
                        let tw = ((w * sx).round() as i32).clamp(1, 4096);
                        let th = ((h * sy).round() as i32).clamp(1, 4096);
                        let (kx, ky) = (tw as f32 / w, th as f32 / h);
                        let sh = GradientShader::build(g, &Affine::scale(kx, ky), 1.0);
                        let mut data = vec![0u32; (tw * th) as usize];
                        for (y, row) in data.chunks_exact_mut(tw as usize).enumerate() {
                            sh.row(0, y as i32, row);
                        }
                        let img = Arc::new(Image::from_premul(tw as u32, th as u32, data));
                        // Snap translation so tiles stay crisp.
                        let mut t = m.then(&Affine::scale(1.0 / kx, 1.0 / ky));
                        if (t.a - 1.0).abs() < 0.05 && (t.d - 1.0).abs() < 0.05 && t.b == 0.0 && t.c == 0.0 {
                            t = Affine::translate(t.e.round(), t.f.round());
                        }
                        Shader::image(&img, &t, (p.repeat_x, p.repeat_y), false, false, alpha)
                    }
                }
            }
        }
    }

    /// `m` maps image pixels to device space.
    pub fn image(
        img: &Arc<Image>,
        m: &Affine,
        repeat: (bool, bool),
        nearest: bool,
        clamp: bool,
        alpha: f32,
    ) -> Shader {
        if img.w == 0 || img.h == 0 {
            return Shader::Solid(0);
        }
        let mut img = img.clone();
        let mut m = *m;
        let (sx, sy) = (m.a.hypot(m.b), m.c.hypot(m.d));
        if !nearest && (sx < 0.99 || sy < 0.99) {
            // Shrink first so that bilinear sampling does not alias.
            let nw = ((img.w as f32 * sx.min(1.0)).round() as u32).max(1);
            let nh = ((img.h as f32 * sy.min(1.0)).round() as u32).max(1);
            m = m.then(&Affine::scale(img.w as f32 / nw as f32, img.h as f32 / nh as f32));
            img = img.resized(nw, nh);
        }
        let Some(inv) = m.invert() else { return Shader::Solid(0) };
        let alpha = (alpha.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        Shader::Image(ImageShader { img, inv, repeat, nearest, clamp, alpha })
    }

    pub fn row(&self, x: i32, y: i32, out: &mut [u32]) {
        match self {
            Shader::Solid(c) => out.fill(*c),
            Shader::Gradient(g) => g.row(x, y, out),
            Shader::Image(i) => i.row(x, y, out),
        }
    }
}

impl GradientShader {
    fn build(g: &Gradient, ctm: &Affine, alpha: f32) -> Shader {
        let solid = |s: Option<&Stop>| Shader::Solid(s.map_or(0, |s| s.color.mul_alpha(alpha).premul()));
        let degenerate = match g.kind {
            GradientKind::Linear { p0, p1 } => p0 == p1,
            GradientKind::Radial { c0, r0, c1, r1 } => c0 == c1 && r0 == r1,
            GradientKind::Conic { .. } => false,
        };
        if degenerate || g.stops.len() < 2 {
            return solid(g.stops.last());
        }
        let Some(inv) = ctm.then(&g.transform).invert() else { return solid(g.stops.last()) };
        let mut last = f32::MIN;
        let stops = g
            .stops
            .iter()
            .map(|s| {
                last = last.max(s.offset);
                let a = s.color.a as f32 * alpha.clamp(0.0, 1.0);
                let k = if g.premultiplied { a / 255.0 } else { 1.0 };
                (last, [s.color.r as f32 * k, s.color.g as f32 * k, s.color.b as f32 * k, a])
            })
            .collect();
        Shader::Gradient(GradientShader { kind: g.kind, inv, stops, extend: g.extend, premul: g.premultiplied })
    }

    fn color(&self, mut t: f32, seg: &mut usize) -> u32 {
        let s = &self.stops;
        let (first, last) = (s[0].0, s[s.len() - 1].0);
        if self.extend != Extend::Pad {
            let len = last - first;
            if len <= 0.0 {
                t = last;
            } else if self.extend == Extend::Repeat {
                t = first + (t - first).rem_euclid(len);
            } else {
                let m = (t - first).rem_euclid(2.0 * len);
                t = first + if m > len { 2.0 * len - m } else { m };
            }
        }
        // Consecutive pixels nearly always share a segment.
        if !(*seg > 0 && *seg < s.len() && t >= s[*seg - 1].0 && t < s[*seg].0) {
            *seg = s.partition_point(|p| p.0 <= t);
        }
        let c = if *seg == 0 {
            s[0].1
        } else if *seg == s.len() {
            s[s.len() - 1].1
        } else {
            let (o0, a) = &s[*seg - 1];
            let (o1, b) = &s[*seg];
            let k = (t - o0) / (o1 - o0);
            std::array::from_fn(|i| a[i] + (b[i] - a[i]) * k)
        };
        let k = if self.premul { 1.0 } else { c[3] / 255.0 };
        let q = |v: f32| (v + 0.5) as u32;
        q(c[0] * k) | q(c[1] * k) << 8 | q(c[2] * k) << 16 | q(c[3]) << 24
    }

    fn row(&self, x: i32, y: i32, out: &mut [u32]) {
        let p = self.inv.apply(x as f32 + 0.5, y as f32 + 0.5);
        let (dx, dy) = (self.inv.a, self.inv.b);
        let mut seg = 0;
        match self.kind {
            GradientKind::Linear { p0, p1 } => {
                let (vx, vy) = (p1.x - p0.x, p1.y - p0.y);
                let k = 1.0 / (vx * vx + vy * vy);
                let t0 = ((p.x - p0.x) * vx + (p.y - p0.y) * vy) * k;
                let dt = (dx * vx + dy * vy) * k;
                if (dt * out.len() as f32).abs() < 1e-4 {
                    out.fill(self.color(t0, &mut seg));
                    return;
                }
                for (i, o) in out.iter_mut().enumerate() {
                    *o = self.color(t0 + dt * i as f32, &mut seg);
                }
            }
            GradientKind::Radial { c0, r0, c1, r1 } if c0 == c1 => {
                let k = 1.0 / (r1 - r0);
                for (i, o) in out.iter_mut().enumerate() {
                    let (x, y) = (p.x + dx * i as f32 - c0.x, p.y + dy * i as f32 - c0.y);
                    *o = self.color(((x * x + y * y).sqrt() - r0) * k, &mut seg);
                }
            }
            GradientKind::Radial { c0, r0, c1, r1 } => {
                // Largest t whose interpolated circle passes through the point.
                let (cx, cy, dr) = (c1.x - c0.x, c1.y - c0.y, r1 - r0);
                let a = cx * cx + cy * cy - dr * dr;
                for (i, o) in out.iter_mut().enumerate() {
                    let (x, y) = (p.x + dx * i as f32 - c0.x, p.y + dy * i as f32 - c0.y);
                    let b = x * cx + y * cy + r0 * dr;
                    let c = x * x + y * y - r0 * r0;
                    let ok = |t: f32| r0 + t * dr >= 0.0;
                    let t = if a.abs() < 1e-6 {
                        Some(c / (2.0 * b)).filter(|&t| b != 0.0 && ok(t))
                    } else {
                        let disc = b * b - a * c;
                        (disc >= 0.0)
                            .then(|| {
                                let s = disc.sqrt();
                                let (t1, t2) = ((b + s) / a, (b - s) / a);
                                let (hi, lo) = (t1.max(t2), t1.min(t2));
                                if ok(hi) { Some(hi) } else { Some(lo).filter(|&t| ok(t)) }
                            })
                            .flatten()
                    };
                    *o = t.map_or(0, |t| self.color(t, &mut seg));
                }
            }
            GradientKind::Conic { center, start } => {
                let tau = std::f32::consts::TAU;
                for (i, o) in out.iter_mut().enumerate() {
                    let (x, y) = (p.x + dx * i as f32 - center.x, p.y + dy * i as f32 - center.y);
                    let t = (x.atan2(-y) - start).rem_euclid(tau) / tau;
                    *o = self.color(t, &mut seg);
                }
            }
        }
    }
}

impl ImageShader {
    fn row(&self, x: i32, y: i32, out: &mut [u32]) {
        let (w, h) = (self.img.w as i32, self.img.h as i32);
        let m = &self.inv;
        let is_int = |v: f32| (v - v.round()).abs() < 1e-3;
        if m.a == 1.0 && m.d == 1.0 && m.b == 0.0 && m.c == 0.0 && is_int(m.e) && is_int(m.f) {
            self.row_exact(x + m.e.round() as i32, y + m.f.round() as i32, out);
        } else {
            let p = m.apply(x as f32 + 0.5, y as f32 + 0.5);
            let wrap = |v: i32, n: i32, rep: bool| {
                if (0..n).contains(&v) {
                    Some(v)
                } else if rep {
                    Some(v.rem_euclid(n))
                } else if self.clamp {
                    Some(v.clamp(0, n - 1))
                } else {
                    None
                }
            };
            let at = |x: i32, y: i32| match (wrap(x, w, self.repeat.0), wrap(y, h, self.repeat.1)) {
                (Some(x), Some(y)) => self.img.px(x, y),
                _ => 0,
            };
            for (i, o) in out.iter_mut().enumerate() {
                let (sx, sy) = (p.x + m.a * i as f32, p.y + m.b * i as f32);
                if self.nearest {
                    *o = at(sx.floor() as i32, sy.floor() as i32);
                    continue;
                }
                let (sx, sy) = (sx - 0.5, sy - 0.5);
                let (fx, fy) = (sx.floor(), sy.floor());
                let (ix, iy) = (fx as i32, fy as i32);
                let (u, v) = (((sx - fx) * 256.0) as u32, ((sy - fy) * 256.0) as u32);
                *o = bilerp(at(ix, iy), at(ix + 1, iy), at(ix, iy + 1), at(ix + 1, iy + 1), u, v);
            }
        }
        if self.alpha < 255 {
            out.iter_mut().for_each(|p| *p = pixel::scale(*p, self.alpha));
        }
    }

    /// Unscaled copy starting at image position `x, y`.
    fn row_exact(&self, x: i32, y: i32, out: &mut [u32]) {
        let (w, h) = (self.img.w as i32, self.img.h as i32);
        let y = match (self.repeat.1, self.clamp) {
            (true, _) => y.rem_euclid(h),
            (_, true) => y.clamp(0, h - 1),
            _ if (0..h).contains(&y) => y,
            _ => return out.fill(0),
        };
        let src = &self.img.data[(y * w) as usize..][..w as usize];
        if self.repeat.0 {
            let mut i = 0;
            let mut sx = x.rem_euclid(w) as usize;
            while i < out.len() {
                let n = (src.len() - sx).min(out.len() - i);
                out[i..i + n].copy_from_slice(&src[sx..sx + n]);
                i += n;
                sx = 0;
            }
            return;
        }
        let n = out.len() as i32;
        let a = (-x).clamp(0, n);
        let b = (w - x).clamp(a, n);
        let (l, r) = if self.clamp { (src[0], src[w as usize - 1]) } else { (0, 0) };
        out[..a as usize].fill(l);
        out[b as usize..].fill(r);
        if a < b {
            out[a as usize..b as usize].copy_from_slice(&src[(x + a) as usize..(x + b) as usize]);
        }
    }
}

#[inline(always)]
fn bilerp(a: u32, b: u32, c: u32, d: u32, u: u32, v: u32) -> u32 {
    let mix = |p: u32, q: u32, t: u32| {
        let rb = ((p & 0x00ff_00ff) * (256 - t) + (q & 0x00ff_00ff) * t) >> 8 & 0x00ff_00ff;
        let ag = ((p >> 8 & 0x00ff_00ff) * (256 - t) + (q >> 8 & 0x00ff_00ff) * t) & 0xff00_ff00;
        rb | ag
    };
    mix(mix(a, b, u), mix(c, d, u), v)
}

/// Center of a rect, handy for gradients.
pub fn center(r: &crate::Rect) -> Point {
    pt(r.x + r.w / 2.0, r.y + r.h / 2.0)
}
