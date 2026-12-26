//! DOM tree, HTML parsing, CSS parsing and the cascade. Knows nothing about JS or pixels.

mod animate;
mod cascade;
pub mod color;
mod color_parse;
pub mod css;
mod dom;
pub mod effects;
mod engine;
pub mod grammar;
mod hints;
pub mod html;
pub mod media;
pub mod properties;
mod resolved;
mod rules;
pub mod selector;
mod shadow;
pub mod shorthand;
pub mod source;
pub mod style;
pub mod stylesheet;
mod tree;
pub mod values;
mod vars;
pub mod xml;

pub use animate::{AnimationEngine, AnimationEvent, AnimationEventKind, AnimationTarget, Clock, Running};
pub use cascade::MetricsFn;
pub use dom::MutationRecord;
pub use engine::*;
pub use html5ever::{LocalName, Namespace, Prefix, QualName, local_name, ns};
pub use resolved::{get_property_value, get_resolved_value};
pub use shadow::{ShadowOptions, ShadowRoot};
pub use style::ComputedStyle;
pub use tree::*;
