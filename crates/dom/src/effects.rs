//! Transforms, filters, shapes and easing: syntax, interpolation and evaluation.

use crate::color::Color;
use crate::css::*;
use crate::grammar::*;
use crate::values::*;
use cssparser::{ParseError, Parser};
use std::rc::Rc;

/// Column-major 4x4 matrix, as in `matrix3d()`.
pub type Matrix = [f32; 16];

pub const IDENTITY: Matrix = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];

/// `a * b`: applies `b` first.
pub fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|i| (0..4).map(|k| a[k * 4 + i % 4] * b[i / 4 * 4 + k]).sum())
}

fn affine(a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) -> Matrix {
    [a, b, 0., 0., c, d, 0., 0., 0., 0., 1., 0., e, f, 0., 1.]
}

fn translation(x: f32, y: f32, z: f32) -> Matrix {
    let mut m = IDENTITY;
    (m[12], m[13], m[14]) = (x, y, z);
    m
}

fn scaling(x: f32, y: f32, z: f32) -> Matrix {
    let mut m = IDENTITY;
    (m[0], m[5], m[10]) = (x, y, z);
    m
}

fn rotation(x: f32, y: f32, z: f32, degrees: f32) -> Matrix {
    let len = (x * x + y * y + z * z).sqrt();
    if len == 0.0 {
        return IDENTITY;
    }
    let (x, y, z) = (x / len, y / len, z / len);
    let (s, c) = degrees.to_radians().sin_cos();
    let t = 1.0 - c;
    [
        t * x * x + c,
        t * x * y + s * z,
        t * x * z - s * y,
        0.,
        t * x * y - s * z,
        t * y * y + c,
        t * y * z + s * x,
        0.,
        t * x * z + s * y,
        t * y * z - s * x,
        t * z * z + c,
        0.,
        0.,
        0.,
        0.,
        1.,
    ]
}

impl TransformOp {
    /// Matrix for a reference box of the given size.
    pub fn to_matrix(&self, width: f32, height: f32) -> Matrix {
        match self {
            Self::Matrix([a, b, c, d, e, f]) => affine(*a, *b, *c, *d, *e, *f),
            Self::Matrix3d(m) => **m,
            Self::Translate(x, y) => translation(x.resolve(width), y.resolve(height), 0.0),
            Self::Translate3d(x, y, z) => translation(x.resolve(width), y.resolve(height), *z),
            Self::Scale(x, y) => scaling(*x, *y, 1.0),
            Self::Scale3d(x, y, z) => scaling(*x, *y, *z),
            Self::Rotate(a) => rotation(0.0, 0.0, 1.0, *a),
            Self::Rotate3d(x, y, z, a) => rotation(*x, *y, *z, *a),
            Self::Skew(x, y) => affine(1.0, y.to_radians().tan(), x.to_radians().tan(), 1.0, 0.0, 0.0),
            Self::Perspective(d) => {
                let mut m = IDENTITY;
                if let Some(d) = d {
                    m[11] = -1.0 / d.max(1.0);
                }
                m
            }
        }
    }

    fn has_percent(&self) -> bool {
        matches!(self, Self::Translate(x, y) | Self::Translate3d(x, y, _) if x.has_percent() || y.has_percent())
    }

    /// The do-nothing version of this function, for padding.
    fn neutral(&self) -> Self {
        const Z: LengthPercentage = LengthPercentage::ZERO;
        match self {
            Self::Matrix(_) => Self::Matrix([1., 0., 0., 1., 0., 0.]),
            Self::Matrix3d(_) => Self::Matrix3d(Box::new(IDENTITY)),
            Self::Translate(..) => Self::Translate(Z, Z),
            Self::Translate3d(..) => Self::Translate3d(Z, Z, 0.0),
            Self::Scale(..) => Self::Scale(1.0, 1.0),
            Self::Scale3d(..) => Self::Scale3d(1.0, 1.0, 1.0),
            Self::Rotate(_) => Self::Rotate(0.0),
            Self::Rotate3d(x, y, z, _) => Self::Rotate3d(*x, *y, *z, 0.0),
            Self::Skew(..) => Self::Skew(0.0, 0.0),
            Self::Perspective(_) => Self::Perspective(None),
        }
    }
}

pub fn transform_list_matrix(ops: &[TransformOp], width: f32, height: f32) -> Matrix {
    ops.iter().fold(IDENTITY, |m, op| multiply(&m, &op.to_matrix(width, height)))
}

impl crate::style::EffectsStyle {
    /// `translate`, `rotate`, `scale` and `transform` combined around `transform-origin`, for a
    /// reference box of the given size with its top left corner at the origin.
    pub fn transform_matrix(&self, width: f32, height: f32) -> Matrix {
        let o = &self.transform_origin;
        let (ox, oy) = (o.x.resolve(width), o.y.resolve(height));
        let mut m = translation(ox, oy, o.z);
        if let Some(t) = &self.translate {
            m = multiply(&m, &translation(t.x.resolve(width), t.y.resolve(height), t.z));
        }
        if let Some(r) = &self.rotate {
            m = multiply(&m, &rotation(r.axis.0, r.axis.1, r.axis.2, r.angle));
        }
        if let Some((x, y, z)) = self.scale {
            m = multiply(&m, &scaling(x, y, z));
        }
        m = multiply(&m, &transform_list_matrix(&self.transform, width, height));
        multiply(&m, &translation(-ox, -oy, -o.z))
    }
}

/// `none` or a list of transform functions.
pub struct Transform;
impl Grammar for Transform {
    type T = Rc<[TransformOp]>;
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self::T> {
        if ident(p, "none") {
            return Ok(Rc::new([]));
        }
        let mut v = Vec::new();
        while !p.is_exhausted() {
            let name = p.expect_function()?.to_ascii_lowercase();
            v.push(p.parse_nested_block(|p| transform_function(&name, p, cx))?);
        }
        if v.is_empty() { bad() } else { Ok(v.into()) }
    }
    fn write(v: &Self::T, out: &mut String) {
        if v.is_empty() {
            return out.push_str("none");
        }
        join(out, v, " ", write_transform);
    }
    fn combine(a: &Self::T, b: &Self::T, t: Mix) -> Option<Self::T> {
        if t == Mix::Add {
            return Some(a.iter().chain(&**b).cloned().collect());
        }
        // Match functions pairwise as far as they agree, padding the shorter list.
        let n = a.len().max(b.len());
        let pairs: Option<Vec<_>> = (0..n)
            .map(|i| match (a.get(i), b.get(i)) {
                (Some(x), Some(y)) => combine_op(x, y, t),
                (Some(x), None) => combine_op(x, &x.neutral(), t),
                (None, Some(y)) => combine_op(&y.neutral(), y, t),
                (None, None) => None,
            })
            .collect();
        if let Some(v) = pairs {
            return Some(v.into());
        }
        if a.iter().chain(b.iter()).any(TransformOp::has_percent) {
            return None;
        }
        let m = combine_matrix(&transform_list_matrix(a, 0.0, 0.0), &transform_list_matrix(b, 0.0, 0.0), t)?;
        Some(Rc::new([TransformOp::Matrix3d(Box::new(m))]))
    }
}

fn combine_op(a: &TransformOp, b: &TransformOp, t: Mix) -> Option<TransformOp> {
    use TransformOp::*;
    let lp = LengthPercentage::combine;
    let three = |op: &TransformOp| match op {
        Translate(x, y) => Translate3d(x.clone(), y.clone(), 0.0),
        Scale(x, y) => Scale3d(*x, *y, 1.0),
        Rotate(a) => Rotate3d(0.0, 0.0, 1.0, *a),
        o => o.clone(),
    };
    Some(match (a, b) {
        (Translate(a, b), Translate(c, d)) => Translate(lp(a, c, t)?, lp(b, d, t)?),
        (Translate3d(a, b, z), Translate3d(c, d, w)) => Translate3d(lp(a, c, t)?, lp(b, d, t)?, combine(*z, *w, t)),
        (Scale(a, b), Scale(c, d)) => Scale(combine_factors(*a, *c, t), combine_factors(*b, *d, t)),
        (Scale3d(a, b, c), Scale3d(d, e, f)) => Scale3d(combine_factors(*a, *d, t), combine_factors(*b, *e, t), combine_factors(*c, *f, t)),
        (Rotate(a), Rotate(b)) => Rotate(combine(*a, *b, t)),
        (Rotate3d(x, y, z, a), Rotate3d(u, v, w, b)) => {
            let ((x, y, z), a) = combine_rotations(((*x, *y, *z), *a), ((*u, *v, *w), *b), t);
            Rotate3d(x, y, z, a)
        }
        (Skew(a, b), Skew(c, d)) => Skew(combine(*a, *c, t), combine(*b, *d, t)),
        (Perspective(a), Perspective(b)) => {
            let inv = |d: &Option<f32>| d.map_or(0.0, |d| 1.0 / d.max(1.0));
            let v = combine(inv(a), inv(b), t);
            Perspective((v > 0.0).then_some(1.0 / v))
        }
        (Matrix(_), Matrix(_)) => {
            let m = combine_matrix(&a.to_matrix(0.0, 0.0), &b.to_matrix(0.0, 0.0), t)?;
            Matrix([m[0], m[1], m[4], m[5], m[12], m[13]])
        }
        (Matrix3d(a), Matrix3d(b)) => Matrix3d(Box::new(combine_matrix(a, b, t)?)),
        (Translate(..), Translate3d(..))
        | (Translate3d(..), Translate(..))
        | (Scale(..), Scale3d(..))
        | (Scale3d(..), Scale(..))
        | (Rotate(_), Rotate3d(..))
        | (Rotate3d(..), Rotate(_)) => {
            return combine_op(&three(a), &three(b), t);
        }
        _ => return None,
    })
}

type Rotation = ((f32, f32, f32), f32);

/// Around the same axis only the angle changes. Otherwise the shortest way goes over quaternions.
fn combine_rotations(a: Rotation, b: Rotation, how: Mix) -> Rotation {
    let unit = |(x, y, z): (f32, f32, f32)| {
        let l = (x * x + y * y + z * z).sqrt();
        if l > 0.0 { (x / l, y / l, z / l) } else { (0.0, 0.0, 1.0) }
    };
    let (u, v) = (unit(a.0), unit(b.0));
    if u == v || b.1 == 0.0 {
        return (a.0, combine(a.1, b.1, how));
    } else if a.1 == 0.0 {
        return (b.0, combine(a.1, b.1, how));
    }
    let quaternion = |(x, y, z): (f32, f32, f32), angle: f32| {
        let (s, c) = (angle.to_radians() / 2.0).sin_cos();
        [x * s, y * s, z * s, c]
    };
    let (p, q) = (quaternion(u, a.1), quaternion(v, b.1));
    let r = match how {
        Mix::At(t) => {
            let dot = p.iter().zip(q).map(|(a, b)| a * b).sum::<f32>().clamp(-1.0, 1.0);
            let angle = dot.acos();
            if angle.sin().abs() < 1e-6 {
                p
            } else {
                let (k, l) = (((1.0 - t) * angle).sin() / angle.sin(), (t * angle).sin() / angle.sin());
                std::array::from_fn(|i| p[i] * k + q[i] * l)
            }
        }
        _ => {
            let ([a, b, c, d], [e, f, g, h]) = (p, q);
            [d * e + a * h + b * g - c * f, d * f - a * g + b * h + c * e, d * g + a * f - b * e + c * h, d * h - a * e - b * f - c * g]
        }
    };
    (unit((r[0], r[1], r[2])), 2.0 * r[3].clamp(-1.0, 1.0).acos().to_degrees())
}

fn is_2d(m: &Matrix) -> bool {
    [m[2], m[3], m[6], m[7], m[8], m[9], m[11], m[14]].iter().all(|v| *v == 0.0) && m[10] == 1.0 && m[15] == 1.0
}

/// 2D matrices are decomposed as CSS Transforms describes; 3D ones are mixed entry by entry.
fn combine_matrix(a: &Matrix, b: &Matrix, t: Mix) -> Option<Matrix> {
    if !is_2d(a) || !is_2d(b) {
        return matches!(t, Mix::At(_)).then(|| std::array::from_fn(|i| combine(a[i], b[i], t)));
    }
    struct Parts {
        translate: (f32, f32),
        scale: (f32, f32),
        angle: f32,
        shear: f32,
    }
    let split = |m: &Matrix| {
        let (a, b, c, d) = (m[0], m[1], m[4], m[5]);
        let sx = a.hypot(b);
        let (ux, uy) = if sx > 0.0 { (a / sx, b / sx) } else { (1.0, 0.0) };
        let shear = ux * c + uy * d;
        let sy = ux * d - uy * c;
        Parts { translate: (m[12], m[13]), scale: (sx, sy), angle: uy.atan2(ux).to_degrees(), shear }
    };
    let (p, q) = (split(a), split(b));
    let mut dq = q.angle - p.angle;
    if dq > 180.0 {
        dq -= 360.0;
    } else if dq < -180.0 {
        dq += 360.0;
    }
    let angle = if let Mix::At(_) = t { p.angle + dq } else { q.angle };
    let (s, c) = combine(p.angle, angle, t).to_radians().sin_cos();
    let (sx, sy, sh) = (combine_factors(p.scale.0, q.scale.0, t), combine_factors(p.scale.1, q.scale.1, t), combine(p.shear, q.shear, t));
    Some(affine(c * sx, s * sx, c * sh - s * sy, s * sh + c * sy, combine(p.translate.0, q.translate.0, t), combine(p.translate.1, q.translate.1, t)))
}

fn transform_function(name: &str, p: &mut Parser, cx: &Cx) -> Res<TransformOp> {
    use TransformOp::*;
    const Z: LengthPercentage = LengthPercentage::ZERO;
    let lp = |p: &mut Parser| LengthPercentage::parse(p, cx);
    // Scale factors may be percentages.
    let n = |p: &mut Parser| number_or_percent(p, cx);
    let a = |p: &mut Parser| angle(p, cx);
    let nums = |p: &mut Parser, count: usize| -> Res<Vec<f32>> {
        let v = p.parse_comma_separated(|p| number(p, cx))?;
        if v.len() == count { Ok(v) } else { bad() }
    };
    Ok(match name {
        "matrix" => Matrix(nums(p, 6)?.try_into().unwrap()),
        "matrix3d" => Matrix3d(Box::new(nums(p, 16)?.try_into().unwrap())),
        "translate" => {
            let x = lp(p)?;
            Translate(x, if comma(p) { lp(p)? } else { Z })
        }
        "translatex" => Translate(lp(p)?, Z),
        "translatey" => Translate(Z, lp(p)?),
        "translatez" => Translate3d(Z, Z, length(p, cx)?),
        "translate3d" => {
            let x = lp(p)?;
            p.expect_comma()?;
            let y = lp(p)?;
            p.expect_comma()?;
            Translate3d(x, y, length(p, cx)?)
        }
        "scale" => {
            let x = n(p)?;
            Scale(x, if comma(p) { n(p)? } else { x })
        }
        "scalex" => Scale(n(p)?, 1.0),
        "scaley" => Scale(1.0, n(p)?),
        "scalez" => Scale3d(1.0, 1.0, n(p)?),
        "scale3d" => {
            let v = p.parse_comma_separated(n)?;
            let [x, y, z] = v[..] else { return bad() };
            Scale3d(x, y, z)
        }
        "rotate" => Rotate(a(p)?),
        "rotatez" => Rotate3d(0.0, 0.0, 1.0, a(p)?),
        "rotatex" => Rotate3d(1.0, 0.0, 0.0, a(p)?),
        "rotatey" => Rotate3d(0.0, 1.0, 0.0, a(p)?),
        "rotate3d" => {
            let mut axis = [0.0; 3];
            for v in &mut axis {
                *v = number(p, cx)?;
                p.expect_comma()?;
            }
            Rotate3d(axis[0], axis[1], axis[2], a(p)?)
        }
        "skew" => {
            let x = a(p)?;
            Skew(x, if comma(p) { a(p)? } else { 0.0 })
        }
        "skewx" => Skew(a(p)?, 0.0),
        "skewy" => Skew(0.0, a(p)?),
        "perspective" => Perspective(NoneOr::<PosLen>::parse(p, cx)?),
        _ => return bad(),
    })
}

fn write_args(out: &mut String, name: &str, args: &[String]) {
    out.push_str(name);
    out.push('(');
    out.push_str(&args.join(", "));
    out.push(')');
}

fn deg(v: f32) -> String {
    let mut s = String::new();
    write_unit(&mut s, v, "deg");
    s
}

fn px(v: f32) -> String {
    let mut s = String::new();
    write_px(&mut s, v);
    s
}

fn write_transform(op: &TransformOp, out: &mut String) {
    use TransformOp::*;
    let (name, args) = match op {
        Matrix(m) => ("matrix", m.iter().map(to_css).collect()),
        Matrix3d(m) if is_2d(m) => ("matrix", [0, 1, 4, 5, 12, 13].iter().map(|i| to_css(&m[*i])).collect()),
        Matrix3d(m) => ("matrix3d", m.iter().map(to_css).collect()),
        Translate(x, y) if y.is_zero() => ("translateX", vec![to_css(x)]),
        Translate(x, y) if x.is_zero() => ("translateY", vec![to_css(y)]),
        Translate(x, y) => ("translate", vec![to_css(x), to_css(y)]),
        Translate3d(x, y, z) => ("translate3d", vec![to_css(x), to_css(y), px(*z)]),
        Scale(x, y) if x == y => ("scale", vec![to_css(x)]),
        Scale(x, y) => ("scale", vec![to_css(x), to_css(y)]),
        Scale3d(x, y, z) => ("scale3d", vec![to_css(x), to_css(y), to_css(z)]),
        Rotate(a) => ("rotate", vec![deg(*a)]),
        Rotate3d(x, y, z, a) => ("rotate3d", vec![to_css(x), to_css(y), to_css(z), deg(*a)]),
        Skew(x, y) => ("skew", if *y == 0.0 { vec![deg(*x)] } else { vec![deg(*x), deg(*y)] }),
        Perspective(d) => ("perspective", vec![d.map_or("none".into(), px)]),
    };
    write_args(out, name, &args);
}

/// `getComputedStyle().transform`: a single matrix for the given border box.
pub fn write_resolved_transform(ops: &[TransformOp], width: f32, height: f32, out: &mut String) {
    if ops.is_empty() {
        return out.push_str("none");
    }
    write_transform(&TransformOp::Matrix3d(Box::new(transform_list_matrix(ops, width, height))), out);
}

impl Css for Translate {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        let x = LengthPercentage::parse(p, cx)?;
        let y = opt(p, cx).unwrap_or_default();
        Ok(Self { x, y, z: p.try_parse(|p| length(p, cx)).unwrap_or(0.0) })
    }
    fn write(&self, out: &mut String) {
        self.x.write(out);
        if !self.y.is_zero() || self.z != 0.0 {
            out.push(' ');
            self.y.write(out);
        }
        if self.z != 0.0 {
            out.push(' ');
            write_px(out, self.z);
        }
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        Some(Self { x: LengthPercentage::combine(&a.x, &b.x, t)?, y: LengthPercentage::combine(&a.y, &b.y, t)?, z: combine(a.z, b.z, t) })
    }
}

impl Css for Rotate {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        let axis = |p: &mut Parser| -> Res<(f32, f32, f32)> {
            for (name, axis) in [("x", (1.0, 0.0, 0.0)), ("y", (0.0, 1.0, 0.0)), ("z", (0.0, 0.0, 1.0))] {
                if ident(p, name) {
                    return Ok(axis);
                }
            }
            Ok((number(p, cx)?, number(p, cx)?, number(p, cx)?))
        };
        let before = p.try_parse(axis).ok();
        let angle = angle(p, cx)?;
        let axis = before.or_else(|| p.try_parse(axis).ok()).unwrap_or((0.0, 0.0, 1.0));
        Ok(Self { axis, angle })
    }
    fn write(&self, out: &mut String) {
        let (x, y, z) = self.axis;
        match self.axis {
            (0.0, 0.0, 1.0) => {}
            (1.0, 0.0, 0.0) => out.push_str("x "),
            (0.0, 1.0, 0.0) => out.push_str("y "),
            _ => {
                for v in [x, y, z] {
                    write_num(out, v);
                    out.push(' ');
                }
            }
        }
        write_unit(out, self.angle, "deg");
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        let (axis, angle) = combine_rotations((a.axis, a.angle), (b.axis, b.angle), t);
        Some(Self { axis, angle })
    }
}

/// Individual transform properties interpolate against their neutral value when one side is `none`.
macro_rules! neutral_combine {
    ($name:ident, $inner:ty, $t:ty, $neutral:expr) => {
        pub struct $name;
        impl Grammar for $name {
            type T = Option<$t>;
            fn parse(p: &mut Parser, cx: &Cx) -> Res<Self::T> {
                NoneOr::<$inner>::parse(p, cx)
            }
            fn write(v: &Self::T, out: &mut String) {
                NoneOr::<$inner>::write(v, out);
            }
            fn combine(a: &Self::T, b: &Self::T, t: Mix) -> Option<Self::T> {
                let neutral: fn(&$t) -> $t = $neutral;
                let (a, b) = match (a, b) {
                    (Some(a), Some(b)) => (a.clone(), b.clone()),
                    (Some(a), None) => (a.clone(), neutral(a)),
                    (None, Some(b)) => (neutral(b), b.clone()),
                    (None, None) => return Some(None),
                };
                <$inner>::combine(&a, &b, t).map(Some)
            }
        }
    };
}

neutral_combine!(TranslateProp, K<Translate>, Translate, |_| Translate { x: LengthPercentage::ZERO, y: LengthPercentage::ZERO, z: 0.0 });
neutral_combine!(RotateProp, K<Rotate>, Rotate, |r| Rotate { angle: 0.0, ..*r });
neutral_combine!(ScaleProp, ScaleValue, (f32, f32, f32), |_| (1.0, 1.0, 1.0));

pub struct ScaleValue;
impl Grammar for ScaleValue {
    type T = (f32, f32, f32);
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self::T> {
        let n = |p: &mut Parser| number_or_percent(p, cx);
        let x = n(p)?;
        let y = p.try_parse(n).unwrap_or(x);
        Ok((x, y, p.try_parse(n).unwrap_or(1.0)))
    }
    fn write(&(x, y, z): &Self::T, out: &mut String) {
        write_num(out, x);
        if x != y || z != 1.0 {
            out.push(' ');
            write_num(out, y);
        }
        if z != 1.0 {
            out.push(' ');
            write_num(out, z);
        }
    }
    fn combine(a: &Self::T, b: &Self::T, t: Mix) -> Option<Self::T> {
        let f = |a: f32, b: f32| if t == Mix::Add { a * b } else { combine_factors(a, b, t) };
        Some((f(a.0, b.0), f(a.1, b.1), f(a.2, b.2)))
    }
}

// ---------------------------------------------------------------------------------------------
// Filters

/// `none` or a list of filter functions.
pub struct Filter;
impl Grammar for Filter {
    type T = Rc<[FilterOp]>;
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self::T> {
        if ident(p, "none") {
            return Ok(Rc::new([]));
        }
        let mut v = Vec::new();
        while !p.is_exhausted() {
            if let Ok(url) = p.try_parse(|p| p.expect_url()) {
                v.push(FilterOp::Url((&*url).into()));
                continue;
            }
            let name = p.expect_function()?.to_ascii_lowercase();
            v.push(p.parse_nested_block(|p| filter_function(&name, p, cx))?);
        }
        if v.is_empty() { bad() } else { Ok(v.into()) }
    }
    fn write(v: &Self::T, out: &mut String) {
        if v.is_empty() {
            return out.push_str("none");
        }
        join(out, v, " ", write_filter);
    }
    fn combine(a: &Self::T, b: &Self::T, t: Mix) -> Option<Self::T> {
        if t == Mix::Add {
            return Some(a.iter().chain(&**b).cloned().collect());
        }
        (0..a.len().max(b.len()))
            .map(|i| match (a.get(i), b.get(i)) {
                (Some(x), Some(y)) => combine_filter(x, y, t),
                (Some(x), None) => combine_filter(x, &neutral_filter(x)?, t),
                (None, Some(y)) => combine_filter(&neutral_filter(y)?, y, t),
                (None, None) => None,
            })
            .collect()
    }
}

/// A value for `filter` without an element, whose font has the size `em`.
pub fn parse_filter(css: &str, em: f32) -> Option<Rc<[FilterOp]>> {
    let cx = Cx::new(Env { em, ..Env::default() });
    parse_all(css, |p| Filter::parse(p, &cx)).ok()
}

fn filter_function(name: &str, p: &mut Parser, cx: &Cx) -> Res<FilterOp> {
    use FilterOp::*;
    let empty = p.is_exhausted();
    let amount = |p: &mut Parser| if empty { Ok(1.0) } else { non_negative(p, |p| number_or_percent(p, cx), |v| *v < 0.0) };
    let unit = |p: &mut Parser| amount(p).map(|v| v.min(1.0));
    Ok(match name {
        "blur" => Blur(if empty { 0.0 } else { PosLen::parse(p, cx)? }),
        "brightness" => Brightness(amount(p)?),
        "contrast" => Contrast(amount(p)?),
        "saturate" => Saturate(amount(p)?),
        "grayscale" => Grayscale(unit(p)?),
        "invert" => Invert(unit(p)?),
        "opacity" => Opacity(unit(p)?),
        "sepia" => Sepia(unit(p)?),
        "hue-rotate" => HueRotate(if empty { 0.0 } else { angle(p, cx)? }),
        "drop-shadow" => {
            let list = Shadows::<false>::parse(p, cx)?;
            if list.len() != 1 {
                return bad();
            }
            DropShadow(list[0])
        }
        _ => return bad(),
    })
}

fn write_filter(op: &FilterOp, out: &mut String) {
    use FilterOp::*;
    let (name, arg) = match op {
        Blur(v) => ("blur", px(*v)),
        Brightness(v) => ("brightness", to_css(v)),
        Contrast(v) => ("contrast", to_css(v)),
        Grayscale(v) => ("grayscale", to_css(v)),
        HueRotate(v) => ("hue-rotate", deg(*v)),
        Invert(v) => ("invert", to_css(v)),
        Opacity(v) => ("opacity", to_css(v)),
        Saturate(v) => ("saturate", to_css(v)),
        Sepia(v) => ("sepia", to_css(v)),
        DropShadow(s) => {
            let mut arg = String::new();
            write_shadow(s, &mut arg, false);
            ("drop-shadow", arg)
        }
        Url(u) => return write_url(out, u),
    };
    write_args(out, name, &[arg]);
}

fn neutral_filter(op: &FilterOp) -> Option<FilterOp> {
    use FilterOp::*;
    Some(match op {
        Blur(_) => Blur(0.0),
        Brightness(_) => Brightness(1.0),
        Contrast(_) => Contrast(1.0),
        Grayscale(_) => Grayscale(0.0),
        HueRotate(_) => HueRotate(0.0),
        Invert(_) => Invert(0.0),
        Opacity(_) => Opacity(1.0),
        Saturate(_) => Saturate(1.0),
        Sepia(_) => Sepia(0.0),
        DropShadow(_) => DropShadow(Shadow { color: Color::TRANSPARENT, x: 0.0, y: 0.0, blur: 0.0, spread: 0.0, inset: false }),
        Url(_) => return None,
    })
}

fn combine_filter(a: &FilterOp, b: &FilterOp, t: Mix) -> Option<FilterOp> {
    use FilterOp::*;
    let pos = |a: &f32, b: &f32| combine(*a, *b, t).max(0.0);
    let factor = |a: &f32, b: &f32| combine_factors(*a, *b, t).max(0.0);
    let unit = |a: &f32, b: &f32| combine(*a, *b, t).clamp(0.0, 1.0);
    Some(match (a, b) {
        (Blur(a), Blur(b)) => Blur(pos(a, b)),
        (Brightness(a), Brightness(b)) => Brightness(factor(a, b)),
        (Contrast(a), Contrast(b)) => Contrast(factor(a, b)),
        (Saturate(a), Saturate(b)) => Saturate(factor(a, b)),
        (Grayscale(a), Grayscale(b)) => Grayscale(unit(a, b)),
        (Invert(a), Invert(b)) => Invert(unit(a, b)),
        (Opacity(a), Opacity(b)) => Opacity(factor(a, b).min(1.0)),
        (Sepia(a), Sepia(b)) => Sepia(unit(a, b)),
        (HueRotate(a), HueRotate(b)) => HueRotate(combine(*a, *b, t)),
        (DropShadow(a), DropShadow(b)) => DropShadow(combine_shadow(a, b, t)?),
        _ => return None,
    })
}

// ---------------------------------------------------------------------------------------------
// Shapes

impl Css for ShapeRadius {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        if ident(p, "closest-side") {
            Ok(Self::ClosestSide)
        } else if ident(p, "farthest-side") {
            Ok(Self::FarthestSide)
        } else {
            PosLp::parse(p, cx).map(Self::Length)
        }
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::ClosestSide => out.push_str("closest-side"),
            Self::FarthestSide => out.push_str("farthest-side"),
            Self::Length(l) => l.write(out),
        }
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        match (a, b) {
            (Self::Length(a), Self::Length(b)) => LengthPercentage::combine(a, b, t).map(Self::Length),
            _ => (a == b).then(|| a.clone()),
        }
    }
}

/// The `border-radius` grammar: up to four horizontal and vertical radii.
pub(crate) fn corner_radii(p: &mut Parser, cx: &Cx) -> Res<Corners<Radius>> {
    let x = four(p, |p| PosLp::parse(p, cx))?;
    let y = if slash(p) { four(p, |p| PosLp::parse(p, cx))? } else { x.clone() };
    let [a, b, c, d] = std::array::from_fn(|i| Radius { x: x[i].clone(), y: y[i].clone() });
    Ok(Corners { top_left: a, top_right: b, bottom_right: c, bottom_left: d })
}

pub(crate) fn write_corner_radii(r: &Corners<Radius>, out: &mut String) {
    let all = [&r.top_left, &r.top_right, &r.bottom_right, &r.bottom_left];
    let mut y = String::new();
    write_four(all.map(|r| to_css(&r.y)), &mut y);
    let mut x = String::new();
    write_four(all.map(|r| to_css(&r.x)), &mut x);
    out.push_str(&x);
    if x != y {
        out.push_str(" / ");
        out.push_str(&y);
    }
}

fn basic_shape(name: &str, p: &mut Parser, cx: &Cx) -> Res<BasicShape> {
    let at = |p: &mut Parser| if ident(p, "at") { Position::parse(p, cx) } else { Ok(Position::CENTER) };
    let fill_rule = |p: &mut Parser| -> Res<bool> {
        let rule = opt::<FillRule>(p, cx);
        if rule.is_some() {
            p.expect_comma()?;
        }
        Ok(rule == Some(FillRule::EvenOdd))
    };
    let round = |p: &mut Parser| if ident(p, "round") { corner_radii(p, cx) } else { Ok(Corners::default()) };
    Ok(match name {
        "inset" => {
            let sides = Sides::parse(p, cx)?;
            BasicShape::Inset { sides, radius: round(p)? }
        }
        // Both are other ways to write an inset.
        "rect" | "xywh" => {
            let mut v = Vec::new();
            for i in 0..4 {
                let auto = name == "rect" && ident(p, "auto");
                v.push(if auto { LengthPercentage::Percent(if i == 1 || i == 2 { 1.0 } else { 0.0 }) } else { LengthPercentage::parse(p, cx)? });
            }
            let sides = if name == "rect" {
                Sides { top: v[0].clone(), right: v[1].measured_from_end(), bottom: v[2].measured_from_end(), left: v[3].clone() }
            } else {
                let far = |a: &LengthPercentage, b: &LengthPercentage| LengthPercentage::combine(a, b, Mix::Add).unwrap_or_default().measured_from_end();
                Sides { top: v[1].clone(), right: far(&v[0], &v[2]), bottom: far(&v[1], &v[3]), left: v[0].clone() }
            };
            BasicShape::Inset { sides, radius: round(p)? }
        }
        "circle" => {
            let radius = opt(p, cx).unwrap_or(ShapeRadius::ClosestSide);
            BasicShape::Circle { radius, position: at(p)? }
        }
        "ellipse" => {
            let radii = p.try_parse(|p| Res::Ok((ShapeRadius::parse(p, cx)?, ShapeRadius::parse(p, cx)?)));
            let (x, y) = radii.unwrap_or((ShapeRadius::ClosestSide, ShapeRadius::ClosestSide));
            BasicShape::Ellipse { x, y, position: at(p)? }
        }
        "polygon" => {
            let even_odd = fill_rule(p)?;
            let points = p.parse_comma_separated(|p| Res::Ok(Position { x: LengthPercentage::parse(p, cx)?, y: LengthPercentage::parse(p, cx)? }))?;
            BasicShape::Polygon { even_odd, points }
        }
        "path" => {
            let even_odd = fill_rule(p)?;
            BasicShape::Path { even_odd, data: p.expect_string()?.as_ref().into() }
        }
        _ => return bad(),
    })
}

fn write_shape(s: &BasicShape, out: &mut String) {
    let at = |p: &Position, out: &mut String| {
        out.push_str(" at ");
        p.write(out);
    };
    match s {
        BasicShape::Inset { sides, radius } => {
            out.push_str("inset(");
            sides.write(out);
            if *radius != Corners::default() {
                out.push_str(" round ");
                write_corner_radii(radius, out);
            }
        }
        BasicShape::Circle { radius, position } => {
            out.push_str("circle(");
            radius.write(out);
            at(position, out);
        }
        BasicShape::Ellipse { x, y, position } => {
            out.push_str("ellipse(");
            x.write(out);
            out.push(' ');
            y.write(out);
            at(position, out);
        }
        BasicShape::Polygon { even_odd, points } => {
            out.push_str(if *even_odd { "polygon(evenodd, " } else { "polygon(" });
            join(out, points, ", ", |p, out| p.write(out));
        }
        BasicShape::Path { even_odd, data } => {
            out.push_str(if *even_odd { "path(evenodd, " } else { "path(" });
            write_string(out, data);
        }
    }
    out.push(')');
}

fn combine_shape(a: &BasicShape, b: &BasicShape, t: Mix) -> Option<BasicShape> {
    use BasicShape::*;
    Some(match (a, b) {
        (Inset { sides: a, radius: r }, Inset { sides: b, radius: s }) => {
            let c = |a: &Radius, b: &Radius| Radius::combine(a, b, t);
            let radius = Corners {
                top_left: c(&r.top_left, &s.top_left)?,
                top_right: c(&r.top_right, &s.top_right)?,
                bottom_right: c(&r.bottom_right, &s.bottom_right)?,
                bottom_left: c(&r.bottom_left, &s.bottom_left)?,
            };
            Inset { sides: Sides::combine(a, b, t)?, radius }
        }
        (Circle { radius: a, position: p }, Circle { radius: b, position: q }) => {
            Circle { radius: ShapeRadius::combine(a, b, t)?, position: Position::combine(p, q, t)? }
        }
        (Ellipse { x, y, position: p }, Ellipse { x: u, y: v, position: q }) => {
            Ellipse { x: ShapeRadius::combine(x, u, t)?, y: ShapeRadius::combine(y, v, t)?, position: Position::combine(p, q, t)? }
        }
        (Polygon { even_odd, points: a }, Polygon { even_odd: e, points: b }) if even_odd == e && a.len() == b.len() => {
            Polygon { even_odd: *even_odd, points: a.iter().zip(b).map(|(a, b)| Position::combine(a, b, t)).collect::<Option<_>>()? }
        }
        _ => return None,
    })
}

impl Css for ClipPath {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        if ident(p, "none") {
            return Ok(Self::None);
        }
        if let Ok(url) = p.try_parse(|p| p.expect_url()) {
            return Ok(Self::Url((&*url).into()));
        }
        let before = opt::<GeometryBox>(p, cx);
        let shape = p.try_parse(|p| -> Res<BasicShape> {
            let name = p.expect_function()?.to_ascii_lowercase();
            p.parse_nested_block(|p| basic_shape(&name, p, cx))
        });
        match (shape, before) {
            (Ok(s), before) => Ok(Self::Shape(Rc::new(s), before.or_else(|| opt(p, cx)).unwrap_or(GeometryBox::BorderBox))),
            (Err(_), Some(b)) => Ok(Self::Box(b)),
            (Err(e), None) => Err(e),
        }
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::None => out.push_str("none"),
            Self::Url(u) => write_url(out, u),
            Self::Shape(s, b) => {
                write_shape(s, out);
                if *b != GeometryBox::BorderBox {
                    out.push(' ');
                    b.write(out);
                }
            }
            Self::Box(b) => b.write(out),
        }
    }
    fn combine(a: &Self, b: &Self, t: Mix) -> Option<Self> {
        match (a, b) {
            (Self::Shape(a, x), Self::Shape(b, y)) if x == y => Some(Self::Shape(Rc::new(combine_shape(a, b, t)?), *x)),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Easing and transition lists

impl Css for TimingFunction {
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Self> {
        if let Ok(name) = p.try_parse(|p| p.expect_ident_cloned()) {
            return Ok(match &*name.to_ascii_lowercase() {
                "linear" => Self::CubicBezier(0.0, 0.0, 1.0, 1.0),
                "ease" => Self::default(),
                "ease-in" => Self::CubicBezier(0.42, 0.0, 1.0, 1.0),
                "ease-out" => Self::CubicBezier(0.0, 0.0, 0.58, 1.0),
                "ease-in-out" => Self::CubicBezier(0.42, 0.0, 0.58, 1.0),
                "step-start" => Self::Steps(1, StepPosition::JumpStart),
                "step-end" => Self::Steps(1, StepPosition::JumpEnd),
                _ => return bad(),
            });
        }
        let name = p.expect_function()?.to_ascii_lowercase();
        p.parse_nested_block(|p| match name.as_str() {
            "cubic-bezier" => {
                let v = p.parse_comma_separated(|p| number(p, cx))?;
                match v[..] {
                    [a, b, c, d] if (0.0..=1.0).contains(&a) && (0.0..=1.0).contains(&c) => Ok(Self::CubicBezier(a, b, c, d)),
                    _ => bad(),
                }
            }
            "steps" => {
                let n = PositiveInt::parse(p, cx)?;
                let position = if comma(p) { StepPosition::parse(p, cx)? } else { StepPosition::JumpEnd };
                if position == StepPosition::JumpNone && n < 2 { bad() } else { Ok(Self::Steps(n, position)) }
            }
            "linear" => {
                let stops = p.parse_comma_separated(|p| -> Res<Vec<(f32, Option<f32>)>> {
                    let before = p.try_parse(|p| percent(p, cx)).ok();
                    let y = number(p, cx)?;
                    let a = before.or_else(|| p.try_parse(|p| percent(p, cx)).ok());
                    let b = p.try_parse(|p| percent(p, cx)).ok();
                    Ok([Some((y, a)), b.map(|b| (y, Some(b)))].into_iter().flatten().collect())
                })?;
                linear_points(stops.into_iter().flatten().collect()).map(Self::Linear).ok_or_else(ParseError::unexpected_token)
            }
            _ => bad(),
        })
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::CubicBezier(a, b, c, d) => match (a, b, c, d) {
                (0.0, 0.0, 1.0, 1.0) => out.push_str("linear"),
                (0.25, 0.1, 0.25, 1.0) => out.push_str("ease"),
                (0.42, 0.0, 1.0, 1.0) => out.push_str("ease-in"),
                (0.0, 0.0, 0.58, 1.0) => out.push_str("ease-out"),
                (0.42, 0.0, 0.58, 1.0) => out.push_str("ease-in-out"),
                _ => write_args(out, "cubic-bezier", &[a, b, c, d].map(to_css)),
            },
            Self::Steps(n, StepPosition::JumpEnd) => write_args(out, "steps", &[n.to_string()]),
            Self::Steps(n, s) => write_args(out, "steps", &[n.to_string(), s.name().to_string()]),
            Self::Linear(points) => {
                let stop = |(x, y): &(f32, f32)| {
                    let mut s = to_css(y);
                    s.push(' ');
                    write_unit(&mut s, x * 100.0, "%");
                    s
                };
                write_args(out, "linear", &points.iter().map(stop).collect::<Vec<_>>());
            }
        }
    }
}

/// Fill in missing `linear()` positions.
fn linear_points(mut stops: Vec<(f32, Option<f32>)>) -> Option<Rc<[(f32, f32)]>> {
    let last = stops.len() - 1;
    if last == 0 {
        return None;
    }
    stops[0].1.get_or_insert(0.0);
    stops[last].1.get_or_insert(1.0);
    let mut max = f32::MIN;
    for (_, x) in &mut stops {
        if let Some(x) = x {
            max = max.max(*x);
            *x = max;
        }
    }
    let mut i = 0;
    while i < last {
        let next = (i + 1..=last).find(|&j| stops[j].1.is_some())?;
        let (from, to) = (stops[i].1?, stops[next].1?);
        for (j, stop) in stops.iter_mut().enumerate().take(next).skip(i + 1) {
            stop.1 = Some(combine(from, to, Mix::At((j - i) as f32 / (next - i) as f32)));
        }
        i = next;
    }
    stops.into_iter().map(|(y, x)| Some((x?, y))).collect()
}

impl TimingFunction {
    /// Map input progress to output progress. `before` is true during the delay phase, which
    /// matters for `steps(…, start)`.
    pub fn eval(&self, x: f32, before: bool) -> f32 {
        match self {
            Self::CubicBezier(x1, y1, x2, y2) => bezier(*x1, *y1, *x2, *y2, x),
            Self::Steps(n, position) => {
                let n = *n as f32;
                let mut step = (x * n).floor();
                if matches!(position, StepPosition::JumpStart | StepPosition::JumpBoth) {
                    step += 1.0;
                }
                if before && (x * n).fract() == 0.0 {
                    step -= 1.0;
                }
                let jumps = match position {
                    StepPosition::JumpNone => n - 1.0,
                    StepPosition::JumpBoth => n + 1.0,
                    _ => n,
                };
                if x >= 0.0 {
                    step = step.max(0.0);
                }
                if x <= 1.0 {
                    step = step.min(jumps);
                }
                step / jumps
            }
            Self::Linear(points) => {
                let i = points.iter().rposition(|p| p.0 <= x).unwrap_or(0).min(points.len() - 2);
                let ((x0, y0), (x1, y1)) = (points[i], points[i + 1]);
                if x1 == x0 { y1 } else { combine(y0, y1, Mix::At((x - x0) / (x1 - x0))) }
            }
        }
    }
}

fn bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    if x1 == y1 && x2 == y2 {
        return x;
    }
    if x <= 0.0 {
        let slope = if x1 > 0.0 {
            y1 / x1
        } else if y1 == 0.0 && x2 > 0.0 {
            y2 / x2
        } else {
            0.0
        };
        return slope * x;
    }
    if x >= 1.0 {
        let slope = if x2 < 1.0 {
            (y2 - 1.0) / (x2 - 1.0)
        } else if y2 == 1.0 && x1 < 1.0 {
            (y1 - 1.0) / (x1 - 1.0)
        } else {
            0.0
        };
        return 1.0 + slope * (x - 1.0);
    }
    let curve = |a: f64, b: f64, t: f64| ((1.0 - 3.0 * b + 3.0 * a) * t + (3.0 * b - 6.0 * a)) * t * t + 3.0 * a * t;
    let (x1, y1, x2, y2, x) = (x1 as f64, y1 as f64, x2 as f64, y2 as f64, x as f64);
    // x(t) is monotonic, so bisection always converges.
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..30 {
        let mid = (lo + hi) / 2.0;
        if curve(x1, x2, mid) < x { lo = mid } else { hi = mid }
    }
    curve(y1, y2, (lo + hi) / 2.0) as f32
}

impl Css for TransitionProperty {
    fn parse(p: &mut Parser, _: &Cx) -> Res<Self> {
        if ident(p, "all") {
            return Ok(Self::All);
        }
        if ident(p, "none") {
            return Ok(Self::None);
        }
        let name = custom_ident(p)?;
        Ok(Self::Property(if name.starts_with("--") { name } else { name.to_ascii_lowercase().as_str().into() }))
    }
    fn write(&self, out: &mut String) {
        match self {
            Self::All => out.push_str("all"),
            Self::None => out.push_str("none"),
            Self::Property(n) => write_ident(out, n),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> Rc<[TransformOp]> {
        parse_all(s, |p| Transform::parse(p, &Cx::new(Env::default()))).unwrap_or_else(|_| panic!("{s}"))
    }
    fn easing(s: &str) -> TimingFunction {
        parse_all(s, |p| TimingFunction::parse(p, &Cx::new(Env::default()))).unwrap()
    }

    #[test]
    fn transforms() {
        let mut s = String::new();
        Transform::write(&t("translate(10px, 50%) rotate(.25turn) scale(2)"), &mut s);
        assert_eq!(s, "translate(10px, 50%) rotate(90deg) scale(2)");
        let m = transform_list_matrix(&t("translate(10px, 50%) scale(2, 3)"), 100.0, 40.0);
        assert_eq!(m, [2., 0., 0., 0., 0., 3., 0., 0., 0., 0., 1., 0., 10., 20., 0., 1.]);
        let half = Transform::combine(&t("translateX(10px)"), &t("translateX(20px) scale(3)"), Mix::At(0.5)).unwrap();
        assert_eq!(half, t("translateX(15px) scale(2)"));
        let half = Transform::combine(&t("rotate(0deg)"), &t("matrix(0, 1, -1, 0, 10, 0)"), Mix::At(0.5)).unwrap();
        let m = transform_list_matrix(&half, 0.0, 0.0);
        assert!((m[0] - 0.70710677).abs() < 1e-5 && (m[12] - 5.0).abs() < 1e-5, "{m:?}");
    }

    #[test]
    fn easings() {
        assert!((easing("ease").eval(0.5, false) - 0.8024).abs() < 1e-3);
        assert_eq!(easing("steps(4)").eval(0.3, false), 0.25);
        assert_eq!(easing("steps(2, start)").eval(0.1, false), 0.5);
        assert_eq!(easing("linear(0, 0.25 75%, 1)").eval(0.75, false), 0.25);
        assert_eq!(easing("linear(0, 0.5, 1)").eval(0.25, false), 0.25);
        assert_eq!(easing("cubic-bezier(0, 1.5, 1, 1.5)").eval(1.0, false), 1.0);
    }
}
