//! Shadow trees, slots and the flat tree that styles and boxes follow.
//!
//! A shadow root is a node without a parent that knows its host. Its tree is connected exactly
//! when the host is.

use crate::tree::*;
use rustc_hash::FxHashMap;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShadowOptions {
    pub closed: bool,
    pub delegates_focus: bool,
    /// Slots are filled with `assign()` instead of by name.
    pub manual: bool,
    pub clonable: bool,
    pub serializable: bool,
}

#[derive(Debug)]
pub struct ShadowRoot {
    pub(crate) host: NodeId,
    pub(crate) options: ShadowOptions,
    /// What `slot.assign()` asked for.
    manual: Vec<(NodeId, Vec<NodeId>)>,
    /// Only kept while connected.
    slots: RefCell<Option<Rc<Slots>>>,
}
impl ShadowRoot {
    pub fn host(&self) -> NodeId {
        self.host
    }
    pub fn options(&self) -> ShadowOptions {
        self.options
    }
}

/// Which children of the host go into which slot.
#[derive(Debug, Default)]
pub struct Slots {
    nodes: FxHashMap<NodeId, Vec<NodeId>>,
    slot: FxHashMap<NodeId, NodeId>,
}

/// Walks the children of a node in the flat tree without borrowing the document.
pub struct FlatCursor {
    next: Option<NodeId>,
    list: Option<(Rc<Slots>, NodeId, usize)>,
}

/// Elements that can be shadow hosts besides custom elements.
const HOSTS: &[&str] = &[
    "article", "aside", "blockquote", "body", "div", "footer", "h1", "h2", "h3", "h4", "h5", "h6", "header", "main", "nav", "p", "section", "span",
];

impl Document {
    /// `None` if the element cannot be a host or already is one.
    pub fn attach_shadow(&mut self, host: NodeId, options: ShadowOptions) -> Option<NodeId> {
        let e = self.element(host)?;
        if !e.is_html() || !(e.name.local.contains('-') || HOSTS.contains(&&*e.name.local)) {
            return None;
        }
        self.attach_internal_shadow(host, options)
    }
    /// The same for any element. For what browsers build from other elements themselves.
    pub fn attach_internal_shadow(&mut self, host: NodeId, options: ShadowOptions) -> Option<NodeId> {
        if self.element(host)?.shadow.is_some() {
            return None;
        }
        let root = self.alloc(NodeKind::Shadow(Box::new(ShadowRoot { host, options, manual: Vec::new(), slots: RefCell::default() })));
        self.element_mut(host).shadow = Some(root);
        if self.is_connected(host) {
            self.connect_shadow(root, true);
            // The children are no longer rendered in place.
            self.mark_style_dirty(host, true);
            self.mark_boxes_dirty(host);
        }
        Some(root)
    }

    /// The shadow root of an element, open or closed.
    pub fn shadow_root(&self, host: NodeId) -> Option<NodeId> {
        self.element(host)?.shadow
    }
    /// The data of a shadow root.
    pub fn as_shadow(&self, root: NodeId) -> Option<&ShadowRoot> {
        match &self.get(root)?.kind {
            NodeKind::Shadow(s) => Some(s),
            _ => None,
        }
    }
    fn host(&self, root: NodeId) -> Option<NodeId> {
        self.as_shadow(root).map(|s| s.host)
    }
    /// The shadow root whose tree contains `id`.
    pub fn containing_shadow(&self, id: NodeId) -> Option<NodeId> {
        let flags = self.node(id).flags;
        if flags.contains(NodeFlags::CONNECTED) && !flags.contains(NodeFlags::IN_SHADOW) {
            return None;
        }
        let root = self.root_of(id);
        self.as_shadow(root).map(|_| root)
    }

    /// The parent, or the host of a shadow root.
    pub fn composed_parent(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).parent.or_else(|| self.host(id))
    }
    /// The node, its ancestors, and those around the shadow trees it is in.
    pub fn composed_ancestors(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(Some(id), |&n| self.composed_parent(n))
    }
    /// All nodes below `id`, those in shadow trees included.
    pub fn composed_descendants(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let (mut scope, mut next, mut outer) = (id, self.node(id).first_child, Vec::new());
        if let Some(r) = self.shadow_root(id) {
            outer.push((scope, next));
            (scope, next) = (r, self.node(r).first_child);
        }
        std::iter::from_fn(move || {
            while next.is_none() {
                (scope, next) = outer.pop()?;
            }
            let n = next?;
            next = self.next_in(scope, n);
            if let Some(r) = self.shadow_root(n) {
                outer.push((scope, next));
                (scope, next) = (r, self.node(r).first_child);
            }
            Some(n)
        })
    }

    // -----------------------------------------------------------------------------------------
    // Slots

    fn is_slot(&self, id: NodeId) -> bool {
        self.element(id).is_some_and(|e| e.is("slot"))
    }

    fn slots(&self, root: NodeId) -> Rc<Slots> {
        let Some(s) = self.as_shadow(root) else { return Rc::default() };
        if let Some(slots) = &*s.slots.borrow() {
            return slots.clone();
        }
        let mut found = Slots::default();
        if s.options.manual {
            for (slot, nodes) in &s.manual {
                let ok = |n: &&NodeId| self.get(**n).is_some_and(|x| x.parent == Some(s.host));
                if self.get(*slot).is_some() && self.root_of(*slot) == root {
                    found.nodes.insert(*slot, nodes.iter().filter(ok).copied().collect());
                }
            }
        } else {
            let mut by_name: FxHashMap<&str, NodeId> = FxHashMap::default();
            for n in self.descendants(root).filter(|&n| self.is_slot(n)) {
                by_name.entry(self.attr(n, "name").unwrap_or("")).or_insert(n);
            }
            for c in self.children(s.host) {
                let name = match &self.node(c).kind {
                    NodeKind::Element(e) => e.attr("slot").unwrap_or(""),
                    NodeKind::Text(_) => "",
                    _ => continue,
                };
                if let Some(slot) = by_name.get(name) {
                    found.nodes.entry(*slot).or_default().push(c);
                }
            }
        }
        found.slot = found.nodes.iter().flat_map(|(s, l)| l.iter().map(|n| (*n, *s))).collect();
        let found = Rc::new(found);
        if self.is_connected(root) {
            *s.slots.borrow_mut() = Some(found.clone());
        }
        found
    }

    /// The slot a child of a shadow host is shown in.
    pub fn assigned_slot(&self, id: NodeId) -> Option<NodeId> {
        let root = self.shadow_root(self.node(id).parent?)?;
        self.slots(root).slot.get(&id).copied()
    }
    /// `slot.assignedNodes()`
    pub fn assigned_nodes(&self, slot: NodeId) -> Vec<NodeId> {
        self.containing_shadow(slot).and_then(|r| self.slots(r).nodes.get(&slot).cloned()).unwrap_or_default()
    }
    /// `slot.assign()`
    pub fn assign_slot(&mut self, slot: NodeId, nodes: Vec<NodeId>) {
        let Some(root) = self.containing_shadow(slot) else { return };
        let NodeKind::Shadow(s) = &mut self.node_mut(root).kind else { return };
        s.manual.iter_mut().for_each(|(_, l)| l.retain(|n| !nodes.contains(n)));
        s.manual.retain(|(s, _)| *s != slot);
        s.manual.push((slot, nodes));
        self.slots_changed(root);
    }

    /// The children of the host or the slots of a shadow tree changed.
    pub(crate) fn slots_changed(&mut self, root: NodeId) {
        let Some(s) = self.as_shadow(root) else { return };
        let (host, old) = (s.host, s.slots.take());
        if !self.is_connected(host) {
            return;
        }
        if !self.track.slots.iter().any(|x| x.0 == root) {
            self.track.slots.push((root, old.clone()));
        }
        if old.is_some() {
            let slots: Vec<_> = self.descendants(root).filter(|&n| self.is_slot(n)).collect();
            slots.into_iter().for_each(|n| self.mark_boxes_dirty(n));
        }
        self.mark_style_dirty(host, true);
        self.mark_boxes_dirty(host);
    }

    /// Slots whose content changed since the last call, for `slotchange` events.
    pub fn take_slot_changes(&mut self) -> Vec<NodeId> {
        let mut out = Vec::new();
        for (root, old) in std::mem::take(&mut self.track.slots) {
            if self.get(root).is_none() || !self.is_connected(root) {
                continue;
            }
            let (old, new) = (old.unwrap_or_default(), self.slots(root));
            let nodes = |s: &Slots, n| s.nodes.get(&n).cloned().unwrap_or_default();
            out.extend(self.descendants(root).filter(|&n| self.is_slot(n) && nodes(&old, n) != nodes(&new, n)));
        }
        out
    }
    pub fn has_slot_changes(&self) -> bool {
        !self.track.slots.is_empty()
    }

    // -----------------------------------------------------------------------------------------
    // The flat tree

    pub fn flat_cursor(&self, id: NodeId) -> FlatCursor {
        if let Some(e) = self.element(id) {
            if let Some(root) = e.shadow {
                return FlatCursor { next: self.node(root).first_child, list: None };
            }
            if e.is("slot")
                && let Some(root) = self.containing_shadow(id)
            {
                let slots = self.slots(root);
                if slots.nodes.get(&id).is_some_and(|l| !l.is_empty()) {
                    return FlatCursor { next: None, list: Some((slots, id, 0)) };
                }
            }
        }
        FlatCursor { next: self.node(id).first_child, list: None }
    }
    pub fn advance(&self, c: &mut FlatCursor) -> Option<NodeId> {
        if let Some((slots, id, i)) = &mut c.list {
            *i += 1;
            return slots.nodes[id].get(*i - 1).copied();
        }
        let n = c.next?;
        c.next = self.node(n).next_sibling;
        Some(n)
    }
    /// Children as rendered: of the shadow root for hosts, the assigned nodes for slots.
    pub fn flat_children(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut c = self.flat_cursor(id);
        std::iter::from_fn(move || self.advance(&mut c))
    }

    /// All nodes rendered below `id`, in order.
    pub fn flat_descendants(&self, id: NodeId) -> Vec<NodeId> {
        let (mut out, mut stack) = (Vec::new(), vec![self.flat_cursor(id)]);
        while let Some(c) = stack.last_mut() {
            match self.advance(c) {
                Some(n) => {
                    out.push(n);
                    stack.push(self.flat_cursor(n));
                }
                None => drop(stack.pop()),
            }
        }
        out
    }

    /// The parent as rendered. Children of a host that are in no slot count as below the host.
    pub fn flat_parent(&self, id: NodeId) -> Option<NodeId> {
        let p = self.node(id).parent?;
        if let NodeKind::Shadow(s) = &self.node(p).kind {
            return Some(s.host);
        }
        if self.shadow_root(p).is_some() { self.assigned_slot(id).or(Some(p)) } else { Some(p) }
    }
    pub fn flat_parent_element(&self, id: NodeId) -> Option<NodeId> {
        self.flat_parent(id).filter(|&p| self.node(p).is_element())
    }
    pub fn flat_ancestors(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(Some(id), |&n| self.flat_parent(n))
    }

    /// Where dirty marks go next. While the slots are unknown, the whole host is dirty anyway.
    pub(crate) fn mark_parent(&self, id: NodeId) -> Option<NodeId> {
        let Some(p) = self.node(id).parent else { return self.host(id) };
        let slot = self.shadow_root(p).and_then(|r| self.as_shadow(r)?.slots.borrow().as_ref()?.slot.get(&id).copied());
        slot.or(Some(p))
    }

    /// Children of a host or slot that are not rendered.
    pub(crate) fn hidden_children(&self, id: NodeId) -> Vec<NodeId> {
        let Some(e) = self.element(id) else { return vec![] };
        match e.shadow {
            Some(r) => {
                let slots = self.slots(r);
                self.children(id).filter(|c| !slots.slot.contains_key(c)).collect()
            }
            None if e.is("slot") && !self.assigned_nodes(id).is_empty() => self.children(id).collect(),
            None => vec![],
        }
    }

    // -----------------------------------------------------------------------------------------
    // Lookup by scope

    /// `getElementById` of a document or shadow root.
    pub fn element_by_id_in(&self, root: NodeId, id: &str) -> Option<NodeId> {
        if root == self.root {
            return self.get_element_by_id(id);
        }
        self.descendants(root).find(|&n| self.element(n).is_some_and(|e| e.id.as_ref().is_some_and(|i| **i == *id)))
    }
    /// The element an id reference on `from` means.
    pub fn element_by_id_near(&self, from: NodeId, id: &str) -> Option<NodeId> {
        self.element_by_id_in(self.containing_shadow(from).unwrap_or(self.root), id)
    }
}
