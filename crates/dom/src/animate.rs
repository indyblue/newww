//! CSS transitions and `@keyframes` animations, driven by an explicit clock.
//!
//! `StyleEngine` owns one of these: `StyleEngine::tick` advances the clock and marks animated
//! elements, the next `update` applies the interpolated values.

use crate::css::Mix;
use crate::engine::PseudoElement;
use crate::properties::{LonghandId, PropertyId, Value};
use crate::style::{AnimationStyle, ComputedStyle};
use crate::stylesheet::{DeclarationBlock, DeclaredProperty, DeclaredValue, Keyframes, PropertyRule};
use crate::tree::NodeId;
use crate::values::*;
use crate::vars::combine_values;
use rustc_hash::FxHashMap;
use std::rc::Rc;

/// An element or one of its pseudo-elements.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AnimationTarget {
    pub node: NodeId,
    pub pseudo: Option<PseudoElement>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimationEventKind {
    TransitionRun,
    TransitionStart,
    TransitionEnd,
    TransitionCancel,
    AnimationStart,
    AnimationIteration,
    AnimationEnd,
    AnimationCancel,
}

impl AnimationEventKind {
    /// DOM event type.
    pub fn name(self) -> &'static str {
        match self {
            Self::TransitionRun => "transitionrun",
            Self::TransitionStart => "transitionstart",
            Self::TransitionEnd => "transitionend",
            Self::TransitionCancel => "transitioncancel",
            Self::AnimationStart => "animationstart",
            Self::AnimationIteration => "animationiteration",
            Self::AnimationEnd => "animationend",
            Self::AnimationCancel => "animationcancel",
        }
    }
}

/// An event for the embedder to dispatch.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimationEvent {
    pub target: AnimationTarget,
    pub kind: AnimationEventKind,
    /// `propertyName` or `animationName`.
    pub name: Str,
    /// `elapsedTime` in seconds.
    pub elapsed: f32,
}

/// What a transition animates.
#[derive(Clone, Debug, PartialEq)]
enum Animated {
    Longhand(Value),
    /// A registered custom property, with its syntax.
    Custom(Str, Str, Str),
}

impl Animated {
    fn lerp(a: &Self, b: &Self, t: f32) -> Option<Self> {
        if t == 0.0 {
            return Some(a.clone());
        }
        match (a, b) {
            (Self::Longhand(a), Self::Longhand(b)) => Value::combine(a, b, Mix::At(t)).map(Self::Longhand),
            (Self::Custom(n, s, a), Self::Custom(_, _, b)) => combine_values(s, a, b, Mix::At(t)).map(|v| Self::Custom(n.clone(), s.clone(), v)),
            _ => None,
        }
    }
    fn same_property(&self, o: &Self) -> bool {
        match (self, o) {
            (Self::Longhand(a), Self::Longhand(b)) => a.id() == b.id(),
            (Self::Custom(a, ..), Self::Custom(b, ..)) => a == b,
            _ => false,
        }
    }
    fn name(&self) -> Str {
        match self {
            Self::Longhand(v) => v.id().name().into(),
            Self::Custom(n, ..) => n.clone(),
        }
    }
}

/// Where a transition or an animation is, counted from the begin of its delay.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    /// The first frame decides that.
    pub start: Option<f64>,
    /// The local time while it stands still.
    pub hold: Option<f64>,
    pub rate: f64,
}

impl Clock {
    const NEW: Self = Self { start: None, hold: None, rate: 1.0 };

    fn local(&self, now: f64) -> f64 {
        self.hold.unwrap_or(self.start.map_or(0.0, |s| (now - s) * self.rate))
    }
    fn stop(&mut self, now: f64) {
        self.hold = Some(self.local(now));
    }
    fn go_on(&mut self, now: f64) {
        if let Some(t) = self.hold.take() {
            self.start = Some(now - t / self.rate);
        }
    }
}

/// What scripts see of a transition or an animation. Times are in seconds.
pub struct Running {
    pub target: AnimationTarget,
    pub id: u32,
    pub is_transition: bool,
    /// `transitionProperty` or `animationName`
    pub name: Str,
    pub clock: Clock,
    pub delay: f64,
    pub duration: f64,
    pub iterations: f32,
    pub direction: AnimationDirection,
    pub fill: AnimationFillMode,
}

struct Transition {
    id: u32,
    from: Animated,
    to: Animated,
    clock: Clock,
    delay: f32,
    duration: f32,
    timing: TimingFunction,
    started: bool,
    /// Where the running transition would go back to, and how much of it was left to shorten.
    reversing_from: Animated,
    shortening: f32,
}

impl Transition {
    fn progress(&self, now: f64) -> f32 {
        let t = self.elapsed(now) - self.delay;
        if t < 0.0 {
            0.0
        } else if self.duration <= 0.0 {
            1.0
        } else {
            (t / self.duration).min(1.0)
        }
    }
    fn output(&self, now: f64) -> f32 {
        self.timing.eval(self.progress(now), false)
    }
    fn current(&self, now: f64) -> Animated {
        let t = self.output(now);
        match (&self.from, &self.to) {
            _ if let Some(v) = Animated::lerp(&self.from, &self.to, t) => v,
            (Animated::Longhand(a), Animated::Longhand(b)) => Animated::Longhand(flip(a, b, t).clone()),
            (a, b) => if t < 0.5 { a.clone() } else { b.clone() },
        }
    }
    fn elapsed(&self, now: f64) -> f32 {
        self.clock.local(now) as f32
    }
    fn finished(&self, now: f64) -> bool {
        self.elapsed(now) >= self.delay + self.duration
    }
}

/// A keyframe's custom properties: offset, timing function until the next one, values.
type CustomFrame = (f32, Option<TimingFunction>, Vec<(Str, Str)>);

struct Frame {
    offset: f32,
    /// Until the next one.
    timing: Option<TimingFunction>,
    /// `animation-composition`, if the keyframe has its own.
    composition: Option<AnimationComposition>,
    values: Vec<Value>,
}
struct Timeline {
    frames: Vec<Frame>,
    /// The style it was computed against.
    base: Rc<ComputedStyle>,
}

struct Animation {
    id: u32,
    keyframes: Rc<Keyframes>,
    clock: Clock,
    /// By `animation-play-state`.
    paused: bool,
    started: bool,
    ended: bool,
    /// By a script.
    cancelled: bool,
    iteration: f32,
    /// Position of this animation in the parallel `animation-*` lists.
    index: usize,
    timeline: Option<Timeline>,
}

/// Where an animation is at some time.
struct Phase {
    /// Progress within the iteration after `animation-direction`; `None` has no effect.
    progress: Option<f32>,
    before: bool,
    after: bool,
    iteration: f32,
}

fn at<T: Copy>(list: &[T], i: usize) -> T {
    list[i % list.len()]
}
/// As written in the style: 0.1 and not 0.10000000149.
fn seconds(t: f32) -> f64 {
    (t as f64 * 1e6).round() / 1e6
}

impl Animation {
    fn phase(&self, s: &AnimationStyle, now: f64) -> Phase {
        let i = self.index;
        let (duration, count) = (seconds(at(&s.durations, i)), at(&s.iteration_counts, i));
        let (direction, fill) = (at(&s.directions, i), at(&s.fill_modes, i));
        let t = self.clock.local(now) - seconds(at(&s.delays, i));
        let total = if duration <= 0.0 { 0.0 } else { duration * count as f64 };
        // Scripts count in milliseconds, which may round differently.
        let (before, after) = (t < 0.0, t >= total - 1e-9 && total.is_finite());
        let overall = if before {
            0.0
        } else if after {
            count
        } else {
            (t / duration) as f32
        };
        let mut iteration = overall.floor();
        let mut progress = overall - iteration;
        if after && progress == 0.0 && count > 0.0 {
            // Ending on a boundary means the end of the last iteration.
            iteration = if count.is_finite() { count - 1.0 } else { 0.0 };
            progress = 1.0;
        }
        let odd = iteration % 2.0 >= 1.0;
        let reversed = match direction {
            AnimationDirection::Normal => false,
            AnimationDirection::Reverse => true,
            AnimationDirection::Alternate => odd,
            AnimationDirection::AlternateReverse => !odd,
        };
        let filled = match fill {
            AnimationFillMode::None => !before && !after,
            AnimationFillMode::Forwards => !before,
            AnimationFillMode::Backwards => !after,
            AnimationFillMode::Both => true,
        };
        let progress = (filled && !self.cancelled).then_some(if reversed { 1.0 - progress } else { progress });
        Phase { progress, before, after, iteration }
    }
}

/// Keyframes whose progress a script controls (`Element.animate`).
struct Effect {
    id: u32,
    keyframes: Rc<Keyframes>,
    /// Of the whole effect. Keyframes without their own easing are linear.
    easing: Option<TimingFunction>,
    linear: TimingFunction,
    progress: Option<f32>,
    timeline: Option<Timeline>,
}

struct State {
    transitions: Vec<Transition>,
    animations: Vec<Animation>,
    style: Rc<AnimationStyle>,
}

#[derive(Default)]
pub struct AnimationEngine {
    now: f64,
    targets: FxHashMap<AnimationTarget, State>,
    effects: FxHashMap<AnimationTarget, Vec<Effect>>,
    events: Vec<AnimationEvent>,
    last_id: u32,
}

/// What the engine hands over for one target.
pub(crate) struct Update<'a> {
    pub target: AnimationTarget,
    /// The previous unanimated style; `None` when the target is new.
    pub old: Option<&'a ComputedStyle>,
    /// The new style without animations.
    pub base: &'a Rc<ComputedStyle>,
    pub keyframes: &'a dyn Fn(&str) -> Option<Rc<Keyframes>>,
    pub properties: &'a FxHashMap<Str, Rc<PropertyRule>>,
}

impl AnimationEngine {
    /// Seconds on the caller's clock, as last given to `tick`.
    pub fn now(&self) -> f64 {
        self.now
    }

    /// Is a transition keeping the target visible that has `display: none`?
    pub(crate) fn delays_hiding(&self, target: AnimationTarget) -> bool {
        let hides = |t: &Transition| matches!(&t.to, Animated::Longhand(Value::Display(_)));
        self.targets.get(&target).is_some_and(|s| s.transitions.iter().any(hides))
    }

    /// Anything that still changes over time.
    pub fn running(&self) -> bool {
        // Paused ones still need the frame that starts them.
        let moves = |c: &Clock| c.hold.is_none() || c.start.is_none();
        self.targets.values().any(|s| s.transitions.iter().any(|t| moves(&t.clock)) || s.animations.iter().any(|a| !a.ended && moves(&a.clock)))
    }

    /// Events since the last call, in dispatch order.
    pub fn take_events(&mut self) -> Vec<AnimationEvent> {
        std::mem::take(&mut self.events)
    }

    /// Advance the clock and return the nodes whose animated values changed.
    pub(crate) fn tick(&mut self, now: f64) -> Vec<NodeId> {
        self.now = now.max(self.now);
        let now = self.now;
        let mut dirty = Vec::new();
        let mut events = Vec::new();
        for (&target, state) in &mut self.targets {
            let mut touched = false;
            let mut send = |kind, name: Str, elapsed: f32| events.push(AnimationEvent { target, kind, name, elapsed });
            state.transitions.retain_mut(|t| {
                t.clock.start.get_or_insert(now);
                if !t.started && t.elapsed(now) >= t.delay {
                    t.started = true;
                    send(AnimationEventKind::TransitionStart, t.to.name(), (-t.delay).clamp(0.0, t.duration));
                }
                let done = t.finished(now);
                touched |= done || t.clock.hold.is_none();
                if done {
                    send(AnimationEventKind::TransitionEnd, t.to.name(), t.duration);
                }
                !done
            });
            let style = state.style.clone();
            for a in state.animations.iter_mut().filter(|a| !a.ended) {
                touched |= a.clock.hold.is_none();
                a.clock.start.get_or_insert(now);
                let p = a.phase(&style, now);
                let name = || a.keyframes.name.clone();
                let duration = at(&style.durations, a.index);
                if !p.before && !a.started {
                    a.started = true;
                    a.iteration = p.iteration;
                    send(AnimationEventKind::AnimationStart, name(), (-at(&style.delays, a.index)).max(0.0));
                } else if a.started && !p.after && p.iteration > a.iteration {
                    a.iteration = p.iteration;
                    send(AnimationEventKind::AnimationIteration, name(), p.iteration * duration);
                }
                if p.after {
                    a.ended = true;
                    send(AnimationEventKind::AnimationEnd, name(), duration * at(&style.iteration_counts, a.index));
                }
            }
            if touched {
                dirty.push(target.node);
            }
        }
        // Hash order must not leak into dispatch order.
        events.sort_by_key(|e| e.target);
        self.events.append(&mut events);
        self.targets.retain(|_, s| !s.transitions.is_empty() || !s.animations.is_empty());
        dirty.sort_unstable();
        dirty.dedup();
        dirty
    }

    /// Forget an element that is no longer rendered.
    pub(crate) fn remove(&mut self, node: NodeId) {
        if self.targets.is_empty() {
            return;
        }
        for pseudo in std::iter::once(None).chain(crate::engine::PSEUDOS.map(Some)) {
            self.remove_pseudo(AnimationTarget { node, pseudo });
        }
    }

    pub(crate) fn remove_pseudo(&mut self, target: AnimationTarget) {
        if self.targets.contains_key(&target) {
            self.cancel(target);
        }
    }

    fn cancel(&mut self, target: AnimationTarget) {
        let Some(state) = self.targets.remove(&target) else { return };
        for t in state.transitions {
            self.events.push(AnimationEvent { target, kind: AnimationEventKind::TransitionCancel, name: t.to.name(), elapsed: 0.0 });
        }
        for a in state.animations.iter().filter(|a| !a.ended) {
            self.events.push(AnimationEvent { target, kind: AnimationEventKind::AnimationCancel, name: a.keyframes.name.clone(), elapsed: 0.0 });
        }
    }

    pub(crate) fn is_animated(&self, target: AnimationTarget) -> bool {
        !self.targets.is_empty() && self.targets.contains_key(&target) || !self.effects.is_empty() && self.effects.contains_key(&target)
    }

    /// Adds keyframes that a script controls, or replaces those with the same id.
    pub(crate) fn set_effect(&mut self, target: AnimationTarget, id: u32, keyframes: Keyframes, easing: &str) {
        let easing = timing_function(easing).filter(|_| easing != "linear");
        let list = self.effects.entry(target).or_default();
        let progress = list.iter().find(|e| e.id == id).and_then(|e| e.progress);
        list.retain(|e| e.id != id);
        let at = list.partition_point(|e| e.id < id);
        list.insert(at, Effect { id, keyframes: Rc::new(keyframes), easing, linear: TimingFunction::Linear(Rc::new([(0.0, 0.0), (1.0, 1.0)])), progress, timeline: None });
    }
    /// Moves an effect to a progress before easing. Returns whether that changes anything.
    pub(crate) fn set_progress(&mut self, target: AnimationTarget, id: u32, progress: Option<f32>) -> bool {
        let Some(e) = self.effects.get_mut(&target).and_then(|l| l.iter_mut().find(|e| e.id == id)) else { return false };
        let progress = progress.map(|p| e.easing.as_ref().map_or(p, |f| f.eval(p, false)));
        std::mem::replace(&mut e.progress, progress) != progress
    }
    pub(crate) fn forget_effects(&mut self, alive: impl Fn(NodeId) -> bool) {
        self.effects.retain(|t, _| alive(t.node));
    }
    pub(crate) fn remove_effect(&mut self, target: AnimationTarget, id: u32) {
        if let Some(l) = self.effects.get_mut(&target) {
            l.retain(|e| e.id != id);
            if l.is_empty() {
                self.effects.remove(&target);
            }
        }
    }
    /// CSS transitions and animations that have an effect or will have one.
    pub fn list(&self, wanted: impl Fn(AnimationTarget) -> bool) -> Vec<Running> {
        self.targets.iter().filter(|(t, _)| wanted(**t)).flat_map(|(t, s)| self.running_on(*t, s)).collect()
    }
    fn running_on(&self, target: AnimationTarget, s: &State) -> Vec<Running> {
        let transitions = s.transitions.iter().map(|t| Running {
            target,
            id: t.id,
            is_transition: true,
            name: t.to.name(),
            clock: t.clock,
            delay: seconds(t.delay),
            duration: seconds(t.duration),
            iterations: 1.0,
            direction: AnimationDirection::Normal,
            fill: AnimationFillMode::Backwards,
        });
        let relevant = |a: &&Animation| !a.ended || a.phase(&s.style, self.now).progress.is_some();
        let animations = s.animations.iter().filter(relevant).map(|a| Running {
            target,
            id: a.id,
            is_transition: false,
            name: a.keyframes.name.clone(),
            clock: a.clock,
            delay: seconds(at(&s.style.delays, a.index)),
            duration: seconds(at(&s.style.durations, a.index)),
            iterations: at(&s.style.iteration_counts, a.index),
            direction: at(&s.style.directions, a.index),
            fill: at(&s.style.fill_modes, a.index),
        });
        transitions.chain(animations).collect()
    }

    pub fn clock(&self, target: AnimationTarget, id: u32) -> Option<Clock> {
        let s = self.targets.get(&target)?;
        let transition = s.transitions.iter().find(|t| t.id == id).map(|t| t.clock);
        transition.or_else(|| s.animations.iter().find(|a| a.id == id && !a.cancelled).map(|a| a.clock))
    }

    /// The keyframes of a transition or an animation: offset, `easing`, `composite` and CSS.
    pub fn keyframes(&self, target: AnimationTarget, id: u32) -> Vec<(f32, String, String, Vec<(Str, String)>)> {
        let Some(s) = self.targets.get(&target) else { return vec![] };
        if let Some(t) = s.transitions.iter().find(|t| t.id == id) {
            let value = |v: &Animated| match v {
                Animated::Longhand(v) => v.to_css(),
                Animated::Custom(_, _, v) => v.to_string(),
            };
            let frame = |at, timing: &TimingFunction, v| (at, crate::css::to_css(timing), "auto".into(), vec![(t.to.name(), value(v))]);
            return vec![frame(0.0, &t.timing, &t.from), frame(1.0, &TimingFunction::Linear(Rc::new([(0.0, 0.0), (1.0, 1.0)])), &t.to)];
        }
        let Some(a) = s.animations.iter().find(|a| a.id == id) else { return vec![] };
        let timing = crate::css::to_css(&s.style.timings[a.index % s.style.timings.len()]);
        let mut frames = Vec::new();
        for f in a.keyframes.frames() {
            let own = |name| declared(&f.style, name);
            let values = f.style.declarations().iter().map(|d| d.property.name()).filter(|n| !n.starts_with("animation-"));
            let values: Vec<_> = values.map(|n| (Str::from(&*n), f.style.get(&n))).collect();
            let frame = |o: &f32| (*o, own("animation-timing-function").unwrap_or(timing.clone()), own("animation-composition").unwrap_or("auto".into()), values.clone());
            frames.extend(f.offsets.iter().map(frame));
        }
        frames.sort_by(|a, b| a.0.total_cmp(&b.0));
        frames
    }

    /// A script moves a transition or an animation; without a clock it is cancelled.
    pub(crate) fn control(&mut self, target: AnimationTarget, id: u32, now: f64, clock: Option<Clock>) {
        self.now = now.max(self.now);
        let Some(s) = self.targets.get_mut(&target) else { return };
        let mut cancelled = |kind, name| self.events.push(AnimationEvent { target, kind, name, elapsed: 0.0 });
        if let Some(i) = s.transitions.iter().position(|t| t.id == id) {
            match clock {
                Some(c) => s.transitions[i].clock = c,
                None => cancelled(AnimationEventKind::TransitionCancel, s.transitions.remove(i).to.name()),
            }
        } else if let Some(a) = s.animations.iter_mut().find(|a| a.id == id) {
            if clock.is_none() && !a.ended {
                cancelled(AnimationEventKind::AnimationCancel, a.keyframes.name.clone());
            }
            a.clock = clock.unwrap_or(a.clock);
            a.cancelled = clock.is_none();
            a.ended = a.cancelled || a.ended && a.phase(&s.style, self.now).after;
        }
    }

    /// Start, retarget and cancel transitions and animations after a style change.
    /// Returns whether the target has any left.
    pub(crate) fn restyle(&mut self, u: &Update) -> bool {
        let style = &u.base.animation;
        let transitions = style.transition_duration.iter().chain(style.transition_delay.iter()).any(|d| *d > 0.0);
        let animations = style.names.iter().any(|n| !n.is_empty());
        let effects = self.effects.contains_key(&u.target);
        if !transitions && !animations && !self.targets.contains_key(&u.target) {
            return effects;
        }
        let now = self.now;
        let mut new_id = || {
            self.last_id += 1;
            self.last_id
        };
        let state = self.targets.entry(u.target).or_insert_with(|| State { transitions: vec![], animations: vec![], style: style.clone() });
        let mut events = Vec::new();
        let mut send = |kind, name: Str| events.push(AnimationEvent { target: u.target, kind, name, elapsed: 0.0 });

        // A property transitions when its unanimated value changes.
        let mut wanted: Vec<(Animated, Animated, usize)> = Vec::new();
        if let Some(old) = u.old
            && transitions
        {
            changes(old, u, &mut wanted);
        }
        state.transitions.retain(|t| {
            // A transition survives only while the property still transitions to the same value.
            let goal = match &t.to {
                Animated::Longhand(v) => Some(Animated::Longhand(resolved(u.base, v.id()))),
                Animated::Custom(n, s, _) => custom(u.base, u.properties, n).map(|v| Animated::Custom(n.clone(), s.clone(), v)),
            };
            let retargeted = wanted.iter().any(|(_, to, _)| to.same_property(&t.to) && *to != t.to);
            let keep = goal.as_ref() == Some(&t.to) && transition_index(style, &t.to).is_some() || retargeted;
            if !keep {
                send(AnimationEventKind::TransitionCancel, t.to.name());
            }
            keep
        });
        for (from, to, i) in wanted {
            let running = state.transitions.iter().position(|t| t.to.same_property(&to));
            if running.is_some_and(|r| state.transitions[r].to == to) {
                continue;
            }
            let (mut duration, mut delay) = (at(&style.transition_duration, i).max(0.0), at(&style.transition_delay, i));
            let mut reversing_from = from.clone();
            let mut shortening = 1.0;
            let mut from = from;
            if let Some(r) = running {
                let t = state.transitions.remove(r);
                send(AnimationEventKind::TransitionCancel, to.name());
                from = t.current(now);
                reversing_from = from.clone();
                if t.reversing_from == to {
                    // Going back takes only as long as it took to get here.
                    shortening = (t.output(now) * t.shortening + 1.0 - t.shortening).abs().clamp(0.0, 1.0);
                    duration *= shortening;
                    if delay < 0.0 {
                        delay *= shortening;
                    }
                    reversing_from = t.to;
                }
            }
            let flips = at(&style.transition_behavior, i) == TransitionBehavior::AllowDiscrete;
            if duration + delay <= 0.0 || from == to || !flips && Animated::lerp(&from, &to, 0.5).is_none() {
                continue;
            }
            send(AnimationEventKind::TransitionRun, to.name());
            let timing = style.transition_timing[i % style.transition_timing.len()].clone();
            state.transitions.push(Transition { id: new_id(), from, to, clock: Clock::NEW, delay, duration, timing, started: false, reversing_from, shortening });
        }

        // Animations are matched up by name.
        let mut old: Vec<Animation> = std::mem::take(&mut state.animations);
        for (index, name) in style.names.iter().enumerate() {
            let Some(keyframes) = (u.keyframes)(name) else { continue };
            let paused = at(&style.play_states, index) == AnimationPlayState::Paused;
            let mut a = match old.iter().position(|a| a.keyframes.name == *name) {
                Some(i) => old.remove(i),
                None => Animation {
                    id: new_id(),
                    keyframes: keyframes.clone(),
                    clock: Clock::NEW,
                    paused: false,
                    started: false,
                    ended: false,
                    cancelled: false,
                    iteration: 0.0,
                    index,
                    timeline: None,
                },
            };
            if !Rc::ptr_eq(&a.keyframes, &keyframes) {
                a.keyframes = keyframes.clone();
                a.timeline = None;
            }
            a.index = index;
            if std::mem::replace(&mut a.paused, paused) != paused {
                if paused { a.clock.stop(now) } else { a.clock.go_on(now) }
            }
            state.animations.push(a);
        }
        for a in old.into_iter().filter(|a| !a.ended) {
            send(AnimationEventKind::AnimationCancel, a.keyframes.name.clone());
        }
        state.style = style.clone();
        let any = !state.transitions.is_empty() || !state.animations.is_empty();
        if !any {
            self.targets.remove(&u.target);
        }
        self.events.append(&mut events);
        any || effects
    }

    /// Custom properties at their animated values. The element must be cascaded again with
    /// them, since any declaration may use them.
    pub(crate) fn custom_values(
        &mut self,
        target: AnimationTarget,
        base: &Rc<ComputedStyle>,
        properties: &FxHashMap<Str, Rc<PropertyRule>>,
    ) -> Vec<(Str, Str)> {
        let now = self.now;
        let state = self.targets.get(&target);
        let css = state.into_iter().flat_map(|s| {
            s.animations.iter().map(move |a| (&a.keyframes, a.phase(&s.style, now).progress, &s.style.timings[a.index % s.style.timings.len()]))
        });
        let script = self.effects.get(&target).into_iter().flatten().map(|e| (&e.keyframes, e.progress, &e.linear));
        let mut out: Vec<(Str, Str)> = Vec::new();
        for (keyframes, progress, timing) in css.chain(script) {
            let has_custom = |b: &DeclarationBlock| b.declarations().iter().any(|d| matches!(d.property, DeclaredProperty::Custom(_)));
            if !keyframes.frames().any(|f| has_custom(&f.style)) {
                continue;
            }
            let Some(progress) = progress else { continue };
            let mut frames: Vec<CustomFrame> = Vec::new();
            for f in keyframes.frames() {
                let customs = f.style.declarations().iter().filter_map(|d| match (&d.property, &d.value) {
                    (DeclaredProperty::Custom(n), DeclaredValue::Custom(v)) => Some((n.clone(), v.clone())),
                    _ => None,
                });
                let customs: Vec<_> = customs.collect();
                f.offsets.iter().for_each(|o| frames.push((*o, frame_timing(&f.style), customs.clone())));
            }
            frames.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut names: Vec<&Str> = frames.iter().flat_map(|f| f.2.iter().map(|c| &c.0)).collect();
            names.sort_unstable();
            names.dedup();
            for name in names {
                let under = custom(base, properties, name);
                let points =
                    frames.iter().filter_map(|f| f.2.iter().find(|c| c.0 == *name).map(|c| (f.0, f.1.as_ref(), Some(c.1.clone())))).collect();
                let Some((from, to, t)) = segment(points, under, progress, timing) else { continue };
                let syntax = properties.get(name).map_or("*", |p| &p.syntax);
                let value = match (from, to) {
                    (Some(a), Some(b)) => combine_values(syntax, &a, &b, Mix::At(t)).or(Some(if t < 0.5 { a } else { b })),
                    (a, b) => {
                        if t < 0.5 {
                            a
                        } else {
                            b
                        }
                    }
                };
                out.extend(value.map(|v| (name.clone(), v)));
            }
        }
        for t in state.iter().flat_map(|s| &s.transitions) {
            if let Animated::Custom(n, _, v) = t.current(now) {
                out.push((n, v));
            }
        }
        out
    }

    /// Put the animated values on top of `base`. `compute` evaluates a keyframe's
    /// declarations for this element.
    pub(crate) fn apply(
        &mut self,
        target: AnimationTarget,
        base: &Rc<ComputedStyle>,
        important: &[LonghandId],
        compute: &mut dyn FnMut(&DeclarationBlock) -> Vec<Value>,
    ) -> Rc<ComputedStyle> {
        let now = self.now;
        let mut style = (**base).clone();
        let mut animate = |style: &mut ComputedStyle, keyframes: &Keyframes, timeline: &mut Option<Timeline>, timing: &TimingFunction, composition: AnimationComposition, progress: f32| {
            if timeline.as_ref().is_none_or(|t| !Rc::ptr_eq(&t.base, base)) {
                let mut frames = Vec::new();
                for f in keyframes.frames() {
                    let values = compute(&f.style);
                    let own = declared(&f.style, "animation-composition").and_then(|c| AnimationComposition::from_name(&c));
                    let frame = |o: &f32| Frame { offset: *o, timing: frame_timing(&f.style), composition: own, values: values.clone() };
                    frames.extend(f.offsets.iter().map(frame));
                }
                frames.sort_by(|a, b| a.offset.total_cmp(&b.offset));
                *timeline = Some(Timeline { frames, base: base.clone() });
            }
            let Some(Timeline { frames, .. }) = timeline else { return };
            let mut ids: Vec<LonghandId> = frames.iter().flat_map(|f| f.values.iter().map(Value::id)).collect();
            ids.sort_unstable();
            ids.dedup();
            for id in ids.into_iter().filter(|id| id.animatable() && !important.contains(id)) {
                // What the animations before this one made of it.
                let under = resolved(style, id);
                let point = |f: &'_ Frame| {
                    let v = f.values.iter().find(|v| v.id() == id)?;
                    Some(match f.composition.unwrap_or(composition) {
                        AnimationComposition::Replace => v.clone(),
                        AnimationComposition::Add => on_top(&under, v, Mix::Add),
                        AnimationComposition::Accumulate => on_top(&under, v, Mix::Accumulate),
                    })
                };
                let points = frames.iter().filter_map(|f| Some((f.offset, f.timing.as_ref(), point(f)?))).collect();
                let Some((from, to, t)) = segment(points, under.clone(), progress, timing) else { continue };
                style.set(&mix(&from, &to, t, base));
            }
        };
        if let Some(state) = self.targets.get_mut(&target) {
            for a in &mut state.animations {
                let Some(progress) = a.phase(&state.style, now).progress else { continue };
                animate(&mut style, &a.keyframes, &mut a.timeline, &state.style.timings[a.index % state.style.timings.len()], at(&state.style.compositions, a.index), progress);
            }
            for t in &state.transitions {
                if let Animated::Longhand(v) = t.current(now) {
                    style.set(&v);
                }
            }
        }
        for e in self.effects.get_mut(&target).into_iter().flatten() {
            if let Some(progress) = e.progress {
                animate(&mut style, &e.keyframes, &mut e.timeline, &e.linear, AnimationComposition::Replace, progress);
            }
        }
        Rc::new(style)
    }
}

/// The two keyframes around `progress` and the eased progress between them. Missing first and
/// last frames use the underlying value.
fn segment<T: Clone>(mut points: Vec<(f32, Option<&TimingFunction>, T)>, under: T, progress: f32, timing: &TimingFunction) -> Option<(T, T, f32)> {
    // Later frames at the same offset override earlier ones.
    points.reverse();
    points.dedup_by(|a, b| a.0 == b.0);
    points.reverse();
    if points.first()?.0 > 0.0 {
        points.insert(0, (0.0, None, under.clone()));
    }
    if points.last()?.0 < 1.0 {
        points.push((1.0, None, under));
    }
    let i = points.iter().rposition(|p| p.0 <= progress).unwrap_or(0).min(points.len() - 2);
    let (a, b) = (&points[i], &points[i + 1]);
    let t = (progress - a.0) / (b.0 - a.0);
    Some((a.2.clone(), b.2.clone(), a.1.unwrap_or(timing).eval(t, false)))
}

/// Values that do not add up are replaced.
fn on_top(under: &Value, v: &Value, how: Mix) -> Value {
    Value::combine(under, v, how).unwrap_or_else(|| v.clone())
}

/// Interpolate, or flip halfway.
fn mix(from: &Value, to: &Value, t: f32, style: &ComputedStyle) -> Value {
    if from == to || t == 0.0 {
        return from.clone();
    }
    let color = style.text.color;
    let (a, b) = (from.clone().resolve_current(color), to.clone().resolve_current(color));
    Value::combine(&a, &b, Mix::At(t)).unwrap_or_else(|| flip(&a, &b, t).clone())
}

/// The value at `t` of two that have nothing in between.
fn flip<'a>(from: &'a Value, to: &'a Value, t: f32) -> &'a Value {
    let hidden = |v: &Value| matches!(v, Value::Display(Display::None) | Value::ContentVisibility(ContentVisibility::Hidden));
    // What is hidden at one end shows all the time in between.
    let first = if hidden(from) { t <= 0.0 } else if hidden(to) { t < 1.0 } else { t < 0.5 };
    if first { from } else { to }
}

fn frame_timing(b: &DeclarationBlock) -> Option<TimingFunction> {
    timing_function(&declared(b, "animation-timing-function")?)
}
fn declared(b: &DeclarationBlock, name: &str) -> Option<String> {
    Some(b.get(name)).filter(|css| !css.is_empty())
}
fn timing_function(css: &str) -> Option<TimingFunction> {
    crate::css::parse_all(css, |p| <TimingFunction as crate::css::Css>::parse(p, &crate::css::Cx::new(Default::default()))).ok()
}

fn resolved(style: &ComputedStyle, id: LonghandId) -> Value {
    style.get(id).resolve_current(style.text.color)
}

fn custom(style: &ComputedStyle, properties: &FxHashMap<Str, Rc<PropertyRule>>, name: &str) -> Option<Str> {
    style.var(name).cloned().or_else(|| properties.get(name)?.initial.clone())
}

/// Which entry of `transition-property` covers a property. The last match counts.
fn transition_index(style: &AnimationStyle, a: &Animated) -> Option<usize> {
    let covers = |p: &TransitionProperty| match (p, a) {
        (TransitionProperty::All, _) => true,
        (TransitionProperty::None, _) => false,
        (TransitionProperty::Property(n), Animated::Custom(name, ..)) => n == name,
        (TransitionProperty::Property(n), Animated::Longhand(v)) => match PropertyId::from_name(n) {
            Some(PropertyId::Shorthand(s)) => s.longhands().iter().any(|l| crate::shorthand::prototype(*l) == v.id()),
            Some(p) => crate::shorthand::prototype(p) == v.id(),
            None => false,
        },
    };
    style.transition_property.iter().rposition(covers)
}

/// Properties that differ and have a transition: old value, new value, list index.
fn changes(old: &ComputedStyle, u: &Update, out: &mut Vec<(Animated, Animated, usize)>) {
    let style = &u.base.animation;
    let active = |i: usize| at(&style.transition_duration, i).max(0.0) + at(&style.transition_delay, i) > 0.0;
    let mut offer = |from: Animated, to: Animated| {
        if from != to
            && let Some(i) = transition_index(style, &to)
            && active(i)
        {
            out.push((from, to, i));
        }
    };
    let recolored = old.text.color != u.base.text.color;
    for &id in LonghandId::ALL.iter().filter(|id| id.animatable()) {
        if !old.same(u.base, id) || recolored && id.name().ends_with("color") {
            offer(Animated::Longhand(resolved(old, id)), Animated::Longhand(resolved(u.base, id)));
        }
    }
    for (name, p) in u.properties.iter().filter(|(_, p)| p.syntax.trim() != "*") {
        if let (Some(a), Some(b)) = (custom(old, u.properties, name), custom(u.base, u.properties, name)) {
            offer(Animated::Custom(name.clone(), p.syntax.clone(), a), Animated::Custom(name.clone(), p.syntax.clone(), b));
        }
    }
}
