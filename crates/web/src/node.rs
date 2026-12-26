//! `Node`, `CharacterData`, `Text`, `Comment` and the mixins `ParentNode` and `ChildNode`.

use crate::bind::*;
use crate::collection::{self, Query};
use crate::shared::*;
use nw_dom::{Document, NodeId, NodeKind};
use nw_js::{Args, Context, JsResult, Object, Value};
use std::cmp::Ordering;
use std::rc::Rc;

pub const NODE_TYPES: &[(&str, u32)] = &[
    ("ELEMENT_NODE", 1),
    ("ATTRIBUTE_NODE", 2),
    ("TEXT_NODE", 3),
    ("CDATA_SECTION_NODE", 4),
    ("ENTITY_REFERENCE_NODE", 5),
    ("ENTITY_NODE", 6),
    ("PROCESSING_INSTRUCTION_NODE", 7),
    ("COMMENT_NODE", 8),
    ("DOCUMENT_NODE", 9),
    ("DOCUMENT_TYPE_NODE", 10),
    ("DOCUMENT_FRAGMENT_NODE", 11),
    ("NOTATION_NODE", 12),
    ("DOCUMENT_POSITION_DISCONNECTED", 1),
    ("DOCUMENT_POSITION_PRECEDING", 2),
    ("DOCUMENT_POSITION_FOLLOWING", 4),
    ("DOCUMENT_POSITION_CONTAINS", 8),
    ("DOCUMENT_POSITION_CONTAINED_BY", 16),
    ("DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC", 32),
];

pub fn node_type(doc: &Document, id: NodeId) -> u32 {
    match doc.node(id).kind {
        NodeKind::Element(_) => 1,
        NodeKind::Text(_) => 3,
        NodeKind::Instruction(..) => 7,
        NodeKind::Comment(_) => 8,
        NodeKind::Document => 9,
        NodeKind::Doctype(_) => 10,
        NodeKind::Fragment { .. } | NodeKind::Shadow(_) => 11,
    }
}

/// `nodeName`, and `tagName`: upper case for HTML elements.
pub fn node_name(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let doc = h.s.doc();
    Ok(match &doc.node(h.id).kind {
        NodeKind::Element(e) => {
            let name = nw_dom::html::qualified(e.name());
            js_str(&if e.is_html() && !h.s.in_xml(h.id) { name.to_ascii_uppercase() } else { name })
        }
        NodeKind::Text(_) => js_str("#text"),
        NodeKind::Instruction(target, _) => js_str(target),
        NodeKind::Comment(_) => js_str("#comment"),
        NodeKind::Document => js_str("#document"),
        NodeKind::Fragment { .. } | NodeKind::Shadow(_) => js_str("#document-fragment"),
        NodeKind::Doctype(d) => js_str(&d.name),
    })
}

/// Getter for a related node.
macro_rules! relation {
    ($name:ident, |$doc:ident, $id:ident| $e:expr) => {
        pub fn $name(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
            let h = this_node(ctx, this)?;
            let r = {
                let $doc = &*h.s.doc();
                let $id = h.id;
                $e
            };
            Ok(node_value(&h.s, r))
        }
    };
}
relation!(parent_node, |doc, id| doc.node(id).parent());
relation!(parent_element, |doc, id| doc.parent_element(id));
relation!(first_child, |doc, id| doc.node(id).first_child());
relation!(last_child, |doc, id| doc.node(id).last_child());
relation!(next_sibling, |doc, id| doc.node(id).next_sibling());
relation!(previous_sibling, |doc, id| doc.node(id).prev_sibling());
relation!(next_element, |doc, id| doc.next_element(id));
relation!(previous_element, |doc, id| doc.prev_element(id));
relation!(first_element, |doc, id| doc.child_elements(id).next());
relation!(last_element, |doc, id| {
    let last = doc.node(id).last_child();
    last.and_then(|l| if doc.node(l).is_element() { Some(l) } else { doc.prev_element(l) })
});

fn owner_document(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    if is_document(&h.s.doc(), h.id) {
        return Ok(Value::Null);
    }
    Ok(h.s.wrap(h.s.owner_document(h.id)).into())
}
pub fn is_document(doc: &Document, id: NodeId) -> bool {
    matches!(doc.node(id).kind, NodeKind::Document)
}

fn root_node(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let composed = opt_bool(ctx, args.at(0), "composed")?;
    let root = {
        let doc = h.s.doc();
        if composed { doc.composed_ancestors(h.id).last().unwrap_or(h.id) } else { doc.root_of(h.id) }
    };
    Ok(h.s.wrap(root).into())
}

fn child_nodes(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let list = h.extra().child_nodes.clone();
    Ok(list.unwrap_or_else(|| h.extra().child_nodes.insert(collection::live(&h.s, this, Query::ChildNodes)).clone()).into())
}
fn children(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let list = h.extra().children.clone();
    Ok(list.unwrap_or_else(|| h.extra().children.insert(collection::live(&h.s, this, Query::Children)).clone()).into())
}

fn node_value_get(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let doc = h.s.doc();
    Ok(doc.text(h.id).map_or(Value::Null, js_str))
}
fn node_value_set(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let text = string_or_empty(ctx, args.at(0))?;
    if h.s.doc().text(h.id).is_some() {
        h.s.replace_text(ctx, h.id, 0, u32::MAX, &text);
    }
    Ok(U)
}

fn text_content(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let doc = h.s.doc();
    Ok(match doc.node(h.id).kind {
        NodeKind::Document | NodeKind::Doctype(_) => Value::Null,
        _ => js_str(&doc.text_content(h.id)),
    })
}
fn set_text_content(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let text = if args.at(0).is_undefined() { String::new() } else { string_or_empty(ctx, args.at(0))? };
    h.s.set_text_content(ctx, h.id, &text);
    Ok(U)
}

impl Shared {
    /// Call after every DOM change.
    pub fn touch(self: &Rc<Self>, ctx: &mut Context) {
        self.version.set(self.version.get() + 1);
        self.hooks.request_frame();
        crate::observe::queue_mutations(self, ctx);
        crate::shadow::queue_slot_changes(self, ctx);
    }

    /// Puts `new` in the place of `count` units of a text from `at` on. Ranges move along.
    pub fn replace_text(self: &Rc<Self>, ctx: &mut Context, id: NodeId, at: u32, count: u32, new: &str) {
        let mut text = self.doc().text(id).unwrap_or("").to_owned();
        let count = count.min((utf16_len(&text) as u32).saturating_sub(at));
        text.replace_range(byte_at(&text, at as usize)..byte_at(&text, (at + count) as usize), new);
        crate::range::text_replaced(self, id, at, count, utf16_len(new) as u32);
        self.doc_mut().set_text(id, &text);
        self.touch(ctx);
    }
    /// Makes a node of a text from `at` on.
    pub fn split_text(self: &Rc<Self>, ctx: &mut Context, id: NodeId, at: u32) -> JsResult<NodeId> {
        let rest = {
            let mut doc = self.doc_mut();
            let text = doc.text(id).unwrap_or("");
            let text = text[byte_at(text, at as usize)..].to_owned();
            doc.create_text(&text)
        };
        self.set_owner(&[rest], self.owner_document(id));
        let place = {
            let doc = self.doc();
            doc.parent(id).map(|p| (p, doc.node(id).next_sibling()))
        };
        if let Some((parent, next)) = place {
            self.insert(ctx, parent, rest, next)?;
            crate::range::text_split(self, id, at, rest);
        }
        self.replace_text(ctx, id, at, u32::MAX, "");
        Ok(rest)
    }

    pub fn set_text_content(self: &Rc<Self>, ctx: &mut Context, id: NodeId, text: &str) {
        let removed: Vec<_> = self.doc().children(id).collect();
        self.set_owner(&removed, self.owner_document(id));
        self.doc_mut().set_text_content(id, text);
        self.touch(ctx);
        self.removed(ctx, &removed);
        self.script_filled(ctx, id);
    }
    /// An empty script in the page runs as soon as it gets some code.
    fn script_filled(self: &Rc<Self>, ctx: &mut Context, id: NodeId) {
        let is_script = {
            let doc = self.doc();
            doc.element(id).is_some_and(|e| e.is("script") && !e.has_attr("src")) && doc.is_connected(id)
        };
        if is_script {
            self.resource_inserted(ctx, id);
        }
    }

    /// Inserts with the checks and side effects of `insertBefore`.
    pub fn insert(self: &Rc<Self>, ctx: &mut Context, parent: NodeId, node: NodeId, before: Option<NodeId>) -> JsResult<()> {
        {
            let doc = self.doc();
            if before.is_some_and(|b| doc.node(b).parent() != Some(parent)) {
                drop(doc);
                return Err(exception(ctx, "NotFoundError", "The node before which the new node is to be inserted is not a child of this node."));
            }
            if !doc.can_insert(parent, node, before) {
                drop(doc);
                return Err(exception(ctx, "HierarchyRequestError", "The new child cannot be inserted at this point of the tree."));
            }
        }
        let (added, was_connected) = self.incoming(node);
        self.doc_mut().insert_before(parent, node, before);
        self.touch(ctx);
        self.entered(ctx, &added, was_connected);
        self.script_filled(ctx, parent);
        Ok(())
    }
    /// What inserting `node` adds, and whether that is in the page already.
    fn incoming(&self, node: NodeId) -> (Vec<NodeId>, bool) {
        let doc = self.doc();
        let added = if matches!(doc.node(node).kind, NodeKind::Fragment { .. }) { doc.children(node).collect() } else { vec![node] };
        (added, doc.is_connected(node))
    }
    fn entered(self: &Rc<Self>, ctx: &mut Context, added: &[NodeId], was_connected: bool) {
        if was_connected {
            self.removed(ctx, added);
        }
        self.inserted(ctx, added);
    }

    pub fn remove(self: &Rc<Self>, ctx: &mut Context, node: NodeId) {
        if self.doc().parent(node).is_none() {
            return;
        }
        self.set_owner(&[node], self.owner_document(node));
        self.doc_mut().remove(node);
        self.touch(ctx);
        self.removed(ctx, &[node]);
    }

    /// Turns the arguments of `append()` and friends into one node.
    pub fn node_from_args(self: &Rc<Self>, ctx: &mut Context, args: &[Value]) -> JsResult<NodeId> {
        let mut nodes = Vec::with_capacity(args.len());
        for a in args {
            nodes.push(match node_of(a) {
                Some(h) => adopted(ctx, h),
                None => {
                    let text = string(ctx, a)?;
                    self.doc_mut().create_text(&text)
                }
            });
        }
        if let [one] = nodes[..] {
            return Ok(one);
        }
        let fragment = self.doc_mut().create_fragment();
        for n in nodes {
            self.insert(ctx, fragment, n, None)?;
        }
        Ok(fragment)
    }
}

pub fn append_child(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    if let Some(r) = elsewhere(ctx, this, args, append_child) {
        return r;
    }
    let h = this_node(ctx, this)?;
    let child = new_node_arg(ctx, args, 0)?;
    h.s.insert(ctx, h.id, child, None)?;
    Ok(args[0].clone())
}
fn insert_before(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    if let Some(r) = elsewhere(ctx, this, args, insert_before) {
        return r;
    }
    let h = this_node(ctx, this)?;
    need(ctx, args, 2)?;
    let before = opt_node_arg(ctx, args, 1)?;
    let child = new_node_arg(ctx, args, 0)?;
    h.s.insert(ctx, h.id, child, before)?;
    Ok(args[0].clone())
}
fn remove_child(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    if let Some(r) = elsewhere(ctx, this, args, remove_child) {
        return r;
    }
    let h = this_node(ctx, this)?;
    let child = node_arg(ctx, args, 0)?;
    if h.s.doc().parent(child) != Some(h.id) {
        return Err(exception(ctx, "NotFoundError", "The node to be removed is not a child of this node."));
    }
    h.s.remove(ctx, child);
    Ok(args[0].clone())
}
fn replace_child(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    if let Some(r) = elsewhere(ctx, this, args, replace_child) {
        return r;
    }
    let h = this_node(ctx, this)?;
    let old = node_arg(ctx, args, 1)?;
    if h.s.doc().parent(old) != Some(h.id) {
        return Err(exception(ctx, "NotFoundError", "The node to be replaced is not a child of this node."));
    }
    let new = new_node_arg(ctx, args, 0)?;
    h.s.replace(ctx, h.id, new, old)?;
    Ok(args[1].clone())
}

impl Shared {
    pub fn replace(self: &Rc<Self>, ctx: &mut Context, parent: NodeId, new: NodeId, old: NodeId) -> JsResult<()> {
        if new == old {
            return Ok(());
        }
        if !self.doc().can_replace(new, old) {
            return Err(exception(ctx, "HierarchyRequestError", "The new child cannot take this place in the tree."));
        }
        let (added, was_connected) = self.incoming(new);
        self.set_owner(&[old], self.owner_document(parent));
        self.doc_mut().replace(new, old);
        self.touch(ctx);
        self.removed(ctx, &[old]);
        self.entered(ctx, &added, was_connected);
        Ok(())
    }
}

fn contains(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    if let Some(r) = elsewhere(ctx, this, args, contains) {
        return r;
    }
    let h = this_node(ctx, this)?;
    let other = if args.at(0).is_nullish() { None } else { Some(any_node_arg(ctx, args, 0)?) };
    Ok(other.is_some_and(|o| Rc::ptr_eq(&h.s, &o.s) && h.s.doc().contains(h.id, o.id)).into())
}
fn has_child_nodes(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    Ok(h.s.doc().node(h.id).first_child().is_some().into())
}
fn is_connected(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let doc = h.s.doc();
    Ok((doc.is_connected(h.id) || is_document(&doc, doc.composed_ancestors(h.id).last().unwrap_or(h.id))).into())
}
fn compare_position(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    if let Some(r) = elsewhere(ctx, this, args, compare_position) {
        return r;
    }
    let h = this_node(ctx, this)?;
    let other = any_node_arg(ctx, args, 0)?;
    if !Rc::ptr_eq(&h.s, &other.s) {
        return Ok(Value::Int(1 | 32 | 4));
    }
    let (other, doc) = (other.id, h.s.doc());
    Ok(Value::Int(match doc.compare_order(h.id, other) {
        Some(Ordering::Equal) => 0,
        Some(Ordering::Less) if doc.contains(h.id, other) => 4 | 16,
        Some(Ordering::Less) => 4,
        Some(Ordering::Greater) if doc.contains(other, h.id) => 2 | 8,
        Some(Ordering::Greater) => 2,
        // Any consistent order will do.
        None => 1 | 32 | if h.id < other { 4 } else { 2 },
    }))
}
fn clone_node(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let copy = h.s.doc_mut().clone_node(h.id, args.at(0).truthy());
    if is_document(&h.s.doc(), copy) {
        let info = h.s.info(h.id);
        h.s.infos.borrow_mut().insert(copy, info);
        return Ok(h.s.wrap(copy).into());
    }
    let document = h.s.owner_document(h.id);
    h.s.set_owner(&[copy], document);
    if document == h.s.doc().root() {
        h.s.upgrade_tree(ctx, copy);
    }
    Ok(h.s.wrap(copy).into())
}
fn normalize(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let texts: Vec<_> = h.s.doc().descendants(h.id).filter(|&n| h.s.doc().node(n).is_text()).collect();
    let mut texts = texts.into_iter().peekable();
    while let Some(n) = texts.next() {
        let len = crate::range::length(&h.s.doc(), n);
        if len == 0 {
            h.s.remove(ctx, n);
            continue;
        }
        let (mut last, mut more, mut merged) = (n, String::new(), Vec::new());
        while let Some(next) = texts.next_if(|&t| h.s.doc().node(last).next_sibling() == Some(t)) {
            merged.push((next, len + utf16_len(&more) as u32));
            more += h.s.doc().text(next).unwrap_or("");
            last = next;
        }
        if !merged.is_empty() {
            h.s.replace_text(ctx, n, len, 0, &more);
            for (old, at) in merged {
                crate::range::text_merged(&h.s, old, n, at);
                h.s.remove(ctx, old);
            }
        }
    }
    Ok(U)
}

pub fn equal(doc: &Document, a: NodeId, b: NodeId) -> bool {
    let same = match (&doc.node(a).kind, &doc.node(b).kind) {
        (NodeKind::Element(x), NodeKind::Element(y)) => {
            // The prefixes of attributes do not count.
            let same = |a: &nw_dom::Attribute, b: &nw_dom::Attribute| (&a.name.ns, &a.name.local, &a.value) == (&b.name.ns, &b.name.local, &b.value);
            let (a, b) = (x.attributes(), y.attributes());
            x.name() == y.name() && a.len() == b.len() && a.iter().all(|a| b.iter().any(|b| same(a, b)))
        }
        (NodeKind::Text(x), NodeKind::Text(y)) | (NodeKind::Comment(x), NodeKind::Comment(y)) => x == y,
        (NodeKind::Doctype(x), NodeKind::Doctype(y)) => x == y,
        (NodeKind::Instruction(t, x), NodeKind::Instruction(u, y)) => t == u && x == y,
        (NodeKind::Document, NodeKind::Document) | (NodeKind::Fragment { .. }, NodeKind::Fragment { .. }) => true,
        _ => false,
    };
    same && doc.children(a).count() == doc.children(b).count() && doc.children(a).zip(doc.children(b)).all(|(x, y)| equal(doc, x, y))
}
fn is_equal(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    if let Some(r) = elsewhere(ctx, this, args, is_equal) {
        return r;
    }
    let h = this_node(ctx, this)?;
    let other = if args.at(0).is_nullish() { None } else { Some(any_node_arg(ctx, args, 0)?) };
    Ok(other.is_some_and(|o| Rc::ptr_eq(&h.s, &o.s) && equal(&h.s.doc(), h.id, o.id)).into())
}
fn is_same(_: &mut Context, this: &Value, args: &[Value]) -> R {
    Ok(this.strict_eq(args.at(0)).into())
}
/// An optional name where null and "" are the same.
fn name_arg(ctx: &mut Context, args: &[Value]) -> JsResult<String> {
    need(ctx, args, 1)?;
    if args[0].is_nullish() { Ok(String::new()) } else { string(ctx, &args[0]) }
}
fn lookup_namespace(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let (h, prefix) = (this_node(ctx, this)?, name_arg(ctx, args)?);
    Ok(crate::xml::namespace_at(&h.s.doc(), h.id, &prefix).map_or(Value::Null, |n| js_str(&n)))
}
fn is_default_namespace(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let (h, ns) = (this_node(ctx, this)?, name_arg(ctx, args)?);
    Ok((crate::xml::namespace_at(&h.s.doc(), h.id, "").unwrap_or_default() == ns).into())
}
fn lookup_prefix(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let (h, ns) = (this_node(ctx, this)?, name_arg(ctx, args)?);
    let found = if ns.is_empty() { None } else { crate::xml::prefix_at(&h.s.doc(), h.id, &ns) };
    Ok(found.map_or(Value::Null, |p| js_str(&p)))
}
fn base_uri(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    Ok(js_str(&h.s.base_of(h.s.owner_document(h.id))))
}

// ---------------------------------------------------------------------------------------------
// ParentNode and ChildNode

fn append(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    if let Some(r) = elsewhere(ctx, this, args, append) {
        return r;
    }
    let h = this_node(ctx, this)?;
    let n = h.s.node_from_args(ctx, args)?;
    h.s.insert(ctx, h.id, n, None)?;
    Ok(U)
}
fn prepend(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    if let Some(r) = elsewhere(ctx, this, args, prepend) {
        return r;
    }
    let h = this_node(ctx, this)?;
    let n = h.s.node_from_args(ctx, args)?;
    let first = h.s.doc().node(h.id).first_child();
    h.s.insert(ctx, h.id, n, first)?;
    Ok(U)
}
fn replace_children(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    if let Some(r) = elsewhere(ctx, this, args, replace_children) {
        return r;
    }
    let h = this_node(ctx, this)?;
    let n = h.s.node_from_args(ctx, args)?;
    if !h.s.doc().can_insert(h.id, n, None) {
        return Err(exception(ctx, "HierarchyRequestError", "The new children cannot be inserted here."));
    }
    let old: Vec<_> = h.s.doc().children(h.id).collect();
    let (added, was_connected) = h.s.incoming(n);
    h.s.set_owner(&old, h.s.owner_document(h.id));
    h.s.doc_mut().replace_children(h.id, Some(n));
    h.s.touch(ctx);
    h.s.removed(ctx, &old);
    h.s.entered(ctx, &added, was_connected);
    Ok(U)
}
/// Moves a node of the page without taking it out, so that it keeps focus, frames, scroll positions and the like.
fn move_before(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    if let Some(r) = elsewhere(ctx, this, args, move_before) {
        return r;
    }
    let h = this_node(ctx, this)?;
    need(ctx, args, 2)?;
    let (node, before) = (node_arg(ctx, args, 0)?, opt_node_arg(ctx, args, 1)?);
    let error = {
        let doc = h.s.doc();
        let top = |n| doc.composed_ancestors(n).last().unwrap_or(n);
        let movable = doc.node(node).is_element() || doc.text(node).is_some();
        if before.is_some_and(|b| doc.parent(b) != Some(h.id)) {
            Some(("NotFoundError", "The node before which the node is to be moved is not a child of this node."))
        } else if !movable || top(node) != top(h.id) || !doc.can_insert(h.id, node, before) {
            Some(("HierarchyRequestError", "The node cannot be moved to this place in the tree."))
        } else {
            None
        }
    };
    if let Some((name, message)) = error {
        return Err(exception(ctx, name, message));
    }
    h.s.doc_mut().move_before(h.id, node, before);
    h.s.touch(ctx);
    h.s.moved(ctx, node);
    Ok(U)
}
/// The nearest sibling in a direction that is not among the arguments.
fn viable_sibling(h: &NodeHost, args: &[Value], next: bool) -> Option<NodeId> {
    let doc = h.s.doc();
    let step = |n: NodeId| if next { doc.node(n).next_sibling() } else { doc.node(n).prev_sibling() };
    let mut n = step(h.id);
    while let Some(id) = n {
        if !args.iter().filter_map(node_of).any(|a| a.id == id) {
            break;
        }
        n = step(id);
    }
    n
}
fn before(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    if let Some(r) = elsewhere(ctx, this, args, before) {
        return r;
    }
    let h = this_node(ctx, this)?;
    let Some(parent) = h.s.doc().parent(h.id) else { return Ok(U) };
    let prev = viable_sibling(h, args, false);
    let n = h.s.node_from_args(ctx, args)?;
    let at = match prev {
        Some(p) => h.s.doc().node(p).next_sibling(),
        None => h.s.doc().node(parent).first_child(),
    };
    h.s.insert(ctx, parent, n, at)?;
    Ok(U)
}
fn after(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    if let Some(r) = elsewhere(ctx, this, args, after) {
        return r;
    }
    let h = this_node(ctx, this)?;
    let Some(parent) = h.s.doc().parent(h.id) else { return Ok(U) };
    let next = viable_sibling(h, args, true);
    let n = h.s.node_from_args(ctx, args)?;
    h.s.insert(ctx, parent, n, next)?;
    Ok(U)
}
fn replace_with(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    if let Some(r) = elsewhere(ctx, this, args, replace_with) {
        return r;
    }
    let h = this_node(ctx, this)?;
    let Some(parent) = h.s.doc().parent(h.id) else { return Ok(U) };
    let next = viable_sibling(h, args, true);
    let n = h.s.node_from_args(ctx, args)?;
    if h.s.doc().parent(h.id) == Some(parent) {
        h.s.replace(ctx, parent, n, h.id)?;
    } else {
        h.s.insert(ctx, parent, n, next)?;
    }
    Ok(U)
}
fn remove(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    h.s.remove(ctx, h.id);
    Ok(U)
}

fn child_element_count(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    Ok(h.s.doc().child_elements(h.id).count().into())
}

fn selector(ctx: &mut Context, css: &Value) -> JsResult<nw_dom::selector::SelectorList> {
    let css = string(ctx, css)?;
    nw_dom::selector::parse_selector(&css).map_err(|_| exception(ctx, "SyntaxError", &format!("'{css}' is not a valid selector.")))
}
fn query_selector(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    need(ctx, args, 1)?;
    let sel = selector(ctx, &args[0])?;
    let found = h.s.doc().query_selector(h.id, &sel);
    Ok(node_value(&h.s, found))
}
fn query_selector_all(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    need(ctx, args, 1)?;
    let sel = selector(ctx, &args[0])?;
    let found = h.s.doc().query_selector_all(h.id, &sel);
    Ok(collection::fixed(&h.s, found).into())
}
pub fn matches(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    need(ctx, args, 1)?;
    let sel = selector(ctx, &args[0])?;
    Ok(h.s.doc().matches(h.id, &sel).into())
}
pub fn closest(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_element(ctx, this)?;
    need(ctx, args, 1)?;
    let sel = selector(ctx, &args[0])?;
    let found = h.s.doc().closest(h.id, &sel);
    Ok(node_value(&h.s, found))
}

pub fn parent_node_mixin(ctx: &Context, proto: &Object) {
    getters(
        ctx,
        proto,
        &[
            ("children", children),
            ("firstElementChild", first_element),
            ("lastElementChild", last_element),
            ("childElementCount", child_element_count),
        ],
    );
    methods(
        ctx,
        proto,
        &[
            ("append", 0, append),
            ("prepend", 0, prepend),
            ("replaceChildren", 0, replace_children),
            ("moveBefore", 2, move_before),
            ("querySelector", 1, query_selector),
            ("querySelectorAll", 1, query_selector_all),
        ],
    );
}
pub fn child_node_mixin(ctx: &Context, proto: &Object) {
    methods(ctx, proto, &[("before", 0, before), ("after", 0, after), ("replaceWith", 0, replace_with), ("remove", 0, remove)]);
}
/// Names that code in `onclick="..."` attributes reads as those of the page.
pub fn unscopables(ctx: &Context, proto: &Object, names: &str) {
    let o = ctx.new_object_with_proto(None);
    for name in names.split(' ') {
        ctx.def(&o, name, true, nw_js::ALL);
    }
    ctx.def(proto, nw_js::Sym::Unscopables, o, nw_js::CONFIGURABLE);
}
pub fn sibling_mixin(ctx: &Context, proto: &Object) {
    getters(ctx, proto, &[("nextElementSibling", next_element), ("previousElementSibling", previous_element)]);
}

// ---------------------------------------------------------------------------------------------
// CharacterData

fn length(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let doc = h.s.doc();
    Ok(utf16_len(doc.text(h.id).unwrap_or("")).into())
}

/// The `offset, count` arguments.
fn char_range(ctx: &mut Context, h: &NodeHost, args: &[Value], count: bool) -> JsResult<(u32, u32)> {
    let offset = u32_arg(ctx, args, 0)?;
    let count = if count { u32_arg(ctx, args, 1)? } else { 0 };
    if offset > crate::range::length(&h.s.doc(), h.id) {
        return Err(exception(ctx, "IndexSizeError", "The offset is larger than the node's length."));
    }
    Ok((offset, count))
}
fn substring_data(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let (at, count) = char_range(ctx, h, args, true)?;
    let doc = h.s.doc();
    let text = doc.text(h.id).unwrap_or("");
    Ok(js_str(&text[byte_at(text, at as usize)..byte_at(text, at.saturating_add(count) as usize)]))
}
fn append_data(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let new = str_arg(ctx, args, 0)?;
    let end = crate::range::length(&h.s.doc(), h.id);
    h.s.replace_text(ctx, h.id, end, 0, &new);
    Ok(U)
}
fn splice(ctx: &mut Context, h: &NodeHost, args: &[Value], count: bool, new: &str) -> R {
    let (at, count) = char_range(ctx, h, args, count)?;
    h.s.replace_text(ctx, h.id, at, count, new);
    Ok(U)
}
fn insert_data(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let new = str_arg(ctx, args, 1)?;
    splice(ctx, h, args, false, &new)
}
fn delete_data(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    splice(ctx, h, args, true, "")
}
fn replace_data(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let new = str_arg(ctx, args, 2)?;
    splice(ctx, h, args, true, &new)
}
fn split_text(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let (at, _) = char_range(ctx, h, args, false)?;
    let rest = h.s.split_text(ctx, h.id, at)?;
    Ok(h.s.wrap(rest).into())
}
fn whole_text(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let doc = h.s.doc();
    let mut n = h.id;
    while let Some(p) = doc.node(n).prev_sibling().filter(|&p| doc.node(p).is_text()) {
        n = p;
    }
    let run = std::iter::successors(Some(n), |&n| doc.node(n).next_sibling()).map_while(|n| doc.node(n).as_text());
    Ok(js_str(&run.collect::<String>()))
}

fn new_text(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> R {
    let proto = ctor_proto(ctx, nt)?;
    let text = if args.at(0).is_undefined() { String::new() } else { string(ctx, &args[0])? };
    let s = shared(ctx);
    let id = s.doc_mut().create_text(&text);
    Ok(s.wrap_with(id, proto, false).into())
}
fn new_comment(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> R {
    let proto = ctor_proto(ctx, nt)?;
    let text = if args.at(0).is_undefined() { String::new() } else { string(ctx, &args[0])? };
    let s = shared(ctx);
    let id = s.doc_mut().create_comment(&text);
    Ok(s.wrap_with(id, proto, false).into())
}
fn new_fragment(ctx: &mut Context, _: &[Value], nt: Option<&Object>) -> R {
    let proto = ctor_proto(ctx, nt)?;
    let s = shared(ctx);
    let id = s.doc_mut().create_fragment();
    Ok(s.wrap_with(id, proto, false).into())
}
fn fragment_by_id(ctx: &mut Context, this: &Value, args: &[Value]) -> R {
    let h = this_node(ctx, this)?;
    let id = str_arg(ctx, args, 0)?;
    let found = {
        let doc = h.s.doc();
        doc.descendants(h.id).find(|&n| doc.element(n).is_some_and(|e| e.id().is_some_and(|i| **i == *id)))
    };
    Ok(node_value(&h.s, found))
}

fn doctype_field(ctx: &mut Context, this: &Value, f: fn(&nw_dom::Doctype) -> &str) -> R {
    let h = this_node(ctx, this)?;
    let doc = h.s.doc();
    Ok(match &doc.node(h.id).kind {
        NodeKind::Doctype(d) => js_str(f(d)),
        _ => U,
    })
}

/// `Node` down to `Text`, `Comment`, `DocumentFragment` and `DocumentType`.
pub fn setup(ctx: &mut Context, s: &Rc<Shared>, event_target: (&Object, &Object)) -> (Object, Object) {
    let node = class(ctx, "Node", Some(event_target), 0, illegal);
    let p = &node.1;
    constants(ctx, &node.0, p, NODE_TYPES);
    getters(
        ctx,
        p,
        &[
            ("nodeType", |ctx, this, _| {
                let h = this_node(ctx, this)?;
                Ok(node_type(&h.s.doc(), h.id).into())
            }),
            ("nodeName", node_name),
            ("parentNode", parent_node),
            ("parentElement", parent_element),
            ("firstChild", first_child),
            ("lastChild", last_child),
            ("nextSibling", next_sibling),
            ("previousSibling", previous_sibling),
            ("childNodes", child_nodes),
            ("ownerDocument", owner_document),
            ("isConnected", is_connected),
            ("baseURI", base_uri),
        ],
    );
    accessors(ctx, p, &[("nodeValue", node_value_get, node_value_set), ("textContent", text_content, set_text_content)]);
    methods(
        ctx,
        p,
        &[
            ("appendChild", 1, append_child),
            ("insertBefore", 2, insert_before),
            ("removeChild", 1, remove_child),
            ("replaceChild", 2, replace_child),
            ("hasChildNodes", 0, has_child_nodes),
            ("contains", 1, contains),
            ("compareDocumentPosition", 1, compare_position),
            ("cloneNode", 0, clone_node),
            ("normalize", 0, normalize),
            ("isEqualNode", 1, is_equal),
            ("isSameNode", 1, is_same),
            ("getRootNode", 0, root_node),
            ("lookupNamespaceURI", 1, lookup_namespace),
            ("lookupPrefix", 1, lookup_prefix),
            ("isDefaultNamespace", 1, is_default_namespace),
        ],
    );
    let parent = (&node.0, &node.1);

    let data = class(ctx, "CharacterData", Some(parent), 0, illegal);
    accessors(ctx, &data.1, &[("data", node_value_get, node_value_set)]);
    getters(ctx, &data.1, &[("length", length)]);
    methods(
        ctx,
        &data.1,
        &[
            ("substringData", 2, substring_data),
            ("appendData", 1, append_data),
            ("insertData", 2, insert_data),
            ("deleteData", 2, delete_data),
            ("replaceData", 3, replace_data),
        ],
    );
    child_node_mixin(ctx, &data.1);
    sibling_mixin(ctx, &data.1);
    unscopables(ctx, &data.1, "after before remove replaceWith");
    let data = (&data.0, &data.1);
    let text = class(ctx, "Text", Some(data), 0, new_text);
    getters(ctx, &text.1, &[("wholeText", whole_text)]);
    methods(ctx, &text.1, &[("splitText", 1, split_text)]);
    class(ctx, "CDATASection", Some((&text.0, &text.1)), 0, illegal);
    let comment = class(ctx, "Comment", Some(data), 0, new_comment);
    let instruction = class(ctx, "ProcessingInstruction", Some(data), 0, illegal);
    getters(ctx, &instruction.1, &[("target", node_name)]);

    let fragment = class(ctx, "DocumentFragment", Some(parent), 0, new_fragment);
    parent_node_mixin(ctx, &fragment.1);
    unscopables(ctx, &fragment.1, "append prepend replaceChildren");
    methods(ctx, &fragment.1, &[("getElementById", 1, fragment_by_id)]);

    let doctype = class(ctx, "DocumentType", Some(parent), 0, illegal);
    getters(
        ctx,
        &doctype.1,
        &[
            ("name", |ctx, this, _| doctype_field(ctx, this, |d| &d.name)),
            ("publicId", |ctx, this, _| doctype_field(ctx, this, |d| &d.public_id)),
            ("systemId", |ctx, this, _| doctype_field(ctx, this, |d| &d.system_id)),
        ],
    );
    child_node_mixin(ctx, &doctype.1);
    let mut classes = s.classes.borrow_mut();
    for (name, proto) in [
        ("Text", text.1),
        ("Comment", comment.1),
        ("ProcessingInstruction", instruction.1),
        ("DocumentFragment", fragment.1),
        ("DocumentType", doctype.1),
    ] {
        classes.insert(name, proto);
    }
    drop(classes);
    node
}
