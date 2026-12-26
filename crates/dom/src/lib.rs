//! DOM tree, HTML parsing, CSS parsing and the cascade. Knows nothing about JS or pixels.

pub mod color;
mod color_parse;
pub mod css;
mod dom;
pub mod effects;
mod engine;
pub mod grammar;
pub mod html;
pub mod media;
pub mod properties;
pub mod selector;
pub mod shorthand;
pub mod style;
pub mod stylesheet;
mod tree;
pub mod values;

pub use dom::MutationRecord;
pub use engine::*;
pub use html5ever::{LocalName, Namespace, Prefix, QualName, local_name, ns};
pub use style::ComputedStyle;
pub use tree::*;
