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

pub use controls::{is_list_box, option_label, placeholder};
pub use paint::{Hit, Mark, PaintOptions, Position, ScrollbarHit, TextRange, parse_filter};
pub use query::{SvgBox, Used};

use nw_dom::values::{ContainerType, Overflow};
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
    /// Whether the user can scroll the page.
    fn scrolls(&self) -> bool {
        true
    }
    /// A font file for `@font-face`, by absolute URL.
    fn font(&self, _url: &str) -> FontFile {
        FontFile::Missing
    }
    /// Whether that takes no time.
    fn is_at_hand(&self, _url: &str) -> bool {
        true
    }
}

pub enum FontFile {
    Ready(Vec<u8>),
    /// On its way. The host asks for a new layout when it is there.
    Later,
    Missing,
}

/// How far the file of a `@font-face` rule is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FaceState {
    /// Nothing needs it yet.
    Unloaded,
    Loading,
    Loaded,
    Failed,
}

/// What a `@font-face` rule says about its font.
pub fn web_font(r: &nw_dom::stylesheet::FontFace) -> nw_gfx::WebFont {
    nw_gfx::WebFont {
        family: r.family.to_string(),
        weight: r.weight,
        stretch: (r.stretch.0 * 100.0, r.stretch.1 * 100.0),
        style: convert::font_style(r.style),
        unicode_range: r.unicode_range.clone(),
    }
}

struct Face {
    rule: Rc<nw_dom::stylesheet::FontFace>,
    /// In the [`FontContext`].
    id: u32,
    state: FaceState,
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
    /// Whether the user can scroll the page.
    scrolls: bool,
    /// The `@font-face` rules in effect.
    faces: Vec<Face>,
    /// Positions on screen, valid until the next layout or for one `Document::scroll_version`.
    scene: RefCell<Option<(u64, Rc<scene::Scene>)>>,
    ink: paint::InkCache,
    /// The focused control, its caret and the length of its value when the caret was last scrolled into view.
    caret: Option<(NodeId, u32, usize)>,
}

impl LayoutEngine {
    pub fn new(fonts: FontContext) -> Self {
        Self { fonts, font_cache: Default::default(), tree: Default::default(), viewport: (0.0, 0.0), scale: 1.0, lang: String::new(), scrolls: true, faces: vec![], scene: Default::default(), ink: Default::default(), caret: None }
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

    /// The `@font-face` rules in effect and how far their files are.
    pub fn font_faces(&self) -> impl Iterator<Item = (&Rc<nw_dom::stylesheet::FontFace>, FaceState)> {
        self.faces.iter().map(|f| (&f.rule, f.state))
    }
    /// Asks for the file of such a rule with the next layout, whether text needs it or not.
    pub fn want_font(&self, index: usize) {
        if let Some(f) = self.faces.get(index) {
            self.fonts.want(f.id);
        }
    }

    /// Style and layout in one go: cascades, loads web fonts, lays out, and repeats while
    /// container queries change their minds. This is all a host needs before painting.
    pub fn update(&mut self, doc: &mut Document, styles: &mut StyleEngine, res: &dyn Resources, media: &MediaContext) {
        for round in 0..4 {
            styles.update(doc, media);
            if self.sync_faces(styles, res) {
                // Units like `ch` depend on the fonts.
                styles.set_font_metrics(self.metrics());
                styles.update(doc, media);
            }
            self.layout(doc, styles, res, (media.width, media.height), media.scale);
            // Text has told by now which fonts it needs.
            if round < 3 && self.load_fonts(res) {
                styles.set_font_metrics(self.metrics());
                continue;
            }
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

    /// Announces the `@font-face` rules of the page to the text system. Returns whether there are
    /// new fonts already.
    fn sync_faces(&mut self, styles: &StyleEngine, res: &dyn Resources) -> bool {
        use nw_dom::stylesheet::FontSource;
        let rules = styles.font_faces();
        if rules.len() == self.faces.len() && rules.iter().zip(&self.faces).all(|(a, b)| Rc::ptr_eq(a, &b.rule) || *a == b.rule) {
            return false;
        }
        let mut old = std::mem::take(&mut self.faces);
        for r in rules {
            if let Some(i) = old.iter().position(|f| f.rule == *r) {
                self.faces.push(old.swap_remove(i));
                continue;
            }
            let id = self.fonts.announce(web_font(r));
            // Saves the second layout for most pages with fonts of their own.
            if r.unicode_range.is_empty() && r.sources.iter().all(|s| matches!(s, FontSource::Url { url, .. } if res.is_at_hand(url))) {
                self.fonts.want(id);
            }
            self.faces.push(Face { rule: r.clone(), id, state: FaceState::Unloaded });
        }
        old.iter().for_each(|f| self.fonts.remove(f.id));
        self.fonts.arrange(&self.faces.iter().map(|f| f.id).collect::<Vec<_>>());
        self.invalidate();
        self.load_fonts(res)
    }

    /// Gets the fonts that text needs. Returns whether there are new ones, which takes another layout.
    fn load_fonts(&mut self, res: &dyn Resources) -> bool {
        use nw_dom::stylesheet::FontSource;
        let wanted = self.fonts.wanted();
        let mut loaded = false;
        for f in self.faces.iter_mut().filter(|f| f.state != FaceState::Failed && wanted.contains(&f.id)) {
            f.state = FaceState::Failed;
            for s in &f.rule.sources {
                let FontSource::Url { url, format } = s else { continue };
                if format.as_ref().is_some_and(|f| matches!(&**f, "embedded-opentype" | "svg")) {
                    continue;
                }
                match res.font(url) {
                    FontFile::Ready(b) => {
                        if self.fonts.provide(f.id, b).is_ok() {
                            (f.state, loaded) = (FaceState::Loaded, true);
                            break;
                        }
                    }
                    FontFile::Later => {
                        f.state = FaceState::Loading;
                        break;
                    }
                    FontFile::Missing => {}
                }
            }
        }
        if loaded {
            self.invalidate();
        }
        loaded
    }

    /// Bring geometry up to date. Styles must be current (`StyleEngine::update`). Unchanged parts
    /// of the document keep their results, so calling this after every change is fine. After changes
    /// of `res` the document has to be marked.
    pub fn layout(&mut self, doc: &Document, styles: &StyleEngine, res: &dyn Resources, viewport: (f32, f32), scale: f32) {
        let lang = doc.document_element().and_then(|e| doc.attr(e, "lang")).unwrap_or("").to_string();
        if scale != self.scale || lang != self.lang {
            self.invalidate();
        }
        let scrolls = res.scrolls();
        if self.tree.is_current(doc) && (viewport, scrolls) == (self.viewport, self.scrolls) {
            return;
        }
        (self.viewport, self.scale, self.lang, self.scrolls) = (viewport, scale, lang, scrolls);
        boxes::Builder::update(&mut self.tree, doc, styles, res, scale);
        if !scrolls {
            self.tree.viewport_overflow = (Overflow::Hidden, Overflow::Hidden);
        }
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
