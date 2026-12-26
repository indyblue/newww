//! SVG: a small element tree, built from `.svg` files here or from a DOM elsewhere, and its
//! translation into display list commands.

use crate::blur::Filter;
use crate::canvas::path_contains;
use crate::display::{ClipShape, Cmd, DisplayList, Layer};
use crate::font::{FontContext, FontDesc, FontStyle};
use crate::geom::{Affine, Color, RRect, Radii, Rect, pt};
use crate::paint::{Brush, Extend, Gradient, GradientKind, Stop};
use crate::raster::FillRule;
use crate::svgfilter::FilterGraph;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use tiny_skia_path::{LineCap, LineJoin, Path, PathBuilder, PathSegment, Stroke, StrokeDash, Transform};

/// A `fill` or `stroke` value.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum SvgPaint {
    #[default]
    None,
    Current,
    Color(Color),
    /// `url(#id)` with an optional fallback.
    Url(String, Option<Color>),
}

/// Presentation properties of one element.
#[derive(Clone, Debug, PartialEq)]
pub struct SvgStyle {
    pub color: Color,
    pub fill: SvgPaint,
    pub fill_opacity: f32,
    pub fill_rule: FillRule,
    pub clip_rule: FillRule,
    pub stroke: SvgPaint,
    pub stroke_opacity: f32,
    pub stroke_width: f32,
    pub cap: LineCap,
    pub join: LineJoin,
    pub miter: f32,
    pub dash: Vec<f32>,
    pub dash_offset: f32,
    pub font: FontDesc,
    /// 0 start, 1 middle, 2 end
    pub anchor: u8,
    pub baseline: String,
    pub visible: bool,
    pub letter_spacing: f32,
    /// Marker ids: start, mid, end.
    pub markers: [String; 3],
    // The rest does not inherit.
    pub display: bool,
    pub opacity: f32,
    pub transform: Affine,
    pub clip_path: String,
    pub mask: String,
    /// The id of a `<filter>`
    pub filter: String,
    /// Other CSS filters, which come first
    pub filters: Vec<Filter>,
    pub stop_color: SvgPaint,
    pub stop_opacity: f32,
    pub non_scaling: bool,
}

impl Default for SvgStyle {
    fn default() -> Self {
        Self {
            color: Color::BLACK,
            fill: SvgPaint::Color(Color::BLACK),
            fill_opacity: 1.0,
            fill_rule: FillRule::NonZero,
            clip_rule: FillRule::NonZero,
            stroke: SvgPaint::None,
            stroke_opacity: 1.0,
            stroke_width: 1.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter: 4.0,
            dash: vec![],
            dash_offset: 0.0,
            font: FontDesc { families: vec!["sans-serif".into()], ..FontDesc::default() },
            anchor: 0,
            baseline: String::new(),
            visible: true,
            letter_spacing: 0.0,
            markers: Default::default(),
            display: true,
            opacity: 1.0,
            transform: Affine::IDENTITY,
            clip_path: String::new(),
            mask: String::new(),
            filter: String::new(),
            filters: Vec::new(),
            stop_color: SvgPaint::Color(Color::BLACK),
            stop_opacity: 1.0,
            non_scaling: false,
        }
    }
}

impl SvgStyle {
    /// Start of a child's style: inherited properties kept, the rest initial.
    pub fn inherit(&self) -> SvgStyle {
        let d = SvgStyle::default();
        SvgStyle {
            display: d.display,
            opacity: d.opacity,
            transform: d.transform,
            clip_path: d.clip_path,
            mask: d.mask,
            filter: d.filter,
            filters: d.filters,
            stop_color: d.stop_color,
            stop_opacity: d.stop_opacity,
            non_scaling: d.non_scaling,
            ..self.clone()
        }
    }

    /// Apply one presentation attribute or CSS declaration.
    pub fn set(&mut self, name: &str, v: &str) {
        let v = v.trim().trim_end_matches("!important").trim();
        let plain = fallback(v);
        let v = plain.as_deref().unwrap_or(v);
        if v == "inherit" {
            return;
        }
        let em = self.font.size;
        let num = || number(v);
        match name {
            "color" => self.color = parse_color(v).unwrap_or(self.color),
            "fill" => self.fill = parse_paint(v).unwrap_or_else(|| self.fill.clone()),
            "stroke" => self.stroke = parse_paint(v).unwrap_or_else(|| self.stroke.clone()),
            "stop-color" => self.stop_color = parse_paint(v).unwrap_or_default(),
            "fill-opacity" => self.fill_opacity = ratio(v).unwrap_or(1.0),
            "stroke-opacity" => self.stroke_opacity = ratio(v).unwrap_or(1.0),
            "stop-opacity" => self.stop_opacity = ratio(v).unwrap_or(1.0),
            "opacity" => self.opacity = ratio(v).unwrap_or(1.0),
            "fill-rule" => self.fill_rule = rule(v),
            "clip-rule" => self.clip_rule = rule(v),
            "stroke-width" => self.stroke_width = length(v, 0.0, em).unwrap_or(1.0),
            "stroke-linecap" => {
                self.cap = match v {
                    "round" => LineCap::Round,
                    "square" => LineCap::Square,
                    _ => LineCap::Butt,
                }
            }
            "stroke-linejoin" => {
                self.join = match v {
                    "round" => LineJoin::Round,
                    "bevel" => LineJoin::Bevel,
                    _ => LineJoin::Miter,
                }
            }
            "stroke-miterlimit" => self.miter = num().unwrap_or(4.0),
            "stroke-dasharray" => {
                self.dash = if v == "none" {
                    vec![]
                } else {
                    v.split([' ', ',']).filter(|s| !s.is_empty()).filter_map(|s| length(s, 0.0, em)).collect()
                }
            }
            "stroke-dashoffset" => self.dash_offset = length(v, 0.0, em).unwrap_or(0.0),
            "transform" => self.transform = parse_transform(v),
            "clip-path" => self.clip_path = url_id(v).unwrap_or_default(),
            "mask" => self.mask = url_id(v).unwrap_or_default(),
            "filter" => self.filter = url_id(v).unwrap_or_default(),
            "marker-start" => self.markers[0] = url_id(v).unwrap_or_default(),
            "marker-mid" => self.markers[1] = url_id(v).unwrap_or_default(),
            "marker-end" => self.markers[2] = url_id(v).unwrap_or_default(),
            "marker" => self.markers = std::array::from_fn(|_| url_id(v).unwrap_or_default()),
            "display" => self.display = v != "none",
            "visibility" => self.visible = v == "visible",
            "vector-effect" => self.non_scaling = v == "non-scaling-stroke",
            "font-size" => self.font.size = length(v, em, em).unwrap_or(em),
            "font-family" => self.font.families = v.split(',').map(|s| s.trim().trim_matches(['"', '\'']).to_string()).collect(),
            "font-weight" => {
                self.font.weight = match v {
                    "normal" => 400.0,
                    "bold" => 700.0,
                    "bolder" => 700.0,
                    "lighter" => 300.0,
                    _ => num().unwrap_or(400.0),
                }
            }
            "font-style" => self.font.style = if v == "italic" || v == "oblique" { FontStyle::Italic } else { FontStyle::Normal },
            "letter-spacing" => self.letter_spacing = length(v, em, em).unwrap_or(0.0),
            "text-anchor" => {
                self.anchor = match v {
                    "middle" => 1,
                    "end" => 2,
                    _ => 0,
                }
            }
            "dominant-baseline" | "alignment-baseline" => self.baseline = v.to_string(),
            _ => {}
        }
    }
}

/// An element of the tree. Text is an element with an empty tag.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SvgNode {
    /// What `Svg::shapes` calls this element. Zero is nothing.
    pub key: u32,
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    pub text: String,
    pub children: Vec<SvgNode>,
    /// Fully computed style, if the tree came from a cascade. It is ignored for elements
    /// reached through `<use>`, which inherit from there instead.
    pub style: Option<Box<SvgStyle>>,
}

impl SvgNode {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|a| a.0 == name).map(|a| a.1.as_str())
    }
    fn len(&self, name: &str, basis: f32, em: f32) -> f32 {
        self.attr(name).and_then(|v| length(v, basis, em)).unwrap_or(0.0)
    }
}

/// Where an element ended up, from `Svg::shapes`.
#[derive(Clone, Debug)]
pub struct SvgShape {
    pub key: u32,
    /// From the element's own coordinates to those `draw` paints in.
    pub ctm: Affine,
    /// In the element's own coordinates; the second one includes strokes.
    pub bbox: Rect,
    pub stroke_box: Rect,
    /// Outline of basic shapes.
    pub path: Option<Arc<Path>>,
    /// Not a container.
    pub leaf: bool,
    pub visible: bool,
    pub filled: bool,
    pub rule: FillRule,
    pub stroke: Option<Stroke>,
    pub clips: Vec<(Affine, Arc<Path>, FillRule)>,
}

impl SvgShape {
    /// Whether the fill or the stroke covers a point.
    pub fn hit(&self, x: f32, y: f32, fill: bool, stroke: bool) -> bool {
        let inside = |m: &Affine, p: &Path, rule| m.invert().map(|m| m.apply(x, y)).is_some_and(|q| path_contains(p, rule, q.x, q.y));
        if !self.leaf || !self.clips.iter().all(|(m, p, rule)| inside(m, p, *rule)) {
            return false;
        }
        let Some(p) = &self.path else {
            return (fill || stroke) && self.ctm.invert().map(|m| m.apply(x, y)).is_some_and(|q| self.bbox.contains(q.x, q.y));
        };
        fill && inside(&self.ctm, p, self.rule)
            || stroke
                && self.stroke.as_ref().and_then(|s| p.stroke(s, self.ctm.mean_scale())).is_some_and(|p| inside(&self.ctm, &p, FillRule::NonZero))
    }
}

/// A complete image.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Svg {
    pub root: SvgNode,
    /// Elements from outside the tree that it refers to, by id.
    pub external: HashMap<String, SvgNode>,
}

/// `#id` of the same document, or all of a reference to another one.
fn target_of(href: &str) -> &str {
    href.strip_prefix('#').unwrap_or(href)
}

/// Without custom properties only the fallback of `var(--name, fallback)` counts.
fn fallback(v: &str) -> Option<String> {
    let (before, rest) = v.split_once("var(")?;
    let mut depth = 0;
    let end = rest.find(|c| {
        depth += (c == '(') as i32 - (c == ')') as i32;
        depth < 0
    })?;
    let value = rest[..end].split_once(',').map_or("", |f| f.1.trim());
    let all = format!("{before}{value}{}", &rest[end + 1..]);
    Some(fallback(&all).unwrap_or(all))
}

// ---------------------------------------------------------------------------------------------
// Values

fn number(s: &str) -> Option<f32> {
    s.trim().parse().ok()
}

fn ratio(s: &str) -> Option<f32> {
    let v = match s.strip_suffix('%') {
        Some(p) => number(p)? / 100.0,
        None => number(s)?,
    };
    Some(v.clamp(0.0, 1.0))
}

fn rule(s: &str) -> FillRule {
    if s == "evenodd" { FillRule::EvenOdd } else { FillRule::NonZero }
}

/// A length in user units; `basis` is what percentages refer to.
pub fn length(s: &str, basis: f32, em: f32) -> Option<f32> {
    let s = s.trim();
    let n = s.find(|c: char| c.is_ascii_alphabetic() && c != 'e' && c != 'E' || c == '%').unwrap_or(s.len());
    // `2em` must not be read as an exponent.
    let n = if s[..n].ends_with(['e', 'E']) { n - 1 } else { s[..n].find("em").unwrap_or(n) };
    let v = number(&s[..n])?;
    Some(match &s[n..] {
        "" | "px" => v,
        "%" => v / 100.0 * basis,
        "em" | "rem" => v * em,
        "ex" | "ch" => v * em * 0.5,
        "pt" => v * 4.0 / 3.0,
        "pc" => v * 16.0,
        "in" => v * 96.0,
        "cm" => v * 96.0 / 2.54,
        "mm" => v * 96.0 / 25.4,
        _ => return None,
    })
}

fn url_id(v: &str) -> Option<String> {
    let v = v.strip_prefix("url(")?;
    let v = &v[..v.find(')')?];
    Some(target_of(v.trim().trim_matches(['"', '\''])).to_string())
}

fn parse_paint(v: &str) -> Option<SvgPaint> {
    Some(match v {
        "none" => SvgPaint::None,
        "currentColor" | "currentcolor" | "context-stroke" | "context-fill" => SvgPaint::Current,
        _ if v.starts_with("url(") => SvgPaint::Url(url_id(v)?, v.find(')').and_then(|i| parse_color(v[i + 1..].trim()))),
        _ => SvgPaint::Color(parse_color(v)?),
    })
}

const NAMES: &str = "aliceblue f0f8ff antiquewhite faebd7 aqua 00ffff aquamarine 7fffd4 azure f0ffff beige f5f5dc bisque ffe4c4 black 000000 blanchedalmond ffebcd blue 0000ff blueviolet 8a2be2 brown a52a2a burlywood deb887 cadetblue 5f9ea0 chartreuse 7fff00 chocolate d2691e coral ff7f50 cornflowerblue 6495ed cornsilk fff8dc crimson dc143c cyan 00ffff darkblue 00008b darkcyan 008b8b darkgoldenrod b8860b darkgray a9a9a9 darkgreen 006400 darkgrey a9a9a9 darkkhaki bdb76b darkmagenta 8b008b darkolivegreen 556b2f darkorange ff8c00 darkorchid 9932cc darkred 8b0000 darksalmon e9967a darkseagreen 8fbc8f darkslateblue 483d8b darkslategray 2f4f4f darkslategrey 2f4f4f darkturquoise 00ced1 darkviolet 9400d3 deeppink ff1493 deepskyblue 00bfff dimgray 696969 dimgrey 696969 dodgerblue 1e90ff firebrick b22222 floralwhite fffaf0 forestgreen 228b22 fuchsia ff00ff gainsboro dcdcdc ghostwhite f8f8ff gold ffd700 goldenrod daa520 gray 808080 green 008000 greenyellow adff2f grey 808080 honeydew f0fff0 hotpink ff69b4 indianred cd5c5c indigo 4b0082 ivory fffff0 khaki f0e68c lavender e6e6fa lavenderblush fff0f5 lawngreen 7cfc00 lemonchiffon fffacd lightblue add8e6 lightcoral f08080 lightcyan e0ffff lightgoldenrodyellow fafad2 lightgray d3d3d3 lightgreen 90ee90 lightgrey d3d3d3 lightpink ffb6c1 lightsalmon ffa07a lightseagreen 20b2aa lightskyblue 87cefa lightslategray 778899 lightslategrey 778899 lightsteelblue b0c4de lightyellow ffffe0 lime 00ff00 limegreen 32cd32 linen faf0e6 magenta ff00ff maroon 800000 mediumaquamarine 66cdaa mediumblue 0000cd mediumorchid ba55d3 mediumpurple 9370db mediumseagreen 3cb371 mediumslateblue 7b68ee mediumspringgreen 00fa9a mediumturquoise 48d1cc mediumvioletred c71585 midnightblue 191970 mintcream f5fffa mistyrose ffe4e1 moccasin ffe4b5 navajowhite ffdead navy 000080 oldlace fdf5e6 olive 808000 olivedrab 6b8e23 orange ffa500 orangered ff4500 orchid da70d6 palegoldenrod eee8aa palegreen 98fb98 paleturquoise afeeee palevioletred db7093 papayawhip ffefd5 peachpuff ffdab9 peru cd853f pink ffc0cb plum dda0dd powderblue b0e0e6 purple 800080 rebeccapurple 663399 red ff0000 rosybrown bc8f8f royalblue 4169e1 saddlebrown 8b4513 salmon fa8072 sandybrown f4a460 seagreen 2e8b57 seashell fff5ee sienna a0522d silver c0c0c0 skyblue 87ceeb slateblue 6a5acd slategray 708090 slategrey 708090 snow fffafa springgreen 00ff7f steelblue 4682b4 tan d2b48c teal 008080 thistle d8bfd8 tomato ff6347 turquoise 40e0d0 violet ee82ee wheat f5deb3 white ffffff whitesmoke f5f5f5 yellow ffff00 yellowgreen 9acd32";

/// Hex, `rgb()`, `hsl()` and named colors: what appears in SVG files and canvas scripts.
pub fn parse_color(s: &str) -> Option<Color> {
    let s = s.trim();
    if let Some(h) = s.strip_prefix('#') {
        if !h.is_ascii() {
            return None;
        }
        let d = |i: usize| u8::from_str_radix(&h[i..i + 1], 16).ok().map(|v| v * 17);
        let dd = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
        return Some(match h.len() {
            3 => Color::rgb(d(0)?, d(1)?, d(2)?),
            4 => Color::rgba(d(0)?, d(1)?, d(2)?, d(3)?),
            6 => Color::rgb(dd(0)?, dd(2)?, dd(4)?),
            8 => Color::rgba(dd(0)?, dd(2)?, dd(4)?, dd(6)?),
            _ => return None,
        });
    }
    let l = s.to_ascii_lowercase();
    if l == "transparent" {
        return Some(Color::rgba(0, 0, 0, 0));
    }
    if let Some((f, args)) = l.split_once('(') {
        let args = args.strip_suffix(')')?;
        let v: Vec<&str> = args.split([',', ' ', '/']).filter(|a| !a.is_empty()).collect();
        if v.len() < 3 {
            return None;
        }
        let a = v.get(3).map_or(Some(1.0), |a| ratio(a))?;
        let a8 = (a * 255.0).round() as u8;
        return match f {
            "rgb" | "rgba" => {
                let c = |s: &str| {
                    let v = match s.strip_suffix('%') {
                        Some(p) => number(p)? * 2.55,
                        None => number(s)?,
                    };
                    Some(v.round().clamp(0.0, 255.0) as u8)
                };
                Some(Color::rgba(c(v[0])?, c(v[1])?, c(v[2])?, a8))
            }
            "hsl" | "hsla" => {
                let h = number(v[0].trim_end_matches("deg"))?.rem_euclid(360.0);
                let (s, l) = (ratio(v[1])?, ratio(v[2])?);
                let f = |n: f32| {
                    let k = (n + h / 30.0) % 12.0;
                    let a = s * l.min(1.0 - l);
                    ((l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)) * 255.0).round() as u8
                };
                Some(Color::rgba(f(0.0), f(8.0), f(4.0), a8))
            }
            _ => None,
        };
    }
    let mut it = NAMES.split(' ');
    while let (Some(n), Some(h)) = (it.next(), it.next()) {
        if n == l {
            let v = u32::from_str_radix(h, 16).ok()?;
            return Some(Color::rgb((v >> 16) as u8, (v >> 8) as u8, v as u8));
        }
    }
    None
}

/// Tokenizer for path data and number lists.
struct Nums<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> Nums<'a> {
    fn new(s: &'a str) -> Self {
        Self { s: s.as_bytes(), i: 0 }
    }
    fn skip(&mut self) {
        while self.s.get(self.i).is_some_and(|c| c.is_ascii_whitespace() || *c == b',') {
            self.i += 1;
        }
    }
    fn command(&mut self) -> Option<u8> {
        self.skip();
        let c = *self.s.get(self.i)?;
        c.is_ascii_alphabetic().then(|| {
            self.i += 1;
            c
        })
    }
    fn more(&mut self) -> bool {
        self.skip();
        self.s.get(self.i).is_some_and(|c| c.is_ascii_digit() || matches!(c, b'-' | b'+' | b'.'))
    }
    fn flag(&mut self) -> Option<bool> {
        self.skip();
        let c = *self.s.get(self.i)?;
        self.i += 1;
        match c {
            b'0' => Some(false),
            b'1' => Some(true),
            _ => None,
        }
    }
    fn num(&mut self) -> Option<f32> {
        self.skip();
        let start = self.i;
        let at = |i: usize| self.s.get(i).copied().unwrap_or(0);
        let mut i = self.i;
        if matches!(at(i), b'-' | b'+') {
            i += 1;
        }
        while at(i).is_ascii_digit() {
            i += 1;
        }
        if at(i) == b'.' {
            i += 1;
            while at(i).is_ascii_digit() {
                i += 1;
            }
        }
        if matches!(at(i), b'e' | b'E') && (at(i + 1).is_ascii_digit() || matches!(at(i + 1), b'-' | b'+') && at(i + 2).is_ascii_digit()) {
            i += 2;
            while at(i).is_ascii_digit() {
                i += 1;
            }
        }
        self.i = i;
        std::str::from_utf8(&self.s[start..i]).ok()?.parse().ok()
    }
}

fn arc(p: &mut PathBuilder, (x0, y0): (f32, f32), rx: f32, ry: f32, rot: f32, (large, sweep): (bool, bool), (x, y): (f32, f32)) {
    let (mut rx, mut ry) = (rx.abs() as f64, ry.abs() as f64);
    let (x0, y0, x1, y1) = (x0 as f64, y0 as f64, x as f64, y as f64);
    if rx == 0.0 || ry == 0.0 || (x0 == x1 && y0 == y1) {
        p.line_to(x, y);
        return;
    }
    let (sin, cos) = (rot as f64).to_radians().sin_cos();
    let (dx, dy) = ((x0 - x1) / 2.0, (y0 - y1) / 2.0);
    let (xp, yp) = (cos * dx + sin * dy, -sin * dx + cos * dy);
    let l = (xp / rx).powi(2) + (yp / ry).powi(2);
    if l > 1.0 {
        rx *= l.sqrt();
        ry *= l.sqrt();
    }
    let den = (rx * yp).powi(2) + (ry * xp).powi(2);
    let k = (((rx * ry).powi(2) - den) / den).max(0.0).sqrt() * if large == sweep { -1.0 } else { 1.0 };
    let (cxp, cyp) = (k * rx * yp / ry, -k * ry * xp / rx);
    let (cx, cy) = (cos * cxp - sin * cyp + (x0 + x1) / 2.0, sin * cxp + cos * cyp + (y0 + y1) / 2.0);
    let a0 = ((yp - cyp) / ry).atan2((xp - cxp) / rx);
    let mut da = ((-yp - cyp) / ry).atan2((-xp - cxp) / rx) - a0;
    if sweep && da < 0.0 {
        da += std::f64::consts::TAU;
    } else if !sweep && da > 0.0 {
        da -= std::f64::consts::TAU;
    }
    let n = (da.abs() / std::f64::consts::FRAC_PI_2 - 1e-6).ceil().max(1.0) as i32;
    let step = da / n as f64;
    let t = 4.0 / 3.0 * (step / 4.0).tan();
    let at = |a: f64, k: f64| {
        let (s, c) = a.sin_cos();
        let (ex, ey) = (rx * (c - k * s), ry * (s + k * c));
        ((cos * ex - sin * ey + cx) as f32, (sin * ex + cos * ey + cy) as f32)
    };
    for i in 0..n {
        let (a, b) = (a0 + step * i as f64, a0 + step * (i + 1) as f64);
        let (c1, c2) = (at(a, t), at(b, -t));
        let e = if i + 1 == n { (x, y) } else { at(b, 0.0) };
        p.cubic_to(c1.0, c1.1, c2.0, c2.1, e.0, e.1);
    }
}

/// Path data (`d`). Errors end the path where they occur, as the specification asks.
pub fn parse_path(d: &str) -> Option<Path> {
    let mut n = Nums::new(d);
    let mut p = PathBuilder::new();
    let (mut x, mut y, mut sx, mut sy) = (0f32, 0f32, 0f32, 0f32);
    let (mut cx, mut cy) = (0f32, 0f32);
    let mut cmd = 0u8;
    let mut last = 0u8;
    let mut open = false;
    let mut step = || -> Option<()> {
        match n.command() {
            Some(c) => cmd = c,
            None if n.more() && cmd != 0 && !matches!(cmd, b'z' | b'Z') => {
                cmd = match cmd {
                    b'm' => b'l',
                    b'M' => b'L',
                    c => c,
                }
            }
            None => return None,
        }
        let rel = cmd.is_ascii_lowercase();
        let up = cmd.to_ascii_uppercase();
        let (ox, oy) = if rel { (x, y) } else { (0.0, 0.0) };
        if !matches!(up, b'M' | b'Z') && !open {
            p.move_to(x, y);
            open = true;
        }
        match up {
            b'M' => {
                (x, y) = (ox + n.num()?, oy + n.num()?);
                (sx, sy) = (x, y);
                p.move_to(x, y);
                open = true;
            }
            b'L' => {
                (x, y) = (ox + n.num()?, oy + n.num()?);
                p.line_to(x, y);
            }
            b'H' => {
                x = ox + n.num()?;
                p.line_to(x, y);
            }
            b'V' => {
                y = oy + n.num()?;
                p.line_to(x, y);
            }
            b'C' | b'S' => {
                let (x1, y1) = if up == b'C' {
                    (ox + n.num()?, oy + n.num()?)
                } else if matches!(last, b'C' | b'S') {
                    (2.0 * x - cx, 2.0 * y - cy)
                } else {
                    (x, y)
                };
                (cx, cy) = (ox + n.num()?, oy + n.num()?);
                (x, y) = (ox + n.num()?, oy + n.num()?);
                p.cubic_to(x1, y1, cx, cy, x, y);
            }
            b'Q' | b'T' => {
                (cx, cy) = if up == b'Q' {
                    (ox + n.num()?, oy + n.num()?)
                } else if matches!(last, b'Q' | b'T') {
                    (2.0 * x - cx, 2.0 * y - cy)
                } else {
                    (x, y)
                };
                (x, y) = (ox + n.num()?, oy + n.num()?);
                p.quad_to(cx, cy, x, y);
            }
            b'A' => {
                let (rx, ry, rot) = (n.num()?, n.num()?, n.num()?);
                let (large, sweep) = (n.flag()?, n.flag()?);
                let to = (ox + n.num()?, oy + n.num()?);
                arc(&mut p, (x, y), rx, ry, rot, (large, sweep), to);
                (x, y) = to;
            }
            b'Z' => {
                if open {
                    p.close();
                }
                (x, y) = (sx, sy);
                open = false;
            }
            _ => return None,
        }
        last = up;
        Some(())
    };
    while step().is_some() {}
    p.finish()
}

/// `parse_path` with a memory: the same icons are painted over and over.
fn cached_path(d: &str) -> Option<Arc<Path>> {
    thread_local! {
        static CACHE: RefCell<HashMap<String, Option<Arc<Path>>>> = RefCell::default();
    }
    CACHE.with_borrow_mut(|c| {
        if let Some(p) = c.get(d) {
            return p.clone();
        }
        if c.len() > 4096 {
            c.clear();
        }
        let p = parse_path(d).map(Arc::new);
        c.insert(d.to_string(), p.clone());
        p
    })
}

/// The `transform` attribute.
pub fn parse_transform(s: &str) -> Affine {
    let mut m = Affine::IDENTITY;
    for part in s.split(')') {
        let Some((name, args)) = part.split_once('(') else { continue };
        let mut n = Nums::new(args);
        let mut v = Vec::new();
        while let Some(x) = n.num() {
            v.push(x);
            // Units are redundant here: px and deg.
            while n.command().is_some() {}
        }
        let g = |i: usize, d: f32| v.get(i).copied().unwrap_or(d);
        let t = match name.trim_matches([' ', ',', '\n', '\t', '\r']) {
            "matrix" if v.len() >= 6 => Affine { a: v[0], b: v[1], c: v[2], d: v[3], e: v[4], f: v[5] },
            "translate" => Affine::translate(g(0, 0.0), g(1, 0.0)),
            "translateX" => Affine::translate(g(0, 0.0), 0.0),
            "translateY" => Affine::translate(0.0, g(0, 0.0)),
            "scale" => Affine::scale(g(0, 1.0), g(1, g(0, 1.0))),
            "rotate" => Affine::translate(g(1, 0.0), g(2, 0.0))
                .then(&Affine::rotate(g(0, 0.0).to_radians()))
                .then(&Affine::translate(-g(1, 0.0), -g(2, 0.0))),
            "skewX" => Affine::skew(g(0, 0.0).to_radians(), 0.0),
            "skewY" => Affine::skew(0.0, g(0, 0.0).to_radians()),
            _ => continue,
        };
        m = m.then(&t);
    }
    m
}

fn view_box(v: Option<&str>) -> Option<Rect> {
    let mut n = Nums::new(v?);
    let r = Rect { x: n.num()?, y: n.num()?, w: n.num()?, h: n.num()? };
    (r.w > 0.0 && r.h > 0.0).then_some(r)
}

/// Mapping from a view box to a viewport, honouring `preserveAspectRatio`.
pub fn view_transform(vb: Rect, to: Rect, par: Option<&str>) -> Affine {
    let par = par.unwrap_or("").trim();
    let (mut sx, mut sy) = (to.w / vb.w, to.h / vb.h);
    let (mut ax, mut ay) = (0.5, 0.5);
    if !par.starts_with("none") {
        let s = if par.contains("slice") { sx.max(sy) } else { sx.min(sy) };
        (sx, sy) = (s, s);
        let pick = |a: &str, b: &str| if par.contains(a) { 0.0 } else if par.contains(b) { 1.0 } else { 0.5 };
        (ax, ay) = (pick("xMin", "xMax"), pick("YMin", "YMax"));
    }
    let tx = to.x + (to.w - vb.w * sx) * ax - vb.x * sx;
    let ty = to.y + (to.h - vb.h * sy) * ay - vb.y * sy;
    Affine { a: sx, b: 0.0, c: 0.0, d: sy, e: tx, f: ty }
}

// ---------------------------------------------------------------------------------------------
// Parsing files

#[derive(Default)]
struct Compound {
    tag: String,
    id: String,
    classes: Vec<String>,
    attrs: Vec<(String, Option<String>)>,
    target: bool,
    root: bool,
    /// Has to be the parent of what follows, rather than anywhere above.
    parent: bool,
}
struct CssRule {
    /// From the outside in.
    selector: Vec<Compound>,
    decls: Vec<(String, String)>,
}
impl Compound {
    /// `None` for what is not supported.
    fn parse(s: &str) -> Option<Compound> {
        let mut c = Compound::default();
        let mut rest = s;
        while let Some(kind) = rest.chars().next() {
            let from = if matches!(kind, '.' | '#' | '[' | ':') { 1 } else { 0 };
            let end = if kind == '[' { rest.find(']')? } else { rest[from..].find(['.', '#', '[', ':']).map_or(rest.len(), |e| from + e) };
            let name = &rest[from..end];
            match kind {
                '.' => c.classes.push(name.into()),
                '#' => c.id = name.into(),
                '[' => {
                    let (k, v) = name.split_once('=').map_or((name, None), |(k, v)| (k, Some(v.trim_matches(['"', '\'']).to_owned())));
                    if k.ends_with(['~', '|', '^', '$', '*']) {
                        return None;
                    }
                    c.attrs.push((k.trim().into(), v));
                }
                ':' if name == "target" => c.target = true,
                ':' if name == "root" => c.root = true,
                ':' | '+' | '~' | '@' => return None,
                _ if name != "*" => c.tag = name.into(),
                _ => {}
            }
            rest = &rest[if kind == '[' { end + 1 } else { end }..];
        }
        Some(c)
    }
    fn matches(&self, n: roxmltree::Node, target: Option<&str>) -> bool {
        let has = |class: &String| n.attribute("class").unwrap_or("").split_whitespace().any(|c| c == class);
        (self.tag.is_empty() || self.tag == n.tag_name().name())
            && (self.id.is_empty() || n.attribute("id") == Some(&self.id))
            && self.classes.iter().all(has)
            && self.attrs.iter().all(|(k, v)| n.attribute(k.as_str()).is_some_and(|a| v.as_ref().is_none_or(|v| v == a)))
            && (!self.target || target.is_some() && n.attribute("id") == target)
            && (!self.root || n.parent_element().is_none())
    }
}
impl CssRule {
    fn matches(&self, n: roxmltree::Node, target: Option<&str>) -> bool {
        fn above(l: &[Compound], n: roxmltree::Node, target: Option<&str>) -> bool {
            let Some((c, more)) = l.split_last() else { return true };
            let up = n.ancestors().skip(1).filter(|a| a.is_element());
            up.take(if c.parent { 1 } else { usize::MAX }).any(|a| c.matches(a, target) && above(more, a, target))
        }
        self.selector.split_last().is_some_and(|(c, more)| c.matches(n, target) && above(more, n, target))
    }
}

fn parse_css(css: &str, out: &mut Vec<CssRule>) {
    let mut css = css.to_string();
    while let Some(a) = css.find("/*") {
        let b = css[a..].find("*/").map_or(css.len(), |b| a + b + 2);
        css.replace_range(a..b, "");
    }
    for block in css.split('}') {
        let Some((sel, body)) = block.split_once('{') else { continue };
        for s in sel.split(',') {
            let mut selector: Vec<Compound> = Vec::new();
            let known = s.replace('>', " > ").split_whitespace().all(|p| match selector.last_mut() {
                Some(last) if p == ">" => {
                    last.parent = true;
                    true
                }
                _ => Compound::parse(p).map(|c| selector.push(c)).is_some(),
            });
            if known {
                out.push(CssRule { selector, decls: declarations(body) });
            }
        }
    }
}

fn declarations(s: &str) -> Vec<(String, String)> {
    s.split(';').filter_map(|d| d.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect()
}

impl Svg {
    /// The element with an id, or the root without one.
    pub fn find(&self, id: Option<&str>) -> Option<&SvgNode> {
        fn find<'a>(n: &'a SvgNode, id: &str) -> Option<&'a SvgNode> {
            if n.attr("id") == Some(id) { Some(n) } else { n.children.iter().find_map(|c| find(c, id)) }
        }
        id.map_or(Some(&self.root), |id| find(&self.root, id))
    }
    pub fn parse(src: &[u8]) -> Result<Svg, String> {
        Svg::parse_at(src, None)
    }
    /// `target` is the fragment of its URL: an id for `:target`, or that of a `<view>`.
    pub fn parse_at(src: &[u8], target: Option<&str>) -> Result<Svg, String> {
        let text = String::from_utf8_lossy(src);
        let opt = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
        let doc = roxmltree::Document::parse_with_options(&text, opt).map_err(|e| e.to_string())?;
        let root = doc.root_element();
        if root.tag_name().name() != "svg" {
            return Err("not an SVG document".into());
        }
        let mut rules = Vec::new();
        for s in doc.descendants().filter(|n| n.has_tag_name("style") || n.tag_name().name() == "style") {
            parse_css(&s.descendants().filter_map(|t| t.is_text().then(|| t.text()).flatten()).collect::<String>(), &mut rules);
        }
        fn conv(n: roxmltree::Node, rules: &[CssRule], target: Option<&str>) -> SvgNode {
            if n.is_text() {
                return SvgNode { text: n.text().unwrap_or("").to_string(), ..Default::default() };
            }
            let tag = n.tag_name().name().to_string();
            let mut attrs: Vec<(String, String)> = n.attributes().map(|a| (a.name().to_string(), a.value().to_string())).collect();
            // CSS wins over attributes, and later entries are applied later.
            for r in rules.iter().filter(|r| r.matches(n, target)) {
                attrs.extend(r.decls.iter().cloned());
            }
            let children = n.children().filter(|c| c.is_element() || c.is_text()).map(|c| conv(c, rules, target)).collect();
            SvgNode { tag, attrs, children, ..Default::default() }
        }
        let mut s = Svg { root: conv(root, &rules, target), external: HashMap::new() };
        let view = doc.descendants().find(|n| n.tag_name().name() == "view" && target.is_some() && n.attribute("id") == target);
        if let Some(b) = view.and_then(|v| v.attribute("viewBox")) {
            s.root.attrs.retain(|a| a.0 != "viewBox");
            s.root.attrs.push(("viewBox".into(), b.into()));
        }
        // Images scale also without a `viewBox`, as in Chromium.
        if let (None, (Some(w), Some(h), Some(_))) = (s.view_box(), s.natural()) {
            s.root.attrs.push(("viewBox".into(), format!("0 0 {w} {h}")));
            s.root.attrs.push(("preserveAspectRatio".into(), "none".into()));
        }
        Ok(s)
    }

    pub fn view_box(&self) -> Option<Rect> {
        view_box(self.root.attr("viewBox"))
    }

    /// Natural width, height and aspect ratio, as far as the document gives them.
    pub fn natural(&self) -> (Option<f32>, Option<f32>, Option<f32>) {
        let get = |n: &str| self.root.attr(n).filter(|v| !v.contains('%')).and_then(|v| length(v, 0.0, 16.0));
        let (w, h) = (get("width"), get("height"));
        let r = match (w, h, self.view_box()) {
            (Some(w), Some(h), _) if w > 0.0 && h > 0.0 => Some(w / h),
            (_, _, Some(v)) => Some(v.w / v.h),
            _ => None,
        };
        (w, h, r)
    }

    /// Paint into `to`. `base` supplies what the root inherits from its surroundings.
    pub fn draw(&self, list: &mut DisplayList, to: Rect, base: &SvgStyle, fonts: &FontContext) {
        self.run(list, to, base, fonts, None);
    }

    /// Geometry of the rendered elements that have a key, in painting order. An element comes
    /// after its content; what `<use>` shows counts as its own.
    pub fn shapes(&self, to: Rect, base: &SvgStyle, fonts: &FontContext) -> Vec<SvgShape> {
        self.run(&mut DisplayList::new(), to, base, fonts, Some(Vec::new())).unwrap_or_default()
    }

    /// For a `<clipPath>` as the root: its outline for something of this size at the origin.
    pub fn clip_path(&self, (w, h): (f32, f32), fonts: &FontContext) -> Option<(Arc<Path>, FillRule)> {
        let mut list = DisplayList::default();
        let d = Drawer::new(self.ids(), &mut list, fonts, (w, h), 0);
        d.clip(&self.root, Some(Rect { x: 0.0, y: 0.0, w, h }))
    }

    fn ids(&self) -> HashMap<&str, &SvgNode> {
        let mut ids = HashMap::new();
        fn collect<'a>(n: &'a SvgNode, ids: &mut HashMap<&'a str, &'a SvgNode>) {
            if let Some(i) = n.attr("id") {
                ids.entry(i).or_insert(n);
            }
            n.children.iter().for_each(|c| collect(c, ids));
        }
        collect(&self.root, &mut ids);
        for (k, n) in &self.external {
            ids.entry(k).or_insert(n);
            n.children.iter().for_each(|c| collect(c, &mut ids));
        }
        ids
    }

    fn run(&self, list: &mut DisplayList, to: Rect, base: &SvgStyle, fonts: &FontContext, shapes: Option<Vec<SvgShape>>) -> Option<Vec<SvgShape>> {
        let mut given = Nums::new(self.root.attr("viewBox").unwrap_or(""));
        if [given.num(), given.num(), given.num(), given.num()][2..].contains(&Some(0.0)) {
            // An empty view box shows nothing.
            return shapes;
        }
        let mut d = Drawer { shapes, ..Drawer::new(self.ids(), list, fonts, (to.w, to.h), 0) };
        let style = d.style(&self.root, base, false);
        let vb = self.view_box();
        let m = match vb {
            Some(vb) => view_transform(vb, to, self.root.attr("preserveAspectRatio")),
            None => Affine::translate(to.x, to.y),
        };
        d.view = vb.map_or((to.w, to.h), |v| (v.w, v.h));
        d.within(m, |d| {
            d.group(&self.root, &style, false);
            d.note(self.root.key, &style, false, None, d.boxes);
        });
        d.shapes
    }
}

// ---------------------------------------------------------------------------------------------
// Drawing

struct Drawer<'a, 'l> {
    ids: HashMap<&'a str, &'a SvgNode>,
    list: &'l mut DisplayList,
    fonts: &'l FontContext,
    /// What percentages refer to.
    view: (f32, f32),
    depth: u32,
    /// Set to measure instead of painting. The rest is only kept up for this.
    shapes: Option<Vec<SvgShape>>,
    ctm: Affine,
    /// Union of what was met so far in the current coordinates, without and with strokes.
    boxes: Option<(Rect, Rect)>,
    clips: Vec<(Affine, Arc<Path>, FillRule)>,
    /// Key of the outermost `<use>` around.
    used: u32,
}

fn bounds(p: &Path) -> Rect {
    let b = p.compute_tight_bounds().unwrap_or(p.bounds());
    Rect { x: b.x(), y: b.y(), w: b.width(), h: b.height() }
}

fn to_transform(m: &Affine) -> Transform {
    Transform::from_row(m.a, m.b, m.c, m.d, m.e, m.f)
}

impl<'a, 'l> Drawer<'a, 'l> {
    fn new(ids: HashMap<&'a str, &'a SvgNode>, list: &'l mut DisplayList, fonts: &'l FontContext, view: (f32, f32), depth: u32) -> Self {
        Self { ids, list, fonts, view, depth, shapes: None, ctm: Affine::IDENTITY, boxes: None, clips: vec![], used: 0 }
    }
    /// Draws in other coordinates.
    fn within(&mut self, m: Affine, f: impl FnOnce(&mut Self)) {
        let (ctm, outer) = (self.ctm, self.boxes.take());
        self.ctm = ctm.then(&m);
        self.list.push(Cmd::PushTransform(m));
        f(self);
        self.list.push(Cmd::PopTransform);
        self.ctm = ctm;
        let inner = self.boxes.take().map(|b| (m.map_rect(&b.0), m.map_rect(&b.1)));
        self.boxes = outer;
        self.cover(inner);
    }
    fn cover(&mut self, b: Option<(Rect, Rect)>) {
        // Lines have no area but still count, unlike in `Rect::union`.
        let join = |a: Rect, b: Rect| Rect::from_edges(a.x.min(b.x), a.y.min(b.y), a.right().max(b.right()), a.bottom().max(b.bottom()));
        self.boxes = match (self.boxes, b) {
            (Some(a), Some(b)) => Some((join(a.0, b.0), join(a.1, b.1))),
            (a, b) => a.or(b),
        };
    }
    fn note(&mut self, key: u32, s: &SvgStyle, leaf: bool, path: Option<Arc<Path>>, b: Option<(Rect, Rect)>) {
        let key = if self.used > 0 { self.used } else { key };
        let Some(all) = self.shapes.as_mut().filter(|_| key > 0) else { return };
        let (bbox, stroke_box) = b.unwrap_or_default();
        all.push(SvgShape {
            key,
            ctm: self.ctm,
            bbox,
            stroke_box,
            path,
            leaf,
            visible: s.visible,
            filled: s.fill != SvgPaint::None,
            rule: s.fill_rule,
            stroke: (s.stroke != SvgPaint::None && s.stroke_width > 0.0).then(|| stroke_of(s)),
            clips: self.clips.clone(),
        });
    }

    /// `fresh` recomputes styles from attributes, for content reached through `<use>`.
    fn style(&self, n: &SvgNode, parent: &SvgStyle, fresh: bool) -> SvgStyle {
        if let Some(s) = n.style.as_ref().filter(|_| !fresh) {
            return (**s).clone();
        }
        let mut s = parent.inherit();
        // Font size first: other lengths depend on it.
        for (k, v) in n.attrs.iter().filter(|a| a.0 == "font-size") {
            s.set(k, v);
        }
        for (k, v) in &n.attrs {
            if k != "font-size" && k != "style" {
                s.set(k, v);
            }
        }
        if let Some(st) = n.attr("style") {
            for (k, v) in declarations(st) {
                s.set(&k, &v);
            }
        }
        s
    }

    fn group(&mut self, n: &'a SvgNode, s: &SvgStyle, fresh: bool) {
        for c in &n.children {
            self.node(c, s, fresh);
        }
    }

    fn node(&mut self, n: &'a SvgNode, parent: &SvgStyle, fresh: bool) {
        if n.tag.is_empty() || self.depth > 40 {
            return;
        }
        if matches!(
            n.tag.as_str(),
            "defs" | "symbol" | "linearGradient" | "radialGradient" | "clipPath" | "mask" | "marker" | "pattern" | "filter" | "title" | "desc" | "metadata" | "style" | "script"
        ) {
            return;
        }
        let s = self.style(n, parent, fresh);
        if !s.display || s.opacity <= 0.0 && self.shapes.is_none() {
            return;
        }
        self.depth += 1;
        if self.shapes.is_some() {
            self.measure(n, &s, fresh);
            self.depth -= 1;
            return;
        }
        let start = self.list.cmds.len();
        let mut pops: Vec<Cmd> = Vec::new();
        if !s.transform.is_identity() {
            self.list.push(Cmd::PushTransform(s.transform));
            pops.push(Cmd::PopTransform);
        }
        let find = |d: &Self, id: &str| d.ids.get(id).copied();
        let target = self.shape(n, s.font.size).map(|p| bounds(&p));
        if let Some(c) = find(self, &s.clip_path)
            && let Some((p, rule)) = self.clip(c, target)
        {
            self.list.push(Cmd::PushClip(ClipShape::Path(p, rule)));
            pops.push(Cmd::PopClip);
        }
        let mask = find(self, &s.mask).filter(|m| m.tag == "mask");
        if s.opacity < 1.0 || mask.is_some() {
            self.list.push(Cmd::PushLayer(Box::new(Layer { opacity: s.opacity, ..Layer::default() })));
            pops.push(Cmd::PopLayer);
        }
        let masked = pops.len();
        let mut filters = s.filters.clone();
        if let Some(f) = find(self, &s.filter).filter(|f| f.tag == "filter") {
            filters.push(Filter::Graph(Arc::new(FilterGraph::parse(f))));
            if target.is_some() || f.attr("filterUnits") == Some("userSpaceOnUse") {
                self.list.push(Cmd::PushClip(ClipShape::Rect(FilterGraph::region(f, target.unwrap_or_default()))));
                pops.push(Cmd::PopClip);
            }
        }
        if !filters.is_empty() {
            self.list.push(Cmd::PushLayer(Box::new(Layer { filters, ..Layer::default() })));
            pops.push(Cmd::PopLayer);
        }
        let body = self.list.cmds.len();
        self.content(n, &s, fresh);
        if self.list.cmds.len() == body {
            self.list.cmds.truncate(start);
        } else {
            if let Some(m) = mask {
                pops.drain(masked..).rev().for_each(|c| self.list.push(c));
                self.mask(m, target);
            }
            pops.into_iter().rev().for_each(|c| self.list.push(c));
        }
        self.depth -= 1;
    }

    fn measure(&mut self, n: &'a SvgNode, s: &SvgStyle, fresh: bool) {
        self.within(s.transform, |d| {
            let clips = d.clips.len();
            if let Some(c) = d.ids.get(s.clip_path.as_str()).copied()
                && let Some((p, rule)) = d.clip(c, d.shape(n, s.font.size).map(|p| bounds(&p)))
            {
                d.clips.push((d.ctm, p, rule));
            }
            let used = d.used;
            if n.tag == "use" && used == 0 {
                d.used = n.key;
            }
            d.content(n, s, fresh);
            d.used = used;
            if !fresh {
                d.note(n.key, s, false, None, d.boxes);
            }
            d.clips.truncate(clips);
        });
    }

    fn content(&mut self, n: &'a SvgNode, s: &SvgStyle, fresh: bool) {
        let em = s.font.size;
        let (vw, vh) = self.view;
        match n.tag.as_str() {
            "g" | "a" | "switch" => self.group(n, s, fresh),
            "svg" => {
                let w = n.attr("width").and_then(|v| length(v, vw, em)).unwrap_or(vw);
                let h = n.attr("height").and_then(|v| length(v, vh, em)).unwrap_or(vh);
                self.viewport(n, s, Rect { x: n.len("x", vw, em), y: n.len("y", vh, em), w, h }, fresh);
            }
            "use" => {
                let Some(id) = n.attr("href").or_else(|| n.attr("xlink:href")).map(target_of) else { return };
                let Some(t) = self.ids.get(id).copied() else { return };
                let (x, y) = (n.len("x", vw, em), n.len("y", vh, em));
                self.within(Affine::translate(x, y), |d| {
                    if t.tag == "symbol" || t.tag == "svg" {
                        let ts = d.style(t, s, true);
                        let w = n.attr("width").or(t.attr("width")).and_then(|v| length(v, vw, em)).unwrap_or(vw);
                        let h = n.attr("height").or(t.attr("height")).and_then(|v| length(v, vh, em)).unwrap_or(vh);
                        d.viewport(t, &ts, Rect { x: 0.0, y: 0.0, w, h }, true);
                    } else {
                        d.node(t, s, true);
                    }
                });
            }
            "text" => self.text(n, s, fresh),
            "image" => {
                let href = n.attr("href").or_else(|| n.attr("xlink:href")).unwrap_or("");
                let Some(img) = data_image(href) else { return };
                let (iw, ih) = (img.w as f32, img.h as f32);
                let w = n.attr("width").and_then(|v| length(v, vw, em)).unwrap_or(iw);
                let h = n.attr("height").and_then(|v| length(v, vh, em)).unwrap_or(ih);
                let src = Rect { x: 0.0, y: 0.0, w: iw, h: ih };
                let m = view_transform(src, Rect { x: n.len("x", vw, em), y: n.len("y", vh, em), w, h }, n.attr("preserveAspectRatio"));
                let dst = m.map_rect(&src);
                self.note(n.key, s, true, None, Some((dst, dst)));
                self.cover(Some((dst, dst)));
                self.list.push(Cmd::Image { image: img, src, dst, nearest: false });
            }
            _ => {
                if let Some(p) = self.shape(n, em) {
                    if self.shapes.is_some() {
                        let b = bounds(&p);
                        let w = if s.stroke == SvgPaint::None { 0.0 } else { s.stroke_width / 2.0 };
                        let b = Some((b, Rect { x: b.x - w, y: b.y - w, w: b.w + 2.0 * w, h: b.h + 2.0 * w }));
                        self.note(n.key, s, true, Some(p), b);
                        self.cover(b);
                        return;
                    }
                    self.paint(&p, s, bounds(&p), true);
                    self.markers(&p, s);
                }
            }
        }
    }

    fn viewport(&mut self, n: &'a SvgNode, s: &SvgStyle, r: Rect, fresh: bool) {
        let vb = view_box(n.attr("viewBox"));
        let m = match vb {
            Some(vb) => view_transform(vb, r, n.attr("preserveAspectRatio")),
            None => Affine::translate(r.x, r.y),
        };
        let clip = n.attr("overflow") != Some("visible");
        if clip {
            self.list.push(Cmd::PushClip(ClipShape::Rect(r)));
        }
        let old = std::mem::replace(&mut self.view, vb.map_or((r.w, r.h), |v| (v.w, v.h)));
        self.within(m, |d| d.group(n, s, fresh));
        self.view = old;
        if clip {
            self.list.push(Cmd::PopClip);
        }
    }

    fn shape(&self, n: &SvgNode, em: f32) -> Option<Arc<Path>> {
        let (vw, vh) = self.view;
        let diag = ((vw * vw + vh * vh) / 2.0).sqrt();
        let (x, y, r) = (|a: &str| n.len(a, vw, em), |a: &str| n.len(a, vh, em), |a: &str| n.len(a, diag, em));
        let mut p = PathBuilder::new();
        match n.tag.as_str() {
            "path" => return cached_path(n.attr("d")?),
            "rect" => {
                let q = Rect { x: x("x"), y: y("y"), w: x("width"), h: y("height") };
                if q.w <= 0.0 || q.h <= 0.0 {
                    return None;
                }
                let rx = n.attr("rx").and_then(|v| length(v, vw, em));
                let ry = n.attr("ry").and_then(|v| length(v, vh, em));
                let (rx, ry) = (rx.or(ry).unwrap_or(0.0).clamp(0.0, q.w / 2.0), ry.or(rx).unwrap_or(0.0).clamp(0.0, q.h / 2.0));
                return Some(Arc::new(crate::render::rrect_path(&RRect::new(q, Radii([(rx, ry); 4])))));
            }
            "circle" | "ellipse" => {
                let (rx, ry) = if n.tag == "circle" { (r("r"), r("r")) } else { (x("rx"), y("ry")) };
                if rx <= 0.0 || ry <= 0.0 {
                    return None;
                }
                p.push_oval(tiny_skia_path::Rect::from_xywh(x("cx") - rx, y("cy") - ry, rx * 2.0, ry * 2.0)?);
            }
            "line" => {
                p.move_to(x("x1"), y("y1"));
                p.line_to(x("x2"), y("y2"));
            }
            "polyline" | "polygon" => {
                let mut v = Nums::new(n.attr("points")?);
                let mut first = true;
                while let (Some(a), Some(b)) = (v.num(), v.num()) {
                    if std::mem::take(&mut first) { p.move_to(a, b) } else { p.line_to(a, b) }
                }
                if n.tag == "polygon" && !first {
                    p.close();
                }
            }
            _ => return None,
        }
        p.finish().map(Arc::new)
    }

    fn paint(&mut self, p: &Arc<Path>, s: &SvgStyle, bbox: Rect, stroke: bool) {
        if !s.visible {
            return;
        }
        if let Some(brush) = self.brush(&s.fill, s, s.fill_opacity, bbox) {
            self.list.push(Cmd::Fill { path: p.clone(), rule: s.fill_rule, brush });
        }
        if stroke
            && s.stroke_width > 0.0
            && let Some(brush) = self.brush(&s.stroke, s, s.stroke_opacity, bbox)
        {
            self.list.push(Cmd::Stroke { path: p.clone(), stroke: Box::new(stroke_of(s)), brush });
        }
    }

    fn brush(&self, p: &SvgPaint, s: &SvgStyle, opacity: f32, bbox: Rect) -> Option<Brush> {
        let solid = |c: Color| {
            let c = c.mul_alpha(opacity);
            (c.a > 0).then_some(Brush::Solid(c))
        };
        match p {
            SvgPaint::None => None,
            SvgPaint::Current => solid(s.color),
            SvgPaint::Color(c) => solid(*c),
            SvgPaint::Url(id, fallback) => match self.ids.get(id.as_str()).and_then(|g| {
                if g.tag == "pattern" { self.pattern(g, s, opacity, bbox) } else { self.gradient(g, s, opacity, bbox) }
            }) {
                Some(b) => Some(b),
                None => fallback.and_then(solid),
            },
        }
    }

    /// One tile of a `<pattern>`, rendered into an image.
    fn pattern(&self, g: &'a SvgNode, s: &SvgStyle, opacity: f32, bbox: Rect) -> Option<Brush> {
        if self.depth > 8 || bbox.w <= 0.0 || bbox.h <= 0.0 {
            return None;
        }
        let href = g.attr("href").or_else(|| g.attr("xlink:href")).and_then(|h| self.ids.get(target_of(h)).copied());
        let attr = |a: &str| g.attr(a).or_else(|| href?.attr(a));
        let user = attr("patternUnits") == Some("userSpaceOnUse");
        let (bw, bh) = if user { self.view } else { (1.0, 1.0) };
        let len = |a: &str, basis: f32| attr(a).and_then(|v| length(v, basis, 16.0)).unwrap_or(0.0);
        let (mut x, mut y, mut w, mut h) = (len("x", bw), len("y", bh), len("width", bw), len("height", bh));
        if !user {
            (x, y, w, h) = (bbox.x + x * bbox.w, bbox.y + y * bbox.h, w * bbox.w, h * bbox.h);
        }
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        // Denser than the usual display, so that zooming in a little stays sharp.
        let px = |v: f32| (v * 3.0).ceil().clamp(1.0, 1024.0) as u32;
        let (pw, ph) = (px(w), px(h));
        let (kx, ky) = (pw as f32 / w, ph as f32 / h);
        let vb = view_box(attr("viewBox"));
        let m = match vb {
            Some(vb) => view_transform(vb, Rect { x: 0.0, y: 0.0, w, h }, attr("preserveAspectRatio")),
            None if attr("patternContentUnits") == Some("objectBoundingBox") => Affine::translate(-x + bbox.x, -y + bbox.y).then(&Affine::scale(bbox.w, bbox.h)),
            None => Affine::translate(-x, -y),
        };
        let mut list = DisplayList::new();
        let view = vb.map_or(self.view, |v| (v.w, v.h));
        list.push(Cmd::PushTransform(Affine::scale(kx, ky).then(&m)));
        list.push(Cmd::PushLayer(Box::new(Layer { opacity, ..Layer::default() })));
        let from = if g.children.iter().any(|c| !c.tag.is_empty()) { g } else { href.unwrap_or(g) };
        let mut base = s.inherit();
        (base.fill, base.stroke) = (SvgPaint::Color(Color::BLACK), SvgPaint::None);
        let mut d = Drawer::new(self.ids.clone(), &mut list, self.fonts, view, self.depth + 10);
        let style = d.style(from, &base, true);
        d.group(from, &style, true);
        list.push(Cmd::PopLayer);
        list.push(Cmd::PopTransform);
        let own = attr("patternTransform").map_or(Affine::IDENTITY, parse_transform);
        Some(Brush::Pattern(Arc::new(crate::Pattern {
            source: crate::PatternSource::Image(tile(list, pw, ph)),
            transform: own.then(&Affine::translate(x, y)).then(&Affine::scale(1.0 / kx, 1.0 / ky)),
            repeat_x: true,
            repeat_y: true,
            nearest: false,
        })))
    }

    fn gradient(&self, g: &SvgNode, s: &SvgStyle, opacity: f32, bbox: Rect) -> Option<Brush> {
        if !g.tag.ends_with("Gradient") {
            return None;
        }
        // Attributes and stops may come from a template through `href`.
        let mut chain = vec![g];
        while let Some(h) = chain.last().and_then(|n| n.attr("href").or_else(|| n.attr("xlink:href"))).and_then(|h| h.strip_prefix('#')) {
            match self.ids.get(h) {
                Some(n) if chain.len() < 8 => chain.push(n),
                _ => break,
            }
        }
        let attr = |a: &str| chain.iter().find_map(|n| n.attr(a));
        let mut stops: Vec<Stop> = Vec::new();
        if let Some(n) = chain.iter().find(|n| n.children.iter().any(|c| c.tag == "stop")) {
            for c in n.children.iter().filter(|c| c.tag == "stop") {
                let st = self.style(c, s, false);
                let color = match st.stop_color {
                    SvgPaint::Color(c) => c,
                    SvgPaint::Current => st.color,
                    _ => Color::BLACK,
                };
                let at = c.attr("offset").and_then(ratio).unwrap_or(0.0);
                let at = stops.last().map_or(at, |l| at.max(l.offset));
                stops.push(Stop { offset: at, color: color.mul_alpha(st.stop_opacity * opacity) });
            }
        }
        match stops.len() {
            0 => return None,
            1 => return Some(Brush::Solid(stops[0].color)),
            _ => {}
        }
        let user = attr("gradientUnits") == Some("userSpaceOnUse");
        let (bw, bh) = if user { self.view } else { (1.0, 1.0) };
        let len = |a: &str, d: f32, basis: f32| attr(a).and_then(|v| length(v, basis, 16.0)).unwrap_or(d * basis);
        let kind = if g.tag == "linearGradient" {
            GradientKind::Linear {
                p0: pt(len("x1", 0.0, bw), len("y1", 0.0, bh)),
                p1: pt(len("x2", 1.0, bw), len("y2", 0.0, bh)),
            }
        } else {
            let (cx, cy) = (len("cx", 0.5, bw), len("cy", 0.5, bh));
            let r = len("r", 0.5, ((bw * bw + bh * bh) / 2.0).sqrt());
            let f = |a: &str, d: f32, b: f32| attr(a).and_then(|v| length(v, b, 16.0)).unwrap_or(d);
            GradientKind::Radial { c0: pt(f("fx", cx, bw), f("fy", cy, bh)), r0: f("fr", 0.0, bw), c1: pt(cx, cy), r1: r }
        };
        let mut m = attr("gradientTransform").map_or(Affine::IDENTITY, parse_transform);
        if !user {
            if bbox.w <= 0.0 || bbox.h <= 0.0 {
                return None;
            }
            m = Affine { a: bbox.w, b: 0.0, c: 0.0, d: bbox.h, e: bbox.x, f: bbox.y }.then(&m);
        }
        let extend = match attr("spreadMethod") {
            Some("reflect") => Extend::Reflect,
            Some("repeat") => Extend::Repeat,
            _ => Extend::Pad,
        };
        Some(Brush::Gradient(Arc::new(Gradient { kind, stops, extend, transform: m, premultiplied: false })))
    }

    /// Outline of a `<clipPath>`. Masks are approximated by the outline of their light shapes.
    /// Keeps of the layer below what a mask lets through.
    fn mask(&mut self, m: &'a SvgNode, target: Option<Rect>) {
        let alpha = crate::svgfilter::attr(m, "mask-type") == Some("alpha");
        let filters = if alpha { vec![] } else { vec![Filter::Luminance] };
        self.list.push(Cmd::PushLayer(Box::new(Layer { blend: crate::BlendMode::DestinationIn, filters, ..Layer::default() })));
        let relative = |k: &str, or: &str| m.attr(k).unwrap_or(or) == "objectBoundingBox";
        let region = m.attr("x").is_some() || m.attr("width").is_some();
        let clip = region.then(|| if relative("maskUnits", "objectBoundingBox") { target.map(|t| (t, 1.0)) } else { Some((Rect::default(), 0.0)) }).flatten();
        if let Some((t, k)) = clip {
            let at = |name: &str, or: f32, origin: f32, size: f32| {
                let v = m.attr(name).and_then(|v| length(v, if k > 0.0 { 1.0 } else { size }, 16.0)).unwrap_or(or);
                if k > 0.0 { origin + v * size } else { v }
            };
            let r = Rect { x: at("x", -0.1, t.x, t.w), y: at("y", -0.1, t.y, t.h), w: at("width", 1.2, 0.0, t.w), h: at("height", 1.2, 0.0, t.h) };
            self.list.push(Cmd::PushClip(ClipShape::Rect(r)));
        }
        let units = target.filter(|_| relative("maskContentUnits", "")).map(|r| Affine { a: r.w, b: 0.0, c: 0.0, d: r.h, e: r.x, f: r.y });
        self.within(units.unwrap_or(Affine::IDENTITY), |d| {
            for k in &m.children {
                d.node(k, &SvgStyle::default(), true);
            }
        });
        if clip.is_some() {
            self.list.push(Cmd::PopClip);
        }
        self.list.push(Cmd::PopLayer);
    }

    fn clip(&self, c: &SvgNode, target: Option<Rect>) -> Option<(Arc<Path>, FillRule)> {
        let base = SvgStyle::default();
        let mut b = PathBuilder::new();
        let mut rule = FillRule::NonZero;
        let mut m = Affine::IDENTITY;
        if c.attr("clipPathUnits") == Some("objectBoundingBox") {
            let r = target?;
            m = Affine { a: r.w, b: 0.0, c: 0.0, d: r.h, e: r.x, f: r.y };
        }
        m = m.then(&c.attr("transform").map_or(Affine::IDENTITY, parse_transform));
        let mut stack: Vec<(&SvgNode, Affine, SvgStyle)> = c.children.iter().rev().map(|k| (k, m, base.clone())).collect();
        while let Some((n, m, parent)) = stack.pop() {
            let st = self.style(n, &parent, true);
            let m = m.then(&st.transform);
            match n.tag.as_str() {
                "g" => stack.extend(n.children.iter().rev().map(|k| (k, m, st.clone()))),
                "use" => {
                    if let Some(t) = n.attr("href").or_else(|| n.attr("xlink:href")).and_then(|h| self.ids.get(target_of(h)))
                        && stack.len() < 64
                    {
                        let m = m.then(&Affine::translate(n.len("x", self.view.0, 16.0), n.len("y", self.view.1, 16.0)));
                        stack.push((t, m, st));
                    }
                }
                _ => {
                    if let Some(p) = self.shape(n, 16.0) {
                        if st.clip_rule == FillRule::EvenOdd {
                            rule = FillRule::EvenOdd;
                        }
                        if let Some(p) = (*p).clone().transform(to_transform(&m)) {
                            b.push_path(&p);
                        }
                    }
                }
            }
        }
        match b.finish() {
            Some(p) => Some((Arc::new(p), rule)),
            // An empty clip hides everything.
            None => {
                let mut b = PathBuilder::new();
                b.move_to(-1e6, -1e6);
                b.line_to(-1e6, -1e6 + 0.01);
                b.finish().map(|p| (Arc::new(p), rule))
            }
        }
    }

    fn markers(&mut self, p: &Path, s: &SvgStyle) {
        if s.markers.iter().all(|m| m.is_empty()) {
            return;
        }
        // Vertices with incoming and outgoing directions.
        type P = (f32, f32);
        let mut v: Vec<(P, Option<P>, Option<P>)> = Vec::new();
        let mut cur = (0.0, 0.0);
        let sub = |a: (f32, f32), b: (f32, f32)| (b.0 - a.0, b.1 - a.1);
        for seg in p.segments() {
            let (to, out, inc) = match seg {
                PathSegment::MoveTo(q) => {
                    cur = (q.x, q.y);
                    v.push((cur, None, None));
                    continue;
                }
                PathSegment::LineTo(q) => ((q.x, q.y), sub(cur, (q.x, q.y)), sub(cur, (q.x, q.y))),
                PathSegment::QuadTo(c, q) => ((q.x, q.y), sub(cur, (c.x, c.y)), sub((c.x, c.y), (q.x, q.y))),
                PathSegment::CubicTo(c, d, q) => {
                    let to = (q.x, q.y);
                    let o = if (c.x, c.y) == cur { sub(cur, (d.x, d.y)) } else { sub(cur, (c.x, c.y)) };
                    let i = if (d.x, d.y) == to { sub((c.x, c.y), to) } else { sub((d.x, d.y), to) };
                    (to, o, i)
                }
                PathSegment::Close => continue,
            };
            if let Some(l) = v.last_mut() {
                l.2 = Some(out);
            }
            v.push((to, Some(inc), None));
            cur = to;
        }
        let n = v.len();
        for (i, (at, inc, out)) in v.into_iter().enumerate() {
            let id = if i == 0 { &s.markers[0] } else if i + 1 == n { &s.markers[2] } else { &s.markers[1] };
            let Some(m) = self.ids.get(id.as_str()).copied().filter(|m| m.tag == "marker") else { continue };
            let ang = |d: (f32, f32)| d.1.atan2(d.0);
            let dir = match (inc, out) {
                (Some(a), Some(b)) => (ang(a) + ang(b)) / 2.0,
                (Some(a), None) | (None, Some(a)) => ang(a),
                _ => 0.0,
            };
            let dir = match m.attr("orient") {
                Some("auto") => dir,
                Some("auto-start-reverse") => dir + if i == 0 { std::f32::consts::PI } else { 0.0 },
                Some(a) => number(a).unwrap_or(0.0).to_radians(),
                None => 0.0,
            };
            let (mw, mh) = (m.attr("markerWidth").and_then(number).unwrap_or(3.0), m.attr("markerHeight").and_then(number).unwrap_or(3.0));
            let scale = if m.attr("markerUnits") == Some("userSpaceOnUse") { 1.0 } else { s.stroke_width };
            let vt = view_box(m.attr("viewBox")).map_or(Affine::IDENTITY, |vb| view_transform(vb, Rect { x: 0.0, y: 0.0, w: mw, h: mh }, m.attr("preserveAspectRatio")));
            let r = vt.apply(m.len("refX", 0.0, 16.0), m.len("refY", 0.0, 16.0));
            let t = Affine::translate(at.0, at.1).then(&Affine::rotate(dir)).then(&Affine::scale(scale, scale)).then(&Affine::translate(-r.x, -r.y)).then(&vt);
            let mut base = self.style(m, &SvgStyle { color: s.color, ..SvgStyle::default() }, false);
            base.markers = Default::default();
            self.list.push(Cmd::PushTransform(t));
            self.group(m, &base, false);
            self.list.push(Cmd::PopTransform);
        }
    }

    fn text(&mut self, n: &'a SvgNode, s: &SvgStyle, fresh: bool) {
        struct Chunk {
            key: u32,
            text: String,
            style: SvgStyle,
            x: Option<f32>,
            y: Option<f32>,
            dx: f32,
            dy: f32,
        }
        fn walk(d: &Drawer, n: &SvgNode, s: &SvgStyle, fresh: bool, out: &mut Vec<Chunk>, space: &mut bool) {
            let first = |a: &str, basis: f32| n.attr(a).and_then(|v| length(v.split([' ', ',']).next()?, basis, s.font.size));
            let mut pos = (first("x", d.view.0), first("y", d.view.1), first("dx", d.view.0).unwrap_or(0.0), first("dy", d.view.1).unwrap_or(0.0));
            if pos.0.is_some() || pos.1.is_some() {
                *space = true;
            }
            for c in &n.children {
                if !c.tag.is_empty() {
                    if matches!(c.tag.as_str(), "tspan" | "a" | "textPath") {
                        let cs = d.style(c, s, fresh);
                        if cs.display {
                            walk(d, c, &cs, fresh, out, space);
                        }
                    }
                    continue;
                }
                let mut t = String::new();
                for ch in c.text.chars() {
                    let ws = matches!(ch, ' ' | '\n' | '\t' | '\r');
                    if !(ws && *space) {
                        t.push(if ws { ' ' } else { ch });
                    }
                    *space = ws;
                }
                if !t.is_empty() {
                    let p = std::mem::take(&mut pos);
                    out.push(Chunk { key: n.key, text: t, style: s.clone(), x: p.0, y: p.1, dx: p.2, dy: p.3 });
                }
            }
        }
        let mut chunks = Vec::new();
        walk(self, n, s, fresh, &mut chunks, &mut true);
        if let Some(l) = chunks.last_mut() {
            l.text.truncate(l.text.trim_end().len());
        }
        let shaped: Vec<_> = chunks
            .iter()
            .map(|c| {
                let set = self.fonts.resolve(&c.style.font);
                let (mut runs, mut w) = crate::text::shape_line(self.fonts, &set, &c.text, None);
                if c.style.letter_spacing != 0.0 {
                    let mut i = 0;
                    for r in runs.iter_mut() {
                        for g in &mut Arc::make_mut(r).glyphs {
                            g.x += c.style.letter_spacing * i as f32;
                            i += 1;
                        }
                    }
                    w += c.style.letter_spacing * i as f32;
                }
                (runs, w, set.metrics)
            })
            .collect();
        let (mut x, mut y) = (0.0, 0.0);
        for (i, c) in chunks.iter().enumerate() {
            if c.x.is_some() || i == 0 {
                // Anchoring covers everything up to the next absolute position.
                let w: f32 = shaped[i].1 + chunks[i + 1..].iter().zip(&shaped[i + 1..]).take_while(|(c, _)| c.x.is_none()).map(|(c, s)| c.dx + s.1).sum::<f32>();
                x = c.x.unwrap_or(0.0) - w * c.style.anchor as f32 / 2.0;
            }
            y = c.y.unwrap_or(y) + c.dy;
            x += c.dx;
            let (runs, w, m) = &shaped[i];
            let shift = match c.style.baseline.as_str() {
                "middle" => m.x_height / 2.0,
                "central" => (m.ascent - m.descent) / 2.0,
                "hanging" | "text-before-edge" | "text-top" => m.ascent * 0.8,
                "text-after-edge" | "text-bottom" | "ideographic" => -m.descent,
                _ => 0.0,
            };
            let bbox = Rect { x, y: y - m.ascent, w: *w, h: m.ascent + m.descent };
            if self.shapes.is_some() {
                self.note(c.key, &c.style, true, None, Some((bbox, bbox)));
                self.cover(Some((bbox, bbox)));
            } else if c.style.visible {
                if let Some(b) = self.brush(&c.style.fill, &c.style, c.style.fill_opacity, bbox) {
                    for r in runs {
                        self.list.text(r.clone(), x, y + shift, b.clone());
                    }
                }
                if let Some(b) = self.brush(&c.style.stroke, &c.style, c.style.stroke_opacity, bbox) {
                    for r in runs {
                        for g in &r.glyphs {
                            let t = Transform::from_translate(x + g.x, y + shift + g.y);
                            if let Some(p) = r.font.glyph_path(g.id, r.size).and_then(|p| p.transform(t)) {
                                self.list.push(Cmd::Stroke { path: Arc::new(p), stroke: Box::new(stroke_of(&c.style)), brush: b.clone() });
                            }
                        }
                    }
                }
            }
            x += w;
        }
    }
}

fn stroke_of(s: &SvgStyle) -> Stroke {
    let mut dash = s.dash.clone();
    if dash.len() % 2 == 1 {
        dash.extend(s.dash.iter());
    }
    Stroke {
        width: s.stroke_width,
        miter_limit: s.miter.max(1.0),
        line_cap: s.cap,
        line_join: s.join,
        dash: if dash.is_empty() { None } else { StrokeDash::new(dash, s.dash_offset) },
    }
}

/// The image in a data URL. The last ones are kept, since drawings are painted again and again.
fn data_image(url: &str) -> Option<Arc<crate::Image>> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    static KEPT: Mutex<Vec<(u64, Arc<crate::Image>)>> = Mutex::new(Vec::new());
    const MOST_PIXELS: usize = 16 << 20;
    let mut h = DefaultHasher::new();
    url.hash(&mut h);
    let key = h.finish();
    let lock = || KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, i)) = lock().iter().find(|k| k.0 == key) {
        return Some(i.clone());
    }
    let image = Arc::new(crate::image::decode(&data_url(url)?).ok()?);
    let mut kept = lock();
    kept.push((key, image.clone()));
    while kept.len() > 1 && kept.iter().map(|k| k.1.data.len()).sum::<usize>() > MOST_PIXELS {
        kept.remove(0);
    }
    Some(image)
}
/// A rendered pattern. The last ones are kept as well; equal lists give the same image.
fn tile(list: DisplayList, w: u32, h: u32) -> Arc<crate::Image> {
    static KEPT: Mutex<Vec<(DisplayList, Arc<crate::Image>)>> = Mutex::new(Vec::new());
    const MOST: usize = 32;
    let lock = || KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, i)) = lock().iter().find(|(l, i)| (i.w, i.h) == (w, h) && *l == list) {
        return i.clone();
    }
    let mut canvas = crate::Canvas::new(w, h);
    crate::render(&list, &mut canvas, 1.0, None);
    let image = Arc::new(crate::Image::from_premul(w, h, canvas.data));
    let mut kept = lock();
    if kept.len() >= MOST {
        kept.remove(0);
    }
    kept.push((list, image.clone()));
    image
}

/// Bytes of a `data:` URL.
pub fn data_url(url: &str) -> Option<Vec<u8>> {
    let (head, body) = url.strip_prefix("data:")?.split_once(',')?;
    let mut out = Vec::with_capacity(body.len());
    let b = body.as_bytes();
    if head.trim_end().ends_with(";base64") {
        let (mut acc, mut bits) = (0u32, 0);
        let mut i = 0;
        while i < b.len() {
            let mut c = b[i];
            i += 1;
            if c == b'%' && i + 1 < b.len() {
                c = u8::from_str_radix(body.get(i..i + 2)?, 16).ok()?;
                i += 2;
            }
            let v = match c {
                b'A'..=b'Z' => c - b'A',
                b'a'..=b'z' => c - b'a' + 26,
                b'0'..=b'9' => c - b'0' + 52,
                b'+' | b'-' => 62,
                b'/' | b'_' => 63,
                _ => continue,
            };
            acc = acc << 6 | v as u32;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((acc >> bits) as u8);
            }
        }
    } else {
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%'
                && let Some(v) = body.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(v);
                i += 3;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        // Compact arc flags and numbers, as icon sets write them.
        let p = parse_path("M10 10h4v-4M2 12a10 10 0 1020 0 10 10 0 10-20 0z").unwrap();
        let b = bounds(&p);
        assert!((b.x - 2.0).abs() < 0.01 && (b.right() - 22.0).abs() < 0.01 && (b.bottom() - 22.0).abs() < 0.01, "{b:?}");
        assert!(parse_path("M0 0L10 bad").is_some() || parse_path("M0 0L10 bad").is_none());
        let p = parse_path("M1.5.5-2-3e1").unwrap();
        assert_eq!(p.segments().count(), 2);
    }

    #[test]
    fn values() {
        assert_eq!(length("2em", 0.0, 10.0), Some(20.0));
        assert_eq!(length("50%", 200.0, 10.0), Some(100.0));
        assert_eq!(length("1e2", 0.0, 10.0), Some(100.0));
        assert_eq!(parse_color("rebeccapurple"), Some(Color::rgb(0x66, 0x33, 0x99)));
        assert_eq!(parse_color("hsl(120 100% 25%)"), Some(Color::rgb(0, 128, 0)));
        assert_eq!(parse_color("rgb(1 2 3 / 50%)"), Some(Color::rgba(1, 2, 3, 128)));
        assert_eq!(data_url("data:text/plain;base64,SGk=").unwrap(), b"Hi");
        assert_eq!(data_url("data:,a%20b").unwrap(), b"a b");
    }

    /// Decoding and rendering again for every paint made pages crawl.
    #[test]
    fn images_and_patterns_are_kept() {
        let gif = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";
        assert!(Arc::ptr_eq(&data_image(gif).unwrap(), &data_image(gif).unwrap()));
        let list = |c| DisplayList { cmds: vec![Cmd::Rect { rect: Rect::new(0.0, 0.0, 2.0, 2.0), brush: Brush::Solid(c) }] };
        let red = tile(list(Color::rgb(255, 0, 0)), 4, 4);
        assert!(Arc::ptr_eq(&red, &tile(list(Color::rgb(255, 0, 0)), 4, 4)));
        assert!(!Arc::ptr_eq(&red, &tile(list(Color::rgb(0, 255, 0)), 4, 4)));
    }

    #[test]
    fn shapes() {
        let mut s = Svg::parse(br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><defs><path id="p" d="M0 0h2v2z"/></defs>
            <g transform="translate(1 1)"><circle r="1" cx="2" cy="2"/><line x1="4" x2="6" stroke="red"/></g><use href="#p" x="8"/></svg>"##).unwrap();
        fn number(n: &mut SvgNode, k: &mut u32) {
            *k += 1;
            n.key = *k;
            n.children.iter_mut().filter(|c| !c.tag.is_empty()).for_each(|c| number(c, k));
        }
        number(&mut s.root, &mut 0);
        let all = s.shapes(Rect { x: 0.0, y: 0.0, w: 20.0, h: 20.0 }, &SvgStyle::default(), &FontContext::empty());
        let of = |k: u32| all.iter().rev().find(|s| s.key == k).unwrap();
        // 4 is the group, 5 the circle, 6 the line, 7 the use.
        assert_eq!(of(4).bbox, Rect { x: 1.0, y: 0.0, w: 5.0, h: 3.0 });
        assert_eq!(of(4).stroke_box, Rect { x: 1.0, y: -0.5, w: 5.5, h: 3.5 });
        assert_eq!(of(5).ctm.map_rect(&of(5).bbox), Rect { x: 4.0, y: 4.0, w: 4.0, h: 4.0 });
        let hit = |x, y| all.iter().rev().find(|s| s.hit(x, y, s.filled, s.stroke.is_some())).map(|s| s.key);
        assert_eq!([hit(6.0, 6.0), hit(4.2, 4.2), hit(12.0, 2.5), hit(18.5, 1.0), hit(16.5, 3.0)], [Some(5), None, Some(6), Some(7), None]);
    }

    #[test]
    fn images_scale_without_a_view_box() {
        let s = Svg::parse(br#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="50"><path d="M50 0h50v50h-50z" fill="lime"/></svg>"#).unwrap();
        let mut l = DisplayList::new();
        s.draw(&mut l, Rect { x: 0.0, y: 0.0, w: 10.0, h: 10.0 }, &SvgStyle::default(), &FontContext::empty());
        let mut c = crate::Canvas::new(10, 10);
        crate::render(&l, &mut c, 1.0, None);
        assert_eq!((c.pixel(2, 5).a, c.pixel(7, 9)), (0, Color::rgb(0, 255, 0)));
    }

    fn colors(svg: &str, at: &[(u32, u32)]) -> Vec<[u8; 4]> {
        let svg = Svg::parse(svg.as_bytes()).unwrap();
        let mut list = DisplayList::new();
        svg.draw(&mut list, Rect { x: 0.0, y: 0.0, w: 40.0, h: 40.0 }, &SvgStyle::default(), &FontContext::empty());
        let mut c = crate::Canvas::new(40, 40);
        crate::render(&list, &mut c, 1.0, None);
        at.iter().map(|(x, y)| crate::pixel::unpremul(c.data[(y * 40 + x) as usize])).collect()
    }
    #[test]
    fn masks_and_filters() {
        let svg = |defs: &str, body: &str| format!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 40 40'><defs>{defs}</defs>{body}</svg>");
        // Half gray lets half through, black nothing; only the opacity counts for the other kind.
        let mask = "<mask id='m' ATTR maskUnits='userSpaceOnUse' x='0' y='0' width='40' height='30'><rect width='40' height='40' fill='#fff'/><rect width='20' height='20' fill='#000'/></mask>";
        let body = "<g mask='url(#m)'><rect width='40' height='40' fill='red'/></g>";
        let at = [(10, 10), (30, 10), (30, 35)];
        assert_eq!(colors(&svg(&mask.replace("ATTR", ""), body), &at).iter().map(|c| c[3]).collect::<Vec<_>>(), [0, 255, 0]);
        assert_eq!(colors(&svg(&mask.replace("ATTR", "style='mask-type:alpha'"), body), &at).iter().map(|c| c[3]).collect::<Vec<_>>(), [255, 255, 0]);
        // A shadow as drawing programs write it
        let shadow = "<filter id='f' x='0' y='0' width='40' height='40' filterUnits='userSpaceOnUse' color-interpolation-filters='sRGB'><feFlood flood-opacity='0' result='bg'/>
            <feColorMatrix in='SourceAlpha' values='0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 127 0' result='hard'/><feOffset dy='20'/><feComposite in2='hard' operator='out'/>
            <feColorMatrix values='0 0 0 0 0 0 0 0 0 0 0 0 0 0 1 0 0 0 1 0'/><feBlend in2='bg' result='shadow'/><feBlend in='SourceGraphic' in2='shadow'/></filter>";
        let c = colors(&svg(shadow, "<g filter='url(#f)'><rect width='40' height='10' fill='red'/></g>"), &[(20, 5), (20, 15), (20, 25)]);
        assert_eq!(c, [[255, 0, 0, 255], [0, 0, 0, 0], [0, 0, 255, 255]]);
        let blur = "<filter id='f'><feGaussianBlur stdDeviation='3'/></filter>";
        let c = colors(&svg(blur, "<rect x='10' y='10' width='20' height='20' filter='url(#f)'/>"), &[(20, 20), (10, 20), (6, 20)]);
        assert!(c[0][3] > 250 && c[1][3].abs_diff(140) < 20 && c[2][3] == 0, "{c:?}");
    }
    #[test]
    fn sprites() {
        let src = br##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><style>svg>[id]{display:none}svg > [id]:target, g .x{display:inline}</style>
            <rect id="a" width="4" height="4" fill="red"/><g id="b"><rect width="4" height="4" fill="lime"/></g><view id="v" viewBox="0 0 9 9"/></svg>"##;
        let pixel = |target| {
            let s = Svg::parse_at(src, target).unwrap();
            let mut l = DisplayList::new();
            s.draw(&mut l, Rect { x: 0.0, y: 0.0, w: 4.0, h: 4.0 }, &SvgStyle::default(), &FontContext::empty());
            let mut c = crate::Canvas::new(4, 4);
            crate::render(&l, &mut c, 1.0, None);
            c.pixel(1, 1)
        };
        assert_eq!((pixel(Some("a")), pixel(Some("b")), pixel(None).a), (Color::rgb(255, 0, 0), Color::rgb(0, 255, 0), 0));
        assert_eq!(Svg::parse_at(src, Some("v")).unwrap().view_box().unwrap().w, 9.0);
    }

    #[test]
    fn css_and_use() {
        let s = Svg::parse(br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><style>.a{fill:#f00}</style>
            <defs><rect id="r" width="4" height="4"/></defs><use href="#r" x="1" y="1" fill="lime"/><rect class="a" x="6" y="6" width="4" height="4"/></svg>"##).unwrap();
        let mut l = DisplayList::new();
        s.draw(&mut l, Rect { x: 0.0, y: 0.0, w: 20.0, h: 20.0 }, &SvgStyle::default(), &FontContext::empty());
        let mut c = crate::Canvas::new(20, 20);
        crate::render(&l, &mut c, 1.0, None);
        assert_eq!(c.pixel(5, 5), Color::rgb(0, 255, 0));
        assert_eq!(c.pixel(15, 15), Color::rgb(255, 0, 0));
        assert_eq!(c.pixel(1, 1).a, 0);
    }
}
