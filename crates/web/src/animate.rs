//! The native half of `js/animate.js`, which implements `Element.animate`.

use crate::bind::*;
use crate::shared::*;
use nw_dom::{AnimationTarget, PseudoElement};
use nw_js::{Args, Context, JsResult, Value};
use std::rc::Rc;

/// The target from an element, a pseudo-element or null, and the id of an effect.
fn effect(ctx: &mut Context, args: &[Value]) -> JsResult<(Rc<Shared>, AnimationTarget, u32)> {
    let h = this_element(ctx, args.at(0))?;
    let pseudo = match args.at(1) {
        Value::Null => None,
        v => match string(ctx, v)?.as_str() {
            "::before" | ":before" => Some(PseudoElement::Before),
            "::after" | ":after" => Some(PseudoElement::After),
            _ => return Err(exception(ctx, "SyntaxError", "The pseudo-element cannot be animated")),
        },
    };
    let id = u32_arg(ctx, args, 2)?;
    Ok((h.s.clone(), AnimationTarget { node: h.id, pseudo }, id))
}

pub const NATIVE: Methods = &[
    // (element, pseudo, id, [[offset, css], …], easing)
    ("setEffect", 5, |ctx, _, args| {
        let (s, target, id) = effect(ctx, args)?;
        let mut frames = Vec::new();
        for f in ctx.list_from_array_like(args.at(3))? {
            let f = ctx.list_from_array_like(&f)?;
            frames.push((num(ctx, f.at(0))? as f32, string(ctx, f.at(1))?));
        }
        let easing = str_arg(ctx, args, 4)?;
        s.styles.borrow_mut().set_effect(&mut s.doc_mut(), target, id, frames, &easing);
        s.hooks.request_frame();
        Ok(U)
    }),
    ("setProgress", 4, |ctx, _, args| {
        let (s, target, id) = effect(ctx, args)?;
        let progress = args.at(3).as_f64().map(|p| p as f32);
        s.styles.borrow_mut().set_effect_progress(&mut s.doc_mut(), target, id, progress);
        s.hooks.request_frame();
        Ok(U)
    }),
    ("removeEffect", 3, |ctx, _, args| {
        let (s, target, id) = effect(ctx, args)?;
        s.styles.borrow_mut().remove_effect(&mut s.doc_mut(), target, id);
        s.hooks.request_frame();
        Ok(U)
    }),
    // [[is transition, name, seconds left], …]
    ("running", 1, |ctx, _, args| {
        let h = this_element(ctx, args.at(0))?;
        h.s.update_layout();
        let now = nw_node::events::now(ctx) / 1000.0;
        let late = now - h.s.styles.borrow().animations().now();
        let list = h.s.styles.borrow().animations().running_on(h.id);
        let list = list.into_iter().map(|(t, n, left)| (t, n, left - late)).filter(|a| a.2 > 0.0).map(|(transition, name, left)| ctx.new_array(vec![transition.into(), js_str(&name), left.into()]).into()).collect();
        Ok(ctx.new_array(list).into())
    }),
    // The element behind one of `::view-transition…`
    ("transitionPart", 1, |ctx, _, args| {
        let (s, pseudo) = (shared(ctx), str_arg(ctx, args, 0)?);
        let id = nw_dom::selector::transition_part(&s.doc(), &pseudo);
        Ok(id.map_or(Value::Null, |id| s.wrap(id).into()))
    }),
    // Calls `tick` before the next frame.
    ("requestFrame", 0, |ctx, _, _| {
        let s = shared(ctx);
        s.view.animating.set(true);
        s.hooks.request_frame();
        Ok(U)
    }),
];

impl Shared {
    /// Moves scripted animations on.
    pub fn animate(&self, ctx: &mut Context, now: f64) {
        if !self.view.animating.get() {
            return;
        }
        let tick = crate::script::part(ctx, "animate").and_then(|p| ctx.invoke(&p.into(), "tick", &[now.into()]));
        match tick {
            Ok(more) => self.view.animating.set(more.truthy()),
            Err(e) => {
                self.view.animating.set(false);
                nw_node::event_loop::report_uncaught(ctx, &e);
            }
        }
        if self.view.animating.get() {
            self.hooks.request_frame();
        }
    }
}
