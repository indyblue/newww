//! Dragging elements inside the page, from `dragstart` to `dragend`.

use crate::bind::*;
use crate::shared::*;
use nw_dom::{Document, NodeId};
use nw_gfx::{Affine, Canvas, Cmd, DisplayList, Image, Layer, Rect};
use nw_js::{Args, Context, Object, Value};
use nw_node::events::{EventInit, fire};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

type Fields = [(&'static str, Value)];

#[derive(Default)]
pub struct State {
    /// What may be dragged once the pointer moves far enough, and where it was pressed.
    candidate: Cell<Option<(NodeId, f64, f64)>>,
    running: RefCell<Option<Drag>>,
    /// Set by `setDragImage()`: element and the pointer's place in it.
    image: Cell<Option<(NodeId, f32, f32)>>,
}
struct Drag {
    source: NodeId,
    data: Object,
    over: Option<NodeId>,
    /// `dropEffect` the target agreed to, or `none`.
    effect: String,
    picture: Option<Picture>,
}
/// What moves with the pointer.
#[derive(Clone)]
struct Picture {
    image: Arc<Image>,
    size: (f32, f32),
    /// The pointer's place in it.
    grip: (f32, f32),
}

/// The nearest thing around `id` that can be dragged.
fn draggable(doc: &Document, id: NodeId) -> Option<NodeId> {
    for n in doc.flat_ancestors(id) {
        let Some(e) = doc.element(n).filter(|e| e.is_html()) else { continue };
        if crate::editing::is_editable(doc, n) || crate::forms::is_text_control(e) {
            return None;
        }
        match e.attr("draggable") {
            Some(v) if v.eq_ignore_ascii_case("true") => return Some(n),
            Some(v) if v.eq_ignore_ascii_case("false") => return None,
            _ if e.is("img") || e.is("a") && e.has_attr("href") => return Some(n),
            _ => {}
        }
    }
    None
}
fn allows(allowed: &str, effect: &str) -> bool {
    match effect {
        "copy" => matches!(allowed, "uninitialized" | "all" | "copy" | "copyLink" | "copyMove"),
        "move" => matches!(allowed, "uninitialized" | "all" | "move" | "copyMove" | "linkMove"),
        "link" => matches!(allowed, "uninitialized" | "all" | "link" | "copyLink" | "linkMove"),
        _ => false,
    }
}
fn text(ctx: &mut Context, o: &Object, name: &str) -> String {
    ctx.get(o, name).ok().and_then(|v| v.as_str().map(|s| s.to_string())).unwrap_or_default()
}

impl Shared {
    /// The left button went down. Returns whether something can be dragged, which then is not
    /// selected as text.
    pub fn may_drag(&self, id: NodeId, x: f64, y: f64) -> bool {
        let found = draggable(&self.doc(), id);
        self.drag.candidate.set(found.map(|n| (n, x, y)));
        found.is_some()
    }
    /// Whether something was pressed that could have been dragged, but was not.
    pub fn take_drag(&self) -> bool {
        self.drag.candidate.take().is_some()
    }
    pub fn is_dragging(&self) -> bool {
        self.drag.running.borrow().is_some()
    }
    pub fn drag_cursor(&self) -> Option<&'static str> {
        let d = self.drag.running.borrow();
        Some(match &*d.as_ref()?.effect {
            "copy" => "copy",
            "link" => "alias",
            "move" => "grabbing",
            _ => "no-drop",
        })
    }

    /// The pointer moved with the button down. Returns whether a drag took it.
    pub fn drag_moved(self: &Rc<Self>, ctx: &mut Context, x: f64, y: f64, hit: Option<NodeId>, fields: &Fields) -> bool {
        if !self.is_dragging() {
            let Some((source, sx, sy)) = self.drag.candidate.get() else { return false };
            if (x - sx).hypot(y - sy) < 4.0 {
                return false;
            }
            self.drag.candidate.set(None);
            if self.doc().get(source).is_none() || !self.start_drag(ctx, source, (sx, sy), fields) {
                return false;
            }
        }
        let Some(source) = self.drag.running.borrow().as_ref().map(|d| d.source) else { return true };
        self.hooks.request_frame();
        if !self.send(ctx, source, "drag", fields) {
            self.end_drag(ctx, false, fields);
            return true;
        }
        self.drag_over(ctx, hit, fields);
        true
    }

    fn start_drag(self: &Rc<Self>, ctx: &mut Context, source: NodeId, at: (f64, f64), fields: &Fields) -> bool {
        let (link, image) = {
            let doc = self.doc();
            let url = |tag: &str, attr: &str| doc.element(source).filter(|e| e.is(tag)).and_then(|e| e.attr(attr)).map(|u| self.resolve_url(u.trim()));
            (url("a", "href"), url("img", "src"))
        };
        let items = link.or(image).map(|u| vec![("text/uri-list".into(), u.clone()), ("text/plain".into(), u)]).unwrap_or_default();
        let data = crate::editing::new_transfer(ctx, self, items, vec![], &[]);
        self.drag.image.set(None);
        *self.drag.running.borrow_mut() = Some(Drag { source, data, over: None, effect: "none".into(), picture: None });
        if !self.send(ctx, source, "dragstart", fields) {
            self.drag.running.take();
            return false;
        }
        let picture = if self.doc().get(source).is_some() { self.drag_picture(source, at) } else { None };
        if let Some(d) = &mut *self.drag.running.borrow_mut() {
            d.picture = picture;
        }
        true
    }

    /// Takes a picture of what is dragged.
    fn drag_picture(&self, source: NodeId, at: (f64, f64)) -> Option<Picture> {
        let custom = self.drag.image.take();
        let id = custom.map_or(source, |c| c.0);
        let scale = self.view.media.get().scale;
        self.with_layout(|l, doc| {
            doc.get(id).filter(|_| l.has_box(id))?;
            let r = l.bounding_rect(doc, id);
            let (w, h) = (r.w.min(1000.0), r.h.min(1000.0));
            if w < 1.0 || h < 1.0 {
                return None;
            }
            let mut list = DisplayList::new();
            list.push(Cmd::PushTransform(Affine::translate(-r.x, -r.y)));
            list.append(l.paint(doc, &self.styles.borrow(), &Default::default()));
            list.push(Cmd::PopTransform);
            let mut c = Canvas::new((w * scale).ceil() as u32, (h * scale).ceil() as u32);
            nw_gfx::render(&list, &mut c, scale, None);
            let grip = custom.map_or((at.0 as f32 - r.x, at.1 as f32 - r.y), |c| (c.1, c.2));
            Some(Picture { image: Arc::new(Image::from_premul(c.w, c.h, c.data)), size: (c.w as f32 / scale, c.h as f32 / scale), grip })
        })
    }
    /// Draws the dragged thing over the page.
    pub fn paint_drag(&self, list: &mut DisplayList, at: (f32, f32)) {
        let d = self.drag.running.borrow();
        let Some(p) = d.as_ref().and_then(|d| d.picture.as_ref()) else { return };
        list.push(Cmd::PushLayer(Box::new(Layer { opacity: 0.7, ..Default::default() })));
        list.push(Cmd::Image {
            image: p.image.clone(),
            src: Rect::new(0.0, 0.0, p.image.w as f32, p.image.h as f32),
            dst: Rect::new(at.0 - p.grip.0, at.1 - p.grip.1, p.size.0, p.size.1),
            nearest: false,
        });
        list.push(Cmd::PopLayer);
    }

    /// Fires an event of the running drag. Returns false if it was canceled.
    fn send(self: &Rc<Self>, ctx: &mut Context, id: NodeId, ty: &str, fields: &Fields) -> bool {
        let Some(data) = self.drag.running.borrow().as_ref().map(|d| d.data.clone()) else { return true };
        if self.doc().get(id).is_none() {
            return true;
        }
        let mut fields = fields.to_vec();
        fields.push(("dataTransfer", (&data).into()));
        let init = EventInit { bubbles: true, cancelable: !matches!(ty, "dragleave" | "dragend"), composed: true };
        fire(ctx, &self.wrap(id), "DragEvent", ty, init, &fields)
    }

    fn drag_over(self: &Rc<Self>, ctx: &mut Context, hit: Option<NodeId>, fields: &Fields) {
        let (old, data) = match &mut *self.drag.running.borrow_mut() {
            Some(d) => (std::mem::replace(&mut d.over, hit), d.data.clone()),
            None => return,
        };
        let allowed = text(ctx, &data, "effectAllowed");
        let usual = match &*allowed {
            "none" => "none",
            "uninitialized" | "move" | "linkMove" => "move",
            "link" => "link",
            _ => "copy",
        };
        let reset = |ctx: &mut Context| ctx.def(&data, "dropEffect", js_str(usual), nw_js::ALL);
        if hit != old {
            if let Some(h) = hit {
                reset(ctx);
                self.send(ctx, h, "dragenter", fields);
            }
            if let Some(o) = old {
                self.send(ctx, o, "dragleave", fields);
            }
        }
        let mut effect = String::from("none");
        if let Some(h) = hit {
            reset(ctx);
            if !self.send(ctx, h, "dragover", fields) {
                let wanted = text(ctx, &data, "dropEffect");
                if allows(&allowed, &wanted) {
                    effect = wanted;
                }
            }
        }
        if let Some(d) = &mut *self.drag.running.borrow_mut() {
            d.effect = effect;
        }
    }

    /// The button was released, or the user gave up.
    pub fn end_drag(self: &Rc<Self>, ctx: &mut Context, drop: bool, fields: &Fields) {
        let (source, over, effect, data) = match &*self.drag.running.borrow() {
            Some(d) => (d.source, d.over, if drop { d.effect.clone() } else { "none".into() }, d.data.clone()),
            None => return,
        };
        let set = |ctx: &mut Context| ctx.def(&data, "dropEffect", js_str(&effect), nw_js::ALL);
        set(ctx);
        if let Some(over) = over {
            self.send(ctx, over, if effect == "none" { "dragleave" } else { "drop" }, fields);
        }
        set(ctx);
        self.send(ctx, source, "dragend", fields);
        self.drag.running.take();
        self.hooks.request_frame();
    }
}

/// `dataTransfer.setDragImage(element, x, y)`
pub fn set_drag_image(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let s = shared(ctx);
    let id = this_element(ctx, args.at(0))?.id;
    let (x, y) = (num(ctx, args.at(1))? as f32, num(ctx, args.at(2))? as f32);
    s.drag.image.set(Some((id, x, y)));
    Ok(U)
}
