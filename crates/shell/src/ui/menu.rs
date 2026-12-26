//! Menu bars and pop-up menus, drawn with our own renderer inside the window.

use super::keys::{Accelerator, parse_accelerator};
use crate::data::Data;
use nw_dom::{Document, MediaContext, StyleEngine};
use nw_gfx::{Canvas, Color, FontContext, Point, Rect, render};
use nw_layout::{LayoutEngine, PaintOptions};
use nw_web::Modifiers;
use std::fmt::Write;

#[derive(Clone, Debug, Default)]
pub struct Item {
    pub id: String,
    pub label: String,
    pub accelerator: Option<Accelerator>,
    pub separator: bool,
    pub enabled: bool,
    /// None: not checkable.
    pub checked: Option<bool>,
    pub items: Vec<Item>,
}

impl Item {
    pub fn new(id: &str, label: &str, enabled: bool) -> Item {
        Item { id: id.into(), label: label.into(), enabled, ..Default::default() }
    }
    pub fn list(d: &Data) -> Vec<Item> {
        d.list().iter().map(Item::read).collect()
    }
    fn read(d: &Data) -> Item {
        let kind = d.get("type").str().unwrap_or_default();
        Item {
            id: d.get("id").str().unwrap_or_default().into(),
            // "&File" marks a mnemonic, which we do not show.
            label: d.get("label").str().unwrap_or_default().replace("&&", "\u{1}").replace('&', "").replace('\u{1}', "&"),
            accelerator: d.get("accelerator").str().and_then(parse_accelerator),
            separator: kind == "separator",
            enabled: d.get("enabled").bool() != Some(false),
            checked: matches!(kind, "checkbox" | "radio").then(|| d.get("checked").bool() == Some(true)),
            items: Item::list(d.get("items")),
        }
    }
    fn selectable(&self) -> bool {
        self.enabled && !self.separator
    }
}

/// The item a key press stands for.
pub fn find_accelerator(items: &[Item], m: Modifiers, key: &str) -> Option<String> {
    items.iter().filter(|i| i.enabled).find_map(|i| {
        if i.accelerator.as_ref().is_some_and(|a| a.matches(m, key)) {
            return Some(i.id.clone());
        }
        find_accelerator(&i.items, m, key)
    })
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;")
}

const CSS: &str = "
    html { font: 13px system-ui, sans-serif; cursor: default; color: #1f2328 }
    body { margin: 0 }
    .bar { display: flex; height: 28px; align-items: center; padding: 0 4px; background: #f3f4f6; border-bottom: 1px solid #d5d8dc; box-sizing: border-box }
    .bar > div { padding: 3px 9px; border-radius: 5px; white-space: nowrap }
    .menu { display: inline-block; margin: 6px 10px 14px; padding: 5px; background: #fff; border: 1px solid #cfd3d8; border-radius: 9px; box-shadow: 0 6px 16px rgb(0 0 0 / .18); box-sizing: border-box }
    .item { display: flex; align-items: center; padding: 5px 10px 5px 4px; border-radius: 5px; white-space: nowrap }
    .check { width: 20px; flex: none; text-align: center }
    .label { flex: 1 }
    .key { color: #6b727b; margin-left: 28px }
    .off { color: #9aa1a9 }
    .on { background: #2f6fed; color: #fff }
    .on .key { color: #dce7ff }
    .bar > .on { background: #dfe3e8; color: inherit }
    hr { border: 0; border-top: 1px solid #e3e6ea; margin: 5px 6px }
    .dark { color: #e6e8eb }
    .dark .bar { background: #26282c; border-color: #3a3d42 }
    .dark .menu { background: #2b2e33; border-color: #454950 }
    .dark .bar > .on { background: #3b3f46 }
    .dark hr { border-color: #44484f }
    .dark .off, .dark .key { color: #8d949d }
";

/// A small static document and its picture.
struct Sheet {
    doc: Document,
    styles: StyleEngine,
    layout: LayoutEngine,
    canvas: Canvas,
}

impl Sheet {
    /// `size` None: as large as the contents, within `max`.
    fn new(body: &str, fonts: &FontContext, look: Look, size: Option<(f32, f32)>, max: (f32, f32)) -> Sheet {
        let class = if look.dark { "dark" } else { "" };
        let mut doc = Document::parse_html(&format!("<!doctype html><html class='{class}'><style>{CSS}</style><body>{body}"));
        let mut styles = StyleEngine::new();
        let mut layout = LayoutEngine::new(fonts.clone());
        styles.set_font_metrics(layout.metrics());
        let mut media = MediaContext { width: max.0, height: max.1, scale: look.scale, ..Default::default() };
        layout.update(&mut doc, &mut styles, &(), &media);
        let (w, h) = size.unwrap_or_else(|| {
            let r = doc.get_element_by_id("menu").map(|m| layout.bounding_rect(&doc, m)).unwrap_or_default();
            // The margins leave room for the shadow.
            ((r.x + r.w + 10.0).min(max.0), (r.y + r.h + 14.0).min(max.1))
        });
        (media.width, media.height) = (w, h);
        layout.update(&mut doc, &mut styles, &(), &media);
        let canvas = Canvas::new((w * look.scale).ceil() as u32, (h * look.scale).ceil() as u32);
        let mut sheet = Sheet { doc, styles, layout, canvas };
        sheet.paint(look.scale);
        sheet
    }
    fn paint(&mut self, scale: f32) {
        let opts = PaintOptions { base: Color::TRANSPARENT, scrollbars: false, ..Default::default() };
        let list = self.layout.paint(&self.doc, &self.styles, &(), &opts);
        self.canvas.data.fill(0);
        render(&list, &mut self.canvas, scale, None);
    }
    /// Index in the `n` attribute of the element at a point.
    fn index_at(&self, x: f32, y: f32) -> Option<usize> {
        let mut node = Some(self.layout.hit_test(&self.doc, &self.styles, x, y)?.node);
        while let Some(n) = node {
            if let Some(i) = self.doc.attr(n, "n") {
                return i.parse().ok();
            }
            node = self.doc.parent(n);
        }
        None
    }
    fn rect_of(&self, i: usize) -> Rect {
        let id = format!("i{i}");
        self.doc.get_element_by_id(&id).map(|n| self.layout.bounding_rect(&self.doc, n)).unwrap_or_default()
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct Look {
    pub scale: f32,
    pub dark: bool,
}

pub const BAR_HEIGHT: f32 = 28.0;

pub struct Bar {
    pub items: Vec<Item>,
    sheet: Option<(Sheet, Option<usize>, f32, Look)>,
}

impl Bar {
    pub fn new(items: Vec<Item>) -> Bar {
        Bar { items, sheet: None }
    }
    /// Picture of the bar with entry `on` highlighted.
    pub fn canvas(&mut self, fonts: &FontContext, width: f32, look: Look, on: Option<usize>) -> &Canvas {
        if self.sheet.as_ref().is_none_or(|s| (s.1, s.2, s.3) != (on, width, look)) {
            let mut body = String::from("<div class=bar>");
            for (i, item) in self.items.iter().enumerate() {
                let class = if on == Some(i) { "on" } else { "" };
                let _ = write!(body, "<div id=i{i} n={i} class='{class}'>{}</div>", escape(&item.label));
            }
            let size = (width, BAR_HEIGHT);
            self.sheet = Some((Sheet::new(&body, fonts, look, Some(size), size), on, width, look));
        }
        match &self.sheet {
            Some(s) => &s.0.canvas,
            None => unreachable!("the sheet was just made"),
        }
    }
    pub fn index_at(&self, x: f32, y: f32) -> Option<usize> {
        self.sheet.as_ref()?.0.index_at(x, y)
    }
    /// Left edge of an entry, where its menu opens.
    pub fn left_of(&self, i: usize) -> f32 {
        self.sheet.as_ref().map_or(0.0, |s| s.0.rect_of(i).x)
    }
}

/// One open menu level.
struct Level {
    items: Vec<Item>,
    at: Point,
    on: Option<usize>,
    sheet: Sheet,
}

/// An open menu with its submenus. Coordinates are CSS px of the window.
pub struct Popup {
    levels: Vec<Level>,
    fonts: FontContext,
    look: Look,
    window: (f32, f32),
    min_width: f32,
}

pub enum Outcome {
    /// The event concerned the menu; `true` when it looks different now.
    Handled(bool),
    Picked(String),
    Close,
}

impl Popup {
    pub fn new(items: Vec<Item>, at: Point, min_width: f32, on: Option<usize>, fonts: &FontContext, look: Look, window: (f32, f32)) -> Popup {
        let mut p = Popup { levels: Vec::new(), fonts: fonts.clone(), look, window, min_width };
        p.open(items, at, on, None);
        p
    }
    fn draw(&self, items: &[Item], on: Option<usize>, min_width: f32) -> Sheet {
        let mut body = format!("<div class=menu id=menu style='min-width:{min_width}px'>");
        let checks = items.iter().any(|i| i.checked.is_some());
        for (i, item) in items.iter().enumerate() {
            if item.separator {
                body.push_str("<hr>");
                continue;
            }
            let class = if !item.enabled { "off" } else if on == Some(i) { "on" } else { "" };
            let _ = write!(body, "<div class='item {class}' id=i{i} n={i}>");
            let check = if item.checked == Some(true) { "✓" } else { "" };
            let _ = match checks {
                true => write!(body, "<span class=check>{check}</span>"),
                false => write!(body, "<span style='width:6px'></span>"),
            };
            let _ = write!(body, "<span class=label>{}</span>", escape(&item.label));
            let key = item.accelerator.as_ref().map(|a| a.label()).unwrap_or_default();
            let key = if item.items.is_empty() { key } else { "›".into() };
            let _ = write!(body, "<span class=key>{}</span></div>", escape(&key));
        }
        Sheet::new(&body, &self.fonts, self.look, None, self.window)
    }
    /// `beside`: left edge of the parent menu, to flip to when there is no room.
    fn open(&mut self, items: Vec<Item>, at: Point, on: Option<usize>, beside: Option<f32>) {
        let min = if beside.is_some() { 0.0 } else { self.min_width };
        let sheet = self.draw(&items, on, min);
        let (w, h) = (sheet.canvas.w as f32 / self.look.scale, sheet.canvas.h as f32 / self.look.scale);
        // The sheet has a margin around the visible menu.
        let (mut x, mut y) = (at.x - 10.0, at.y - 6.0);
        if x + w - 10.0 > self.window.0 {
            x = beside.map_or(self.window.0 - w, |left| left - w + 14.0);
        }
        if y + h - 14.0 > self.window.1 {
            y = self.window.1 - h + 8.0;
        }
        self.levels.push(Level { items, at: nw_gfx::pt(x.max(-10.0), y.max(-6.0)), on, sheet });
    }
    fn select(&mut self, level: usize, on: Option<usize>) -> bool {
        if self.levels[level].on == on && self.levels.len() == level + 1 {
            return false;
        }
        self.levels.truncate(level + 1);
        let min = if level == 0 { self.min_width } else { 0.0 };
        let sheet = self.draw(&self.levels[level].items, on, min);
        let l = &mut self.levels[level];
        (l.on, l.sheet) = (on, sheet);
        true
    }
    fn open_submenu(&mut self, level: usize, first: bool) {
        let l = &self.levels[level];
        let Some(i) = l.on else { return };
        let items = l.items[i].items.clone();
        if items.is_empty() {
            return;
        }
        let r = l.sheet.rect_of(i);
        let at = nw_gfx::pt(l.at.x + r.x + r.w + 2.0, l.at.y + r.y - 5.0);
        let left = l.at.x + 10.0;
        let on = if first { items.iter().position(Item::selectable) } else { None };
        self.open(items, at, on, Some(left));
    }
    fn hit(&self, x: f32, y: f32) -> Option<(usize, Option<usize>)> {
        self.levels.iter().enumerate().rev().find_map(|(n, l)| {
            let (x, y) = (x - l.at.x, y - l.at.y);
            let m = l.sheet.doc.get_element_by_id("menu").map(|m| l.sheet.layout.bounding_rect(&l.sheet.doc, m))?;
            let inside = x >= m.x && y >= m.y && x < m.x + m.w && y < m.y + m.h;
            inside.then(|| (n, l.sheet.index_at(x, y).filter(|i| l.items[*i].selectable())))
        })
    }

    pub fn mouse_move(&mut self, x: f32, y: f32) -> Outcome {
        let Some((n, i)) = self.hit(x, y) else { return Outcome::Handled(false) };
        // Moving over the parent's open entry keeps the submenu.
        if self.levels[n].on == i && self.levels.len() > n + 1 {
            return Outcome::Handled(false);
        }
        let changed = self.select(n, i);
        if changed {
            self.open_submenu(n, false);
        }
        Outcome::Handled(changed)
    }
    /// A button was pressed (`down`) or released.
    pub fn mouse_button(&mut self, x: f32, y: f32, down: bool) -> Outcome {
        match self.hit(x, y) {
            None if down => Outcome::Close,
            Some((n, Some(i))) if !down => {
                let item = &self.levels[n].items[i];
                if item.items.is_empty() { Outcome::Picked(item.id.clone()) } else { Outcome::Handled(false) }
            }
            _ => Outcome::Handled(false),
        }
    }
    pub fn key(&mut self, key: &str) -> Outcome {
        let n = self.levels.len() - 1;
        let (len, on) = (self.levels[n].items.len(), self.levels[n].on);
        let step = |p: &Popup, by: usize| {
            let from = on.unwrap_or(if by == 1 { len - 1 } else { 0 });
            (1..=len).map(|k| (from + k * by) % len).find(|i| p.levels[n].items[*i].selectable())
        };
        match key {
            "Escape" | "ArrowLeft" if n > 0 => {
                self.levels.pop();
                Outcome::Handled(true)
            }
            "Escape" | "Tab" => Outcome::Close,
            "ArrowDown" if len > 0 => Outcome::Handled(step(self, 1).is_some_and(|i| self.select(n, Some(i)))),
            "ArrowUp" if len > 0 => Outcome::Handled(step(self, len - 1).is_some_and(|i| self.select(n, Some(i)))),
            "ArrowRight" | "Enter" | " " => {
                let Some(item) = on.map(|i| &self.levels[n].items[i]) else { return Outcome::Handled(false) };
                if !item.items.is_empty() {
                    self.open_submenu(n, true);
                    return Outcome::Handled(true);
                }
                if key == "ArrowRight" { Outcome::Handled(false) } else { Outcome::Picked(item.id.clone()) }
            }
            _ => Outcome::Handled(false),
        }
    }
    /// Pictures of all levels with their device pixel positions.
    pub fn layers(&self) -> impl Iterator<Item = (&Canvas, i32, i32)> {
        let s = self.look.scale;
        self.levels.iter().map(move |l| (&l.sheet.canvas, (l.at.x * s) as i32, (l.at.y * s) as i32))
    }
}
