//! Font discovery, CSS matching, fallback, metrics and glyph rasterization.

use crate::display::{Cmd, ClipShape, DisplayList};
use crate::geom::{Affine, Color, IRect, Rect, pt};
use crate::image::Image;
use crate::paint::{Brush, Extend, Gradient, GradientKind, Stop};
use crate::raster::{Edges, FillRule, Mask};
use fontdb::{Database, ID};
use skrifa::color::{self, ColorPainter};
use skrifa::instance::{LocationRef, NormalizedCoord, Size};
use skrifa::outline::{DrawSettings, HintingInstance, HintingOptions, OutlinePen, SmoothMode, Target};
use skrifa::{FontRef, GlyphId, MetadataProvider};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use tiny_skia_path::{Path, PathBuilder};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum FontStyle {
    #[default]
    Normal,
    Italic,
    /// Degrees.
    Oblique(f32),
}

/// Everything that selects a font. `size` is in CSS pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct FontDesc {
    /// Family names in order; generic names such as `sans-serif` are recognised.
    pub families: Vec<String>,
    pub size: f32,
    pub weight: f32,
    /// Percent, 100 is normal.
    pub stretch: f32,
    pub style: FontStyle,
    pub features: Vec<([u8; 4], u32)>,
    pub variations: Vec<([u8; 4], f32)>,
    /// BCP 47 tag, used to pick between CJK fonts. May be empty.
    pub lang: String,
}

impl Default for FontDesc {
    fn default() -> Self {
        Self {
            families: vec!["sans-serif".into()],
            size: 16.0,
            weight: 400.0,
            stretch: 100.0,
            style: FontStyle::Normal,
            features: vec![],
            variations: vec![],
            lang: String::new(),
        }
    }
}

/// Vertical metrics and decoration positions in CSS pixels. Offsets are relative to the baseline,
/// positive down for `underline`, positive up for `strike`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Metrics {
    pub ascent: f32,
    pub descent: f32,
    pub line_gap: f32,
    pub x_height: f32,
    pub cap_height: f32,
    pub underline: f32,
    pub underline_thickness: f32,
    pub strike: f32,
    pub strike_thickness: f32,
    /// Advance of `0`, the CSS `ch` unit.
    pub zero_width: f32,
    /// Advance of `水`, the CSS `ic` unit.
    pub ideograph_width: f32,
    pub space_width: f32,
    /// Average advance and widest glyph according to the font's tables.
    pub average_width: f32,
    pub max_width: f32,
}

impl Metrics {
    /// The height `line-height: normal` gives.
    pub fn line_height(&self) -> f32 {
        self.ascent + self.descent + self.line_gap
    }
}

pub(crate) type Bytes = Arc<dyn AsRef<[u8]> + Send + Sync>;

/// A rasterized glyph, positioned relative to the pen in device pixels.
pub(crate) struct GlyphImage {
    pub left: i32,
    pub top: i32,
    pub w: i32,
    pub h: i32,
    pub data: GlyphData,
}

pub(crate) enum GlyphData {
    Mask(Vec<u8>),
    Color(Arc<Image>),
}

type GlyphKey = (u32, u32, u8);

/// One face at one variation location, with its glyph cache.
pub struct Font {
    pub id: u32,
    pub(crate) face: harfrust::Font,
    data: Bytes,
    index: u32,
    coords: Vec<NormalizedCoord>,
    pub family: String,
    pub(crate) synth_bold: bool,
    /// Horizontal shear for synthetic italics.
    pub(crate) skew: f32,
    has_color: bool,
    ascii: bool,
    upem: f32,
    glyphs: RwLock<GlyphCache>,
    hinting: Mutex<HashMap<u32, Option<Arc<HintingInstance>>>>,
    pub(crate) plans: Mutex<Vec<Arc<harfrust::ShapePlan>>>,
}

#[derive(Default)]
struct GlyphCache {
    map: HashMap<GlyphKey, Option<Arc<GlyphImage>>, FastHash>,
    bytes: usize,
}

/// Multiplicative hasher: the keys are small integers and never attacker-controlled.
#[derive(Default, Clone, Copy)]
pub struct FastHash;
pub struct FastHasher(u64);
impl std::hash::BuildHasher for FastHash {
    type Hasher = FastHasher;
    fn build_hasher(&self) -> FastHasher {
        FastHasher(0)
    }
}
impl std::hash::Hasher for FastHasher {
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 29)
    }
    fn write(&mut self, bytes: &[u8]) {
        for c in bytes.chunks(8) {
            let mut b = [0; 8];
            b[..c.len()].copy_from_slice(c);
            self.write_u64(u64::from_le_bytes(b));
        }
    }
    fn write_u8(&mut self, v: u8) {
        self.write_u64(v as u64);
    }
    fn write_u32(&mut self, v: u32) {
        self.write_u64(v as u64);
    }
    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64);
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl std::fmt::Debug for Font {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Font#{}({})", self.id, self.family)
    }
}

impl PartialEq for Font {
    fn eq(&self, o: &Self) -> bool {
        self.id == o.id
    }
}

/// Horizontal subpixel positions per pixel.
pub(crate) const SUBPIXEL: f32 = 4.0;
/// Glyphs above this device size are drawn as paths instead of being cached.
pub(crate) const MAX_CACHED_PPEM: f32 = 200.0;
/// Hinting blurs less at low resolution and is pointless above this size.
const MAX_HINT_PPEM: f32 = 40.0;
/// Tiny text is mush either way, and the autohinter overflows on it.
const MIN_HINT_PPEM: f32 = 6.0;

impl Font {
    fn font_ref(&self) -> FontRef<'_> {
        // Parsed successfully once in `build_font`, and the data never changes.
        FontRef::from_index((*self.data).as_ref(), self.index).expect("font was validated")
    }

    pub fn has_char(&self, c: char) -> bool {
        if self.ascii && c.is_ascii_graphic() {
            return true;
        }
        self.face.charmap().map_unicode(c as u32).is_some_and(|g| g.to_u32() != 0)
    }

    pub fn glyph_for(&self, c: char) -> Option<u32> {
        self.face.charmap().map_unicode(c as u32).map(|g| g.to_u32()).filter(|&g| g != 0)
    }

    /// A character for each glyph that has one, to get text back from a PDF.
    pub(crate) fn unicode_of_glyphs(&self) -> HashMap<u32, char> {
        let mut map = HashMap::new();
        for (c, g) in self.font_ref().charmap().mappings() {
            if let Some(c) = char::from_u32(c) {
                map.entry(g.to_u32()).or_insert(c);
            }
        }
        map
    }

    pub fn is_color(&self) -> bool {
        self.has_color
    }

    pub fn advance(&self, glyph: u32, size: f32) -> f32 {
        let gm = self.font_ref().glyph_metrics(Size::new(size), LocationRef::new(&self.coords));
        gm.advance_width(GlyphId::new(glyph)).unwrap_or(0.0)
    }

    pub fn units_per_em(&self) -> f32 {
        self.upem
    }

    pub fn metrics(&self, size: f32) -> Metrics {
        let m = self.font_ref().metrics(Size::new(size), LocationRef::new(&self.coords));
        let x_height = m.x_height.filter(|v| *v > 0.0).unwrap_or(size * 0.5);
        let adv = |c| self.glyph_for(c).map(|g| self.advance(g, size));
        let ul = m.underline.unwrap_or_default();
        let st = m.strikeout.unwrap_or_default();
        let thick = |v: f32| if v > 0.0 { v } else { size / 14.0 };
        Metrics {
            // Browsers round these so that lines land on whole pixels.
            ascent: m.ascent.round(),
            descent: (-m.descent).round(),
            line_gap: m.leading.max(0.0).round(),
            x_height,
            cap_height: m.cap_height.filter(|v| *v > 0.0).unwrap_or(size * 0.7),
            underline: if ul.offset < 0.0 { -ul.offset } else { size * 0.1 },
            underline_thickness: thick(ul.thickness),
            strike: if st.offset > 0.0 { st.offset } else { x_height * 0.6 },
            strike_thickness: thick(st.thickness),
            zero_width: adv('0').unwrap_or(size * 0.5),
            ideograph_width: adv('水').unwrap_or(size),
            space_width: adv(' ').unwrap_or(size * 0.25),
            average_width: m.average_width.filter(|v| *v > 0.0).or_else(|| adv('x')).unwrap_or(size * 0.5),
            max_width: m.bounds.map_or(0.0, |b| b.x_max - b.x_min),
        }
    }

    fn hint(&self, ppem: f32) -> Option<Arc<HintingInstance>> {
        if !(MIN_HINT_PPEM..=MAX_HINT_PPEM).contains(&ppem) || self.skew != 0.0 {
            return None;
        }
        let mut cache = self.hinting.lock().unwrap();
        cache
            .entry(ppem.to_bits())
            .or_insert_with(|| {
                let f = self.font_ref();
                // Vertical-only hinting: crisp baselines and x-heights, natural spacing.
                let opts = HintingOptions {
                    engine: skrifa::outline::Engine::Auto(None),
                    target: Target::Smooth {
                        mode: SmoothMode::Light,
                        symmetric_rendering: true,
                        preserve_linear_metrics: true,
                    },
                };
                HintingInstance::new(&f.outline_glyphs(), Size::new(ppem), LocationRef::new(&self.coords), opts)
                    .ok()
                    .map(Arc::new)
            })
            .clone()
    }

    /// Outline in pixels at `ppem`, y down, pen at the origin.
    fn draw_outline(&self, glyph: u32, ppem: f32, hint: bool, pen: &mut dyn OutlinePen) -> bool {
        let f = self.font_ref();
        let Some(g) = f.outline_glyphs().get(GlyphId::new(glyph)) else { return false };
        let mut pen = Shear { pen, skew: self.skew };
        if hint && let Some(h) = self.hint(ppem) && g.draw(DrawSettings::hinted(&h, false), &mut pen).is_ok() {
            return true;
        }
        g.draw(DrawSettings::unhinted(Size::new(ppem), LocationRef::new(&self.coords)), &mut pen).is_ok()
    }

    /// Extra stem width for synthetic bold.
    pub(crate) fn embolden(&self, ppem: f32) -> f32 {
        if self.synth_bold { ppem * (1.0 / 24.0 - (ppem.clamp(9.0, 36.0) - 9.0) / 27.0 * (1.0 / 24.0 - 1.0 / 32.0)) } else { 0.0 }
    }

    /// The glyph as a path at `ppem`, y down.
    pub fn glyph_path(&self, glyph: u32, ppem: f32) -> Option<Path> {
        let mut pb = PathPen(PathBuilder::new());
        self.draw_outline(glyph, ppem, false, &mut pb);
        pb.0.finish()
    }

    /// Fetches a cached glyph, rasterizing on a miss. `sub` is the subpixel step.
    pub(crate) fn glyph(&self, glyph: u32, ppem: f32, sub: u8) -> Option<Arc<GlyphImage>> {
        let key = (glyph, ppem.to_bits(), sub);
        if let Some(g) = self.glyphs.read().unwrap().map.get(&key) {
            return g.clone();
        }
        let img = self.rasterize(glyph, ppem, sub as f32 / SUBPIXEL).map(Arc::new);
        let mut cache = self.glyphs.write().unwrap();
        if cache.bytes > 24 << 20 {
            cache.map.clear();
            cache.bytes = 0;
        }
        cache.bytes += 64
            + match img.as_ref().map(|i| &i.data) {
                Some(GlyphData::Mask(m)) => m.len(),
                Some(GlyphData::Color(i)) => i.data.len() * 4,
                None => 0,
            };
        cache.map.insert(key, img.clone());
        img
    }

    fn rasterize(&self, glyph: u32, ppem: f32, dx: f32) -> Option<GlyphImage> {
        if self.has_color && let Some(g) = self.color_glyph(glyph, ppem) {
            return Some(g);
        }
        let mut pen = EdgePen { edges: Edges::default(), dx };
        if !self.draw_outline(glyph, ppem, true, &mut pen) {
            return None;
        }
        let bold = self.embolden(ppem);
        let mut r = pen.edges.bounds();
        if r.is_empty() {
            return None;
        }
        r = r.outset(bold.ceil() as i32);
        let mut m = Mask::new(r);
        pen.edges.fill(r, FillRule::NonZero, &mut m);
        if bold > 0.0 {
            let mut pb = PathPen(PathBuilder::new());
            self.draw_outline(glyph, ppem, true, &mut pb);
            let stroke = tiny_skia_path::Stroke { width: bold, ..Default::default() };
            if let Some(p) = pb.0.finish().and_then(|p| p.stroke(&stroke, 1.0)) {
                let mut e = Edges::default();
                e.add_path(&p, &Affine::translate(dx, 0.0));
                let mut o = Mask::new(r);
                e.fill(r, FillRule::NonZero, &mut o);
                m.data.iter_mut().zip(&o.data).for_each(|(a, b)| *a = (*a).max(*b));
            }
        }
        Some(GlyphImage { left: r.x0, top: r.y0, w: r.w(), h: r.h(), data: GlyphData::Mask(m.data) })
    }

    fn color_glyph(&self, glyph: u32, ppem: f32) -> Option<GlyphImage> {
        let f = self.font_ref();
        let gid = GlyphId::new(glyph);
        if let Some(g) = f.color_glyphs().get(gid) {
            let list = self.colr_list(&f, &g, ppem)?;
            let b = list.bounds(&Affine::IDENTITY).intersect(&IRect::new(-2048, -2048, 2048, 2048));
            if b.is_empty() {
                return None;
            }
            let mut canvas = crate::Canvas::new(b.w() as u32, b.h() as u32);
            let mut shifted = DisplayList::default();
            shifted.push(Cmd::PushTransform(Affine::translate(-b.x0 as f32, -b.y0 as f32)));
            shifted.append(list);
            shifted.push(Cmd::PopTransform);
            crate::render::render_single(&shifted, &mut canvas, 1.0);
            let img = Image::from_premul(b.w() as u32, b.h() as u32, canvas.data);
            return Some(GlyphImage { left: b.x0, top: b.y0, w: b.w(), h: b.h(), data: GlyphData::Color(Arc::new(img)) });
        }
        let b = f.bitmap_strikes().glyph_for_size(Size::new(ppem), gid)?;
        let img = match b.data {
            skrifa::bitmap::BitmapData::Png(p) => crate::image::decode(p).ok()?,
            skrifa::bitmap::BitmapData::Bgra(p) => {
                let px = p.as_chunks::<4>().0.iter().map(|&[b, g, r, a]| u32::from_le_bytes([r, g, b, a]));
                Image::from_premul(b.width, b.height, px.collect())
            }
            skrifa::bitmap::BitmapData::Mask(_) => return None,
        };
        let k = ppem / b.ppem_y;
        let (w, h) = ((img.w as f32 * k).round().max(1.0), (img.h as f32 * k).round().max(1.0));
        let left = b.inner_bearing_x * k + b.bearing_x * ppem / self.upem;
        let mut top = -(b.inner_bearing_y * k + b.bearing_y * ppem / self.upem);
        if b.placement_origin == skrifa::bitmap::Origin::BottomLeft {
            top -= h;
        }
        let img = Arc::new(img).resized(w as u32, h as u32);
        Some(GlyphImage {
            left: left.round() as i32,
            top: top.round() as i32,
            w: w as i32,
            h: h as i32,
            data: GlyphData::Color(img),
        })
    }

    fn colr_list(&self, f: &FontRef<'_>, g: &color::ColorGlyph<'_>, ppem: f32) -> Option<DisplayList> {
        let palettes = f.color_palettes();
        let palette = palettes.get(0);
        let colors: Vec<Color> = palette
            .iter()
            .flat_map(|p| p.colors())
            .map(|c| Color::rgba(c.red(), c.green(), c.blue(), c.alpha()))
            .collect();
        let k = ppem / self.upem;
        let mut p = ColrPainter { font: self, colors, list: DisplayList::default(), clips: vec![] };
        // Font units are y up.
        p.list.push(Cmd::PushTransform(Affine::new(k, 0.0, 0.0, -k, 0.0, 0.0)));
        g.paint(LocationRef::new(&self.coords), &mut p).ok()?;
        p.list.push(Cmd::PopTransform);
        Some(p.list)
    }
}

struct Shear<'a> {
    pen: &'a mut dyn OutlinePen,
    skew: f32,
}

/// Flips to y down and applies the synthetic slant.
impl OutlinePen for Shear<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.pen.move_to(x + y * self.skew, -y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.pen.line_to(x + y * self.skew, -y);
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        let s = self.skew;
        self.pen.quad_to(a + b * s, -b, x + y * s, -y);
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        let s = self.skew;
        self.pen.curve_to(a + b * s, -b, c + d * s, -d, x + y * s, -y);
    }
    fn close(&mut self) {
        self.pen.close();
    }
}

struct EdgePen {
    edges: Edges,
    dx: f32,
}

impl OutlinePen for EdgePen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.edges.move_to(x + self.dx, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.edges.line_to(x + self.dx, y);
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        self.edges.quad_to(a + self.dx, b, x + self.dx, y);
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        let o = self.dx;
        self.edges.cubic_to(a + o, b, c + o, d, x + o, y);
    }
    fn close(&mut self) {
        self.edges.close();
    }
}

struct PathPen(PathBuilder);

impl OutlinePen for PathPen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y);
    }
    fn quad_to(&mut self, a: f32, b: f32, x: f32, y: f32) {
        self.0.quad_to(a, b, x, y);
    }
    fn curve_to(&mut self, a: f32, b: f32, c: f32, d: f32, x: f32, y: f32) {
        self.0.cubic_to(a, b, c, d, x, y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}

/// Turns COLR paint callbacks into display list commands, in font units.
struct ColrPainter<'a> {
    font: &'a Font,
    colors: Vec<Color>,
    list: DisplayList,
    clips: Vec<Rect>,
}

const COLR_HUGE: Rect = Rect::new(-1e5, -1e5, 2e5, 2e5);

impl ColrPainter<'_> {
    fn color(&self, index: u16, alpha: f32) -> Color {
        // 0xffff is the text color; black is the only sensible value for a shared cache.
        self.colors.get(index as usize).copied().unwrap_or(Color::BLACK).mul_alpha(alpha)
    }
    fn stops(&self, s: &[color::ColorStop]) -> Vec<Stop> {
        s.iter().map(|s| Stop { offset: s.offset, color: self.color(s.palette_index, s.alpha) }).collect()
    }
    fn brush(&self, b: color::Brush<'_>) -> Brush {
        let ext = |e: color::Extend| match e {
            color::Extend::Repeat => Extend::Repeat,
            color::Extend::Reflect => Extend::Reflect,
            _ => Extend::Pad,
        };
        let (kind, stops, extend) = match b {
            color::Brush::Solid { palette_index, alpha } => return Brush::Solid(self.color(palette_index, alpha)),
            color::Brush::LinearGradient { p0, p1, color_stops, extend } => {
                let kind = GradientKind::Linear { p0: pt(p0.x, p0.y), p1: pt(p1.x, p1.y) };
                (kind, color_stops, extend)
            }
            color::Brush::RadialGradient { c0, r0, c1, r1, color_stops, extend } => {
                let kind = GradientKind::Radial { c0: pt(c0.x, c0.y), r0, c1: pt(c1.x, c1.y), r1 };
                (kind, color_stops, extend)
            }
            color::Brush::SweepGradient { c0, start_angle, end_angle, color_stops, extend } => {
                let span = (end_angle - start_angle) / 360.0;
                let stops = color_stops
                    .iter()
                    .map(|s| Stop { offset: s.offset * span, color: self.color(s.palette_index, s.alpha) })
                    .collect();
                // The list is y up, so mirror to keep "clockwise from up" meaning.
                let mut g = Gradient::new(
                    GradientKind::Conic { center: pt(0.0, 0.0), start: (90.0 + start_angle).to_radians() },
                    stops,
                );
                g.transform = Affine::new(1.0, 0.0, 0.0, -1.0, c0.x, c0.y);
                g.extend = ext(extend);
                return Brush::Gradient(Arc::new(g));
            }
        };
        let mut g = Gradient::new(kind, self.stops(stops));
        g.extend = ext(extend);
        Brush::Gradient(Arc::new(g))
    }
    fn path(&self, g: GlyphId) -> Option<Arc<Path>> {
        let p = self.font.glyph_path(g.to_u32(), self.font.upem)?;
        p.transform(Affine::scale(1.0, -1.0).to_ts()).map(Arc::new)
    }
}

impl ColorPainter for ColrPainter<'_> {
    fn push_transform(&mut self, t: color::Transform) {
        self.list.push(Cmd::PushTransform(Affine::new(t.xx, t.yx, t.xy, t.yy, t.dx, t.dy)));
    }
    fn pop_transform(&mut self) {
        self.list.push(Cmd::PopTransform);
    }
    fn push_clip_glyph(&mut self, g: GlyphId) {
        let shape = match self.path(g) {
            Some(p) => ClipShape::Path(p, FillRule::NonZero),
            None => ClipShape::Rect(Rect::default()),
        };
        self.list.push(Cmd::PushClip(shape));
        self.clips.push(COLR_HUGE);
    }
    fn push_clip_box(&mut self, b: skrifa::metrics::BoundingBox) {
        let r = Rect::from_edges(b.x_min, b.y_min, b.x_max, b.y_max);
        self.list.push(Cmd::PushClip(ClipShape::Rect(r)));
        self.clips.push(r);
    }
    fn pop_clip(&mut self) {
        self.list.push(Cmd::PopClip);
        self.clips.pop();
    }
    fn fill(&mut self, b: color::Brush<'_>) {
        let r = self.clips.iter().copied().reduce(|a, b| a.intersect(&b)).unwrap_or(COLR_HUGE);
        // A path rather than a rect: rects snap to whole pixels.
        let rect = tiny_skia_path::Rect::from_xywh(r.x, r.y, r.w.max(1e-3), r.h.max(1e-3));
        if let Some(rect) = rect {
            let path = Arc::new(PathBuilder::from_rect(rect));
            self.list.push(Cmd::Fill { path, rule: FillRule::NonZero, brush: self.brush(b) });
        }
    }
    fn fill_glyph(&mut self, g: GlyphId, t: Option<color::Transform>, b: color::Brush<'_>) {
        let Some(path) = self.path(g) else { return };
        let mut brush = self.brush(b);
        if let (Some(t), Brush::Gradient(g)) = (t, &mut brush) {
            let g = Arc::make_mut(g);
            g.transform = Affine::new(t.xx, t.yx, t.xy, t.yy, t.dx, t.dy).then(&g.transform);
        }
        self.list.push(Cmd::Fill { path, rule: FillRule::NonZero, brush });
    }
    fn push_layer(&mut self, m: color::CompositeMode) {
        use crate::pixel::BlendMode as B;
        use color::CompositeMode as C;
        let blend = match m {
            C::Src => B::Copy,
            C::DestOver => B::DestinationOver,
            C::SrcIn => B::SourceIn,
            C::DestIn => B::DestinationIn,
            C::SrcOut => B::SourceOut,
            C::DestOut => B::DestinationOut,
            C::SrcAtop => B::SourceAtop,
            C::DestAtop => B::DestinationAtop,
            C::Xor => B::Xor,
            C::Plus => B::PlusLighter,
            C::Screen => B::Screen,
            C::Overlay => B::Overlay,
            C::Darken => B::Darken,
            C::Lighten => B::Lighten,
            C::ColorDodge => B::ColorDodge,
            C::ColorBurn => B::ColorBurn,
            C::HardLight => B::HardLight,
            C::SoftLight => B::SoftLight,
            C::Difference => B::Difference,
            C::Exclusion => B::Exclusion,
            C::Multiply => B::Multiply,
            C::HslHue => B::Hue,
            C::HslSaturation => B::Saturation,
            C::HslColor => B::Color,
            C::HslLuminosity => B::Luminosity,
            _ => B::Normal,
        };
        self.list.push(Cmd::PushLayer(Box::new(crate::display::Layer { blend, ..Default::default() })));
    }
    fn pop_layer(&mut self) {
        self.list.push(Cmd::PopLayer);
    }
}

/// Unicode ranges a font may be used for; `None` means all.
type Ranges = Option<Arc<Vec<(u32, u32)>>>;

/// The fonts selected by a [`FontDesc`], in fallback order.
pub struct FontSet {
    pub id: u32,
    pub desc: FontDesc,
    pub fonts: Vec<(Arc<Font>, Ranges)>,
    /// Announced web fonts that text in this set could need.
    pub(crate) pending: Vec<Pending>,
    pub metrics: Metrics,
}

pub(crate) struct Pending {
    id: u32,
    ranges: Ranges,
    /// How many of the fonts come first.
    before: usize,
    wanted: AtomicBool,
}

fn covers(ranges: &Ranges, c: char) -> bool {
    ranges.as_ref().is_none_or(|r| r.iter().any(|&(a, b)| (a..=b).contains(&(c as u32))))
}

impl std::fmt::Debug for FontSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FontSet#{}({:?})", self.id, self.desc.families)
    }
}

impl PartialEq for FontSet {
    fn eq(&self, o: &Self) -> bool {
        self.id == o.id
    }
}

impl FontSet {
    pub fn primary(&self) -> Option<&Arc<Font>> {
        self.fonts.first().map(|f| &f.0)
    }
}

/// Description of a font registered from bytes (`@font-face`).
#[derive(Clone, Debug)]
pub struct WebFont {
    pub family: String,
    pub weight: (f32, f32),
    pub stretch: (f32, f32),
    pub style: FontStyle,
    /// Inclusive ranges; empty means all characters.
    pub unicode_range: Vec<(u32, u32)>,
}

impl WebFont {
    pub fn new(family: impl Into<String>) -> Self {
        Self {
            family: family.into(),
            weight: (400.0, 400.0),
            stretch: (100.0, 100.0),
            style: FontStyle::Normal,
            unicode_range: vec![],
        }
    }
}

struct WebFace {
    id: u32,
    desc: WebFont,
    /// `None` until somebody provides it.
    data: Option<Bytes>,
    ranges: Ranges,
    wanted: bool,
}

/// What matching needs to know about one face.
#[derive(Clone, Debug)]
struct Candidate {
    source: FaceSource,
    weight: (f32, f32),
    stretch: (f32, f32),
    style: FontStyle,
    /// Has a `slnt` or `ital` axis.
    slant_axis: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum FaceSource {
    System(ID),
    Web(usize),
}

/// What contexts with the same installed fonts share for as long as one of them uses it.
#[derive(Default)]
struct Installed {
    files: HashMap<PathBuf, Weak<Vec<u8>>>,
    fonts: HashMap<String, Weak<Font>>,
}

#[derive(Default)]
struct State {
    db: Option<Database>,
    /// Lowercase family name to faces.
    families: HashMap<String, Vec<ID>>,
    aliases: Vec<fontconfig_parser::Alias>,
    candidates: HashMap<ID, Candidate>,
    installed: Arc<Mutex<Installed>>,
    web: Vec<WebFace>,
    fonts: HashMap<String, Arc<Font>>,
    sets: Vec<Arc<FontSet>>,
    set_index: HashMap<String, usize>,
    char_fallback: HashMap<(char, bool, String), Option<String>>,
}

/// Shared, thread-safe handle to the font system. Cloning is cheap.
#[derive(Clone)]
pub struct FontContext(Arc<Mutex<State>>);

static NEXT_FONT: AtomicU32 = AtomicU32::new(1);

impl Default for FontContext {
    fn default() -> Self {
        Self::new()
    }
}

const GENERIC_FALLBACKS: &[(&str, &[&str])] = &[
    (
        "sans-serif",
        &["noto sans", "inter", "roboto", "dejavu sans", "liberation sans", "arial", "segoe ui", "helvetica neue", "helvetica"],
    ),
    ("serif", &["noto serif", "dejavu serif", "liberation serif", "times new roman", "times", "georgia"]),
    (
        "monospace",
        &["noto sans mono", "dejavu sans mono", "liberation mono", "menlo", "consolas", "courier new", "courier"],
    ),
    ("cursive", &["comic sans ms", "comic neue", "apple chancery"]),
    ("fantasy", &["impact", "papyrus"]),
    ("system-ui", &["segoe ui", "sf pro text", ".sf ns", "cantarell", "ubuntu"]),
    ("emoji", &["noto color emoji", "apple color emoji", "segoe ui emoji", "twemoji mozilla", "twitter color emoji", "joypixels", "noto emoji"]),
];

/// Families fontconfig may silently substitute by a metric-compatible one, as browsers do.
const METRIC_ALIASES: &[(&str, &[&str])] = &[
    ("helvetica", &["liberation sans", "arimo", "nimbus sans", "arial"]),
    ("arial", &["liberation sans", "arimo", "nimbus sans"]),
    ("times", &["liberation serif", "tinos", "times new roman"]),
    ("times new roman", &["liberation serif", "tinos"]),
    ("courier", &["liberation mono", "cousine", "courier new"]),
    ("courier new", &["liberation mono", "cousine"]),
    ("georgia", &["gelasio"]),
    ("calibri", &["carlito"]),
    ("cambria", &["caladea"]),
];

/// Chrome knows the `ui-` families only on macOS and skips them elsewhere.
fn is_generic(name: &str) -> Option<&'static str> {
    Some(match name {
        "sans-serif" => "sans-serif",
        "serif" | "math" | "fangsong" => "serif",
        "monospace" => "monospace",
        "system-ui" => "system-ui",
        "cursive" => "cursive",
        "fantasy" => "fantasy",
        "emoji" => "emoji",
        _ => return None,
    })
}

impl FontContext {
    /// Uses the fonts installed on the system. They are scanned on first use.
    pub fn new() -> Self {
        Self(Arc::default())
    }

    /// Like `new`, but scans at once, on another thread. Whoever needs fonts before that ends waits for it.
    pub fn scan() -> Self {
        let fonts = Self::new();
        let f = fonts.clone();
        std::thread::spawn(move || f.0.lock().unwrap().load());
        fonts
    }

    /// Without system fonts; only registered ones are used. Useful for reproducible tests.
    pub fn empty() -> Self {
        Self(Arc::new(Mutex::new(State { db: Some(Database::new()), ..Default::default() })))
    }

    /// Another context with the same installed fonts, without scanning them again, and no
    /// registered ones.
    pub fn separate(&self) -> Self {
        let mut s = self.0.lock().unwrap();
        s.load();
        Self(Arc::new(Mutex::new(State {
            db: s.db.clone(),
            families: s.families.clone(),
            aliases: s.aliases.clone(),
            installed: s.installed.clone(),
            ..Default::default()
        })))
    }

    /// Registers a font file (ttf, otf, ttc, woff, woff2). Returns an error if it cannot be read.
    pub fn register(&self, desc: WebFont, bytes: Vec<u8>) -> Result<u32, String> {
        let id = self.announce(desc);
        self.provide(id, bytes).inspect_err(|_| self.remove(id)).map(|()| id)
    }

    /// Registers a font whose file is still to come. [`Self::wanted`] tells when text needs it.
    pub fn announce(&self, desc: WebFont) -> u32 {
        let mut s = self.0.lock().unwrap();
        let ranges = (!desc.unicode_range.is_empty()).then(|| Arc::new(desc.unicode_range.clone()));
        let id = NEXT_FONT.fetch_add(1, Ordering::Relaxed);
        s.web.push(WebFace { id, desc, data: None, ranges, wanted: false });
        s.forget_sets();
        id
    }
    /// The file of an announced font.
    pub fn provide(&self, id: u32, bytes: Vec<u8>) -> Result<(), String> {
        let data = unpack(bytes)?;
        FontRef::from_index(&data, 0).map_err(|e| e.to_string())?;
        let mut s = self.0.lock().unwrap();
        if let Some(w) = s.web.iter_mut().find(|w| w.id == id) {
            w.data = Some(Arc::new(data));
        }
        s.forget_sets();
        Ok(())
    }
    pub fn want(&self, id: u32) {
        if let Some(w) = self.0.lock().unwrap().web.iter_mut().find(|w| w.id == id) {
            w.wanted = true;
        }
    }
    /// Announced fonts that text needs and that have no file yet.
    pub fn wanted(&self) -> Vec<u32> {
        self.0.lock().unwrap().web.iter().filter(|w| w.wanted && w.data.is_none()).map(|w| w.id).collect()
    }
    /// Notes which announced fonts `text` needs. Lines get their height from the font with the space.
    pub(crate) fn want_for(&self, set: &FontSet, text: &str) {
        let shown = |c: &char| !c.is_whitespace() && !c.is_control();
        for p in set.pending.iter().filter(|p| !p.wanted.load(Ordering::Relaxed)) {
            let needs = |c: char| covers(&p.ranges, c) && !set.fonts[..p.before].iter().any(|(f, r)| covers(r, c) && f.has_char(c));
            if text.chars().any(|c| shown(&c)) && text.chars().filter(shown).chain([' ']).any(needs) {
                p.wanted.store(true, Ordering::Relaxed);
                self.want(p.id);
            }
        }
    }
    pub fn remove(&self, id: u32) {
        let mut s = self.0.lock().unwrap();
        s.web.retain(|w| w.id != id);
        s.forget_web_fonts();
    }
    /// Puts registered fonts in this order; the last of equals counts. Others come after them.
    pub fn arrange(&self, ids: &[u32]) {
        let mut s = self.0.lock().unwrap();
        s.web.sort_by_key(|w| ids.iter().position(|i| *i == w.id).unwrap_or(usize::MAX));
        s.forget_web_fonts();
    }

    /// Registers a font under the family name stored inside the file.
    pub fn register_unnamed(&self, bytes: Vec<u8>) -> Result<(), String> {
        let data = unpack(bytes)?;
        let mut s = self.0.lock().unwrap();
        s.load();
        let db = s.db.as_mut().expect("loaded");
        let ids = db.load_font_source(fontdb::Source::Binary(Arc::new(data)));
        if ids.is_empty() {
            return Err("no usable face".into());
        }
        s.index();
        s.forget_sets();
        Ok(())
    }

    /// Drops every `@font-face` font, for page reloads.
    pub fn clear_registered(&self) {
        let mut s = self.0.lock().unwrap();
        s.web.clear();
        s.forget_web_fonts();
    }

    /// Installed family names, sorted.
    pub fn families(&self) -> Vec<String> {
        let mut s = self.0.lock().unwrap();
        s.load();
        let mut v: Vec<String> =
            s.db.iter().flat_map(|d| d.faces()).filter_map(|f| Some(f.families.first()?.0.clone())).collect();
        v.sort();
        v.dedup();
        v
    }

    /// Finds the fonts for a description. Results are cached and shared.
    pub fn resolve(&self, desc: &FontDesc) -> Arc<FontSet> {
        let mut s = self.0.lock().unwrap();
        let key = format!("{desc:?}");
        if let Some(&i) = s.set_index.get(&key) {
            return s.sets[i].clone();
        }
        s.load();
        let mut fonts: Vec<(Arc<Font>, Ranges)> = Vec::new();
        let mut pending = Vec::new();
        for f in &desc.families {
            s.push_pending(f, desc, fonts.len(), &mut pending);
            s.push_family(f, desc, &mut fonts);
        }
        if !fonts.iter().any(|f| f.1.is_none()) {
            for f in ["serif", "sans-serif", "monospace"] {
                s.push_family(f, desc, &mut fonts);
            }
        }
        let metrics = fonts
            .iter()
            .find(|f| covers(&f.1, ' '))
            .or(fonts.first())
            .map_or(Metrics { ascent: desc.size * 0.8, descent: desc.size * 0.2, ..Default::default() }, |f| {
                f.0.metrics(desc.size)
            });
        let id = NEXT_FONT.fetch_add(1, Ordering::Relaxed);
        let set = Arc::new(FontSet { id, desc: desc.clone(), fonts, pending, metrics });
        let i = s.sets.len();
        s.sets.push(set.clone());
        s.set_index.insert(key, i);
        set
    }

    /// The font to draw `c` with. `emoji` asks for emoji presentation.
    pub fn font_for(&self, set: &FontSet, c: char, emoji: bool) -> Option<Arc<Font>> {
        let in_set = |want_color: bool| {
            set.fonts.iter().find(|(f, r)| {
                covers(r, c) && f.has_char(c) && (!want_color || f.is_color())
            })
        };
        if let Some(f) = in_set(emoji) {
            return Some(f.0.clone());
        }
        let mut s = self.0.lock().unwrap();
        let key = (c, emoji, set.desc.lang.clone());
        let family = match s.char_fallback.get(&key) {
            Some(f) => f.clone(),
            None => {
                let f = s.find_fallback(c, emoji, &set.desc.lang);
                s.char_fallback.insert(key, f.clone());
                f
            }
        };
        let mut found = Vec::new();
        if let Some(f) = family {
            s.push_family(&f, &set.desc, &mut found);
        }
        drop(s);
        match found.into_iter().find(|f| f.0.has_char(c)) {
            Some(f) => Some(f.0),
            None => in_set(false).or(set.fonts.first()).map(|f| f.0.clone()),
        }
    }
}

/// Unpacks woff and woff2 containers.
fn unpack(bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    match bytes.get(..4) {
        Some(b"wOFF") => wuff::decompress_woff1(&bytes).map_err(|e| format!("{e:?}")),
        Some(b"wOF2") => wuff::decompress_woff2(&bytes).map_err(|e| format!("{e:?}")),
        _ => Ok(bytes),
    }
}

impl State {
    /// Fonts are remembered by their place in the list.
    fn forget_web_fonts(&mut self) {
        self.fonts.retain(|k, _| !k.starts_with("Web"));
        self.forget_sets();
    }
    fn forget_sets(&mut self) {
        self.sets.clear();
        self.set_index.clear();
        self.char_fallback.clear();
    }

    fn load(&mut self) {
        if self.db.is_some() {
            return;
        }
        let mut db = Database::new();
        let mut fc = fontconfig_parser::FontConfig::default();
        if cfg!(all(unix, not(target_os = "macos"))) {
            let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
            if let Some(f) = std::env::var_os("FONTCONFIG_FILE") {
                let _ = fc.merge_config(&PathBuf::from(f));
            } else {
                let conf = std::env::var_os("XDG_CONFIG_HOME").map_or(home.join(".config"), PathBuf::from);
                let _ = fc.merge_config(&conf.join("fontconfig/fonts.conf"));
                let _ = fc.merge_config("/etc/fonts/fonts.conf");
            }
            for d in &fc.dirs {
                db.load_fonts_dir(match d.path.strip_prefix("~") {
                    Ok(p) => home.join(p),
                    Err(_) => d.path.clone(),
                });
            }
        }
        if db.is_empty() {
            db.load_system_fonts();
        }
        self.aliases = std::mem::take(&mut fc.aliases);
        self.db = Some(db);
        self.index();
    }

    fn index(&mut self) {
        self.families.clear();
        for f in self.db.iter().flat_map(|d| d.faces()) {
            for (name, _) in &f.families {
                let v = self.families.entry(name.to_lowercase()).or_default();
                if !v.contains(&f.id) {
                    v.push(f.id);
                }
            }
        }
    }

    /// An installed family of that (lowercase) name, or one with the same metrics.
    fn installed(&self, name: &str) -> Option<String> {
        let subst = METRIC_ALIASES.iter().find(|a| a.0 == name).map_or(&[][..], |a| a.1);
        std::iter::once(&name).chain(subst).find(|s| self.families.contains_key(**s)).map(|s| s.to_string())
    }

    /// Resolves a generic family the way fontconfig does: first installed preference wins.
    /// Except that browsers have their own idea of the most common two.
    fn generic(&self, g: &str) -> Option<String> {
        let browser = match g {
            "serif" => self.installed("times new roman"),
            "sans-serif" => self.installed("arial"),
            _ => None,
        };
        if browser.is_some() {
            return browser;
        }
        let list = |f: fn(&fontconfig_parser::Alias) -> &Vec<String>| {
            self.aliases
                .iter()
                .filter(|a| a.alias.eq_ignore_ascii_case(g))
                .flat_map(f)
                .map(|n| n.to_lowercase())
                .find(|n| self.families.contains_key(n))
        };
        let builtin = GENERIC_FALLBACKS.iter().find(|f| f.0 == g).map_or(&[][..], |f| f.1);
        let builtin = || builtin.iter().map(|n| n.to_string()).find(|n| self.families.contains_key(n));
        if g == "emoji" {
            return builtin();
        }
        list(|a| &a.prefer).or_else(|| list(|a| &a.accept)).or_else(|| list(|a| &a.default)).or_else(builtin).or_else(
            || match g {
                "system-ui" => self.generic("sans-serif"),
                "cursive" | "fantasy" => self.generic("serif"),
                "monospace" => {
                    let db = self.db.as_ref()?;
                    db.faces().find(|f| f.monospaced).map(|f| f.families[0].0.to_lowercase())
                }
                _ => self.families.keys().min().cloned(),
            },
        )
    }

    fn candidate(&mut self, id: ID) -> Option<Candidate> {
        if let Some(c) = self.candidates.get(&id) {
            return Some(c.clone());
        }
        let db = self.db.as_ref()?;
        let info = db.face(id)?;
        let w = info.weight.0 as f32;
        let st = [50.0, 62.5, 75.0, 87.5, 100.0, 112.5, 125.0, 150.0, 200.0];
        let st = st[(info.stretch.to_number() as usize).clamp(1, 9) - 1];
        let mut c = Candidate {
            source: FaceSource::System(id),
            weight: (w, w),
            stretch: (st, st),
            style: match info.style {
                fontdb::Style::Normal => FontStyle::Normal,
                fontdb::Style::Italic => FontStyle::Italic,
                fontdb::Style::Oblique => FontStyle::Oblique(14.0),
            },
            slant_axis: false,
        };
        db.with_face_data(id, |data, i| {
            if let Ok(f) = FontRef::from_index(data, i) {
                for a in f.axes().iter() {
                    match &a.tag().into_bytes() {
                        b"wght" => c.weight = (a.min_value(), a.max_value()),
                        b"wdth" => c.stretch = (a.min_value(), a.max_value()),
                        b"slnt" | b"ital" => c.slant_axis = true,
                        _ => {}
                    }
                }
            }
        });
        self.candidates.insert(id, c.clone());
        Some(c)
    }

    /// Registered fonts of a family.
    fn web_candidates(&self, name: &str) -> Vec<Candidate> {
        let own = self.web.iter().enumerate().filter(|(_, w)| w.desc.family.eq_ignore_ascii_case(name));
        own.map(|(i, w)| Candidate {
                source: FaceSource::Web(i),
                weight: w.desc.weight,
                stretch: w.desc.stretch,
                style: w.desc.style,
                slant_axis: false,
            })
            .collect()
    }
    fn is_ready(&self, c: &Candidate) -> bool {
        !matches!(c.source, FaceSource::Web(i) if self.web[i].data.is_none())
    }
    /// Fonts without a file that would be used if they had one.
    fn push_pending(&self, name: &str, desc: &FontDesc, before: usize, out: &mut Vec<Pending>) {
        let web = self.web_candidates(name);
        let best = best_match(&web, desc).map(|b| (b.weight, b.stretch, b.style));
        for c in web.iter().filter(|c| Some((c.weight, c.stretch, c.style)) == best && !self.is_ready(c)) {
            let FaceSource::Web(i) = c.source else { continue };
            out.push(Pending { id: self.web[i].id, ranges: self.web[i].ranges.clone(), before, wanted: AtomicBool::new(self.web[i].wanted) });
        }
    }

    fn push_family(&mut self, name: &str, desc: &FontDesc, out: &mut Vec<(Arc<Font>, Ranges)>) {
        let lower = name.to_lowercase();
        // Registered fonts shadow installed ones of the same name.
        let mut web = self.web_candidates(name);
        web.retain(|c| self.is_ready(c));
        if !web.is_empty() {
            // Faces split by unicode-range all stay in play; the best match of each range is used.
            let best = best_match(&web, desc).map(|b| (b.weight, b.stretch, b.style));
            for c in web.iter().filter(|c| Some((c.weight, c.stretch, c.style)) == best).rev() {
                let FaceSource::Web(i) = c.source else { continue };
                let ranges = self.web[i].ranges.clone();
                if let Some(f) = self.instance(c, desc, name) {
                    out.push((f, ranges));
                }
            }
            return;
        }
        let Some(key) = is_generic(&lower).map_or_else(|| self.installed(&lower), |g| self.generic(g)) else { return };
        let ids = self.families.get(&key).cloned().unwrap_or_default();
        let cands: Vec<Candidate> = ids.into_iter().filter_map(|id| self.candidate(id)).collect();
        if let Some(best) = best_match(&cands, desc).cloned()
            && let Some(f) = self.instance(&best, desc, &key)
            && !out.iter().any(|o| o.0.id == f.id)
        {
            out.push((f, None));
        }
    }

    /// Loads a face at the location the description asks for.
    fn instance(&mut self, c: &Candidate, desc: &FontDesc, family: &str) -> Option<Arc<Font>> {
        let italic = desc.style != FontStyle::Normal;
        let weight = desc.weight.clamp(c.weight.0, c.weight.1);
        let stretch = desc.stretch.clamp(c.stretch.0, c.stretch.1);
        let synth_bold = desc.weight >= 600.0 && desc.weight - c.weight.1 >= 150.0;
        let slanted = c.style != FontStyle::Normal;
        let skew = if italic && !slanted && !c.slant_axis { 0.25 } else { 0.0 };
        let mut vars: Vec<([u8; 4], f32)> = Vec::new();
        if c.weight.0 < c.weight.1 {
            vars.push((*b"wght", weight));
        }
        if c.stretch.0 < c.stretch.1 {
            vars.push((*b"wdth", stretch));
        }
        if italic && c.slant_axis {
            let deg = if let FontStyle::Oblique(d) = desc.style { d } else { 14.0 };
            vars.extend([(*b"slnt", -deg), (*b"ital", 1.0)]);
        }
        // Optical size follows the font size, as `font-optical-sizing: auto` says.
        vars.push((*b"opsz", desc.size));
        vars.extend(desc.variations.iter().copied());
        let installed = self.installed.clone();
        let mut installed = installed.lock().unwrap();
        let (data, index): (Bytes, u32) = match c.source {
            FaceSource::Web(i) => (self.web[i].data.clone()?, 0),
            FaceSource::System(id) => {
                let (src, index) = self.db.as_ref()?.face_source(id)?;
                match src {
                    fontdb::Source::Binary(b) | fontdb::Source::SharedFile(_, b) => (b, index),
                    fontdb::Source::File(p) => {
                        let data = match installed.files.get(&p).and_then(Weak::upgrade) {
                            Some(d) => d,
                            None => {
                                let d = Arc::new(std::fs::read(&p).ok()?);
                                installed.files.insert(p, Arc::downgrade(&d));
                                d
                            }
                        };
                        (data, index)
                    }
                }
            }
        };
        let fr = FontRef::from_index((*data).as_ref(), index).ok()?;
        let axes = fr.axes();
        let loc = axes.location(vars.iter().map(|(t, v)| (skrifa::Tag::new(t), *v)));
        // `opsz` and friends only split the cache for fonts that have the axis.
        let key = format!("{:?}/{index}/{:?}/{synth_bold}/{skew}", c.source, loc.coords());
        if let Some(f) = self.fonts.get(&key) {
            return Some(f.clone());
        }
        let system = matches!(c.source, FaceSource::System(_));
        if system && let Some(f) = installed.fonts.get(&key).and_then(Weak::upgrade) {
            self.fonts.insert(key, f.clone());
            return Some(f);
        }
        let face = harfrust::Font::new(data.clone(), index)?;
        let face = face.instance_builder().normalized_coords(loc.coords().iter().copied()).build();
        let has_color = !fr.color_palettes().is_empty() || !fr.bitmap_strikes().is_empty();
        let cm = fr.charmap();
        let ascii = (0x21u32..0x7f).all(|c| cm.map(c).is_some());
        let upem = face.units_per_em().max(1) as f32;
        let coords = loc.coords().to_vec();
        let font = Arc::new(Font {
            id: NEXT_FONT.fetch_add(1, Ordering::Relaxed),
            face,
            data,
            index,
            coords,
            family: family.into(),
            synth_bold,
            skew,
            has_color,
            ascii,
            upem,
            glyphs: RwLock::default(),
            hinting: Mutex::default(),
            plans: Mutex::default(),
        });
        if system {
            installed.fonts.insert(key.clone(), Arc::downgrade(&font));
        }
        self.fonts.insert(key, font.clone());
        Some(font)
    }

    /// Finds an installed family that covers `c`.
    fn find_fallback(&self, c: char, emoji: bool, lang: &str) -> Option<String> {
        let db = self.db.as_ref()?;
        let covers = |id: ID| {
            db.with_face_data(id, |d, i| {
                FontRef::from_index(d, i).is_ok_and(|f| f.charmap().map(c).is_some_and(|g| g.to_u32() != 0))
            })
            .unwrap_or(false)
        };
        let family_covers = |n: &str| self.families.get(n).and_then(|v| v.first()).is_some_and(|&id| covers(id));
        let first = |names: &[&str]| names.iter().find(|n| family_covers(n)).map(|n| n.to_string());
        let emoji_fonts = GENERIC_FALLBACKS.iter().find(|f| f.0 == "emoji").map_or(&[][..], |f| f.1);
        if emoji && let Some(f) = first(emoji_fonts) {
            return Some(f);
        }
        let u = c as u32;
        let lang = lang.to_ascii_lowercase();
        let cjk = matches!(u, 0x1100..=0x11ff | 0x2e80..=0x9fff | 0xa960..=0xa97f | 0xac00..=0xd7ff | 0xf900..=0xfaff
            | 0xfe30..=0xfe4f | 0xff00..=0xffef | 0x20000..=0x3ffff);
        if cjk {
            let region = match u {
                0x3040..=0x30ff | 0x31f0..=0x31ff => "jp",
                0x1100..=0x11ff | 0x3130..=0x318f | 0xac00..=0xd7ff => "kr",
                _ if lang.starts_with("ja") => "jp",
                _ if lang.starts_with("ko") => "kr",
                _ if lang.contains("hk") => "hk",
                _ if lang.contains("tw") || lang.contains("hant") => "tc",
                _ => "sc",
            };
            let noto = format!("noto sans cjk {region}");
            let split = format!("noto sans {region}");
            let names = [
                noto.as_str(),
                &split,
                "source han sans",
                "wenquanyi micro hei",
                "wenquanyi zen hei",
                "microsoft yahei",
                "pingfang sc",
                "yu gothic",
                "malgun gothic",
                "droid sans fallback",
            ];
            if let Some(f) = first(&names) {
                return Some(f);
            }
        }
        if let Some(f) = first(&["noto sans", "dejavu sans", "liberation sans", "noto sans symbols", "noto sans symbols 2", "noto sans symbols2", "noto sans math"]) {
            return Some(f);
        }
        // Anything else: prefer upright, regular, proportional sans faces.
        let mut faces: Vec<_> = db.faces().collect();
        faces.sort_by_key(|f| {
            let name = f.families.first().map_or("", |n| n.0.as_str());
            let lower = name.to_lowercase();
            (
                f.style != fontdb::Style::Normal,
                f.monospaced,
                !lower.contains("sans"),
                lower.contains("serif") || lower.contains("emoji"),
                (f.weight.0 as i32 - 400).abs(),
                name.to_string(),
            )
        });
        let mut tried = std::collections::HashSet::new();
        faces
            .into_iter()
            .filter_map(|f| Some((f.id, f.families.first()?.0.to_lowercase())))
            .filter(|(_, n)| tried.insert(n.clone()))
            .find(|(id, _)| covers(*id))
            .map(|(_, n)| n)
    }
}

/// CSS font matching: stretch, then style, then weight.
fn best_match<'a>(cands: &'a [Candidate], desc: &FontDesc) -> Option<&'a Candidate> {
    let dist = |(lo, hi): (f32, f32), v: f32| if v < lo { lo - v } else if v > hi { v - hi } else { 0.0 };
    let stretch = |c: &Candidate| {
        let d = dist(c.stretch, desc.stretch);
        // Narrower fonts are tried first for normal and condensed requests.
        let wrong_side = if desc.stretch <= 100.0 { c.stretch.0 > desc.stretch } else { c.stretch.1 < desc.stretch };
        if d == 0.0 { 0.0 } else { d + if wrong_side { 1000.0 } else { 0.0 } }
    };
    let style = |c: &Candidate| match (desc.style, c.style) {
        (FontStyle::Normal, FontStyle::Normal) => 0,
        (FontStyle::Normal, FontStyle::Oblique(_)) => 1,
        (FontStyle::Normal, FontStyle::Italic) => 2,
        (FontStyle::Italic, FontStyle::Italic) | (FontStyle::Oblique(_), FontStyle::Oblique(_)) => 0,
        (_, FontStyle::Normal) => 1 + !c.slant_axis as i32,
        _ => 1,
    };
    let weight = |c: &Candidate| {
        let w = desc.weight;
        let d = dist(c.weight, w);
        if d == 0.0 {
            return 0.0;
        }
        let below = c.weight.1 < w;
        // 400..500 looks up to 500 first, then down, then up. Light looks down, bold looks up.
        let penalty = if (400.0..=500.0).contains(&w) {
            if !below && c.weight.0 <= 500.0 { 0.0 } else if below { 1000.0 } else { 2000.0 }
        } else if w < 400.0 {
            if below { 0.0 } else { 1000.0 }
        } else if below {
            1000.0
        } else {
            0.0
        };
        penalty + d
    };
    cands.iter().min_by(|a, b| {
        stretch(a).total_cmp(&stretch(b)).then(style(a).cmp(&style(b))).then(weight(a).total_cmp(&weight(b)))
    })
}

/// True for characters shown as emoji unless followed by a text variation selector.
pub fn is_emoji(c: char) -> bool {
    let u = c as u32;
    matches!(u,
        0x1f000..=0x1f0ff | 0x1f18e | 0x1f191..=0x1f19a | 0x1f1e6..=0x1f1ff | 0x1f201..=0x1f265
        | 0x1f300..=0x1f320 | 0x1f32d..=0x1f335 | 0x1f337..=0x1f37c | 0x1f37e..=0x1f393 | 0x1f3a0..=0x1f3ca
        | 0x1f3cf..=0x1f3d3 | 0x1f3e0..=0x1f3f0 | 0x1f3f4 | 0x1f3f8..=0x1f43e | 0x1f440 | 0x1f442..=0x1f4fc
        | 0x1f4ff..=0x1f53d | 0x1f54b..=0x1f567 | 0x1f57a | 0x1f595 | 0x1f596 | 0x1f5a4 | 0x1f5fb..=0x1f64f
        | 0x1f680..=0x1f6c5 | 0x1f6cc | 0x1f6d0..=0x1f6d7 | 0x1f6dc..=0x1f6df | 0x1f6eb..=0x1f6ec
        | 0x1f6f4..=0x1f6fc | 0x1f7e0..=0x1f7f0 | 0x1f90c..=0x1f9ff | 0x1fa70..=0x1faff
        | 0x231a | 0x231b | 0x23e9..=0x23ec | 0x23f0 | 0x23f3 | 0x25fd | 0x25fe | 0x2614 | 0x2615
        | 0x2648..=0x2653 | 0x267f | 0x2693 | 0x26a1 | 0x26aa | 0x26ab | 0x26bd | 0x26be | 0x26c4 | 0x26c5
        | 0x26ce | 0x26d4 | 0x26ea | 0x26f2 | 0x26f3 | 0x26f5 | 0x26fa | 0x26fd | 0x2705 | 0x270a | 0x270b
        | 0x2728 | 0x274c | 0x274e | 0x2753..=0x2755 | 0x2757 | 0x2795..=0x2797 | 0x27b0 | 0x27bf
        | 0x2b1b | 0x2b1c | 0x2b50 | 0x2b55)
}
