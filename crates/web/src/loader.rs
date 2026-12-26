//! Loading pages: scripts, modules, stylesheets and images.

use crate::bind::*;
use crate::layout::Picture;
use crate::page::{Embedder, Event};
use crate::shared::*;
use crate::url::{Url, decode_data_url};
use nw_dom::NodeId;
use nw_js::module::{ModuleLoader, ModuleSource};
use nw_js::{Args, Context, JsResult, JsStr, Object, Value};
use nw_node::event_loop::{EventLoop, enter, report_uncaught};
use nw_node::events::{EventInit, fire};
use nw_node::modules::find_file;
use nw_node::url::{file_url_to_path, path_to_file_url};
use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

pub fn is_remote(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}
/// Reads over HTTP, following redirects. Returns the final URL too. Blocks, so this is for pool
/// threads.
pub fn read_remote(url: &str, user_agent: &str) -> Result<(Vec<u8>, String), String> {
    use nw_node::http_client::{Cancel, Redirect, Request, send};
    let request = Request {
        method: "GET".into(),
        url: nw_node::url::Url::parse(url, None).ok_or("invalid URL")?,
        headers: vec![("user-agent".into(), user_agent.into())],
        body: None,
    };
    let mut r = send(request, Redirect::Follow, &Cancel::default()).map_err(|e| e.to_string())?;
    if !(200..300).contains(&r.head.status) {
        return Err(format!("{} {}", r.head.status, r.head.reason));
    }
    let mut body = Vec::new();
    std::io::Read::read_to_end(&mut r.body, &mut body).map_err(|e| e.to_string())?;
    Ok((body, r.url.href()))
}
/// Reads what needs no embedder. `None` for other schemes.
pub fn fetch_here(url: &str, user_agent: &str) -> Option<Result<Vec<u8>, String>> {
    Some(match url.split(':').next()? {
        "data" => decode_data_url(url).map(|d| d.1).ok_or_else(|| "invalid data URL".to_owned()),
        "blob" => nw_node::blob_urls::get(url).map(|b| b.0.to_vec()).ok_or_else(|| "unknown blob URL".to_owned()),
        "http" | "https" => read_remote(url, user_agent).map(|r| r.0),
        _ => return None,
    })
}
/// Reads a resource right away: from its URL, over HTTP, or through the embedder.
pub fn fetch(hooks: &Embedder, url: &str) -> Result<Vec<u8>, String> {
    fetch_here(url, &hooks.user_agent).unwrap_or_else(|| hooks.shell.load(url))
}
/// [`fetch`] for the current context, a page or a worker.
pub struct Reader(pub Box<dyn Fn(&str) -> Loaded>);
type Loaded = Result<Vec<u8>, String>;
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
    /// Scripts that ran or must not run.
    started: RefCell<FxHashSet<NodeId>>,
    import_map: RefCell<ImportMap>,
    modules: Cell<u32>,
    /// `<img>` elements whose `load` or `error` is still to come, and their URLs.
    waiting: RefCell<Vec<(NodeId, String)>>,
    /// Remote scripts by URL: on their way, or there and not used yet.
    remote: RefCell<FxHashMap<String, Option<Loaded>>>,
    /// Remote style sheets on their way, and `<link>`s whose events wait for them.
    sheets: RefCell<FxHashSet<String>>,
    links: RefCell<Vec<(NodeId, String)>>,
    /// What is left to do for the initial document.
    steps: RefCell<VecDeque<Step>>,
    /// Scripts inserted later that wait for their code.
    late: RefCell<Vec<NodeId>>,
    /// Names of inline modules.
    inline: RefCell<FxHashMap<NodeId, String>>,
    proceeding: Cell<bool>,
    loaded: Cell<bool>,
}
impl Default for State {
    fn default() -> Self {
        State {
            current_script: Cell::new(None),
            ready_state: Cell::new("loading"),
            started: RefCell::default(),
            import_map: RefCell::default(),
            modules: Cell::new(0),
            waiting: RefCell::default(),
            remote: RefCell::default(),
            sheets: RefCell::default(),
            links: RefCell::default(),
            steps: RefCell::default(),
            late: RefCell::default(),
            inline: RefCell::default(),
            proceeding: Cell::new(false),
            loaded: Cell::new(false),
        }
    }
}

/// Loading a page, in order. Each step waits until what it needs has arrived.
#[derive(Clone, Copy, PartialEq)]
enum Step {
    /// Scripts and painting wait for style sheets.
    Sheets,
    Script(NodeId),
    Interactive,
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
fn fire_later(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, ty: &'static str) {
    let o = s.wrap(id);
    EventLoop::of(ctx).add_timer(Duration::ZERO, false, move |ctx| {
        fire(ctx, &o, "Event", ty, EventInit::default(), &[]);
        Ok(())
    });
}

impl Shared {
    /// Fills the empty document from HTML, runs its scripts and announces the result.
    pub fn load_html(self: &Rc<Self>, ctx: &mut Context, html: &str) {
        let root = self.doc().root();
        self.doc_mut().parse_into(root, html, true);
        self.touch(ctx);
        enter(ctx, |ctx| {
            self.parsed_handlers(ctx, root);
            Ok(())
        });
        self.set_location_base();
        let scripts: Vec<_> = {
            let doc = self.doc();
            doc.composed_descendants(root).filter(|&n| doc.element(n).is_some_and(|e| e.is("script"))).collect()
        };
        let mut steps = VecDeque::from([Step::Sheets]);
        let mut deferred = Vec::new();
        let mut asynchronous = Vec::new();
        for id in scripts {
            let (kind, external, is_async, defer) = {
                let doc = self.doc();
                // A script before this one may have removed it.
                let Some(e) = doc.element(id).filter(|_| doc.is_connected(id)) else { continue };
                (script_kind(e.attr("type")), e.has_attr("src"), e.has_attr("async"), e.has_attr("defer"))
            };
            match kind {
                Some(Kind::Module) if is_async => asynchronous.push(id),
                Some(Kind::Classic) if external && is_async => asynchronous.push(id),
                Some(Kind::Module) => deferred.push(id),
                Some(Kind::Classic) if external && defer => deferred.push(id),
                Some(_) if !(self.is_nomodule(id) && kind == Some(Kind::Classic)) => steps.push_back(Step::Script(id)),
                _ => {}
            }
        }
        steps.push_back(Step::Interactive);
        steps.extend(deferred.into_iter().map(Step::Script));
        steps.push_back(Step::ContentLoaded);
        steps.extend(asynchronous.into_iter().map(Step::Script));
        steps.push_back(Step::Finish);
        // Everything can be on its way before the first of them is needed.
        for step in &steps {
            if let Step::Script(id) = step
                && let Some(url) = self.classic_url(*id)
            {
                self.arrived(&url);
            }
        }
        self.loading.steps.replace(steps);
        self.styles.borrow_mut().sync_sheets(&mut self.doc_mut());
        self.fetch_sheets();
        self.proceed(ctx);
    }

    /// Whether painting should wait, so that the page does not flash without its styles.
    pub fn is_blocked(&self) -> bool {
        self.loading.steps.borrow().front() == Some(&Step::Sheets)
    }
    /// Runs what was waiting for something from the network.
    fn proceed(self: &Rc<Self>, ctx: &mut Context) {
        let late = self.loading.late.take();
        for id in late {
            self.run_when_ready(ctx, id);
        }
        loop {
            let Some(step) = self.loading.steps.borrow().front().copied() else { break };
            if match step {
                Step::Sheets => !self.loading.sheets.borrow().is_empty(),
                Step::Script(id) => !self.try_script(ctx, id),
                _ => false,
            } {
                return;
            }
            self.loading.steps.borrow_mut().pop_front();
            match step {
                Step::Interactive => self.set_ready_state(ctx, "interactive"),
                Step::ContentLoaded => self.content_loaded(ctx),
                Step::Finish => self.finish_document(ctx),
                Step::Sheets => self.hooks.request_frame(),
                Step::Script(_) => {}
            }
        }
    }
    fn content_loaded(self: &Rc<Self>, ctx: &mut Context) {
        let document = self.document();
        enter(ctx, |ctx| {
            fire(ctx, &document, "Event", "DOMContentLoaded", EventInit { bubbles: true, ..Default::default() }, &[]);
            Ok(())
        });
    }
    fn finish_document(self: &Rc<Self>, ctx: &mut Context) {
        let root = self.doc().root();
        enter(ctx, |ctx| {
            let resources: Vec<_> = {
                let doc = self.doc();
                doc.composed_descendants(root).filter(|&n| doc.element(n).is_some_and(|e| e.is("img") || e.is("link"))).collect()
            };
            for id in resources {
                self.resource_inserted(ctx, id);
            }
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
        let document = self.document();
        enter(ctx, |ctx| {
            fire(ctx, &document, "Event", "readystatechange", EventInit::default(), &[]);
            Ok(())
        });
    }
    /// Fires `load` once no image of the page is left to wait for.
    fn finish_load(self: &Rc<Self>, ctx: &mut Context) {
        let l = &self.loading;
        if l.loaded.get() || !l.steps.borrow().is_empty() || !l.waiting.borrow().is_empty() || !l.sheets.borrow().is_empty() {
            return;
        }
        self.loading.loaded.set(true);
        let s = self.clone();
        EventLoop::of(ctx).add_timer(Duration::ZERO, false, move |ctx| {
            s.set_ready_state(ctx, "complete");
            let g = ctx.global();
            fire(ctx, &g, "Event", "load", EventInit::default(), &[]);
            fire(ctx, &g, "Event", "pageshow", EventInit::default(), &[]);
            s.hooks.emit(Event::Loaded { url: s.location.href() });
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
        self.read_later(url, |s, _, url, r| {
            s.loading.remote.borrow_mut().insert(url.to_owned(), Some(r));
        });
        false
    }
    /// Content of something that `arrived`.
    fn take(&self, url: &str) -> Result<Vec<u8>, String> {
        match self.loading.remote.borrow_mut().remove(url).flatten() {
            Some(r) => r,
            None => fetch(&self.hooks, url),
        }
    }
    /// Reads on the thread pool. Everything that waits continues afterwards.
    fn read_later(&self, url: &str, done: impl FnOnce(&Rc<Shared>, &mut Context, &str, Result<Vec<u8>, String>) + 'static) {
        let (url, agent) = (url.to_owned(), self.hooks.user_agent.clone());
        let u = url.clone();
        self.resources.event_loop.spawn_blocking(
            move || read_remote(&u, &agent).map(|r| r.0),
            move |ctx, r| {
                let Some(s) = ctx.data::<Shared>() else { return };
                done(&s, ctx, &url, r);
                // Once for all that arrives together.
                if !s.loading.proceeding.replace(true) {
                    EventLoop::of(ctx).add_timer(Duration::ZERO, false, move |ctx| {
                        s.loading.proceeding.set(false);
                        ctx.resume_modules();
                        s.proceed(ctx);
                        Ok(())
                    });
                }
            },
        );
    }
    /// Starts loading remote style sheets that the styles miss.
    pub fn fetch_sheets(&self) {
        let missing = self.styles.borrow_mut().take_missing_sheets();
        for url in missing.into_iter().filter(|u| is_remote(u)) {
            self.loading.sheets.borrow_mut().insert(url.clone());
            self.read_later(&url, |s, ctx, url, r| {
                s.loading.sheets.borrow_mut().remove(url);
                let ty = if r.is_ok() { "load" } else { "error" };
                match r {
                    Ok(css) => s.styles.borrow_mut().provide_sheet(url, &decode(&css)),
                    Err(e) => s.failed(ctx, url, &e),
                }
                // For its imports.
                s.styles.borrow_mut().sync_sheets(&mut s.doc_mut());
                s.fetch_sheets();
                s.restyle_soon();
                let links: Vec<_> = s.loading.links.borrow_mut().extract_if(.., |l| l.1 == url).collect();
                for (id, _) in links {
                    fire_later(ctx, s, id, ty);
                }
                s.finish_load(ctx);
            });
        }
    }

    // ------------------------------------------------------------------------------- scripts

    /// Address of an external classic script.
    fn classic_url(&self, id: NodeId) -> Option<String> {
        let src = {
            let doc = self.doc();
            let e = doc.element(id)?;
            e.attr("src").filter(|_| script_kind(e.attr("type")) == Some(Kind::Classic))?.to_owned()
        };
        Some(self.resolve_url(&src))
    }
    /// Whether all code of a script is here.
    fn script_ready(self: &Rc<Self>, ctx: &mut Context, id: NodeId) -> Ready {
        if self.loading.started.borrow().contains(&id) {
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
                self.loading.started.borrow_mut().insert(id);
                enter(ctx, |_| Err::<(), _>(e));
                fire_later(ctx, self, id, "error");
            }
        }
        true
    }
    fn run_when_ready(self: &Rc<Self>, ctx: &mut Context, id: NodeId) {
        if !self.try_script(ctx, id) {
            self.wrap(id);
            self.loading.late.borrow_mut().push(id);
        }
    }

    /// Prepares nodes made by an HTML fragment parser: their scripts never run, and handler
    /// attributes need compiling.
    pub fn parsed(self: &Rc<Self>, ctx: &mut Context, root: NodeId) {
        {
            let doc = self.doc();
            let scripts = doc.composed_descendants(root).filter(|&n| doc.element(n).is_some_and(|e| e.is("script")));
            self.loading.started.borrow_mut().extend(scripts);
        }
        self.parsed_handlers(ctx, root);
    }

    /// Runs a script unless it ran before. External scripts are loaded first.
    fn run_script(self: &Rc<Self>, ctx: &mut Context, id: NodeId) {
        let (kind, src, text) = {
            let doc = self.doc();
            let Some(e) = doc.element(id) else { return };
            let Some(kind) = script_kind(e.attr("type")) else { return };
            (kind, e.attr("src").map(str::to_owned), doc.text_content(id))
        };
        if src.is_none() && text.is_empty() || !self.loading.started.borrow_mut().insert(id) {
            return;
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
        enter(ctx, |ctx| match (kind, code) {
            (Kind::ImportMap, Some(code)) => self.set_import_map(ctx, &decode(&code)),
            (Kind::Classic, Some(code)) => {
                let before = self.loading.current_script.replace(Some(id));
                let r = ctx.eval(code.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&code), &url);
                self.loading.current_script.set(before);
                r.map(drop)
            }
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
        if external {
            let o = self.wrap(id);
            enter(ctx, |ctx| {
                fire(ctx, &o, "Event", "load", EventInit::default(), &[]);
                Ok(())
            });
        }
    }
    fn failed(&self, ctx: &mut Context, url: &str, why: &str) {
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
            "img" => self.image_changed(ctx, id),
            "script" if connected => match script {
                // Inline classic scripts run right away, like in browsers.
                Some(false) => self.run_script(ctx, id),
                Some(true) => {
                    let s = self.clone();
                    let o = self.wrap(id);
                    EventLoop::of(ctx).add_timer(Duration::ZERO, false, move |ctx| {
                        let _alive = &o;
                        s.run_when_ready(ctx, id);
                        Ok(())
                    });
                }
                None => {}
            },
            "link" if connected => {
                let is_sheet = self.attr(id, "rel").is_some_and(|r| r.split_ascii_whitespace().any(|r| r.eq_ignore_ascii_case("stylesheet")));
                if let Some(href) = self.attr(id, "href").filter(|_| is_sheet) {
                    self.set_location_base();
                    self.styles.borrow_mut().sync_sheets(&mut self.doc_mut());
                    self.fetch_sheets();
                    let url = self.resolve_url(&href);
                    if self.loading.sheets.borrow().contains(&url) {
                        self.wrap(id);
                        self.loading.links.borrow_mut().push((id, url));
                        return;
                    }
                    let found = self.styles.borrow().sheet_of(id).is_some();
                    fire_later(ctx, self, id, if found { "load" } else { "error" });
                }
            }
            _ => {}
        }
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

    // -------------------------------------------------------------------------------- images

    /// URL an `<img>` shows.
    fn image_url(&self, id: NodeId) -> Option<String> {
        self.attr(id, "src").filter(|u| !u.trim().is_empty()).map(|u| self.resolve_url(u.trim()))
    }
    /// Pixels of a loaded `<img>` and its size in CSS px. SVG is drawn at twice its size.
    pub fn image_pixels(&self, id: NodeId) -> Option<(Arc<nw_gfx::Image>, f32, f32)> {
        let Picture::Ready(p) = self.resources.picture(&self.image_url(id)?) else { return None };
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
    fn image_changed(self: &Rc<Self>, ctx: &mut Context, id: NodeId) {
        self.loading.waiting.borrow_mut().retain(|w| w.0 != id);
        let Some(url) = self.image_url(id) else { return };
        match self.resources.picture(&url) {
            Picture::Loading => {
                // Keeps the element alive until its event was fired.
                self.wrap(id);
                self.loading.waiting.borrow_mut().push((id, url));
            }
            Picture::Failed(_) => fire_later(ctx, self, id, "error"),
            Picture::Ready(_) => fire_later(ctx, self, id, "load"),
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

/// Finds modules by import map and URL. What neither can resolve goes to Node's loader.
pub struct Modules {
    /// The page, unless this is for a worker.
    pub page: Option<Weak<Shared>>,
    /// Address of a worker's script.
    pub base: String,
    pub fallback: Rc<dyn ModuleLoader>,
}
/// Whether a file belongs to an installed package.
fn in_package(url: &str) -> bool {
    url.starts_with("file:") && url.contains("/node_modules/")
}
/// Style sheets and pictures, which pages can import like with a bundler.
fn is_asset(path: &str) -> bool {
    let ext = path.rsplit_once('.').map_or("", |p| p.1);
    matches!(ext, "css" | "svg" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "ico" | "ttf" | "woff" | "woff2")
}
impl Modules {
    fn page(&self, ctx: &mut Context) -> JsResult<Option<Rc<Shared>>> {
        match &self.page {
            Some(s) => s.upgrade().map(Some).ok_or_else(|| ctx.type_error("The page is gone")),
            None => Ok(None),
        }
    }
}
impl ModuleLoader for Modules {
    fn resolve(&self, ctx: &mut Context, specifier: &JsStr, referrer: &str) -> JsResult<String> {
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
            return Ok(m);
        }
        if let Some(u) = url.filter(|u| !u.starts_with("node:") && !in_package(referrer)) {
            return Ok(match file_url_to_path(&u).filter(|p| !std::path::Path::new(p).is_file()).and_then(|p| find_file(&p)) {
                Some(p) => path_to_file_url(&p),
                None => u,
            });
        }
        // npm packages work without a bundler: they are looked up in `node_modules`, as in Node.
        let from = if file_url_to_path(referrer).is_some() { referrer.to_owned() } else { here };
        let found = self.fallback.resolve(ctx, specifier, &from)?;
        let g = ctx.global();
        if found.starts_with("node:") && !ctx.has_own(&g, "require")? {
            return Err(ctx.type_error(&format!("Cannot import \"{spec}\": the page has no nodeIntegration")));
        }
        Ok(if found.starts_with('/') { path_to_file_url(&found) } else { found })
    }
    fn load(&self, ctx: &mut Context, name: &str, attributes: &[(JsStr, JsStr)]) -> JsResult<ModuleSource> {
        let s = self.page(ctx)?;
        if name.starts_with("node:") {
            return self.fallback.load(ctx, name, attributes);
        }
        let path = file_url_to_path(name);
        if let Some(path) = path.as_ref().filter(|p| in_package(name) && !is_asset(p)) {
            let m = self.fallback.load(ctx, path, attributes)?;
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
                "ts" | "tsx" | "jsx" | "mts" => return nw_node::modules::read_source(ctx, &path).map(ModuleSource::Js),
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
        Ok(if ty.as_deref() == Some("json") { ModuleSource::Json(bytes) } else { ModuleSource::Js(bytes) })
    }
}

pub fn setup(ctx: &mut Context, s: &Rc<Shared>) {
    let hooks = s.hooks.clone();
    ctx.set_data(Rc::new(Reader(Box::new(move |url| fetch(&hooks, url)))));
    let hooks = s.hooks.clone();
    s.styles.borrow_mut().set_loader(Box::new(move |url| if is_remote(url) { None } else { fetch(&hooks, url).ok().map(|b| decode(&b)) }));
    let fallback = ctx.loader.take().unwrap_or_else(nw_node::modules::loader);
    nw_node::modules::modules(ctx).conditions.borrow_mut().push("browser".into());
    ctx.loader = Some(Rc::new(Modules { page: Some(Rc::downgrade(s)), base: String::new(), fallback }));

    fn picture(ctx: &mut Context, this: &Value) -> JsResult<Option<Picture>> {
        let h = this_element(ctx, this)?;
        Ok(h.s.image_url(h.id).map(|u| h.s.resources.picture(&u)))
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
                Ok(js_str(&h.s.image_url(h.id).unwrap_or_default()))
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
