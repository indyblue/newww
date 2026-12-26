//! The real layout engine, and the images and fonts it draws.

use crate::loader::{fetch_as, is_remote, read_remote};
use crate::page::Embedder;
use crate::shared::Shared;
use crate::url::Url;
use crate::view::{Hit, Layout, Scrollbar, Used};
use nw_dom::{Document, MediaContext, NodeId, StyleEngine};
use nw_gfx::image::Frames;
use nw_gfx::{DisplayList, FontContext, Image, PageBreaks, Rect};
use nw_layout::{LayoutEngine, PaintOptions, TextRange};
use nw_node::event_loop::EventLoop;
use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone)]
pub enum Picture {
    Loading,
    Failed(String),
    Ready(nw_layout::Picture),
}
impl Picture {
    /// Natural size in CSS px.
    pub fn size(&self) -> (f32, f32) {
        match self {
            Picture::Ready(nw_layout::Picture::Bitmap { image, density }) => (image.w as f32 / density, image.h as f32 / density),
            Picture::Ready(nw_layout::Picture::Svg(s)) => match s.natural() {
                (Some(w), Some(h), _) => (w, h),
                (Some(w), None, r) => (w, r.map_or(150.0, |r| w / r)),
                (None, Some(h), r) => (r.map_or(300.0, |r| h * r), h),
                (None, None, r) => (300.0, r.map_or(150.0, |r| 300.0 / r)),
            },
            _ => (0.0, 0.0),
        }
    }
}

/// An animated GIF or WebP. The clock starts when it is first looked at.
struct Animation {
    frames: Vec<(Arc<Image>, Duration)>,
    loops: u32,
    start: Instant,
}
impl Animation {
    /// The frame to show, and when the next one is due.
    fn at(&self, now: Instant) -> (&Arc<Image>, Option<Instant>) {
        let total: Duration = self.frames.iter().map(|f| f.1).sum();
        let passed = (now - self.start).as_nanos();
        let round = passed / total.as_nanos().max(1);
        let last = self.loops > 0 && round >= self.loops as u128;
        let mut left = Duration::from_nanos((passed % total.as_nanos().max(1)) as u64);
        for (image, time) in self.frames.iter().filter(|_| !last) {
            if left < *time {
                return (image, Some(now + (*time - left)));
            }
            left -= *time;
        }
        (&self.frames[self.frames.len() - 1].0, None)
    }
}

/// Images by absolute URL, decoded on the thread pool, and fonts.
pub struct Resources {
    hooks: Rc<Embedder>,
    pub fonts: FontContext,
    /// Owner of the canvases.
    pub page: OnceCell<Weak<Shared>>,
    pub event_loop: Rc<EventLoop>,
    base: RefCell<Option<Url>>,
    images: RefCell<FxHashMap<String, Picture>>,
    animations: RefCell<FxHashMap<String, Animation>>,
    /// When something in the last painted picture changes by itself.
    pub next_frame: Cell<Option<Instant>>,
    bad_fonts: RefCell<FxHashSet<String>>,
    /// Remote fonts that arrived and wait to be picked up.
    remote_fonts: RefCell<FxHashMap<String, Vec<u8>>>,
}
impl Resources {
    pub fn new(hooks: Rc<Embedder>, fonts: FontContext, event_loop: Rc<EventLoop>) -> Resources {
        Resources {
            hooks,
            fonts,
            page: OnceCell::new(),
            event_loop,
            base: RefCell::default(),
            images: RefCell::default(),
            animations: RefCell::default(),
            next_frame: Cell::default(),
            bad_fonts: RefCell::default(),
            remote_fonts: RefCell::default(),
        }
    }
    pub fn set_base(&self, url: &str) {
        *self.base.borrow_mut() = Url::parse(url, None);
    }
    fn absolute(&self, url: &str) -> Option<String> {
        Url::parse(url, self.base.borrow().as_ref()).map(|u| u.href())
    }
    pub fn is_ready(&self, url: &str) -> bool {
        matches!(self.images.borrow().get(url), Some(Picture::Ready(_)))
    }
    /// The image behind an absolute URL. Starts loading it if needed; `Shared::image_done` hears
    /// about the end.
    pub fn picture(&self, url: &str) -> Picture {
        if let Some(p) = self.images.borrow().get(url) {
            return p.clone();
        }
        self.images.borrow_mut().insert(url.to_owned(), Picture::Loading);
        let bytes = if is_remote(url) { None } else { Some(fetch_as("Image", &self.hooks, url)) };
        let request = if bytes.is_none() { self.hooks.request_begins(url, "Image") } else { None };
        let (url, agent) = (url.to_owned(), self.hooks.user_agent());
        let u = url.clone();
        self.event_loop.spawn_blocking(
            move || match bytes {
                Some(b) => (None, b.and_then(|b| decode(&b))),
                None => {
                    let r = read_remote(&u, &agent);
                    let picture = r.as_ref().map_err(String::clone).and_then(|r| decode(r.content()?));
                    (Some(r), picture)
                }
            },
            move |ctx, (answer, r)| {
                let Some(s) = ctx.data::<Shared>() else { return };
                if let Some(a) = answer {
                    s.hooks.request_ends(request, a.as_ref());
                }
                let p = r.map_or_else(Picture::Failed, |(p, frames)| {
                    if frames.frames.len() > 1 {
                        let frames = Animation {
                            frames: frames.frames.into_iter().map(|(i, ms)| (i, Duration::from_millis(ms.max(10) as u64))).collect(),
                            loops: frames.loops,
                            start: Instant::now(),
                        };
                        s.resources.animations.borrow_mut().insert(url.clone(), frames);
                    }
                    Picture::Ready(p)
                });
                s.resources.images.borrow_mut().insert(url.clone(), p.clone());
                s.image_done(ctx, &url, &p);
            },
        );
        Picture::Loading
    }
}
fn decode(bytes: &[u8]) -> Result<(nw_layout::Picture, Frames), String> {
    let start = bytes.iter().find(|b| !b.is_ascii_whitespace() && !matches!(b, 0xEF | 0xBB | 0xBF));
    if start == Some(&b'<') {
        let none = Frames { frames: vec![], loops: 0 };
        return nw_gfx::Svg::parse(bytes).map(|s| (nw_layout::Picture::Svg(Arc::new(s)), none));
    }
    let f = nw_gfx::image::decode_frames(bytes)?;
    let image = f.frames.first().ok_or("no frames")?.0.clone();
    Ok((nw_layout::Picture::Bitmap { image, density: 1.0 }, f))
}

impl nw_layout::Resources for Resources {
    fn image(&self, url: &str) -> Option<nw_layout::Picture> {
        let known = self.images.borrow().get(url).cloned();
        let mut absolute = None;
        let picture = match known {
            Some(p) => p,
            None => self.picture(absolute.insert(self.absolute(url)?)),
        };
        let Picture::Ready(mut p) = picture else { return None };
        let animations = self.animations.borrow();
        if let nw_layout::Picture::Bitmap { image, .. } = &mut p
            && !animations.is_empty()
            && let Some(a) = animations.get(absolute.as_deref().unwrap_or(url))
        {
            let (frame, next) = a.at(Instant::now());
            *image = frame.clone();
            self.next_frame.set(self.next_frame.get().into_iter().chain(next).min());
        }
        Some(p)
    }
    fn element_image(&self, doc: &Document, id: NodeId) -> Option<nw_layout::Picture> {
        let source = self.page.get()?.upgrade()?.image_source(doc, id)?;
        self.image(&source.url).map(|p| p.with_density(source.density))
    }
    fn frame(&self, id: NodeId) -> Option<Rc<DisplayList>> {
        self.page.get()?.upgrade()?.frame_list(id)
    }
    fn node_image(&self, id: NodeId) -> Option<Arc<Image>> {
        let context = self.page.get()?.upgrade()?.context_2d(id)?;
        context.host::<crate::canvas::Context2d>().map(|c| c.image())
    }
    fn font(&self, url: &str) -> Option<Vec<u8>> {
        if self.bad_fonts.borrow().contains(url) {
            return None;
        }
        if let Some(b) = self.remote_fonts.borrow_mut().remove(url) {
            return Some(b);
        }
        // The engine asks again until it gets a font.
        self.bad_fonts.borrow_mut().insert(url.to_owned());
        let absolute = self.absolute(url)?;
        if !is_remote(&absolute) {
            return fetch_as("Font", &self.hooks, &absolute).ok();
        }
        let request = self.hooks.request_begins(&absolute, "Font");
        let (url, agent) = (url.to_owned(), self.hooks.user_agent());
        self.event_loop.spawn_blocking(
            move || read_remote(&absolute, &agent),
            move |ctx, r| {
                let Some(s) = ctx.data::<Shared>() else { return };
                s.hooks.request_ends(request, r.as_ref());
                if let Ok(bytes) = r.and_then(crate::loader::Remote::into_content) {
                    s.resources.remote_fonts.borrow_mut().insert(url.clone(), bytes);
                    s.resources.bad_fonts.borrow_mut().remove(&url);
                    s.restyle_soon();
                }
            },
        );
        None
    }
}

pub struct PageLayout {
    engine: LayoutEngine,
    resources: Rc<Resources>,
    metrics_set: bool,
}
impl PageLayout {
    pub fn new(fonts: FontContext, resources: Rc<Resources>) -> PageLayout {
        PageLayout { engine: LayoutEngine::new(fonts), resources, metrics_set: false }
    }
}

impl Layout for PageLayout {
    fn update(&mut self, doc: &mut Document, styles: &mut StyleEngine, media: &MediaContext) {
        if !std::mem::replace(&mut self.metrics_set, true) {
            styles.set_font_metrics(self.engine.metrics());
        }
        self.engine.update(doc, styles, &*self.resources, media);
    }
    fn works(&self) -> bool {
        true
    }
    fn paint(&self, doc: &Document, styles: &StyleEngine, options: &PaintOptions) -> DisplayList {
        // Only what is in view keeps the page busy.
        self.resources.next_frame.set(None);
        self.engine.paint(doc, styles, &*self.resources, options)
    }
    fn paint_whole(&self, doc: &Document, styles: &StyleEngine, options: &PaintOptions) -> (DisplayList, (f32, f32), PageBreaks) {
        self.engine.paint_whole(doc, styles, &*self.resources, options)
    }
    fn hit_test(&self, doc: &Document, styles: &StyleEngine, x: f32, y: f32) -> Option<Hit> {
        let h = self.engine.hit_test(doc, styles, x, y)?;
        let scrollbar = h.scrollbar.map(|b| Scrollbar { vertical: b.vertical, at: b.at, thumb: b.thumb, track: b.track });
        Some(Hit { node: h.node, text: h.text, scrollbar })
    }
    fn has_box(&self, node: NodeId) -> bool {
        self.engine.has_box(node)
    }
    fn client_rects(&self, doc: &Document, node: NodeId) -> Vec<Rect> {
        self.engine.client_rects(doc, node)
    }
    fn bounding_rect(&self, doc: &Document, node: NodeId) -> Rect {
        self.engine.bounding_rect(doc, node)
    }
    fn quads(&self, doc: &Document, node: NodeId) -> Option<[[(f32, f32); 4]; 4]> {
        self.engine.quads(doc, node)
    }
    fn fonts_for(&self, style: &nw_dom::ComputedStyle, text: &str) -> Vec<(String, usize)> {
        self.engine.fonts_for(style, text).into_iter().map(|(f, n)| (f.family.clone(), n)).collect()
    }
    fn svg_box(&self, doc: &Document, styles: &StyleEngine, node: NodeId) -> Option<nw_layout::SvgBox> {
        self.engine.svg_box(doc, styles, node)
    }
    fn offset_parent(&self, doc: &Document, node: NodeId) -> Option<NodeId> {
        self.engine.offset_parent(doc, node)
    }
    fn offset_box(&self, doc: &Document, node: NodeId) -> Rect {
        self.engine.offset_box(doc, node)
    }
    fn client_box(&self, doc: &Document, node: NodeId) -> Rect {
        self.engine.client_box(doc, node)
    }
    fn scroll_size(&self, doc: &Document, node: NodeId) -> (f32, f32) {
        self.engine.scroll_size(doc, node)
    }
    fn scroll_offset(&self, doc: &Document, node: NodeId) -> (f32, f32) {
        self.engine.scroll_offset(doc, node)
    }
    fn scroll_range(&self, doc: &Document, node: NodeId, user: bool) -> ((f32, f32), (f32, f32)) {
        self.engine.scroll_range(doc, node, user)
    }
    fn is_none(&self) -> bool {
        false
    }
    fn grid_tracks(&self, node: NodeId, columns: bool) -> Option<String> {
        self.engine.grid_tracks(node, columns)
    }
    fn used(&self, node: NodeId) -> Option<Used> {
        let u = self.engine.used(node)?;
        Some(Used { width: u.width, height: u.height, margin: u.margin, border: u.border, padding: u.padding })
    }
    fn reveal(&self, doc: &Document, node: NodeId, rect: Rect, align: Option<f32>) -> Vec<(NodeId, f32, f32)> {
        self.engine.reveal(doc, node, rect, align)
    }
    fn caret_rect(&self, doc: &Document, at: (NodeId, u32)) -> Option<Rect> {
        self.engine.caret_rect(doc, at)
    }
    fn range_rects(&self, doc: &Document, start: (NodeId, u32), end: (NodeId, u32)) -> Vec<Rect> {
        self.engine.range_rects(doc, &TextRange { start, end })
    }
    fn position_at(&self, doc: &Document, styles: &StyleEngine, x: f32, y: f32, within: Option<NodeId>) -> Option<(NodeId, u32)> {
        self.engine.position_at(doc, styles, x, y, within)
    }
}
