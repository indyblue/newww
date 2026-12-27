//! Selectors: our `SelectorImpl`, matching against the tree, and the query API.

use crate::engine::PseudoElement;
use crate::tree::{Atom, Document, Element, ElementState, NodeId, NodeKind, QuirksMode};
use cssparser::{ParseError, Parser, ToCss};
use html5ever::{Namespace, local_name};
use precomputed_hash::PrecomputedHash;
use selectors::attr::{AttrSelectorOperation, CaseSensitivity, NamespaceConstraint};
use selectors::bloom::{BLOOM_HASH_MASK, BloomFilter};
use selectors::context::{MatchingContext, MatchingForInvalidation, MatchingMode, NeedsSelectorFlags, SelectorCaches};
use selectors::matching::{ElementSelectorFlags, matches_selector_list};
use selectors::parser::{ParseRelative, SelectorParseErrorKind};
use selectors::{OpaqueElement, SelectorImpl};
use std::fmt::{self, Write};

/// Marker type selecting our string and pseudo types for the `selectors` crate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Impl;

pub type SelectorList = selectors::SelectorList<Impl>;
pub type Selector = selectors::parser::Selector<Impl>;

/// An identifier: id, class, tag or attribute name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Ident(pub Atom);

impl From<&str> for Ident {
    fn from(s: &str) -> Self {
        Self(Atom::from(s))
    }
}
impl PrecomputedHash for Ident {
    fn precomputed_hash(&self) -> u32 {
        self.0.precomputed_hash()
    }
}
impl ToCss for Ident {
    fn to_css<W: Write>(&self, dest: &mut W) -> fmt::Result {
        cssparser::serialize_identifier(&self.0, dest)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttrValue(Box<str>);

impl From<&str> for AttrValue {
    fn from(s: &str) -> Self {
        Self(s.into())
    }
}
impl AsRef<str> for AttrValue {
    fn as_ref(&self) -> &str {
        &self.0
    }
}
impl ToCss for AttrValue {
    fn to_css<W: Write>(&self, dest: &mut W) -> fmt::Result {
        cssparser::serialize_string(&self.0, dest)
    }
}

impl SelectorImpl for Impl {
    type ExtraMatchingData<'a> = ();
    type AttrValue = AttrValue;
    type Identifier = Ident;
    type LocalName = Ident;
    type NamespaceUrl = Namespace;
    type NamespacePrefix = Ident;
    type BorrowedNamespaceUrl = Namespace;
    type BorrowedLocalName = Ident;
    type NonTSPseudoClass = PseudoClass;
    type PseudoElement = PseudoElement;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PseudoClass {
    /// Any of these state bits.
    State(&'static str, ElementState),
    Enabled,
    Disabled,
    Default,
    Required,
    Optional,
    ReadOnly,
    ReadWrite,
    PlaceholderShown,
    Link,
    AnyLink,
    Valid,
    Invalid,
    InRange,
    OutOfRange,
    Indeterminate,
    Open,
    Defined,
    Lang(Vec<String>),
    /// `:state()` of a custom element.
    Custom(Atom),
    /// `None` for names that match nothing.
    Dir(Option<bool>, Atom),
    /// The levels, all if there are none.
    Heading(Vec<i32>),
    /// Scrollbar part states that apply to both orientations.
    Always(&'static str),
    /// Valid syntax that never matches here.
    Never(&'static str),
}

const SIMPLE: &[(&str, PseudoClass)] = &[
    ("hover", PseudoClass::State("hover", ElementState::HOVER)),
    ("active", PseudoClass::State("active", ElementState::ACTIVE)),
    ("focus", PseudoClass::State("focus", ElementState::FOCUS)),
    ("focus-within", PseudoClass::State("focus-within", ElementState::FOCUS_WITHIN)),
    ("focus-visible", PseudoClass::State("focus-visible", ElementState::FOCUS_VISIBLE)),
    ("checked", PseudoClass::State("checked", ElementState::CHECKED)),
    ("indeterminate", PseudoClass::Indeterminate),
    ("target", PseudoClass::State("target", ElementState::TARGET)),
    ("visited", PseudoClass::State("visited", ElementState::VISITED)),
    ("fullscreen", PseudoClass::State("fullscreen", ElementState::FULLSCREEN)),
    ("-webkit-full-screen", PseudoClass::State("-webkit-full-screen", ElementState::FULLSCREEN)),
    ("modal", PseudoClass::State("modal", ElementState::MODAL)),
    ("popover-open", PseudoClass::State("popover-open", ElementState::POPOVER_OPEN)),
    ("user-invalid", PseudoClass::State("user-invalid", ElementState::USER_INVALID)),
    ("enabled", PseudoClass::Enabled),
    ("disabled", PseudoClass::Disabled),
    ("default", PseudoClass::Default),
    ("required", PseudoClass::Required),
    ("optional", PseudoClass::Optional),
    ("read-only", PseudoClass::ReadOnly),
    ("read-write", PseudoClass::ReadWrite),
    ("placeholder-shown", PseudoClass::PlaceholderShown),
    ("link", PseudoClass::Link),
    ("any-link", PseudoClass::AnyLink),
    ("-webkit-any-link", PseudoClass::AnyLink),
    ("valid", PseudoClass::Valid),
    ("in-range", PseudoClass::InRange),
    ("out-of-range", PseudoClass::OutOfRange),
    ("invalid", PseudoClass::Invalid),
    ("open", PseudoClass::Open),
    ("heading", PseudoClass::Heading(vec![])),
    ("defined", PseudoClass::Defined),
    ("vertical", PseudoClass::Always("vertical")),
    ("horizontal", PseudoClass::Always("horizontal")),
    ("start", PseudoClass::Always("start")),
    ("end", PseudoClass::Always("end")),
    ("increment", PseudoClass::Always("increment")),
    ("decrement", PseudoClass::Always("decrement")),
    ("single-button", PseudoClass::Always("single-button")),
    ("double-button", PseudoClass::Never("double-button")),
    ("no-button", PseudoClass::Never("no-button")),
    ("corner-present", PseudoClass::Never("corner-present")),
    ("window-inactive", PseudoClass::Never("window-inactive")),
    ("user-valid", PseudoClass::Never("user-valid")),
    ("autofill", PseudoClass::Never("autofill")),
    ("-webkit-autofill", PseudoClass::Never("-webkit-autofill")),
    ("picture-in-picture", PseudoClass::Never("picture-in-picture")),
    ("target-within", PseudoClass::Never("target-within")),
    ("local-link", PseudoClass::Never("local-link")),
    ("playing", PseudoClass::Never("playing")),
    ("paused", PseudoClass::Never("paused")),
    ("active-view-transition", PseudoClass::Never("active-view-transition")),
    ("popover-closed", PseudoClass::Never("popover-closed")),
];

impl selectors::parser::NonTSPseudoClass for PseudoClass {
    fn is_active_or_hover(&self) -> bool {
        matches!(self, Self::State(_, s) if s.intersects(ElementState::ACTIVE | ElementState::HOVER))
    }
    fn is_user_action_state(&self) -> bool {
        use ElementState as S;
        matches!(self, Self::State(_, s) if s.intersects(S::ACTIVE | S::HOVER | S::FOCUS | S::FOCUS_VISIBLE | S::FOCUS_WITHIN))
    }
}

impl ToCss for PseudoClass {
    fn to_css<W: Write>(&self, dest: &mut W) -> fmt::Result {
        match self {
            Self::State(name, _) | Self::Always(name) | Self::Never(name) => write!(dest, ":{name}"),
            Self::Lang(l) => write!(dest, ":lang({})", l.join(", ")),
            Self::Custom(n) => write!(dest, ":state({n})"),
            Self::Dir(_, name) => write!(dest, ":dir({name})"),
            Self::Heading(levels) if !levels.is_empty() => {
                write!(dest, ":heading({})", levels.iter().map(i32::to_string).collect::<Vec<_>>().join(", "))
            }
            other => write!(dest, ":{}", SIMPLE.iter().find(|(_, p)| p == other).unwrap().0),
        }
    }
}

const PSEUDO_ELEMENTS: &[(&str, PseudoElement)] = &[
    ("before", PseudoElement::Before),
    ("after", PseudoElement::After),
    ("placeholder", PseudoElement::Placeholder),
    ("-webkit-input-placeholder", PseudoElement::Placeholder),
    ("selection", PseudoElement::Selection),
    ("marker", PseudoElement::Marker),
    ("backdrop", PseudoElement::Backdrop),
    ("first-letter", PseudoElement::FirstLetter),
    ("first-line", PseudoElement::FirstLine),
    ("file-selector-button", PseudoElement::FileSelectorButton),
    ("-webkit-file-upload-button", PseudoElement::FileSelectorButton),
    ("-webkit-scrollbar", PseudoElement::Scrollbar),
    ("-webkit-scrollbar-track", PseudoElement::ScrollbarTrack),
    ("-webkit-scrollbar-thumb", PseudoElement::ScrollbarThumb),
    ("-webkit-scrollbar-button", PseudoElement::ScrollbarButton),
    ("-webkit-scrollbar-corner", PseudoElement::ScrollbarCorner),
    ("-webkit-slider-runnable-track", PseudoElement::SliderTrack),
    ("-webkit-slider-thumb", PseudoElement::SliderThumb),
    ("-webkit-progress-bar", PseudoElement::ProgressBar),
    ("-webkit-progress-value", PseudoElement::ProgressValue),
];

impl PseudoElement {
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.trim_start_matches(':');
        if let Some(name) = name.strip_prefix("highlight(").and_then(|n| n.strip_suffix(')')) {
            return Some(Self::highlight(name));
        }
        PSEUDO_ELEMENTS.iter().find(|(n, _)| name.eq_ignore_ascii_case(n)).map(|(_, p)| *p)
    }
    /// As in a selector.
    pub fn name(&self) -> String {
        self.to_css_string()
    }
}

impl selectors::parser::PseudoElement for PseudoElement {
    fn accepts_state_pseudo_classes(&self) -> bool {
        !matches!(self, Self::Before | Self::After)
    }
    fn is_before_or_after(&self) -> bool {
        matches!(self, Self::Before | Self::After)
    }
}

impl ToCss for PseudoElement {
    fn to_css<W: Write>(&self, dest: &mut W) -> fmt::Result {
        if let Self::Highlight(i) = self {
            dest.write_str("::highlight(")?;
            cssparser::serialize_identifier(&Self::highlight_name(*i), dest)?;
            return dest.write_char(')');
        }
        let name = PSEUDO_ELEMENTS.iter().find(|(_, p)| p == self).map_or("-webkit-unknown", |(n, _)| n);
        write!(dest, "::{name}")
    }
}

pub(crate) struct SelectorParser {
    /// `:is()` and `:where()` leave out what is invalid.
    pub forgiving: bool,
}

impl<'i> selectors::parser::Parser<'i> for SelectorParser {
    type Impl = Impl;
    type Error = SelectorParseErrorKind;

    fn parse_slotted(&self) -> bool {
        true
    }
    fn parse_part(&self) -> bool {
        true
    }
    fn parse_nth_child_of(&self) -> bool {
        true
    }
    fn parse_is_and_where(&self) -> bool {
        true
    }
    fn parse_has(&self) -> bool {
        true
    }
    fn parse_parent_selector(&self) -> bool {
        true
    }
    fn parse_host(&self) -> bool {
        true
    }
    fn allow_forgiving_selectors(&self) -> bool {
        self.forgiving
    }
    fn is_is_alias(&self, name: &str) -> bool {
        name.eq_ignore_ascii_case("-webkit-any") || name.eq_ignore_ascii_case("matches")
    }
    fn parse_non_ts_pseudo_class(&self, name: &str) -> Result<PseudoClass, ParseError<Self::Error>> {
        let found = SIMPLE.iter().find(|(n, _)| name.eq_ignore_ascii_case(n));
        found.map(|(_, p)| p.clone()).ok_or_else(|| ParseError::custom(SelectorParseErrorKind::UnsupportedPseudoClassOrElement))
    }
    fn parse_non_ts_functional_pseudo_class(&self, name: &str, p: &mut Parser<'i>, _: bool) -> Result<PseudoClass, ParseError<Self::Error>> {
        if name.eq_ignore_ascii_case("lang") {
            return p.parse_comma_separated(|p| Ok(p.expect_ident_or_string()?.to_string())).map(PseudoClass::Lang);
        }
        if name.eq_ignore_ascii_case("state") {
            return Ok(PseudoClass::Custom(Atom::from(&**p.expect_ident()?)));
        }
        if name.eq_ignore_ascii_case("dir") {
            let name = p.expect_ident()?;
            let rtl = name.eq_ignore_ascii_case("rtl");
            return Ok(PseudoClass::Dir((rtl || name.eq_ignore_ascii_case("ltr")).then_some(rtl), Atom::from(&**name)));
        }
        if name.eq_ignore_ascii_case("heading") {
            return p.parse_comma_separated(|p| Ok(p.expect_integer()?)).map(PseudoClass::Heading);
        }
        Err(ParseError::custom(SelectorParseErrorKind::UnsupportedPseudoClassOrElement))
    }
    fn parse_functional_pseudo_element(&self, name: &str, p: &mut Parser<'i>) -> Result<PseudoElement, ParseError<Self::Error>> {
        if name.eq_ignore_ascii_case("highlight") {
            return Ok(PseudoElement::highlight(p.expect_ident()?));
        }
        Err(ParseError::custom(SelectorParseErrorKind::UnsupportedPseudoClassOrElement))
    }
    fn parse_pseudo_element(&self, name: &str) -> Result<PseudoElement, ParseError<Self::Error>> {
        // Unknown `-webkit-` pseudo-elements are valid but match nothing, as in browsers.
        let unknown = name.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("-webkit-")).then_some(PseudoElement::Unknown);
        PseudoElement::from_name(name).or(unknown).ok_or_else(|| ParseError::custom(SelectorParseErrorKind::UnsupportedPseudoClassOrElement))
    }
}

/// Parse a selector list for a style rule. `nested` allows a leading combinator.
pub(crate) fn parse_list(p: &mut Parser, nested: bool) -> Result<SelectorList, ()> {
    let relative = if nested { ParseRelative::ForNesting } else { ParseRelative::No };
    let start = p.state();
    let parser = SelectorParser { forgiving: true };
    let parsed = SelectorList::parse(&parser, p, relative);
    if let Ok(list) = parsed {
        return Ok(list);
    }
    p.reset(&start);
    while p.next().is_ok() {}
    let css = p.slice_from(start.position());
    if !css.contains(TRANSITION) {
        return Err(());
    }
    Parser::new(&transition_parts(css)).parse_entirely(|p| SelectorList::parse(&parser, p, relative)).map_err(|_| ())
}

const TRANSITION: &str = "::view-transition";

/// The pseudo-elements of view transitions are elements in the page here: selects those instead.
fn transition_parts(css: &str) -> String {
    let mut out = String::new();
    let mut parts = css.split(TRANSITION);
    out.push_str(parts.next().unwrap_or_default());
    for part in parts {
        out.push(' ');
        let named = ["group", "image-pair", "old", "new"].iter().find_map(|kind| {
            let (arg, rest) = part.strip_prefix('-')?.strip_prefix(kind)?.strip_prefix('(')?.split_once(')')?;
            Some((kind, arg.trim(), rest))
        });
        match named {
            Some((kind, arg, rest)) => {
                let (name, classes) = arg.split_at(arg.find('.').unwrap_or(arg.len()));
                let _ = write!(out, "[nw-part={kind}]");
                if !matches!(name, "" | "*") {
                    let _ = write!(out, "[name={name}]");
                }
                out += classes;
                out += rest;
            }
            None if part.starts_with('-') => out += TRANSITION,
            None => {
                out += "nw-transition";
                out += part;
            }
        }
    }
    out
}
/// What `::view-transition…` stands for at the moment.
pub fn transition_part(doc: &Document, pseudo: &str) -> Option<NodeId> {
    let list = parse_selector(&transition_parts(pseudo)).ok()?;
    doc.query_selector(doc.root(), &list)
}

pub(crate) fn list_to_css(list: &SelectorList) -> String {
    let mut s = String::new();
    for (i, sel) in list.slice().iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        let _ = sel.to_css(&mut s);
    }
    s
}

// ---------------------------------------------------------------------------------------------
// Matching

/// A borrowed element for matching.
#[derive(Clone, Copy)]
pub(crate) struct El<'a> {
    pub doc: &'a Document,
    pub id: NodeId,
}

impl fmt::Debug for El<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<{}>{:?}", self.data().local_name(), self.id)
    }
}

impl<'a> El<'a> {
    pub fn new(doc: &'a Document, id: NodeId) -> Self {
        debug_assert!(doc.node(id).is_element());
        Self { doc, id }
    }
    pub fn data(&self) -> &'a Element {
        self.doc.element(self.id).unwrap()
    }
    fn wrap(&self, id: NodeId) -> Self {
        Self { doc: self.doc, id }
    }

    /// Hashes for the ancestor bloom filter.
    pub fn each_hash(&self, mut f: impl FnMut(u32)) {
        let e = self.data();
        f(e.name.local.precomputed_hash() & BLOOM_HASH_MASK);
        f(e.name.ns.precomputed_hash() & BLOOM_HASH_MASK);
        if let Some(id) = &e.id {
            f(id.precomputed_hash() & BLOOM_HASH_MASK);
        }
        for c in &e.classes {
            f(c.precomputed_hash() & BLOOM_HASH_MASK);
        }
    }

    fn is_mutable_text(&self) -> bool {
        let e = self.data();
        let editable = || {
            let set = |id: &NodeId| self.doc.attr(*id, "contenteditable").map(|v| !v.eq_ignore_ascii_case("false"));
            self.doc.composed_ancestors(self.id).find_map(|n| set(&n)).unwrap_or(false)
        };
        let text_control = e.is("textarea")
            || e.is("input")
                && !matches!(
                    self.input_type().as_str(),
                    "checkbox" | "radio" | "button" | "submit" | "reset" | "file" | "range" | "color" | "hidden" | "image"
                );
        if text_control { !e.has_attr("readonly") && !self.doc.is_disabled(self.id) } else { editable() }
    }

    fn input_type(&self) -> String {
        self.data().attr("type").unwrap_or("text").to_ascii_lowercase()
    }

    fn supports_required(&self) -> bool {
        let e = self.data();
        e.is("select") || e.is("textarea")
            || e.is("input") && !matches!(self.input_type().as_str(), "hidden" | "range" | "color" | "button" | "submit" | "reset" | "image")
    }

    fn supports_placeholder(&self) -> bool {
        let e = self.data();
        e.is("textarea")
            || e.is("input") && self.supports_required()
                && !matches!(self.input_type().as_str(), "checkbox" | "radio" | "file" | "date" | "time" | "month" | "week" | "datetime-local")
    }

    /// Constraint validation that only needs attributes and the value.
    fn is_valid(&self) -> Option<bool> {
        let e = self.data();
        if e.is("form") || e.is("fieldset") {
            let bad = self
                .doc
                .descendants(self.id)
                .any(|n| self.doc.node(n).is_element() && !self.doc.element(n).unwrap().is("fieldset") && self.wrap(n).is_valid() == Some(false));
            return Some(!bad);
        }
        if !(e.is("input") || e.is("textarea") || e.is("select")) || self.doc.is_disabled(self.id) {
            return None;
        }
        let kind = self.input_type();
        let value = self.doc.value(self.id);
        if e.has_attr("required") && self.supports_required() {
            let missing = match kind.as_str() {
                "checkbox" if e.is("input") => !e.state.contains(ElementState::CHECKED),
                "radio" if e.is("input") => {
                    !self.doc.radio_group(self.id).iter().any(|r| self.doc.element(*r).unwrap().state.contains(ElementState::CHECKED))
                }
                _ => value.is_empty(),
            };
            if missing {
                return Some(false);
            }
        }
        if value.is_empty() || !e.is("input") {
            return Some(true);
        }
        let number = |name: &str| e.attr(name).and_then(|v| v.trim().parse::<f64>().ok());
        if self.in_range() == Some(false) {
            return Some(false);
        }
        Some(match kind.as_str() {
            "email" => {
                value.split_once('@').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('@') && !value.contains(char::is_whitespace))
            }
            "url" => value.split_once(':').is_some_and(|(s, r)| !s.is_empty() && !r.is_empty()),
            "number" | "range" => value.trim().parse::<f64>().is_ok(),
            _ => {
                let len = value.encode_utf16().count() as f64;
                !(e.form.as_ref().is_some_and(|f| f.dirty)
                    && (number("minlength").is_some_and(|m| len < m) || number("maxlength").is_some_and(|m| len > m)))
            }
        })
    }
}

impl El<'_> {
    /// Whether the value is between `min` and `max`, if there is a limit and the value can be edited.
    fn in_range(&self) -> Option<bool> {
        let e = self.data();
        let kind = self.input_type();
        if !e.is("input") || !self.is_mutable_text() && kind != "range" || self.doc.is_disabled(self.id) {
            return None;
        }
        let dates = matches!(kind.as_str(), "date" | "month" | "week" | "time" | "datetime-local");
        if !dates && kind != "number" && kind != "range" {
            return None;
        }
        let value = self.doc.value(self.id);
        // Dates and times have fixed formats in which later ones also sort later.
        let within = |limit: &str, sign: f64| -> Option<bool> {
            if dates {
                return Some(value.is_empty() || value.as_str() == limit || (value.as_str() > limit) == (sign > 0.0));
            }
            let limit: f64 = limit.trim().parse().ok()?;
            Some(value.trim().parse::<f64>().map_or(true, |v| (v - limit) * sign >= 0.0))
        };
        let min = e.attr("min").and_then(|m| within(m, 1.0));
        let max = e.attr("max").and_then(|m| within(m, -1.0));
        (min.is_some() || max.is_some()).then(|| min != Some(false) && max != Some(false))
    }
}

/// Whether a language tag is in a range, by the extended filtering of RFC 4647.
fn speaks(lang: &str, range: &str) -> bool {
    if lang.is_empty() || range.is_empty() {
        return lang == range;
    }
    let mut tags = lang.split('-');
    let mut parts = range.split('-');
    let same = |part: &str, tag: &str| part == "*" || part.eq_ignore_ascii_case(tag);
    if !parts.next().zip(tags.next()).is_some_and(|(p, t)| same(p, t)) {
        return false;
    }
    parts.all(|p| {
        p == "*" || {
            // Skipped subtags must not be singletons, which start an extension.
            for t in tags.by_ref() {
                if same(p, t) {
                    return true;
                }
                if t.len() == 1 {
                    return false;
                }
            }
            false
        }
    })
}

impl selectors::Element for El<'_> {
    type Impl = Impl;

    fn opaque(&self) -> OpaqueElement {
        // Elements are boxed, so the address is stable and unique while the tree is borrowed.
        OpaqueElement::new(self.data())
    }
    fn parent_element(&self) -> Option<Self> {
        self.doc.parent_element(self.id).map(|p| self.wrap(p))
    }
    fn parent_node_is_shadow_root(&self) -> bool {
        self.doc.parent(self.id).is_some_and(|p| self.doc.as_shadow(p).is_some())
    }
    fn containing_shadow_host(&self) -> Option<Self> {
        let root = self.doc.containing_shadow(self.id)?;
        self.doc.as_shadow(root).map(|s| self.wrap(s.host()))
    }
    fn assigned_slot(&self) -> Option<Self> {
        self.doc.assigned_slot(self.id).map(|s| self.wrap(s))
    }
    fn is_pseudo_element(&self) -> bool {
        false
    }
    fn prev_sibling_element(&self) -> Option<Self> {
        self.doc.prev_element(self.id).map(|p| self.wrap(p))
    }
    fn next_sibling_element(&self) -> Option<Self> {
        self.doc.next_element(self.id).map(|p| self.wrap(p))
    }
    fn first_element_child(&self) -> Option<Self> {
        self.doc.child_elements(self.id).next().map(|p| self.wrap(p))
    }
    fn is_html_element_in_html_document(&self) -> bool {
        self.data().is_html()
    }
    fn has_local_name(&self, name: &Ident) -> bool {
        self.data().name.local == name.0
    }
    fn has_namespace(&self, ns: &Namespace) -> bool {
        self.data().name.ns == *ns
    }
    fn is_same_type(&self, other: &Self) -> bool {
        let (a, b) = (&self.data().name, &other.data().name);
        a.local == b.local && a.ns == b.ns
    }
    fn attr_matches(&self, ns: &NamespaceConstraint<&Namespace>, local: &Ident, op: &AttrSelectorOperation<&AttrValue>) -> bool {
        self.data().attrs.iter().any(|a| {
            a.name.local == local.0
                && match ns {
                    NamespaceConstraint::Any => true,
                    NamespaceConstraint::Specific(ns) => a.name.ns == **ns,
                }
                && op.eval_str(&a.value)
        })
    }
    fn match_non_ts_pseudo_class(&self, pc: &PseudoClass, _: &mut MatchingContext<Impl>) -> bool {
        let e = self.data();
        let form_control =
            || {
            e.is_html() && matches!(&*e.name.local, "button" | "input" | "select" | "textarea" | "option" | "optgroup" | "fieldset")
                || e.state.contains(ElementState::FORM_CONTROL)
        };
        match pc {
            PseudoClass::State(_, s) => e.state.intersects(*s),
            PseudoClass::Enabled => form_control() && !self.doc.is_disabled(self.id),
            PseudoClass::Disabled => form_control() && self.doc.is_disabled(self.id),
            PseudoClass::Default => (e.is("input") && e.has_attr("checked")) || (e.is("option") && e.has_attr("selected")),
            PseudoClass::Required => e.has_attr("required") && self.supports_required(),
            PseudoClass::Optional => !e.has_attr("required") && self.supports_required(),
            PseudoClass::ReadOnly => !self.is_mutable_text(),
            PseudoClass::ReadWrite => self.is_mutable_text(),
            PseudoClass::PlaceholderShown => e.has_attr("placeholder") && self.supports_placeholder() && self.doc.value(self.id).is_empty(),
            PseudoClass::Link | PseudoClass::AnyLink => selectors::Element::is_link(self),
            PseudoClass::Valid => self.is_valid() == Some(true),
            PseudoClass::Invalid => self.is_valid() == Some(false),
            PseudoClass::InRange => self.in_range() == Some(true),
            PseudoClass::OutOfRange => self.in_range() == Some(false),
            PseudoClass::Indeterminate => e.state.contains(ElementState::INDETERMINATE) || e.is("progress") && !e.has_attr("value"),
            PseudoClass::Open => matches!(&*e.name.local, "details" | "dialog") && e.has_attr("open"),
            PseudoClass::Defined => !e.is_html() || !e.name.local.contains('-') || e.state.contains(ElementState::DEFINED),
            PseudoClass::Lang(ranges) => {
                let lang = self.doc.composed_ancestors(self.id).find_map(|n| self.doc.attr(n, "lang")).unwrap_or("");
                ranges.iter().any(|r| speaks(lang, r))
            }
            PseudoClass::Custom(n) => e.custom_states.as_ref().is_some_and(|l| l.contains(n)),
            PseudoClass::Dir(rtl, _) => rtl.is_some_and(|rtl| self.doc.is_rtl(self.id) == rtl),
            PseudoClass::Heading(levels) => {
                let level = e.name.local.strip_prefix('h').filter(|_| e.is_html()).and_then(|n| n.parse().ok()).filter(|n| (1..=6).contains(n));
                level.is_some_and(|n| levels.is_empty() || levels.contains(&n))
            }
            PseudoClass::Always(_) => true,
            PseudoClass::Never(_) => false,
        }
    }
    fn match_pseudo_element(&self, _: &PseudoElement, _: &mut MatchingContext<Impl>) -> bool {
        false
    }
    fn apply_selector_flags(&self, flags: ElementSelectorFlags) {
        let set = |e: &Element, f: ElementSelectorFlags| {
            if !f.is_empty() {
                e.selector_flags.set(e.selector_flags.get() | f.bits() as u32);
            }
        };
        set(self.data(), flags.for_self());
        if let Some(p) = self.parent_element() {
            set(p.data(), flags.for_parent());
        }
    }
    fn is_link(&self) -> bool {
        let e = self.data();
        matches!(e.name.local, local_name!("a") | local_name!("area")) && e.attrs.iter().any(|a| a.name.local == local_name!("href"))
    }
    fn is_html_slot_element(&self) -> bool {
        self.data().is("slot") && self.doc.containing_shadow(self.id).is_some()
    }
    fn has_id(&self, id: &Ident, case: CaseSensitivity) -> bool {
        self.data().id.as_ref().is_some_and(|i| *i == id.0 || case.eq(i.as_bytes(), id.0.as_bytes()))
    }
    fn has_class(&self, name: &Ident, case: CaseSensitivity) -> bool {
        self.data().classes.iter().any(|c| *c == name.0 || case == CaseSensitivity::AsciiCaseInsensitive && case.eq(c.as_bytes(), name.0.as_bytes()))
    }
    fn has_custom_state(&self, _: &Ident) -> bool {
        false
    }
    fn imported_part(&self, name: &Ident) -> Option<Ident> {
        // `exportparts="inner, inner: outer"`
        self.data().attr("exportparts")?.split(',').find_map(|p| {
            let (inner, outer) = p.split_once(':').unwrap_or((p, p));
            (outer.trim() == &*name.0).then(|| Ident::from(inner.trim()))
        })
    }
    fn is_part(&self, name: &Ident) -> bool {
        self.data().attr("part").is_some_and(|p| p.split_ascii_whitespace().any(|p| p == &*name.0))
    }
    fn is_empty(&self) -> bool {
        self.doc.children(self.id).all(|c| match &self.doc.node(c).kind {
            NodeKind::Element(_) => false,
            NodeKind::Text(t) => t.is_empty(),
            _ => true,
        })
    }
    fn is_root(&self) -> bool {
        self.doc.parent(self.id).is_some_and(|p| matches!(self.doc.node(p).kind, NodeKind::Document))
    }
    fn add_element_unique_hashes(&self, filter: &mut BloomFilter) -> bool {
        self.each_hash(|h| filter.insert_hash(h));
        true
    }
}

pub(crate) fn quirks(doc: &Document) -> selectors::matching::QuirksMode {
    match doc.quirks_mode() {
        QuirksMode::Quirks => selectors::matching::QuirksMode::Quirks,
        QuirksMode::LimitedQuirks => selectors::matching::QuirksMode::LimitedQuirks,
        QuirksMode::NoQuirks => selectors::matching::QuirksMode::NoQuirks,
    }
}

// ---------------------------------------------------------------------------------------------
// Query API

/// A `SyntaxError` for `querySelector` and friends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidSelector;

pub fn parse_selector(css: &str) -> Result<SelectorList, InvalidSelector> {
    let mut p = Parser::new(css);
    p.parse_entirely(|p| SelectorList::parse(&SelectorParser { forgiving: true }, p, ParseRelative::No)).map_err(|_| InvalidSelector)
}

impl Document {
    fn matcher<R>(&self, scope: Option<NodeId>, f: impl FnOnce(&mut MatchingContext<Impl>) -> R) -> R {
        let mut caches = SelectorCaches::default();
        let mut cx = MatchingContext::new(MatchingMode::Normal, None, &mut caches, quirks(self), NeedsSelectorFlags::No, MatchingForInvalidation::No);
        cx.scope_element = scope.filter(|s| self.node(*s).is_element()).map(|s| selectors::Element::opaque(&El::new(self, s)));
        let host = scope.and_then(|s| self.as_shadow(self.containing_shadow(s)?)).map(|s| El::new(self, s.host()));
        cx.with_shadow_host(host, f)
    }

    /// `element.matches()`
    pub fn matches(&self, id: NodeId, selector: &SelectorList) -> bool {
        self.node(id).is_element() && self.matcher(Some(id), |cx| matches_selector_list(selector, El::new(self, id), cx))
    }

    /// `element.closest()`
    pub fn closest(&self, id: NodeId, selector: &SelectorList) -> Option<NodeId> {
        self.matcher(Some(id), |cx| {
            self.ancestors_or_self(id).find(|&n| self.node(n).is_element() && matches_selector_list(selector, El::new(self, n), cx))
        })
    }

    /// `querySelector()` below `scope`.
    pub fn query_selector(&self, scope: NodeId, selector: &SelectorList) -> Option<NodeId> {
        self.query(scope, selector, true).pop()
    }

    /// `querySelectorAll()` below `scope`, in document order.
    pub fn query_selector_all(&self, scope: NodeId, selector: &SelectorList) -> Vec<NodeId> {
        self.query(scope, selector, false)
    }

    fn query(&self, scope: NodeId, selector: &SelectorList, first: bool) -> Vec<NodeId> {
        let mut out = Vec::new();
        self.matcher(Some(scope), |cx| {
            // `#id` needs no tree walk.
            if let ([only], true) = (selector.slice(), self.is_connected(scope) && self.containing_shadow(scope).is_none())
                && only.len() == 1
                && let Some(selectors::parser::Component::ID(id)) = only.iter_raw_match_order().next()
                && self.ids.get(&id.0).is_none_or(|v| v.len() == 1)
            {
                out.extend(self.ids.get(&id.0).map(|v| v[0]).filter(|&n| n != scope && self.contains(scope, n)));
                return;
            }
            for n in self.descendants(scope) {
                if self.node(n).is_element() && matches_selector_list(selector, El::new(self, n), cx) {
                    out.push(n);
                    if first {
                        return;
                    }
                }
            }
        });
        out
    }
}
