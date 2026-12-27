//! From matched declarations to a `ComputedStyle`: priority, inheritance, variables, and the
//! adjustments CSS makes to computed values.

use crate::css::{CssWide, Cx, Deps, Env, FontMetrics};
use crate::engine::PseudoElement;
use crate::properties::{LONGHAND_COUNT, LonghandId, PropertyId, Value};
use crate::rules::RuleSet;
use crate::shorthand::prototype;
use crate::style::{ComputedStyle, CustomProperties, FontSizeBasis, FontStyleGroup};
use crate::stylesheet::*;
use crate::tree::Element;
use crate::values::*;
use crate::vars::substitute;
use rustc_hash::FxHashMap;
use std::rc::Rc;

/// Layer keys above any real layer rank.
const INLINE: u32 = u32::MAX;
const HINTS: u32 = u32::MAX - 1;

pub(crate) struct Inputs<'a> {
    pub rules: &'a RuleSet,
    /// Indices into `rules`, ascending.
    pub matched: &'a [u32],
    pub inline: Option<&'a DeclarationBlock>,
    pub hints: Option<&'a DeclarationBlock>,
    pub parent: &'a ComputedStyle,
    pub root: bool,
    pub element: Option<&'a Element>,
    pub pseudo: Option<PseudoElement>,
    /// Viewport, container and root font values; the rest is filled in here.
    pub env: Env,
    /// The user prefers a dark color scheme.
    pub dark: bool,
    /// Device pixels per CSS pixel.
    pub scale: f32,
    pub animated: &'a Animated,
}

/// Animated values that others are computed from. They override the declared ones.
#[derive(Default)]
pub(crate) struct Animated {
    pub vars: Vec<(Str, Str)>,
    pub font_size: Option<f32>,
}

pub(crate) struct Output {
    pub style: ComputedStyle,
    /// Properties set by `!important`, which animations must not override.
    pub important: Rc<[LonghandId]>,
    /// Some non-inherited property took the parent's value.
    pub inherits: bool,
    /// Viewport and container dependencies of any value.
    pub deps: Deps,
}

type Substituted = Rc<Vec<(PropertyId, DeclaredValue)>>;

/// Font metrics lookup for `ex`, `ch`, `cap` and `ic`.
pub type MetricsFn = Box<dyn Fn(&FontStyleGroup) -> FontMetrics>;

#[derive(Default)]
pub(crate) struct Cascader {
    /// Results of parsing substituted text.
    substituted: FxHashMap<(PropertyId, Str), Substituted>,
    /// Custom properties by parent's and the rules that set some.
    vars: FxHashMap<(usize, Vec<u32>), (Vars, Vars)>,
    pub metrics: Option<MetricsFn>,
    /// Values for `env()`.
    pub environment: FxHashMap<Str, Str>,
}

type Vars = Rc<CustomProperties>;

/// A place declarations come from. `layer` tells apart what `revert-layer` rolls back.
struct Source<'a> {
    block: &'a DeclarationBlock,
    important: bool,
    origin: Origin,
    layer: u32,
}

/// Call `f` for each block from the highest to the lowest priority.
fn sources<'a>(i: &Inputs<'a>, mut f: impl FnMut(Source<'a>)) {
    let rule = |r: u32| &i.rules.rules[r as usize];
    let source = |r: u32, important| {
        let r = rule(r);
        Source { block: &r.block, important, origin: r.origin, layer: r.layer }
    };
    let important: Vec<u32> = i.matched.iter().copied().filter(|&r| rule(r).has_important).collect();
    // Important rules rank by reversed origin and layer, then as usual.
    for &r in important.iter().rev().filter(|&&r| rule(r).origin == Origin::UserAgent) {
        f(source(r, true));
    }
    if let Some(block) = i.inline {
        f(Source { block, important: true, origin: Origin::Author, layer: INLINE });
    }
    let author: Vec<u32> = important.into_iter().filter(|&r| rule(r).origin == Origin::Author).collect();
    for layer in author.chunk_by(|a, b| rule(*a).layer == rule(*b).layer) {
        for &r in layer.iter().rev() {
            f(source(r, true));
        }
    }
    if let Some(block) = i.inline {
        f(Source { block, important: false, origin: Origin::Author, layer: INLINE });
    }
    let split = i.matched.partition_point(|&r| rule(r).origin == Origin::UserAgent);
    for &r in i.matched[split..].iter().rev() {
        f(source(r, false));
    }
    if let Some(block) = i.hints {
        f(Source { block, important: false, origin: Origin::Author, layer: HINTS });
    }
    for &r in i.matched[..split].iter().rev() {
        f(source(r, false));
    }
}

/// Tracks which declaration wins for one property while walking down the priorities.
#[derive(Clone, Copy, PartialEq, Default)]
enum Slot {
    #[default]
    Open,
    Done,
    /// `revert`: skip the rest of this origin.
    SkipOrigin(Origin),
    /// `revert-layer`: skip the rest of this layer.
    SkipLayer(Origin, u32),
}

impl Slot {
    /// Offer the next declaration; true if it wins.
    fn offer(&mut self, s: &Source, value: &DeclaredValue) -> bool {
        match self {
            Self::Done => return false,
            Self::SkipOrigin(o) if *o == s.origin => return false,
            Self::SkipLayer(o, l) if (*o, *l) == (s.origin, s.layer) => return false,
            _ => {}
        }
        match value {
            DeclaredValue::Wide(CssWide::Revert) => *self = Self::SkipOrigin(s.origin),
            DeclaredValue::Wide(CssWide::RevertLayer) => *self = Self::SkipLayer(s.origin, s.layer),
            _ => {
                *self = Self::Done;
                return true;
            }
        }
        false
    }
}

struct Winner<'a> {
    id: LonghandId,
    declaration: &'a Declaration,
}

fn winners<'a>(i: &Inputs<'a>, mode: WritingMode, direction: Direction, only: Option<[LonghandId; 2]>) -> Vec<Winner<'a>> {
    let mut slots = [Slot::Open; LONGHAND_COUNT];
    let mut out = Vec::with_capacity(32);
    sources(i, |s| {
        for d in s.block.declarations().iter().rev().filter(|d| d.important == s.important) {
            let id = match d.property {
                DeclaredProperty::Known(PropertyId::Longhand(id)) => id,
                DeclaredProperty::Known(PropertyId::Logical(l)) if only.is_none() => l.resolve(mode, direction),
                _ => continue,
            };
            if only.is_none_or(|o| o.contains(&id)) && slots[id as usize].offer(&s, &d.value) {
                out.push(Winner { id, declaration: d });
            }
        }
    });
    out.sort_unstable_by_key(|w| w.id);
    out
}

pub(crate) fn line_height(font: &FontStyleGroup) -> f32 {
    match font.line_height {
        LineHeight::Normal => font.size * 1.2,
        LineHeight::Number(n) => font.size * n,
        LineHeight::Px(v) => v,
    }
}

fn is_dark(scheme: ColorScheme, prefers_dark: bool) -> bool {
    scheme.dark && (prefers_dark || !scheme.light)
}

/// Only the `monospace` keyword, which browsers give a smaller default size.
fn is_mono(font: &FontStyleGroup) -> bool {
    matches!(font.family[..], [FontFamily::Generic(GenericFamily::Monospace)])
}

impl Cascader {
    pub fn clear(&mut self) {
        self.substituted.clear();
        self.vars.clear();
    }

    pub fn cascade(&mut self, i: &Inputs) -> Output {
        let parent = i.parent;
        let mut out = Output { style: parent.inherit(), important: Rc::new([]), inherits: false, deps: Deps::empty() };
        let style = &mut out.style;
        let mut env = Env {
            em: parent.font.size,
            lh: line_height(&parent.font),
            weight: parent.font.weight,
            color: parent.color(),
            dark: is_dark(parent.inherited.color_scheme, i.dark),
            ..i.env
        };
        if i.root {
            (env.rem, env.rlh) = (env.em, env.lh);
        }
        (style.vars, style.own_vars) = self.custom_properties(i, &env);
        for (name, value) in &i.animated.vars {
            let inherits = i.rules.properties.get(name).is_none_or(|p| p.inherits);
            let map = if inherits { &mut style.vars } else { &mut style.own_vars };
            *map = CustomProperties::layer(map, [(name.clone(), Some(value.clone()))]);
        }

        // Direction decides where logical properties land, so it goes first.
        use LonghandId as L;
        let flow = |b: &DeclarationBlock| {
            b.declarations().iter().any(|d| matches!(d.property, DeclaredProperty::Known(PropertyId::Longhand(L::Direction | L::WritingMode))))
        };
        if i.matched.iter().any(|&r| i.rules.rules[r as usize].has_flow) || i.inline.is_some_and(flow) || i.hints.is_some_and(flow) {
            for w in winners(i, WritingMode::HorizontalTb, Direction::Ltr, Some([L::Direction, L::WritingMode])) {
                self.apply(i, &mut out, &env, &w);
            }
        }
        let winners = winners(i, out.style.text.writing_mode, out.style.text.direction, None);
        let mut important = Vec::new();
        // Font size and color come first in the property table; the rest depends on them.
        let mut stage = 0;
        let mut advance = |upto: LonghandId, style: &mut ComputedStyle, env: &mut Env| {
            if stage < 1 && upto > L::FontStretch {
                stage = 1;
                // `medium` and friends start from the default size, others from the parent's.
                let (now, before) = (is_mono(&style.font), style.font.size_basis != FontSizeBasis::Keyword && is_mono(&parent.font));
                if style.font.size_basis != FontSizeBasis::Fixed && now != before && i.element.is_some() {
                    let ratio = if now { 13.0 / 16.0 } else { 16.0 / 13.0 };
                    Rc::make_mut(&mut style.font).size *= ratio;
                }
                if style.font.size_basis == FontSizeBasis::Keyword {
                    Rc::make_mut(&mut style.font).size_basis = FontSizeBasis::Default;
                }
                if let Some(size) = i.animated.font_size {
                    Rc::make_mut(&mut style.font).size = size;
                }
                env.em = style.font.size;
                if i.root {
                    env.rem = env.em;
                }
            }
            if stage < 2 && upto > L::LineHeight {
                stage = 2;
                env.lh = line_height(&style.font);
                if i.root {
                    env.rlh = env.lh;
                }
            }
            if stage < 3 && upto > L::ColorScheme {
                stage = 3;
                env.dark = is_dark(style.inherited.color_scheme, i.dark);
            }
            if stage < 4 && upto > L::Color {
                stage = 4;
                env.color = style.color();
            }
        };
        for w in &winners {
            advance(w.id, &mut out.style, &mut env);
            self.apply(i, &mut out, &env, w);
            if w.declaration.important {
                important.push(w.id);
            }
        }
        advance(L::AnimationComposition, &mut out.style, &mut env);
        out.important = important.into();
        adjust(i, &mut out.style, &winners);
        out
    }

    fn apply(&mut self, i: &Inputs, out: &mut Output, env: &Env, w: &Winner) {
        let style = &mut out.style;
        let Winner { id, declaration } = *w;
        let font = style.font.clone();
        let hook = &self.metrics;
        let metrics = || match hook {
            Some(f) => f(&font),
            None => FontMetrics { ex: font.size * 0.5, ch: font.size * 0.5, cap: font.size * 0.7, ic: font.size },
        };
        let mut wide = |w: CssWide, style: &mut ComputedStyle| match w {
            CssWide::Inherit if !id.inherited() => {
                out.inherits = true;
                style.copy_from(id, i.parent);
            }
            CssWide::Initial if id.inherited() => {
                style.copy_from(id, &ComputedStyle::initial());
                if id == LonghandId::FontSize {
                    Rc::make_mut(&mut style.font).size_basis = FontSizeBasis::Keyword;
                }
            }
            _ => {}
        };
        let typed = |t: &Typed, style: &mut ComputedStyle| {
            style.set(&t.resolve(id, env, &metrics));
            if id == LonghandId::FontSize
                && let Some(basis) = t.font_size_basis()
            {
                Rc::make_mut(&mut style.font).size_basis = basis;
            }
        };
        match &declaration.value {
            DeclaredValue::Wide(w) => wide(*w, style),
            DeclaredValue::Typed(t) => {
                out.deps |= t.deps();
                typed(t, style);
            }
            DeclaredValue::Pending(p) => {
                let DeclaredProperty::Known(property) = declaration.property else { return };
                // Invalid at computed-value time means `unset`, which is what we start from.
                let Some(list) = substitute_pending(&mut self.substituted, &self.environment, i.rules, style, p, property) else { return };
                match list.iter().find(|(p, _)| *p == property).map(|(_, v)| v) {
                    Some(DeclaredValue::Typed(t)) => {
                        out.deps |= t.deps();
                        typed(t, style);
                    }
                    Some(DeclaredValue::Wide(w)) => wide(*w, style),
                    _ => {}
                }
            }
            DeclaredValue::Custom(_) => {}
        }
    }

    /// Computed custom properties: the inherited ones and the element's own non-inherited ones.
    fn custom_properties(&mut self, i: &Inputs, env: &Env) -> (Vars, Vars) {
        let parent = (i.parent.vars.clone(), ComputedStyle::initial().own_vars);
        let customs = |b: &DeclarationBlock| b.declarations().iter().any(|d| matches!(d.property, DeclaredProperty::Custom(_)));
        let from_rules: Vec<u32> = i.matched.iter().copied().filter(|&r| i.rules.rules[r as usize].has_custom).collect();
        let inline = i.inline.is_some_and(customs);
        if from_rules.is_empty() && !inline {
            return parent;
        }
        // Registered types can depend on the font, so those results are not shared.
        let shareable = !inline && i.rules.properties.is_empty();
        let key = (Rc::as_ptr(&i.parent.vars) as usize, from_rules);
        if shareable && let Some((_, vars)) = self.vars.get(&key) {
            return (vars.clone(), parent.1);
        }

        let mut slots: FxHashMap<&str, Slot> = FxHashMap::default();
        let mut declared: FxHashMap<&str, &DeclaredValue> = FxHashMap::default();
        sources(i, |s| {
            for d in s.block.declarations().iter().rev().filter(|d| d.important == s.important) {
                if let DeclaredProperty::Custom(name) = &d.property
                    && slots.entry(name).or_default().offer(&s, &d.value)
                {
                    declared.insert(name, &d.value);
                }
            }
        });
        let mut r = Resolver {
            declared: &declared,
            inputs: i,
            env,
            metrics: &self.metrics,
            environment: &self.environment,
            done: FxHashMap::default(),
            stack: Vec::new(),
            cyclic: Vec::new(),
        };
        let names: Vec<&str> = declared.keys().copied().collect();
        for n in &names {
            r.get(n);
        }
        let done = r.done;
        let (vars, own) = parent;
        let (mut inherited, mut local) = (Vec::new(), Vec::new());
        for name in names {
            let value = done.get(name).cloned().flatten();
            let inherits = i.rules.properties.get(name).is_none_or(|p| p.inherits);
            let (map, changes) = if inherits { (&vars, &mut inherited) } else { (&own, &mut local) };
            if map.get(name) != value.as_ref() {
                changes.push((name.into(), value));
            }
        }
        let (vars, own) = (CustomProperties::layer(&vars, inherited), CustomProperties::layer(&own, local));
        if shareable {
            // Holding on to the parent's map keeps its address from being reused.
            self.vars.insert(key, (i.parent.vars.clone(), vars.clone()));
        }
        (vars, own)
    }
}

/// A custom property as seen by an element with this style.
fn lookup_var(style: &ComputedStyle, rules: &RuleSet, name: &str) -> Option<Str> {
    style.var(name).cloned().or_else(|| rules.properties.get(name)?.initial.clone())
}

fn environment_value(environment: &FxHashMap<Str, Str>, name: &str) -> Option<Str> {
    let default = name.starts_with("safe-area-inset-") || name.starts_with("keyboard-inset-");
    environment.get(name).cloned().or_else(|| default.then(|| "0px".into()))
}

fn substitute_pending(
    cache: &mut FxHashMap<(PropertyId, Str), Substituted>,
    environment: &FxHashMap<Str, Str>,
    rules: &RuleSet,
    style: &ComputedStyle,
    p: &Pending,
    property: PropertyId,
) -> Option<Substituted> {
    let text = substitute(&p.css, &mut |name| match name.strip_prefix("env:") {
        Some(n) => environment_value(environment, n),
        None => lookup_var(style, rules, name),
    })?;
    let text = text.trim();
    let source = p.shorthand.map_or(property, PropertyId::Shorthand);
    let key = (source, Str::from(text));
    if let Some(list) = cache.get(&key) {
        return Some(list.clone());
    }
    let list: Vec<(PropertyId, DeclaredValue)> = if text.is_empty() {
        Vec::new()
    } else {
        let declared = declare(source.name(), text, false).unwrap_or_default();
        let known = |d: Declaration| if let DeclaredProperty::Known(p) = d.property { Some((p, d.value)) } else { None };
        declared.into_iter().filter_map(known).collect()
    };
    if cache.len() > 20_000 {
        cache.clear();
    }
    let list = Rc::new(list);
    cache.insert(key, list.clone());
    Some(list)
}

/// Resolves the custom properties declared on one element, which may refer to each other.
struct Resolver<'a> {
    declared: &'a FxHashMap<&'a str, &'a DeclaredValue>,
    inputs: &'a Inputs<'a>,
    env: &'a Env,
    metrics: &'a Option<MetricsFn>,
    environment: &'a FxHashMap<Str, Str>,
    done: FxHashMap<Str, Option<Str>>,
    stack: Vec<Str>,
    cyclic: Vec<Str>,
}

impl Resolver<'_> {
    fn get(&mut self, name: &str) -> Option<Str> {
        if let Some(env) = name.strip_prefix("env:") {
            return environment_value(self.environment, env);
        }
        let rules = self.inputs.rules;
        let registered = rules.properties.get(name);
        let inherits = registered.is_none_or(|p| p.inherits);
        let inherited = || self.inputs.parent.vars.get(name).cloned();
        let initial = || registered.and_then(|p| p.initial.clone());
        let unset = || if inherits { inherited().or_else(initial) } else { initial() };
        let Some(value) = self.declared.get(name) else { return unset() };
        if let Some(v) = self.done.get(name) {
            return v.clone();
        }
        if let Some(at) = self.stack.iter().position(|n| &**n == name) {
            self.cyclic.extend_from_slice(&self.stack[at..]);
            return None;
        }
        let result = match value {
            DeclaredValue::Wide(CssWide::Initial) => initial(),
            DeclaredValue::Wide(CssWide::Inherit) => self.inputs.parent.var(name).cloned().or_else(initial),
            DeclaredValue::Custom(css) => {
                let text = if has_substitution(css) {
                    self.stack.push(name.into());
                    let text = substitute(css, &mut |n| self.get(n));
                    self.stack.pop();
                    text.map(|t| t.trim().into())
                } else {
                    Some(css.clone())
                };
                match text {
                    Some(_) if self.cyclic.iter().any(|c| &**c == name) => initial(),
                    Some(t) => match registered {
                        Some(p) => {
                            let font = &self.inputs.parent.font;
                            let metrics = || match self.metrics {
                                Some(f) => f(font),
                                None => FontMetrics { ex: self.env.em * 0.5, ch: self.env.em * 0.5, cap: self.env.em * 0.7, ic: self.env.em },
                            };
                            crate::vars::compute(&p.syntax, &t, &Cx::with_metrics(*self.env, &metrics)).or_else(unset)
                        }
                        None => Some(t),
                    },
                    None if registered.is_some() => unset(),
                    None => None,
                }
            }
            _ => unset(),
        };
        self.done.insert(name.into(), result.clone());
        result
    }
}

/// Computed-value rules that involve several properties.
fn adjust(i: &Inputs, style: &mut ComputedStyle, winners: &[Winner]) {
    use LonghandId as L;
    // Border widths are `medium` unless set, but zero without a style.
    let set = |id: L| {
        winners.iter().any(|w| w.id == id && !matches!(w.declaration.value, DeclaredValue::Wide(CssWide::Initial | CssWide::Unset | CssWide::Revert)))
    };
    // Lines are whole device pixels, and at least one.
    let snap = |v: f32| if v > 0.0 { (v * i.scale + 1e-3).floor().max(1.0) / i.scale } else { v };
    let width = |id: L, style: BorderStyle, v: f32| match () {
        _ if !style.is_visible() => 0.0,
        _ if !set(id) => snap(3.0),
        _ => snap(v),
    };
    let b = &style.border;
    let widths = Sides {
        top: width(L::BorderTopWidth, b.style.top, b.width.top),
        right: width(L::BorderRightWidth, b.style.right, b.width.right),
        bottom: width(L::BorderBottomWidth, b.style.bottom, b.width.bottom),
        left: width(L::BorderLeftWidth, b.style.left, b.width.left),
    };
    let outline = width(L::OutlineWidth, b.outline_style, b.outline_width);
    if widths != b.width || outline != b.outline_width {
        let b = Rc::make_mut(&mut style.border);
        (b.width, b.outline_width) = (widths, outline);
    }
    let rule = width(L::ColumnRuleWidth, style.misc.column_rule_style, style.misc.column_rule_width);
    if rule != style.misc.column_rule_width {
        Rc::make_mut(&mut style.misc).column_rule_width = rule;
    }

    let l = &style.layout;
    let out_of_flow = matches!(l.position, PositionKind::Absolute | PositionKind::Fixed);
    let parent = i.parent.layout.display;
    let item = parent.is_flex() || parent.is_grid() || matches!(parent, Display::WebkitBox | Display::WebkitInlineBox);
    let mut display = l.display;
    if i.root && display == Display::Contents {
        display = Display::Block;
    }
    let was_inline = display.is_inline_level();
    let own_box = !matches!(i.pseudo, Some(p) if !matches!(p, PseudoElement::Before | PseudoElement::After));
    if own_box && (i.root || out_of_flow || l.float != Float::None || item) {
        display = display.blockify();
    }
    let float = if out_of_flow { Float::None } else { l.float };
    // `visible` only makes sense when the other axis does not scroll either.
    let scrolls = |o: Overflow| !matches!(o, Overflow::Visible | Overflow::Clip);
    let fix = |a: Overflow, other: Overflow| match a {
        Overflow::Visible if scrolls(other) => Overflow::Auto,
        a => a,
    };
    let overflow = (fix(l.overflow_x, l.overflow_y), fix(l.overflow_y, l.overflow_x));
    if (display, was_inline, float, overflow) != (l.display, l.was_inline, l.float, (l.overflow_x, l.overflow_y)) {
        let l = Rc::make_mut(&mut style.layout);
        (l.display, l.was_inline, l.float, (l.overflow_x, l.overflow_y)) = (display, was_inline, float, overflow);
    }
    if out_of_flow && style.effects.clip != ClipPath::None && style.effects.clip_path == ClipPath::None {
        let e = Rc::make_mut(&mut style.effects);
        e.clip_path = e.clip.clone();
    }

    let parent = &i.parent.text;
    if let Some(lang) = i.element.and_then(Element::language) {
        let primary = lang.split('-').next().unwrap_or_default();
        Rc::make_mut(&mut style.text).casing = if primary.eq_ignore_ascii_case("tr") || primary.eq_ignore_ascii_case("az") {
            Casing::Turkic
        } else if primary.eq_ignore_ascii_case("nl") {
            Casing::Dutch
        } else {
            Casing::Default
        };
    }
    let align = match style.text.align {
        TextAlign::MatchParent if i.root => TextAlign::Start,
        TextAlign::MatchParent => match parent.align {
            TextAlign::Start if parent.direction == Direction::Rtl => TextAlign::Right,
            TextAlign::End if parent.direction == Direction::Rtl => TextAlign::Left,
            // Keep `start` symbolic while it means the same.
            TextAlign::Start if style.text.direction != Direction::Ltr => TextAlign::Left,
            TextAlign::End => TextAlign::Right,
            a => a,
        },
        TextAlign::Start if i.element.is_some_and(|e| e.is("th")) && !set(L::TextAlign) => TextAlign::Center,
        a => a,
    };
    if align != style.text.align {
        Rc::make_mut(&mut style.text).align = align;
    }
    if style.text.align_last == TextAlignLast::MatchParent {
        use TextAlignLast as Last;
        let last = match parent.align_last {
            Last::MatchParent => parent.matched_align_last,
            Last::Start | Last::End if (parent.align_last == Last::Start) == (parent.direction == Direction::Ltr) => Last::Left,
            Last::Start | Last::End => Last::Right,
            a => a,
        };
        Rc::make_mut(&mut style.text).matched_align_last = last;
    }

    if let (Content::Items(items), Some(e)) = (&style.misc.content, i.element)
        && items.iter().any(|c| matches!(c, ContentItem::Attr { .. }))
    {
        let resolve = |c: &ContentItem| match c {
            ContentItem::Attr { name, fallback } => ContentItem::String(e.attr(name).map_or_else(|| fallback.clone(), Into::into)),
            c => c.clone(),
        };
        let items = items.iter().map(resolve).collect();
        Rc::make_mut(&mut style.misc).content = Content::Items(items);
    }
}

/// Compute the declarations of a keyframe against an element's style.
pub(crate) fn keyframe_values(c: &mut Cascader, i: &Inputs, block: &DeclarationBlock, style: &ComputedStyle) -> Vec<Value> {
    let env = Env {
        em: style.font.size,
        lh: line_height(&style.font),
        weight: i.parent.font.weight,
        color: style.color(),
        dark: is_dark(style.inherited.color_scheme, i.dark),
        ..i.env
    };
    let mut out: Vec<Value> = Vec::new();
    for d in block.declarations() {
        let DeclaredProperty::Known(property) = d.property else { continue };
        let id = match property {
            PropertyId::Logical(l) => l.resolve(style.text.writing_mode, style.text.direction),
            p => prototype(p),
        };
        // Relative font sizes refer to the parent, everything else to the element.
        let env = if id == LonghandId::FontSize { Env { em: i.parent.font.size, ..env } } else { env };
        let mut o = Output { style: style.clone(), important: Rc::new([]), inherits: false, deps: Deps::empty() };
        o.style.copy_from(id, &if id.inherited() { i.parent.clone() } else { ComputedStyle::initial() });
        c.apply(i, &mut o, &env, &Winner { id, declaration: d });
        out.retain(|v| v.id() != id);
        out.push(o.style.get(id));
    }
    out
}
