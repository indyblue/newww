//! `<iframe>`: a page inside a page, with a context, document and event loop of its own. Pages of
//! the same site reach into each other directly; others can only post messages.
//!
//! [`Page`] drives its frames: it lets them run after its own tasks, hands input on to them and
//! takes up what they ask for.

use crate::bind::*;
use crate::loader::{is_file, not_allowed};
use crate::page::{ConsoleLevel, Embedder, Event, Navigation, Page};
use crate::shared::*;
use crate::url::Url;
use nw_dom::{MediaContext, NodeId};
use nw_gfx::{DisplayList, Rect};
use nw_js::{ALL, Context, Host, JsResult, Object, Value};
use nw_node::event_loop::enter;
use nw_node::events::{EventInit, fire};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

const MAX_DEPTH: usize = 8;
/// How long a click lets a frame of another site navigate the page around it.
const ACTIVATION: Duration = Duration::from_secs(5);
/// Windows of the past that scripts may still have a hold of.
const MAX_RETIRED: usize = 8;

/// Where a frame is, as seen from inside.
pub struct Outer {
    pub s: Weak<Shared>,
    pub element: NodeId,
    /// `None` without a `sandbox` attribute.
    sandbox: RefCell<Option<String>>,
    /// `scrolling=no`
    pub fixed: Cell<bool>,
}
impl Outer {
    pub fn allows(&self, what: &str) -> bool {
        self.sandbox.borrow().as_ref().is_none_or(|s| s.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case(what)))
    }
}

enum Source {
    Url(String, Option<crate::Post>),
    Html(String),
}

pub struct Frame {
    pub element: NodeId,
    page: RefCell<Page>,
    hooks: Rc<Embedder>,
    /// To load once the script that asked for it is done.
    pending: RefCell<Option<Source>>,
    /// Something other than the empty first document is on its way.
    loading: Cell<bool>,
    activated: Cell<Option<Instant>>,
    /// Tab led here, backwards or not.
    pub enter: Cell<Option<bool>>,
    list: RefCell<Option<Rc<DisplayList>>>,
}
impl Frame {
    pub(crate) fn read<T>(&self, f: impl FnOnce(&Page) -> T) -> T {
        f(&self.page.borrow())
    }
    fn go(&self, to: Source, around: &Shared) {
        if matches!(&to, Source::Url(u, _) if u.starts_with("javascript:")) && self.shared().is_none_or(|s| s.site != around.site) {
            return;
        }
        self.loading.set(true);
        self.pending.replace(Some(to));
        around.hooks.request_frame();
    }
    /// The document it shows.
    pub fn shared(&self) -> Option<Rc<Shared>> {
        self.hooks.shown.borrow().upgrade()
    }
}

/// Whether a document comes from a file, itself or by the page that made it.
pub fn is_local(url: &Url, outer: Option<&Outer>) -> bool {
    match url.scheme.as_str() {
        "file" => true,
        "about" | "blob" => outer.and_then(|o| o.s.upgrade()).is_some_and(|s| s.local),
        _ => false,
    }
}
/// What a page may see of another: pages with the same second string can use each other's
/// objects. The first is the public `origin`.
pub fn identity(url: &Url, outer: Option<&Outer>) -> (String, String) {
    thread_local!(static COUNT: Cell<u32> = const { Cell::new(0) });
    let opaque = || {
        let n = COUNT.replace(COUNT.get() + 1);
        ("null".to_owned(), format!("opaque:{n}"))
    };
    match (url.scheme.as_str(), outer) {
        (_, Some(o)) if !o.allows("allow-same-origin") => opaque(),
        ("about" | "blob", Some(o)) => o.s.upgrade().map_or_else(opaque, |s| (s.origin.clone(), s.site.clone())),
        ("data", _) => opaque(),
        _ => (url.origin(), format!("{}://{}", url.scheme, url.host_port())),
    }
}

/// The window of another page as scripts of `from` see it. For pages of other sites that is an object with little on it, made
/// for `from` alone: one shared by several would lead them to each other's functions.
pub fn window_of(ctx: &mut Context, from: &Shared, target: &Rc<Shared>) -> Value {
    if from.site == target.site {
        return target.window.borrow().as_ref().map_or(Value::Null, Into::into);
    }
    let is_target = |o: &&Object| o.host::<RemoteWindow>().is_some_and(|w| w.0.ptr_eq(&Rc::downgrade(target)));
    if let Some(o) = from.remotes.borrow().iter().find(is_target) {
        return o.into();
    }
    let Some(realm) = from.realm.borrow().upgrade() else { return Value::Null };
    let o = ctx.with_realm(&realm, |ctx| remote_window(ctx, target));
    let mut remotes = from.remotes.borrow_mut();
    remotes.retain(|o| o.host::<RemoteWindow>().is_some_and(|w| w.0.strong_count() > 0));
    remotes.push(o.clone());
    o.into()
}
fn remote_window(ctx: &mut Context, target: &Rc<Shared>) -> Object {
    let o = ctx.new_object();
    let o = ctx.new_host(RemoteWindow(Rc::downgrade(target)), o);
    let own: Value = (&o).into();
    ctx.def(&o, "closed", false, ALL);
    for name in ["self", "window", "frames"] {
        ctx.def(&o, name, own.clone(), ALL);
    }
    methods(ctx, &o, &[("postMessage", 1, crate::window::post_message), ("focus", 0, |_, _, _| Ok(U)), ("blur", 0, |_, _, _| Ok(U)), ("close", 0, |_, _, _| Ok(U))]);
    // `location` can be set, but not read.
    let place = ctx.new_object();
    let place = ctx.new_host(RemoteWindow(Rc::downgrade(target)), place);
    methods(ctx, &place, &[("assign", 1, send_to), ("replace", 1, send_to)]);
    ctx.accessor(&place, "href", None, Some(send_to), ALL);
    let get: nw_js::function::NativeDataFn = |_, _, _, d| Ok(d[0].clone());
    data_accessor(ctx, &o, "location", get, Some(|ctx, this, args, _| send_to(ctx, this, args)), vec![place.into()]);
    o
}
/// Navigates another window, if it is around the caller or inside.
fn send_to(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let url = str_arg(ctx, args, 0)?;
    let target = this.as_object().and_then(|o| o.host::<RemoteWindow>()).and_then(|w| w.0.upgrade());
    let (Some(target), Some(from)) = (target, ctx.home().data::<Shared>()) else { return Ok(U) };
    let url = from.resolve_url(&url);
    if !from.may_load(&url) {
        return Ok(U);
    }
    let is = |s: Option<Rc<Shared>>| s.is_some_and(|s| Rc::ptr_eq(&s, &target));
    let inside = from.frames.borrow().iter().find(|f| is(f.shared())).cloned();
    if let Some(f) = inside {
        f.go(Source::Url(url, None), &from);
    } else if from.hooks.outer.is_some() {
        let parent = is(from.hooks.outer.as_ref().and_then(|o| o.s.upgrade()));
        from.hooks.navigate(&Navigation { url, target: if parent { "_parent" } else { "_top" }.into(), post: None });
    }
    Ok(U)
}
pub struct RemoteWindow(pub Weak<Shared>);
impl Host for RemoteWindow {}

/// `parent`, `top` and `frameElement`.
pub fn setup(ctx: &mut Context, s: &Rc<Shared>) {
    let g = ctx.global();
    s.window.replace(Some(g.clone()));
    let Some(outer) = &s.hooks.outer else { return };
    let Some(parent) = outer.s.upgrade() else { return };
    let mut top = parent.clone();
    while let Some(up) = top.hooks.outer.as_ref().and_then(|o| o.s.upgrade()) {
        top = up;
    }
    for (name, target) in [("parent", &parent), ("top", &top)] {
        let w = window_of(ctx, s, target);
        ctx.def(&g, name, w, ALL);
    }
    if let Some(name) = parent.attr(outer.element, "name") {
        let _ = ctx.put(&g, "name", js_str(&name));
    }
    if s.site == parent.site {
        ctx.def(&g, "frameElement", parent.wrap(outer.element), ALL);
    }
}

fn this_frame(ctx: &mut Context, this: &Value) -> JsResult<Option<(Rc<Shared>, Rc<Shared>)>> {
    let h = this_element(ctx, this)?;
    Ok(h.s.frame_of(h.id).and_then(|f| {
        f.hooks.reached.set(true);
        f.shared()
    }).map(|inner| (h.s.clone(), inner)))
}
pub fn content_window(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    Ok(match this_frame(ctx, this)? {
        Some((s, inner)) => window_of(ctx, &s, &inner),
        None => Value::Null,
    })
}
pub fn content_document(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let inner = this_frame(ctx, this)?.filter(|(s, inner)| s.site == inner.site);
    Ok(inner.map_or(Value::Null, |(_, inner)| inner.document().into()))
}

impl Shared {
    pub fn frame_of(&self, id: NodeId) -> Option<Rc<Frame>> {
        self.frames.borrow().iter().find(|f| f.element == id).cloned()
    }
    /// This document and those of all frames in it.
    pub fn documents(self: &Rc<Self>) -> Vec<Rc<Shared>> {
        let mut all = vec![self.clone()];
        let mut i = 0;
        while let Some(s) = all.get(i) {
            let inner: Vec<_> = s.frames.borrow().iter().filter_map(|f| f.shared()).collect();
            all.extend(inner);
            i += 1;
        }
        all
    }
    /// The frames as `window.frames` has them.
    fn frames_in_order(&self) -> Vec<Rc<Frame>> {
        let mut all = self.frames.borrow().clone();
        let doc = self.doc();
        all.sort_by(|a, b| doc.compare_order(a.element, b.element).unwrap_or(std::cmp::Ordering::Equal));
        all
    }
    /// `window[0]` or `window.name` for frames.
    pub fn frame_window(self: &Rc<Self>, ctx: &mut Context, index: Option<usize>, name: &str) -> Option<Value> {
        let all = self.frames_in_order();
        let found = match index {
            Some(i) => all.get(i),
            None => all.iter().find(|f| !name.is_empty() && self.doc().attr(f.element, "name") == Some(name)),
        }?;
        found.hooks.reached.set(true);
        let inner = found.shared()?;
        Some(window_of(ctx, self, &inner))
    }
    /// What the frame should show, going by its attributes. `None` for nothing.
    fn frame_source(&self, id: NodeId) -> Option<Source> {
        if let Some(html) = self.attr(id, "srcdoc") {
            return Some(Source::Html(html));
        }
        let url = self.resolve_url(self.attr(id, "src").as_deref().map(str::trim).filter(|s| !s.is_empty())?);
        let parsed = Url::parse(&url, None)?;
        if parsed.scheme == "about" || !self.may_load(&url) {
            return None;
        }
        // A page does not contain itself.
        let page = |u: &str| u.split('#').next().unwrap_or("").to_owned();
        let mut around = Some(self.location.href());
        let mut outer = self.hooks.outer.as_ref().and_then(|o| o.s.upgrade());
        while let Some(u) = around {
            if page(&u) == page(&url) {
                return None;
            }
            around = outer.as_ref().map(|s| s.location.href());
            outer = outer.and_then(|s| s.hooks.outer.as_ref()?.s.upgrade());
        }
        Some(Source::Url(url, None))
    }
    /// An `<iframe>` came into the document. Its window is there right away, empty at first.
    pub fn frame_inserted(self: &Rc<Self>, ctx: &mut Context, id: NodeId) {
        if self.frame_of(id).is_some() || !self.doc().is_connected(id) {
            return;
        }
        let depth = std::iter::successors(self.hooks.outer.as_ref().and_then(|o| o.s.upgrade()), |s| s.hooks.outer.as_ref()?.s.upgrade()).count();
        if depth >= MAX_DEPTH {
            return;
        }
        let outer = Outer { s: Rc::downgrade(self), element: id, sandbox: RefCell::new(self.attr(id, "sandbox")), fixed: Cell::default() };
        let page = Page::embedded(ctx, self, outer);
        let pending = self.frame_source(id);
        let frame = Frame {
            element: id,
            hooks: page.embedder(),
            page: RefCell::new(page),
            loading: Cell::new(pending.is_some()),
            pending: RefCell::new(pending),
            activated: Cell::default(),
            enter: Cell::default(),
            list: RefCell::default(),
        };
        // Its wrapper stays, for events and the owner of the window.
        self.wrap(id);
        self.frames.borrow_mut().push(Rc::new(frame));
        self.hooks.request_frame();
    }
    /// `src` or `srcdoc` changed.
    pub fn frame_changed(&self, id: NodeId) {
        let Some(f) = self.frame_of(id) else { return };
        if let Some(o) = &f.hooks.outer {
            *o.sandbox.borrow_mut() = self.attr(id, "sandbox");
        }
        f.go(self.frame_source(id).unwrap_or(Source::Html(String::new())), self);
    }
    /// Closes the frames that left the document.
    pub fn frames_removed(&self) {
        if self.frames.borrow().is_empty() {
            return;
        }
        let gone: Vec<_> = {
            let doc = self.doc();
            self.frames.borrow_mut().extract_if(.., |f| doc.get(f.element).is_none() || !doc.is_connected(f.element)).collect()
        };
        self.closing.borrow_mut().extend(gone);
    }
    /// Whether `load` has to wait for a frame.
    pub fn frames_loading(&self) -> bool {
        self.frames.borrow().iter().any(|f| f.loading.get())
    }
    /// The painted content of a frame.
    pub fn frame_list(&self, id: NodeId) -> Option<Rc<DisplayList>> {
        self.frame_of(id)?.list.borrow().clone()
    }
    /// Content box in the viewport.
    pub fn content_rect(&self, id: NodeId) -> Option<Rect> {
        self.with_layout(|l, doc| {
            let (r, u) = (l.bounding_rect(doc, id), l.used(id)?);
            let edge = |i: usize| u.border[i] + u.padding[i];
            Some(Rect::new(r.x + edge(3), r.y + edge(0), (r.w - edge(1) - edge(3)).max(0.0), (r.h - edge(0) - edge(2)).max(0.0)))
        })
    }

    /// As in browsers, only documents from files get to load or show files.
    pub fn may_load(&self, url: &str) -> bool {
        self.local || !is_file(url)
    }

    /// Follows a link or submits a form. A target may be the name of a frame of this window.
    pub fn navigate(self: &Rc<Self>, n: &Navigation) {
        if !self.may_load(&n.url) {
            self.hooks.emit(Event::Console(ConsoleLevel::Error, not_allowed(&n.url)));
            return;
        }
        fn find(s: &Shared, name: &str) -> Option<Rc<Frame>> {
            let all = s.frames.borrow().clone();
            let own = all.iter().find(|f| s.doc().attr(f.element, "name") == Some(name)).cloned();
            own.or_else(|| all.iter().find_map(|f| find(&*f.shared()?, name)))
        }
        if !n.target.is_empty() && !n.target.starts_with('_') {
            let mut top = None;
            while let Some(up) = top.as_ref().unwrap_or(self).hooks.outer.as_ref().and_then(|o| o.s.upgrade()).filter(|s| s.site == self.site) {
                top = Some(up);
            }
            if let Some(f) = find(top.as_ref().unwrap_or(self), &n.target) {
                return f.go(Source::Url(n.url.clone(), n.post.clone()), self);
            }
        }
        if n.url.starts_with("javascript:") {
            if matches!(n.target.as_str(), "" | "_self") {
                let (s, url) = (self.clone(), n.url.clone());
                self.resources.event_loop.add_timer(std::time::Duration::ZERO, false, move |ctx| {
                    s.run_url(ctx, &url);
                    Ok(())
                });
            }
            return;
        }
        self.hooks.navigate(n);
    }
}

/// Takes a node of another window out of its place there and gives a copy of it for this one.
pub fn import_foreign(ctx: &mut Context, s: &Rc<Shared>, h: &NodeHost) -> NodeId {
    let copy = copy_foreign(ctx, s, h);
    let text = "A node of another window was copied. Changes to the original do not show; create it with the document it is for.";
    s.hooks.emit(Event::Console(ConsoleLevel::Warn, text.into()));
    if h.s.doc().parent(h.id).is_some() {
        h.s.remove(ctx, h.id);
    }
    copy
}
/// A copy of a node of another window.
pub fn copy_foreign(ctx: &mut Context, s: &Rc<Shared>, h: &NodeHost) -> NodeId {
    let html = {
        let doc = h.s.doc();
        if let Some(t) = doc.text(h.id) { Err(t.to_owned()) } else { Ok(if doc.element(h.id).is_some() { doc.outer_html(h.id) } else { doc.inner_html(h.id) }) }
    };
    let html = match html {
        Ok(h) => h,
        Err(text) => return s.doc_mut().create_text(&text),
    };
    let body = s.doc_mut().create_element("template");
    let f = s.fragment(ctx, body, &html, true);
    let mut doc = s.doc_mut();
    let children: Vec<_> = doc.children(f).collect();
    match children[..] {
        [one] => {
            doc.remove(one);
            one
        }
        _ => f,
    }
}

// ---------------------------------------------------------------------------------------------
// What a page does for its frames

/// Mouse and selection state that concerns frames.
#[derive(Default)]
pub struct Routing {
    /// The frame under the pointer.
    pub over: Option<Rc<Frame>>,
    /// It keeps the pointer while a button is down.
    pub pressed: bool,
    /// The frame whose `<select>` is open.
    pub select: Option<Rc<Frame>>,
}

impl Page {
    pub(crate) fn inspect_frames(&self) {
        self.frames().iter().for_each(|f| f.page.borrow_mut().inspect());
    }
    fn frames(&self) -> Vec<Rc<Frame>> {
        self.shared().frames.borrow().clone()
    }
    /// Runs `f` for a frame, then takes up what the frame wants.
    pub(crate) fn in_frame<T>(&mut self, frame: &Rc<Frame>, f: impl FnOnce(&mut Page) -> T) -> T {
        let r = f(&mut frame.page.borrow_mut());
        self.after();
        r
    }
    /// The frame at a point, and the point as seen from inside.
    pub(crate) fn frame_at(&self, x: f64, y: f64) -> Option<(Rc<Frame>, f64, f64)> {
        let s = self.shared();
        if s.frames.borrow().is_empty() || s.is_dragging() {
            return None;
        }
        let f = s.frame_of(s.hit_test(x, y).filter(|h| h.scrollbar.is_none())?.node)?;
        let r = s.content_rect(f.element)?;
        let (fx, fy) = (x - r.x as f64, y - r.y as f64);
        (fx >= 0.0 && fy >= 0.0 && fx < r.w as f64 && fy < r.h as f64).then_some((f, fx, fy))
    }
    /// A point as seen from inside a frame, which need not be there.
    pub(crate) fn seen_from(&self, frame: &Frame, x: f64, y: f64) -> (f64, f64) {
        self.shared().content_rect(frame.element).map_or((x, y), |r| (x - r.x as f64, y - r.y as f64))
    }
    /// The frame that has the keyboard focus.
    pub(crate) fn focused_frame(&self) -> Option<Rc<Frame>> {
        let s = self.shared();
        let id = s.doc().focused()?;
        s.frame_of(id)
    }
    /// Where text is being edited in the focused frame.
    pub(crate) fn frame_caret(&self) -> Option<Rect> {
        let f = self.focused_frame()?;
        let caret = f.page.borrow().caret()?;
        let r = self.shared().content_rect(f.element)?;
        Some(caret.translate(r.x, r.y))
    }
    pub(crate) fn frame_cursor(&self) -> Option<String> {
        let f = self.routing().over.as_ref()?;
        Some(f.page.borrow().pointer().to_owned())
    }
    /// Remembers that the user did something in a frame.
    pub(crate) fn activate(&self, frame: &Frame) {
        frame.activated.set(Some(Instant::now()));
    }

    /// Lets the frames run. Returns when to call again at the latest.
    pub(crate) fn turn_frames(&mut self) -> Option<Instant> {
        self.frames().iter().filter_map(|f| f.page.borrow_mut().turn()).min()
    }
    /// When a frame has something to do, given what happened since its turn.
    pub(crate) fn frames_deadline(&mut self) -> Option<Instant> {
        self.frames().iter().filter_map(|f| f.page.borrow_mut().deadline()).min()
    }
    pub(crate) fn frames_want_frame(&self) -> bool {
        self.shared().frames.borrow().iter().any(|f| f.page.borrow().wants_frame())
    }
    /// The part of a frame before painting. Frames are as large as the layout says by now.
    pub(crate) fn run_frames(&mut self) {
        let all = self.frames();
        if all.is_empty() {
            return;
        }
        let s = self.shared();
        for f in all {
            let size = s.content_rect(f.element).map_or((0.0, 0.0), |r| (r.w, r.h));
            if let Some(o) = &f.hooks.outer {
                let fixed = |v: String| ["no", "off", "noscroll"].iter().any(|k| v.eq_ignore_ascii_case(k));
                let now = s.attr(f.element, "scrolling").is_some_and(fixed);
                if o.fixed.replace(now) != now && let Some(inside) = f.shared() {
                    inside.view.stale.set(true);
                }
            }
            let mut page = f.page.borrow_mut();
            page.set_media(MediaContext { width: size.0, height: size.1, ..self.media() });
            page.set_visible(s.view.visible.get());
            if page.wants_frame() {
                page.run_frame();
            }
        }
        self.after();
    }
    /// Brings what the frames show up to date.
    pub(crate) fn paint_frames(&mut self) {
        let s = self.shared();
        for f in self.frames() {
            if let Some(list) = f.page.borrow_mut().new_list() {
                f.list.replace(Some(list));
                s.view.epoch.set(s.view.epoch.get() + 1);
            }
        }
    }

    /// Loads, closes and focuses frames, and takes up what they ask for.
    pub(crate) fn tend_frames(&mut self) {
        let s = self.shared();
        for f in s.closing.take() {
            f.page.borrow_mut().close();
            if self.routing().over.as_ref().is_some_and(|o| Rc::ptr_eq(o, &f)) {
                *self.routing_mut() = Routing::default();
            }
            if f.hooks.reached.get() {
                let mut retired = s.retired.borrow_mut();
                if retired.len() >= MAX_RETIRED {
                    retired.remove(0);
                }
                retired.push(f);
            }
            self.with_window(|ctx, s| s.finish_load(ctx));
        }
        let focused = s.doc().focused().filter(|_| self.is_focused());
        for f in self.frames() {
            let source = f.pending.take();
            let mut page = f.page.borrow_mut();
            match source {
                Some(Source::Url(url, _)) if url.starts_with("javascript:") => {
                    // A new document says itself when it has loaded.
                    if page.task(|ctx, s| s.run_url(ctx, &url)) {
                        f.loading.set(false);
                    } else {
                        f.hooks.emit(Event::Loaded { url });
                    }
                }
                Some(Source::Url(url, None)) => page.load(&url),
                Some(Source::Url(url, Some(post))) => page.load_post(&url, post),
                Some(Source::Html(html)) => page.load_html(&html, "about:srcdoc"),
                None => {}
            }
            let on = focused == Some(f.element);
            if page.is_focused() != on {
                page.focus(on);
            }
            if let Some(back) = f.enter.take() {
                page.task(|ctx, s| {
                    s.set_focus(ctx, None, false);
                    s.move_focus(ctx, back);
                });
            }
            let events = page.take_events();
            let (wants_focus, tab) = (f.hooks.wants_focus.take(), f.hooks.tab_out.take());
            drop(page);
            for e in events {
                self.frame_event(&f, e);
            }
            if wants_focus && s.frame_of(f.element).is_some() {
                self.with_window(|ctx, s| s.set_focus(ctx, Some(f.element), false));
            }
            if let Some(back) = tab {
                self.with_window(|ctx, s| s.move_focus(ctx, back));
            }
        }
    }
    fn frame_event(&mut self, f: &Rc<Frame>, e: Event) {
        let s = self.shared();
        let at = || s.content_rect(f.element).unwrap_or_default();
        let outer = f.hooks.outer.as_ref();
        let allows = |what| outer.is_none_or(|o| o.allows(what));
        match e {
            // The first document is replaced already or will be.
            Event::Loaded { url } if f.loading.get() && url == "about:blank" => {}
            Event::Loaded { .. } | Event::LoadFailed { .. } => {
                if let Event::LoadFailed { url, reason } = e {
                    self.embedder().emit(Event::Console(ConsoleLevel::Error, format!("Failed to load {url}: {reason}")));
                }
                f.loading.set(false);
                let id = f.element;
                self.with_window(|ctx, s| {
                    if s.doc().get(id).is_some() {
                        fire(ctx, &s.wrap(id), "Event", "load", EventInit::default(), &[]);
                    }
                    s.finish_load(ctx);
                });
            }
            Event::Navigate(n) if matches!(n.target.as_str(), "" | "_self") => {
                f.loading.set(true);
                let mut page = f.page.borrow_mut();
                match n.post {
                    Some(p) => page.load_post(&n.url, p),
                    None => page.load(&n.url),
                }
            }
            Event::Navigate(n) => {
                let same = f.shared().is_some_and(|i| i.site == s.site);
                let recent = f.activated.get().is_some_and(|t| t.elapsed() < ACTIVATION);
                let free = allows("allow-top-navigation") || recent && allows("allow-top-navigation-by-user-activation");
                if free && (same || recent) {
                    let target = if n.target == "_parent" { String::new() } else { n.target };
                    self.embedder().navigate(&Navigation { target, ..n });
                } else {
                    let text = format!("A frame may not navigate the page around it to {}", n.url);
                    self.embedder().emit(Event::Console(ConsoleLevel::Error, text));
                }
            }
            Event::Open { .. } if !allows("allow-popups") => {}
            Event::Download { .. } if !allows("allow-downloads") => {}
            Event::Select { select, rect, options, selected } => {
                self.routing_mut().select = Some(f.clone());
                let r = at();
                self.embedder().emit(Event::Select { select, rect: rect.translate(r.x, r.y), options, selected });
            }
            Event::EditMenu { x, y, can_copy, can_edit, target } => {
                let r = at();
                self.embedder().emit(Event::EditMenu { x: x + r.x as f64, y: y + r.y as f64, can_copy, can_edit, target });
            }
            Event::Invalid { control, rect, message } => {
                let r = at();
                self.embedder().emit(Event::Invalid { control, rect: rect.translate(r.x, r.y), message });
            }
            Event::Console(..) | Event::Open { .. } | Event::Download { .. } | Event::Print => self.embedder().emit(e),
            // The page asks for these when it needs them, or they do not concern it.
            Event::Title(_) | Event::Cursor(_) | Event::Caret(_) | Event::Close => {}
        }
    }
    /// As [`Page::task`], for use while tidying up after one.
    fn with_window(&mut self, f: impl FnOnce(&mut Context, &Rc<Shared>)) {
        let s = self.shared();
        enter(self.context(), |ctx| {
            f(ctx, &s);
            Ok(())
        });
    }
}

/// `document.open()`, `write()` and `close()` on the finished document of a frame. The text is
/// shown at the end, or soon if nobody closes it.
pub fn write(s: &Rc<Shared>, html: &str) {
    let first = {
        let mut written = s.loading.written.borrow_mut();
        let first = written.is_none();
        written.get_or_insert_default().push_str(html);
        first
    };
    if first {
        let s = s.clone();
        let event_loop = s.resources.event_loop.clone();
        event_loop.add_timer(Duration::ZERO, false, move |ctx| {
            close(ctx, &s);
            Ok(())
        });
    }
}
pub fn close(ctx: &mut Context, s: &Rc<Shared>) {
    let Some(html) = s.loading.written.take() else { return };
    let (root, old) = {
        let doc = s.doc();
        (doc.root(), doc.children(doc.root()).collect::<Vec<_>>())
    };
    s.doc_mut().replace_children(root, None);
    s.touch(ctx);
    s.removed(ctx, &old);
    s.loading.restart();
    s.load_html(ctx, &html, false);
}
