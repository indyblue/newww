//! A window's page as the shell sees it.

use crate::location::Session;
use crate::bind::*;
use crate::client::Client;
use crate::desktop::{DragKind, FileRequest, Notification};
use crate::input::{Composition, Key, Modifiers, MouseButton, MouseKind};
use crate::frame::{Frame, Outer, Routing};
use crate::landing::{ABORTED, Reply};
use crate::loader::Remote;
use crate::shared::*;
use crate::storage::Store;
use crate::url::Url;
use crate::layout::{PageLayout, Resources};
use crate::view::{Layout, NoLayout};
use nw_dom::{Document, MediaContext, NodeId};
use nw_gfx::{Canvas, Color, DisplayList, FontContext, IRect, Rect};
use nw_layout::{Mark, PaintOptions, TextRange};
use nw_js::{Context, JsResult, Value};
use nw_node::event_loop::{self, LoopHandle, enter};
use nw_node::events::{EventInit, fire};
use rustc_hash::FxHashMap;
pub use nw_node::web_api::ConsoleLevel;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Services pages need an immediate answer from.
pub trait Shell {
    /// Reads a resource by absolute URL. The default knows files only.
    fn load(&self, url: &str) -> Result<Vec<u8>, String> {
        match nw_node::url::file_url_to_path(url) {
            Some(path) => std::fs::read(path).map_err(|e| e.to_string()),
            None => Err("unsupported URL scheme".into()),
        }
    }
    /// Whether to leave a page whose `beforeunload` handler asked to stay.
    fn leave_anyway(&self) -> bool {
        false
    }
    fn alert(&self, _text: &str) {}
    fn confirm(&self, _text: &str) -> bool {
        false
    }
    fn prompt(&self, _text: &str, _default: &str) -> Option<String> {
        None
    }
    /// What the clipboard has, as MIME types.
    fn clipboard_formats(&self) -> Vec<String> {
        vec![]
    }
    fn clipboard_get(&self, _mime: &str) -> Option<Vec<u8>> {
        None
    }
    /// Replaces the clipboard with several forms of the same thing.
    fn clipboard_set(&self, _contents: Vec<(String, Vec<u8>)>) {}
    /// Tell clicks and closing with [`Page::notification`].
    fn notify(&self, _n: &Notification) {}
    fn close_notification(&self, _id: u32) {}
    /// Asks the user for files. `None` if they cancel.
    fn choose_files(&self, _request: &FileRequest) -> Option<Vec<PathBuf>> {
        None
    }
    /// Where sound goes. By default nobody hears it.
    #[cfg(feature = "audio")]
    fn sound(&self) -> nw_audio::Open {
        Box::new(|| Box::new(nw_audio::Silent::default()))
    }
}
impl Shell for () {}

/// A link or form that leads to another page.
#[derive(Clone, Debug, PartialEq)]
pub struct Navigation {
    pub url: String,
    /// Window name from `target`; empty for this window.
    pub target: String,
    /// What a form sends with POST.
    pub post: Option<Post>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Post {
    pub content_type: String,
    pub body: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SelectOption {
    pub label: String,
    pub enabled: bool,
    /// Label of the `<optgroup>`.
    pub group: Option<String>,
}

/// What was clicked, as in Electron's `context-menu` event.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuTarget {
    pub link_url: String,
    pub link_text: String,
    /// Address of an image, video or audio element.
    pub src_url: String,
    /// `none`, `image`, `video`, `audio` or `canvas`.
    pub media_type: &'static str,
    pub selection_text: String,
    pub is_editable: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    pub can_cut: bool,
    pub can_copy: bool,
    pub can_paste: bool,
    pub can_select_all: bool,
}

/// What a page wants from the shell. Collected until [`Page::take_events`].
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Loaded { url: String },
    LoadFailed { url: String, reason: String },
    Title(String),
    Console(ConsoleLevel, String),
    Navigate(Navigation),
    Open { url: String, target: String, features: String, post: Option<Post> },
    /// A link with `download` was followed. `content` is there if the URL is a blob's.
    Download { url: String, filename: String, content: Option<(std::sync::Arc<[u8]>, String)> },
    Close,
    /// `window.print()`
    Print,
    /// CSS cursor name.
    Cursor(String),
    /// Where text is being edited, for input methods.
    Caret(Option<Rect>),
    /// A `<select>` was opened. Answer with [`Page::select`].
    Select { select: NodeId, rect: Rect, options: Vec<SelectOption>, selected: Option<usize> },
    /// A right click the page did not handle. With something to copy or edit, offer cut, copy
    /// and paste and answer with [`Page::edit`].
    EditMenu { x: f64, y: f64, can_copy: bool, can_edit: bool, target: Box<MenuTarget> },
    /// Why a form was not submitted.
    Invalid { control: NodeId, rect: Rect, message: String },
}

/// The page's side of the connection to the shell.
pub struct Embedder {
    pub shell: Rc<dyn Shell>,
    events: RefCell<Vec<Event>>,
    frame: Cell<bool>,
    user_agent: RefCell<String>,
    pub session: Session,
    pub partition: u32,
    /// `sessionStorage` and `localStorage` that are not saved, by origin, shared with frames.
    session_storage: Rc<RefCell<FxHashMap<String, Arc<Store>>>>,
    storage: Option<PathBuf>,
    web_security: bool,
    frame_preload: Option<Preload>,
    pub worker_preload: Option<WorkerPreload>,
    /// The page around, if this one is in a frame.
    pub outer: Option<Outer>,
    /// The document of the page.
    pub shown: RefCell<Weak<Shared>>,
    /// Scripts of the page around got at the window.
    pub reached: Cell<bool>,
    /// For the page around: a script moved the focus in here, or Tab left at the end or start.
    pub wants_focus: Cell<bool>,
    pub tab_out: Cell<Option<bool>>,
    /// A document that arrived from the network.
    landed: RefCell<Option<Landing>>,
    /// Where the page asked to go, to know it again if the embedder agrees.
    leaving: RefCell<String>,
    /// If the page may be debugged.
    pub network: OnceCell<crate::devtools::Network>,
}
struct Landing {
    /// To notice that the page was sent somewhere else meanwhile.
    ticket: u32,
    url: String,
    entry: Option<usize>,
    referrer: String,
    result: Result<Reply, String>,
}
impl Embedder {
    pub fn user_agent(&self) -> String {
        self.user_agent.borrow().clone()
    }
    /// Who the requests of the page are from.
    pub fn client(&self) -> Client {
        Client::new(self.user_agent(), self.partition, self.shown.borrow().upgrade().as_deref())
    }
    /// Who asks for the next page: this one if it wanted to go there, the one around a frame, or just the user.
    fn client_leaving(&self, url: &str) -> Client {
        if self.leaving.take() == url {
            return self.client();
        }
        Client::new(self.user_agent(), self.partition, self.outer.as_ref().and_then(|o| o.s.upgrade()).as_deref())
    }
    fn new(options: &Options, outer: Option<(Outer, &Embedder)>) -> Embedder {
        Embedder {
            shell: options.shell.clone(),
            events: RefCell::default(),
            frame: Cell::new(true),
            user_agent: options.user_agent.clone().into(),
            session: Session::default(),
            partition: options.partition,
            session_storage: outer.as_ref().map(|o| o.1.session_storage.clone()).unwrap_or_default(),
            storage: options.storage.clone(),
            web_security: options.web_security,
            frame_preload: options.frame_preload.clone(),
            worker_preload: options.worker_preload,
            outer: outer.map(|o| o.0),
            shown: RefCell::default(),
            reached: Cell::default(),
            wants_focus: Cell::default(),
            tab_out: Cell::default(),
            landed: RefCell::default(),
            leaving: RefCell::default(),
            network: OnceCell::new(),
        }
    }
    /// A request starts, which a debugger may want to know about.
    pub fn request_begins(&self, url: &str, kind: &'static str) -> Option<crate::devtools::Request> {
        self.network.get()?.begin(url, kind)
    }
    pub fn request_ends(&self, r: Option<crate::devtools::Request>, answer: Result<&Remote, &String>) {
        if let Some(n) = self.network.get() {
            n.end(r, answer);
        }
    }
    pub fn emit(&self, e: Event) {
        self.events.borrow_mut().push(e);
    }
    pub fn request_frame(&self) {
        self.frame.set(true);
    }
    pub fn navigate(&self, n: &Navigation) {
        self.leaving.replace(n.url.clone());
        self.emit(match n.target.as_str() {
            "" | "_self" | "_top" | "_parent" => Event::Navigate(n.clone()),
            t => Event::Open { url: n.url.clone(), target: t.to_owned(), features: String::new(), post: n.post.clone() },
        });
    }
}

/// Contexts to keep; see [`Page::close`].
const MAX_RETIRED: usize = 8;

type Preload = Rc<dyn Fn(&mut Context)>;
/// Gets the loop of the page or worker that started the worker.
pub type WorkerPreload = fn(&mut Context, LoopHandle);
pub struct Options {
    pub shell: Rc<dyn Shell>,
    pub fonts: FontContext,
    /// Shown where the page has no background of its own.
    pub background: Color,
    /// Without layout: nothing has a size and nothing is painted.
    pub headless: bool,
    /// Size, scale and color scheme of the window.
    pub media: MediaContext,
    /// Session shared with other windows and inherited by frames and workers.
    pub partition: u32,
    /// File for `localStorage`.
    pub storage: Option<PathBuf>,
    pub user_agent: String,
    /// Without it, pages from anywhere may load files.
    pub web_security: bool,
    /// Runs in every new page after the globals exist and before its scripts.
    pub preload: Option<Preload>,
    /// The same for the pages of frames.
    pub frame_preload: Option<Preload>,
    /// The same for workers, on their thread.
    pub worker_preload: Option<WorkerPreload>,
    /// Answers questions of debuggers about the page.
    pub inspect: bool,
}
impl Default for Options {
    fn default() -> Self {
        Options {
            shell: Rc::new(()),
            fonts: FontContext::new(),
            background: Color::WHITE,
            headless: false,
            media: MediaContext::default(),
            partition: 0,
            storage: None,
            user_agent: concat!("Mozilla/5.0 (X11; Linux x86_64) newww/", env!("CARGO_PKG_VERSION")).to_owned(),
            web_security: true,
            preload: None,
            frame_preload: None,
            worker_preload: None,
            inspect: false,
        }
    }
}

pub struct Page {
    options: Options,
    hooks: Rc<Embedder>,
    ctx: Context,
    s: Rc<Shared>,
    focused: bool,
    title: (u64, String),
    cursor: String,
    caret: Option<Rect>,
    /// When the caret last moved; it blinks from then on.
    caret_moved: Instant,
    painted: Option<Painted>,
    status: u16,
    ticket: u32,
    routing: Routing,
    /// Contexts of former documents that scripts of the page around may still use.
    retired: VecDeque<Context>,
    /// `unload` has run.
    closed: bool,
}
/// The last paint, to find out what changed since.
struct Painted {
    list: Rc<DisplayList>,
    /// DOM version, layout count, options and place of a dragged element it was made from.
    from: (u64, u64, Paint, Option<(f64, f64)>),
}
#[derive(Clone, PartialEq)]
struct Paint {
    selection: Option<TextRange>,
    highlights: Vec<(TextRange, Mark)>,
    caret: Option<(NodeId, u32)>,
    caret_visible: bool,
    background: Color,
    /// Changes with what developer tools draw.
    marks: u64,
}
const BLINK: Duration = Duration::from_millis(500);

/// Creates a context whose global object is a window with an empty document.
fn new_window(mut ctx: Context, options: &Options, hooks: &Rc<Embedder>, url: Url, media: MediaContext) -> (Context, Rc<Shared>) {
    ctx.set_data(Rc::new(nw_node::cookies::Partition(options.partition)));
    nw_node::web_api::install(&mut ctx);
    event_loop::EventLoop::of(&mut ctx).report_rejections_later();
    let console = hooks.clone();
    nw_node::web_api::set_console_hook(&mut ctx, move |_, level, text| console.emit(Event::Console(level, text.to_owned())));
    let resources = Rc::new(Resources::new(hooks.clone(), options.fonts.clone(), event_loop::EventLoop::of(&mut ctx)));
    let layout: Box<dyn Layout> =
        if options.headless { Box::new(NoLayout) } else { Box::new(PageLayout::new(options.fonts.clone(), resources.clone())) };
    let (origin, site) = crate::frame::identity(&url, hooks.outer.as_ref());
    let local = !hooks.web_security || crate::frame::is_local(&url, hooks.outer.as_ref());
    // Remote pages do not see what the app stores, and pages without an origin store nothing.
    let opaque = site.starts_with("opaque:");
    let who = if opaque { &site } else { &origin };
    let unsaved = |kind: &str| hooks.session_storage.borrow_mut().entry(format!("{kind} {who}")).or_default().clone();
    let session_storage = unsaved("session");
    let folder = options.storage.as_deref().and_then(std::path::Path::parent);
    let local_storage = match &options.storage {
        Some(p) if !opaque => Store::open(&mut ctx, crate::storage::local_path(p, &origin)),
        None if !opaque && options.partition != 0 => Store::memory(options.partition, &origin),
        _ => unsaved("local"),
    };
    let databases = (!opaque).then(|| {
        let root = if folder.is_none() && options.partition == 0 {
            PathBuf::from(format!("{:p}", Rc::as_ptr(&hooks.session_storage)))
        } else {
            crate::storage::database_root(folder, options.partition)
        };
        root.join(crate::storage::origin_name(&origin)).to_string_lossy().into_owned()
    });
    ctx.set_data(Rc::new(crate::indexeddb::Place(databases)));
    session_storage.join(&mut ctx);
    local_storage.join(&mut ctx);
    let setup = Setup {
        hooks: hooks.clone(),
        resources,
        url,
        origin,
        site,
        local,
        view: crate::view::State::new(layout, media),
        local_storage,
        session_storage,
    };
    let s = Shared::new(Document::new(), setup);
    let _ = s.resources.page.set(Rc::downgrade(&s));
    hooks.shown.replace(Rc::downgrade(&s));
    if let Some(outer) = hooks.outer.as_ref().and_then(|o| o.s.upgrade()) {
        s.resources.event_loop.wake_with(outer.resources.event_loop.handle());
    }
    if options.inspect {
        hooks.network.get_or_init(Default::default);
    }
    crate::install(&mut ctx, &s, &options.user_agent);
    if options.inspect {
        crate::devtools::install(&mut ctx, &s);
    }
    if let Some(preload) = &options.preload {
        enter(&mut ctx, |ctx| {
            preload(ctx);
            Ok(())
        });
    }
    (ctx, s)
}

impl Page {
    /// An empty page.
    pub fn new(options: Options) -> Page {
        let hooks = Rc::new(Embedder::new(&options, None));
        Page::with(Context::new(), options, hooks)
    }
    /// The page of a frame of `s`, empty at first.
    pub(crate) fn embedded(ctx: &Context, s: &Rc<Shared>, outer: Outer) -> Page {
        let media = MediaContext { width: 300.0, height: 150.0, ..s.view.media.get() };
        let options = Options {
            shell: s.hooks.shell.clone(),
            fonts: s.resources.fonts.separate(),
            background: Color::TRANSPARENT,
            headless: s.view.layout.borrow().is_none(),
            media,
            partition: s.hooks.partition,
            storage: s.hooks.storage.clone(),
            user_agent: s.hooks.user_agent(),
            web_security: s.hooks.web_security,
            preload: s.hooks.frame_preload.clone(),
            frame_preload: s.hooks.frame_preload.clone(),
            worker_preload: s.hooks.worker_preload,
            inspect: s.devtools.get().is_some(),
        };
        let hooks = Rc::new(Embedder::new(&options, Some((outer, &s.hooks))));
        let mut page = Page::with(ctx.sibling(), options, hooks);
        page.focused = false;
        page.s.view.focused.set(false);
        let s = page.s.clone();
        s.load_html(&mut page.ctx, "", false);
        page
    }
    fn with(ctx: Context, options: Options, hooks: Rc<Embedder>) -> Page {
        let blank = Url::parse("about:blank", None).expect("valid URL");
        let media = options.media;
        hooks.session.loaded(&blank, None);
        let (ctx, s) = new_window(ctx, &options, &hooks, blank, media);
        Page {
            options,
            hooks,
            ctx,
            s,
            focused: true,
            title: Default::default(),
            cursor: "default".into(),
            caret: None,
            caret_moved: Instant::now(),
            painted: None,
            ticket: 0,
            status: 200,
            routing: Routing::default(),
            retired: VecDeque::new(),
            closed: false,
        }
    }
    pub(crate) fn embedder(&self) -> Rc<Embedder> {
        self.hooks.clone()
    }
    pub(crate) fn routing(&self) -> &Routing {
        &self.routing
    }
    pub(crate) fn routing_mut(&mut self) -> &mut Routing {
        &mut self.routing
    }
    pub(crate) fn is_focused(&self) -> bool {
        self.focused
    }
    pub(crate) fn media(&self) -> MediaContext {
        self.s.view.media.get()
    }
    pub(crate) fn caret(&self) -> Option<Rect> {
        self.caret
    }
    pub(crate) fn pointer(&self) -> &str {
        &self.cursor
    }

    /// Like [`Options::inspect`], from now on.
    pub fn inspect(&mut self) {
        self.options.inspect = true;
        if self.s.devtools.get().is_none() {
            crate::devtools::install(&mut self.ctx, &self.s);
        }
        self.inspect_frames();
    }
    /// For requests from now on, and scripts of the next page.
    pub fn set_user_agent(&mut self, s: &str) {
        self.hooks.user_agent.replace(s.into());
        self.options.user_agent = s.into();
    }

    // ------------------------------------------------------------------------------ loading

    /// Replaces the page with the one at `url`. The old one stays until a remote one is there.
    pub fn load(&mut self, url: &str) {
        self.load_entry(url, None, None);
    }
    /// Loads the answer to a form.
    pub fn load_post(&mut self, url: &str, post: Post) {
        self.load_entry(url, None, Some(post));
    }
    /// Moves in the session history, like the back and forward buttons of a browser.
    pub fn go(&mut self, delta: i64) {
        self.task(|ctx, s| s.history_go(ctx, delta));
    }
    pub fn can_go(&self, delta: i64) -> bool {
        self.hooks.session.can_go(delta)
    }
    pub fn history(&self) -> crate::HistoryPosition {
        self.hooks.session.position()
    }
    /// The address of an entry of the session history.
    pub fn history_url(&self, index: usize) -> Option<String> {
        self.hooks.session.url(index)
    }
    /// Forgets where the page was before and could go forward to.
    pub fn clear_history(&self) {
        self.hooks.session.forget();
    }
    /// Fires `beforeunload`. Returns whether the page may go.
    pub fn may_leave(&mut self) -> bool {
        let free = self.task(|ctx, _| {
            let (g, init) = (ctx.global(), EventInit { cancelable: true, ..Default::default() });
            fire(ctx, &g, "BeforeUnloadEvent", "beforeunload", init, &[])
        });
        free || self.hooks.shell.leave_anyway()
    }
    fn load_entry(&mut self, url: &str, entry: Option<usize>, post: Option<Post>) {
        if !self.may_leave() {
            return self.hooks.emit(Event::LoadFailed { url: url.to_owned(), reason: ABORTED.into() });
        }
        self.ticket += 1;
        let ticket = self.ticket;
        let client = self.hooks.client_leaving(url);
        let referrer = client.referrer(url, "").unwrap_or_default();
        let landing = move |url: String, result| Landing { ticket, url, entry, referrer, result };
        let request = self.hooks.request_begins(url, "Document");
        if crate::loader::is_remote(url) {
            let (url, hooks) = (url.to_owned(), self.hooks.clone());
            let u = url.clone();
            self.s.resources.event_loop.spawn_blocking(
                move || Reply::remote(&u, &client, post),
                move |_, r| {
                    let r = r.map(|(reply, head)| {
                        if request.is_some() {
                            hooks.request_ends(request, Ok(&Remote { head, url: reply.url.clone(), body: reply.body.clone() }));
                        }
                        reply
                    });
                    hooks.landed.replace(Some(landing(url, r)));
                },
            );
            return;
        }
        let body = if url.starts_with("about:") { Ok(vec![]) } else { crate::loader::open(&self.hooks, url) };
        if let (Some(_), Ok(b)) = (&request, &body) {
            self.hooks.request_ends(request, Ok(&Remote::local(url, b)));
        }
        self.land(landing(url.to_owned(), body.map(|b| Reply::local(url, b))));
    }
    fn land(&mut self, l: Landing) {
        match l.result {
            _ if l.ticket != self.ticket => {}
            Ok(reply) => match reply.html() {
                Some(html) => {
                    self.show(&html, reply.is_xhtml(), &reply.url, l.entry, l.referrer, reply.referrer_policy);
                    self.status = reply.status;
                }
                None => {
                    self.hooks.emit(Event::Download { url: reply.url, filename: String::new(), content: None });
                    self.hooks.emit(Event::LoadFailed { url: l.url, reason: ABORTED.into() });
                }
            },
            Err(reason) => self.hooks.emit(Event::LoadFailed { url: l.url, reason }),
        }
    }
    /// Replaces the page with the given source.
    pub fn load_html(&mut self, html: &str, base_url: &str) {
        if !self.may_leave() {
            return self.hooks.emit(Event::LoadFailed { url: base_url.to_owned(), reason: ABORTED.into() });
        }
        self.ticket += 1;
        self.show(html, false, base_url, None, String::new(), String::new());
    }
    fn show(&mut self, html: &str, is_xhtml: bool, base_url: &str, entry: Option<usize>, referrer: String, referrer_policy: String) {
        let Some(url) = Url::parse(base_url, None) else {
            self.hooks.emit(Event::LoadFailed { url: base_url.to_owned(), reason: "invalid URL".into() });
            return;
        };
        self.unload();
        self.status = 200;
        self.hooks.session.loaded(&url, entry);
        // Frames share symbols and the stack with the page around.
        let ctx = if self.hooks.outer.is_some() { self.ctx.sibling() } else { Context::new() };
        let (ctx, s) = new_window(ctx, &self.options, &self.hooks, url, self.media());
        let old = std::mem::replace(&mut self.ctx, ctx);
        s.loading.referrer.replace(referrer);
        s.loading.referrer_policy.replace(referrer_policy);
        self.s = s;
        if self.hooks.reached.get() {
            if self.retired.len() == MAX_RETIRED {
                self.retired.pop_front();
            }
            self.retired.push_back(old);
        }
        self.closed = false;
        self.routing = Routing::default();
        self.s.view.focused.set(self.focused);
        self.title = Default::default();
        self.painted = None;
        let s = self.s.clone();
        if let Some(d) = s.devtools.get() {
            d.started(&self.ctx, &s, html);
        }
        self.guarded(|p| {
            s.load_html(&mut p.ctx, html, is_xhtml);
            s.enter_entry(&mut p.ctx);
        });
        self.after();
    }
    pub fn reload(&mut self) {
        let url = self.url();
        self.load(&url);
    }
    /// Lets the page go, but not what scripts may still have a hold of.
    pub(crate) fn close(&mut self) {
        self.unload();
    }
    fn unload(&mut self) {
        if std::mem::replace(&mut self.closed, true) {
            return;
        }
        let s = self.s.clone();
        enter(&mut self.ctx, |ctx| {
            let g = ctx.global();
            fire(ctx, &g, "Event", "pagehide", EventInit::default(), &[]);
            fire(ctx, &g, "Event", "unload", EventInit::default(), &[]);
            Ok(())
        });
        s.leave_entry(&mut self.ctx);
        s.local_storage.save(&mut self.ctx);
        drop((s.frames.take(), s.closing.take(), s.retired.take()));
        crate::indexeddb::leave(&mut self.ctx);
        nw_inspect::leave(&self.ctx);
        #[cfg(feature = "audio")]
        crate::audio::leave(&mut self.ctx);
        self.routing = Routing::default();
        s.dispose();
    }
    pub fn url(&self) -> String {
        self.s.location.href()
    }
    /// The answer of the server the page came from; 200 for others.
    pub fn status(&self) -> u16 {
        self.status
    }
    pub fn title(&self) -> &str {
        &self.title.1
    }

    // --------------------------------------------------------------------------- the loop

    /// Runs timers and finished background work. Returns when to call again at the latest.
    pub fn turn(&mut self) -> Option<Instant> {
        let frames = self.turn_frames();
        let mut next = event_loop::turn(&mut self.ctx).into_iter().chain(frames).min();
        self.after();
        next = next.into_iter().chain(self.frames_deadline()).min();
        let landed = self.hooks.landed.take();
        if let Some(l) = landed {
            self.land(l);
            return Some(Instant::now());
        }
        if let Some(i) = self.hooks.session.travel.take()
            && let Some(url) = self.hooks.session.url(i)
        {
            self.load_entry(&url, Some(i), None);
            return Some(Instant::now());
        }
        if let Some(due) = self.s.resources.next_frame.get() {
            if due <= Instant::now() {
                self.s.resources.next_frame.set(None);
                let epoch = &self.s.view.epoch;
                epoch.set(epoch.get() + 1);
                self.hooks.request_frame();
            } else {
                next = Some(next.map_or(due, |n| n.min(due)));
            }
        }
        if self.caret.is_none() || !self.focused {
            return next;
        }
        let phase = self.caret_phase();
        if self.painted.as_ref().is_some_and(|p| p.from.2.caret_visible != phase.is_multiple_of(2)) {
            self.hooks.request_frame();
        }
        let flip = self.caret_moved + BLINK * (phase + 1);
        Some(next.map_or(flip, |n| n.min(flip)))
    }
    /// When there is something to do that [`Page::turn`] may not have known about.
    pub(crate) fn deadline(&mut self) -> Option<Instant> {
        let own = self.s.resources.event_loop.next_deadline(&self.ctx);
        let travels = self.hooks.landed.borrow().is_some() || self.hooks.session.travel.get().is_some();
        let now = travels.then(Instant::now);
        own.into_iter().chain(now).chain(self.frames_deadline()).min()
    }
    /// Events since the last call.
    pub fn take_events(&mut self) -> Vec<Event> {
        self.hooks.events.take()
    }
    /// Whether pictures that were painted or asked for are on their way.
    pub fn loads_pictures(&self) -> bool {
        self.s.resources.is_loading()
    }
    /// Whether [`Page::frame`] has anything to do.
    pub fn wants_frame(&self) -> bool {
        self.hooks.frame.get() || self.frames_want_frame()
    }
    /// Runs animation frame callbacks, brings layout up to date and paints. Returns the changed
    /// parts of the canvas. With `full`, everything is painted.
    pub fn frame(&mut self, canvas: &mut Canvas, full: bool) -> Vec<IRect> {
        self.run_frame();
        self.guarded(|p| p.paint(canvas, full))
    }
    /// A bug in here costs a frame and a console message, not the application.
    fn guarded<T: Default>(&mut self, f: impl FnOnce(&mut Page) -> T) -> T {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self))).unwrap_or_else(|_| {
            self.hooks.emit(Event::Console(ConsoleLevel::Error, "internal error, see stderr".into()));
            T::default()
        })
    }
    fn paint(&mut self, canvas: &mut Canvas, full: bool) -> Vec<IRect> {
        let old = match self.record(full) {
            Some(old) => old,
            None => return vec![],
        };
        let (Some(painted), scale) = (&self.painted, self.media().scale) else { return vec![] };
        let list = &painted.list;
        let all = canvas.rect();
        let damage = match &old {
            Some(old) if !full => list.damage(&old.list, scale).into_iter().map(|r| r.intersect(&all)).filter(|r| !r.is_empty()).collect(),
            _ => vec![all],
        };
        for r in &damage {
            nw_gfx::render(list, canvas, scale, Some(*r));
        }
        damage
    }
    /// The display list if it changed, for the page around.
    pub(crate) fn new_list(&mut self) -> Option<Rc<DisplayList>> {
        self.guarded(|p| {
            p.record(false)?;
            Some(p.painted.as_ref()?.list.clone())
        })
    }
    /// Makes a new display list and returns the last one, unless nothing changed.
    fn record(&mut self, full: bool) -> Option<Option<Painted>> {
        let s = self.s.clone();
        if s.is_blocked() {
            return None;
        }
        s.update_layout();
        self.paint_frames();
        let doc = s.doc();
        let selection = s.selected_range();
        let caret = selection.filter(|(a, b)| a == b && doc.focused().is_some_and(|f| crate::editing::is_editable(&doc, f))).map(|p| p.0);
        let options = Paint {
            selection: selection.filter(|(a, b)| a != b).map(|(start, end)| TextRange { start, end }),
            highlights: s.highlighted_text().into_iter().chain(s.found_text()).collect(),
            caret,
            caret_visible: self.focused && self.caret_phase().is_multiple_of(2),
            background: self.options.background,
            marks: s.devtools.get().map_or(0, |d| d.drawn.get()),
        };
        let drag = s.is_dragging().then(|| s.input.pos.get());
        let from = (doc.version(), s.view.epoch.get(), options, drag);
        if self.painted.as_ref().is_some_and(|p| !full && p.from == from) {
            return None;
        }
        let o = &from.2;
        let paint = PaintOptions {
            selection: o.selection,
            highlights: o.highlights.clone(),
            caret: o.caret,
            caret_visible: o.caret_visible,
            scrollbars: true,
            base: o.background,
            dark: self.media().dark,
            only: None,
            hidden: s.moving.borrow().clone(),
        };
        let mut list = s.view.layout.borrow().paint(&doc, &s.styles.borrow(), &paint);
        if let Some((x, y)) = drag {
            s.paint_drag(&mut list, (x as f32, y as f32));
        }
        drop(doc);
        if let Some(d) = s.devtools.get() {
            d.draw(&s, &mut list);
        }
        Some(self.painted.replace(Painted { list: Rc::new(list), from }))
    }
    /// Even while the caret is shown, odd while it is not.
    fn caret_phase(&self) -> u32 {
        (self.caret_moved.elapsed().as_millis() / BLINK.as_millis()) as u32
    }
    pub fn set_background(&mut self, color: Color) {
        self.options.background = color;
        self.hooks.request_frame();
    }
    /// The part of [`Page::frame`] before painting.
    pub fn run_frame(&mut self) {
        self.hooks.frame.set(false);
        let s = self.s.clone();
        s.frame(&mut self.ctx);
        self.after();
        self.run_frames();
    }
    /// Tidies up after a task and notices changes the shell should know about.
    pub(crate) fn after(&mut self) {
        event_loop::checkpoint(&mut self.ctx);
        self.tend_frames();
        self.s.fetch_sheets(false);
        if let Some(d) = self.s.devtools.get() {
            d.flush(&self.ctx, &self.s);
        }
        self.s.doc_mut().collect_garbage();
        if self.title.0 != self.s.version.get() {
            let title = crate::document::title_text(&self.s.doc());
            if title != self.title.1 {
                self.hooks.emit(Event::Title(title.clone()));
            }
            self.title = (self.s.version.get(), title);
        }
        let caret = self.s.caret().or_else(|| self.frame_caret());
        if caret != self.caret {
            self.caret = caret;
            self.caret_moved = Instant::now();
            self.hooks.emit(Event::Caret(caret));
        }
        let cursor = self.frame_cursor().unwrap_or_else(|| self.s.cursor());
        if cursor != self.cursor {
            self.cursor.clone_from(&cursor);
            self.hooks.emit(Event::Cursor(cursor));
        }
    }
    pub(crate) fn shared(&self) -> Rc<Shared> {
        self.s.clone()
    }
    pub(crate) fn task<T: Default>(&mut self, f: impl FnOnce(&mut Context, &Rc<Shared>) -> T) -> T {
        let s = self.s.clone();
        let r = enter(&mut self.ctx, |ctx| Ok(f(ctx, &s)));
        self.after();
        r
    }

    // ------------------------------------------------------------------------------- input

    /// Mouse input in CSS px. For moves, `button` is ignored.
    pub fn mouse(&mut self, kind: MouseKind, x: f64, y: f64, button: MouseButton, modifiers: Modifiers) {
        if self.s.devtools.get().is_some_and(|d| d.is_picking()) {
            return self.own_mouse(kind, x, y, button, modifiers);
        }
        let held = self.routing.over.clone().filter(|_| self.routing.pressed);
        let target = match held {
            Some(f) => Some((self.seen_from(&f, x, y), f)),
            None if kind == MouseKind::Leave => None,
            None => self.frame_at(x, y).map(|(f, x, y)| ((x, y), f)),
        };
        let same = |a: &Option<Rc<Frame>>, b: &Rc<Frame>| a.as_ref().is_some_and(|a| Rc::ptr_eq(a, b));
        if let Some(old) = self.routing.over.take_if(|o| !target.as_ref().is_some_and(|t| Rc::ptr_eq(&t.1, o))) {
            self.in_frame(&old, |p| p.mouse(MouseKind::Leave, 0.0, 0.0, button, modifiers));
        }
        if let Some(((fx, fy), f)) = target {
            if !same(&self.routing.over, &f) {
                self.routing.over = Some(f.clone());
                self.own_mouse(MouseKind::Move, x, y, button, modifiers);
            }
            self.routing.pressed = kind == MouseKind::Down || self.routing.pressed && kind != MouseKind::Up;
            if kind == MouseKind::Down {
                self.activate(&f);
                let id = f.element;
                self.task(|ctx, s| s.set_focus(ctx, Some(id), false));
            }
            return self.in_frame(&f, |p| p.mouse(kind, fx, fy, button, modifiers));
        }
        self.own_mouse(kind, x, y, button, modifiers);
    }
    fn own_mouse(&mut self, kind: MouseKind, x: f64, y: f64, button: MouseButton, modifiers: Modifiers) {
        self.task(|ctx, s| {
            crate::input::mouse_at(ctx, s, kind, x, y, button, modifiers);
        });
    }
    /// Whether the nearest `-webkit-app-region` around a point is `drag`.
    pub fn is_drag_region(&self, x: f64, y: f64) -> bool {
        if let Some((f, x, y)) = self.frame_at(x, y) {
            return f.read(|p| p.is_drag_region(x, y));
        }
        let Some(hit) = self.s.hit_test(x, y) else { return false };
        let (doc, styles) = (self.s.doc(), self.s.styles.borrow());
        let mut regions = doc.ancestors_or_self(hit.node).filter_map(|n| Some(nw_dom::get_property_value(styles.style_of(n)?, "-webkit-app-region")));
        regions.find(|r| r != "none").is_some_and(|r| r == "drag")
    }
    /// As [`Page::mouse`], for a known target instead of the one under the pointer.
    pub fn mouse_at(&mut self, target: NodeId, kind: MouseKind, button: MouseButton, modifiers: Modifiers) {
        self.s.input.inside.set(false);
        self.task(|ctx, s| crate::input::mouse(ctx, s, kind, 0.0, 0.0, button, modifiers, Some(crate::view::Hit { node: target, text: None, scrollbar: None })));
    }
    /// Files dragged in from other applications. Returns whether the page takes them there.
    pub fn drag_files(&mut self, kind: DragKind, x: f64, y: f64, paths: &[PathBuf]) -> bool {
        if kind != DragKind::Leave
            && let Some((f, x, y)) = self.frame_at(x, y)
        {
            return self.in_frame(&f, |p| p.drag_files(kind, x, y, paths));
        }
        let s = self.s.clone();
        let hit = if kind == DragKind::Leave { None } else { s.hit_test(x, y).map(|h| h.node) };
        self.enter(|ctx| crate::input::drag_files(ctx, &s, kind, x, y, hit, paths))
    }
    /// The user clicked or closed a notification.
    pub fn notification(&mut self, id: u32, clicked: bool) {
        self.task(|ctx, s| crate::desktop::notification_event(ctx, s, id, clicked));
    }
    /// Positive deltas scroll down and right, in CSS px.
    pub fn wheel(&mut self, x: f64, y: f64, dx: f64, dy: f64, modifiers: Modifiers) {
        self.try_wheel(x, y, dx, dy, modifiers);
    }
    /// Returns whether anything came of it.
    fn try_wheel(&mut self, x: f64, y: f64, dx: f64, dy: f64, modifiers: Modifiers) -> bool {
        if let Some((f, fx, fy)) = self.frame_at(x, y)
            && self.in_frame(&f, |p| p.try_wheel(fx, fy, dx, dy, modifiers))
        {
            return true;
        }
        self.task(|ctx, s| {
            let hit = s.hit_test(x, y).map(|h| h.node);
            crate::input::wheel(ctx, s, x, y, dx, dy, modifiers, hit)
        })
    }
    /// A key press or release. Typed characters come through here too. Returns whether the page
    /// used the key.
    pub fn key(&mut self, key: &Key, down: bool) -> bool {
        if let Some(f) = self.focused_frame() {
            self.activate(&f);
            return self.in_frame(&f, |p| p.key(key, down));
        }
        self.task(|ctx, s| crate::input::key(ctx, s, down, key))
    }
    /// Text that no key event carries.
    pub fn text(&mut self, text: &str) {
        if let Some(f) = self.focused_frame() {
            return self.in_frame(&f, |p| p.text(text));
        }
        self.task(|ctx, s| crate::input::text(ctx, s, text));
    }
    pub fn composition(&mut self, kind: Composition, text: &str) {
        if let Some(f) = self.focused_frame() {
            return self.in_frame(&f, |p| p.composition(kind, text));
        }
        self.task(|ctx, s| crate::input::composition(ctx, s, kind, text));
    }
    /// The window got or lost the keyboard focus.
    pub fn focus(&mut self, on: bool) {
        self.focused = on;
        self.task(|ctx, s| {
            if s.view.focused.replace(on) == on {
                return;
            }
            let ty = if on { "focus" } else { "blur" };
            let focused = s.doc().focused();
            if let Some(f) = focused {
                let o = s.wrap(f);
                fire(ctx, &o, "FocusEvent", ty, EventInit::default(), &[]);
            }
            let g = ctx.global();
            fire(ctx, &g, "FocusEvent", ty, EventInit::default(), &[]);
            s.hooks.request_frame();
        });
    }
    /// The window was minimized, covered or shown again.
    pub fn set_visible(&mut self, on: bool) {
        if self.s.view.visible.get() == on {
            return;
        }
        self.task(|ctx, s| {
            if s.view.visible.replace(on) != on {
                let document = s.document();
                fire(ctx, &document, "Event", "visibilitychange", EventInit { bubbles: true, ..Default::default() }, &[]);
            }
        });
    }
    /// Size in CSS px, and device pixels per CSS px.
    pub fn resize(&mut self, width: f32, height: f32, scale: f32) {
        self.set_media(MediaContext { width, height, scale, ..self.media() });
    }
    pub fn set_dark(&mut self, dark: bool) {
        self.set_media(MediaContext { dark, ..self.media() });
    }
    pub fn set_media(&mut self, media: MediaContext) {
        self.s.set_media(media);
    }
    /// Position of the window and size of the screen, for scripts that ask.
    pub fn set_screen(&mut self, position: (f64, f64), screen: (f64, f64)) {
        self.s.view.screen_position.set(position);
        self.s.view.screen_size.set(screen);
    }
    /// Answers [`Event::Select`]; `None` keeps the selection.
    pub fn select(&mut self, select: NodeId, index: Option<usize>) {
        if let Some(f) = self.routing.select.take() {
            return self.in_frame(&f, |p| p.select(select, index));
        }
        self.task(|ctx, s| {
            let option = index.filter(|_| s.doc().get(select).is_some()).and_then(|i| s.doc().options(select).get(i).copied());
            if let Some(o) = option.filter(|&o| s.doc().selected_option(select) != Some(o)) {
                s.select_option(ctx, select, o);
            }
        });
    }
    /// Runs an editing command: cut, copy, paste, undo, redo, delete or selectAll.
    pub fn edit(&mut self, command: &str) -> bool {
        if let Some(f) = self.focused_frame() {
            return self.in_frame(&f, |p| p.edit(command));
        }
        self.task(|ctx, s| crate::editing::command(ctx, s, &command.to_ascii_lowercase(), ""))
    }

    // ----------------------------------------------------------------------------- scripts

    /// Runs a script in the page.
    pub fn eval(&mut self, code: &str) -> JsResult<Value> {
        self.eval_file(code, "eval")
    }
    /// As [`Page::eval`], with a file name for stack traces.
    pub fn eval_file(&mut self, code: &str, name: &str) -> JsResult<Value> {
        let mut result = Ok(U);
        self.task(|ctx, _| result = ctx.eval(code.as_bytes(), name));
        result
    }
    /// The node behind a JS value.
    pub fn node(&self, v: &Value) -> Option<NodeId> {
        node_of(v).map(|h| h.id)
    }
    /// The paper `@page { size }` asks for, or the given one.
    pub fn css_page_size(&self, (width, height): (f32, f32)) -> (f32, f32) {
        // Takes in new style sheets.
        self.s.update_layout();
        self.s.css_page_size((width, height))
    }
    /// The page on paper, as a PDF file. The title is the document's. Margins in `@page` rules win
    /// over those in the options.
    pub fn pdf(&mut self, options: nw_gfx::PdfOptions, backgrounds: bool) -> Vec<u8> {
        self.task(|ctx, s| s.print(ctx, options, backgrounds))
    }
    /// Adds a style sheet that no element owns.
    pub fn insert_css(&mut self, css: &str) -> nw_dom::SheetId {
        let sheet = nw_dom::stylesheet::StyleSheet::parse(css, nw_dom::stylesheet::Origin::Author);
        let id = self.s.styles.borrow_mut().add_sheet(sheet);
        self.s.restyle_soon();
        id
    }
    pub fn remove_css(&mut self, id: nw_dom::SheetId) {
        self.s.styles.borrow_mut().remove_sheet(id);
        self.s.restyle_soon();
    }
    /// The page's JS context. Calls into it belong in [`Page::enter`]. It is replaced by every
    /// navigation.
    pub fn context(&mut self) -> &mut Context {
        &mut self.ctx
    }
    /// Runs Rust code that calls into the page as one task; errors are reported as uncaught.
    pub fn enter<T: Default>(&mut self, f: impl FnOnce(&mut Context) -> JsResult<T>) -> T {
        let r = enter(&mut self.ctx, f);
        self.after();
        r
    }
    /// The DOM tree, for reading.
    pub fn document(&self) -> std::cell::Ref<'_, Document> {
        self.s.doc()
    }
}

impl Shared {
    pub fn css_page_size(&self, (width, height): (f32, f32)) -> (f32, f32) {
        let media = MediaContext { width, height, print: true, dark: false, ..self.view.media.get() };
        self.styles.borrow().page_rule(&media).paper((width, height))
    }
    pub fn print(&self, ctx: &mut Context, mut options: nw_gfx::PdfOptions, backgrounds: bool) -> Vec<u8> {
        let window = ctx.global();
        fire(ctx, &window, "Event", "beforeprint", EventInit::default(), &[]);
        event_loop::checkpoint(ctx);
        let mut media = MediaContext { print: true, dark: false, ..self.view.media.get() };
        (media.width, media.height) = options.content_size();
        let page = self.styles.borrow().page_rule(&media);
        let mut margins = options.margins;
        margins.iter_mut().zip(page.margins).for_each(|(m, css)| *m = css.unwrap_or(*m));
        if margins[0] + margins[2] < options.height && margins[1] + margins[3] < options.width {
            options.margins = margins;
            (media.width, media.height) = options.content_size();
        }
        if page.first.iter().any(Option::is_some) {
            let mut first = options.margins;
            first.iter_mut().zip(page.first).for_each(|(m, css)| *m = css.unwrap_or(*m));
            options.first_margins = Some(first).filter(|m| m[0] + m[2] < options.height);
        }
        let mut css = "*,::before,::after{transition:none!important}".to_owned();
        if !backgrounds {
            css += "*,::before,::after{background:none!important}";
        }
        options.title = crate::document::title_text(&self.doc());
        let pdf = self.with_media(media, &css, |l, doc| {
            let paint = PaintOptions { caret_visible: false, scrollbars: false, ..Default::default() };
            let (list, size, breaks) = l.paint_whole(doc, &self.styles.borrow(), &paint);
            let (x, y) = doc.document_element().map_or((0.0, 0.0), |r| l.scroll_offset(doc, r));
            let mut links = Vec::new();
            for a in doc.get_elements_by_tag_name(doc.root(), "a") {
                let Some(url) = doc.attr(a, "href").map(|h| self.resolve_url(h)).filter(|u| u.starts_with("http") || u.starts_with("mailto:")) else { continue };
                links.extend(l.client_rects(doc, a).into_iter().map(|r| (r.translate(x, y), url.clone())));
            }
            nw_gfx::to_pdf(&list, size, &breaks, &links, &options)
        });
        fire(ctx, &window, "Event", "afterprint", EventInit::default(), &[]);
        pdf
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        self.unload();
    }
}
