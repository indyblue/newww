//! Transforms and rounded shapes of boxes.

use crate::boxes::{Edges, LBox};
use nw_dom::style::ComputedStyle;
use nw_dom::values::*;
use nw_gfx::{Affine, RRect, Radii, Rect};

/// Row-major 4x4 matrix, enough to flatten 3D transforms.
#[derive(Clone, Copy)]
pub(crate) struct M4([[f32; 4]; 4]);

impl M4 {
    pub const ID: M4 = M4([[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]]);
    pub fn mul(&self, o: &M4) -> M4 {
        let mut r = [[0.0; 4]; 4];
        for (i, row) in r.iter_mut().enumerate() {
            for (j, v) in row.iter_mut().enumerate() {
                *v = (0..4).map(|k| self.0[i][k] * o.0[k][j]).sum();
            }
        }
        M4(r)
    }
    fn translate(x: f32, y: f32, z: f32) -> M4 {
        let mut m = Self::ID;
        (m.0[0][3], m.0[1][3], m.0[2][3]) = (x, y, z);
        m
    }
    fn scale(x: f32, y: f32, z: f32) -> M4 {
        let mut m = Self::ID;
        (m.0[0][0], m.0[1][1], m.0[2][2]) = (x, y, z);
        m
    }
    fn affine(a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) -> M4 {
        M4([[a, c, 0.0, e], [b, d, 0.0, f], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]])
    }
    fn rotate(x: f32, y: f32, z: f32, deg: f32) -> M4 {
        let l = (x * x + y * y + z * z).sqrt();
        if l == 0.0 {
            return Self::ID;
        }
        let (x, y, z) = (x / l, y / l, z / l);
        let (s, c) = deg.to_radians().sin_cos();
        let t = 1.0 - c;
        M4([
            [t * x * x + c, t * x * y - s * z, t * x * z + s * y, 0.0],
            [t * x * y + s * z, t * y * y + c, t * y * z - s * x, 0.0],
            [t * x * z - s * y, t * y * z + s * x, t * z * z + c, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }
}

impl M4 {
    /// Seen from `d` in front of the point (x, y).
    pub fn perspective(d: f32, x: f32, y: f32) -> M4 {
        let mut m = Self::ID;
        m.0[3][2] = -1.0 / d.max(1.0);
        Self::translate(x, y, 0.0).mul(&m).mul(&Self::translate(-x, -y, 0.0))
    }

    /// What the plane z = 0 looks like. Planes at an angle are not narrower in the distance but
    /// have the right place, size and tilt at (x, y).
    pub fn flatten(&self, x: f32, y: f32) -> Affine {
        let m = &self.0;
        let w = m[3][0] * x + m[3][1] * y + m[3][3];
        if w < 1e-3 {
            // Behind the viewer.
            return Affine { a: 0.0, b: 0.0, c: 0.0, d: 0.0, e: 0.0, f: 0.0 };
        }
        if m[3][0] == 0.0 && m[3][1] == 0.0 {
            return Affine { a: m[0][0] / w, b: m[1][0] / w, c: m[0][1] / w, d: m[1][1] / w, e: m[0][3] / w, f: m[1][3] / w };
        }
        let p = [0, 1].map(|i| (m[i][0] * x + m[i][1] * y + m[i][3]) / w);
        let at = |i: usize, j: usize| (m[i][j] - p[i] * m[3][j]) / w;
        let (a, b, c, d) = (at(0, 0), at(1, 0), at(0, 1), at(1, 1));
        Affine { a, b, c, d, e: p[0] - a * x - c * y, f: p[1] - b * x - d * y }
    }

    /// Whether the plane z = 0 shows its back.
    pub fn shows_back(&self) -> bool {
        // The sign of the last but one diagonal element of the inverse.
        let m = &self.0;
        let minor = |r: [usize; 3], c: [usize; 3]| {
            let v = |i: usize, j: usize| m[r[i]][c[j]];
            v(0, 0) * (v(1, 1) * v(2, 2) - v(1, 2) * v(2, 1)) - v(0, 1) * (v(1, 0) * v(2, 2) - v(1, 2) * v(2, 0)) + v(0, 2) * (v(1, 0) * v(2, 1) - v(1, 1) * v(2, 0))
        };
        let rows = [1, 2, 3];
        let det = m[0][0] * minor(rows, [1, 2, 3]) - m[0][1] * minor(rows, [0, 2, 3]) + m[0][2] * minor(rows, [0, 1, 3]) - m[0][3] * minor(rows, [0, 1, 2]);
        det * minor([0, 1, 3], [0, 1, 3]) < 0.0
    }

    /// How close a point of the plane z = 0 is to the viewer.
    pub fn depth(&self, x: f32, y: f32) -> f32 {
        let m = &self.0[2];
        m[0] * x + m[1] * y + m[3]
    }
}

/// The transform of a box whose border box is at `at`, in the coordinate space it sits in.
pub(crate) fn transform_of(b: &LBox, at: (f32, f32)) -> M4 {
    let e = &b.style.effects;
    let (w, h) = (b.d.w, b.d.h);
    let o = &e.transform_origin;
    let (ox, oy) = (at.0 + o.x.resolve(w), at.1 + o.y.resolve(h));
    let oz = o.z;
    let mut m = M4::translate(ox, oy, oz);
    if let Some(t) = &e.translate {
        m = m.mul(&M4::translate(t.x.resolve(w), t.y.resolve(h), t.z));
    }
    if let Some(r) = &e.rotate {
        m = m.mul(&M4::rotate(r.axis.0, r.axis.1, r.axis.2, r.angle));
    }
    if let Some(s) = &e.scale {
        m = m.mul(&M4::scale(s.0, s.1, s.2));
    }
    for op in e.transform.iter() {
        let t = match op {
            TransformOp::Matrix([a, b, c, d, e, f]) => M4::affine(*a, *b, *c, *d, *e, *f),
            TransformOp::Matrix3d(v) => {
                let mut r = [[0.0; 4]; 4];
                for (i, v) in v.iter().enumerate() {
                    r[i % 4][i / 4] = *v;
                }
                M4(r)
            }
            TransformOp::Translate(x, y) => M4::translate(x.resolve(w), y.resolve(h), 0.0),
            TransformOp::Translate3d(x, y, z) => M4::translate(x.resolve(w), y.resolve(h), *z),
            TransformOp::Scale(x, y) => M4::scale(*x, *y, 1.0),
            TransformOp::Scale3d(x, y, z) => M4::scale(*x, *y, *z),
            TransformOp::Rotate(d) => M4::rotate(0.0, 0.0, 1.0, *d),
            TransformOp::Rotate3d(x, y, z, d) => M4::rotate(*x, *y, *z, *d),
            TransformOp::Skew(x, y) => M4::affine(1.0, y.to_radians().tan(), x.to_radians().tan(), 1.0, 0.0, 0.0),
            TransformOp::Perspective(d) => d.map_or(M4::ID, |d| M4::perspective(d, 0.0, 0.0)),
        };
        m = m.mul(&t);
    }
    m.mul(&M4::translate(-ox, -oy, -oz))
}

pub(crate) fn radii(style: &ComputedStyle, r: Rect) -> Radii {
    radii_of(&style.border.radius, r)
}

pub(crate) fn radii_of(c: &Corners<Radius>, r: Rect) -> Radii {
    let f = |v: &Radius| (v.x.resolve(r.w).max(0.0), v.y.resolve(r.h).max(0.0));
    Radii([f(&c.top_left), f(&c.top_right), f(&c.bottom_right), f(&c.bottom_left)])
}

pub(crate) fn rounded(style: &ComputedStyle, r: Rect) -> RRect {
    RRect::new(r, radii(style, r))
}

pub(crate) fn inset(r: Rect, e: &Edges) -> Rect {
    Rect { x: r.x + e.left, y: r.y + e.top, w: (r.w - e.w()).max(0.0), h: (r.h - e.h()).max(0.0) }
}
