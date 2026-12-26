//! The page in a window: connects `nw-web` with the window and the main process.

use crate::data::{Data, install_packing};
use nw_gfx::{Canvas, Color, FontContext, IRect, Rect};
use nw_js::{Args, Context, JsResult, JsStr, Object, Value};
use nw_node::clone::{self, Message};
use nw_node::event_loop::{self, EventLoop, LoopHandle};
use nw_web::{Composition, ConsoleLevel, DragKind, Event, FileRequest, Key, Modifiers, MouseButton, MouseKind};
use std::cell::{Cell, OnceCell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub struct PageOptions {
    /// Scripts that run before those of the page.
    pub preloads: Vec<PathBuf>,
    /// `nodeIntegration`
    pub node: bool,
    /// `webSecurity`
    pub web_security: bool,
    /// Folder for `localStorage`.
    pub storage: Option<PathBuf>,
    pub partition: u32,
    pub user_agent: String,
    pub background: Color,
    pub dark: bool,
    /// Packages get `production` as `NODE_ENV`.
    pub production: bool,
    pub headless: bool,
    pub fonts: FontContext,
    /// Sends an event to the main process and waits for the answer.
    pub ask_main: Box<dyn Fn(&'static str, Vec<Data>) -> Option<Data>>,
    /// Wakes the UI thread for this page.
    pub wake: Arc<dyn Fn() + Send + Sync>,
    /// Lets a debugger attach.
    pub debug: Option<nw_inspect::Target>,
}

/// What the page wants from its window.
pub enum PageEvent {
    /// With the status of the server's answer.
    Loaded(String, u16),
    Failed(String, String),
    Title(String),
    Console(&'static str, String),
    Navigate(String, Option<nw_web::Post>),
    /// URL, name of the window, and what a form sends there.
    Open(String, String, Option<nw_web::Post>),
    /// URL, suggested file name, and content and type if it is a blob.
    Download(String, String, Data),
    /// Channel, arguments, and the id of the call when an answer is expected.
    Message(String, Message, Option<u64>),
    Close,
    Print,
    Cursor(String),
    Zoom(f32),
    Caret(Rect),
    Select { rect: Rect, options: Vec<(String, bool)>, selected: Option<usize> },
    /// Where, and what is there.
    ContextMenu(f32, f32, Box<nw_web::MenuTarget>),
    Notify(nw_web::Notification),
    CloseNotification(u32),
}

pub type Reply = Box<dyn FnOnce(Result<Data, String>)>;

/// Shared by the page's contexts and the window.
struct Bridge {
    ask_main: Box<dyn Fn(&'static str, Vec<Data>) -> Option<Data>>,
    events: RefCell<Vec<PageEvent>>,
    /// Handlers set by `js/renderer.js` in the current context.
    on_message: RefCell<Option<Object>>,
    on_reply: RefCell<Option<Object>>,
    /// Asks the handlers of `webRequest`, for frames.
    ask: RefCell<Option<Object>>,
    /// `invoke` calls without an answer yet.
    calls: Cell<usize>,
    zoom: Cell<f32>,
}

/// Immediate answers for the page.
struct Shell {
    partition: u32,
    headless: bool,
    bridge: Rc<Bridge>,
}

impl Shell {
    /// Asks in a separate process, so that the page blocks but the question can be drawn.
    fn ask(&self, kind: &str, text: &str, default: &str) -> Option<String> {
        if self.headless {
            println!("[{kind}] {text}");
            return matches!(kind, "alert" | "confirm").then(String::new);
        }
        let out = std::process::Command::new(std::env::current_exe().ok()?).args(["--ask", kind, text, default]).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim_end_matches('\n').to_string())
    }
}
impl nw_web::Shell for Shell {
    fn load(&self, url: &str) -> Result<Vec<u8>, String> {
        if !crate::session::asks_for_files(self.partition)
            && let Some(path) = nw_node::url::file_url_to_path(url)
        {
            return std::fs::read(path).map_err(|e| e.to_string());
        }
        // The app may have a `protocol.handle` for it.
        match (self.bridge.ask_main)("load", vec![url.into()]) {
            Some(Data::Bytes(b)) => Ok(b),
            Some(Data::Str(why)) => Err(why),
            _ => Err("no answer".into()),
        }
    }
    #[cfg(feature = "audio")]
    fn sound(&self) -> nw_web::nw_audio::Open {
        use nw_web::nw_audio::{Silent, device};
        if self.headless { Box::new(|| Box::new(Silent::default())) } else { Box::new(device) }
    }
    fn leave_anyway(&self) -> bool {
        (self.bridge.ask_main)("leave-anyway", vec![]).is_some_and(|a| a.bool() == Some(true))
    }
    fn alert(&self, text: &str) {
        self.ask("alert", text, "");
    }
    fn confirm(&self, text: &str) -> bool {
        self.ask("confirm", text, "").is_some()
    }
    fn prompt(&self, text: &str, default: &str) -> Option<String> {
        self.ask("prompt", text, default)
    }
    fn choose_files(&self, r: &FileRequest) -> Option<Vec<PathBuf>> {
        let accept: Vec<String> = r.accept.iter().map(|a| format!("{a:?}")).collect();
        let options = format!(r#"{{"multiple":{},"directory":{},"save":{},"accept":[{}]}}"#, r.multiple, r.directory, r.save.is_some(), accept.join(","));
        let picked = self.ask("files", &options, r.save.as_deref().unwrap_or(""))?;
        Some(picked.split('\0').filter(|p| !p.is_empty()).map(PathBuf::from).collect())
    }
    fn notify(&self, n: &nw_web::Notification) {
        self.bridge.events.borrow_mut().push(PageEvent::Notify(n.clone()));
    }
    fn close_notification(&self, id: u32) {
        self.bridge.events.borrow_mut().push(PageEvent::CloseNotification(id));
    }
    fn clipboard_formats(&self) -> Vec<String> {
        crate::clipboard::formats()
    }
    fn clipboard_get(&self, mime: &str) -> Option<Vec<u8>> {
        crate::clipboard::get(mime)
    }
    fn clipboard_set(&self, contents: Vec<(String, Vec<u8>)>) {
        crate::clipboard::set(contents);
    }
}

pub struct Page {
    page: nw_web::Page,
    bridge: Rc<Bridge>,
    pub headless: bool,
    size: (f32, f32, f32),
    loaded: bool,
    /// Style sheets from the main process that are still in the page.
    sheets: Vec<Option<nw_dom::SheetId>>,
    deadline: Option<Instant>,
    /// The open `<select>`.
    select: Option<nw_dom::NodeId>,
    debug: Rc<OnceCell<nw_inspect::Target>>,
}

impl Drop for Page {
    fn drop(&mut self) {
        // They would keep the page's objects alive, open message ports among them.
        self.bridge.on_message.take();
        self.bridge.on_reply.take();
        self.bridge.ask.take();
    }
}
impl Page {
    pub fn new(o: PageOptions) -> Page {
        let bridge = Rc::new(Bridge {
            ask_main: o.ask_main,
            events: RefCell::default(),
            on_message: RefCell::default(),
            on_reply: RefCell::default(),
            ask: RefCell::default(),
            calls: Cell::new(0),
            zoom: Cell::new(1.0),
        });
        let (b, preloads, node, wake, production) = (bridge.clone(), o.preloads, o.node, o.wake, o.production);
        let debug = Rc::new(o.debug.map_or_else(OnceCell::new, OnceCell::from));
        let target = debug.clone();
        let (frame_bridge, frame_target) = (bridge.clone(), debug.clone());
        let options = nw_web::Options {
            shell: Rc::new(Shell { partition: o.partition, headless: o.headless, bridge: bridge.clone() }),
            fonts: o.fonts,
            media: nw_dom::MediaContext { dark: o.dark, ..Default::default() },
            background: o.background,
            user_agent: o.user_agent,
            partition: o.partition,
            web_security: o.web_security,
            storage: o.storage.map(|d| d.join("localStorage.json")),
            inspect: debug.get().is_some(),
            worker_preload: Some(|ctx, owner| {
                ctx.set_data(Rc::new(Owner(owner)));
                install_requests(ctx);
                nw_node::builtin::register_native(ctx, "page", frame_native);
            }),
            frame_preload: Some(Rc::new(move |ctx: &mut Context| {
                if let Some(t) = frame_target.get() {
                    t.attach(ctx);
                }
                ctx.set_data(frame_bridge.clone());
                install_requests(ctx);
                nw_node::builtin::register_native(ctx, "page", frame_native);
            })),
            preload: Some(Rc::new(move |ctx: &mut Context| {
                let wake = wake.clone();
                EventLoop::of(ctx).set_waker(move || wake());
                ctx.set_data(b.clone());
                b.on_message.take();
                b.on_reply.take();
                b.calls.set(0);
                if let Some(t) = target.get() {
                    t.describe("", &href(ctx));
                    t.attach(ctx);
                }
                nw_node::builtin::register_module(ctx, "newww", include_str!("../../js/renderer.js"));
                nw_node::builtin::register_module(ctx, "newww/remote", include_str!("../../js/remote.js"));
                nw_node::builtin::register_module(ctx, "@electron/remote", "module.exports = require('newww').remote;");
                for name in ["electron", "electron/renderer", "electron/common"] {
                    nw_node::builtin::register_module(ctx, name, crate::main_process::ELECTRON);
                }
                install_requests(ctx);
                nw_node::builtin::register_native(ctx, "page", native);
                let ask = ctx.new_closure("ask", 2, |ctx, _, args| {
                    let ask = nw_node::builtin::require_member(ctx, "newww/page-request", "ask")?;
                    ctx.call(&ask, &Value::Undefined, args)
                });
                b.ask.replace(Some(ask));
                if production {
                    nw_node::modules::modules(ctx).node_env.replace("production".into());
                }
                let argv = || std::env::args().collect();
                nw_node::process::process(ctx).kind.set(Some("renderer"));
                if node {
                    let file = file_of_page(ctx);
                    nw_node::install_node(ctx, argv(), &file);
                }
                if !node {
                    nw_node::run_preload(ctx, argv(), &preloads);
                    return;
                }
                for p in &preloads {
                    if let Err(e) = nw_node::require_from(ctx, p) {
                        nw_node::event_loop::report_uncaught(ctx, &e);
                    }
                }
            })),
            ..Default::default()
        };
        Page {
            page: nw_web::Page::new(options),
            bridge,
            headless: o.headless,
            size: (0.0, 0.0, 1.0),
            loaded: false,
            sheets: vec![],
            deadline: None,
            select: None,
            debug,
        }
    }

    // ------------------------------------------------------------ documents

    fn leave(&mut self) {
        self.loaded = false;
        self.sheets.iter_mut().for_each(|s| *s = None);
    }
    pub fn set_user_agent(&mut self, s: &str) {
        self.page.set_user_agent(s);
    }
    pub fn load(&mut self, url: &str, post: Option<nw_web::Post>) {
        self.leave();
        match post {
            Some(p) => self.page.load_post(url, p),
            None => self.page.load(url),
        }
    }
    /// Whether the page does not object to being closed.
    pub fn may_leave(&mut self) -> bool {
        self.page.may_leave()
    }
    pub fn load_html(&mut self, html: &str, base: &str) {
        self.leave();
        self.page.load_html(html, base);
    }
    pub fn reload(&mut self) {
        self.leave();
        self.page.reload();
    }
    /// Returns a number for [`PageView::remove_css`].
    pub fn insert_css(&mut self, css: &str) -> usize {
        self.sheets.push(Some(self.page.insert_css(css)));
        self.sheets.len() - 1
    }
    pub fn remove_css(&mut self, key: usize) {
        if let Some(id) = self.sheets.get_mut(key).and_then(Option::take) {
            self.page.remove_css(id);
        }
    }
    pub fn history(&self) -> nw_web::HistoryPosition {
        self.page.history()
    }
    pub fn history_urls(&self) -> Vec<Data> {
        (0..).map_while(|i| self.page.history_url(i)).map(Data::from).collect()
    }
    pub fn go(&mut self, delta: i64) {
        self.page.go(delta);
    }
    pub fn clear_history(&mut self) {
        self.page.clear_history();
    }
    pub fn find(&mut self, text: &str, forward: bool, match_case: bool) -> nw_web::Found {
        self.page.find(text, forward, match_case)
    }
    pub fn stop_find(&mut self, select: bool) {
        self.page.stop_find(select);
    }
    /// The size `@page` rules ask for, or the one given.
    pub fn css_page_size(&self, size: (f32, f32)) -> (f32, f32) {
        self.page.css_page_size(size)
    }
    pub fn pdf(&mut self, options: nw_gfx::PdfOptions, backgrounds: bool) -> Vec<u8> {
        self.page.pdf(options, backgrounds)
    }
    /// Runs a script; `done` gets the result, awaited if it is a promise, as a [`Message`].
    pub fn eval(&mut self, code: &str, done: Reply) {
        let done = Rc::new(RefCell::new(Some(done)));
        let finish = move |ctx: &mut Context, r: JsResult<Value>| {
            let r = r.and_then(|v| clone::serialize(ctx, &v, &[]));
            if let Some(f) = done.take() {
                f(r.map(Data::Message).map_err(|e| ctx.describe_error(&e)));
            }
        };
        // In one go, so that a rejection has its handler before it is reported.
        self.page.enter(|ctx| {
            let v = match ctx.eval(code.as_bytes(), "eval") {
                Ok(v) => v,
                Err(e) => {
                    finish(ctx, Err(e));
                    return Ok(());
                }
            };
            let p = ctx.promise_resolve_intrinsic(&v)?;
            let (a, b) = (finish.clone(), finish);
            let ok = ctx.new_closure("", 1, move |ctx, _, args| {
                a(ctx, Ok(args.at(0).clone()));
                Ok(Value::Undefined)
            });
            let err = ctx.new_closure("", 1, move |ctx, _, args| {
                b(ctx, Err(args.at(0).clone()));
                Ok(Value::Undefined)
            });
            ctx.promise_then(&p, Some(ok), Some(err));
            Ok(())
        });
    }

    /// For debugging. Without `--inspect`, scripts from before the first call cannot be stopped.
    pub fn target(&mut self) -> &nw_inspect::Target {
        let Page { debug, page, .. } = self;
        debug.get_or_init(|| {
            let t = nw_inspect::Inspector::private().target(nw_inspect::TargetKind::Page);
            t.describe(page.title(), &page.url());
            page.inspect();
            page.enter(|ctx| {
                t.attach(ctx);
                Ok(())
            });
            page.enter_frames(&|ctx| t.attach(ctx));
            t
        })
    }

    // ------------------------------------------------------------ messages

    pub fn message(&mut self, channel: &str, m: Message) {
        let f = self.bridge.on_message.borrow().clone();
        self.deliver(f, |_| vec![JsStr::from(channel).into()], m);
    }
    pub fn reply(&mut self, id: u64, ok: bool, m: Message) {
        self.bridge.calls.set(self.bridge.calls.get().saturating_sub(1));
        let f = self.bridge.on_reply.borrow().clone();
        self.deliver(f, |_| vec![Value::num(id as f64), ok.into()], m);
    }
    fn deliver(&mut self, f: Option<Object>, args: impl FnOnce(&mut Context) -> Vec<Value>, m: Message) {
        let Some(f) = f else { return };
        self.page.enter(|ctx| {
            let mut args = args(ctx);
            args.push(Data::Message(m).into_js(ctx)?);
            ctx.call(&f.into(), &Value::Undefined, &args)
        });
    }

    // ------------------------------------------------------------ input

    pub fn mouse(&mut self, k: MouseKind, x: f32, y: f32, b: MouseButton, m: Modifiers) {
        self.page.mouse(k, x as f64, y as f64, b, m);
    }
    /// Whether pressing there moves the window: `-webkit-app-region: drag`.
    pub fn is_drag_region(&self, x: f32, y: f32) -> bool {
        self.page.is_drag_region(x as f64, y as f64)
    }
    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32, m: Modifiers) {
        self.page.wheel(x as f64, y as f64, dx as f64, dy as f64, m);
    }
    /// Returns whether the page used the key.
    pub fn key(&mut self, down: bool, k: &Key) -> bool {
        self.page.key(k, down)
    }
    pub fn text(&mut self, s: &str) {
        self.page.text(s);
    }
    pub fn composition(&mut self, k: Composition, s: &str) {
        self.page.composition(k, s);
    }
    pub fn edit(&mut self, command: &str) {
        self.page.edit(command);
    }
    /// Files dragged from other programs. Returns whether the page takes them.
    pub fn drag_files(&mut self, k: DragKind, x: f32, y: f32, files: &[PathBuf]) -> bool {
        self.page.drag_files(k, x as f64, y as f64, files)
    }
    pub fn notification(&mut self, id: u32, clicked: bool) {
        self.page.notification(id, clicked);
    }
    /// The drop-down closed, with the picked option if any.
    pub fn select_closed(&mut self, i: Option<usize>) {
        if let Some(s) = self.select.take() {
            self.page.select(s, i);
        }
    }
    pub fn focus(&mut self, on: bool) {
        self.page.focus(on);
    }
    pub fn set_visible(&mut self, on: bool) {
        self.page.set_visible(on);
    }
    pub fn set_dark(&mut self, on: bool) {
        self.page.set_dark(on);
    }
    pub fn set_background(&mut self, c: Color) {
        self.page.set_background(c);
    }
    pub fn resize(&mut self, w: f32, h: f32, scale: f32, zoom: f32) {
        self.bridge.zoom.set(zoom);
        if self.size != (w, h, scale) {
            self.size = (w, h, scale);
            self.page.resize(w, h, scale);
        }
    }

    // ------------------------------------------------------------ the loop

    pub fn take_events(&mut self) -> Vec<PageEvent> {
        let mut out = self.bridge.events.take();
        for e in self.page.take_events() {
            if let (Event::Loaded { .. } | Event::Title(_), Some(t)) = (&e, self.debug.get()) {
                t.describe(self.page.title(), &self.page.url());
            }
            out.push(match e {
                Event::Loaded { url } => {
                    self.loaded = true;
                    PageEvent::Loaded(url, self.page.status())
                }
                Event::LoadFailed { url, reason } => PageEvent::Failed(url, reason),
                Event::Title(t) => PageEvent::Title(t),
                Event::Console(level, text) => {
                    let (name, error) = match level {
                        ConsoleLevel::Debug => ("debug", false),
                        ConsoleLevel::Warn => ("warning", true),
                        ConsoleLevel::Error => ("error", true),
                        _ => ("info", false),
                    };
                    if error { eprintln!("{text}") } else { println!("{text}") }
                    PageEvent::Console(name, text)
                }
                Event::Navigate(n) => PageEvent::Navigate(n.url, n.post),
                Event::Download { url, filename, content } => {
                    let content = content.map_or(Data::Null, |(bytes, ty)| Data::List(vec![Data::Bytes(bytes.to_vec()), ty.into()]));
                    PageEvent::Download(url, filename, content)
                }
                Event::Open { url, target, post, .. } => PageEvent::Open(url, target, post),
                Event::Close => PageEvent::Close,
                Event::Print => PageEvent::Print,
                Event::Cursor(c) => PageEvent::Cursor(c),
                Event::Caret(Some(r)) => PageEvent::Caret(r),
                Event::Caret(None) | Event::Invalid { .. } => continue,
                Event::Select { select, rect, options, selected } => {
                    self.select = Some(select);
                    let options = options.into_iter().map(|o| (o.label, o.enabled)).collect();
                    PageEvent::Select { rect, options, selected }
                }
                Event::EditMenu { x, y, target, .. } => PageEvent::ContextMenu(x as f32, y as f32, target),
            });
        }
        out
    }
    pub fn turn(&mut self) -> Option<Instant> {
        self.deadline = self.page.turn();
        self.deadline
    }
    pub fn wants_frame(&self) -> bool {
        self.page.wants_frame()
    }
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }
    /// Nothing is going on: loaded, painted, no answer or timer expected soon.
    pub fn is_settled(&self) -> bool {
        let soon = Instant::now() + Duration::from_millis(40);
        self.loaded && self.bridge.calls.get() == 0 && !self.wants_frame() && self.deadline.is_none_or(|d| d > soon)
    }
    pub fn frame(&mut self, c: &mut Canvas, all: bool) -> Vec<IRect> {
        self.page.frame(c, all)
    }
}

/// The native half of `js/renderer.js`.
/// What `__filename` is in a page. Pages from elsewhere get a name in the current folder.
fn file_of_page(ctx: &mut Context) -> PathBuf {
    nw_node::url::file_url_to_path(&href(ctx))
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default().join("[window]"))
}
fn href(ctx: &mut Context) -> String {
    let g = ctx.global();
    let href = ctx.get(&g, "location").and_then(|l| ctx.get_v(&l, "href")).and_then(|h| ctx.to_string(&h));
    href.map(|h| h.to_string()).unwrap_or_default()
}
/// What `fetch` follows.
fn install_requests(ctx: &mut Context) {
    nw_node::builtin::register_module(ctx, "newww/request", include_str!("../../js/request.js"));
    nw_node::builtin::register_module(ctx, "newww/page-request", include_str!("../../js/page_request.js"));
    ctx.set_data(Rc::new(nw_node::fetch::Policy("newww/page-request")));
}
/// What pages in frames, and workers, get of [`native`].
fn frame_native(ctx: &mut Context) -> JsResult<Object> {
    let o = ctx.new_object();
    ctx.methods(&o, &[("requestHandlers", 0, crate::session::get_handlers), ("ask", 2, ask)]);
    Ok(o)
}
/// The loop of what started a worker.
struct Owner(LoopHandle);
/// Asks the handlers of `webRequest` through the window. Gives a promise.
fn ask(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let Some(owner) = ctx.data::<Owner>() else {
        let ask = ctx.data::<Bridge>().and_then(|b| b.ask.borrow().clone());
        return ask.map_or(Ok(Value::Undefined), |f| ctx.call(&f.into(), &Value::Undefined, args));
    };
    let question = Data::from_js(ctx, &ctx.new_array(args.to_vec()).into())?;
    let promise = ctx.new_promise();
    let (p, id) = (promise.clone(), Rc::new(Cell::new(0)));
    let own = id.clone();
    let answer = EventLoop::of(ctx).channel(move |ctx, answer: Data| {
        EventLoop::of(ctx).close(own.get());
        event_loop::enter(ctx, |ctx| {
            let v = answer.into_js(ctx)?;
            ctx.resolve_promise(&p, v);
            Ok(())
        });
    });
    id.set(answer.id());
    owner.0.post(move |ctx| {
        event_loop::enter(ctx, |ctx| {
            let question = question.into_js(ctx)?;
            let args = ctx.list_from_array_like(&question)?;
            let promise = ask(ctx, &Value::Undefined, &args)?;
            let failed = answer.clone();
            let done = ctx.new_closure("", 1, move |ctx, _, args| {
                answer.send(Data::from_js(ctx, args.at(0))?);
                Ok(Value::Undefined)
            });
            let fail = ctx.new_closure("", 1, move |_, _, _| {
                failed.send(Data::Null);
                Ok(Value::Undefined)
            });
            ctx.invoke(&promise, "then", &[done.into(), fail.into()]).map(drop)
        });
    });
    Ok(promise.into())
}
fn native(ctx: &mut Context) -> JsResult<Object> {
    fn bridge(ctx: &mut Context) -> JsResult<Rc<Bridge>> {
        ctx.data::<Bridge>().ok_or_else(|| ctx.type_error("not a window"))
    }
    let o = ctx.new_object();
    install_packing(ctx, &o);
    ctx.methods(
        &o,
        &[
            ("requestHandlers", 0, crate::session::get_handlers),
            ("send", 3, |ctx, _, args| {
                let b = bridge(ctx)?;
                let channel = ctx.to_string(args.at(0))?.to_string();
                let Data::Message(m) = Data::from_js(ctx, args.at(1))? else {
                    return Err(ctx.type_error("expected a packed message"));
                };
                let call = args.at(2).as_f64().map(|n| n as u64);
                b.calls.set(b.calls.get() + call.is_some() as usize);
                b.events.borrow_mut().push(PageEvent::Message(channel, m, call));
                Ok(Value::Undefined)
            }),
            ("sendSync", 2, |ctx, _, args| {
                let b = bridge(ctx)?;
                let channel = ctx.to_string(args.at(0))?.to_string();
                let Data::Message(m) = Data::from_js(ctx, args.at(1))? else {
                    return Err(ctx.type_error("expected a packed message"));
                };
                match (b.ask_main)("ipc-sync", vec![channel.into(), Data::Message(m)]) {
                    Some(m) => m.into_js(ctx),
                    None => Err(ctx.error("the main process is gone")),
                }
            }),
            ("onMessage", 1, |ctx, _, args| {
                *bridge(ctx)?.on_message.borrow_mut() = args.at(0).as_object().cloned();
                Ok(Value::Undefined)
            }),
            ("onReply", 1, |ctx, _, args| {
                *bridge(ctx)?.on_reply.borrow_mut() = args.at(0).as_object().cloned();
                Ok(Value::Undefined)
            }),
            ("zoom", 0, |ctx, _, _| Ok(Value::num(bridge(ctx)?.zoom.get() as f64))),
            ("setZoom", 1, |ctx, _, args| {
                let z = ctx.to_number(args.at(0))? as f32;
                bridge(ctx)?.events.borrow_mut().push(PageEvent::Zoom(z));
                Ok(Value::Undefined)
            }),
        ],
    );
    crate::clipboard::install(ctx, &o);
    Ok(o)
}
