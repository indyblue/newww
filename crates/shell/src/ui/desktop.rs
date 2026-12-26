//! Real windows, through winit and softbuffer.

use super::keys::{dom_code, dom_key};
use super::window::{Host, Screen, Window, Windows};
use super::{Event, UiHandle};
use crate::data::Data;
use nw_gfx::IRect;
use nw_web::{Composition, DragKind, Key, Modifiers, MouseButton, MouseKind};
use std::cell::Cell;
use std::collections::HashMap;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize, PhysicalPosition};
use winit::event::{ElementState, Ime, MouseScrollDelta, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, OwnedDisplayHandle};
use winit::window::{CursorIcon, Fullscreen, Icon, ResizeDirection, Theme, UserAttentionType, Window as OsWindow, WindowAttributes, WindowId, WindowLevel};

type Surface = softbuffer::Surface<OwnedDisplayHandle, Rc<OsWindow>>;

const EDGES: [(&str, ResizeDirection); 8] = [
    ("n-resize", ResizeDirection::North),
    ("ne-resize", ResizeDirection::NorthEast),
    ("e-resize", ResizeDirection::East),
    ("se-resize", ResizeDirection::SouthEast),
    ("s-resize", ResizeDirection::South),
    ("sw-resize", ResizeDirection::SouthWest),
    ("w-resize", ResizeDirection::West),
    ("nw-resize", ResizeDirection::NorthWest),
];

struct Desktop {
    os: Rc<OsWindow>,
    surface: Surface,
    size: (u32, u32),
    cursor: Cell<CursorIcon>,
}

impl Host for Desktop {
    fn title(&self, title: &str) {
        self.os.set_title(title);
    }
    fn show(&self, on: bool) {
        self.os.set_visible(on);
    }
    fn focus(&self) {
        self.os.focus_window();
    }
    fn minimize(&self, on: bool) {
        self.os.set_minimized(on);
    }
    fn maximize(&self, on: bool) {
        self.os.set_maximized(on);
    }
    fn fullscreen(&self, on: bool) {
        self.os.set_fullscreen(on.then_some(Fullscreen::Borderless(None)));
    }
    fn size(&self, w: f64, h: f64) {
        let _ = self.os.request_inner_size(LogicalSize::new(w, h));
    }
    fn min_size(&self, w: f64, h: f64) {
        self.os.set_min_inner_size(limit(w, h));
    }
    fn max_size(&self, w: f64, h: f64) {
        self.os.set_max_inner_size(limit(w, h));
    }
    fn position(&self, x: f64, y: f64) {
        self.os.set_outer_position(LogicalPosition::new(x, y));
    }
    fn center(&self) {
        if let Some(m) = self.os.current_monitor() {
            let (s, w, at) = (m.size(), self.os.outer_size(), m.position());
            let mid = |start: i32, room: u32, len: u32| start + (room.saturating_sub(len) / 2) as i32;
            self.os.set_outer_position(PhysicalPosition::new(mid(at.x, s.width, w.width), mid(at.y, s.height, w.height)));
        }
    }
    fn resizable(&self, on: bool) {
        self.os.set_resizable(on);
    }
    fn flash(&self, on: bool) {
        self.os.request_user_attention(on.then_some(UserAttentionType::Informational));
    }
    fn hittable(&self, on: bool) {
        let _ = self.os.set_cursor_hittest(on);
    }
    fn icon(&self, file: &str) {
        self.os.set_window_icon(icon(file));
    }
    fn on_top(&self, on: bool) {
        self.os.set_window_level(if on { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal });
    }
    fn cursor(&self, name: &str) {
        self.os.set_cursor_visible(name != "none");
        let icon = name.parse().unwrap_or_default();
        if self.cursor.replace(icon) != icon {
            self.os.set_cursor(icon);
        }
    }
    fn is_maximized(&self) -> bool {
        self.os.is_maximized()
    }
    fn drag(&self, edge: &str) {
        // Fails when the button is up again already.
        let _ = match EDGES.iter().find(|e| e.0 == edge) {
            Some(e) => self.os.drag_resize_window(e.1),
            None => self.os.drag_window(),
        };
    }
    fn ime_area(&self, r: nw_gfx::Rect) {
        self.os.set_ime_cursor_area(LogicalPosition::new(r.x, r.y), LogicalSize::new(r.w, r.h));
    }
    fn present(&mut self, w: u32, h: u32, damage: &[IRect], draw: &mut dyn FnMut(&mut [u32])) {
        let (Some(nw), Some(nh)) = (NonZeroU32::new(w), NonZeroU32::new(h)) else { return };
        if self.size != (w, h) {
            if self.surface.resize(nw, nh).is_err() {
                return;
            }
            self.size = (w, h);
        }
        let Ok(mut buffer) = self.surface.buffer_mut() else { return };
        draw(&mut buffer);
        self.os.pre_present_notify();
        let rects: Vec<_> = damage
            .iter()
            .filter_map(|r| {
                Some(softbuffer::Rect {
                    x: r.x0.max(0) as u32,
                    y: r.y0.max(0) as u32,
                    width: NonZeroU32::new((r.x1.min(w as i32) - r.x0.max(0)).max(0) as u32)?,
                    height: NonZeroU32::new((r.y1.min(h as i32) - r.y0.max(0)).max(0) as u32)?,
                })
            })
            .collect();
        // A failed frame is repaired by the next one.
        let _ = buffer.present_with_damage(&rects);
    }
}

fn limit(w: f64, h: f64) -> Option<LogicalSize<f64>> {
    (w > 0.0 || h > 0.0).then(|| LogicalSize::new(w, h))
}

struct App {
    ui: Windows,
    context: softbuffer::Context<OwnedDisplayHandle>,
    ids: HashMap<WindowId, u32>,
    pointer: HashMap<WindowId, (f32, f32)>,
    started: bool,
    /// Files dropped on a window: which one, where the pointer was last, and when.
    dropped: Option<(u32, (f32, f32), Instant, Vec<PathBuf>)>,
}

fn open(target: &ActiveEventLoop, context: &softbuffer::Context<OwnedDisplayHandle>, o: &Data) -> Option<Desktop> {
    let num = |k: &str| o.get(k).num();
    let off = |k: &str| o.get(k).bool() == Some(false);
    let mut a = WindowAttributes::default()
        .with_title(o.get("title").str().unwrap_or("newww"))
        .with_inner_size(LogicalSize::new(num("width").unwrap_or(800.0), num("height").unwrap_or(600.0)))
        .with_visible(!off("show"))
        .with_resizable(!off("resizable"))
        .with_decorations(!off("frame"))
        .with_transparent(o.get("transparent").bool() == Some(true));
    if let (Some(x), Some(y)) = (num("x"), num("y")) {
        a = a.with_position(LogicalPosition::new(x, y));
    }
    let pair = |a, b| limit(num(a).unwrap_or(0.0), num(b).unwrap_or(0.0));
    if let Some(s) = pair("minWidth", "minHeight") {
        a = a.with_min_inner_size(s);
    }
    if num("maxWidth").is_some() || num("maxHeight").is_some() {
        a = a.with_max_inner_size(LogicalSize::new(num("maxWidth").unwrap_or(1e5), num("maxHeight").unwrap_or(1e5)));
    }
    if o.get("fullscreen").bool() == Some(true) {
        a = a.with_fullscreen(Some(Fullscreen::Borderless(None)));
    }
    if o.get("alwaysOnTop").bool() == Some(true) {
        a = a.with_window_level(WindowLevel::AlwaysOnTop);
    }
    a = a.with_window_icon(o.get("icon").str().and_then(icon));
    let os = Rc::new(target.create_window(a).inspect_err(|e| eprintln!("newww: {e}")).ok()?);
    os.set_ime_allowed(true);
    let surface = Surface::new(context, os.clone()).inspect_err(|e| eprintln!("newww: {e}")).ok()?;
    Some(Desktop { os, surface, size: (0, 0), cursor: Cell::default() })
}

fn icon(path: &str) -> Option<Icon> {
    let i = nw_gfx::image::decode(&std::fs::read(path).ok()?).ok()?;
    let c = nw_gfx::Canvas { w: i.w, h: i.h, data: i.data.to_vec() };
    let mut rgba = Vec::with_capacity(c.data.len() * 4);
    for y in 0..c.h {
        for x in 0..c.w {
            let p = c.pixel(x, y);
            rgba.extend([p.r, p.g, p.b, p.a]);
        }
    }
    Icon::from_rgba(rgba, c.w, c.h).ok()
}

impl App {
    /// Runs due work and sets the alarm for the next time.
    fn turn(&mut self, target: &ActiveEventLoop) {
        const PATIENCE: Duration = Duration::from_millis(100);
        if self.dropped.as_ref().is_some_and(|d| d.2.elapsed() >= PATIENCE) {
            self.drop_files(None);
        }
        let drop = self.dropped.as_ref().map(|d| d.2 + PATIENCE);
        target.set_control_flow(match self.ui.turn().into_iter().chain(drop).min() {
            Some(t) if t <= Instant::now() => ControlFlow::Poll,
            Some(t) => ControlFlow::WaitUntil(t),
            None => ControlFlow::Wait,
        });
    }
}

impl App {
    fn drop_files(&mut self, at: Option<(f32, f32)>) {
        let Some((id, old, _, files)) = self.dropped.take() else { return };
        let (x, y) = at.unwrap_or(old);
        self.ui.with(id, |w| {
            w.drag_files(DragKind::Over, x, y, &files);
            w.drag_files(DragKind::Drop, x, y, &files);
        });
    }
}

impl ApplicationHandler<Event> for App {
    fn resumed(&mut self, target: &ActiveEventLoop) {
        if std::mem::replace(&mut self.started, true) {
            return;
        }
        let main = target.primary_monitor();
        let mut monitors: Vec<_> = target.available_monitors().collect();
        monitors.sort_by_key(|m| Some(m) != main.as_ref());
        let screens: Vec<_> = monitors
            .iter()
            .map(|m| {
                let (at, size, scale) = (m.position(), m.size(), m.scale_factor());
                Screen { x: at.x as f64 / scale, y: at.y as f64 / scale, width: size.width as f64 / scale, height: size.height as f64 / scale, scale }
            })
            .collect();
        self.ui.ready(&screens, target.system_theme() == Some(Theme::Dark));
    }
    fn new_events(&mut self, _: &ActiveEventLoop, _: StartCause) {}

    fn user_event(&mut self, target: &ActiveEventLoop, e: Event) {
        match e {
            Event::Op(op) => {
                let (id, closing) = (op.id, op.name == "destroy");
                let App { ui, context, ids, .. } = self;
                let mut made = None;
                ui.op(op, &mut |_, o| {
                    let d = open(target, context, o)?;
                    made = Some(d.os.clone());
                    Some(Box::new(d))
                });
                if let Some(os) = made {
                    ids.insert(os.id(), id);
                    if let Some(w) = ui.all.get_mut(&id) {
                        w.set_scale(os.scale_factor() as f32);
                    }
                }
                if closing {
                    ids.retain(|_, v| *v != id);
                }
            }
            // The turn in `about_to_wait` runs the page's work.
            Event::Wake => {}
            Event::Quit => {
                self.ui.all.clear();
                target.exit();
            }
        }
    }

    fn window_event(&mut self, _: &ActiveEventLoop, os_id: WindowId, e: WindowEvent) {
        if let WindowEvent::ThemeChanged(t) = e {
            return self.ui.theme_changed(t == Theme::Dark);
        }
        let Some(&id) = self.ids.get(&os_id) else { return };
        let at = self.pointer.entry(os_id).or_default();
        match e {
            // One event per file, without a position: that follows with the next pointer event.
            WindowEvent::DroppedFile(f) => {
                self.dropped.get_or_insert_with(|| (id, *at, Instant::now(), Vec::new())).3.push(f);
                return;
            }
            WindowEvent::CursorMoved { position, .. } if self.dropped.is_some() => {
                let scale = self.ui.all.get(&id).map_or(1.0, Window::scale);
                *at = (position.x as f32 / scale, position.y as f32 / scale);
                let at = *at;
                self.drop_files(Some(at));
                return;
            }
            _ => {}
        }
        if let WindowEvent::CursorMoved { position, .. } = e {
            let scale = self.ui.all.get(&id).map_or(1.0, Window::scale);
            *at = (position.x as f32 / scale, position.y as f32 / scale);
        }
        // Views in a window have their own pointer and keyboard events.
        let mut at = *at;
        let to = match &e {
            WindowEvent::KeyboardInput { .. } | WindowEvent::Ime(_) => self.ui.with_keyboard(id),
            WindowEvent::CursorMoved { .. }
            | WindowEvent::CursorLeft { .. }
            | WindowEvent::MouseInput { .. }
            | WindowEvent::MouseWheel { .. }
            | WindowEvent::HoveredFile(_)
            | WindowEvent::HoveredFileCancelled => {
                let button = if let WindowEvent::MouseInput { state, .. } = &e { Some(*state == ElementState::Pressed) } else { None };
                let (to, left, top) = self.ui.under_pointer(id, at.0, at.1, button);
                at = (at.0 - left, at.1 - top);
                to
            }
            _ => id,
        };
        let modifiers = self.ui.all.get(&id).map(|w| w.modifiers).unwrap_or_default();
        let unused = self.ui.with(to, |w| {
            w.modifiers = modifiers;
            handle(w, at, e)
        });
        if let Some(Some(k)) = unused
            && to != id
        {
            self.ui.with(id, |w| w.accelerator(&k));
        }
    }
    fn about_to_wait(&mut self, target: &ActiveEventLoop) {
        self.turn(target);
    }
}

/// Returns a pressed key that nothing came of.
fn handle(w: &mut Window, at: (f32, f32), e: WindowEvent) -> Option<Key> {
    match e {
        WindowEvent::CloseRequested => w.close_requested(),
        WindowEvent::RedrawRequested => w.exposed(),
        WindowEvent::Resized(s) => {
            let scale = w.scale() as f64;
            w.resized(s.width as f64 / scale, s.height as f64 / scale);
        }
        WindowEvent::ScaleFactorChanged { scale_factor, .. } => w.set_scale(scale_factor as f32),
        WindowEvent::Moved(p) => {
            let scale = w.scale() as f64;
            w.update_state(|st| (st.x, st.y) = (p.x as f64 / scale, p.y as f64 / scale));
        }
        WindowEvent::Focused(on) => w.update_state(|st| st.focused = on),
        WindowEvent::Occluded(hidden) => {
            if !hidden {
                w.exposed();
            }
        }
        WindowEvent::ModifiersChanged(m) => {
            let m = m.state();
            w.modifiers = Modifiers { ctrl: m.control_key(), shift: m.shift_key(), alt: m.alt_key(), meta: m.super_key() };
        }
        WindowEvent::CursorMoved { .. } => w.mouse(MouseKind::Move, at.0, at.1, MouseButton::Left),
        WindowEvent::CursorLeft { .. } => w.mouse(MouseKind::Leave, at.0, at.1, MouseButton::Left),
        WindowEvent::MouseInput { state, button, .. } => {
            let button = match button {
                winit::event::MouseButton::Left => MouseButton::Left,
                winit::event::MouseButton::Middle => MouseButton::Middle,
                winit::event::MouseButton::Right => MouseButton::Right,
                winit::event::MouseButton::Back => MouseButton::Back,
                winit::event::MouseButton::Forward => MouseButton::Forward,
                winit::event::MouseButton::Other(_) => return None,
            };
            let kind = if state == ElementState::Pressed { MouseKind::Down } else { MouseKind::Up };
            w.mouse(kind, at.0, at.1, button);
        }
        WindowEvent::MouseWheel { delta, .. } => {
            let (dx, dy) = match delta {
                // Lines; browsers scroll about 100 px per notch.
                MouseScrollDelta::LineDelta(x, y) => (x * 100.0, y * 100.0),
                MouseScrollDelta::PixelDelta(p) => {
                    let s = w.scale();
                    (p.x as f32 / s, p.y as f32 / s)
                }
            };
            let (dx, dy) = if w.modifiers.shift && dx == 0.0 { (dy, 0.0) } else { (dx, dy) };
            w.wheel(at.0, at.1, -dx, -dy);
        }
        // Synthetic: keys that were down already when the window got the focus.
        WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => {
            let k = Key { key: dom_key(&event.logical_key), code: dom_code(&event.physical_key), repeat: event.repeat, modifiers: w.modifiers, silent: false };
            let down = event.state == ElementState::Pressed;
            return (!w.key(down, &k) && down).then_some(k);
        }
        WindowEvent::HoveredFile(f) => w.drag_files(DragKind::Over, at.0, at.1, &[f]),
        WindowEvent::HoveredFileCancelled => w.drag_files(DragKind::Leave, at.0, at.1, &[]),
        WindowEvent::Ime(ime) => composition(w, ime),
        _ => {}
    }
    None
}

fn composition(w: &mut Window, ime: Ime) {
    match ime {
        Ime::Preedit(s, _) => {
            if !s.is_empty() && !std::mem::replace(&mut w.composing, true) {
                w.composition(Composition::Start, "");
            }
            if w.composing {
                w.composition(Composition::Update, &s);
            }
        }
        Ime::Commit(s) if !w.composing => w.text(&s),
        Ime::Commit(s) => {
            w.composing = false;
            w.composition(Composition::End, &s);
        }
        Ime::Disabled if w.composing => {
            w.composing = false;
            w.composition(Composition::End, "");
        }
        Ime::Enabled | Ime::Disabled => {}
    }
}

pub fn run(handle: &UiHandle, mut ui: Windows) -> Result<(), Box<dyn std::error::Error>> {
    let events = EventLoop::<Event>::with_user_event().build()?;
    let context = softbuffer::Context::new(events.owned_display_handle())?;
    let proxy = events.create_proxy();
    // Fails only after the loop ended.
    handle.connect(move |e| drop(proxy.send_event(e)));
    ui.desktop();
    let mut app = App { ui, context, ids: HashMap::new(), pointer: HashMap::new(), started: false, dropped: None };
    events.run_app(&mut app)?;
    Ok(())
}
