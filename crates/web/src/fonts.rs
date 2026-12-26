//! Native half of `js/fonts.js`: `document.fonts` and `FontFace`.

use crate::bind::*;
use nw_dom::stylesheet::{FontFace, FontSource, Origin, Rule, StyleSheet};
use nw_dom::values::FontStyle;
use nw_gfx::canvas::parse_font;
use nw_js::{Args, Context, Value};
use nw_layout::FaceState;
use std::rc::Rc;

/// Something about the fonts of the page changed.
pub fn changed(ctx: &mut Context) {
    let Some(part) = crate::script::used_part(ctx, "fonts") else { return };
    if let Err(e) = ctx.invoke(&part.into(), "changed", &[]) {
        nw_node::event_loop::report_uncaught(ctx, &e);
    }
}

fn rule_of(css: &str) -> Option<Rc<FontFace>> {
    StyleSheet::parse(css, Origin::Author).rules.into_iter().find_map(|r| match r {
        Rule::FontFace(f) => Some(f),
        _ => None,
    })
}
fn describe(ctx: &mut Context, f: &FontFace) -> Vec<Value> {
    let ranges = f.unicode_range.iter().flat_map(|r| [(r.0 as f64).into(), (r.1 as f64).into()]).collect();
    let descriptors = f.descriptors.iter().flat_map(|(k, v)| [js_str(k), js_str(v)]).collect();
    let urls = f.sources.iter().filter_map(|s| match s {
        FontSource::Url { url, .. } => Some(js_str(url)),
        FontSource::Local(_) => None,
    });
    let urls = urls.collect();
    vec![
        js_str(&f.family),
        (f.weight.0 as f64).into(),
        (f.weight.1 as f64).into(),
        (f.style != FontStyle::Normal).into(),
        ctx.new_array(ranges).into(),
        ctx.new_array(descriptors).into(),
        ctx.new_array(urls).into(),
    ]
}

pub const NATIVE: Methods = &[
    // The rules in effect: [[state, family, least weight, greatest weight, is slanted, ranges, descriptors, urls], …]
    ("faces", 0, |ctx, _, _| {
        let s = shared(ctx);
        s.update_layout();
        let faces = s.view.layout.borrow().font_faces();
        let list = faces.into_iter().map(|(f, state)| {
            let state = match state {
                FaceState::Unloaded => "unloaded",
                FaceState::Loading => "loading",
                FaceState::Loaded => "loaded",
                FaceState::Failed => "error",
            };
            let mut all = vec![js_str(state)];
            all.extend(describe(ctx, &f));
            ctx.new_array(all).into()
        });
        let list = list.collect();
        Ok(ctx.new_array(list).into())
    }),
    // Loads the file of one of them.
    ("want", 1, |ctx, _, args| {
        let s = shared(ctx);
        s.view.layout.borrow().want_font(ctx.to_u32(args.at(0))? as usize);
        s.view.stale.set(true);
        Ok(U)
    }),
    // What a rule says, as above but without the state. `null` if it is invalid.
    ("parse", 1, |ctx, _, args| {
        let css = str_arg(ctx, args, 0)?;
        let Some(f) = rule_of(&css) else { return Ok(Value::Null) };
        let l = describe(ctx, &f);
        Ok(ctx.new_array(l).into())
    }),
    // (rule, bytes) -> id, or undefined if the bytes are no font
    ("register", 2, |ctx, _, args| {
        let (s, css) = (shared(ctx), str_arg(ctx, args, 0)?);
        let bytes = nw_node::util::with_bytes(args.at(1), <[u8]>::to_vec).unwrap_or_default();
        let Some(f) = rule_of(&css) else { return Ok(U) };
        let Ok(id) = s.resources.fonts.register(nw_layout::web_font(&f), bytes) else { return Ok(U) };
        s.fonts_changed();
        Ok(id.into())
    }),
    ("remove", 1, |ctx, _, args| {
        let (s, id) = (shared(ctx), ctx.to_u32(args.at(0))?);
        s.resources.fonts.remove(id);
        s.fonts_changed();
        Ok(U)
    }),
    // A value of the `font` property -> [weight, is slanted, family, …]
    ("font", 1, |ctx, _, args| {
        let text = str_arg(ctx, args, 0)?;
        let Some(f) = parse_font(&text) else { return Ok(Value::Null) };
        let mut l = vec![(f.weight as f64).into(), (f.style != nw_gfx::FontStyle::Normal).into()];
        l.extend(f.families.iter().map(|f| js_str(f)));
        Ok(ctx.new_array(l).into())
    }),
];
