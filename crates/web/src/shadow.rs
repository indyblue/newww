//! Shadow DOM as scripts see it: `attachShadow`, `ShadowRoot`, slots and `attachInternals`.

use crate::bind::*;
use crate::shared::*;
use nw_dom::{Document, ElementState, NodeId, ShadowOptions};
use nw_js::{Args, Context, JsResult, Object, Value};
use nw_node::events::{EventInit, fire};
use std::rc::Rc;

/// The node, or the host around it that `seen_from` may know about.
pub fn retarget(doc: &Document, mut id: NodeId, seen_from: NodeId) -> NodeId {
    while let Some(root) = doc.containing_shadow(id) {
        if doc.composed_ancestors(seen_from).any(|n| n == root) {
            break;
        }
        id = doc.as_shadow(root).unwrap().host();
    }
    id
}
/// Whether `composedPath()` tells a listener at `from` about a node: not from inside closed trees.
pub fn is_visible(doc: &Document, id: NodeId, from: NodeId) -> bool {
    let mut id = id;
    while let Some(root) = doc.containing_shadow(id) {
        if doc.composed_ancestors(from).any(|n| n == root) {
            return true;
        }
        let s = doc.as_shadow(root).unwrap();
        if s.options().closed {
            return false;
        }
        id = s.host();
    }
    true
}

/// `focus()` on a host may mean something inside.
pub fn focus_target(s: &Shared, id: NodeId) -> Option<NodeId> {
    let inside: Vec<NodeId> = {
        let doc = s.doc();
        match doc.shadow_root(id).and_then(|r| doc.as_shadow(r)) {
            Some(r) if r.options().delegates_focus => match doc.focused() {
                // Something in there has it already.
                Some(f) if doc.composed_ancestors(f).skip(1).any(|n| n == id) => vec![f],
                _ => doc.flat_descendants(id),
            },
            _ => vec![id],
        }
    };
    inside.into_iter().find(|&n| s.can_focus(n))
}

/// Queue `slotchange` events after DOM changes.
pub fn queue_slot_changes(s: &Rc<Shared>, ctx: &mut Context) {
    if !s.doc().has_slot_changes() || s.slots_queued.replace(true) {
        return;
    }
    let s = s.clone();
    ctx.enqueue_job(move |ctx| {
        s.slots_queued.set(false);
        let slots = s.doc_mut().take_slot_changes();
        for id in slots {
            if s.doc().get(id).is_some() {
                fire(ctx, &s.wrap(id), "Event", "slotchange", EventInit { bubbles: true, ..Default::default() }, &[]);
            }
        }
        Ok(())
    });
}

fn attach(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let init = args.at(0);
    let mode = opt(ctx, init, "mode")?;
    let mode = if mode.is_undefined() { String::new() } else { string(ctx, &mode)? };
    if mode != "open" && mode != "closed" {
        return Err(ctx.type_error("Failed to execute 'attachShadow' on 'Element': mode must be \"open\" or \"closed\"."));
    }
    let assignment = opt(ctx, init, "slotAssignment")?;
    let options = ShadowOptions {
        closed: mode == "closed",
        delegates_focus: opt_bool(ctx, init, "delegatesFocus")?,
        manual: !assignment.is_undefined() && string(ctx, &assignment)? == "manual",
        clonable: opt_bool(ctx, init, "clonable")?,
        serializable: opt_bool(ctx, init, "serializable")?,
    };
    // A declarative root of the same mode is taken over, once.
    let declared = {
        let doc = h.s.doc();
        let same = |r: &NodeId| doc.as_shadow(*r).is_some_and(|x| x.options().closed == options.closed);
        doc.shadow_root(h.id).filter(|r| same(r) && !h.extra().shadow_attached)
    };
    let root = match declared {
        Some(r) => {
            h.s.set_text_content(ctx, r, "");
            Some(r)
        }
        None => h.s.doc_mut().attach_shadow(h.id, options),
    };
    let Some(root) = root else {
        return Err(exception(ctx, "NotSupportedError", "This element does not support attachShadow, or is a shadow host already."));
    };
    h.extra().shadow_attached = true;
    h.s.touch(ctx);
    Ok(h.s.wrap(root).into())
}

/// The tree inside a built-in element, which pages do not see.
pub fn internal(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, args.at(0))?;
    let options = ShadowOptions { closed: true, ..Default::default() };
    let root = h.s.doc_mut().attach_internal_shadow(h.id, options);
    h.s.touch(ctx);
    Ok(node_value(&h.s, root))
}

/// Open shadow roots only.
fn shadow_root(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let open = {
        let doc = h.s.doc();
        doc.shadow_root(h.id).filter(|&r| !doc.as_shadow(r).unwrap().options().closed)
    };
    Ok(node_value(&h.s, open))
}
fn assigned_slot(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let slot = {
        let doc = h.s.doc();
        doc.assigned_slot(h.id).filter(|&s| !doc.as_shadow(doc.root_of(s)).unwrap().options().closed)
    };
    Ok(node_value(&h.s, slot))
}

fn assigned(ctx: &mut Context, this: &Value, args: &[Value], elements: bool) -> R {
    let h = this_element(ctx, this)?;
    let flatten = opt_bool(ctx, args.at(0), "flatten")?;
    let nodes = {
        let doc = h.s.doc();
        fn flat(doc: &Document, slot: NodeId, out: &mut Vec<NodeId>) {
            let mut nodes = doc.assigned_nodes(slot);
            if nodes.is_empty() {
                nodes = doc.children(slot).filter(|&n| doc.node(n).is_element() || doc.node(n).is_text()).collect();
            }
            for n in nodes {
                let slot = doc.element(n).is_some_and(|e| e.is("slot")) && doc.containing_shadow(n).is_some();
                if slot { flat(doc, n, out) } else { out.push(n) }
            }
        }
        let mut nodes = Vec::new();
        if !flatten {
            nodes = doc.assigned_nodes(h.id);
        } else if doc.containing_shadow(h.id).is_some() {
            flat(&doc, h.id, &mut nodes);
        }
        nodes.retain(|&n| !elements || doc.node(n).is_element());
        nodes
    };
    let list = nodes.into_iter().map(|n| h.s.wrap(n).into()).collect();
    Ok(ctx.new_array(list).into())
}

fn this_root<'a>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a NodeHost> {
    let h = this_node(ctx, v)?;
    if h.s.doc().as_shadow(h.id).is_none() {
        return Err(ctx.type_error("Illegal invocation"));
    }
    Ok(h)
}
fn option(ctx: &mut Context, this: &Value, f: fn(ShadowOptions) -> Value) -> R {
    let h = this_root(ctx, this)?;
    let o = h.s.doc().as_shadow(h.id).unwrap().options();
    Ok(f(o))
}
/// `activeElement` of a document or shadow root.
pub fn active_element(s: &Rc<Shared>, root: NodeId) -> Option<NodeId> {
    let doc = s.doc();
    let f = retarget(&doc, doc.focused()?, root);
    (doc.root_of(f) == root).then_some(f)
}

/// `adoptedStyleSheets`, a list that notices changes.
pub fn adopted(ctx: &mut Context, h: &NodeHost, this: &Value) -> R {
    let known = h.extra().sheet.clone();
    if let Some(o) = known {
        return Ok(o.into());
    }
    let list = h.extra().style.clone().unwrap_or_else(|| ctx.new_array(vec![]));
    let part = crate::script::part(ctx, "shadow")?;
    let v = ctx.invoke(&part.into(), "observed", &[this.clone(), list.into()])?;
    h.extra().sheet = v.as_object().cloned();
    Ok(v)
}
pub fn set_adopted(ctx: &mut Context, h: &NodeHost, v: &Value) -> R {
    let list = ctx.iterate_to_vec(v)?;
    crate::cssom::adopt(ctx, &h.s, h.id, &list)?;
    let mut e = h.extra();
    e.style = Some(ctx.new_array(list));
    e.sheet = None;
    Ok(U)
}

fn set_html_unsafe(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let html = string(ctx, args.at(0))?;
    h.s.set_html(ctx, h.id, &html, true);
    Ok(U)
}
/// Shadow roots are left out unless they are listed, or are `serializable` and those are asked for.
fn get_html(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let all = opt_bool(ctx, args.at(0), "serializableShadowRoots")?;
    let listed = opt(ctx, args.at(0), "shadowRoots")?;
    let listed = if listed.is_undefined() { vec![] } else { ctx.iterate_to_vec(&listed)? };
    let listed: Vec<_> = listed.iter().filter_map(node_of).filter(|n| Rc::ptr_eq(&n.s, &h.s)).map(|n| n.id).collect();
    let doc = h.s.doc();
    let shown = |id| listed.contains(&id) || all && doc.as_shadow(id).is_some_and(|r| r.options().serializable);
    Ok(js_str(&doc.html_with_shadows(h.id, &shown)))
}

/// What `js/shadow.js` cannot do itself.
pub const NATIVE: Methods = &[
    ("adopt", 2, |ctx, _, args| {
        let h = this_node(ctx, args.at(0))?;
        let list = ctx.list_from_array_like(args.at(1))?;
        crate::cssom::adopt(ctx, &h.s, h.id, &list)?;
        Ok(U)
    }),
    // Prepares a custom element for its internals: whether it takes part in forms, or nothing
    // if it cannot have any.
    ("internals", 1, |ctx, _, args| {
        let h = this_element(ctx, args.at(0))?;
        let known = h.extra().custom.clone();
        let def = known.or_else(|| h.s.custom.find(h.s.doc().element(h.id)?)).filter(|d| d.is_autonomous());
        Ok(def.map_or(U, |d| d.form_associated.into()))
    }),
    ("shadow", 1, |ctx, _, args| {
        let h = this_element(ctx, args.at(0))?;
        let root = h.s.doc().shadow_root(h.id);
        Ok(node_value(&h.s, root))
    }),
    // (element, [name or null, value, …] or null)
    ("formValue", 2, |ctx, _, args| {
        let h = this_element(ctx, args.at(0))?;
        let mut out = Vec::new();
        if !args.at(1).is_null() {
            let list = ctx.list_from_array_like(args.at(1))?;
            for pair in list.as_chunks::<2>().0 {
                let name = if pair[0].is_null() { None } else { Some(string(ctx, &pair[0])?) };
                out.push((name, string(ctx, &pair[1])?));
            }
        }
        h.extra().form_value = out;
        Ok(U)
    }),
    ("validity", 2, |ctx, _, args| {
        let h = this_element(ctx, args.at(0))?;
        let message = str_arg(ctx, args, 1)?;
        h.extra().validity_message = message;
        Ok(U)
    }),
    ("customState", 3, |ctx, _, args| {
        let h = this_element(ctx, args.at(0))?;
        let name = str_arg(ctx, args, 1)?;
        h.s.doc_mut().set_custom_state(h.id, &name, args.at(2).truthy());
        h.s.restyle_soon();
        Ok(U)
    }),
];

/// Calls `formDisabledCallback` and the like on a custom element that takes part in forms.
pub fn form_callback(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, name: &str, args: &[Value]) {
    let control = s.doc().element(id).is_some_and(|e| e.state().contains(ElementState::FORM_CONTROL));
    let Some(o) = s.existing(id).filter(|_| control) else { return };
    if let Ok(Some(f)) = ctx.get_method(&(&o).into(), name)
        && let Err(e) = ctx.call(&f.into(), &o.into(), args)
    {
        nw_node::event_loop::report_uncaught(ctx, &e);
    }
}

/// Tells a custom element which form it belongs to and whether it is disabled, if that changed.
pub fn update_form_state(ctx: &mut Context, s: &Rc<Shared>, id: NodeId) {
    let Some(o) = s.doc().get(id).and_then(|_| s.existing(id)) else { return };
    let control = s.doc().element(id).is_some_and(|e| e.state().contains(ElementState::FORM_CONTROL));
    let Some(h) = o.host::<NodeHost>().filter(|_| control) else { return };
    let now = (s.doc().form_owner(id), s.doc().is_disabled(id));
    let was = std::mem::replace(&mut h.extra().form_state, now);
    if was.0 != now.0 {
        form_callback(ctx, s, id, "formAssociatedCallback", &[node_value(s, now.0)]);
    }
    if was.1 != now.1 {
        form_callback(ctx, s, id, "formDisabledCallback", &[now.1.into()]);
    }
}

pub fn setup(ctx: &mut Context, s: &Rc<Shared>, element: &Object) {
    let fragment = s.proto("DocumentFragment");
    let Ok(Value::Object(ctor)) = ctx.get(&fragment, nw_js::K::constructor) else { return };
    let root = class(ctx, "ShadowRoot", Some((&ctor, &fragment)), 0, illegal);
    let p = &root.1;
    getters(
        ctx,
        p,
        &[
            ("mode", |ctx, this, _| option(ctx, this, |o| js_str(if o.closed { "closed" } else { "open" }))),
            ("delegatesFocus", |ctx, this, _| option(ctx, this, |o| o.delegates_focus.into())),
            ("slotAssignment", |ctx, this, _| option(ctx, this, |o| js_str(if o.manual { "manual" } else { "named" }))),
            ("clonable", |ctx, this, _| option(ctx, this, |o| o.clonable.into())),
            ("serializable", |ctx, this, _| option(ctx, this, |o| o.serializable.into())),
            ("host", |ctx, this, _| {
                let h = this_root(ctx, this)?;
                let host = h.s.doc().as_shadow(h.id).unwrap().host();
                Ok(h.s.wrap(host).into())
            }),
            ("activeElement", |ctx, this, _| {
                let h = this_root(ctx, this)?;
                let found = active_element(&h.s, h.id);
                Ok(node_value(&h.s, found))
            }),
            ("styleSheets", |ctx, this, _| {
                let h = this_root(ctx, this)?;
                crate::cssom::sheets(ctx, &h.s, h.id)
            }),
            ("fullscreenElement", |_, _, _| Ok(Value::Null)),
            ("pointerLockElement", |_, _, _| Ok(Value::Null)),
        ],
    );
    accessors(
        ctx,
        p,
        &[
            ("innerHTML", get_html, |ctx, this, args| {
                let h = this_root(ctx, this)?;
                let html = string_or_empty(ctx, args.at(0))?;
                h.s.set_inner_html(ctx, h.id, &html);
                Ok(U)
            }),
            (
                "adoptedStyleSheets",
                |ctx, this, _| {
                    let h = this_root(ctx, this)?;
                    adopted(ctx, h, this)
                },
                |ctx, this, args| {
                    let h = this_root(ctx, this)?;
                    set_adopted(ctx, h, args.at(0))
                },
            ),
        ],
    );
    methods(ctx, p, &[("setHTMLUnsafe", 1, set_html_unsafe), ("getHTML", 0, get_html), ("getSelection", 0, |ctx, _, _| {
        let g = ctx.global();
        ctx.invoke(&g.into(), "getSelection", &[])
    })]);
    crate::view::from_point_mixin(ctx, p);
    nw_node::events::define_handlers(ctx, p, &["slotchange"]);
    s.classes.borrow_mut().insert("ShadowRoot", root.1);

    getters(ctx, element, &[("shadowRoot", shadow_root), ("assignedSlot", assigned_slot)]);
    methods(ctx, element, &[("attachShadow", 1, attach), ("setHTMLUnsafe", 1, set_html_unsafe), ("getHTML", 0, get_html)]);
    getters(ctx, &s.proto("Text"), &[("assignedSlot", assigned_slot)]);
    methods(
        ctx,
        &s.proto("HTMLSlotElement"),
        &[
            ("assignedNodes", 0, |ctx, this, args| assigned(ctx, this, args, false)),
            ("assignedElements", 0, |ctx, this, args| assigned(ctx, this, args, true)),
            ("assign", 0, |ctx, this, args| {
                let h = this_element(ctx, this)?;
                let mut nodes = Vec::new();
                for a in args {
                    nodes.push(this_node(ctx, a)?.id);
                }
                h.s.doc_mut().assign_slot(h.id, nodes);
                h.s.touch(ctx);
                Ok(U)
            }),
        ],
    );
    crate::script::members(ctx, &s.proto("HTMLElement"), "shadow", "attachInternals", "");
}
