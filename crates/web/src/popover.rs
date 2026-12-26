//! `popover`: elements shown above the page. At most one chain of nested `auto` popovers is open;
//! a press outside or Escape closes it.

use crate::bind::*;
use crate::shared::*;
use nw_dom::{ElementState, NodeId};
use nw_js::{Args, Context, Object, Value};
use nw_node::events::{EventInit, fire};
use std::rc::Rc;

/// Attributes of buttons that refer to an element, in the order of `Extra::refers`.
const REFERENCES: [&str; 2] = ["popovertarget", "commandfor"];
const POPOVER_TARGET: usize = 0;
const COMMAND_FOR: usize = 1;

/// An open popover.
#[derive(Clone, Copy)]
pub struct Popover {
    id: NodeId,
    auto: bool,
    /// The button that opened it, which belongs to it like a descendant.
    invoker: Option<NodeId>,
    /// What had focus before.
    back: Option<NodeId>,
}

#[derive(Clone, Copy, PartialEq)]
enum Want {
    Show,
    Hide,
    Toggle,
}

fn kind(s: &Shared, id: NodeId) -> Option<&'static str> {
    Some(match s.attr(id, "popover")?.to_ascii_lowercase().as_str() {
        "" | "auto" => "auto",
        "hint" => "hint",
        _ => "manual",
    })
}

fn toggle_event(ctx: &mut Context, o: &Object, name: &str, old: bool, new: bool) -> bool {
    let state = |open: bool| js_str(if open { "open" } else { "closed" });
    let init = EventInit { cancelable: new && name == "beforetoggle", ..Default::default() };
    fire(ctx, o, "ToggleEvent", name, init, &[("oldState", state(old)), ("newState", state(new))])
}

impl Shared {
    fn is_popover_open(&self, id: NodeId) -> bool {
        self.doc().element(id).is_some_and(|e| e.state().contains(ElementState::POPOVER_OPEN))
    }
    /// Fires `beforetoggle` at a popover or dialog. Returns whether it may open.
    pub fn before_toggle(self: &Rc<Self>, ctx: &mut Context, id: NodeId, open: bool) -> bool {
        toggle_event(ctx, &self.wrap(id), "beforetoggle", !open, open)
    }
    /// Fires `toggle` soon, once for everything that happens until then.
    pub fn toggled(self: &Rc<Self>, ctx: &mut Context, id: NodeId, open: bool) {
        let o = self.wrap(id);
        let Some(h) = o.host::<NodeHost>() else { return };
        let before = h.extra().toggling;
        h.extra().toggling = Some((before.map_or(!open, |b| b.0), open));
        if before.is_some() {
            return;
        }
        let o = o.clone();
        nw_node::event_loop::EventLoop::of(ctx).add_timer(std::time::Duration::ZERO, false, move |ctx| {
            let states = o.host::<NodeHost>().and_then(|h| h.extra().toggling.take());
            if let Some((old, new)) = states {
                toggle_event(ctx, &o, "toggle", old, new);
            }
            Ok(())
        });
    }

    fn show_popover(self: &Rc<Self>, ctx: &mut Context, id: NodeId, invoker: Option<NodeId>) -> bool {
        if !self.before_toggle(ctx, id, true) {
            return false;
        }
        let ready = |s: &Self| kind(s, id).filter(|_| s.doc().is_connected(id) && !s.is_popover_open(id));
        let Some(k) = ready(self) else { return false };
        let auto = k != "manual";
        if auto {
            self.hide_popovers(ctx, invoker.or(Some(id)));
            if ready(self).is_none() {
                return false;
            }
        }
        let back = self.doc().focused();
        self.doc_mut().set_state(id, ElementState::POPOVER_OPEN, true);
        self.popovers.borrow_mut().push(Popover { id, auto, invoker, back });
        self.touch(ctx);
        let target = {
            let all = self.doc().flat_descendants(id);
            std::iter::once(id).chain(all).find(|&n| self.attr(n, "autofocus").is_some() && self.can_focus(n))
        };
        if target.is_some() {
            self.set_focus(ctx, target, false);
        }
        self.toggled(ctx, id, true);
        true
    }
    fn hide_popover(self: &Rc<Self>, ctx: &mut Context, id: NodeId, focus_back: bool) {
        // Popovers opened from this one close first.
        let auto = self.popovers.borrow().iter().any(|p| p.id == id && p.auto);
        if auto {
            self.hide_popovers(ctx, Some(id));
        }
        self.before_toggle(ctx, id, false);
        let at = self.popovers.borrow().iter().position(|p| p.id == id);
        let Some(at) = at else { return };
        let p = self.popovers.borrow_mut().remove(at);
        self.doc_mut().set_state(id, ElementState::POPOVER_OPEN, false);
        self.touch(ctx);
        let back = {
            let doc = self.doc();
            let inside = doc.focused().is_some_and(|f| doc.composed_ancestors(f).any(|n| n == id));
            p.back.filter(|&b| focus_back && inside && doc.get(b).is_some() && doc.is_connected(b))
        };
        if back.is_some() {
            self.set_focus(ctx, back, false);
        }
        self.toggled(ctx, id, false);
    }
    /// Closes the `auto` popovers that `inside` does not belong to.
    pub fn hide_popovers(self: &Rc<Self>, ctx: &mut Context, inside: Option<NodeId>) {
        let open: Vec<Popover> = self.popovers.borrow().iter().filter(|p| p.auto).copied().collect();
        let mut keep = 0;
        let mut at = inside;
        while let Some(n) = at {
            let doc = self.doc();
            let within = |p: &Popover| doc.get(n).is_some() && (doc.contains(p.id, n) || p.invoker.is_some_and(|i| doc.get(i).is_some() && doc.contains(i, n)));
            let Some(i) = open.iter().rposition(within) else { break };
            keep = keep.max(i + 1);
            // The popover may itself have been opened from another.
            at = open[i].invoker.filter(|&v| v != n && i > 0);
            if at.is_none() || i == 0 {
                break;
            }
        }
        for p in open[keep..].iter().rev() {
            if self.is_popover_open(p.id) {
                self.hide_popover(ctx, p.id, false);
            }
        }
    }
    /// Escape. Returns whether there was something to close.
    pub fn close_top_popover(self: &Rc<Self>, ctx: &mut Context) -> bool {
        let top = self.popovers.borrow().iter().rev().find(|p| p.auto).map(|p| p.id);
        if let Some(id) = top {
            self.hide_popover(ctx, id, true);
        }
        top.is_some()
    }
    /// Removed popovers close without events.
    pub fn forget_popovers(&self) {
        if self.popovers.borrow().is_empty() {
            return;
        }
        let gone = |s: &Self, id| s.doc().get(id).is_none() || !s.doc().is_connected(id);
        let closed: Vec<NodeId> = self.popovers.borrow().iter().map(|p| p.id).filter(|&id| gone(self, id)).collect();
        self.popovers.borrow_mut().retain(|p| !closed.contains(&p.id));
        for id in closed {
            if self.doc().get(id).is_some() {
                self.doc_mut().set_state(id, ElementState::POPOVER_OPEN, false);
            }
        }
    }

    /// Click on a button with `commandfor` or `popovertarget`. Returns whether it had one.
    pub fn invoke_target(self: &Rc<Self>, ctx: &mut Context, button: NodeId) -> bool {
        if let Some(target) = self.referred(button, COMMAND_FOR) {
            let command = self.attr(button, "command").unwrap_or_default();
            self.run_command(ctx, button, target, &command);
            return true;
        }
        let Some(target) = self.popover_target(button) else { return false };
        let want = match self.attr(button, "popovertargetaction").unwrap_or_default().to_ascii_lowercase().as_str() {
            "show" => Want::Show,
            "hide" => Want::Hide,
            _ => Want::Toggle,
        };
        match self.is_popover_open(target) {
            true if want != Want::Show => self.hide_popover(ctx, target, true),
            false if want != Want::Hide => drop(self.show_popover(ctx, target, Some(button))),
            _ => {}
        }
        true
    }
    fn popover_target(&self, button: NodeId) -> Option<NodeId> {
        self.referred(button, POPOVER_TARGET).filter(|&t| self.doc().attr(t, "popover").is_some())
    }
    /// The element that an attribute with an id refers to. One that a script set directly leaves
    /// the attribute empty.
    fn referred(&self, button: NodeId, attribute: usize) -> Option<NodeId> {
        let name = self.attr(button, REFERENCES[attribute])?;
        if !name.is_empty() {
            return self.doc().element_by_id_near(button, &name);
        }
        let set = self.existing(button)?.host::<NodeHost>()?.extra().refers[attribute].clone()?;
        Some(set.host::<NodeHost>()?.id).filter(|&t| self.doc().is_connected(t))
    }
    fn run_command(self: &Rc<Self>, ctx: &mut Context, button: NodeId, target: NodeId, command: &str) {
        let known = command.to_ascii_lowercase();
        let (popover, dialog) = (kind(self, target).is_some(), self.doc().element(target).is_some_and(|e| e.is("dialog")));
        let fits = match known.as_str() {
            "show-popover" | "hide-popover" | "toggle-popover" => popover,
            "show-modal" | "close" | "request-close" => dialog,
            _ => known.starts_with("--"),
        };
        if !fits {
            return;
        }
        let (source, on) = (self.wrap(button), self.wrap(target));
        let init = EventInit { cancelable: true, ..Default::default() };
        if !fire(ctx, &on, "CommandEvent", "command", init, &[("command", js_str(command)), ("source", source.into())]) {
            return;
        }
        let open = self.is_popover_open(target);
        match known.as_str() {
            "show-popover" | "toggle-popover" if !open => drop(self.show_popover(ctx, target, Some(button))),
            "hide-popover" | "toggle-popover" if open => self.hide_popover(ctx, target, true),
            "show-modal" | "close" | "request-close" => {
                let is_open = self.attr(target, "open").is_some();
                let method = match known.as_str() {
                    "show-modal" => "showModal",
                    "close" => "close",
                    _ => "requestClose",
                };
                if is_open == (method == "showModal") {
                    return;
                }
                if let Err(e) = ctx.invoke(&on.into(), method, &[]) {
                    nw_node::event_loop::report_uncaught(ctx, &e);
                }
            }
            _ => {}
        }
    }
}

/// The three methods. `want` is what to do; returns whether the popover is open afterwards.
fn run(ctx: &mut Context, this: &Value, want: Want, source: Option<NodeId>) -> nw_js::JsResult<bool> {
    let h = this_element(ctx, this)?;
    if kind(&h.s, h.id).is_none() {
        return Err(exception(ctx, "NotSupportedError", "Not supported on elements that do not have a valid value for the 'popover' attribute."));
    }
    let open = h.s.is_popover_open(h.id);
    if !open && want != Want::Hide {
        if !h.s.doc().is_connected(h.id) {
            return Err(exception(ctx, "InvalidStateError", "Invalid on disconnected popover elements."));
        }
        return Ok(h.s.show_popover(ctx, h.id, source));
    }
    if open && want != Want::Show {
        h.s.hide_popover(ctx, h.id, true);
    }
    Ok(h.s.is_popover_open(h.id))
}
fn source(ctx: &mut Context, options: &Value) -> nw_js::JsResult<Option<NodeId>> {
    Ok(node_of(&opt(ctx, options, "source")?).map(|h| h.id))
}

/// Members of `HTMLElement`.
pub fn define(ctx: &mut Context, proto: &Object) {
    methods(
        ctx,
        proto,
        &[
            ("showPopover", 0, |ctx, this, args| {
                let from = source(ctx, args.at(0))?;
                run(ctx, this, Want::Show, from)?;
                Ok(U)
            }),
            ("hidePopover", 0, |ctx, this, _| {
                run(ctx, this, Want::Hide, None)?;
                Ok(U)
            }),
            ("togglePopover", 0, |ctx, this, args| {
                let v = args.at(0);
                let from = source(ctx, v)?;
                let force = if v.as_object().is_some() { opt(ctx, v, "force")? } else { v.clone() };
                let want = if force.is_undefined() {
                    Want::Toggle
                } else if force.truthy() {
                    Want::Show
                } else {
                    Want::Hide
                };
                Ok(run(ctx, this, want, from)?.into())
            }),
        ],
    );
    accessors(
        ctx,
        proto,
        &[("popover", |ctx, this, _| {
            let h = this_element(ctx, this)?;
            Ok(kind(&h.s, h.id).map_or(Value::Null, js_str))
        }, |ctx, this, args| {
            let h = this_element(ctx, this)?;
            let v = if args.at(0).is_nullish() { None } else { Some(string(ctx, args.at(0))?) };
            h.s.set_attr(ctx, h.id, "popover", v.as_deref());
            Ok(U)
        })],
    );
}
fn reference(ctx: &mut Context, this: &Value, attribute: usize) -> R {
    let h = this_element(ctx, this)?;
    let found = h.s.referred(h.id, attribute);
    Ok(found.map_or(Value::Null, |t| h.s.wrap(t).into()))
}
fn set_reference(ctx: &mut Context, this: &Value, args: &[Value], attribute: usize) -> R {
    let h = this_element(ctx, this)?;
    let to = args.at(0).as_object().filter(|_| node_of(args.at(0)).is_some());
    if to.is_none() && !args.at(0).is_nullish() {
        return Err(ctx.type_error("Failed to convert value to 'Element'."));
    }
    h.s.set_attr(ctx, h.id, REFERENCES[attribute], to.map(|_| ""));
    let old = std::mem::replace(&mut h.extra().refers[attribute], to.cloned());
    drop(old);
    Ok(U)
}
/// Members of buttons and inputs.
pub fn define_invoker(ctx: &mut Context, proto: &Object) {
    crate::reflect::define(ctx, proto, "e:popoverTargetAction~toggle|toggle|toggle,show,hide");
    crate::reflect::define(ctx, proto, "s:command");
    accessors(
        ctx,
        proto,
        &[
            ("popoverTargetElement", |ctx, this, _| reference(ctx, this, POPOVER_TARGET), |ctx, this, args| set_reference(ctx, this, args, POPOVER_TARGET)),
            ("commandForElement", |ctx, this, _| reference(ctx, this, COMMAND_FOR), |ctx, this, args| set_reference(ctx, this, args, COMMAND_FOR)),
        ],
    );
}
