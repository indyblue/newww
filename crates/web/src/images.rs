//! `<img>`: what to show, when to load it, and its script side.

use crate::bind::*;
use crate::layout::Picture;
use crate::loader::fire_later;
use crate::shared::*;
use nw_dom::media::{MediaQueryList, source_size};
use nw_dom::{Document, MediaContext, NodeId};
use nw_js::{Args, Context, JsResult, Object, Value};
use nw_node::events::{EventInit, fire};
use std::rc::Rc;
use std::sync::Arc;

/// How far outside the window lazy images are loaded, in CSS px.
const LAZY_MARGIN: f32 = 1250.0;

/// A picture an `<img>` may show: its URL as written and pixels per CSS px.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub url: String,
    pub density: f32,
}

/// Parses `srcset`. Widths become densities for the given `sizes`.
fn candidates(srcset: &str, sizes: &str, media: &MediaContext) -> (Vec<Source>, bool) {
    let (mut out, mut widths) = (Vec::new(), None);
    let mut rest = srcset;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        if rest.is_empty() {
            return (out, widths.is_some());
        }
        let (url, after) = rest.split_at(rest.find(|c: char| c.is_ascii_whitespace()).unwrap_or(rest.len()));
        let bare = url.trim_end_matches(',');
        let (descriptors, after) = if bare == url { after.split_at(after.find(',').unwrap_or(after.len())) } else { ("", after) };
        rest = after;
        let mut density = Some(1.0);
        for d in descriptors.split_ascii_whitespace() {
            let n = d.get(..d.len() - 1).and_then(|n| n.parse::<f32>().ok()).filter(|n| *n > 0.0);
            density = match (d.as_bytes()[d.len() - 1], n) {
                (b'x', Some(n)) => Some(n),
                (b'w', Some(n)) => Some(n / *widths.get_or_insert_with(|| source_size(sizes, media).max(1.0))),
                (b'h', Some(_)) => density,
                _ => None,
            };
        }
        out.extend(density.map(|density| Source { url: bare.to_owned(), density }));
    }
}
/// The smallest picture that is sharp on the screen, or else the largest.
fn pick(list: Vec<Source>, scale: f32) -> Option<Source> {
    let sharp = |s: &Source| s.density >= scale - 0.01;
    list.into_iter().reduce(|a, b| match (sharp(&a), sharp(&b)) {
        (true, true) if b.density < a.density => b,
        (false, false) if b.density > a.density => b,
        (false, true) => b,
        _ => a,
    })
}
/// What an `<img>` should show, considering `srcset`, `sizes` and `<picture>`.
fn choose(doc: &Document, id: NodeId, media: &MediaContext) -> Option<Source> {
    let attr = |id, name| doc.attr(id, name).map(str::trim).filter(|v| !v.is_empty());
    if let Some(p) = doc.parent(id).filter(|&p| doc.element(p).is_some_and(|e| e.is("picture"))) {
        for s in doc.children(p).take_while(|&c| c != id).filter(|&c| doc.element(c).is_some_and(|e| e.is("source"))) {
            let known = attr(s, "type").is_none_or(|t| {
                let sub = t.strip_prefix("image/").unwrap_or("").to_ascii_lowercase();
                matches!(&*sub, "png" | "jpeg" | "jpg" | "gif" | "webp" | "svg+xml" | "bmp" | "x-icon" | "vnd.microsoft.icon")
            });
            if known && attr(s, "media").is_none_or(|m| MediaQueryList::parse(m).matches(media)) {
                let list = attr(s, "srcset").map(|set| candidates(set, attr(s, "sizes").unwrap_or(""), media).0);
                if let Some(found) = pick(list.unwrap_or_default(), media.scale) {
                    return Some(found);
                }
            }
        }
    }
    let (mut list, widths) = attr(id, "srcset").map(|set| candidates(set, attr(id, "sizes").unwrap_or(""), media)).unwrap_or_default();
    let address = match doc.element(id).map(|e| &**e.local_name()) {
        Some("video") => "poster",
        Some("object") => "data",
        _ => "src",
    };
    if let Some(src) = attr(id, address).filter(|_| !widths && list.iter().all(|s| s.density != 1.0)) {
        list.push(Source { url: src.to_owned(), density: 1.0 });
    }
    pick(list, media.scale)
}

impl Shared {
    /// What an `<img>`, `<object>`, `<embed>` or the poster of a `<video>` shows, or `None`
    /// while it waits to come near the window.
    pub fn image_source(&self, doc: &Document, id: NodeId) -> Option<Source> {
        if self.is_deferred(doc, id) { None } else { choose(doc, id, &self.view.media.get()) }
    }
    fn is_deferred(&self, doc: &Document, id: NodeId) -> bool {
        doc.attr(id, "loading").is_some_and(|l| l.eq_ignore_ascii_case("lazy")) && !self.loading.images.borrow().contains_key(&id)
    }
    /// Address of what an `<img>` shows and the picture. Starts loading it if needed.
    fn image_of(&self, id: NodeId) -> Option<(String, Picture)> {
        let source = self.image_source(&self.doc(), id)?;
        let url = self.resolve_url(&source.url);
        let picture = self.resources.picture(&url);
        let picture = if let Picture::Ready(p) = picture { Picture::Ready(p.with_density(source.density)) } else { picture };
        Some((url, picture))
    }
    /// Pixels of a loaded `<img>` and its size in CSS px. SVG is drawn at twice its size.
    pub fn image_pixels(&self, id: NodeId) -> Option<(Arc<nw_gfx::Image>, f32, f32)> {
        let (_, Picture::Ready(p)) = self.image_of(id)? else { return None };
        let (w, h) = Picture::Ready(p.clone()).size();
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        let image = match p {
            nw_layout::Picture::Bitmap { image, .. } => image,
            nw_layout::Picture::Svg(svg) => {
                let mut list = nw_gfx::DisplayList::new();
                svg.draw(&mut list, nw_gfx::Rect::new(0.0, 0.0, w, h), &Default::default(), &self.resources.fonts);
                let mut c = nw_gfx::Canvas::new((w * 2.0).ceil().min(8192.0) as u32, (h * 2.0).ceil().min(8192.0) as u32);
                nw_gfx::render(&list, &mut c, 2.0, None);
                Arc::new(nw_gfx::Image::from_premul(c.w, c.h, c.data))
            }
        };
        Some((image, w, h))
    }
    /// An `<img>` was created or put somewhere else.
    pub fn image_inserted(self: &Rc<Self>, ctx: &mut Context, id: NodeId) {
        let source = self.image_source(&self.doc(), id);
        if source.is_none() || self.loading.images.borrow().get(&id) != source.as_ref() {
            self.image_changed(ctx, id);
        }
    }
    pub fn image_changed(self: &Rc<Self>, ctx: &mut Context, id: NodeId) {
        self.loading.waiting.borrow_mut().retain(|w| w.0 != id);
        let Some(source) = choose(&self.doc(), id, &self.view.media.get()) else {
            self.loading.images.borrow_mut().remove(&id);
            return;
        };
        if self.is_deferred(&self.doc(), id) && self.view.layout.borrow().works() && !self.resources.is_ready(&self.resolve_url(&source.url)) {
            self.loading.lazy.borrow_mut().push(id);
            self.hooks.request_frame();
            return;
        }
        {
            let mut images = self.loading.images.borrow_mut();
            if images.len() >= 1024 && images.len().is_power_of_two() {
                images.retain(|&n, _| self.doc().get(n).is_some());
            }
            images.insert(id, source);
        }
        let Some((url, picture)) = self.image_of(id) else { return };
        match picture {
            Picture::Loading => {
                // Keeps the element alive until its event was fired.
                self.wrap(id);
                self.loading.waiting.borrow_mut().push((id, url));
            }
            Picture::Failed(_) => fire_later(ctx, self, id, "error"),
            Picture::Ready(_) => fire_later(ctx, self, id, "load"),
        }
    }
    /// The attributes of a `<source>` changed.
    pub fn picture_changed(self: &Rc<Self>, ctx: &mut Context, source: NodeId) {
        let images: Vec<_> = {
            let doc = self.doc();
            let Some(p) = doc.parent(source).filter(|&p| doc.element(p).is_some_and(|e| e.is("picture"))) else { return };
            doc.children(p).filter(|&c| doc.element(c).is_some_and(|e| e.is("img"))).collect()
        };
        for id in images {
            self.doc_mut().mark_layout_dirty(id);
            self.image_changed(ctx, id);
        }
    }
    /// Runs after layout: loads lazy images that came near, and others where the window or
    /// screen changed.
    pub fn update_images(self: &Rc<Self>, ctx: &mut Context) {
        let media = self.view.media.get();
        if self.loading.images_for.replace(media) != media {
            let changed: Vec<_> = {
                let (doc, images) = (self.doc(), self.loading.images.borrow());
                let new = |(&id, old): (&NodeId, &Source)| {
                    doc.get(id)?;
                    choose(&doc, id, &media).filter(|new| new != old).map(|new| (id, new.url != old.url, new))
                };
                images.iter().filter_map(new).collect()
            };
            for (id, load, source) in changed {
                self.doc_mut().mark_layout_dirty(id);
                self.loading.images.borrow_mut().insert(id, source);
                if load {
                    self.image_changed(ctx, id);
                }
            }
        }
        if self.loading.lazy.borrow().is_empty() {
            return;
        }
        let mut lazy = self.loading.lazy.take();
        lazy.retain(|&id| self.doc().is_connected(id) && self.is_deferred(&self.doc(), id));
        let near: Vec<_> = self.with_layout(|l, doc| {
            let near = |r: nw_gfx::Rect| {
                r.x < media.width + LAZY_MARGIN && r.right() > -LAZY_MARGIN && r.y < media.height + LAZY_MARGIN && r.bottom() > -LAZY_MARGIN
            };
            lazy.extract_if(.., |id| l.has_box(*id) && near(l.bounding_rect(doc, *id))).collect()
        });
        self.loading.lazy.borrow_mut().extend(lazy);
        for id in near {
            let source = choose(&self.doc(), id, &media);
            if let Some(source) = source {
                self.loading.images.borrow_mut().insert(id, source);
                self.doc_mut().mark_layout_dirty(id);
                self.image_changed(ctx, id);
            }
        }
    }
    /// An image was decoded, or turned out to be broken.
    pub fn image_done(self: &Rc<Self>, ctx: &mut Context, url: &str, picture: &Picture) {
        let ty = match picture {
            Picture::Failed(why) => {
                self.failed(ctx, url, why);
                "error"
            }
            _ => "load",
        };
        self.restyle_soon();
        let mut waiting = self.loading.waiting.borrow_mut();
        let done: Vec<_> = waiting.extract_if(.., |w| w.1 == url).map(|w| w.0).collect();
        drop(waiting);
        for id in done {
            if self.doc().get(id).is_some() {
                let o = self.wrap(id);
                fire(ctx, &o, "Event", ty, EventInit::default(), &[]);
            }
        }
        self.finish_load(ctx);
    }
}

pub fn setup(ctx: &mut Context, s: &Rc<Shared>) {
    fn picture(ctx: &mut Context, this: &Value) -> JsResult<Option<Picture>> {
        let h = this_element(ctx, this)?;
        let deferred = h.s.is_deferred(&h.s.doc(), h.id);
        Ok(if deferred { Some(Picture::Loading) } else { h.s.image_of(h.id).map(|i| i.1) })
    }
    fn natural(ctx: &mut Context, this: &Value) -> JsResult<(i32, i32)> {
        let (w, h) = picture(ctx, this)?.map_or((0.0, 0.0), |p| p.size());
        Ok((w.round() as i32, h.round() as i32))
    }
    /// Rendered size, else the attribute, else the natural size.
    fn size(ctx: &mut Context, this: &Value, name: &str) -> R {
        let h = this_element(ctx, this)?;
        let used = h.s.with_layout(|l, _| l.used(h.id));
        if let Some(u) = used {
            return Ok(((if name == "width" { u.width } else { u.height }).round() as i32).into());
        }
        if let Some(n) = h.s.attr(h.id, name).and_then(|v| crate::reflect::parse_int(&v)) {
            return Ok((n as f64).into());
        }
        let n = natural(ctx, this)?;
        Ok(if name == "width" { n.0 } else { n.1 }.into())
    }
    fn set_size(ctx: &mut Context, this: &Value, name: &str, v: &Value) -> R {
        let h = this_element(ctx, this)?;
        let n = num(ctx, v)? as i64;
        h.s.set_attr(ctx, h.id, name, Some(&n.to_string()));
        Ok(U)
    }
    let proto: Object = s.proto("HTMLImageElement");
    accessors(
        ctx,
        &proto,
        &[
            ("width", |ctx, this, _| size(ctx, this, "width"), |ctx, this, args| set_size(ctx, this, "width", args.at(0))),
            ("height", |ctx, this, _| size(ctx, this, "height"), |ctx, this, args| set_size(ctx, this, "height", args.at(0))),
        ],
    );
    getters(
        ctx,
        &proto,
        &[
            ("naturalWidth", |ctx, this, _| Ok(natural(ctx, this)?.0.into())),
            ("naturalHeight", |ctx, this, _| Ok(natural(ctx, this)?.1.into())),
            ("complete", |ctx, this, _| Ok((!matches!(picture(ctx, this)?, Some(Picture::Loading))).into())),
            ("currentSrc", |ctx, this, _| {
                let h = this_element(ctx, this)?;
                let source = h.s.image_source(&h.s.doc(), h.id);
                Ok(js_str(&source.map(|s| h.s.resolve_url(&s.url)).unwrap_or_default()))
            }),
        ],
    );
    methods(
        ctx,
        &proto,
        &[("decode", 0, |ctx, this, _| {
            let p = ctx.new_promise();
            match picture(ctx, this)? {
                Some(Picture::Ready(_)) => ctx.resolve_promise(&p, U),
                Some(Picture::Loading) => {
                    let Value::Object(img) = this else { return Ok(U) };
                    let (yes, no) = ctx.resolving_functions(&p);
                    let once = nw_node::events::ListenerOptions { once: true, ..Default::default() };
                    nw_node::events::add_listener(ctx, img, "load", &yes, once);
                    nw_node::events::add_listener(ctx, img, "error", &no, once);
                }
                _ => {
                    let e = exception(ctx, "EncodingError", "The source image cannot be decoded.");
                    ctx.reject_promise(&p, e);
                }
            }
            Ok(p.into())
        })],
    );
}
