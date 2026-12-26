//! Shaping: from text and a font set to positioned glyphs.

use crate::font::{Font, FontContext, FontSet, is_emoji};
use crate::geom::Rect;
use harfrust::{Buffer, Direction, Feature, Script, ShapeOptions, ShapePlan, ShapePlanKey, ShaperFont, Tag};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use unicode_script::UnicodeScript;

/// One glyph as produced by shaping. Lengths are CSS pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShapedGlyph {
    pub id: u32,
    /// Byte offset into the shaped text of the cluster this glyph belongs to.
    pub cluster: u32,
    pub advance: f32,
    pub dx: f32,
    pub dy: f32,
}

/// A stretch of text in one font and direction. Glyphs are in visual order.
#[derive(Clone, Debug)]
pub struct ShapedRun {
    pub font: Arc<Font>,
    pub size: f32,
    pub rtl: bool,
    pub range: Range<usize>,
    pub glyphs: Vec<ShapedGlyph>,
}

impl ShapedRun {
    pub fn width(&self) -> f32 {
        self.glyphs.iter().map(|g| g.advance).sum()
    }
}

/// Glyphs ready to paint, relative to a baseline origin.
#[derive(Clone, Debug, PartialEq)]
pub struct GlyphRun {
    pub font: Arc<Font>,
    pub size: f32,
    pub glyphs: Vec<PosGlyph>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PosGlyph {
    pub id: u32,
    pub x: f32,
    pub y: f32,
}

impl GlyphRun {
    /// Generous ink bounds around the origin, cheap enough for culling.
    pub fn bounds(&self) -> Rect {
        let (mut x0, mut x1, mut y0, mut y1) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
        for g in &self.glyphs {
            x0 = x0.min(g.x);
            x1 = x1.max(g.x);
            y0 = y0.min(g.y);
            y1 = y1.max(g.y);
        }
        if x0 > x1 {
            return Rect::default();
        }
        let s = self.size;
        Rect::from_edges(x0 - s, y0 - s * 1.5, x1 + s * 2.0, y1 + s)
    }
}

thread_local! {
    static BUFFER: RefCell<Buffer> = RefCell::new(Buffer::new());
    static CACHE: RefCell<Cache> = RefCell::default();
}

fn script_of(c: char) -> Option<unicode_script::Script> {
    use unicode_script::Script as S;
    match c.script() {
        S::Common | S::Inherited | S::Unknown => None,
        s => Some(s),
    }
}

/// Characters that never decide which font is used.
fn is_neutral(c: char) -> bool {
    c.is_whitespace() || c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{2069}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ad}' | '\u{e0020}'..='\u{e007f}')
}

struct Item {
    range: Range<usize>,
    font: Arc<Font>,
    script: Option<unicode_script::Script>,
}

fn itemize(ctx: &FontContext, set: &FontSet, text: &str, range: Range<usize>) -> Vec<Item> {
    let Some((first, ranges)) = set.fonts.first() else { return vec![] };
    let t = &text[range.clone()];
    if !set.pending.is_empty() {
        ctx.want_for(set, t);
    }
    // Plain ASCII in the primary font is by far the most common case.
    if ranges.is_none() && t.bytes().all(|b| b.is_ascii_graphic() || b == b' ') && first.has_char('a') && first.has_char('~') {
        return vec![Item { range, font: first.clone(), script: Some(unicode_script::Script::Latin) }];
    }
    let mut items: Vec<Item> = Vec::new();
    for (i, g) in unicode_segmentation::UnicodeSegmentation::grapheme_indices(t, true) {
        let (start, end) = (range.start + i, range.start + i + g.len());
        let base = g.chars().find(|&c| !is_neutral(c));
        let script = g.chars().find_map(script_of);
        let last = items.last_mut();
        let Some(base) = base else {
            // Whitespace and controls stay with their surroundings.
            // Except spaces, whose width comes from the primary font.
            let space = g == " " && first.has_char(' ');
            match last {
                Some(l) if !space || l.font.id == first.id => l.range.end = end,
                _ if space => items.push(Item { range: start..end, font: first.clone(), script }),
                Some(l) => l.range.end = end,
                None => items.push(Item { range: start..end, font: first.clone(), script }),
            }
            continue;
        };
        let emoji = (is_emoji(base) && !g.contains('\u{fe0e}')) || g.contains('\u{fe0f}') || g.contains('\u{20e3}');
        let font = match &last {
            // Marks and common characters prefer the font already in use.
            Some(l) if !emoji && script.is_none() && !base.is_ascii() && !l.font.is_color() && l.font.has_char(base) => {
                l.font.clone()
            }
            _ => match ctx.font_for(set, base, emoji) {
                Some(f) => f,
                None => first.clone(),
            },
        };
        match last {
            Some(l) if l.font.id == font.id && (script.is_none() || l.script.is_none() || l.script == script) => {
                l.range.end = end;
                l.script = l.script.or(script);
            }
            // Leading neutrals take the font of what follows.
            Some(l) if l.script.is_none() && text[l.range.clone()].chars().all(|c| c != ' ' && is_neutral(c)) => {
                l.range.end = end;
                l.font = font;
                l.script = script;
            }
            _ => items.push(Item { range: start..end, font, script }),
        }
    }
    items
}

/// Building a plan costs more than shaping a word with it, so fonts keep theirs.
fn plan(font: &Font, direction: Direction, script: Option<Script>, lang: Option<&harfrust::Language>, features: &[Feature]) -> Arc<ShapePlan> {
    let key = ShapePlanKey::new(&font.face, script, direction).language(lang).features(features);
    let mut plans = font.plans.lock().unwrap();
    if let Some(p) = plans.iter().find(|p| key.matches(p)) {
        return p.clone();
    }
    let p = Arc::new(ShapePlan::new(&font.face, direction, script, lang, features));
    if plans.len() >= 32 {
        plans.remove(0);
    }
    plans.push(p.clone());
    p
}

/// Shaped short strings per font set and direction. Pages repeat labels, numbers and names a lot.
#[derive(Default)]
struct Cache {
    map: HashMap<(u32, bool, bool), Known>,
    len: usize,
}

type Known = HashMap<Box<str>, Vec<ShapedRun>>;

const CACHED_LEN: usize = 48;
const CACHED: usize = 4096;

/// Whether the shape of letters next to it can depend on it, as in Arabic.
fn joins(c: char) -> bool {
    matches!(c, '\u{600}'..='\u{8ff}' | '\u{200c}' | '\u{200d}')
}

/// Shapes `text[range]` in one direction. Letters may join with others in `around`. Runs come back in logical order.
pub fn shape(ctx: &FontContext, set: &FontSet, text: &str, range: Range<usize>, around: Range<usize>, rtl: bool, ligatures: bool) -> Vec<ShapedRun> {
    let part = &text[range.clone()];
    if part.len() > CACHED_LEN || text[around.start..range.start].ends_with(joins) || text[range.end..around.end].starts_with(joins) {
        return shape_new(ctx, set, text, range, around, rtl, ligatures);
    }
    let key = (set.id, rtl, ligatures);
    let known = CACHE.with_borrow(|c| c.map.get(&key)?.get(part).cloned());
    let mut runs = known.unwrap_or_else(|| {
        let runs = shape_new(ctx, set, part, 0..part.len(), 0..part.len(), rtl, ligatures);
        CACHE.with_borrow_mut(|c| {
            if c.len >= CACHED {
                *c = Cache::default();
            }
            c.len += 1;
            c.map.entry(key).or_default().insert(part.into(), runs.clone());
        });
        runs
    });
    for r in &mut runs {
        r.range = r.range.start + range.start..r.range.end + range.start;
        r.glyphs.iter_mut().for_each(|g| g.cluster += range.start as u32);
    }
    runs
}

fn shape_new(ctx: &FontContext, set: &FontSet, text: &str, range: Range<usize>, around: Range<usize>, rtl: bool, ligatures: bool) -> Vec<ShapedRun> {
    let size = set.desc.size;
    let mut features: Vec<Feature> = Vec::new();
    if !ligatures {
        features.extend([b"liga", b"clig"].map(|t| Feature::new(Tag::new(t), 0, ..)));
    }
    features.extend(set.desc.features.iter().map(|(t, v)| Feature::new(Tag::new(t), *v, ..)));
    let lang = (!set.desc.lang.is_empty()).then(|| harfrust::Language::new(&set.desc.lang)).flatten();
    let direction = if rtl { Direction::RightToLeft } else { Direction::LeftToRight };
    let items = itemize(ctx, set, text, range);
    let mut out = Vec::with_capacity(items.len());
    for it in items {
        let sf = ShaperFont::new(&it.font.face);
        let script = it.script.and_then(|s| Script::from_iso15924_tag(Tag::from_u32(s.as_iso15924_tag())));
        let plan = plan(&it.font, direction, script, lang.as_ref(), &features);
        let glyphs = BUFFER.with_borrow_mut(|buf| {
            buf.reset();
            for (i, c) in text[it.range.clone()].char_indices() {
                buf.push(c as u32, (it.range.start + i) as u32);
            }
            buf.set_pre_context(&text[around.start..it.range.start]);
            buf.set_post_context(&text[it.range.end..around.end]);
            buf.set_direction(direction);
            buf.set_script(script);
            buf.set_language(lang.clone());
            if harfrust::shape(&sf, buf, ShapeOptions::new().plan(Some(&plan)).features(&features)).is_err() {
                return Vec::new();
            }
            let k = size / it.font.units_per_em();
            // Fake bold widens the ink a little, as Skia does.
            buf.glyph_infos()
                .iter()
                .zip(buf.glyph_positions())
                .map(|(i, p)| ShapedGlyph {
                    id: i.glyph_id,
                    cluster: i.cluster,
                    advance: p.x_advance as f32 * k,
                    dx: p.x_offset as f32 * k,
                    dy: -p.y_offset as f32 * k,
                })
                .collect()
        });
        out.push(ShapedRun { font: it.font, size, rtl, range: it.range, glyphs });
    }
    out
}

/// Shapes a single line, applying bidi reordering. Returns paint-ready runs and the total width.
pub fn shape_line(ctx: &FontContext, set: &FontSet, text: &str, rtl: Option<bool>) -> (Vec<Arc<GlyphRun>>, f32) {
    use unicode_bidi::{Level, ParagraphBidiInfo};
    if text.is_empty() {
        return (Vec::new(), 0.0);
    }
    let base = rtl.map(|r| if r { Level::rtl() } else { Level::ltr() });
    let info = ParagraphBidiInfo::new(text, base);
    let (levels, runs) = info.visual_runs(0..text.len());
    let mut x = 0.0;
    let mut out = Vec::new();
    for r in runs {
        let rtl = levels[r.start].is_rtl();
        let mut shaped = shape(ctx, set, text, r, 0..text.len(), rtl, true);
        if rtl {
            shaped.reverse();
        }
        for s in shaped {
            let mut glyphs = Vec::with_capacity(s.glyphs.len());
            for g in &s.glyphs {
                glyphs.push(PosGlyph { id: g.id, x: x + g.dx, y: g.dy });
                x += g.advance;
            }
            out.push(Arc::new(GlyphRun { font: s.font, size: s.size, glyphs }));
        }
    }
    (out, x)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_to_shape() {
        let ctx = FontContext::new();
        let set = ctx.resolve(&crate::FontDesc::default());
        assert_eq!(shape_line(&ctx, &set, "", None).1, 0.0);
        assert!(shape_line(&ctx, &set, " ", None).1 > 0.0);
    }

    #[test]
    fn contexts_share_installed_fonts() {
        let a = FontContext::new();
        let fonts = [a.separate(), a.separate()].map(|c| c.resolve(&crate::FontDesc::default()).primary().cloned());
        assert_eq!(fonts[0], fonts[1]);
    }
}
