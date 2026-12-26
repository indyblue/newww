//! The native half of `js/animate.js`, which implements `Element.animate`.

use crate::bind::*;
use crate::shared::*;
use nw_dom::{AnimationTarget, Clock, PseudoElement};
use nw_js::{Args, Context, JsResult, Value};
use std::rc::Rc;

/// The target from an element, a pseudo-element or null, and the id of an effect.
fn effect(ctx: &mut Context, args: &[Value]) -> JsResult<(Rc<Shared>, AnimationTarget, u32)> {
    let h = this_element(ctx, args.at(0))?;
    let pseudo = match args.at(1) {
        Value::Null => None,
        v => match PseudoElement::from_name(&string(ctx, v)?) {
            None => return Err(exception(ctx, "SyntaxError", "The pseudo-element cannot be animated")),
            pseudo => pseudo,
        },
    };
    let id = u32_arg(ctx, args, 2)?;
    Ok((h.s.clone(), AnimationTarget { node: h.id, pseudo }, id))
}

/// Seconds as milliseconds; null for `None`.
fn ms(t: Option<f64>) -> Value {
    t.map_or(Value::Null, |t| (t * 1000.0).into())
}
fn clock(ctx: &mut Context, c: Option<Clock>) -> Value {
    c.map_or(Value::Null, |c| ctx.new_array(vec![ms(c.start), ms(c.hold)]).into())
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
    // (node, with everything in it): the CSS transitions and animations, as
    // [[element, pseudo, id, is transition, name, rate, timing], …]
    ("running", 2, |ctx, _, args| {
        let h = this_node(ctx, args.at(0))?;
        h.s.update_layout();
        let all = args.at(1).truthy();
        let mut list = h.s.styles.borrow().animations().list(|t| {
            t.node == h.id && t.pseudo.is_none() || all && h.s.doc().get(t.node).is_some() && h.s.doc().contains(h.id, t.node)
        });
        list.sort_by_key(|r| (!r.is_transition, r.id));
        let mut out = Vec::new();
        for r in list {
            let timing = ctx.new_object();
            ctx.def(&timing, "delay", r.delay * 1000.0, nw_js::ALL);
            ctx.def(&timing, "duration", r.duration * 1000.0, nw_js::ALL);
            ctx.def(&timing, "iterations", r.iterations as f64, nw_js::ALL);
            ctx.def(&timing, "direction", js_str(r.direction.name()), nw_js::ALL);
            ctx.def(&timing, "fill", js_str(r.fill.name()), nw_js::ALL);
            let pseudo = r.target.pseudo.map_or(Value::Null, |p| js_str(&p.name()));
            let element = h.s.wrap(r.target.node).into();
            out.push(ctx.new_array(vec![element, pseudo, r.id.into(), r.is_transition.into(), js_str(&r.name), r.clock.rate.into(), timing.into()]).into());
        }
        Ok(ctx.new_array(out).into())
    }),
    // (element, pseudo, id): [start, hold], or null if it is over
    ("clock", 3, |ctx, _, args| {
        let (s, target, id) = effect(ctx, args)?;
        s.update_styles();
        let c = s.styles.borrow().animations().clock(target, id);
        Ok(clock(ctx, c))
    }),
    // (element, pseudo, id, now, start, hold, rate) moves it, or cancels it without a rate.
    // Returns what `clock` does.
    ("control", 7, |ctx, _, args| {
        let (s, target, id) = effect(ctx, args)?;
        let seconds = |i: usize| args.at(i).as_f64().map(|t| t / 1000.0);
        let to = args.at(6).as_f64().map(|rate| Clock { start: seconds(4), hold: seconds(5), rate });
        s.styles.borrow_mut().control_animation(&mut s.doc_mut(), target, id, seconds(3).unwrap_or(0.0), to);
        s.hooks.request_frame();
        let c = s.styles.borrow().animations().clock(target, id);
        Ok(clock(ctx, c))
    }),
    // (element, pseudo, id): [[offset, easing, composite, name, value, …], …]
    ("keyframes", 3, |ctx, _, args| {
        let (s, target, id) = effect(ctx, args)?;
        let frames = s.styles.borrow().animations().keyframes(target, id);
        let mut out = Vec::new();
        for (offset, easing, composite, values) in frames {
            let mut f = vec![(offset as f64).into(), js_str(&easing), js_str(&composite)];
            f.extend(values.iter().flat_map(|(n, v)| [js_str(n), js_str(v)]));
            out.push(ctx.new_array(f).into());
        }
        Ok(ctx.new_array(out).into())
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
