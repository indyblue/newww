//! Stylesheets, rules and declaration blocks, structured for the CSSOM.

use crate::color::Color;
use crate::css::{
    Css, CssWide, Cx, Deps, Env, FontMetrics, Res, bad, custom_ident, length, parse_all, write_ident, write_num, write_string, write_unit,
};
use crate::media::{Condition, MediaQueryList, condition, squeeze};
use crate::properties::{LonghandId, PropertyId, Value};
use crate::selector::{SelectorList, SelectorParser, list_to_css, parse_list};
use crate::shorthand::{ShorthandId, prototype, split_top};
use crate::style::FontSizeBasis;
use crate::values::Str;
use cssparser::{
    AtRuleParser, CowRcStr, DeclarationParser, Delimiter, ParseError, Parser, ParserState, QualifiedRuleParser, RuleBodyItemParser, RuleBodyParser,
    StyleSheetParser, Token,
};
use std::cell::RefCell;
use std::fmt::Write;
use std::rc::Rc;

// ---------------------------------------------------------------------------------------------
// Declarations

/// The text of a value as browsers give it back: numbers in their shortest form, and colors
/// that depend on nothing in the notation of computed ones.
fn canonical(css: &str, value: &Value) -> String {
    let mut out = String::new();
    canonical_part(&mut Parser::new(css), &mut out, Some(value.id()));
    out.truncate(out.trim_end().len());
    if let Value::TextIndent(indent) = value {
        indent.write_keywords(&mut out);
    }
    out
}
fn canonical_part(p: &mut Parser, out: &mut String, property: Option<LonghandId>) {
    const COLORS: [&str; 10] = ["rgb", "rgba", "hsl", "hsla", "hwb", "lab", "lch", "oklab", "oklch", "color"];
    let grid_tracks = matches!(property, Some(LonghandId::GridTemplateRows | LonghandId::GridTemplateColumns));
    p.skip_whitespace();
    loop {
        let start = p.position();
        let Ok(token) = p.next_including_whitespace().cloned() else { break };
        let block = |p: &mut Parser| {
            let mut inner = String::new();
            let _ = p.parse_nested_block(|p| {
                canonical_part(p, &mut inner, property.filter(|_| grid_tracks));
                Res::Ok(())
            });
            inner.truncate(inner.trim_end().len());
            inner
        };
        match token {
            // The indent length keeps its units. Append its keywords in canonical order afterwards.
            Token::Ident(_) if property == Some(LonghandId::TextIndent) => p.skip_whitespace(),
            Token::Function(name) => {
                let name = name.to_ascii_lowercase();
                let inner = block(p);
                let cx = Cx::new(Env::default());
                let plain = COLORS.contains(&&*name) && !inner.contains('(') && !inner.starts_with("from ");
                match plain.then(|| parse_all(p.slice_from(start), |p| Color::parse(p, &cx))) {
                    Some(Ok(c)) if cx.deps().is_empty() => c.write(out),
                    _ if name == "color-mix" => write_mix(&inner, out),
                    _ if plain || inner.starts_with("from ") => {
                        let name = if name == "rgba" { "rgb" } else if name == "hsla" { "hsl" } else { &name };
                        let _ = write!(out, "{name}({inner})");
                    }
                    _ => {
                        let _ = write!(out, "{name}({inner})");
                    }
                }
            }
            Token::ParenthesisBlock => {
                let inner = block(p);
                let _ = write!(out, "({inner})");
            }
            Token::SquareBracketBlock => {
                let inner = block(p);
                if grid_tracks && inner.is_empty() {
                    p.skip_whitespace();
                } else {
                    let _ = write!(out, "[{inner}]");
                }
            }
            Token::Number { value, .. } => write_num(out, value),
            Token::Percentage { unit_value, .. } => write_unit(out, unit_value * 100.0, "%"),
            Token::Dimension { value, unit, .. } => write_unit(out, value, &unit),
            Token::Comma => {
                out.truncate(out.trim_end().len());
                out.push_str(", ");
                p.skip_whitespace();
            }
            Token::WhiteSpace(_) => out.push(' '),
            Token::Comment(_) => {}
            _ => out.push_str(p.slice_from(start)),
        }
    }
}
/// `color-mix()` with the percentages last, and without those that say nothing.
fn write_mix(inner: &str, out: &mut String) {
    let mut parts = split_top(inner, ',').into_iter().map(str::trim).peekable();
    let space = parts.next_if(|p| p.starts_with("in ")).map(|s| s.trim_end_matches(" shorter hue")).filter(|s| *s != "in oklab");
    let space = space.map(|s| if s == "in xyz" { "in xyz-d65" } else { s });
    let mut sides: Vec<(&str, Option<String>)> = Vec::new();
    for part in parts {
        let percent = |s: &str| s.strip_suffix('%').is_some_and(|n| n.parse::<f32>().is_ok());
        sides.push(match (part.split_once(' '), part.rsplit_once(' ')) {
            (Some((p, color)), _) if percent(p) => (color, Some(p.to_owned())),
            (_, Some((color, p))) if percent(p) => (color, Some(p.to_owned())),
            _ => (part, None),
        });
    }
    if let [(_, a), (_, b)] = &mut sides[..] {
        let value = |s: &Option<String>| s.as_ref()?.trim_end_matches('%').parse::<f32>().ok();
        let rest = |v: f32| {
            let mut s = String::new();
            write_unit(&mut s, 100.0 - v, "%");
            Some(s)
        };
        match (value(a), value(b)) {
            (Some(50.0), None | Some(50.0)) | (None, Some(50.0)) => (*a, *b) = (None, None),
            (Some(x), None) => *b = rest(x),
            (None, Some(y)) => *a = rest(y),
            _ => {}
        }
    }
    out.push_str("color-mix(");
    let sides = sides.iter().map(|(color, p)| p.as_ref().map_or(color.to_string(), |p| format!("{color} {p}")));
    let all: Vec<String> = space.map(str::to_owned).into_iter().chain(sides).collect();
    let _ = write!(out, "{})", all.join(", "));
}

/// A longhand value parsed ahead of time.
#[derive(Debug)]
pub struct Typed {
    /// Source text, kept when it is needed to re-parse or differs from the value's own
    /// serialization (`red` against `rgb(255, 0, 0)`).
    css: Option<Str>,
    value: Value,
    deps: Deps,
    /// The last environment-dependent result.
    cache: RefCell<Option<(Env, Value)>>,
}

impl Typed {
    pub(crate) fn parse(id: PropertyId, css: &str) -> Res<Self> {
        let cx = Cx::new(Env::default());
        let value = parse_all(css, |p| prototype(id).parse(p, &cx))?;
        let deps = cx.deps();
        let word = css.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-');
        let keep = !deps.is_empty() || cx.physical_units.get() || css.contains('(') || word && value.to_css() != css;
        let css = keep.then(|| if word { css.to_ascii_lowercase().as_str().into() } else { canonical(css, &value).as_str().into() });
        Ok(Self { css, value, deps, cache: RefCell::new(None) })
    }

    /// The computed value in an environment.
    pub(crate) fn resolve(&self, id: LonghandId, env: &Env, metrics: &dyn Fn() -> FontMetrics) -> Value {
        let value = if self.deps.is_empty() {
            self.value.clone()
        } else {
            if let Some((e, v)) = &*self.cache.borrow()
                && e.agrees(env, self.deps)
            {
                return v.clone().retag(id);
            }
            let cx = Cx::with_metrics(*env, metrics);
            let css = self.css.as_deref().unwrap_or_default();
            // Which branch of a math function wins can change validity in theory; fall back.
            let v = parse_all(css, |p| self.value.id().parse(p, &cx)).unwrap_or_else(|_| self.value.clone());
            *self.cache.borrow_mut() = Some((*env, v.clone()));
            v
        };
        value.retag(id)
    }

    pub(crate) fn deps(&self) -> Deps {
        self.deps
    }

    /// For `font-size`; `None` for a size relative to another one, which keeps the basis.
    pub(crate) fn font_size_basis(&self) -> Option<FontSizeBasis> {
        if self.deps.intersects(Deps::FONT | Deps::ROOT_FONT | Deps::METRICS) {
            return None;
        }
        let keyword = self.css.as_ref().is_some_and(|c| c.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-'));
        Some(if keyword { FontSizeBasis::Keyword } else { FontSizeBasis::Fixed })
    }

    fn css(&self) -> String {
        self.css.as_ref().map_or_else(|| self.value.to_css(), |s| s.to_string())
    }
}

/// A value containing `var()` or `env()`, parsed after substitution.
#[derive(Debug, PartialEq)]
pub struct Pending {
    /// Set when the declaration was a shorthand.
    pub(crate) shorthand: Option<ShorthandId>,
    pub(crate) css: Str,
}

#[derive(Clone, Debug)]
pub enum DeclaredValue {
    Wide(CssWide),
    Typed(Rc<Typed>),
    Pending(Rc<Pending>),
    /// Token text of a custom property.
    Custom(Str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeclaredProperty {
    /// Longhand or logical, never a shorthand.
    Known(PropertyId),
    Custom(Str),
}

impl DeclaredProperty {
    pub fn name(&self) -> &str {
        match self {
            Self::Known(id) => id.name(),
            Self::Custom(n) => n,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Declaration {
    pub property: DeclaredProperty,
    pub value: DeclaredValue,
    pub important: bool,
}

impl Declaration {
    pub(crate) fn css(&self) -> String {
        match &self.value {
            DeclaredValue::Wide(w) => w.name().to_owned(),
            DeclaredValue::Typed(t) => t.css(),
            DeclaredValue::Custom(s) => crate::vars::serialize(s),
            DeclaredValue::Pending(p) if p.shorthand.is_none() => p.css.to_string(),
            DeclaredValue::Pending(_) => String::new(),
        }
    }
}

pub(crate) fn has_substitution(css: &str) -> bool {
    let b = css.as_bytes();
    b.windows(4).any(|w| w[3] == b'(' && (w[..3].eq_ignore_ascii_case(b"var") || w[..3].eq_ignore_ascii_case(b"env")))
}

/// Deferred declarations still need valid tokens before the cascade picks a winner.
/// A var() fallback has the same restrictions as the outer declaration value.
fn variable_tokens(p: &mut Parser, declaration: bool, depth: u8) -> Res<()> {
    if depth == 0 {
        return bad();
    }
    while let Ok(token) = p.next() {
        let var = match token {
            Token::Delim('!') | Token::Semicolon if declaration => return bad(),
            Token::Function(name) => name.eq_ignore_ascii_case("var"),
            Token::ParenthesisBlock | Token::SquareBracketBlock | Token::CurlyBracketBlock => false,
            t if t.is_parse_error() => return bad(),
            _ => continue,
        };
        p.parse_nested_block(|p| {
            if !var {
                return variable_tokens(p, false, depth - 1);
            }
            let (name, fallback) = crate::vars::arguments(p)?;
            variable_tokens(&mut Parser::new(name), true, depth - 1)?;
            if let Some(value) = fallback {
                variable_tokens(&mut Parser::new(value), true, depth - 1)?;
            }
            Ok(())
        })?;
    }
    Ok(())
}

/// Parse one declaration into longhand declarations. `None` if unknown or invalid.
pub(crate) fn declare(name: &str, css: &str, important: bool) -> Option<Vec<Declaration>> {
    let css = css.trim();
    if name.starts_with("--") {
        if name == "--" {
            return None;
        }
        variable_tokens(&mut Parser::new(css), true, 64).ok()?;
        let value = match CssWide::from_name(css) {
            Some(w) => DeclaredValue::Wide(w),
            None => DeclaredValue::Custom(css.into()),
        };
        return Some(vec![Declaration { property: DeclaredProperty::Custom(name.into()), value, important }]);
    }
    let id = PropertyId::from_name(name)?;
    let make = |id: PropertyId, value: DeclaredValue| Declaration { property: DeclaredProperty::Known(id), value, important };
    let ids = match &id {
        PropertyId::Shorthand(s) => s.longhands(),
        id => std::slice::from_ref(id),
    };
    if let Some(w) = CssWide::from_name(css) {
        return Some(ids.iter().map(|id| make(*id, DeclaredValue::Wide(w))).collect());
    }
    if has_substitution(css) {
        variable_tokens(&mut Parser::new(css), true, 64).ok()?;
        let shorthand = if let PropertyId::Shorthand(s) = id { Some(s) } else { None };
        let pending = Rc::new(Pending { shorthand, css: css.into() });
        return Some(ids.iter().map(|id| make(*id, DeclaredValue::Pending(pending.clone()))).collect());
    }
    let typed = |(id, css): (PropertyId, &str)| Some(make(id, DeclaredValue::Typed(Rc::new(Typed::parse(id, css).ok()?))));
    match id {
        PropertyId::Shorthand(s) => expand(s, css)?.iter().map(|(id, css)| typed((*id, css))).collect(),
        id => typed((id, css)).map(|d| vec![d]),
    }
}

pub(crate) fn expand(s: ShorthandId, css: &str) -> Option<crate::shorthand::Expanded> {
    parse_all(css, |p| s.expand(p)).ok()
}

/// Whether `property: value` would be accepted (`CSS.supports()`).
pub fn supports(name: &str, value: &str) -> bool {
    (name.starts_with("--") || !value.trim().is_empty()) && declare(name, value, false).is_some()
}

/// An ordered list of property declarations.
#[derive(Clone, Debug, Default)]
pub struct DeclarationBlock {
    declarations: Vec<Declaration>,
}

impl PartialEq for DeclarationBlock {
    fn eq(&self, other: &Self) -> bool {
        self.css_text() == other.css_text()
    }
}

impl DeclarationBlock {
    pub fn parse(css: &str) -> Self {
        let mut p = Parser::new(css);
        let mut out = Self::default();
        let mut parser = BodyParser { nested: false, declarations_only: true };
        for item in RuleBodyParser::new(&mut p, &mut parser).flatten() {
            if let Item::Declarations(d) = item {
                out.extend(d);
            }
        }
        out
    }

    /// Later declarations win unless an earlier one is important.
    fn extend(&mut self, new: Vec<Declaration>) {
        for d in new {
            match self.declarations.iter().position(|o| o.property == d.property) {
                Some(i) if self.declarations[i].important && !d.important => {}
                Some(i) => {
                    // Order matters against logical and shorthand siblings.
                    self.declarations.remove(i);
                    self.declarations.push(d);
                }
                None => self.declarations.push(d),
            }
        }
    }

    pub fn declarations(&self) -> &[Declaration] {
        &self.declarations
    }

    /// `style.length`: longhands after expansion.
    pub fn len(&self) -> usize {
        self.declarations.len()
    }

    pub fn is_empty(&self) -> bool {
        self.declarations.is_empty()
    }

    /// `style.item(index)`
    pub fn item(&self, index: usize) -> Option<&str> {
        self.declarations.get(index).map(|d| d.property.name())
    }

    fn find(&self, id: PropertyId) -> Option<&Declaration> {
        self.declarations.iter().find(|d| d.property == DeclaredProperty::Known(id))
    }

    /// The declarations a CSS property name stands for, if all are present.
    fn lookup(&self, name: &str) -> Option<(PropertyId, Vec<&Declaration>)> {
        let id = PropertyId::from_name(name)?;
        let list: Option<Vec<_>> = match id {
            PropertyId::Shorthand(s) => s.longhands().iter().map(|l| self.find(*l)).collect(),
            id => self.find(id).map(|d| vec![d]),
        };
        list.map(|l| (id, l))
    }

    /// `style.getPropertyValue(name)`; empty when absent.
    pub fn get(&self, name: &str) -> String {
        if name.starts_with("--") {
            return self.declarations.iter().find(|d| d.property.name() == name).map(Declaration::css).unwrap_or_default();
        }
        match self.lookup(name) {
            Some((PropertyId::Shorthand(s), list)) => shorthand_css(s, &list).unwrap_or_default(),
            Some((_, list)) => list[0].css(),
            None => String::new(),
        }
    }

    /// `style.getPropertyPriority(name) == "important"`
    pub fn is_important(&self, name: &str) -> bool {
        if name.starts_with("--") {
            return self.declarations.iter().any(|d| d.property.name() == name && d.important);
        }
        self.lookup(name).is_some_and(|(_, l)| !l.is_empty() && l.iter().all(|d| d.important))
    }

    /// `style.setProperty(name, value, priority)`. An empty value removes the property.
    /// Returns whether the block changed; invalid values leave it alone.
    pub fn set(&mut self, name: &str, value: &str, important: bool) -> bool {
        if name.starts_with("--") && (name.trim() != name || parse_all(name, |p| Ok(p.expect_ident_cloned()?)).is_err()) {
            return false;
        }
        if value.is_empty() || !name.starts_with("--") && value.trim().is_empty() {
            return self.remove(name);
        }
        let Some(new) = declare(name, value, important) else { return false };
        let mut changed = false;
        for d in new {
            match self.declarations.iter_mut().find(|o| o.property == d.property) {
                Some(old) if old.important == d.important && old.css() == d.css() && !matches!(d.value, DeclaredValue::Pending(_)) => {}
                Some(old) => {
                    *old = d;
                    changed = true;
                }
                None => {
                    self.declarations.push(d);
                    changed = true;
                }
            }
        }
        changed
    }

    /// `style.removeProperty(name)`; returns whether anything was removed.
    pub fn remove(&mut self, name: &str) -> bool {
        let before = self.declarations.len();
        if name.starts_with("--") {
            self.declarations.retain(|d| d.property.name() != name);
        } else {
            match PropertyId::from_name(name) {
                Some(PropertyId::Shorthand(s)) => {
                    self.declarations.retain(|d| !matches!(d.property, DeclaredProperty::Known(id) if s.longhands().contains(&id)))
                }
                Some(id) => self.declarations.retain(|d| d.property != DeclaredProperty::Known(id)),
                None => {}
            }
        }
        self.declarations.len() != before
    }

    /// `style.cssText`, using shorthands where possible.
    pub fn css_text(&self) -> String {
        let mut out = String::new();
        let mut done = vec![false; self.declarations.len()];
        let mut push = |name: &str, value: &str, important: bool| {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(name);
            out.push_str(": ");
            out.push_str(value);
            out.push_str(if important { " !important;" } else { ";" });
        };
        for i in 0..self.declarations.len() {
            if done[i] {
                continue;
            }
            let d = &self.declarations[i];
            if let DeclaredProperty::Known(id) = d.property
                && self.declarations.len() > 1
            {
                let candidates = ShorthandId::ALL.iter().filter(|s| **s != ShorthandId::All || self.declarations.len() > 100);
                let found = candidates.filter(|s| s.longhands().contains(&id)).find_map(|s| {
                    let position = |id: &PropertyId| self.declarations.iter().position(|d| d.property == DeclaredProperty::Known(*id));
                    let mut at: Vec<usize> = s.longhands().iter().map(position).collect::<Option<_>>()?;
                    // `border` also covers the reset-only border-image longhands.
                    if at.iter().any(|&j| done[j] || self.declarations[j].important != d.important) {
                        return None;
                    }
                    let list: Vec<_> = at.iter().map(|&j| &self.declarations[j]).collect();
                    let css = shorthand_css(*s, &list)?;
                    if *s == ShorthandId::Border {
                        at.extend(ShorthandId::BorderImage.longhands().iter().filter_map(position));
                    }
                    Some((s.name(), css, at))
                });
                if let Some((name, css, at)) = found {
                    push(name, &css, d.important);
                    at.into_iter().for_each(|j| done[j] = true);
                    continue;
                }
            }
            push(d.property.name(), &d.css(), d.important);
        }
        out
    }
}

fn shorthand_css(s: ShorthandId, list: &[&Declaration]) -> Option<String> {
    // Declared as this very shorthand with var(): give back the original text.
    if let DeclaredValue::Pending(p) = &list.first()?.value {
        let same = p.shorthand == Some(s) && list.iter().all(|d| matches!(&d.value, DeclaredValue::Pending(q) if Rc::ptr_eq(p, q)));
        return same.then(|| p.css.to_string());
    }
    if list.iter().any(|d| matches!(d.value, DeclaredValue::Pending(_))) {
        return None;
    }
    if let DeclaredValue::Wide(w) = list[0].value
        && list.iter().all(|d| matches!(d.value, DeclaredValue::Wide(v) if v == w))
    {
        return Some(w.name().to_owned());
    }
    s.collapse(&|id| list.iter().find(|d| d.property == DeclaredProperty::Known(id)).map(|d| d.css()))
}

// ---------------------------------------------------------------------------------------------
// Rules

#[derive(Clone, Debug)]
pub enum Rule {
    Style(StyleRule),
    Media {
        query: MediaQueryList,
        rules: Vec<Rule>,
    },
    Supports {
        condition: Str,
        matches: bool,
        rules: Vec<Rule>,
    },
    Container {
        condition: Rc<ContainerCondition>,
        rules: Vec<Rule>,
    },
    StartingStyle(Vec<Rule>),
    /// `@layer name { ... }`; the name is empty for anonymous layers.
    Layer {
        name: Str,
        rules: Vec<Rule>,
    },
    /// `@layer a, b.c;`
    LayerOrder(Vec<Str>),
    Import(ImportRule),
    FontFace(Rc<FontFace>),
    Keyframes(Rc<Keyframes>),
    /// Only inside of `@keyframes`.
    Keyframe(Keyframe),
    Property(Rc<PropertyRule>),
    /// `@page` without a selector or with `:first`; the others are in `Other`.
    Page(Rc<PageRule>),
    /// Kept only so that rule indices and text stay right (`@namespace`, `@page :left`, ...).
    Other(Str),
}

#[derive(Clone, Debug)]
pub struct StyleRule {
    pub(crate) selectors: SelectorList,
    /// Line and column (from 0, in UTF-16) in the source it was parsed from.
    pub place: Option<(u32, u32)>,
    pub style: Rc<DeclarationBlock>,
    /// Nested rules.
    pub rules: Vec<Rule>,
}

#[derive(Clone, Debug)]
pub struct ContainerCondition {
    pub name: Option<Str>,
    pub text: Str,
    pub(crate) condition: Condition,
}

#[derive(Clone, Debug)]
pub struct ImportRule {
    pub url: Str,
    pub media: MediaQueryList,
    /// `Some("")` for an anonymous layer.
    pub layer: Option<Str>,
    /// Result of the `supports()` part.
    pub supported: bool,
    /// Filled in by the style engine once loaded.
    pub sheet: Option<Box<StyleSheet>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FontFace {
    pub family: Str,
    pub sources: Vec<FontSource>,
    /// Weight range; both ends equal for static fonts.
    pub weight: (f32, f32),
    pub style: crate::values::FontStyle,
    /// Stretch range as fractions.
    pub stretch: (f32, f32),
    /// Inclusive ranges; empty covers everything.
    pub unicode_range: Vec<(u32, u32)>,
    /// All descriptors as written.
    pub descriptors: Vec<(String, String)>,
}

/// The sheets of paper a document asks for. Lengths are in px.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageRule {
    pub size: Option<(f32, f32)>,
    /// `Some(true)` for landscape, `Some(false)` for portrait, where there is no size.
    pub landscape: Option<bool>,
    /// Top, right, bottom, left.
    pub margins: [Option<f32>; 4],
    /// Those of the first page, where they differ.
    pub first: [Option<f32>; 4],
    pub text: Str,
}

impl PageRule {
    /// The paper to use instead of the given one.
    pub fn paper(&self, (w, h): (f32, f32)) -> (f32, f32) {
        match (self.size, self.landscape) {
            (Some(size), _) => size,
            (None, Some(true)) => (w.max(h), w.min(h)),
            (None, Some(false)) => (w.min(h), w.max(h)),
            _ => (w, h),
        }
    }
    /// Apply a later rule.
    pub(crate) fn add(&mut self, o: &PageRule) {
        if o.size.is_some() || o.landscape.is_some() {
            (self.size, self.landscape) = (o.size, o.landscape);
        }
        for (m, o) in self.margins.iter_mut().zip(o.margins).chain(self.first.iter_mut().zip(o.first)) {
            *m = o.or(*m);
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FontSource {
    Url { url: Str, format: Option<Str> },
    Local(Str),
}

#[derive(Clone, Debug)]
pub struct Keyframes {
    pub name: Str,
    /// All are `Rule::Keyframe`.
    pub rules: Vec<Rule>,
}
impl Keyframes {
    pub fn frames(&self) -> impl Iterator<Item = &Keyframe> {
        self.rules.iter().filter_map(|r| if let Rule::Keyframe(f) = r { Some(f) } else { None })
    }
}

#[derive(Clone, Debug)]
pub struct Keyframe {
    /// 0..=1
    pub offsets: Vec<f32>,
    pub style: Rc<DeclarationBlock>,
}

/// `@property`
#[derive(Clone, Debug, PartialEq)]
pub struct PropertyRule {
    pub name: Str,
    pub syntax: Str,
    pub inherits: bool,
    pub initial: Option<Str>,
}

impl StyleRule {
    pub fn selector_text(&self) -> String {
        list_to_css(&self.selectors)
    }
    /// Returns false (and changes nothing) for an invalid selector.
    pub fn set_selector_text(&mut self, css: &str) -> bool {
        let mut p = Parser::new(css);
        let list = p.parse_entirely(|p| parse_list(p, false).or_else(|_| bad::<SelectorList>()));
        list.map(|l| self.selectors = l).is_ok()
    }
}

impl Rule {
    /// Nested rules (`cssRules`).
    pub fn rules(&self) -> Option<&[Rule]> {
        match self {
            Self::Style(StyleRule { rules, .. })
            | Self::Media { rules, .. }
            | Self::StartingStyle(rules)
            | Self::Supports { rules, .. }
            | Self::Container { rules, .. }
            | Self::Layer { rules, .. } => Some(rules),
            Self::Keyframes(k) => Some(&k.rules),
            _ => None,
        }
    }

    fn rules_mut(&mut self) -> Option<&mut Vec<Rule>> {
        match self {
            Self::Style(StyleRule { rules, .. })
            | Self::Media { rules, .. }
            | Self::StartingStyle(rules)
            | Self::Supports { rules, .. }
            | Self::Container { rules, .. }
            | Self::Layer { rules, .. } => Some(rules),
            Self::Keyframes(k) => Some(&mut Rc::make_mut(k).rules),
            _ => None,
        }
    }

    /// The declarations of a style rule or a keyframe.
    pub fn style(&self) -> Option<&Rc<DeclarationBlock>> {
        match self {
            Self::Style(StyleRule { style, .. }) | Self::Keyframe(Keyframe { style, .. }) => Some(style),
            _ => None,
        }
    }

    pub fn css_text(&self) -> String {
        let block = |head: String, rules: &[Rule]| {
            let body: String = rules.iter().map(|r| format!("  {}\n", r.css_text().replace('\n', "\n  "))).collect();
            format!("{head} {{\n{body}}}")
        };
        match self {
            Self::Style(r) => {
                let style = r.style.css_text();
                if r.rules.is_empty() {
                    let gap = if style.is_empty() { "" } else { " " };
                    return format!("{} {{ {style}{gap}}}", r.selector_text());
                }
                let body: String = r.rules.iter().map(|r| format!("  {}\n", r.css_text().replace('\n', "\n  "))).collect();
                let style = if style.is_empty() { style } else { format!("  {style}\n") };
                format!("{} {{\n{style}{body}}}", r.selector_text())
            }
            Self::Media { query, rules } => block(format!("@media {}", query.css_text()), rules),
            Self::StartingStyle(rules) => block("@starting-style".into(), rules),
            Self::Supports { condition, rules, .. } => block(format!("@supports {condition}"), rules),
            Self::Container { condition, rules } => block(format!("@container {}", condition.text), rules),
            Self::Layer { name, rules } => block(format!("@layer {name}").trim().to_owned(), rules),
            Self::LayerOrder(names) => format!("@layer {};", names.join(", ")),
            Self::Import(i) => {
                let mut s = format!("@import url({})", quoted(&i.url));
                if let Some(l) = &i.layer {
                    s.push_str(&if l.is_empty() { " layer".to_owned() } else { format!(" layer({l})") });
                }
                if !i.media.css_text().is_empty() {
                    s.push(' ');
                    s.push_str(i.media.css_text());
                }
                s + ";"
            }
            Self::FontFace(f) => {
                let body: Vec<String> = f.descriptors.iter().map(|(n, v)| format!("{n}: {v};")).collect();
                format!("@font-face {{ {} }}", body.join(" "))
            }
            Self::Keyframes(k) => {
                let body: String = k.rules.iter().map(|f| format!("  {}\n", f.css_text())).collect();
                format!("@keyframes {} {{\n{body}}}", {
                    let mut name = String::new();
                    write_ident(&mut name, &k.name);
                    name
                })
            }
            Self::Keyframe(f) => format!("{} {{ {} }}", f.key_text(), f.style.css_text()),
            Self::Property(p) => {
                let initial = p.initial.as_ref().map(|i| format!(" initial-value: {i};")).unwrap_or_default();
                format!("@property {} {{ syntax: {}; inherits: {};{initial} }}", p.name, quoted(&p.syntax), p.inherits)
            }
            Self::Page(p) => p.text.to_string(),
            Self::Other(s) => s.to_string(),
        }
    }
}

impl Keyframe {
    pub fn key_text(&self) -> String {
        let offsets: Vec<String> = self.offsets.iter().map(|o| format!("{}%", crate::css::to_css(&(o * 100.0)))).collect();
        offsets.join(", ")
    }
    /// `None` if a selector is invalid.
    pub fn parse_key(css: &str) -> Option<Vec<f32>> {
        parse_all(css, |p| QualifiedRuleParser::parse_prelude(&mut KeyframeParser, p)).ok()
    }
}

fn quoted(s: &str) -> String {
    let mut out = String::new();
    write_string(&mut out, s);
    out
}

/// Where in the cascade a sheet sits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Origin {
    UserAgent,
    User,
    #[default]
    Author,
}

/// A parsed stylesheet. After changing one that belongs to a `StyleEngine`, tell the engine
/// (its `sheet_mut` does so).
#[derive(Clone, Debug, Default)]
pub struct StyleSheet {
    pub origin: Origin,
    pub disabled: bool,
    /// The `media` attribute.
    pub media: MediaQueryList,
    /// URL it was loaded from; `None` for inline sheets.
    pub href: Option<Str>,
    pub rules: Vec<Rule>,
    /// What it was parsed from, if a `StyleEngine` was asked to keep that.
    pub(crate) source: Option<Str>,
}

/// Why `insertRule`/`deleteRule` failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleError {
    Syntax,
    /// Index out of range or no such parent rule.
    Index,
}

impl StyleSheet {
    pub fn parse(css: &str, origin: Origin) -> Self {
        let mut p = Parser::new(css);
        let mut parser = BodyParser { nested: false, declarations_only: false };
        let mut rules = Vec::new();
        for item in StyleSheetParser::new(&mut p, &mut parser).flatten() {
            if let Item::Rule(r) = item {
                // Imports only count at the top, after charset and layer statements.
                let top = matches!(r, Rule::Import(_)) && rules.iter().any(|r| !matches!(r, Rule::Import(_) | Rule::LayerOrder(_)));
                if !top {
                    rules.push(r);
                }
            }
        }
        Self { origin, rules, ..Self::default() }
    }

    /// Parse a sheet loaded from `href`, making its relative `url()`s absolute.
    pub fn parse_from(css: &str, href: &str, origin: Origin) -> Self {
        let css = absolutize(css, href);
        Self { href: Some(href.into()), ..Self::parse(&css, origin) }
    }
    /// As `parse_from`, remembering the source.
    pub(crate) fn parse_kept(css: &str, href: &str, origin: Origin) -> Self {
        let css = absolutize(css, href);
        Self { href: Some(href.into()), source: Some((&*css).into()), ..Self::parse(&css, origin) }
    }

    /// Rule addressed by indices through nested `cssRules`.
    pub fn rule(&self, path: &[usize]) -> Option<&Rule> {
        let (first, rest) = path.split_first()?;
        rest.iter().try_fold(self.rules.get(*first)?, |r, i| r.rules()?.get(*i))
    }

    pub fn rule_mut(&mut self, path: &[usize]) -> Option<&mut Rule> {
        let (first, rest) = path.split_first()?;
        rest.iter().try_fold(self.rules.get_mut(*first)?, |r, i| r.rules_mut()?.get_mut(*i))
    }

    fn list_mut(&mut self, parent: &[usize]) -> Option<(&mut Vec<Rule>, bool)> {
        if parent.is_empty() {
            return Some((&mut self.rules, false));
        }
        let nested = (1..=parent.len()).any(|n| matches!(self.rule(&parent[..n]), Some(Rule::Style(_))));
        Some((self.rule_mut(parent)?.rules_mut()?, nested))
    }

    /// `insertRule` on the sheet (`parent` empty) or a grouping rule.
    pub fn insert_rule(&mut self, parent: &[usize], index: usize, css: &str) -> Result<usize, RuleError> {
        let frames = matches!(self.rule(parent), Some(Rule::Keyframes(_)));
        let (list, nested) = self.list_mut(parent).ok_or(RuleError::Index)?;
        if index > list.len() {
            return Err(RuleError::Index);
        }
        let mut p = Parser::new(css);
        let rule = if frames {
            cssparser::parse_one_rule(&mut p, &mut KeyframeParser).ok()
        } else {
            match cssparser::parse_one_rule(&mut p, &mut BodyParser { nested, declarations_only: false }) {
                Ok(Item::Rule(r)) => Some(r),
                _ => None,
            }
        };
        list.insert(index, rule.ok_or(RuleError::Syntax)?);
        Ok(index)
    }

    pub fn delete_rule(&mut self, parent: &[usize], index: usize) -> Result<(), RuleError> {
        let (list, _) = self.list_mut(parent).ok_or(RuleError::Index)?;
        if index >= list.len() {
            return Err(RuleError::Index);
        }
        list.remove(index);
        Ok(())
    }

    /// Edit the declarations of a style rule or keyframe; `None` if the path is not one.
    pub fn rule_style_mut(&mut self, path: &[usize]) -> Option<&mut DeclarationBlock> {
        match self.rule_mut(path)? {
            Rule::Style(StyleRule { style, .. }) | Rule::Keyframe(Keyframe { style, .. }) => Some(Rc::make_mut(style)),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Parsing

enum Item {
    Rule(Rule),
    Declarations(Vec<Declaration>),
}

/// Parses rule bodies, sheets and declaration lists.
struct BodyParser {
    /// Inside a style rule: declarations and relative selectors are allowed.
    nested: bool,
    declarations_only: bool,
}

enum Prelude {
    StartingStyle,
    Media(MediaQueryList),
    Supports(Str, bool),
    Container(ContainerCondition),
    Layer(Vec<Str>),
    Import(ImportRule),
    FontFace,
    Keyframes(Str),
    Property(Str),
    Other(String),
}

type Err = ParseError<()>;

fn rest<'i>(p: &mut Parser<'i>) -> &'i str {
    p.skip_whitespace();
    let start = p.position();
    while p.next().is_ok() {}
    p.slice_from(start).trim()
}

fn body(p: &mut Parser, nested: bool) -> (Vec<Declaration>, Vec<Rule>) {
    let mut own = DeclarationBlock::default();
    let mut rules: Vec<Rule> = Vec::new();
    let mut parser = BodyParser { nested, declarations_only: false };
    for item in RuleBodyParser::new(p, &mut parser).flatten() {
        match item {
            Item::Rule(r) => rules.push(r),
            Item::Declarations(d) if rules.is_empty() => own.extend(d),
            // Declarations after a nested rule act as a nested `& { ... }` rule.
            Item::Declarations(d) => match rules.last_mut() {
                Some(Rule::Style(StyleRule { style, rules: r, selectors, .. })) if r.is_empty() && is_parent_only(selectors) => {
                    Rc::make_mut(style).extend(d)
                }
                _ => rules.push(implicit(d)),
            },
        }
    }
    (own.declarations, rules)
}

fn is_parent_only(s: &SelectorList) -> bool {
    matches!(s.slice(), [one] if one.len() == 1 && one.has_parent_selector())
}

/// `& { declarations }`
fn implicit(declarations: Vec<Declaration>) -> Rule {
    let selectors = parse_list(&mut Parser::new("&"), true).expect("& is a valid selector");
    Rule::Style(StyleRule { selectors, place: None, style: Rc::new(DeclarationBlock { declarations }), rules: Vec::new() })
}

/// Contents of a conditional group rule.
fn group(p: &mut Parser, nested: bool) -> Vec<Rule> {
    let (own, mut rules) = body(p, nested);
    if !own.is_empty() {
        rules.insert(0, implicit(own));
    }
    rules
}

impl<'i> DeclarationParser<'i> for BodyParser {
    type Declaration = Item;
    type Error = ();
    fn parse_value(&mut self, name: CowRcStr<'i>, p: &mut Parser<'i>, _: &ParserState) -> Result<Item, Err> {
        let custom = name.starts_with("--");
        let css = p.parse_until_before(Delimiter::Bang, |p| {
            p.skip_whitespace();
            let start = p.position();
            loop {
                match p.next() {
                    // `a:hover { ... }` is a nested rule, not a declaration.
                    Ok(Token::CurlyBracketBlock) if !custom => return bad(),
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            Ok(p.slice_from(start).trim())
        })?;
        let important = p.try_parse(cssparser::parse_important).is_ok();
        p.expect_exhausted()?;
        declare(&name, css, important).map(Item::Declarations).ok_or_else(ParseError::unexpected_token)
    }
}

impl<'i> QualifiedRuleParser<'i> for BodyParser {
    type Prelude = SelectorList;
    type QualifiedRule = Item;
    type Error = ();
    fn parse_prelude(&mut self, p: &mut Parser<'i>) -> Result<SelectorList, Err> {
        parse_list(p, self.nested).or_else(|_| bad())
    }
    fn parse_block(&mut self, selectors: SelectorList, start: &ParserState, p: &mut Parser<'i>) -> Result<Item, Err> {
        let start = start.source_location();
        let place = Some((start.line, start.column.saturating_sub(1)));
        let (declarations, rules) = body(p, true);
        Ok(Item::Rule(Rule::Style(StyleRule { selectors, place, style: Rc::new(DeclarationBlock { declarations }), rules })))
    }
}

impl<'i> AtRuleParser<'i> for BodyParser {
    type Prelude = Prelude;
    type AtRule = Item;
    type Error = ();

    fn parse_prelude(&mut self, name: CowRcStr<'i>, p: &mut Parser<'i>) -> Result<Prelude, Err> {
        Ok(match &*name.to_ascii_lowercase() {
            "starting-style" => Prelude::StartingStyle,
            "media" => Prelude::Media(MediaQueryList::parse_from(p)),
            "supports" => {
                p.skip_whitespace();
                let start = p.position();
                let matches = supports_condition(p)?;
                Prelude::Supports(squeeze(p.slice_from(start)).as_str().into(), matches)
            }
            "container" => {
                p.skip_whitespace();
                let start = p.position();
                let name = p.try_parse(|p| {
                    let name = custom_ident(p)?;
                    if matches!(&*name, "not" | "and" | "or" | "none") { bad() } else { Ok(name) }
                });
                let condition = condition(p)?;
                Prelude::Container(ContainerCondition { name: name.ok(), text: squeeze(p.slice_from(start)).as_str().into(), condition })
            }
            "layer" => {
                let mut names = Vec::new();
                if !p.is_exhausted() {
                    names = p.parse_comma_separated(layer_name)?;
                }
                Prelude::Layer(names)
            }
            "import" if !self.nested => Prelude::Import(import(p)?),
            "font-face" => Prelude::FontFace,
            "keyframes" | "-webkit-keyframes" | "-moz-keyframes" => Prelude::Keyframes(match p.try_parse(|p| p.expect_string_cloned()) {
                Ok(s) => (&*s).into(),
                Err(_) => custom_ident(p)?,
            }),
            "property" => {
                let name = p.expect_ident()?;
                if !name.starts_with("--") {
                    return bad();
                }
                Prelude::Property((&**name).into())
            }
            other => {
                let other = format!("@{other} {}", rest(p));
                Prelude::Other(other.trim().to_owned())
            }
        })
    }

    fn rule_without_block(&mut self, prelude: Prelude, _: &ParserState) -> Result<Item, ()> {
        match prelude {
            Prelude::Layer(names) if !names.is_empty() => Ok(Item::Rule(Rule::LayerOrder(names))),
            Prelude::Import(i) => Ok(Item::Rule(Rule::Import(i))),
            Prelude::Other(s) => Ok(Item::Rule(Rule::Other(format!("{s};").as_str().into()))),
            _ => Err(()),
        }
    }

    fn parse_block(&mut self, prelude: Prelude, _: &ParserState, p: &mut Parser<'i>) -> Result<Item, Err> {
        let nested = self.nested;
        Ok(Item::Rule(match prelude {
            Prelude::StartingStyle => Rule::StartingStyle(group(p, nested)),
            Prelude::Media(query) => Rule::Media { query, rules: group(p, nested) },
            Prelude::Supports(condition, matches) => Rule::Supports { condition, matches, rules: group(p, nested) },
            Prelude::Container(c) => Rule::Container { condition: Rc::new(c), rules: group(p, nested) },
            Prelude::Layer(names) => {
                if names.len() > 1 {
                    return bad();
                }
                Rule::Layer { name: names.into_iter().next().unwrap_or_else(|| "".into()), rules: group(p, nested) }
            }
            Prelude::Import(_) => return bad(),
            Prelude::FontFace => Rule::FontFace(Rc::new(font_face(p)?)),
            Prelude::Keyframes(name) => {
                let rules = RuleBodyParser::new(p, &mut KeyframeParser).flatten().collect();
                Rule::Keyframes(Rc::new(Keyframes { name, rules }))
            }
            Prelude::Property(name) => {
                let d = descriptors(p);
                let get = |n: &str| d.iter().find(|(k, _)| k == n).map(|(_, v)| v.as_str());
                let syntax = parse_all(get("syntax").ok_or_else(ParseError::unexpected_token)?, |p| Ok(p.expect_string()?.to_string()))?;
                let inherits = get("inherits").ok_or_else(ParseError::unexpected_token)?.eq_ignore_ascii_case("true");
                let initial: Option<Str> = get("initial-value").map(Into::into);
                if initial.is_none() && syntax.trim() != "*" {
                    return bad();
                }
                Rule::Property(Rc::new(PropertyRule { name, syntax: syntax.as_str().into(), inherits, initial }))
            }
            Prelude::Other(s) => {
                let start = p.state();
                let text: Str = format!("{s} {{ {} }}", squeeze(rest(p))).as_str().into();
                let first = s.split_ascii_whitespace().collect::<String>().eq_ignore_ascii_case("@page:first");
                if first || s == "@page" {
                    p.reset(&start);
                    let mut page = page(p, text);
                    if first {
                        // Paper of another size for one page is not supported.
                        page = PageRule { first: page.margins, text: page.text, ..Default::default() };
                    }
                    Rule::Page(Rc::new(page))
                } else {
                    Rule::Other(text)
                }
            }
        }))
    }
}

impl RuleBodyItemParser<'_, Item, ()> for BodyParser {
    fn parse_declarations(&self) -> bool {
        self.nested || self.declarations_only
    }
    fn parse_qualified(&self) -> bool {
        !self.declarations_only
    }
}

struct KeyframeParser;

impl<'i> QualifiedRuleParser<'i> for KeyframeParser {
    type Prelude = Vec<f32>;
    type QualifiedRule = Rule;
    type Error = ();
    fn parse_prelude(&mut self, p: &mut Parser<'i>) -> Result<Vec<f32>, Err> {
        p.parse_comma_separated(|p| match p.next()? {
            Token::Percentage { unit_value, .. } if (0.0..=1.0).contains(unit_value) => Ok(*unit_value),
            Token::Ident(s) if s.eq_ignore_ascii_case("from") => Ok(0.0),
            Token::Ident(s) if s.eq_ignore_ascii_case("to") => Ok(1.0),
            _ => bad(),
        })
    }
    fn parse_block(&mut self, offsets: Vec<f32>, _: &ParserState, p: &mut Parser<'i>) -> Result<Rule, Err> {
        let (mut declarations, _) = body(p, true);
        // Important declarations are invalid in keyframes.
        declarations.retain(|d| !d.important);
        Ok(Rule::Keyframe(Keyframe { offsets, style: Rc::new(DeclarationBlock { declarations }) }))
    }
}
impl AtRuleParser<'_> for KeyframeParser {
    type Prelude = ();
    type AtRule = Rule;
    type Error = ();
}
impl DeclarationParser<'_> for KeyframeParser {
    type Declaration = Rule;
    type Error = ();
}
impl RuleBodyItemParser<'_, Rule, ()> for KeyframeParser {
    fn parse_declarations(&self) -> bool {
        false
    }
    fn parse_qualified(&self) -> bool {
        true
    }
}

/// Raw `name: value` descriptors.
struct DescriptorParser;

impl<'i> DeclarationParser<'i> for DescriptorParser {
    type Declaration = (String, String);
    type Error = ();
    fn parse_value(&mut self, name: CowRcStr<'i>, p: &mut Parser<'i>, _: &ParserState) -> Result<(String, String), Err> {
        Ok((name.to_ascii_lowercase(), squeeze(rest(p))))
    }
}
impl AtRuleParser<'_> for DescriptorParser {
    type Prelude = ();
    type AtRule = (String, String);
    type Error = ();
}
impl QualifiedRuleParser<'_> for DescriptorParser {
    type Prelude = ();
    type QualifiedRule = (String, String);
    type Error = ();
}
impl RuleBodyItemParser<'_, (String, String), ()> for DescriptorParser {
    fn parse_declarations(&self) -> bool {
        true
    }
    fn parse_qualified(&self) -> bool {
        false
    }
}

fn descriptors(p: &mut Parser) -> Vec<(String, String)> {
    RuleBodyParser::new(p, &mut DescriptorParser).flatten().collect()
}

fn layer_name(p: &mut Parser) -> Res<Str> {
    let mut name = p.expect_ident()?.to_string();
    while p.try_parse(|p| p.expect_delim('.')).is_ok() {
        name.push('.');
        name.push_str(p.expect_ident()?);
    }
    Ok(name.as_str().into())
}

fn import(p: &mut Parser) -> Res<ImportRule> {
    let url: Str = (&*p.expect_url_or_string()?).into();
    let mut layer = None;
    if p.try_parse(|p| p.expect_ident_matching("layer")).is_ok() {
        layer = Some("".into());
    } else if p.try_parse(|p| p.expect_function_matching("layer")).is_ok() {
        layer = Some(p.parse_nested_block(layer_name)?);
    }
    let mut supported = true;
    if p.try_parse(|p| p.expect_function_matching("supports")).is_ok() {
        supported = p.parse_nested_block(|p| p.try_parse(supports_declaration).or_else(|_| supports_condition(p)))?;
    }
    Ok(ImportRule { url, media: MediaQueryList::parse_from(p), layer, supported, sheet: None })
}

fn supports_condition(p: &mut Parser) -> Res<bool> {
    if p.try_parse(|p| p.expect_ident_matching("not")).is_ok() {
        return supports_in_parens(p).map(|b| !b);
    }
    let mut value = supports_in_parens(p)?;
    while let Ok(and) = p.try_parse(|p| -> Res<bool> {
        let op = p.expect_ident()?;
        if op.eq_ignore_ascii_case("and") {
            Ok(true)
        } else if op.eq_ignore_ascii_case("or") {
            Ok(false)
        } else {
            bad()
        }
    }) {
        let next = supports_in_parens(p)?;
        value = if and { value && next } else { value || next };
    }
    Ok(value)
}

fn supports_in_parens(p: &mut Parser) -> Res<bool> {
    match p.next()?.clone() {
        Token::ParenthesisBlock => p.parse_nested_block(|p| {
            let r = p.try_parse(supports_declaration).or_else(|_| p.try_parse(supports_condition));
            while p.next().is_ok() {}
            Ok(r.unwrap_or(false))
        }),
        Token::Function(f) if f.eq_ignore_ascii_case("selector") => p.parse_nested_block(|p| {
            let ok = selectors::parser::Selector::parse(&SelectorParser { forgiving: false }, p).is_ok() && p.is_exhausted();
            while p.next().is_ok() {}
            Ok(ok)
        }),
        Token::Function(f) => p.parse_nested_block(|p| {
            let word = rest(p).to_ascii_lowercase();
            Ok(match &*f.to_ascii_lowercase() {
                "font-format" => matches!(&*word, "opentype" | "truetype" | "collection" | "woff" | "woff2"),
                "font-tech" => matches!(&*word, "features-opentype" | "variations" | "color-colrv0" | "color-colrv1" | "color-sbix" | "color-cbdt"),
                _ => false,
            })
        }),
        _ => bad(),
    }
}

fn supports_declaration(p: &mut Parser) -> Res<bool> {
    let name = p.expect_ident_cloned()?;
    p.expect_colon()?;
    let value = rest(p);
    let value = value.strip_suffix("!important").unwrap_or(value);
    Ok(supports(&name, value))
}

fn page(p: &mut Parser, text: Str) -> PageRule {
    let mut page = PageRule { text, ..Default::default() };
    let cx = Cx::new(Env::default());
    for (name, css) in &descriptors(p) {
        let css = css.trim_end().strip_suffix("!important").unwrap_or(css);
        let margin = |css| parse_all(css, |p| length(p, &cx)).ok().filter(|v| *v >= 0.0);
        match name.as_str() {
            "size" => {
                if let Ok((size, landscape)) = parse_all(css, |p| page_size(p, &cx)) {
                    (page.size, page.landscape) = (size, landscape);
                }
            }
            "margin" => {
                let all: Option<Vec<f32>> = css.split_ascii_whitespace().map(margin).collect();
                if let Some(v @ ([_] | [_, _] | [_, _, _] | [_, _, _, _])) = all.as_deref() {
                    let right = *v.get(1).unwrap_or(&v[0]);
                    page.margins = [v[0], right, *v.get(2).unwrap_or(&v[0]), *v.get(3).unwrap_or(&right)].map(Some);
                }
            }
            _ => {
                if let Some(i) = ["margin-top", "margin-right", "margin-bottom", "margin-left"].iter().position(|n| n == name) {
                    page.margins[i] = margin(css).or(page.margins[i]);
                }
            }
        }
    }
    page
}

/// As in `PageRule`.
type PageSize = (Option<(f32, f32)>, Option<bool>);

/// `auto`, one or two lengths, or the name of a paper and which way round it is.
fn page_size(p: &mut Parser, cx: &Cx) -> Res<PageSize> {
    if let Ok(w) = p.try_parse(|p| length(p, cx)) {
        let h = if p.is_exhausted() { w } else { length(p, cx)? };
        return if w > 0.0 && h > 0.0 { Ok((Some((w, h)), None)) } else { bad() };
    }
    let (mut size, mut landscape, mut auto) = (None, None, false);
    while !p.is_exhausted() {
        let word = p.expect_ident()?.to_ascii_lowercase();
        let mm = |w: f32, h: f32| Some((w * 96.0 / 25.4, h * 96.0 / 25.4));
        let named = match word.as_str() {
            "a3" => mm(297.0, 420.0),
            "a4" => mm(210.0, 297.0),
            "a5" => mm(148.0, 210.0),
            "b4" => mm(250.0, 353.0),
            "b5" => mm(176.0, 250.0),
            "jis-b4" => mm(257.0, 364.0),
            "jis-b5" => mm(182.0, 257.0),
            "letter" => Some((816.0, 1056.0)),
            "legal" => Some((816.0, 1344.0)),
            "ledger" => Some((1056.0, 1632.0)),
            _ => None,
        };
        match word.as_str() {
            "auto" if size.is_none() && landscape.is_none() && !auto => auto = true,
            "landscape" | "portrait" if landscape.is_none() && !auto => landscape = Some(word == "landscape"),
            _ if named.is_some() && size.is_none() && !auto => size = named,
            _ => return bad(),
        }
    }
    Ok(match (size, landscape) {
        (Some((w, h)), Some(true)) => (Some((h, w)), None),
        (Some(size), _) => (Some(size), None),
        other => other,
    })
}

fn font_face(p: &mut Parser) -> Res<FontFace> {
    let descriptors = descriptors(p);
    let mut face = FontFace { weight: (400.0, 400.0), stretch: (1.0, 1.0), ..Default::default() };
    let cx = Cx::new(Env::default());
    let range = |id: LonghandId, css: &str, get: fn(&Value) -> Option<f32>| {
        parse_all(css, |p| {
            if p.try_parse(|p| p.expect_ident_matching("auto")).is_ok() {
                return bad();
            }
            let one = |p: &mut Parser| id.parse(p, &cx).and_then(|v| get(&v).ok_or_else(ParseError::unexpected_token));
            let a = one(p)?;
            let b = p.try_parse(one).unwrap_or(a);
            Ok((a.min(b), a.max(b)))
        })
        .ok()
    };
    for (name, css) in &descriptors {
        match name.as_str() {
            "font-family" => face.family = parse_all(css, family_name).map_err(|_| ParseError::<()>::unexpected_token())?,
            "src" => {
                face.sources = Parser::new(css).parse_comma_separated_ignoring_errors(font_source);
            }
            "font-weight" => {
                let get = |v: &Value| if let Value::FontWeight(w) = v { Some(*w) } else { None };
                face.weight = range(LonghandId::FontWeight, css, get).unwrap_or(face.weight);
            }
            "font-stretch" | "font-width" => {
                let get = |v: &Value| if let Value::FontStretch(w) = v { Some(*w) } else { None };
                face.stretch = range(LonghandId::FontStretch, css, get).unwrap_or(face.stretch);
            }
            "font-style" => face.style = parse_all(css, |p| crate::values::FontStyle::parse(p, &cx)).unwrap_or_default(),
            "unicode-range" => {
                let one = |p: &mut Parser| Ok(cssparser::UnicodeRange::parse(p).map(|r| (r.start, r.end))?);
                face.unicode_range = parse_all(css, |p| p.parse_comma_separated(one)).unwrap_or_default();
            }
            _ => {}
        }
    }
    face.descriptors = descriptors;
    if face.family.is_empty() || face.sources.is_empty() { bad() } else { Ok(face) }
}

fn family_name(p: &mut Parser) -> Res<Str> {
    if let Ok(s) = p.try_parse(|p| p.expect_string_cloned()) {
        return Ok((&*s).into());
    }
    let mut words = vec![p.expect_ident()?.to_string()];
    while let Ok(w) = p.try_parse(|p| p.expect_ident_cloned()) {
        words.push(w.to_string());
    }
    Ok(words.join(" ").as_str().into())
}

fn font_source(p: &mut Parser) -> Res<FontSource> {
    if p.try_parse(|p| p.expect_function_matching("local")).is_ok() {
        return p.parse_nested_block(family_name).map(FontSource::Local);
    }
    let url = (&*p.expect_url()?).into();
    let mut format = None;
    if p.try_parse(|p| p.expect_function_matching("format")).is_ok() {
        format = Some(p.parse_nested_block(|p| Res::Ok(p.expect_ident_or_string()?.to_ascii_lowercase().as_str().into()))?);
    }
    if p.try_parse(|p| p.expect_function_matching("tech")).is_ok() {
        p.parse_nested_block(|p| {
            while p.next().is_ok() {}
            Res::Ok(())
        })?;
    }
    Ok(FontSource::Url { url, format })
}

// ---------------------------------------------------------------------------------------------
// URLs

/// Resolve `url` against `base`. Handles absolute URLs, `//host`, `/path`, `?query`, `#hash`
/// and relative paths; bases without a scheme are treated as file paths.
pub fn join_url(base: &str, url: &str) -> String {
    let scheme_end = |s: &str| s.find(':').filter(|&i| i > 1 && s[..i].bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')));
    if url.is_empty() || url.starts_with('#') || scheme_end(url).is_some() {
        return url.to_owned();
    }
    let scheme = scheme_end(base).map_or("", |i| &base[..=i]);
    let after = &base[scheme.len()..];
    if url.starts_with("//") {
        return format!("{scheme}{url}");
    }
    let host_len = if let Some(h) = after.strip_prefix("//") { 2 + h.find('/').unwrap_or(h.len()) } else { 0 };
    let (host, path) = after.split_at(host_len);
    let path = path.split(['?', '#']).next().unwrap_or("");
    let end = url.find(['?', '#']).unwrap_or(url.len());
    let (target, suffix) = url.split_at(end);
    let joined = match target {
        "" => path.to_owned(),
        t if t.starts_with('/') => t.to_owned(),
        t => format!("{}{t}", &path[..path.rfind('/').map_or(0, |i| i + 1)]),
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in joined.split('/') {
        match part {
            "." => {}
            ".." if parts.last().is_some_and(|p| !p.is_empty() && *p != "..") => {
                parts.pop();
            }
            ".." if joined.starts_with('/') => {}
            p => parts.push(p),
        }
    }
    let mut path = parts.join("/");
    if !host.is_empty() && !path.starts_with('/') {
        path.insert(0, '/');
    }
    format!("{scheme}{host}{path}{suffix}")
}

/// Rewrite relative `url(...)` tokens to absolute ones.
pub(crate) fn absolutize(css: &str, base: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(i) = rest.as_bytes().windows(4).position(|w| w.eq_ignore_ascii_case(b"url(")) {
        let (before, token) = rest.split_at(i);
        out.push_str(before);
        let mut p = Parser::new(token);
        match p.expect_url() {
            Ok(url) => {
                crate::css::write_url(&mut out, &join_url(base, &url));
                rest = &token[p.slice_from(Parser::new(token).position()).len()..];
            }
            Err(_) => {
                out.push_str(&token[..4]);
                rest = &token[4..];
            }
        }
    }
    out.push_str(rest);
    out
}

// ---------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn block(css: &str) -> DeclarationBlock {
        DeclarationBlock::parse(css)
    }

    #[test]
    fn variable_fallback_syntax() {
        for name in ["--a", "color"] {
            assert!(!supports(name, "var(--x, !)"));
            assert!(!supports(name, "var(--x, var(--y, ;))"));
            assert!(supports(name, "var(--x, [;])"));
            assert!(supports(name, "var(--x,)"));
        }
    }

    #[test]
    fn specified_values_round_trip() {
        let mut wrong = Vec::new();
        for css in [
            "color: red;",
            "width: calc(100% - 2rem);",
            "margin: 1px 2em;",
            "margin: 1px !important;",
            "margin-top: 1px;",
            "border: 1px solid red;",
            "border-radius: 4px 8px / 2px;",
            "background: red;",
            "background: url(\"a.png\") 50% 50% / cover no-repeat;",
            "flex: 1 1 0%;",
            "font: italic bold 12px / 1.5 Arial, sans-serif;",
            "transition: opacity 0.2s, transform 0.3s ease-in 0.1s;",
            "animation: 1s linear infinite spin;",
            "grid-area: header;",
            "grid-template: \"a b\" 20px \"c c\" / 1fr 2fr;",
            "--x: { a: b };",
            "color: var(--x, blue);",
            "padding: var(--p);",
            "overflow: hidden;",
            "inset: 0px;",
            "gap: 1rem;",
            "place-items: center;",
            "white-space: pre-wrap;",
            "text-decoration: underline;",
            "display: flex; color: inherit;",
        ] {
            let got = block(css).css_text();
            if got != css {
                wrong.push((got, css));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn style_api() {
        let mut b = block("margin: 1px 2px; COLOR: Blue; bogus: 1; width: -5px");
        assert_eq!(b.css_text(), "margin: 1px 2px; color: blue;");
        assert_eq!(b.get("margin-left"), "2px");
        assert_eq!(b.get("margin"), "1px 2px");
        assert!(b.set("margin-left", "3px", false));
        assert_eq!(b.get("margin"), "1px 2px 1px 3px");
        assert!(!b.set("color", "nope", false));
        assert!(!b.set("color", "blue", false), "no change");
        assert!(b.remove("margin-top"));
        assert_eq!(b.get("margin"), "");
        assert_eq!(b.css_text(), "margin-right: 2px; margin-bottom: 1px; margin-left: 3px; color: blue;");
        b.set("background-color", "#FFF", true);
        assert_eq!((b.get("background-color").as_str(), b.is_important("background-color")), ("rgb(255, 255, 255)", true));
    }

    #[test]
    fn shorthand_expansion() {
        let mut wrong = Vec::new();
        let mut check = |css: &str, name: &str, want: &str| {
            let got = block(css).get(name);
            if got != want {
                wrong.push((css.to_owned(), name.to_owned(), got));
            }
        };
        check("flex: 1", "flex-basis", "0%");
        check("flex: 0 0 200px", "flex-basis", "200px");
        check("flex: auto", "flex-grow", "1");
        check("background: linear-gradient(red, blue), #000", "background-color", "rgb(0, 0, 0)");
        check("background: linear-gradient(red, blue), #000", "background-image", "linear-gradient(red, blue), none");
        check("background: center / 50% url(x) fixed", "background-size", "50%");
        check("background-position: right 10px bottom 20px", "background-position-x", "calc(100% - 10px)");
        check("background-position: top", "background-position-x", "center");
        check("list-style: none", "list-style-type", "none");
        check("font: 14px/20px system-ui", "line-height", "20px");
        check("font: 14px/20px system-ui", "font-weight", "400");
        check("transition: all .2s ease", "transition-duration", "0.2s");
        check("transition: .15s cubic-bezier(.4,0,.2,1) color", "transition-property", "color");
        check("animation: spin 1s linear infinite", "animation-name", "spin");
        check("grid-row: span 2 / -1", "grid-row-end", "-1");
        check("grid-column: main", "grid-column-end", "main");
        check("border-inline: 1px solid", "border-inline-end-style", "solid");
        check("inset-inline: 0 auto", "inset-inline-end", "auto");
        check("grid: auto-flow dense / 1fr 1fr", "grid-auto-flow", "dense");
        check("columns: 3 200px", "column-count", "3");
        check("mask: url(m.svg) center / contain no-repeat", "mask-size", "contain");
        check("-webkit-mask-image: none", "mask-image", "none");
        check("text-decoration: underline dotted red 2px", "text-decoration-thickness", "2px");
        check("border-image: linear-gradient(red, blue) 1 / 2px stretch", "border-image-width", "2px");
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn rules_and_nesting() {
        let css = "@import 'x.css' layer(base) screen; @layer a, b.c; .a { color: red; &:hover { color: blue } .b & { margin: 0 } @media (width > 1px) { color: green } padding: 0 }
            @media print { p { color: red } } @font-face { font-family: 'My Font'; src: local(X), url(f.woff2) format('woff2'); font-weight: 100 900 }
            @keyframes k { from { opacity: 0 } 50%, to { opacity: 1 } } @supports (display: grid) and (not (display: foo)) { i { color: red } }
            @container side (min-width: 10px) { b { color: red } } @property --x { syntax: '<length>'; inherits: false; initial-value: 0px } broken { color: red";
        let s = StyleSheet::parse(css, Origin::Author);
        let kinds: Vec<_> = s.rules.iter().map(|r| r.css_text().split(' ').next().unwrap().to_owned()).collect();
        assert_eq!(kinds, ["@import", "@layer", ".a", "@media", "@font-face", "@keyframes", "@supports", "@container", "@property", "broken"]);
        let Rule::Style(a) = &s.rules[2] else { panic!() };
        assert_eq!(a.rules.len(), 4, "{}", s.rules[2].css_text());
        assert_eq!(a.rules[3].css_text(), "& { padding: 0px; }");
        assert_eq!(s.rule(&[2, 2, 0]).unwrap().css_text(), "& { color: green; }");
        assert!(matches!(&s.rules[6], Rule::Supports { matches: true, .. }));
        let Rule::FontFace(f) = &s.rules[4] else { panic!() };
        assert_eq!((&*f.family, f.weight, f.sources.len()), ("My Font", (100.0, 900.0), 2));
        let Rule::Keyframes(k) = &s.rules[5] else { panic!() };
        assert_eq!(k.frames().nth(1).unwrap().offsets, [0.5, 1.0]);
    }

    #[test]
    fn pages() {
        let page = |css: &str| {
            let s = StyleSheet::parse(css, Origin::Author);
            let Rule::Page(p) = &s.rules[0] else { panic!("{css}") };
            assert_eq!(p.text.split(' ').next(), Some("@page"));
            (**p).clone()
        };
        let p = page("@page { size: 100px 2in; margin: 1cm 10px !important; margin-left: 0; @top-left { content: 'x' } }");
        assert_eq!((p.size, p.margins.map(|m| m.unwrap().round())), (Some((100.0, 192.0)), [38.0, 10.0, 38.0, 0.0]));
        assert_eq!(page("@page{size:letter landscape}").paper((1.0, 2.0)), (1056.0, 816.0));
        assert_eq!(page("@page { size: landscape }").paper((1.0, 2.0)), (2.0, 1.0));
        assert_eq!(page("@page { size: auto a4; margin-top: -1px }").paper((1.0, 2.0)), (1.0, 2.0));
        let p = page("@page :first { margin: 0 1px }");
        assert_eq!((p.margins, p.first), ([None; 4], [0.0, 1.0, 0.0, 1.0].map(Some)));
        assert!(matches!(StyleSheet::parse("@page :left { margin: 0 }", Origin::Author).rules[0], Rule::Other(_)));
    }

    #[test]
    fn cssom_edits() {
        let mut s = StyleSheet::parse(".a { color: red } @media screen { }", Origin::Author);
        assert_eq!(s.insert_rule(&[], 1, ".b { color: blue }"), Ok(1));
        assert_eq!(s.insert_rule(&[2], 0, "p { margin: 0 }"), Ok(0));
        assert_eq!(s.insert_rule(&[], 9, "p {}"), Err(RuleError::Index));
        assert_eq!(s.insert_rule(&[], 0, "p { "), Ok(0));
        assert_eq!(s.insert_rule(&[], 0, "%%"), Err(RuleError::Syntax));
        s.delete_rule(&[], 0).unwrap();
        s.rule_style_mut(&[0]).unwrap().set("color", "green", false);
        assert_eq!(s.rules[0].css_text(), ".a { color: green; }");
        assert_eq!(s.rules[2].css_text(), "@media screen {\n  p { margin: 0px; }\n}");
    }

    #[test]
    fn urls() {
        for (base, url, want) in [
            ("https://x.org/a/b.css", "c.png", "https://x.org/a/c.png"),
            ("https://x.org/a/b.css", "../c.png?q", "https://x.org/c.png?q"),
            ("https://x.org", "/c.png", "https://x.org/c.png"),
            ("file:///home/app/css/b.css", "../img/./c.png", "file:///home/app/img/c.png"),
            ("/app/css/b.css", "data:image/png,x", "data:image/png,x"),
            ("css/b.css", "../../c.png", "../c.png"),
        ] {
            assert_eq!(join_url(base, url), want);
        }
        let s = StyleSheet::parse_from("a { background: URL( 'x.png' ) } b { mask: url(y.svg) }", "app://main/css/a.css", Origin::Author);
        assert!(s.rules[0].css_text().contains("url(\"app://main/css/x.png\")"), "{}", s.rules[0].css_text());
        assert!(s.rules[1].css_text().contains("app://main/css/y.svg"));
    }
}
