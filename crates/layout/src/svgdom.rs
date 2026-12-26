//! Inline `<svg>`: DOM elements and their computed styles as an `nw_gfx::Svg`.

use crate::{Picture, Resources, convert};
use nw_dom::style::ComputedStyle;
use nw_dom::values::*;
use nw_dom::{Document, NodeId, NodeKind, StyleEngine};
use nw_gfx::{self as gfx, Affine, Svg, SvgNode, SvgPaint, SvgStyle};
use std::rc::Rc;

fn paint(p: &Paint, s: &ComputedStyle) -> SvgPaint {
    match p {
        Paint::None => SvgPaint::None,
        Paint::Color(c) => SvgPaint::Color(convert::color(s, *c)),
        Paint::Url(id, f) => SvgPaint::Url(id.trim_start_matches('#').to_string(), f.map(|c| convert::color(s, c))),
        Paint::ContextFill | Paint::ContextStroke => SvgPaint::Current,
    }
}

fn rule(r: FillRule) -> gfx::FillRule {
    match r {
        FillRule::NonZero => gfx::FillRule::NonZero,
        FillRule::EvenOdd => gfx::FillRule::EvenOdd,
    }
}

/// `root` leaves out what layout already applied to the `<svg>` box itself.
fn style(s: &ComputedStyle, transform: Option<&str>, root: bool) -> SvgStyle {
    let v = &s.svg;
    let e = &s.effects;
    let mut m = Affine::IDENTITY;
    if !root {
        if e.has_transform() {
            // Origins are in the user space of the viewport; percentages have no box to refer to.
            let (ox, oy) = (e.transform_origin.x.resolve(0.0), e.transform_origin.y.resolve(0.0));
            let l = |v: &LengthPercentage| v.resolve(0.0);
            m = Affine::translate(ox, oy);
            if let Some(t) = &e.translate {
                m = m.then(&Affine::translate(l(&t.x), l(&t.y)));
            }
            if let Some(r) = &e.rotate {
                m = m.then(&Affine::rotate(r.angle.to_radians()));
            }
            if let Some(k) = &e.scale {
                m = m.then(&Affine::scale(k.0, k.1));
            }
            for op in e.transform.iter() {
                m = m.then(&match op {
                    TransformOp::Matrix([a, b, c, d, e, f]) => Affine { a: *a, b: *b, c: *c, d: *d, e: *e, f: *f },
                    TransformOp::Translate(x, y) | TransformOp::Translate3d(x, y, _) => Affine::translate(l(x), l(y)),
                    TransformOp::Scale(x, y) | TransformOp::Scale3d(x, y, _) => Affine::scale(*x, *y),
                    TransformOp::Rotate(d) => Affine::rotate(d.to_radians()),
                    TransformOp::Skew(x, y) => Affine::skew(x.to_radians(), y.to_radians()),
                    _ => Affine::IDENTITY,
                });
            }
            m = m.then(&Affine::translate(-ox, -oy));
        } else if let Some(t) = transform {
            m = gfx::svg::parse_transform(t);
        }
    }
    SvgStyle {
        color: convert::abs_color(s.color()),
        fill: paint(&v.fill, s),
        fill_opacity: v.fill_opacity,
        fill_rule: rule(v.fill_rule),
        clip_rule: rule(v.clip_rule),
        stroke: paint(&v.stroke, s),
        stroke_opacity: v.stroke_opacity,
        stroke_width: v.stroke_width.resolve(1.0),
        cap: match v.stroke_linecap {
            LineCap::Butt => gfx::LineCap::Butt,
            LineCap::Round => gfx::LineCap::Round,
            LineCap::Square => gfx::LineCap::Square,
        },
        join: match v.stroke_linejoin {
            LineJoin::Miter => gfx::LineJoin::Miter,
            LineJoin::Round => gfx::LineJoin::Round,
            LineJoin::Bevel => gfx::LineJoin::Bevel,
        },
        miter: v.stroke_miterlimit,
        dash: v.stroke_dasharray.iter().map(|d| d.resolve(1.0)).collect(),
        dash_offset: v.stroke_dashoffset.resolve(1.0),
        font: convert::font_desc(&s.font, ""),
        anchor: match v.text_anchor {
            TextAnchor::Start => 0,
            TextAnchor::Middle => 1,
            TextAnchor::End => 2,
        },
        baseline: v.dominant_baseline.name().to_string(),
        visible: s.inherited.visibility == Visibility::Visible,
        letter_spacing: s.font.letter_spacing,
        markers: [&v.marker_start, &v.marker_mid, &v.marker_end].map(|m| m.to_string()),
        display: s.layout.display != Display::None,
        opacity: if root { 1.0 } else { e.opacity },
        transform: m,
        clip_path: match &e.clip_path {
            ClipPath::Url(u) if !root => u.trim_start_matches('#').to_string(),
            _ => String::new(),
        },
        mask: match e.mask_images.first() {
            Some(Image::Url(u)) if !root => u.trim_start_matches('#').to_string(),
            _ => String::new(),
        },
        filter: match e.filter.last() {
            Some(FilterOp::Url(u)) if !root => u.trim_start_matches('#').to_string(),
            _ => String::new(),
        },
        filters: if root { vec![] } else { crate::paint::filters(s, &e.filter, |_| None) },
        stop_color: SvgPaint::Color(convert::color(s, s.misc.stop_color)),
        stop_opacity: s.misc.stop_opacity,
        non_scaling: s.misc.vector_effect == VectorEffect::NonScalingStroke,
    }
}

/// An element with its attributes only.
pub(crate) fn plain(doc: &Document, id: NodeId) -> SvgNode {
    let Some(el) = doc.element(id) else { return SvgNode::default() };
    SvgNode {
        tag: el.local_name().to_string(),
        attrs: el.attributes().iter().map(|a| (a.name.local.to_string(), a.value.clone())).collect(),
        children: doc.children(id).filter(|c| doc.element(*c).is_some()).map(|c| plain(doc, c)).collect(),
        ..Default::default()
    }
}

/// References that are still to be found, the style of the element that has them, and whether they are to other files.
type Refs = Vec<(String, Rc<ComputedStyle>, bool)>;

/// An element of another file, whose ids become `file#id`.
fn import(n: &SvgNode, file: &str, user: &Rc<ComputedStyle>, refs: &mut Refs) -> SvgNode {
    let attr = |(k, v): &(String, String)| {
        let mut v = if v.contains("var(") { user.substitute(v).unwrap_or_else(|| v.clone()) } else { v.clone() };
        if k == "id" || k == "href" && v.starts_with('#') {
            v = format!("{file}#{}", v.trim_start_matches('#'));
            if k == "href" {
                refs.push((v.clone(), user.clone(), true));
            }
        } else if v.contains("url(") {
            v = v.replace("url(\"#", "url(#").replace("url('#", "url(#").replace("url(#", &format!("url({file}#"));
            for u in v.split("url(").skip(1) {
                refs.push((u.split([')', '"', '\'']).next().unwrap_or("").to_string(), user.clone(), true));
            }
        }
        (k.clone(), v)
    };
    let attrs = n.attrs.iter().map(attr).collect();
    let children = n.children.iter().map(|c| import(c, file, user, refs)).collect();
    SvgNode { attrs, children, tag: n.tag.clone(), text: n.text.clone(), ..Default::default() }
}

#[allow(clippy::too_many_arguments)]
fn node(doc: &Document, styles: &StyleEngine, id: NodeId, inherited: &Rc<ComputedStyle>, root: bool, user: &ComputedStyle, refs: &mut Refs, keys: &mut Vec<NodeId>) -> SvgNode {
    let el = match &doc.node(id).kind {
        NodeKind::Text(t) => return SvgNode { text: t.clone(), ..Default::default() },
        NodeKind::Element(e) => e,
        _ => return SvgNode::default(),
    };
    keys.push(id);
    let key = keys.len() as u32;
    let s = styles.style_of(id).unwrap_or(inherited);
    let attr = |v: &String| if v.contains("var(") { user.substitute(v).unwrap_or_else(|| v.clone()) } else { v.clone() };
    let attrs: Vec<(String, String)> = el.attributes().iter().map(|a| (a.name.local.to_string(), attr(&a.value))).collect();
    let st = style(s, el.attr("transform"), root);
    let mut note = |u: &str, file: bool| {
        if !u.is_empty() {
            refs.push((u.to_string(), s.clone(), file));
        }
    };
    if let Some((_, h)) = attrs.iter().find(|a| a.0 == "href") {
        match h.strip_prefix('#') {
            Some(id) => note(id, false),
            None if el.local_name() == "use" => note(h, true),
            None => {}
        }
    }
    for p in [&st.fill, &st.stroke] {
        if let SvgPaint::Url(u, _) = p {
            note(u, false);
        }
    }
    note(&st.clip_path, false);
    note(&st.mask, false);
    note(&st.filter, false);
    let children = doc
        .children(id)
        .filter(|c| matches!(doc.node(*c).kind, NodeKind::Element(_) | NodeKind::Text(_)))
        .map(|c| node(doc, styles, c, s, false, user, refs, keys))
        .collect();
    SvgNode { key, tag: el.local_name().to_string(), attrs, text: String::new(), children, style: Some(Box::new(st)) }
}

/// The element as a picture, the style it inherits from, and the nodes that keys 1, 2… stand for.
pub(crate) fn build(doc: &Document, styles: &StyleEngine, res: &dyn Resources, id: NodeId, s: &Rc<ComputedStyle>) -> (Svg, SvgStyle, Vec<NodeId>) {
    let (mut refs, mut keys) = (Vec::new(), Vec::new());
    let root = node(doc, styles, id, s, true, s, &mut refs, &mut keys);
    let mut svg = Svg { root, ..Default::default() };
    // Sprites live in other `<svg>` elements of the page.
    let mut i = 0;
    while i < refs.len() && i < 1000 {
        let (r, user, file) = refs[i].clone();
        i += 1;
        if svg.external.contains_key(&r) {
            continue;
        }
        if file {
            let (file, id) = r.rsplit_once('#').map_or((&*r, None), |(f, i)| (f, Some(i)));
            if let Some(Picture::Svg(f)) = Some(file).filter(|f| !f.trim().is_empty()).and_then(|f| res.image(f))
                && let Some(n) = f.find(id)
            {
                let x = import(n, file, &user, &mut refs);
                svg.external.insert(r, x);
            }
        } else if let Some(n) = doc.element_by_id_near(id, &r).filter(|n| !doc.contains(id, *n)) {
            let x = node(doc, styles, n, s, false, &user, &mut refs, &mut keys);
            svg.external.insert(r, x);
        }
    }
    (svg, style(s, None, true), keys)
}
