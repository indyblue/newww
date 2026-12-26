//! SVG `<filter>` elements: a list of steps on whole buffers. Lighting, noise, displacement and
//! images are missing; such a step hands on its input.

use crate::pixel::{self, BlendMode};
use crate::svg::{SvgNode, length, parse_color};
use crate::{Color, Rect, blur};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Input {
    Source,
    Alpha,
    Nothing,
    Step(usize),
}

#[derive(Clone, Debug, PartialEq)]
enum Op {
    Flood(u32),
    /// The second input is below the first.
    Blend(BlendMode),
    Arithmetic([f32; 4]),
    Blur(f32),
    Offset(f32, f32),
    /// Row-major 4x5, on straight colors, in linear light or not
    Matrix(Box<[f32; 20]>, bool),
    /// New values of the straight channels
    Table(Box<[[u8; 256]; 4]>),
    /// Grows, or shrinks when true
    Morphology(f32, bool),
    Shadow(f32, f32, f32, Color),
    /// Later inputs cover earlier ones.
    Merge(Vec<Input>),
    Pass,
}

#[derive(Clone, Debug, PartialEq)]
struct Step {
    op: Op,
    a: Input,
    b: Input,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct FilterGraph {
    steps: Vec<Step>,
}

fn numbers(s: &str) -> Vec<f32> {
    s.split([' ', ',', '\n', '\t', '\r']).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect()
}

/// Presentation attributes may also be in `style`.
pub(crate) fn attr<'a>(n: &'a SvgNode, name: &str) -> Option<&'a str> {
    let styled = n.attr("style").and_then(|s| s.split(';').filter_map(|d| d.split_once(':')).find(|d| d.0.trim() == name));
    styled.map(|d| d.1.trim()).or_else(|| n.attr(name))
}

fn table(n: &SvgNode, linear: bool) -> [u8; 256] {
    let num = |k: &str, or: f32| n.attr(k).and_then(|v| v.trim().parse().ok()).unwrap_or(or);
    let v = numbers(n.attr("tableValues").unwrap_or(""));
    let kind = n.attr("type").unwrap_or("identity");
    let f = |c: f32| match kind {
        "linear" => num("slope", 1.0) * c + num("intercept", 0.0),
        "gamma" => num("amplitude", 1.0) * c.powf(num("exponent", 1.0)) + num("offset", 0.0),
        "discrete" if !v.is_empty() => v[((c * v.len() as f32) as usize).min(v.len() - 1)],
        "table" if v.len() > 1 => {
            let at = c * (v.len() - 1) as f32;
            let i = (at as usize).min(v.len() - 2);
            v[i] + (at - i as f32) * (v[i + 1] - v[i])
        }
        "table" if v.len() == 1 => v[0],
        _ => c,
    };
    std::array::from_fn(|i| {
        let c = i as f32 / 255.0;
        let c = if linear { encode(f(decode(c))) } else { f(c) };
        (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
    })
}

fn decode(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}
fn encode(c: f32) -> f32 {
    if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

impl FilterGraph {
    pub fn parse(filter: &SvgNode) -> FilterGraph {
        let mut names: HashMap<&str, usize> = HashMap::new();
        let mut steps: Vec<Step> = Vec::new();
        for n in filter.children.iter().filter(|n| n.tag.starts_with("fe")).take(64) {
            let last = steps.len().checked_sub(1).map_or(Input::Source, Input::Step);
            let input = |v: Option<&str>| match v {
                Some("SourceGraphic") => Input::Source,
                Some("SourceAlpha") => Input::Alpha,
                Some("BackgroundImage" | "BackgroundAlpha" | "FillPaint" | "StrokePaint") => Input::Nothing,
                Some(v) => names.get(v).map_or(last, |&i| Input::Step(i)),
                None => last,
            };
            let num = |k: &str, or: f32| n.attr(k).and_then(|v| v.trim().parse::<f32>().ok()).unwrap_or(or);
            // One number or one for each direction
            let pair = |k: &str, or: f32| {
                let v = numbers(n.attr(k).unwrap_or(""));
                let x = v.first().copied().unwrap_or(or);
                (x + v.get(1).copied().unwrap_or(x)) / 2.0
            };
            let linear = attr(n, "color-interpolation-filters").or_else(|| attr(filter, "color-interpolation-filters")) != Some("sRGB");
            let flood = || {
                let c = attr(n, "flood-color").and_then(parse_color).unwrap_or(Color::BLACK);
                let a = attr(n, "flood-opacity").and_then(|v| v.parse::<f32>().ok()).unwrap_or(1.0);
                Color { a: (c.a as f32 * a.clamp(0.0, 1.0) + 0.5) as u8, ..c }
            };
            let op = match n.tag.as_str() {
                "feFlood" => Op::Flood(flood().premul()),
                "feBlend" => Op::Blend(n.attr("mode").and_then(BlendMode::parse).unwrap_or_default()),
                "feComposite" => match n.attr("operator").unwrap_or("over") {
                    "arithmetic" => Op::Arithmetic(["k1", "k2", "k3", "k4"].map(|k| num(k, 0.0))),
                    "in" => Op::Blend(BlendMode::SourceIn),
                    "out" => Op::Blend(BlendMode::SourceOut),
                    "atop" => Op::Blend(BlendMode::SourceAtop),
                    "xor" => Op::Blend(BlendMode::Xor),
                    "lighter" => Op::Blend(BlendMode::PlusLighter),
                    _ => Op::Blend(BlendMode::Normal),
                },
                "feGaussianBlur" => Op::Blur(pair("stdDeviation", 0.0).max(0.0)),
                "feOffset" => Op::Offset(num("dx", 0.0), num("dy", 0.0)),
                "feDropShadow" => Op::Shadow(num("dx", 2.0), num("dy", 2.0), pair("stdDeviation", 2.0).max(0.0), flood()),
                "feMorphology" => Op::Morphology(pair("radius", 0.0).max(0.0), n.attr("operator") != Some("dilate")),
                "feColorMatrix" => matrix(n.attr("type").unwrap_or("matrix"), &numbers(n.attr("values").unwrap_or(""))).map_or(Op::Pass, |m| Op::Matrix(Box::new(m), linear)),
                "feComponentTransfer" => {
                    let one = |tag: &str| n.children.iter().rfind(|c| c.tag == tag).map_or_else(|| std::array::from_fn(|i| i as u8), |c| table(c, linear && tag != "feFuncA"));
                    Op::Table(Box::new(["feFuncR", "feFuncG", "feFuncB", "feFuncA"].map(one)))
                }
                "feMerge" => Op::Merge(n.children.iter().filter(|c| c.tag == "feMergeNode").map(|c| input(c.attr("in"))).collect()),
                _ => Op::Pass,
            };
            steps.push(Step { op, a: input(n.attr("in")), b: input(n.attr("in2")) });
            if let Some(name) = n.attr("result") {
                names.insert(name, steps.len() - 1);
            }
        }
        FilterGraph { steps }
    }

    /// Where a filter paints, in the coordinates of an element with this bounding box.
    pub fn region(filter: &SvgNode, target: Rect) -> Rect {
        let own = filter.attr("filterUnits") == Some("userSpaceOnUse");
        let get = |k: &str, or: f32, origin: f32, size: f32| match filter.attr(k).and_then(|v| length(v, 1.0, 16.0)) {
            Some(v) if own => v,
            Some(v) => origin + v * size,
            None => or,
        };
        let t = target;
        Rect { x: get("x", t.x - 0.1 * t.w, t.x, t.w), y: get("y", t.y - 0.1 * t.h, t.y, t.h), w: get("width", 1.2 * t.w, 0.0, t.w), h: get("height", 1.2 * t.h, 0.0, t.h) }
    }

    pub(crate) fn extent(&self, scale: f32) -> i32 {
        let far = |x: f32, y: f32| (x.abs().max(y.abs()) * scale).ceil() as i32;
        let of = |s: &Step| match s.op {
            Op::Blur(d) => blur::extent(d * scale),
            Op::Offset(x, y) => far(x, y),
            Op::Shadow(x, y, d, _) => blur::extent(d * scale) + far(x, y),
            Op::Morphology(r, false) => far(r, r),
            _ => 0,
        };
        self.steps.iter().map(of).sum::<i32>().min(2000)
    }

    pub(crate) fn apply(&self, buf: &mut Vec<u32>, w: usize, scale: f32) {
        if w == 0 {
            return;
        }
        let mut done: Vec<Vec<u32>> = Vec::with_capacity(self.steps.len());
        for s in &self.steps {
            let get = |i: Input| match i {
                Input::Source => buf.clone(),
                Input::Alpha => buf.iter().map(|p| p & 0xff00_0000).collect(),
                Input::Nothing => vec![0; buf.len()],
                Input::Step(i) => done[i].clone(),
            };
            let mut a = get(s.a);
            match &s.op {
                Op::Pass => {}
                Op::Flood(c) => a.fill(*c),
                Op::Blend(m) => a.iter_mut().zip(get(s.b)).for_each(|(a, b)| *a = pixel::blend(*m, b, *a)),
                Op::Arithmetic(k) => a.iter_mut().zip(get(s.b)).for_each(|(a, b)| {
                    let (x, y) = (a.to_le_bytes(), b.to_le_bytes());
                    let v: [f32; 4] = std::array::from_fn(|i| {
                        let (x, y) = (x[i] as f32 / 255.0, y[i] as f32 / 255.0);
                        (k[0] * x * y + k[1] * x + k[2] * y + k[3]).clamp(0.0, 1.0)
                    });
                    *a = u32::from_le_bytes(v.map(|c| (c.min(v[3]) * 255.0 + 0.5) as u8));
                }),
                Op::Blur(d) => blur::blur_rgba(&mut a, w, d * scale, false),
                Op::Offset(x, y) => a = moved(&a, w, x * scale, y * scale),
                Op::Shadow(x, y, d, color) => blur::Filter::DropShadow { dx: *x, dy: *y, sigma: *d, color: *color }.apply(&mut a, w, scale, false),
                Op::Matrix(m, linear) => {
                    let mut memo = (0, transform(0, m, *linear));
                    for p in &mut a {
                        if *p != memo.0 {
                            memo = (*p, transform(*p, m, *linear));
                        }
                        *p = memo.1;
                    }
                }
                Op::Table(t) => a.iter_mut().for_each(|p| {
                    let c = pixel::unpremul(*p);
                    let [r, g, b] = std::array::from_fn(|i| t[i][c[i] as usize]);
                    *p = Color::rgba(r, g, b, t[3][(*p >> 24) as usize]).premul();
                }),
                Op::Morphology(r, shrink) => {
                    let r = ((r * scale).round() as usize).min(64);
                    a = spread(&a, w, r, 1, *shrink);
                    a = spread(&a, w, r, w, *shrink);
                }
                Op::Merge(all) => {
                    a.fill(0);
                    for i in all {
                        a.iter_mut().zip(get(*i)).for_each(|(a, b)| *a = pixel::over(*a, b));
                    }
                }
            }
            done.push(a);
        }
        if let Some(last) = done.pop() {
            *buf = last;
        }
    }
}

fn matrix(kind: &str, v: &[f32]) -> Option<[f32; 20]> {
    let own = |f: blur::Filter| {
        let m = f.matrix()?;
        let mut out = [0.0; 20];
        for y in 0..3 {
            out[y * 5..y * 5 + 3].copy_from_slice(&m[y * 4..y * 4 + 3]);
        }
        out[18] = 1.0;
        Some(out)
    };
    match kind {
        "matrix" => v.try_into().ok(),
        "saturate" => own(blur::Filter::Saturate(v.first().copied().unwrap_or(1.0))),
        "hueRotate" => own(blur::Filter::HueRotate(v.first().copied().unwrap_or(0.0).to_radians())),
        "luminanceToAlpha" => {
            let mut m = [0.0; 20];
            m[15..18].copy_from_slice(&[0.2125, 0.7154, 0.0721]);
            Some(m)
        }
        _ => None,
    }
}

fn transform(p: u32, m: &[f32; 20], linear: bool) -> u32 {
    let c = pixel::unpremul(p).map(|v| v as f32 / 255.0);
    let a = (p >> 24) as f32 / 255.0;
    let [r, g, b] = [c[0], c[1], c[2]].map(|c| if linear { decode(c) } else { c });
    let v = |i: usize| (m[i] * r + m[i + 1] * g + m[i + 2] * b + m[i + 3] * a + m[i + 4]).clamp(0.0, 1.0);
    let byte = |c: f32| (c * 255.0 + 0.5) as u8;
    let [r, g, b] = [v(0), v(5), v(10)].map(|c| byte(if linear { encode(c) } else { c }));
    Color::rgba(r, g, b, byte(v(15))).premul()
}

fn moved(a: &[u32], w: usize, dx: f32, dy: f32) -> Vec<u32> {
    let (dx, dy) = (dx.round() as isize, dy.round() as isize);
    let (w, h) = (w as isize, (a.len() / w) as isize);
    let at = |x: isize, y: isize| if (0..w).contains(&x) && (0..h).contains(&y) { a[(y * w + x) as usize] } else { 0 };
    (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| at(x - dx, y - dy)).collect()
}

/// The least or greatest channels among the neighbors along one axis, `step` pixels apart.
fn spread(a: &[u32], w: usize, r: usize, step: usize, least: bool) -> Vec<u32> {
    let len = if step == 1 { w } else { a.len() / w };
    (0..a.len())
        .map(|i| {
            let at = if step == 1 { i % w } else { i / w };
            let start = i - at * step;
            let (from, to) = (at.saturating_sub(r), (at + r).min(len - 1));
            // Outside is transparent.
            let mut v = if least && (at < r || at + r >= len) { [0; 4] } else { a[i].to_le_bytes() };
            for k in from..=to {
                let p = a[start + k * step].to_le_bytes();
                v = std::array::from_fn(|c| if least { v[c].min(p[c]) } else { v[c].max(p[c]) });
            }
            u32::from_le_bytes(v)
        })
        .collect()
}
