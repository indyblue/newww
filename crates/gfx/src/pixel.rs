//! Premultiplied RGBA8 pixel math. A pixel is a `u32` with red in the low byte.

/// Multiplies every channel by `a / 255`, rounded.
#[inline(always)]
pub fn scale(c: u32, a: u32) -> u32 {
    let rb = (c & 0x00ff_00ff) * a + 0x0080_0080;
    let rb = ((rb + ((rb >> 8) & 0x00ff_00ff)) >> 8) & 0x00ff_00ff;
    let ag = ((c >> 8) & 0x00ff_00ff) * a + 0x0080_0080;
    let ag = (ag + ((ag >> 8) & 0x00ff_00ff)) & 0xff00_ff00;
    rb | ag
}

#[inline(always)]
pub fn over(dst: u32, src: u32) -> u32 {
    // Saturating: resampled or filtered sources may exceed premultiplied range by a step.
    let d = scale(dst, 255 - (src >> 24));
    let rb = (d & 0x00ff_00ff) + (src & 0x00ff_00ff);
    let ag = ((d >> 8) & 0x00ff_00ff) + ((src >> 8) & 0x00ff_00ff);
    let fix = |v: u32| (v | (((v >> 8) & 0x0001_0001) * 0xff)) & 0x00ff_00ff;
    fix(rb) | (fix(ag) << 8)
}

#[inline(always)]
pub fn mul255(a: u32, b: u32) -> u32 {
    let t = a * b + 128;
    (t + (t >> 8)) >> 8
}

/// Source-over of one color across a span. The byte loop vectorizes well.
pub fn fill_over(dst: &mut [u32], src: u32) {
    let a = src >> 24;
    if a == 255 {
        dst.fill(src);
        return;
    }
    if src == 0 {
        return;
    }
    let ia = 255 - a as u16;
    let mut s = [0u16; 16];
    for (i, v) in s.iter_mut().enumerate() {
        *v = (src >> (8 * (i % 4)) & 0xff) as u16;
    }
    let mut chunks = dst.chunks_exact_mut(4);
    for c in &mut chunks {
        let b: &mut [u8] = bytemuck::cast_slice_mut(c);
        for i in 0..16 {
            let t = b[i] as u16 * ia + 128;
            b[i] = (((t + (t >> 8)) >> 8) + s[i]) as u8;
        }
    }
    for d in chunks.into_remainder() {
        *d = over(*d, src);
    }
}

/// One color through a coverage mask.
pub fn fill_mask(dst: &mut [u32], src: u32, cov: &[u8]) {
    let opaque = src >> 24 == 255;
    for (d, &c) in dst.iter_mut().zip(cov) {
        match c {
            0 => {}
            255 if opaque => *d = src,
            255 => *d = over(*d, src),
            _ => *d = over(*d, scale(src, c as u32)),
        }
    }
}

pub fn copy_over(dst: &mut [u32], src: &[u32]) {
    for (d, &s) in dst.iter_mut().zip(src) {
        match s >> 24 {
            255 => *d = s,
            0 if s == 0 => {}
            _ => *d = over(*d, s),
        }
    }
}

pub fn copy_over_mask(dst: &mut [u32], src: &[u32], cov: &[u8]) {
    for ((d, &s), &c) in dst.iter_mut().zip(src).zip(cov) {
        if c != 0 {
            *d = over(*d, if c == 255 { s } else { scale(s, c as u32) });
        }
    }
}

pub fn unpremul(p: u32) -> [u8; 4] {
    let a = p >> 24;
    if a == 0 {
        return [0; 4];
    }
    let u = |c: u32| ((c * 255 + a / 2) / a).min(255) as u8;
    [u(p & 0xff), u(p >> 8 & 0xff), u(p >> 16 & 0xff), a as u8]
}

/// CSS blend modes plus the canvas-only Porter-Duff operators.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
    PlusLighter,
    Copy,
    SourceIn,
    SourceOut,
    SourceAtop,
    DestinationOver,
    DestinationIn,
    DestinationOut,
    DestinationAtop,
    Xor,
}

impl BlendMode {
    /// Parses both CSS `mix-blend-mode` and canvas `globalCompositeOperation` names.
    pub fn parse(s: &str) -> Option<Self> {
        use BlendMode::*;
        Some(match s {
            "normal" | "source-over" => Normal,
            "multiply" => Multiply,
            "screen" => Screen,
            "overlay" => Overlay,
            "darken" => Darken,
            "lighten" => Lighten,
            "color-dodge" => ColorDodge,
            "color-burn" => ColorBurn,
            "hard-light" => HardLight,
            "soft-light" => SoftLight,
            "difference" => Difference,
            "exclusion" => Exclusion,
            "hue" => Hue,
            "saturation" => Saturation,
            "color" => Color,
            "luminosity" => Luminosity,
            "plus-lighter" | "lighter" => PlusLighter,
            "copy" => Copy,
            "source-in" => SourceIn,
            "source-out" => SourceOut,
            "source-atop" => SourceAtop,
            "destination-over" => DestinationOver,
            "destination-in" => DestinationIn,
            "destination-out" => DestinationOut,
            "destination-atop" => DestinationAtop,
            "xor" => Xor,
            _ => return None,
        })
    }

    /// The canvas/CSS name.
    pub fn name(self) -> &'static str {
        use BlendMode::*;
        match self {
            Normal => "source-over",
            Multiply => "multiply",
            Screen => "screen",
            Overlay => "overlay",
            Darken => "darken",
            Lighten => "lighten",
            ColorDodge => "color-dodge",
            ColorBurn => "color-burn",
            HardLight => "hard-light",
            SoftLight => "soft-light",
            Difference => "difference",
            Exclusion => "exclusion",
            Hue => "hue",
            Saturation => "saturation",
            Color => "color",
            Luminosity => "luminosity",
            PlusLighter => "lighter",
            Copy => "copy",
            SourceIn => "source-in",
            SourceOut => "source-out",
            SourceAtop => "source-atop",
            DestinationOver => "destination-over",
            DestinationIn => "destination-in",
            DestinationOut => "destination-out",
            DestinationAtop => "destination-atop",
            Xor => "xor",
        }
    }

    /// True when a transparent source still changes the destination, so the whole clip is affected.
    pub fn clears_outside(self) -> bool {
        use BlendMode::*;
        matches!(self, Copy | SourceIn | SourceOut | DestinationIn | DestinationAtop)
    }
}

fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    let c = c.map(|v| v + d);
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    c.map(|v| {
        let v = if n < 0.0 { l + (v - l) * l / (l - n) } else { v };
        if x > 1.0 { l + (v - l) * (1.0 - l) / (x - l) } else { v }
    })
}

fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let n = c[0].min(c[1]).min(c[2]);
    let r = sat(c);
    if r <= 0.0 { [0.0; 3] } else { c.map(|v| (v - n) * s / r) }
}

fn blend_channel(mode: BlendMode, b: f32, s: f32) -> f32 {
    use BlendMode::*;
    match mode {
        Multiply => b * s,
        Screen => b + s - b * s,
        Overlay => blend_channel(HardLight, s, b),
        Darken => b.min(s),
        Lighten => b.max(s),
        ColorDodge if b == 0.0 => 0.0,
        ColorDodge if s >= 1.0 => 1.0,
        ColorDodge => (b / (1.0 - s)).min(1.0),
        ColorBurn if b >= 1.0 => 1.0,
        ColorBurn if s <= 0.0 => 0.0,
        ColorBurn => 1.0 - ((1.0 - b) / s).min(1.0),
        HardLight if s <= 0.5 => b * 2.0 * s,
        HardLight => blend_channel(Screen, b, 2.0 * s - 1.0),
        SoftLight if s <= 0.5 => b - (1.0 - 2.0 * s) * b * (1.0 - b),
        SoftLight => {
            let d = if b <= 0.25 { ((16.0 * b - 12.0) * b + 4.0) * b } else { b.sqrt() };
            b + (2.0 * s - 1.0) * (d - b)
        }
        Difference => (b - s).abs(),
        Exclusion => b + s - 2.0 * b * s,
        _ => s,
    }
}

fn to_f(p: u32) -> [f32; 4] {
    std::array::from_fn(|i| (p >> (8 * i) & 0xff) as f32 / 255.0)
}

fn from_f(c: [f32; 4]) -> u32 {
    let a = c[3].clamp(0.0, 1.0);
    let q = |v: f32| (v.clamp(0.0, a) * 255.0 + 0.5) as u32;
    q(c[0]) | q(c[1]) << 8 | q(c[2]) << 16 | q(a) << 24
}

/// Blends one premultiplied source pixel. Slow path for anything but `Normal`.
pub fn blend(mode: BlendMode, dst: u32, src: u32) -> u32 {
    use BlendMode::*;
    if mode == Normal {
        return over(dst, src);
    }
    let (d, s) = (to_f(dst), to_f(src));
    let (da, sa) = (d[3], s[3]);
    let pd = |fs: f32, fd: f32| from_f(std::array::from_fn(|i| s[i] * fs + d[i] * fd));
    match mode {
        Copy => src,
        PlusLighter => pd(1.0, 1.0),
        SourceIn => pd(da, 0.0),
        SourceOut => pd(1.0 - da, 0.0),
        SourceAtop => pd(da, 1.0 - sa),
        DestinationOver => pd(1.0 - da, 1.0),
        DestinationIn => pd(0.0, sa),
        DestinationOut => pd(0.0, 1.0 - sa),
        DestinationAtop => pd(1.0 - da, sa),
        Xor => pd(1.0 - da, 1.0 - sa),
        _ => {
            if sa == 0.0 {
                return dst;
            }
            if da == 0.0 {
                return src;
            }
            let cb: [f32; 3] = std::array::from_fn(|i| (d[i] / da).min(1.0));
            let cs: [f32; 3] = std::array::from_fn(|i| (s[i] / sa).min(1.0));
            let m = match mode {
                Hue => set_lum(set_sat(cs, sat(cb)), lum(cb)),
                Saturation => set_lum(set_sat(cb, sat(cs)), lum(cb)),
                Color => set_lum(cs, lum(cb)),
                Luminosity => set_lum(cb, lum(cs)),
                _ => std::array::from_fn(|i| blend_channel(mode, cb[i], cs[i])),
            };
            let c = |i: usize| s[i] * (1.0 - da) + d[i] * (1.0 - sa) + sa * da * m[i];
            from_f([c(0), c(1), c(2), sa + da - sa * da])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn over_is_exact_at_extremes() {
        assert_eq!(over(0xff11_2233, 0), 0xff11_2233);
        assert_eq!(over(0xff11_2233, 0xffaa_bbcc), 0xffaa_bbcc);
        let mut row = vec![0xffff_ffffu32; 7];
        fill_over(&mut row, 0x8000_0000);
        assert!(row.iter().all(|&p| p == over(0xffff_ffff, 0x8000_0000)));
    }

    #[test]
    fn multiply_black_is_black() {
        assert_eq!(blend(BlendMode::Multiply, 0xff80_8080, 0xff00_0000), 0xff00_0000);
    }
}
