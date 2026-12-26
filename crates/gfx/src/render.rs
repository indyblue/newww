//! Executes display lists on a [`Canvas`].

use crate::blur;
use crate::display::{Border, BorderStyle, ClipShape, Cmd, DisplayList, Layer, Prepared, Shadow};
use crate::font::{GlyphData, MAX_CACHED_PPEM, SUBPIXEL};
use crate::geom::{Affine, Color, IRect, RRect, Radii, Rect, pt};
use crate::paint::{Brush, Shader};
use crate::pixel::{self, BlendMode};
use crate::raster::{Edges, FillRule, Mask, RRow, Sink, fill_ring, fill_rrect, rrect_row};
use crate::text::GlyphRun;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use tiny_skia_path::{LineCap, Path, PathBuilder, Stroke, StrokeDash};

/// A premultiplied RGBA8 framebuffer, red in the low byte of each `u32`.
#[derive(Clone, Default)]
pub struct Canvas {
    pub w: u32,
    pub h: u32,
    pub data: Vec<u32>,
}

impl Canvas {
    pub fn new(w: u32, h: u32) -> Self {
        Self { w, h, data: vec![0; w as usize * h as usize] }
    }
    /// Changes the size. Contents are undefined afterwards; repaint everything.
    pub fn resize(&mut self, w: u32, h: u32) {
        (self.w, self.h) = (w, h);
        self.data.resize(w as usize * h as usize, 0);
    }
    pub fn rect(&self) -> IRect {
        IRect::new(0, 0, self.w as i32, self.h as i32)
    }
    pub fn pixel(&self, x: u32, y: u32) -> Color {
        let [r, g, b, a] = pixel::unpremul(self.data[(y * self.w + x) as usize]);
        Color::rgba(r, g, b, a)
    }
    pub fn to_png(&self) -> Vec<u8> {
        crate::image::encode_png(self.w, self.h, &self.data)
    }
    pub fn to_jpeg(&self, quality: f32) -> Vec<u8> {
        crate::image::encode_jpeg(self.w, self.h, &self.data, quality)
    }
    /// Copies a region into an `ARGB` buffer of the same size. Softbuffer wants that layout, and
    /// only transparent windows make use of the alpha.
    pub fn copy_to_argb(&self, out: &mut [u32], r: IRect) {
        let r = r.intersect(&self.rect());
        if r.is_empty() {
            return;
        }
        for y in r.y0 as usize..r.y1 as usize {
            let row = y * self.w as usize;
            let (a, b) = (row + r.x0 as usize, row + r.x1 as usize);
            for (o, &p) in out[a..b].iter_mut().zip(&self.data[a..b]) {
                *o = (p & 0xff00_ff00) | (p & 0xff) << 16 | (p >> 16 & 0xff);
            }
        }
    }
}

/// Paints `list` at `scale` device pixels per CSS pixel. Only `damage` is touched; `None` means all.
/// Large areas are split into bands rendered in parallel.
pub fn render(list: &DisplayList, canvas: &mut Canvas, scale: f32, damage: Option<IRect>) {
    render_in(list, canvas, scale, damage, true);
}

/// Paints on top of what is there, in device pixels.
pub(crate) fn render_over(list: &DisplayList, canvas: &mut Canvas) {
    render_in(list, canvas, 1.0, None, false);
}

/// Asking the system reads a dozen files.
static THREADS: LazyLock<usize> = LazyLock::new(|| std::thread::available_parallelism().map_or(1, |n| n.get()).min(12));

fn render_in(list: &DisplayList, canvas: &mut Canvas, scale: f32, damage: Option<IRect>, clear: bool) {
    let area = damage.unwrap_or(canvas.rect()).intersect(&canvas.rect());
    if area.is_empty() {
        return;
    }
    let base = Affine::scale(scale, scale);
    let prep = list.prepare(&base);
    // Backdrop filters read around themselves, so whatever they touch is repainted with them.
    let mut area = area;
    let mut margin = 0;
    for (i, c) in list.cmds.iter().enumerate() {
        if let Cmd::PushLayer(l) = c
            && !l.backdrop.is_empty()
        {
            let e: i32 = l.backdrop.iter().map(|f| f.extent(scale)).sum();
            let b = prep.bounds[i].intersect(&canvas.rect());
            if e > 0 && b.outset(e).intersects(&area) {
                area = area.union(&b);
                margin = margin.max(e);
            }
        }
    }
    let w = canvas.w as usize;
    let threads = *THREADS;
    let bands = if area.area() < 200_000 { 1 } else { (area.h() / 32).clamp(1, threads as i32 * 3) };
    let band_h = (area.h() as usize).div_ceil(bands as usize);
    let rows = &mut canvas.data[area.y0 as usize * w..area.y1 as usize * w];
    let size = IRect::new(0, 0, w as i32, canvas.h as i32);
    let paint = |i: usize, px: &mut [u32]| {
        let y0 = area.y0 + (i * band_h) as i32;
        let band = IRect::new(0, y0, w as i32, y0 + (px.len() / w) as i32);
        let clip = band.intersect(&area);
        if margin == 0 {
            for row in px.chunks_exact_mut(w).filter(|_| clear) {
                row[clip.x0 as usize..clip.x1 as usize].fill(0);
            }
            Renderer::new(list, &prep, base, px, band, clip).run();
            return;
        }
        // Paint a larger area off-screen so that blurred backdrops see their surroundings.
        let big = clip.outset(margin).intersect(&size);
        let mut tmp = vec![0u32; big.area() as usize];
        Renderer::new(list, &prep, base, &mut tmp, big, big).run();
        for y in clip.y0..clip.y1 {
            let s = ((y - big.y0) * big.w() + clip.x0 - big.x0) as usize;
            let d = (y - band.y0) as usize * w + clip.x0 as usize;
            let n = clip.w() as usize;
            px[d..d + n].copy_from_slice(&tmp[s..s + n]);
        }
    };
    if bands == 1 {
        paint(0, rows);
        return;
    }
    let work = Mutex::new(rows.chunks_mut(band_h * w).enumerate());
    std::thread::scope(|s| {
        let run = || {
            loop {
                // Take the lock only to fetch the next band.
                let job = work.lock().unwrap().next();
                match job {
                    Some((i, px)) => paint(i, px),
                    None => break,
                }
            }
        };
        for _ in 1..threads.min(bands as usize) {
            s.spawn(run);
        }
        run();
    });
}

/// Paints over existing contents on the current thread.
pub(crate) fn render_single(list: &DisplayList, canvas: &mut Canvas, scale: f32) {
    let base = Affine::scale(scale, scale);
    let prep = list.prepare(&base);
    let r = canvas.rect();
    Renderer::new(list, &prep, base, &mut canvas.data, r, r).run();
}

#[derive(Clone)]
pub(crate) struct Clip {
    pub rect: IRect,
    pub shapes: Vec<Arc<Shape>>,
}

pub(crate) enum Shape {
    /// Device space.
    RRect(RRect),
    Mask(Mask),
}

impl Clip {
    pub fn rect(rect: IRect) -> Self {
        Self { rect, shapes: vec![] }
    }

    /// Intersects with a shape given in user space.
    pub fn add(&self, s: &ClipShape, ctm: &Affine, snap: bool) -> Clip {
        let mut out = self.clone();
        let path = match s {
            ClipShape::Rect(r) if ctm.is_scale_translate() => {
                out.rect = out.rect.intersect(&snap_rect(&ctm.map_rect(r), snap));
                return out;
            }
            ClipShape::RRect(r) if ctm.is_scale_translate() => {
                let r = device_rrect(r, ctm, snap);
                out.rect = out.rect.intersect(&r.rect.round_out());
                if !out.rect.is_empty() && !inner_contains(&r, &out.rect) {
                    out.shapes.push(Arc::new(Shape::RRect(r)));
                }
                return out;
            }
            ClipShape::Rect(r) => (Arc::new(rrect_path(&RRect::from(*r))), FillRule::NonZero),
            ClipShape::RRect(r) => (Arc::new(rrect_path(r)), FillRule::NonZero),
            ClipShape::Path(p, rule) => (p.clone(), *rule),
        };
        let mut e = Edges::default();
        e.add_path(&path.0, ctm);
        out.rect = out.rect.intersect(&e.bounds());
        if !out.rect.is_empty() {
            let mut m = Mask::new(out.rect);
            e.fill(out.rect, path.1, &mut m);
            out.shapes.push(Arc::new(Shape::Mask(m)));
        }
        out
    }
}

/// True when `r` avoids the corners of `rr` and so is not affected by its curves.
fn inner_contains(rr: &RRect, r: &IRect) -> bool {
    let b = &rr.rect;
    let [tl, tr, br, bl] = rr.radii.0;
    let (x0, y0, x1, y1) = (r.x0 as f32, r.y0 as f32, r.x1 as f32, r.y1 as f32);
    let within = x0 >= b.x && x1 <= b.right() && y0 >= b.y && y1 <= b.bottom();
    let wide = y0 >= b.y + tl.1.max(tr.1) && y1 <= b.bottom() - bl.1.max(br.1);
    let tall = x0 >= b.x + tl.0.max(bl.0) && x1 <= b.right() - tr.0.max(br.0);
    within && (wide || tall)
}

fn snap_rect(r: &Rect, snap: bool) -> IRect {
    if !snap {
        return r.round();
    }
    let mut i = r.round();
    // Never let thin boxes vanish.
    if i.x1 == i.x0 && r.w > 0.0 {
        i.x1 += 1;
    }
    if i.y1 == i.y0 && r.h > 0.0 {
        i.y1 += 1;
    }
    i
}

fn device_rrect(r: &RRect, ctm: &Affine, snap: bool) -> RRect {
    let rect = ctm.map_rect(&r.rect);
    let rect = if snap { snap_rect(&rect, true).to_rect() } else { rect };
    RRect::new(rect, Radii(r.radii.0.map(|c| (c.0 * ctm.a, c.1 * ctm.d))))
}

/// Rounded rect as a path, clockwise from the top left.
pub fn rrect_path(rr: &RRect) -> Path {
    const K: f32 = 0.552_284_8;
    let r = &rr.rect;
    let [tl, tr, br, bl] = rr.radii.0;
    let (x0, y0, x1, y1) = (r.x, r.y, r.right(), r.bottom());
    let mut p = PathBuilder::new();
    let k = 1.0 - K;
    p.move_to(x0 + tl.0, y0);
    p.line_to(x1 - tr.0, y0);
    if tr.0 > 0.0 {
        p.cubic_to(x1 - tr.0 * k, y0, x1, y0 + tr.1 * k, x1, y0 + tr.1);
    }
    p.line_to(x1, y1 - br.1);
    if br.0 > 0.0 {
        p.cubic_to(x1, y1 - br.1 * k, x1 - br.0 * k, y1, x1 - br.0, y1);
    }
    p.line_to(x0 + bl.0, y1);
    if bl.0 > 0.0 {
        p.cubic_to(x0 + bl.0 * k, y1, x0, y1 - bl.1 * k, x0, y1 - bl.1);
    }
    p.line_to(x0, y0 + tl.1);
    if tl.0 > 0.0 {
        p.cubic_to(x0, y0 + tl.1 * k, x0 + tl.0 * k, y0, x0 + tl.0, y0);
    }
    p.close();
    // Only fails for empty or non-finite input; a point paints nothing.
    p.finish().unwrap_or_else(|| {
        PathBuilder::from_rect(tiny_skia_path::Rect::from_xywh(0.0, 0.0, 0.0, 0.0).expect("empty rect is valid"))
    })
}

/// Writes coverage through clip and shader onto pixels.
pub(crate) struct Blit<'a> {
    px: &'a mut [u32],
    rect: IRect,
    clip: &'a Clip,
    /// Clip shapes that can affect the current primitive.
    shapes: Vec<(&'a Shape, i32, RRow)>,
    shader: &'a Shader,
    mode: BlendMode,
    tmp: Vec<u32>,
    cov: Vec<u8>,
}

impl<'a> Blit<'a> {
    pub fn new(
        px: &'a mut [u32],
        rect: IRect,
        clip: &'a Clip,
        bounds: &IRect,
        shader: &'a Shader,
        mode: BlendMode,
    ) -> Self {
        let b = bounds.intersect(&clip.rect);
        let shapes = clip
            .shapes
            .iter()
            .filter(|s| !matches!(&***s, Shape::RRect(r) if inner_contains(r, &b)))
            .map(|s| (&**s, i32::MIN, RRow::default()))
            .collect();
        Self { px, rect, clip, shapes, shader, mode, tmp: vec![], cov: vec![] }
    }

    fn write(&mut self, y: i32, x: i32, n: usize, cov: Option<&[u8]>, alpha: u8) {
        let i = (y - self.rect.y0) as usize * self.rect.w() as usize + (x - self.rect.x0) as usize;
        let dst = &mut self.px[i..i + n];
        if self.mode == BlendMode::Normal {
            match (self.shader, cov) {
                (Shader::Solid(c), Some(cov)) => return pixel::fill_mask(dst, *c, cov),
                (Shader::Solid(c), None) => {
                    let c = if alpha == 255 { *c } else { pixel::scale(*c, alpha as u32) };
                    return pixel::fill_over(dst, c);
                }
                _ => {}
            }
        }
        self.tmp.resize(n, 0);
        self.shader.row(x, y, &mut self.tmp);
        if self.mode == BlendMode::Normal {
            match cov {
                Some(c) => pixel::copy_over_mask(dst, &self.tmp, c),
                None if alpha == 255 => pixel::copy_over(dst, &self.tmp),
                None => dst.iter_mut().zip(&self.tmp).for_each(|(d, &s)| *d = pixel::over(*d, pixel::scale(s, alpha as u32))),
            }
            return;
        }
        let bounded = !self.mode.clears_outside();
        for (k, (d, &s)) in dst.iter_mut().zip(&self.tmp).enumerate() {
            let c = cov.map_or(alpha, |c| c[k]) as u32;
            if bounded {
                *d = pixel::blend(self.mode, *d, if c == 255 { s } else { pixel::scale(s, c) });
            } else {
                // Operators that erase must interpolate by coverage instead.
                let b = pixel::blend(self.mode, *d, s);
                *d = pixel::scale(*d, 255 - c) + pixel::scale(b, c);
            }
        }
    }
}

/// Multiplies `cov` (starting at `x`) by the coverage of a clip shape.
fn apply_shape(s: &mut (&Shape, i32, RRow), y: i32, x: i32, cov: &mut [u8]) {
    match s.0 {
        Shape::Mask(m) => {
            if y < m.rect.y0 || y >= m.rect.y1 {
                return cov.fill(0);
            }
            let row = m.row(y);
            for (i, c) in cov.iter_mut().enumerate() {
                let k = x + i as i32 - m.rect.x0;
                let v = if k >= 0 { row.get(k as usize).copied().unwrap_or(0) } else { 0 };
                *c = pixel::mul255(*c as u32, v as u32) as u8;
            }
        }
        Shape::RRect(r) => {
            if s.1 != y {
                s.1 = y;
                rrect_row(r, y, &mut s.2);
            }
            let row = &s.2;
            for (i, c) in cov.iter_mut().enumerate() {
                let k = x + i as i32;
                if !(k >= row.m0 && k < row.m1 && row.mid == 255) {
                    *c = pixel::mul255(*c as u32, row.at(k) as u32) as u8;
                }
            }
        }
    }
}

impl Sink for Blit<'_> {
    fn cov(&mut self, y: i32, x: i32, cov: &[u8]) {
        let c = &self.clip.rect;
        if y < c.y0 || y >= c.y1 {
            return;
        }
        let a = (c.x0 - x).clamp(0, cov.len() as i32) as usize;
        let b = (c.x1 - x).clamp(0, cov.len() as i32) as usize;
        if a >= b {
            return;
        }
        let (x, cov) = (x + a as i32, &cov[a..b]);
        if self.shapes.is_empty() {
            return self.write(y, x, cov.len(), Some(cov), 255);
        }
        let mut buf = std::mem::take(&mut self.cov);
        buf.clear();
        buf.extend_from_slice(cov);
        for s in &mut self.shapes {
            apply_shape(s, y, x, &mut buf);
        }
        self.write(y, x, buf.len(), Some(&buf), 255);
        self.cov = buf;
    }

    fn solid(&mut self, y: i32, x0: i32, x1: i32, alpha: u8) {
        let c = &self.clip.rect;
        let (x0, x1) = (x0.max(c.x0), x1.min(c.x1));
        if y < c.y0 || y >= c.y1 || x0 >= x1 || alpha == 0 {
            return;
        }
        // Find the run that every clip shape leaves alone.
        let (mut a, mut b) = (x0, x1);
        for s in &mut self.shapes {
            match s.0 {
                Shape::RRect(r) => {
                    if s.1 != y {
                        s.1 = y;
                        rrect_row(r, y, &mut s.2);
                    }
                    if s.2.mid == 255 {
                        a = a.max(s.2.m0);
                        b = b.min(s.2.m1);
                    } else {
                        b = a;
                    }
                }
                Shape::Mask(_) => b = a,
            }
        }
        if a >= b {
            (a, b) = (x1, x1);
        }
        let mut buf = std::mem::take(&mut self.cov);
        for (p, q) in [(x0, a), (b, x1)] {
            if p < q {
                buf.clear();
                buf.resize((q - p) as usize, alpha);
                for s in &mut self.shapes {
                    apply_shape(s, y, p, &mut buf);
                }
                self.write(y, p, buf.len(), Some(&buf), 255);
            }
        }
        self.cov = buf;
        if a < b {
            self.write(y, a, (b - a) as usize, None, alpha);
        }
    }
}

/// Removes a rounded hole from whatever passes through.
struct ClipOut<'a, 'b> {
    inner: &'a mut Blit<'b>,
    hole: RRect,
    row: RRow,
    y: i32,
    buf: Vec<u8>,
}

impl ClipOut<'_, '_> {
    fn load(&mut self, y: i32) {
        if self.y != y {
            self.y = y;
            rrect_row(&self.hole, y, &mut self.row);
        }
    }
}

impl Sink for ClipOut<'_, '_> {
    fn cov(&mut self, y: i32, x: i32, cov: &[u8]) {
        self.load(y);
        self.buf.clear();
        self.buf.extend(cov.iter().enumerate().map(|(i, &c)| {
            pixel::mul255(c as u32, 255 - self.row.at(x + i as i32) as u32) as u8
        }));
        self.inner.cov(y, x, &self.buf);
    }
    fn solid(&mut self, y: i32, x0: i32, x1: i32, alpha: u8) {
        self.load(y);
        let (h0, h1) = (self.row.x0.clamp(x0, x1), self.row.x1().clamp(x0, x1));
        self.inner.solid(y, x0, h0, alpha);
        self.inner.solid(y, h1, x1, alpha);
        let (m0, m1) = if self.row.mid == 255 { (self.row.m0.clamp(h0, h1), self.row.m1.clamp(h0, h1)) } else { (h1, h1) };
        for (a, b) in [(h0, m0), (m1, h1)] {
            if a < b {
                self.cov(y, a, &vec![alpha; (b - a) as usize]);
            }
        }
    }
}

struct LayerBuf<'l> {
    px: Vec<u32>,
    rect: IRect,
    layer: &'l Layer,
    /// Groups that need no off-screen buffer.
    passthrough: bool,
}

pub(crate) struct Renderer<'l, 'a> {
    list: &'l DisplayList,
    prep: &'l Prepared,
    base_px: &'a mut [u32],
    base_rect: IRect,
    layers: Vec<LayerBuf<'l>>,
    ctm: Vec<Affine>,
    clips: Vec<Clip>,
    scale: f32,
}

impl<'l, 'a> Renderer<'l, 'a> {
    fn new(list: &'l DisplayList, prep: &'l Prepared, base: Affine, px: &'a mut [u32], rect: IRect, clip: IRect) -> Self {
        Self {
            list,
            prep,
            base_px: px,
            base_rect: rect,
            layers: vec![],
            ctm: vec![base],
            clips: vec![Clip::rect(clip)],
            scale: base.a,
        }
    }

    fn run(&mut self) {
        let mut i = 0;
        while i < self.list.cmds.len() {
            let cmd = &self.list.cmds[i];
            let push = matches!(cmd, Cmd::PushTransform(_) | Cmd::PushClip(_) | Cmd::PushLayer(_));
            let pop = matches!(cmd, Cmd::PopTransform | Cmd::PopClip | Cmd::PopLayer);
            if !pop && !self.prep.bounds[i].intersects(&self.clips[self.clips.len() - 1].rect) {
                // Nothing visible here: skip the command, or the whole group.
                i = if push { self.prep.pop[i] as usize + 1 } else { i + 1 };
                continue;
            }
            self.exec(cmd, &self.prep.bounds[i]);
            i += 1;
        }
    }

    fn exec(&mut self, cmd: &'l Cmd, bounds: &IRect) {
        let ctm = self.ctm[self.ctm.len() - 1];
        let snap = self.snaps(&ctm);
        match cmd {
            Cmd::PushTransform(t) => self.ctm.push(ctm.then(t)),
            Cmd::PopTransform => {
                if self.ctm.len() > 1 {
                    self.ctm.pop();
                }
            }
            Cmd::PushClip(s) => {
                let c = self.clips[self.clips.len() - 1].add(s, &ctm, snap);
                self.clips.push(c);
            }
            Cmd::PopClip => {
                if self.clips.len() > 1 {
                    self.clips.pop();
                }
            }
            Cmd::PushLayer(l) => self.push_layer(l, bounds, &ctm),
            Cmd::PopLayer => self.pop_layer(&ctm),
            Cmd::Rect { rect, brush } => self.fill_rrect(&RRect::from(*rect), brush, bounds, &ctm, snap),
            Cmd::RRect { rrect, brush } => self.fill_rrect(rrect, brush, bounds, &ctm, snap),
            Cmd::Fill { path, rule, brush } => {
                let mut e = Edges::default();
                e.add_path(path, &ctm);
                let sh = Shader::new(brush, &ctm, 1.0);
                self.with_blit(bounds, &sh, |b| e.fill(b.clip.rect, *rule, b));
            }
            Cmd::Stroke { path, stroke, brush } => {
                let sh = Shader::new(brush, &ctm, 1.0);
                if let Some(p) = stroke_path(path, stroke, ctm.mean_scale()) {
                    let mut e = Edges::default();
                    e.add_path(&p, &ctm);
                    self.with_blit(bounds, &sh, |b| e.fill(b.clip.rect, FillRule::NonZero, b));
                }
            }
            Cmd::Text { run, x, y, brush, blur } => self.text(run, *x, *y, brush, *blur, bounds, &ctm),
            Cmd::Image { image, src, dst, nearest } => {
                if src.is_empty() || dst.is_empty() {
                    return;
                }
                let place = |d: &Rect| {
                    Affine::translate(d.x, d.y)
                        .then(&Affine::scale(d.w / src.w, d.h / src.h))
                        .then(&Affine::translate(-src.x, -src.y))
                };
                if ctm.is_scale_translate() {
                    // Snap the destination, then map the image onto the snapped rect exactly.
                    let d = ctm.map_rect(dst);
                    let d = if snap { snap_rect(&d, true).to_rect() } else { d };
                    let sh = Shader::image(image, &place(&d), (false, false), *nearest, true, 1.0);
                    self.with_blit(bounds, &sh, |b| fill_rrect(&d.into(), &b.clip.rect, b));
                } else {
                    let sh = Shader::image(image, &ctm.then(&place(dst)), (false, false), *nearest, true, 1.0);
                    let mut e = Edges::default();
                    e.add_path(&rrect_path(&(*dst).into()), &ctm);
                    self.with_blit(bounds, &sh, |b| e.fill(b.clip.rect, FillRule::NonZero, b));
                }
            }
            Cmd::Shadow(s) => self.shadow(s, bounds, &ctm, snap),
            Cmd::Border(b) => self.border(b, bounds, &ctm, snap),
        }
    }

    /// Boxes snap to pixels only when the transform is a plain translation at device scale.
    fn snaps(&self, m: &Affine) -> bool {
        m.b == 0.0 && m.c == 0.0 && (m.a - self.scale).abs() < 1e-4 && (m.d - self.scale).abs() < 1e-4
    }

    fn with_blit(&mut self, bounds: &IRect, sh: &Shader, f: impl FnOnce(&mut Blit)) {
        if matches!(sh, Shader::Solid(0)) {
            return;
        }
        let clip = &self.clips[self.clips.len() - 1];
        let (px, rect) = match self.layers.iter_mut().rev().find(|l| !l.passthrough) {
            Some(l) => (&mut l.px[..], l.rect),
            None => (&mut self.base_px[..], self.base_rect),
        };
        f(&mut Blit::new(px, rect, clip, bounds, sh, BlendMode::Normal));
    }

    fn fill_rrect(&mut self, rr: &RRect, brush: &Brush, bounds: &IRect, ctm: &Affine, snap: bool) {
        if ctm.is_scale_translate() {
            let d = device_rrect(rr, ctm, snap);
            // Stretch gradients along with the snapped box so that they line up with its edges.
            let sh = Shader::new(brush, ctm, 1.0);
            self.with_blit(bounds, &sh, |b| fill_rrect(&d, &b.clip.rect, b));
        } else {
            let sh = Shader::new(brush, ctm, 1.0);
            let mut e = Edges::default();
            e.add_path(&rrect_path(rr), ctm);
            self.with_blit(bounds, &sh, |b| e.fill(b.clip.rect, FillRule::NonZero, b));
        }
    }

    fn push_layer(&mut self, l: &'l Layer, bounds: &IRect, ctm: &Affine) {
        let clip = &self.clips[self.clips.len() - 1];
        if !l.backdrop.is_empty() {
            let clip = clip.clone();
            self.backdrop(l, &clip, ctm);
        }
        let clip = &self.clips[self.clips.len() - 1];
        // One without any effect is there to keep blending inside.
        let plain = l.opacity >= 1.0 && l.blend == BlendMode::Normal && l.filters.is_empty() && l.mask.is_empty() && !l.backdrop.is_empty();
        if plain {
            self.clips.push(clip.clone());
            self.layers.push(LayerBuf { px: vec![], rect: IRect::default(), layer: l, passthrough: true });
            return;
        }
        let ext: i32 = l.filters.iter().map(|f| f.extent(ctm.mean_scale())).sum();
        let rect = bounds.intersect(&clip.rect.outset(ext));
        self.layers.push(LayerBuf { px: vec![0; rect.area() as usize], rect, layer: l, passthrough: false });
        self.clips.push(Clip::rect(rect));
    }

    /// Filters the pixels already painted behind the layer.
    fn backdrop(&mut self, l: &Layer, clip: &Clip, ctm: &Affine) {
        let scale = ctm.mean_scale();
        let ext: i32 = l.backdrop.iter().map(|f| f.extent(scale)).sum();
        let shape = ClipShape::RRect(l.backdrop_shape);
        let c = clip.add(&shape, ctm, self.snaps(ctm));
        let (px, rect) = match self.layers.iter_mut().rev().find(|l| !l.passthrough) {
            Some(l) => (&mut l.px[..], l.rect),
            None => (&mut self.base_px[..], self.base_rect),
        };
        // What is next to the element does not shine in.
        let behind = snap_rect(&ctm.map_rect(&l.backdrop_shape.rect), true).union(&c.rect);
        let src = c.rect.outset(ext).intersect(&behind).intersect(&rect);
        if src.is_empty() || c.rect.is_empty() {
            return;
        }
        let mut buf = Vec::with_capacity(src.area() as usize);
        for y in src.y0..src.y1 {
            let i = ((y - rect.y0) * rect.w() + src.x0 - rect.x0) as usize;
            buf.extend_from_slice(&px[i..i + src.w() as usize]);
        }
        for f in &l.backdrop {
            f.apply(&mut buf, src.w() as usize, scale, true);
        }
        let mut shapes: Vec<_> = c.shapes.iter().map(|s| (&**s, i32::MIN, RRow::default())).collect();
        let a = (l.opacity.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let masks: Vec<_> = l.mask.iter().map(|(r, b)| (snap_rect(&ctm.map_rect(r), true), Shader::new(b, ctm, 1.0))).collect();
        let (mut cov, mut row) = (Vec::new(), vec![0u32; if masks.is_empty() { 0 } else { c.rect.w() as usize }]);
        for y in c.rect.y0..c.rect.y1 {
            cov.clear();
            cov.resize(c.rect.w() as usize, a);
            shapes.iter_mut().for_each(|s| apply_shape(s, y, c.rect.x0, &mut cov));
            let d = ((y - rect.y0) * rect.w() + c.rect.x0 - rect.x0) as usize;
            let s = ((y - src.y0) * src.w() + c.rect.x0 - src.x0) as usize;
            for (area, shader) in &masks {
                shader.row(c.rect.x0, y, &mut row);
                for (x, (c, m)) in (c.rect.x0..).zip(cov.iter_mut().zip(&row)) {
                    let inside = x >= area.x0 && x < area.x1 && y >= area.y0 && y < area.y1;
                    *c = if inside { (*c as u32 * (m >> 24) / 255) as u8 } else { 0 };
                }
            }
            for (k, &c) in cov.iter().enumerate() {
                let (d, s, c) = (&mut px[d + k], buf[s + k], c as u32);
                *d = if c == 255 { s } else { pixel::scale(*d, 255 - c) + pixel::scale(s, c) };
            }
        }
    }

    fn pop_layer(&mut self, ctm: &Affine) {
        let Some(mut l) = self.layers.pop() else { return };
        self.clips.pop();
        if l.passthrough || l.px.is_empty() {
            return;
        }
        let w = l.rect.w() as usize;
        for (r, b) in &l.layer.mask {
            let sh = Shader::new(b, ctm, 1.0);
            let area = snap_rect(&ctm.map_rect(r), true);
            let mut row = vec![0u32; w];
            for (y, px) in (l.rect.y0..).zip(l.px.chunks_exact_mut(w)) {
                sh.row(l.rect.x0, y, &mut row);
                for (x, (p, m)) in (l.rect.x0..).zip(px.iter_mut().zip(&row)) {
                    let inside = x >= area.x0 && x < area.x1 && y >= area.y0 && y < area.y1;
                    *p = if inside { pixel::scale(*p, m >> 24) } else { 0 };
                }
            }
        }
        for f in &l.layer.filters {
            f.apply(&mut l.px, w, ctm.mean_scale(), false);
        }
        let img = Arc::new(crate::image::Image::from_premul(l.rect.w() as u32, l.rect.h() as u32, l.px));
        let m = Affine::translate(l.rect.x0 as f32, l.rect.y0 as f32);
        let sh = Shader::image(&img, &m, (false, false), true, false, l.layer.opacity);
        let clip = &self.clips[self.clips.len() - 1];
        let (px, rect) = match self.layers.iter_mut().rev().find(|l| !l.passthrough) {
            Some(l) => (&mut l.px[..], l.rect),
            None => (&mut self.base_px[..], self.base_rect),
        };
        let r = l.rect.intersect(&clip.rect);
        let mut b = Blit::new(px, rect, clip, &r, &sh, l.layer.blend);
        for y in r.y0..r.y1 {
            b.solid(y, r.x0, r.x1, 255);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, run: &GlyphRun, x: f32, y: f32, brush: &Brush, blur: f32, bounds: &IRect, ctm: &Affine) {
        if blur > 0.0 {
            // Draw sharp glyphs into a mask, blur it, and paint through it.
            let sigma = blur * 0.5 * ctm.mean_scale();
            let r = bounds.intersect(&self.clips[self.clips.len() - 1].rect.outset(blur::extent(sigma)));
            if r.is_empty() {
                return;
            }
            let mut m = Mask::new(r);
            draw_glyphs(run, x, y, ctm, &Clip::rect(r), &mut MaxMask(&mut m), None);
            let mut data = std::mem::take(&mut m.data);
            blur::blur_mask(&mut data, r.w() as usize, sigma);
            m.data = data;
            let sh = Shader::new(brush, ctm, 1.0);
            self.with_blit(bounds, &sh, |b| (r.y0..r.y1).for_each(|y| b.cov(y, r.x0, m.row(y))));
            return;
        }
        let sh = Shader::new(brush, ctm, 1.0);
        let lut = match brush {
            Brush::Solid(c) => contrast_lut(c),
            _ => contrast_lut(&Color::rgb(128, 128, 128)),
        };
        let alpha = if let Brush::Solid(c) = brush { c.a as f32 / 255.0 } else { 1.0 };
        let clip = self.clips[self.clips.len() - 1].clone();
        self.with_blit(bounds, &sh, |b| draw_glyphs(run, x, y, ctm, &clip, b, Some((lut, alpha))));
    }

    fn shadow(&mut self, s: &Shadow, bounds: &IRect, ctm: &Affine, snap: bool) {
        let sh = Shader::Solid(s.color.premul());
        let k = ctm.mean_scale();
        let sigma = (s.blur * 0.5 * k).min(blur::MAX_SIGMA);
        if !ctm.is_scale_translate() {
            // Rotated boxes are rare: approximate with a blurred path mask.
            if s.inset {
                return;
            }
            let shape = s.shape.translate(s.dx, s.dy).outset(s.spread);
            let e = blur::extent(sigma);
            let r = bounds.intersect(&self.clips[self.clips.len() - 1].rect.outset(e));
            if r.is_empty() {
                return;
            }
            let mut m = Mask::new(r);
            let mut edges = Edges::default();
            edges.add_path(&rrect_path(&shape), ctm);
            edges.fill(r, FillRule::NonZero, &mut m);
            let mut data = std::mem::take(&mut m.data);
            blur::blur_mask(&mut data, r.w() as usize, sigma);
            m.data = data;
            let mut hole = Mask::new(r);
            let mut edges = Edges::default();
            edges.add_path(&rrect_path(&s.shape), ctm);
            edges.fill(r, FillRule::NonZero, &mut hole);
            for (a, h) in m.data.iter_mut().zip(&hole.data) {
                *a = pixel::mul255(*a as u32, 255 - *h as u32) as u8;
            }
            return self.with_blit(bounds, &sh, |b| (r.y0..r.y1).for_each(|y| b.cov(y, r.x0, m.row(y))));
        }
        let own = device_rrect(&s.shape, ctm, snap);
        let (dx, dy, spread) = (s.dx * k, s.dy * k, s.spread * k);
        if s.inset {
            let hole = own.outset(-spread).translate(dx, dy);
            return self.with_blit(bounds, &sh, |b| inset_shadow(&own, &hole, sigma, b));
        }
        let shape = own.outset(spread).translate(dx, dy);
        if shape.rect.is_empty() {
            return;
        }
        self.with_blit(bounds, &sh, |b| {
            let clip = b.clip.rect;
            let mut out = ClipOut { inner: b, hole: own, row: RRow::default(), y: i32::MIN, buf: vec![] };
            if sigma < 0.1 {
                fill_rrect(&shape, &clip, &mut out);
            } else {
                blurred_rrect(&shape, sigma, &clip, &mut out);
            }
        });
    }

    fn border(&mut self, b: &Border, bounds: &IRect, ctm: &Affine, snap: bool) {
        let straight = ctm.is_scale_translate();
        // Rotated borders are built in user space at device resolution, then mapped by the path route.
        let (outer, k) = if straight { (device_rrect(&b.outer, ctm, snap), ctm.a) } else { (b.outer, 1.0) };
        let w: [f32; 4] = std::array::from_fn(|i| {
            if b.styles[i] == BorderStyle::None || b.widths[i] <= 0.0 {
                0.0
            } else if straight && snap {
                (b.widths[i] * k + 0.01).floor().max(1.0)
            } else {
                b.widths[i] * k
            }
        });
        let inner = outer.inset(w[0], w[1], w[2], w[3]);
        // Sides that look the same are painted together, so no seams show between them.
        let mut done = [false; 4];
        for i in 0..4 {
            if done[i] || w[i] == 0.0 {
                continue;
            }
            let mut sides = [false; 4];
            for j in i..4 {
                let same = b.colors[j] == b.colors[i] && b.styles[j] == b.styles[i];
                if !done[j] && w[j] > 0.0 && same {
                    sides[j] = true;
                    done[j] = true;
                }
            }
            if b.colors[i].a == 0 {
                continue;
            }
            // The empty sides of a turned box would show a faint line.
            let all = (0..4).all(|j| sides[j] || w[j] == 0.0 && (straight || !outer.is_rect()));
            self.border_sides(&outer, &inner, &w, sides, all, b.styles[i], b.colors[i], bounds, ctm, straight);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn border_sides(
        &mut self,
        outer: &RRect,
        inner: &RRect,
        w: &[f32; 4],
        sides: [bool; 4],
        all: bool,
        style: BorderStyle,
        color: Color,
        bounds: &IRect,
        ctm: &Affine,
        straight: bool,
    ) {
        let m = if straight { Affine::IDENTITY } else { *ctm };
        // Restrict painting to the corner-to-corner region of the chosen sides.
        let pushed = !all;
        if pushed {
            let c = self.clips[self.clips.len() - 1].add(
                &ClipShape::Path(Arc::new(side_region(outer, w, sides)), FillRule::NonZero),
                &m,
                false,
            );
            self.clips.push(c);
        }
        let ring = |this: &mut Self, o: &RRect, i: &RRect, c: Color| {
            let sh = Shader::Solid(c.premul());
            if straight {
                this.with_blit(bounds, &sh, |b| {
                    let clip = b.clip.rect;
                    fill_ring(o, i, &clip, b)
                });
            } else {
                let mut e = Edges::default();
                e.add_path(&rrect_path(o), &m);
                if !i.rect.is_empty() {
                    e.add_path(&rrect_path(i), &m);
                }
                this.with_blit(bounds, &sh, |b| e.fill(b.clip.rect, FillRule::EvenOdd, b));
            }
        };
        let part = |f: f32| outer.inset(w[0] * f, w[1] * f, w[2] * f, w[3] * f);
        let max_w = w.iter().copied().fold(0.0, f32::max);
        match style {
            BorderStyle::Double if max_w >= 3.0 => {
                let r = |v: f32| if straight { v.round().max(1.0) } else { v };
                let t = w.map(|v| if v > 0.0 { r(v / 3.0) } else { 0.0 });
                let a = outer.inset(t[0], t[1], t[2], t[3]);
                let b = outer.inset(w[0] - t[0], w[1] - t[1], w[2] - t[2], w[3] - t[3]);
                ring(self, outer, &a, color);
                ring(self, &b, inner, color);
            }
            BorderStyle::Groove | BorderStyle::Ridge | BorderStyle::Inset | BorderStyle::Outset => {
                let (color, dark) = relief(color);
                let mid = part(0.5);
                let top_dark = matches!(style, BorderStyle::Groove | BorderStyle::Inset);
                for (region, first) in [([true, false, false, true], true), ([false, true, true, false], false)] {
                    let sel: [bool; 4] = std::array::from_fn(|i| region[i] && sides[i]);
                    if !sel.contains(&true) {
                        continue;
                    }
                    let shape = ClipShape::Path(Arc::new(side_region(outer, w, sel)), FillRule::NonZero);
                    let c = self.clips[self.clips.len() - 1].add(&shape, &m, false);
                    self.clips.push(c);
                    let (x, y) = if first == top_dark { (dark, color) } else { (color, dark) };
                    if matches!(style, BorderStyle::Groove | BorderStyle::Ridge) {
                        ring(self, outer, &mid, x);
                        ring(self, &mid, inner, y);
                    } else {
                        ring(self, outer, inner, x);
                    }
                    self.clips.pop();
                }
            }
            BorderStyle::Dashed | BorderStyle::Dotted => {
                // Keep dashes inside the ring, then stroke along its middle.
                let mid = part(0.5);
                let sh = Shader::Solid(color.premul());
                let uniform = all && w.iter().all(|v| *v == w[0]) && !outer.is_rect();
                let mut strokes: Vec<(Path, f32, f32)> = Vec::new();
                if uniform {
                    let p = rrect_path(&mid);
                    let len = path_length(&p);
                    strokes.push((p, w[0], len));
                } else {
                    let r = &mid.rect;
                    let o = &outer.rect;
                    let lines = [
                        (pt(o.x, r.y), pt(o.right(), r.y)),
                        (pt(r.right(), o.y), pt(r.right(), o.bottom())),
                        (pt(o.x, r.bottom()), pt(o.right(), r.bottom())),
                        (pt(r.x, o.y), pt(r.x, o.bottom())),
                    ];
                    for (i, (a, b)) in lines.into_iter().enumerate() {
                        if sides[i] {
                            let mut p = PathBuilder::new();
                            p.move_to(a.x, a.y);
                            p.line_to(b.x, b.y);
                            if let Some(p) = p.finish() {
                                strokes.push((p, w[i], (b.x - a.x) + (b.y - a.y)));
                            }
                        }
                    }
                }
                for (path, w, len) in strokes {
                    let s = dash_stroke(style == BorderStyle::Dotted, w, len, uniform);
                    // Open lines start half a dot in, so that round dots stay whole.
                    if let Some(p) = stroke_path(&path, &s, 1.0) {
                        let mut e = Edges::default();
                        e.add_path(&p, &m);
                        self.with_blit(bounds, &sh, |b| e.fill(b.clip.rect, FillRule::NonZero, b));
                    }
                }
            }
            BorderStyle::None => {}
            _ => ring(self, outer, inner, color),
        }
        if pushed {
            self.clips.pop();
        }
    }
}

/// Dash pattern that fits a whole number of dashes into `len`.
pub fn dash_stroke(dotted: bool, w: f32, len: f32, closed: bool) -> Stroke {
    let mut s = Stroke { width: w, ..Default::default() };
    let round = dotted && w > 1.5;
    let (on, off) = if dotted { (w, w) } else if w >= 3.0 { (w * 2.0, w) } else { (w * 3.0, w * 2.0) };
    // Closed: n*(on+off) = len. Open: n*(on+off) - off = len.
    let total = if closed { len } else { len + off };
    let n = (total / (on + off)).round().max(1.0);
    let off = (total / n - on).max(0.01);
    if round {
        s.line_cap = LineCap::Round;
        s.dash = StrokeDash::new(vec![0.01, on + off - 0.01], if closed { 0.0 } else { -on * 0.5 });
    } else {
        s.dash = StrokeDash::new(vec![on, off], 0.0);
    }
    s
}

pub(crate) fn stroke_path(path: &Path, stroke: &Stroke, scale: f32) -> Option<Path> {
    if stroke.width <= 0.0 {
        return None;
    }
    match &stroke.dash {
        Some(d) => path.dash(d, scale)?.stroke(stroke, scale),
        None => path.stroke(stroke, scale),
    }
}

pub(crate) fn path_length(p: &Path) -> f32 {
    use tiny_skia_path::PathSegment as S;
    let mut cur = tiny_skia_path::Point::zero();
    let mut start = cur;
    let mut len = 0.0;
    for s in p.segments() {
        let n = match s {
            S::MoveTo(p) => {
                start = p;
                cur = p;
                continue;
            }
            S::LineTo(p) => p,
            S::Close => start,
            S::QuadTo(c, p) => {
                let prev = cur;
                let mut a = cur;
                for i in 1..=16 {
                    let t = i as f32 / 16.0;
                    let u = 1.0 - t;
                    let b = tiny_skia_path::Point::from_xy(
                        u * u * prev.x + 2.0 * u * t * c.x + t * t * p.x,
                        u * u * prev.y + 2.0 * u * t * c.y + t * t * p.y,
                    );
                    len += (b.x - a.x).hypot(b.y - a.y);
                    a = b;
                }
                cur = p;
                continue;
            }
            S::CubicTo(c, d, p) => {
                let prev = cur;
                let mut a = cur;
                for i in 1..=16 {
                    let t = i as f32 / 16.0;
                    let u = 1.0 - t;
                    let f = |p0: f32, p1: f32, p2: f32, p3: f32| {
                        u * u * u * p0 + 3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t * p3
                    };
                    let b = tiny_skia_path::Point::from_xy(f(prev.x, c.x, d.x, p.x), f(prev.y, c.y, d.y, p.y));
                    len += (b.x - a.x).hypot(b.y - a.y);
                    a = b;
                }
                cur = p;
                continue;
            }
        };
        len += (n.x - cur.x).hypot(n.y - cur.y);
        cur = n;
    }
    len
}

/// The area belonging to the chosen border sides, split along the corner diagonals.
pub(crate) fn side_region(outer: &RRect, w: &[f32; 4], sides: [bool; 4]) -> Path {
    let r = &outer.rect;
    let rad = &outer.radii.0;
    let corners = [pt(r.x, r.y), pt(r.right(), r.y), pt(r.right(), r.bottom()), pt(r.x, r.bottom())];
    // Vector from each outer corner towards the inner one, long enough to pass the curve.
    let dirs = [(w[3], w[0]), (-w[1], w[0]), (-w[1], -w[2]), (w[3], -w[2])];
    let ends: [_; 4] = std::array::from_fn(|i| {
        let (dx, dy) = dirs[i];
        let mut k = 1.0f32;
        if dx != 0.0 {
            k = k.max(rad[i].0 / dx.abs());
        }
        if dy != 0.0 {
            k = k.max(rad[i].1 / dy.abs());
        }
        // Stay within the box's own half.
        if dx != 0.0 {
            k = k.min((r.w * 0.5 / dx.abs()).max(1.0));
        }
        if dy != 0.0 {
            k = k.min((r.h * 0.5 / dy.abs()).max(1.0));
        }
        pt(corners[i].x + dx * k, corners[i].y + dy * k)
    });
    let mut p = PathBuilder::new();
    for i in 0..4 {
        if sides[i] {
            let j = (i + 1) % 4;
            p.move_to(corners[i].x, corners[i].y);
            p.line_to(corners[j].x, corners[j].y);
            p.line_to(ends[j].x, ends[j].y);
            p.line_to(ends[i].x, ends[i].y);
            p.close();
        }
    }
    p.finish().unwrap_or_else(|| rrect_path(outer))
}

/// Coverage as if blended with a gamma of 1.2 against the opposite color, plus a little contrast for dark text.
/// This is what Chromium does on Linux, so text gets the same weight.
fn contrast_lut(c: &Color) -> &'static [u8; 256] {
    const GAMMA: f32 = 1.2;
    const CONTRAST: f32 = 0.2;
    static LUTS: LazyLock<[[u8; 256]; 8]> = LazyLock::new(|| {
        std::array::from_fn(|l| {
            let src = l as f32 / 7.0;
            let dst = 1.0 - src;
            let (ls, ld) = (src.powf(GAMMA), dst.powf(GAMMA));
            std::array::from_fn(|i| {
                let a = i as f32 / 255.0;
                let a = a + (1.0 - a) * a * CONTRAST * ld;
                let out = (ls * a + ld * (1.0 - a)).powf(1.0 / GAMMA);
                (((out - dst) / (src - dst)).clamp(0.0, 1.0) * 255.0 + 0.5) as u8
            })
        })
    });
    let l = c.luminance();
    // Mid tones count as dark.
    &LUTS[((l * l * 8.0) as usize).min(7)]
}

struct MaxMask<'a>(&'a mut Mask);

impl Sink for MaxMask<'_> {
    fn cov(&mut self, y: i32, x: i32, cov: &[u8]) {
        let r = self.0.rect;
        if y < r.y0 || y >= r.y1 {
            return;
        }
        let row = (y - r.y0) as usize * r.w() as usize;
        for (k, &c) in (x..).zip(cov) {
            if k >= r.x0 && k < r.x1 {
                let d = &mut self.0.data[row + (k - r.x0) as usize];
                *d = (*d).max(c);
            }
        }
    }
    fn solid(&mut self, y: i32, x0: i32, x1: i32, alpha: u8) {
        self.cov(y, x0, &vec![alpha; (x1 - x0).max(0) as usize]);
    }
}

trait GlyphSink: Sink {
    fn image(&mut self, _: &Arc<crate::image::Image>, _: IRect, _alpha: f32) {}
    fn sink(&mut self) -> &mut dyn Sink;
}

impl GlyphSink for MaxMask<'_> {
    fn image(&mut self, img: &Arc<crate::image::Image>, r: IRect, _: f32) {
        for (y, row) in (r.y0..).zip(img.data.chunks_exact(img.w as usize)) {
            let cov: Vec<u8> = row.iter().map(|p| (p >> 24) as u8).collect();
            self.cov(y, r.x0, &cov);
        }
    }
    fn sink(&mut self) -> &mut dyn Sink {
        self
    }
}

impl GlyphSink for Blit<'_> {
    fn image(&mut self, img: &Arc<crate::image::Image>, r: IRect, alpha: f32) {
        let sh = Shader::image(img, &Affine::translate(r.x0 as f32, r.y0 as f32), (false, false), true, false, alpha);
        let mut b = Blit::new(self.px, self.rect, self.clip, &r, &sh, self.mode);
        (r.y0..r.y1).for_each(|y| b.solid(y, r.x0, r.x1, 255));
    }
    fn sink(&mut self) -> &mut dyn Sink {
        self
    }
}

fn draw_glyphs<S: GlyphSink>(
    run: &GlyphRun,
    x: f32,
    y: f32,
    ctm: &Affine,
    clip: &Clip,
    sink: &mut S,
    look: Option<(&[u8; 256], f32)>,
) {
    let uniform = ctm.is_scale_translate() && (ctm.a - ctm.d).abs() < 1e-4;
    let ppem = run.size * ctm.a;
    if !uniform || (ppem > MAX_CACHED_PPEM && !run.font.is_color()) {
        // Transformed or huge text goes through the path rasterizer.
        let k = ctm.mean_scale();
        let size = (run.size * k).clamp(1.0, 2000.0);
        let inv = run.size / size;
        for g in &run.glyphs {
            if let Some(p) = run.font.glyph_path(g.id, size) {
                let m = ctm.then(&Affine::translate(x + g.x, y + g.y)).then(&Affine::scale(inv, inv));
                let mut e = Edges::default();
                e.add_path(&p, &m);
                e.fill(clip.rect, FillRule::NonZero, sink.sink());
            }
        }
        return;
    }
    // Quantizing the size keeps zoom animations from flooding the glyph cache.
    let ppem = (ppem * 16.0).round() / 16.0;
    let mut buf = Vec::new();
    for g in &run.glyphs {
        let p = ctm.apply(x + g.x, y + g.y);
        let q = (p.x * SUBPIXEL + 0.5).floor();
        let ix = (q / SUBPIXEL).floor();
        let sub = (q - ix * SUBPIXEL) as u8;
        let (ix, iy) = (ix as i32, (p.y + 0.5).floor() as i32);
        // Skip glyphs that are certainly off to the side before touching the cache.
        let reach = ppem as i32 * 3 + 2;
        if ix + reach < clip.rect.x0 || ix - reach > clip.rect.x1 || iy + reach < clip.rect.y0 || iy - reach > clip.rect.y1 {
            continue;
        }
        let Some(img) = run.font.glyph(g.id, ppem, sub) else { continue };
        let r = IRect::new(ix + img.left, iy + img.top, ix + img.left + img.w, iy + img.top + img.h);
        if !r.intersects(&clip.rect) {
            continue;
        }
        match &img.data {
            GlyphData::Mask(m) => {
                for (y, row) in (r.y0..r.y1).zip(m.chunks_exact(img.w as usize)) {
                    if y < clip.rect.y0 || y >= clip.rect.y1 {
                        continue;
                    }
                    match look {
                        Some((lut, _)) => {
                            buf.clear();
                            buf.extend(row.iter().map(|&c| lut[c as usize]));
                            sink.cov(y, r.x0, &buf);
                        }
                        None => sink.cov(y, r.x0, row),
                    }
                }
            }
            GlyphData::Color(i) => sink.image(i, r, look.map_or(1.0, |l| l.1)),
        }
    }
}

#[derive(PartialEq, Eq, Hash)]
struct ShadowKey {
    radii: [u32; 8],
    sigma: u32,
    w: i32,
    h: i32,
}

type ShadowCache = Mutex<HashMap<ShadowKey, Arc<Mask>, crate::font::FastHash>>;

/// A blurred rounded rect, stored at the smallest size whose middle can be stretched.
struct NinePatch {
    mask: Arc<Mask>,
    /// Device rect the mask covers when stretched.
    rect: IRect,
    /// Fixed margins; the rest repeats one row or column. Left, top, right, bottom.
    fixed: [i32; 4],
}

impl NinePatch {
    fn new(shape: &RRect, sigma: f32) -> Self {
        // Bounds the size of the mask.
        let shape = &RRect { radii: Radii(shape.radii.0.map(|r| (r.0.min(1024.0), r.1.min(1024.0)))), ..*shape };
        static CACHE: LazyLock<ShadowCache> = LazyLock::new(Default::default);
        let r = snap_rect(&shape.rect, true);
        let e = blur::extent(sigma);
        let c = shape.radii.0;
        let up = |a: f32, b: f32| a.max(b).ceil() as i32;
        let fixed = [
            up(c[0].0, c[3].0) + 2 * e,
            up(c[0].1, c[1].1) + 2 * e,
            up(c[1].0, c[2].0) + 2 * e,
            up(c[2].1, c[3].1) + 2 * e,
        ];
        // Inner size once stretched parts are removed.
        let w = r.w().min(fixed[0] + fixed[2] - 2 * e + 1);
        let h = r.h().min(fixed[1] + fixed[3] - 2 * e + 1);
        let sigma = (sigma * 8.0).round() / 8.0;
        let mut radii = [0; 8];
        for (i, c) in c.iter().enumerate() {
            radii[i * 2] = c.0.to_bits();
            radii[i * 2 + 1] = c.1.to_bits();
        }
        let key = ShadowKey { radii, sigma: sigma.to_bits(), w, h };
        let hit = CACHE.lock().unwrap().get(&key).cloned();
        let mask = hit.unwrap_or_else(|| {
            let rect = IRect::new(0, 0, w + 2 * e, h + 2 * e);
            let mut m = Mask::new(rect);
            let inner = Rect::new(e as f32, e as f32, w as f32, h as f32);
            fill_rrect(&RRect { rect: inner, radii: shape.radii }, &rect, &mut m);
            blur::blur_mask(&mut m.data, rect.w() as usize, sigma);
            let m = Arc::new(m);
            let mut cache = CACHE.lock().unwrap();
            if cache.len() > 256 {
                cache.clear();
            }
            cache.insert(key, m.clone());
            m
        });
        Self { mask, rect: r.outset(e), fixed }
    }

    /// Maps a device coordinate offset to a mask coordinate, given both lengths.
    fn map(p: i32, len: i32, mask_len: i32, start: i32) -> i32 {
        if len == mask_len || p < start {
            p
        } else if p >= len - (mask_len - start - 1) {
            p - (len - mask_len)
        } else {
            start
        }
    }

    fn row(&self, y: i32) -> &[u8] {
        let my = Self::map(y - self.rect.y0, self.rect.h(), self.mask.rect.h(), self.fixed[1]);
        self.mask.row(my)
    }
}

fn blurred_rrect(shape: &RRect, sigma: f32, clip: &IRect, sink: &mut dyn Sink) {
    let np = NinePatch::new(shape, sigma);
    let r = np.rect.intersect(clip);
    let (mw, w) = (np.mask.rect.w(), np.rect.w());
    for y in r.y0..r.y1 {
        let row = np.row(y);
        let emit = |sink: &mut dyn Sink, x: i32, c: &[u8]| {
            let a = (r.x0 - x).clamp(0, c.len() as i32) as usize;
            let b = (r.x1 - x).clamp(0, c.len() as i32) as usize;
            if a < b {
                sink.cov(y, x + a as i32, &c[a..b]);
            }
        };
        if mw == w {
            emit(sink, np.rect.x0, row);
            continue;
        }
        let l = np.fixed[0] as usize;
        emit(sink, np.rect.x0, &row[..l]);
        let right = &row[l + 1..];
        let rx = np.rect.x1 - right.len() as i32;
        emit(sink, rx, right);
        let (a, b) = ((np.rect.x0 + l as i32).max(r.x0), rx.min(r.x1));
        if a < b {
            sink.solid(y, a, b, row[l]);
        }
    }
}

fn inset_shadow(own: &RRect, hole: &RRect, sigma: f32, b: &mut Blit) {
    let r = own.rect.round_out().intersect(&b.clip.rect);
    let np = (sigma >= 0.1 && !hole.rect.is_empty()).then(|| NinePatch::new(hole, sigma));
    let (mut o, mut h) = (RRow::default(), RRow::default());
    let mut buf = vec![0u8; r.w().max(0) as usize];
    for y in r.y0..r.y1 {
        if !rrect_row(own, y, &mut o) {
            continue;
        }
        match &np {
            Some(np) if y >= np.rect.y0 && y < np.rect.y1 => {
                let row = np.row(y);
                for (x, c) in (r.x0..).zip(buf.iter_mut()) {
                    let p = x - np.rect.x0;
                    let v = if p < 0 || p >= np.rect.w() {
                        0
                    } else {
                        row[NinePatch::map(p, np.rect.w(), np.mask.rect.w(), np.fixed[0]) as usize]
                    };
                    *c = 255 - v;
                }
            }
            Some(_) => buf.fill(255),
            None => {
                let some = !hole.rect.is_empty() && rrect_row(hole, y, &mut h);
                for (x, c) in (r.x0..).zip(buf.iter_mut()) {
                    *c = if some { 255 - h.at(x) } else { 255 };
                }
            }
        }
        for (x, c) in (r.x0..).zip(buf.iter_mut()) {
            *c = pixel::mul255(*c as u32, o.at(x) as u32) as u8;
        }
        b.cov(y, r.x0, &buf);
    }
}

/// Light and dark edge colors for relief borders, computed as Chrome does.
fn relief(c: Color) -> (Color, Color) {
    let max = c.r.max(c.g).max(c.b) as f32 / 255.0;
    let scale = |k: f32| {
        let f = |v: u8| (v as f32 * k + 0.5) as u8;
        Color::rgba(f(c.r), f(c.g), f(c.b), c.a)
    };
    let dark = if max >= 1.0 && c.r == c.g && c.g == c.b { Color::rgba(84, 84, 84, c.a) } else { scale(((max - 0.33) / max.max(0.01)).max(0.0)) };
    let light = if max == 0.0 { Color::rgba(84, 84, 84, c.a) } else { scale((max + 0.33).min(1.0) / max) };
    let lin = |v: u8| ((v as f32 / 255.0 + 0.055) / 1.055).powf(2.4);
    let lum = |c: Color| 0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b);
    (if (lum(c) + 0.05) / (lum(dark) + 0.05) < 1.75 { light } else { c }, dark)
}
