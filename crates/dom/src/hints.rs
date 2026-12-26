//! Presentational attributes (`width`, `bgcolor`, SVG `fill`...) as CSS declarations.

use crate::shorthand::parse_color;
use crate::tree::{Document, Element, NodeId};
use std::fmt::Write;

/// SVG attributes that are CSS properties. `width` and `height` only on elements they style.
const SVG: &[&str] = &[
    "clip-path",
    "clip-rule",
    "color",
    "color-interpolation",
    "color-interpolation-filters",
    "cursor",
    "direction",
    "display",
    "dominant-baseline",
    "fill",
    "fill-opacity",
    "fill-rule",
    "filter",
    "flood-color",
    "flood-opacity",
    "font-family",
    "font-size",
    "font-style",
    "font-weight",
    "image-rendering",
    "letter-spacing",
    "marker-end",
    "marker-mid",
    "marker-start",
    "mask",
    "opacity",
    "overflow",
    "pointer-events",
    "shape-rendering",
    "stop-color",
    "stop-opacity",
    "stroke",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-opacity",
    "stroke-width",
    "text-anchor",
    "text-decoration",
    "text-rendering",
    "transform-origin",
    "unicode-bidi",
    "vector-effect",
    "visibility",
    "word-spacing",
    "writing-mode",
];

const HTML: &[&str] = &[
    "align",
    "background",
    "bgcolor",
    "border",
    "bordercolor",
    "cellpadding",
    "cellspacing",
    "clear",
    "color",
    "face",
    "frame",
    "height",
    "hspace",
    "nowrap",
    "rules",
    "size",
    "text",
    "type",
    "valign",
    "vspace",
    "width",
    "noshade",
];

/// Whether changing this attribute can change what `css` returns.
pub(crate) fn is_hint(e: &Element, attr: &str) -> bool {
    if e.is_svg() { SVG.contains(&attr) || matches!(attr, "width" | "height") } else { HTML.contains(&attr) }
}

/// `100`, `50%`, `12.5px`: digits, then an optional percent sign, ignoring what follows.
fn dimension(v: &str) -> Option<String> {
    let v = v.trim_start();
    let end = v.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(v.len());
    let n: f32 = v[..end].parse().ok()?;
    Some(format!("{n}{}", if v[end..].starts_with('%') { "%" } else { "px" }))
}

/// Legacy color: anything CSS accepts, or hex digits without `#`.
fn color(v: &str) -> Option<String> {
    let v = v.trim();
    let hash = format!("#{v}");
    let css = if parse_color(v).is_some() { v } else { &hash };
    parse_color(css).map(|_| css.to_owned())
}

/// Declarations for the presentational attributes of `id`, empty if it has none.
pub(crate) fn css(doc: &Document, id: NodeId) -> String {
    let mut out = String::new();
    let Some(e) = doc.element(id) else { return out };
    let cell = e.is("td") || e.is("th");
    if e.attributes().is_empty() && !cell {
        return out;
    }
    if e.is_svg() {
        svg(e, &mut out);
        return out;
    }
    if !e.is_html() {
        return out;
    }
    let mut put = |name: &str, value: &str| {
        let _ = write!(out, "{name}:{value};");
    };
    let mut size = |names: &[&str]| {
        for name in names {
            if let Some(v) = e.attr(name).and_then(dimension) {
                put(name, &v);
            }
        }
    };
    let tag = &**e.local_name();
    match tag {
        "img" | "video" | "canvas" | "iframe" | "object" | "embed" | "input" | "source" => {
            let sized = tag != "input" || e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("image"));
            if sized && tag != "canvas" {
                size(&["width", "height"]);
            }
            let number = |n: &str| e.attr(n).and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| *v > 0.0);
            if let (true, Some(w), Some(h)) = (sized && matches!(tag, "img" | "video" | "canvas"), number("width"), number("height")) {
                put("aspect-ratio", &format!("auto {w} / {h}"));
            }
            for (attr, sides) in [("hspace", ["margin-left", "margin-right"]), ("vspace", ["margin-top", "margin-bottom"])] {
                if let Some(v) = e.attr(attr).and_then(dimension) {
                    sides.iter().for_each(|s| put(s, &v));
                }
            }
            if let Some(b) = e.attr("border").and_then(dimension) {
                put("border", &format!("{b} solid"));
            }
        }
        "table" | "td" | "th" | "col" | "colgroup" | "tr" | "thead" | "tbody" | "tfoot" => size(&["width", "height"]),
        "hr" => {
            size(&["width"]);
            if let Some(v) = e.attr("size").and_then(dimension) {
                put("height", &v);
            }
            if let Some(c) = e.attr("color").and_then(color) {
                put("border-color", &c);
                put("background-color", &c);
            }
            if e.has_attr("noshade") {
                put("border-style", "solid");
            }
            match e.attr("align") {
                Some("left") => put("margin-left", "0"),
                Some("right") => put("margin-right", "0"),
                _ => {}
            }
        }
        "font" => {
            if let Some(c) = e.attr("color").and_then(color) {
                put("color", &c);
            }
            if let Some(f) = e.attr("face").filter(|f| !f.contains(';')) {
                put("font-family", f);
            }
            if let Some(s) = e.attr("size") {
                let s = s.trim();
                let relative = s.starts_with(['+', '-']);
                if let Ok(n) = s.trim_start_matches('+').parse::<i32>() {
                    let n = if relative { 3 + n } else { n };
                    put("font-size", ["x-small", "small", "medium", "large", "x-large", "xx-large", "xxx-large"][n.clamp(1, 7) as usize - 1]);
                }
            }
        }
        "ol" | "ul" | "li" => {
            let kind = match e.attr("type").map(str::trim) {
                Some("1") => Some("decimal"),
                Some("a") => Some("lower-alpha"),
                Some("A") => Some("upper-alpha"),
                Some("i") => Some("lower-roman"),
                Some("I") => Some("upper-roman"),
                Some(t) => ["disc", "circle", "square", "none"].into_iter().find(|k| t.eq_ignore_ascii_case(k)),
                None => None,
            };
            if let Some(k) = kind {
                put("list-style-type", k);
            }
        }
        "br" => {
            if let Some(v @ ("left" | "right" | "both" | "all")) = e.attr("clear") {
                put("clear", if v == "all" { "both" } else { v });
            }
        }
        "body" => {
            if let Some(c) = e.attr("text").and_then(color) {
                put("color", &c);
            }
        }
        _ => {}
    }
    if matches!(tag, "body" | "table" | "thead" | "tbody" | "tfoot" | "tr" | "td" | "th") {
        if let Some(c) = e.attr("bgcolor").and_then(color) {
            put("background-color", &c);
        }
        if let Some(u) = e.attr("background").filter(|u| !u.trim().is_empty()) {
            let mut url = String::new();
            crate::css::write_url(&mut url, u.trim());
            put("background-image", &url);
        }
    }
    let align = e.attr("align").map(str::to_ascii_lowercase);
    if let Some(a) = align.as_deref() {
        match (tag, a) {
            ("table", "center") => {
                put("margin-left", "auto");
                put("margin-right", "auto");
            }
            ("table" | "img" | "iframe" | "object" | "embed", "left" | "right") => put("float", a),
            ("img" | "iframe" | "object" | "embed" | "input", "top" | "middle" | "bottom") => {
                put("vertical-align", if a == "bottom" { "baseline" } else { a });
            }
            ("div" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "td" | "th" | "tr" | "thead" | "tbody" | "tfoot" | "caption" | "col", _) => {
                match a {
                    "left" => put("text-align", "-webkit-left"),
                    "right" => put("text-align", "-webkit-right"),
                    "center" | "middle" => put("text-align", "-webkit-center"),
                    "justify" => put("text-align", "justify"),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    if matches!(tag, "td" | "th" | "tr" | "thead" | "tbody" | "tfoot" | "col")
        && let Some(v) = e.attr("valign").map(str::to_ascii_lowercase)
        && matches!(v.as_str(), "top" | "middle" | "bottom" | "baseline")
    {
        put("vertical-align", &v);
    }
    if tag == "table" {
        if let Some(v) = e.attr("cellspacing").and_then(dimension) {
            put("border-spacing", &v);
        }
        let color = e.attr("bordercolor").and_then(color);
        if let Some(v) = e.attr("border").map(|b| dimension(b).unwrap_or("1px".into())).filter(|v| v != "0px") {
            put("border-width", &v);
            put("border-style", if color.is_some() { "solid" } else { "outset" });
        }
        if let Some(c) = color {
            put("border-color", &c);
        }
    }
    if cell {
        if e.has_attr("nowrap") {
            put("white-space", "nowrap");
        }
        let table = doc.ancestors_or_self(id).find_map(|n| doc.element(n).filter(|e| e.is("table")));
        if let Some(table) = table {
            if let Some(p) = table.attr("cellpadding").and_then(dimension) {
                put("padding", &p);
            }
            let ruled = table.attr("border").is_some_and(|b| dimension(b).is_none_or(|v| v != "0px"));
            if ruled {
                put("border", if table.has_attr("bordercolor") { "1px solid" } else { "1px inset" });
                put("border-color", "inherit");
            }
        }
    }
    out
}

fn svg(e: &Element, out: &mut String) {
    let sized = matches!(&**e.local_name(), "svg" | "image" | "foreignObject");
    for a in e.attributes().iter().filter(|a| a.name.ns.is_empty()) {
        let name = &*a.name.local;
        let known = SVG.contains(&name) || sized && matches!(name, "width" | "height");
        if known && !a.value.contains(';') {
            // Lengths may be unitless in attributes.
            let length = matches!(name, "font-size" | "letter-spacing" | "word-spacing" | "width" | "height");
            let unit = if length && a.value.trim().parse::<f32>().is_ok() { "px" } else { "" };
            let _ = write!(out, "{name}:{}{unit};", a.value.trim());
        }
    }
}
