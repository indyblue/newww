//! Layout, painting and geometry queries for documents from `nw-dom`, drawn with `nw-gfx`.

mod background;
mod boxes;
mod cache;
mod controls;
mod columns;
mod convert;
mod counters;
mod flow;
mod geometry;
mod inline;
mod paint;
mod query;
mod scene;
mod svgdom;
mod table;
mod widgets;

pub use paint::{Hit, PaintOptions, Position, ScrollbarHit, TextRange};
pub use query::{SvgBox, Used};

use nw_dom::values::ContainerType;
use nw_dom::{Document, MediaContext, NodeId, StyleEngine};
use nw_gfx::{FontContext, Image};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

/// A decoded image together with its pixel density.
#[derive(Clone, Debug)]
pub enum Picture {
    /// `density` is image pixels per CSS px (2.0 for a `@2x` image).
    Bitmap { image: Arc<Image>, density: f32 },
    Svg(Arc<nw_gfx::Svg>),
}

impl Picture {
    /// The same picture with other pixels per CSS px.
    pub fn with_density(self, density: f32) -> Picture {
        if let Picture::Bitmap { image, .. } = self { Picture::Bitmap { image, density } } else { self }
    }
    pub(crate) fn natural(&self) -> boxes::Natural {
        match self {
            Picture::Bitmap { image, density } => {
                let (w, h) = (image.w as f32 / density, image.h as f32 / density);
                boxes::Natural { w: Some(w), h: Some(h), ratio: (w > 0.0 && h > 0.0).then_some(w / h) }
            }
            Picture::Svg(s) => {
                let (w, h, ratio) = s.natural();
                boxes::Natural { w, h, ratio }
            }
        }
    }
}

/// Supplies what the document refers to but does not contain. Return `None` while loading.
pub trait Resources {
    /// An image by URL, as written in the document or stylesheet.
    fn image(&self, _url: &str) -> Option<Picture> {
        None
    }
    /// What an `<img>` or image button shows.
    fn element_image(&self, doc: &Document, node: NodeId) -> Option<Picture> {
        doc.attr(node, "src").filter(|u| !u.trim().is_empty()).and_then(|u| self.image(u))
    }
    /// What an `<iframe>` shows, from the corner of its content box.
    fn frame(&self, _node: NodeId) -> Option<Rc<nw_gfx::DisplayList>> {
        None
    }
    /// Current pixels of a `<canvas>` or `<video>`.
    fn node_image(&self, _node: NodeId) -> Option<Arc<Image>> {
        None
    }
    /// A font file for `@font-face`, by absolute URL.
    fn font(&self, _url: &str) -> Option<Vec<u8>> {
        None
    }
}

/// No images at all.
impl Resources for () {}

pub struct LayoutEngine {
    fonts: FontContext,
    font_cache: flow::FontCache,
    tree: boxes::Tree,
    viewport: (f32, f32),
    scale: f32,
    lang: String,
    /// `@font-face` rules seen, and the urls still to load.
    faces: Vec<Rc<nw_dom::stylesheet::FontFace>>,
    waiting: Vec<usize>,
    /// Positions on screen, valid until the next layout or for one `Document::scroll_version`.
    scene: RefCell<Option<(u64, Rc<scene::Scene>)>>,
    ink: paint::InkCache,
    /// The focused control, its caret and the length of its value when the caret was last scrolled into view.
    caret: Option<(NodeId, u32, usize)>,
}

impl LayoutEngine {
    pub fn new(fonts: FontContext) -> Self {
        Self { fonts, font_cache: Default::default(), tree: Default::default(), viewport: (0.0, 0.0), scale: 1.0, lang: String::new(), faces: vec![], waiting: vec![], scene: Default::default(), ink: Default::default(), caret: None }
    }

    pub fn fonts(&self) -> &FontContext {
        &self.fonts
    }

    /// Drop everything cached, for example after registering web fonts.
    pub fn invalidate(&mut self) {
        self.font_cache.clear();
        self.tree = Default::default();
        *self.scene.get_mut() = None;
        self.ink.get_mut().clear();
    }

    /// Font metrics for `StyleEngine::set_font_metrics`.
    pub fn metrics(&self) -> nw_dom::MetricsFn {
        let fonts = self.fonts.clone();
        Box::new(move |f| {
            let m = fonts.resolve(&convert::font_desc(f, "")).metrics;
            nw_dom::css::FontMetrics { ex: m.x_height, ch: m.zero_width, cap: m.cap_height, ic: m.ideograph_width }
        })
    }

    /// Style and layout in one go: cascades, loads web fonts, lays out, and repeats while
    /// container queries change their minds. This is all a host needs before painting.
    pub fn update(&mut self, doc: &mut Document, styles: &mut StyleEngine, res: &dyn Resources, media: &MediaContext) {
        for _ in 0..3 {
            styles.update(doc, media);
            if self.load_fonts(styles, res) {
                // Units like `ch` depend on the fonts.
                styles.set_font_metrics(self.metrics());
                styles.update(doc, media);
            }
            self.layout(doc, styles, res, (media.width, media.height), media.scale);
            for b in &self.tree.boxes {
                if b.part == boxes::Part::Main && b.style.layout.container_type != ContainerType::Normal {
                    let e = b.d.border.plus(&b.d.padding);
                    styles.set_container_size(doc, b.node, b.d.w - e.w(), b.d.h - e.h());
                }
            }
            if !styles.needs_update(doc) {
                break;
            }
        }
        doc.clear_all_layout_flags();
        self.follow_caret(doc);
    }

    /// Scroll the focused text control so that its caret is visible after it moved.
    fn follow_caret(&mut self, doc: &mut Document) {
        let now = doc.focused().and_then(|n| {
            let f = doc.element(n)?.form()?;
            let at = if f.selection_direction == nw_dom::SelectionDirection::Backward { f.selection_start } else { f.selection_end };
            Some((n, at, doc.value(n).len()))
        });
        let old = std::mem::replace(&mut self.caret, now);
        if old == now {
            return;
        }
        // Single-line fields show their start again when the focus leaves.
        if let Some((n, ..)) = old
            && now.is_none_or(|c| c.0 != n)
            && doc.element(n).is_some_and(|e| e.is("input"))
        {
            doc.set_scroll(n, 0.0, 0.0);
        }
        if let Some((n, at, _)) = now
            && let Some(mut r) = self.caret_rect(doc, (n, at))
        {
            r.w = 1.0;
            if let Some(&(m, x, y)) = self.reveal(doc, n, r, None).first()
                && m == n
            {
                doc.set_scroll(n, x, y);
            }
        }
    }

    /// Register `@font-face` fonts as they become available. Tells whether there are other fonts now.
    fn load_fonts(&mut self, styles: &StyleEngine, res: &dyn Resources) -> bool {
        use nw_dom::stylesheet::FontSource;
        let faces = styles.font_faces();
        let mut changed = false;
        if faces.len() != self.faces.len() || faces.iter().zip(&self.faces).any(|(a, b)| !Rc::ptr_eq(a, b) && a != b) {
            self.faces = faces.to_vec();
            self.waiting = (0..faces.len()).collect();
            self.fonts.clear_registered();
            changed = true;
        }
        let (fonts, all) = (&self.fonts, &self.faces);
        self.waiting.retain(|&i| {
            let f = &all[i];
            for s in &f.sources {
                let FontSource::Url { url, .. } = s else { continue };
                let Some(bytes) = res.font(url) else { continue };
                let desc = nw_gfx::WebFont {
                    family: f.family.to_string(),
                    weight: f.weight,
                    stretch: (f.stretch.0 * 100.0, f.stretch.1 * 100.0),
                    style: convert::font_style(f.style),
                    unicode_range: f.unicode_range.clone(),
                };
                if fonts.register(desc, bytes).is_ok() {
                    changed = true;
                    return false;
                }
            }
            true
        });
        if changed {
            self.invalidate();
        }
        changed
    }

    /// Bring geometry up to date. Styles must be current (`StyleEngine::update`). Unchanged parts
    /// of the document keep their results, so calling this after every change is fine.
    pub fn layout(&mut self, doc: &Document, styles: &StyleEngine, res: &dyn Resources, viewport: (f32, f32), scale: f32) {
        let lang = doc.document_element().and_then(|e| doc.attr(e, "lang")).unwrap_or("").to_string();
        if scale != self.scale || lang != self.lang {
            self.invalidate();
        }
        (self.viewport, self.scale, self.lang) = (viewport, scale, lang);
        boxes::Builder::update(&mut self.tree, doc, styles, res);
        *self.scene.get_mut() = None;
        flow::Layouter {
            t: &mut self.tree,
            fonts: &self.fonts,
            font_cache: &mut self.font_cache,
            lang: &self.lang,
            viewport,
            content_offset: (0.0, 0.0),
            touched: false,
        }
        .run();
    }
}
