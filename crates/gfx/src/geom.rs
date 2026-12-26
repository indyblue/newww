//! Plain 2D geometry shared by every module. Units are CSS pixels unless a name says "device".

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

pub const fn pt(x: f32, y: f32) -> Point {
    Point { x, y }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn from_edges(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self::new(x0, y0, x1 - x0, y1 - y0)
    }
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn is_empty(&self) -> bool {
        !(self.w > 0.0 && self.h > 0.0)
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }
    pub fn translate(&self, dx: f32, dy: f32) -> Self {
        Self::new(self.x + dx, self.y + dy, self.w, self.h)
    }
    pub fn inflate(&self, dx: f32, dy: f32) -> Self {
        Self::new(self.x - dx, self.y - dy, self.w + 2.0 * dx, self.h + 2.0 * dy)
    }
    /// Shrinks each side; the result never has a negative size.
    pub fn inset(&self, top: f32, right: f32, bottom: f32, left: f32) -> Self {
        Self::new(
            self.x + left,
            self.y + top,
            (self.w - left - right).max(0.0),
            (self.h - top - bottom).max(0.0),
        )
    }
    pub fn intersect(&self, o: &Rect) -> Rect {
        let x0 = self.x.max(o.x);
        let y0 = self.y.max(o.y);
        let x1 = self.right().min(o.right());
        let y1 = self.bottom().min(o.bottom());
        Rect::new(x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
    }
    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        Rect::from_edges(
            self.x.min(o.x),
            self.y.min(o.y),
            self.right().max(o.right()),
            self.bottom().max(o.bottom()),
        )
    }
    pub fn intersects(&self, o: &Rect) -> bool {
        self.x < o.right() && o.x < self.right() && self.y < o.bottom() && o.y < self.bottom()
    }
    pub fn scale(&self, s: f32) -> Rect {
        Rect::new(self.x * s, self.y * s, self.w * s, self.h * s)
    }
    /// Smallest integer rect containing this one.
    pub fn round_out(&self) -> IRect {
        IRect {
            x0: self.x.floor() as i32,
            y0: self.y.floor() as i32,
            x1: self.right().ceil() as i32,
            y1: self.bottom().ceil() as i32,
        }
    }
    /// Rounds each edge to the nearest integer.
    pub fn round(&self) -> IRect {
        let r = |v: f32| (v + 0.5).floor() as i32;
        IRect { x0: r(self.x), y0: r(self.y), x1: r(self.right()), y1: r(self.bottom()) }
    }
}

/// Integer rect in device pixels, half open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct IRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl IRect {
    pub const fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self { x0, y0, x1, y1 }
    }
    pub fn w(&self) -> i32 {
        (self.x1 - self.x0).max(0)
    }
    pub fn h(&self) -> i32 {
        (self.y1 - self.y0).max(0)
    }
    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
    pub fn area(&self) -> i64 {
        self.w() as i64 * self.h() as i64
    }
    pub fn intersect(&self, o: &IRect) -> IRect {
        IRect {
            x0: self.x0.max(o.x0),
            y0: self.y0.max(o.y0),
            x1: self.x1.min(o.x1),
            y1: self.y1.min(o.y1),
        }
    }
    pub fn union(&self, o: &IRect) -> IRect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        IRect {
            x0: self.x0.min(o.x0),
            y0: self.y0.min(o.y0),
            x1: self.x1.max(o.x1),
            y1: self.y1.max(o.y1),
        }
    }
    pub fn intersects(&self, o: &IRect) -> bool {
        !self.intersect(o).is_empty()
    }
    pub fn contains_rect(&self, o: &IRect) -> bool {
        o.x0 >= self.x0 && o.y0 >= self.y0 && o.x1 <= self.x1 && o.y1 <= self.y1
    }
    pub fn outset(&self, d: i32) -> IRect {
        IRect { x0: self.x0 - d, y0: self.y0 - d, x1: self.x1 + d, y1: self.y1 + d }
    }
    pub fn to_rect(&self) -> Rect {
        Rect::new(self.x0 as f32, self.y0 as f32, self.w() as f32, self.h() as f32)
    }
}

/// CSS-style 2D matrix: `x' = a*x + c*y + e`, `y' = b*x + d*y + f`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl Default for Affine {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Affine {
    pub const IDENTITY: Affine = Affine { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };

    pub const fn new(a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) -> Self {
        Self { a, b, c, d, e, f }
    }
    pub const fn translate(x: f32, y: f32) -> Self {
        Self::new(1.0, 0.0, 0.0, 1.0, x, y)
    }
    pub const fn scale(x: f32, y: f32) -> Self {
        Self::new(x, 0.0, 0.0, y, 0.0, 0.0)
    }
    /// Clockwise on screen, in radians.
    pub fn rotate(rad: f32) -> Self {
        let (s, c) = rad.sin_cos();
        Self::new(c, s, -s, c, 0.0, 0.0)
    }
    pub fn skew(ax: f32, ay: f32) -> Self {
        Self::new(1.0, ay.tan(), ax.tan(), 1.0, 0.0, 0.0)
    }
    /// `self * o`: applies `o` first, then `self`.
    pub fn then(&self, o: &Affine) -> Affine {
        Affine {
            a: self.a * o.a + self.c * o.b,
            b: self.b * o.a + self.d * o.b,
            c: self.a * o.c + self.c * o.d,
            d: self.b * o.c + self.d * o.d,
            e: self.a * o.e + self.c * o.f + self.e,
            f: self.b * o.e + self.d * o.f + self.f,
        }
    }
    pub fn apply(&self, x: f32, y: f32) -> Point {
        pt(self.a * x + self.c * y + self.e, self.b * x + self.d * y + self.f)
    }
    pub fn det(&self) -> f32 {
        self.a * self.d - self.b * self.c
    }
    pub fn invert(&self) -> Option<Affine> {
        let det = self.det();
        if det == 0.0 || !det.is_finite() {
            return None;
        }
        let i = 1.0 / det;
        Some(Affine {
            a: self.d * i,
            b: -self.b * i,
            c: -self.c * i,
            d: self.a * i,
            e: (self.c * self.f - self.d * self.e) * i,
            f: (self.b * self.e - self.a * self.f) * i,
        })
    }
    /// Bounding box of the transformed rect.
    pub fn map_rect(&self, r: &Rect) -> Rect {
        if self.b == 0.0 && self.c == 0.0 {
            let (x0, x1) = (self.a * r.x + self.e, self.a * r.right() + self.e);
            let (y0, y1) = (self.d * r.y + self.f, self.d * r.bottom() + self.f);
            return Rect::from_edges(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1));
        }
        let p = [
            self.apply(r.x, r.y),
            self.apply(r.right(), r.y),
            self.apply(r.x, r.bottom()),
            self.apply(r.right(), r.bottom()),
        ];
        let fold = |f: fn(f32, f32) -> f32, g: fn(&Point) -> f32| p.iter().map(g).reduce(f).unwrap_or(0.0);
        Rect::from_edges(
            fold(f32::min, |p| p.x),
            fold(f32::min, |p| p.y),
            fold(f32::max, |p| p.x),
            fold(f32::max, |p| p.y),
        )
    }
    /// True when axis-aligned rects stay axis-aligned and unflipped.
    pub fn is_scale_translate(&self) -> bool {
        self.b == 0.0 && self.c == 0.0 && self.a > 0.0 && self.d > 0.0
    }
    pub fn mean_scale(&self) -> f32 {
        self.det().abs().sqrt()
    }
    pub fn is_identity(&self) -> bool {
        *self == Self::IDENTITY
    }
    pub(crate) fn to_ts(self) -> tiny_skia_path::Transform {
        tiny_skia_path::Transform::from_row(self.a, self.b, self.c, self.d, self.e, self.f)
    }
}

/// Corner radii (x, y) in the order top-left, top-right, bottom-right, bottom-left.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Radii(pub [(f32, f32); 4]);

impl Radii {
    pub const ZERO: Radii = Radii([(0.0, 0.0); 4]);

    pub fn uniform(r: f32) -> Self {
        Self([(r, r); 4])
    }
    pub fn is_zero(&self) -> bool {
        self.0.iter().all(|r| r.0 <= 0.0 || r.1 <= 0.0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RRect {
    pub rect: Rect,
    pub radii: Radii,
}

impl From<Rect> for RRect {
    fn from(rect: Rect) -> Self {
        Self { rect, radii: Radii::ZERO }
    }
}

impl RRect {
    /// Builds a rounded rect, scaling radii down so that they fit, as CSS requires.
    pub fn new(rect: Rect, mut radii: Radii) -> Self {
        let r = &mut radii.0;
        for c in r.iter_mut() {
            if c.0 <= 0.0 || c.1 <= 0.0 {
                *c = (0.0, 0.0);
            }
        }
        let mut f = 1.0f32;
        for (sum, len) in [
            (r[0].0 + r[1].0, rect.w),
            (r[3].0 + r[2].0, rect.w),
            (r[0].1 + r[3].1, rect.h),
            (r[1].1 + r[2].1, rect.h),
        ] {
            if sum > len && sum > 0.0 {
                f = f.min(len.max(0.0) / sum);
            }
        }
        if f < 1.0 {
            for c in r.iter_mut() {
                *c = (c.0 * f, c.1 * f);
            }
        }
        Self { rect, radii }
    }
    pub fn uniform(rect: Rect, r: f32) -> Self {
        Self::new(rect, Radii::uniform(r))
    }
    pub fn is_rect(&self) -> bool {
        self.radii.is_zero()
    }
    /// Moves each edge inwards; radii shrink with it (the padding edge of a border box).
    pub fn inset(&self, top: f32, right: f32, bottom: f32, left: f32) -> RRect {
        let r = &self.radii.0;
        let f = |c: (f32, f32), dx: f32, dy: f32| ((c.0 - dx).max(0.0), (c.1 - dy).max(0.0));
        RRect::new(
            self.rect.inset(top, right, bottom, left),
            Radii([f(r[0], left, top), f(r[1], right, top), f(r[2], right, bottom), f(r[3], left, bottom)]),
        )
    }
    /// Grows the shape for shadows and outlines; square corners stay square.
    pub fn outset(&self, d: f32) -> RRect {
        if d < 0.0 {
            return self.inset(-d, -d, -d, -d);
        }
        let mut radii = self.radii;
        for c in radii.0.iter_mut() {
            if c.0 > 0.0 {
                // The spec damps growth for small radii so nearly square corners stay sharp.
                let g = |r: f32| {
                    let k = if r < d { 1.0 + (r / d - 1.0).powi(3) } else { 1.0 };
                    r + d * k
                };
                *c = (g(c.0), g(c.1));
            }
        }
        RRect::new(self.rect.inflate(d, d), radii)
    }
    pub fn translate(&self, dx: f32, dy: f32) -> RRect {
        RRect { rect: self.rect.translate(dx, dy), radii: self.radii }
    }
    pub fn scale(&self, sx: f32, sy: f32) -> RRect {
        let r = self.rect;
        RRect {
            rect: Rect::new(r.x * sx, r.y * sy, r.w * sx, r.h * sy),
            radii: Radii(self.radii.0.map(|c| (c.0 * sx, c.1 * sy))),
        }
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        let r = &self.rect;
        if !r.contains(x, y) {
            return false;
        }
        let [tl, tr, br, bl] = self.radii.0;
        let out = |c: (f32, f32), dx: f32, dy: f32| {
            dx > 0.0 && dy > 0.0 && (dx / c.0).powi(2) + (dy / c.1).powi(2) > 1.0
        };
        !(out(tl, r.x + tl.0 - x, r.y + tl.1 - y)
            || out(tr, x - (r.right() - tr.0), r.y + tr.1 - y)
            || out(br, x - (r.right() - br.0), y - (r.bottom() - br.1))
            || out(bl, r.x + bl.0 - x, y - (r.bottom() - bl.1)))
    }
}

/// Straight-alpha sRGB color.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Color = Color::rgba(0, 0, 0, 0);
    pub const BLACK: Color = Color::rgba(0, 0, 0, 255);
    pub const WHITE: Color = Color::rgba(255, 255, 255, 255);

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self::rgba(r, g, b, 255)
    }
    pub fn mul_alpha(self, f: f32) -> Self {
        Self { a: (self.a as f32 * f.clamp(0.0, 1.0) + 0.5) as u8, ..self }
    }
    /// Premultiplied pixel, red in the low byte.
    pub fn premul(self) -> u32 {
        let m = |c: u8| (c as u32 * self.a as u32 + 127) / 255;
        m(self.r) | m(self.g) << 8 | m(self.b) << 16 | (self.a as u32) << 24
    }
    pub fn luminance(self) -> f32 {
        (0.2126 * self.r as f32 + 0.7152 * self.g as f32 + 0.0722 * self.b as f32) / 255.0
    }
    pub fn lerp(self, o: Color, t: f32) -> Color {
        let l = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t + 0.5) as u8;
        Color::rgba(l(self.r, o.r), l(self.g, o.g), l(self.b, o.b), l(self.a, o.a))
    }
}
