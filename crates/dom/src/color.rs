//! CSS colors: storage, color space conversion and interpolation.

use crate::values::keywords;

/// A computed color. `currentcolor` stays symbolic so that it inherits correctly; resolve it
/// with [`crate::ComputedStyle::resolve_color`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Color {
    #[default]
    CurrentColor,
    Absolute(AbsoluteColor),
}

/// A color in some color space. `missing` marks `none` components (bit 3 is alpha).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AbsoluteColor {
    pub space: ColorSpace,
    /// sRGB-family channels are 0..=1, hues are degrees, HSL/HWB percentages are 0..=1.
    pub components: [f32; 3],
    pub alpha: f32,
    pub missing: u8,
}

keywords! {
    ColorSpace {
        /// Legacy syntax (`#rgb`, `rgb()`, `hsl()`, `hwb()`, names).
        Legacy = "rgb",
        Srgb = "srgb", SrgbLinear = "srgb-linear", DisplayP3 = "display-p3", DisplayP3Linear = "display-p3-linear", A98Rgb = "a98-rgb", ProphotoRgb = "prophoto-rgb",
        Rec2020 = "rec2020", XyzD50 = "xyz-d50", XyzD65 = "xyz-d65" | "xyz", Lab = "lab", Lch = "lch", Oklab = "oklab", Oklch = "oklch",
        Hsl = "hsl", Hwb = "hwb",
    }
    HueMethod { Shorter = "shorter", Longer = "longer", Increasing = "increasing", Decreasing = "decreasing" }
}

/// The `in <space> [<hue> hue]` part of gradients and `color-mix()`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Interpolation {
    /// `Legacy` means unspecified (sRGB, premultiplied).
    pub space: ColorSpace,
    pub hue: HueMethod,
}

impl Color {
    pub const TRANSPARENT: Self = Self::Absolute(AbsoluteColor::rgba8(0, 0, 0, 0.0));
    pub const BLACK: Self = Self::Absolute(AbsoluteColor::rgba8(0, 0, 0, 1.0));
    pub const WHITE: Self = Self::Absolute(AbsoluteColor::rgba8(255, 255, 255, 1.0));

    pub fn resolve(self, current: AbsoluteColor) -> AbsoluteColor {
        match self {
            Color::CurrentColor => current,
            Color::Absolute(c) => c,
        }
    }

    /// Fully transparent (and therefore not worth painting).
    pub fn is_transparent(self) -> bool {
        matches!(self, Color::Absolute(c) if c.alpha <= 0.0)
    }
}

impl From<AbsoluteColor> for Color {
    fn from(c: AbsoluteColor) -> Self {
        Color::Absolute(c)
    }
}

type V3 = [f32; 3];
type M3 = [V3; 3];

fn mul(m: &M3, v: V3) -> V3 {
    [0, 1, 2].map(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}

const SRGB_TO_XYZ: M3 =
    [[0.412_390_8, 0.357_584_34, 0.180_480_8], [0.212_639, 0.715_168_7, 0.072_192_32], [0.019_330_818, 0.119_194_78, 0.950_532_14]];
const XYZ_TO_SRGB: M3 =
    [[3.240_97, -1.537_383_2, -0.498_610_76], [-0.969_243_65, 1.875_967_5, 0.041_555_06], [0.055_630_08, -0.203_976_96, 1.056_971_5]];
const P3_TO_XYZ: M3 = [[0.486_570_95, 0.265_667_7, 0.198_217_29], [0.228_974_56, 0.691_738_5, 0.079_286_91], [0.0, 0.045_113_38, 1.043_944_4]];
const XYZ_TO_P3: M3 = [[2.493_497, -0.931_383_6, -0.402_710_8], [-0.829_489, 1.762_664_1, 0.023_624_686], [0.035_845_83, -0.076_172_39, 0.956_884_5]];
const A98_TO_XYZ: M3 =
    [[0.576_669_04, 0.185_558_24, 0.188_228_65], [0.297_344_98, 0.627_363_57, 0.075_291_46], [0.027_031_36, 0.070_688_85, 0.991_337_54]];
const XYZ_TO_A98: M3 =
    [[2.041_587_9, -0.565_007, -0.344_731_35], [-0.969_243_65, 1.875_967_5, 0.041_555_06], [0.013_444_28, -0.118_362_39, 1.015_175]];
const PROPHOTO_TO_XYZ50: M3 = [[0.797_760_5, 0.135_185_84, 0.031_349_35], [0.288_071_13, 0.711_843_2, 0.000_085_654], [0.0, 0.0, 0.825_104_6]];
const XYZ50_TO_PROPHOTO: M3 = [[1.345_799, -0.255_580_1, -0.051_106_285], [-0.544_622_5, 1.508_232_7, 0.020_536_032], [0.0, 0.0, 1.211_967_5]];
const REC2020_TO_XYZ: M3 = [[0.636_958_05, 0.144_616_9, 0.168_880_98], [0.262_700_2, 0.677_998_07, 0.059_301_715], [0.0, 0.028_072_693, 1.060_985]];
const XYZ_TO_REC2020: M3 =
    [[1.716_651_2, -0.355_670_78, -0.253_366_3], [-0.666_684_3, 1.616_481_2, 0.015_768_546], [0.017_639_857, -0.042_770_613, 0.942_103_1]];
const D65_TO_D50: M3 =
    [[1.047_929_8, 0.022_946_793, -0.050_192_23], [0.029_627_815, 0.990_434_5, -0.017_073_825], [-0.009_243_058, 0.015_055_145, 0.751_874_3]];
const D50_TO_D65: M3 =
    [[0.955_473_4, -0.023_098_537, 0.063_259_31], [-0.028_369_706, 1.009_995_5, 0.021_041_399], [0.012_314_002, -0.020_507_696, 1.330_365_9]];
const XYZ_TO_LMS: M3 =
    [[0.819_022_4, 0.361_906_26, -0.128_873_78], [0.032_983_67, 0.929_286_84, 0.036_144_67], [0.048_177_2, 0.264_239_52, 0.633_547_8]];
const LMS_TO_XYZ: M3 = [[1.226_88, -0.557_815, 0.281_391_05], [-0.040_575_76, 1.112_286_8, -0.071_711_07], [-0.076_372_94, -0.421_493_32, 1.586_924]];
const LMS_TO_OKLAB: M3 =
    [[0.210_454_26, 0.793_617_8, -0.004_072_047], [1.977_998_5, -2.428_592_2, 0.450_593_7], [0.025_904_037, 0.782_771_77, -0.808_675_77]];
const OKLAB_TO_LMS: M3 = [[1.0, 0.396_337_78, 0.215_803_76], [1.0, -0.105_561_346, -0.063_854_17], [1.0, -0.089_484_18, -1.291_485_5]];
const D50: V3 = [0.964_295_7, 1.0, 0.825_104_6];

fn signed(v: f32, f: impl Fn(f32) -> f32) -> f32 {
    f(v.abs()).copysign(v)
}
fn srgb_decode(v: f32) -> f32 {
    signed(v, |v| if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) })
}
fn srgb_encode(v: f32) -> f32 {
    signed(v, |v| if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 })
}

pub(crate) fn hsl_to_rgb([h, s, l]: V3) -> V3 {
    let f = |n: f32| {
        let k = (n + h / 30.0).rem_euclid(12.0);
        l - s * l.min(1.0 - l) * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    [f(0.0), f(8.0), f(4.0)]
}

fn rgb_to_hsl([r, g, b]: V3) -> V3 {
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (l, d) = ((max + min) / 2.0, max - min);
    if d <= 1e-6 {
        return [0.0, 0.0, l];
    }
    let s = if l <= 0.0 || l >= 1.0 { 0.0 } else { (max - l) / l.min(1.0 - l) };
    let h = if max == r {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    // Outside of sRGB it may come out negative, which is the opposite hue.
    if s < 0.0 { [(h * 60.0 + 180.0) % 360.0, -s, l] } else { [h * 60.0, s, l] }
}

pub(crate) fn hwb_to_rgb([h, w, b]: V3) -> V3 {
    if w + b >= 1.0 {
        return [w / (w + b); 3];
    }
    hsl_to_rgb([h, 1.0, 0.5]).map(|c| c * (1.0 - w - b) + w)
}

fn to_polar([l, a, b]: V3) -> V3 {
    let c = a.hypot(b);
    [l, c, if c < 1e-5 { 0.0 } else { b.atan2(a).to_degrees().rem_euclid(360.0) }]
}
fn to_rect([l, c, h]: V3) -> V3 {
    let (s, co) = h.to_radians().sin_cos();
    [l, c * co, c * s]
}

fn to_xyz65(space: ColorSpace, c: V3) -> V3 {
    use ColorSpace::*;
    match space {
        Legacy | Srgb => mul(&SRGB_TO_XYZ, c.map(srgb_decode)),
        SrgbLinear => mul(&SRGB_TO_XYZ, c),
        Hsl => to_xyz65(Srgb, hsl_to_rgb(c)),
        Hwb => to_xyz65(Srgb, hwb_to_rgb(c)),
        DisplayP3 => mul(&P3_TO_XYZ, c.map(srgb_decode)),
        DisplayP3Linear => mul(&P3_TO_XYZ, c),
        A98Rgb => mul(&A98_TO_XYZ, c.map(|v| signed(v, |v| v.powf(563.0 / 256.0)))),
        ProphotoRgb => {
            let lin = c.map(|v| signed(v, |v| if v <= 16.0 / 512.0 { v / 16.0 } else { v.powf(1.8) }));
            mul(&D50_TO_D65, mul(&PROPHOTO_TO_XYZ50, lin))
        }
        Rec2020 => {
            let lin = c.map(|v| signed(v, |v| if v < 0.081_242_86 { v / 4.5 } else { ((v + 0.099_296_8) / 1.099_296_8).powf(1.0 / 0.45) }));
            mul(&REC2020_TO_XYZ, lin)
        }
        XyzD50 => mul(&D50_TO_D65, c),
        XyzD65 => c,
        Lab => {
            let fy = (c[0] + 16.0) / 116.0;
            let f = |t: f32| if t > 6.0 / 29.0 { t * t * t } else { (116.0 * t - 16.0) * 27.0 / 24389.0 };
            let xyz = [f(fy + c[1] / 500.0) * D50[0], f(fy) * D50[1], f(fy - c[2] / 200.0) * D50[2]];
            mul(&D50_TO_D65, xyz)
        }
        Lch => to_xyz65(Lab, to_rect(c)),
        Oklab => mul(&LMS_TO_XYZ, mul(&OKLAB_TO_LMS, c).map(|v| v * v * v)),
        Oklch => to_xyz65(Oklab, to_rect(c)),
    }
}

fn from_xyz65(space: ColorSpace, c: V3) -> V3 {
    use ColorSpace::*;
    match space {
        Legacy | Srgb => mul(&XYZ_TO_SRGB, c).map(srgb_encode),
        SrgbLinear => mul(&XYZ_TO_SRGB, c),
        Hsl => rgb_to_hsl(from_xyz65(Srgb, c)),
        Hwb => {
            let rgb = from_xyz65(Srgb, c);
            [rgb_to_hsl(rgb)[0], rgb[0].min(rgb[1]).min(rgb[2]), 1.0 - rgb[0].max(rgb[1]).max(rgb[2])]
        }
        DisplayP3 => mul(&XYZ_TO_P3, c).map(srgb_encode),
        DisplayP3Linear => mul(&XYZ_TO_P3, c),
        A98Rgb => mul(&XYZ_TO_A98, c).map(|v| signed(v, |v| v.powf(256.0 / 563.0))),
        ProphotoRgb => {
            mul(&XYZ50_TO_PROPHOTO, mul(&D65_TO_D50, c)).map(|v| signed(v, |v| if v < 1.0 / 512.0 { v * 16.0 } else { v.powf(1.0 / 1.8) }))
        }
        Rec2020 => mul(&XYZ_TO_REC2020, c).map(|v| signed(v, |v| if v < 0.018_053_97 { v * 4.5 } else { 1.099_296_8 * v.powf(0.45) - 0.099_296_8 })),
        XyzD50 => mul(&D65_TO_D50, c),
        XyzD65 => c,
        Lab => {
            let c = mul(&D65_TO_D50, c);
            let f = |t: f32| if t > 216.0 / 24389.0 { t.cbrt() } else { (24389.0 / 27.0 * t + 16.0) / 116.0 };
            let [x, y, z] = [f(c[0] / D50[0]), f(c[1] / D50[1]), f(c[2] / D50[2])];
            [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
        }
        Lch => to_polar(from_xyz65(Lab, c)),
        Oklab => mul(&LMS_TO_OKLAB, mul(&XYZ_TO_LMS, c).map(f32::cbrt)),
        Oklch => to_polar(from_xyz65(Oklab, c)),
    }
}

impl ColorSpace {
    /// Index of the hue component, if this is a polar space.
    fn hue(self) -> Option<usize> {
        match self {
            ColorSpace::Hsl | ColorSpace::Hwb => Some(0),
            ColorSpace::Lch | ColorSpace::Oklch => Some(2),
            _ => None,
        }
    }
    /// What each component stands for. `none` survives a conversion to a space with the same.
    fn roles(self) -> &'static [u8; 3] {
        use ColorSpace::*;
        match self {
            Hsl => b"hCL",
            Hwb => b"hwk",
            Lab | Oklab => b"Lab",
            Lch | Oklch => b"LCh",
            // Red goes with X, green with Y and blue with Z.
            _ => b"xyz",
        }
    }
    fn is_rgb_like(self) -> bool {
        matches!(self, ColorSpace::Legacy | ColorSpace::Srgb | ColorSpace::Hsl | ColorSpace::Hwb)
    }
}

impl AbsoluteColor {
    pub const BLACK: Self = Self::rgba8(0, 0, 0, 1.0);

    pub const fn new(space: ColorSpace, components: V3, alpha: f32) -> Self {
        Self { space, components, alpha, missing: 0 }
    }

    pub const fn rgba8(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self::new(ColorSpace::Legacy, [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0], a)
    }

    /// Convert to another space. Missing components become 0, and stay missing if the space has
    /// something like them. So is the hue of a gray.
    pub fn to_space(self, space: ColorSpace) -> Self {
        use ColorSpace::*;
        if space == self.space {
            return self;
        }
        let c = self.components;
        // Stay within the sRGB family without a lossy XYZ round trip.
        let components = if self.space.is_rgb_like() && space.is_rgb_like() {
            let rgb = match self.space {
                Hsl => hsl_to_rgb(c),
                Hwb => hwb_to_rgb(c),
                _ => c,
            };
            match space {
                Hsl => rgb_to_hsl(rgb),
                Hwb => [rgb_to_hsl(rgb)[0], rgb[0].min(rgb[1]).min(rgb[2]), 1.0 - rgb[0].max(rgb[1]).max(rgb[2])],
                _ => rgb,
            }
        } else {
            match (self.space, space) {
                (Lab, Lch) | (Oklab, Oklch) => to_polar(c),
                (Lch, Lab) | (Oklch, Oklab) => to_rect(c),
                _ => from_xyz65(space, to_xyz65(self.space, c)),
            }
        };
        let mut out = Self::new(space, components, self.alpha);
        out.missing = self.missing & 8;
        for (_, role) in self.space.roles().iter().enumerate().filter(|(i, _)| self.missing & (1 << i) != 0) {
            out.missing |= space.roles().iter().position(|r| r == role).map_or(0, |j| 1 << j);
        }
        let [_, b, c] = components;
        let gray = match space {
            Hsl => b < 1e-5,
            Hwb => b + c >= 0.99999,
            Lch => b <= 0.0015,
            Oklch => b <= 4e-6,
            _ => false,
        };
        if let Some(h) = space.hue().filter(|_| gray) {
            out.missing |= 1 << h;
        }
        for i in (0..3).filter(|i| out.missing & (1 << i) != 0) {
            out.components[i] = 0.0;
        }
        out
    }

    /// Non-premultiplied sRGB `[r, g, b, a]`, clamped to 0..=1.
    pub fn to_srgb(self) -> [f32; 4] {
        let c = self.to_space(ColorSpace::Srgb).components.map(|v| v.clamp(0.0, 1.0));
        [c[0], c[1], c[2], self.alpha.clamp(0.0, 1.0)]
    }

    pub fn to_rgba8(self) -> [u8; 4] {
        self.to_srgb().map(|v| (v * 255.0).round() as u8)
    }

    /// Mix `a` and `b` with weight `t` of `b`, premultiplied, in the given space.
    pub fn mix(a: Self, b: Self, t: f32, how: Interpolation) -> Self {
        let space = how.space;
        let (mut x, mut y) = (a.to_space(space), b.to_space(space));
        let hue = space.hue();
        for i in 0..3 {
            if x.missing & (1 << i) != 0 {
                x.components[i] = y.components[i];
            } else if y.missing & (1 << i) != 0 {
                y.components[i] = x.components[i];
            }
        }
        if x.missing & 8 != 0 {
            x.alpha = y.alpha;
        } else if y.missing & 8 != 0 {
            y.alpha = x.alpha;
        }
        if let Some(h) = hue {
            let d = y.components[h] - x.components[h];
            let turn = match how.hue {
                HueMethod::Shorter if d > 180.0 => -360.0,
                HueMethod::Shorter if d < -180.0 => 360.0,
                HueMethod::Longer if d > 0.0 && d < 180.0 => -360.0,
                HueMethod::Longer if d > -180.0 && d <= 0.0 => 360.0,
                HueMethod::Increasing if d < 0.0 => 360.0,
                HueMethod::Decreasing if d > 0.0 => -360.0,
                _ => 0.0,
            };
            y.components[h] += turn;
        }
        let lerp = |p: f32, q: f32| p + (q - p) * t;
        let alpha = lerp(x.alpha, y.alpha);
        let mut out = [0.0; 3];
        for (i, o) in out.iter_mut().enumerate() {
            *o = if Some(i) == hue {
                lerp(x.components[i], y.components[i]).rem_euclid(360.0)
            } else if alpha == 0.0 {
                lerp(x.components[i], y.components[i])
            } else {
                lerp(x.components[i] * x.alpha, y.components[i] * y.alpha) / alpha
            };
        }
        Self { missing: x.missing & y.missing, ..Self::new(space, out, alpha) }
    }
}

impl AbsoluteColor {
    pub fn components_with_alpha(self) -> [f32; 4] {
        [self.components[0], self.components[1], self.components[2], self.alpha]
    }

    /// The space for animations: sRGB between legacy colors, Oklab otherwise.
    fn common_space(a: &Self, b: &Self) -> ColorSpace {
        if a.space == ColorSpace::Legacy && b.space == ColorSpace::Legacy { ColorSpace::Legacy } else { ColorSpace::Oklab }
    }

    /// Both together, for animations that add up.
    pub fn add(a: Self, b: Self) -> Self {
        let space = Self::common_space(&a, &b);
        let (x, y) = (a.to_space(space), b.to_space(space));
        let alpha = (x.alpha + y.alpha).min(1.0);
        let sum = std::array::from_fn(|i| {
            let v = (x.components[i] * x.alpha + y.components[i] * y.alpha) / alpha.max(f32::MIN_POSITIVE);
            if space == ColorSpace::Legacy { v.clamp(0.0, 1.0) } else { v }
        });
        Self::new(space, sum, alpha)
    }

    /// Animation interpolation. `t` may overshoot.
    pub fn lerp(a: Self, b: Self, t: f32) -> Self {
        let space = Self::common_space(&a, &b);
        let mut c = Self::mix(a, b, t, Interpolation { space, hue: HueMethod::Shorter });
        c.alpha = c.alpha.clamp(0.0, 1.0);
        if space == ColorSpace::Legacy {
            c.components = c.components.map(|v| v.clamp(0.0, 1.0));
        }
        c
    }
}

#[cfg(test)]
mod tests {
    use crate::css::{Css, Cx, Env, parse_all, to_css};

    fn color(s: &str) -> String {
        to_css(&parse_all(s, |p| super::Color::parse(p, &Cx::new(Env::default()))).unwrap_or_else(|_| panic!("{s}")))
    }

    #[test]
    fn parse_and_serialize() {
        for (input, want) in [
            ("RED", "rgb(255, 0, 0)"),
            ("#0f08", "rgba(0, 255, 0, 0.533)"),
            ("rgb(1 2 3 / 50%)", "rgba(1, 2, 3, 0.5)"),
            ("rgba(1,2,3,.25)", "rgba(1, 2, 3, 0.25)"),
            ("hsl(120deg 100% 25%)", "rgb(0, 128, 0)"),
            ("hsl(210, 40%, 96.1%)", "rgb(241, 245, 249)"),
            ("hwb(0 50% 0%)", "rgb(255, 128, 128)"),
            ("oklch(70% 0.1 200)", "oklch(0.7 0.1 200)"),
            ("lab(50% 40 none / 0.5)", "lab(50 40 none / 0.5)"),
            ("color(display-p3 1 0 0)", "color(display-p3 1 0 0)"),
            ("currentColor", "currentcolor"),
            ("color-mix(in srgb, red, blue)", "color(srgb 0.5 0 0.5)"),
            ("color-mix(in srgb, red 50%, transparent)", "color(srgb 1 0 0 / 0.5)"),
            ("color-mix(in hsl, red, lime)", "color(srgb 1 1 0)"),
            ("rgb(from red r g b / 40%)", "color(srgb 1 0 0 / 0.4)"),
            ("oklch(from oklch(0.5 0.2 30) calc(l + 0.1) c h)", "oklch(0.6 0.2 30)"),
            ("light-dark(red, blue)", "rgb(255, 0, 0)"),
            ("ButtonFace", "rgb(239, 239, 239)"),
        ] {
            assert_eq!(color(input), want, "{input}");
        }
    }

    #[test]
    fn conversions_round_trip() {
        for name in super::ColorSpace::ALL {
            let c = super::AbsoluteColor::rgba8(200, 100, 50, 1.0);
            assert_eq!(c.to_space(*name).to_rgba8(), [200, 100, 50, 255], "{name:?}");
        }
        let red = super::AbsoluteColor::rgba8(255, 0, 0, 1.0).to_space(super::ColorSpace::Oklch).components;
        assert!((red[0] - 0.628).abs() < 1e-3 && (red[1] - 0.2577).abs() < 1e-3 && (red[2] - 29.23).abs() < 0.05, "{red:?}");
    }
}
