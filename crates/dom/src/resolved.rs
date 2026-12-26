//! `getComputedStyle()` serialization.

use crate::color::Color;
use crate::effects::write_resolved_transform;
use crate::properties::{LonghandId, PropertyId};
use crate::style::ComputedStyle;

/// `getComputedStyle(el).getPropertyValue(name)` for longhands, logical properties, shorthands
/// and custom properties. Empty for unknown names. Values that depend on layout (`width`,
/// `top`...) come out as computed; the caller substitutes used ones where the CSSOM asks for it.
pub fn get_property_value(style: &ComputedStyle, name: &str) -> String {
    get_resolved_value(style, name, (0.0, 0.0))
}

/// As `get_property_value`, resolving `transform` percentages against a border box size.
pub fn get_resolved_value(style: &ComputedStyle, name: &str, border_box: (f32, f32)) -> String {
    if name.starts_with("--") {
        return style.var(name).map(|v| v.to_string()).unwrap_or_default();
    }
    PropertyId::from_name(name).and_then(|id| resolve(style, id, border_box)).unwrap_or_default()
}

fn resolve(style: &ComputedStyle, id: PropertyId, border_box: (f32, f32)) -> Option<String> {
    let id = match id {
        PropertyId::Longhand(l) => l,
        PropertyId::Logical(l) => l.resolve(style.text.writing_mode, style.text.direction),
        PropertyId::Shorthand(s) => return s.collapse(&|id| resolve(style, id, border_box)),
    };
    if id == LonghandId::Transform {
        let mut out = String::new();
        write_resolved_transform(&style.effects.transform, border_box.0, border_box.1, &mut out);
        return Some(out);
    }
    Some(style.get(id).resolve_current(Color::Absolute(style.color())).to_css())
}
