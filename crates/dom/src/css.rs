//! Value parsing core: the resolution context, math functions, and the `Css` trait.
//!
//! There is one parser per type and it yields *computed* values: relative units are resolved
//! while parsing, against an [`Env`]. Each use of the environment is recorded as a [`Deps`]
//! flag, so values without dependencies are parsed once when the stylesheet loads and values
//! with dependencies are cached per environment.

use crate::color::{AbsoluteColor, Color};
use crate::values::*;
use bitflags::bitflags;
use cssparser::{ParseError, Parser, Token};
use std::cell::Cell;
use std::fmt::Write;
use std::rc::Rc;

pub type Res<T> = Result<T, ParseError<()>>;

pub(crate) fn bad<T>() -> Res<T> {
    Err(ParseError::unexpected_token())
}

/// Implemented by the `keywords!` macro; gives those enums a blanket `Css` impl.
pub trait KeywordEnum: Copy + PartialEq + 'static {
    fn name(self) -> &'static str;
    fn from_name(s: &str) -> Option<Self>;
}

bitflags! {
    /// Parts of the environment a value was resolved against.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Deps: u16 {
        /// `em`, and percentages or keywords relative to the parent font.
        const FONT = 1;
        const ROOT_FONT = 2;
        const VIEWPORT = 4;
        const CONTAINER = 8;
        /// `light-dark()` and system colors.
        const SCHEME = 16;
        /// `currentcolor` inside a color function.
        const COLOR = 32;
        /// `ex`, `ch`, `cap`, `ic`: never cached.
        const METRICS = 64;
    }
}

/// Advances used for `ex`, `ch`, `cap` and `ic`, in px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontMetrics {
    pub ex: f32,
    pub ch: f32,
    pub cap: f32,
    pub ic: f32,
}

/// What relative values resolve against.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Env {
    pub em: f32,
    /// Used `line-height` in px.
    pub lh: f32,
    /// Parent font weight.
    pub weight: f32,
    pub rem: f32,
    pub rlh: f32,
    pub vw: f32,
    pub vh: f32,
    /// Query container size; the viewport when there is none.
    pub cqw: f32,
    pub cqh: f32,
    pub dark: bool,
    pub color: AbsoluteColor,
}

impl Default for Env {
    fn default() -> Self {
        Self {
            em: 16.0,
            lh: 19.2,
            weight: 400.0,
            rem: 16.0,
            rlh: 19.2,
            vw: 1280.0,
            vh: 720.0,
            cqw: 1280.0,
            cqh: 720.0,
            dark: false,
            color: AbsoluteColor::BLACK,
        }
    }
}

impl Env {
    /// Whether a value with these dependencies resolves the same in both environments.
    pub fn agrees(&self, o: &Env, deps: Deps) -> bool {
        !deps.contains(Deps::METRICS)
            && (!deps.contains(Deps::FONT) || self.em == o.em && self.lh == o.lh && self.weight == o.weight)
            && (!deps.contains(Deps::ROOT_FONT) || self.rem == o.rem && self.rlh == o.rlh)
            && (!deps.contains(Deps::VIEWPORT) || self.vw == o.vw && self.vh == o.vh)
            && (!deps.contains(Deps::CONTAINER) || self.cqw == o.cqw && self.cqh == o.cqh)
            && (!deps.contains(Deps::SCHEME) || self.dark == o.dark)
            && (!deps.contains(Deps::COLOR) || self.color == o.color)
    }
}

/// Channel names of a relative color and their values.
#[derive(Clone, Copy)]
pub(crate) struct Channels {
    pub names: [&'static str; 3],
    pub values: [f32; 4],
    /// Bits of the components that are `none`; bit 3 is alpha.
    pub missing: u8,
}

/// Parsing context.
pub struct Cx<'a> {
    pub env: Env,
    deps: Cell<Deps>,
    /// Physical lengths compute to px but keep their unit in specified values.
    pub(crate) physical_units: Cell<bool>,
    metrics: Option<&'a dyn Fn() -> FontMetrics>,
    pub(crate) channels: Cell<Option<Channels>>,
}

impl<'a> Cx<'a> {
    pub fn new(env: Env) -> Self {
        Self { env, deps: Cell::default(), physical_units: Cell::new(false), metrics: None, channels: Cell::new(None) }
    }
    pub fn with_metrics(env: Env, metrics: &'a dyn Fn() -> FontMetrics) -> Self {
        Self { metrics: Some(metrics), ..Self::new(env) }
    }
    pub fn deps(&self) -> Deps {
        self.deps.get()
    }
    pub(crate) fn uses(&self, d: Deps) -> &Env {
        self.deps.set(self.deps.get() | d);
        &self.env
    }
    fn font_metrics(&self) -> FontMetrics {
        self.uses(Deps::METRICS);
        let em = self.env.em;
        self.metrics.map_or(FontMetrics { ex: em * 0.5, ch: em * 0.5, cap: em * 0.7, ic: em }, |f| f())
    }
}

// ---------------------------------------------------------------------------------------------
// The trait

/// A value type with one natural CSS syntax.
pub trait Css: Sized + Clone + PartialEq {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self>;
    /// Append the computed-value serialization.
    fn write(&self, out: &mut String);
    /// Interpolate; `None` means the value only animates discretely.
    fn combine(_a: &Self, _b: &Self, _t: Mix) -> Option<Self> {
        None
    }
}

pub fn to_css<T: Css>(v: &T) -> String {
    let mut s = String::new();
    v.write(&mut s);
    s
}

impl<T: KeywordEnum> Css for T {
    fn parse(p: &mut Parser, _: &Cx) -> Res<Self> {
        let first = p.expect_ident_cloned()?;
        // A few keywords have two words ("row dense", "first baseline").
        let two = p.try_parse(|p| -> Res<Self> {
            let second = p.expect_ident()?;
            T::from_name(&format!("{first} {second}")).ok_or_else(ParseError::unexpected_token)
        });
        two.ok().or_else(|| T::from_name(&first)).ok_or_else(ParseError::unexpected_token)
    }
    fn write(&self, out: &mut String) {
        out.push_str(self.name());
    }
}

/// How two values of a property become one.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mix {
    /// On the way from the first (0) to the second (1), or beyond.
    At(f32),
    /// `animation-composition`: the second in addition to the first.
    Add,
    /// The same, but lists are added item by item instead of one after the other.
    Accumulate,
}

pub(crate) fn combine(a: f32, b: f32, how: Mix) -> f32 {
    match how {
        Mix::At(t) => a + (b - a) * t,
        Mix::Add | Mix::Accumulate => a + b,
    }
}
/// For factors, which change nothing when they are 1.
pub(crate) fn combine_factors(a: f32, b: f32, how: Mix) -> f32 {
    combine(a, b, how) - if matches!(how, Mix::At(_)) { 0.0 } else { 1.0 }
}

/// Consume the identifier `s` if it is next.
pub(crate) fn ident(p: &mut Parser, s: &str) -> bool {
    p.try_parse(|p| p.expect_ident_matching(s)).is_ok()
}

pub(crate) fn comma(p: &mut Parser) -> bool {
    p.try_parse(|p| p.expect_comma()).is_ok()
}

pub(crate) fn slash(p: &mut Parser) -> bool {
    p.try_parse(|p| p.expect_delim('/')).is_ok()
}

/// Parse optionally: resets the input on failure.
pub(crate) fn opt<T: Css>(p: &mut Parser, cx: &Cx) -> Option<T> {
    p.try_parse(|p| T::parse(p, cx)).ok()
}

/// Parse a whole string as one value.
pub(crate) fn parse_all<'i, T>(css: &'i str, f: impl FnOnce(&mut Parser<'i>) -> Res<T>) -> Res<T> {
    Parser::new(css).parse_entirely(f)
}

// ---------------------------------------------------------------------------------------------
// Numbers and math

/// CSS number serialization: at most 6 significant digits, no trailing zeros.
pub(crate) fn write_num(out: &mut String, v: f32) {
    if v.is_infinite() || v.is_nan() {
        out.push_str(if v.is_nan() {
            "NaN"
        } else if v > 0.0 {
            "infinity"
        } else {
            "-infinity"
        });
    } else if v == v.trunc() && v.abs() < 1e7 {
        let _ = write!(out, "{}", v as i32);
    } else {
        let digits = (5 - v.abs().log10().floor() as i32).clamp(0, 6) as usize;
        let s = format!("{v:.digits$}");
        let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.') } else { &s };
        out.push_str(if s == "-0" { "0" } else { s });
    }
}

pub fn write_px(out: &mut String, v: f32) {
    write_num(out, v);
    out.push_str("px");
}

pub(crate) fn write_unit(out: &mut String, v: f32, unit: &str) {
    write_num(out, v);
    out.push_str(unit);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Number,
    /// px
    Length,
    /// Fraction; combines with lengths and angles.
    Percent,
    /// Degrees.
    Angle,
    /// Seconds.
    Time,
    /// dppx.
    Resolution,
}

/// A parsed numeric value of some type.
#[derive(Clone, Debug)]
pub(crate) struct Num {
    pub kind: Kind,
    pub value: Calc,
}

fn flat(v: f32) -> Calc {
    Calc::Linear { px: v, percent: 0.0 }
}

impl Num {
    fn new(kind: Kind, v: f32) -> Self {
        let value = if kind == Kind::Percent { Calc::Linear { px: 0.0, percent: v } } else { flat(v) };
        Self { kind, value }
    }
    /// The plain value when no percentage basis is needed; a pure percentage as its fraction.
    pub fn scalar(&self) -> Option<f32> {
        match (&self.value, self.kind) {
            (Calc::Linear { px, percent }, Kind::Percent) if *px == 0.0 => Some(*percent),
            (Calc::Linear { px, percent }, _) if *percent == 0.0 => Some(*px),
            _ => None,
        }
    }
}

fn unify(a: Kind, b: Kind) -> Res<Kind> {
    match (a, b) {
        _ if a == b => Ok(a),
        (Kind::Percent, k @ (Kind::Length | Kind::Angle)) | (k @ (Kind::Length | Kind::Angle), Kind::Percent) => Ok(k),
        _ => bad(),
    }
}

fn dimension(v: f32, unit: &str, cx: &Cx) -> Option<Num> {
    use Kind::*;
    let len = |px: f32| Some(Num::new(Length, px));
    let physical = |px| {
        cx.physical_units.set(true);
        len(px)
    };
    let mut buf = [0u8; 8];
    let unit = {
        let b = buf.get_mut(..unit.len())?;
        b.copy_from_slice(unit.as_bytes());
        b.make_ascii_lowercase();
        std::str::from_utf8(b).ok()?
    };
    // Small, large and dynamic viewports are all the window here.
    let viewport = |u: &str| {
        let u = u.strip_prefix(['s', 'l', 'd']).unwrap_or(u);
        let e = || cx.uses(Deps::VIEWPORT);
        Some(match u {
            "vw" | "vi" => e().vw,
            "vh" | "vb" => e().vh,
            "vmin" => e().vw.min(e().vh),
            "vmax" => e().vw.max(e().vh),
            _ => return None,
        })
    };
    match unit {
        "px" => len(v),
        "em" => len(v * cx.uses(Deps::FONT).em),
        "rem" => len(v * cx.uses(Deps::ROOT_FONT).rem),
        "lh" => len(v * cx.uses(Deps::FONT).lh),
        "rlh" => len(v * cx.uses(Deps::ROOT_FONT).rlh),
        "ex" => len(v * cx.font_metrics().ex),
        "ch" => len(v * cx.font_metrics().ch),
        "cap" => len(v * cx.font_metrics().cap),
        "ic" => len(v * cx.font_metrics().ic),
        "rex" | "rch" => len(v * cx.uses(Deps::ROOT_FONT).rem * 0.5),
        "ric" => len(v * cx.uses(Deps::ROOT_FONT).rem),
        "rcap" => len(v * cx.uses(Deps::ROOT_FONT).rem * 0.7),
        "in" => physical(v * 96.0),
        "cm" => physical(v * 96.0 / 2.54),
        "mm" => physical(v * 96.0 / 25.4),
        "q" => physical(v * 96.0 / 101.6),
        "pt" => physical(v * 96.0 / 72.0),
        "pc" => physical(v * 16.0),
        "cqw" | "cqi" => len(v / 100.0 * cx.uses(Deps::CONTAINER).cqw),
        "cqh" | "cqb" => len(v / 100.0 * cx.uses(Deps::CONTAINER).cqh),
        "cqmin" => len(v / 100.0 * cx.uses(Deps::CONTAINER).cqw.min(cx.env.cqh)),
        "cqmax" => len(v / 100.0 * cx.uses(Deps::CONTAINER).cqw.max(cx.env.cqh)),
        "deg" => Some(Num::new(Angle, v)),
        "grad" => Some(Num::new(Angle, v * 0.9)),
        "rad" => Some(Num::new(Angle, v.to_degrees())),
        "turn" => Some(Num::new(Angle, v * 360.0)),
        "s" => Some(Num::new(Time, v)),
        "ms" => Some(Num::new(Time, v / 1000.0)),
        "dppx" | "x" => Some(Num::new(Resolution, v)),
        "dpi" => Some(Num::new(Resolution, v / 96.0)),
        "dpcm" => Some(Num::new(Resolution, v * 2.54 / 96.0)),
        _ => viewport(unit).and_then(|k| len(v / 100.0 * k)),
    }
}

/// Any numeric token or math function.
pub(crate) fn num(p: &mut Parser, cx: &Cx) -> Res<Num> {
    match p.next()?.clone() {
        Token::Number { value, .. } => Ok(Num::new(Kind::Number, value)),
        Token::Percentage { unit_value, .. } => Ok(Num::new(Kind::Percent, unit_value)),
        Token::Dimension { value, unit, .. } => dimension(value, &unit, cx).ok_or_else(ParseError::unexpected_token),
        Token::Function(name) => {
            let n = p.parse_nested_block(|p| math_function(&name, p, cx))?;
            Ok(n)
        }
        // `l`, `alpha` and friends in relative colors.
        Token::Ident(name) => channel(&name, cx).map(|v| Num::new(Kind::Number, v)).ok_or_else(ParseError::unexpected_token),
        _ => bad(),
    }
}

fn channel(name: &str, cx: &Cx) -> Option<f32> {
    let c = cx.channels.get()?;
    if name.eq_ignore_ascii_case("alpha") {
        return Some(c.values[3]);
    }
    c.names.iter().position(|n| name.eq_ignore_ascii_case(n)).map(|i| c.values[i])
}

fn sum(p: &mut Parser, cx: &Cx) -> Res<Num> {
    let mut acc = product(p, cx)?;
    loop {
        // `+` and `-` need whitespace around them, which the tokenizer guarantees for the
        // left side (`1px -2px` is two values and fails later).
        let sign = p.try_parse(|p| match p.next()? {
            Token::Delim('+') => Ok(1.0),
            Token::Delim('-') => Ok(-1.0),
            _ => bad(),
        });
        let Ok(sign) = sign else { return Ok(acc) };
        let rhs = product(p, cx)?;
        acc = Num { kind: unify(acc.kind, rhs.kind)?, value: add(acc.value, scale(rhs.value, sign)) };
    }
}

fn add(a: Calc, b: Calc) -> Calc {
    match (a, b) {
        (Calc::Linear { px: a, percent: p }, Calc::Linear { px: b, percent: q }) => Calc::Linear { px: a + b, percent: p + q },
        (Calc::Sum(mut v), b) => {
            v.push(b);
            Calc::Sum(v)
        }
        (a, b) => Calc::Sum(vec![a, b]),
    }
}

fn scale(a: Calc, k: f32) -> Calc {
    match a {
        a if k == 1.0 => a,
        Calc::Linear { px, percent } => Calc::Linear { px: px * k, percent: percent * k },
        Calc::Scale(a, j) => Calc::Scale(a, j * k),
        Calc::Sum(v) => Calc::Sum(v.into_iter().map(|c| scale(c, k)).collect()),
        a => Calc::Scale(Box::new(a), k),
    }
}

fn product(p: &mut Parser, cx: &Cx) -> Res<Num> {
    let mut acc = math_atom(p, cx)?;
    loop {
        let op = p.try_parse(|p| match p.next()? {
            Token::Delim(c @ ('*' | '/')) => Ok(*c),
            _ => bad(),
        });
        let Ok(op) = op else { return Ok(acc) };
        let rhs = math_atom(p, cx)?;
        acc = match (op, acc.kind, rhs.kind) {
            ('*', _, Kind::Number) => Num { kind: acc.kind, value: scale(acc.value, rhs.scalar().unwrap_or(0.0)) },
            ('*', Kind::Number, _) => Num { kind: rhs.kind, value: scale(rhs.value, acc.scalar().unwrap_or(0.0)) },
            ('/', _, Kind::Number) => Num { kind: acc.kind, value: scale(acc.value, 1.0 / rhs.scalar().unwrap_or(0.0)) },
            // Typed division: `100vw / 1px` is a number.
            ('/', a, b) if a == b => match (acc.scalar(), rhs.scalar()) {
                (Some(a), Some(b)) => Num::new(Kind::Number, a / b),
                _ => return bad(),
            },
            _ => return bad(),
        };
    }
}

fn math_atom(p: &mut Parser, cx: &Cx) -> Res<Num> {
    let paren = p.try_parse(|p| p.expect_parenthesis_block());
    if paren.is_ok() {
        return p.parse_nested_block(|p| sum(p, cx));
    }
    let constant = p.try_parse(|p| {
        let name = p.expect_ident()?;
        let v = match () {
            _ if name.eq_ignore_ascii_case("pi") => std::f32::consts::PI,
            _ if name.eq_ignore_ascii_case("e") => std::f32::consts::E,
            _ if name.eq_ignore_ascii_case("infinity") => f32::INFINITY,
            _ if name.eq_ignore_ascii_case("-infinity") => f32::NEG_INFINITY,
            _ if name.eq_ignore_ascii_case("nan") => f32::NAN,
            _ => return bad(),
        };
        Ok(Num::new(Kind::Number, v))
    });
    constant.or_else(|_| num(p, cx))
}

fn math_function(name: &str, p: &mut Parser, cx: &Cx) -> Res<Num> {
    let name = name.to_ascii_lowercase();
    let list = |p: &mut Parser| p.parse_comma_separated(|p| sum(p, cx));
    let kind_of = |v: &[Num]| v.iter().skip(1).try_fold(v[0].kind, |k, n| unify(k, n.kind));
    let plain = |v: &[Num]| v.iter().map(Num::scalar).collect::<Option<Vec<f32>>>();
    // Percentages mixed into a length cannot be folded yet, nor can anything non-linear.
    let foldable = |v: &[Num], kind: Kind| kind == Kind::Percent || v.iter().all(|n| n.kind != Kind::Percent);
    match name.as_str() {
        "calc" | "-webkit-calc" | "-moz-calc" => sum(p, cx),
        "min" | "max" | "hypot" => {
            let v = list(p)?;
            let kind = kind_of(&v)?;
            if let (Some(s), true) = (plain(&v), foldable(&v, kind)) {
                let r = match name.as_str() {
                    "min" => s.into_iter().fold(f32::INFINITY, f32::min),
                    "max" => s.into_iter().fold(f32::NEG_INFINITY, f32::max),
                    _ => s.iter().map(|x| x * x).sum::<f32>().sqrt(),
                };
                return Ok(Num::new(kind, r));
            }
            let v = v.into_iter().map(|n| n.value).collect();
            let value = match name.as_str() {
                "min" => Calc::Min(v),
                "max" => Calc::Max(v),
                _ => Calc::Hypot(v),
            };
            Ok(Num { kind, value })
        }
        "clamp" => {
            let bound = |p: &mut Parser, none: f32| -> Res<Option<Num>> {
                if ident(p, "none") {
                    let _ = none;
                    return Ok(None);
                }
                sum(p, cx).map(Some)
            };
            let lo = bound(p, f32::NEG_INFINITY)?;
            p.expect_comma()?;
            let v = sum(p, cx)?;
            p.expect_comma()?;
            let hi = bound(p, f32::INFINITY)?;
            let mut kind = v.kind;
            for b in [&lo, &hi].into_iter().flatten() {
                kind = unify(kind, b.kind)?;
            }
            let all: Vec<Num> = [Some(v.clone()), lo.clone(), hi.clone()].into_iter().flatten().collect();
            if plain(&all).is_some() && foldable(&all, kind) {
                let s = |n: Option<Num>, d: f32| n.map_or(d, |n| n.scalar().unwrap());
                let r = v.scalar().unwrap().min(s(hi, f32::INFINITY)).max(s(lo, f32::NEG_INFINITY));
                return Ok(Num::new(kind, r));
            }
            let mut value = v.value;
            if let Some(hi) = hi {
                value = Calc::Min(vec![value, hi.value]);
            }
            if let Some(lo) = lo {
                value = Calc::Max(vec![lo.value, value]);
            }
            Ok(Num { kind, value })
        }
        "round" => {
            let strategy = p.try_parse(|p| {
                let s = RoundStrategy::parse(p, cx)?;
                p.expect_comma()?;
                Res::Ok(s)
            });
            let strategy = strategy.unwrap_or_default();
            let a = sum(p, cx)?;
            let b = if comma(p) { sum(p, cx)? } else { Num::new(Kind::Number, 1.0) };
            binary(a, b, |a, b| strategy.apply(a, b), |a, b| Calc::Round(strategy, a, b))
        }
        "mod" | "rem" => {
            let a = sum(p, cx)?;
            p.expect_comma()?;
            let b = sum(p, cx)?;
            if name == "mod" { binary(a, b, |a, b| a - b * (a / b).floor(), Calc::Mod) } else { binary(a, b, |a, b| a % b, Calc::Rem) }
        }
        "abs" => {
            let a = sum(p, cx)?;
            Ok(match a.scalar() {
                Some(v) => Num::new(a.kind, v.abs()),
                None => Num { kind: a.kind, value: Calc::Abs(Box::new(a.value)) },
            })
        }
        "sign" => {
            let v = sum(p, cx)?.scalar().ok_or_else(ParseError::unexpected_token)?;
            Ok(Num::new(Kind::Number, if v == 0.0 { 0.0 } else { v.signum() }))
        }
        "sin" | "cos" | "tan" => {
            let a = sum(p, cx)?;
            let v = a.scalar().ok_or_else(ParseError::unexpected_token)?;
            let r = match a.kind {
                Kind::Angle => v.to_radians(),
                Kind::Number => v,
                _ => return bad(),
            };
            Ok(Num::new(
                Kind::Number,
                if name == "sin" {
                    r.sin()
                } else if name == "cos" {
                    r.cos()
                } else {
                    r.tan()
                },
            ))
        }
        "asin" | "acos" | "atan" | "sqrt" | "exp" => {
            let a = sum(p, cx)?;
            let (Kind::Number, Some(v)) = (a.kind, a.scalar()) else { return bad() };
            Ok(match name.as_str() {
                "asin" => Num::new(Kind::Angle, v.asin().to_degrees()),
                "acos" => Num::new(Kind::Angle, v.acos().to_degrees()),
                "atan" => Num::new(Kind::Angle, v.atan().to_degrees()),
                "sqrt" => Num::new(Kind::Number, v.sqrt()),
                _ => Num::new(Kind::Number, v.exp()),
            })
        }
        "atan2" | "pow" | "log" => {
            let v = list(p)?;
            let kind = kind_of(&v)?;
            let s = plain(&v).ok_or_else(ParseError::unexpected_token)?;
            match (name.as_str(), &s[..]) {
                ("atan2", [a, b]) => Ok(Num::new(Kind::Angle, a.atan2(*b).to_degrees())),
                ("pow", [a, b]) if kind == Kind::Number => Ok(Num::new(Kind::Number, a.powf(*b))),
                ("log", [a]) if kind == Kind::Number => Ok(Num::new(Kind::Number, a.ln())),
                ("log", [a, b]) if kind == Kind::Number => Ok(Num::new(Kind::Number, a.log(*b))),
                _ => bad(),
            }
        }
        _ => bad(),
    }
}

fn binary(a: Num, b: Num, f: impl Fn(f32, f32) -> f32, node: impl Fn(Box<Calc>, Box<Calc>) -> Calc) -> Res<Num> {
    let kind = unify(a.kind, b.kind)?;
    match (a.scalar(), b.scalar()) {
        (Some(x), Some(y)) if a.kind == b.kind => Ok(Num::new(kind, f(x, y))),
        _ => Ok(Num { kind, value: node(Box::new(a.value), Box::new(b.value)) }),
    }
}

// ---------------------------------------------------------------------------------------------
// Primitive readers used by the property grammars

fn finite(v: f32) -> f32 {
    if v.is_nan() { 0.0 } else { v.clamp(-3.4e7, 3.4e7) }
}

pub(crate) fn number(p: &mut Parser, cx: &Cx) -> Res<f32> {
    let n = num(p, cx)?;
    if n.kind == Kind::Number { n.scalar().map(finite).ok_or_else(ParseError::unexpected_token) } else { bad() }
}

/// Read a value that must not be negative: a plain one is invalid, the result of a math
/// function becomes zero.
pub(crate) fn non_negative<T: Default>(p: &mut Parser, read: impl FnOnce(&mut Parser) -> Res<T>, negative: impl FnOnce(&T) -> bool) -> Res<T> {
    let start = p.state();
    let math = matches!(p.next(), Ok(Token::Function(_)));
    p.reset(&start);
    match read(p)? {
        v if !negative(&v) => Ok(v),
        _ if math => Ok(T::default()),
        _ => bad(),
    }
}

/// A number or a percentage as a fraction.
pub(crate) fn number_or_percent(p: &mut Parser, cx: &Cx) -> Res<f32> {
    let n = num(p, cx)?;
    if matches!(n.kind, Kind::Number | Kind::Percent) { n.scalar().map(finite).ok_or_else(ParseError::unexpected_token) } else { bad() }
}

pub(crate) fn percent(p: &mut Parser, cx: &Cx) -> Res<f32> {
    let n = num(p, cx)?;
    if n.kind == Kind::Percent { n.scalar().map(finite).ok_or_else(ParseError::unexpected_token) } else { bad() }
}

pub(crate) fn integer(p: &mut Parser, cx: &Cx) -> Res<i32> {
    if let Token::Number { int_value, .. } = p
        .try_parse(|p| p.next().cloned().map_err(|_| ()).and_then(|t| if matches!(t, Token::Number { .. }) { Ok(t) } else { Err(()) }))
        .unwrap_or(Token::Comma)
    {
        return int_value.ok_or_else(ParseError::unexpected_token);
    }
    // calc() rounds to the nearest integer.
    number(p, cx).map(|v| (v + 0.5).floor() as i32)
}

/// A length without percentages, in px.
pub(crate) fn length(p: &mut Parser, cx: &Cx) -> Res<f32> {
    match LengthPercentage::parse(p, cx)? {
        LengthPercentage::Px(v) => Ok(v),
        _ => bad(),
    }
}

pub(crate) fn angle(p: &mut Parser, cx: &Cx) -> Res<f32> {
    let n = num(p, cx)?;
    match (n.kind, n.scalar()) {
        (Kind::Angle, Some(v)) => Ok(v),
        (Kind::Number, Some(0.0)) => Ok(0.0),
        _ => bad(),
    }
}

pub(crate) fn time(p: &mut Parser, cx: &Cx) -> Res<f32> {
    let n = num(p, cx)?;
    if n.kind == Kind::Time { n.scalar().ok_or_else(ParseError::unexpected_token) } else { bad() }
}

/// An identifier that is not a CSS-wide keyword or `default`.
pub(crate) fn custom_ident(p: &mut Parser) -> Res<Str> {
    let s = p.expect_ident()?;
    if CssWide::from_name(s).is_some() || s.eq_ignore_ascii_case("default") { bad() } else { Ok((&**s).into()) }
}

keywords! {
    /// CSS-wide keywords, valid for every property.
    CssWide { Initial = "initial", Inherit = "inherit", Unset = "unset", Revert = "revert", RevertLayer = "revert-layer" }
}

pub(crate) fn write_ident(out: &mut String, s: &str) {
    let _ = cssparser::serialize_identifier(s, out);
}

pub(crate) fn write_string(out: &mut String, s: &str) {
    let _ = cssparser::serialize_string(s, out);
}

pub(crate) fn write_url(out: &mut String, s: &str) {
    out.push_str("url(");
    write_string(out, s);
    out.push(')');
}

pub(crate) fn join<T>(out: &mut String, items: &[T], sep: &str, mut f: impl FnMut(&T, &mut String)) {
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(sep);
        }
        f(item, out);
    }
}

// ---------------------------------------------------------------------------------------------
// Lengths

impl LengthPercentage {
    pub(crate) fn from_calc(c: Calc) -> Self {
        match c {
            Calc::Linear { px, percent: 0.0 } => Self::Px(finite(px)),
            Calc::Linear { px: 0.0, percent } => Self::Percent(finite(percent)),
            c => Self::Calc(Rc::new(c)),
        }
    }
    fn to_calc(&self) -> Calc {
        match self {
            Self::Px(v) => flat(*v),
            Self::Percent(p) => Calc::Linear { px: 0.0, percent: *p },
            Self::Calc(c) => (**c).clone(),
        }
    }
    /// `100% - self`, for positions from the far edge.
    pub(crate) fn measured_from_end(&self) -> Self {
        Self::from_calc(add(Calc::Linear { px: 0.0, percent: 1.0 }, scale(self.to_calc(), -1.0)))
    }
    /// Whether it is negative whatever the basis is. The consumer clamps other calculations.
    pub(crate) fn is_negative(&self) -> bool {
        matches!(self, Self::Px(v) | Self::Percent(v) if *v < 0.0)
    }
}

impl Css for LengthPercentage {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        let n = num(p, cx)?;
        match n.kind {
            // `0%` is not `0px` when the basis is indefinite.
            Kind::Percent if matches!(n.value, Calc::Linear { percent: 0.0, .. }) => Ok(Self::Percent(0.0)),
            Kind::Length | Kind::Percent => Ok(Self::from_calc(n.value)),
            Kind::Number if n.scalar() == Some(0.0) => Ok(Self::ZERO),
            _ => bad(),
        }
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::Px(v) => write_px(out, *v),
            Self::Percent(v) => write_unit(out, v * 100.0, "%"),
            Self::Calc(c) => match &**c {
                c @ (Calc::Linear { .. } | Calc::Sum(_) | Calc::Scale(..)) => {
                    out.push_str("calc(");
                    write_calc(c, out);
                    out.push(')');
                }
                c => write_calc(c, out),
            },
        }
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        Some(match (a, b) {
            (Self::Px(a), Self::Px(b)) => Self::Px(combine(*a, *b, t)),
            (Self::Percent(a), Self::Percent(b)) => Self::Percent(combine(*a, *b, t)),
            (a, b) => Self::from_calc(match t {
                Mix::At(t) => add(scale(a.to_calc(), 1.0 - t), scale(b.to_calc(), t)),
                _ => add(a.to_calc(), b.to_calc()),
            }),
        })
    }
}

fn write_calc(c: &Calc, out: &mut String) {
    let args = |out: &mut String, name: &str, v: &[&Calc]| {
        out.push_str(name);
        out.push('(');
        join(out, v, ", ", |c, out| write_calc(c, out));
        out.push(')');
    };
    match c {
        Calc::Linear { px, percent } if *percent == 0.0 => write_px(out, *px),
        Calc::Linear { px, percent } => {
            write_unit(out, percent * 100.0, "%");
            if *px != 0.0 {
                out.push_str(if *px < 0.0 { " - " } else { " + " });
                write_px(out, px.abs());
            }
        }
        Calc::Sum(v) => join(out, v, " + ", write_calc),
        Calc::Scale(c, k) => {
            write_num(out, *k);
            out.push_str(" * ");
            let wrap = matches!(**c, Calc::Linear { .. } | Calc::Sum(_));
            if wrap {
                out.push('(');
            }
            write_calc(c, out);
            if wrap {
                out.push(')');
            }
        }
        Calc::Min(v) => args(out, "min", &v.iter().collect::<Vec<_>>()),
        Calc::Max(v) => args(out, "max", &v.iter().collect::<Vec<_>>()),
        Calc::Hypot(v) => args(out, "hypot", &v.iter().collect::<Vec<_>>()),
        Calc::Round(s, a, b) => {
            let _ = write!(out, "round({}, ", s.name());
            write_calc(a, out);
            out.push_str(", ");
            write_calc(b, out);
            out.push(')');
        }
        Calc::Mod(a, b) => args(out, "mod", &[a, b]),
        Calc::Rem(a, b) => args(out, "rem", &[a, b]),
        Calc::Abs(a) => args(out, "abs", &[a]),
    }
}

// ---------------------------------------------------------------------------------------------
// Generic containers

impl Css for f32 {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        number(p, cx)
    }
    fn write(&self, out: &mut String) {
        write_num(out, *self);
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        Some(combine(*a, *b, t))
    }
}

impl Css for i32 {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        integer(p, cx)
    }
    fn write(&self, out: &mut String) {
        let _ = write!(out, "{self}");
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        Some(combine(*a as f32, *b as f32, t).round() as i32)
    }
}

impl Css for Color {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        crate::color_parse::parse(p, cx)
    }
    fn write(&self, out: &mut String) {
        crate::color_parse::write(self, out);
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        match (a, b) {
            (Color::Absolute(a), Color::Absolute(b)) => Some(Color::Absolute(match t {
                Mix::At(t) => AbsoluteColor::lerp(*a, *b, t),
                _ => AbsoluteColor::add(*a, *b),
            })),
            _ if a == b => Some(*a),
            _ => None,
        }
    }
}
