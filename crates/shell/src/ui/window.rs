//! Windows: requests from the main process, input, menus and frames. Backends supply a [`Host`].

use super::keys::{code_for, key_named};
use super::menu::{self, BAR_HEIGHT, Bar, Item, Look, Outcome, Popup};
use super::page::{Page, PageEvent, PageOptions};
use super::views::{SharedLayer, Slot};
use super::{Answer, Event, Op, UiHandle};
use crate::data::{Data, map};
use crate::main_process::MainHandle;
use nw_gfx::{Canvas, Color, FontContext, IRect, pt};
use nw_inspect::{Inspector, TargetKind};
use nw_web::{DragKind, Key, Modifiers, MouseButton, MouseKind};
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const FRAME: Duration = Duration::from_micros(16_600);

/// What the window system does for a window. The default does nothing.
pub trait Host {
    fn title(&self, _title: &str) {}
    fn show(&self, _on: bool) {}
    fn focus(&self) {}
    fn minimize(&self, _on: bool) {}
    fn maximize(&self, _on: bool) {}
    fn fullscreen(&self, _on: bool) {}
    fn size(&self, _w: f64, _h: f64) {}
    fn min_size(&self, _w: f64, _h: f64) {}
    fn max_size(&self, _w: f64, _h: f64) {}
    fn position(&self, _x: f64, _y: f64) {}
    fn center(&self) {}
    fn resizable(&self, _on: bool) {}
    fn on_top(&self, _on: bool) {}
    /// Asks for the user's attention.
    fn flash(&self, _on: bool) {}
    /// Whether the pointer hits the window or what is behind it.
    fn hittable(&self, _on: bool) {}
    fn icon(&self, _file: &str) {}
    fn cursor(&self, _name: &str) {}
    fn is_maximized(&self) -> bool {
        false
    }
    /// The pointer takes the window along until released, or with a cursor name such as
    /// `ne-resize` that edge.
    fn drag(&self, _edge: &str) {}
    /// Where an input method should show its window.
    fn ime_area(&self, _r: nw_gfx::Rect) {}
    /// Shows the parts of the window that `draw` fills in, given `ARGB` pixels and the width.
    fn present(&mut self, _w: u32, _h: u32, _damage: &[IRect], _draw: &mut dyn FnMut(&mut [u32])) {}
}

pub type MakeHost<'a> = &'a mut dyn FnMut(u32, &Data) -> Option<Box<dyn Host>>;

/// Window facts the main process keeps a copy of.
#[derive(Clone, PartialEq, Default)]
pub struct State {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub visible: bool,
    pub focused: bool,
    pub minimized: bool,
    pub maximized: bool,
    pub fullscreen: bool,
}
impl State {
    fn data(&self) -> Data {
        map([
            ("x", self.x.into()),
            ("y", self.y.into()),
            ("width", self.width.into()),
            ("height", self.height.into()),
            ("visible", self.visible.into()),
            ("focused", self.focused.into()),
            ("minimized", self.minimized.into()),
            ("maximized", self.maximized.into()),
            ("fullscreen", self.fullscreen.into()),
        ])
    }
}

/// Why a menu is open.
enum Purpose {
    Bar(usize),
    /// `menu.popup()`
    Ask(Option<Answer>),
    Select,
    /// Cut, copy and paste in a text field.
    Edit,
}

pub struct Window {
    pub(super) id: u32,
    main: MainHandle,
    host: Box<dyn Host>,
    page: Page,
    fonts: FontContext,
    pub state: State,
    scale: f32,
    zoom: f32,
    dark: bool,
    canvas: Canvas,
    bar: Option<Bar>,
    bar_shown: bool,
    /// The Alt key shows and hides the menu bar.
    bar_auto_hide: bool,
    /// Alt is down and no other key was pressed since.
    alt_alone: bool,
    /// The main process wants to see keys first.
    before_input: bool,
    /// Without a frame, the page moves the window and we resize it.
    frame: bool,
    resizable: bool,
    /// Where the main process thinks the page is.
    history: nw_web::HistoryPosition,
    /// Takes input: no modal window is open.
    enabled: bool,
    /// Last press on a drag region, to find double clicks.
    pressed: Option<Instant>,
    /// Entry under the pointer while no menu is open.
    bar_hover: Option<usize>,
    menu: Option<(Popup, Purpose)>,
    /// Everything must be shown again, not just what the page changed.
    redraw: bool,
    painted: bool,
    last_frame: Instant,
    pointer: (f32, f32),
    pub modifiers: Modifiers,
    /// An input method is composing text.
    pub composing: bool,
    /// Who waits for the page to have nothing left to do, and since when.
    settling: Vec<(Instant, Answer)>,
    /// Other pages shown in this window, the topmost last, and what they changed since the last frame.
    pub(super) views: Vec<Slot>,
    view_damage: Vec<IRect>,
    /// Which view, or this window's own page, has the keyboard, the pointer and a pressed button.
    pub(super) keyboard: u32,
    pub(super) pointer_in: u32,
    pub(super) pressed_in: Option<u32>,
}

impl Window {
    fn look(&self) -> Look {
        Look { scale: self.scale, dark: self.dark }
    }
    pub(super) fn bar_height(&self) -> f32 {
        if self.bar.is_some() && self.bar_shown { BAR_HEIGHT } else { 0.0 }
    }
    fn emit(&self, name: &'static str, args: Vec<Data>) {
        self.main.emit(self.id, name, args);
    }

    /// The window system reports a new size.
    pub fn resized(&mut self, width: f64, height: f64) {
        let maximized = self.host.is_maximized();
        self.update_state(|s| {
            // Some window managers report an empty size for minimized windows.
            s.minimized = width == 0.0 || height == 0.0;
            (s.width, s.height, s.maximized) = (width, height, maximized);
        });
    }
    /// The window system reports a new state.
    pub fn update_state(&mut self, f: impl FnOnce(&mut State)) {
        let old = self.state.clone();
        f(&mut self.state);
        if self.state == old {
            return;
        }
        if (self.state.width, self.state.height) != (old.width, old.height) {
            self.menu = None;
            self.fit();
        }
        let shown = |s: &State| s.visible && !s.minimized;
        if shown(&self.state) != shown(&old) {
            self.page.set_visible(shown(&self.state));
        }
        if self.state.focused != old.focused {
            self.focus_page();
            if !self.state.focused {
                self.close_menu();
            }
        }
        self.emit("state", vec![self.state.data()]);
    }
    /// Tells the page whether it has the keyboard.
    pub(super) fn focus_page(&mut self) {
        self.page.focus(self.state.focused && self.keyboard == self.id);
    }
    /// Whether the pointer at this height is for the window itself rather than for a view.
    pub(super) fn takes_pointer(&self, y: f32) -> bool {
        !self.enabled || self.menu.is_some() || y < self.bar_height()
    }
    pub(super) fn show_cursor(&self, name: &str) {
        self.host.cursor(name);
    }
    pub(super) fn show_ime(&self, r: nw_gfx::Rect) {
        self.host.ime_area(r.translate(0.0, self.bar_height()));
    }
    pub(super) fn damage_views(&mut self, damage: Vec<IRect>) {
        self.view_damage.extend(damage);
    }
    pub fn scale(&self) -> f32 {
        self.scale
    }
    pub fn set_scale(&mut self, scale: f32) {
        self.scale = scale;
        self.fit();
    }
    /// Adapts the page to the space it has.
    fn fit(&mut self) {
        let h = (self.state.height as f32 - self.bar_height()).max(1.0);
        self.page.resize(self.state.width as f32 / self.zoom, h / self.zoom, self.scale * self.zoom, self.zoom);
        let px = |v: f32| (v * self.scale).round().max(1.0) as u32;
        self.canvas.resize(px(self.state.width as f32), px(h));
        self.redraw = true;
    }

    // ------------------------------------------------------------ requests

    fn op(&mut self, name: &str, mut a: Data, answer: Option<Answer>) {
        let flag = a.at(0).bool() == Some(true);
        let pair = (a.at(0).num().unwrap_or_default(), a.at(1).num().unwrap_or_default());
        let text = a.at(0).str().unwrap_or_default().to_string();
        match name {
            "load" => {
                let post = a.at(1).str().map(str::to_owned).and_then(|content_type| match a.take(2) {
                    Data::Bytes(body) => Some(nw_web::Post { content_type, body }),
                    _ => None,
                });
                self.page.load(&text, post);
            }
            "load-html" => self.page.load_html(&text, a.at(1).str().unwrap_or("about:blank")),
            "reload" => self.page.reload(),
            "user-agent" => self.page.set_user_agent(&text),
            "ipc" => {
                if let Data::Message(m) = a.take(1) {
                    self.page.message(&text, m);
                }
            }
            "ipc-reply" => {
                if let Data::Message(m) = a.take(2) {
                    self.page.reply(pair.0 as u64, a.at(1).bool() == Some(true), m);
                }
            }
            "eval" => self.page.eval(&text, Box::new(|r| respond(answer, r))),
            "debug" => {
                crate::debugger::attach(self.id, pair.0, self.page.target(), self.main.clone());
                respond(answer, Ok(Data::Null));
            }
            "insert-css" => {
                let key = self.page.insert_css(&text);
                respond(answer, Ok((key as f64).into()));
            }
            "remove-css" => {
                self.page.remove_css(pair.0 as usize);
                respond(answer, Ok(Data::Null));
            }
            "go" => self.page.go(pair.0 as i64),
            "clear-history" => self.page.clear_history(),
            "edit-menu" => {
                let (x, y) = self.pointer;
                let can = |name: &str| a.at(0).get(name).bool() == Some(true);
                let items = vec![
                    Item::new("cut", "Cut", can("canCut")),
                    Item::new("copy", "Copy", can("canCopy")),
                    Item::new("paste", "Paste", can("canPaste")),
                    Item { separator: true, ..Default::default() },
                    Item::new("selectall", "Select All", true),
                ];
                self.open_menu(items, x, y, 0.0, None, Purpose::Edit);
            }
            "find" => {
                let f = self.page.find(&text, a.at(1).bool() != Some(false), a.at(2).bool() == Some(true));
                let area = [f.area.x, f.area.y, f.area.w, f.area.h].map(|v| (v.round() as f64).into());
                respond(answer, Ok(Data::List(vec![(f.matches as f64).into(), (f.active as f64).into(), Data::List(area.into())])));
            }
            "stop-find" => self.page.stop_find(flag),
            "pdf" => {
                let o = a.at(0);
                let num = |k: &str| o.get(k).num().unwrap_or(1.0) as f32;
                let margin = |i: usize| o.get("margins").at(i).num().unwrap_or(0.0) as f32;
                let page = |r: &Data, i: usize| r.at(i).num().unwrap_or(1.0) as usize;
                let mut paper = (num("width"), num("height"));
                if o.get("css").bool() == Some(true) {
                    paper = self.page.css_page_size(paper);
                }
                let options = nw_gfx::PdfOptions {
                    width: paper.0,
                    height: paper.1,
                    margins: std::array::from_fn(margin),
                    scale: num("scale"),
                    pages: o.get("pages").list().iter().map(|r| (page(r, 0), page(r, 1))).collect(),
                    ..Default::default()
                };
                let pdf = self.page.pdf(options, o.get("printBackground").bool() == Some(true));
                respond(answer, Ok(Data::Bytes(pdf)));
            }
            "insert-text" => {
                self.page.text(&text);
                respond(answer, Ok(Data::Null));
            }
            "edit" => self.edit(&text),
            "input" => self.synthetic_input(a.at(0)),
            "may-leave" => {
                let free = self.page.may_leave();
                // What it still wanted to say comes first.
                self.after_page();
                respond(answer, Ok(free.into()));
            }
            "crash" => panic!("asked to crash"),
            "notification" => self.page.notification(pair.0 as u32, a.at(1).bool() == Some(true)),
            "settle" => self.settling.extend(answer.map(|a| (Instant::now(), a))),
            "capture" => {
                self.frame(true);
                let mut out = Canvas::new(self.canvas.w, self.full_height());
                self.compose(&mut out.data);
                // Back from ARGB to opaque RGBA.
                for p in &mut out.data {
                    *p = 0xff00_0000 | (*p & 0xff00) | (*p & 0xff) << 16 | (*p >> 16 & 0xff);
                }
                respond(answer, Ok(map([
                    ("png", Data::Bytes(out.to_png())),
                    ("width", (out.w as f64).into()),
                    ("height", (out.h as f64).into()),
                ])));
            }
            "zoom" => {
                self.zoom = (pair.0 as f32).clamp(0.25, 5.0);
                self.fit();
            }
            "menu" => {
                let items = Item::list(a.at(0));
                self.close_menu();
                self.bar = (!items.is_empty()).then(|| Bar::new(items));
                self.fit();
            }
            "before-input" => self.before_input = flag,
            "menu-shown" => {
                (self.bar_shown, self.bar_auto_hide) = (flag, a.at(1).bool() == Some(true));
                self.close_menu();
                self.fit();
            }
            "popup" => {
                let at = (a.at(1).num().unwrap_or(self.pointer.0 as f64), a.at(2).num().unwrap_or(self.pointer.1 as f64));
                self.open_menu(Item::list(a.at(0)), at.0 as f32, at.1 as f32, 0.0, None, Purpose::Ask(answer));
            }
            "close-popup" => {
                if matches!(self.menu, Some((_, Purpose::Ask(_)))) {
                    self.close_menu();
                }
            }
            "show" => {
                self.host.show(flag);
                self.update_state(|s| s.visible = flag);
            }
            "focus" => {
                self.host.focus();
                self.assume(|s| s.focused = true);
            }
            "minimize" => {
                self.host.minimize(flag);
                self.assume(|s| s.minimized = flag);
            }
            "maximize" => {
                self.host.maximize(flag);
                self.assume(|s| s.maximized = flag);
            }
            "fullscreen" => {
                self.host.fullscreen(flag);
                self.update_state(|s| s.fullscreen = flag);
            }
            "size" => {
                self.host.size(pair.0, pair.1);
                self.assume(|s| (s.width, s.height) = pair);
            }
            "position" => {
                self.host.position(pair.0, pair.1);
                self.assume(|s| (s.x, s.y) = pair);
            }
            "min-size" => self.host.min_size(pair.0, pair.1),
            "max-size" => self.host.max_size(pair.0, pair.1),
            "center" => self.host.center(),
            "enabled" => self.enabled = flag,
            "resizable" => {
                self.resizable = flag;
                self.host.resizable(flag);
            }
            "flash" => self.host.flash(flag),
            "hittable" => self.host.hittable(flag),
            "icon" => self.host.icon(&text),
            "on-top" => self.host.on_top(flag),
            "title" => self.host.title(&text),
            "background" => self.page.set_background(color(&text)),
            _ => respond(answer, Err(format!("unknown window request '{name}'"))),
        }
        self.after_page();
    }
    /// Without a window system nobody else reports the change.
    fn assume(&mut self, f: impl FnOnce(&mut State)) {
        if self.page.headless {
            self.update_state(f);
        }
    }
    fn edit(&mut self, role: &str) {
        self.page.edit(if role == "selectall" { "selectAll" } else { role });
    }

    // ------------------------------------------------------------ input

    /// Events as in Electron's `sendInputEvent`.
    fn synthetic_input(&mut self, e: &Data) {
        let has = |name: &str| e.get("modifiers").list().iter().any(|m| m.str().is_some_and(|m| m.eq_ignore_ascii_case(name)));
        let m = Modifiers {
            ctrl: has("control") || has("ctrl"),
            shift: has("shift"),
            alt: has("alt"),
            meta: has("meta") || has("command") || has("cmd"),
        };
        let old = std::mem::replace(&mut self.modifiers, m);
        let num = |k: &str| e.get(k).num().unwrap_or_default() as f32;
        // Relative to the page, as in Electron: our menu bar is above it.
        let (x, y) = (num("x"), num("y") + self.bar_height());
        let button = match e.get("button").str() {
            Some("middle") => MouseButton::Middle,
            Some("right") => MouseButton::Right,
            _ => MouseButton::Left,
        };
        let code = e.get("keyCode").str().unwrap_or_default();
        let key = key_named(code);
        let key = Key { code: code_for(&key), key, modifiers: m, silent: true, ..Default::default() };
        match e.get("type").str().unwrap_or_default() {
            "mouseDown" => self.mouse(MouseKind::Down, x, y, button),
            "mouseUp" => self.mouse(MouseKind::Up, x, y, button),
            "mouseMove" | "mouseEnter" => self.mouse(MouseKind::Move, x, y, button),
            "mouseLeave" => self.mouse(MouseKind::Leave, x, y, button),
            // Electron's deltas are positive when scrolling up.
            "mouseWheel" => self.wheel(x, y, -num("deltaX"), -num("deltaY")),
            "keyDown" | "rawKeyDown" => drop(self.key(true, &key)),
            "keyUp" => drop(self.key(false, &key)),
            "char" => self.page.text(code),
            // Ours: files dropped from outside.
            "dropFiles" => {
                let files: Vec<_> = e.get("files").list().iter().filter_map(|f| f.str().map(Into::into)).collect();
                self.drag_files(DragKind::Over, x, y, &files);
                self.drag_files(DragKind::Drop, x, y, &files);
            }
            _ => {}
        }
        self.modifiers = old;
    }

    pub fn mouse(&mut self, kind: MouseKind, x: f32, y: f32, button: MouseButton) {
        self.pointer = (x, y);
        if !self.enabled {
            if kind == MouseKind::Down {
                self.emit("blocked", vec![]);
            }
            return;
        }
        let bar_entry = if y < self.bar_height() { self.bar.as_ref().and_then(|b| b.index_at(x, y)) } else { None };
        if let Some((menu, purpose)) = &mut self.menu {
            if let Purpose::Bar(open) = purpose
                && let Some(i) = bar_entry
            {
                match kind {
                    MouseKind::Move if i != *open => self.open_bar_menu(i, false),
                    MouseKind::Down => self.close_menu(),
                    _ => {}
                }
                return;
            }
            let r = match kind {
                MouseKind::Move => menu.mouse_move(x, y),
                MouseKind::Down => menu.mouse_button(x, y, true),
                MouseKind::Up => menu.mouse_button(x, y, false),
                MouseKind::Leave => Outcome::Handled(false),
            };
            return self.menu_outcome(r);
        }
        if !self.frame && self.frameless_mouse(kind, x, y, button) {
            return;
        }
        if y < self.bar_height() && kind != MouseKind::Leave {
            if self.bar_hover != bar_entry {
                self.bar_hover = bar_entry;
                self.redraw = true;
                self.host.cursor("default");
                self.page.mouse(MouseKind::Leave, 0.0, 0.0, button, self.modifiers);
            }
            if let (MouseKind::Down, Some(i)) = (kind, bar_entry) {
                self.open_bar_menu(i, false);
            }
            return;
        }
        if self.bar_hover.take().is_some() {
            self.redraw = true;
        }
        let (px, py) = (x / self.zoom, (y - self.bar_height()) / self.zoom);
        self.page.mouse(kind, px, py, button, self.modifiers);
        self.after_page();
    }
    /// Moving and resizing by the window's own parts. Returns whether the page must not see the event.
    fn frameless_mouse(&mut self, kind: MouseKind, x: f32, y: f32, button: MouseButton) -> bool {
        const EDGE: f32 = 5.0;
        let press = kind == MouseKind::Down && button == MouseButton::Left;
        if self.resizable && !self.state.maximized && !self.state.fullscreen && kind != MouseKind::Leave {
            let (w, h) = (self.state.width as f32, self.state.height as f32);
            let ns = if y < EDGE { "n" } else if y >= h - EDGE { "s" } else { "" };
            let we = if x < EDGE { "w" } else if x >= w - EDGE { "e" } else { "" };
            if !ns.is_empty() || !we.is_empty() {
                let edge = format!("{ns}{we}-resize");
                if press {
                    self.host.drag(&edge);
                } else if kind == MouseKind::Move {
                    self.page.mouse(MouseKind::Leave, 0.0, 0.0, button, self.modifiers);
                    self.after_page();
                    self.host.cursor(&edge);
                }
                return true;
            }
        }
        if !press || !self.page.is_drag_region(x / self.zoom, (y - self.bar_height()) / self.zoom) {
            return false;
        }
        let double = self.pressed.take().is_some_and(|t| t.elapsed() < Duration::from_millis(400));
        if double && self.resizable {
            self.op("maximize", Data::List(vec![(!self.state.maximized).into()]), None);
        } else {
            self.pressed = Some(Instant::now());
            self.host.drag("");
        }
        true
    }
    pub fn drag_files(&mut self, kind: DragKind, x: f32, y: f32, files: &[PathBuf]) {
        self.page.drag_files(kind, x / self.zoom, (y - self.bar_height()) / self.zoom, files);
        self.after_page();
    }
    /// Positive deltas scroll down and right.
    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32) {
        if !self.enabled || self.menu.is_some() || y < self.bar_height() {
            return;
        }
        if self.modifiers.ctrl {
            return self.op("zoom", Data::List(vec![((self.zoom * if dy < 0.0 { 1.1 } else { 1.0 / 1.1 }) as f64).into()]), None);
        }
        self.page.wheel(x / self.zoom, (y - self.bar_height()) / self.zoom, dx, dy, self.modifiers);
        self.after_page();
    }
    /// Returns whether something came of it.
    pub fn key(&mut self, down: bool, k: &Key) -> bool {
        if !self.enabled {
            return true;
        }
        let alone = std::mem::replace(&mut self.alt_alone, down && k.key == "Alt");
        if alone && !down && k.key == "Alt" && self.bar_auto_hide {
            self.op("menu-shown", Data::List(vec![(!self.bar_shown).into(), true.into()]), None);
        }
        if down && let Some(name) = crate::global::find(k.modifiers, &k.key) {
            self.main.emit(0, "shortcut", vec![name.into()]);
            return true;
        }
        if self.before_input {
            let m = k.modifiers;
            let input = map([
                ("type", if down { "keyDown" } else { "keyUp" }.into()),
                ("key", k.key.as_str().into()),
                ("code", k.code.as_str().into()),
                ("isAutoRepeat", k.repeat.into()),
                ("shift", m.shift.into()),
                ("control", m.ctrl.into()),
                ("alt", m.alt.into()),
                ("meta", m.meta.into()),
            ]);
            if let Some(Data::Bool(true)) = self.main.ask(self.id, "before-input", vec![input]) {
                return true;
            }
        }
        if let Some((menu, purpose)) = &mut self.menu {
            if !down {
                return true;
            }
            if let (Purpose::Bar(i), "ArrowLeft" | "ArrowRight") = (&*purpose, k.key.as_str()) {
                let (i, n) = (*i, self.bar.as_ref().map_or(1, |b| b.items.len()));
                let r = menu.key(&k.key);
                if let Outcome::Handled(false) = r {
                    self.open_bar_menu(if k.key == "ArrowLeft" { (i + n - 1) % n } else { (i + 1) % n }, true);
                } else {
                    self.menu_outcome(r);
                }
                return true;
            }
            let r = menu.key(&k.key);
            self.menu_outcome(r);
            return true;
        }
        // Menu shortcuts come first, as in native menus, except for editing keys: the page
        // implements those, and a plain key without modifiers belongs to the page too.
        let used = self.page.key(down, k) || down && self.accelerator(k);
        self.after_page();
        used
    }
    /// Runs the menu item with this shortcut.
    pub fn accelerator(&mut self, k: &Key) -> bool {
        let id = self.bar.as_ref().and_then(|bar| menu::find_accelerator(&bar.items, k.modifiers, &k.key));
        let found = id.is_some();
        if let Some(id) = id {
            self.emit("menu", vec![id.into()]);
        }
        found
    }
    pub fn text(&mut self, s: &str) {
        if !self.enabled {
            return;
        }
        self.page.text(s);
        self.after_page();
    }
    pub fn composition(&mut self, kind: nw_web::Composition, s: &str) {
        self.page.composition(kind, s);
        self.after_page();
    }
    pub fn close_requested(&mut self) {
        self.emit("close", Vec::new());
    }

    // ------------------------------------------------------------ menus

    #[allow(clippy::too_many_arguments)]
    fn open_menu(&mut self, items: Vec<Item>, x: f32, y: f32, min_width: f32, on: Option<usize>, purpose: Purpose) {
        self.close_menu();
        if items.is_empty() {
            return;
        }
        let window = (self.state.width as f32, self.state.height as f32);
        let popup = Popup::new(items, pt(x, y), min_width, on, &self.fonts, self.look(), window);
        self.menu = Some((popup, purpose));
        self.redraw = true;
        self.host.cursor("default");
    }
    fn open_bar_menu(&mut self, i: usize, keyboard: bool) {
        let Some(bar) = &self.bar else { return };
        let (x, items) = (bar.left_of(i), bar.items[i].items.clone());
        let on = if keyboard { Some(0) } else { None };
        let id = bar.items[i].id.clone();
        if items.is_empty() {
            self.emit("menu", vec![id.into()]);
            return;
        }
        self.open_menu(items, x, BAR_HEIGHT + 1.0, 0.0, on, Purpose::Bar(i));
    }
    fn close_menu(&mut self) {
        if let Some((_, purpose)) = self.menu.take() {
            self.redraw = true;
            match purpose {
                Purpose::Ask(Some(a)) => a.send(Ok(Data::Null)),
                Purpose::Select => self.page.select_closed(None),
                _ => {}
            }
        }
    }
    fn menu_outcome(&mut self, r: Outcome) {
        match r {
            Outcome::Handled(changed) => self.redraw |= changed,
            Outcome::Close => self.close_menu(),
            Outcome::Picked(id) => {
                let Some((_, purpose)) = self.menu.take() else { return };
                self.redraw = true;
                match purpose {
                    Purpose::Bar(_) => self.emit("menu", vec![id.into()]),
                    Purpose::Ask(Some(a)) => a.send(Ok(id.into())),
                    Purpose::Ask(None) => {}
                    Purpose::Select => self.page.select_closed(id.parse().ok()),
                    Purpose::Edit => self.edit(&id),
                }
                self.after_page();
            }
        }
    }

    // ------------------------------------------------------------ the page

    /// Handles what the page asked for during a call into it.
    fn after_page(&mut self) {
        for e in self.page.take_events() {
            match e {
                PageEvent::Loaded(url, status) => self.emit("loaded", vec![url.into(), (status as f64).into()]),
                PageEvent::Failed(url, why) => self.emit("load-failed", vec![url.into(), why.into()]),
                PageEvent::Title(t) => self.emit("title", vec![t.into(), self.page.history().url.into()]),
                PageEvent::Console(level, text) => self.emit("console", vec![level.into(), text.into()]),
                PageEvent::Download(url, name, content) => self.emit("download", vec![url.into(), name.into(), content]),
                PageEvent::Navigate(url, post) => self.emit("navigate", [url.into()].into_iter().chain(posted(post)).collect()),
                PageEvent::Open(url, name, post) => self.emit("open", [url.into(), name.into()].into_iter().chain(posted(post)).collect()),
                PageEvent::Message(channel, m, call) => {
                    let call = call.map_or(Data::Null, |c| Data::Num(c as f64));
                    self.emit("ipc", vec![channel.into(), Data::Message(m), call]);
                }
                PageEvent::Notify(n) => {
                    let options = map([("title", n.title.into()), ("body", n.body.into()), ("icon", n.icon.into()), ("silent", n.silent.into())]);
                    self.emit("notify", vec![(n.id as f64).into(), options]);
                }
                PageEvent::CloseNotification(id) => self.emit("close-notification", vec![(id as f64).into()]),
                PageEvent::Close => self.close_requested(),
                PageEvent::Print => self.emit("print", vec![]),
                PageEvent::Cursor(name) => self.host.cursor(&name),
                PageEvent::Zoom(z) => self.op("zoom", Data::List(vec![(z as f64).into()]), None),
                PageEvent::Caret(r) => self.host.ime_area(self.to_window(r)),
                PageEvent::Select { rect, options, selected } => {
                    let r = self.to_window(rect);
                    let items = options.into_iter().enumerate().map(|(i, (label, enabled))| Item {
                        checked: Some(Some(i) == selected),
                        ..Item::new(&i.to_string(), &label, enabled)
                    });
                    self.open_menu(items.collect(), r.x, r.y + r.h + 1.0, r.w, selected, Purpose::Select);
                }
                PageEvent::ContextMenu(x, y, t) => {
                    let (x, y) = ((x * self.zoom).round() as f64, (y * self.zoom + self.bar_height()).round() as f64);
                    let edit = map([
                        ("canUndo", t.can_undo.into()),
                        ("canRedo", t.can_redo.into()),
                        ("canCut", t.can_cut.into()),
                        ("canCopy", t.can_copy.into()),
                        ("canPaste", t.can_paste.into()),
                        ("canDelete", t.can_cut.into()),
                        ("canSelectAll", t.can_select_all.into()),
                    ]);
                    let params = map([
                        ("x", x.into()),
                        ("y", y.into()),
                        ("linkURL", t.link_url.into()),
                        ("linkText", t.link_text.into()),
                        ("srcURL", t.src_url.into()),
                        ("mediaType", t.media_type.into()),
                        ("hasImageContents", (t.media_type == "image").into()),
                        ("selectionText", t.selection_text.into()),
                        ("isEditable", t.is_editable.into()),
                        ("editFlags", edit),
                    ]);
                    self.emit("context-menu", vec![params]);
                }
            }
        }
        let history = self.page.history();
        if history != self.history {
            let urls = Data::List(self.page.history_urls());
            self.emit("history", vec![(history.index as f64).into(), urls, (history.document as f64).into()]);
            self.history = history;
        }
    }
    fn to_window(&self, r: nw_gfx::Rect) -> nw_gfx::Rect {
        let z = self.zoom;
        nw_gfx::Rect { x: r.x * z, y: r.y * z + self.bar_height(), w: r.w * z, h: r.h * z }
    }

    // ------------------------------------------------------------ frames

    fn full_height(&self) -> u32 {
        self.canvas.h + self.bar_px()
    }
    fn bar_px(&self) -> u32 {
        (self.bar_height() * self.scale).round() as u32
    }
    /// Runs what is due. Returns when to call again.
    fn turn(&mut self) -> Option<Instant> {
        let mut deadline = self.page.turn();
        self.after_page();
        let visible = self.state.visible && !self.state.minimized;
        let shown = visible || self.page.headless;
        if shown && self.wants_frame() && self.last_frame.elapsed() >= FRAME {
            self.frame(false);
            self.after_page();
            deadline = self.page.turn();
            self.after_page();
        }
        if shown && self.wants_frame() {
            let due = self.last_frame + FRAME;
            deadline = Some(deadline.map_or(due, |d| d.min(due)));
        }
        // With a menu open, the page may be waiting for the choice.
        // Endless animations and polling do not count forever.
        let waited = self.settling.first().is_some_and(|s| s.0.elapsed() > Duration::from_secs(2));
        if !self.settling.is_empty() && !self.redraw && (self.menu.is_some() || self.page.is_settled() || waited && self.page.is_loaded()) {
            self.settling.drain(..).for_each(|(_, a)| a.send(Ok(Data::Null)));
        }
        deadline
    }
    fn wants_frame(&self) -> bool {
        self.redraw || !self.view_damage.is_empty() || self.page.wants_frame()
    }
    /// One frame: animation callbacks, style, layout, painting, and showing the result.
    fn frame(&mut self, all: bool) {
        self.last_frame = Instant::now();
        let all = std::mem::take(&mut self.redraw) || all;
        let mut damage = self.page.frame(&mut self.canvas, all);
        let (w, h, bar) = (self.canvas.w, self.full_height(), self.bar_px() as i32);
        for r in &mut damage {
            (r.y0, r.y1) = (r.y0 + bar, r.y1 + bar);
        }
        damage.append(&mut self.view_damage);
        if all || (self.menu.is_some() && !damage.is_empty()) {
            damage = vec![IRect::new(0, 0, w as i32, h as i32)];
        }
        if !damage.is_empty() {
            // Borrowed apart, because the host is part of the window.
            let mut host = std::mem::replace(&mut self.host, Box::new(Detached));
            host.present(w, h, &damage, &mut |out| self.compose(out));
            self.host = host;
        }
        if !self.painted && self.page.is_loaded() {
            self.painted = true;
            self.emit("painted", Vec::new());
        }
    }
    /// Puts menu bar, page and menus together.
    fn compose(&mut self, out: &mut [u32]) {
        let w = self.canvas.w as usize;
        let split = self.bar_px() as usize * w;
        let look = self.look();
        if split > 0
            && let Some(bar) = &mut self.bar
        {
            let on = match &self.menu {
                Some((_, Purpose::Bar(i))) => Some(*i),
                _ => self.bar_hover,
            };
            let c = bar.canvas(&self.fonts, self.state.width as f32, look, on);
            blend(out, w, c, 0, 0);
        }
        self.canvas.copy_to_argb(&mut out[split..], self.canvas.rect());
        for v in &self.views {
            v.draw(out, w, self.scale, self.bar_height());
        }
        if let Some((menu, _)) = &self.menu {
            for (c, x, y) in menu.layers() {
                blend(out, w, c, x, y);
            }
        }
    }
    /// The window system lost our pixels.
    pub fn exposed(&mut self) {
        self.redraw = true;
    }
}

/// Type and content of what a form sends.
fn posted(p: Option<nw_web::Post>) -> impl Iterator<Item = Data> {
    p.into_iter().flat_map(|p| [p.content_type.into(), Data::Bytes(p.body)])
}
fn respond(to: Option<Answer>, r: Result<Data, String>) {
    if let Some(a) = to {
        a.send(r);
    }
}

struct Detached;
impl Host for Detached {}

/// Draws premultiplied `c` over `ARGB` pixels.
fn blend(out: &mut [u32], width: usize, c: &Canvas, x: i32, y: i32) {
    let height = out.len() / width.max(1);
    for cy in 0..c.h as i32 {
        let ty = cy + y;
        if ty < 0 || ty as usize >= height {
            continue;
        }
        for cx in 0..c.w as i32 {
            let tx = cx + x;
            if tx < 0 || tx as usize >= width {
                continue;
            }
            let p = c.data[(cy * c.w as i32 + cx) as usize];
            let keep = 255 - (p >> 24);
            if keep == 255 {
                continue;
            }
            let o = &mut out[ty as usize * width + tx as usize];
            let mix = |src: u32, shift: u32| (src & 0xff) + ((*o >> shift & 0xff) * keep + 127) / 255;
            *o = mix(p >> 24, 24).min(255) << 24 | mix(p, 16).min(255) << 16 | mix(p >> 8, 8).min(255) << 8 | mix(p >> 16, 0).min(255);
        }
    }
}

pub(super) fn color(s: &str) -> Color {
    let hex = s.trim_start_matches('#');
    let v = u32::from_str_radix(hex, 16).unwrap_or(0xffffff);
    match hex.len() {
        3 => Color::rgb((v >> 8 & 15) as u8 * 17, (v >> 4 & 15) as u8 * 17, (v & 15) as u8 * 17),
        // Electron writes the alpha first.
        8 => Color::rgba((v >> 16) as u8, (v >> 8) as u8, v as u8, (v >> 24) as u8),
        _ => Color::rgb((v >> 16) as u8, (v >> 8) as u8, v as u8),
    }
}

/// Position and size in CSS px.
pub struct Screen {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub scale: f64,
}

/// All windows of the program.
pub struct Windows {
    handle: UiHandle,
    main: MainHandle,
    fonts: FontContext,
    pub all: BTreeMap<u32, Window>,
    scale: f32,
    production: bool,
    dark: bool,
    headless: bool,
    inspector: Option<Inspector>,
    /// Where the views among the windows draw.
    pub(super) layers: BTreeMap<u32, SharedLayer>,
}

impl Windows {
    pub fn new(handle: UiHandle, main: MainHandle, production: bool, inspector: Option<Inspector>) -> Windows {
        Windows {
            handle,
            main,
            fonts: FontContext::scan(),
            all: BTreeMap::new(),
            scale: 1.0,
            dark: false,
            production,
            inspector,
            headless: true,
            layers: BTreeMap::new(),
        }
    }
    /// The backend is up, with these screens; the main one comes first.
    pub fn ready(&mut self, screens: &[Screen], dark: bool) {
        (self.scale, self.dark) = (screens.first().map_or(1.0, |s| s.scale as f32), dark);
        self.main.emit(0, "theme", vec![dark.into()]);
        let list = screens.iter().map(|s| {
            map([("x", s.x.into()), ("y", s.y.into()), ("width", s.width.into()), ("height", s.height.into()), ("scaleFactor", s.scale.into())])
        });
        self.main.emit(0, "ready", vec![Data::List(list.collect())]);
    }
    pub fn desktop(&mut self) {
        self.headless = false;
    }
    pub fn theme_changed(&mut self, dark: bool) {
        self.main.emit(0, "theme", vec![dark.into()]);
    }

    pub fn op(&mut self, op: Op, make: MakeHost) {
        let Op { id, name, args, answer } = op;
        match (name.as_str(), id) {
            ("theme", 0) => {
                self.dark = args.at(0).bool() == Some(true);
                for w in self.all.values_mut() {
                    w.dark = self.dark;
                    w.page.set_dark(self.dark);
                    w.redraw = true;
                }
            }
            ("create", _) => self.create(id, args.at(0), make),
            ("destroy", _) => {
                self.layers.remove(&id);
                self.all.remove(&id);
            }
            ("views", _) => self.set_views(id, args.at(0)),
            _ => {
                if name == "focus" {
                    self.focus_requested(id);
                }
                self.with(id, |w| w.op(&name, args, answer));
            }
        }
    }
    fn create(&mut self, id: u32, o: &Data, make: MakeHost) {
        let view = o.get("view").bool() == Some(true);
        let host = if view {
            let layer = SharedLayer::default();
            self.layers.insert(id, layer.clone());
            Some(Box::new(layer) as Box<dyn Host>)
        } else {
            make(id, o)
        };
        let Some(host) = host else {
            self.main.emit(id, "close", Vec::new());
            return;
        };
        let num = |k: &str, d: f64| o.get(k).num().unwrap_or(d);
        let handle = self.handle.clone();
        let main = self.main.clone();
        let page = Page::new(PageOptions {
            preloads: o.get("preloads").list().iter().filter_map(|p| p.str().map(Into::into)).collect(),
            node: o.get("nodeIntegration").bool() == Some(true),
            web_security: o.get("webSecurity").bool() != Some(false),
            partition: num("partition", 0.0) as u32,
            user_agent: o.get("userAgent").str().unwrap_or_default().into(),
            storage: o.get("storage").str().map(Into::into),
            background: o.get("backgroundColor").str().map_or(Color::WHITE, color),
            dark: self.dark,
            production: self.production,
            headless: self.headless,
            debug: self.inspector.as_ref().map(|i| i.target(TargetKind::Page)),
            // Fonts of one page must not show up in another.
            fonts: self.fonts.separate(),
            ask_main: Box::new(move |name, args| main.ask(id, name, args)),
            wake: std::sync::Arc::new(move || handle.event(Event::Wake)),
        });
        let state = State {
            x: num("x", 0.0),
            y: num("y", 0.0),
            width: num("width", 800.0),
            height: num("height", 600.0),
            visible: o.get("show").bool() != Some(false),
            focused: self.headless && !view,
            fullscreen: o.get("fullscreen").bool() == Some(true),
            ..Default::default()
        };
        let frame = o.get("frame").bool() != Some(false);
        let auto_hide = o.get("autoHideMenuBar").bool() == Some(true);
        let mut w = Window {
            bar_shown: frame && !auto_hide,
            bar_auto_hide: frame && auto_hide,
            alt_alone: false,
            before_input: false,
            frame,
            resizable: o.get("resizable").bool() != Some(false),
            history: Default::default(),
            enabled: true,
            pressed: None,
            id,
            main: self.main.clone(),
            host,
            page,
            fonts: self.fonts.clone(),
            state,
            scale: self.scale,
            zoom: num("zoomFactor", 1.0) as f32,
            dark: self.dark,
            canvas: Canvas::default(),
            bar: None,
            bar_hover: None,
            menu: None,
            redraw: true,
            painted: false,
            last_frame: Instant::now() - FRAME,
            pointer: (0.0, 0.0),
            modifiers: Modifiers::default(),
            composing: false,
            settling: Vec::new(),
            views: Vec::new(),
            view_damage: Vec::new(),
            keyboard: id,
            pointer_in: id,
            pressed_in: None,
        };
        w.fit();
        w.focus_page();
        w.emit("state", vec![w.state.data()]);
        self.all.insert(id, w);
    }
    /// Runs everything due in all windows. Returns when to call again at the latest.
    pub fn turn(&mut self) -> Option<Instant> {
        // Views come first, because windows show what they drew.
        let (views, windows): (Vec<_>, Vec<_>) = self.all.keys().copied().partition(|id| self.layers.contains_key(id));
        let first = views.into_iter().filter_map(|id| self.with(id, Window::turn)?).min();
        self.turn_views();
        let then = windows.into_iter().filter_map(|id| self.with(id, Window::turn)?).min();
        let next = first.into_iter().chain(then).min();
        if !self.all.values().any(|w| w.page.wants_frame()) {
            nw_js::heap::collect_idle(next);
        }
        next
    }
    /// Calls into a window. A bug that panics there closes only that window.
    pub fn with<R>(&mut self, id: u32, f: impl FnOnce(&mut Window) -> R) -> Option<R> {
        let w = self.all.get_mut(&id)?;
        let r = catch_unwind(AssertUnwindSafe(|| f(w)));
        if r.is_err() {
            self.layers.remove(&id);
            let w = self.all.remove(&id);
            let _ = catch_unwind(AssertUnwindSafe(|| drop(w)));
            self.main.emit(id, "crashed", Vec::new());
        }
        r.ok()
    }
}
