//! Exact-area scanline rasterizer for filled paths, plus a direct one for rounded rects.
//! Both hand coverage to a [`Sink`] row by row so no full-size mask is ever needed.

use crate::geom::{Affine, IRect, RRect};
use tiny_skia_path::{Path, PathSegment};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FillRule {
    #[default]
    NonZero,
    EvenOdd,
}

/// Receives coverage for one row at a time.
pub trait Sink {
    fn cov(&mut self, y: i32, x: i32, cov: &[u8]);
    fn solid(&mut self, y: i32, x0: i32, x1: i32, alpha: u8);
}

struct Line {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    dir: f32,
}

/// Collects flattened, device-space edges.
#[derive(Default)]
pub struct Edges {
    lines: Vec<Line>,
    bounds: Option<[f32; 4]>,
    cur: (f32, f32),
    start: (f32, f32),
}

impl Edges {
    pub fn move_to(&mut self, x: f32, y: f32) {
        self.close();
        self.cur = (x, y);
        self.start = (x, y);
    }
    pub fn close(&mut self) {
        let s = self.start;
        self.line_to(s.0, s.1);
    }
    pub fn line_to(&mut self, x: f32, y: f32) {
        let (px, py) = self.cur;
        self.cur = (x, y);
        if !(x.is_finite() && y.is_finite() && px.is_finite() && py.is_finite()) || (px == x && py == y) {
            return;
        }
        let b = self.bounds.get_or_insert([px, py, px, py]);
        *b = [b[0].min(px).min(x), b[1].min(py).min(y), b[2].max(px).max(x), b[3].max(py).max(y)];
        if py < y {
            self.lines.push(Line { x0: px, y0: py, x1: x, y1: y, dir: 1.0 });
        } else if py > y {
            self.lines.push(Line { x0: x, y0: y, x1: px, y1: py, dir: -1.0 });
        }
    }
    pub fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let (px, py) = self.cur;
        let dev = ((px - 2.0 * cx + x).powi(2) + (py - 2.0 * cy + y).powi(2)).sqrt();
        let n = ((dev / (4.0 * 0.025)).sqrt().ceil()).clamp(1.0, 64.0) as i32;
        for i in 1..n {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            let (a, b, c) = (u * u, 2.0 * u * t, t * t);
            self.line_to(a * px + b * cx + c * x, a * py + b * cy + c * y);
        }
        self.line_to(x, y);
    }
    pub fn cubic_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        let (px, py) = self.cur;
        let d1 = (px - 2.0 * ax + bx).powi(2) + (py - 2.0 * ay + by).powi(2);
        let d2 = (ax - 2.0 * bx + x).powi(2) + (ay - 2.0 * by + y).powi(2);
        let dev = d1.max(d2).sqrt();
        let n = ((0.75 * dev / 0.025).sqrt().ceil()).clamp(1.0, 128.0) as i32;
        for i in 1..n {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            self.line_to(a * px + b * ax + c * bx + d * x, a * py + b * ay + c * by + d * y);
        }
        self.line_to(x, y);
    }
    pub fn add_path(&mut self, path: &Path, ts: &Affine) {
        for seg in path.segments() {
            let m = |p: tiny_skia_path::Point| ts.apply(p.x, p.y);
            match seg {
                PathSegment::MoveTo(p) => {
                    let p = m(p);
                    self.move_to(p.x, p.y)
                }
                PathSegment::LineTo(p) => {
                    let p = m(p);
                    self.line_to(p.x, p.y)
                }
                PathSegment::QuadTo(c, p) => {
                    let (c, p) = (m(c), m(p));
                    self.quad_to(c.x, c.y, p.x, p.y)
                }
                PathSegment::CubicTo(a, b, p) => {
                    let (a, b, p) = (m(a), m(b), m(p));
                    self.cubic_to(a.x, a.y, b.x, b.y, p.x, p.y)
                }
                PathSegment::Close => self.close(),
            }
        }
        self.close();
    }

    /// Integer bounds of everything added so far.
    pub fn bounds(&self) -> IRect {
        match self.bounds {
            // Clamp so that absurd coordinates cannot overflow the integer math.
            Some(b) => {
                let c = |v: f32| v.clamp(-1e8, 1e8);
                IRect::new(
                    c(b[0]).floor() as i32,
                    c(b[1]).floor() as i32,
                    c(b[2]).ceil() as i32,
                    c(b[3]).ceil() as i32,
                )
            }
            None => IRect::default(),
        }
    }

    /// Rasterizes into `sink`, limited to `clip`.
    pub fn fill(&mut self, clip: IRect, rule: FillRule, sink: &mut dyn Sink) {
        self.close();
        let r = self.bounds().intersect(&clip);
        if r.is_empty() {
            return;
        }
        let w = r.w() as usize;
        self.lines.retain(|l| l.y1 > r.y0 as f32 && l.y0 < r.y1 as f32);
        self.lines.sort_unstable_by(|a, b| a.y0.total_cmp(&b.y0));
        let mut acc = vec![0f32; w + 2];
        let mut cov = vec![0u8; w];
        let mut active: Vec<usize> = Vec::new();
        let mut next = 0;
        for y in r.y0..r.y1 {
            let (top, bot) = (y as f32, (y + 1) as f32);
            while next < self.lines.len() && self.lines[next].y0 < bot {
                active.push(next);
                next += 1;
            }
            active.retain(|&i| self.lines[i].y1 > top);
            if active.is_empty() {
                continue;
            }
            let (mut lo, mut hi) = (w, 0usize);
            for &i in &active {
                let l = &self.lines[i];
                let slope = (l.x1 - l.x0) / (l.y1 - l.y0);
                let ya = l.y0.max(top);
                let yb = l.y1.min(bot);
                if yb <= ya {
                    continue;
                }
                let at = |y: f32| l.x0 + (y - l.y0) * slope - r.x0 as f32;
                let xa = if l.y0 >= top { l.x0 - r.x0 as f32 } else { at(ya) };
                let xb = if l.y1 <= bot { l.x1 - r.x0 as f32 } else { at(yb) };
                accumulate(&mut acc, w, xa, xb, (yb - ya) * l.dir, &mut lo, &mut hi);
            }
            if lo >= w {
                acc.fill(0.0);
                continue;
            }
            // Past `hi` the winding is zero, because paths are always closed.
            let hi = (hi + 1).min(w);
            let mut sum = 0.0;
            for i in lo..hi {
                sum += acc[i];
                acc[i] = 0.0;
                let c = match rule {
                    FillRule::NonZero => sum.abs().min(1.0),
                    FillRule::EvenOdd => {
                        let m = sum.abs() % 2.0;
                        if m > 1.0 { 2.0 - m } else { m }
                    }
                };
                cov[i] = (c * 255.0 + 0.5) as u8;
            }
            acc[hi..].fill(0.0);
            // Emit long opaque stretches as solid runs.
            let row = &cov[lo..hi];
            let mut s = 0;
            while s < row.len() {
                let c = row[s];
                let mut e = s + 1;
                if c == 255 || c == 0 {
                    while e < row.len() && row[e] == c {
                        e += 1;
                    }
                    if c == 255 {
                        sink.solid(y, r.x0 + (lo + s) as i32, r.x0 + (lo + e) as i32, 255);
                    }
                } else {
                    while e < row.len() && row[e] != 0 && !(row[e] == 255 && row.get(e + 8) == Some(&255)) {
                        e += 1;
                    }
                    sink.cov(y, r.x0 + (lo + s) as i32, &row[s..e]);
                }
                s = e;
            }
        }
    }
}

/// Adds one edge piece, contained in a single row, to the signed-area accumulator.
#[inline]
fn accumulate(acc: &mut [f32], w: usize, xa: f32, xb: f32, d: f32, lo: &mut usize, hi: &mut usize) {
    let (x0, x1) = if xa < xb { (xa, xb) } else { (xb, xa) };
    let wf = w as f32;
    if x1 <= 0.0 {
        acc[0] += d;
        *lo = 0;
        return;
    }
    if x0 >= wf {
        // Entirely to the right: nothing visible, but remember the row extends to the edge.
        *hi = w;
        return;
    }
    if x0 < 0.0 || x1 > wf {
        let len = x1 - x0;
        let left = if x0 < 0.0 { -x0 / len } else { 0.0 };
        let right = if x1 > wf { (x1 - wf) / len } else { 0.0 };
        if left > 0.0 {
            acc[0] += d * left;
            *lo = 0;
        }
        if right > 0.0 {
            *hi = w;
        }
        let mid = 1.0 - left - right;
        if mid > 0.0 {
            accumulate(acc, w, x0.max(0.0), x1.min(wf), d * mid, lo, hi);
        }
        return;
    }
    let i0 = x0 as usize;
    let i1 = (x1.ceil() as usize).max(i0 + 1);
    *lo = (*lo).min(i0);
    *hi = (*hi).max(i1);
    if i1 == i0 + 1 {
        let m = 0.5 * (x0 + x1) - i0 as f32;
        acc[i0] += d * (1.0 - m);
        acc[i0 + 1] += d * m;
    } else {
        let s = 1.0 / (x1 - x0);
        let f0 = 1.0 - (x0 - i0 as f32);
        let a0 = 0.5 * s * f0 * f0;
        let f1 = x1 - (i1 - 1) as f32;
        let am = 0.5 * s * f1 * f1;
        acc[i0] += d * a0;
        if i1 == i0 + 2 {
            acc[i0 + 1] += d * (1.0 - a0 - am);
        } else {
            let a1 = s * (f0 + 0.5);
            acc[i0 + 1] += d * (a1 - a0);
            for v in &mut acc[i0 + 2..i1 - 1] {
                *v += d * s;
            }
            let a2 = a1 + (i1 - i0 - 3) as f32 * s;
            acc[i1 - 1] += d * (1.0 - a2 - am);
        }
        acc[i1] += d * am;
    }
}

/// An alpha mask positioned in device space.
#[derive(Clone, Debug, Default)]
pub struct Mask {
    pub rect: IRect,
    pub data: Vec<u8>,
}

impl Mask {
    pub fn new(rect: IRect) -> Self {
        Self { rect, data: vec![0; rect.w() as usize * rect.h() as usize] }
    }
    pub fn row(&self, y: i32) -> &[u8] {
        let w = self.rect.w() as usize;
        let i = (y - self.rect.y0) as usize * w;
        &self.data[i..i + w]
    }
}

impl Sink for Mask {
    fn cov(&mut self, y: i32, x: i32, cov: &[u8]) {
        let i = (y - self.rect.y0) as usize * self.rect.w() as usize + (x - self.rect.x0) as usize;
        self.data[i..i + cov.len()].copy_from_slice(cov);
    }
    fn solid(&mut self, y: i32, x0: i32, x1: i32, alpha: u8) {
        let i = (y - self.rect.y0) as usize * self.rect.w() as usize;
        let o = self.rect.x0;
        self.data[i + (x0 - o) as usize..i + (x1 - o) as usize].fill(alpha);
    }
}

/// One row of a rounded rect: anti-aliased ends around a constant middle.
#[derive(Default)]
pub struct RRow {
    pub x0: i32,
    pub left: Vec<u8>,
    /// Constant-coverage run.
    pub m0: i32,
    pub m1: i32,
    pub mid: u8,
    pub right: Vec<u8>,
}

impl RRow {
    pub fn x1(&self) -> i32 {
        self.m1 + self.right.len() as i32
    }
    pub fn at(&self, x: i32) -> u8 {
        if x < self.x0 || x >= self.x1() {
            0
        } else if x < self.m0 {
            self.left[(x - self.x0) as usize]
        } else if x < self.m1 {
            self.mid
        } else {
            self.right[(x - self.m1) as usize]
        }
    }
    pub fn emit(&self, y: i32, clip: &IRect, sink: &mut dyn Sink) {
        let mut part = |x: i32, c: &[u8]| {
            let a = (clip.x0 - x).clamp(0, c.len() as i32) as usize;
            let b = (clip.x1 - x).clamp(0, c.len() as i32) as usize;
            if a < b {
                sink.cov(y, x + a as i32, &c[a..b]);
            }
        };
        part(self.x0, &self.left);
        part(self.m1, &self.right);
        let (a, b) = (self.m0.max(clip.x0), self.m1.min(clip.x1));
        if a < b && self.mid > 0 {
            sink.solid(y, a, b, self.mid);
        }
    }
}

const SUB: usize = 8;
/// No canvas reaches beyond this, so absurdly large shapes need no detail there.
const FAR: (i32, i32) = (-2048, 32768);

/// Computes coverage of a device-space rounded rect in row `y`. Returns false if the row is empty.
pub fn rrect_row(rr: &RRect, y: i32, out: &mut RRow) -> bool {
    let r = &rr.rect;
    let (top, bot) = (r.y.max(y as f32), r.bottom().min((y + 1) as f32));
    out.left.clear();
    out.right.clear();
    (out.x0, out.m0, out.m1, out.mid) = (0, 0, 0, 0);
    if bot <= top || r.w <= 0.0 {
        return false;
    }
    let [tl, tr, br, bl] = rr.radii.0;
    let curved = top < r.y + tl.1.max(tr.1) || bot > r.bottom() - bl.1.max(br.1);
    let n = if curved { SUB } else { 1 };
    let step = (bot - top) / n as f32;
    let mut l = [0f32; SUB];
    let mut rt = [0f32; SUB];
    for i in 0..n {
        let sy = top + (i as f32 + 0.5) * step;
        let inset = |c0: (f32, f32), c1: (f32, f32)| {
            let (c, dy) = if sy < r.y + c0.1 {
                (c0, r.y + c0.1 - sy)
            } else if sy > r.bottom() - c1.1 {
                (c1, sy - (r.bottom() - c1.1))
            } else {
                return 0.0;
            };
            let t = dy / c.1;
            c.0 * (1.0 - (1.0 - t * t).max(0.0).sqrt())
        };
        l[i] = r.x + inset(tl, bl);
        rt[i] = r.right() - inset(tr, br);
    }
    let (l, rt) = (&l[..n], &rt[..n]);
    let min = |s: &[f32]| s.iter().copied().fold(f32::MAX, f32::min);
    let max = |s: &[f32]| s.iter().copied().fold(f32::MIN, f32::max);
    let x0 = min(l).floor() as i32;
    let x1 = max(rt).ceil() as i32;
    let m0 = max(l).ceil() as i32;
    let m1 = min(rt).floor() as i32;
    let k = 255.0 * step;
    if x1 <= FAR.0 || x0 >= FAR.1 {
        return false;
    }
    let (x0, x1) = (x0.max(FAR.0), x1.min(FAR.1));
    let (m0, m1) = (m0.max(x0), m1.min(x1));
    out.x0 = x0;
    let cell = |x: i32| {
        let xf = x as f32;
        let mut a = 0.0;
        for i in 0..n {
            a += (rt[i].min(xf + 1.0) - l[i].max(xf)).max(0.0);
        }
        (a * k + 0.5).min(255.0) as u8
    };
    if m0 >= m1 {
        // Narrow: everything is partial.
        out.left.extend((x0..x1).map(cell));
        (out.m0, out.m1) = (x1, x1);
        return true;
    }
    out.left.extend((x0..m0).map(cell));
    out.right.extend((m1..x1).map(cell));
    (out.m0, out.m1) = (m0, m1);
    out.mid = ((bot - top) * 255.0 + 0.5) as u8;
    true
}

pub fn fill_rrect(rr: &RRect, clip: &IRect, sink: &mut dyn Sink) {
    let b = rr.rect.round_out().intersect(clip);
    let mut row = RRow::default();
    for y in b.y0..b.y1 {
        if rrect_row(rr, y, &mut row) {
            row.emit(y, clip, sink);
        }
    }
}

/// Fills the area between two nested rounded rects.
pub fn fill_ring(outer: &RRect, inner: &RRect, clip: &IRect, sink: &mut dyn Sink) {
    let b = outer.rect.round_out().intersect(clip);
    let (mut o, mut i) = (RRow::default(), RRow::default());
    let mut buf = Vec::new();
    for y in b.y0..b.y1 {
        if !rrect_row(outer, y, &mut o) {
            continue;
        }
        if !rrect_row(inner, y, &mut i) {
            o.emit(y, clip, sink);
            continue;
        }
        // The hole's constant run is skipped only when it is fully open.
        let (h0, h1) = if i.mid == 255 && o.mid == 255 && i.m1 > i.m0 { (i.m0, i.m1) } else { (o.x1(), o.x1()) };
        for (a, b) in [(o.x0, h0), (h1, o.x1())] {
            let (a, b) = (a.max(clip.x0), b.min(clip.x1));
            if a >= b {
                continue;
            }
            // Solid stretch between the outer curve and the inner curve.
            buf.clear();
            buf.extend((a..b).map(|x| o.at(x).saturating_sub(i.at(x))));
            sink.cov(y, a, &buf);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Rect;

    fn total(m: &Mask) -> f32 {
        m.data.iter().map(|&v| v as f32 / 255.0).sum()
    }

    #[test]
    fn circle_area_matches_both_ways() {
        let area = std::f32::consts::PI * 400.0;
        let clip = IRect::new(0, 0, 64, 64);
        let mut m = Mask::new(clip);
        let p = tiny_skia_path::PathBuilder::from_circle(30.3, 30.7, 20.0).unwrap();
        let mut e = Edges::default();
        e.add_path(&p, &Affine::IDENTITY);
        e.fill(clip, FillRule::NonZero, &mut m);
        assert!((total(&m) - area).abs() < 3.0, "{}", total(&m));
        let mut m = Mask::new(clip);
        fill_rrect(&RRect::uniform(Rect::new(10.3, 10.7, 40.0, 40.0), 20.0), &clip, &mut m);
        assert!((total(&m) - area).abs() < 3.0, "{}", total(&m));
    }

    #[test]
    fn clipping_keeps_coverage() {
        // A big shape seen through a small window is fully covered on every side.
        for off in [(-50.0, -50.0), (-5.0, -80.0)] {
            let clip = IRect::new(0, 0, 10, 10);
            let mut m = Mask::new(clip);
            let r = tiny_skia_path::Rect::from_xywh(off.0, off.1, 200.0, 200.0).unwrap();
            let mut e = Edges::default();
            e.add_path(&tiny_skia_path::PathBuilder::from_rect(r), &Affine::IDENTITY);
            e.fill(clip, FillRule::NonZero, &mut m);
            assert_eq!(total(&m), 100.0);
        }
    }
}
