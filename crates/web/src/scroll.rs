//! Smooth scrolling and scroll snapping.

use crate::shared::*;
use nw_dom::NodeId;
use nw_dom::values::{Overflow, ScrollBehavior, ScrollSnapAlign};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

#[derive(Default)]
pub struct State {
    glides: RefCell<Vec<Glide>>,
    /// Counts scrolling by the user, to notice when it ends.
    turns: Cell<u32>,
}

/// A smooth scroll on its way.
struct Glide {
    node: NodeId,
    from: (f32, f32),
    to: (f32, f32),
    /// Time of the first frame in ms.
    start: Option<f64>,
}
impl Glide {
    /// Offset at `now` and whether it is the last.
    fn at(&mut self, now: f64) -> (f32, f32, bool) {
        let (dx, dy) = (self.to.0 - self.from.0, self.to.1 - self.from.1);
        let duration = (dx.hypot(dy).sqrt() * 20.0).clamp(150.0, 700.0);
        let t = ((now - *self.start.get_or_insert(now)) as f32 / duration).clamp(0.0, 1.0);
        let k = t * t * (3.0 - 2.0 * t);
        (self.from.0 + dx * k, self.from.1 + dy * k, t == 1.0)
    }
}

impl Shared {
    /// Scrolls as a script or link asks. Without `smooth`, `scroll-behavior` decides.
    pub fn scroll_to(&self, id: NodeId, x: f32, y: f32, smooth: Option<bool>) {
        let (now, range) = self.with_layout(|l, doc| (l.scroll_offset(doc, id), l.scroll_range(doc, id, false)));
        let (x, y) = self.snapped(id, x.clamp(range.0.0, range.0.1), y.clamp(range.1.0, range.1.1));
        let css = || self.styles.borrow().style_of(id).is_some_and(|s| s.misc.scroll_behavior == ScrollBehavior::Smooth);
        self.stop_glide(id);
        if smooth.unwrap_or_else(css) && self.view.visible.get() {
            if now != (x, y) {
                self.scroll.glides.borrow_mut().push(Glide { node: id, from: now, to: (x, y), start: None });
                self.hooks.request_frame();
            }
        } else {
            self.scroll_node(id, x, y);
        }
    }
    pub fn stop_glide(&self, id: NodeId) {
        self.scroll.glides.borrow_mut().retain(|g| g.node != id);
    }
    pub fn is_gliding(&self, id: NodeId) -> bool {
        self.scroll.glides.borrow().iter().any(|g| g.node == id)
    }
    /// Moves smooth scrolls on, once per frame.
    pub fn glide(&self, now: f64) {
        let mut glides = self.scroll.glides.take();
        glides.retain_mut(|g| {
            if self.doc().get(g.node).is_none() {
                return false;
            }
            let (x, y, last) = g.at(now);
            if !self.scroll_node(g.node, x, y) && last {
                self.scrolled(g.node); // for `scrollend`
            }
            !last
        });
        if !glides.is_empty() {
            self.hooks.request_frame();
        }
        self.scroll.glides.borrow_mut().extend(glides);
    }

    /// Snaps once the user stops scrolling.
    pub fn snap_soon(self: &Rc<Self>, id: NodeId) {
        let turn = self.scroll.turns.get().wrapping_add(1);
        self.scroll.turns.set(turn);
        let snaps = self.styles.borrow().style_of(id).is_some_and(|s| s.misc.scroll_snap_type.x || s.misc.scroll_snap_type.y);
        if !snaps {
            return;
        }
        let s = self.clone();
        self.resources.event_loop.add_timer(Duration::from_millis(120), false, move |_| {
            if s.scroll.turns.get() == turn && s.doc().get(id).is_some() {
                let (x, y) = s.with_layout(|l, doc| l.scroll_offset(doc, id));
                s.scroll_to(id, x, y, Some(true));
            }
            Ok(())
        });
    }

    /// The offset next to `x`, `y` at which `scroll-snap-type` lets the scroller rest.
    fn snapped(&self, id: NodeId, x: f32, y: f32) -> (f32, f32) {
        self.with_layout(|l, doc| {
            let styles = self.styles.borrow();
            let Some(style) = styles.style_of(id) else { return (x, y) };
            let ty = style.misc.scroll_snap_type;
            if !ty.x && !ty.y {
                return (x, y);
            }
            let root = doc.document_element() == Some(id);
            let port = if root {
                let m = self.view.media.get();
                nw_gfx::Rect::new(0.0, 0.0, m.width, m.height)
            } else {
                let (r, c) = (l.bounding_rect(doc, id), l.client_box(doc, id));
                nw_gfx::Rect::new(r.x + c.x, r.y + c.y, c.w, c.h)
            };
            let (now, range) = (l.scroll_offset(doc, id), l.scroll_range(doc, id, false));
            let pad = |side: &nw_dom::values::LengthPercentageAuto, size: f32| side.resolve(size).unwrap_or(0.0);
            let pads = {
                let p = &style.misc.scroll_padding;
                ((pad(&p.left, port.w), pad(&p.right, port.w)), (pad(&p.top, port.h), pad(&p.bottom, port.h)))
            };
            let mut best = (None::<f32>, None::<f32>);
            for n in doc.flat_descendants(id) {
                let Some(s) = styles.style_of(n) else { continue };
                let (block, inline) = s.misc.scroll_snap_align;
                if (block, inline) == (ScrollSnapAlign::None, ScrollSnapAlign::None) || !l.has_box(n) {
                    continue;
                }
                let scrolls = |a: NodeId| styles.style_of(a).is_some_and(|s| s.layout.overflow_x != Overflow::Visible);
                if doc.flat_ancestors(n).skip(1).find(|&a| a == id || scrolls(a)) != Some(id) {
                    continue;
                }
                let (r, m) = (l.bounding_rect(doc, n), &s.misc.scroll_margin);
                let axis = |align, a: f32, z: f32, v: (f32, f32), now: f32, range: (f32, f32)| {
                    let d = match align {
                        ScrollSnapAlign::None => return None,
                        ScrollSnapAlign::Start => a - v.0,
                        ScrollSnapAlign::End => z - v.1,
                        ScrollSnapAlign::Center => (a + z - v.0 - v.1) / 2.0,
                    };
                    Some((now + d).clamp(range.0, range.1))
                };
                let closer = |best: &mut Option<f32>, new: Option<f32>, want: f32| {
                    if let Some(new) = new.filter(|n| best.is_none_or(|b| (n - want).abs() < (b - want).abs())) {
                        *best = Some(new);
                    }
                };
                let (px, py) = pads;
                closer(&mut best.0, axis(inline, r.x - m.left, r.right() + m.right, (port.x + px.0, port.right() - px.1), now.0, range.0), x);
                closer(&mut best.1, axis(block, r.y - m.top, r.bottom() + m.bottom, (port.y + py.0, port.bottom() - py.1), now.1, range.1), y);
            }
            // `proximity` only catches what is close.
            let rest = |on: bool, best: Option<f32>, want: f32, size: f32| {
                best.filter(|b| on && (ty.mandatory || (b - want).abs() < size * 0.3)).unwrap_or(want)
            };
            (rest(ty.x, best.0, x, port.w), rest(ty.y, best.1, y, port.h))
        })
    }
}
