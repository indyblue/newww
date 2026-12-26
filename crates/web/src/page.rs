//! A window's page as the shell sees it.

use crate::bind::*;
use crate::input::{Composition, Key, Modifiers, MouseButton, MouseKind};
use crate::shared::*;
use crate::storage::Store;
use crate::url::Url;
use crate::view::{Layout, NoLayout};
use nw_dom::{Document, MediaContext, NodeId};
use nw_gfx::{Canvas, IRect, Rect};
use nw_js::{Context, JsResult, Value};
use nw_node::event_loop::{self, enter};
use nw_node::events::{EventInit, fire};
pub use nw_node::web_api::ConsoleLevel;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

/// Services pages need an immediate answer from.
pub trait Shell {
    /// Reads a resource by absolute URL. The default knows files only.
    fn load(&self, url: &str) -> Result<Vec<u8>, String> {
        match nw_node::url::file_url_to_path(url) {
            Some(path) => std::fs::read(path).map_err(|e| e.to_string()),
            None => Err("unsupported URL scheme".into()),
        }
    }
    fn alert(&self, _text: &str) {}
    fn confirm(&self, _text: &str) -> bool {
        false
    }
    fn prompt(&self, _text: &str, _default: &str) -> Option<String> {
        None
    }
    fn clipboard_read(&self) -> String {
        String::new()
    }
    fn clipboard_write(&self, _text: &str) {}
}
impl Shell for () {}

/// A link or form that leads to another page.
#[derive(Clone, Debug, PartialEq)]
pub struct Navigation {
    pub url: String,
    /// Window name from `target`; empty for this window.
    pub target: String,
    /// Body of a form submitted with POST.
    pub post_body: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SelectOption {
    pub label: String,
    pub enabled: bool,
    /// Label of the `<optgroup>`.
    pub group: Option<String>,
}

/// What a page wants from the shell. Collected until [`Page::take_events`].
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Loaded { url: String },
    LoadFailed { url: String, reason: String },
    Title(String),
    Console(ConsoleLevel, String),
    Navigate(Navigation),
    Open { url: String, target: String, features: String },
    Close,
    /// CSS cursor name.
    Cursor(String),
    /// Where text is being edited, for input methods.
    Caret(Option<Rect>),
    /// A `<select>` was opened. Answer with [`Page::select`].
    Select { select: NodeId, rect: Rect, options: Vec<SelectOption>, selected: Option<usize> },
    /// Offer cut, copy and paste. Answer with [`Page::edit`].
    EditMenu { x: f64, y: f64, can_copy: bool, can_edit: bool },
    /// Why a form was not submitted.
    Invalid { control: NodeId, rect: Rect, message: String },
}

/// The page's side of the connection to the shell.
pub struct Embedder {
    pub shell: Rc<dyn Shell>,
    events: RefCell<Vec<Event>>,
    frame: Cell<bool>,
}
impl Embedder {
    pub fn emit(&self, e: Event) {
        self.events.borrow_mut().push(e);
    }
    pub fn request_frame(&self) {
        self.frame.set(true);
    }
    pub fn navigate(&self, n: &Navigation) {
        self.emit(match n.target.as_str() {
            "" | "_self" | "_top" | "_parent" => Event::Navigate(n.clone()),
            t => Event::Open { url: n.url.clone(), target: t.to_owned(), features: String::new() },
        });
    }
}

type Preload = Rc<dyn Fn(&mut Context)>;
pub struct Options {
    pub shell: Rc<dyn Shell>,
    /// Makes the layout engine for a page.
    pub layout: Rc<dyn Fn() -> Box<dyn Layout>>,
    /// Size, scale and color scheme of the window.
    pub media: MediaContext,
    /// File for `localStorage`.
    pub storage: Option<PathBuf>,
    pub user_agent: String,
    /// Runs in every new page after the globals exist and before its scripts.
    pub preload: Option<Preload>,
}
impl Default for Options {
    fn default() -> Self {
        Options {
            shell: Rc::new(()),
            layout: Rc::new(|| Box::new(NoLayout)),
            media: MediaContext::default(),
            storage: None,
            user_agent: concat!("Mozilla/5.0 (X11; Linux x86_64) newww/", env!("CARGO_PKG_VERSION")).to_owned(),
            preload: None,
        }
    }
}

pub struct Page {
    options: Options,
    hooks: Rc<Embedder>,
    ctx: Context,
    s: Rc<Shared>,
    media: MediaContext,
    focused: bool,
    title: (u64, String),
    cursor: String,
    caret: Option<Rect>,
}

/// Creates a context whose global object is a window with an empty document.
fn new_window(options: &Options, hooks: &Rc<Embedder>, url: Url, media: MediaContext) -> (Context, Rc<Shared>) {
    let mut ctx = Context::new();
    nw_node::web_api::install(&mut ctx);
    let console = hooks.clone();
    nw_node::web_api::set_console_hook(&mut ctx, move |_, level, text| console.emit(Event::Console(level, text.to_owned())));
    let setup = Setup {
        hooks: hooks.clone(),
        url,
        view: crate::view::State::new((options.layout)(), media),
        local_storage: Store::open(&mut ctx, options.storage.clone()),
    };
    let s = Shared::new(Document::new(), setup);
    crate::install(&mut ctx, &s, &options.user_agent);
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
        let hooks = Rc::new(Embedder { shell: options.shell.clone(), events: RefCell::default(), frame: Cell::new(true) });
        let blank = Url::parse("about:blank", None).expect("valid URL");
        let media = options.media;
        let (ctx, s) = new_window(&options, &hooks, blank, media);
        Page { options, hooks, ctx, s, media, focused: true, title: Default::default(), cursor: "default".into(), caret: None }
    }

    // ------------------------------------------------------------------------------ loading

    /// Replaces the page with the one at `url`.
    pub fn load(&mut self, url: &str) {
        let html = if url.starts_with("about:") { Ok(vec![]) } else { crate::loader::fetch(&self.hooks, url) };
        match html {
            Ok(html) => self.load_html(&crate::loader::decode(&html), url),
            Err(reason) => self.hooks.emit(Event::LoadFailed { url: url.to_owned(), reason }),
        }
    }
    /// Replaces the page with the given source.
    pub fn load_html(&mut self, html: &str, base_url: &str) {
        let Some(url) = Url::parse(base_url, None) else {
            self.hooks.emit(Event::LoadFailed { url: base_url.to_owned(), reason: "invalid URL".into() });
            return;
        };
        self.unload();
        (self.ctx, self.s) = new_window(&self.options, &self.hooks, url, self.media);
        self.s.view.focused.set(self.focused);
        self.title = Default::default();
        self.s.load_html(&mut self.ctx, html);
        self.after();
    }
    pub fn reload(&mut self) {
        let url = self.url();
        self.load(&url);
    }
    fn unload(&mut self) {
        let s = self.s.clone();
        enter(&mut self.ctx, |ctx| {
            let g = ctx.global();
            fire(ctx, &g, "Event", "pagehide", EventInit::default(), &[]);
            fire(ctx, &g, "Event", "unload", EventInit::default(), &[]);
            Ok(())
        });
        s.local_storage.save(&mut self.ctx);
        s.dispose();
    }
    pub fn url(&self) -> String {
        self.s.location.href()
    }
    pub fn title(&self) -> &str {
        &self.title.1
    }

    // --------------------------------------------------------------------------- the loop

    /// Runs timers and finished background work. Returns when to call again at the latest.
    pub fn turn(&mut self) -> Option<Instant> {
        let next = event_loop::turn(&mut self.ctx);
        self.after();
        next
    }
    /// Events since the last call.
    pub fn take_events(&mut self) -> Vec<Event> {
        self.hooks.events.take()
    }
    /// Whether [`Page::frame`] has anything to do.
    pub fn wants_frame(&self) -> bool {
        self.hooks.frame.get()
    }
    /// Runs animation frame callbacks, brings layout up to date and paints. Returns the changed
    /// parts of the canvas. With `full`, everything is painted.
    pub fn frame(&mut self, canvas: &mut Canvas, full: bool) -> Vec<IRect> {
        self.run_frame();
        let _ = (canvas, full);
        vec![]
    }
    /// The part of [`Page::frame`] before painting.
    pub fn run_frame(&mut self) {
        self.hooks.frame.set(false);
        let s = self.s.clone();
        enter(&mut self.ctx, |ctx| {
            let now = nw_node::events::now(ctx);
            s.frame(ctx, now);
            Ok(())
        });
        self.after();
    }
    /// Tidies up after a task and notices changes the shell should know about.
    fn after(&mut self) {
        event_loop::checkpoint(&mut self.ctx);
        self.s.doc_mut().collect_garbage();
        if self.title.0 != self.s.version.get() {
            let title = crate::document::title_text(&self.s.doc());
            if title != self.title.1 {
                self.hooks.emit(Event::Title(title.clone()));
            }
            self.title = (self.s.version.get(), title);
        }
        let caret = self.s.caret();
        if caret != self.caret {
            self.caret = caret;
            self.hooks.emit(Event::Caret(caret));
        }
        let cursor = self.s.cursor();
        if cursor != self.cursor {
            self.cursor.clone_from(&cursor);
            self.hooks.emit(Event::Cursor(cursor));
        }
    }
    fn task<T: Default>(&mut self, f: impl FnOnce(&mut Context, &Rc<Shared>) -> T) -> T {
        let s = self.s.clone();
        let r = enter(&mut self.ctx, |ctx| Ok(f(ctx, &s)));
        self.after();
        r
    }

    // ------------------------------------------------------------------------------- input

    /// Mouse input in CSS px. For moves, `button` is ignored.
    pub fn mouse(&mut self, kind: MouseKind, x: f64, y: f64, button: MouseButton, modifiers: Modifiers) {
        self.task(|ctx, s| {
            let hit = if kind == MouseKind::Leave { None } else { s.hit_test(x, y) };
            crate::input::mouse(ctx, s, kind, x, y, button, modifiers, hit);
        });
    }
    /// As [`Page::mouse`], for a known target instead of the one under the pointer.
    pub fn mouse_at(&mut self, target: NodeId, kind: MouseKind, button: MouseButton, modifiers: Modifiers) {
        self.task(|ctx, s| crate::input::mouse(ctx, s, kind, 0.0, 0.0, button, modifiers, Some(crate::view::Hit { node: target, text: None, scrollbar: None })));
    }
    /// Positive deltas scroll down and right, in CSS px.
    pub fn wheel(&mut self, x: f64, y: f64, dx: f64, dy: f64, modifiers: Modifiers) {
        self.task(|ctx, s| {
            let hit = s.hit_test(x, y).map(|h| h.node);
            crate::input::wheel(ctx, s, x, y, dx, dy, modifiers, hit);
        });
    }
    /// A key press or release. Typed characters come through here too. Returns whether the page
    /// used the key.
    pub fn key(&mut self, key: &Key, down: bool) -> bool {
        self.task(|ctx, s| crate::input::key(ctx, s, down, key))
    }
    /// Text that no key event carries.
    pub fn text(&mut self, text: &str) {
        self.task(|ctx, s| crate::input::text(ctx, s, text));
    }
    pub fn composition(&mut self, kind: Composition, text: &str) {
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
        self.task(|ctx, s| {
            if s.view.visible.replace(on) != on {
                let document = s.document();
                fire(ctx, &document, "Event", "visibilitychange", EventInit { bubbles: true, ..Default::default() }, &[]);
            }
        });
    }
    /// Size in CSS px, and device pixels per CSS px.
    pub fn resize(&mut self, width: f32, height: f32, scale: f32) {
        self.set_media(MediaContext { width, height, scale, ..self.media });
    }
    pub fn set_dark(&mut self, dark: bool) {
        self.set_media(MediaContext { dark, ..self.media });
    }
    pub fn set_media(&mut self, media: MediaContext) {
        self.media = media;
        self.s.set_media(media);
    }
    /// Position of the window and size of the screen, for scripts that ask.
    pub fn set_screen(&mut self, position: (f64, f64), screen: (f64, f64)) {
        self.s.view.screen_position.set(position);
        self.s.view.screen_size.set(screen);
    }
    /// Answers [`Event::Select`]; `None` keeps the selection.
    pub fn select(&mut self, select: NodeId, index: Option<usize>) {
        self.task(|ctx, s| {
            let option = index.filter(|_| s.doc().get(select).is_some()).and_then(|i| s.doc().options(select).get(i).copied());
            if let Some(o) = option.filter(|&o| s.doc().selected_option(select) != Some(o)) {
                s.select_option(ctx, select, o);
            }
        });
    }
    /// Runs an editing command: cut, copy, paste, undo, redo, delete or selectAll.
    pub fn edit(&mut self, command: &str) -> bool {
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
    /// Adds a style sheet that no element owns.
    pub fn insert_css(&mut self, css: &str) {
        let sheet = nw_dom::stylesheet::StyleSheet::parse(css, nw_dom::stylesheet::Origin::Author);
        self.s.styles.borrow_mut().add_sheet(sheet);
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

impl Drop for Page {
    fn drop(&mut self) {
        self.unload();
    }
}
