//! DOM tree, HTML parsing, CSS parsing and the cascade. Knows nothing about JS or pixels.

pub mod color;
pub mod css;
mod dom;
mod engine;
pub mod html;
pub mod style;
pub mod stylesheet;
mod tree;
pub mod values;

pub use dom::MutationRecord;
pub use engine::*;
pub use html5ever::{LocalName, Namespace, Prefix, QualName, local_name, ns};
pub use style::ComputedStyle;
pub use tree::*;
