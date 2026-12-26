//! `Element`: attributes, class lists, data sets and HTML text.

use crate::bind::*;
use crate::collection::{self, Query};
use crate::node::*;
use crate::shared::*;
use nw_dom::html::qualified;
use nw_dom::{Document, LocalName, Namespace, NodeId, Prefix, QualName, ns};
use nw_js::heap::Tracer;
use nw_js::{ALL, Args, CONFIGURABLE, Context, ENUMERABLE, Exotic, Host, JsResult, Object, Prop, PropKey, Value};
use std::cell::RefCell;
use std::rc::Rc;

pub fn invalid_name(name: &str) -> bool {
    name.is_empty() || name.contains(|c: char| c.is_ascii_whitespace() || matches!(c, '>' | '/' | '\0' | '='))
}

/// Whether `createElement()` accepts a name. What a parser can produce goes, and what XML allows.
pub fn is_element_name(name: &str) -> bool {
    let Some(first) = name.chars().next() else { return false };
    if first.is_ascii_alphabetic() {
        return !name.contains(|c: char| c.is_ascii_whitespace() || matches!(c, '\0' | '/' | '>'));
    }
    let any = |c: char| matches!(c, ':' | '_') || !c.is_ascii();
    any(first) && name.chars().all(|c| any(c) || c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
}

/// Name as matched against attributes: lower case on HTML elements.
fn attr_name(h: &NodeHost, name: String) -> String {
    let lower = name.contains(|c: char| c.is_ascii_uppercase()) && h.s.doc().element(h.id).is_some_and(|e| e.is_html()) && !h.s.in_xml(h.id);
    if lower { name.to_ascii_lowercase() } else { name }
}

/// Attribute by qualified name.
fn find<'a>(doc: &'a Document, id: NodeId, name: &str) -> Option<&'a nw_dom::Attribute> {
    let matches = |a: &&nw_dom::Attribute| if a.name.ns.is_empty() { *a.name.local == *name } else { qualified(&a.name) == name };
    doc.element(id)?.attributes().iter().find(matches)
}

impl Shared {
    /// Sets or removes (`None`) an attribute with the usual side effects.
    pub fn set_attr_ns(self: &Rc<Self>, ctx: &mut Context, id: NodeId, name: QualName, value: Option<&str>) {
        let old = {
            let doc = self.doc();
            let Some(e) = doc.element(id) else { return };
            e.attributes().iter().find(|a| a.name.ns == name.ns && a.name.local == name.local).map(|a| a.value.clone())
        };
        if old.is_none() && value.is_none() {
            return;
        }
        match value {
            Some(v) => self.doc_mut().set_attribute_ns(id, name.clone(), v),
            None => {
                self.detach_attr(id, &name);
                self.doc_mut().remove_attribute_ns(id, &name);
            }
        }
        self.touch(ctx);
        if matches!(&*name.local, "width" | "height") && self.doc().element(id).is_some_and(|e| e.is("canvas")) {
            self.canvas_resized(id);
        }
        self.attribute_changed(ctx, id, &name, old.as_deref(), value);
    }
    pub fn set_attr(self: &Rc<Self>, ctx: &mut Context, id: NodeId, name: &str, value: Option<&str>) {
        self.set_attr_ns(ctx, id, QualName::new(None, ns!(), LocalName::from(name)), value);
    }
    pub fn attr(&self, id: NodeId, name: &str) -> Option<String> {
        self.doc().attr(id, name).map(str::to_owned)
    }

    pub fn set_inner_html(self: &Rc<Self>, ctx: &mut Context, id: NodeId, html: &str) {
        self.set_html(ctx, id, html, false);
    }
    /// `shadows` allows declarative shadow roots.
    pub fn set_html(self: &Rc<Self>, ctx: &mut Context, id: NodeId, html: &str, shadows: bool) {
        let target = self.doc().element(id).and_then(|e| e.template_content()).unwrap_or(id);
        let old: Vec<_> = self.doc().children(target).collect();
        self.set_owner(&old, self.owner_document(id));
        let f = self.doc_mut().parse_fragment_with(id, html, true, shadows);
        self.doc_mut().replace_children(target, Some(f));
        self.parsed(ctx, target);
        self.touch(ctx);
        self.removed(ctx, &old);
        let new: Vec<_> = self.doc().children(target).collect();
        self.inserted(ctx, &new);
    }
}

fn get_attribute(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let name = str_arg(ctx, args, 0)?;
    let name = attr_name(h, name);
    Ok(find(&h.s.doc(), h.id, &name).map_or(Value::Null, |a| js_str(&a.value)))
}
fn has_attribute(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let name = str_arg(ctx, args, 0)?;
    let name = attr_name(h, name);
    Ok(find(&h.s.doc(), h.id, &name).is_some().into())
}
/// The full name of an existing attribute, or a new one without namespace.
fn resolve(h: &NodeHost, name: String) -> QualName {
    let name = attr_name(h, name);
    find(&h.s.doc(), h.id, &name).map_or_else(|| QualName::new(None, ns!(), LocalName::from(name.as_str())), |a| a.name.clone())
}
fn set_attribute(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    need(ctx, args, 2)?;
    let name = string(ctx, &args[0])?;
    if invalid_name(&name) {
        return Err(exception(ctx, "InvalidCharacterError", &format!("'{name}' is not a valid attribute name.")));
    }
    let value = string(ctx, &args[1])?;
    let name = resolve(h, name);
    h.s.set_attr_ns(ctx, h.id, name, Some(&value));
    Ok(U)
}
fn remove_attribute(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let name = str_arg(ctx, args, 0)?;
    let name = resolve(h, name);
    h.s.set_attr_ns(ctx, h.id, name, None);
    Ok(U)
}
fn toggle_attribute(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let name = str_arg(ctx, args, 0)?;
    if invalid_name(&name) {
        return Err(exception(ctx, "InvalidCharacterError", &format!("'{name}' is not a valid attribute name.")));
    }
    let name = resolve(h, name);
    let has = find(&h.s.doc(), h.id, &qualified(&name)).is_some();
    let on = if args.at(1).is_undefined() { !has } else { args[1].truthy() };
    if on != has {
        h.s.set_attr_ns(ctx, h.id, name, on.then_some(""));
    }
    Ok(on.into())
}

/// Namespace argument: null and "" mean none.
pub fn ns_arg(ctx: &mut Context, v: &Value) -> JsResult<Namespace> {
    if v.is_nullish() { Ok(ns!()) } else { Ok(Namespace::from(string(ctx, v)?)) }
}
/// `prefix:local` in a namespace, with the checks of "validate and extract".
pub fn qual_name(ctx: &mut Context, ns: Namespace, name: &str, valid: fn(&str) -> bool) -> JsResult<QualName> {
    let (prefix, local) = match name.split_once(':') {
        Some((p, l)) => (Some(Prefix::from(p)), l),
        None => (None, name),
    };
    let bad = |p: &str| p.is_empty() || p.contains(|c: char| c.is_ascii_whitespace() || matches!(c, '\0' | '/' | '>'));
    if !valid(local) || prefix.as_deref().is_some_and(bad) {
        return Err(exception(ctx, "InvalidCharacterError", &format!("'{name}' is not a valid name.")));
    }
    let bad_xmlns = (name == "xmlns" || prefix.as_deref() == Some("xmlns")) != (ns == ns!(xmlns));
    if prefix.is_some() && ns.is_empty() || prefix.as_deref() == Some("xml") && ns != ns!(xml) || bad_xmlns {
        return Err(exception(ctx, "NamespaceError", &format!("'{name}' does not fit the namespace '{ns}'.")));
    }
    Ok(QualName::new(prefix, ns, LocalName::from(local)))
}
fn ns_attr<'a>(doc: &'a Document, id: NodeId, ns: &Namespace, local: &str) -> Option<&'a nw_dom::Attribute> {
    doc.element(id)?.attributes().iter().find(|a| a.name.ns == *ns && *a.name.local == *local)
}
fn get_attribute_ns(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let (ns, name) = (ns_arg(ctx, args.at(0))?, str_arg(ctx, args, 1)?);
    Ok(ns_attr(&h.s.doc(), h.id, &ns, &name).map_or(Value::Null, |a| js_str(&a.value)))
}
fn has_attribute_ns(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let (ns, name) = (ns_arg(ctx, args.at(0))?, str_arg(ctx, args, 1)?);
    Ok(ns_attr(&h.s.doc(), h.id, &ns, &name).is_some().into())
}
fn set_attribute_ns(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let (ns, name, value) = (ns_arg(ctx, args.at(0))?, str_arg(ctx, args, 1)?, str_arg(ctx, args, 2)?);
    let name = qual_name(ctx, ns, &name, |n| !invalid_name(n))?;
    h.s.set_attr_ns(ctx, h.id, name, Some(&value));
    Ok(U)
}
fn remove_attribute_ns(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let (ns, name) = (ns_arg(ctx, args.at(0))?, str_arg(ctx, args, 1)?);
    h.s.set_attr_ns(ctx, h.id, QualName::new(None, ns, LocalName::from(name)), None);
    Ok(U)
}
fn attribute_names(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let names = h.s.doc().element(h.id).unwrap().attributes().iter().map(|a| js_str(&qualified(&a.name))).collect();
    Ok(ctx.new_array(names).into())
}

// ---------------------------------------------------------------------------------------------
// Attr and NamedNodeMap

/// An attribute object. Reads through to the element while attached.
struct Attr {
    s: Rc<Shared>,
    name: QualName,
    owner: RefCell<Option<Object>>,
    value: RefCell<String>,
}
impl Host for Attr {
    fn trace(&self, t: &mut Tracer) {
        self.owner.borrow().iter().for_each(|o| t.object(o));
    }
    fn clear(&self) {
        drop(self.owner.take());
    }
}
impl Attr {
    fn owner_id(&self) -> Option<NodeId> {
        self.owner.borrow().as_ref()?.host::<NodeHost>().map(|h| h.id)
    }
    fn document(&self) -> NodeId {
        self.owner_id().map_or_else(|| self.s.doc().root(), |id| self.s.owner_document(id))
    }
    fn value(&self) -> String {
        let live = self.owner_id().and_then(|id| Some(ns_attr(&self.s.doc(), id, &self.name.ns, &self.name.local)?.value.clone()));
        live.unwrap_or_else(|| self.value.borrow().clone())
    }
}
pub fn new_attr(s: &Rc<Shared>, name: QualName, owner: Option<Object>, value: String) -> Object {
    let a = Attr { s: s.clone(), name, owner: RefCell::new(owner), value: RefCell::new(value) };
    Object::new_host(a, Some(s.proto("Attr")))
}
fn is_attr(o: &Object, name: &QualName) -> bool {
    o.host::<Attr>().is_some_and(|a| a.name.ns == name.ns && a.name.local == name.local)
}
/// The object of an attribute an element has; the same one as long as it has it.
fn attr_of(element: &Object, name: &QualName) -> Object {
    let h = element.host::<NodeHost>().expect("an element is a node");
    let known = h.extra().attrs.iter().find(|a| is_attr(a, name)).cloned();
    known.unwrap_or_else(|| {
        let a = new_attr(&h.s, name.clone(), Some(element.clone()), String::new());
        h.extra().attrs.push(a.clone());
        a
    })
}
impl Shared {
    /// The object of an attribute that is about to go keeps the value.
    fn detach_attr(&self, id: NodeId, name: &QualName) {
        let Some(element) = self.existing(id) else { return };
        let mut extra = element.host::<NodeHost>().expect("an element is a node").extra.borrow_mut();
        let Some(extra) = extra.as_mut() else { return };
        let Some(i) = extra.attrs.iter().position(|a| is_attr(a, name)) else { return };
        let o = extra.attrs.swap_remove(i);
        let a = o.host::<Attr>().expect("checked above");
        let value = a.value();
        a.value.replace(value);
        a.owner.replace(None);
    }
}
fn this_attr<'a>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a Attr> {
    v.as_object().and_then(|o| o.host::<Attr>()).ok_or_else(|| ctx.type_error("parameter is not of type 'Attr'"))
}
fn attr_get(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    Ok(js_str(&this_attr(ctx, this)?.value()))
}
fn attr_set(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let a = this_attr(ctx, this)?;
    let v = string(ctx, args.at(0))?;
    match a.owner_id() {
        Some(id) => a.s.set_attr_ns(ctx, id, a.name.clone(), Some(&v)),
        None => *a.value.borrow_mut() = v,
    }
    Ok(U)
}

fn get_attribute_node(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let name = str_arg(ctx, args, 0)?;
    let name = attr_name(h, name);
    let found = find(&h.s.doc(), h.id, &name).map(|a| a.name.clone());
    Ok(attr_or_null(this, found))
}
fn attr_or_null(element: &Value, name: Option<QualName>) -> Value {
    name.zip(element.as_object()).map_or(Value::Null, |(n, e)| attr_of(e, &n).into())
}
fn get_attribute_node_ns(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let (ns, name) = (ns_arg(ctx, args.at(0))?, str_arg(ctx, args, 1)?);
    let found = ns_attr(&h.s.doc(), h.id, &ns, &name).map(|a| a.name.clone());
    Ok(attr_or_null(this, found))
}
fn set_attribute_node(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let a = this_attr(ctx, args.at(0))?;
    if a.owner_id().is_some_and(|o| o != h.id) {
        return Err(exception(ctx, "InUseAttributeError", "The attribute is already used by another element."));
    }
    if a.owner_id().is_some() {
        return Ok(args[0].clone());
    }
    let value = a.value();
    let old = ns_attr(&h.s.doc(), h.id, &a.name.ns, &a.name.local).map(|a| a.name.clone());
    let old = attr_or_null(this, old);
    h.s.detach_attr(h.id, &a.name);
    h.extra().attrs.extend(args[0].as_object().cloned());
    a.owner.replace(this.as_object().cloned());
    h.s.set_attr_ns(ctx, h.id, a.name.clone(), Some(&value));
    Ok(old)
}
fn remove_attribute_node(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let a = this_attr(ctx, args.at(0))?;
    if a.owner_id() != Some(h.id) {
        return Err(exception(ctx, "NotFoundError", "The attribute is not on this element."));
    }
    h.s.set_attr_ns(ctx, h.id, a.name.clone(), None);
    Ok(args[0].clone())
}

/// Objects that are a view of one element, held in its `Extra`.
struct ElementView {
    s: Rc<Shared>,
    owner: Object,
    kind: ViewKind,
}
#[derive(Clone, Copy, PartialEq)]
enum ViewKind {
    Attributes,
    Dataset,
    /// A token list over this attribute.
    Tokens(&'static str),
}
impl Host for ElementView {
    fn trace(&self, t: &mut Tracer) {
        t.object(&self.owner);
    }
    fn exotic(&self) -> Option<&dyn Exotic> {
        Some(self)
    }
}
impl ElementView {
    fn id(&self) -> NodeId {
        self.owner.host::<NodeHost>().expect("owner is a node").id
    }
    fn attr(&self, a: &nw_dom::Attribute) -> Value {
        attr_of(&self.owner, &a.name).into()
    }
    /// Names under which a `NamedNodeMap` has attributes.
    fn names(&self) -> Vec<String> {
        let lower = !self.s.in_xml(self.id());
        let doc = self.s.doc();
        let e = doc.element(self.id()).expect("the owner is an element");
        let mut names: Vec<_> = e.attributes().iter().map(|a| qualified(&a.name)).collect();
        names.retain(|n| !(lower && e.is_html() && n.contains(|c: char| c.is_ascii_uppercase())));
        let mut seen = rustc_hash::FxHashSet::default();
        names.retain(|n| seen.insert(n.clone()));
        names
    }
    fn tokens(&self, attr: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for t in self.s.doc().attr(self.id(), attr).unwrap_or("").split_ascii_whitespace() {
            if !out.iter().any(|o| o == t) {
                out.push(t.to_owned());
            }
        }
        out
    }
}

/// `fooBar` to `data-foo-bar`.
fn data_attr(key: &str) -> String {
    let mut out = String::from("data-");
    for c in key.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}
/// `data-foo-bar` to `fooBar`.
fn data_key(attr: &str) -> Option<String> {
    let name = attr.strip_prefix("data-")?;
    if name.contains(|c: char| c.is_ascii_uppercase()) {
        return None;
    }
    let mut out = String::new();
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        match chars.peek() {
            Some(n) if c == '-' && n.is_ascii_lowercase() => out.extend(chars.next().map(|n| n.to_ascii_uppercase())),
            _ => out.push(c),
        }
    }
    Some(out)
}

impl Exotic for ElementView {
    fn get_own(&self, ctx: &mut Context, o: &Object, key: &PropKey) -> JsResult<Option<Prop>> {
        if key.is_symbol() || self.kind == ViewKind::Attributes && key.is_string() && collection::is_builtin(ctx, o, key)? {
            return Ok(None);
        }
        let doc = self.s.doc();
        let id = self.id();
        Ok(match (self.kind, key) {
            (ViewKind::Attributes, PropKey::Index(i)) => {
                doc.element(id).unwrap().attributes().get(*i as usize).map(|a| Prop::data(self.attr(a), CONFIGURABLE | ENUMERABLE))
            }
            (ViewKind::Attributes, _) => {
                let name = key.to_js_str().to_string();
                find(&doc, id, &name).map(|a| Prop::data(self.attr(a), CONFIGURABLE))
            }
            (ViewKind::Dataset, _) => doc.attr(id, &data_attr(&key.to_js_str().to_string())).map(|v| Prop::data(v, ALL)),
            (ViewKind::Tokens(attr), PropKey::Index(i)) => {
                drop(doc);
                self.tokens(attr).get(*i as usize).map(|t| Prop::data(t.as_str(), CONFIGURABLE | ENUMERABLE))
            }
            _ => None,
        })
    }
    fn set(&self, ctx: &mut Context, _: &Object, key: &PropKey, v: &Value) -> JsResult<Option<bool>> {
        if self.kind != ViewKind::Dataset || key.is_symbol() {
            return Ok(None);
        }
        let v = string(ctx, v)?;
        self.s.set_attr(ctx, self.id(), &data_attr(&key.to_js_str().to_string()), Some(&v));
        Ok(Some(true))
    }
    fn delete(&self, ctx: &mut Context, _: &Object, key: &PropKey) -> JsResult<Option<bool>> {
        if self.kind != ViewKind::Dataset || key.is_symbol() {
            return Ok(None);
        }
        self.s.set_attr(ctx, self.id(), &data_attr(&key.to_js_str().to_string()), None);
        Ok(Some(true))
    }
    fn keys(&self, _: &mut Context, _: &Object) -> JsResult<Vec<PropKey>> {
        let doc = self.s.doc();
        let attrs = doc.element(self.id()).unwrap().attributes();
        Ok(match self.kind {
            ViewKind::Attributes => {
                (0..attrs.len() as u32).map(PropKey::Index).chain(self.names().iter().map(|n| PropKey::from(n.as_str()))).collect()
            }
            ViewKind::Dataset => attrs.iter().filter_map(|a| data_key(&a.name.local)).map(|k| PropKey::from(k.as_str())).collect(),
            ViewKind::Tokens(attr) => {
                drop(doc);
                (0..self.tokens(attr).len() as u32).map(PropKey::Index).collect()
            }
        })
    }
}

fn view(h: &NodeHost, this: &Value, kind: ViewKind, class: &str) -> Object {
    let v = ElementView { s: h.s.clone(), owner: this.as_object().unwrap().clone(), kind };
    Object::new_host(v, Some(h.s.proto(class)))
}
fn attributes(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let o = h.extra().attributes.clone();
    Ok(o.unwrap_or_else(|| h.extra().attributes.insert(view(h, this, ViewKind::Attributes, "NamedNodeMap")).clone()).into())
}
pub fn dataset(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let o = h.extra().dataset.clone();
    Ok(o.unwrap_or_else(|| h.extra().dataset.insert(view(h, this, ViewKind::Dataset, "DOMStringMap")).clone()).into())
}
fn class_list(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let o = h.extra().class_list.clone();
    Ok(o.unwrap_or_else(|| h.extra().class_list.insert(view(h, this, ViewKind::Tokens("class"), "DOMTokenList")).clone()).into())
}
/// `link.relList`, `iframe.sandbox` and similar; rare, so not cached.
pub fn token_list(ctx: &mut Context, this: &Value, attr: &'static str) -> R {
    let h = this_element(ctx, this)?;
    Ok(view(h, this, ViewKind::Tokens(attr), "DOMTokenList").into())
}

fn this_view<'a>(ctx: &mut Context, this: &'a Value) -> JsResult<&'a ElementView> {
    this.as_object().and_then(|o| o.host::<ElementView>()).ok_or_else(|| ctx.type_error("Illegal invocation"))
}
fn this_tokens<'a>(ctx: &mut Context, this: &'a Value) -> JsResult<(&'a ElementView, &'static str)> {
    match this_view(ctx, this)? {
        v @ ElementView { kind: ViewKind::Tokens(attr), .. } => Ok((v, attr)),
        _ => Err(ctx.type_error("Illegal invocation")),
    }
}
fn token_args(ctx: &mut Context, args: &[Value]) -> JsResult<Vec<String>> {
    let mut out = Vec::with_capacity(args.len());
    for a in args {
        let t = string(ctx, a)?;
        if t.is_empty() {
            return Err(exception(ctx, "SyntaxError", "The token provided must not be empty."));
        }
        if t.contains(|c: char| c.is_ascii_whitespace()) {
            return Err(exception(ctx, "InvalidCharacterError", &format!("The token provided ('{t}') contains HTML space characters.")));
        }
        out.push(t);
    }
    Ok(out)
}
/// Stores tokens, unless that would only add an empty attribute.
fn store_tokens(ctx: &mut Context, v: &ElementView, attr: &str, tokens: Vec<String>) {
    let text = tokens.join(" ");
    if !text.is_empty() || v.s.attr(v.id(), attr).is_some() {
        v.s.set_attr(ctx, v.id(), attr, Some(&text));
    }
}
fn token_add(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let (v, attr) = this_tokens(ctx, this)?;
    let new = token_args(ctx, args)?;
    let mut tokens = v.tokens(attr);
    for t in new {
        if !tokens.contains(&t) {
            tokens.push(t);
        }
    }
    store_tokens(ctx, v, attr, tokens);
    Ok(U)
}
fn token_remove(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let (v, attr) = this_tokens(ctx, this)?;
    let gone = token_args(ctx, args)?;
    let mut tokens = v.tokens(attr);
    tokens.retain(|t| !gone.contains(t));
    store_tokens(ctx, v, attr, tokens);
    Ok(U)
}
fn token_toggle(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let (v, attr) = this_tokens(ctx, this)?;
    need(ctx, args, 1)?;
    let has = v.tokens(attr).contains(&token_args(ctx, &args[..1])?[0]);
    let on = if args.at(1).is_undefined() { !has } else { args[1].truthy() };
    if on != has {
        if on { token_add(ctx, this, &args[..1])? } else { token_remove(ctx, this, &args[..1])? };
    }
    Ok(on.into())
}
/// The tokens that do something, for the attributes where that is defined.
fn token_supports(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let (v, attr) = this_tokens(ctx, this)?;
    let token = str_arg(ctx, args, 0)?.to_ascii_lowercase();
    let on_link = v.s.doc().element(v.id()).is_some_and(|e| e.is("link"));
    let known: &[&str] = match attr {
        "rel" if on_link => &["stylesheet", "alternate", "icon", "preload", "modulepreload", "prefetch", "dns-prefetch", "preconnect"],
        "rel" => &["noreferrer", "noopener", "opener"],
        "sandbox" => &["allow-forms", "allow-popups", "allow-same-origin", "allow-scripts", "allow-top-navigation"],
        _ => return Err(ctx.type_error("This list has no supported tokens defined")),
    };
    Ok(known.contains(&token.as_str()).into())
}
fn token_replace(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let (v, attr) = this_tokens(ctx, this)?;
    need(ctx, args, 2)?;
    let pair = [string(ctx, &args[0])?, string(ctx, &args[1])?];
    if pair.iter().any(String::is_empty) {
        return Err(exception(ctx, "SyntaxError", "The token provided must not be empty."));
    }
    token_args(ctx, &args[..2])?;
    let mut tokens = v.tokens(attr);
    let Some(i) = tokens.iter().position(|t| *t == pair[0]) else { return Ok(false.into()) };
    tokens[i] = pair[1].clone();
    let mut seen = Vec::new();
    tokens.retain(|t| !seen.contains(t) && {
        seen.push(t.clone());
        true
    });
    store_tokens(ctx, v, attr, tokens);
    Ok(true.into())
}
fn token_contains(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let (v, attr) = this_tokens(ctx, this)?;
    let t = str_arg(ctx, args, 0)?;
    Ok(v.tokens(attr).contains(&t).into())
}
fn token_item(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let (v, attr) = this_tokens(ctx, this)?;
    let i = u32_arg(ctx, args, 0)? as usize;
    Ok(v.tokens(attr).get(i).map_or(Value::Null, |t| js_str(t)))
}
fn token_value(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let (v, attr) = this_tokens(ctx, this)?;
    Ok(js_str(v.s.doc().attr(v.id(), attr).unwrap_or("")))
}
fn token_set_value(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let (v, attr) = this_tokens(ctx, this)?;
    let text = string(ctx, args.at(0))?;
    v.s.set_attr(ctx, v.id(), attr, Some(&text));
    Ok(U)
}

fn map_named(ctx: &mut Context, this: &Value, args: &[Value], f: nw_js::function::NativeFn) -> R {
    let owner = Value::from(&this_view(ctx, this)?.owner);
    f(ctx, &owner, args)
}

fn remove_named(ctx: &mut Context, this: &Value, args: &[Value], find: nw_js::function::NativeFn) -> R {
    let a = map_named(ctx, this, args, find)?;
    if a.is_null() {
        return Err(exception(ctx, "NotFoundError", "No such attribute."));
    }
    map_named(ctx, this, &[a], remove_attribute_node)
}

// ---------------------------------------------------------------------------------------------
// HTML text

fn inner_html(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    Ok(js_str(&h.s.doc().inner_html(h.id)))
}
fn set_inner_html(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let html = string_or_empty(ctx, args.at(0))?;
    h.s.set_inner_html(ctx, h.id, &html);
    Ok(U)
}
fn outer_html(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    Ok(js_str(&h.s.doc().outer_html(h.id)))
}
fn set_outer_html(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    let html = string_or_empty(ctx, args.at(0))?;
    let Some(parent) = h.s.doc().parent(h.id) else { return Ok(U) };
    if is_document(&h.s.doc(), parent) {
        return Err(exception(ctx, "NoModificationAllowedError", "This element's parent is of type '#document'."));
    }
    let fragment = h.s.fragment(ctx, parent, &html, false);
    h.s.replace(ctx, parent, fragment, h.id)?;
    Ok(U)
}

impl Shared {
    /// Parses HTML into a fragment as `innerHTML` on `context` would.
    pub fn fragment(self: &Rc<Self>, ctx: &mut Context, context: NodeId, html: &str, shadows: bool) -> NodeId {
        let f = self.doc_mut().parse_fragment_with(context, html, true, shadows);
        self.parsed(ctx, f);
        self.touch(ctx);
        f
    }

    /// `position` of `insertAdjacentHTML` as parent and following sibling.
    fn adjacent(&self, ctx: &mut Context, id: NodeId, position: &str) -> JsResult<Option<(NodeId, Option<NodeId>)>> {
        let doc = self.doc();
        let node = doc.node(id);
        let parent = node.parent();
        Ok(match position.to_ascii_lowercase().as_str() {
            "beforebegin" => parent.map(|p| (p, Some(id))),
            "afterbegin" => Some((id, node.first_child())),
            "beforeend" => Some((id, None)),
            "afterend" => parent.map(|p| (p, node.next_sibling())),
            _ => {
                drop(doc);
                return Err(exception(ctx, "SyntaxError", &format!("The value provided ('{position}') is not one of the four insertion points.")));
            }
        })
    }
}
fn insert_adjacent(ctx: &mut Context, this: &Value, args: &[Value], make: fn(&mut Context, &NodeHost, NodeId, &Value) -> JsResult<NodeId>) -> R {
    let h = this_element(ctx, this)?;
    need(ctx, args, 2)?;
    let position = string(ctx, &args[0])?;
    let Some((parent, before)) = h.s.adjacent(ctx, h.id, &position)? else { return Ok(Value::Null) };
    let node = make(ctx, h, parent, &args[1])?;
    h.s.insert(ctx, parent, node, before)?;
    Ok(args[1].clone())
}
fn insert_adjacent_html(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    if let Some(r) = elsewhere(ctx, this, args, insert_adjacent_html) {
        return r;
    }
    let done = insert_adjacent(ctx, this, args, |ctx, h, parent, v| {
        let html = string(ctx, v)?;
        Ok(h.s.fragment(ctx, parent, &html, false))
    })?;
    if done.is_null() {
        return Err(exception(ctx, "NoModificationAllowedError", "The element has no parent."));
    }
    Ok(U)
}
fn insert_adjacent_text(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    if let Some(r) = elsewhere(ctx, this, args, insert_adjacent_text) {
        return r;
    }
    insert_adjacent(ctx, this, args, |ctx, h, _, v| {
        let text = string(ctx, v)?;
        Ok(h.s.doc_mut().create_text(&text))
    })?;
    Ok(U)
}
fn insert_adjacent_element(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    if let Some(r) = elsewhere(ctx, this, args, insert_adjacent_element) {
        return r;
    }
    insert_adjacent(ctx, this, args, |ctx, _, _, v| {
        let h = this_element(ctx, v)?;
        Ok(adopted(ctx, h))
    })
}

fn by_tag(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let name = str_arg(ctx, args, 0)?;
    Ok(collection::live(&h.s, this, Query::Tag(name)).into())
}
fn by_tag_ns(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let ns = if args.at(0).is_nullish() { None } else { Some(string(ctx, &args[0])?) };
    let name = str_arg(ctx, args, 1)?;
    Ok(collection::live(&h.s, this, Query::TagNs(Some(ns.unwrap_or_default()), name)).into())
}
fn by_class(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let names = str_arg(ctx, args, 0)?;
    Ok(collection::live(&h.s, this, Query::Class(names)).into())
}
/// `getElementsBy...`, on elements and documents.
pub const LOOKUPS: Methods = &[("getElementsByTagName", 1, by_tag), ("getElementsByTagNameNS", 2, by_tag_ns), ("getElementsByClassName", 1, by_class)];

fn attr_accessor(name: &'static str) -> impl Fn(&mut Context, &Value) -> R {
    move |ctx, this| {
        let h = this_element(ctx, this)?;
        let doc = h.s.doc();
        Ok(js_str(doc.attr(h.id, name).unwrap_or("")))
    }
}
pub fn set_from(ctx: &mut Context, this: &Value, args: &[Value], name: &str) -> R {
    let h = this_element(ctx, this)?;
    let v = string(ctx, args.at(0))?;
    h.s.set_attr(ctx, h.id, name, Some(&v));
    Ok(U)
}

const ARIA: &str = "Atomic AutoComplete BrailleLabel BrailleRoleDescription Busy Checked ColCount ColIndex ColIndexText ColSpan Current Description \
    Disabled Expanded HasPopup Hidden Invalid KeyShortcuts Label Level Live Modal MultiLine MultiSelectable Orientation Placeholder PosInSet Pressed \
    ReadOnly Relevant Required RoleDescription RowCount RowIndex RowIndexText RowSpan Selected SetSize Sort ValueMax ValueMin ValueNow ValueText";

pub fn setup(ctx: &mut Context, s: &Rc<Shared>, node: (&Object, &Object)) -> (Object, Object) {
    let element = class(ctx, "Element", Some(node), 0, illegal);
    crate::script::members(ctx, &element.1, "animate", "animate getAnimations", "");
    let p = &element.1;
    getters(
        ctx,
        p,
        &[
            ("tagName", |ctx, this, _| {
                this_element(ctx, this)?;
                node_name(ctx, this, &[])
            }),
            ("localName", |ctx, this, _| {
                let h = this_element(ctx, this)?;
                Ok(js_str(h.s.doc().element(h.id).unwrap().local_name()))
            }),
            ("namespaceURI", |ctx, this, _| {
                let h = this_element(ctx, this)?;
                let doc = h.s.doc();
                let ns = doc.element(h.id).unwrap().namespace();
                Ok(if ns.is_empty() { Value::Null } else { js_str(ns) })
            }),
            ("prefix", |ctx, this, _| {
                let h = this_element(ctx, this)?;
                Ok(h.s.doc().element(h.id).unwrap().prefix().map_or(Value::Null, |p| js_str(p)))
            }),
            ("attributes", attributes),
        ],
    );
    accessors(
        ctx,
        p,
        &[
            ("id", |ctx, this, _| attr_accessor("id")(ctx, this), |ctx, this, args| set_from(ctx, this, args, "id")),
            ("className", |ctx, this, _| attr_accessor("class")(ctx, this), |ctx, this, args| set_from(ctx, this, args, "class")),
            ("slot", |ctx, this, _| attr_accessor("slot")(ctx, this), |ctx, this, args| set_from(ctx, this, args, "slot")),
            ("part", |ctx, this, _| token_list(ctx, this, "part"), |ctx, this, args| set_from(ctx, this, args, "part")),
            ("classList", class_list, |ctx, this, args| set_from(ctx, this, args, "class")),
            ("innerHTML", inner_html, set_inner_html),
            ("outerHTML", outer_html, set_outer_html),
        ],
    );
    methods(
        ctx,
        p,
        &[
            ("getAttribute", 1, get_attribute),
            ("setAttribute", 2, set_attribute),
            ("hasAttribute", 1, has_attribute),
            ("removeAttribute", 1, remove_attribute),
            ("toggleAttribute", 1, toggle_attribute),
            ("getAttributeNS", 2, get_attribute_ns),
            ("setAttributeNS", 3, set_attribute_ns),
            ("hasAttributeNS", 2, has_attribute_ns),
            ("removeAttributeNS", 2, remove_attribute_ns),
            ("getAttributeNames", 0, attribute_names),
            ("getAttributeNode", 1, get_attribute_node),
            ("setAttributeNode", 1, set_attribute_node),
            ("removeAttributeNode", 1, remove_attribute_node),
            ("getAttributeNodeNS", 2, get_attribute_node_ns),
            ("setAttributeNodeNS", 1, set_attribute_node),
            ("hasAttributes", 0, |ctx, this, _| {
                let h = this_element(ctx, this)?;
                Ok((!h.s.doc().element(h.id).unwrap().attributes().is_empty()).into())
            }),
            ("matches", 1, matches),
            ("webkitMatchesSelector", 1, matches),
            ("closest", 1, closest),
            ("insertAdjacentHTML", 2, insert_adjacent_html),
            ("insertAdjacentText", 2, insert_adjacent_text),
            ("insertAdjacentElement", 2, insert_adjacent_element),
        ],
    );
    methods(ctx, p, LOOKUPS);
    parent_node_mixin(ctx, p);
    child_node_mixin(ctx, p);
    sibling_mixin(ctx, p);
    unscopables(ctx, p, "after append before prepend remove replaceChildren replaceWith slot");
    crate::reflect::define(ctx, p, "o:role");
    for name in ARIA.split_ascii_whitespace() {
        crate::reflect::define(ctx, p, &format!("o:aria{name}=aria-{}", name.to_ascii_lowercase()));
    }

    let attr = class(ctx, "Attr", Some(node), 0, illegal);
    getters(
        ctx,
        &attr.1,
        &[
            ("name", |ctx, this, _| Ok(js_str(&qualified(&this_attr(ctx, this)?.name)))),
            ("nodeName", |ctx, this, _| Ok(js_str(&qualified(&this_attr(ctx, this)?.name)))),
            ("localName", |ctx, this, _| Ok(js_str(&this_attr(ctx, this)?.name.local))),
            ("prefix", |ctx, this, _| Ok(this_attr(ctx, this)?.name.prefix.as_ref().map_or(Value::Null, |p| js_str(p)))),
            ("namespaceURI", |ctx, this, _| {
                let a = this_attr(ctx, this)?;
                Ok(if a.name.ns.is_empty() { Value::Null } else { js_str(&a.name.ns) })
            }),
            ("nodeType", |_, _, _| Ok(2.into())),
            ("specified", |_, _, _| Ok(true.into())),
            ("ownerElement", |ctx, this, _| Ok(this_attr(ctx, this)?.owner.borrow().clone().map_or(Value::Null, Value::Object))),
            ("ownerDocument", |ctx, this, _| {
                let a = this_attr(ctx, this)?;
                Ok(a.s.wrap(a.document()).into())
            }),
            ("baseURI", |ctx, this, _| {
                let a = this_attr(ctx, this)?;
                Ok(js_str(&a.s.base_of(a.document())))
            }),
            ("isConnected", |_, _, _| Ok(false.into())),
        ],
    );
    for name in ["parentNode", "parentElement", "firstChild", "lastChild", "previousSibling", "nextSibling"] {
        getters(ctx, &attr.1, &[(name, |_, _, _| Ok(Value::Null))]);
    }
    methods(
        ctx,
        &attr.1,
        &[("cloneNode", 0, |ctx, this, _| {
            let a = this_attr(ctx, this)?;
            Ok(new_attr(&a.s, a.name.clone(), None, a.value()).into())
        })],
    );
    accessors(ctx, &attr.1, &[("value", attr_get, attr_set), ("nodeValue", attr_get, attr_set), ("textContent", attr_get, attr_set)]);

    let map = class(ctx, "NamedNodeMap", None, 0, illegal);
    getters(
        ctx,
        &map.1,
        &[("length", |ctx, this, _| {
            let v = this_view(ctx, this)?;
            Ok(v.s.doc().element(v.id()).unwrap().attributes().len().into())
        })],
    );
    methods(
        ctx,
        &map.1,
        &[
            ("item", 1, |ctx, this, args| {
                let v = this_view(ctx, this)?;
                let i = u32_arg(ctx, args, 0)? as usize;
                Ok(v.s.doc().element(v.id()).unwrap().attributes().get(i).map_or(Value::Null, |a| v.attr(a)))
            }),
            ("getNamedItem", 1, |ctx, this, args| map_named(ctx, this, args, get_attribute_node)),
            ("setNamedItem", 1, |ctx, this, args| map_named(ctx, this, args, set_attribute_node)),
            ("getNamedItemNS", 2, |ctx, this, args| map_named(ctx, this, args, get_attribute_node_ns)),
            ("setNamedItemNS", 1, |ctx, this, args| map_named(ctx, this, args, set_attribute_node)),
            ("removeNamedItem", 1, |ctx, this, args| remove_named(ctx, this, args, get_attribute_node)),
            ("removeNamedItemNS", 2, |ctx, this, args| remove_named(ctx, this, args, get_attribute_node_ns)),
        ],
    );
    collection::array_like(ctx, &map.1, false);

    let tokens = class(ctx, "DOMTokenList", None, 0, illegal);
    getters(
        ctx,
        &tokens.1,
        &[("length", |ctx, this, _| {
            let (v, attr) = this_tokens(ctx, this)?;
            Ok(v.tokens(attr).len().into())
        })],
    );
    accessors(ctx, &tokens.1, &[("value", token_value, token_set_value)]);
    methods(
        ctx,
        &tokens.1,
        &[
            ("add", 0, token_add),
            ("remove", 0, token_remove),
            ("toggle", 1, token_toggle),
            ("replace", 2, token_replace),
            ("contains", 1, token_contains),
            ("item", 1, token_item),
            ("supports", 1, token_supports),
            ("toString", 0, token_value),
        ],
    );
    collection::array_like(ctx, &tokens.1, true);
    let strings = class(ctx, "DOMStringMap", None, 0, illegal);

    let mut classes = s.classes.borrow_mut();
    classes.insert("Attr", attr.1);
    classes.insert("NamedNodeMap", map.1);
    classes.insert("DOMTokenList", tokens.1);
    classes.insert("DOMStringMap", strings.1);
    drop(classes);
    element
}
