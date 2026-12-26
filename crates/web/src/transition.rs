//! The native half of `js/transition.js`: takes pictures for view transitions.

use crate::bind::*;
use crate::shared::*;
use nw_dom::{ElementState, NodeId};
use nw_gfx::{Affine, Canvas, Cmd, Color, DisplayList, Rect};
use nw_js::{Args, Value};
use nw_layout::PaintOptions;
use std::sync::Arc;

/// An element, its name, classes and place
type Named = (NodeId, String, String, Rect);

impl Shared {
    fn window_rect(&self) -> Rect {
        let m = self.view.media.get();
        Rect::new(0.0, 0.0, m.width, m.height)
    }
    /// Elements with a `view-transition-name` on screen.
    fn named_elements(&self) -> Vec<Named> {
        self.update_layout();
        let (doc, styles) = (self.doc(), self.styles.borrow());
        let layout = self.view.layout.borrow();
        let window = self.window_rect();
        let mut out = Vec::new();
        for id in doc.composed_descendants(doc.root()) {
            let Some(e) = styles.style_of(id).map(|s| &s.effects) else { continue };
            let Some(name) = e.transition_name.first() else { continue };
            let name = match &**name {
                "auto" => doc.attr(id, "id").map_or_else(|| format!("-nw-{id:?}"), Into::into),
                "match-element" => format!("-nw-{id:?}"),
                n => n.to_owned(),
            };
            let rect = if Some(id) == doc.document_element() { window } else { layout.bounding_rect(&doc, id) };
            if layout.has_box(id) && !rect.intersect(&window).is_empty() {
                out.push((id, name, e.transition_class.join(" "), rect));
            }
        }
        out
    }
}

pub const NATIVE: Methods = &[
    // [[element, name, classes, x, y, width, height, is the root], …]
    ("named", 0, |ctx, _, _| {
        let s = shared(ctx);
        let root = s.doc().document_element();
        let list = s.named_elements().into_iter().map(|(id, name, classes, r)| {
            let mut all = vec![s.wrap(id).into(), js_str(&name), js_str(&classes)];
            all.extend([r.x, r.y, r.w, r.h].map(|v| Value::from(v as f64)));
            all.push((Some(id) == root).into());
            ctx.new_array(all).into()
        });
        let list = list.collect();
        Ok(ctx.new_array(list).into())
    }),
    // (element, x, y, width, height, elements to leave out) makes an ImageBitmap.
    ("picture", 6, |ctx, _, args| {
        let h = this_element(ctx, args.at(0))?;
        let s = h.s.clone();
        let mut r = [0.0; 4];
        for (i, v) in r.iter_mut().enumerate() {
            *v = num(ctx, args.at(i + 1))? as f32;
        }
        let mut hidden = Vec::new();
        for e in ctx.list_from_array_like(args.at(5))? {
            hidden.push(this_element(ctx, &e)?.id);
        }
        s.update_layout();
        let media = s.view.media.get();
        let doc = s.doc();
        let only = (doc.document_element() != Some(h.id)).then_some(h.id);
        let options = PaintOptions { caret_visible: false, dark: media.dark, base: if only.is_some() { Color::TRANSPARENT } else { Color::WHITE }, only, hidden, ..Default::default() };
        let mut list = DisplayList::new();
        list.push(Cmd::PushTransform(Affine::translate(-r[0], -r[1])));
        list.append(s.view.layout.borrow().paint(&doc, &s.styles.borrow(), &options));
        list.push(Cmd::PopTransform);
        let side = |v: f32| (v * media.scale).round().clamp(1.0, 8192.0) as u32;
        let mut c = Canvas::new(side(r[2]), side(r[3]));
        nw_gfx::render(&list, &mut c, media.scale, None);
        drop(doc);
        Ok(crate::canvas::new_bitmap(ctx, Arc::new(nw_gfx::Image::from_premul(c.w, c.h, c.data))))
    }),
    // Shows an element above everything.
    ("raise", 1, |ctx, _, args| {
        let h = this_element(ctx, args.at(0))?;
        h.s.doc_mut().set_state(h.id, ElementState::POPOVER_OPEN, true);
        Ok(U)
    }),
    // Leaves elements out of the page.
    ("hide", 1, |ctx, _, args| {
        let s = shared(ctx);
        let mut list = Vec::new();
        for e in ctx.list_from_array_like(args.at(0))? {
            list.push(this_element(ctx, &e)?.id);
        }
        s.moving.replace(list);
        s.hooks.request_frame();
        Ok(U)
    }),
];
