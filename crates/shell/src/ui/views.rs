//! Pages inside of a window, for `WebContentsView`. Each is a [`Window`] of its own that draws into
//! a [`Layer`] instead of a window of the system.

use super::window::{Host, Window, Windows};
use crate::data::Data;
use nw_gfx::{Color, IRect, Rect};
use std::cell::RefCell;
use std::rc::Rc;

/// What a view shows and wants, for the window it is in.
#[derive(Default)]
pub struct Layer {
    /// `ARGB` pixels.
    pixels: Vec<u32>,
    size: (u32, u32),
    damage: Vec<IRect>,
    cursor: Option<String>,
    ime: Option<Rect>,
}
pub type SharedLayer = Rc<RefCell<Layer>>;

impl Host for SharedLayer {
    fn cursor(&self, name: &str) {
        self.borrow_mut().cursor = Some(name.to_owned());
    }
    fn ime_area(&self, r: Rect) {
        self.borrow_mut().ime = Some(r);
    }
    fn present(&mut self, w: u32, h: u32, damage: &[IRect], draw: &mut dyn FnMut(&mut [u32])) {
        let mut l = self.borrow_mut();
        l.size = (w, h);
        l.pixels.resize((w * h) as usize, 0);
        draw(&mut l.pixels);
        l.damage.extend_from_slice(damage);
    }
}

/// A place in a window: for the page of a view, or just a color.
pub struct Slot {
    pub id: u32,
    pub rect: Rect,
    /// Of the corners.
    radius: f32,
    color: Option<Color>,
    layer: Option<SharedLayer>,
}
impl Slot {
    /// In device pixels, below a menu bar of this height.
    pub fn area(&self, scale: f32, bar: f32) -> IRect {
        let r = self.rect.translate(0.0, bar);
        let px = |v: f32| (v * scale).round() as i32;
        IRect::new(px(r.x), px(r.y), px(r.x + r.w), px(r.y + r.h))
    }
    pub fn draw(&self, out: &mut [u32], width: usize, scale: f32, bar: f32) {
        let height = out.len() / width.max(1);
        let at = self.area(scale, bar);
        let (x0, x1) = (at.x0.max(0), at.x1.min(width as i32));
        let layer = self.layer.as_ref().map(|l| l.borrow());
        let radius = (self.radius * scale).min((at.x1 - at.x0) as f32 / 2.0).min((at.y1 - at.y0) as f32 / 2.0);
        for y in at.y0.max(0)..at.y1.min(height as i32) {
            let start = y as usize * width;
            if x0 >= x1 {
                return;
            }
            let row = &mut out[start + x0 as usize..start + x1 as usize];
            // How far the middle of this row is beyond the centers of the corners.
            let beyond = (radius - (y - at.y0) as f32 - 0.5).max(radius - (at.y1 - y) as f32 + 0.5);
            let below = if beyond > 0.0 { row.to_vec() } else { Vec::new() };
            if let Some(c) = self.color {
                let solid = u32::from_be_bytes([255, c.r, c.g, c.b]);
                row.iter_mut().for_each(|p| *p = mix(*p, solid, c.a as f32 / 255.0));
            }
            if let Some(l) = &layer {
                let from = (y - at.y0) as usize * l.size.0 as usize + (x0 - at.x0) as usize;
                let len = row.len().min((l.size.0 as i32 - (x0 - at.x0)).max(0) as usize);
                if let Some(pixels) = l.pixels.get(from..from + len) {
                    row[..len].copy_from_slice(pixels);
                }
            }
            for (i, old) in below.into_iter().enumerate() {
                let x = x0 + i as i32;
                let side = (radius - (x - at.x0) as f32 - 0.5).max(radius - (at.x1 - x) as f32 + 0.5);
                if side > 0.0 {
                    row[i] = mix(old, row[i], (radius - side.hypot(beyond) + 0.5).clamp(0.0, 1.0));
                }
            }
        }
    }
}

/// `part` of the second color over the first, both `ARGB`.
fn mix(a: u32, b: u32, part: f32) -> u32 {
    let channel = |shift: u32| {
        let (a, b) = ((a >> shift & 0xff) as f32, (b >> shift & 0xff) as f32);
        ((a + (b - a) * part).round() as u32) << shift
    };
    channel(24) | channel(16) | channel(8) | channel(0)
}

impl Windows {
    /// Arranges the views of a window, the lowest one first.
    pub(super) fn set_views(&mut self, id: u32, list: &Data) {
        let mut slots = Vec::new();
        for v in list.list() {
            let num = |k: &str| v.get(k).num().unwrap_or_default();
            let view = num("id") as u32;
            let layer = self.layers.get(&view).cloned();
            let color = v.get("color").str().map(super::window::color);
            slots.push(Slot { id: view, radius: num("radius") as f32, rect: Rect::new(num("x") as f32, num("y") as f32, num("width") as f32, num("height") as f32), color, layer });
        }
        let old = self.with(id, |w| w.set_views(slots)).unwrap_or_default();
        // What is not shown anymore stops drawing.
        for view in old {
            self.with(view, |v| v.update_state(|s| (s.visible, s.focused) = (false, false)));
        }
        self.sync_views(id);
    }
    /// Passes state down to the views of a window, and what they drew up to it.
    pub(super) fn sync_views(&mut self, id: u32) {
        let Some(w) = self.all.get(&id).filter(|w| !w.views.is_empty()) else { return };
        let (scale, shown, focused) = (w.scale(), w.state.visible && !w.state.minimized, w.state.focused);
        let keys = w.keyboard;
        let slots: Vec<_> = w.views.iter().filter(|v| v.id != 0).map(|v| (v.id, v.rect, v.area(scale, w.bar_height()))).collect();
        let mut damage = Vec::new();
        for (view, r, area) in slots {
            self.with(view, |v| {
                if v.scale() != scale {
                    v.set_scale(scale);
                }
                v.update_state(|s| {
                    (s.x, s.y, s.width, s.height) = (r.x as f64, r.y as f64, r.w as f64, r.h as f64);
                    (s.visible, s.focused) = (shown, focused && keys == view);
                });
            });
            let Some(layer) = self.layers.get(&view) else { continue };
            let mut l = layer.borrow_mut();
            damage.extend(l.damage.drain(..).map(|d| IRect::new(d.x0 + area.x0, d.y0 + area.y0, d.x1 + area.x0, d.y1 + area.y0)));
            let (cursor, ime) = (l.cursor.take(), l.ime.take());
            drop(l);
            if let Some(w) = self.all.get_mut(&id) {
                if let Some(c) = cursor {
                    w.show_cursor(&c);
                }
                if let Some(i) = ime {
                    w.show_ime(i.translate(r.x, r.y));
                }
            }
        }
        self.with(id, |w| w.damage_views(damage));
    }

    /// The window or view the pointer belongs to, and where that starts. `button` is whether one
    /// goes down or up.
    pub fn under_pointer(&mut self, id: u32, x: f32, y: f32, button: Option<bool>) -> (u32, f32, f32) {
        let hit = self.with(id, |w| w.view_at(x, y)).flatten();
        let (to, left, top) = hit.unwrap_or((id, 0.0, 0.0));
        let Some(w) = self.all.get_mut(&id) else { return (id, 0.0, 0.0) };
        let old = std::mem::replace(&mut w.pointer_in, to);
        w.pressed_in = match button {
            Some(true) => w.pressed_in.or(Some(to)),
            Some(false) => None,
            None => w.pressed_in,
        };
        if old != to {
            self.with(old, |w| w.mouse(nw_web::MouseKind::Leave, 0.0, 0.0, nw_web::MouseButton::Left));
        }
        if button == Some(true) {
            self.type_into(id, to);
        }
        (to, left, top)
    }
    /// Lets a view of a window, or the window's own page, have the keyboard.
    fn type_into(&mut self, id: u32, to: u32) {
        let Some(w) = self.all.get_mut(&id).filter(|w| w.keyboard != to) else { return };
        w.keyboard = to;
        self.with(id, |w| w.focus_page());
        self.sync_views(id);
    }
    /// The window or view that has the keyboard.
    pub fn with_keyboard(&self, id: u32) -> u32 {
        self.all.get(&id).map_or(id, |w| w.keyboard)
    }
    /// `webContents.focus()` of a view, or of the page of a window with views.
    pub(super) fn focus_requested(&mut self, id: u32) {
        let parent = self.all.iter().find(|(_, w)| w.views.iter().any(|v| v.id == id)).map(|(&p, _)| p);
        self.type_into(parent.unwrap_or(id), id);
    }
    pub(super) fn turn_views(&mut self) {
        let with_views: Vec<_> = self.all.iter().filter(|(_, w)| !w.views.is_empty()).map(|(&id, _)| id).collect();
        for id in with_views {
            self.sync_views(id);
        }
    }
}

impl Window {
    /// Returns the views that are gone.
    fn set_views(&mut self, slots: Vec<Slot>) -> Vec<u32> {
        let mut old: Vec<_> = std::mem::replace(&mut self.views, slots).iter().map(|v| v.id).collect();
        old.retain(|&id| id != 0 && !self.views.iter().any(|v| v.id == id));
        for at in [&mut self.keyboard, &mut self.pointer_in] {
            if old.contains(at) {
                *at = self.id;
            }
        }
        self.exposed();
        old
    }
    /// The view at a point and its corner.
    fn view_at(&self, x: f32, y: f32) -> Option<(u32, f32, f32)> {
        if self.takes_pointer(y) {
            return None;
        }
        let y = y - self.bar_height();
        let inside = |r: &Rect| x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h;
        // While a button is down, the pointer stays with what was pressed.
        let v = match self.pressed_in {
            Some(id) => self.views.iter().find(|v| v.id == id)?,
            None => self.views.iter().rev().find(|v| inside(&v.rect))?,
        };
        (v.id != 0).then_some((v.id, v.rect.x, v.rect.y + self.bar_height()))
    }
}
