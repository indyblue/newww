//! `getComputedStyle()` serialization.

use crate::color::Color;
use crate::effects::write_resolved_transform;
use crate::properties::{LonghandId, PropertyId, Value};
use crate::style::ComputedStyle;
use crate::values::{LengthPercentage, Position, TransformOrigin};

/// `getComputedStyle(el).getPropertyValue(name)` for longhands, logical properties, shorthands
/// and custom properties. Empty for unknown names. Values that depend on layout (`width`,
/// `top`...) come out as computed; the caller substitutes used ones where the CSSOM asks for it.
pub fn get_property_value(style: &ComputedStyle, name: &str) -> String {
    get_resolved_value(style, name, None)
}

/// As `get_property_value`, resolving percentages of transforms and origins against a border box.
pub fn get_resolved_value(style: &ComputedStyle, name: &str, border_box: Option<(f32, f32)>) -> String {
    if name.starts_with("--") {
        return style.var(name).map(|v| crate::vars::serialize(v)).unwrap_or_default();
    }
    PropertyId::from_name(name).and_then(|id| resolve(style, id, border_box)).unwrap_or_default()
}

fn resolve(style: &ComputedStyle, id: PropertyId, border_box: Option<(f32, f32)>) -> Option<String> {
    let id = match id {
        PropertyId::Longhand(l) => l,
        PropertyId::Logical(l) => l.resolve(style.text.writing_mode, style.text.direction),
        PropertyId::Shorthand(s) => return s.collapse(&|id| resolve(style, id, border_box)),
    };
    if id == LonghandId::Transform {
        let mut out = String::new();
        let (w, h) = border_box.unwrap_or_default();
        write_resolved_transform(&style.effects.transform, w, h, &mut out);
        return Some(out);
    }
    let mut value = style.get(id).resolve_current(Color::Absolute(style.color()));
    if let Value::PerspectiveOrigin(Position { x, y }) | Value::TransformOrigin(TransformOrigin { x, y, .. }) = &mut value
        && let Some((w, h)) = border_box
    {
        *x = LengthPercentage::Px(x.resolve(w));
        *y = LengthPercentage::Px(y.resolve(h));
    }
    Some(value.to_css())
}
