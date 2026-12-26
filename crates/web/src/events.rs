//! UI event classes, event paths through the DOM, and what clicks do by default.

use crate::bind::*;
use crate::forms::{BUBBLE, control_type};
use crate::shared::*;
use nw_dom::{Document, ElementState, NodeId};
use nw_js::{Context, Object, Value};
use nw_node::events::{self, Event, EventHooks, Seen, EventInit, Field, define_event_class};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

pub fn define(ctx: &mut Context) {
    use Field::*;
    let modifiers = [
        ("ctrlKey", Bool(false)), ("shiftKey", Bool(false)), ("altKey", Bool(false)), ("metaKey", Bool(false)),
    ];
    let mut class = |name, parent, fields: &[(&'static str, Field)]| define_event_class(ctx, name, parent, fields);
    let ui = class("UIEvent", "Event", &[("view", Null), ("detail", Num(0.0)), ("which", Num(0.0))]);
    let mut mouse = vec![
        ("screenX", Num(0.0)), ("screenY", Num(0.0)), ("clientX", Num(0.0)), ("clientY", Num(0.0)), ("button", Num(0.0)), ("buttons", Num(0.0)),
        ("relatedTarget", Null), ("movementX", Num(0.0)), ("movementY", Num(0.0)),
    ];
    mouse.extend(modifiers);
    let mouse = class("MouseEvent", "UIEvent", &mouse);
    class(
        "PointerEvent",
        "MouseEvent",
        &[
            ("pointerId", Num(0.0)), ("width", Num(1.0)), ("height", Num(1.0)), ("pressure", Num(0.0)), ("tangentialPressure", Num(0.0)),
            ("tiltX", Num(0.0)), ("tiltY", Num(0.0)), ("twist", Num(0.0)), ("pointerType", Str("")), ("isPrimary", Bool(false)),
        ],
    );
    let wheel = class("WheelEvent", "MouseEvent", &[("deltaX", Num(0.0)), ("deltaY", Num(0.0)), ("deltaZ", Num(0.0)), ("deltaMode", Num(0.0))]);
    class("DragEvent", "MouseEvent", &[("dataTransfer", Null)]);
    let mut key = vec![
        ("key", Str("")), ("code", Str("")), ("location", Num(0.0)), ("repeat", Bool(false)), ("isComposing", Bool(false)), ("charCode", Num(0.0)),
        ("keyCode", Num(0.0)),
    ];
    key.extend(modifiers);
    let key = class("KeyboardEvent", "UIEvent", &key);
    let input = class(
        "InputEvent",
        "UIEvent",
        &[("data", Null), ("inputType", Str("")), ("isComposing", Bool(false)), ("dataTransfer", Null)],
    );
    class("CompositionEvent", "UIEvent", &[("data", Str(""))]);
    class("FocusEvent", "UIEvent", &[("relatedTarget", Null)]);
    let mut touch = vec![("touches", Null), ("targetTouches", Null), ("changedTouches", Null)];
    touch.extend(modifiers);
    class("TouchEvent", "UIEvent", &touch);
    class("SubmitEvent", "Event", &[("submitter", Null)]);
    class("FormDataEvent", "Event", &[("formData", Null)]);
    class("AnimationEvent", "Event", &[("animationName", Str("")), ("elapsedTime", Num(0.0)), ("pseudoElement", Str(""))]);
    class("TransitionEvent", "Event", &[("propertyName", Str("")), ("elapsedTime", Num(0.0)), ("pseudoElement", Str(""))]);
    class("ClipboardEvent", "Event", &[("clipboardData", Null)]);
    class("StorageEvent", "Event", &[("key", Null), ("oldValue", Null), ("newValue", Null), ("url", Str("")), ("storageArea", Null)]);
    class("PopStateEvent", "Event", &[("state", Null), ("hasUAVisualTransition", Bool(false))]);
    class("HashChangeEvent", "Event", &[("oldURL", Str("")), ("newURL", Str(""))]);
    class("PageTransitionEvent", "Event", &[("persisted", Bool(false))]);
    let leaving = class("BeforeUnloadEvent", "Event", &[]);
    class("CommandEvent", "Event", &[("command", Str("")), ("source", Null)]);
    class("ToggleEvent", "Event", &[("oldState", Str("")), ("newState", Str(""))]);
    class("MediaQueryListEvent", "Event", &[("media", Str("")), ("matches", Bool(false))]);

    accessors(ctx, &leaving, &[(
        "returnValue",
        |_, _, _| Ok(js_str("")),
        |ctx, this, args| if string(ctx, &args[0])?.is_empty() { Ok(U) } else { ctx.invoke(this, "preventDefault", &[]) },
    )]);
    let alias = |ctx: &Context, proto: &Object, name: &str, get: nw_js::function::NativeFn| getters(ctx, proto, &[(name, get)]);
    alias(ctx, &mouse, "x", |ctx, this, _| ctx.get_v(this, "clientX"));
    alias(ctx, &mouse, "y", |ctx, this, _| ctx.get_v(this, "clientY"));
    alias(ctx, &mouse, "pageX", |ctx, this, _| page(ctx, this, "clientX"));
    alias(ctx, &mouse, "pageY", |ctx, this, _| page(ctx, this, "clientY"));
    alias(ctx, &mouse, "offsetX", |ctx, this, _| offset(ctx, this, "clientX"));
    alias(ctx, &mouse, "offsetY", |ctx, this, _| offset(ctx, this, "clientY"));
    alias(ctx, &mouse, "which", |ctx, this, _| {
        let b = ctx.get_v(this, "button")?.as_f64().unwrap_or(0.0);
        Ok((b + 1.0).into())
    });
    alias(ctx, &key, "which", |ctx, this, _| ctx.get_v(this, "keyCode"));
    for proto in [&mouse, &key] {
        methods(
            ctx,
            proto,
            &[("getModifierState", 1, |ctx, this, args| {
                let name = str_arg(ctx, args, 0)?;
                let field = match name.as_str() {
                    "Control" => "ctrlKey",
                    "Shift" => "shiftKey",
                    "Alt" => "altKey",
                    "Meta" => "metaKey",
                    _ => return Ok(false.into()),
                };
                ctx.get_v(this, field)
            })],
        );
    }
    methods(ctx, &input, &[("getTargetRanges", 0, |ctx, _, _| Ok(ctx.new_array(vec![]).into()))]);
    let init: nw_js::function::NativeFn = |ctx, this, args| {
        ctx.invoke(this, "initEvent", args)?;
        if let Some(e) = this.as_object().and_then(|o| o.host::<Event>()).filter(|e| !e.is_dispatching()) {
            for (i, name) in ["view", "detail", "screenX", "screenY", "clientX", "clientY", "ctrlKey", "altKey", "shiftKey", "metaKey", "button"]
                .iter()
                .enumerate()
                .filter(|(i, _)| args.len() > i + 3)
            {
                e.set_field(name, args[i + 3].clone());
            }
        }
        Ok(U)
    };
    methods(ctx, &ui, &[("initUIEvent", 1, init)]);
    methods(ctx, &mouse, &[("initMouseEvent", 1, init)]);
    let constants_of = |ctx: &mut Context, proto: &Object, list: &[(&str, u32)]| {
        if let Ok(Value::Object(c)) = ctx.get(proto, "constructor") {
            constants(ctx, &c, proto, list);
        }
    };
    constants_of(ctx, &wheel, &[("DOM_DELTA_PIXEL", 0), ("DOM_DELTA_LINE", 1), ("DOM_DELTA_PAGE", 2)]);
    constants_of(
        ctx,
        &key,
        &[("DOM_KEY_LOCATION_STANDARD", 0), ("DOM_KEY_LOCATION_LEFT", 1), ("DOM_KEY_LOCATION_RIGHT", 2), ("DOM_KEY_LOCATION_NUMPAD", 3)],
    );
}
fn page(ctx: &mut Context, this: &Value, field: &str) -> R {
    let v = ctx.get_v(this, field)?.as_f64().unwrap_or(0.0);
    let scroll = shared(ctx).page_scroll();
    Ok((v + if field == "clientX" { scroll.0 } else { scroll.1 } as f64).into())
}
fn offset(ctx: &mut Context, this: &Value, field: &str) -> R {
    let v = ctx.get_v(this, field)?.as_f64().unwrap_or(0.0);
    let target = ctx.get_v(this, "target")?;
    let Some(h) = node_of(&target) else { return Ok(v.into()) };
    let r = h.s.padding_box(h.id).unwrap_or_default();
    Ok((v - if field == "clientX" { r.x } else { r.y } as f64).into())
}

// ---------------------------------------------------------------------------------------------
// Dispatch hooks

/// What a click in progress will do, or has already done to a checkbox.
struct Activation {
    event: Object,
    target: NodeId,
    /// Checkedness and radio group member to restore on cancel.
    undo: Option<(bool, bool, Option<NodeId>)>,
}

pub struct Hooks {
    s: Weak<Shared>,
    active: RefCell<Vec<Activation>>,
}
impl Hooks {
    pub fn new(s: &Rc<Shared>) -> Rc<Hooks> {
        Rc::new(Hooks { s: Rc::downgrade(s), active: RefCell::default() })
    }
}

impl EventHooks for Hooks {
    fn parent(&self, ctx: &mut Context, target: &Object, event: &Object) -> Option<Object> {
        let h = target.host::<NodeHost>()?;
        let parent = {
            let doc = h.s.doc();
            if let Some(r) = doc.as_shadow(h.id) {
                let ev = event.host::<Event>()?;
                let from = ev.target.borrow().as_ref().and_then(|t| Some(t.host::<NodeHost>()?.id))?;
                let related = ev.field("relatedTarget").and_then(|v| Some(node_of(&v)?.id));
                // Nothing happened as far as the outside can see.
                let inside = related.is_some_and(|r2| crate::shadow::retarget(&doc, r2, r.host()) == r.host());
                let stays = !ev.composed.get() && doc.root_of(from) == h.id;
                let host = (!stays && !inside).then(|| r.host());
                drop(doc);
                return Some(h.s.wrap(host?));
            }
            if h.id == doc.root() {
                // `load` does not reach the window.
                let load = event.host::<Event>().is_some_and(|e| e.ty.borrow().eq_str("load"));
                drop(doc);
                return (!load).then(|| ctx.global());
            }
            doc.assigned_slot(h.id).or(doc.parent(h.id))
        };
        Some(h.s.wrap(parent?))
    }

    fn adjust(&self, path: &[Object], event: &Object) -> Option<Vec<Seen>> {
        let s = self.s.upgrade()?;
        let target = path[0].host::<NodeHost>()?.id;
        let related = event.host::<Event>()?.field("relatedTarget").and_then(|v| Some(node_of(&v)?.id));
        let root = {
            let doc = s.doc();
            let shadowed = |n: NodeId| doc.get(n).is_some() && doc.containing_shadow(n).is_some();
            if !shadowed(target) && !related.is_some_and(shadowed) {
                return None;
            }
            doc.root()
        };
        let seen = path.iter().map(|o| {
            let from = o.host::<NodeHost>().map_or(root, |h| h.id);
            let see = |n: NodeId| s.wrap({
                let doc = s.doc();
                crate::shadow::retarget(&doc, n, from)
            });
            Seen { target: see(target), related: related.map(|r| see(r).into()) }
        });
        Some(seen.collect())
    }
    /// Scrolling should not have to wait for listeners on the whole page.
    fn is_passive(&self, target: &Object, ty: &str) -> bool {
        matches!(ty, "touchstart" | "touchmove" | "wheel" | "mousewheel")
            && self.s.upgrade().is_some_and(|s| match target.host::<NodeHost>() {
                Some(h) => {
                    let doc = h.s.doc();
                    [Some(doc.root()), doc.document_element(), doc.body()].contains(&Some(h.id))
                }
                None => s.window.borrow().as_ref() == Some(target),
            })
    }
    fn is_visible(&self, item: &Object, from: &Object) -> bool {
        let Some(h) = item.host::<NodeHost>() else { return true };
        let doc = h.s.doc();
        crate::shadow::is_visible(&doc, h.id, from.host::<NodeHost>().map_or(doc.root(), |h| h.id))
    }

    fn before_dispatch(&self, _: &mut Context, path: &[Object], event: &Object) {
        let Some(s) = self.s.upgrade() else { return };
        let Some(e) = event.host::<Event>() else { return };
        if !e.ty.borrow().eq_str("click") || !e.class.is("MouseEvent") {
            return;
        }
        let reach = if e.bubbles.get() { path.len() } else { 1 };
        let target = {
            let doc = s.doc();
            path[..reach].iter().filter_map(|o| Some(o.host::<NodeHost>()?.id)).find(|&n| has_activation(&doc, n))
        };
        let Some(target) = target else { return };
        let ty = s.doc().element(target).filter(|e| e.is("input")).map(control_type);
        let is_checked = |n: NodeId| s.doc().element(n).unwrap().state().contains(ElementState::CHECKED);
        let mut undo = None;
        if let Some("checkbox" | "radio") = ty {
            let old = is_checked(target);
            let indeterminate = s.doc().element(target).unwrap().state().contains(ElementState::INDETERMINATE);
            let other = if ty == Some("radio") { s.doc().radio_group(target).into_iter().find(|&r| r != target && is_checked(r)) } else { None };
            undo = Some((old, indeterminate, other));
            let mut doc = s.doc_mut();
            doc.set_state(target, ElementState::INDETERMINATE, false);
            doc.set_checked_exclusive(target, ty == Some("radio") || !old);
            drop(doc);
            s.version.set(s.version.get() + 1);
        }
        self.active.borrow_mut().push(Activation { event: event.clone(), target, undo });
    }

    fn after_dispatch(&self, ctx: &mut Context, path: &[Object], event: &Object, canceled: bool) {
        let Some(s) = self.s.upgrade() else { return };
        let activation = {
            let mut list = self.active.borrow_mut();
            list.iter().rposition(|a| a.event == *event).map(|i| list.remove(i))
        };
        let Some(a) = activation else { return };
        if s.doc().get(a.target).is_none() {
            return;
        }
        if canceled {
            if let Some((checked, indeterminate, other)) = a.undo {
                let mut doc = s.doc_mut();
                doc.set_checked_exclusive(a.target, checked);
                doc.set_state(a.target, ElementState::INDETERMINATE, indeterminate);
                if let Some(o) = other.filter(|&o| doc.get(o).is_some()) {
                    doc.set_checked_exclusive(o, true);
                }
                drop(doc);
                s.version.set(s.version.get() + 1);
            }
            return;
        }
        let clicked = path.first().and_then(|o| o.host::<NodeHost>()).map_or(a.target, |h| h.id);
        activate(ctx, &s, a.target, clicked, a.undo.map(|u| u.0), event);
    }
}

fn is_summary(doc: &Document, id: NodeId) -> bool {
    let first = |p| doc.child_elements(p).find(|&c| doc.element(c).unwrap().is("summary"));
    doc.element(id).is_some_and(|e| e.is("summary"))
        && doc.parent_element(id).is_some_and(|p| doc.element(p).unwrap().is("details") && first(p) == Some(id))
}

/// Whether clicking the element does something.
fn has_activation(doc: &Document, id: NodeId) -> bool {
    let Some(e) = doc.element(id) else { return false };
    if e.is_svg() {
        return &**e.local_name() == "a" && e.has_attr("href");
    }
    match &**e.local_name() {
        _ if !e.is_html() => false,
        "a" | "area" => e.has_attr("href"),
        "button" | "label" => true,
        "input" => matches!(control_type(e), "checkbox" | "radio" | "submit" | "image" | "reset" | "button" | "file" | "color"),
        "summary" => is_summary(doc, id),
        _ => false,
    }
}

fn activate(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, clicked: NodeId, was_checked: Option<bool>, event: &Object) {
    let (name, ty, connected, disabled) = {
        let doc = s.doc();
        let e = doc.element(id).unwrap();
        (e.local_name().to_string(), control_type(e), doc.is_connected(id), doc.is_disabled(id))
    };
    if disabled {
        return;
    }
    if matches!(name.as_str(), "button" | "input") && (ty == "button" || s.doc().form_owner(id).is_none()) && s.invoke_target(ctx, id) {
        return;
    }
    match (name.as_str(), ty) {
        ("a" | "area", _) => {
            let href = s.attr(id, "href").unwrap_or_default();
            let target = s.target_of([s.attr(id, "target"), None]);
            if let Some(filename) = s.attr(id, "download") {
                let url = s.resolve_url(&href);
                let content = nw_node::blob_urls::get(&url);
                return s.hooks.emit(crate::Event::Download { url, filename, content });
            }
            let modified = event.host::<Event>().is_some_and(|e| e.field("ctrlKey").is_some_and(|v| v.truthy()));
            let here = match target.as_str() {
                "" | "_self" => true,
                "_top" | "_parent" => s.hooks.outer.is_none(),
                _ => false,
            };
            if modified || !here {
                let target = if target.is_empty() || modified { "_blank".to_owned() } else { target };
                s.navigate(&crate::Navigation { url: s.resolve_url(&href), target, post: None });
            } else if let Err(e) = s.go_to(ctx, &href, false) {
                nw_node::event_loop::report_uncaught(ctx, &e);
            }
        }
        ("input", "file") => {
            if let Err(e) = crate::desktop::choose_files(ctx, s, id) {
                nw_node::event_loop::report_uncaught(ctx, &e);
            }
        }
        ("input", "checkbox" | "radio") => {
            let now = s.doc().element(id).unwrap().state().contains(ElementState::CHECKED);
            if connected && was_checked != Some(now) {
                let o = s.wrap(id);
                events::fire(ctx, &o, "Event", "input", EventInit { composed: true, ..BUBBLE }, &[]);
                events::fire(ctx, &o, "Event", "change", BUBBLE, &[]);
            }
        }
        ("button" | "input", "submit" | "image") => {
            let form = s.doc().form_owner(id);
            if let Some(f) = form {
                crate::forms::request_submit(ctx, s, f, Some(id));
            }
        }
        ("button" | "input", "reset") => {
            let form = s.doc().form_owner(id);
            if let Some(f) = form {
                crate::forms::reset(ctx, s, f);
            }
        }
        ("label", _) => {
            let control = {
                let doc = s.doc();
                let control = crate::forms::labeled_control(&doc, id);
                // Clicks on interactive content inside a label only do their own thing.
                let inner = doc.ancestors_or_self(clicked).take_while(|&n| n != id).any(|n| Some(n) == control || is_interactive(&doc, n));
                control.filter(|&c| !inner && !doc.is_disabled(c))
            };
            if let Some(c) = control {
                if s.can_focus(c) {
                    s.set_focus(ctx, Some(c), false);
                }
                let untrusted = event.host::<Event>().is_some_and(|e| !e.trusted.get());
                crate::input::click(ctx, s, c, untrusted);
            }
        }
        ("summary", _) => {
            let details = s.doc().parent_element(id);
            if let Some(d) = details {
                let open = s.attr(d, "open").is_some();
                s.set_attr(ctx, d, "open", (!open).then_some(""));
            }
        }
        _ => {}
    }
}
fn is_interactive(doc: &Document, id: NodeId) -> bool {
    doc.element(id).is_some_and(|e| {
        matches!(&**e.local_name(), "button" | "select" | "textarea" | "iframe" | "details" | "embed" | "label")
            || e.is("a") && e.has_attr("href")
            || (e.is("audio") || e.is("video")) && e.has_attr("controls")
            || e.is("input") && control_type(e) != "hidden"
    })
}

impl Shared {
    /// Closes a dialog unless the page objects.
    pub fn request_close(self: &Rc<Self>, ctx: &mut Context, id: NodeId, value: Option<String>) {
        if events::fire(ctx, &self.wrap(id), "Event", "cancel", EventInit { cancelable: true, ..Default::default() }, &[]) {
            self.close_dialog(ctx, id, value);
        }
    }
    /// `close()` of a dialog, also used by `method=dialog` and Escape.
    pub fn close_dialog(self: &Rc<Self>, ctx: &mut Context, id: NodeId, value: Option<String>) {
        if self.attr(id, "open").is_none() {
            return;
        }
        self.before_toggle(ctx, id, false);
        if self.attr(id, "open").is_none() {
            return;
        }
        self.toggled(ctx, id, false);
        let was_modal = self.doc().element(id).is_some_and(|e| e.state().contains(ElementState::MODAL));
        self.set_attr(ctx, id, "open", None);
        self.doc_mut().set_state(id, ElementState::MODAL, false);
        let o = self.wrap(id);
        if let (Some(v), Some(h)) = (value, o.host::<NodeHost>()) {
            h.extra().return_value = v;
        }
        let mut dialogs = self.dialogs.borrow_mut();
        let back = dialogs.iter().rposition(|d| d.0 == id).and_then(|i| dialogs.remove(i).1);
        drop(dialogs);
        let (back, inside) = {
            let doc = self.doc();
            let back = back.filter(|&b| doc.get(b).is_some() && doc.is_connected(b));
            (back, doc.focused().is_some_and(|f| doc.composed_ancestors(f).any(|n| n == id)))
        };
        if inside || was_modal && back.is_some() {
            self.set_focus(ctx, back, false);
        }
        nw_node::event_loop::EventLoop::of(ctx).add_timer(std::time::Duration::ZERO, false, move |ctx| {
            events::fire(ctx, &o, "Event", "close", EventInit::default(), &[]);
            Ok(())
        });
    }
    /// Moves focus into a dialog that was just opened.
    pub fn dialog_opened(self: &Rc<Self>, ctx: &mut Context, id: NodeId) {
        let back = self.doc().focused();
        self.dialogs.borrow_mut().push((id, back));
        let target = {
            let all = self.doc().flat_descendants(id);
            let auto = all.iter().find(|&&n| self.attr(n, "autofocus").is_some() && self.can_focus(n));
            auto.or_else(|| all.iter().find(|&&n| self.can_focus(n))).copied().filter(|_| self.attr(id, "autofocus").is_none())
        };
        self.set_focus(ctx, Some(target.unwrap_or(id)), target.is_some());
    }
    /// The topmost modal dialog, which makes everything outside inert.
    pub fn modal(&self) -> Option<NodeId> {
        let doc = self.doc();
        let is_open = |id: &NodeId| {
            doc.get(*id).is_some_and(|n| {
                n.flags().contains(nw_dom::NodeFlags::CONNECTED) && n.as_element().is_some_and(|e| e.state().contains(ElementState::MODAL))
            })
        };
        self.dialogs.borrow().iter().rev().map(|d| d.0).find(is_open)
    }
}
