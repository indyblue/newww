//! `NodeList` and `HTMLCollection`, live and fixed.

use crate::bind::*;
use crate::shared::*;
use nw_dom::{Document, ElementState, NodeId};
use nw_js::heap::Tracer;
use nw_js::{Args, CONFIGURABLE, Context, ENUMERABLE, Exotic, Host, I, JsResult, Object, Prop, PropKey, Sym, Value};
use std::cell::{Ref, RefCell};
use std::rc::Rc;

/// What a live collection lists, relative to its owner node.
pub enum Query {
    ChildNodes,
    Children,
    Tag(String),
    TagNs(Option<String>, String),
    Class(String),
    Name(String),
    /// Descendant elements passing a test.
    Matching(fn(&Document, NodeId) -> bool),
    /// Child elements passing a test.
    ChildMatching(fn(&Document, NodeId) -> bool),
    Options,
    SelectedOptions,
    /// Controls of a form or fieldset.
    Controls,
    Labels,
    /// Rows of a table in display order.
    Rows,
}

impl Query {
    fn is_node_list(&self) -> bool {
        matches!(self, Query::ChildNodes | Query::Name(_) | Query::Labels)
    }
    fn run(&self, doc: &Document, owner: NodeId) -> Vec<NodeId> {
        match self {
            Query::ChildNodes => doc.children(owner).collect(),
            Query::Children => doc.child_elements(owner).collect(),
            Query::Tag(name) => doc.get_elements_by_tag_name(owner, name),
            Query::TagNs(ns, name) => {
                let matches = |n: NodeId| {
                    doc.element(n).is_some_and(|e| {
                        (name == "*" || **e.local_name() == **name) && ns.as_ref().is_none_or(|ns| ns == "*" || **e.namespace() == **ns)
                    })
                };
                doc.descendants(owner).filter(|&n| matches(n)).collect()
            }
            Query::Class(names) => doc.get_elements_by_class_name(owner, names),
            Query::Name(name) => doc.get_elements_by_name(owner, name),
            Query::Matching(f) => doc.descendants(owner).filter(|&n| doc.node(n).is_element() && f(doc, n)).collect(),
            Query::ChildMatching(f) => doc.child_elements(owner).filter(|&n| f(doc, n)).collect(),
            Query::Options => doc.options(owner),
            Query::SelectedOptions => {
                doc.options(owner).into_iter().filter(|&o| doc.element(o).unwrap().state().contains(ElementState::CHECKED)).collect()
            }
            Query::Controls => crate::forms::controls(doc, owner),
            Query::Labels => crate::forms::labels(doc, owner),
            Query::Rows => {
                let section = |tag: &'static str| {
                    doc.child_elements(owner)
                        .filter(move |&c| doc.element(c).unwrap().is(tag))
                        .flat_map(|s| doc.child_elements(s).filter(|&r| doc.element(r).unwrap().is("tr")))
                };
                let body = doc.child_elements(owner).flat_map(|c| {
                    let e = doc.element(c).unwrap();
                    if e.is("tr") {
                        vec![c]
                    } else if e.is("tbody") {
                        doc.child_elements(c).filter(|&r| doc.element(r).unwrap().is("tr")).collect()
                    } else {
                        vec![]
                    }
                });
                section("thead").chain(body).chain(section("tfoot")).collect()
            }
        }
    }
}

pub struct Collection {
    s: Rc<Shared>,
    kind: Source,
}
enum Source {
    Live {
        owner: Object,
        query: Query,
        /// Result and the `Shared::version` it was made at.
        cache: RefCell<(u64, Vec<NodeId>)>,
    },
    Fixed(Vec<Object>),
}

impl Host for Collection {
    fn trace(&self, t: &mut Tracer) {
        match &self.kind {
            Source::Live { owner, .. } => t.object(owner),
            Source::Fixed(v) => v.iter().for_each(|o| t.object(o)),
        }
    }
    fn exotic(&self) -> Option<&dyn Exotic> {
        Some(self)
    }
    // Debuggers know lists by this name.
    fn class_name(&self) -> &'static str {
        "Collection"
    }
}

impl Collection {
    /// Current contents of a live collection.
    fn ids(&self) -> Option<Ref<'_, Vec<NodeId>>> {
        let Source::Live { owner, query, cache } = &self.kind else { return None };
        let version = self.s.version.get();
        if cache.borrow().0 != version {
            let list = query.run(&self.s.doc(), node_of(&owner.into()).expect("owner is a node").id);
            *cache.borrow_mut() = (version, list);
        }
        Some(Ref::map(cache.borrow(), |c| &c.1))
    }
    fn len(&self) -> usize {
        match &self.kind {
            Source::Live { .. } => self.ids().map_or(0, |v| v.len()),
            Source::Fixed(v) => v.len(),
        }
    }
    fn get(&self, i: usize) -> Option<Object> {
        match &self.kind {
            Source::Live { .. } => {
                let id = self.ids()?.get(i).copied()?;
                Some(self.s.wrap(id))
            }
            Source::Fixed(v) => v.get(i).cloned(),
        }
    }
    fn has_names(&self) -> bool {
        matches!(&self.kind, Source::Live { query, .. } if !query.is_node_list())
    }
    fn named(&self, name: &str) -> Option<Object> {
        if name.is_empty() || !self.has_names() {
            return None;
        }
        let id = {
            let doc = self.s.doc();
            let ids = self.ids()?;
            ids.iter().copied().find(|&n| {
                let e = doc.element(n).unwrap();
                e.id().is_some_and(|i| **i == *name) || e.is_html() && e.attr("name") == Some(name)
            })?
        };
        Some(self.s.wrap(id))
    }
    /// IDs and names of the elements, each once.
    fn names(&self) -> Vec<String> {
        let mut names = Vec::new();
        if let Some(ids) = self.ids().filter(|_| self.has_names()) {
            let (doc, mut seen) = (self.s.doc(), rustc_hash::FxHashSet::default());
            for e in ids.iter().filter_map(|&n| doc.element(n)) {
                let name = e.attr("name").filter(|_| e.is_html());
                names.extend(e.attr("id").into_iter().chain(name).filter(|n| !n.is_empty() && seen.insert(*n)).map(str::to_owned));
            }
        }
        names
    }
}

/// Whether an own property or one of the prototypes hides what is in a collection under that name.
pub fn is_builtin(ctx: &mut Context, o: &Object, key: &PropKey) -> JsResult<bool> {
    if o.has_stored(key) {
        return Ok(true);
    }
    match ctx.get_proto(o)? {
        Some(p) => ctx.has_property(&p, key),
        None => Ok(false),
    }
}

impl Exotic for Collection {
    fn get_own(&self, ctx: &mut Context, o: &Object, key: &PropKey) -> JsResult<Option<Prop>> {
        Ok(match key {
            PropKey::Index(i) => self.get(*i as usize).map(|n| Prop::data(n, ENUMERABLE | CONFIGURABLE)),
            PropKey::Atom(a) if a.is_string() && self.has_names() && !is_builtin(ctx, o, key)? => {
                self.named(&a.as_str().to_string()).map(|n| Prop::data(n, CONFIGURABLE))
            }
            _ => None,
        })
    }
    fn set(&self, ctx: &mut Context, o: &Object, key: &PropKey, _: &Value) -> JsResult<Option<bool>> {
        Ok((matches!(key, PropKey::Index(_)) || self.get_own(ctx, o, key)?.is_some()).then_some(false))
    }
    fn delete(&self, ctx: &mut Context, o: &Object, key: &PropKey) -> JsResult<Option<bool>> {
        Ok(self.get_own(ctx, o, key)?.map(|_| false))
    }
    fn keys(&self, ctx: &mut Context, o: &Object) -> JsResult<Vec<PropKey>> {
        let mut keys: Vec<_> = (0..self.len() as u32).map(PropKey::Index).collect();
        for name in self.names() {
            let key = PropKey::from(name.as_str());
            if !is_builtin(ctx, o, &key)? {
                keys.push(key);
            }
        }
        Ok(keys)
    }
}

/// A live collection owned by the node `owner`.
pub fn live(s: &Rc<Shared>, owner: &Value, query: Query) -> Object {
    let class = match query {
        Query::Options => "HTMLOptionsCollection",
        Query::Controls => "HTMLFormControlsCollection",
        ref q if q.is_node_list() => "NodeList",
        _ => "HTMLCollection",
    };
    let owner = owner.as_object().expect("owner is a node").clone();
    let c = Collection { s: s.clone(), kind: Source::Live { owner, query, cache: RefCell::default() } };
    Object::new_host(c, Some(s.proto(class)))
}
/// A fixed `NodeList`.
pub fn fixed(s: &Rc<Shared>, ids: Vec<NodeId>) -> Object {
    let list = ids.into_iter().map(|n| s.wrap(n)).collect();
    let c = Collection { s: s.clone(), kind: Source::Fixed(list) };
    Object::new_host(c, Some(s.proto("NodeList")))
}

fn this_collection<'a>(ctx: &mut Context, this: &'a Value) -> JsResult<&'a Collection> {
    this.as_object().and_then(|o| o.host::<Collection>()).ok_or_else(|| ctx.type_error("Illegal invocation"))
}
fn length(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    Ok(this_collection(ctx, this)?.len().into())
}
fn item(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let i = u32_arg(ctx, args, 0)?;
    Ok(this_collection(ctx, this)?.get(i as usize).map_or(Value::Null, Value::Object))
}
fn named_item(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let name = str_arg(ctx, args, 0)?;
    Ok(this_collection(ctx, this)?.named(&name).map_or(Value::Null, Value::Object))
}

/// Copies array methods that work on anything with `length` and indexes.
pub fn array_like(ctx: &mut Context, proto: &Object, all: bool) {
    let array = ctx.intr(I::ArrayP);
    ctx.def(proto, Sym::Iterator, ctx.intr(I::ArrayValues), nw_js::HIDDEN);
    if all {
        for name in ["forEach", "entries", "keys", "values"] {
            if let Ok(f) = ctx.get(&array, name) {
                ctx.def(proto, name, f, nw_js::ALL);
            }
        }
    }
}

/// `add`, `remove` and `length =` on `select.options`.
fn options_owner(ctx: &mut Context, this: &Value) -> JsResult<Value> {
    match &this_collection(ctx, this)?.kind {
        Source::Live { owner, .. } => Ok(owner.into()),
        _ => Err(ctx.type_error("Illegal invocation")),
    }
}

pub fn setup(ctx: &mut Context, s: &Rc<Shared>) {
    let list = class(ctx, "NodeList", None, 0, illegal);
    getters(ctx, &list.1, &[("length", length)]);
    methods(ctx, &list.1, &[("item", 1, item)]);
    array_like(ctx, &list.1, true);
    let html = class(ctx, "HTMLCollection", None, 0, illegal);
    getters(ctx, &html.1, &[("length", length)]);
    methods(ctx, &html.1, &[("item", 1, item), ("namedItem", 1, named_item)]);
    array_like(ctx, &html.1, false);
    let controls = class(ctx, "HTMLFormControlsCollection", Some((&html.0, &html.1)), 0, illegal);
    let options = class(ctx, "HTMLOptionsCollection", Some((&html.0, &html.1)), 0, illegal);
    methods(
        ctx,
        &options.1,
        &[
            ("add", 1, |ctx, this, args| {
                let owner = options_owner(ctx, this)?;
                ctx.invoke(&owner, "add", args)
            }),
            ("remove", 1, |ctx, this, args| {
                let owner = options_owner(ctx, this)?;
                ctx.invoke(&owner, "remove", args)
            }),
        ],
    );
    accessors(
        ctx,
        &options.1,
        &[
            ("length", length, |ctx, this, args| {
                let owner = options_owner(ctx, this)?;
                let Value::Object(o) = owner else { return Ok(U) };
                ctx.put(&o, "length", args.at(0).clone())?;
                Ok(U)
            }),
            (
                "selectedIndex",
                |ctx, this, _| {
                    let owner = options_owner(ctx, this)?;
                    ctx.get_v(&owner, "selectedIndex")
                },
                |ctx, this, args| {
                    let owner = options_owner(ctx, this)?;
                    let Value::Object(o) = owner else { return Ok(U) };
                    ctx.put(&o, "selectedIndex", args.at(0).clone())?;
                    Ok(U)
                },
            ),
        ],
    );
    let mut classes = s.classes.borrow_mut();
    classes.insert("NodeList", list.1);
    classes.insert("HTMLCollection", html.1);
    classes.insert("HTMLFormControlsCollection", controls.1);
    classes.insert("HTMLOptionsCollection", options.1);
}
