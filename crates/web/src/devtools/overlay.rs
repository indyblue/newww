//! The `Overlay` domain: marks an element in the page, and lets the user pick one there.

use super::frames::node_at;
use super::nodes::{Quad, describe, moved};
use super::{Answer, Devtools, number};
use crate::input::MouseKind;
use crate::shared::*;
use nw_gfx::{Affine, Color, DisplayList, FillRule, FontDesc, PathBuilder, RRect, Radii, Rect, shape_line};
use nw_inspect::{Client, Json, json};
use nw_js::Context;
use std::rc::Rc;

#[derive(Default)]
pub struct Overlay {
    shown: Option<(What, Config)>,
    /// The user is picking an element.
    picking: Option<Config>,
}
#[derive(Clone, Copy, PartialEq)]
enum What {
    /// By number, in any document
    Node(u64),
    Rect(Rect),
}
#[derive(Clone, Default)]
struct Config {
    /// Margin, border, padding and content.
    colors: [Option<Color>; 4],
    label: bool,
}

fn color(j: &Json) -> Option<Color> {
    let part = |n: &str| j[n].as_u64().map(|v| v.min(255) as u8);
    Some(Color::rgba(part("r")?, part("g")?, part("b")?, (number(j, "a", 1.0).clamp(0.0, 1.0) * 255.0).round() as u8))
}
fn config(j: &Json) -> Config {
    Config { colors: ["marginColor", "borderColor", "paddingColor", "contentColor"].map(|n| color(&j[n])), label: j["showInfo"] == true }
}

/// Fills what is in the first quad but not in the second.
fn ring(list: &mut DisplayList, outer: &Quad, inner: Option<&Quad>, color: Option<Color>) {
    let Some(color) = color.filter(|_| Some(outer) != inner) else { return };
    let mut path = PathBuilder::new();
    for q in [Some(outer), inner].into_iter().flatten() {
        path.move_to(q[0].0, q[0].1);
        q[1..].iter().for_each(|p| path.line_to(p.0, p.1));
        path.close();
    }
    if let Some(path) = path.finish() {
        list.push(nw_gfx::Cmd::Fill { path: path.into(), rule: FillRule::EvenOdd, brush: color.into() });
    }
}

impl Devtools {
    pub fn overlay(&self, ctx: &mut Context, s: &Rc<Shared>, c: &Client, method: &str, p: &Json) -> Option<Answer> {
        let shown = match method {
            "highlightNode" => {
                let (s, d) = self.concerned(ctx, s, c, p);
                match d.subject(ctx, &s, c, p) {
                    Ok(n) => Some((What::Node(d.number(n)), config(&p["highlightConfig"]))),
                    Err(e) => return Some(Err(e)),
                }
            }
            "highlightRect" => {
                let n = |name| number(p, name, 0.0) as f32;
                let colors = [None, None, None, color(&p["color"])];
                Some((What::Rect(Rect::new(n("x"), n("y"), n("width"), n("height"))), Config { colors, label: false }))
            }
            "hideHighlight" | "disable" => None,
            "setInspectMode" => {
                let on = p["mode"].as_str().is_some_and(|m| m.starts_with("searchFor"));
                self.overlay.borrow_mut().picking = on.then(|| config(&p["highlightConfig"]));
                None
            }
            _ => return None,
        };
        if method == "disable" {
            self.overlay.borrow_mut().picking = None;
        }
        self.show(s, shown);
        Some(Ok(json!({})))
    }
    fn show(&self, s: &Shared, what: Option<(What, Config)>) {
        let mut o = self.overlay.borrow_mut();
        if what.is_some() || o.shown.is_some() {
            o.shown = what;
            drop(o);
            self.redraw(s);
        }
    }

    pub fn is_picking(&self) -> bool {
        self.overlay.borrow().picking.is_some()
    }
    /// Takes the mouse while the user is picking an element. Returns whether it did.
    pub fn mouse(&self, ctx: &Context, s: &Rc<Shared>, kind: MouseKind, x: f64, y: f64) -> bool {
        let Some(config) = self.overlay.borrow().picking.clone() else { return false };
        let hit = if kind == MouseKind::Leave { None } else { node_at(s, x, y) };
        let hit = hit.and_then(|(s, n)| Some(s.devtools.get()?.number(n)));
        if kind == MouseKind::Down {
            if let (Some(n), Some(c)) = (hit, Client::of(ctx)) {
                self.overlay.borrow_mut().picking = None;
                c.event("Overlay.inspectNodeRequested", json!({ "backendNodeId": n }));
            }
            self.show(s, None);
            return true;
        }
        let old = self.overlay.borrow().shown.as_ref().map(|x| x.0);
        if old != hit.map(What::Node) {
            self.show(s, hit.map(|n| (What::Node(n), config)));
        }
        true
    }

    /// Draws the marks over the page.
    pub fn draw(&self, s: &Shared, list: &mut DisplayList) {
        let fonts = &s.resources.fonts;
        let o = self.overlay.borrow();
        let Some((what, config)) = &o.shown else { return };
        let (quads, label) = match what {
            What::Rect(r) => ([[(r.x, r.y), (r.right(), r.y), (r.right(), r.bottom()), (r.x, r.bottom())]; 4], None),
            What::Node(n) => {
                let Some((s, n)) = &self.node(*n) else { return };
                let offset = s.offset();
                let (doc, layout) = (s.doc(), s.view.layout.borrow());
                let node = if doc.node(*n).is_text() { doc.parent(*n).unwrap_or(*n) } else { *n };
                let quads = layout.quads(&doc, *n).or_else(|| {
                    let r = layout.svg_box(&doc, &s.styles.borrow(), *n)?.rect;
                    Some([[(r.x, r.y), (r.right(), r.y), (r.right(), r.bottom()), (r.x, r.bottom())]; 4])
                });
                let Some(quads) = quads.map(|q| q.map(|q| moved(q, offset))) else { return };
                let r = layout.bounding_rect(&doc, *n);
                let size = |v: f32| (v * 100.0).round() / 100.0;
                (quads, config.label.then(|| (describe(&doc, node), format!("{} × {}", size(r.w), size(r.h)))))
            }
        };
        for (i, color) in config.colors.iter().enumerate() {
            ring(list, &quads[i], quads.get(i + 1), *color);
        }
        let Some((name, size)) = label else { return };
        let set = fonts.resolve(&FontDesc { families: vec!["sans-serif".into()], size: 12.0, ..Default::default() });
        let name = if name.chars().count() > 60 { name.chars().take(60).chain(['…']).collect() } else { name };
        let ((name, name_width), (size, size_width)) = (shape_line(fonts, &set, &name, None), shape_line(fonts, &set, &size, None));
        let (w, h) = (name_width + size_width + 28.0, 24.0);
        let edge = |f: fn(f32, f32) -> f32, start: f32, get: fn(&(f32, f32)) -> f32| quads[0].iter().map(get).fold(start, f);
        let (left, top, bottom) = (edge(f32::min, f32::MAX, |p| p.0), edge(f32::min, f32::MAX, |p| p.1), edge(f32::max, f32::MIN, |p| p.1));
        let view = s.view.media.get();
        let x = left.min(view.width - w - 2.0).max(2.0);
        // Below the element, above it, or inside if there is no other place.
        let y = if bottom + 4.0 + h <= view.height { bottom + 4.0 } else { (top - h - 4.0).min(view.height - h - 2.0) }.max(2.0);
        list.push(nw_gfx::Cmd::PushTransform(Affine::translate(x.round(), y.round())));
        let round = |d: f32| RRect::new(Rect::new(-d, -d, w + 2.0 * d, h + 2.0 * d), Radii::uniform(3.0 + d));
        list.fill_rrect(round(1.0), Color::rgba(0, 0, 0, 60));
        list.fill_rrect(round(0.0), Color::WHITE);
        for (runs, x, color) in [(name, 8.0, Color::rgb(136, 18, 128)), (size, name_width + 20.0, Color::rgb(90, 90, 90))] {
            runs.into_iter().for_each(|r| list.text(r, x, 16.5, color));
        }
        list.push(nw_gfx::Cmd::PopTransform);
    }
}
