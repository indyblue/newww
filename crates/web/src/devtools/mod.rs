//! The Elements panel: answers the parts of the Chrome DevTools Protocol that are about the page.

mod css;
mod frames;
mod input;
mod network;
mod nodes;
mod overlay;
mod storage;

pub use network::{Network, Request};

use crate::shared::*;
use nw_dom::{MediaContext, MutationRecord, NodeId};
use nw_inspect::{Client, Domains, Frame, Handler, Json, json};
use nw_js::{Context, Object};
use nw_layout::PaintOptions;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

/// `Err` is a message for the client.
type Answer = Result<Json, String>;

/// What a debugger knows about a document. That of the page answers for those in its frames.
pub struct Devtools {
    page: Weak<Shared>,
    nodes: RefCell<nodes::Known>,
    sheets: RefCell<css::Sheets>,
    /// Shared by all documents
    numbers: Rc<RefCell<frames::Numbers>>,
    /// What the ids of style sheets start with in frames
    prefix: String,
    told: RefCell<Vec<frames::Told>>,
    overlay: RefCell<overlay::Overlay>,
    stored: RefCell<Option<storage::Known>>,
    cast: RefCell<Option<Cast>>,
    /// The HTML of the page.
    source: RefCell<Rc<str>>,
    /// Counts changes of the overlay, which mean that something needs painting.
    pub drawn: Cell<u64>,
}

/// Pictures of the page the client gets as it changes.
struct Cast {
    /// The size they must fit in.
    max: (f64, f64),
    /// What the last one shows: see [`Devtools::state`].
    from: (u64, u64, u64),
    /// The client has not seen the last one yet.
    waiting: bool,
    count: u32,
}

/// Lets a debugger look at the page of a context.
pub fn install(ctx: &mut Context, s: &Rc<Shared>) {
    let outer = s.hooks.outer.as_ref().and_then(|o| o.s.upgrade());
    let page = Rc::downgrade(s);
    let numbers = outer.as_ref().and_then(|o| Some(o.devtools.get()?.numbers.clone())).unwrap_or_default();
    let prefix = if outer.is_some() { format!("{}:", numbers.borrow_mut().of(&page, s.doc().root())) } else { String::new() };
    let d = Rc::new(Devtools {
        numbers,
        prefix,
        told: RefCell::default(),
        page,
        nodes: RefCell::default(),
        sheets: RefCell::default(),
        overlay: RefCell::default(),
        stored: RefCell::default(),
        cast: RefCell::default(),
        source: RefCell::new("".into()),
        drawn: Cell::new(0),
    });
    s.styles.borrow_mut().keep_sources();
    let network = s.hooks.network.get_or_init(Default::default);
    if let Some(n) = outer.as_ref().and_then(|o| o.hooks.network.get()) {
        network.like(n);
    }
    let _ = s.devtools.set(d.clone());
    Domains::install(ctx, d);
}

fn text<'a>(p: &'a Json, name: &str) -> Result<&'a str, String> {
    p[name].as_str().ok_or_else(|| format!("{name} expected"))
}
fn number(p: &Json, name: &str, default: f64) -> f64 {
    p[name].as_f64().unwrap_or(default)
}

impl Handler for Devtools {
    fn call(&self, ctx: &mut Context, c: &Client, method: &str, p: &Json) -> Option<Answer> {
        let s = self.page.upgrade()?;
        let (domain, name) = method.split_once('.')?;
        // Requests build on what the ones before them did.
        self.flush_frames(&s, c);
        let all = frames::documents(&s);
        for (s, d) in &all {
            d.flush_nodes(s, c);
            d.flush_network(s, c);
        }
        match domain {
            "DOM" | "CSS" if matches!(name, "enable" | "disable") => {
                all.iter().map(|(s, d)| if domain == "DOM" { d.dom(ctx, s, c, name, p) } else { d.css(ctx, s, c, name, p) }).last()?
            }
            "DOM" => {
                let (s, d) = self.concerned(ctx, &s, c, p);
                d.dom(ctx, &s, c, name, p)
            }
            "CSS" => {
                let (s, d) = self.concerned(ctx, &s, c, p);
                d.css(ctx, &s, c, name, p)
            }
            "Overlay" => self.overlay(ctx, &s, c, name, p),
            "Input" => self.input(ctx, &s, name, p),
            "Network" => self.network(&s, name, p),
            "IO" => self.io(&s, name, p),
            "DOMStorage" => self.storage(ctx, &s, name, p),
            "Storage" if matches!(name, "getStorageKey" | "getStorageKeyForFrame") => Some(Ok(self.storage_key(&s))),
            "DOMDebugger" if name == "getEventListeners" => Some(listeners(ctx, c, p)),
            "Page" if name == "getResourceTree" => Some(Ok(json!({ "frameTree": self.frame_tree(&s, c) }))),
            "Page" if name == "getResourceContent" => Some(content(&self.concerned(ctx, &s, c, p).0, p)),
            "Page" => self.cast(&s, c, name, p).or_else(|| page(ctx, &s, c, name, p)),
            _ => None,
        }
    }
    fn frame(&self, page: &Client) -> Option<Frame> {
        let s = self.page.upgrade()?;
        s.hooks.outer.as_ref()?;
        Some(Frame { id: self.frame_id(&s, page), url: s.location.href() })
    }
    fn detached(&self) {
        let Some(s) = self.page.upgrade() else { return };
        for (s, d) in frames::documents(&s) {
            d.nodes.take();
            d.sheets.take();
            d.stop_network(&s);
        }
        self.told.take();
        self.overlay.take();
        self.cast.take();
        self.stored.take();
        self.redraw(&s);
    }
    fn describe_node(&self, o: &Object) -> Option<String> {
        let h = o.host::<NodeHost>()?;
        Some(nodes::describe(&h.s.doc(), h.id))
    }
}

impl Devtools {
    /// Notes changes of the DOM to tell the client later.
    pub fn note(&self, records: &[MutationRecord]) {
        self.nodes.borrow_mut().note(records);
    }
    /// The client, for what only the page around all frames tells it.
    fn client(ctx: &Context, s: &Shared) -> Option<Client> {
        Client::of(ctx).filter(|_| s.hooks.outer.is_none())
    }
    /// Tells the client what changed.
    pub fn flush(&self, ctx: &Context, s: &Rc<Shared>) {
        let Some(c) = Self::client(ctx, s) else { return };
        self.flush_frames(s, &c);
        for (s, d) in frames::documents(s) {
            if c.enabled("DOM") {
                d.flush_nodes(&s, &c);
            }
            if c.enabled("CSS") {
                d.sync_sheets(&s, &c);
            }
            d.flush_network(&s, &c);
        }
        if c.enabled("DOMStorage") {
            self.flush_storage(s, &c);
        }
        self.send_picture(s, &c);
    }
    /// A new page starts where another one was.
    pub fn started(&self, ctx: &Context, s: &Rc<Shared>, html: &str) {
        self.source.replace(html.into());
        if let (Some(_), Some(n)) = (&s.hooks.outer, s.hooks.network.get()) {
            n.document_shown(None);
        }
        let Some(c) = Self::client(ctx, s) else { return };
        self.network_started(s, &c);
        if c.enabled("Page") {
            c.event("Page.frameStartedLoading", json!({ "frameId": c.frame() }));
            c.event("Page.frameNavigated", json!({ "frame": self.describe_frame(s, &c), "type": "Navigation" }));
        }
        if c.enabled("DOM") {
            s.doc_mut().record_mutations(true);
        }
    }
    /// `DOMContentLoaded` or `load`
    pub fn reached(&self, ctx: &Context, s: &Rc<Shared>, loaded: bool) {
        if let Some(o) = &s.hooks.outer {
            if let (false, Some(outer)) = (loaded, o.s.upgrade()) {
                outer.devtools.get().inspect(|d| d.frame_changed(o.element));
            }
            return;
        }
        let Some(c) = Self::client(ctx, s) else { return };
        if !loaded && c.enabled("DOM") {
            self.nodes.take();
            c.event("DOM.documentUpdated", json!({}));
        }
        if c.enabled("Page") {
            self.flush_network(s, &c);
            let name = if loaded { "Page.loadEventFired" } else { "Page.domContentEventFired" };
            c.event(name, json!({ "timestamp": network::now() }));
            if loaded {
                c.event("Page.frameStoppedLoading", json!({ "frameId": c.frame() }));
            }
        }
    }
    /// Changes when the page may look different.
    fn state(&self, s: &Shared) -> (u64, u64, u64) {
        (s.doc().version(), s.view.epoch.get(), self.drawn.get())
    }
    fn cast(&self, s: &Rc<Shared>, c: &Client, method: &str, p: &Json) -> Option<Answer> {
        match method {
            "startScreencast" => {
                let max = (number(p, "maxWidth", 1e4), number(p, "maxHeight", 1e4));
                *self.cast.borrow_mut() = Some(Cast { max, from: (u64::MAX, 0, 0), waiting: false, count: 0 });
                c.event("Page.screencastVisibilityChanged", json!({ "visible": true }));
            }
            "screencastFrameAck" => {
                if let Some(k) = &mut *self.cast.borrow_mut() {
                    k.waiting = false;
                }
            }
            "stopScreencast" => drop(self.cast.take()),
            _ => return None,
        }
        self.send_picture(s, c);
        Some(Ok(json!({})))
    }
    fn send_picture(&self, s: &Rc<Shared>, c: &Client) {
        let mut cast = self.cast.borrow_mut();
        let Some(k) = cast.as_mut().filter(|k| !k.waiting) else { return };
        s.update_layout();
        let from = self.state(s);
        if std::mem::replace(&mut k.from, from) == from {
            return;
        }
        let media = s.view.media.get();
        let (w, h) = (media.width as f64, media.height as f64);
        let scale = (k.max.0 / w).min(k.max.1 / h).min(media.scale as f64) / media.scale as f64;
        let Ok(mut picture) = screenshot(s, &json!({ "clip": { "scale": scale } })) else { return };
        (k.waiting, k.count) = (true, k.count + 1);
        let (x, y) = s.page_scroll();
        picture["sessionId"] = k.count.into();
        picture["metadata"] = json!({ "offsetTop": 0, "pageScaleFactor": 1, "deviceWidth": w, "deviceHeight": h, "scrollOffsetX": x, "scrollOffsetY": y });
        c.event("Page.screencastFrame", picture);
    }
    fn redraw(&self, s: &Shared) {
        self.drawn.set(self.drawn.get() + 1);
        s.hooks.request_frame();
    }
}

fn listeners(ctx: &mut Context, c: &Client, p: &Json) -> Answer {
    let target = c.value(ctx, text(p, "objectId")?)?;
    let Some(target) = target.as_object() else { return Ok(json!({ "listeners": [] })) };
    let mut out = Vec::new();
    for l in nw_node::events::listeners(ctx, target) {
        // Listeners of our own have no place in a script.
        let Some(mut place) = l.callback.as_object().and_then(|f| c.function_place(f)) else { continue };
        place["type"] = l.ty.to_string().into();
        place["useCapture"] = l.options.capture.into();
        place["passive"] = l.options.passive.into();
        place["once"] = l.options.once.into();
        place["handler"] = c.remote(ctx, &l.callback, "");
        place["originalHandler"] = place["handler"].clone();
        out.push(place);
    }
    Ok(json!({ "listeners": out }))
}

// ---------------------------------------------------------------------------------------------
// Page

/// The style sheets, scripts and pictures of a document.
fn resources(s: &Shared) -> Vec<Json> {
    let urls = |tag: &str, attr: &str| -> Vec<String> {
        let doc = s.doc();
        doc.get_elements_by_tag_name(doc.root(), tag).into_iter().filter_map(|n| Some(s.resolve_url(doc.attr(n, attr)?))).collect()
    };
    let sheets = s.styles.borrow().sheets().filter_map(|x| x.2.href.as_ref().map(|h| h.to_string())).collect::<Vec<_>>();
    let mut seen = Vec::new();
    for (list, kind, mime) in [(sheets, "Stylesheet", "text/css"), (urls("script", "src"), "Script", "text/javascript"), (urls("img", "src"), "Image", "image/*")] {
        for url in list.into_iter().filter(|u| !u.starts_with("data:")) {
            if !seen.iter().any(|r: &Json| r["url"] == *url) {
                seen.push(json!({ "url": url, "type": kind, "mimeType": mime }));
            }
        }
    }
    seen
}

/// `Page.getResourceContent`
fn content(s: &Shared, p: &Json) -> Answer {
    let url = text(p, "url")?;
    let known = s.styles.borrow();
    let sheet = known.all_sheets().into_iter().map(|x| x.0).find(|r| known.sheet_at(r).is_some_and(|x| x.href.as_deref() == Some(url)));
    if let Some(css) = sheet.and_then(|r| known.source(&r)) {
        return Ok(json!({ "content": &*css, "base64Encoded": false }));
    }
    drop(known);
    // Asking a server again could give something else and take long.
    if crate::loader::is_remote(url) {
        return Err("No resource with given URL found".into());
    }
    let bytes = crate::loader::fetch(&s.hooks, url)?;
    Ok(match String::from_utf8(bytes) {
        Ok(t) => json!({ "content": t, "base64Encoded": false }),
        Err(e) => json!({ "content": nw_node::encoding::base64_encode(e.as_bytes(), false), "base64Encoded": true }),
    })
}

fn page(ctx: &mut Context, s: &Rc<Shared>, c: &Client, name: &str, p: &Json) -> Option<Answer> {
    Some(match name {
        "getLayoutMetrics" => {
            let media = s.view.media.get();
            let (x, y) = s.page_scroll();
            let size = s.with_layout(|l, doc| doc.document_element().map_or((0.0, 0.0), |r| l.scroll_size(doc, r)));
            let layout = json!({ "pageX": x, "pageY": y, "clientWidth": media.width, "clientHeight": media.height });
            let visual = json!({ "offsetX": 0, "offsetY": 0, "pageX": x, "pageY": y, "clientWidth": media.width, "clientHeight": media.height, "scale": 1, "zoom": 1 });
            let content = json!({ "x": 0, "y": 0, "width": size.0, "height": size.1 });
            Ok(json!({ "layoutViewport": layout, "visualViewport": visual, "contentSize": content,
                "cssLayoutViewport": layout, "cssVisualViewport": visual, "cssContentSize": content }))
        }
        "getNavigationHistory" => {
            let at = s.hooks.session.position();
            let entries: Vec<_> = (0..).map_while(|i| s.hooks.session.url(i)).enumerate().map(|(i, u)| json!({ "id": i, "url": u, "userTypedURL": u, "title": "", "transitionType": "link" })).collect();
            Ok(json!({ "currentIndex": at.index, "entries": entries }))
        }
        "navigate" => text(p, "url").and_then(|url| {
            let location = ctx.global();
            let location = ctx.get(&location, "location").and_then(|l| ctx.invoke(&l, "assign", &[crate::bind::js_str(url)]));
            location.map_err(|e| ctx.describe_error(&e))?;
            Ok(json!({ "frameId": c.frame(), "loaderId": c.context().to_string() }))
        }),
        "captureScreenshot" => screenshot(s, p),
        "printToPDF" => {
            let o = |name: &str, inches: f64| (number(p, name, inches) * 96.0) as f32;
            let mut size = (o("paperWidth", 8.5), o("paperHeight", 11.0));
            if p["landscape"] == true {
                size = (size.1, size.0);
            }
            if p["preferCSSPageSize"] == true {
                size = s.css_page_size(size);
            }
            let pages = p["pageRanges"].as_str().unwrap_or("").split(',').filter_map(|r| {
                let (a, b) = r.split_once('-').unwrap_or((r, r));
                let n = |t: &str, open| if t.trim().is_empty() { Some(open) } else { t.trim().parse().ok() };
                (!r.trim().is_empty()).then_some((n(a, 1)?, n(b, usize::MAX)?))
            });
            let options = nw_gfx::PdfOptions {
                width: size.0,
                height: size.1,
                margins: ["marginTop", "marginRight", "marginBottom", "marginLeft"].map(|m| o(m, 0.4)),
                scale: number(p, "scale", 1.0).clamp(0.1, 2.0) as f32,
                pages: pages.collect(),
                ..Default::default()
            };
            let pdf = s.print(ctx, options, p["printBackground"] == true);
            Ok(json!({ "data": nw_node::encoding::base64_encode(&pdf, false) }))
        }
        _ => return None,
    })
}

fn screenshot(s: &Rc<Shared>, p: &Json) -> Answer {
    if p["format"].as_str().is_some_and(|f| f != "png") {
        return Err("Only png is supported".into());
    }
    let clip = &p["clip"];
    let media = s.view.media.get();
    let whole = p["captureBeyondViewport"] == true;
    let draw = |media: MediaContext| {
        let paint = PaintOptions { caret_visible: false, scrollbars: !whole, dark: media.dark, ..Default::default() };
        let (list, size) = if whole {
            let (list, size, _) = s.view.layout.borrow().paint_whole(&s.doc(), &s.styles.borrow(), &paint);
            (list, size)
        } else {
            let mut list = s.view.layout.borrow().paint(&s.doc(), &s.styles.borrow(), &paint);
            if let Some(d) = s.devtools.get() {
                d.draw(s, &mut list);
            }
            (list, (media.width, media.height))
        };
        let scale = media.scale * number(clip, "scale", 1.0) as f32;
        let at = |name: &str, default: f32| number(clip, name, default as f64) as f32;
        let (x, y, w, h) = (at("x", 0.0), at("y", 0.0), at("width", size.0), at("height", size.1));
        let mut moved = nw_gfx::DisplayList::new();
        moved.push(nw_gfx::Cmd::PushTransform(nw_gfx::Affine::translate(-x, -y)));
        moved.append(list);
        moved.push(nw_gfx::Cmd::PopTransform);
        let side = |v: f32| (v * scale).round().clamp(1.0, 16384.0) as u32;
        let mut canvas = nw_gfx::Canvas::new(side(w), side(h));
        canvas.data.fill(0xFFFF_FFFF);
        nw_gfx::render(&moved, &mut canvas, scale, None);
        for px in &mut canvas.data {
            *px |= 0xFF00_0000;
        }
        nw_gfx::image::encode_png(canvas.w, canvas.h, &canvas.data)
    };
    s.update_layout();
    let png = draw(media);
    Ok(json!({ "data": nw_node::encoding::base64_encode(&png, false) }))
}

/// The nodes of a detached or attached tree as the inspector shows them: without text that is only
/// white space between elements.
fn shown(doc: &nw_dom::Document, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    doc.children(id).filter(|&n| doc.node(n).as_text().is_none_or(|t| !t.trim().is_empty()))
}
