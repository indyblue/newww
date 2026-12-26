//! The `DOM` domain. The client has a copy of the parts of the tree it asked for, which must be
//! kept up to date.

use super::{Answer, Devtools, number, shown, text};
use crate::shared::*;
use nw_dom::{Document, MutationRecord, NodeId, NodeKind};
use nw_inspect::{Client, Json, json};
use nw_js::{Context, Value};
use rustc_hash::{FxHashMap, FxHashSet};
use std::rc::Rc;

/// Ids are the same whether the client has the node or not.
pub fn number_of(id: NodeId) -> u64 {
    id.to_bits()
}
fn node_with(s: &Shared, number: &Json) -> Option<NodeId> {
    NodeId::from_bits(number.as_u64()?).filter(|n| s.doc().get(*n).is_some())
}

/// `div#id.class`
pub fn describe(doc: &Document, id: NodeId) -> String {
    match &doc.node(id).kind {
        NodeKind::Element(e) => {
            let mut out = e.local_name().to_string();
            out.extend(e.id().map(|i| format!("#{i}")));
            out.extend(e.classes().iter().map(|c| format!(".{c}")));
            out
        }
        _ => name(doc, id),
    }
}
fn name(doc: &Document, id: NodeId) -> String {
    match &doc.node(id).kind {
        NodeKind::Element(e) if e.is_html() => e.local_name().to_ascii_uppercase().to_string(),
        NodeKind::Element(e) => nw_dom::html::qualified(e.name()),
        NodeKind::Text(_) => "#text".into(),
        NodeKind::Comment(_) => "#comment".into(),
        NodeKind::Doctype(d) => d.name.to_string(),
        NodeKind::Document => "#document".into(),
        NodeKind::Fragment { .. } | NodeKind::Shadow(_) => "#document-fragment".into(),
    }
}

/// The levels to include below the children; -1 stays all.
fn below(depth: i64) -> i64 {
    if depth < 0 { -1 } else { (depth - 1).max(0) }
}

/// What the client has of a node.
#[derive(Default)]
struct Copy {
    /// `None` if it only knows how many there are.
    children: Option<Vec<NodeId>>,
    count: usize,
    shadow: Option<NodeId>,
    content: Option<NodeId>,
}

#[derive(Default)]
pub struct Known {
    copies: FxHashMap<NodeId, Copy>,
    /// Nodes with other children, attributes, and text than before.
    children: FxHashSet<NodeId>,
    attributes: Vec<(NodeId, String)>,
    texts: Vec<NodeId>,
    searches: Vec<(String, Vec<NodeId>)>,
    next_search: u32,
}

impl Known {
    pub fn note(&mut self, records: &[MutationRecord]) {
        for r in records {
            match r {
                MutationRecord::ChildList { target, .. } => {
                    self.children.insert(*target);
                }
                MutationRecord::Attributes { target, name, .. } => {
                    let entry = (*target, nw_dom::html::qualified(name));
                    if self.copies.contains_key(target) && !self.attributes.contains(&entry) {
                        self.attributes.push(entry);
                    }
                }
                MutationRecord::CharacterData { target, .. } => {
                    if !self.texts.contains(target) {
                        self.texts.push(*target);
                    }
                }
            }
        }
    }
    fn forget(&mut self, id: NodeId) {
        let mut todo = vec![id];
        while let Some(id) = todo.pop() {
            if let Some(c) = self.copies.remove(&id) {
                todo.extend(c.children.into_iter().flatten().chain(c.shadow).chain(c.content));
            }
        }
    }
}

/// Describes nodes and notes that the client has them, unless there is nothing to note it in.
struct Writer<'a> {
    s: &'a Shared,
    doc: &'a Document,
    known: Option<&'a mut Known>,
    frame: &'a str,
}

impl Writer<'_> {
    /// `depth` is how many levels of children to include, -1 for all.
    fn node(&mut self, id: NodeId, depth: i64) -> Json {
        let doc = self.doc;
        let node = doc.node(id);
        let known = self.known.is_some();
        let (kind, value) = match &node.kind {
            NodeKind::Element(_) => (1, ""),
            NodeKind::Text(t) => (3, &**t),
            NodeKind::Comment(t) => (8, &**t),
            NodeKind::Document => (9, ""),
            NodeKind::Doctype(_) => (10, ""),
            NodeKind::Fragment { .. } | NodeKind::Shadow(_) => (11, ""),
        };
        let mut out = json!({ "nodeId": if known { number_of(id) } else { 0 }, "backendNodeId": number_of(id), "nodeType": kind,
            "nodeName": name(doc, id), "localName": "", "nodeValue": value });
        let mut copy = Copy::default();
        if let Some(p) = doc.parent(id) {
            out["parentId"] = number_of(p).into();
        }
        match &node.kind {
            NodeKind::Element(e) => {
                out["localName"] = nw_dom::html::qualified(e.name()).into();
                let attributes = e.attributes().iter().flat_map(|a| [nw_dom::html::qualified(&a.name), a.value.to_string()]);
                out["attributes"] = attributes.collect::<Vec<_>>().into();
                if e.is_svg() {
                    out["isSVG"] = true.into();
                }
                if e.is("html") {
                    out["frameId"] = self.frame.into();
                }
                copy.shadow = doc.shadow_root(id);
                if let Some(r) = copy.shadow {
                    out["shadowRoots"] = json!([self.node(r, below(depth))]);
                }
                copy.content = e.template_content();
                if let Some(c) = copy.content {
                    out["templateContent"] = self.node(c, below(depth));
                }
            }
            NodeKind::Shadow(r) => out["shadowRootType"] = if r.options().closed { "closed" } else { "open" }.into(),
            NodeKind::Document => {
                let url = self.s.location.href();
                out["documentURL"] = url.clone().into();
                out["baseURL"] = url.into();
                out["xmlVersion"] = "".into();
                out["compatibilityMode"] = match doc.quirks_mode() {
                    nw_dom::QuirksMode::Quirks => "QuirksMode",
                    nw_dom::QuirksMode::LimitedQuirks => "LimitedQuirksMode",
                    nw_dom::QuirksMode::NoQuirks => "NoQuirksMode",
                }
                .into();
            }
            NodeKind::Doctype(d) => {
                out["publicId"] = d.public_id.to_string().into();
                out["systemId"] = d.system_id.to_string().into();
            }
            _ => {}
        }
        if matches!(kind, 1 | 9 | 11) {
            let children: Vec<_> = shown(doc, id).collect();
            out["childNodeCount"] = children.len().into();
            copy.count = children.len();
            // The text of an element is shown in one line with it.
            let one_text = matches!(children[..], [t] if doc.node(t).is_text());
            if depth != 0 || one_text {
                out["children"] = children.iter().map(|&c| self.node(c, below(depth))).collect();
                copy.children = Some(children);
            }
        }
        if let Some(k) = &mut self.known {
            k.copies.insert(id, copy);
        }
        out
    }
}

/// The node that has another one as a child, a shadow root or the content of a template.
fn holder(doc: &Document, id: NodeId) -> Option<NodeId> {
    match &doc.node(id).kind {
        NodeKind::Shadow(r) => Some(r.host()),
        NodeKind::Fragment { host } => *host,
        _ => doc.parent(id),
    }
}

impl Devtools {
    /// Sends the children of a node the client has.
    fn send_children(&self, s: &Shared, c: &Client, id: NodeId, depth: i64) {
        let mut known = self.nodes.borrow_mut();
        let doc = s.doc();
        let have = known.copies.get(&id).and_then(|k| k.children.clone());
        if let Some(children) = have {
            drop((known, doc));
            if depth != 1 {
                children.into_iter().for_each(|n| self.send_children(s, c, n, below(depth)));
            }
            return;
        }
        if depth == 0 || !matches!(doc.node(id).kind, NodeKind::Element(_) | NodeKind::Document | NodeKind::Fragment { .. } | NodeKind::Shadow(_)) {
            return;
        }
        let children: Vec<_> = shown(&doc, id).collect();
        let mut w = Writer { s, doc: &doc, known: Some(&mut known), frame: c.frame() };
        let nodes: Vec<_> = children.iter().map(|&n| w.node(n, below(depth))).collect();
        let copy = known.copies.entry(id).or_default();
        (copy.count, copy.children) = (children.len(), Some(children));
        c.event("DOM.setChildNodes", json!({ "parentId": number_of(id), "nodes": nodes }));
    }

    /// Makes sure that the client has a node.
    fn push(&self, s: &Shared, c: &Client, id: NodeId) -> u64 {
        let path: Vec<_> = {
            let doc = s.doc();
            std::iter::successors(Some(id), |&n| holder(&doc, n)).collect()
        };
        let top = *path.last().unwrap();
        if !self.nodes.borrow().copies.contains_key(&top) {
            let mut known = self.nodes.borrow_mut();
            let doc = s.doc();
            let node = Writer { s, doc: &doc, known: Some(&mut known), frame: c.frame() }.node(top, 0);
            c.event("DOM.setChildNodes", json!({ "parentId": 0, "nodes": [node] }));
        }
        for n in path[1..].iter().rev() {
            self.send_children(s, c, *n, 1);
        }
        if self.nodes.borrow().copies.contains_key(&id) { number_of(id) } else { 0 }
    }

    pub fn flush_nodes(&self, s: &Shared, c: &Client) {
        let mut known = self.nodes.borrow_mut();
        if known.copies.is_empty() {
            return;
        }
        let doc = s.doc();
        for id in std::mem::take(&mut known.texts) {
            let Some(t) = doc.get(id).and_then(|n| n.as_text()) else { continue };
            if known.copies.contains_key(&id) {
                c.event("DOM.characterDataModified", json!({ "nodeId": number_of(id), "characterData": t }));
            }
            // It may have become, or stopped to be, only white space.
            known.children.extend(doc.parent(id));
        }
        for (id, name) in std::mem::take(&mut known.attributes) {
            let Some(e) = doc.get(id).and_then(|n| n.as_element()) else { continue };
            match e.attributes().iter().find(|a| nw_dom::html::qualified(&a.name) == name) {
                Some(a) => c.event("DOM.attributeModified", json!({ "nodeId": number_of(id), "name": name, "value": a.value.to_string() })),
                None => c.event("DOM.attributeRemoved", json!({ "nodeId": number_of(id), "name": name })),
            }
        }
        let changed: Vec<_> = std::mem::take(&mut known.children).into_iter().filter(|n| known.copies.contains_key(n)).collect();
        // Nodes that move must leave their old place before they appear in the new one.
        for &id in &changed {
            let now: FxHashSet<_> = if doc.get(id).is_some() { shown(&doc, id).collect() } else { FxHashSet::default() };
            let Some(old) = known.copies.get_mut(&id).and_then(|k| k.children.as_mut()) else { continue };
            let gone: Vec<_> = old.extract_if(.., |n| !now.contains(n)).collect();
            for n in gone {
                known.forget(n);
                c.event("DOM.childNodeRemoved", json!({ "parentNodeId": number_of(id), "nodeId": number_of(n) }));
            }
        }
        for &id in changed.iter().filter(|n| doc.get(**n).is_some()) {
            let now: Vec<_> = shown(&doc, id).collect();
            let Some(copy) = known.copies.get_mut(&id) else { continue };
            let Some(mut have) = copy.children.take() else {
                if std::mem::replace(&mut copy.count, now.len()) != now.len() {
                    c.event("DOM.childNodeCountUpdated", json!({ "nodeId": number_of(id), "childNodeCount": now.len() }));
                }
                continue;
            };
            let mut there: FxHashSet<_> = have.iter().copied().collect();
            for (i, &n) in now.iter().enumerate() {
                if have.get(i) == Some(&n) {
                    continue;
                }
                if !there.insert(n) {
                    have.retain(|h| *h != n);
                    known.forget(n);
                    c.event("DOM.childNodeRemoved", json!({ "parentNodeId": number_of(id), "nodeId": number_of(n) }));
                }
                have.insert(i, n);
                let node = Writer { s, doc: &doc, known: Some(&mut known), frame: c.frame() }.node(n, 0);
                let previous = i.checked_sub(1).map_or(0, |i| number_of(now[i]));
                c.event("DOM.childNodeInserted", json!({ "parentNodeId": number_of(id), "previousNodeId": previous, "node": node }));
            }
            let copy = known.copies.entry(id).or_default();
            (copy.count, copy.children) = (now.len(), Some(now));
        }
        // Attaching a shadow root is not a mutation.
        let new: Vec<_> = known.copies.iter().filter(|(_, k)| k.shadow.is_none()).filter_map(|(&n, _)| Some((n, doc.get(n).and_then(|_| doc.shadow_root(n))?))).collect();
        for (host, root) in new {
            let node = Writer { s, doc: &doc, known: Some(&mut known), frame: c.frame() }.node(root, 0);
            known.copies.entry(host).or_default().shadow = Some(root);
            c.event("DOM.shadowRootPushed", json!({ "hostId": number_of(host), "root": node }));
        }
    }

    /// The node a request is about, by any of the ways to name one.
    pub fn subject(&self, ctx: &mut Context, s: &Shared, c: &Client, p: &Json) -> Result<NodeId, String> {
        if let Some(o) = p["objectId"].as_str() {
            let v = c.value(ctx, o)?;
            return node_of(&v).map(|h| h.id).ok_or_else(|| "Object id doesn't reference a Node".into());
        }
        [&p["nodeId"], &p["backendNodeId"]].into_iter().find_map(|n| node_with(s, n)).ok_or_else(|| "Could not find node with given id".into())
    }

    pub fn dom(&self, ctx: &mut Context, s: &Rc<Shared>, c: &Client, method: &str, p: &Json) -> Option<Answer> {
        let depth = |default: i64| p["depth"].as_i64().unwrap_or(default);
        let subject = |ctx: &mut Context| self.subject(ctx, s, c, p);
        let done = Ok(json!({}));
        // Methods that work on a node fail without one.
        Some((|| match method {
            "enable" => {
                s.doc_mut().record_mutations(true);
                done
            }
            "disable" => {
                self.nodes.take();
                done
            }
            "getDocument" | "getFlattenedDocument" => {
                s.doc_mut().record_mutations(true);
                let mut known = self.nodes.borrow_mut();
                let searches = std::mem::take(&mut known.searches);
                *known = Known { searches, next_search: known.next_search, ..Known::default() };
                let doc = s.doc();
                Ok(json!({ "root": Writer { s, doc: &doc, known: Some(&mut known), frame: c.frame() }.node(doc.root(), depth(2)) }))
            }
            "requestChildNodes" => {
                let n = subject(ctx)?;
                self.push(s, c, n);
                self.send_children(s, c, n, depth(1));
                done
            }
            "describeNode" => {
                let n = subject(ctx)?;
                let doc = s.doc();
                Ok(json!({ "node": Writer { s, doc: &doc, known: None, frame: c.frame() }.node(n, depth(0)) }))
            }
            "resolveNode" => {
                let n = subject(ctx)?;
                let o = s.wrap(n);
                Ok(json!({ "object": c.remote(ctx, &o.into(), p["objectGroup"].as_str().unwrap_or("")) }))
            }
            "requestNode" => {
                let n = subject(ctx)?;
                Ok(json!({ "nodeId": self.push(s, c, n) }))
            }
            "pushNodesByBackendIdsToFrontend" => {
                let ids = p["backendNodeIds"].as_array().ok_or("backendNodeIds expected")?;
                let ids: Vec<_> = ids.iter().map(|i| node_with(s, i).map_or(0, |n| self.push(s, c, n))).collect();
                Ok(json!({ "nodeIds": ids }))
            }
            "querySelector" | "querySelectorAll" => {
                let n = subject(ctx)?;
                let list = nw_dom::selector::parse_selector(text(p, "selector")?).map_err(|_| "DOM Error while querying")?;
                let mut found = s.doc().query_selector_all(n, &list);
                if method == "querySelector" {
                    found.truncate(1);
                    return Ok(json!({ "nodeId": found.first().map_or(0, |n| self.push(s, c, *n)) }));
                }
                Ok(json!({ "nodeIds": found.into_iter().map(|n| self.push(s, c, n)).collect::<Vec<_>>() }))
            }
            // The Layout tab looks for flex and grid containers.
            "getNodesForSubtreeByStyle" => {
                let n = subject(ctx)?;
                let wanted: Vec<_> = p["computedStyles"].as_array().into_iter().flatten().filter_map(|w| Some((w["name"].as_str()?, w["value"].as_str()?))).collect();
                s.update_layout();
                let found: Vec<_> = {
                    let (doc, styles) = (s.doc(), s.styles.borrow());
                    let hit = |n: &NodeId| styles.style_of(*n).is_some_and(|x| wanted.iter().any(|(name, value)| nw_dom::get_property_value(x, name) == *value));
                    doc.composed_descendants(n).filter(hit).collect()
                };
                Ok(json!({ "nodeIds": found.into_iter().map(|n| self.push(s, c, n)).collect::<Vec<_>>() }))
            }
            "performSearch" => {
                let found = search(&s.doc(), text(p, "query")?);
                let mut known = self.nodes.borrow_mut();
                known.next_search += 1;
                let id = known.next_search.to_string();
                let count = found.len();
                known.searches.push((id.clone(), found));
                Ok(json!({ "searchId": id, "resultCount": count }))
            }
            "getSearchResults" => {
                let id = text(p, "searchId")?;
                let found = self.nodes.borrow().searches.iter().find(|x| x.0 == id).map(|x| x.1.clone()).ok_or("No search session with given id found")?;
                let (from, to) = (number(p, "fromIndex", 0.0) as usize, number(p, "toIndex", 0.0) as usize);
                let found = found.get(from..to).ok_or("Invalid search result range")?;
                let alive = |n: &NodeId| s.doc().get(*n).is_some();
                Ok(json!({ "nodeIds": found.iter().map(|n| if alive(n) { self.push(s, c, *n) } else { 0 }).collect::<Vec<_>>() }))
            }
            "discardSearchResults" => {
                let id = text(p, "searchId")?;
                self.nodes.borrow_mut().searches.retain(|x| x.0 != id);
                done
            }
            "getAttributes" => {
                let n = subject(ctx)?;
                let doc = s.doc();
                let e = doc.element(n).ok_or("Node is not an Element")?;
                Ok(json!({ "attributes": e.attributes().iter().flat_map(|a| [nw_dom::html::qualified(&a.name), a.value.to_string()]).collect::<Vec<_>>() }))
            }
            "setAttributeValue" => {
                let n = subject(ctx)?;
                self.set_attribute(ctx, s, n, text(p, "name")?, Some(text(p, "value")?))?;
                done
            }
            "removeAttribute" => {
                let n = subject(ctx)?;
                self.set_attribute(ctx, s, n, text(p, "name")?, None)?;
                done
            }
            // `text` has any number of attributes in HTML and replaces the one called `name`.
            "setAttributesAsText" => {
                let n = subject(ctx)?;
                let html = format!("<i {}></i>", text(p, "text")?);
                let parsed = {
                    let mut doc = s.doc_mut();
                    let f = doc.parse_fragment(n, &html);
                    let e = doc.child_elements(f).next().and_then(|e| doc.element(e));
                    e.map(|e| e.attributes().iter().map(|a| (nw_dom::html::qualified(&a.name), a.value.to_string())).collect::<Vec<_>>()).ok_or("Could not parse value as attributes")?
                };
                for (name, value) in &parsed {
                    self.set_attribute(ctx, s, n, name, Some(value))?;
                }
                if let Some(old) = p["name"].as_str().filter(|o| !o.is_empty() && !parsed.iter().any(|(n, _)| n.eq_ignore_ascii_case(o))) {
                    self.set_attribute(ctx, s, n, old, None)?;
                }
                done
            }
            "setNodeValue" => {
                let n = subject(ctx)?;
                if s.doc().text(n).is_none() {
                    return Err("Can only set value of text nodes".into());
                }
                s.set_text(ctx, n, text(p, "value")?);
                done
            }
            "removeNode" => {
                let n = subject(ctx)?;
                s.remove(ctx, n);
                done
            }
            "getOuterHTML" => {
                let n = subject(ctx)?;
                let doc = s.doc();
                let html = if doc.node(n).is_element() || doc.text(n).is_some() { doc.outer_html(n) } else { doc.inner_html(n) };
                Ok(json!({ "outerHTML": html }))
            }
            "setOuterHTML" => {
                let n = subject(ctx)?;
                self.set_outer_html(ctx, s, n, text(p, "outerHTML")?)?;
                done
            }
            // The new element takes attributes and children along.
            "setNodeName" => {
                let n = subject(ctx)?;
                let name = text(p, "name")?;
                if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return Err("Not a valid tag name".into());
                }
                let parent = s.doc().parent(n).ok_or("Cannot rename a detached node")?;
                let new = {
                    let mut doc = s.doc_mut();
                    let attributes: Vec<_> = doc.element(n).ok_or("Node is not an Element")?.attributes().to_vec();
                    let new = doc.create_element(&name.to_ascii_lowercase());
                    attributes.into_iter().for_each(|a| doc.set_attribute_ns(new, a.name, &a.value));
                    new
                };
                let children: Vec<_> = s.doc().children(n).collect();
                let fail = |ctx: &mut Context, e: Value| ctx.describe_error(&e);
                for child in children {
                    s.insert(ctx, new, child, None).map_err(|e| fail(ctx, e))?;
                }
                s.replace(ctx, parent, new, n).map_err(|e| fail(ctx, e))?;
                self.flush_nodes(s, c);
                Ok(json!({ "nodeId": self.push(s, c, new) }))
            }
            "moveTo" | "copyTo" => {
                let mut n = subject(ctx)?;
                let target = node_with(s, &p["targetNodeId"]).ok_or("Could not find the target")?;
                let before = node_with(s, &p["insertBeforeNodeId"]);
                if method == "copyTo" {
                    n = s.doc_mut().clone_node(n, true);
                }
                s.insert(ctx, target, n, before).map_err(|e| ctx.describe_error(&e))?;
                self.flush_nodes(s, c);
                Ok(json!({ "nodeId": self.push(s, c, n) }))
            }
            "focus" => {
                let n = subject(ctx)?;
                if !s.can_focus(n) {
                    return Err("Element is not focusable".into());
                }
                s.set_focus(ctx, Some(n), true);
                done
            }
            "scrollIntoViewIfNeeded" => {
                let n = subject(ctx)?;
                if !s.with_layout(|l, doc| l.reveal(doc, n, l.bounding_rect(doc, n), None)).is_empty() {
                    s.scroll_to_node(n, crate::view::Align::Center, None);
                }
                done
            }
            // `$0` in the console
            "setInspectedNode" => {
                let n = subject(ctx)?;
                let (g, o) = (ctx.global(), s.wrap(n));
                ctx.def(&g, "$0", o, nw_js::CONFIGURABLE | nw_js::WRITABLE);
                done
            }
            "getBoxModel" => {
                let n = subject(ctx)?;
                let q = s.with_layout(|l, doc| l.quads(doc, n)).ok_or("Could not compute box model.")?;
                let r = s.bounding_rect(n);
                Ok(json!({ "model": { "margin": flat(&q[0]), "border": flat(&q[1]), "padding": flat(&q[2]), "content": flat(&q[3]),
                    "width": r.w.round(), "height": r.h.round() } }))
            }
            "getContentQuads" => {
                let n = subject(ctx)?;
                let rects = s.client_rects(n);
                Ok(json!({ "quads": rects.iter().map(|r| flat(&[(r.x, r.y), (r.right(), r.y), (r.right(), r.bottom()), (r.x, r.bottom())])).collect::<Vec<_>>() }))
            }
            "getNodeForLocation" => {
                let hit = s.hit_test(number(p, "x", 0.0), number(p, "y", 0.0)).ok_or("No node found at given location")?.node;
                Ok(json!({ "backendNodeId": number_of(hit), "frameId": c.frame(), "nodeId": self.push(s, c, hit) }))
            }
            "collectClassNamesFromSubtree" => {
                let n = subject(ctx)?;
                let doc = s.doc();
                let names: std::collections::BTreeSet<_> = doc.composed_descendants(n).chain([n]).filter_map(|n| doc.element(n)).flat_map(|e| e.classes()).map(|c| c.to_string()).collect();
                Ok(json!({ "classNames": names }))
            }
            "getTopLayerElements" | "getDetachedDomNodes" => Ok(json!({ "nodeIds": [], "detachedNodes": [] })),
            "markUndoableState" | "undo" | "redo" => done,
            _ => Err(String::new()),
        })())
        .filter(|r| r != &Err(String::new()))
    }

    fn set_attribute(&self, ctx: &mut Context, s: &Rc<Shared>, id: NodeId, name: &str, value: Option<&str>) -> Result<(), String> {
        let known = {
            let doc = s.doc();
            let e = doc.element(id).ok_or("Node is not an Element")?;
            e.attributes().iter().find(|a| nw_dom::html::qualified(&a.name).eq_ignore_ascii_case(name)).map(|a| a.name.clone())
        };
        if name.is_empty() || name.contains(|c: char| c.is_whitespace() || matches!(c, '>' | '/' | '=' | '"' | '\'' | '<')) {
            return Err("Not a valid attribute name".into());
        }
        match known {
            Some(name) => s.set_attr_ns(ctx, id, name, value),
            None => s.set_attr(ctx, id, &name.to_ascii_lowercase(), value),
        }
        Ok(())
    }

    fn set_outer_html(&self, ctx: &mut Context, s: &Rc<Shared>, id: NodeId, html: &str) -> Result<(), String> {
        let (parent, is_root, names) = {
            let doc = s.doc();
            let of = |n: &str| doc.child_elements(id).find(|c| doc.element(*c).is_some_and(|e| e.is(n)));
            (doc.parent(id), doc.document_element() == Some(id) || id == doc.root(), [("head", of("head")), ("body", of("body"))])
        };
        if is_root {
            // The parser needs the whole document to make sense of these.
            let new = nw_dom::Document::parse_html(html);
            for (name, old) in names {
                let (Some(old), Some(new)) = (old, if name == "head" { new.head() } else { new.body() }.map(|n| new.inner_html(n))) else { continue };
                s.set_inner_html(ctx, old, &new);
            }
            return Ok(());
        }
        let parent = parent.ok_or("Cannot edit a detached node")?;
        let named = |n: &str| s.doc().element(id).is_some_and(|e| e.is(n));
        if named("head") || named("body") {
            let new = nw_dom::Document::parse_html(html);
            let root = if named("head") { new.head() } else { new.body() }.ok_or("Could not parse the HTML")?;
            let attributes: Vec<_> = new.element(root).map(|e| e.attributes().to_vec()).unwrap_or_default();
            let old: Vec<_> = s.doc().element(id).map(|e| e.attributes().iter().map(|a| a.name.clone()).collect()).unwrap_or_default();
            old.into_iter().filter(|o| !attributes.iter().any(|a| a.name == *o)).for_each(|o| s.set_attr_ns(ctx, id, o, None));
            attributes.into_iter().for_each(|a| s.set_attr_ns(ctx, id, a.name, Some(&a.value)));
            s.set_inner_html(ctx, id, &new.inner_html(root));
            return Ok(());
        }
        let fragment = s.fragment(ctx, parent, html, true);
        s.replace(ctx, parent, fragment, id).map_err(|e| ctx.describe_error(&e))
    }
}

pub fn flat(q: &[(f32, f32); 4]) -> Vec<f32> {
    q.iter().flat_map(|p| [p.0, p.1]).collect()
}

/// Nodes with the text in a tag, an attribute or their text, or that match it as a selector.
fn search(doc: &Document, query: &str) -> Vec<NodeId> {
    let query = query.trim();
    let needle = query.to_lowercase();
    if needle.is_empty() {
        return vec![];
    }
    let tag = needle.trim_start_matches('<').trim_start_matches('/').trim_end_matches('>');
    let selected: FxHashSet<_> = nw_dom::selector::parse_selector(query).map(|l| doc.query_selector_all(doc.root(), &l).into_iter().collect()).unwrap_or_default();
    let has = |t: &str| t.to_lowercase().contains(&needle);
    let hit = |n: &NodeId| match &doc.node(*n).kind {
        NodeKind::Element(e) => selected.contains(n) || e.local_name().contains(tag) && !tag.is_empty() || e.attributes().iter().any(|a| has(&a.name.local) || has(&a.value)),
        NodeKind::Text(t) => has(t),
        NodeKind::Comment(t) => has(t),
        _ => false,
    };
    doc.composed_descendants(doc.root()).filter(hit).collect()
}
