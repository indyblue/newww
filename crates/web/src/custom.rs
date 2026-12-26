//! Custom elements, and what happens when nodes enter or leave the document.

use crate::bind::*;
use crate::shared::*;
use nw_dom::{ElementState, NodeId, QualName};
use nw_js::{Args, Context, JsResult, K, Object, Value};
use rustc_hash::FxHashMap;
use std::cell::RefCell;
use std::rc::Rc;

/// A `customElements.define()` call.
pub struct Definition {
    name: String,
    ctor: Object,
    observed: Vec<String>,
    pub form_associated: bool,
    connected: Option<Object>,
    disconnected: Option<Object>,
    attribute_changed: Option<Object>,
}

#[derive(Default)]
pub struct Registry {
    by_name: RefCell<FxHashMap<String, Rc<Definition>>>,
    /// Elements being upgraded, innermost last; `HTMLElement()` returns them.
    upgrading: RefCell<Vec<NodeId>>,
    waiting: RefCell<FxHashMap<String, Object>>,
}

impl Registry {
    pub fn clear(&self) {
        self.by_name.take();
        self.waiting.take();
    }
    fn is_empty(&self) -> bool {
        self.by_name.borrow().is_empty()
    }
    pub fn get(&self, name: &str) -> Option<Rc<Definition>> {
        self.by_name.borrow().get(name).cloned()
    }
}

/// `new HTMLElement()`, only valid as `super()` of a registered class.
pub fn construct_element(ctx: &mut Context, _: &[Value], nt: Option<&Object>) -> R {
    let s = shared(ctx);
    let def = nt.and_then(|nt| s.custom.by_name.borrow().values().find(|d| d.ctor == *nt).cloned());
    let (Some(def), Some(nt)) = (def, nt) else { return illegal(ctx, &[], None) };
    let proto = ctor_proto(ctx, Some(nt))?;
    let upgrading = s.custom.upgrading.borrow_mut().pop();
    let o = match upgrading {
        Some(id) => {
            let o = s.wrap(id);
            ctx.set_proto(&o, Some(proto))?;
            o
        }
        None => {
            let id = s.doc_mut().create_element(&def.name);
            s.wrap_with(id, proto, false)
        }
    };
    if let Some(h) = o.host::<NodeHost>() {
        s.doc_mut().set_state(h.id, ElementState::DEFINED, true);
        if def.form_associated {
            s.doc_mut().set_state(h.id, ElementState::FORM_CONTROL, true);
        }
        h.extra().custom = Some(def);
    }
    Ok(o.into())
}

fn callback(ctx: &mut Context, f: &Option<Object>, this: &Object, args: &[Value]) {
    if let Some(f) = f
        && let Err(e) = ctx.call(&f.into(), &this.into(), args)
    {
        nw_node::event_loop::report_uncaught(ctx, &e);
    }
}

impl Shared {
    /// Creates an element, running its class constructor if it is a custom one.
    pub fn create_element(self: &Rc<Self>, ctx: &mut Context, name: QualName) -> Object {
        if name.ns == nw_dom::ns!(html)
            && name.local.contains('-')
            && let Some(def) = self.custom.get(&name.local)
        {
            match ctx.construct(&def.ctor, &[], None) {
                Ok(Value::Object(o)) if o.host::<NodeHost>().is_some() => return o,
                Ok(_) => {}
                Err(e) => nw_node::event_loop::report_uncaught(ctx, &e),
            }
        }
        let id = self.doc_mut().create_element_ns(name);
        self.wrap(id)
    }

    fn custom_of(&self, id: NodeId) -> Option<(Object, Rc<Definition>)> {
        let o = self.existing(id)?;
        let def = o.host::<NodeHost>()?.extra.borrow().as_ref()?.custom.clone()?;
        Some((o, def))
    }

    fn upgrade(self: &Rc<Self>, ctx: &mut Context, id: NodeId) {
        let def = {
            let doc = self.doc();
            let Some(e) = doc.element(id) else { return };
            if !e.is_html() || !e.local_name().contains('-') {
                return;
            }
            self.custom.get(e.local_name())
        };
        let Some(def) = def else { return };
        if self.custom_of(id).is_some() {
            return;
        }
        let depth = self.custom.upgrading.borrow().len();
        self.custom.upgrading.borrow_mut().push(id);
        let r = ctx.construct(&def.ctor, &[], None);
        self.custom.upgrading.borrow_mut().truncate(depth);
        if let Err(e) = r {
            self.doc_mut().set_state(id, ElementState::DEFINED, false);
            nw_node::event_loop::report_uncaught(ctx, &e);
            return;
        }
        let o = self.wrap(id);
        let attrs: Vec<_> = self.doc().element(id).unwrap().attributes().to_vec();
        for a in attrs.iter().filter(|a| def.observed.iter().any(|o| **o == *a.name.local)) {
            callback(ctx, &def.attribute_changed, &o, &[js_str(&a.name.local), Value::Null, js_str(&a.value), Value::Null]);
        }
        if self.doc().is_connected(id) {
            callback(ctx, &def.connected, &o, &[]);
        }
    }

    /// Upgrades custom elements in new, not yet inserted nodes.
    pub fn upgrade_tree(self: &Rc<Self>, ctx: &mut Context, root: NodeId) {
        if self.custom.is_empty() {
            return;
        }
        let all: Vec<_> = std::iter::once(root).chain(self.doc().composed_descendants(root)).collect();
        for id in all {
            if self.doc().get(id).is_some() {
                self.upgrade(ctx, id);
            }
        }
    }

    /// Runs after nodes were inserted.
    pub fn inserted(self: &Rc<Self>, ctx: &mut Context, nodes: &[NodeId]) {
        let mut scripts = Vec::new();
        let mut customs = Vec::new();
        {
            let doc = self.doc();
            let custom = !self.custom.is_empty();
            for &root in nodes.iter().filter(|&&n| doc.is_connected(n)) {
                for id in std::iter::once(root).chain(doc.composed_descendants(root)) {
                    if let Some(e) = doc.element(id) {
                        if ["script", "img", "link", "style", "iframe", "audio", "video", "source"].iter().any(|t| e.is(t)) {
                            scripts.push(id);
                        } else if custom && e.local_name().contains('-') {
                            customs.push(id);
                        }
                    }
                }
            }
        }
        for id in customs {
            match self.custom_of(id) {
                Some((o, def)) => callback(ctx, &def.connected, &o, &[]),
                None => self.upgrade(ctx, id),
            }
            let form = self.doc().get(id).and_then(|_| self.doc().form_owner(id));
            if form.is_some() {
                crate::shadow::form_callback(ctx, self, id, "formAssociatedCallback", &[node_value(self, form)]);
            }
        }
        for id in scripts {
            self.resource_inserted(ctx, id);
        }
    }

    /// Runs after nodes were removed.
    pub fn removed(self: &Rc<Self>, ctx: &mut Context, nodes: &[NodeId]) {
        self.forget_popovers();
        self.frames_removed();
        if self.custom.is_empty() {
            return;
        }
        for &root in nodes {
            let all: Vec<_> = std::iter::once(root).chain(self.doc().composed_descendants(root)).collect();
            for id in all {
                if let Some((o, def)) = self.custom_of(id) {
                    callback(ctx, &def.disconnected, &o, &[]);
                }
            }
        }
    }

    pub fn attribute_changed(self: &Rc<Self>, ctx: &mut Context, id: NodeId, name: &QualName, old: Option<&str>, new: Option<&str>) {
        if !self.custom.is_empty()
            && let Some((o, def)) = self.custom_of(id)
            && def.observed.iter().any(|a| **a == *name.local)
        {
            let v = |v: Option<&str>| v.map_or(Value::Null, js_str);
            callback(ctx, &def.attribute_changed, &o, &[js_str(&name.local), v(old), v(new), Value::Null]);
        }
        if &*name.local == "disabled" && !self.custom.is_empty() {
            let inside = if self.doc().element(id).is_some_and(|e| e.is("fieldset")) { crate::forms::controls(&self.doc(), id) } else { vec![] };
            for c in std::iter::once(id).chain(inside) {
                let disabled = self.doc().get(c).is_some() && self.doc().is_disabled(c);
                crate::shadow::form_callback(ctx, self, c, "formDisabledCallback", &[disabled.into()]);
            }
        }
        if name.ns.is_empty() {
            if name.local.starts_with("on") {
                self.handler_attribute(ctx, id, &name.local, new);
            } else if matches!(&*name.local, "src" | "srcset" | "sizes" | "loading" | "media" | "type" | "srcdoc" | "controls" | "loop") {
                let tag = self.doc().element(id).map(|e| e.local_name().to_string()).unwrap_or_default();
                match &*tag {
                    "img" => self.image_changed(ctx, id),
                    "source" => self.picture_changed(ctx, id),
                    "audio" | "video" if matches!(&*name.local, "src" | "controls" | "loop") => {
                        self.player_changed(ctx, id, Some(&name.local));
                    }
                    "iframe" if matches!(&*name.local, "src" | "srcdoc") => self.frame_changed(id),
                    _ if &*name.local == "src" && new.is_some() => self.resource_inserted(ctx, id),
                    _ => {}
                }
            }
        }
    }
}

fn define(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let s = shared(ctx);
    let name = str_arg(ctx, args, 0)?;
    let Some(ctor) = args.at(1).as_object().filter(|o| o.is_constructor()).cloned() else {
        return Err(ctx.type_error("The second argument must be a constructor"));
    };
    let valid = name.contains('-') && name.starts_with(|c: char| c.is_ascii_lowercase()) && !name.contains(|c: char| c.is_ascii_uppercase());
    if !valid || crate::element::invalid_name(&name) {
        return Err(exception(ctx, "SyntaxError", &format!("\"{name}\" is not a valid custom element name")));
    }
    if s.custom.by_name.borrow().values().any(|d| d.name == name || d.ctor == ctor) {
        return Err(exception(ctx, "NotSupportedError", &format!("\"{name}\" or its constructor has already been used with this registry")));
    }
    let Value::Object(proto) = ctx.get(&ctor, K::prototype)? else {
        return Err(ctx.type_error("The constructor has no prototype object"));
    };
    let method = |ctx: &mut Context, name: &str| ctx.get_method(&(&proto).into(), name);
    let connected = method(ctx, "connectedCallback")?;
    let disconnected = method(ctx, "disconnectedCallback")?;
    let attribute_changed = method(ctx, "attributeChangedCallback")?;
    let mut observed = Vec::new();
    if attribute_changed.is_some() {
        let list = ctx.get(&ctor, "observedAttributes")?;
        if !list.is_undefined() {
            for v in ctx.iterate_to_vec(&list)? {
                observed.push(string(ctx, &v)?);
            }
        }
    }
    let form_associated = ctx.get(&ctor, "formAssociated")?.truthy();
    let def = Definition { name: name.clone(), ctor: ctor.clone(), observed, form_associated, connected, disconnected, attribute_changed };
    s.custom.by_name.borrow_mut().insert(name.clone(), Rc::new(def));
    let existing: Vec<_> = {
        let doc = s.doc();
        doc.composed_descendants(doc.root()).filter(|&n| doc.element(n).is_some_and(|e| e.is(&name))).collect()
    };
    for id in existing {
        if s.doc().get(id).is_some() {
            s.upgrade(ctx, id);
        }
    }
    let waiting = s.custom.waiting.borrow_mut().remove(&name);
    if let Some(p) = waiting {
        ctx.resolve_promise(&p, ctor.into());
    }
    Ok(U)
}
fn get(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let name = str_arg(ctx, args, 0)?;
    Ok(shared(ctx).custom.get(&name).map(|d| d.ctor.clone()).into())
}
fn get_name(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let s = shared(ctx);
    let found = s.custom.by_name.borrow().values().find(|d| args.at(0).as_object() == Some(&d.ctor)).map(|d| js_str(&d.name));
    Ok(found.unwrap_or(Value::Null))
}
fn when_defined(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let name = str_arg(ctx, args, 0)?;
    let s = shared(ctx);
    if let Some(p) = s.custom.waiting.borrow().get(&name) {
        return Ok(p.into());
    }
    let p = ctx.new_promise();
    match s.custom.get(&name) {
        Some(d) => ctx.resolve_promise(&p, (&d.ctor).into()),
        None => {
            s.custom.waiting.borrow_mut().insert(name, p.clone());
        }
    }
    Ok(p.into())
}
fn upgrade(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let id = node_arg(ctx, args, 0)?;
    shared(ctx).upgrade_tree(ctx, id);
    Ok(U)
}

pub fn setup(ctx: &mut Context) -> JsResult<()> {
    let registry = class(ctx, "CustomElementRegistry", None, 0, illegal);
    methods(
        ctx,
        &registry.1,
        &[("define", 2, define), ("get", 1, get), ("getName", 1, get_name), ("whenDefined", 1, when_defined), ("upgrade", 1, upgrade)],
    );
    let o = ctx.new_object_with_proto(Some(registry.1));
    ctx.def(&ctx.global(), "customElements", o, nw_js::ALL);
    Ok(())
}
