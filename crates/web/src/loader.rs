//! Loading pages: scripts, modules, stylesheets and images.

use crate::bind::*;
use crate::client::Client;
use crate::images::Source;
use crate::page::{Embedder, Event};
use crate::shared::*;
use crate::url::{Url, decode_data_url};
use nw_dom::html::{Parser, Upcoming};
use nw_dom::{MediaContext, NodeId};
use nw_js::module::{ModuleLoader, ModuleSource};
use nw_js::{Args, Context, JsResult, JsStr, Value};
use nw_node::event_loop::{EventLoop, enter, report_uncaught};
use nw_node::events::{EventInit, fire};
use nw_node::modules::find_file;
use nw_node::url::{file_url_to_path, path_to_file_url};
use rustc_hash::FxHashMap;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::time::Duration;

pub fn is_remote(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}
/// Sends a request, following redirects. Blocks, so this is for pool threads.
pub fn request(url: &str, client: &Client, accept: &str, post: Option<crate::Post>) -> Result<nw_node::http_client::Response, String> {
    use nw_node::http_client::{Cancel, Redirect, Request, send};
    let mut headers = client.headers(url, "", post.is_some());
    headers.push(("accept".into(), accept.into()));
    headers.extend(post.as_ref().map(|p| ("content-type".into(), p.content_type.clone())));
    let request = Request {
        method: if post.is_some() { "POST" } else { "GET" }.into(),
        url: nw_node::url::Url::parse(url, None).ok_or("invalid URL")?,
        headers,
        body: post.map(|p| p.body),
        cookies: Some(client.partition),
    };
    send(request, Redirect::Follow, &Cancel::default()).map_err(|e| e.to_string())
}
/// A whole answer
#[derive(Clone)]
pub struct Remote {
    pub head: nw_node::http_client::Head,
    /// After redirects
    pub url: String,
    pub body: Vec<u8>,
}
impl Remote {
    /// What a debugger sees of a file.
    pub fn local(url: &str, body: &[u8]) -> Remote {
        let path = url.split(['?', '#']).next().unwrap_or(url);
        let headers = vec![("Content-Type".into(), crate::desktop::mime(path.as_ref()).into())];
        Remote { head: nw_node::http_client::Head { status: 200, reason: "OK".into(), headers, http11: true }, url: url.into(), body: body.into() }
    }
    /// The content, unless the server had none.
    pub fn content(&self) -> Result<&[u8], String> {
        if (200..300).contains(&self.head.status) { Ok(&self.body) } else { Err(format!("{} {}", self.head.status, self.head.reason)) }
    }
    pub fn into_content(self) -> Result<Vec<u8>, String> {
        self.content().map(drop)?;
        Ok(self.body)
    }
}
/// Reads over HTTP. Blocks as well.
pub fn read_remote(url: &str, client: &Client) -> Result<Remote, String> {
    let mut r = request(url, client, "*/*", None)?;
    let mut body = Vec::new();
    std::io::Read::read_to_end(&mut r.body, &mut body).map_err(|e| e.to_string())?;
    Ok(Remote { head: r.head, url: r.url.href(), body })
}
/// Reads what needs no embedder. `None` for other schemes.
pub fn fetch_here(url: &str, client: &Client) -> Option<Result<Vec<u8>, String>> {
    Some(match url.split(':').next()? {
        "data" => decode_data_url(url).map(|d| d.1).ok_or_else(|| "invalid data URL".to_owned()),
        "blob" => nw_node::blob_urls::get(url).map(|b| b.0.to_vec()).ok_or_else(|| "unknown blob URL".to_owned()),
        "http" | "https" => read_remote(url, client).and_then(Remote::into_content),
        _ => return None,
    })
}
pub fn is_file(url: &str) -> bool {
    url.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("file:"))
}
pub fn not_allowed(url: &str) -> String {
    format!("Not allowed to load local resource: {url}")
}
/// Reads right away: from the URL, over HTTP, or through the embedder.
pub fn open(hooks: &Embedder, url: &str) -> Result<Vec<u8>, String> {
    fetch_here(url, &hooks.client()).unwrap_or_else(|| hooks.shell.load(url))
}
/// [`open`] for the document, which may not have everything.
pub fn fetch(hooks: &Embedder, url: &str) -> Result<Vec<u8>, String> {
    let shown = hooks.shown.borrow().upgrade();
    if shown.is_some_and(|s| !s.may_load(url)) { Err(not_allowed(url)) } else { open(hooks, url) }
}
/// [`fetch`] for something in the page, which a debugger may want to know about.
pub fn fetch_as(kind: &'static str, hooks: &Embedder, url: &str) -> Result<Vec<u8>, String> {
    let request = hooks.request_begins(url, kind);
    let r = fetch(hooks, url);
    if request.is_some() {
        hooks.request_ends(request, r.as_ref().map(|b| Remote::local(url, b)).as_ref().map_err(|e| *e));
    }
    r
}
/// [`fetch`] for the current context, a page or a worker.
pub struct Reader(pub Box<dyn Fn(&str) -> Loaded>);
pub type Loaded = Result<Vec<u8>, String>;
pub fn read(ctx: &Context, url: &str) -> Result<Vec<u8>, String> {
    ctx.data::<Reader>().ok_or("no page")?.0(url)
}

/// UTF-8 text without its byte order mark.
pub fn decode(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)).into_owned()
}

/// Specifiers and their URLs, longest first.
type Mapping = Vec<(String, String)>;
#[derive(Default)]
struct ImportMap {
    imports: Mapping,
    scopes: Vec<(String, Mapping)>,
}

pub struct State {
    pub current_script: Cell<Option<NodeId>>,
    pub ready_state: Cell<&'static str>,
    /// `document.referrer`
    pub referrer: RefCell<String>,
    /// From a header or `<meta name=referrer>`
    pub referrer_policy: RefCell<String>,
    import_map: RefCell<ImportMap>,
    modules: Cell<u32>,
    /// `<img>` elements whose `load` or `error` is still to come, and their URLs.
    pub waiting: RefCell<Vec<(NodeId, String)>>,
    /// What each `<img>` shows, chosen for these media.
    pub images: RefCell<FxHashMap<NodeId, Source>>,
    pub images_for: Cell<MediaContext>,
    /// Images that load when they come near the window.
    pub lazy: RefCell<Vec<NodeId>>,
    /// Remote scripts by URL: on their way, or there and not used yet.
    remote: RefCell<FxHashMap<String, Option<Loaded>>>,
    /// Remote style sheets on their way, and whether scripts and painting wait for them.
    sheets: RefCell<FxHashMap<String, bool>>,
    /// `<link>`s whose events wait for theirs.
    links: RefCell<Vec<NodeId>>,
    /// What is left to do for the initial document.
    steps: RefCell<VecDeque<Step>>,
    parser: RefCell<Option<Rc<Parser>>>,
    /// The script that the parser waits for.
    blocking: Cell<Option<NodeId>>,
    looked_ahead: Cell<bool>,
    /// Scripts that run as soon as their code is here.
    late: RefCell<Vec<NodeId>>,
    /// Names of inline modules.
    inline: RefCell<FxHashMap<NodeId, String>>,
    proceeding: Cell<bool>,
    loaded: Cell<bool>,
    /// Between `document.open()` and `close()`.
    pub open: Cell<bool>,
    /// When the document became interactive, `DOMContentLoaded` started and ended, the document
    /// was complete, and `load` started and ended.
    pub times: RefCell<Vec<f64>>,
}
impl State {
    pub fn is_loaded(&self) -> bool {
        self.loaded.get()
    }
    /// The document is about to be replaced by another in the same window.
    pub fn restart(&self) {
        self.times.take();
        self.blocking.take();
        self.looked_ahead.take();
        self.loaded.set(false);
        self.ready_state.set("loading");
    }
}
impl Default for State {
    fn default() -> Self {
        State {
            current_script: Cell::new(None),
            ready_state: Cell::new("loading"),
            referrer: RefCell::default(),
            referrer_policy: RefCell::default(),
            import_map: RefCell::default(),
            modules: Cell::new(0),
            waiting: RefCell::default(),
            images: RefCell::default(),
            images_for: Cell::default(),
            lazy: RefCell::default(),
            remote: RefCell::default(),
            sheets: RefCell::default(),
            links: RefCell::default(),
            steps: RefCell::default(),
            parser: RefCell::default(),
            blocking: Cell::default(),
            looked_ahead: Cell::default(),
            late: RefCell::default(),
            inline: RefCell::default(),
            proceeding: Cell::new(false),
            loaded: Cell::new(false),
            open: Cell::default(),
            times: RefCell::default(),
        }
    }
}

/// Loading a page, in order. Each step waits until what it needs has arrived.
#[derive(Clone, Copy, PartialEq)]
enum Step {
    Parse,
    Interactive,
    /// A deferred script.
    Script(NodeId),
    ContentLoaded,
    Finish,
}
enum Ready {
    Yes,
    No,
    Failed(Value),
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Classic,
    Module,
    ImportMap,
}
fn script_kind(ty: Option<&str>) -> Option<Kind> {
    match ty.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "" | "text/javascript" | "application/javascript" | "text/ecmascript" | "application/ecmascript" => Some(Kind::Classic),
        "module" => Some(Kind::Module),
        "importmap" => Some(Kind::ImportMap),
        _ => None,
    }
}

/// Fires an event at a node in a later task.
pub fn fire_later(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, ty: &'static str) {
    let o = s.wrap(id);
    EventLoop::of(ctx).add_timer(Duration::ZERO, false, move |ctx| {
        fire(ctx, &o, "Event", ty, EventInit::default(), &[]);
        Ok(())
    });
}

impl Shared {
    /// Fills the empty document from HTML or XHTML, runs its scripts and announces the result.
    pub fn load_html(self: &Rc<Self>, ctx: &mut Context, html: &str, is_xhtml: bool) {
        let root = self.doc().root();
        self.loading.steps.replace(VecDeque::from([Step::Parse, Step::Interactive, Step::ContentLoaded, Step::Finish]));
        self.set_location_base();
        if is_xhtml {
            self.doc_mut().parse_xml_into(root, html);
            self.infos.borrow_mut().insert(root, DocInfo { mime: "application/xhtml+xml".into(), url: None, quirks: false });
            self.loading.parser.take();
            let all: Vec<_> = self.doc().descendants(root).collect();
            self.elements_parsed(ctx, &all);
            let scripts = self.doc().scripts(root);
            for (i, id) in scripts.into_iter().filter(|&id| self.is_blocking(id)).enumerate() {
                self.loading.steps.borrow_mut().insert(1 + i, Step::Script(id));
            }
        } else {
            // `srcdoc` and what scripts write need no doctype.
            let is_modern = self.hooks.outer.is_some() && self.location.url.borrow().scheme == "about";
            self.loading.parser.replace(Some(Rc::new(Parser::new(root, html, is_modern))));
        }
        self.proceed(ctx);
    }
    /// Runs scripts and parses what is between them. False if a script has to wait.
    fn parse(self: &Rc<Self>, ctx: &mut Context) -> bool {
        let Some(parser) = self.loading.parser.borrow().clone() else { return true };
        loop {
            if let Some(id) = self.loading.blocking.get() {
                if self.sheets_block() {
                    return false;
                }
                self.loading.blocking.set(None);
                let mut done = false;
                parser.run_script(|| done = self.try_script(ctx, id));
                if !done {
                    self.loading.blocking.set(Some(id));
                }
                if self.loading.blocking.get().is_some() {
                    return false;
                }
            }
            let script = parser.next_script(&mut self.doc_mut());
            self.touch(ctx);
            self.elements_parsed(ctx, &parser.take_elements());
            match script {
                Some(id) => self.loading.blocking.set(Some(id).filter(|&id| self.is_blocking(id))),
                None => return !self.loading.open.get(),
            }
        }
    }
    /// `document.write()`: false if the parser is done.
    pub fn write_source(self: &Rc<Self>, ctx: &mut Context, html: &str) -> bool {
        let Some(parser) = self.loading.parser.borrow().clone() else { return false };
        parser.write(html);
        if self.loading.open.get() || parser.is_running_script() {
            self.parse(ctx);
        }
        true
    }
    /// `document.close()`
    pub fn close_source(self: &Rc<Self>, ctx: &mut Context) {
        if self.loading.open.take() {
            self.proceed(ctx);
        }
    }
    /// Gives new elements of the source what those from scripts get when they are inserted.
    fn elements_parsed(self: &Rc<Self>, ctx: &mut Context, ids: &[NodeId]) {
        let ids: Vec<_> = {
            let doc = self.doc();
            ids.iter().copied().filter(|&n| doc.is_connected(n)).collect()
        };
        let has = |tag: &str| {
            let doc = self.doc();
            ids.iter().filter_map(|&n| doc.element(n)).rfind(|e| e.is(tag)).is_some()
        };
        if has("base") {
            self.set_location_base();
        }
        let policy = {
            let doc = self.doc();
            let mut metas = ids.iter().filter_map(|&n| doc.element(n)).filter(|e| e.is("meta") && e.attr("name") == Some("referrer"));
            metas.next_back().and_then(|e| e.attr("content")).map(|p| p.trim().to_ascii_lowercase())
        };
        if let Some(p) = policy {
            self.loading.referrer_policy.replace(p);
        }
        if has("link") || has("style") {
            self.styles.borrow_mut().sync_sheets(&mut self.doc_mut());
            self.fetch_sheets(true);
        }
        enter(ctx, |ctx| {
            self.handler_attributes(ctx, &ids);
            self.elements_inserted(ctx, &ids, false);
            Ok(())
        });
    }
    /// Whether the parser waits for a script. Others are put where they belong.
    fn is_blocking(self: &Rc<Self>, id: NodeId) -> bool {
        let (kind, external, is_async, defer) = {
            let doc = self.doc();
            // A script before this one may have removed it.
            let Some(e) = doc.element(id).filter(|_| doc.is_connected(id)) else { return false };
            let Some(kind) = script_kind(e.attr("type")) else { return false };
            (kind, e.has_attr("src"), e.has_attr("async"), e.has_attr("defer"))
        };
        if kind == Kind::Classic && self.is_nomodule(id) {
            return false;
        }
        if kind != Kind::Module && !(kind == Kind::Classic && external && (is_async || defer)) {
            return true;
        }
        if let Some(url) = self.classic_url(id) {
            self.arrived(&url);
        }
        if is_async {
            self.wrap(id);
            self.loading.late.borrow_mut().push(id);
        } else {
            let mut steps = self.loading.steps.borrow_mut();
            let at = steps.iter().position(|s| *s == Step::ContentLoaded).unwrap_or(0);
            steps.insert(at, Step::Script(id));
        }
        false
    }

    fn sheets_block(&self) -> bool {
        self.loading.sheets.borrow().values().any(|&b| b)
    }
    /// Whether painting should wait, so that the page does not flash without its styles.
    pub fn is_blocked(&self) -> bool {
        self.loading.steps.borrow().front() == Some(&Step::Parse) && (self.sheets_block() || self.doc().body().is_none())
    }
    /// Starts to load what the rest of the page needs, before the parser gets there.
    fn look_ahead(self: &Rc<Self>) {
        let Some(parser) = self.loading.parser.borrow().clone() else { return };
        if self.loading.looked_ahead.replace(true) {
            return;
        }
        for resource in parser.upcoming() {
            match resource {
                Upcoming::Script(src) => drop(self.arrived(&self.resolve_url(&src))),
                Upcoming::Sheet(href) => self.fetch_sheet(&self.resolve_url(&href), false),
            }
        }
    }
    /// Continues with what was waiting for something from the network.
    fn proceed(self: &Rc<Self>, ctx: &mut Context) {
        self.run_late(ctx);
        loop {
            let Some(step) = self.loading.steps.borrow().front().copied() else { break };
            if match step {
                Step::Parse => !self.parse(ctx),
                Step::Script(id) => self.sheets_block() || !self.try_script(ctx, id),
                Step::Finish => {
                    self.run_late(ctx);
                    !self.loading.late.borrow().is_empty()
                }
                _ => false,
            } {
                if step == Step::Parse {
                    self.look_ahead();
                    self.hooks.request_frame();
                }
                return;
            }
            let position = self.loading.steps.borrow().iter().position(|s| *s == step);
            self.loading.steps.borrow_mut().remove(position.unwrap_or(0));
            match step {
                Step::Parse => {
                    if let Some(p) = self.loading.parser.take() {
                        p.finish(&mut self.doc_mut());
                    }
                }
                Step::Interactive => self.set_ready_state(ctx, "interactive"),
                Step::ContentLoaded => self.content_loaded(ctx),
                Step::Finish => self.finish_document(ctx),
                Step::Script(_) => {}
            }
        }
        self.finish_load(ctx);
    }
    /// Runs scripts whose code is here. Those with `async = false` wait for each other.
    fn run_late(self: &Rc<Self>, ctx: &mut Context) {
        let mut waiting = false;
        for id in self.loading.late.take() {
            let in_order = self.wrap(id).host::<NodeHost>().is_some_and(|h| h.extra().in_order);
            if in_order && waiting || !self.try_script(ctx, id) {
                waiting |= in_order;
                self.loading.late.borrow_mut().push(id);
            }
        }
    }
    /// Once for all that arrives together.
    fn proceed_soon(self: &Rc<Self>, ctx: &mut Context) {
        if !self.loading.proceeding.replace(true) {
            let s = self.clone();
            EventLoop::of(ctx).add_timer(Duration::ZERO, false, move |ctx| {
                s.loading.proceeding.set(false);
                ctx.resume_modules();
                s.proceed(ctx);
                Ok(())
            });
        }
    }
    fn reached(&self, ctx: &mut Context) {
        self.loading.times.borrow_mut().push(nw_node::events::now(ctx));
    }
    fn content_loaded(self: &Rc<Self>, ctx: &mut Context) {
        let document = self.document();
        self.reached(ctx);
        enter(ctx, |ctx| {
            fire(ctx, &document, "Event", "DOMContentLoaded", EventInit { bubbles: true, ..Default::default() }, &[]);
            Ok(())
        });
        self.reached(ctx);
        if let Some(d) = self.devtools.get() {
            d.reached(ctx, self, false);
        }
    }
    fn finish_document(self: &Rc<Self>, ctx: &mut Context) {
        enter(ctx, |ctx| {
            self.autofocus(ctx);
            self.apply_target();
            Ok(())
        });
        self.finish_load(ctx);
        self.hooks.request_frame();
    }

    fn is_nomodule(&self, id: NodeId) -> bool {
        self.doc().attr(id, "nomodule").is_some()
    }
    fn autofocus(self: &Rc<Self>, ctx: &mut Context) {
        let found = {
            let doc = self.doc();
            let mut all = doc.composed_descendants(doc.root());
            all.find(|&n| doc.element(n).is_some_and(|e| e.has_attr("autofocus")) && crate::input::is_focusable(&doc, n))
        };
        if found.is_some() && self.doc().focused().is_none() {
            self.set_focus(ctx, found, true);
        }
    }
    fn set_ready_state(self: &Rc<Self>, ctx: &mut Context, state: &'static str) {
        self.loading.ready_state.set(state);
        self.reached(ctx);
        let document = self.document();
        enter(ctx, |ctx| {
            fire(ctx, &document, "Event", "readystatechange", EventInit::default(), &[]);
            Ok(())
        });
    }
    /// Fires `load` once nothing of the page is left to wait for.
    pub fn finish_load(self: &Rc<Self>, ctx: &mut Context) {
        let l = &self.loading;
        let is_idle = l.steps.borrow().is_empty() && l.late.borrow().is_empty() && l.waiting.borrow().is_empty() && l.sheets.borrow().is_empty();
        if l.loaded.get() || !is_idle || self.frames_loading() {
            return;
        }
        self.loading.loaded.set(true);
        let s = self.clone();
        EventLoop::of(ctx).add_timer(Duration::ZERO, false, move |ctx| {
            s.set_ready_state(ctx, "complete");
            let g = ctx.global();
            s.reached(ctx);
            fire(ctx, &g, "Event", "load", EventInit::default(), &[]);
            s.reached(ctx);
            fire(ctx, &g, "Event", "pageshow", EventInit::default(), &[]);
            s.hooks.emit(Event::Loaded { url: s.location.href() });
            if let Some(d) = s.devtools.get() {
                d.reached(ctx, &s, true);
            }
            Ok(())
        });
    }
    fn set_location_base(&self) {
        let base = self.base_url();
        self.styles.borrow_mut().set_base_url(&base);
        self.resources.set_base(&base);
    }

    // ------------------------------------------------------------------------------- network

    /// Whether a script is here or can be read without waiting. Starts loading it otherwise.
    fn arrived(self: &Rc<Self>, url: &str) -> bool {
        if !is_remote(url) {
            return true;
        }
        if let Some(r) = self.loading.remote.borrow().get(url) {
            return r.is_some();
        }
        self.loading.remote.borrow_mut().insert(url.to_owned(), None);
        self.read_later("Script", url, |s, _, url, r| {
            s.loading.remote.borrow_mut().insert(url.to_owned(), Some(r));
        });
        false
    }
    /// Content of something that `arrived`.
    fn take(&self, url: &str) -> Result<Vec<u8>, String> {
        match self.loading.remote.borrow_mut().remove(url).flatten() {
            Some(r) => r,
            None => fetch_as("Script", &self.hooks, url),
        }
    }
    /// Reads on the thread pool. Everything that waits continues afterwards.
    fn read_later(&self, kind: &'static str, url: &str, done: impl FnOnce(&Rc<Shared>, &mut Context, &str, Result<Vec<u8>, String>) + 'static) {
        let (url, client) = (url.to_owned(), self.hooks.client());
        let (u, request) = (url.clone(), self.hooks.request_begins(&url, kind));
        self.resources.event_loop.spawn_blocking(
            move || read_remote(&u, &client),
            move |ctx, r| {
                let Some(s) = ctx.data::<Shared>() else { return };
                s.hooks.request_ends(request, r.as_ref());
                done(&s, ctx, &url, r.and_then(Remote::into_content));
                s.proceed_soon(ctx);
            },
        );
    }
    /// Starts loading remote style sheets that the styles miss. Scripts and painting may have to wait for them.
    pub fn fetch_sheets(&self, blocking: bool) {
        let missing = self.styles.borrow_mut().take_missing_sheets();
        for url in missing {
            self.fetch_sheet(&url, blocking);
        }
    }
    fn fetch_sheet(&self, url: &str, blocking: bool) {
        if !is_remote(url) || self.styles.borrow().has_sheet(url) {
            return;
        }
        if let Some(b) = self.loading.sheets.borrow_mut().get_mut(url) {
            *b |= blocking;
            return;
        }
        self.loading.sheets.borrow_mut().insert(url.to_owned(), blocking);
        self.read_later("Stylesheet", url, |s, ctx, url, r| {
            let blocking = s.loading.sheets.borrow_mut().remove(url).unwrap_or(false);
            match r {
                Ok(css) => s.styles.borrow_mut().provide_sheet(url, &decode(&css)),
                Err(e) => s.failed(ctx, url, &e),
            }
            // For its imports.
            s.styles.borrow_mut().sync_sheets(&mut s.doc_mut());
            s.fetch_sheets(blocking);
            s.restyle_soon();
            for id in s.loading.links.take() {
                s.sheet_inserted(ctx, id);
            }
        });
    }
    /// Announces the sheet of a link or style element as soon as it is here with its imports.
    fn sheet_inserted(self: &Rc<Self>, ctx: &mut Context, id: NodeId) {
        let (found, mut missing) = {
            let styles = self.styles.borrow();
            (styles.sheet_of(id).is_some(), styles.missing_imports(id))
        };
        if !found {
            missing.extend(self.attr(id, "href").map(|h| self.resolve_url(&h)));
        }
        let loading = |u| self.loading.sheets.borrow().contains_key(u);
        if missing.iter().any(loading) {
            self.wrap(id);
            self.loading.links.borrow_mut().push(id);
        } else {
            fire_later(ctx, self, id, if found && missing.is_empty() { "load" } else { "error" });
        }
    }

    // ------------------------------------------------------------------------------- scripts

    /// Address of an external classic script.
    fn classic_url(&self, id: NodeId) -> Option<String> {
        let src = {
            let doc = self.doc();
            let e = doc.element(id)?;
            e.attr("src").filter(|s| !s.trim().is_empty() && script_kind(e.attr("type")) == Some(Kind::Classic))?.to_owned()
        };
        Some(self.resolve_url(&src))
    }
    /// Whether all code of a script is here.
    fn script_ready(self: &Rc<Self>, ctx: &mut Context, id: NodeId) -> Ready {
        if self.doc().script_started(id) {
            return Ready::Yes;
        }
        if let Some(url) = self.classic_url(id) {
            return if self.arrived(&url) { Ready::Yes } else { Ready::No };
        }
        let (src, text) = {
            let doc = self.doc();
            let Some(e) = doc.element(id).filter(|e| script_kind(e.attr("type")) == Some(Kind::Module)) else { return Ready::Yes };
            (e.attr("src").map(str::to_owned), doc.text_content(id))
        };
        let page = self.location.href();
        let known = self.loading.inline.borrow().get(&id).cloned();
        let ready = match (src, known) {
            (Some(src), _) if src.trim().is_empty() => return Ready::Yes,
            (Some(src), _) => ctx.module_ready(&self.resolve_url(&src), &page),
            (None, Some(name)) => ctx.module_ready(&name, &page),
            (None, None) if text.is_empty() => return Ready::Yes,
            (None, None) => {
                let n = self.loading.modules.replace(self.loading.modules.get() + 1);
                let name = if n == 0 { page.clone() } else { format!("{page}#{n}") };
                self.loading.inline.borrow_mut().insert(id, name.clone());
                ctx.add_module(text.as_bytes(), &name).and_then(|_| ctx.module_ready(&name, &page))
            }
        };
        match ready {
            Ok(true) => Ready::Yes,
            Ok(false) => Ready::No,
            Err(e) => Ready::Failed(e),
        }
    }
    /// Runs a script if its code is here. False if it has to wait.
    fn try_script(self: &Rc<Self>, ctx: &mut Context, id: NodeId) -> bool {
        let mut ready = Ready::Yes;
        enter(ctx, |ctx| {
            ready = self.script_ready(ctx, id);
            Ok(())
        });
        match ready {
            Ready::Yes => self.run_script(ctx, id),
            Ready::No => return false,
            Ready::Failed(e) => {
                self.doc_mut().set_script_started(id, true);
                enter(ctx, |ctx| {
                    let name = match &e {
                        Value::Object(o) => ctx.get(o, "name")?,
                        _ => U,
                    };
                    if ctx.to_string(&name)?.eq_str("SyntaxError") {
                        return Err(e);
                    }
                    // Something did not load.
                    let why = ctx.to_string(&e)?.to_string();
                    nw_node::web_api::console_write(ctx, nw_node::web_api::ConsoleLevel::Error, &why);
                    fire_later(ctx, self, id, "error");
                    Ok(())
                });
            }
        }
        true
    }

    /// Prepares nodes made by an HTML fragment parser: their scripts never run, and handler
    /// attributes need compiling.
    pub fn parsed(self: &Rc<Self>, ctx: &mut Context, root: NodeId) {
        self.set_scripts_started(root, true);
        self.parsed_handlers(ctx, root);
    }
    /// Whether the scripts below a node are done; the others run once they are in the document.
    pub fn set_scripts_started(&self, root: NodeId, started: bool) {
        let scripts = self.doc().scripts(root);
        for n in scripts {
            self.doc_mut().set_script_started(n, started);
        }
    }

    /// Whether scripts are allowed; a `sandbox` may forbid them.
    pub fn runs_scripts(&self) -> bool {
        self.hooks.outer.as_ref().is_none_or(|o| o.allows("allow-scripts"))
    }
    /// Runs a script unless it ran before. External scripts are loaded first.
    fn run_script(self: &Rc<Self>, ctx: &mut Context, id: NodeId) {
        let (kind, src, text) = {
            let doc = self.doc();
            let Some(e) = doc.element(id) else { return };
            let Some(kind) = script_kind(e.attr("type")) else { return };
            (kind, e.attr("src").map(str::to_owned), doc.text_content(id))
        };
        if !self.runs_scripts() || src.is_none() && text.is_empty() || self.doc_mut().set_script_started(id, true) {
            return;
        }
        if src.as_ref().is_some_and(|s| s.trim().is_empty()) {
            return fire_later(ctx, self, id, "error");
        }
        let page = self.location.href();
        let (url, code) = match src {
            Some(src) => {
                let url = self.resolve_url(&src);
                if kind == Kind::Module {
                    (url, None)
                } else {
                    match self.take(&url) {
                        Ok(b) => (url, Some(b)),
                        Err(e) => {
                            self.failed(ctx, &url, &e);
                            fire_later(ctx, self, id, "error");
                            return;
                        }
                    }
                }
            }
            None => (page.clone(), Some(text.into_bytes())),
        };
        let external = self.doc().attr(id, "src").is_some();
        // Microtasks right after a script still see it as the current one.
        let before = self.loading.current_script.replace(if kind == Kind::Classic { Some(id) } else { None });
        enter(ctx, |ctx| match (kind, code) {
            (Kind::ImportMap, Some(code)) => self.set_import_map(ctx, &decode(&code)),
            (Kind::Classic, Some(code)) => ctx.eval(code.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&code), &url).map(drop),
            (_, code) => {
                let name = if code.is_some() { self.loading.inline.borrow_mut().remove(&id) } else { None };
                let done = ctx.import_module(&name.unwrap_or(url), &page)?;
                let failed = ctx.new_closure("", 1, |ctx, _, args| {
                    report_uncaught(ctx, args.at(0));
                    Ok(U)
                });
                ctx.promise_then(&done, None, Some(failed));
                Ok(())
            }
        });
        self.loading.current_script.set(before);
        if external {
            let o = self.wrap(id);
            enter(ctx, |ctx| {
                fire(ctx, &o, "Event", "load", EventInit::default(), &[]);
                Ok(())
            });
        }
    }
    pub fn failed(&self, ctx: &mut Context, url: &str, why: &str) {
        let text = format!("Failed to load {url}: {why}");
        nw_node::web_api::console_write(ctx, nw_node::web_api::ConsoleLevel::Error, &text);
    }

    /// A script, link or image entered the document or got another source.
    pub fn resource_inserted(self: &Rc<Self>, ctx: &mut Context, id: NodeId) {
        let (tag, connected, script) = {
            let doc = self.doc();
            let Some(e) = doc.element(id) else { return };
            let external = e.has_attr("src");
            let kind = script_kind(e.attr("type"));
            (e.local_name().to_string(), doc.is_connected(id), kind.map(|k| external || k == Kind::Module))
        };
        match tag.as_str() {
            "img" => self.image_inserted(ctx, id),
            "iframe" => self.frame_inserted(ctx, id),
            "audio" | "video" | "source" => self.player_changed(ctx, id, None),
            "script" if connected => match script {
                // Inline classic scripts run right away, like in browsers.
                Some(false) => self.run_script(ctx, id),
                Some(true) => {
                    self.wrap(id);
                    if !self.loading.late.borrow().contains(&id) {
                        self.loading.late.borrow_mut().push(id);
                    }
                    self.proceed_soon(ctx);
                }
                None => {}
            },
            "link" if connected => {
                let is_sheet = self.attr(id, "rel").is_some_and(|r| r.split_ascii_whitespace().any(|r| r.eq_ignore_ascii_case("stylesheet")));
                if is_sheet && self.attr(id, "href").is_some() {
                    self.set_location_base();
                    self.styles.borrow_mut().sync_sheets(&mut self.doc_mut());
                    self.fetch_sheets(false);
                    self.sheet_inserted(ctx, id);
                }
            }
            "style" if connected => {
                let s = self.clone();
                let o = self.wrap(id);
                // Later, because pages may insert many.
                EventLoop::of(ctx).add_timer(Duration::ZERO, false, move |ctx| {
                    let _alive = &o;
                    s.styles.borrow_mut().sync_sheets(&mut s.doc_mut());
                    s.fetch_sheets(false);
                    if s.styles.borrow().sheet_of(id).is_some() {
                        s.sheet_inserted(ctx, id);
                    }
                    Ok(())
                });
            }
            _ => {}
        }
    }

    /// An element with sound or its source is new or got another attribute.
    pub fn player_changed(self: &Rc<Self>, ctx: &mut Context, id: NodeId, attribute: Option<&str>) {
        let el = self.wrap(id).into();
        enter(ctx, |ctx| {
            let part = crate::script::part(ctx, "media")?;
            ctx.invoke(&part.into(), "changed", &[el, attribute.map_or(U, js_str)])
        });
    }

    // ------------------------------------------------------------------------------- modules

    fn set_import_map(&self, ctx: &mut Context, text: &str) -> JsResult<()> {
        let g = ctx.global();
        let json = ctx.get(&g, "JSON")?;
        let map = ctx.invoke(&json, "parse", &[js_str(text)])?;
        let mapping = |ctx: &mut Context, v: &Value| -> JsResult<Mapping> {
            let mut out = Vec::new();
            if let Value::Object(o) = v {
                for k in ctx.enumerable_keys(o)? {
                    let url = ctx.get(o, k.clone())?;
                    if let Value::String(url) = url {
                        out.push((k.to_js_str().to_string(), self.resolve_url(&url.to_string())));
                    }
                }
            }
            out.sort_by_key(|(k, _)| std::cmp::Reverse(k.len()));
            Ok(out)
        };
        let imports = opt(ctx, &map, "imports")?;
        let imports = mapping(ctx, &imports)?;
        let mut scopes = Vec::new();
        if let Value::Object(o) = opt(ctx, &map, "scopes")? {
            for k in ctx.enumerable_keys(&o)? {
                let v = ctx.get(&o, k.clone())?;
                scopes.push((self.resolve_url(&k.to_js_str().to_string()), mapping(ctx, &v)?));
            }
        }
        scopes.sort_by_key(|(k, _)| std::cmp::Reverse(k.len()));
        let mut all = self.loading.import_map.borrow_mut();
        all.imports.splice(0..0, imports);
        all.scopes.splice(0..0, scopes);
        Ok(())
    }
}

/// Loads the modules of preload scripts. They have paths for names, those of the page URLs.
const PRELOAD: nw_node::modules::Loader = nw_node::modules::Loader { preload: true };

/// Finds modules by import map and URL. What neither can resolve goes to Node's loader.
#[derive(Clone)]
pub struct Modules {
    /// The page, unless this is for a worker.
    pub page: Option<Weak<Shared>>,
    /// Address of a worker's script.
    pub base: String,
    pub fallback: Rc<dyn ModuleLoader>,
}
/// Whether a file belongs to an installed package.
/// Tells a debugger about a module that did not come from [`fetch_as`].
fn noted(s: Option<&Shared>, url: &str, src: &[u8]) {
    let Some(s) = s else { return };
    let request = s.hooks.request_begins(url, "Script");
    if request.is_some() {
        s.hooks.request_ends(request, Ok(&Remote { head: Remote::local(".js", b"").head, ..Remote::local(url, src) }));
    }
}
fn in_package(url: &str) -> bool {
    url.starts_with("file:") && url.contains("/node_modules/")
}
/// Style sheets and pictures, which pages can import like with a bundler.
fn is_asset(path: &str) -> bool {
    let ext = path.rsplit_once('.').map_or("", |p| p.1);
    matches!(ext, "css" | "svg" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "ico" | "ttf" | "woff" | "woff2")
}
/// Keeps Node's modules from pages without `require`.
fn allowed(ctx: &mut Context, name: String, spec: &str) -> JsResult<String> {
    let g = ctx.global();
    if name.starts_with("node:") && !ctx.has_own(&g, "require")? {
        return Err(ctx.type_error(&format!("Cannot import \"{spec}\": the page has no nodeIntegration")));
    }
    Ok(name)
}
impl Modules {
    fn page(&self, ctx: &mut Context) -> JsResult<Option<Rc<Shared>>> {
        match &self.page {
            // In a call between frames it is the one of the running function.
            Some(s) => ctx.data::<Shared>().or_else(|| s.upgrade()).map(Some).ok_or_else(|| ctx.type_error("The page is gone")),
            None => Ok(None),
        }
    }
}
impl ModuleLoader for Modules {
    fn resolve(&self, ctx: &mut Context, specifier: &JsStr, referrer: &str) -> JsResult<String> {
        if Path::new(referrer).is_absolute() {
            return PRELOAD.resolve(ctx, specifier, referrer);
        }
        let spec = specifier.to_string();
        let s = self.page(ctx)?;
        let here = s.as_ref().map_or_else(|| self.base.clone(), |s| s.location.href());
        let base = Url::parse(referrer, None).or_else(|| Url::parse(&here, None));
        let relative = ["/", "./", "../"].iter().any(|p| spec.starts_with(p));
        let url = if relative { Url::parse(&spec, base.as_ref()) } else { Url::parse(&spec, None) }.map(|u| u.href());
        let find = |m: &Mapping| {
            m.iter().find_map(|(k, to)| {
                let hit = |name: &str| match name.strip_prefix(k.as_str()) {
                    Some("") => Some(to.clone()),
                    Some(rest) if k.ends_with('/') => Some(format!("{to}{rest}")),
                    _ => None,
                };
                hit(&spec).or_else(|| url.as_deref().and_then(hit))
            })
        };
        let mapped = s.and_then(|s| {
            let map = s.loading.import_map.borrow();
            let scoped = map.scopes.iter().filter(|(prefix, _)| referrer.starts_with(prefix.as_str())).find_map(|(_, m)| find(m));
            scoped.or_else(|| find(&map.imports))
        });
        if let Some(m) = mapped {
            return allowed(ctx, m, &spec);
        }
        if let Some(u) = url.filter(|u| !u.starts_with("node:") && !in_package(referrer)) {
            return Ok(match file_url_to_path(&u).filter(|p| !Path::new(p).is_file()).and_then(|p| find_file(&p)) {
                Some(p) => path_to_file_url(&p),
                None => u,
            });
        }
        // npm packages work without a bundler: they are looked up in `node_modules`, as in Node.
        let from = if file_url_to_path(referrer).is_some() { referrer.to_owned() } else { here };
        let found = self.fallback.resolve(ctx, specifier, &from)?;
        let found = allowed(ctx, found, &spec)?;
        Ok(if found.starts_with('/') { path_to_file_url(&found) } else { found })
    }
    fn load(&self, ctx: &mut Context, name: &str, attributes: &[(JsStr, JsStr)]) -> JsResult<ModuleSource> {
        let s = self.page(ctx)?;
        if Path::new(name).is_absolute() {
            return PRELOAD.load(ctx, name, attributes);
        }
        if name.starts_with("node:") {
            return self.fallback.load(ctx, name, attributes);
        }
        let local = s.as_ref().map_or_else(|| crate::worker::is_local(ctx), |s| s.local);
        if !local && is_file(name) {
            return Err(ctx.type_error(&not_allowed(name)));
        }
        let path = file_url_to_path(name);
        if let Some(path) = path.as_ref().filter(|p| in_package(name) && !is_asset(p)) {
            let m = self.fallback.load(ctx, path, attributes)?;
            if let ModuleSource::Js(src) | ModuleSource::Json(src) = &m {
                noted(s.as_deref(), name, src);
            }
            let g = ctx.global();
            return Ok(match m {
                // As bundlers do.
                ModuleSource::Js(src) if !ctx.has_own(&g, "process")? => {
                    let env = format!("{:?}", nw_node::modules::node_env(ctx));
                    ModuleSource::Js(String::from_utf8_lossy(&src).replace("process.env.NODE_ENV", &env).into_bytes())
                }
                m => m,
            });
        }
        let ty = attributes.iter().find(|(k, _)| k.eq_str("type")).map(|a| a.1.to_string());
        if let Some(path) = path.filter(|_| ty.is_none()) {
            let ext = path.rsplit_once('.').map_or("", |p| p.1);
            match ext {
                "ts" | "tsx" | "jsx" | "mts" => {
                    let src = nw_node::modules::read_source(ctx, &path)?;
                    noted(s.as_deref(), name, &src);
                    return Ok(ModuleSource::Js(src));
                }
                // Also from the habits of bundlers: importing a style sheet applies it, importing
                // a picture gives its URL.
                "css" => {
                    let Some(s) = s else { return Ok(ModuleSource::Synthetic(vec![])) };
                    let link = s.doc_mut().create_element("link");
                    s.set_attr(ctx, link, "rel", Some("stylesheet"));
                    s.set_attr(ctx, link, "href", Some(name));
                    let head = s.doc().head();
                    if let Some(head) = head {
                        s.insert(ctx, head, link, None)?;
                    }
                    return Ok(ModuleSource::Synthetic(vec![]));
                }
                "json" => return read(ctx, name).map(ModuleSource::Json).map_err(|e| ctx.type_error(&e)),
                _ if is_asset(&path) => {
                    return Ok(ModuleSource::Synthetic(vec![("default".into(), js_str(name))]));
                }
                _ => {}
            }
        }
        if s.as_ref().is_some_and(|s| !s.arrived(name)) {
            return Ok(ModuleSource::Pending);
        }
        let bytes = match s.map_or_else(|| read(ctx, name), |s| s.take(name)) {
            Ok(b) => b,
            Err(e) => return Err(ctx.type_error(&format!("Failed to fetch module {name}: {e}"))),
        };
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").map(<[u8]>::to_vec).unwrap_or(bytes);
        Ok(match ty.as_deref() {
            Some("json") => ModuleSource::Json(bytes),
            Some("text") => ModuleSource::Synthetic(vec![("default".into(), js_str(&decode(&bytes)))]),
            Some("css") => {
                let Value::Object(class) = ctx.get(&ctx.global(), "CSSStyleSheet")? else { return Err(ctx.type_error("Workers have no style sheets")) };
                let sheet = ctx.construct(&class, &[], None)?;
                ctx.invoke(&sheet, "replaceSync", &[js_str(&decode(&bytes))])?;
                ModuleSource::Synthetic(vec![("default".into(), sheet)])
            }
            _ => ModuleSource::Js(bytes),
        })
    }
    fn meta(&self, ctx: &mut Context, name: &str, meta: &nw_js::Object) -> JsResult<()> {
        if Path::new(name).is_absolute() {
            return PRELOAD.meta(ctx, name, meta);
        }
        ctx.def(meta, "url", name, nw_js::ALL);
        let (modules, name) = (self.clone(), name.to_owned());
        let resolve = ctx.new_closure("resolve", 1, move |ctx, _, args| {
            let specifier = ctx.to_string(args.at(0))?;
            Ok(js_str(&modules.resolve(ctx, &specifier, &name)?))
        });
        ctx.def(meta, "resolve", resolve, nw_js::ALL);
        Ok(())
    }
    fn ambient_imports(&self, name: &str, src: &[u8]) -> Vec<(String, &'static [&'static str])> {
        if Path::new(name).is_absolute() { PRELOAD.ambient_imports(name, src) } else { Vec::new() }
    }
}

pub fn setup(ctx: &mut Context, s: &Rc<Shared>) {
    let hooks = s.hooks.clone();
    ctx.set_data(Rc::new(Reader(Box::new(move |url| fetch(&hooks, url)))));
    let hooks = s.hooks.clone();
    s.styles.borrow_mut().set_loader(Box::new(move |url| if is_remote(url) { None } else { fetch_as("Stylesheet", &hooks, url).ok().map(|b| decode(&b)) }));
    let fallback = ctx.loader.take().unwrap_or_else(nw_node::modules::loader);
    nw_node::modules::modules(ctx).conditions.borrow_mut().push("browser".into());
    ctx.loader = Some(Rc::new(Modules { page: Some(Rc::downgrade(s)), base: String::new(), fallback }));
}
