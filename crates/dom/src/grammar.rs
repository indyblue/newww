//! `Css` implementations for the value types, plus `Grammar` markers for properties whose
//! syntax is not implied by the Rust type (an `Option<f32>` may be `none | <length>` or
//! `auto | <integer>`).

use crate::color::{Color, Interpolation};
use crate::color_parse::{interpolation, write_interpolation};
use crate::css::*;
use crate::values::*;
use cssparser::{ParseError, Parser, Token};
use std::marker::PhantomData;
use std::rc::Rc;

pub trait Grammar {
    type T: Clone + PartialEq + 'static;
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self::T>;
    /// Check a single item of a comma-separated list, or the whole value of anything else.
    fn parse_item(p: &mut Parser, cx: &Cx) -> Res<()> {
        Self::parse(p, cx).map(|_| ())
    }
    fn write(v: &Self::T, out: &mut String);
    fn combine(_a: &Self::T, _b: &Self::T, _t: Mix) -> Option<Self::T> {
        None
    }
}

/// The type's own syntax.
pub struct K<T>(PhantomData<T>);
impl<T: Css + 'static> Grammar for K<T> {
    type T = T;
    fn parse(p: &mut Parser, cx: &Cx) -> Res<T> {
        T::parse(p, cx)
    }
    fn write(v: &T, out: &mut String) {
        v.write(out);
    }
    fn combine(a: &T, b: &T, t: Mix) -> Option<T> {
        T::combine(a, b, t)
    }
}

/// Behind an `Rc`.
pub struct Shared<G>(PhantomData<G>);
impl<G: Grammar> Grammar for Shared<G> {
    type T = Rc<G::T>;
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self::T> {
        G::parse(p, cx).map(Rc::new)
    }
    fn write(v: &Self::T, out: &mut String) {
        G::write(v, out);
    }
    fn combine(a: &Self::T, b: &Self::T, t: Mix) -> Option<Self::T> {
        G::combine(a, b, t).map(Rc::new)
    }
}

fn combine_lists<G: Grammar>(a: &[G::T], b: &[G::T], t: Mix) -> Option<Rc<[G::T]>> {
    let pairs = repeated(a, b)?.map(|(a, b)| if a == b && matches!(t, Mix::At(_)) { Some(a.clone()) } else { G::combine(a, b, t) });
    pairs.collect()
}

/// Pairs of items from two lists, each repeated until both end together.
fn repeated<'a, T>(a: &'a [T], b: &'a [T]) -> Option<impl Iterator<Item = (&'a T, &'a T)>> {
    let n = (1..=b.len()).map(|k| k * a.len()).find(|n| n % b.len() == 0)?;
    Some((0..n).map(|i| (&a[i % a.len()], &b[i % b.len()])))
}

/// Comma-separated layers, never empty.
pub struct List<G>(PhantomData<G>);
impl<G: Grammar> Grammar for List<G> {
    type T = Rc<[G::T]>;
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self::T> {
        p.parse_comma_separated(|p| G::parse(p, cx)).map(Into::into)
    }
    fn parse_item(p: &mut Parser, cx: &Cx) -> Res<()> {
        G::parse(p, cx).map(|_| ())
    }
    fn write(v: &Self::T, out: &mut String) {
        join(out, v, ", ", G::write);
    }
    fn combine(a: &Self::T, b: &Self::T, t: Mix) -> Option<Self::T> {
        combine_lists::<G>(a, b, t)
    }
}

fn space_list<T>(p: &mut Parser, mut f: impl FnMut(&mut Parser) -> Res<T>) -> Res<Vec<T>> {
    let mut v = vec![f(p)?];
    while let Ok(x) = p.try_parse(&mut f) {
        v.push(x);
    }
    Ok(v)
}

/// Space-separated, never empty.
pub struct Spaced<G>(PhantomData<G>);
impl<G: Grammar> Grammar for Spaced<G> {
    type T = Rc<[G::T]>;
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self::T> {
        space_list(p, |p| G::parse(p, cx)).map(Into::into)
    }
    fn write(v: &Self::T, out: &mut String) {
        join(out, v, " ", G::write);
    }
    fn combine(a: &Self::T, b: &Self::T, t: Mix) -> Option<Self::T> {
        combine_lists::<G>(a, b, t)
    }
}

macro_rules! option_grammar {
    ($($(#[$m:meta])* $name:ident = $kw:literal;)*) => {$(
        $(#[$m])*
        pub struct $name<G>(PhantomData<G>);
        impl<G: Grammar> Grammar for $name<G> {
            type T = Option<G::T>;
            fn parse(p: &mut Parser, cx: &Cx) -> Res<Self::T> {
                if ident(p, $kw) { Ok(None) } else { G::parse(p, cx).map(Some) }
            }
            fn write(v: &Self::T, out: &mut String) {
                match v {
                    Some(v) => G::write(v, out),
                    None => out.push_str($kw),
                }
            }
            fn combine(a: &Self::T, b: &Self::T, t: Mix) -> Option<Self::T> {
                Some(Some(G::combine(a.as_ref()?, b.as_ref()?, t)?))
            }
        }
    )*};
}
option_grammar! {
    AutoOr = "auto";
    NoneOr = "none";
    NormalOr = "normal";
}

macro_rules! scalar_grammars {
    ($($(#[$m:meta])* $name:ident: $t:ty = |$p:ident, $cx:ident| $parse:expr, |$v:ident, $out:ident| $write:expr, $combine:expr;)*) => {$(
        $(#[$m])*
        pub struct $name;
        impl Grammar for $name {
            type T = $t;
            fn parse($p: &mut Parser, $cx: &Cx) -> Res<$t> { $parse }
            fn write($v: &$t, $out: &mut String) { $write }
            fn combine(a: &$t, b: &$t, t: Mix) -> Option<$t> {
                let f: fn(&$t, &$t, Mix) -> Option<$t> = $combine;
                f(a, b, t)
            }
        }
    )*};
}

fn mix(a: &f32, b: &f32, t: Mix) -> Option<f32> {
    Some(combine(*a, *b, t))
}
fn mix_pos(a: &f32, b: &f32, t: Mix) -> Option<f32> {
    Some(combine(*a, *b, t).max(0.0))
}

fn below_zero(v: &f32) -> bool {
    *v < 0.0
}

scalar_grammars! {
    /// A length in px.
    Len: f32 = |p, cx| length(p, cx), |v, out| write_px(out, *v), mix;
    PosLen: f32 = |p, cx| non_negative(p, |p| length(p, cx), below_zero), |v, out| write_px(out, *v), mix_pos;
    PosNum: f32 = |p, cx| non_negative(p, |p| number(p, cx), below_zero), |v, out| write_num(out, *v), mix_pos;
    /// Border and outline widths, with keywords.
    LineWidth: f32 = |p, cx| line_width(p, cx), |v, out| write_px(out, *v), mix_pos;
    /// `<number> | <percentage>` clamped to 0..=1.
    Alpha: f32 = |p, cx| number_or_percent(p, cx).map(|v| v.clamp(0.0, 1.0)), |v, out| write_num(out, *v), |a, b, t| Some(combine(*a, *b, t).clamp(0.0, 1.0));
    /// `letter-spacing`, `word-spacing`
    Spacing: f32 = |p, cx| if ident(p, "normal") { Ok(0.0) } else {
        match LengthPercentage::parse(p, cx)? {
            LengthPercentage::Px(v) => Ok(v),
            v => Ok(v.resolve(cx.uses(Deps::FONT).em)),
        }
    }, |v, out| if *v == 0.0 { out.push_str("normal") } else { write_px(out, *v) }, mix;
    /// The `color` property itself: `currentcolor` is the parent's color.
    OwnColor: Color = |p, cx| Ok(match Color::parse(p, cx)? {
        Color::CurrentColor => cx.uses(Deps::COLOR).color.into(),
        c => c,
    }), |v, out| v.write(out), Color::combine;
    FontSize: f32 = |p, cx| font_size(p, cx), |v, out| write_px(out, *v), mix_pos;
    FontWeight: f32 = |p, cx| font_weight(p, cx), |v, out| write_num(out, *v), |a, b, t| Some(combine(*a, *b, t).clamp(1.0, 1000.0));
    FontStretch: f32 = |p, cx| font_stretch(p, cx), |v, out| write_unit(out, v * 100.0, "%"), mix_pos;
    Family: Rc<[FontFamily]> = |p, _cx| p.parse_comma_separated(family).map(Into::into), |v, out| join(out, v, ", ", write_family), |_, _, _| None;
    /// Non-negative `<length-percentage>`.
    PosLp: LengthPercentage = |p, cx| non_negative(p, |p| LengthPercentage::parse(p, cx), LengthPercentage::is_negative), |v, out| v.write(out), LengthPercentage::combine;
    /// SVG lengths may be unitless.
    SvgLen: LengthPercentage = |p, cx| match p.try_parse(|p| number(p, cx)) {
        Ok(v) => Ok(LengthPercentage::Px(v)),
        Err(_) => LengthPercentage::parse(p, cx),
    }, |v, out| v.write(out), LengthPercentage::combine;
    SvgOpacity: f32 = |p, cx| number_or_percent(p, cx).map(|v| v.clamp(0.0, 1.0)), |v, out| write_num(out, *v), mix;
    PositiveInt: u32 = |p, cx| u32::try_from(integer(p, cx)?).ok().filter(|v| *v > 0).ok_or_else(ParseError::unexpected_token), |v, out| write_num(out, *v as f32),
        |a, b, t| Some(combine(*a as f32, *b as f32, t).round().max(1.0) as u32);
    /// `auto` or `rect()`, with or without commas.
    Clip: ClipPath = |p, cx| {
        if ident(p, "auto") {
            return Ok(ClipPath::None);
        }
        p.expect_function_matching("rect")?;
        let [top, right, bottom, left] = p.parse_nested_block(|p| -> Res<[LengthPercentage; 4]> {
            let mut v = [0.0, 1.0, 1.0, 0.0].map(LengthPercentage::Percent);
            for (i, v) in v.iter_mut().enumerate() {
                if i > 0 {
                    let _ = p.try_parse(|p| p.expect_comma());
                }
                if !ident(p, "auto") {
                    *v = LengthPercentage::parse(p, cx)?;
                }
            }
            Ok(v)
        })?;
        let sides = Sides { top, right: right.measured_from_end(), bottom: bottom.measured_from_end(), left };
        Ok(ClipPath::Shape(Rc::new(BasicShape::Inset { sides, radius: Default::default() }), GeometryBox::BorderBox))
    }, |v, out| if *v == ClipPath::None { out.push_str("auto") } else { v.write(out) }, |_, _, _| None;
    /// `none` or space-separated container names.
    Names: Rc<[Str]> = |p, _cx| if ident(p, "none") { Ok(Rc::new([])) } else { space_list(p, custom_ident).map(Into::into) },
        |v, out| if v.is_empty() { out.push_str("none") } else { join(out, v, " ", |s, out| write_ident(out, s)) }, |_, _, _| None;
    /// SVG markers: `none` or a local reference, stored without the hash.
    Marker: Str = |p, _cx| if ident(p, "none") { Ok("".into()) } else { Ok(p.expect_url()?.trim_start_matches('#').into()) },
        |v, out| if v.is_empty() { out.push_str("none") } else { write_url(out, &format!("#{v}")) }, |_, _, _| None;
    PairLen: (f32, f32) = |p, cx| {
        let x = PosLen::parse(p, cx)?;
        Ok((x, p.try_parse(|p| PosLen::parse(p, cx)).unwrap_or(x)))
    }, |v, out| {
        write_px(out, v.0);
        out.push(' ');
        write_px(out, v.1);
    }, |a, b, t| Some((combine(a.0, b.0, t), combine(a.1, b.1, t)));
    PosX: LengthPercentage = |p, cx| axis(p, cx, "left", "right"), |v, out| v.write(out), LengthPercentage::combine;
    PosY: LengthPercentage = |p, cx| axis(p, cx, "top", "bottom"), |v, out| v.write(out), LengthPercentage::combine;
    Seconds: f32 = |p, cx| time(p, cx), |v, out| write_unit(out, *v, "s"), |_, _, _| None;
    Iterations: f32 = |p, cx| if ident(p, "infinite") { Ok(f32::INFINITY) } else { PosNum::parse(p, cx) }, |v, out| write_num_or(out, *v, "infinite"), |_, _, _| None;
    /// Animation name; empty is `none`.
    AnimationName: Str = |p, _cx| if ident(p, "none") { Ok("".into()) } else {
        match p.try_parse(|p| p.expect_string_cloned()) {
            Ok(s) if s.is_empty() => bad(),
            Ok(s) => Ok((&*s).into()),
            Err(_) => custom_ident(p),
        }
    }, |v, out| {
        let keyword = v.eq_ignore_ascii_case("none") || v.eq_ignore_ascii_case("default") || CssWide::from_name(v).is_some();
        match &**v {
            "" => out.push_str("none"),
            _ if keyword => write_string(out, v),
            _ => write_ident(out, v),
        }
    }, |_, _, _| None;
    SnapAlign: (ScrollSnapAlign, ScrollSnapAlign) = |p, cx| {
        let a = ScrollSnapAlign::parse(p, cx)?;
        Ok((a, opt(p, cx).unwrap_or(a)))
    }, |v, out| write_pair(&v.0, &v.1, out), |_, _, _| None;
    BorderImageRepeat: (BorderImageRepeatStyle, BorderImageRepeatStyle) = |p, cx| {
        let a = BorderImageRepeatStyle::parse(p, cx)?;
        Ok((a, opt(p, cx).unwrap_or(a)))
    }, |v, out| write_pair(&v.0, &v.1, out), |_, _, _| None;
}

fn write_num_or(out: &mut String, v: f32, infinite: &str) {
    if v.is_infinite() { out.push_str(infinite) } else { write_num(out, v) }
}

pub(crate) fn write_pair<T: Css>(a: &T, b: &T, out: &mut String) {
    a.write(out);
    if a != b {
        out.push(' ');
        b.write(out);
    }
}

pub(crate) fn line_width(p: &mut Parser, cx: &Cx) -> Res<f32> {
    for (name, v) in [("thin", 1.0), ("medium", 3.0), ("thick", 5.0)] {
        if ident(p, name) {
            return Ok(v);
        }
    }
    let v = PosLen::parse(p, cx)?;
    // Thin lines never vanish; wider ones snap down to whole pixels.
    Ok(if v > 0.0 && v < 1.0 { 1.0 } else { v.floor() })
}

impl<T: Css> Css for Aligned<T> {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        let safety = p.try_parse(|p| Safety::parse(p, cx)).unwrap_or_default();
        Ok(Aligned { to: T::parse(p, cx)?, safety })
    }
    fn write(&self, out: &mut String) {
        if self.safety != Safety::Default {
            out.push_str(self.safety.name());
            out.push(' ');
        }
        self.to.write(out);
    }
}

// ---------------------------------------------------------------------------------------------
// Fonts

fn font_size(p: &mut Parser, cx: &Cx) -> Res<f32> {
    const KEYWORDS: [(&str, f32); 8] = [
        ("xx-small", 9.0),
        ("x-small", 10.0),
        ("small", 13.0),
        ("medium", 16.0),
        ("large", 18.0),
        ("x-large", 24.0),
        ("xx-large", 32.0),
        ("xxx-large", 48.0),
    ];
    if let Ok(name) = p.try_parse(|p| p.expect_ident_cloned()) {
        if let Some((_, v)) = KEYWORDS.iter().find(|(k, _)| name.eq_ignore_ascii_case(k)) {
            return Ok(*v);
        }
        return match () {
            _ if name.eq_ignore_ascii_case("larger") => Ok(cx.uses(Deps::FONT).em * 1.2),
            _ if name.eq_ignore_ascii_case("smaller") => Ok(cx.uses(Deps::FONT).em / 1.2),
            _ => bad(),
        };
    }
    match PosLp::parse(p, cx)? {
        LengthPercentage::Px(v) => Ok(v),
        v => Ok(v.resolve(cx.uses(Deps::FONT).em).max(0.0)),
    }
}

fn font_weight(p: &mut Parser, cx: &Cx) -> Res<f32> {
    if let Ok(name) = p.try_parse(|p| p.expect_ident_cloned()) {
        let w = || cx.uses(Deps::FONT).weight;
        return match &*name.to_ascii_lowercase() {
            "normal" => Ok(400.0),
            "bold" => Ok(700.0),
            "bolder" => Ok(match w() {
                w if w < 350.0 => 400.0,
                w if w < 550.0 => 700.0,
                w => w.max(900.0),
            }),
            "lighter" => Ok(match w() {
                w if w < 550.0 => w.min(100.0),
                w if w < 750.0 => 400.0,
                _ => 700.0,
            }),
            _ => bad(),
        };
    }
    let v = number(p, cx)?;
    if (1.0..=1000.0).contains(&v) { Ok(v) } else { bad() }
}

fn font_stretch(p: &mut Parser, cx: &Cx) -> Res<f32> {
    const KEYWORDS: [(&str, f32); 9] = [
        ("normal", 1.0),
        ("ultra-condensed", 0.5),
        ("extra-condensed", 0.625),
        ("condensed", 0.75),
        ("semi-condensed", 0.875),
        ("semi-expanded", 1.125),
        ("expanded", 1.25),
        ("extra-expanded", 1.5),
        ("ultra-expanded", 2.0),
    ];
    KEYWORDS.iter().find(|(k, _)| ident(p, k)).map(|(_, v)| *v).map_or_else(|| non_negative(p, |p| percent(p, cx), below_zero), Ok)
}

fn family(p: &mut Parser) -> Res<FontFamily> {
    if let Ok(s) = p.try_parse(|p| p.expect_string_cloned()) {
        return Ok(FontFamily::Named((&*s).into()));
    }
    let mut name = p.expect_ident()?.to_string();
    while let Ok(next) = p.try_parse(|p| p.expect_ident_cloned()) {
        name.push(' ');
        name.push_str(&next);
    }
    if let Some(g) = GenericFamily::from_name(&name) {
        return Ok(FontFamily::Generic(g));
    }
    // The de facto generic names of macOS. Elsewhere Chrome skips them.
    if cfg!(target_os = "macos") && (name.eq_ignore_ascii_case("-apple-system") || name.eq_ignore_ascii_case("BlinkMacSystemFont")) {
        return Ok(FontFamily::Generic(GenericFamily::SystemUi));
    }
    if CssWide::from_name(&name).is_some() { bad() } else { Ok(FontFamily::Named(name.as_str().into())) }
}

fn write_family(f: &FontFamily, out: &mut String) {
    match f {
        FontFamily::Generic(g) => out.push_str(g.name()),
        FontFamily::Named(n) => {
            // Like browsers, quote anything that is not a single identifier.
            let plain = n.starts_with(|c: char| c.is_ascii_alphabetic()) && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            if plain { out.push_str(n) } else { write_string(out, n) }
        }
    }
}

impl Css for FontStyle {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        let name = p.expect_ident_cloned()?;
        match &*name.to_ascii_lowercase() {
            "normal" => Ok(Self::Normal),
            "italic" => Ok(Self::Italic),
            "oblique" => Ok(Self::Oblique(p.try_parse(|p| angle(p, cx)).unwrap_or(14.0))),
            _ => bad(),
        }
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Normal => out.push_str("normal"),
            Self::Italic => out.push_str("italic"),
            Self::Oblique(a) if *a == 14.0 => out.push_str("oblique"),
            Self::Oblique(a) => {
                out.push_str("oblique ");
                write_unit(out, *a, "deg");
            }
        }
    }
}

impl Css for LineHeight {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        if ident(p, "normal") {
            return Ok(Self::Normal);
        }
        if let Ok(n) = p.try_parse(|p| PosNum::parse(p, cx)) {
            return Ok(Self::Number(n));
        }
        match PosLp::parse(p, cx)? {
            LengthPercentage::Px(v) => Ok(Self::Px(v)),
            v => Ok(Self::Px(v.resolve(cx.uses(Deps::FONT).em).max(0.0))),
        }
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Normal => out.push_str("normal"),
            Self::Number(n) => write_num(out, *n),
            Self::Px(v) => write_px(out, *v),
        }
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        match (a, b) {
            (Self::Number(a), Self::Number(b)) => Some(Self::Number(combine(*a, *b, t).max(0.0))),
            (Self::Px(a), Self::Px(b)) => Some(Self::Px(combine(*a, *b, t).max(0.0))),
            _ => None,
        }
    }
}

/// `font-feature-settings` (`FEATURE = true`) and `font-variation-settings`.
pub struct FontSettings<const FEATURE: bool>;
impl<const FEATURE: bool> Grammar for FontSettings<FEATURE> {
    type T = Rc<[FontSetting]>;
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self::T> {
        if ident(p, "normal") {
            return Ok(Rc::new([]));
        }
        let one = |p: &mut Parser| -> Res<FontSetting> {
            let tag: [u8; 4] = p.expect_string()?.as_bytes().try_into().map_err(|_| ParseError::unexpected_token())?;
            let value = if FEATURE {
                if ident(p, "off") {
                    0.0
                } else if ident(p, "on") {
                    1.0
                } else {
                    p.try_parse(|p| integer(p, cx)).unwrap_or(1) as f32
                }
            } else {
                number(p, cx)?
            };
            Ok(FontSetting { tag, value })
        };
        p.parse_comma_separated(one).map(Into::into)
    }
    fn write(v: &Self::T, out: &mut String) {
        if v.is_empty() {
            return out.push_str("normal");
        }
        join(out, v, ", ", |s, out| {
            write_string(out, &String::from_utf8_lossy(&s.tag));
            if !FEATURE || s.value != 1.0 {
                out.push(' ');
                write_num(out, s.value);
            }
        });
    }
    fn combine(a: &Self::T, b: &Self::T, t: Mix) -> Option<Self::T> {
        let same = !FEATURE && a.len() == b.len() && a.iter().zip(&**b).all(|(a, b)| a.tag == b.tag);
        same.then(|| a.iter().zip(&**b).map(|(a, b)| FontSetting { tag: a.tag, value: combine(a.value, b.value, t) }).collect())
    }
}

impl Css for FontVariantList {
    fn parse(p: &mut Parser, _: &Cx) -> Res<Self> {
        if ident(p, "normal") {
            return Ok(Self::default());
        }
        let known = |p: &mut Parser| -> Res<Str> {
            let s = p.expect_ident()?.to_ascii_lowercase();
            if VARIANTS.contains(&s.as_str()) { Ok(s.as_str().into()) } else { bad() }
        };
        space_list(p, known).map(Self)
    }
    fn write(&self, out: &mut String) {
        if self.0.is_empty() {
            return out.push_str("normal");
        }
        join(out, &self.0, " ", |s, out| out.push_str(s));
    }
}

const VARIANTS: &[&str] = &[
    "none",
    "common-ligatures",
    "no-common-ligatures",
    "discretionary-ligatures",
    "no-discretionary-ligatures",
    "historical-ligatures",
    "no-historical-ligatures",
    "contextual",
    "no-contextual",
    "lining-nums",
    "oldstyle-nums",
    "proportional-nums",
    "tabular-nums",
    "diagonal-fractions",
    "stacked-fractions",
    "ordinal",
    "slashed-zero",
    "jis78",
    "jis83",
    "jis90",
    "jis04",
    "simplified",
    "traditional",
    "full-width",
    "proportional-width",
    "ruby",
    "sub",
    "super",
];

// ---------------------------------------------------------------------------------------------
// Text

impl Css for TabSize {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        match p.try_parse(|p| PosNum::parse(p, cx)) {
            Ok(v) => Ok(Self::Spaces(v)),
            Err(_) => PosLen::parse(p, cx).map(Self::Px),
        }
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Spaces(v) => write_num(out, *v),
            Self::Px(v) => write_px(out, *v),
        }
    }
}

impl Css for TextIndent {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        let (mut length, mut hanging, mut each_line) = (None, false, false);
        while !p.is_exhausted() {
            if !hanging && ident(p, "hanging") {
                hanging = true;
            } else if !each_line && ident(p, "each-line") {
                each_line = true;
            } else if length.is_none() {
                length = Some(LengthPercentage::parse(p, cx)?);
            } else {
                return bad();
            }
        }
        Ok(Self { length: length.ok_or_else(ParseError::unexpected_token)?, hanging, each_line })
    }
    fn write(&self, out: &mut String) {
        self.length.write(out);
        self.write_keywords(out);
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        let same = a.hanging == b.hanging && a.each_line == b.each_line;
        Some(Self { length: LengthPercentage::combine(&a.length, &b.length, t).filter(|_| same)?, ..b.clone() })
    }
}

impl TextIndent {
    pub(crate) fn write_keywords(&self, out: &mut String) {
        if self.hanging {
            out.push_str(" hanging");
        }
        if self.each_line {
            out.push_str(" each-line");
        }
    }
}

impl Css for HyphenateCharacter {
    fn parse(p: &mut Parser, _: &Cx) -> Res<Self> {
        if ident(p, "auto") { Ok(Self::Auto) } else { Ok(Self::String((&**p.expect_string()?).into())) }
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Auto => out.push_str("auto"),
            Self::String(s) => write_string(out, s),
        }
    }
}

impl Css for TextOverflow {
    fn parse(p: &mut Parser, _: &Cx) -> Res<Self> {
        if ident(p, "clip") {
            Ok(Self::Clip)
        } else if ident(p, "ellipsis") {
            Ok(Self::Ellipsis)
        } else {
            Ok(Self::String((&**p.expect_string()?).into()))
        }
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Clip => out.push_str("clip"),
            Self::Ellipsis => out.push_str("ellipsis"),
            Self::String(s) => write_string(out, s),
        }
    }
}

/// Space-separated keywords mapped to bit flags.
macro_rules! flags_css {
    ($t:ident, $none:literal, $($name:literal => $flag:expr),* $(,)?) => {
        impl Css for $t {
            fn parse(p: &mut Parser, _: &Cx) -> Res<Self> {
                if ident(p, $none) {
                    return Ok(Self::empty());
                }
                let one = |p: &mut Parser| -> Res<Self> {
                    let name = p.expect_ident()?.to_ascii_lowercase();
                    Ok(match name.as_str() { $($name => $flag,)* _ => return bad() })
                };
                Ok(space_list(p, one)?.into_iter().fold(Self::empty(), |a, b| a | b))
            }
            fn write(&self, out: &mut String) {
                if self.is_empty() {
                    return out.push_str($none);
                }
                let mut names = Vec::new();
                $(if ($flag).bits().count_ones() == 1 && self.contains($flag) { names.push($name); })*
                out.push_str(&names.join(" "));
            }
        }
    };
}

flags_css!(TextDecorationLine, "none", "underline" => Self::UNDERLINE, "overline" => Self::OVERLINE, "line-through" => Self::LINE_THROUGH, "blink" => Self::BLINK);
flags_css!(
    Contain, "none", "strict" => Self::SIZE | Self::LAYOUT | Self::PAINT | Self::STYLE, "content" => Self::LAYOUT | Self::PAINT | Self::STYLE,
    "size" => Self::SIZE, "inline-size" => Self::INLINE_SIZE, "layout" => Self::LAYOUT, "style" => Self::STYLE, "paint" => Self::PAINT,
);

impl Css for WillChange {
    fn parse(p: &mut Parser, _: &Cx) -> Res<Self> {
        let list = p.parse_comma_separated(|p| -> Res<Self> {
            Ok(match &*p.expect_ident()?.to_ascii_lowercase() {
                "auto" => Self::empty(),
                "transform" | "translate" | "rotate" | "scale" | "perspective" => Self::TRANSFORM,
                "opacity" => Self::OPACITY,
                "filter" | "backdrop-filter" | "-webkit-backdrop-filter" => Self::FILTER,
                "scroll-position" => Self::SCROLL_POSITION,
                "contents" => Self::CONTENTS,
                "position" | "z-index" => Self::POSITION,
                _ => Self::OTHER,
            })
        })?;
        Ok(list.into_iter().fold(Self::empty(), |a, b| a | b))
    }
    fn write(&self, out: &mut String) {
        const NAMES: [&str; 6] = ["transform", "opacity", "filter", "scroll-position", "contents", "position"];
        let names: Vec<_> = NAMES.iter().enumerate().filter(|(i, _)| self.bits() & (1 << i) != 0).map(|(_, n)| *n).collect();
        out.push_str(if names.is_empty() { "auto" } else { "" });
        out.push_str(&names.join(", "));
    }
}

impl Css for TextDecorationThickness {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        if ident(p, "auto") {
            Ok(Self::Auto)
        } else if ident(p, "from-font") {
            Ok(Self::FromFont)
        } else {
            LengthPercentage::parse(p, cx).map(Self::Length)
        }
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Auto => out.push_str("auto"),
            Self::FromFont => out.push_str("from-font"),
            Self::Length(l) => l.write(out),
        }
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        match (a, b) {
            (Self::Length(a), Self::Length(b)) => LengthPercentage::combine(a, b, t).map(Self::Length),
            _ => None,
        }
    }
}

/// `none` or comma-separated shadows. `BOX` allows spread and `inset`.
pub struct Shadows<const BOX: bool>;

fn shadow(p: &mut Parser, cx: &Cx, is_box: bool) -> Res<Shadow> {
    let mut s = Shadow { color: Color::CurrentColor, x: 0.0, y: 0.0, blur: 0.0, spread: 0.0, inset: false };
    let (mut color, mut lengths) = (false, false);
    loop {
        if is_box && !s.inset && ident(p, "inset") {
            s.inset = true;
        } else if !lengths && let Ok(x) = p.try_parse(|p| length(p, cx)) {
            lengths = true;
            s.x = x;
            s.y = length(p, cx)?;
            if let Ok(b) = p.try_parse(|p| PosLen::parse(p, cx)) {
                s.blur = b;
                if is_box {
                    s.spread = p.try_parse(|p| length(p, cx)).unwrap_or(0.0);
                }
            }
        } else if !color && let Some(c) = opt(p, cx) {
            color = true;
            s.color = c;
        } else {
            break;
        }
    }
    if lengths { Ok(s) } else { bad() }
}

pub(crate) fn write_shadow(s: &Shadow, out: &mut String, is_box: bool) {
    s.color.write(out);
    for v in [s.x, s.y, s.blur].into_iter().chain(is_box.then_some(s.spread)) {
        out.push(' ');
        write_px(out, v);
    }
    if s.inset {
        out.push_str(" inset");
    }
}

pub(crate) fn combine_shadow(a: &Shadow, b: &Shadow, t: Mix) -> Option<Shadow> {
    if a.inset != b.inset {
        return None;
    }
    Some(Shadow {
        color: Color::combine(&a.color, &b.color, t)?,
        x: combine(a.x, b.x, t),
        y: combine(a.y, b.y, t),
        blur: combine(a.blur, b.blur, t).max(0.0),
        spread: combine(a.spread, b.spread, t),
        inset: a.inset,
    })
}

impl<const BOX: bool> Grammar for Shadows<BOX> {
    type T = Rc<[Shadow]>;
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self::T> {
        if ident(p, "none") {
            return Ok(Rc::new([]));
        }
        p.parse_comma_separated(|p| shadow(p, cx, BOX)).map(Into::into)
    }
    fn write(v: &Self::T, out: &mut String) {
        if v.is_empty() {
            return out.push_str("none");
        }
        join(out, v, ", ", |s, out| write_shadow(s, out, BOX));
    }
    fn combine(a: &Self::T, b: &Self::T, t: Mix) -> Option<Self::T> {
        if t == Mix::Add {
            return Some(a.iter().chain(&**b).copied().collect());
        }
        // The shorter list is padded with invisible shadows.
        let pad = |o: &Shadow| Shadow { color: Color::TRANSPARENT, x: 0.0, y: 0.0, blur: 0.0, spread: 0.0, inset: o.inset };
        (0..a.len().max(b.len()))
            .map(|i| match (a.get(i), b.get(i)) {
                (Some(a), Some(b)) => combine_shadow(a, b, t),
                (Some(a), None) => combine_shadow(a, &pad(a), t),
                (None, Some(b)) => combine_shadow(&pad(b), b, t),
                (None, None) => None,
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------------------------
// Box

impl Css for LengthPercentageAuto {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        if ident(p, "auto") { Ok(Self::Auto) } else { LengthPercentage::parse(p, cx).map(Self::Length) }
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Auto => out.push_str("auto"),
            Self::Length(l) => l.write(out),
        }
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        match (a, b) {
            (Self::Length(a), Self::Length(b)) => LengthPercentage::combine(a, b, t).map(Self::Length),
            _ => None,
        }
    }
}

/// `Size` with the keyword that only some properties allow (`none` or `content`).
pub struct SizeOf<const MAX: bool, const BASIS: bool>;
impl<const MAX: bool, const BASIS: bool> Grammar for SizeOf<MAX, BASIS> {
    type T = Size;
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Size> {
        let keyword = p.try_parse(|p| -> Res<Size> {
            Ok(match &*p.expect_ident()?.to_ascii_lowercase() {
                "none" if MAX => Size::None,
                "auto" if !MAX => Size::Auto,
                "content" if BASIS => Size::Content,
                "min-content" | "-webkit-min-content" => Size::MinContent,
                "max-content" | "-webkit-max-content" => Size::MaxContent,
                "fit-content" | "-webkit-fit-content" | "-moz-fit-content" => Size::FitContent(None),
                "stretch" | "-webkit-fill-available" | "-moz-available" => Size::Stretch,
                _ => return bad(),
            })
        });
        if keyword.is_ok() {
            return keyword;
        }
        if p.try_parse(|p| p.expect_function_matching("fit-content")).is_ok() {
            return p.parse_nested_block(|p| PosLp::parse(p, cx)).map(|l| Size::FitContent(Some(l)));
        }
        PosLp::parse(p, cx).map(Size::Length)
    }
    fn write(v: &Size, out: &mut String) {
        match v {
            Size::Auto => out.push_str("auto"),
            Size::None => out.push_str("none"),
            Size::Content => out.push_str("content"),
            Size::Length(l) => l.write(out),
            Size::MinContent => out.push_str("min-content"),
            Size::MaxContent => out.push_str("max-content"),
            Size::FitContent(None) => out.push_str("fit-content"),
            Size::FitContent(Some(l)) => {
                out.push_str("fit-content(");
                l.write(out);
                out.push(')');
            }
            Size::Stretch => out.push_str("stretch"),
        }
    }
    fn combine(a: &Size, b: &Size, t: Mix) -> Option<Size> {
        match (a, b) {
            (Size::Length(a), Size::Length(b)) => LengthPercentage::combine(a, b, t).map(Size::Length),
            _ => None,
        }
    }
}

impl Css for ZIndex {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        if ident(p, "auto") { Ok(Self::Auto) } else { integer(p, cx).map(Self::Index) }
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Auto => out.push_str("auto"),
            Self::Index(i) => i.write(out),
        }
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        match (a, b) {
            (Self::Index(a), Self::Index(b)) => i32::combine(a, b, t).map(Self::Index),
            _ => None,
        }
    }
}

impl Css for OverflowClipMargin {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        let edge = |p: &mut Parser| {
            [GeometryBox::ContentBox, GeometryBox::PaddingBox, GeometryBox::BorderBox].into_iter().find(|e| ident(p, e.name()))
        };
        let before = edge(p);
        let margin = p.try_parse(|p| Len::parse(p, cx));
        let edge = before.or_else(|| edge(p));
        if edge.is_none() && margin.is_err() {
            return bad();
        }
        Ok(Self { edge: edge.unwrap_or(GeometryBox::PaddingBox), margin: margin.unwrap_or(0.0) })
    }
    fn write(&self, out: &mut String) {
        if self.edge == GeometryBox::PaddingBox {
            return write_px(out, self.margin);
        }
        out.push_str(self.edge.name());
        if self.margin != 0.0 {
            out.push(' ');
            write_px(out, self.margin);
        }
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        (a.edge == b.edge).then_some(Self { edge: a.edge, margin: combine(a.margin, b.margin, t) })
    }
}

impl Css for ContainIntrinsicSize {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        let auto = ident(p, "auto");
        Ok(Self { auto, length: if ident(p, "none") { None } else { Some(PosLen::parse(p, cx)?) } })
    }
    fn write(&self, out: &mut String) {
        if self.auto {
            out.push_str("auto ");
        }
        match self.length {
            Some(l) => write_px(out, l),
            None => out.push_str("none"),
        }
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        let (x, y) = (a.length?, b.length?);
        (a.auto == b.auto).then(|| Self { auto: a.auto, length: Some(combine(x, y, t).max(0.0)) })
    }
}

impl Css for AspectRatio {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        let mut auto = ident(p, "auto");
        let ratio = p.try_parse(|p| -> Res<(f32, f32)> {
            let w = PosNum::parse(p, cx)?;
            Ok((w, if slash(p) { PosNum::parse(p, cx)? } else { 1.0 }))
        });
        if ratio.is_ok() && !auto {
            auto = ident(p, "auto");
        }
        if ratio.is_err() && !auto { bad() } else { Ok(Self { auto, ratio: ratio.ok() }) }
    }
    fn write(&self, out: &mut String) {
        if self.auto {
            out.push_str("auto");
        }
        if let Some((w, h)) = self.ratio {
            if self.auto {
                out.push(' ');
            }
            write_num(out, w);
            out.push_str(" / ");
            write_num(out, h);
        }
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        let Mix::At(_) = t else { return None };
        let r = |v: &Self| v.ratio.filter(|r| !v.auto && r.0 > 0.0 && r.1 > 0.0).map(|r| (r.0 / r.1).ln());
        Some(Self { auto: false, ratio: Some((combine(r(a)?, r(b)?, t).exp(), 1.0)) })
    }
}

impl Css for VerticalAlign {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        let keyword = p.try_parse(|p| -> Res<Self> {
            Ok(match &*p.expect_ident()?.to_ascii_lowercase() {
                "baseline" => Self::Baseline,
                "sub" => Self::Sub,
                "super" => Self::Super,
                "text-top" => Self::TextTop,
                "text-bottom" => Self::TextBottom,
                "middle" | "-webkit-baseline-middle" => Self::Middle,
                "top" => Self::Top,
                "bottom" => Self::Bottom,
                _ => return bad(),
            })
        });
        keyword.or_else(|_| LengthPercentage::parse(p, cx).map(Self::Length))
    }
    fn write(&self, out: &mut String) {
        out.push_str(match self {
            Self::Baseline => "baseline",
            Self::Sub => "sub",
            Self::Super => "super",
            Self::TextTop => "text-top",
            Self::TextBottom => "text-bottom",
            Self::Middle => "middle",
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::Length(l) => return l.write(out),
        });
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        match (a, b) {
            (Self::Length(a), Self::Length(b)) => LengthPercentage::combine(a, b, t).map(Self::Length),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Positions

fn axis(p: &mut Parser, cx: &Cx, start: &str, end: &str) -> Res<LengthPercentage> {
    if ident(p, "center") {
        return Ok(LengthPercentage::Percent(0.5));
    }
    let measured_from_end = ident(p, end);
    if measured_from_end || ident(p, start) {
        let offset = opt::<LengthPercentage>(p, cx);
        return Ok(match (measured_from_end, offset) {
            (true, Some(o)) => o.measured_from_end(),
            (true, None) => LengthPercentage::Percent(1.0),
            (false, o) => o.unwrap_or(LengthPercentage::Percent(0.0)),
        });
    }
    LengthPercentage::parse(p, cx)
}

impl Css for Position {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        let x = |p: &mut Parser| axis(p, cx, "left", "right");
        let y = |p: &mut Parser| axis(p, cx, "top", "bottom");
        let vertical = |p: &mut Parser| -> Res<LengthPercentage> {
            // Only the keyword forms may come first.
            let state = p.state();
            let is = ident(p, "top") || ident(p, "bottom");
            p.reset(&state);
            if is { y(p) } else { bad() }
        };
        if let Ok(py) = p.try_parse(vertical) {
            let px = p.try_parse(x).unwrap_or(LengthPercentage::Percent(0.5));
            return Ok(Self { x: px, y: py });
        }
        // `center left` is the one keyword pair where the vertical part is ambiguous.
        let swapped = p.try_parse(|p| -> Res<LengthPercentage> {
            p.expect_ident_matching("center")?;
            let state = p.state();
            if !(ident(p, "left") || ident(p, "right")) {
                return bad();
            }
            p.reset(&state);
            x(p)
        });
        if let Ok(x) = swapped {
            return Ok(Self { x, y: LengthPercentage::Percent(0.5) });
        }
        // `left 10px top` against `left 10px`: an offset only counts if a vertical part follows.
        let four = p.try_parse(|p| -> Res<Self> {
            let state = p.state();
            if !(ident(p, "left") || ident(p, "right")) {
                return bad();
            }
            p.reset(&state);
            let px = x(p)?;
            let py = p.try_parse(vertical).or_else(|_| if ident(p, "center") { Ok(LengthPercentage::Percent(0.5)) } else { bad() })?;
            Ok(Self { x: px, y: py })
        });
        if four.is_ok() {
            return four;
        }
        let px = if ident(p, "left") {
            LengthPercentage::Percent(0.0)
        } else if ident(p, "right") {
            LengthPercentage::Percent(1.0)
        } else {
            x(p)?
        };
        let py = p.try_parse(y).unwrap_or(LengthPercentage::Percent(0.5));
        Ok(Self { x: px, y: py })
    }
    fn write(&self, out: &mut String) {
        self.x.write(out);
        out.push(' ');
        self.y.write(out);
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        Some(Self { x: LengthPercentage::combine(&a.x, &b.x, t)?, y: LengthPercentage::combine(&a.y, &b.y, t)? })
    }
}

impl Css for TransformOrigin {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        // Whether it can only be horizontal or vertical, and the value.
        let part = |p: &mut Parser| -> Res<(Option<bool>, LengthPercentage)> {
            for (name, horizontal, at) in [("left", true, 0.0), ("right", true, 1.0), ("top", false, 0.0), ("bottom", false, 1.0)] {
                if ident(p, name) {
                    return Ok((Some(horizontal), LengthPercentage::Percent(at)));
                }
            }
            Ok((None, if ident(p, "center") { LengthPercentage::Percent(0.5) } else { LengthPercentage::parse(p, cx)? }))
        };
        let a = part(p)?;
        let b = p.try_parse(part).unwrap_or((None, LengthPercentage::Percent(0.5)));
        let (x, y) = if a.0 == Some(false) || b.0 == Some(true) { (b, a) } else { (a, b) };
        if x.0 == Some(false) || y.0 == Some(true) {
            return bad();
        }
        Ok(Self { x: x.1, y: y.1, z: p.try_parse(|p| length(p, cx)).unwrap_or(0.0) })
    }
    fn write(&self, out: &mut String) {
        self.x.write(out);
        out.push(' ');
        self.y.write(out);
        if self.z != 0.0 {
            out.push(' ');
            write_px(out, self.z);
        }
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        Some(Self { x: LengthPercentage::combine(&a.x, &b.x, t)?, y: LengthPercentage::combine(&a.y, &b.y, t)?, z: combine(a.z, b.z, t) })
    }
}

impl Css for Radius {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        let x = PosLp::parse(p, cx)?;
        let y = p.try_parse(|p| PosLp::parse(p, cx)).unwrap_or_else(|_| x.clone());
        Ok(Self { x, y })
    }
    fn write(&self, out: &mut String) {
        write_pair(&self.x, &self.y, out);
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        Some(Self { x: LengthPercentage::combine(&a.x, &b.x, t)?, y: LengthPercentage::combine(&a.y, &b.y, t)? })
    }
}

// ---------------------------------------------------------------------------------------------
// Images and backgrounds

impl Css for Image {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        if ident(p, "none") {
            return Ok(Self::None);
        }
        if let Ok(url) = p.try_parse(|p| p.expect_url()) {
            return Ok(Self::Url((&*url).into()));
        }
        let name = p.expect_function()?.to_ascii_lowercase();
        p.parse_nested_block(|p| match name.as_str() {
            "image-set" | "-webkit-image-set" => p.parse_comma_separated(|p| image_option(p, cx)).map(|l| Self::Set(l.into())),
            _ => gradient(&name, p, cx).map(|g| Self::Gradient(Rc::new(g))),
        })
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::None => out.push_str("none"),
            Self::Url(u) => write_url(out, u),
            Self::Gradient(g) => write_gradient(g, out),
            Self::Set(options) => {
                out.push_str("image-set(");
                join(out, options, ", ", |o, out| {
                    o.image.write(out);
                    out.push(' ');
                    write_unit(out, o.density, "dppx");
                    if let Some(kind) = &o.kind {
                        out.push_str(" type(");
                        write_string(out, kind);
                        out.push(')');
                    }
                });
                out.push(')');
            }
        }
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        let (Self::Gradient(a), Self::Gradient(b), Mix::At(_)) = (a, b, t) else { return None };
        if a.kind != b.kind || a.repeating != b.repeating || a.stops.len() != b.stops.len() {
            return None;
        }
        let stops = a.stops.iter().zip(&b.stops).map(|(a, b)| match (a, b) {
            (GradientStop::Color { color: c, position: p }, GradientStop::Color { color: d, position: q }) => {
                let position = match (p, q) {
                    (Some(p), Some(q)) => Some(LengthPercentage::combine(p, q, t)?),
                    (None, None) => None,
                    _ => return None,
                };
                Some(GradientStop::Color { color: Color::combine(c, d, t)?, position })
            }
            (GradientStop::Hint(a), GradientStop::Hint(b)) => LengthPercentage::combine(a, b, t).map(GradientStop::Hint),
            _ => None,
        });
        Some(Self::Gradient(Rc::new(Gradient { stops: stops.collect::<Option<_>>()?, ..(**a).clone() })))
    }
}

/// One of `image-set()`.
fn image_option(p: &mut Parser, cx: &Cx) -> Res<ImageOption> {
    let image = match p.try_parse(|p| p.expect_string_cloned()) {
        Ok(s) => Image::Url((&*s).into()),
        Err(_) => Image::parse(p, cx)?,
    };
    if matches!(image, Image::None | Image::Set(_)) {
        return bad();
    }
    let (mut density, mut kind) = (None, None);
    while !p.is_exhausted() {
        if kind.is_none() && p.try_parse(|p| p.expect_function_matching("type")).is_ok() {
            kind = Some(p.parse_nested_block(|p| Ok::<Str, ParseError<()>>((&**p.expect_string()?).into()))?);
            continue;
        }
        let n = num(p, cx)?;
        match n.scalar() {
            Some(d) if density.is_none() && n.kind == Kind::Resolution => density = Some(d.max(0.0)),
            _ => return bad(),
        }
    }
    Ok(ImageOption { image, density: density.unwrap_or(1.0), kind })
}

fn side(p: &mut Parser) -> Res<(i8, i8)> {
    let one = |p: &mut Parser| -> Res<(i8, i8)> {
        Ok(match &*p.expect_ident()?.to_ascii_lowercase() {
            "left" => (-1, 0),
            "right" => (1, 0),
            "top" => (0, -1),
            "bottom" => (0, 1),
            _ => return bad(),
        })
    };
    let a = one(p)?;
    let b = p.try_parse(one).unwrap_or((0, 0));
    if a.0 * b.0 != 0 || a.1 * b.1 != 0 { bad() } else { Ok((a.0 + b.0, a.1 + b.1)) }
}

fn gradient(name: &str, p: &mut Parser, cx: &Cx) -> Res<Gradient> {
    let legacy = name.starts_with("-webkit-") || name.starts_with("-moz-");
    let name = name.trim_start_matches("-webkit-").trim_start_matches("-moz-");
    let repeating = name.starts_with("repeating-");
    let mut space = Interpolation::default();
    // `in <space>` may come before or after the shape.
    let mut interpolate = |p: &mut Parser| match p.try_parse(|p| interpolation(p, cx)) {
        Ok(i) => {
            space = i;
            true
        }
        Err(_) => false,
    };
    let mut seen = interpolate(p);
    let kind = match name.trim_start_matches("repeating-") {
        "linear-gradient" => {
            let direction = if ident(p, "to") {
                let (x, y) = side(p)?;
                Some(LinearDirection::To(x, y))
            } else if let Ok(a) = p.try_parse(|p| angle(p, cx)) {
                Some(LinearDirection::Angle(if legacy { 90.0 - a } else { a }))
            } else if legacy {
                // The prefixed syntax names the starting side.
                p.try_parse(side).ok().map(|(x, y)| LinearDirection::To(-x, -y))
            } else {
                None
            };
            seen |= direction.is_some();
            GradientKind::Linear(direction.unwrap_or(LinearDirection::Angle(180.0)))
        }
        "radial-gradient" => {
            let shape = p.try_parse(|p| radial_shape(p, cx));
            seen |= shape.is_ok();
            let position = at_position(p, cx)?;
            seen |= position.is_some();
            GradientKind::Radial {
                shape: shape.unwrap_or(RadialShape::Extent { circle: false, extent: RadialExtent::FarthestCorner }),
                position: position.unwrap_or(Position::CENTER),
            }
        }
        "conic-gradient" => {
            let from = if ident(p, "from") { Some(angle(p, cx)?) } else { None };
            let position = at_position(p, cx)?;
            seen |= from.is_some() || position.is_some();
            GradientKind::Conic { from: from.unwrap_or(0.0), position: position.unwrap_or(Position::CENTER) }
        }
        _ => return bad(),
    };
    seen |= interpolate(p);
    if seen {
        p.expect_comma()?;
    }
    let conic = matches!(kind, GradientKind::Conic { .. });
    let position = |p: &mut Parser| -> Res<LengthPercentage> {
        if !conic {
            return LengthPercentage::parse(p, cx);
        }
        let n = num(p, cx)?;
        match (n.kind, n.scalar()) {
            (Kind::Percent, Some(v)) => Ok(LengthPercentage::Percent(v)),
            (Kind::Angle, Some(v)) => Ok(LengthPercentage::Percent(v / 360.0)),
            (Kind::Number, Some(0.0)) => Ok(LengthPercentage::Percent(0.0)),
            _ => bad(),
        }
    };
    let mut stops = Vec::new();
    loop {
        if let Some(color) = opt::<Color>(p, cx) {
            let first = p.try_parse(position).ok();
            let second = if first.is_some() { p.try_parse(position).ok() } else { None };
            stops.push(GradientStop::Color { color, position: first });
            if second.is_some() {
                stops.push(GradientStop::Color { color, position: second });
            }
        } else {
            let hint = position(p)?;
            if let Some(c) = opt::<Color>(p, cx) {
                // Position before color.
                stops.push(GradientStop::Color { color: c, position: Some(hint) });
            } else {
                stops.push(GradientStop::Hint(hint));
            }
        }
        if !comma(p) {
            break;
        }
    }
    let colors = stops.iter().filter(|s| matches!(s, GradientStop::Color { .. })).count();
    let edges = matches!(stops.first(), Some(GradientStop::Hint(_))) || matches!(stops.last(), Some(GradientStop::Hint(_)));
    if colors == 0 || edges { bad() } else { Ok(Gradient { kind, repeating, stops, interpolation: space }) }
}

fn at_position(p: &mut Parser, cx: &Cx) -> Res<Option<Position>> {
    if ident(p, "at") { Position::parse(p, cx).map(Some) } else { Ok(None) }
}

fn radial_shape(p: &mut Parser, cx: &Cx) -> Res<RadialShape> {
    let mut circle = None;
    let mut size: Option<RadialShape> = None;
    loop {
        if circle.is_none() && ident(p, "circle") {
            circle = Some(true);
        } else if circle.is_none() && ident(p, "ellipse") {
            circle = Some(false);
        } else if size.is_none()
            && let Some(extent) = opt::<RadialExtent>(p, cx)
        {
            size = Some(RadialShape::Extent { circle: false, extent });
        } else if size.is_none()
            && let Ok(rx) = p.try_parse(|p| PosLp::parse(p, cx))
        {
            size = Some(match (p.try_parse(|p| PosLp::parse(p, cx)), rx) {
                (Ok(ry), rx) => RadialShape::Ellipse(rx, ry),
                (Err(_), LengthPercentage::Px(r)) => RadialShape::Circle(r),
                _ => return bad(),
            });
        } else {
            break;
        }
    }
    match (circle, size) {
        (None, None) => bad(),
        (Some(false), Some(RadialShape::Circle(_))) | (Some(true), Some(RadialShape::Ellipse(..))) => bad(),
        (c, None) => Ok(RadialShape::Extent { circle: c == Some(true), extent: RadialExtent::FarthestCorner }),
        (c, Some(RadialShape::Extent { extent, .. })) => Ok(RadialShape::Extent { circle: c == Some(true), extent }),
        (_, Some(s)) => Ok(s),
    }
}

fn write_gradient(g: &Gradient, out: &mut String) {
    if g.repeating {
        out.push_str("repeating-");
    }
    let mut head = String::new();
    let mut part = |s: &str| {
        if !head.is_empty() {
            head.push(' ');
        }
        head.push_str(s);
    };
    let at = |position: &Position| if *position == Position::CENTER { String::new() } else { format!("at {}", to_css(position)) };
    out.push_str(match &g.kind {
        GradientKind::Linear(d) => {
            match d {
                LinearDirection::Angle(180.0) | LinearDirection::To(0, 1) => {}
                LinearDirection::Angle(a) => {
                    let mut s = String::new();
                    write_unit(&mut s, *a, "deg");
                    part(&s);
                }
                LinearDirection::To(x, y) => {
                    let y = ["top", "", "bottom"][(y + 1) as usize];
                    let x = ["left", "", "right"][(x + 1) as usize];
                    part(format!("to {x} {y}").trim().replace("  ", " ").as_str());
                }
            }
            "linear-gradient("
        }
        GradientKind::Radial { shape, position } => {
            let mut s = String::new();
            match shape {
                RadialShape::Circle(r) => write_px(&mut s, *r),
                RadialShape::Ellipse(x, y) => {
                    x.write(&mut s);
                    s.push(' ');
                    y.write(&mut s);
                }
                RadialShape::Extent { circle, extent } => {
                    if *circle {
                        s.push_str("circle");
                    }
                    if *extent != RadialExtent::FarthestCorner {
                        s.push_str(if *circle { " " } else { "" });
                        s.push_str(extent.name());
                    }
                }
            }
            for s in [s, at(position)] {
                if !s.is_empty() {
                    part(&s);
                }
            }
            "radial-gradient("
        }
        GradientKind::Conic { from, position } => {
            if *from != 0.0 {
                let mut s = String::from("from ");
                write_unit(&mut s, *from, "deg");
                part(&s);
            }
            let s = at(position);
            if !s.is_empty() {
                part(&s);
            }
            "conic-gradient("
        }
    });
    if g.interpolation != Interpolation::default() {
        let mut s = String::new();
        write_interpolation(g.interpolation, &mut s);
        part(&s);
    }
    if !head.is_empty() {
        out.push_str(&head);
        out.push_str(", ");
    }
    join(out, &g.stops, ", ", |s, out| match s {
        GradientStop::Color { color, position } => {
            color.write(out);
            if let Some(p) = position {
                out.push(' ');
                p.write(out);
            }
        }
        GradientStop::Hint(p) => p.write(out),
    });
    out.push(')');
}

impl Css for BackgroundSize {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        if ident(p, "cover") {
            return Ok(Self::Cover);
        }
        if ident(p, "contain") {
            return Ok(Self::Contain);
        }
        let x = AutoOr::<PosLp>::parse(p, cx)?;
        Ok(Self::Size(x, p.try_parse(|p| AutoOr::<PosLp>::parse(p, cx)).unwrap_or(None)))
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Cover => out.push_str("cover"),
            Self::Contain => out.push_str("contain"),
            Self::Size(x, y) => {
                AutoOr::<PosLp>::write(x, out);
                if y.is_some() {
                    out.push(' ');
                    AutoOr::<PosLp>::write(y, out);
                }
            }
        }
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        let axis = |a: &Option<LengthPercentage>, b: &Option<LengthPercentage>| if a == b && matches!(t, Mix::At(_)) { Some(a.clone()) } else { AutoOr::<PosLp>::combine(a, b, t) };
        match (a, b) {
            (Self::Size(ax, ay), Self::Size(bx, by)) => Some(Self::Size(axis(ax, bx)?, axis(ay, by)?)),
            _ => None,
        }
    }
}

impl Css for BackgroundRepeat {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        use RepeatStyle::*;
        if ident(p, "repeat-x") {
            return Ok(Self { x: Repeat, y: NoRepeat });
        }
        if ident(p, "repeat-y") {
            return Ok(Self { x: NoRepeat, y: Repeat });
        }
        let x = RepeatStyle::parse(p, cx)?;
        Ok(Self { x, y: opt(p, cx).unwrap_or(x) })
    }
    fn write(&self, out: &mut String) {
        match (self.x, self.y) {
            (RepeatStyle::Repeat, RepeatStyle::NoRepeat) => out.push_str("repeat-x"),
            (RepeatStyle::NoRepeat, RepeatStyle::Repeat) => out.push_str("repeat-y"),
            (x, y) => write_pair(&x, &y, out),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Border images

impl Css for BorderImageLength {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        if ident(p, "auto") {
            return Ok(Self::Auto);
        }
        match p.try_parse(|p| PosNum::parse(p, cx)) {
            Ok(n) => Ok(Self::Number(n)),
            Err(_) => PosLp::parse(p, cx).map(Self::Length),
        }
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Auto => out.push_str("auto"),
            Self::Number(n) => write_num(out, *n),
            Self::Length(l) => l.write(out),
        }
    }
}

impl<T: Css> Css for Sides<T> {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        sides(p, |p| T::parse(p, cx))
    }
    fn write(&self, out: &mut String) {
        write_four([&self.top, &self.right, &self.bottom, &self.left].map(to_css), out);
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        Some(Self {
            top: T::combine(&a.top, &b.top, t)?,
            right: T::combine(&a.right, &b.right, t)?,
            bottom: T::combine(&a.bottom, &b.bottom, t)?,
            left: T::combine(&a.left, &b.left, t)?,
        })
    }
}

/// One to four values with the usual CSS fill-in rules.
pub(crate) fn four<T: Clone>(p: &mut Parser, mut f: impl FnMut(&mut Parser) -> Res<T>) -> Res<[T; 4]> {
    let a = f(p)?;
    let b = p.try_parse(&mut f).unwrap_or_else(|_| a.clone());
    let c = p.try_parse(&mut f).unwrap_or_else(|_| a.clone());
    let d = p.try_parse(&mut f).unwrap_or_else(|_| b.clone());
    Ok([a, b, c, d])
}

fn sides<T: Clone>(p: &mut Parser, f: impl FnMut(&mut Parser) -> Res<T>) -> Res<Sides<T>> {
    let [top, right, bottom, left] = four(p, f)?;
    Ok(Sides { top, right, bottom, left })
}

pub(crate) fn write_four([a, b, c, d]: [String; 4], out: &mut String) {
    let n = if b != d {
        4
    } else if a != c {
        3
    } else if a != b {
        2
    } else {
        1
    };
    out.push_str(&[a, b, c, d][..n].join(" "));
}

impl Css for BorderImageSlice {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        let before = ident(p, "fill");
        let sides = Sides::parse(p, cx)?;
        Ok(Self { sides, fill: before || ident(p, "fill") })
    }
    fn write(&self, out: &mut String) {
        self.sides.write(out);
        if self.fill {
            out.push_str(" fill");
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Grid

impl Css for TrackBreadth {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        let keyword = p.try_parse(|p| -> Res<Self> {
            Ok(match &*p.expect_ident()?.to_ascii_lowercase() {
                "auto" => Self::Auto,
                "min-content" => Self::MinContent,
                "max-content" => Self::MaxContent,
                _ => return bad(),
            })
        });
        if keyword.is_ok() {
            return keyword;
        }
        let flex = p.try_parse(|p| -> Res<Self> {
            match p.next()? {
                Token::Dimension { value, unit, .. } if unit.eq_ignore_ascii_case("fr") && *value >= 0.0 => Ok(Self::Flex(*value)),
                _ => bad(),
            }
        });
        flex.or_else(|_| PosLp::parse(p, cx).map(Self::Length))
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Auto => out.push_str("auto"),
            Self::MinContent => out.push_str("min-content"),
            Self::MaxContent => out.push_str("max-content"),
            Self::Flex(v) => write_unit(out, *v, "fr"),
            Self::Length(l) => l.write(out),
        }
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        match (a, b) {
            (Self::Flex(a), Self::Flex(b)) => Some(Self::Flex(combine(*a, *b, t).max(0.0))),
            (Self::Length(a), Self::Length(b)) => LengthPercentage::combine(a, b, t).map(Self::Length),
            _ => (a == b).then(|| a.clone()),
        }
    }
}

impl Css for TrackSize {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        if p.try_parse(|p| p.expect_function_matching("minmax")).is_ok() {
            return p.parse_nested_block(|p| {
                let min = TrackBreadth::parse(p, cx)?;
                p.expect_comma()?;
                let max = TrackBreadth::parse(p, cx)?;
                if matches!(min, TrackBreadth::Flex(_)) { bad() } else { Ok(Self::MinMax(min, max)) }
            });
        }
        if p.try_parse(|p| p.expect_function_matching("fit-content")).is_ok() {
            return p.parse_nested_block(|p| PosLp::parse(p, cx).map(Self::FitContent));
        }
        TrackBreadth::parse(p, cx).map(Self::Breadth)
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Breadth(b) => b.write(out),
            Self::MinMax(a, b) => {
                out.push_str("minmax(");
                a.write(out);
                out.push_str(", ");
                b.write(out);
                out.push(')');
            }
            Self::FitContent(l) => {
                out.push_str("fit-content(");
                l.write(out);
                out.push(')');
            }
        }
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        Some(match (a, b) {
            (Self::Breadth(a), Self::Breadth(b)) => Self::Breadth(TrackBreadth::combine(a, b, t)?),
            (Self::MinMax(a, b), Self::MinMax(c, d)) => Self::MinMax(TrackBreadth::combine(a, c, t)?, TrackBreadth::combine(b, d, t)?),
            _ => return None,
        })
    }
}

fn grid_ident(p: &mut Parser) -> Res<Str> {
    let name = custom_ident(p)?;
    if name.eq_ignore_ascii_case("auto") || name.eq_ignore_ascii_case("span") { bad() } else { Ok(name) }
}

/// `[a b]`, possibly absent.
fn line_names(p: &mut Parser) -> Res<Vec<Str>> {
    if p.try_parse(|p| p.expect_square_bracket_block()).is_err() {
        return Ok(vec![]);
    }
    p.parse_nested_block(|p| {
        let mut v = Vec::new();
        while !p.is_exhausted() {
            v.push(grid_ident(p)?);
        }
        Ok(v)
    })
}

fn write_line_names(names: &[Str], out: &mut String) {
    out.push('[');
    join(out, names, " ", |n, out| write_ident(out, n));
    out.push(']');
}

impl Css for TrackList {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        if ident(p, "none") {
            return Ok(Self::default());
        }
        let mut list = Self { subgrid: ident(p, "subgrid"), ..Self::default() };
        list.line_names.push(line_names(p)?);
        if list.subgrid {
            while !p.is_exhausted() && list.line_names.last().is_some_and(|n| !n.is_empty()) {
                list.line_names.push(line_names(p)?);
            }
            return Ok(list);
        }
        while !p.is_exhausted() {
            let item = if p.try_parse(|p| p.expect_function_matching("repeat")).is_ok() {
                p.parse_nested_block(|p| {
                    let count = if ident(p, "auto-fill") {
                        RepeatCount::AutoFill
                    } else if ident(p, "auto-fit") {
                        RepeatCount::AutoFit
                    } else {
                        RepeatCount::Count(PositiveInt::parse(p, cx)?.min(10_000))
                    };
                    p.expect_comma()?;
                    let mut names = vec![line_names(p)?];
                    let mut tracks = Vec::new();
                    while !p.is_exhausted() {
                        tracks.push(TrackSize::parse(p, cx)?);
                        names.push(line_names(p)?);
                    }
                    if tracks.is_empty() { bad() } else { Ok(TrackListItem::Repeat { count, tracks, line_names: names }) }
                })?
            } else {
                match p.try_parse(|p| TrackSize::parse(p, cx)) {
                    Ok(t) => TrackListItem::Track(t),
                    // `grid-template` continues with `/`.
                    Err(_) => break,
                }
            };
            list.items.push(item);
            list.line_names.push(line_names(p)?);
        }
        // An auto-repeat needs a fixed breadth on every track, including
        // tracks outside that repeat, so its repetition count can be resolved.
        let mut auto_repeat = false;
        let mut fixed = true;
        for item in &list.items {
            let tracks = match item {
                TrackListItem::Track(t) => std::slice::from_ref(t),
                TrackListItem::Repeat { count, tracks, .. } => {
                    if !matches!(count, RepeatCount::Count(_)) {
                        if auto_repeat {
                            return bad();
                        }
                        auto_repeat = true;
                    }
                    tracks.as_slice()
                }
            };
            use TrackBreadth::Length;
            fixed &= tracks.iter().all(|t| matches!(t, TrackSize::Breadth(Length(_)) | TrackSize::MinMax(Length(_), _) | TrackSize::MinMax(_, Length(_))));
        }
        if list.items.is_empty() || auto_repeat && !fixed { bad() } else { Ok(list) }
    }
    fn write(&self, out: &mut String) {
        if self.items.is_empty() && !self.subgrid {
            return out.push_str("none");
        }
        let mut parts: Vec<String> = Vec::new();
        if self.subgrid {
            parts.push("subgrid".into());
        }
        for (i, names) in self.line_names.iter().enumerate() {
            if !names.is_empty() {
                let mut s = String::new();
                write_line_names(names, &mut s);
                parts.push(s);
            }
            match self.items.get(i) {
                Some(TrackListItem::Track(t)) => parts.push(to_css(t)),
                Some(TrackListItem::Repeat { count, tracks, line_names }) => {
                    let mut s = String::from("repeat(");
                    match count {
                        RepeatCount::Count(n) => write_num(&mut s, *n as f32),
                        RepeatCount::AutoFill => s.push_str("auto-fill"),
                        RepeatCount::AutoFit => s.push_str("auto-fit"),
                    }
                    s.push(',');
                    for (i, names) in line_names.iter().enumerate() {
                        if !names.is_empty() {
                            s.push(' ');
                            write_line_names(names, &mut s);
                        }
                        if let Some(t) = tracks.get(i) {
                            s.push(' ');
                            t.write(&mut s);
                        }
                    }
                    s.push(')');
                    parts.push(s);
                }
                None => {}
            }
        }
        out.push_str(&parts.join(" "));
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        if a.items.len() != b.items.len() || a.subgrid || b.subgrid {
            return None;
        }
        let tracks = |a: &[TrackSize], b: &[TrackSize]| a.iter().zip(b).map(|(a, b)| TrackSize::combine(a, b, t)).collect::<Option<Vec<_>>>();
        let items = a.items.iter().zip(&b.items).map(|(a, b)| match (a, b) {
            (TrackListItem::Track(a), TrackListItem::Track(b)) => TrackSize::combine(a, b, t).map(TrackListItem::Track),
            (TrackListItem::Repeat { count, tracks: x, .. }, TrackListItem::Repeat { count: c, tracks: y, line_names })
                if count == c && x.len() == y.len() =>
            {
                Some(TrackListItem::Repeat { count: *count, tracks: tracks(x, y)?, line_names: line_names.clone() })
            }
            _ => None,
        });
        Some(Self { items: items.collect::<Option<_>>()?, line_names: b.line_names.clone(), subgrid: false })
    }
}

impl GridAreas {
    /// Build from one string per row. `None` if rows differ in length or areas are not rectangles.
    pub(crate) fn from_rows(rows: &[&str]) -> Option<Self> {
        // A run of dots is one empty cell, even when adjacent to a named cell.
        let mut cells = Vec::new();
        for row in rows {
            let mut names = Vec::new();
            for mut word in row.split_ascii_whitespace() {
                while !word.is_empty() {
                    if word.starts_with('.') {
                        names.push(".");
                        word = word.trim_start_matches('.');
                    } else {
                        let (name, rest) = word.split_at(word.find('.').unwrap_or(word.len()));
                        if !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | 128..)) {
                            return None;
                        }
                        names.push(name);
                        word = rest;
                    }
                }
            }
            cells.push(names);
        }
        let columns = cells.first()?.len();
        if columns == 0 || cells.iter().any(|r| r.len() != columns) {
            return None;
        }
        let mut out = Self { rows: cells.len() as u32, columns: columns as u32, ..Self::default() };
        for (y, row) in cells.iter().enumerate() {
            for (x, &name) in row.iter().enumerate() {
                if name == "." {
                    continue;
                }
                let (x, y) = (x as u32 + 1, y as u32 + 1);
                match out.areas.iter_mut().find(|a| &*a.name == name) {
                    Some(a) => {
                        a.row_end = a.row_end.max(y + 1);
                        a.column_start = a.column_start.min(x);
                        a.column_end = a.column_end.max(x + 1);
                    }
                    None => out.areas.push(GridArea { name: name.into(), row_start: y, row_end: y + 1, column_start: x, column_end: x + 1 }),
                }
            }
        }
        let rectangular = out
            .areas
            .iter()
            .all(|a| (a.row_start..a.row_end).all(|y| (a.column_start..a.column_end).all(|x| cells[y as usize - 1][x as usize - 1] == &*a.name)));
        out.strings = cells.iter().map(|r| r.join(" ").as_str().into()).collect();
        rectangular.then_some(out)
    }
}

impl Css for GridAreas {
    fn parse(p: &mut Parser, _: &Cx) -> Res<Self> {
        if ident(p, "none") {
            return Ok(Self::default());
        }
        let rows = space_list(p, |p| Ok(p.expect_string()?.to_string()))?;
        Self::from_rows(&rows.iter().map(|s| s.as_str()).collect::<Vec<_>>()).ok_or_else(ParseError::unexpected_token)
    }
    fn write(&self, out: &mut String) {
        if self.rows == 0 {
            return out.push_str("none");
        }
        join(out, &self.strings, " ", |s, out| write_string(out, s));
    }
}

impl Css for GridLine {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        if ident(p, "auto") {
            return Ok(Self::Auto);
        }
        let span = ident(p, "span");
        let (mut number, mut name) = (None, None);
        loop {
            if number.is_none()
                && let Ok(n) = p.try_parse(|p| integer(p, cx))
            {
                number = Some(n);
            } else if name.is_none()
                && let Ok(n) = p.try_parse(grid_ident)
            {
                name = Some(n);
            } else {
                break;
            }
        }
        match (span || ident(p, "span"), number, name) {
            (_, Some(0), _) => bad(),
            (true, Some(n), _) if n < 0 => bad(),
            (true, None, None) | (false, None, None) => bad(),
            (true, n, None) => Ok(Self::Span(n.unwrap_or(1) as u32)),
            (true, n, Some(s)) => Ok(Self::SpanNamed(s, n.unwrap_or(1) as u32)),
            (false, Some(n), None) => Ok(Self::Line(n)),
            (false, n, Some(s)) => Ok(Self::Named(s, n)),
        }
    }
    fn write(&self, out: &mut String) {
        let named = |out: &mut String, s: &str, n: Option<i32>| {
            if let Some(n) = n {
                n.write(out);
                out.push(' ');
            }
            write_ident(out, s);
        };
        match self {
            Self::Auto => out.push_str("auto"),
            Self::Line(n) => n.write(out),
            Self::Named(s, n) => named(out, s, *n),
            Self::Span(n) => {
                out.push_str("span ");
                (*n as i32).write(out);
            }
            Self::SpanNamed(s, n) => {
                out.push_str("span ");
                named(out, s, (*n != 1).then_some(*n as i32));
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Lists, content, UI

impl Css for ListStyleType {
    fn parse(p: &mut Parser, _: &Cx) -> Res<Self> {
        if ident(p, "none") {
            return Ok(Self::None);
        }
        if let Ok(s) = p.try_parse(|p| p.expect_string_cloned()) {
            return Ok(Self::String((&*s).into()));
        }
        let name = custom_ident(p)?.to_ascii_lowercase();
        Ok(if name == "disc" { Self::Disc } else { Self::Named(name.as_str().into()) })
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::None => out.push_str("none"),
            Self::Disc => out.push_str("disc"),
            Self::Named(n) => write_ident(out, n),
            Self::String(s) => write_string(out, s),
        }
    }
}

impl Css for Content {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        if ident(p, "normal") {
            return Ok(Self::Normal);
        }
        if ident(p, "none") {
            return Ok(Self::None);
        }
        let items = space_list(p, |p| content_item(p, cx))?;
        if slash(p) {
            // Alternative text for assistive technology.
            space_list(p, |p| content_item(p, cx))?;
        }
        Ok(Self::Items(items))
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Normal => out.push_str("normal"),
            Self::None => out.push_str("none"),
            Self::Items(v) => join(out, v, " ", write_content_item),
        }
    }
}

fn content_item(p: &mut Parser, cx: &Cx) -> Res<ContentItem> {
    if let Ok(s) = p.try_parse(|p| p.expect_string_cloned()) {
        return Ok(ContentItem::String((&*s).into()));
    }
    let quote = p.try_parse(|p| -> Res<ContentItem> {
        Ok(match &*p.expect_ident()?.to_ascii_lowercase() {
            "open-quote" => ContentItem::OpenQuote,
            "close-quote" => ContentItem::CloseQuote,
            "no-open-quote" => ContentItem::NoOpenQuote,
            "no-close-quote" => ContentItem::NoCloseQuote,
            _ => return bad(),
        })
    });
    if quote.is_ok() {
        return quote;
    }
    let function = p.try_parse(|p| -> Res<ContentItem> {
        let f = p.expect_function()?.to_ascii_lowercase();
        let decimal = || ListStyleType::Named("decimal".into());
        p.parse_nested_block(|p| match f.as_str() {
            "attr" => {
                let name = p.expect_ident()?.as_ref().into();
                let _ = p.try_parse(|p| p.expect_ident_matching("string"));
                let fallback = if comma(p) { p.expect_string()?.as_ref().into() } else { "".into() };
                Ok(ContentItem::Attr { name, fallback })
            }
            "counter" => {
                let name = custom_ident(p)?;
                let style = if comma(p) { ListStyleType::parse(p, cx)? } else { decimal() };
                Ok(ContentItem::Counter { name, style })
            }
            "counters" => {
                let name = custom_ident(p)?;
                p.expect_comma()?;
                let separator = p.expect_string()?.as_ref().into();
                let style = if comma(p) { ListStyleType::parse(p, cx)? } else { decimal() };
                Ok(ContentItem::Counters { name, separator, style })
            }
            _ => bad(),
        })
    });
    if function.is_ok() {
        return function;
    }
    match Image::parse(p, cx)? {
        Image::None => bad(),
        i => Ok(ContentItem::Image(i)),
    }
}

fn write_content_item(item: &ContentItem, out: &mut String) {
    let style = |s: &ListStyleType, out: &mut String| {
        if *s != ListStyleType::Named("decimal".into()) {
            out.push_str(", ");
            s.write(out);
        }
    };
    match item {
        ContentItem::String(s) => write_string(out, s),
        ContentItem::Image(i) => i.write(out),
        ContentItem::Counter { name, style: s } => {
            out.push_str("counter(");
            write_ident(out, name);
            style(s, out);
            out.push(')');
        }
        ContentItem::Counters { name, separator, style: s } => {
            out.push_str("counters(");
            write_ident(out, name);
            out.push_str(", ");
            write_string(out, separator);
            style(s, out);
            out.push(')');
        }
        ContentItem::OpenQuote => out.push_str("open-quote"),
        ContentItem::CloseQuote => out.push_str("close-quote"),
        ContentItem::NoOpenQuote => out.push_str("no-open-quote"),
        ContentItem::NoCloseQuote => out.push_str("no-close-quote"),
        ContentItem::Attr { name, fallback } => {
            out.push_str("attr(");
            write_ident(out, name);
            if !fallback.is_empty() {
                out.push_str(", ");
                write_string(out, fallback);
            }
            out.push(')');
        }
    }
}

/// `counter-reset` / `-set` (default 0) and `counter-increment` (default 1).
pub struct Counters<const DEFAULT: i32>;
impl<const DEFAULT: i32> Grammar for Counters<DEFAULT> {
    type T = Rc<[CounterChange]>;
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self::T> {
        if ident(p, "none") {
            return Ok(Rc::new([]));
        }
        let one = |p: &mut Parser| Ok(CounterChange { name: custom_ident(p)?, value: p.try_parse(|p| integer(p, cx)).unwrap_or(DEFAULT) });
        space_list(p, one).map(Into::into)
    }
    fn write(v: &Self::T, out: &mut String) {
        if v.is_empty() {
            return out.push_str("none");
        }
        join(out, v, " ", |c, out| {
            write_ident(out, &c.name);
            out.push(' ');
            c.value.write(out);
        });
    }
}

impl Css for Quotes {
    fn parse(p: &mut Parser, _: &Cx) -> Res<Self> {
        if ident(p, "auto") {
            return Ok(Self::Auto);
        }
        if ident(p, "none") {
            return Ok(Self::None);
        }
        space_list(p, |p| Ok((p.expect_string()?.as_ref().into(), p.expect_string()?.as_ref().into()))).map(Self::Pairs)
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Auto => out.push_str("auto"),
            Self::None => out.push_str("none"),
            Self::Pairs(v) => join(out, v, " ", |(a, b), out| {
                write_string(out, a);
                out.push(' ');
                write_string(out, b);
            }),
        }
    }
}

impl Css for Cursor {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        let mut images = Vec::new();
        while let Ok(url) = p.try_parse(|p| p.expect_url()) {
            let hotspot = p.try_parse(|p| Res::Ok((number(p, cx)?, number(p, cx)?))).ok();
            images.push(((&*url).into(), hotspot));
            p.expect_comma()?;
        }
        Ok(Self { images, kind: CursorKind::parse(p, cx)? })
    }
    fn write(&self, out: &mut String) {
        for (url, hotspot) in &self.images {
            write_url(out, url);
            if let Some((x, y)) = hotspot {
                out.push(' ');
                write_num(out, *x);
                out.push(' ');
                write_num(out, *y);
            }
            out.push_str(", ");
        }
        self.kind.write(out);
    }
}

impl Css for ColorScheme {
    fn parse(p: &mut Parser, _: &Cx) -> Res<Self> {
        if ident(p, "normal") {
            return Ok(Self::default());
        }
        let mut v = Self::default();
        for name in space_list(p, |p| Ok(p.expect_ident()?.to_ascii_lowercase()))? {
            match name.as_str() {
                "light" => v.light = true,
                "dark" => v.dark = true,
                "only" => v.only = true,
                _ => {}
            }
        }
        Ok(v)
    }
    fn write(&self, out: &mut String) {
        let names: Vec<_> = [(self.light, "light"), (self.dark, "dark"), (self.only, "only")].iter().filter(|n| n.0).map(|n| n.1).collect();
        out.push_str(if names.is_empty() { "normal" } else { "" });
        out.push_str(&names.join(" "));
    }
}

impl Css for ScrollbarColor {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        Ok(Self { thumb: Color::parse(p, cx)?, track: Color::parse(p, cx)? })
    }
    fn write(&self, out: &mut String) {
        self.thumb.write(out);
        out.push(' ');
        self.track.write(out);
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        Some(Self { thumb: Color::combine(&a.thumb, &b.thumb, t)?, track: Color::combine(&a.track, &b.track, t)? })
    }
}

impl Css for ScrollSnapType {
    fn parse(p: &mut Parser, _: &Cx) -> Res<Self> {
        let (x, y) = match &*p.expect_ident()?.to_ascii_lowercase() {
            "none" => return Ok(Self::default()),
            "x" | "inline" => (true, false),
            "y" | "block" => (false, true),
            "both" => (true, true),
            _ => return bad(),
        };
        let mandatory = ident(p, "mandatory");
        let _ = !mandatory && ident(p, "proximity");
        Ok(Self { x, y, mandatory })
    }
    fn write(&self, out: &mut String) {
        out.push_str(match (self.x, self.y) {
            (false, false) => return out.push_str("none"),
            (true, false) => "x",
            (false, true) => "y",
            (true, true) => "both",
        });
        if self.mandatory {
            out.push_str(" mandatory");
        }
    }
}

// ---------------------------------------------------------------------------------------------
// SVG

impl Css for Paint {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        if let Ok(url) = p.try_parse(|p| p.expect_url()) {
            let _ = ident(p, "none");
            return Ok(Self::Url((&*url).into(), opt(p, cx)));
        }
        let keyword = p.try_parse(|p| -> Res<Self> {
            Ok(match &*p.expect_ident()?.to_ascii_lowercase() {
                "none" => Self::None,
                "context-fill" => Self::ContextFill,
                "context-stroke" => Self::ContextStroke,
                _ => return bad(),
            })
        });
        keyword.or_else(|_| Color::parse(p, cx).map(Self::Color))
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::None => out.push_str("none"),
            Self::Color(c) => c.write(out),
            Self::Url(u, fallback) => {
                write_url(out, u);
                if let Some(c) = fallback {
                    out.push(' ');
                    c.write(out);
                }
            }
            Self::ContextFill => out.push_str("context-fill"),
            Self::ContextStroke => out.push_str("context-stroke"),
        }
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        match (a, b) {
            (Self::Color(a), Self::Color(b)) => Color::combine(a, b, t).map(Self::Color),
            _ => None,
        }
    }
}

/// `stroke-dasharray`: `none` or lengths separated by spaces or commas.
pub struct DashArray;
impl Grammar for DashArray {
    type T = Rc<[LengthPercentage]>;
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self::T> {
        if ident(p, "none") {
            return Ok(Rc::new([]));
        }
        let mut v = vec![SvgLen::parse(p, cx)?];
        while !p.is_exhausted() {
            comma(p);
            v.push(SvgLen::parse(p, cx)?);
        }
        Ok(v.into())
    }
    fn write(v: &Self::T, out: &mut String) {
        if v.is_empty() {
            return out.push_str("none");
        }
        join(out, v, ", ", |l, out| l.write(out));
    }
    fn combine(a: &Self::T, b: &Self::T, t: Mix) -> Option<Self::T> {
        if a.is_empty() || b.is_empty() {
            return None;
        }
        repeated(a, b)?.map(|(a, b)| LengthPercentage::combine(a, b, t)).collect()
    }
}
