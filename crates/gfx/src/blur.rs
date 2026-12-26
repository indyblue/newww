//! Gaussian-like blurs and color filters on whole buffers.

/// Larger blurs all look alike but cost ever more. NaN counts as none.
pub const MAX_SIGMA: f32 = 150.0;

/// How far a blur of this sigma spreads, in pixels.
pub fn extent(sigma: f32) -> i32 {
    let sigma = sigma.min(MAX_SIGMA);
    if sigma <= 0.0 { 0 } else { (sigma * 3.0).ceil() as i32 + 1 }
}

/// Box widths and offsets approximating a gaussian with three passes.
fn boxes(sigma: f32) -> [(usize, usize); 3] {
    // (pixels before, pixels after) the center.
    let d = ((sigma * 3.0 * std::f32::consts::TAU.sqrt() / 4.0 + 0.5).floor() as usize).max(1);
    let h = d / 2;
    if d % 2 == 1 { [(h, h); 3] } else { [(h, h - 1), (h - 1, h), (h, h)] }
}

trait Px: Copy + Default {
    type Sum: Copy + Default;
    fn add(s: &mut Self::Sum, p: Self);
    fn sub(s: &mut Self::Sum, p: Self);
    fn div(s: Self::Sum, k: u32) -> Self;
    fn weigh(px: impl Iterator<Item = (Self, f32)>) -> Self;
}

impl Px for u8 {
    type Sum = u32;
    #[inline(always)]
    fn add(s: &mut u32, p: u8) {
        *s += p as u32;
    }
    #[inline(always)]
    fn sub(s: &mut u32, p: u8) {
        *s -= p as u32;
    }
    #[inline(always)]
    fn div(s: u32, k: u32) -> u8 {
        ((s as u64 * k as u64 + (1 << 23)) >> 24) as u8
    }
    fn weigh(px: impl Iterator<Item = (u8, f32)>) -> u8 {
        (px.map(|(p, w)| p as f32 * w).sum::<f32>() + 0.5) as u8
    }
}

impl Px for u32 {
    type Sum = [u32; 4];
    #[inline(always)]
    fn add(s: &mut [u32; 4], p: u32) {
        for (s, p) in s.iter_mut().zip(p.to_le_bytes()) {
            *s += p as u32;
        }
    }
    #[inline(always)]
    fn sub(s: &mut [u32; 4], p: u32) {
        for (s, p) in s.iter_mut().zip(p.to_le_bytes()) {
            *s -= p as u32;
        }
    }
    #[inline(always)]
    fn div(s: [u32; 4], k: u32) -> u32 {
        u32::from_le_bytes(s.map(|s| ((s as u64 * k as u64 + (1 << 23)) >> 24) as u8))
    }
    fn weigh(px: impl Iterator<Item = (u32, f32)>) -> u32 {
        let mut a = [0f32; 4];
        for (p, w) in px {
            for (a, p) in a.iter_mut().zip(p.to_le_bytes()) {
                *a += p as f32 * w;
            }
        }
        u32::from_le_bytes(a.map(|v| (v + 0.5) as u8))
    }
}

fn recip(n: usize) -> u32 {
    ((1u64 << 24) / n as u64) as u32
}

fn box_h<P: Px>(src: &[P], dst: &mut [P], w: usize, (before, after): (usize, usize), edge: bool) {
    let k = recip(before + after + 1);
    for (s, d) in src.chunks_exact(w).zip(dst.chunks_exact_mut(w)) {
        let at = |i: isize| -> P {
            if i < 0 {
                if edge { s[0] } else { P::default() }
            } else if i as usize >= w {
                if edge { s[w - 1] } else { P::default() }
            } else {
                s[i as usize]
            }
        };
        let mut sum = P::Sum::default();
        for i in -(before as isize)..=after as isize {
            P::add(&mut sum, at(i));
        }
        for (i, o) in d.iter_mut().enumerate() {
            *o = P::div(sum, k);
            P::add(&mut sum, at(i as isize + after as isize + 1));
            P::sub(&mut sum, at(i as isize - before as isize));
        }
    }
}

fn box_v<P: Px>(src: &[P], dst: &mut [P], w: usize, (before, after): (usize, usize), edge: bool) {
    let k = recip(before + after + 1);
    let h = src.len() / w;
    let row = |i: isize| -> Option<&[P]> {
        let i = if edge { i.clamp(0, h as isize - 1) } else { i };
        (0..h as isize).contains(&i).then(|| &src[i as usize * w..][..w])
    };
    let mut sums = vec![P::Sum::default(); w];
    for i in -(before as isize)..=after as isize {
        if let Some(r) = row(i) {
            sums.iter_mut().zip(r).for_each(|(s, &p)| P::add(s, p));
        }
    }
    for (y, out) in dst.chunks_exact_mut(w).enumerate() {
        out.iter_mut().zip(&sums).for_each(|(o, s)| *o = P::div(*s, k));
        if let Some(r) = row(y as isize + after as isize + 1) {
            sums.iter_mut().zip(r).for_each(|(s, &p)| P::add(s, p));
        }
        if let Some(r) = row(y as isize - before as isize) {
            sums.iter_mut().zip(r).for_each(|(s, &p)| P::sub(s, p));
        }
    }
}

/// True gaussian for small sigmas, where boxes are too coarse.
fn kernel<P: Px>(buf: &mut Vec<P>, w: usize, sigma: f32, edge: bool) {
    let r = (sigma * 3.0).ceil() as isize;
    let mut k: Vec<f32> = (-r..=r).map(|i| (-(i * i) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let sum: f32 = k.iter().sum();
    k.iter_mut().for_each(|v| *v /= sum);
    let h = (buf.len() / w) as isize;
    for vertical in [false, true] {
        let src = std::mem::take(buf);
        let n = if vertical { h } else { w as isize };
        buf.extend((0..src.len()).map(|i| {
            let (x, y) = ((i % w) as isize, (i / w) as isize);
            let p = if vertical { y } else { x };
            P::weigh((-r..=r).zip(&k).filter_map(|(d, &wt)| {
                let q = if edge { (p + d).clamp(0, n - 1) } else { p + d };
                if !(0..n).contains(&q) {
                    return None;
                }
                let j = if vertical { q * w as isize + x } else { y * w as isize + q };
                Some((src[j as usize], wt))
            }))
        }));
    }
}

fn blur<P: Px>(buf: &mut Vec<P>, w: usize, sigma: f32, edge: bool) {
    if sigma <= 0.0 || w == 0 || buf.is_empty() {
        return;
    }
    if sigma < 1.5 {
        return kernel(buf, w, sigma, edge);
    }
    let mut tmp = vec![P::default(); buf.len()];
    for b in boxes(sigma) {
        box_h(buf, &mut tmp, w, b, edge);
        std::mem::swap(buf, &mut tmp);
    }
    for b in boxes(sigma) {
        box_v(buf, &mut tmp, w, b, edge);
        std::mem::swap(buf, &mut tmp);
    }
}

pub fn blur_mask(buf: &mut Vec<u8>, w: usize, sigma: f32) {
    blur(buf, w, sigma.min(MAX_SIGMA), false);
}

/// Blurs premultiplied pixels. `edge` repeats border pixels instead of fading to transparent.
pub fn blur_rgba(buf: &mut Vec<u32>, w: usize, sigma: f32, edge: bool) {
    let sigma = sigma.min(MAX_SIGMA);
    if sigma <= 0.0 || w == 0 || buf.is_empty() {
        return;
    }
    let h = buf.len() / w;
    // Large blurs carry no detail, so work on a reduced copy.
    let f = if sigma >= 12.0 { 4 } else if sigma >= 5.0 { 2 } else { 1 };
    if f == 1 {
        return blur(buf, w, sigma, edge);
    }
    let px = std::mem::take(buf);
    let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
    let mut small = Vec::with_capacity(sw * sh);
    for y in 0..sh {
        for x in 0..sw {
            let mut a = [0u32; 4];
            for yy in 0..f {
                for xx in 0..f {
                    <u32 as Px>::add(&mut a, px[(y * f + yy).min(h - 1) * w + (x * f + xx).min(w - 1)]);
                }
            }
            let n = (f * f) as u32;
            small.push(u32::from_le_bytes(a.map(|v| ((v + n / 2) / n) as u8)));
        }
    }
    blur(&mut small, sw, sigma / f as f32, edge);
    // Bilinear upsample in fixed point.
    let axis = |i: usize, n: usize| {
        let p = ((i as f32 + 0.5) / f as f32 - 0.5).max(0.0);
        let j = (p as usize).min(n - 1);
        (j, (j + 1).min(n - 1), ((p - j as f32) * 256.0) as u32)
    };
    let cols: Vec<_> = (0..w).map(|x| axis(x, sw)).collect();
    let mut line = vec![[0u32; 4]; sw];
    buf.reserve(w * h);
    for y in 0..h {
        let (a, b, v) = axis(y, sh);
        for (l, (p, q)) in line.iter_mut().zip(small[a * sw..][..sw].iter().zip(&small[b * sw..][..sw])) {
            let (p, q) = (p.to_le_bytes(), q.to_le_bytes());
            *l = std::array::from_fn(|c| p[c] as u32 * (256 - v) + q[c] as u32 * v);
        }
        buf.extend(cols.iter().map(|&(a, b, u)| {
            let (p, q) = (&line[a], &line[b]);
            u32::from_le_bytes(std::array::from_fn(|c| ((p[c] * (256 - u) + q[c] * u + (1 << 15)) >> 16) as u8))
        }));
    }
}

/// A CSS filter function. Lengths are in user space.
#[derive(Clone, Debug, PartialEq)]
pub enum Filter {
    /// Standard deviation.
    Blur(f32),
    Brightness(f32),
    Contrast(f32),
    Grayscale(f32),
    /// Radians.
    HueRotate(f32),
    Invert(f32),
    Opacity(f32),
    Saturate(f32),
    Sepia(f32),
    DropShadow { dx: f32, dy: f32, sigma: f32, color: crate::Color },
    /// Luminance becomes opacity, for masks.
    Luminance,
    /// An SVG `<filter>`
    Graph(std::sync::Arc<crate::svgfilter::FilterGraph>),
}

impl Filter {
    /// Device pixels by which the output can exceed the input.
    pub fn extent(&self, scale: f32) -> i32 {
        match *self {
            Filter::Blur(s) => extent(s * scale),
            Filter::DropShadow { dx, dy, sigma, .. } => {
                extent(sigma * scale) + (dx.abs().max(dy.abs()) * scale).ceil() as i32
            }
            Filter::Graph(ref g) => g.extent(scale),
            _ => 0,
        }
    }

    /// Row-major 3x4 color matrix (straight alpha, 0..1).
    pub(crate) fn matrix(&self) -> Option<[f32; 12]> {
        let diag = |k: f32, o: f32| [k, 0., 0., o, 0., k, 0., o, 0., 0., k, o];
        let sat = |s: f32| {
            [
                0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s, 0.,
                0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s, 0.,
                0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s, 0.,
            ]
        };
        Some(match *self {
            Filter::Brightness(k) => diag(k, 0.0),
            Filter::Contrast(k) => diag(k, 0.5 - 0.5 * k),
            Filter::Invert(k) => diag(1.0 - 2.0 * k.min(1.0), k.min(1.0)),
            Filter::Saturate(k) => sat(k),
            Filter::Grayscale(k) => {
                let s = 1.0 - k.min(1.0);
                [
                    0.2126 + 0.7874 * s, 0.7152 - 0.7152 * s, 0.0722 - 0.0722 * s, 0.,
                    0.2126 - 0.2126 * s, 0.7152 + 0.2848 * s, 0.0722 - 0.0722 * s, 0.,
                    0.2126 - 0.2126 * s, 0.7152 - 0.7152 * s, 0.0722 + 0.9278 * s, 0.,
                ]
            }
            Filter::Sepia(k) => {
                let s = 1.0 - k.min(1.0);
                [
                    0.393 + 0.607 * s, 0.769 - 0.769 * s, 0.189 - 0.189 * s, 0.,
                    0.349 - 0.349 * s, 0.686 + 0.314 * s, 0.168 - 0.168 * s, 0.,
                    0.272 - 0.272 * s, 0.534 - 0.534 * s, 0.131 + 0.869 * s, 0.,
                ]
            }
            Filter::HueRotate(a) => {
                let (s, c) = a.sin_cos();
                [
                    0.213 + c * 0.787 - s * 0.213, 0.715 - c * 0.715 - s * 0.715, 0.072 - c * 0.072 + s * 0.928, 0.,
                    0.213 - c * 0.213 + s * 0.143, 0.715 + c * 0.285 + s * 0.140, 0.072 - c * 0.072 - s * 0.283, 0.,
                    0.213 - c * 0.213 - s * 0.787, 0.715 - c * 0.715 + s * 0.715, 0.072 + c * 0.928 + s * 0.072, 0.,
                ]
            }
            _ => return None,
        })
    }

    /// Applies the filter in place. `edge` is for backdrops, which must not darken at the border.
    pub fn apply(&self, buf: &mut Vec<u32>, w: usize, scale: f32, edge: bool) {
        match *self {
            Filter::Blur(s) => blur_rgba(buf, w, s * scale, edge),
            Filter::Graph(ref g) => g.apply(buf, w, scale),
            Filter::Luminance => buf.iter_mut().for_each(|p| {
                let c = p.to_le_bytes().map(u32::from);
                *p = (c[0] * 54 + c[1] * 183 + c[2] * 19) >> 8 << 24;
            }),
            Filter::Opacity(a) => {
                let a = (a.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
                buf.iter_mut().for_each(|p| *p = crate::pixel::scale(*p, a));
            }
            Filter::DropShadow { dx, dy, sigma, color } => {
                let (dx, dy) = ((dx * scale).round() as isize, (dy * scale).round() as isize);
                let h = (buf.len() / w.max(1)) as isize;
                let mut m = vec![0u8; buf.len()];
                for y in 0..h {
                    for x in 0..w as isize {
                        let (sx, sy) = (x - dx, y - dy);
                        if (0..w as isize).contains(&sx) && (0..h).contains(&sy) {
                            m[(y * w as isize + x) as usize] = (buf[(sy * w as isize + sx) as usize] >> 24) as u8;
                        }
                    }
                }
                blur_mask(&mut m, w, sigma * scale);
                let c = color.premul();
                for (p, m) in buf.iter_mut().zip(m) {
                    *p = crate::pixel::over(crate::pixel::scale(c, m as u32), *p);
                }
            }
            _ => {
                let Some(m) = self.matrix() else { return };
                let mut memo = (0u32, 0u32);
                for p in buf.iter_mut() {
                    if *p != memo.0 {
                        let c = crate::pixel::unpremul(*p).map(|v| v as f32 / 255.0);
                        let ch = |i: usize| {
                            let v = m[i] * c[0] + m[i + 1] * c[1] + m[i + 2] * c[2] + m[i + 3];
                            (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
                        };
                        memo = (*p, crate::Color::rgba(ch(0), ch(4), ch(8), (*p >> 24) as u8).premul());
                    }
                    *p = memo.1;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_keeps_energy_and_flat_areas() {
        for sigma in [0.8, 2.0, 6.0, 15.0] {
            let mut b = vec![0xffff_ffffu32; 100 * 100];
            blur_rgba(&mut b, 100, sigma, true);
            assert!(b.iter().all(|p| p & 0xff >= 253), "sigma {sigma}");
            let mut m = vec![0u8; 201 * 3];
            m[201 + 100] = 255;
            blur_mask(&mut m, 201, 1.0);
            assert!(m[201 + 100] > m[201 + 101] && m[201 + 101] == m[201 + 99]);
        }
    }
}
