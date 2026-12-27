//! The document tree: an arena of nodes addressed by generational ids.

use bitflags::bitflags;
use html5ever::{LocalName, Namespace, Prefix, QualName, ns};
use rustc_hash::FxHashMap;
use std::num::NonZeroU32;

/// Interned string used for tag names, attribute names, ids and classes.
pub type Atom = LocalName;

/// Handle to a node. Stale handles (to freed nodes) are detected, never misread.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId {
    /// Slot index plus one.
    slot: NonZeroU32,
    generation: u32,
}

impl NodeId {
    pub(crate) fn new(index: usize, generation: u32) -> Self {
        Self { slot: NonZeroU32::new(index as u32 + 1).unwrap(), generation }
    }
    /// Arena slot, dense enough to index side tables. Reused after a node is freed.
    pub fn index(self) -> usize {
        self.slot.get() as usize - 1
    }
    pub fn generation(self) -> u32 {
        self.generation
    }
    /// Round-trips through `from_bits`, for storing in JS wrappers.
    pub fn to_bits(self) -> u64 {
        (self.generation as u64) << 32 | self.slot.get() as u64
    }
    pub fn from_bits(bits: u64) -> Option<Self> {
        Some(Self { slot: NonZeroU32::new(bits as u32)?, generation: (bits >> 32) as u32 })
    }
}

impl std::fmt::Debug for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "#{}.{}", self.index(), self.generation)
    }
}

#[derive(Debug)]
pub struct Node {
    pub(crate) parent: Option<NodeId>,
    pub(crate) first_child: Option<NodeId>,
    pub(crate) last_child: Option<NodeId>,
    pub(crate) prev_sibling: Option<NodeId>,
    pub(crate) next_sibling: Option<NodeId>,
    pub(crate) flags: NodeFlags,
    /// Outside references, see `Document::retain`.
    pub(crate) refs: u32,
    pub kind: NodeKind,
}

#[derive(Debug)]
pub enum NodeKind {
    Document,
    Doctype(Doctype),
    /// `host` is the `<template>` element when this is template content.
    Fragment {
        host: Option<NodeId>,
    },
    Shadow(Box<crate::shadow::ShadowRoot>),
    Element(Box<Element>),
    Text(String),
    Comment(String),
    /// Target and data of a processing instruction. Only in XML, or made by scripts.
    Instruction(String, String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Doctype {
    pub name: String,
    pub public_id: String,
    pub system_id: String,
}

bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct NodeFlags: u16 {
        /// In the main document tree.
        const CONNECTED = 1;
        /// This element's own style must be recomputed.
        const STYLE_DIRTY = 2;
        /// Some descendant has `STYLE_DIRTY` or `STYLE_SUBTREE`.
        const STYLE_DESCENDANT = 4;
        /// This whole subtree must be recomputed.
        const STYLE_SUBTREE = 8;
        /// Box geometry of this node must be recomputed.
        const LAYOUT_DIRTY = 16;
        /// Some descendant has `LAYOUT_DIRTY`.
        const LAYOUT_DESCENDANT = 32;
        /// Boxes must be rebuilt: children or `display` changed (implies `LAYOUT_DIRTY`).
        const BOXES_DIRTY = 64;
        /// Only the animated values on top of this element's style changed.
        const STYLE_ANIMATED = 128;
        /// Something without geometry that boxes copy has changed: colors, checkedness.
        const PAINT_DIRTY = 256;
        /// Connected, but in a shadow tree.
        const IN_SHADOW = 512;
    }

    /// State that selectors can match and that is not an attribute.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct ElementState: u16 {
        const HOVER = 1;
        const ACTIVE = 2;
        const FOCUS = 4;
        const FOCUS_VISIBLE = 8;
        /// Set on the focused element and its ancestors.
        const FOCUS_WITHIN = 16;
        /// Checkedness of inputs, selectedness of options.
        const CHECKED = 32;
        const INDETERMINATE = 64;
        /// The checkedness was changed by the user or script, so the attribute no longer applies.
        const CHECKED_DIRTY = 128;
        const TARGET = 256;
        const VISITED = 512;
        const FULLSCREEN = 1024;
        const USER_INVALID = 2048;
        /// `<dialog>` shown with `showModal()`.
        const MODAL = 4096;
        const POPOVER_OPEN = 8192;
        /// A custom element that takes part in forms.
        const FORM_CONTROL = 16384;
        /// A custom element whose class has been applied, for `:defined`.
        const DEFINED = 32768;
    }
}

impl NodeFlags {
    /// Set on every node whose boxes, or whose descendants' boxes, are out of date.
    pub const LAYOUT_ANY: Self = Self::LAYOUT_DIRTY.union(Self::LAYOUT_DESCENDANT).union(Self::BOXES_DIRTY).union(Self::PAINT_DIRTY);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attribute {
    pub name: QualName,
    pub value: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectionDirection {
    #[default]
    None,
    Forward,
    Backward,
}

/// Live state of a text control or `<select>`. Offsets are UTF-16 code units.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FormControl {
    pub value: String,
    /// The value no longer follows the `value` attribute / text content. On a `<select>`: no
    /// option is selected, and that is on purpose.
    pub dirty: bool,
    /// The user changed it last.
    pub edited: bool,
    pub selection_start: u32,
    pub selection_end: u32,
    pub selection_direction: SelectionDirection,
}

#[derive(Debug)]
pub struct Element {
    pub(crate) name: QualName,
    pub(crate) attrs: Vec<Attribute>,
    pub(crate) id: Option<Atom>,
    pub(crate) classes: Vec<Atom>,
    pub(crate) template_content: Option<NodeId>,
    pub(crate) shadow: Option<NodeId>,
    /// `:state()` names of a custom element.
    #[allow(clippy::box_collection)] // rare, so elements stay small
    pub(crate) custom_states: Option<Box<Vec<Atom>>>,
    pub(crate) state: ElementState,
    pub(crate) form: Option<Box<FormControl>>,
    pub(crate) scroll: (f32, f32),
    /// A script that ran, or never may. Copies are the same.
    pub(crate) script_started: bool,
    pub(crate) inline_style: Option<Box<crate::stylesheet::DeclarationBlock>>,
    /// `ElementSelectorFlags` bits noted while matching: which selectors looked at children.
    pub(crate) selector_flags: std::cell::Cell<u32>,
}

impl Element {
    pub fn name(&self) -> &QualName {
        &self.name
    }
    pub fn local_name(&self) -> &Atom {
        &self.name.local
    }
    pub fn namespace(&self) -> &Namespace {
        &self.name.ns
    }
    pub fn prefix(&self) -> Option<&Prefix> {
        self.name.prefix.as_ref()
    }
    pub fn is_html(&self) -> bool {
        self.name.ns == ns!(html)
    }
    /// An HTML element with this local name.
    pub fn is(&self, local: &str) -> bool {
        self.is_html() && &*self.name.local == local
    }
    pub fn is_svg(&self) -> bool {
        self.name.ns == ns!(svg)
    }
    pub fn attributes(&self) -> &[Attribute] {
        &self.attrs
    }
    /// Attribute in no namespace.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|a| a.name.ns.is_empty() && &*a.name.local == name).map(|a| a.value.as_str())
    }
    pub fn has_attr(&self, name: &str) -> bool {
        self.attr(name).is_some()
    }
    pub(crate) fn language(&self) -> Option<&str> {
        self.attrs.iter().find(|a| &*a.name.local == "lang" && a.name.ns == ns!(xml)).map(|a| a.value.as_str()).or_else(|| self.attr("lang"))
    }
    pub fn id(&self) -> Option<&Atom> {
        self.id.as_ref()
    }
    pub fn classes(&self) -> &[Atom] {
        &self.classes
    }
    pub fn template_content(&self) -> Option<NodeId> {
        self.template_content
    }
    pub fn state(&self) -> ElementState {
        self.state
    }
    pub fn form(&self) -> Option<&FormControl> {
        self.form.as_deref()
    }
    /// (left, top) scroll offset in CSS px.
    pub fn scroll(&self) -> (f32, f32) {
        self.scroll
    }
    pub fn inline_style(&self) -> Option<&crate::stylesheet::DeclarationBlock> {
        self.inline_style.as_deref()
    }
}

impl Node {
    pub fn parent(&self) -> Option<NodeId> {
        self.parent
    }
    pub fn first_child(&self) -> Option<NodeId> {
        self.first_child
    }
    pub fn last_child(&self) -> Option<NodeId> {
        self.last_child
    }
    pub fn prev_sibling(&self) -> Option<NodeId> {
        self.prev_sibling
    }
    pub fn next_sibling(&self) -> Option<NodeId> {
        self.next_sibling
    }
    pub fn flags(&self) -> NodeFlags {
        self.flags
    }
    pub fn as_element(&self) -> Option<&Element> {
        match &self.kind {
            NodeKind::Element(e) => Some(e),
            _ => None,
        }
    }
    pub fn as_text(&self) -> Option<&str> {
        match &self.kind {
            NodeKind::Text(t) => Some(t),
            _ => None,
        }
    }
    pub fn is_element(&self) -> bool {
        matches!(self.kind, NodeKind::Element(_))
    }
    pub fn is_text(&self) -> bool {
        matches!(self.kind, NodeKind::Text(_))
    }
}

#[derive(Debug)]
pub(crate) struct Slot {
    pub generation: u32,
    pub node: Option<Node>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum QuirksMode {
    #[default]
    NoQuirks,
    LimitedQuirks,
    Quirks,
}

/// Owns every node, connected or not.
pub struct Document {
    pub(crate) slots: Vec<Slot>,
    pub(crate) free: Vec<u32>,
    pub(crate) root: NodeId,
    pub(crate) quirks: QuirksMode,
    /// Connected elements by `id`.
    pub(crate) ids: FxHashMap<Atom, Vec<NodeId>>,
    pub(crate) track: crate::dom::Tracking,
    pub(crate) hovered: Option<NodeId>,
    pub(crate) active: Option<NodeId>,
    pub(crate) focused: Option<NodeId>,
    /// Connected shadow roots.
    pub(crate) shadows: rustc_hash::FxHashSet<NodeId>,
    /// Connected elements whose direction follows their text (`dir=auto`), and whether that is right to left.
    pub(crate) auto_dirs: rustc_hash::FxHashMap<NodeId, bool>,
    /// Forms of controls that the parser had to put elsewhere, as those between the rows of a table.
    pub(crate) parsed_forms: rustc_hash::FxHashMap<NodeId, NodeId>,
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

impl Document {
    /// An empty document.
    pub fn new() -> Self {
        let root = Node {
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
            flags: NodeFlags::CONNECTED,
            refs: 0,
            kind: NodeKind::Document,
        };
        Self {
            slots: vec![Slot { generation: 0, node: Some(root) }],
            free: Vec::new(),
            root: NodeId::new(0, 0),
            quirks: QuirksMode::NoQuirks,
            ids: Default::default(),
            track: Default::default(),
            hovered: None,
            active: None,
            focused: None,
            shadows: Default::default(),
            auto_dirs: Default::default(),
            parsed_forms: Default::default(),
        }
    }

    /// The document node.
    pub fn root(&self) -> NodeId {
        self.root
    }

    pub fn quirks_mode(&self) -> QuirksMode {
        self.quirks
    }

    /// `None` if the node was freed.
    pub fn get(&self, id: NodeId) -> Option<&Node> {
        let slot = self.slots.get(id.index())?;
        (slot.generation == id.generation).then_some(slot.node.as_ref()).flatten()
    }

    /// Panics if the node was freed.
    #[track_caller]
    pub fn node(&self, id: NodeId) -> &Node {
        self.get(id).expect("stale NodeId")
    }

    pub fn element(&self, id: NodeId) -> Option<&Element> {
        self.get(id)?.as_element()
    }

    /// The root element (`<html>`).
    pub fn document_element(&self) -> Option<NodeId> {
        self.children(self.root).find(|&c| self.node(c).is_element())
    }

    pub fn children(&self, id: NodeId) -> Children<'_> {
        Children { doc: self, next: self.node(id).first_child }
    }
}

pub struct Children<'a> {
    doc: &'a Document,
    next: Option<NodeId>,
}

impl Iterator for Children<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        let id = self.next?;
        self.next = self.doc.node(id).next_sibling;
        Some(id)
    }
}
