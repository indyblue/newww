//! Custom elements, and what happens when nodes enter or leave the document.

use crate::bind::*;
use crate::shared::*;
use nw_dom::{Document, ElementState, NodeId, NodeKind, QualName};
use nw_js::{Args, Context, JsResult, K, Object, Value};
use rustc_hash::FxHashMap;
use std::cell::RefCell;
use std::rc::Rc;

/// A `customElements.define()` call.
pub struct Definition {
    name: String,
    /// Tag name; another than the name for `<button is="name">`.
    tag: String,
    ctor: Object,
    observed: Vec<String>,
    pub form_associated: bool,
    connected: Option<Object>,
    disconnected: Option<Object>,
    attribute_changed: Option<Object>,
    moved: Option<Object>,
}

impl Definition {
    /// Whether this is for tags of its own.
    pub fn is_autonomous(&self) -> bool {
        self.tag == self.name
    }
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
    fn get(&self, name: &str) -> Option<Rc<Definition>> {
        self.by_name.borrow().get(name).cloned()
    }
    /// The definition for an HTML element.
    pub fn find(&self, e: &nw_dom::Element) -> Option<Rc<Definition>> {
        if !e.is_html() || self.is_empty() {
            return None;
        }
        self.get(e.attr("is").unwrap_or(e.local_name())).filter(|d| *d.tag == **e.local_name())
    }
}

/// `new HTMLElement()` and the like, only valid as `super()` of a registered class.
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
            let id = s.doc_mut().create_element(&def.tag);
            if !def.is_autonomous() {
                s.doc_mut().set_attribute(id, "is", &def.name);
            }
            let collection = s.proto_of(id).1;
            s.wrap_with(id, proto, collection)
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

/// Whether a node is in some document, not only that of the page.
fn in_document(doc: &Document, id: NodeId) -> bool {
    doc.composed_ancestors(id).last().is_some_and(|n| matches!(doc.node(n).kind, NodeKind::Document))
}
impl Shared {
    /// Creates an element, running its class constructor if it is a custom one. `is` names a class for an ordinary tag.
    pub fn create_element(self: &Rc<Self>, ctx: &mut Context, name: QualName, is: Option<&str>) -> Object {
        let id = self.doc_mut().create_element_ns(name);
        if let Some(is) = is {
            self.doc_mut().set_attribute(id, "is", is);
        }
        let def = self.doc().element(id).and_then(|e| self.custom.find(e));
        if let Some(def) = def {
            match ctx.construct(&def.ctor, &[], None) {
                Ok(Value::Object(o)) if o.host::<NodeHost>().is_some() => return o,
                Ok(_) => {}
                Err(e) => nw_node::event_loop::report_uncaught(ctx, &e),
            }
        }
        self.wrap(id)
    }

    fn connected(&self, ctx: &mut Context, o: &Object, def: &Definition) {
        o.host::<NodeHost>().expect("a node").extra().custom_connected = true;
        callback(ctx, &def.connected, o, &[]);
    }
    fn disconnected(&self, ctx: &mut Context, o: &Object, def: &Definition) {
        if std::mem::take(&mut o.host::<NodeHost>().expect("a node").extra().custom_connected) {
            callback(ctx, &def.disconnected, o, &[]);
        }
    }
    fn custom_of(&self, id: NodeId) -> Option<(Object, Rc<Definition>)> {
        let o = self.existing(id)?;
        let def = o.host::<NodeHost>()?.extra.borrow().as_ref()?.custom.clone()?;
        Some((o, def))
    }

    fn upgrade(self: &Rc<Self>, ctx: &mut Context, id: NodeId) {
        let def = self.doc().element(id).and_then(|e| self.custom.find(e));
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
            self.connected(ctx, &o, &def);
        }
        crate::shadow::update_form_state(ctx, self, id);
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
        let all: Vec<_> = {
            let doc = self.doc();
            let roots = nodes.iter().copied().filter(|&n| doc.is_connected(n) || !self.custom.is_empty() && in_document(&doc, n));
            roots.flat_map(|root| std::iter::once(root).chain(doc.composed_descendants(root))).collect()
        };
        self.elements_inserted(ctx, &all, true);
    }
    /// The page's parser takes care of scripts itself.
    pub fn elements_inserted(self: &Rc<Self>, ctx: &mut Context, nodes: &[NodeId], scripts: bool) {
        let mut resources = Vec::new();
        let mut customs = Vec::new();
        {
            let doc = self.doc();
            let custom = !self.custom.is_empty();
            for (id, e) in nodes.iter().filter_map(|&n| Some((n, doc.element(n)?))) {
                let is_resource = scripts && e.is("script") || ["img", "link", "style", "iframe", "audio", "video", "source"].iter().any(|t| e.is(t));
                if is_resource && doc.is_connected(id) {
                    resources.push(id);
                }
                if custom && (e.local_name().contains('-') || e.has_attr("is")) {
                    customs.push(id);
                }
            }
        }
        for id in resources {
            self.resource_inserted(ctx, id);
        }
        // A script may have taken some away.
        customs.retain(|&id| self.doc().get(id).is_some_and(|_| in_document(&self.doc(), id)));
        for id in customs {
            match self.custom_of(id) {
                Some((o, def)) => self.connected(ctx, &o, &def),
                None if self.doc().is_connected(id) => self.upgrade(ctx, id),
                None => {}
            }
            crate::shadow::update_form_state(ctx, self, id);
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
                    self.disconnected(ctx, &o, &def);
                    crate::shadow::update_form_state(ctx, self, id);
                }
            }
        }
    }

    /// Runs after `moveBefore()`. Classes that do not know about it see their elements leave and come back.
    pub fn moved(self: &Rc<Self>, ctx: &mut Context, node: NodeId) {
        if self.custom.is_empty() || !self.doc().is_connected(node) {
            return;
        }
        let all: Vec<_> = std::iter::once(node).chain(self.doc().composed_descendants(node)).collect();
        for id in all {
            let Some((o, def)) = self.custom_of(id) else { continue };
            if def.moved.is_some() {
                callback(ctx, &def.moved, &o, &[]);
            } else {
                self.disconnected(ctx, &o, &def);
                self.connected(ctx, &o, &def);
            }
            crate::shadow::update_form_state(ctx, self, id);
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
        if matches!(&*name.local, "disabled" | "form") && !self.custom.is_empty() {
            let inside = if self.doc().element(id).is_some_and(|e| e.is("fieldset")) { crate::forms::controls(&self.doc(), id) } else { vec![] };
            for c in std::iter::once(id).chain(inside) {
                crate::shadow::update_form_state(ctx, self, c);
            }
        }
        if name.ns.is_empty() {
            if name.local.starts_with("on") {
                self.handler_attribute(ctx, id, &name.local, new);
            } else if &*name.local == "open" && old.is_some() != new.is_some() && self.doc().element(id).is_some_and(|e| e.is("details")) {
                self.toggled(ctx, id, new.is_some());
                if new.is_some() {
                    self.close_other_details(ctx, id);
                }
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

impl Shared {
    /// Only one `<details>` of a name is open at a time.
    fn close_other_details(self: &Rc<Self>, ctx: &mut Context, id: NodeId) {
        let others: Vec<_> = {
            let doc = self.doc();
            let Some(name) = doc.attr(id, "name").filter(|n| !n.is_empty()) else { return };
            let same = |&n: &NodeId| n != id && doc.element(n).is_some_and(|e| e.is("details") && e.has_attr("open") && e.attr("name") == Some(name));
            doc.descendants(doc.root_of(id)).filter(same).collect()
        };
        for n in others {
            self.set_attr(ctx, n, "open", None);
        }
    }
}

fn is_custom_name(name: &str) -> bool {
    const TAKEN: [&str; 8] = [
        "annotation-xml", "color-profile", "font-face", "font-face-src", "font-face-uri", "font-face-format", "font-face-name", "missing-glyph",
    ];
    name.contains('-')
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && !name.contains(|c: char| c.is_ascii_uppercase())
        && crate::element::is_element_name(name)
        && !TAKEN.contains(&name)
}
fn define(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let s = shared(ctx);
    let name = str_arg(ctx, args, 0)?;
    let Some(ctor) = args.at(1).as_object().filter(|o| o.is_constructor()).cloned() else {
        return Err(ctx.type_error("The second argument must be a constructor"));
    };
    if !is_custom_name(&name) {
        return Err(exception(ctx, "SyntaxError", &format!("\"{name}\" is not a valid custom element name")));
    }
    let extends = opt(ctx, args.at(2), "extends")?;
    let tag = if extends.is_undefined() { name.clone() } else { string(ctx, &extends)? };
    if tag != name && (is_custom_name(&tag) || !s.html_tags.borrow().contains_key(&nw_dom::LocalName::from(tag.as_str()))) {
        return Err(exception(ctx, "NotSupportedError", &format!("\"{tag}\" is not an element that can be extended")));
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
    let moved = method(ctx, "connectedMoveCallback")?;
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
    let def = Definition { name: name.clone(), tag, ctor: ctor.clone(), observed, form_associated, connected, disconnected, attribute_changed, moved };
    s.custom.by_name.borrow_mut().insert(name.clone(), Rc::new(def));
    let existing: Vec<_> = {
        let doc = s.doc();
        let is_one = |n: &NodeId| doc.element(*n).and_then(|e| s.custom.find(e)).is_some_and(|d| d.name == name);
        doc.composed_descendants(doc.root()).filter(is_one).collect()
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
    if !is_custom_name(&name) {
        let p = ctx.new_promise();
        let e = exception(ctx, "SyntaxError", &format!("\"{name}\" is not a valid custom element name"));
        ctx.reject_promise(&p, e);
        return Ok(p.into());
    }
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
