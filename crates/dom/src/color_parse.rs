//! Color syntax: parsing and serialization.

use crate::color::*;
use crate::css::*;
use cssparser::{ParseError, Parser, Token};

pub(crate) fn parse(p: &mut Parser, cx: &Cx) -> Res<Color> {
    match p.next()?.clone() {
        Token::Hash(h) | Token::IDHash(h) => {
            let (r, g, b, a) = cssparser::color::parse_hash_color(h.as_bytes()).map_err(|_| ParseError::unexpected_token())?;
            Ok(AbsoluteColor::rgba8(r, g, b, a).into())
        }
        Token::Ident(name) => named(&name, cx).ok_or_else(ParseError::unexpected_token),
        Token::Function(name) => {
            let name = name.to_ascii_lowercase();
            p.parse_nested_block(|p| function(&name, p, cx))
        }
        _ => bad(),
    }
}

/// A color where `currentcolor` cannot stay symbolic.
fn absolute(p: &mut Parser, cx: &Cx) -> Res<AbsoluteColor> {
    Ok(match parse(p, cx)? {
        Color::Absolute(c) => c,
        Color::CurrentColor => cx.uses(Deps::COLOR).color,
    })
}

pub(crate) fn named(name: &str, cx: &Cx) -> Option<Color> {
    if name.eq_ignore_ascii_case("currentcolor") {
        return Some(Color::CurrentColor);
    }
    if name.eq_ignore_ascii_case("transparent") {
        return Some(Color::TRANSPARENT);
    }
    if let Ok((r, g, b)) = cssparser::color::parse_named_color(name) {
        return Some(AbsoluteColor::rgba8(r, g, b, 1.0).into());
    }
    let (light, dark) = system(&name.to_ascii_lowercase())?;
    let v = if cx.uses(Deps::SCHEME).dark { dark } else { light };
    let [a, r, g, b] = v.to_be_bytes();
    Some(AbsoluteColor::rgba8(r, g, b, a as f32 / 255.0).into())
}

/// (light, dark) as ARGB, close to Chromium's values.
fn system(name: &str) -> Option<(u32, u32)> {
    Some(match name {
        "canvas" | "window" | "background" | "appworkspace" | "scrollbar" => (0xffffffff, 0xff121212),
        "canvastext" | "windowtext" | "menutext" | "captiontext" | "infotext" | "-webkit-text" => (0xff000000, 0xffffffff),
        "field" => (0xffffffff, 0xff3b3b3b),
        "fieldtext" => (0xff000000, 0xffffffff),
        "buttonface" | "threedface" | "menu" | "activecaption" | "inactivecaption" | "infobackground" | "buttonhighlight" => (0xffefefef, 0xff6b6b6b),
        "buttontext" => (0xff000000, 0xffffffff),
        "buttonborder" | "threeddarkshadow" | "threedshadow" | "threedhighlight" | "threedlightshadow" | "buttonshadow" | "activeborder"
        | "inactiveborder" | "windowframe" => (0xff767676, 0xff858585),
        "graytext" | "inactivecaptiontext" => (0xff808080, 0xff808080),
        "highlight" | "selecteditem" => (0xffb5d5ff, 0xff3f638b),
        "highlighttext" | "selecteditemtext" => (0xff000000, 0xffffffff),
        "linktext" | "-webkit-link" => (0xff0000ee, 0xff9e9eff),
        "visitedtext" => (0xff551a8b, 0xffd0adf0),
        "activetext" | "-webkit-activelink" => (0xffff0000, 0xffff9e9e),
        "mark" => (0xffffff00, 0xffffff00),
        "marktext" => (0xff000000, 0xff000000),
        "accentcolor" => (0xff0075ff, 0xff99c8ff),
        "accentcolortext" => (0xffffffff, 0xff000000),
        "-webkit-focus-ring-color" => (0xff101010, 0xffffffff),
        _ => return None,
    })
}

/// How many internal units one `<number>` and `100%` stand for, per component.
fn units(space: ColorSpace) -> [(f32, f32); 3] {
    use ColorSpace::*;
    match space {
        Legacy => [(1.0 / 255.0, 1.0); 3],
        Hsl | Hwb => [(1.0, 0.0), (0.01, 1.0), (0.01, 1.0)],
        Lab => [(1.0, 100.0), (1.0, 125.0), (1.0, 125.0)],
        Lch => [(1.0, 100.0), (1.0, 150.0), (1.0, 0.0)],
        Oklab => [(1.0, 1.0), (1.0, 0.4), (1.0, 0.4)],
        Oklch => [(1.0, 1.0), (1.0, 0.4), (1.0, 0.0)],
        _ => [(1.0, 1.0); 3],
    }
}

fn channel_names(space: ColorSpace) -> [&'static str; 3] {
    use ColorSpace::*;
    match space {
        Hsl => ["h", "s", "l"],
        Hwb => ["h", "w", "b"],
        Lab | Oklab => ["l", "a", "b"],
        Lch | Oklch => ["l", "c", "h"],
        XyzD50 | XyzD65 => ["x", "y", "z"],
        _ => ["r", "g", "b"],
    }
}

fn is_hue(space: ColorSpace, i: usize) -> bool {
    matches!((space, i), (ColorSpace::Hsl | ColorSpace::Hwb, 0) | (ColorSpace::Lch | ColorSpace::Oklch, 2))
}

/// `None` is the `none` keyword.
fn component(p: &mut Parser, cx: &Cx, hue: bool, (number, full): (f32, f32)) -> Res<Option<f32>> {
    let missing = |name: &str| {
        let Some(c) = cx.channels.get() else { return false };
        let at = if name.eq_ignore_ascii_case("alpha") { Some(3) } else { c.names.iter().position(|n| name.eq_ignore_ascii_case(n)) };
        at.is_some_and(|i| c.missing & (1 << i) != 0)
    };
    let none = p.try_parse(|p| match p.expect_ident()? {
        name if name.eq_ignore_ascii_case("none") || missing(name) => Ok(()),
        _ => bad::<()>(),
    });
    if none.is_ok() {
        return Ok(None);
    }
    let n = num(p, cx)?;
    let v = n.scalar().ok_or_else(ParseError::unexpected_token)?;
    let v = if v.is_nan() { 0.0 } else { v };
    match n.kind {
        Kind::Number if hue => Ok(Some(v.rem_euclid(360.0))),
        Kind::Angle if hue => Ok(Some(v.rem_euclid(360.0))),
        Kind::Number => Ok(Some(v * number)),
        Kind::Percent if !hue => Ok(Some(v * full)),
        _ => bad(),
    }
}

fn function(name: &str, p: &mut Parser, cx: &Cx) -> Res<Color> {
    use ColorSpace::*;
    let mut space = match name {
        "rgb" | "rgba" => Legacy,
        "hsl" | "hsla" => Hsl,
        "hwb" => Hwb,
        "lab" => Lab,
        "lch" => Lch,
        "oklab" => Oklab,
        "oklch" => Oklch,
        "color" => Srgb,
        "color-mix" => return color_mix(p, cx),
        "light-dark" => {
            let dark = cx.uses(Deps::SCHEME).dark;
            let light = parse(p, cx)?;
            p.expect_comma()?;
            let d = parse(p, cx)?;
            return Ok(if dark { d } else { light });
        }
        "contrast-color" => {
            let [r, g, b, _] = absolute(p, cx)?.to_space(SrgbLinear).components_with_alpha();
            let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            return Ok(if y > 0.179 { Color::BLACK } else { Color::WHITE });
        }
        _ => return bad(),
    };
    let origin = if ident(p, "from") { Some(absolute(p, cx)?) } else { None };
    if name == "color" {
        space = ColorSpace::parse(p, cx)?;
        if matches!(space, Legacy | Lab | Lch | Oklab | Oklch | Hsl | Hwb) {
            return bad();
        }
    }
    let units = units(space);
    // Set for the rest of this function; nested colors only appear in the origin.
    let outer = cx.channels.get();
    if let Some(o) = origin {
        let o = o.to_space(space);
        let mut values = [o.components[0], o.components[1], o.components[2], o.alpha];
        for i in 0..3 {
            if !is_hue(space, i) {
                values[i] /= units[i].0;
            }
        }
        cx.channels.set(Some(Channels { names: channel_names(space), values, missing: o.missing }));
    }
    let parsed = (|| {
        let first = component(p, cx, is_hue(space, 0), units[0])?;
        let commas = origin.is_none() && matches!(space, Legacy | Hsl) && first.is_some() && comma(p);
        let second = component(p, cx, is_hue(space, 1), units[1])?;
        if commas {
            p.expect_comma()?;
        }
        let third = component(p, cx, is_hue(space, 2), units[2])?;
        let mut alpha = origin.map_or(Some(1.0), |o| (o.missing & 8 == 0).then_some(o.alpha));
        if if commas { comma(p) } else { slash(p) } {
            alpha = component(p, cx, false, (1.0, 1.0))?;
        }
        if commas && [second, third, alpha].contains(&None) {
            return bad();
        }
        Res::Ok(([first, second, third], alpha))
    })();
    cx.channels.set(outer);
    let (c, alpha) = parsed?;
    p.expect_exhausted()?;

    let mut missing = 0u8;
    for (i, c) in c.iter().enumerate() {
        missing |= (c.is_none() as u8) << i;
    }
    missing |= (alpha.is_none() as u8) << 3;
    let mut out = AbsoluteColor::new(space, c.map(|c| c.unwrap_or(0.0)), alpha.unwrap_or(0.0).clamp(0.0, 1.0));
    match space {
        Legacy if origin.is_some() => out.space = Srgb,
        Legacy => out.components = out.components.map(|v| v.clamp(0.0, 1.0)),
        // The sRGB-family notations are only sugar for sRGB, unless something is `none`.
        Hsl | Hwb => {
            out.components[1] = out.components[1].max(0.0);
            if missing == 0 {
                out = out.to_space(if origin.is_some() { Srgb } else { Legacy });
                if origin.is_none() {
                    out.components = out.components.map(|v| v.clamp(0.0, 1.0));
                }
            }
        }
        Lab | Lch => out.components[0] = out.components[0].clamp(0.0, 100.0),
        Oklab | Oklch => out.components[0] = out.components[0].clamp(0.0, 1.0),
        _ => {}
    }
    if matches!(space, Lch | Oklch) {
        out.components[1] = out.components[1].max(0.0);
    }
    out.missing = missing;
    Ok(out.into())
}

/// `in <space> [<method> hue]?`
pub(crate) fn interpolation(p: &mut Parser, cx: &Cx) -> Res<Interpolation> {
    p.expect_ident_matching("in")?;
    let space = ColorSpace::parse(p, cx)?;
    let space = if space == ColorSpace::Legacy { return bad() } else { space };
    let hue = p.try_parse(|p| {
        let h = HueMethod::parse(p, cx)?;
        p.expect_ident_matching("hue")?;
        if (0..3).any(|i| is_hue(space, i)) { Ok(h) } else { bad() }
    });
    Ok(Interpolation { space, hue: hue.unwrap_or_default() })
}

pub(crate) fn write_interpolation(i: Interpolation, out: &mut String) {
    out.push_str("in ");
    out.push_str(i.space.name());
    if i.hue != HueMethod::Shorter {
        out.push(' ');
        out.push_str(i.hue.name());
        out.push_str(" hue");
    }
}

fn color_mix(p: &mut Parser, cx: &Cx) -> Res<Color> {
    let how = match p.try_parse(|p| interpolation(p, cx)) {
        Ok(how) => {
            p.expect_comma()?;
            how
        }
        Err(_) => Interpolation { space: ColorSpace::Oklab, hue: HueMethod::Shorter },
    };
    let parts = p.parse_comma_separated(|p| -> Res<(AbsoluteColor, Option<f32>)> {
        let before = p.try_parse(|p| percent(p, cx)).ok();
        let c = absolute(p, cx)?;
        let weight = before.or_else(|| p.try_parse(|p| percent(p, cx)).ok());
        if weight.is_some_and(|w| !(0.0..=1.0).contains(&w)) { bad() } else { Ok((c, weight)) }
    })?;
    // Parts without a percentage share what the others leave.
    let given: f32 = parts.iter().filter_map(|p| p.1).sum();
    let open = parts.iter().filter(|p| p.1.is_none()).count() as f32;
    let weight = |w: Option<f32>| w.unwrap_or((1.0 - given).max(0.0) / open);
    let mut c = parts[0].0.to_space(how.space);
    let mut total = weight(parts[0].1);
    for (part, w) in &parts[1..] {
        let w = weight(*w);
        total += w;
        c = AbsoluteColor::mix(c, *part, if total > 0.0 { w / total } else { 0.5 }, how);
    }
    c.alpha *= total.min(1.0);
    if matches!(c.space, ColorSpace::Hsl | ColorSpace::Hwb) && c.missing == 0 {
        c = c.to_space(ColorSpace::Srgb);
    }
    Ok(c.into())
}

pub(crate) fn write(c: &Color, out: &mut String) {
    match c {
        Color::CurrentColor => out.push_str("currentcolor"),
        Color::Absolute(c) => write_absolute(c, out),
    }
}

pub(crate) fn write_absolute(c: &AbsoluteColor, out: &mut String) {
    use ColorSpace::*;
    let comps = |out: &mut String| {
        for i in 0..3 {
            if i > 0 {
                out.push(' ');
            }
            // Conversion noise would otherwise show up as 1e-6 style digits.
            let round = |v: f32| (v * 1e5).round() / 1e5;
            if c.missing & (1 << i) != 0 {
                out.push_str("none");
            } else if i > 0 && matches!(c.space, Hsl | Hwb) {
                write_unit(out, round(c.components[i] * 100.0), "%");
            } else {
                write_num(out, round(c.components[i]));
            }
        }
        if c.missing & 8 != 0 {
            out.push_str(" / none");
        } else if c.alpha < 1.0 {
            out.push_str(" / ");
            write_num(out, c.alpha);
        }
        out.push(')');
    };
    match c.space {
        Legacy if c.missing != 0 => {
            out.push_str("color(srgb ");
            comps(out);
        }
        Hsl | Hwb if c.missing != 0 => {
            out.push_str(c.space.name());
            out.push('(');
            comps(out);
        }
        Legacy | Hsl | Hwb => {
            let [r, g, b, _] = c.to_rgba8();
            out.push_str(if c.alpha < 1.0 { "rgba(" } else { "rgb(" });
            for (i, v) in [r, g, b].into_iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_num(out, v as f32);
            }
            if c.alpha < 1.0 {
                out.push_str(", ");
                // Two decimals if they identify the same 8-bit alpha, else three.
                let two = (c.alpha * 100.0).round() / 100.0;
                let exact = (two * 255.0).round() == (c.alpha * 255.0).round();
                write_num(out, if exact { two } else { (c.alpha * 1000.0).round() / 1000.0 });
            }
            out.push(')');
        }
        Lab | Lch | Oklab | Oklch => {
            out.push_str(c.space.name());
            out.push('(');
            comps(out);
        }
        space => {
            out.push_str("color(");
            out.push_str(space.name());
            out.push(' ');
            comps(out);
        }
    }
}
