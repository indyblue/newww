//! From window-system input to DOM events, focus and default actions.

use crate::bind::*;
use crate::desktop::DragKind;
use crate::forms::{BUBBLE, CANCELABLE, control_type, is_text_control};
use crate::shared::*;
use crate::view::Hit;
use nw_dom::{Document, NodeId, SelectionDirection};
use nw_js::{Context, JsResult, Object, Value};
use nw_node::events::{EventInit, fire};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseKind {
    Move,
    Down,
    Up,
    /// The pointer left the window.
    Leave,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MouseButton {
    #[default]
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

/// A key press or release. `key` and `code` are the DOM names, such as `"a"`/`"KeyA"` or
/// `"Enter"`.
#[derive(Clone, Debug, Default)]
pub struct Key {
    pub key: String,
    pub code: String,
    pub modifiers: Modifiers,
    pub repeat: bool,
    /// Types nothing by itself: `Page::text` follows, or nothing does.
    pub silent: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Composition {
    Start,
    Update,
    /// Ends the composition; the text is inserted.
    End,
}

const COMPOSED: EventInit = EventInit { bubbles: true, cancelable: true, composed: true };
const PLAIN: EventInit = EventInit { bubbles: false, cancelable: false, composed: true };

#[derive(Default)]
pub struct State {
    pub pos: Cell<(f64, f64)>,
    buttons: Cell<u32>,
    /// The pointer is over the page, at `pos`.
    pub inside: Cell<bool>,
    /// Layout and document version for which `hover` is right.
    hovered_at: Cell<(u64, u64)>,
    modifiers: Cell<Modifiers>,
    /// Where the button went down.
    pressed: Cell<Option<NodeId>>,
    /// Position, time, count and button of the last press, for double clicks.
    last_press: Cell<(f64, f64, f64, u32, u32)>,
    /// Element of the last press; a double click needs the same one.
    last_target: Cell<Option<NodeId>>,
    /// Text control being selected with the mouse, and the fixed end.
    selecting: Cell<Option<(NodeId, u32)>>,
    /// The slider being dragged, and whether its value changed.
    sliding: Cell<Option<(NodeId, bool)>>,
    /// `setPointerCapture`
    pub capture: Cell<Option<NodeId>>,
    /// The focused control and its value at focus or the last `change`.
    pub committed: RefCell<Option<(NodeId, String)>>,
    /// The user edited the focused control since then.
    pub edited: Cell<bool>,
    /// The last focus change came from the keyboard.
    keyboard: Cell<bool>,
    pub composing: Cell<bool>,
    /// Length of the unfinished text before the caret.
    pub composed: Cell<u32>,
    /// A `beforeinput` event is under way.
    pub announcing: Cell<bool>,
    /// `execCommand` is running.
    pub commanding: Cell<bool>,
    /// Elements whose `click()` is running.
    clicking: RefCell<Vec<NodeId>>,
    /// Pressed with the space key.
    space_down: Cell<Option<NodeId>>,
    /// `pointerdown` was not canceled, so mouse events follow.
    compat: Cell<bool>,
    /// Fixed end of the page selection being made with the mouse.
    page_anchor: Cell<Option<(NodeId, u32)>>,
    /// Scrollbar being dragged: element, vertical, grab offset, scroll per pixel.
    dragging: Cell<Option<(NodeId, bool, f64, f64)>>,
    /// The pointer is over selectable text.
    pub over_text: Cell<bool>,
}

// ---------------------------------------------------------------------------------------------
// Focus

pub fn focusable_by_default(doc: &Document, id: NodeId) -> bool {
    let Some(e) = doc.element(id) else { return false };
    if e.is_svg() {
        return &**e.local_name() == "a" && e.has_attr("href");
    }
    match &**e.local_name() {
        "a" | "area" => e.has_attr("href"),
        "button" | "select" | "textarea" | "iframe" => true,
        "input" => control_type(e) != "hidden",
        "summary" => doc.parent_element(id).is_some_and(|p| doc.element(p).unwrap().is("details")),
        _ => e.attr("contenteditable").is_some_and(|v| !v.eq_ignore_ascii_case("false")),
    }
}
/// Whether the element can have focus right now.
pub fn is_focusable(doc: &Document, id: NodeId) -> bool {
    let Some(e) = doc.element(id) else { return false };
    let wanted = focusable_by_default(doc, id) || e.attr("tabindex").is_some_and(|t| crate::reflect::parse_int(t).is_some());
    let hidden = |n: NodeId| {
        doc.element(n).is_some_and(|e| {
            e.has_attr("inert")
                || e.has_attr("hidden")
                || e.inline_style().is_some_and(|s| s.get("display") == "none")
                || e.is("dialog") && !e.has_attr("open")
        })
    };
    wanted && doc.is_connected(id) && !doc.is_disabled(id) && !doc.flat_ancestors(id).any(hidden)
}

impl Shared {
    /// `:focus-visible` for a script-driven focus change.
    pub fn focus_is_visible(&self, id: NodeId) -> bool {
        self.input.keyboard.get() || self.doc().element(id).is_some_and(is_text_control)
    }

    /// Moves focus with all its events: `change`, `blur`, `focusout`, `focus`, `focusin`.
    pub fn set_focus(self: &Rc<Self>, ctx: &mut Context, target: Option<NodeId>, visible: bool) {
        if target.is_some() && self.hooks.outer.is_some() {
            self.hooks.wants_focus.set(true);
        }
        let old = self.doc().focused();
        if old == target {
            return;
        }
        if old.is_some() {
            self.commit_change(ctx);
        }
        self.doc_mut().set_focused(target, visible);
        self.version.set(self.version.get() + 1);
        let send = |ctx: &mut Context, id: NodeId, ty: &str, bubbles: bool, other: Option<NodeId>| {
            if self.doc().get(id).is_some() {
                let related = node_value(self, other.filter(|&o| self.doc().get(o).is_some()));
                let init = EventInit { bubbles, ..PLAIN };
                fire(ctx, &self.wrap(id), "FocusEvent", ty, init, &[("relatedTarget", related), ("view", ctx.global().into())]);
            }
        };
        if let Some(o) = old {
            self.input.composing.set(false);
            self.input.composed.set(0);
            send(ctx, o, "blur", false, target);
            send(ctx, o, "focusout", true, target);
        }
        // A listener may have moved focus elsewhere.
        if self.doc().focused() != target {
            return;
        }
        if let Some(t) = target {
            let text = self.doc().element(t).is_some_and(is_text_control);
            *self.input.committed.borrow_mut() = text.then(|| (t, self.value(t)));
            self.input.edited.set(false);
            if !text && crate::editing::is_editable(&self.doc(), t) {
                crate::rich::focused(ctx, self, t);
            }
            send(ctx, t, "focus", false, old);
            send(ctx, t, "focusin", true, old);
        }
        self.hooks.request_frame();
    }

    /// Fires `change` if the user changed the focused text control since the last time.
    pub fn commit_change(self: &Rc<Self>, ctx: &mut Context) {
        let Some((id, old)) = self.input.committed.borrow().clone() else { return };
        if self.doc().get(id).is_none() || !self.input.edited.replace(false) {
            return;
        }
        let new = self.value(id);
        if new != old {
            *self.input.committed.borrow_mut() = Some((id, new));
            fire(ctx, &self.wrap(id), "Event", "change", BUBBLE, &[]);
        }
    }

    /// Focusable elements in tab order.
    fn tab_order(&self) -> Vec<NodeId> {
        let scope = self.modal();
        let doc = self.doc();
        let index = |id: NodeId| doc.attr(id, "tabindex").and_then(crate::reflect::parse_int).unwrap_or(0);
        let mut list: Vec<(i64, NodeId)> = doc
            .flat_descendants(scope.unwrap_or(doc.root()))
            .into_iter()
            .filter(|&n| is_focusable(&doc, n) && index(n) >= 0)
            .filter(|&n| {
                // Only the checked member of a radio group is a tab stop.
                let radio = doc.element(n).is_some_and(|e| e.is("input") && control_type(e) == "radio");
                let checked = |r: NodeId| doc.element(r).unwrap().state().contains(nw_dom::ElementState::CHECKED);
                !radio || checked(n) || !doc.radio_group(n).iter().any(|&r| checked(r))
            })
            .map(|n| (index(n), n))
            .collect();
        // Positive indexes first, the rest in document order; the sort is stable.
        list.sort_by_key(|(i, _)| if *i == 0 { i64::MAX } else { *i });
        drop(doc);
        list.into_iter().map(|x| x.1).filter(|&n| self.can_focus(n)).collect()
    }

    /// Tab or Shift+Tab.
    pub fn move_focus(self: &Rc<Self>, ctx: &mut Context, back: bool) {
        self.update_layout();
        let order = self.tab_order();
        let current = self.doc().focused().and_then(|f| order.iter().position(|&n| n == f));
        // From the end of a frame on to what follows it.
        let edge = if back { Some(0) } else { order.len().checked_sub(1) };
        if self.hooks.outer.is_some() && (order.is_empty() || current.is_some() && current == edge) {
            self.set_focus(ctx, None, false);
            self.hooks.tab_out.set(Some(back));
            return;
        }
        if order.is_empty() {
            return;
        }
        let next = match current {
            Some(i) if back => (i + order.len() - 1) % order.len(),
            Some(i) => (i + 1) % order.len(),
            None if back => order.len() - 1,
            None => 0,
        };
        let id = order[next];
        self.input.keyboard.set(true);
        self.set_focus(ctx, Some(id), true);
        if self.doc().focused() == Some(id) {
            if self.doc().element(id).is_some_and(|e| e.is("input") && is_text_control(e)) {
                self.doc_mut().set_selection(id, 0, u32::MAX, SelectionDirection::None);
                self.selection_changed(ctx, Some(id));
            }
            self.scroll_to_node(id, crate::view::Align::Nearest, None);
            if let Some(f) = self.frame_of(id) {
                f.enter.set(Some(back));
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Mouse

/// Files from outside held over or dropped at a point.
pub fn drag_files(ctx: &mut Context, s: &Rc<Shared>, kind: DragKind, x: f64, y: f64, hit: Option<NodeId>, paths: &[PathBuf]) -> JsResult<bool> {
    s.input.pos.set((x, y));
    let fields = mouse_fields(ctx, s, 0, 0);
    crate::desktop::drag(ctx, s, kind, mouse_target(s, hit), &fields, paths)
}

fn mouse_fields(ctx: &mut Context, s: &Shared, button: i32, detail: u32) -> Vec<(&'static str, Value)> {
    let (x, y) = s.input.pos.get();
    let m = s.input.modifiers.get();
    let origin = s.view.screen_position.get();
    vec![
        ("view", ctx.global().into()),
        ("clientX", x.into()),
        ("clientY", y.into()),
        ("screenX", (x + origin.0).into()),
        ("screenY", (y + origin.1).into()),
        ("button", button.into()),
        ("buttons", s.input.buttons.get().into()),
        ("detail", detail.into()),
        ("ctrlKey", m.ctrl.into()),
        ("shiftKey", m.shift.into()),
        ("altKey", m.alt.into()),
        ("metaKey", m.meta.into()),
    ]
}
fn pointer_fields(fields: &[(&'static str, Value)], pressed: bool) -> Vec<(&'static str, Value)> {
    let mut f = fields.to_vec();
    f.extend([
        ("pointerId", 1.into()),
        ("pointerType", js_str("mouse")),
        ("isPrimary", true.into()),
        ("pressure", if pressed { 0.5 } else { 0.0 }.into()),
        ("detail", 0.into()),
    ]);
    f
}

/// `element.click()` and other clicks that no pointer made.
pub fn synthetic_click(ctx: &mut Context, s: &Rc<Shared>, id: NodeId) {
    if s.input.clicking.borrow().contains(&id) {
        return;
    }
    s.input.clicking.borrow_mut().push(id);
    let m = s.input.modifiers.get();
    let fields = [
        ("view", ctx.global().into()),
        ("pointerId", (-1).into()),
        ("ctrlKey", m.ctrl.into()),
        ("shiftKey", m.shift.into()),
        ("altKey", m.alt.into()),
        ("metaKey", m.meta.into()),
    ];
    fire(ctx, &s.wrap(id), "PointerEvent", "click", COMPOSED, &fields);
    s.input.clicking.borrow_mut().pop();
}

fn button_number(b: MouseButton) -> (i32, u32) {
    match b {
        MouseButton::Left => (0, 1),
        MouseButton::Middle => (1, 4),
        MouseButton::Right => (2, 2),
        MouseButton::Back => (3, 8),
        MouseButton::Forward => (4, 16),
    }
}

/// The element that gets mouse events for a hit: never something inside a disabled control.
fn mouse_target(s: &Shared, hit: Option<NodeId>) -> Option<NodeId> {
    let modal = s.modal();
    let doc = s.doc();
    let id = hit.filter(|&h| doc.get(h).is_some())?;
    let id = if doc.node(id).is_element() { id } else { doc.flat_parent_element(id)? };
    let outside = modal.is_some_and(|m| !doc.flat_ancestors(id).any(|n| n == m));
    if outside { doc.document_element() } else { Some(id) }
}

/// The page changed or scrolled under a pointer that did not move.
pub fn rehover(ctx: &mut Context, s: &Rc<Shared>) {
    // Scrolling changes only the version.
    let now = (s.view.epoch.get(), s.doc().version());
    if s.input.hovered_at.replace(now) == now || !s.input.inside.get() {
        return;
    }
    if s.input.buttons.get() != 0 || s.input.capture.get().is_some() || s.is_dragging() {
        return;
    }
    let (x, y) = s.input.pos.get();
    let hit = s.hit_test(x, y);
    s.input.over_text.set(hit.as_ref().is_some_and(|h| h.text.is_some()));
    let target = mouse_target(s, hit.map(|h| h.node));
    hover(ctx, s, target);
}

/// Whether a drag inside the page used the event.
fn dragged(ctx: &mut Context, s: &Rc<Shared>, kind: MouseKind, x: f64, y: f64, button: MouseButton, hit: Option<NodeId>) -> bool {
    let running = s.is_dragging();
    if !running && (kind != MouseKind::Move || s.input.buttons.get() & 1 == 0) {
        return false;
    }
    let fields = mouse_fields(ctx, s, 0, 0);
    match kind {
        MouseKind::Up if button == MouseButton::Left => s.end_drag(ctx, true, &fields),
        MouseKind::Down | MouseKind::Up => return true,
        MouseKind::Move | MouseKind::Leave => {
            if !s.drag_moved(ctx, x, y, hit, &fields) {
                return false;
            }
            if running {
                return true;
            }
            // From here on the page gets drag events instead.
            if let Some(p) = s.input.capture.take().or(s.input.pressed.get()).filter(|&p| s.doc().get(p).is_some()) {
                let init = EventInit { cancelable: false, ..COMPOSED };
                fire(ctx, &s.wrap(p), "PointerEvent", "pointercancel", init, &pointer_fields(&fields, false));
            }
        }
    }
    s.input.pressed.set(None);
    if kind == MouseKind::Up {
        s.input.buttons.set(s.input.buttons.get() & !1);
    }
    s.input.page_anchor.set(None);
    s.doc_mut().set_active(None);
    true
}

/// Finds out what is under the pointer.
pub fn mouse_at(ctx: &mut Context, s: &Rc<Shared>, kind: MouseKind, x: f64, y: f64, button: MouseButton, modifiers: Modifiers) {
    if s.devtools.get().is_some_and(|d| d.mouse(ctx, s, kind, x, y)) {
        return;
    }
    s.input.inside.set(kind != MouseKind::Leave);
    let hit = if kind == MouseKind::Leave { None } else { s.hit_test(x, y) };
    mouse(ctx, s, kind, x, y, button, modifiers, hit);
}

/// Mouse input with the target already known.
#[allow(clippy::too_many_arguments)]
pub fn mouse(ctx: &mut Context, s: &Rc<Shared>, kind: MouseKind, x: f64, y: f64, button: MouseButton, modifiers: Modifiers, hit: Option<Hit>) {
    let old_pos = s.input.pos.replace((x, y));
    s.input.modifiers.set(modifiers);
    if scrollbar(s, kind, x, y, button, hit.as_ref()) {
        return;
    }
    let text = hit.as_ref().and_then(|h| h.text);
    s.input.over_text.set(text.is_some());
    let hit = if kind == MouseKind::Leave { None } else { mouse_target(s, hit.map(|h| h.node)) };
    if dragged(ctx, s, kind, x, y, button, hit) {
        return;
    }
    let captured = s.input.capture.get().filter(|&c| s.doc().get(c).is_some());
    let target = captured.or(hit);
    let (number, bit) = button_number(button);
    hover(ctx, s, target);
    let Some(id) = target.or_else(|| s.doc().document_element()).filter(|_| kind != MouseKind::Leave) else { return };
    let target = s.wrap(id);
    // Disabled controls swallow mouse events, but not pointer events.
    let disabled = {
        let doc = s.doc();
        let mut all = doc.flat_ancestors(id);
        all.any(|n| doc.element(n).is_some_and(|e| matches!(&**e.local_name(), "button" | "input" | "select" | "textarea")) && doc.is_disabled(n))
    };
    match kind {
        MouseKind::Leave => {}
        MouseKind::Move => {
            let mut f = mouse_fields(ctx, s, 0, 0);
            f.extend([("movementX", (x - old_pos.0).into()), ("movementY", (y - old_pos.1).into())]);
            let pressed = s.input.buttons.get() != 0;
            let mut p = pointer_fields(&f, pressed);
            p.push(("button", (-1).into()));
            fire(ctx, &target, "PointerEvent", "pointermove", COMPOSED, &p);
            if !disabled {
                fire(ctx, &target, "MouseEvent", "mousemove", COMPOSED, &f);
            }
            if let Some((slider, _)) = s.input.sliding.get().filter(|_| pressed) {
                slide(ctx, s, slider, x);
            }
            if let Some((control, anchor)) = s.input.selecting.get().filter(|(c, _)| pressed && s.doc().get(*c).is_some())
                && let Some(at) = s.caret_at(control, x, y)
            {
                let dir = if at < anchor { SelectionDirection::Backward } else { SelectionDirection::Forward };
                s.doc_mut().set_selection(control, anchor.min(at), anchor.max(at), dir);
                s.selection_changed(ctx, Some(control));
            }
            if let Some(anchor) = s.input.page_anchor.get().filter(|a| pressed && s.doc().get(a.0).is_some())
                && let Some(at) = s.position_at(x, y, None)
            {
                s.select(ctx, anchor, at);
            }
        }
        MouseKind::Down => {
            s.input.buttons.set(s.input.buttons.get() | bit);
            s.input.keyboard.set(false);
            let now = nw_node::events::now(ctx);
            let (lx, ly, lt, count, last_button) = s.input.last_press.get();
            let same = s.input.last_target.replace(Some(id)) == Some(id);
            let again = now - lt < 500.0 && (lx - x).abs() < 5.0 && (ly - y).abs() < 5.0 && last_button == bit && same;
            let count = if again { count + 1 } else { 1 };
            s.input.last_press.set((x, y, now, count, bit));
            s.input.pressed.set(Some(id));
            if button == MouseButton::Left {
                s.doc_mut().set_active(Some(id));
            }
            let f = mouse_fields(ctx, s, number, count);
            let compat = fire(ctx, &target, "PointerEvent", "pointerdown", COMPOSED, &pointer_fields(&f, true));
            s.hide_popovers(ctx, Some(id));
            s.input.compat.set(compat);
            let go = disabled || !compat || fire(ctx, &target, "MouseEvent", "mousedown", COMPOSED, &f);
            if go && !disabled && s.doc().get(id).is_some() {
                press_default(ctx, s, id, x, y, count, button, modifiers);
            }
            if button == MouseButton::Right && s.doc().get(id).is_some() && fire(ctx, &target, "PointerEvent", "contextmenu", COMPOSED, &f) {
                context_menu(s, id, x, y);
            }
        }
        MouseKind::Up => {
            s.input.buttons.set(s.input.buttons.get() & !bit);
            s.input.selecting.set(None);
            if let Some((slider, true)) = s.input.sliding.take()
                && s.doc().get(slider).is_some()
            {
                fire(ctx, &s.wrap(slider), "Event", "change", BUBBLE, &[]);
            }
            if button == MouseButton::Left && s.take_drag() {
                // It was only a click, which ends a selection.
                select_text(ctx, s, id, x, y, 1, Modifiers::default());
            }
            s.input.page_anchor.set(None);
            let count = s.input.last_press.get().3.max(1);
            let f = mouse_fields(ctx, s, number, count);
            fire(ctx, &target, "PointerEvent", "pointerup", COMPOSED, &pointer_fields(&f, false));
            if !disabled && s.input.compat.get() {
                fire(ctx, &target, "MouseEvent", "mouseup", COMPOSED, &f);
            }
            if s.input.buttons.get() == 0 {
                s.input.capture.set(None);
            }
            s.doc_mut().set_active(None);
            // A click goes to the nearest element that saw both press and release.
            let common = s.input.pressed.take().filter(|&p| s.doc().get(p).is_some()).and_then(|p| {
                let doc = s.doc();
                doc.get(id)?;
                doc.flat_ancestors(p).find(|&n| doc.node(n).is_element() && doc.flat_ancestors(id).any(|a| a == n))
            });
            let Some(click) = common.filter(|_| !disabled) else { return };
            let click = s.wrap(click);
            let mut p = pointer_fields(&f, false);
            p.push(("detail", count.into()));
            if button == MouseButton::Left {
                fire(ctx, &click, "PointerEvent", "click", COMPOSED, &p);
                if count == 2 {
                    fire(ctx, &click, "MouseEvent", "dblclick", COMPOSED, &f);
                }
            } else {
                fire(ctx, &click, "PointerEvent", "auxclick", COMPOSED, &p);
            }
        }
    }
}

/// `over`, `enter`, `out` and `leave` events when the element under the pointer changes.
fn hover(ctx: &mut Context, s: &Rc<Shared>, new: Option<NodeId>) {
    let old = s.doc().hovered();
    if old == new {
        return;
    }
    let chain = |id: Option<NodeId>| -> Vec<NodeId> {
        let doc = s.doc();
        id.map(|id| doc.flat_ancestors(id).filter(|&n| doc.node(n).is_element()).collect()).unwrap_or_default()
    };
    let (from, to) = (chain(old), chain(new));
    s.doc_mut().set_hovered(new);
    s.version.set(s.version.get() + 1);
    let send = |ctx: &mut Context, id: NodeId, names: (&str, &str), other: Option<NodeId>, bubbles: bool| {
        if s.doc().get(id).is_none() {
            return;
        }
        let mut f = mouse_fields(ctx, s, 0, 0);
        f.push(("relatedTarget", node_value(s, other.filter(|&o| s.doc().get(o).is_some()))));
        let init = EventInit { bubbles, cancelable: bubbles, composed: bubbles };
        let o = s.wrap(id);
        fire(ctx, &o, "PointerEvent", names.0, init, &pointer_fields(&f, false));
        fire(ctx, &o, "MouseEvent", names.1, init, &f);
    };
    if let Some(o) = old {
        send(ctx, o, ("pointerout", "mouseout"), new, true);
        for &n in from.iter().filter(|n| !to.contains(n)) {
            send(ctx, n, ("pointerleave", "mouseleave"), new, false);
        }
    }
    if let Some(n) = new {
        send(ctx, n, ("pointerover", "mouseover"), old, true);
        for &n in to.iter().rev().filter(|n| !from.contains(n)) {
            send(ctx, n, ("pointerenter", "mouseenter"), old, false);
        }
    }
}

/// Focus and caret placement after an uncanceled `mousedown`.
#[allow(clippy::too_many_arguments)]
fn press_default(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, x: f64, y: f64, count: u32, button: MouseButton, m: Modifiers) {
    let focus = {
        let doc = s.doc();
        // A press on a label must not take focus away from its control.
        let label = doc.flat_ancestors(id).find(|&n| doc.element(n).is_some_and(|e| e.is("label")));
        let delegates = |n: NodeId| doc.shadow_root(n).is_some_and(|r| doc.as_shadow(r).unwrap().options().delegates_focus);
        let own = doc.flat_ancestors(id).find(|&n| is_focusable(&doc, n) || delegates(n));
        match (own, label.and_then(|l| crate::forms::labeled_control(&doc, l))) {
            (None, Some(c)) if doc.focused() == Some(c) => Some(c),
            (own, _) => own,
        }
    };
    let focus = focus.and_then(|f| crate::shadow::focus_target(s, f));
    let text = focus.is_some_and(|f| s.doc().element(f).is_some_and(is_text_control));
    s.set_focus(ctx, focus, text);
    if let Some(f) = focus.filter(|&f| button == MouseButton::Left && is_drop_down(&s.doc(), f)) {
        open_select(s, f);
        return;
    }
    let slider = s.doc().element(id).is_some_and(|e| e.is("input") && control_type(e) == "range");
    if slider && button == MouseButton::Left && s.input.inside.get() {
        s.input.sliding.set(Some((id, false)));
        return slide(ctx, s, id, x);
    }
    if !text && button == MouseButton::Left {
        // Text of buttons cannot be selected, and pressing one keeps the selection.
        let in_control = {
            let doc = s.doc();
            doc.flat_ancestors(id).any(|n| doc.element(n).is_some_and(|e| e.is("button") || e.is("input")))
        };
        if !s.may_drag(id, x, y) && !in_control {
            select_text(ctx, s, id, x, y, count, m);
        }
        return;
    }
    let Some(control) = focus.filter(|&f| text && button == MouseButton::Left && s.doc().focused() == Some(f)) else { return };
    let value = s.value(control);
    let at = s.caret_at(control, x, y).unwrap_or(utf16_len(&value) as u32);
    let (start, end) = match count {
        2 => crate::editing::word_at(&value, at),
        c if c > 2 => crate::editing::line_at(&value, at, s.doc().element(control).is_some_and(|e| e.is("textarea"))),
        _ if m.shift => {
            let (a, b, dir) = crate::editing::selection(s, control);
            let anchor = if dir == SelectionDirection::Backward { b } else { a };
            (anchor, at)
        }
        _ => (at, at),
    };
    s.input.selecting.set(Some((control, start)));
    let dir = if end < start { SelectionDirection::Backward } else { SelectionDirection::Forward };
    s.doc_mut().set_selection(control, start.min(end), start.max(end), dir);
    s.selection_changed(ctx, Some(control));
}

/// Moves the thumb of a slider to the pointer.
fn slide(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, x: f64) {
    /// Of the thumb
    const WIDTH: f32 = 16.0;
    let Some([.., content]) = s.with_layout(|l, doc| l.quads(doc, id)) else { return };
    let (left, right) = (content[0].0, content[1].0);
    let part = ((x as f32 - left - WIDTH / 2.0) / (right - left - WIDTH).max(1.0)).clamp(0.0, 1.0) as f64;
    let rtl = s.styles.borrow().style_of(id).is_some_and(|st| st.text.direction == nw_dom::values::Direction::Rtl);
    let value = {
        let doc = s.doc();
        let Some(e) = doc.element(id) else { return };
        let get = |name: &str, or: f64| e.attr(name).and_then(|v| v.trim().parse::<f64>().ok()).unwrap_or(or);
        let (min, max) = (get("min", 0.0), get("max", 100.0));
        min + (max - min) * if rtl { 1.0 - part } else { part }
    };
    let old = s.value(id);
    let _ = s.set_value(ctx, id, value.to_string());
    if s.value(id) != old {
        s.input.sliding.set(Some((id, true)));
        s.version.set(s.version.get() + 1);
        fire(ctx, &s.wrap(id), "Event", "input", EventInit { composed: true, ..BUBBLE }, &[]);
    }
}

/// Starts selecting text of the page.
fn select_text(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, x: f64, y: f64, count: u32, m: Modifiers) {
    let host = {
        let doc = s.doc();
        doc.flat_ancestors(id).filter(|&n| crate::editing::is_editable(&doc, n)).last()
    };
    let selectable = s.styles.borrow().style_of(id).is_none_or(|st| nw_dom::get_property_value(st, "user-select") != "none");
    let Some(at) = s.position_at(x, y, host).filter(|_| selectable) else { return };
    let text = s.doc().text(at.0).map(str::to_owned).unwrap_or_default();
    let (start, end) = match count {
        2 => crate::editing::word_at(&text, at.1),
        c if c > 2 => (0, utf16_len(&text) as u32),
        _ => (at.1, at.1),
    };
    let anchor = match s.anchor() {
        Some(a) if m.shift => a,
        _ => (at.0, start),
    };
    s.input.page_anchor.set(Some(anchor));
    s.select(ctx, anchor, (at.0, end));
}

/// Dragging a scrollbar and clicking its track. Returns whether the event was used up.
fn scrollbar(s: &Rc<Shared>, kind: MouseKind, x: f64, y: f64, button: MouseButton, hit: Option<&Hit>) -> bool {
    if let Some((id, vertical, grab, per_px)) = s.input.dragging.get() {
        match kind {
            MouseKind::Move if s.doc().get(id).is_some() => {
                let to = (((if vertical { y } else { x }) - grab) * per_px) as f32;
                let now = s.with_layout(|l, doc| l.scroll_offset(doc, id));
                if vertical { s.scroll_node(id, now.0, to) } else { s.scroll_node(id, to, now.1) };
            }
            MouseKind::Up => s.input.dragging.set(None),
            _ => {}
        }
        return true;
    }
    let Some((id, b)) = hit.and_then(|h| Some((h.node, h.scrollbar?))) else { return false };
    if kind != MouseKind::Down || button != MouseButton::Left {
        return kind != MouseKind::Move;
    }
    let (now, range, view) = s.with_layout(|l, doc| (l.scroll_offset(doc, id), l.scroll_range(doc, id, true), l.client_box(doc, id)));
    let (at, range, page) = if b.vertical { (now.1, range.1, view.h) } else { (now.0, range.0, view.w) };
    if b.at < b.thumb.0 || b.at > b.thumb.1 {
        let to = if b.at < b.thumb.0 { at - page * 0.875 } else { at + page * 0.875 };
        if b.vertical { s.scroll_node(id, now.0, to) } else { s.scroll_node(id, to, now.1) };
        return true;
    }
    let free = (b.track - (b.thumb.1 - b.thumb.0)).max(1.0);
    let per_px = ((range.1 - range.0) / free) as f64;
    let along = if b.vertical { y } else { x };
    let grab = along - if per_px > 0.0 { at as f64 / per_px } else { 0.0 };
    s.input.dragging.set(Some((id, b.vertical, grab, per_px)));
    true
}

/// Scroll wheel input; positive deltas scroll down and right.
#[allow(clippy::too_many_arguments)]
pub fn wheel(ctx: &mut Context, s: &Rc<Shared>, x: f64, y: f64, dx: f64, dy: f64, modifiers: Modifiers, hit: Option<NodeId>) -> bool {
    s.input.pos.set((x, y));
    s.input.modifiers.set(modifiers);
    let Some(id) = mouse_target(s, hit).or_else(|| s.doc().document_element()) else { return false };
    let mut f = mouse_fields(ctx, s, 0, 0);
    f.extend([("deltaX", dx.into()), ("deltaY", dy.into())]);
    if !fire(ctx, &s.wrap(id), "WheelEvent", "wheel", COMPOSED, &f) {
        return true;
    }
    let (dx, dy) = if modifiers.shift && dx == 0.0 { (dy, 0.0) } else { (dx, dy) };
    s.doc().get(id).is_some() && s.scroll_chain(id, dx as f32, dy as f32)
}

// ---------------------------------------------------------------------------------------------
// Keyboard

/// Legacy `keyCode`.
fn key_code(k: &Key) -> u32 {
    let named = match k.key.as_str() {
        "Backspace" => 8,
        "Tab" => 9,
        "Enter" => 13,
        "Shift" => 16,
        "Control" => 17,
        "Alt" => 18,
        "Pause" => 19,
        "CapsLock" => 20,
        "Escape" => 27,
        "PageUp" => 33,
        "PageDown" => 34,
        "End" => 35,
        "Home" => 36,
        "ArrowLeft" => 37,
        "ArrowUp" => 38,
        "ArrowRight" => 39,
        "ArrowDown" => 40,
        "PrintScreen" => 44,
        "Insert" => 45,
        "Delete" => 46,
        "Meta" => 91,
        "ContextMenu" => 93,
        "NumLock" => 144,
        "ScrollLock" => 145,
        "Process" | "Dead" => 229,
        _ => 0,
    };
    if named != 0 {
        return named;
    }
    if let Some(n) = k.key.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        return 111 + n;
    }
    let code = |c: &str| c.bytes().next().map_or(0, |b| b.to_ascii_uppercase() as u32);
    if let Some(c) = k.code.strip_prefix("Key").or(k.code.strip_prefix("Digit")) {
        return code(c);
    }
    if let Some(n) = k.code.strip_prefix("Numpad").and_then(|n| n.parse::<u32>().ok()) {
        return 96 + n;
    }
    match k.code.as_str() {
        "Semicolon" => 186,
        "Equal" => 187,
        "Comma" => 188,
        "Minus" => 189,
        "Period" => 190,
        "Slash" => 191,
        "Backquote" => 192,
        "BracketLeft" => 219,
        "Backslash" => 220,
        "BracketRight" => 221,
        "Quote" => 222,
        "Space" => 32,
        _ if k.key.chars().count() == 1 => code(&k.key),
        _ => 0,
    }
}

/// Where key events go.
fn key_target(s: &Rc<Shared>) -> Option<(NodeId, Object)> {
    let id = {
        let doc = s.doc();
        doc.focused().or_else(|| doc.body()).or_else(|| doc.document_element())?
    };
    Some((id, s.wrap(id)))
}

/// Key input. Returns whether the page or a default action used it.
pub fn key(ctx: &mut Context, s: &Rc<Shared>, down: bool, k: &Key) -> bool {
    s.input.modifiers.set(k.modifiers);
    if down && k.key == "Escape" && s.is_dragging() {
        let fields = mouse_fields(ctx, s, 0, 0);
        s.end_drag(ctx, false, &fields);
        return true;
    }
    let Some((_, target)) = key_target(s) else { return false };
    let m = k.modifiers;
    let location = if k.code.starts_with("Numpad") {
        3
    } else if k.code.ends_with("Left") && k.key.len() > 3 && !k.key.starts_with("Arrow") {
        1
    } else if k.code.ends_with("Right") && k.key.len() > 3 && !k.key.starts_with("Arrow") {
        2
    } else {
        0
    };
    let fields = vec![
        ("view", Value::from(ctx.global())),
        ("key", js_str(&k.key)),
        ("code", js_str(&k.code)),
        ("location", location.into()),
        ("repeat", k.repeat.into()),
        ("isComposing", s.input.composing.get().into()),
        ("keyCode", key_code(k).into()),
        ("ctrlKey", m.ctrl.into()),
        ("shiftKey", m.shift.into()),
        ("altKey", m.alt.into()),
        ("metaKey", m.meta.into()),
    ];
    if !down {
        let go = fire(ctx, &target, "KeyboardEvent", "keyup", COMPOSED, &fields);
        // Space clicks on release.
        if go && k.key == " " && s.input.space_down.take().is_some_and(|b| s.doc().focused() == Some(b)) {
            let id = s.doc().focused().unwrap();
            s.doc_mut().set_active(None);
            synthetic_click(ctx, s, id);
        }
        return !go;
    }
    if !fire(ctx, &target, "KeyboardEvent", "keydown", COMPOSED, &fields) {
        return true;
    }
    let printable = k.key.chars().count() == 1;
    let typing = !m.ctrl && !m.meta && !m.alt || m.ctrl && m.alt;
    if k.silent && printable && typing && key_target(s).is_some_and(|(id, _)| types_into(s, id)) {
        return false;
    }
    if (printable && !k.silent || k.key == "Enter") && typing {
        let code = if k.key == "Enter" { 13 } else { k.key.chars().next().unwrap() as u32 };
        let mut press = fields.clone();
        press.extend([("charCode", code.into()), ("keyCode", code.into())]);
        let Some((_, target)) = key_target(s) else { return true };
        if !fire(ctx, &target, "KeyboardEvent", "keypress", COMPOSED, &press) {
            return true;
        }
    }
    key_default(ctx, s, k)
}

/// Whether typed characters end up in this element.
fn types_into(s: &Shared, id: NodeId) -> bool {
    let doc = s.doc();
    doc.element(id).is_some_and(is_text_control) || crate::editing::is_editable(&doc, id)
}

fn key_default(ctx: &mut Context, s: &Rc<Shared>, k: &Key) -> bool {
    let m = k.modifiers;
    if k.key == "Tab" && !m.ctrl && !m.alt && !m.meta {
        s.move_focus(ctx, m.shift);
        return true;
    }
    if k.key == "Escape" {
        if s.close_top_popover(ctx) {
            return true;
        }
        let Some(d) = s.modal() else { return false };
        s.request_close(ctx, d, None);
        return true;
    }
    let focused = s.doc().focused();
    if let Some(id) = focused {
        let (name, ty) = {
            let doc = s.doc();
            let e = doc.element(id).unwrap();
            (e.local_name().to_string(), control_type(e))
        };
        if types_into(s, id) {
            if crate::editing::key(ctx, s, id, k) {
                return true;
            }
            if k.key == "Enter" && name == "input" {
                s.commit_change(ctx);
                implicit_submit(ctx, s, id);
                return true;
            }
        } else if k.key == "Enter" && !m.ctrl && !m.alt {
            match (name.as_str(), ty) {
                ("input", "checkbox" | "radio" | "range" | "color" | "file") => implicit_submit(ctx, s, id),
                ("button" | "a" | "summary" | "input", _) => synthetic_click(ctx, s, id),
                _ => return false,
            }
            return true;
        } else if is_drop_down(&s.doc(), id) && (k.key == " " || m.alt && k.key == "ArrowDown") {
            open_select(s, id);
            return true;
        } else if k.key == " " && (matches!(name.as_str(), "button" | "summary") || name == "input" && ty != "range") {
            s.input.space_down.set(Some(id));
            s.doc_mut().set_active(Some(id));
            return true;
        } else if let Some(step) = arrow(&k.key) {
            if ty == "radio" {
                return move_radio(ctx, s, id, step);
            }
            if name == "select" && !m.alt {
                return move_option(ctx, s, id, step);
            }
            if ty == "range" {
                // Up increases a range, unlike in lists.
                let up = matches!(k.key.as_str(), "ArrowRight" | "ArrowUp");
                return step_by_user(ctx, s, id, if up { 1.0 } else { -1.0 });
            }
        }
    }
    s.scroll_key(focused, k)
}
fn arrow(key: &str) -> Option<i64> {
    match key {
        "ArrowLeft" | "ArrowUp" => Some(-1),
        "ArrowRight" | "ArrowDown" => Some(1),
        _ => None,
    }
}

/// `input` and `change` after the user changed a control in one step.
pub fn user_changed(ctx: &mut Context, s: &Rc<Shared>, id: NodeId) {
    s.version.set(s.version.get() + 1);
    let o = s.wrap(id);
    fire(ctx, &o, "Event", "input", EventInit { composed: true, ..BUBBLE }, &[]);
    fire(ctx, &o, "Event", "change", BUBBLE, &[]);
}

fn move_radio(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, step: i64) -> bool {
    let next = {
        let doc = s.doc();
        let group: Vec<_> = doc.radio_group(id).into_iter().filter(|&r| !doc.is_disabled(r)).collect();
        let Some(i) = group.iter().position(|&r| r == id) else { return false };
        group[(i as i64 + step).rem_euclid(group.len() as i64) as usize]
    };
    if next != id {
        s.input.keyboard.set(true);
        s.set_focus(ctx, Some(next), true);
        synthetic_click(ctx, s, next);
    }
    true
}
fn move_option(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, step: i64) -> bool {
    let options: Vec<_> = {
        let doc = s.doc();
        doc.options(id).into_iter().filter(|&o| !doc.is_disabled(o)).collect()
    };
    let current = s.doc().selected_option(id).and_then(|c| options.iter().position(|&o| o == c));
    let next = current.map_or(0, |i| (i as i64 + step).clamp(0, options.len() as i64 - 1) as usize);
    if current != Some(next) && !options.is_empty() {
        s.select_option(ctx, id, options[next]);
    }
    true
}
impl Shared {
    /// The user picked an option, for example from the shell's drop-down.
    pub fn select_option(self: &Rc<Self>, ctx: &mut Context, select: NodeId, option: NodeId) {
        let index = self.doc().options(select).iter().position(|&o| o == option);
        self.select_index(select, index);
        user_changed(ctx, self, select);
    }
}

/// `stepUp`/`stepDown` by `n` steps. Returns whether the value changed.
pub fn step_number(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, n: f64) -> bool {
    let old = s.value(id);
    let new = {
        let doc = s.doc();
        let e = doc.element(id).unwrap();
        let get = |name: &str| e.attr(name).and_then(|v| v.trim().parse::<f64>().ok());
        let range = control_type(e) == "range";
        let step = get("step").filter(|s| *s > 0.0).unwrap_or(1.0);
        let min = get("min").or(range.then_some(0.0));
        let max = get("max").or(range.then_some(100.0));
        let base = min.unwrap_or(0.0);
        let v = old.parse::<f64>().unwrap_or(0.0);
        let k = (v - base) / step;
        // From between two steps, go to the next one.
        let k = if (k - k.round()).abs() < 1e-9 { k.round() + n } else if n > 0.0 { k.floor() + n } else { k.ceil() + n };
        let mut v = base + k * step;
        if let Some(m) = max.filter(|&m| v > m) {
            v = base + ((m - base) / step).floor() * step;
        }
        if let Some(m) = min {
            v = v.max(m);
        }
        nw_js::convert::number_to_string((v * 1e9).round() / 1e9)
    };
    let _ = s.set_value(ctx, id, new.clone());
    new != old
}
pub fn step_by_user(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, n: f64) -> bool {
    if step_number(ctx, s, id, n) {
        user_changed(ctx, s, id);
    }
    true
}

/// Enter in a form field: clicks the default button, or submits forms with a single field.
fn implicit_submit(ctx: &mut Context, s: &Rc<Shared>, id: NodeId) {
    let Some(form) = s.doc().get(id).and_then(|_| s.doc().form_owner(id)) else { return };
    let (button, fields) = {
        let doc = s.doc();
        let all = crate::forms::controls(&doc, form);
        let submit = |&&c: &&NodeId| doc.element(c).is_some_and(|e| (e.is("button") || e.is("input")) && matches!(control_type(e), "submit" | "image"));
        let field = |&&c: &&NodeId| doc.element(c).is_some_and(|e| e.is("input") && is_text_control(e));
        (all.iter().find(submit).copied(), all.iter().filter(field).count())
    };
    match button {
        Some(b) if s.doc().is_disabled(b) => {}
        Some(b) => synthetic_click(ctx, s, b),
        None if fields <= 1 => crate::forms::request_submit(ctx, s, form, None),
        None => {}
    }
}

/// Text from an input method or another source without key events.
pub fn text(ctx: &mut Context, s: &Rc<Shared>, text: &str) {
    let focused = s.doc().focused();
    if let Some(id) = focused {
        crate::editing::insert(ctx, s, id, text, "insertText");
    }
}
pub fn composition(ctx: &mut Context, s: &Rc<Shared>, kind: Composition, data: &str) {
    let Some((id, target)) = key_target(s) else { return };
    let ty = match kind {
        Composition::Start => "compositionstart",
        Composition::Update => "compositionupdate",
        Composition::End => "compositionend",
    };
    let event = |ctx: &mut Context| fire(ctx, &target, "CompositionEvent", ty, CANCELABLE, &[("data", js_str(data))]);
    if kind != Composition::End {
        s.input.composing.set(true);
        event(ctx);
    }
    if kind == Composition::Start {
        s.input.composed.set(0);
    } else {
        s.input.composed.set(crate::editing::compose(ctx, s, id, data, s.input.composed.get()));
    }
    if kind == Composition::End {
        s.input.composing.set(false);
        s.input.composed.set(0);
        event(ctx);
    }
}

// ---------------------------------------------------------------------------------------------
// Things the shell shows

/// Tells the shell about a right click the page left to it.
fn context_menu(s: &Rc<Shared>, id: NodeId, x: f64, y: f64) {
    let control = {
        let doc = s.doc();
        doc.flat_ancestors(id).find(|&n| doc.element(n).is_some_and(is_text_control))
    };
    let selection_text = crate::editing::selected_text(s, control.unwrap_or(id));
    let doc = s.doc();
    let host = doc.flat_ancestors(id).filter(|&n| crate::editing::is_editable(&doc, n)).last();
    let is_editable = control.map_or(host.is_some(), |c| crate::editing::is_mutable(&doc, c));
    let can_copy = !selection_text.is_empty();
    let (can_undo, can_redo) = control.or(host).filter(|_| is_editable).map_or((false, false), |id| s.edit_steps(id));
    let link = doc.flat_ancestors(id).find_map(|n| {
        let e = doc.element(n).filter(|e| e.is("a") || e.is("area"))?;
        Some((s.resolve_url(e.attr("href")?.trim()), crate::html::inner_text(&doc, n, None)))
    });
    let e = doc.element(id);
    let media_type = ["image", "video", "audio", "canvas"].into_iter().find(|t| e.is_some_and(|e| e.is(if *t == "image" { "img" } else { t })));
    let src = e.filter(|_| media_type.is_some()).and_then(|e| e.attr("src"));
    let (link_url, link_text) = link.unwrap_or_default();
    let target = crate::page::MenuTarget {
        link_url,
        link_text,
        src_url: src.map(|u| s.resolve_url(u.trim())).unwrap_or_default(),
        media_type: media_type.unwrap_or("none"),
        selection_text,
        is_editable,
        can_undo,
        can_redo,
        can_cut: can_copy && is_editable,
        can_copy,
        can_paste: is_editable,
        can_select_all: true,
    };
    s.hooks.emit(crate::page::Event::EditMenu { x, y, can_copy, can_edit: is_editable, target: target.into() });
}

/// Asks for the drop-down of a `<select>`.
fn open_select(s: &Rc<Shared>, id: NodeId) {
    let rect = s.with_layout(|l, doc| l.bounding_rect(doc, id));
    let doc = s.doc();
    let options = doc.options(id);
    let selected = doc.selected_option(id).and_then(|o| options.iter().position(|&x| x == o));
    let options = options
        .iter()
        .map(|&o| {
            let e = doc.element(o).unwrap();
            let text = doc.text_content(o);
            let label = e.attr("label").filter(|l| !l.is_empty()).unwrap_or(&text);
            let group = doc.parent_element(o).and_then(|p| doc.element(p)).filter(|p| p.is("optgroup"));
            crate::page::SelectOption {
                label: label.split_ascii_whitespace().collect::<Vec<_>>().join(" "),
                enabled: !doc.is_disabled(o),
                group: group.and_then(|g| g.attr("label")).map(str::to_owned),
            }
        })
        .collect();
    s.hooks.emit(crate::page::Event::Select { select: id, rect, options, selected });
}
/// Whether the control shows a drop-down rather than a list.
fn is_drop_down(doc: &Document, id: NodeId) -> bool {
    doc.element(id).is_some_and(|e| {
        let size = e.attr("size").and_then(crate::reflect::parse_int).unwrap_or(0);
        e.is("select") && !e.has_attr("multiple") && size <= 1
    })
}

impl State {
    pub fn clear(&self) {
        self.committed.take();
    }
}
