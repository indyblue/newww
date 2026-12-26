//! The style engine: cascades stylesheets over a document into `ComputedStyle`s.

use crate::style::ComputedStyle;
use crate::tree::{Document, NodeId};
use std::rc::Rc;

/// How much work a style change causes, in increasing order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Damage {
    #[default]
    None,
    /// Same geometry.
    Repaint,
    /// Same boxes, new geometry.
    Relayout,
    /// `display`, generated content or similar changed: rebuild this subtree's boxes.
    Rebuild,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PseudoElement {
    Before,
    After,
    Placeholder,
    Selection,
    Marker,
    Backdrop,
    FirstLetter,
    FirstLine,
    FileSelectorButton,
    Scrollbar,
    ScrollbarTrack,
    ScrollbarThumb,
    ScrollbarButton,
    ScrollbarCorner,
    /// A `::-webkit-` pseudo-element we do not know: valid in selectors, matches nothing.
    Unknown,
}

/// Everything media queries and viewport units can ask about.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaContext {
    pub width: f32,
    pub height: f32,
    /// Device pixels per CSS px.
    pub scale: f32,
    pub dark: bool,
    pub reduced_motion: bool,
    pub print: bool,
}

impl Default for MediaContext {
    fn default() -> Self {
        Self { width: 1280.0, height: 720.0, scale: 1.0, dark: false, reduced_motion: false, print: false }
    }
}

/// Result of `StyleEngine::update`: nodes whose style changed, in document order.
#[derive(Clone, Debug, Default)]
pub struct StyleUpdate {
    pub changed: Vec<(NodeId, Damage)>,
    /// The largest damage in `changed`.
    pub damage: Damage,
}

#[derive(Default)]
pub struct StyleEngine {
    styles: Vec<Option<(u32, Rc<ComputedStyle>)>>,
}

impl StyleEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// Bring styles up to date. Cheap when nothing is dirty.
    pub fn update(&mut self, _doc: &mut Document, _media: &MediaContext) -> StyleUpdate {
        StyleUpdate::default()
    }

    /// Style of an element after `update`. `None` for non-elements and inside `display: none`.
    /// Text nodes use their parent's style.
    pub fn style_of(&self, id: NodeId) -> Option<&Rc<ComputedStyle>> {
        match self.styles.get(id.index())? {
            Some((generation, style)) if *generation == id.generation() => Some(style),
            _ => None,
        }
    }

    /// `None` when no rule applies or, for `Before`/`After`, when no box is generated.
    pub fn pseudo_style(&self, _id: NodeId, _pseudo: PseudoElement) -> Option<Rc<ComputedStyle>> {
        None
    }
}
