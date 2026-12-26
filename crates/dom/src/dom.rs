//! DOM operations on `Document`: mutation, traversal, attributes, lifetime and element state.
//!
//! These are the primitive steps. Validity checks that throw in JS (hierarchy errors) are
//! exposed as [`Document::can_insert`]; the primitives only guard against corrupting the tree.

use crate::shadow::Slots;
use crate::stylesheet::DeclarationBlock;
use crate::tree::*;
use html5ever::{LocalName, QualName, local_name, ns};
use rustc_hash::{FxHashMap, FxHashSet};
use std::cmp::Ordering;
use std::rc::Rc;

/// A queued DOM change, in the shape `MutationObserver` needs.
#[derive(Clone, Debug, PartialEq)]
pub enum MutationRecord {
    ChildList { target: NodeId, added: Vec<NodeId>, removed: Vec<NodeId>, previous_sibling: Option<NodeId>, next_sibling: Option<NodeId> },
    Attributes { target: NodeId, name: QualName, old_value: Option<String> },
    CharacterData { target: NodeId, old_value: String },
}

/// What changed since the last style update, for selector-based invalidation.
#[derive(Clone, Debug)]
pub(crate) enum StyleChange {
    Class(NodeId, Atom),
    Id(NodeId, Atom),
    Attr(NodeId, Atom),
    State(NodeId, ElementState),
    /// Children were added, removed or (for `:empty`) became non-empty.
    Children(NodeId),
}

/// `Document` bookkeeping that is not the tree itself.
#[derive(Default)]
pub(crate) struct Tracking {
    pub record_mutations: bool,
    pub mutations: Vec<MutationRecord>,
    /// See `Document::force_state`.
    pub forced: FxHashMap<NodeId, ElementState>,
    pub style_changes: Vec<StyleChange>,
    /// Bumped by every change that can affect style, layout or painting.
    pub version: u64,
    /// Bumped when something scrolls.
    pub scrolls: u64,
    /// Trees whose `<style>`/`<link>`/`<base>` elements were added, removed or edited, by root.
    pub sheets_changed: FxHashSet<NodeId>,
    /// Shadow trees whose slots must be filled again, with what was in them.
    pub slots: Vec<(NodeId, Option<Rc<Slots>>)>,
    /// Roots of subtrees that left the document since the last style update.
    pub removed: Vec<NodeId>,
    /// Roots of detached trees that may have become unreachable.
    pub garbage: Vec<NodeId>,
}

/// Whether the first letter with a direction is a right-to-left one.
fn strong_direction(text: &str) -> Option<bool> {
    use unicode_bidi::BidiClass::{AL, L, R};
    text.chars().find_map(|c| match unicode_bidi::bidi_class(c) {
        L => Some(false),
        R | AL => Some(true),
        _ => None,
    })
}

/// Everything that makes the style engine visit a node.
pub(crate) const STYLE_FLAGS: NodeFlags =
    NodeFlags::STYLE_DIRTY.union(NodeFlags::STYLE_DESCENDANT).union(NodeFlags::STYLE_SUBTREE).union(NodeFlags::STYLE_ANIMATED);

impl Document {
    // -----------------------------------------------------------------------------------------
    // Creation

    pub(crate) fn alloc(&mut self, kind: NodeKind) -> NodeId {
        let node = Node {
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            flags: NodeFlags::empty(),
            refs: 0,
            kind,
        };
        if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            slot.node = Some(node);
            NodeId::new(index as usize, slot.generation)
        } else {
            self.slots.push(Slot { generation: 0, node: Some(node) });
            NodeId::new(self.slots.len() - 1, 0)
        }
    }

    /// Create an HTML element; the name is lower-cased.
    pub fn create_element(&mut self, local: &str) -> NodeId {
        self.create_element_ns(QualName::new(None, ns!(html), LocalName::from(local.to_ascii_lowercase())))
    }

    pub fn create_element_ns(&mut self, name: QualName) -> NodeId {
        self.create_element_with(name, Vec::new())
    }

    pub(crate) fn create_element_with(&mut self, name: QualName, attrs: Vec<Attribute>) -> NodeId {
        let is_template = name.ns == ns!(html) && name.local == local_name!("template");
        let id = self.alloc(NodeKind::Element(Box::new(Element {
            name,
            attrs: Vec::new(),
            id: None,
            classes: Vec::new(),
            template_content: None,
            shadow: None,
            custom_states: None,
            state: ElementState::empty(),
            form: None,
            scroll: (0.0, 0.0),
            script_started: false,
            inline_style: None,
            selector_flags: Default::default(),
        })));
        if is_template {
            let content = self.alloc(NodeKind::Fragment { host: Some(id) });
            self.element_mut(id).template_content = Some(content);
        }
        for a in attrs {
            self.apply_attribute(id, &a.name, Some(&a.value));
            self.element_mut(id).attrs.push(a);
        }
        id
    }

    pub fn create_text(&mut self, text: &str) -> NodeId {
        self.alloc(NodeKind::Text(text.to_owned()))
    }

    pub fn create_comment(&mut self, text: &str) -> NodeId {
        self.alloc(NodeKind::Comment(text.to_owned()))
    }

    pub fn create_instruction(&mut self, target: &str, data: &str) -> NodeId {
        self.alloc(NodeKind::Instruction(target.to_owned(), data.to_owned()))
    }

    pub fn create_fragment(&mut self) -> NodeId {
        self.alloc(NodeKind::Fragment { host: None })
    }

    pub fn create_doctype(&mut self, doctype: Doctype) -> NodeId {
        self.alloc(NodeKind::Doctype(doctype))
    }

    /// An extra, never rendered document node in the same arena (`DOMParser`,
    /// `createHTMLDocument`). Nodes move freely between documents of one arena.
    pub fn create_document(&mut self) -> NodeId {
        self.alloc(NodeKind::Document)
    }

    // -----------------------------------------------------------------------------------------
    // Access

    pub(crate) fn node_mut(&mut self, id: NodeId) -> &mut Node {
        let slot = &mut self.slots[id.index()];
        assert_eq!(slot.generation, id.generation(), "stale NodeId");
        slot.node.as_mut().expect("stale NodeId")
    }

    #[track_caller]
    pub(crate) fn element_mut(&mut self, id: NodeId) -> &mut Element {
        match &mut self.node_mut(id).kind {
            NodeKind::Element(e) => e,
            _ => panic!("not an element"),
        }
    }

    fn try_element_mut(&mut self, id: NodeId) -> Option<&mut Element> {
        match &mut self.node_mut(id).kind {
            NodeKind::Element(e) => Some(e),
            _ => None,
        }
    }

    pub fn is_connected(&self, id: NodeId) -> bool {
        self.node(id).flags.contains(NodeFlags::CONNECTED)
    }

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).parent
    }

    pub fn parent_element(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).parent.filter(|&p| self.node(p).is_element())
    }

    /// The node itself, then its ancestors.
    pub fn ancestors_or_self(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(Some(id), |&n| self.node(n).parent)
    }

    /// The topmost node of the tree containing `id`.
    pub fn root_of(&self, id: NodeId) -> NodeId {
        self.ancestors_or_self(id).last().unwrap()
    }

    /// `node.contains(other)`: inclusive.
    pub fn contains(&self, ancestor: NodeId, id: NodeId) -> bool {
        self.ancestors_or_self(id).any(|n| n == ancestor)
    }

    /// Next node in document order within `scope`, exclusive of `scope` itself.
    pub fn next_in(&self, scope: NodeId, id: NodeId) -> Option<NodeId> {
        self.node(id).first_child.or_else(|| self.next_skipping_children(scope, id))
    }

    pub fn next_skipping_children(&self, scope: NodeId, id: NodeId) -> Option<NodeId> {
        let mut n = id;
        while n != scope {
            let node = self.node(n);
            if let Some(next) = node.next_sibling {
                return Some(next);
            }
            n = node.parent?;
        }
        None
    }

    /// All nodes below `id` in document order.
    pub fn descendants(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(self.node(id).first_child, move |&n| self.next_in(id, n))
    }

    pub fn child_elements(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.children(id).filter(|&c| self.node(c).is_element())
    }

    pub fn next_element(&self, id: NodeId) -> Option<NodeId> {
        std::iter::successors(self.node(id).next_sibling, |&n| self.node(n).next_sibling).find(|&n| self.node(n).is_element())
    }

    pub fn prev_element(&self, id: NodeId) -> Option<NodeId> {
        std::iter::successors(self.node(id).prev_sibling, |&n| self.node(n).prev_sibling).find(|&n| self.node(n).is_element())
    }

    /// Index among all siblings.
    pub fn child_index(&self, id: NodeId) -> usize {
        std::iter::successors(self.node(id).prev_sibling, |&n| self.node(n).prev_sibling).count()
    }

    /// Document order. `None` if the nodes are in different trees. Ancestors come first.
    pub fn compare_order(&self, a: NodeId, b: NodeId) -> Option<Ordering> {
        if a == b {
            return Some(Ordering::Equal);
        }
        let path = |n| {
            let mut v: Vec<_> = self.ancestors_or_self(n).collect();
            v.reverse();
            v
        };
        let (pa, pb) = (path(a), path(b));
        if pa[0] != pb[0] {
            return None;
        }
        let common = pa.iter().zip(&pb).take_while(|(x, y)| x == y).count();
        match (pa.get(common), pb.get(common)) {
            (None, _) => Some(Ordering::Less),
            (_, None) => Some(Ordering::Greater),
            (Some(&x), Some(&y)) => {
                // Walk both ways at once so that near neighbours in long lists stay cheap.
                let (mut f, mut p) = (Some(x), Some(x));
                loop {
                    f = f.and_then(|n| self.node(n).next_sibling);
                    p = p.and_then(|n| self.node(n).prev_sibling);
                    if f == Some(y) {
                        return Some(Ordering::Less);
                    }
                    if p == Some(y) {
                        return Some(Ordering::Greater);
                    }
                }
            }
        }
    }

    // -----------------------------------------------------------------------------------------
    // Tree mutation

    /// Whether `child` may go under `parent` without a `HierarchyRequestError`
    /// (the document-specific "one element, one doctype" rules included).
    pub fn can_insert(&self, parent: NodeId, child: NodeId, before: Option<NodeId>) -> bool {
        before.is_none_or(|b| self.node(b).parent == Some(parent)) && self.fits(parent, child, before, None)
    }
    /// As [`Self::can_insert`], for a child that takes the place of `old`.
    pub fn can_replace(&self, child: NodeId, old: NodeId) -> bool {
        self.node(old).parent.is_some_and(|parent| self.fits(parent, child, Some(old), Some(old)))
    }
    fn fits(&self, parent: NodeId, child: NodeId, at: Option<NodeId>, replaced: Option<NodeId>) -> bool {
        let mut n = Some(parent);
        while let Some(id) = n {
            if id == child {
                return false;
            }
            n = match self.node(id).kind {
                NodeKind::Fragment { host } => host,
                _ => self.composed_parent(id),
            };
        }
        let is_document = match self.node(parent).kind {
            NodeKind::Document => true,
            NodeKind::Fragment { .. } | NodeKind::Shadow(_) | NodeKind::Element(_) => false,
            _ => return false,
        };
        let is_doctype = |c: NodeId| matches!(self.node(c).kind, NodeKind::Doctype(_));
        // A document has one element, and before that one doctype.
        let others = || self.children(parent).filter(|&c| c != child && Some(c) != replaced);
        let follows = |c: NodeId| at.is_some_and(|at| self.compare_order(at, c) != Some(Ordering::Greater));
        let takes_element = || !others().any(|c| self.node(c).is_element() || is_doctype(c) && follows(c));
        match &self.node(child).kind {
            NodeKind::Document | NodeKind::Shadow(_) => false,
            NodeKind::Doctype(_) => is_document && !others().any(|c| is_doctype(c) || self.node(c).is_element() && !follows(c)),
            NodeKind::Text(_) => !is_document,
            NodeKind::Element(_) => !is_document || takes_element(),
            NodeKind::Fragment { .. } if is_document => {
                let elements = self.child_elements(child).count();
                !self.children(child).any(|c| self.node(c).is_text()) && (elements == 0 || elements == 1 && takes_element())
            }
            _ => true,
        }
    }

    pub fn append(&mut self, parent: NodeId, child: NodeId) {
        self.insert_before(parent, child, None);
    }

    /// Insert `child` (or a fragment's children) before `before`, or at the end. Removes the
    /// child from its old parent first. Does nothing if this would create a cycle.
    pub fn insert_before(&mut self, parent: NodeId, child: NodeId, mut before: Option<NodeId>) {
        debug_assert!(before.is_none_or(|b| self.node(b).parent == Some(parent)));
        if self.composed_ancestors(parent).any(|n| n == child) {
            return;
        }
        if before == Some(child) {
            before = self.node(child).next_sibling;
        }
        let (added, previous_sibling) = self.attach(parent, child, before);
        if !added.is_empty() {
            self.record(|| MutationRecord::ChildList { target: parent, added, removed: vec![], previous_sibling, next_sibling: before });
        }
    }
    /// Links a child, or those of a fragment, without a record of their new place. Returns them and what is before them.
    fn attach(&mut self, parent: NodeId, child: NodeId, before: Option<NodeId>) -> (Vec<NodeId>, Option<NodeId>) {
        let added = if matches!(self.node(child).kind, NodeKind::Fragment { .. }) {
            let children: Vec<_> = self.children(child).collect();
            if children.is_empty() {
                return (children, None);
            }
            for &c in &children {
                self.unlink(c);
            }
            self.record(|| MutationRecord::ChildList {
                target: child,
                added: vec![],
                removed: children.clone(),
                previous_sibling: None,
                next_sibling: None,
            });
            children
        } else {
            self.remove(child);
            vec![child]
        };
        let previous_sibling = match before {
            Some(b) => self.node(b).prev_sibling,
            None => self.node(parent).last_child,
        };
        for &c in &added {
            self.link(parent, c, before);
        }
        (added, previous_sibling)
    }

    /// `moveBefore()`: as removing and inserting, but the node keeps focus and the like.
    pub fn move_before(&mut self, parent: NodeId, child: NodeId, before: Option<NodeId>) {
        let before = if before == Some(child) { self.node(child).next_sibling } else { before };
        let (hovered, active, focused) = (self.hovered, self.active, self.focused);
        let visible = focused.and_then(|f| self.element(f)).is_some_and(|e| e.state().contains(ElementState::FOCUS_VISIBLE));
        self.set_hovered(None);
        self.set_active(None);
        self.set_focused(None, false);
        self.insert_before(parent, child, before);
        self.set_hovered(hovered);
        self.set_active(active);
        self.set_focused(focused, visible);
    }

    /// Detach from the parent. The node stays valid until `collect_garbage`.
    pub fn remove(&mut self, id: NodeId) {
        let node = self.node(id);
        let Some(parent) = node.parent else { return };
        let (previous_sibling, next_sibling) = (node.prev_sibling, node.next_sibling);
        self.unlink(id);
        self.track.garbage.push(id);
        self.record(|| MutationRecord::ChildList { target: parent, added: vec![], removed: vec![id], previous_sibling, next_sibling });
    }

    /// Put `new` where `old` is and detach `old`.
    pub fn replace(&mut self, new: NodeId, old: NodeId) {
        let Some(parent) = self.node(old).parent else { return };
        if new == old || self.composed_ancestors(parent).any(|n| n == new) {
            return;
        }
        let mut before = self.node(old).next_sibling;
        if before == Some(new) {
            before = self.node(new).next_sibling;
        }
        let previous_sibling = self.node(old).prev_sibling;
        self.unlink(old);
        self.track.garbage.push(old);
        let (added, _) = self.attach(parent, new, before);
        self.record(|| MutationRecord::ChildList { target: parent, added, removed: vec![old], previous_sibling, next_sibling: before });
    }

    /// Remove all children, then insert `node` if given (`replaceChildren`, `innerHTML`).
    pub fn replace_children(&mut self, parent: NodeId, node: Option<NodeId>) {
        let removed: Vec<_> = self.children(parent).collect();
        for &c in &removed {
            self.unlink(c);
            self.track.garbage.push(c);
        }
        let added = node.map_or_else(Vec::new, |n| self.attach(parent, n, None).0);
        if !removed.is_empty() || !added.is_empty() {
            self.record(|| MutationRecord::ChildList { target: parent, added, removed, previous_sibling: None, next_sibling: None });
        }
    }

    fn link(&mut self, parent: NodeId, child: NodeId, before: Option<NodeId>) {
        let prev = match before {
            Some(b) => self.node_mut(b).prev_sibling.replace(child),
            None => self.node_mut(parent).last_child.replace(child),
        };
        match prev {
            Some(p) => self.node_mut(p).next_sibling = Some(child),
            None => self.node_mut(parent).first_child = Some(child),
        }
        let node = self.node_mut(child);
        node.parent = Some(parent);
        node.prev_sibling = prev;
        node.next_sibling = before;
        if self.is_connected(parent) {
            self.set_connected(child, parent, true);
            self.children_changed(parent);
            self.mark_style_dirty(child, true);
            // An element gets its boxes with its first style, unless that is `display: none`.
            // Boxes of other parents are made from all of their children.
            let is_box = |e: &Element| e.is_html() && !matches!(e.name.local, local_name!("select") | local_name!("optgroup") | local_name!("option"));
            if self.element(child).is_none() || !self.element(parent).is_some_and(is_box) {
                self.mark_boxes_dirty(parent);
            }
        }
    }

    pub(crate) fn unlink(&mut self, id: NodeId) {
        let node = self.node_mut(id);
        let Some(parent) = node.parent.take() else { return };
        let (prev, next) = (node.prev_sibling.take(), node.next_sibling.take());
        match prev {
            Some(p) => self.node_mut(p).next_sibling = next,
            None => self.node_mut(parent).first_child = next,
        }
        match next {
            Some(n) => self.node_mut(n).prev_sibling = prev,
            None => self.node_mut(parent).last_child = prev,
        }
        if self.is_connected(parent) {
            self.leave_states(id, parent);
            self.set_connected(id, parent, false);
            self.track.removed.push(id);
            self.children_changed(parent);
            self.mark_boxes_dirty(parent);
        }
    }

    /// What is hovered or pressed in a removed tree passes to the parent; focus is lost.
    fn leave_states(&mut self, top: NodeId, parent: NodeId) {
        let inside = |doc: &Self, n: Option<NodeId>| n.is_some_and(|n| doc.get(n).is_some() && doc.composed_ancestors(n).any(|a| a == top));
        if inside(self, self.hovered) {
            self.set_hovered(Some(parent));
        }
        if inside(self, self.active) {
            self.set_active(Some(parent));
        }
        if inside(self, self.focused) {
            self.focused = None;
            self.move_chain(Some(parent), None, ElementState::FOCUS_WITHIN);
        }
    }

    fn set_connected(&mut self, top: NodeId, parent: NodeId, connected: bool) {
        let shadow = self.node(parent).flags.contains(NodeFlags::IN_SHADOW);
        let tree = if shadow { self.root_of(parent) } else { self.root };
        self.connect_tree(top, tree, connected);
    }
    /// Everything below a shadow root, and the root itself.
    pub(crate) fn connect_shadow(&mut self, root: NodeId, connected: bool) {
        if connected {
            self.shadows.insert(root);
        } else {
            self.shadows.remove(&root);
        }
        self.track.sheets_changed.insert(root);
        self.connect_tree(root, root, connected);
        self.slots_changed(root);
    }

    fn connect_tree(&mut self, top: NodeId, tree: NodeId, connected: bool) {
        let shadow = tree != self.root;
        // Dirty bits are meaningless while detached and are set again on insertion.
        let mut flags = if connected { NodeFlags::CONNECTED } else { NodeFlags::empty() };
        flags.set(NodeFlags::IN_SHADOW, connected && shadow);
        let mut slots = false;
        let mut radios = Vec::new();
        let mut next = Some(top);
        while let Some(id) = next {
            let node = self.node_mut(id);
            node.flags = flags;
            if let NodeKind::Element(e) = &mut node.kind {
                if !connected {
                    e.state -=
                        ElementState::HOVER | ElementState::ACTIVE | ElementState::FOCUS | ElementState::FOCUS_VISIBLE | ElementState::FOCUS_WITHIN;
                }
                let id_attr = e.id.clone().filter(|_| !shadow);
                let inner = e.shadow;
                let auto = e.is("bdi") || e.has_attr("dir");
                if connected && e.name.local == local_name!("input") && e.state.contains(ElementState::CHECKED) {
                    radios.push(id);
                }
                slots |= e.name.local == local_name!("slot");
                if matches!(e.name.local, local_name!("style") | local_name!("link") | local_name!("base")) {
                    self.track.sheets_changed.insert(tree);
                }
                if let Some(key) = id_attr {
                    self.index_id(id, &key, connected);
                }
                if auto {
                    self.note_auto_dir(id);
                }
                if let Some(root) = inner {
                    self.connect_shadow(root, connected);
                }
            }
            next = self.next_in(top, id);
        }
        if shadow && slots && top != tree {
            self.slots_changed(tree);
        }
        // Of several checked ones in a group the last wins.
        for id in radios.into_iter().rev() {
            self.uncheck_others(id);
        }
    }

    fn index_id(&mut self, node: NodeId, key: &Atom, add: bool) {
        if add {
            self.ids.entry(key.clone()).or_default().push(node);
        } else if let Some(v) = self.ids.get_mut(key) {
            v.retain(|&n| n != node);
            if v.is_empty() {
                self.ids.remove(key);
            }
        }
    }

    fn children_changed(&mut self, parent: NodeId) {
        self.track.style_changes.push(StyleChange::Children(parent));
        self.sheet_content_changed(parent);
        self.auto_dir_changed(parent);
        if let Some(root) = self.shadow_root(parent) {
            self.slots_changed(root);
        }
    }

    /// Text inside `<style>` changed.
    fn sheet_content_changed(&mut self, parent: NodeId) {
        if self.element(parent).is_some_and(|e| *e.local_name() == local_name!("style")) {
            self.sheet_element_changed(parent);
        }
    }
    fn sheet_element_changed(&mut self, id: NodeId) {
        let tree = self.containing_shadow(id).unwrap_or(self.root);
        self.track.sheets_changed.insert(tree);
    }

    /// Clone a node. Not connected, no parent. Form values and checkedness are copied.
    pub fn clone_node(&mut self, id: NodeId, deep: bool) -> NodeId {
        let copy = match &self.node(id).kind {
            NodeKind::Document => self.create_document(),
            NodeKind::Doctype(d) => {
                let d = d.clone();
                self.create_doctype(d)
            }
            NodeKind::Fragment { .. } | NodeKind::Shadow(_) => self.create_fragment(),
            NodeKind::Text(t) => {
                let t = t.clone();
                self.create_text(&t)
            }
            NodeKind::Comment(t) => {
                let t = t.clone();
                self.create_comment(&t)
            }
            NodeKind::Instruction(target, data) => {
                let kind = NodeKind::Instruction(target.clone(), data.clone());
                self.alloc(kind)
            }
            NodeKind::Element(e) => {
                let (name, attrs, form, content) = (e.name.clone(), e.attrs.clone(), e.form.clone(), e.template_content);
                let shadow = e.shadow.and_then(|r| Some((r, self.as_shadow(r)?.options))).filter(|s| s.1.clonable);
                let state = e.state & (ElementState::CHECKED | ElementState::CHECKED_DIRTY | ElementState::INDETERMINATE);
                let started = e.script_started;
                let copy = self.create_element_with(name, attrs);
                let el = self.element_mut(copy);
                el.script_started = started;
                el.form = form;
                el.state = state;
                if let (true, Some(from), Some(to)) = (deep, content, self.element(copy).unwrap().template_content) {
                    self.clone_children(from, to);
                }
                if let Some((from, options)) = shadow
                    && let Some(to) = self.attach_shadow(copy, options)
                {
                    self.clone_children(from, to);
                }
                copy
            }
        };
        if deep {
            self.clone_children(id, copy);
        }
        copy
    }

    fn clone_children(&mut self, from: NodeId, to: NodeId) {
        let children: Vec<_> = self.children(from).collect();
        for c in children {
            let c = self.clone_node(c, true);
            self.link(to, c, None);
        }
    }

    /// Whether a script may not run (again).
    pub fn script_started(&self, id: NodeId) -> bool {
        self.element(id).is_some_and(|e| e.script_started)
    }
    /// Returns what it was.
    pub fn set_script_started(&mut self, id: NodeId, started: bool) -> bool {
        self.try_element_mut(id).is_some_and(|e| std::mem::replace(&mut e.script_started, started))
    }
    /// Scripts at and below a node, those in shadow trees included.
    pub fn scripts(&self, id: NodeId) -> Vec<NodeId> {
        std::iter::once(id).chain(self.composed_descendants(id)).filter(|&n| self.element(n).is_some_and(|e| e.is("script"))).collect()
    }

    /// `document.adoptNode` / `importNode` from a node of another arena: deep copy into this one.
    pub fn import_from(&mut self, other: &Document, id: NodeId) -> NodeId {
        let copy = match &other.node(id).kind {
            NodeKind::Element(e) => {
                let copy = self.create_element_with(e.name.clone(), e.attrs.clone());
                let el = self.element_mut(copy);
                el.form = e.form.clone();
                el.script_started = e.script_started;
                if let (Some(from), Some(to)) = (e.template_content, el.template_content) {
                    for c in other.children(from) {
                        let c = self.import_from(other, c);
                        self.link(to, c, None);
                    }
                }
                copy
            }
            NodeKind::Document => self.alloc(NodeKind::Document),
            NodeKind::Doctype(d) => self.alloc(NodeKind::Doctype(d.clone())),
            NodeKind::Fragment { .. } | NodeKind::Shadow(_) => self.create_fragment(),
            NodeKind::Text(t) => self.create_text(t),
            NodeKind::Comment(t) => self.create_comment(t),
            NodeKind::Instruction(target, data) => self.create_instruction(target, data),
        };
        for c in other.children(id) {
            let c = self.import_from(other, c);
            self.link(copy, c, None);
        }
        copy
    }

    /// `document.adoptNode`: within one arena this only detaches the node.
    pub fn adopt(&mut self, id: NodeId) -> NodeId {
        self.remove(id);
        id
    }

    // -----------------------------------------------------------------------------------------
    // Text

    /// Data of a text or comment node or a processing instruction.
    pub fn text(&self, id: NodeId) -> Option<&str> {
        match &self.node(id).kind {
            NodeKind::Text(t) | NodeKind::Comment(t) | NodeKind::Instruction(_, t) => Some(t),
            _ => None,
        }
    }

    /// Set what [`Document::text`] gives.
    pub fn set_text(&mut self, id: NodeId, text: &str) {
        let node = self.node_mut(id);
        let is_text = node.is_text();
        let (NodeKind::Text(t) | NodeKind::Comment(t) | NodeKind::Instruction(_, t)) = &mut node.kind else { return };
        let old_value = std::mem::replace(t, text.to_owned());
        let emptiness_changed = old_value.is_empty() != text.is_empty();
        let changed = old_value != text;
        self.record(|| MutationRecord::CharacterData { target: id, old_value });
        if changed && is_text && self.is_connected(id) {
            let parent = self.node(id).parent.unwrap();
            if emptiness_changed {
                self.track.style_changes.push(StyleChange::Children(parent));
            }
            self.mark_layout_dirty(id);
            self.sheet_content_changed(parent);
            self.auto_dir_changed(parent);
        }
    }

    /// The parser added to a text node.
    pub(crate) fn text_grew(&mut self, id: NodeId) {
        if self.is_connected(id) {
            self.mark_layout_dirty(id);
        }
    }

    // -----------------------------------------------------------------------------------------
    // Direction

    /// Whether an element's `dir` makes it right to left (`:dir(rtl)`), its own or an inherited one.
    pub fn is_rtl(&self, id: NodeId) -> bool {
        self.composed_ancestors(id).find_map(|n| self.own_dir(n).map(|d| d.unwrap_or_else(|| self.auto_rtl(n)))).unwrap_or(false)
    }

    /// `Some(None)` for `auto`, `Some(Some(true))` for right to left.
    fn own_dir(&self, id: NodeId) -> Option<Option<bool>> {
        let e = self.element(id).filter(|e| e.is_html())?;
        match e.attr("dir") {
            Some(d) if d.eq_ignore_ascii_case("rtl") => Some(Some(true)),
            Some(d) if d.eq_ignore_ascii_case("ltr") => Some(Some(false)),
            Some(d) if d.eq_ignore_ascii_case("auto") => Some(None),
            _ if e.is("bdi") => Some(None),
            _ => (e.is("input") && e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("tel"))).then_some(Some(false)),
        }
    }

    /// Whether the first letter with a direction in an element's text or value is written right to left.
    fn auto_rtl(&self, id: NodeId) -> bool {
        let field = self.element(id).is_some_and(|e| e.is("input") || e.is("textarea"));
        if field { strong_direction(&self.value(id)) } else { self.text_direction(id) }.unwrap_or(false)
    }

    /// [`strong_direction`] of the text below `id`; for a slot, of what it shows.
    fn text_direction(&self, id: NodeId) -> Option<bool> {
        let slotted = self.element(id).filter(|e| e.is("slot")).and_then(|_| self.containing_shadow(id)).map(|_| self.assigned_nodes(id));
        let children = slotted.filter(|l| !l.is_empty()).unwrap_or_else(|| self.children(id).collect());
        children.into_iter().find_map(|c| match &self.node(c).kind {
            NodeKind::Text(t) => strong_direction(t),
            NodeKind::Element(e) if self.own_dir(c).is_none() && !["script", "style", "textarea"].iter().any(|n| e.is(n)) => self.text_direction(c),
            _ => None,
        })
    }

    /// Text or a value at `id` changed: the closest `dir=auto` may have turned around.
    fn auto_dir_changed(&mut self, id: NodeId) {
        if self.auto_dirs.is_empty() {
            return;
        }
        let Some(n) = self.composed_ancestors(id).find(|n| self.auto_dirs.contains_key(n)) else { return };
        let rtl = self.auto_rtl(n);
        if self.auto_dirs.insert(n, rtl) != Some(rtl) {
            self.track.style_changes.push(StyleChange::Attr(n, local_name!("dir")));
        }
    }

    /// Take note of whether an element of the document has `dir=auto`.
    fn note_auto_dir(&mut self, id: NodeId) {
        if self.is_connected(id) && self.own_dir(id) == Some(None) {
            self.auto_dirs.insert(id, self.auto_rtl(id));
        } else {
            self.auto_dirs.remove(&id);
        }
    }

    /// `textContent`. Empty for documents and doctypes.
    pub fn text_content(&self, id: NodeId) -> String {
        match &self.node(id).kind {
            NodeKind::Text(t) | NodeKind::Comment(t) | NodeKind::Instruction(_, t) => t.clone(),
            _ => self.descendants(id).filter_map(|n| self.node(n).as_text()).collect(),
        }
    }

    pub fn set_text_content(&mut self, id: NodeId, text: &str) {
        match self.node(id).kind {
            NodeKind::Text(_) | NodeKind::Comment(_) | NodeKind::Instruction(..) => self.set_text(id, text),
            NodeKind::Element(_) | NodeKind::Fragment { .. } | NodeKind::Shadow(_) => {
                let child = (!text.is_empty()).then(|| self.create_text(text));
                self.replace_children(id, child);
            }
            _ => {}
        }
    }

    // -----------------------------------------------------------------------------------------
    // Attributes

    /// Attribute without a namespace. Names are matched exactly; lower-case them for HTML.
    pub fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        self.element(id)?.attr(name)
    }

    pub fn set_attribute(&mut self, id: NodeId, name: &str, value: &str) {
        self.set_attribute_ns(id, QualName::new(None, ns!(), LocalName::from(name)), value);
    }

    pub fn set_attribute_ns(&mut self, id: NodeId, name: QualName, value: &str) {
        if name.ns.is_empty() && name.local == local_name!("style") {
            let block = DeclarationBlock::parse(value);
            self.element_mut(id).inline_style = Some(Box::new(block));
        }
        self.store_attribute(id, name, Some(value));
    }

    pub fn remove_attribute(&mut self, id: NodeId, name: &str) {
        self.remove_attribute_ns(id, &QualName::new(None, ns!(), LocalName::from(name)));
    }

    /// Matches namespace and local name; the prefix is ignored.
    pub fn remove_attribute_ns(&mut self, id: NodeId, name: &QualName) {
        if name.ns.is_empty() && name.local == local_name!("style") {
            self.element_mut(id).inline_style = None;
        }
        self.store_attribute(id, name.clone(), None);
    }

    /// Edit the inline style (`element.style`) and keep the `style` attribute in sync.
    /// The closure returns whether it changed anything.
    pub fn update_inline_style(&mut self, id: NodeId, edit: impl FnOnce(&mut DeclarationBlock) -> bool) {
        let block = self.element_mut(id).inline_style.get_or_insert_default();
        if edit(block) {
            let text = block.css_text();
            self.store_attribute(id, QualName::new(None, ns!(), local_name!("style")), Some(&text));
        }
    }

    fn store_attribute(&mut self, id: NodeId, name: QualName, value: Option<&str>) {
        let e = self.element_mut(id);
        let index = e.attrs.iter().position(|a| a.name.ns == name.ns && a.name.local == name.local);
        let old_value = match (index, value) {
            (None, None) => return,
            (Some(i), Some(v)) => Some(std::mem::replace(&mut e.attrs[i].value, v.to_owned())),
            (Some(i), None) => Some(e.attrs.remove(i).value),
            (None, Some(v)) => {
                e.attrs.push(Attribute { name: name.clone(), value: v.to_owned() });
                None
            }
        };
        if old_value.as_deref() != value {
            self.apply_attribute(id, &name, value);
            if self.is_connected(id) {
                self.track.style_changes.push(StyleChange::Attr(id, name.local.clone()));
                let e = self.element(id).unwrap();
                let layout = affects_layout(e, &name.local);
                if matches!(*e.local_name(), local_name!("link") | local_name!("style") | local_name!("base")) {
                    self.sheet_element_changed(id);
                }
                self.slot_attribute_changed(id, &name.local);
                if name.local == local_name!("style") {
                    self.mark_style_dirty(id, false);
                } else if layout {
                    self.mark_layout_dirty(id);
                } else {
                    self.track.version += 1;
                }
            }
        }
        self.record(|| MutationRecord::Attributes { target: id, name, old_value });
    }

    fn slot_attribute_changed(&mut self, id: NodeId, name: &Atom) {
        let root = match &**name {
            "slot" => self.parent(id).and_then(|p| self.shadow_root(p)),
            "name" if self.element(id).is_some_and(|e| e.is("slot")) => self.containing_shadow(id),
            _ => None,
        };
        if let Some(root) = root {
            self.slots_changed(root);
        }
    }

    /// Update state derived from an attribute.
    fn apply_attribute(&mut self, id: NodeId, name: &QualName, value: Option<&str>) {
        if !name.ns.is_empty() {
            return;
        }
        let connected = self.is_connected(id);
        let indexed = connected && !self.node(id).flags.contains(NodeFlags::IN_SHADOW);
        match name.local {
            local_name!("id") => {
                let new = value.filter(|v| !v.is_empty()).map(Atom::from);
                let old = std::mem::replace(&mut self.element_mut(id).id, new.clone());
                if connected {
                    for (key, add) in [(old, false), (new, true)] {
                        if let Some(key) = key {
                            if indexed {
                                self.index_id(id, &key, add);
                            }
                            self.track.style_changes.push(StyleChange::Id(id, key));
                        }
                    }
                }
            }
            local_name!("dir") => self.note_auto_dir(id),
            local_name!("class") => {
                let mut new: Vec<Atom> = Vec::new();
                for c in value.unwrap_or("").split_ascii_whitespace() {
                    let c = Atom::from(c);
                    if !new.contains(&c) {
                        new.push(c);
                    }
                }
                let old = std::mem::replace(&mut self.element_mut(id).classes, new);
                if connected {
                    let new = &self.element(id).unwrap().classes;
                    let gone = old.iter().filter(|c| !new.contains(c));
                    let came = new.iter().filter(|c| !old.contains(c));
                    let changes: Vec<_> = gone.chain(came).map(|c| StyleChange::Class(id, c.clone())).collect();
                    self.track.style_changes.extend(changes);
                }
            }
            local_name!("style") if self.element(id).unwrap().inline_style.is_none() => {
                // Only reached while constructing or cloning; setters fill it in themselves.
                if let Some(v) = value {
                    self.element_mut(id).inline_style = Some(Box::new(DeclarationBlock::parse(v)));
                }
            }
            local_name!("checked") | local_name!("selected") => {
                let e = self.element_mut(id);
                let relevant = if name.local == local_name!("checked") { e.is("input") } else { e.is("option") };
                if relevant && !e.state.contains(ElementState::CHECKED_DIRTY) {
                    self.set_state(id, ElementState::CHECKED, value.is_some());
                    let single = |n: &NodeId| self.element(*n).is_some_and(|e| e.is("select") && !e.has_attr("multiple"));
                    let select = self.ancestors_or_self(id).find(single).filter(|_| value.is_some());
                    if let Some(select) = select {
                        for o in self.options(select).into_iter().filter(|&o| o != id) {
                            self.set_state(o, ElementState::CHECKED, false);
                        }
                    }
                    self.uncheck_others(id);
                }
            }
            local_name!("name") | local_name!("type") | local_name!("form") => self.uncheck_others(id),
            _ => {}
        }
    }

    // -----------------------------------------------------------------------------------------
    // Lookup

    /// First connected element with this id, in document order.
    pub fn get_element_by_id(&self, id: &str) -> Option<NodeId> {
        let nodes = self.ids.get(&Atom::from(id))?;
        nodes.iter().copied().reduce(|a, b| if self.compare_order(a, b) == Some(Ordering::Greater) { b } else { a })
    }

    /// `getElementsByTagName` below `scope`; `*` matches all.
    pub fn get_elements_by_tag_name(&self, scope: NodeId, name: &str) -> Vec<NodeId> {
        let lower = name.to_ascii_lowercase();
        self.elements_below(scope, |e| {
            let name = if e.is_html() { lower.as_str() } else { name };
            name == "*" || if e.prefix().is_some() { crate::html::qualified(e.name()) == name } else { **e.local_name() == *name }
        })
    }

    /// `getElementsByClassName`: elements having all the space-separated classes.
    pub fn get_elements_by_class_name(&self, scope: NodeId, names: &str) -> Vec<NodeId> {
        let names: Vec<Atom> = names.split_ascii_whitespace().map(Atom::from).collect();
        self.elements_below(scope, |e| !names.is_empty() && names.iter().all(|n| e.classes.contains(n)))
    }

    /// `document.getElementsByName`
    pub fn get_elements_by_name(&self, scope: NodeId, name: &str) -> Vec<NodeId> {
        self.elements_below(scope, |e| e.is_html() && e.attr("name") == Some(name))
    }

    fn elements_below(&self, scope: NodeId, f: impl Fn(&Element) -> bool) -> Vec<NodeId> {
        self.descendants(scope).filter(|&n| self.node(n).as_element().is_some_and(&f)).collect()
    }

    pub fn head(&self) -> Option<NodeId> {
        self.child_elements(self.document_element()?).find(|&c| self.element(c).unwrap().is("head"))
    }

    pub fn body(&self) -> Option<NodeId> {
        self.child_elements(self.document_element()?).find(|&c| {
            let e = self.element(c).unwrap();
            e.is("body") || e.is("frameset")
        })
    }

    // -----------------------------------------------------------------------------------------
    // Element state

    /// Turn state bits on or off for one element.
    pub fn set_state(&mut self, id: NodeId, bits: ElementState, on: bool) {
        let forced = if on { None } else { self.track.forced.get(&id).copied() };
        let e = self.element_mut(id);
        let old = e.state;
        e.state.set(bits - forced.unwrap_or_default(), on);
        let changed = old ^ e.state;
        if !changed.is_empty() && self.is_connected(id) {
            self.track.style_changes.push(StyleChange::State(id, changed));
            if changed.intersects(ElementState::CHECKED | ElementState::MODAL | ElementState::POPOVER_OPEN) {
                self.mark_paint_dirty(id);
            } else {
                self.track.version += 1;
            }
        }
    }

    /// Keeps `:hover`, `:active` and the `:focus` family on for an element, whatever the user does.
    pub fn force_state(&mut self, id: NodeId, bits: ElementState) {
        let old = if bits.is_empty() { self.track.forced.remove(&id) } else { self.track.forced.insert(id, bits) };
        let inside = |n: Option<NodeId>| n.is_some_and(|n| self.flat_ancestors(n).any(|a| a == id));
        let mut real = ElementState::empty();
        real.set(ElementState::HOVER, inside(self.hovered()));
        real.set(ElementState::ACTIVE, inside(self.active()));
        real.set(ElementState::FOCUS_WITHIN, inside(self.focused()));
        real.set(ElementState::FOCUS, self.focused() == Some(id));
        self.set_state(id, old.unwrap_or_default() - bits - real, false);
        self.set_state(id, bits, true);
    }

    /// `internals.states`, for `:state(name)`.
    pub fn set_custom_state(&mut self, id: NodeId, name: &str, on: bool) {
        let list = self.element_mut(id).custom_states.get_or_insert_default();
        let had = list.iter().position(|n| **n == *name);
        match had {
            Some(i) if !on => drop(list.remove(i)),
            None if on => list.push(name.into()),
            _ => return,
        }
        if self.is_connected(id) {
            // Goes by a name that no attribute has.
            self.track.style_changes.push(StyleChange::Attr(id, format!(":{name}").into()));
            self.track.version += 1;
        }
    }

    /// Move `:hover` to the element under the pointer and its ancestors.
    pub fn set_hovered(&mut self, target: Option<NodeId>) {
        let old = self.hovered.take();
        self.hovered = self.move_chain(old, target, ElementState::HOVER);
    }

    /// Move `:active` to the pressed element and its ancestors.
    pub fn set_active(&mut self, target: Option<NodeId>) {
        let old = self.active.take();
        self.active = self.move_chain(old, target, ElementState::ACTIVE);
    }

    /// Move focus. `visible` also turns on `:focus-visible`.
    pub fn set_focused(&mut self, target: Option<NodeId>, visible: bool) {
        let old = self.focused.take();
        if let Some(old) = old.filter(|&o| self.get(o).is_some()) {
            self.set_state(old, ElementState::FOCUS | ElementState::FOCUS_VISIBLE, false);
        }
        self.focused = self.move_chain(old, target, ElementState::FOCUS_WITHIN);
        if let Some(new) = self.focused {
            self.set_state(new, ElementState::FOCUS, true);
            self.set_state(new, ElementState::FOCUS_VISIBLE, visible);
        }
        let hosts = |doc: &Self, n: Option<NodeId>| -> Vec<NodeId> {
            let Some(n) = n.filter(|&n| doc.get(n).is_some()) else { return vec![] };
            let shadows = doc.composed_ancestors(n).filter_map(|n| doc.as_shadow(n));
            shadows.filter(|s| s.options.delegates_focus).map(|s| s.host).collect()
        };
        let now = hosts(self, self.focused);
        for h in hosts(self, old).into_iter().filter(|h| !now.contains(h)) {
            self.set_state(h, ElementState::FOCUS, false);
        }
        for h in now {
            self.set_state(h, ElementState::FOCUS, true);
        }
    }

    pub fn hovered(&self) -> Option<NodeId> {
        self.hovered.filter(|&n| self.get(n).is_some())
    }
    pub fn active(&self) -> Option<NodeId> {
        self.active.filter(|&n| self.get(n).is_some())
    }
    /// The focused element, if it is still connected.
    pub fn focused(&self) -> Option<NodeId> {
        self.focused.filter(|&n| self.get(n).is_some_and(|n| n.flags.contains(NodeFlags::CONNECTED)))
    }

    fn move_chain(&mut self, old: Option<NodeId>, new: Option<NodeId>, bit: ElementState) -> Option<NodeId> {
        let chain = |doc: &Self, id: Option<NodeId>| -> Vec<NodeId> {
            let Some(id) = id.filter(|&i| doc.get(i).is_some()) else { return vec![] };
            doc.flat_ancestors(id).filter(|&n| doc.node(n).is_element()).collect()
        };
        let (from, to) = (chain(self, old), chain(self, new));
        for &n in from.iter().filter(|n| !to.contains(n)) {
            self.set_state(n, bit, false);
        }
        for &n in &to {
            self.set_state(n, bit, true);
        }
        to.first().copied()
    }

    /// Checkedness of a checkbox or radio, selectedness of an option. Does not touch other
    /// members of a radio group; see `set_checked_by_user` for that.
    pub fn set_checked(&mut self, id: NodeId, checked: bool) {
        self.set_state(id, ElementState::CHECKED_DIRTY, true);
        self.set_state(id, ElementState::CHECKED, checked);
    }

    /// Like `set_checked`, also unchecking the rest of a radio group.
    pub fn set_checked_exclusive(&mut self, id: NodeId, checked: bool) {
        self.set_checked(id, checked);
        self.uncheck_others(id);
    }

    /// A checked radio button is the only one of its group.
    fn uncheck_others(&mut self, id: NodeId) {
        if !self.is_radio(id) || !self.element(id).unwrap().state.contains(ElementState::CHECKED) {
            return;
        }
        for other in self.radio_group(id) {
            if other != id {
                self.set_state(other, ElementState::CHECKED, false);
            }
        }
    }

    fn is_radio(&self, id: NodeId) -> bool {
        self.element(id).is_some_and(|e| e.is("input") && e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("radio")))
    }

    /// All radio buttons in the same form (or tree) with the same name, including `id`.
    pub fn radio_group(&self, id: NodeId) -> Vec<NodeId> {
        let Some(name) = self.attr(id, "name").filter(|n| !n.is_empty()) else { return vec![id] };
        let owner = |n| self.form_owner(n);
        let form = owner(id);
        self.descendants(self.root_of(id)).filter(|&n| self.is_radio(n) && self.attr(n, "name") == Some(name) && owner(n) == form).collect()
    }

    /// The form a control belongs to: the `form` attribute, else the nearest ancestor.
    pub fn form_owner(&self, id: NodeId) -> Option<NodeId> {
        if let Some(form) = self.attr(id, "form") {
            return self.element_by_id_near(id, form).filter(|&f| self.element(f).unwrap().is("form"));
        }
        let around = self.ancestors_or_self(id).skip(1).find(|&n| self.element(n).is_some_and(|e| e.is("form")));
        let parsed = || self.parsed_forms.get(&id).copied().filter(|&f| self.get(f).is_some() && self.root_of(f) == self.root_of(id));
        around.or_else(parsed)
    }

    /// Current value of an input, textarea, select or option.
    pub fn value(&self, id: NodeId) -> String {
        let Some(e) = self.element(id) else { return String::new() };
        if let Some(f) = e.form.as_ref().filter(|f| f.dirty) {
            return f.value.clone();
        }
        match &*e.name.local {
            "textarea" => self.text_content(id),
            "option" => match e.attr("value") {
                Some(v) => v.to_owned(),
                None => self.text_content(id).split_ascii_whitespace().collect::<Vec<_>>().join(" "),
            },
            "select" => self.selected_option(id).map(|o| self.value(o)).unwrap_or_default(),
            "input" if matches!(e.attr("type"), Some("checkbox" | "radio")) => e.attr("value").unwrap_or("on").to_owned(),
            _ => e.attr("value").unwrap_or("").to_owned(),
        }
    }

    /// Options of a `<select>`, through optgroups.
    pub fn options(&self, select: NodeId) -> Vec<NodeId> {
        self.elements_below(select, |e| e.is("option"))
    }

    /// At most one unless there may be several. A drop-down selects its first enabled option by itself.
    pub fn selected_options(&self, select: NodeId) -> Vec<NodeId> {
        let Some(e) = self.element(select) else { return Vec::new() };
        let options = self.options(select);
        let mut selected = options.iter().copied().filter(|&o| self.element(o).unwrap().state.contains(ElementState::CHECKED));
        if e.has_attr("multiple") {
            return selected.collect();
        }
        let blank = !is_drop_down(e) || e.form.as_ref().is_some_and(|f| f.dirty);
        let first = || options.iter().copied().find(|&o| !blank && !self.is_disabled(o));
        selected.next_back().or_else(first).into_iter().collect()
    }
    pub fn selected_option(&self, select: NodeId) -> Option<NodeId> {
        self.selected_options(select).first().copied()
    }
    /// Makes one option of a `<select>` the only selected one, or none.
    pub fn select_option(&mut self, select: NodeId, option: Option<NodeId>) {
        for o in self.options(select) {
            self.set_checked(o, Some(o) == option);
        }
        self.element_mut(select).form.get_or_insert_default().dirty = option.is_none();
        self.mark_boxes_dirty(select);
    }
    /// The first option if it only says that something is to be chosen.
    pub fn is_placeholder(&self, select: NodeId, option: NodeId) -> bool {
        let single = self.element(select).is_some_and(|e| !e.has_attr("multiple") && is_drop_down(e));
        single && self.options(select).first() == Some(&option) && self.value(option).is_empty() && self.parent(option) == Some(select)
    }

    /// Set a control's value and mark it dirty. The caret moves to the end if it changed.
    pub fn set_value(&mut self, id: NodeId, value: &str) {
        if self.element(id).is_some_and(|e| e.is("select")) {
            let option = self.options(id).into_iter().find(|&o| self.value(o) == value);
            return self.select_option(id, option);
        }
        let old = self.value(id);
        let form = self.element_mut(id).form.get_or_insert_default();
        (form.dirty, form.edited) = (true, false);
        form.value = value.to_owned();
        if old != value {
            let end = value.encode_utf16().count() as u32;
            (form.selection_start, form.selection_end) = (end, end);
            form.selection_direction = SelectionDirection::None;
        }
        if old != value {
            if self.is_connected(id) {
                self.track.style_changes.push(StyleChange::Attr(id, local_name!("value")));
            }
            self.mark_boxes_dirty(id);
            self.auto_dir_changed(id);
        }
    }

    /// [`Self::set_value`] for what the user typed.
    pub fn edit_value(&mut self, id: NodeId, value: &str) {
        self.set_value(id, value);
        if let Some(f) = &mut self.element_mut(id).form {
            f.edited = true;
        }
    }

    /// Form reset: value, checkedness and selection follow the attributes again.
    pub fn reset_control(&mut self, id: NodeId) {
        let Some(e) = self.try_element_mut(id) else { return };
        e.form = None;
        let checked = e.has_attr("checked") && e.is("input") || e.has_attr("selected") && e.is("option");
        self.set_state(id, ElementState::CHECKED_DIRTY | ElementState::INDETERMINATE, false);
        self.set_state(id, ElementState::CHECKED, checked);
        self.mark_boxes_dirty(id);
        self.auto_dir_changed(id);
    }

    /// Selection offsets in UTF-16 code units, clamped to the value.
    pub fn set_selection(&mut self, id: NodeId, start: u32, end: u32, direction: SelectionDirection) {
        let value = self.value(id);
        let len = value.encode_utf16().count() as u32;
        let form = self.element_mut(id).form.get_or_insert_with(|| Box::new(FormControl { value, ..Default::default() }));
        form.selection_end = end.min(len);
        form.selection_start = start.min(form.selection_end);
        form.selection_direction = direction;
        self.track.version += 1;
    }

    /// Whether a form control is disabled, directly or through a fieldset or optgroup.
    pub fn is_disabled(&self, id: NodeId) -> bool {
        let Some(e) = self.element(id).filter(|e| e.is_html()) else { return false };
        match &*e.name.local {
            _ if e.state.contains(ElementState::FORM_CONTROL) => self.is_control_disabled(id, e),
            "button" | "input" | "select" | "textarea" | "fieldset" => self.is_control_disabled(id, e),
            "option" => {
                e.has_attr("disabled")
                    || self
                        .parent_element(id)
                        .is_some_and(|p| self.element(p).unwrap().is("optgroup") && self.element(p).unwrap().has_attr("disabled"))
            }
            "optgroup" => e.has_attr("disabled"),
            _ => false,
        }
    }
    fn is_control_disabled(&self, id: NodeId, e: &Element) -> bool {
        if e.has_attr("disabled") {
            return true;
        }
        let mut child = id;
        for a in self.ancestors_or_self(id).skip(1) {
            let Some(p) = self.element(a) else { break };
            if p.is("fieldset") && p.has_attr("disabled") {
                // Controls in the first legend stay enabled.
                let legend = self.child_elements(a).find(|&c| self.element(c).unwrap().is("legend"));
                if legend != Some(child) {
                    return true;
                }
            }
            child = a;
        }
        false
    }

    /// Scroll offset in CSS px. Clamping is up to layout. Only affects painting.
    pub fn set_scroll(&mut self, id: NodeId, left: f32, top: f32) {
        let e = self.element_mut(id);
        if e.scroll != (left, top) {
            e.scroll = (left, top);
            self.track.version += 1;
            self.track.scrolls += 1;
        }
    }

    // -----------------------------------------------------------------------------------------
    // Dirty tracking

    /// Changes whenever anything visible may have changed. Equal versions mean nothing to do.
    pub fn version(&self) -> u64 {
        self.track.version
    }

    /// Changes whenever something was scrolled.
    pub fn scroll_version(&self) -> u64 {
        self.track.scrolls
    }

    pub fn needs_restyle(&self) -> bool {
        !self.track.style_changes.is_empty()
            || !self.track.sheets_changed.is_empty()
            || self.node(self.root).flags.intersects(NodeFlags::STYLE_DESCENDANT | NodeFlags::STYLE_SUBTREE)
    }

    pub fn needs_relayout(&self) -> bool {
        self.node(self.root).flags.intersects(NodeFlags::LAYOUT_ANY)
    }

    fn mark(&mut self, id: NodeId, own: NodeFlags, ancestor: NodeFlags) {
        self.track.version += 1;
        if !self.is_connected(id) {
            return;
        }
        self.node_mut(id).flags |= own;
        let mut next = self.mark_parent(id);
        while let Some(n) = next {
            let node = self.node_mut(n);
            if node.flags.contains(ancestor) {
                break;
            }
            node.flags |= ancestor;
            next = self.mark_parent(n);
        }
    }

    pub fn mark_style_dirty(&mut self, id: NodeId, subtree: bool) {
        let own = if subtree { NodeFlags::STYLE_SUBTREE } else { NodeFlags::STYLE_DIRTY };
        self.mark(id, own, NodeFlags::STYLE_DESCENDANT);
    }

    pub(crate) fn mark_animated(&mut self, id: NodeId) {
        self.mark(id, NodeFlags::STYLE_ANIMATED, NodeFlags::STYLE_DESCENDANT);
    }

    pub fn mark_layout_dirty(&mut self, id: NodeId) {
        self.mark(id, NodeFlags::LAYOUT_DIRTY, NodeFlags::LAYOUT_DESCENDANT);
    }

    /// The boxes generated by `id` or its children must be rebuilt.
    pub fn mark_boxes_dirty(&mut self, id: NodeId) {
        self.mark(id, NodeFlags::LAYOUT_DIRTY | NodeFlags::BOXES_DIRTY, NodeFlags::LAYOUT_DESCENDANT);
    }

    /// The boxes of `id` keep their geometry but must copy its style and state again.
    pub(crate) fn mark_paint_dirty(&mut self, id: NodeId) {
        self.mark(id, NodeFlags::PAINT_DIRTY, NodeFlags::LAYOUT_DESCENDANT);
    }

    pub(crate) fn clear_style_flags(&mut self, id: NodeId) {
        self.node_mut(id).flags -= STYLE_FLAGS;
    }

    /// Clear one node's layout flags, once layout has dealt with it.
    pub fn clear_layout_flags(&mut self, id: NodeId) {
        self.node_mut(id).flags -= NodeFlags::LAYOUT_ANY;
    }

    /// Clear layout flags everywhere, only visiting dirty branches.
    pub fn clear_all_layout_flags(&mut self) {
        let mut stack = vec![self.root];
        while let Some(id) = stack.pop() {
            if self.node(id).flags.contains(NodeFlags::LAYOUT_DESCENDANT) {
                stack.extend(self.shadow_root(id).into_iter().chain(self.children(id)).filter(|&c| self.node(c).flags.intersects(NodeFlags::LAYOUT_ANY)));
            }
            self.clear_layout_flags(id);
        }
    }

    // -----------------------------------------------------------------------------------------
    // Mutation records

    /// Start or stop collecting `MutationRecord`s.
    pub fn record_mutations(&mut self, on: bool) {
        self.track.record_mutations = on;
        if !on {
            self.track.mutations.clear();
        }
    }

    pub fn take_mutations(&mut self) -> Vec<MutationRecord> {
        std::mem::take(&mut self.track.mutations)
    }

    fn record(&mut self, f: impl FnOnce() -> MutationRecord) {
        if self.track.record_mutations {
            self.track.mutations.push(f());
        }
    }

    // -----------------------------------------------------------------------------------------
    // Lifetime

    /// Count an outside reference (such as a JS wrapper) that keeps the node's whole tree alive.
    pub fn retain(&mut self, id: NodeId) {
        self.node_mut(id).refs += 1;
    }

    /// Drop an outside reference. Freeing is deferred to `collect_garbage`.
    pub fn release(&mut self, id: NodeId) {
        let node = self.node_mut(id);
        debug_assert!(node.refs > 0, "unbalanced release");
        node.refs = node.refs.saturating_sub(1);
        if node.refs == 0 && !node.flags.contains(NodeFlags::CONNECTED) {
            self.track.garbage.push(id);
        }
    }

    /// Free detached trees that were removed or released since the last call and that nobody
    /// retains. Call between tasks, when no unretained `NodeId`s to detached nodes are held.
    /// Returns the number of freed nodes.
    pub fn collect_garbage(&mut self) -> usize {
        let mut freed = 0;
        let mut kept = rustc_hash::FxHashSet::default();
        for id in std::mem::take(&mut self.track.garbage) {
            if self.get(id).is_none() || self.is_connected(id) {
                continue;
            }
            // Template content and shadow trees live and die with their host's tree.
            let mut top = id;
            loop {
                top = self.root_of(top);
                match self.node(top).kind {
                    NodeKind::Fragment { host: Some(h) } if self.get(h).is_some() => top = h,
                    NodeKind::Shadow(ref s) if self.get(s.host).is_some() => top = s.host,
                    _ => break,
                }
            }
            if self.is_connected(top) || kept.contains(&top) {
                continue;
            }
            let mut all = vec![top];
            let mut i = 0;
            let mut retained = false;
            while i < all.len() && !retained {
                let node = self.node(all[i]);
                retained = node.refs > 0;
                all.extend(node.as_element().and_then(|e| e.template_content));
                all.extend(node.as_element().and_then(|e| e.shadow));
                let children = self.children(all[i]);
                all.extend(children);
                i += 1;
            }
            if retained {
                kept.insert(top);
                continue;
            }
            freed += all.len();
            for n in all {
                let slot = &mut self.slots[n.index()];
                slot.node = None;
                slot.generation = slot.generation.wrapping_add(1);
                self.free.push(n.index() as u32);
            }
        }
        freed
    }

    /// Number of live nodes, connected or not.
    pub fn node_count(&self) -> usize {
        self.slots.len() - self.free.len()
    }
}

/// Whether a `<select>` shows one option at a time.
fn is_drop_down(e: &Element) -> bool {
    e.attr("size").and_then(|s| s.trim().parse::<u32>().ok()).is_none_or(|n| n <= 1)
}

/// Attributes that layout reads directly rather than through CSS.
fn affects_layout(e: &Element, name: &str) -> bool {
    match &*e.name.local {
        "img" | "video" | "canvas" | "iframe" | "embed" | "object" | "image" => matches!(name, "src" | "data" | "poster" | "type" | "srcset" | "sizes" | "loading" | "width" | "height" | "alt" | "href"),
        "input" | "textarea" | "select" | "option" | "optgroup" | "progress" | "meter" => {
            matches!(
                name,
                "type" | "value" | "placeholder" | "rows" | "cols" | "size" | "label" | "multiple" | "selected" | "disabled" | "max" | "min" | "wrap" | "src"
            )
        }
        "td" | "th" | "col" | "colgroup" => matches!(name, "colspan" | "rowspan" | "span"),
        "ol" | "li" | "ul" => matches!(name, "start" | "value" | "reversed"),
        "details" | "dialog" => name == "open",
        _ => e.is_svg() && !matches!(name, "class" | "id"),
    }
}
