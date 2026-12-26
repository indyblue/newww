//! Display lists as PDF pages. Shapes, solid borders and text stay vectors; whatever PDF has no simple
//! counterpart for (blurred shadows, gradients, filters, masks, color glyphs) becomes a picture.

use crate::display::{Border, BorderStyle, ClipShape, Cmd, DisplayList, Layer, Prepared};
use crate::font::Font;
use crate::geom::{Affine, Color, IRect, RRect, Rect};
use crate::image::Image;
use crate::paint::Brush;
use crate::pixel::{BlendMode, unpremul};
use crate::raster::FillRule;
use crate::render::{Canvas, render, rrect_path, side_region, stroke_path};
use crate::text::GlyphRun;
use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;
use tiny_skia_path::{Path, PathSegment, Point};

/// Points per CSS pixel.
const PT: f32 = 0.75;
/// Pixels per CSS pixel in the parts that become pictures.
const DENSITY: f32 = 2.0;
/// Glyph space units per em.
const EM: f32 = 1000.0;

/// Lengths are CSS pixels on paper.
#[derive(Clone, Debug)]
pub struct PdfOptions {
    pub width: f32,
    pub height: f32,
    /// Top, right, bottom, left.
    pub margins: [f32; 4],
    /// Those of the first page, if they differ. Its content is as wide as that of the others.
    pub first_margins: Option<[f32; 4]>,
    pub scale: f32,
    pub title: String,
    /// Pages to keep, counted from 1; empty for all.
    pub pages: Vec<(usize, usize)>,
}

impl Default for PdfOptions {
    fn default() -> Self {
        // US Letter with margins of 1 cm.
        Self { width: 816.0, height: 1056.0, margins: [37.8; 4], first_margins: None, scale: 1.0, title: String::new(), pages: vec![] }
    }
}

impl PdfOptions {
    /// The size of the area content can use, in the content's own pixels.
    pub fn content_size(&self) -> (f32, f32) {
        self.size_within(self.margins)
    }
    fn size_within(&self, [t, r, b, l]: [f32; 4]) -> (f32, f32) {
        (((self.width - l - r) / self.scale).max(1.0), ((self.height - t - b) / self.scale).max(1.0))
    }
}

/// Where pages may end, in the content's pixels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageBreaks {
    /// New pages start here.
    pub forced: Vec<f32>,
    /// Ranges to keep on one page if they fit.
    pub whole: Vec<(f32, f32)>,
}

/// `content` is the size of what `list` paints. Content that is too wide is shrunk to fit.
pub fn to_pdf(list: &DisplayList, content: (f32, f32), breaks: &PageBreaks, links: &[(Rect, String)], options: &PdfOptions) -> Vec<u8> {
    let (wide, high) = options.content_size();
    let fit = (wide / content.0.max(1.0)).min(1.0);
    let first = options.first_margins.unwrap_or(options.margins);
    let (scale, high, first_high) = (options.scale * fit * PT, high / fit, options.size_within(first).1 / fit);
    let prep = list.prepare(&Affine::IDENTITY);
    let mut pdf = Pdf { list, prep, objects: vec![vec![]; 4], fonts: HashMap::new(), images: HashMap::new(), alphas: vec![], xobjects: vec![], type3: vec![], page: Rect::default() };
    let mut pages = Vec::new();
    for (i, (y0, y1)) in split(list, &pdf.prep, breaks, content.1, high, first_high).into_iter().enumerate() {
        if !options.pages.is_empty() && !options.pages.iter().any(|(a, b)| (*a..=*b).contains(&(i + 1))) {
            continue;
        }
        pdf.page = Rect::from_edges(0.0, y0, content.0.max(wide / fit), y1);
        let margins = if i == 0 { first } else { options.margins };
        let m = Affine::new(scale, 0.0, 0.0, -scale, margins[3] * PT, (options.height - margins[0]) * PT + y0 * scale);
        let mut out = Out::default();
        out.matrix(&m);
        out.rect(&pdf.page);
        out.op("W n");
        pdf.range(0..list.len(), Affine::IDENTITY, &mut out);
        let stream = pdf.stream("", &out.buf);
        let mut notes = String::new();
        for (r, url) in links.iter().filter(|(r, _)| r.y < y1 && r.bottom() > y0) {
            let r = m.map_rect(&Rect::from_edges(r.x, r.y.max(y0), r.right(), r.bottom().min(y1)));
            let url: String = url.bytes().map(|b| if b.is_ascii_graphic() && !b"()\\<>".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
            notes += &format!("<</Type/Annot/Subtype/Link/Border[0 0 0]/Rect[{:.2} {:.2} {:.2} {:.2}]/A<</S/URI/URI({url})>>>>", r.x, r.y, r.right(), r.bottom());
        }
        let (w, h) = (options.width * PT, options.height * PT);
        pages.push(pdf.add(format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 {w:.2} {h:.2}]/Resources 3 0 R/Contents {stream} 0 R/Annots[{notes}]>>")));
    }
    pdf.finish(&pages, &options.title)
}

/// Where each page starts and ends. Lines of text, pictures and small boxes stay whole. The first
/// page may be of another height than the others.
fn split(list: &DisplayList, prep: &Prepared, breaks: &PageBreaks, height: f32, page: f32, first: f32) -> Vec<(f32, f32)> {
    let asked: Vec<(f32, f32)> = breaks.whole.iter().copied().filter(|(a, b)| b - a <= page).collect();
    let mut whole = asked.clone();
    for (c, b) in list.cmds.iter().zip(&prep.bounds) {
        let limit = match c {
            Cmd::Text { .. } | Cmd::Image { .. } => page,
            Cmd::Rect { .. } | Cmd::RRect { .. } | Cmd::Border(_) | Cmd::Fill { .. } => page * 0.25,
            _ => continue,
        };
        let (y0, y1) = (b.y0 as f32, b.y1 as f32);
        if y1 > y0 && y1 - y0 < limit {
            whole.push((y0, y1));
        }
    }
    // Moving above one box can land inside another.
    let above = |mut cut: f32, whole: &[(f32, f32)]| {
        while let Some(top) = whole.iter().filter(|(a, b)| *a < cut && *b > cut).map(|s| s.0).reduce(f32::min) {
            cut = top;
        }
        cut
    };
    let mut out = Vec::new();
    let mut y = 0.0;
    loop {
        let page = if out.is_empty() { first } else { page };
        let forced = breaks.forced.iter().copied().filter(|f| *f > y + 1.0 && *f < height - 0.5).reduce(f32::min);
        let end = forced.unwrap_or(height.max(y + 1.0));
        let cut = if end - y <= page + 0.5 {
            end
        } else {
            // What the author wants whole may leave most of a page empty, other things may not.
            let fallback = Some(above(y + page, &asked)).filter(|c| *c > y + 1.0).unwrap_or(y + page);
            Some(above(fallback, &whole)).filter(|c| *c > y + page * 0.25).unwrap_or(fallback)
        };
        out.push((y, cut));
        y = cut;
        if y >= end && forced.is_none() {
            return out;
        }
    }
}

/// A content stream.
#[derive(Default)]
struct Out {
    buf: Vec<u8>,
    color: Option<[u8; 3]>,
    alpha: Option<u8>,
    saved: Vec<(Option<[u8; 3]>, Option<u8>)>,
}

impl Out {
    fn num(&mut self, v: f32, digits: usize) {
        let s = format!("{:.*}", digits, if v.is_finite() { v } else { 0.0 });
        let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.') } else { &s };
        self.buf.extend_from_slice(if s == "-0" { b"0" } else { s.as_bytes() });
        self.buf.push(b' ');
    }
    fn op(&mut self, s: &str) {
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(b'\n');
    }
    fn matrix(&mut self, m: &Affine) {
        for v in [m.a, m.b, m.c, m.d, m.e, m.f] {
            self.num(v, 6);
        }
        self.op("cm");
    }
    fn save(&mut self) {
        self.saved.push((self.color, self.alpha));
        self.op("q");
    }
    fn restore(&mut self) {
        if let Some((color, alpha)) = self.saved.pop() {
            (self.color, self.alpha) = (color, alpha);
            self.op("Q");
        }
    }
    fn rect(&mut self, r: &Rect) {
        for v in [r.x, r.y, r.w, r.h] {
            self.num(v, 3);
        }
        self.op("re");
    }
    fn path(&mut self, p: &Path) {
        let mut at = Point::zero();
        let put = |o: &mut Out, points: &[Point], op: &str| {
            for p in points {
                o.num(p.x, 3);
                o.num(p.y, 3);
            }
            o.op(op);
        };
        for s in p.segments() {
            match s {
                PathSegment::MoveTo(a) => put(self, &[a], "m"),
                PathSegment::LineTo(a) => put(self, &[a], "l"),
                PathSegment::QuadTo(c, b) => {
                    let mix = |p: Point| Point::from_xy(p.x + (c.x - p.x) * 2.0 / 3.0, p.y + (c.y - p.y) * 2.0 / 3.0);
                    put(self, &[mix(at), mix(b), b], "c");
                }
                PathSegment::CubicTo(a, b, c) => put(self, &[a, b, c], "c"),
                PathSegment::Close => put(self, &[], "h"),
            }
            if let PathSegment::MoveTo(p) | PathSegment::LineTo(p) | PathSegment::QuadTo(_, p) | PathSegment::CubicTo(_, _, p) = s {
                at = p;
            }
        }
    }
    fn rrect(&mut self, r: &RRect) {
        if r.is_rect() { self.rect(&r.rect) } else { self.path(&rrect_path(r)) }
    }
}

/// Up to 256 glyphs of a font, drawn by content streams of their own.
struct Type3 {
    font: Arc<Font>,
    /// Glyph and advance in glyph space, by character code.
    glyphs: Vec<(u32, f32)>,
}

struct Pdf<'a> {
    list: &'a DisplayList,
    prep: Prepared,
    /// Bodies by number, from 1: catalog, page tree, resources, information.
    objects: Vec<Vec<u8>>,
    /// (font, glyph) to a `type3` index and a code. Also the font's last chunk, as glyph `u32::MAX`.
    fonts: HashMap<(u32, u32), (usize, u8)>,
    type3: Vec<Type3>,
    images: HashMap<(u64, u32, u32), usize>,
    /// (alpha, blend mode), by the number in the name.
    alphas: Vec<(u8, &'static str)>,
    /// Object numbers, by the number in the name.
    xobjects: Vec<usize>,
    page: Rect,
}

impl Pdf<'_> {
    fn add(&mut self, body: impl Into<Vec<u8>>) -> usize {
        self.objects.push(body.into());
        self.objects.len()
    }

    fn stream(&mut self, dict: &str, data: &[u8]) -> usize {
        let data = miniz_oxide::deflate::compress_to_vec_zlib(data, 6);
        let mut b = format!("<<{dict}/Filter/FlateDecode/Length {}>>stream\n", data.len()).into_bytes();
        b.extend_from_slice(&data);
        b.extend_from_slice(b"\nendstream");
        self.add(b)
    }

    fn state(&mut self, alpha: u8, blend: &'static str, out: &mut Out) {
        let i = self.alphas.iter().position(|a| *a == (alpha, blend)).unwrap_or_else(|| {
            self.alphas.push((alpha, blend));
            self.alphas.len() - 1
        });
        out.op(&format!("/G{i} gs"));
    }

    fn color(&mut self, c: &Color, out: &mut Out) {
        if out.color.replace([c.r, c.g, c.b]) != Some([c.r, c.g, c.b]) {
            for v in [c.r, c.g, c.b] {
                out.num(v as f32 / 255.0, 3);
            }
            out.op("rg");
        }
        self.alpha(c.a, out);
    }

    fn alpha(&mut self, a: u8, out: &mut Out) {
        // Opaque is where every page starts.
        if out.alpha.replace(a).unwrap_or(255) != a {
            self.state(a, "Normal", out);
        }
    }

    fn range(&mut self, range: std::ops::Range<usize>, ctm: Affine, out: &mut Out) {
        let list = self.list;
        let page = self.page.round_out();
        let mut ctm = vec![ctm];
        let mut i = range.start;
        while i < range.end {
            let c = &list.cmds[i];
            let now = ctm[ctm.len() - 1];
            let bounds = self.prep.bounds[i].intersect(&page);
            let pop = (self.prep.pop[i] as usize).max(i);
            let push = matches!(c, Cmd::PushTransform(_) | Cmd::PushClip(_) | Cmd::PushLayer(_));
            match c {
                Cmd::PopTransform | Cmd::PopClip | Cmd::PopLayer => {
                    if ctm.len() > 1 {
                        ctm.pop();
                        out.restore();
                    }
                }
                _ if bounds.is_empty() => {
                    if push {
                        i = pop;
                    }
                }
                Cmd::PushTransform(t) => {
                    out.save();
                    out.matrix(t);
                    ctm.push(now.then(t));
                }
                Cmd::PushClip(s) => {
                    out.save();
                    match s {
                        ClipShape::Rect(r) => out.rect(r),
                        ClipShape::RRect(r) => out.rrect(r),
                        ClipShape::Path(p, _) => out.path(p),
                    }
                    out.op(if matches!(s, ClipShape::Path(_, FillRule::EvenOdd)) { "W* n" } else { "W n" });
                    ctm.push(now);
                }
                Cmd::PushLayer(l) => match blend_name(l.blend).filter(|_| l.filters.is_empty() && l.mask.is_empty()) {
                    Some("Normal") if l.opacity >= 1.0 => {
                        out.save();
                        ctm.push(now);
                    }
                    Some(blend) => {
                        self.group(i + 1..pop.min(range.end), now, l, blend, bounds, out);
                        i = pop;
                    }
                    None => {
                        self.picture(i..(pop + 1).min(list.len()), now, bounds, out);
                        i = pop;
                    }
                },
                _ => {
                    if !self.vector(c, &now, out) {
                        self.picture(i..i + 1, now, bounds, out);
                    }
                }
            }
            i += 1;
        }
        for _ in 1..ctm.len() {
            out.restore();
        }
    }

    /// Draws one command, or says that it cannot.
    fn vector(&mut self, c: &Cmd, ctm: &Affine, out: &mut Out) -> bool {
        let solid = |b: &Brush| if let Brush::Solid(c) = b { Some(*c) } else { None };
        match c {
            Cmd::Rect { rect, brush } => {
                let Some(c) = solid(brush) else { return false };
                self.color(&c, out);
                out.rect(rect);
                out.op("f");
            }
            Cmd::RRect { rrect, brush } => {
                let Some(c) = solid(brush) else { return false };
                self.color(&c, out);
                out.rrect(rrect);
                out.op("f");
            }
            Cmd::Fill { path, rule, brush } => {
                let Some(c) = solid(brush) else { return false };
                self.color(&c, out);
                out.path(path);
                out.op(if *rule == FillRule::EvenOdd { "f*" } else { "f" });
            }
            Cmd::Stroke { path, stroke, brush } => {
                let Some(c) = solid(brush) else { return false };
                if let Some(p) = stroke_path(path, stroke, ctm.mean_scale() * 4.0) {
                    self.color(&c, out);
                    out.path(&p);
                    out.op("f");
                }
            }
            // A ring around the box, as focus outlines are drawn.
            Cmd::Shadow(s) if s.blur == 0.0 && !s.inset && s.dx == 0.0 && s.dy == 0.0 && s.spread >= 0.0 => {
                let d = s.spread;
                let grown = RRect::new(s.shape.rect.inflate(d, d), crate::geom::Radii(s.shape.radii.0.map(|(x, y)| if x > 0.0 { (x + d, y + d) } else { (x, y) })));
                self.color(&s.color, out);
                out.rrect(&grown);
                out.rrect(&s.shape);
                out.op("f*");
            }
            Cmd::Shadow(_) => return false,
            Cmd::Border(b) => return self.border(b, out),
            Cmd::Text { run, x, y, brush, blur } => {
                let Some(c) = solid(brush).filter(|_| *blur == 0.0 && !run.font.is_color()) else { return false };
                self.color(&c, out);
                self.text(run, *x, *y, out);
            }
            Cmd::Image { image, src, dst, nearest } => {
                self.alpha(255, out);
                let full = *src == Rect::new(0.0, 0.0, image.w as f32, image.h as f32);
                let (kx, ky) = (dst.w / src.w, dst.h / src.h);
                out.save();
                if !full {
                    out.rect(dst);
                    out.op("W n");
                }
                // No more pixels than paper can show.
                let s = ctm.mean_scale() * DENSITY;
                let (w, h) = ((image.w as f32 * kx * s).ceil() as u32, (image.h as f32 * ky * s).ceil() as u32);
                let small = if !nearest && w > 0 && h > 0 && w * 3 < image.w * 2 && h * 3 < image.h * 2 { image.resized(w, h) } else { image.clone() };
                let to = Rect::new(dst.x - src.x * kx, dst.y - src.y * ky, image.w as f32 * kx, image.h as f32 * ky);
                self.place(&small, (image.id, small.w, small.h), &to, out);
                out.restore();
            }
            _ => {}
        }
        true
    }

    fn border(&mut self, b: &Border, out: &mut Out) -> bool {
        let shown: [bool; 4] = std::array::from_fn(|i| b.widths[i] > 0.0 && b.colors[i].a > 0 && b.styles[i] != BorderStyle::None);
        if (0..4).any(|i| shown[i] && b.styles[i] != BorderStyle::Solid) {
            return false;
        }
        let w = &b.widths;
        let inner = b.outer.inset(w[0], w[1], w[2], w[3]);
        let mut done = [false; 4];
        for i in 0..4 {
            if !shown[i] || done[i] {
                continue;
            }
            let same: [bool; 4] = std::array::from_fn(|j| shown[j] && b.colors[j] == b.colors[i]);
            (i..4).for_each(|j| done[j] |= same[j]);
            self.color(&b.colors[i], out);
            // Some readers draw even the empty part of a ring, so sides without width are left out.
            if b.outer.is_rect() && same != [true; 4] {
                out.path(&side_region(&b.outer, w, same));
                out.op("f");
                continue;
            }
            // Sides without width have nothing to cut off.
            let all = (0..4).all(|j| same[j] || w[j] <= 0.0);
            if !all {
                out.save();
                out.path(&side_region(&b.outer, w, same));
                out.op("W n");
            }
            out.rrect(&b.outer);
            if !inner.rect.is_empty() {
                out.rrect(&inner);
            }
            out.op("f*");
            if !all {
                out.restore();
            }
        }
        true
    }

    fn text(&mut self, run: &GlyphRun, x: f32, y: f32, out: &mut Out) {
        out.op("BT");
        let (mut font, mut line) = (usize::MAX, f32::NAN);
        // Where the last glyph ended, when a string is open.
        let mut pen: Option<f32> = None;
        for g in &run.glyphs {
            let (f, code) = self.glyph(&run.font, g.id);
            if f != font || g.y != line {
                if pen.take().is_some() {
                    out.op(">]TJ");
                }
                if f != font {
                    out.buf.extend_from_slice(format!("/F{f} ").as_bytes());
                    out.num(run.size, 3);
                    out.op("Tf");
                }
                (font, line) = (f, g.y);
                // Glyphs are upright and everything else grows downwards.
                out.op("1 0 0 -1");
                out.num(x + g.x, 3);
                out.num(y + g.y, 3);
                out.op("Tm");
            }
            let at = match pen {
                None => {
                    out.buf.extend_from_slice(b"[<");
                    g.x
                }
                Some(at) => {
                    let gap = ((at - g.x) * EM / run.size).round();
                    if gap != 0.0 {
                        out.buf.push(b'>');
                        out.num(gap, 0);
                        out.buf.push(b'<');
                        at - gap * run.size / EM
                    } else {
                        at
                    }
                }
            };
            out.buf.extend_from_slice(format!("{code:02x}").as_bytes());
            pen = Some(at + self.type3[f].glyphs[code as usize].1 * run.size / EM);
        }
        if pen.is_some() {
            out.op(">]TJ");
        }
        out.op("ET");
    }

    fn glyph(&mut self, font: &Arc<Font>, id: u32) -> (usize, u8) {
        if let Some(g) = self.fonts.get(&(font.id, id)) {
            return *g;
        }
        let last = self.fonts.get(&(font.id, u32::MAX)).map(|l| l.0).filter(|&l| self.type3[l].glyphs.len() < 256);
        let f = last.unwrap_or_else(|| {
            self.type3.push(Type3 { font: font.clone(), glyphs: vec![] });
            self.type3.len() - 1
        });
        let glyphs = &mut self.type3[f].glyphs;
        glyphs.push((id, font.advance(id, EM).round()));
        let at = (f, (glyphs.len() - 1) as u8);
        self.fonts.insert((font.id, u32::MAX), at);
        self.fonts.insert((font.id, id), at);
        at
    }

    /// Content composited as one, with an opacity or a blend mode.
    fn group(&mut self, range: std::ops::Range<usize>, ctm: Affine, l: &Layer, blend: &'static str, bounds: IRect, out: &mut Out) {
        let Some(inv) = ctm.invert() else { return };
        let mut inner = Out::default();
        self.range(range, ctm, &mut inner);
        let b = inv.map_rect(&bounds.to_rect());
        let form = self.stream(
            &format!("/Type/XObject/Subtype/Form/BBox[{:.2} {:.2} {:.2} {:.2}]/Resources 3 0 R/Group<</S/Transparency>>", b.x, b.y, b.right(), b.bottom()),
            &inner.buf,
        );
        self.xobjects.push(form);
        out.save();
        self.state((l.opacity.clamp(0.0, 1.0) * 255.0).round() as u8, blend, out);
        out.op(&format!("/X{} Do", self.xobjects.len() - 1));
        out.restore();
    }

    /// Lets the renderer paint a range of commands, and shows the result.
    fn picture(&mut self, range: std::ops::Range<usize>, ctm: Affine, bounds: IRect, out: &mut Out) {
        let (Some(inv), Some(cmds)) = (ctm.invert(), self.list.cmds.get(range)) else { return };
        let mut list = DisplayList::new();
        list.push(Cmd::PushTransform(Affine::translate(-bounds.x0 as f32, -bounds.y0 as f32).then(&ctm)));
        list.cmds.extend_from_slice(cmds);
        list.push(Cmd::PopTransform);
        let mut canvas = Canvas::new((bounds.w() as f32 * DENSITY) as u32, (bounds.h() as f32 * DENSITY) as u32);
        render(&list, &mut canvas, DENSITY, None);
        if canvas.data.iter().all(|p| *p == 0) {
            return;
        }
        let image = Image::from_premul(canvas.w, canvas.h, canvas.data);
        self.alpha(255, out);
        out.save();
        out.matrix(&inv);
        self.place(&image, (image.id, image.w, image.h), &bounds.to_rect(), out);
        out.restore();
    }

    fn place(&mut self, image: &Image, key: (u64, u32, u32), to: &Rect, out: &mut Out) {
        let name = match self.images.get(&key) {
            Some(n) => *n,
            None => {
                let (mut rgb, mut alpha) = (Vec::with_capacity(image.data.len() * 3), Vec::with_capacity(image.data.len()));
                for p in &image.data {
                    let [r, g, b, a] = unpremul(*p);
                    rgb.extend_from_slice(&[r, g, b]);
                    alpha.push(a);
                }
                let dict = format!("/Type/XObject/Subtype/Image/BitsPerComponent 8/Width {}/Height {}", image.w, image.h);
                let mask = if alpha.iter().all(|a| *a == 255) {
                    String::new()
                } else {
                    format!("/SMask {} 0 R", self.stream(&format!("{dict}/ColorSpace/DeviceGray"), &alpha))
                };
                let n = self.stream(&format!("{dict}/ColorSpace/DeviceRGB{mask}"), &rgb);
                self.xobjects.push(n);
                self.images.insert(key, self.xobjects.len() - 1);
                self.xobjects.len() - 1
            }
        };
        // The unit square with the first row at the top.
        out.matrix(&Affine::new(to.w, 0.0, 0.0, -to.h, to.x, to.bottom()));
        out.op(&format!("/X{name} Do"));
    }

    fn type3_object(&mut self, t: &Type3, unicode: &HashMap<u32, char>) -> usize {
        let (mut procs, mut names, mut widths, mut chars) = (String::new(), String::new(), String::new(), String::new());
        // Readers take the height of a line from this box.
        let m = t.font.metrics(EM);
        let mut all = Rect::from_edges(0.0, -m.descent, 0.0, m.ascent);
        for (code, (id, advance)) in t.glyphs.iter().enumerate() {
            let mut out = Out::default();
            out.num(*advance, 0);
            out.num(0.0, 0);
            let bold = t.font.embolden(EM * 0.016) / 0.016;
            let path = t.font.glyph_path(*id, EM).and_then(|p| p.transform(tiny_skia_path::Transform::from_scale(1.0, -1.0)));
            let b = path.as_ref().map_or(Rect::default(), |p| crate::display::path_bounds(p).inflate(bold + 1.0, bold + 1.0));
            all = Rect::from_edges(all.x.min(b.x), all.y.min(b.y), all.right().max(b.right()), all.bottom().max(b.bottom()));
            for v in [b.x, b.y, b.right(), b.bottom()] {
                out.num(v, 0);
            }
            out.op("d1");
            if let Some(p) = path {
                out.path(&p);
                out.op("f");
                // Bold that the font does not have itself.
                let stroke = tiny_skia_path::Stroke { width: bold, ..Default::default() };
                if bold > 0.0 && let Some(p) = stroke_path(&p, &stroke, 1.0) {
                    out.path(&p);
                    out.op("f");
                }
            }
            procs += &format!("/g{code} {} 0 R", self.stream("", &out.buf));
            names += &format!("/g{code}");
            widths += &format!("{advance} ");
            if let Some(c) = unicode.get(id) {
                let hex: String = c.encode_utf16(&mut [0; 2]).iter().map(|u| format!("{u:04x}")).collect();
                chars += &format!("<{code:02x}><{hex}>\n");
            }
        }
        // At most 100 entries are allowed in a block.
        let lines: Vec<&str> = chars.lines().collect();
        let blocks: String = lines.chunks(100).map(|c| format!("{} beginbfchar\n{}\nendbfchar\n", c.len(), c.join("\n"))).collect();
        let cmap = self.stream("", format!("/CIDInit/ProcSet findresource begin 12 dict begin begincmap/CMapName/U def/CMapType 2 def 1 begincodespacerange<00><ff>endcodespacerange\n{blocks}endcmap end end").as_bytes());
        let last = t.glyphs.len() - 1;
        self.add(format!(
            "<</Type/Font/Subtype/Type3/FontBBox[{:.0} {:.0} {:.0} {:.0}]/FontMatrix[.001 0 0 .001 0 0]/FirstChar 0/LastChar {last}/Widths[{widths}]\
             /Encoding<</Type/Encoding/Differences[0{names}]>>/CharProcs<<{procs}>>/Resources<<>>/ToUnicode {cmap} 0 R>>",
            all.x, all.y, all.right(), all.bottom()
        ))
    }

    fn finish(mut self, pages: &[usize], title: &str) -> Vec<u8> {
        let mut fonts = String::new();
        let mut maps: HashMap<u32, HashMap<u32, char>> = HashMap::new();
        for (i, t) in std::mem::take(&mut self.type3).iter().enumerate() {
            let map = maps.entry(t.font.id).or_insert_with(|| t.font.unicode_of_glyphs());
            fonts += &format!("/F{i} {} 0 R", self.type3_object(t, map));
        }
        let states: String = self.alphas.iter().enumerate().map(|(i, (a, b))| format!("/G{i}<</ca {:.3}/BM/{b}>>", *a as f32 / 255.0)).collect();
        let objects: String = self.xobjects.iter().enumerate().map(|(i, n)| format!("/X{i} {n} 0 R")).collect();
        let kids: String = pages.iter().map(|p| format!("{p} 0 R ")).collect();
        let title: String = title.encode_utf16().map(|u| format!("{u:04x}")).collect();
        self.objects[0] = b"<</Type/Catalog/Pages 2 0 R/ViewerPreferences<</DisplayDocTitle true>>>>".to_vec();
        self.objects[1] = format!("<</Type/Pages/Kids[{kids}]/Count {}>>", pages.len()).into();
        self.objects[2] = format!("<</Font<<{fonts}>>/XObject<<{objects}>>/ExtGState<<{states}>>>>").into();
        self.objects[3] = format!("<</Title<feff{title}>/Producer(newww)>>").into();
        let mut out = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec();
        let mut at = Vec::new();
        for (i, o) in self.objects.iter().enumerate() {
            at.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend_from_slice(o);
            out.extend_from_slice(b"\nendobj\n");
        }
        let table = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", at.len() + 1).as_bytes());
        for a in &at {
            // Writing to memory cannot fail.
            let _ = writeln!(out, "{a:010} 00000 n ");
        }
        out.extend_from_slice(format!("trailer\n<</Size {}/Root 1 0 R/Info 4 0 R>>\nstartxref\n{table}\n%%EOF\n", at.len() + 1).as_bytes());
        out
    }
}

/// The modes PDF knows too.
fn blend_name(b: BlendMode) -> Option<&'static str> {
    Some(match b {
        BlendMode::Normal => "Normal",
        BlendMode::Multiply => "Multiply",
        BlendMode::Screen => "Screen",
        BlendMode::Overlay => "Overlay",
        BlendMode::Darken => "Darken",
        BlendMode::Lighten => "Lighten",
        BlendMode::ColorDodge => "ColorDodge",
        BlendMode::ColorBurn => "ColorBurn",
        BlendMode::HardLight => "HardLight",
        BlendMode::SoftLight => "SoftLight",
        BlendMode::Difference => "Difference",
        BlendMode::Exclusion => "Exclusion",
        BlendMode::Hue => "Hue",
        BlendMode::Saturation => "Saturation",
        BlendMode::Color => "Color",
        BlendMode::Luminosity => "Luminosity",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(p: &[u8]) -> String {
        // Every stream, inflated.
        let mut out = String::new();
        let mut at = 0;
        let find = |from: usize, what: &[u8]| p[from..].windows(what.len()).position(|w| w == what).map(|i| i + from);
        while let Some(s) = find(at, b">>stream\n") {
            let e = find(s, b"\nendstream").unwrap();
            out += &String::from_utf8_lossy(&miniz_oxide::inflate::decompress_to_vec_zlib(&p[s + 9..e]).unwrap());
            at = e;
        }
        out
    }

    #[test]
    fn pages_do_not_cut_small_boxes() {
        let mut l = DisplayList::new();
        for i in 0..10 {
            l.fill_rect(Rect::new(0.0, i as f32 * 60.0 + 1.0, 50.0, 50.0), Color::BLACK);
        }
        let prep = l.prepare(&Affine::IDENTITY);
        assert_eq!(split(&l, &prep, &PageBreaks::default(), 600.0, 250.0, 250.0), [(0.0, 240.0), (240.0, 480.0), (480.0, 600.0)]);
        // The range from 300 is too long to stay whole.
        let breaks = PageBreaks { forced: vec![0.0, 60.0, 600.0], whole: vec![(120.0, 360.0), (300.0, 590.0)] };
        assert_eq!(split(&l, &prep, &breaks, 600.0, 250.0, 250.0), [(0.0, 60.0), (60.0, 120.0), (120.0, 360.0), (360.0, 600.0)]);
    }

    #[test]
    fn shapes_groups_and_pictures() {
        let mut l = DisplayList::new();
        l.push(Cmd::PushLayer(Box::new(Layer { opacity: 0.5, ..Default::default() })));
        l.fill_rect(Rect::new(1.0, 2.0, 3.0, 4.0), Color::rgba(255, 0, 0, 255));
        l.push(Cmd::PopLayer);
        l.push(Cmd::Shadow(Box::new(crate::Shadow { shape: Rect::new(10.0, 10.0, 20.0, 20.0).into(), dx: 0.0, dy: 0.0, blur: 4.0, spread: 0.0, color: Color::BLACK, inset: false })));
        let p = to_pdf(&l, (100.0, 100.0), &PageBreaks::default(), &[(Rect::new(0.0, 0.0, 9.0, 9.0), "https://x.y/(a)".into())], &PdfOptions::default());
        let raw = String::from_utf8_lossy(&p);
        assert!(raw.starts_with("%PDF-1.7") && raw.contains("/Count 1") && raw.contains("/SMask"));
        assert!(raw.contains("/S/Transparency") && raw.contains("/ca 0.502") && raw.contains("https://x.y/%28a%29"));
        assert!(text(&p).contains("1 0 0 rg\n1 2 3 4 re\nf"));
    }
}
