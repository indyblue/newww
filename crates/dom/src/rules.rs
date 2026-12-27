//! The active rules of all stylesheets, flattened, sorted by cascade priority and indexed
//! for matching and invalidation.

use crate::engine::{MediaContext, PseudoElement};
use crate::media::MediaQueryList;
use crate::selector::{El, Impl, PseudoClass, Selector, SelectorList};
use crate::stylesheet::*;
use crate::tree::{Atom, Document, ElementState, NodeId, QuirksMode};
use crate::values::Str;
use html5ever::local_name;
use rustc_hash::{FxHashMap, FxHashSet};
use selectors::matching::{ElementSelectorFlags, MatchingContext, matches_selector};
use selectors::parser::{AncestorHashes, Combinator, Component};
use std::collections::BTreeSet;
use std::rc::Rc;

/// One selector with its declarations. A rule's position in `RuleSet::rules` is its cascade
/// priority among normal declarations.
pub(crate) struct FlatRule {
    pub selector: Selector,
    hashes: AncestorHashes,
    pub origin: Origin,
    /// Cascade layer rank; unlayered rules have the highest.
    pub layer: u32,
    pub block: Rc<DeclarationBlock>,
    /// Enclosing `@container` conditions.
    pub containers: Rc<[Rc<ContainerCondition>]>,
    /// In `@starting-style`.
    pub starting: bool,
    pub has_custom: bool,
    pub has_important: bool,
    pub has_content: bool,
    /// Sets `direction` or `writing-mode`.
    pub has_flow: bool,
}

#[derive(Default)]
struct Buckets {
    root: Vec<u32>,
    id: FxHashMap<Atom, Vec<u32>>,
    class: FxHashMap<Atom, Vec<u32>>,
    tag: FxHashMap<Atom, Vec<u32>>,
    attr: FxHashMap<Atom, Vec<u32>>,
    other: Vec<u32>,
    /// `:host`, `::slotted()` and `::part()` match elements of other trees.
    host: Vec<u32>,
    slotted: Vec<u32>,
    part: Vec<u32>,
}

/// The rules of one list of style sheets, shared by all shadow trees that have the same.
#[derive(Default)]
struct Compiled {
    /// Rules for elements, then for each pseudo-element.
    buckets: FxHashMap<Option<PseudoElement>, Buckets>,
    keyframes: FxHashMap<Str, Rc<Keyframes>>,
}
/// Scopes that always exist.
const UA: usize = 0;
const DOCUMENT: usize = 1;

#[derive(Default)]
pub(crate) struct RuleSet {
    pub rules: Vec<FlatRule>,
    scopes: Vec<Compiled>,
    /// Shadow roots with style sheets, and the scopes by the versions of their sheets.
    trees: FxHashMap<NodeId, usize>,
    by_sheets: FxHashMap<Vec<u64>, usize>,
    layers: u32,
    /// Pseudo-elements that some rule is for.
    pub pseudos: BTreeSet<PseudoElement>,
    pub font_faces: Vec<Rc<FontFace>>,
    pub properties: FxHashMap<Str, Rc<PropertyRule>>,
    /// Media queries met on the way with their result, to notice when one flips.
    media: Vec<(MediaQueryList, bool)>,
    pub has_containers: bool,
    pub invalidation: Invalidation,
    quirks: bool,
}

/// Builder state for one scope.
struct Flattener<'a> {
    set: &'a mut RuleSet,
    rules: Vec<FlatRule>,
    /// Rules that define something, with their layers. The last one of a name wins.
    keyframes: Vec<(usize, Rc<Keyframes>)>,
    font_faces: Vec<(usize, Rc<FontFace>)>,
    properties: Vec<(usize, Rc<PropertyRule>)>,
    context: &'a MediaContext,
    /// `(parent, name)`; index 0 is the unlayered root.
    layers: Vec<(usize, Str)>,
    /// Inside `@starting-style`.
    starting: bool,
    order: u32,
    /// Sort keys parallel to `rules`: origin, layer (index until ranked), specificity, order.
    keys: Vec<(Origin, usize, u32, u32)>,
}

/// Tables of old pages do not inherit text styles.
const QUIRKS: &str = "table { font-weight: initial; font-style: initial; font-variant: initial; font-size: initial; line-height: initial; white-space: initial; text-align: initial }";

impl RuleSet {
    pub fn build<'s>(ua: &StyleSheet, document: impl Iterator<Item = &'s StyleSheet>, context: &MediaContext, quirks: bool) -> Self {
        let mut set = RuleSet { quirks, ..Default::default() };
        let old = quirks.then(|| StyleSheet::parse(QUIRKS, Origin::UserAgent));
        set.add_scope(std::iter::once(ua).chain(&old), context);
        set.add_scope(document, context);
        set
    }

    fn add_scope<'s>(&mut self, sheets: impl Iterator<Item = &'s StyleSheet>, context: &MediaContext) -> usize {
        let layers = vec![(usize::MAX, "".into())];
        let (keyframes, font_faces, properties) = Default::default();
        let mut f = Flattener { set: self, rules: Vec::new(), keyframes, font_faces, properties, context, layers, starting: false, order: 0, keys: Vec::new() };
        for sheet in sheets {
            f.sheet(sheet, 0);
        }
        f.finish();
        self.scopes.len() - 1
    }

    /// Give a shadow tree its sheets, each with its version. Returns whether its rules are new.
    /// Rules of other trees keep their numbers.
    pub fn set_tree(&mut self, root: NodeId, sheets: &[(u64, &StyleSheet)], context: &MediaContext) -> bool {
        if sheets.is_empty() {
            return self.trees.remove(&root).is_some();
        }
        let key: Vec<u64> = sheets.iter().map(|s| s.0).collect();
        let scope = match self.by_sheets.get(&key) {
            Some(&s) => s,
            None => {
                let s = self.add_scope(sheets.iter().map(|s| s.1), context);
                self.by_sheets.insert(key, s);
                s
            }
        };
        self.trees.insert(root, scope) != Some(scope)
    }
    pub fn remove_tree(&mut self, root: NodeId) {
        self.trees.remove(&root);
    }
    /// Many scopes are left over from sheets that have changed since.
    pub fn is_stale(&self) -> bool {
        self.scopes.len() > 64 && self.scopes.len() > 4 * self.trees.values().collect::<FxHashSet<_>>().len()
    }

    /// `@keyframes` as seen by an element: from its own shadow tree or those around it.
    pub fn keyframes(&self, doc: &Document, id: NodeId, name: &str) -> Option<&Rc<Keyframes>> {
        if !self.trees.is_empty() {
            let around = doc.composed_ancestors(id).filter(|&n| doc.as_shadow(n).is_some());
            for root in doc.shadow_root(id).into_iter().chain(around) {
                if let Some(k) = self.trees.get(&root).and_then(|&s| self.scopes[s].keyframes.get(name)) {
                    return Some(k);
                }
            }
        }
        [DOCUMENT, UA].iter().find_map(|&s| self.scopes.get(s)?.keyframes.get(name))
    }

    pub fn media_flipped(&self, context: &MediaContext) -> bool {
        self.media.iter().any(|(q, was)| q.matches(context) != *was)
    }

    /// Indices of matching rules, in ascending priority among normal declarations.
    pub fn matching(&self, el: El, pseudo: Option<PseudoElement>, cx: &mut MatchingContext<Impl>) -> Vec<u32> {
        let mut out = Vec::new();
        self.match_own(UA, pseudo, el, cx, &mut out);
        let (doc, id) = (el.doc, el.id);
        if self.trees.is_empty() {
            if doc.containing_shadow(id).is_none() {
                self.match_own(DOCUMENT, pseudo, el, cx, &mut out);
            }
            return out;
        }
        // Rules of inner trees lose to those of the trees around them.
        let host_of = |root: Option<NodeId>| root.and_then(|r| doc.as_shadow(r)).map(|s| El::new(doc, s.host()));
        let scope_of = |root: Option<NodeId>| root.map_or(Some(DOCUMENT), |r| self.trees.get(&r).copied());
        let mut test = |root: Option<NodeId>, cx: &mut MatchingContext<Impl>, list: fn(&Buckets) -> &Vec<u32>| {
            let Some(list) = scope_of(root).and_then(|s| self.scopes[s].buckets.get(&pseudo)).map(list) else { return };
            if !list.is_empty() {
                cx.with_shadow_host(host_of(root), |cx| self.test(list, el, cx, &mut out));
            }
        };
        if let Some(r) = doc.shadow_root(id) {
            test(Some(r), cx, |b| &b.host);
        }
        let slots: Vec<_> = std::iter::successors(doc.assigned_slot(id), |&s| doc.assigned_slot(s)).collect();
        for s in slots.into_iter().rev() {
            test(doc.containing_shadow(s), cx, |b| &b.slotted);
        }
        let own = doc.containing_shadow(id);
        if own.is_some() && el.data().has_attr("part") {
            // From the tree around the host outwards, below.
            test(own, cx, |b| &b.part);
        }
        if let Some(scope) = scope_of(own) {
            cx.with_shadow_host(host_of(own), |cx| self.match_own(scope, pseudo, el, cx, &mut out));
        }
        if el.data().has_attr("part") {
            let mut tree = own;
            while let Some(host) = host_of(tree) {
                tree = doc.containing_shadow(host.id);
                if let Some(buckets) = scope_of(tree).and_then(|s| self.scopes[s].buckets.get(&pseudo)) {
                    cx.with_shadow_host(host_of(tree), |cx| self.test(&buckets.part, el, cx, &mut out));
                }
            }
        }
        out
    }

    /// Append the rules of `list` that match, sorted.
    fn test(&self, list: &[u32], el: El, cx: &mut MatchingContext<Impl>, out: &mut Vec<u32>) {
        for &i in list {
            let r = &self.rules[i as usize];
            if matches_selector(&r.selector, 0, Some(&r.hashes), el, cx) {
                out.push(i);
            }
        }
    }

    /// Rules of the tree the element is in.
    fn match_own(&self, scope: usize, pseudo: Option<PseudoElement>, el: El, cx: &mut MatchingContext<Impl>, out: &mut Vec<u32>) {
        let Some(buckets) = self.scopes.get(scope).and_then(|s| s.buckets.get(&pseudo)) else { return };
        let start = out.len();
        let mut test = |list: &[u32]| self.test(list, el, cx, out);
        let e = el.data();
        let lower = |a: &Atom| if self.quirks { Atom::from(a.to_ascii_lowercase()) } else { a.clone() };
        if selectors::Element::is_root(&el) {
            test(&buckets.root);
        }
        if let Some(l) = e.id().and_then(|id| buckets.id.get(&lower(id))) {
            test(l);
        }
        if !buckets.class.is_empty() {
            for l in e.classes().iter().filter_map(|c| buckets.class.get(&lower(c))) {
                test(l);
            }
        }
        if let Some(l) = buckets.tag.get(e.local_name()) {
            test(l);
        }
        if !buckets.attr.is_empty() {
            for l in e.attributes().iter().filter_map(|a| buckets.attr.get(&a.name.local)) {
                test(l);
            }
        }
        test(&buckets.other);
        out[start..].sort_unstable();
        // An element can be found by several of its attributes or classes.
        let mut last = None;
        let mut i = 0;
        out.retain(|&r| {
            i += 1;
            i <= start || last.replace(r) != Some(r)
        });
    }
}

/// Collect the `@page` rules of a sheet. Layers do not change their order here.
pub fn pages(sheet: &StyleSheet, context: &MediaContext, out: &mut PageRule) {
    fn walk(rules: &[Rule], context: &MediaContext, out: &mut PageRule) {
        for rule in rules {
            match rule {
                Rule::Page(p) => out.add(p),
                Rule::Media { query, rules } if query.matches(context) => walk(rules, context, out),
                Rule::Supports { matches: true, rules, .. } | Rule::Layer { rules, .. } => walk(rules, context, out),
                Rule::Import(i) if i.supported && i.media.matches(context) => {
                    if let Some(s) = &i.sheet {
                        pages(s, context, out);
                    }
                }
                _ => {}
            }
        }
    }
    if !sheet.disabled && sheet.media.matches(context) {
        walk(&sheet.rules, context, out);
    }
}

impl Flattener<'_> {
    fn sheet(&mut self, sheet: &StyleSheet, layer: usize) {
        if !sheet.disabled && self.media(&sheet.media) {
            let none: Rc<[Rc<ContainerCondition>]> = Rc::new([]);
            self.rules(&sheet.rules, sheet.origin, layer, None, &none);
        }
    }

    fn media(&mut self, query: &MediaQueryList) -> bool {
        let matches = query.matches(self.context);
        if !query.css_text().is_empty() {
            self.set.media.push((query.clone(), matches));
        }
        matches
    }

    /// Find or create the layer `a.b.c` below `parent`. An empty name is always new.
    fn layer(&mut self, parent: usize, name: &str) -> usize {
        name.split('.').fold(parent, |parent, part| {
            let found = self.layers.iter().position(|(p, n)| *p == parent && &**n == part && !part.is_empty());
            found.unwrap_or_else(|| {
                self.layers.push((parent, part.into()));
                self.layers.len() - 1
            })
        })
    }

    fn rules(&mut self, rules: &[Rule], origin: Origin, layer: usize, parent: Option<&SelectorList>, containers: &Rc<[Rc<ContainerCondition>]>) {
        for rule in rules {
            match rule {
                Rule::Style(r) => {
                    let resolved = match parent {
                        Some(p) => r.selectors.replace_parent_selector(p),
                        // A top-level `&` matches the root, like `:scope`.
                        None => r.selectors.clone(),
                    };
                    if !r.style.is_empty() {
                        self.style(&resolved, r, origin, layer, containers);
                    }
                    self.rules(&r.rules, origin, layer, Some(&resolved), containers);
                }
                Rule::Media { query, rules } => {
                    if self.media(query) {
                        self.rules(rules, origin, layer, parent, containers);
                    }
                }
                Rule::Supports { matches, rules, .. } => {
                    if *matches {
                        self.rules(rules, origin, layer, parent, containers);
                    }
                }
                Rule::Container { condition, rules } => {
                    let inner = containers.iter().chain([condition]).cloned().collect();
                    self.set.has_containers = true;
                    self.rules(rules, origin, layer, parent, &inner);
                }
                Rule::StartingStyle(rules) => {
                    let outer = std::mem::replace(&mut self.starting, true);
                    self.rules(rules, origin, layer, parent, containers);
                    self.starting = outer;
                }
                Rule::Layer { name, rules } => {
                    let layer = self.layer(layer, name);
                    self.rules(rules, origin, layer, parent, containers);
                }
                Rule::LayerOrder(names) => names.iter().for_each(|n| {
                    self.layer(layer, n);
                }),
                Rule::Import(i) => {
                    let layer = i.layer.as_ref().map_or(layer, |n| self.layer(layer, n));
                    if let Some(sheet) = &i.sheet
                        && i.supported
                        && self.media(&i.media)
                    {
                        self.sheet(sheet, layer);
                    }
                }
                Rule::FontFace(f) => self.font_faces.push((layer, f.clone())),
                Rule::Keyframes(k) => self.keyframes.push((layer, k.clone())),
                Rule::Property(p) => self.properties.push((layer, p.clone())),
                Rule::Page(_) | Rule::Keyframe(_) | Rule::Other(_) => {}
            }
        }
    }

    fn style(&mut self, selectors: &SelectorList, rule: &StyleRule, origin: Origin, layer: usize, containers: &Rc<[Rc<ContainerCondition>]>) {
        let quirks = if self.set.quirks { selectors::matching::QuirksMode::Quirks } else { selectors::matching::QuirksMode::NoQuirks };
        let decls = rule.style.declarations();
        for selector in selectors.slice() {
            self.order += 1;
            self.keys.push((origin, layer, selector.specificity(), self.order));
            self.rules.push(FlatRule {
                selector: selector.clone(),
                hashes: AncestorHashes::new(selector, quirks),
                origin,
                layer: 0,
                block: rule.style.clone(),
                containers: containers.clone(),
                starting: self.starting,
                has_custom: decls.iter().any(|d| matches!(d.property, DeclaredProperty::Custom(_))),
                has_important: decls.iter().any(|d| d.important),
                has_content: decls.iter().any(|d| d.property.name() == "content"),
                has_flow: decls.iter().any(|d| matches!(d.property.name(), "direction" | "writing-mode")),
            });
        }
    }

    fn finish(mut self) {
        // A layer's own rules beat its sublayers, and later siblings beat earlier ones: rank
        // by post-order. The root, holding unlayered rules, comes last.
        let mut ranks = vec![0u32; self.layers.len()];
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); self.layers.len()];
        for (i, (parent, _)) in self.layers.iter().enumerate().skip(1) {
            children[*parent].push(i);
        }
        fn rank(i: usize, children: &[Vec<usize>], next: &mut u32, ranks: &mut [u32]) {
            for &c in &children[i] {
                rank(c, children, next, ranks);
            }
            ranks[i] = *next;
            *next += 1;
        }
        rank(0, &children, &mut 0, &mut ranks);
        self.keyframes.sort_by_key(|k| ranks[k.0]);
        self.font_faces.sort_by_key(|f| ranks[f.0]);
        self.properties.sort_by_key(|p| ranks[p.0]);
        self.set.font_faces.extend(self.font_faces.into_iter().map(|f| f.1));
        self.set.properties.extend(self.properties.into_iter().map(|p| (p.1.name.clone(), p.1)));

        let mut rules: Vec<_> = self.keys.into_iter().zip(self.rules).collect();
        for ((_, layer, ..), rule) in &mut rules {
            *layer = ranks[*layer] as usize;
            rule.layer = self.set.layers + *layer as u32;
        }
        rules.sort_by_key(|(k, _)| *k);
        self.set.layers += self.layers.len() as u32;

        let keyframes = self.keyframes.into_iter().map(|k| (k.1.name.clone(), k.1)).collect();
        let mut scope = Compiled { keyframes, ..Compiled::default() };
        for (_, rule) in rules {
            let i = self.set.rules.len() as u32;
            let pseudo = rule.selector.pseudo_element().copied();
            // Rules keep their numbers, so those that never match are stored as well.
            if pseudo == Some(PseudoElement::Unknown) {
                self.set.rules.push(rule);
                continue;
            }
            self.set.pseudos.extend(pseudo);
            let bucket = scope.buckets.entry(pseudo).or_default();
            let lower = |a: Atom| if self.set.quirks { Atom::from(a.to_ascii_lowercase()) } else { a };
            let key = subject_key(&rule.selector);
            let (host, only) = names_host(&compounds(&rule.selector)[0].0);
            if host {
                bucket.host.push(i);
            }
            let list = match key {
                _ if only => {
                    self.set.invalidation.add(&rule.selector);
                    self.set.rules.push(rule);
                    continue;
                }
                _ if rule.selector.is_slotted() => &mut bucket.slotted,
                _ if rule.selector.is_part() => &mut bucket.part,
                Some(Key::Root) => &mut bucket.root,
                Some(Key::Id(a)) => bucket.id.entry(lower(a)).or_default(),
                Some(Key::Class(a)) => bucket.class.entry(lower(a)).or_default(),
                Some(Key::Tag(a)) => bucket.tag.entry(a).or_default(),
                Some(Key::Attr(a)) => bucket.attr.entry(a).or_default(),
                None => &mut bucket.other,
            };
            list.push(i);
            self.set.invalidation.add(&rule.selector);
            if rule.has_content {
                self.set.invalidation.content(&rule);
            }
            self.set.rules.push(rule);
        }
        self.set.scopes.push(scope);
    }
}

/// Whether a compound can match the host of the tree it is written in, and whether nothing else.
fn names_host(compound: &Compound) -> (bool, bool) {
    let inside = |l: &SelectorList| l.slice().iter().any(|s| names_host(&compounds(s)[0].0).0);
    let only = compound.iter().any(|c| matches!(c, Component::Host(_)));
    (only || compound.iter().any(|c| matches!(c, Component::Is(l) | Component::Where(l) if inside(l))), only)
}

// ---------------------------------------------------------------------------------------------
// Selector analysis

/// Something an element must have for a compound selector to match.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Key {
    /// `:root`.
    Root,
    Id(Atom),
    Class(Atom),
    Tag(Atom),
    Attr(Atom),
}

impl Key {
    fn rank(&self) -> u8 {
        match self {
            Self::Root => 5,
            Self::Id(_) => 4,
            Self::Class(_) => 3,
            Self::Tag(_) => 2,
            Self::Attr(_) => 1,
        }
    }
    fn matches(&self, doc: &Document, id: NodeId, quirks: bool) -> bool {
        let Some(e) = doc.element(id) else { return false };
        match self {
            Self::Root => doc.document_element() == Some(id),
            Self::Id(a) => e.id().is_some_and(|i| i == a || quirks && i.eq_ignore_ascii_case(a)),
            Self::Class(a) => e.classes().iter().any(|c| c == a || quirks && c.eq_ignore_ascii_case(a)),
            Self::Tag(a) => e.local_name() == a,
            Self::Attr(a) => e.attributes().iter().any(|x| x.name.local == *a),
        }
    }
}

type Compound<'a> = Vec<&'a Component<Impl>>;

/// Split into compounds from the subject leftwards, with the combinator to the left of each.
/// The pseudo-element, if any, is dropped.
fn compounds(s: &Selector) -> Vec<(Compound<'_>, Option<Combinator>)> {
    let mut out = Vec::new();
    let mut iter = s.iter();
    loop {
        let compound: Compound = iter.by_ref().collect();
        let combinator = iter.next_sequence();
        if combinator != Some(Combinator::PseudoElement) {
            out.push((compound, combinator));
        }
        if combinator.is_none() {
            return out;
        }
    }
}

/// The most selective key all elements matching this compound have.
fn compound_key(compound: &Compound) -> Option<Key> {
    let mut best = None;
    let mut rank = 0;
    for c in compound {
        let (r, key) = match c {
            Component::Root => (5, Key::Root),
            Component::ID(a) => (4, Key::Id(a.0.clone())),
            Component::Class(a) => (3, Key::Class(a.0.clone())),
            Component::LocalName(n) if n.name == n.lower_name => (2, Key::Tag(n.name.0.clone())),
            Component::AttributeInNoNamespaceExists { local_name, local_name_lower } if local_name == local_name_lower => {
                (1, Key::Attr(local_name.0.clone()))
            }
            Component::AttributeInNoNamespace { local_name, .. } => (1, Key::Attr(local_name.0.clone())),
            // Look through `:is(.a)`.
            Component::Is(l) | Component::Where(l) if l.len() == 1 => match compound_key(&compounds(&l.slice()[0])[0].0) {
                Some(k) => (k.rank(), k),
                None => continue,
            },
            _ => continue,
        };
        if r > rank {
            (best, rank) = (Some(key), r);
        }
    }
    best
}

fn subject_key(s: &Selector) -> Option<Key> {
    compound_key(&compounds(s)[0].0)
}

/// Where the subject of a selector is, seen from the element that changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Scope {
    Itself,
    Descendants,
    LaterSiblings,
    /// Descendants of later siblings.
    SiblingDescendants,
    /// Anywhere (`:has()`).
    Document,
}

impl Scope {
    /// Move one compound to the left.
    fn across(self, c: Combinator) -> Self {
        match (self, c) {
            (Self::Document, _) | (_, Combinator::SlotAssignment) => Self::Document,
            (_, Combinator::Child | Combinator::Descendant | Combinator::Part) => Self::Descendants,
            (Self::Itself | Self::LaterSiblings, Combinator::NextSibling | Combinator::LaterSibling) => Self::LaterSiblings,
            (_, Combinator::NextSibling | Combinator::LaterSibling) => Self::SiblingDescendants,
            _ => self,
        }
    }
}

/// "If the changed element has `own`, elements in `scope` that have `target` may match
/// differently."
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Effect {
    own: Option<Key>,
    scope: Scope,
    target: Option<Key>,
}

/// What each kind of change can affect.
#[derive(Default)]
pub(crate) struct Invalidation {
    classes: FxHashMap<Atom, Vec<Effect>>,
    ids: FxHashMap<Atom, Vec<Effect>>,
    attrs: FxHashMap<Atom, Vec<Effect>>,
    /// By the key the changed element must have.
    states: FxHashMap<Option<Key>, Vec<(ElementState, Effect)>>,
    /// Sibling combinators and position-dependent pseudo-classes.
    structure: Vec<Effect>,
    has: Vec<Effect>,
    seen: FxHashSet<(Feature, Effect)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Feature {
    Class(Atom),
    Id(Atom),
    Attr(Atom),
    State(ElementState),
    Structure,
    Has,
}

impl Invalidation {
    fn add(&mut self, s: &Selector) {
        let target = subject_key(s);
        self.complex(s, Scope::Itself, &target);
    }

    /// `content: attr(name)` depends on the attribute as well.
    fn content(&mut self, rule: &FlatRule) {
        for d in rule.block.declarations().iter().filter(|d| d.property.name() == "content") {
            for part in d.css().split("attr(").skip(1) {
                let name = part.trim_start().split(|c: char| c == ',' || c == ')' || c.is_whitespace()).next().unwrap_or("");
                self.note(Feature::Attr(name.into()), Effect { own: None, scope: Scope::Itself, target: subject_key(&rule.selector) });
            }
        }
    }

    fn complex(&mut self, s: &Selector, mut scope: Scope, target: &Option<Key>) {
        for (compound, left) in compounds(s) {
            let own = compound_key(&compound);
            for c in &compound {
                self.component(c, &own, scope, target);
            }
            if left.is_some_and(|c| c.is_sibling()) {
                self.note(Feature::Structure, Effect { own: own.clone(), scope, target: target.clone() });
            }
            if let Some(c) = left {
                scope = scope.across(c);
            }
        }
    }

    fn component(&mut self, c: &Component<Impl>, own: &Option<Key>, scope: Scope, target: &Option<Key>) {
        let effect = || Effect { own: own.clone(), scope, target: target.clone() };
        // The changed name itself says nothing new, and the element may just have lost it.
        let bare = || Effect { own: None, scope, target: target.clone() };
        match c {
            Component::ID(a) => self.note(Feature::Id(a.0.clone()), bare()),
            Component::Class(a) => self.note(Feature::Class(a.0.clone()), bare()),
            Component::AttributeInNoNamespaceExists { local_name, .. } | Component::AttributeInNoNamespace { local_name, .. } => {
                self.note(Feature::Attr(local_name.0.clone()), bare());
            }
            Component::AttributeOther(a) => self.note(Feature::Attr(a.local_name.0.clone()), bare()),
            Component::Negation(l) | Component::Is(l) | Component::Where(l) => l.slice().iter().for_each(|s| self.complex(s, scope, target)),
            Component::Host(Some(s)) | Component::Slotted(s) => self.complex(s, scope, target),
            Component::Part(_) => self.note(Feature::Attr("part".into()), bare()),
            Component::NthOf(n) => {
                self.note(Feature::Structure, effect());
                // Changing one sibling renumbers the others in both directions.
                n.selectors().iter().for_each(|s| self.complex(s, Scope::Document, target));
            }
            Component::Nth(_) | Component::Empty => self.note(Feature::Structure, effect()),
            Component::Has(list) => {
                self.note(Feature::Has, Effect { own: None, scope: Scope::Document, target: target.clone() });
                list.iter().for_each(|r| self.complex(&r.selector, Scope::Document, target));
            }
            Component::NonTSPseudoClass(pc) => {
                let attrs: &[&str] = match pc {
                    PseudoClass::Custom(n) => return self.note(Feature::Attr(format!(":{n}").into()), effect()),
                    PseudoClass::State(_, s) => return self.note(Feature::State(*s), effect()),
                    PseudoClass::Defined => return self.note(Feature::State(ElementState::DEFINED), effect()),
                    PseudoClass::Enabled | PseudoClass::Disabled => &["disabled"],
                    PseudoClass::Default => &["checked", "selected"],
                    PseudoClass::Required | PseudoClass::Optional => &["required", "type"],
                    PseudoClass::ReadOnly | PseudoClass::ReadWrite => &["readonly", "disabled", "contenteditable", "type"],
                    PseudoClass::PlaceholderShown => &["placeholder", "value", "type"],
                    PseudoClass::Link | PseudoClass::AnyLink => &["href"],
                    PseudoClass::InRange | PseudoClass::OutOfRange => &["value", "min", "max", "type", "readonly", "disabled"],
                    PseudoClass::Indeterminate => {
                        self.note(Feature::State(ElementState::INDETERMINATE), effect());
                        &["value"]
                    }
                    PseudoClass::Open => &["open"],
                    PseudoClass::Lang(_) => &["lang"],
                    PseudoClass::Dir(..) => &["dir"],
                    PseudoClass::Heading(_) => &[],
                    PseudoClass::Valid | PseudoClass::Invalid => {
                        // Forms and fieldsets depend on their controls.
                        let effect = Effect { own: None, scope: Scope::Document, target: target.clone() };
                        self.note(Feature::State(ElementState::CHECKED), effect.clone());
                        for a in ["required", "type", "value", "min", "max", "minlength", "maxlength", "disabled"] {
                            self.note(Feature::Attr(a.into()), effect.clone());
                        }
                        return;
                    }
                    PseudoClass::Always(_) | PseudoClass::Never(_) => &[],
                };
                for a in attrs {
                    self.note(Feature::Attr((*a).into()), effect());
                }
            }
            _ => {}
        }
    }

    fn note(&mut self, feature: Feature, effect: Effect) {
        if !self.seen.insert((feature.clone(), effect.clone())) {
            return;
        }
        match feature {
            Feature::Class(a) => self.classes.entry(a).or_default().push(effect),
            Feature::Id(a) => self.ids.entry(a).or_default().push(effect),
            Feature::Attr(a) => self.attrs.entry(a).or_default().push(effect),
            Feature::State(s) => self.states.entry(effect.own.clone()).or_default().push((s, effect)),
            Feature::Structure => self.structure.push(effect),
            Feature::Has => self.has.push(effect),
        }
    }

    fn class<'a>(&'a self, a: &Atom, quirks: bool) -> impl Iterator<Item = &'a Effect> + use<'a> {
        lookup(&self.classes, a, quirks)
    }
}

fn lookup<'a>(map: &'a FxHashMap<Atom, Vec<Effect>>, a: &Atom, quirks: bool) -> impl Iterator<Item = &'a Effect> + use<'a> {
    // Quirks mode compares classes and ids ignoring case; be conservative there.
    let a = a.clone();
    let exact = if quirks { None } else { map.get(&a) };
    let loose = quirks.then(|| map.iter().filter(move |(k, _)| k.eq_ignore_ascii_case(&a)).flat_map(|(_, v)| v));
    exact.into_iter().flatten().chain(loose.into_iter().flatten())
}

impl RuleSet {
    /// Turn recorded DOM changes into style-dirty marks.
    pub fn invalidate(&self, doc: &mut Document) {
        use crate::dom::StyleChange;
        let changes = std::mem::take(&mut doc.track.style_changes);
        let inv = &self.invalidation;
        let quirks = doc.quirks_mode() == QuirksMode::Quirks;
        let mut walks = Walks::default();
        let mut parents = FxHashSet::default();
        for change in changes {
            let (StyleChange::Class(id, _)
            | StyleChange::Id(id, _)
            | StyleChange::Attr(id, _)
            | StyleChange::State(id, _)
            | StyleChange::Children(id)) = change;
            if !doc.get(id).is_some_and(|n| n.flags().contains(crate::NodeFlags::CONNECTED)) {
                continue;
            }
            let mut apply = |doc: &Document, id: NodeId, effects: &mut dyn Iterator<Item = &Effect>| {
                if doc.element(id).is_none() {
                    return;
                }
                for f in effects.filter(|f| f.own.as_ref().is_none_or(|k| k.matches(doc, id, quirks))) {
                    let root = if f.scope == Scope::Document { doc.root() } else { id };
                    walks.entry((root, f.scope)).or_default().insert(f.target.clone());
                }
            };
            match change {
                StyleChange::Class(id, a) => apply(doc, id, &mut inv.class(&a, quirks)),
                StyleChange::Id(id, a) => apply(doc, id, &mut lookup(&inv.ids, &a, quirks)),
                StyleChange::Attr(id, a) => {
                    apply(doc, id, &mut lookup(&inv.attrs, &a, false));
                    // Inherited by whole subtrees rather than matched through combinators.
                    let deep = matches!(&*a, "lang" | "dir" | "contenteditable")
                        || a == local_name!("disabled") && doc.element(id).is_some_and(|e| e.is("fieldset") || e.is("optgroup"));
                    if deep {
                        doc.mark_style_dirty(id, true);
                    } else if crate::hints::is_hint(doc.element(id).unwrap(), &a) {
                        // `border` and `cellpadding` on tables reach the cells.
                        let table = doc.element(id).unwrap().is("table");
                        doc.mark_style_dirty(id, table);
                    }
                }
                StyleChange::State(id, s) => {
                    if doc.element(id).is_none() {
                        continue;
                    }
                    let hits = |list: &&Vec<_>| list.iter().any(|(bits, _): &(ElementState, Effect)| bits.intersects(s));
                    let mut lists: Vec<&Vec<(ElementState, Effect)>> =
                        if quirks { inv.states.values().collect() } else { keys(doc, id).filter_map(|k| inv.states.get(&k)).collect() };
                    lists.retain(hits);
                    apply(doc, id, &mut lists.into_iter().flatten().filter(|(bits, _)| bits.intersects(s)).map(|(_, e)| e));
                }
                StyleChange::Children(id) => {
                    if !parents.insert(id) {
                        continue;
                    }
                    if !inv.has.is_empty() {
                        apply(doc, id, &mut inv.has.iter());
                    }
                    if doc.as_shadow(id).is_some() && !inv.structure.is_empty() {
                        // Nothing was noted for a parent that is not an element.
                        let children: Vec<_> = doc.child_elements(id).collect();
                        children.into_iter().for_each(|c| doc.mark_style_dirty(c, true));
                    }
                    let Some(e) = doc.element(id) else { continue };
                    let flags = ElementSelectorFlags::from_bits_truncate(e.selector_flags.get() as _);
                    if flags.contains(ElementSelectorFlags::HAS_EMPTY_SELECTOR) {
                        apply(doc, id, &mut inv.structure.iter());
                    }
                    if flags.intersects(ElementSelectorFlags::for_parent(ElementSelectorFlags::all())) {
                        let children: Vec<NodeId> = doc.child_elements(id).collect();
                        for f in &inv.structure {
                            if f.own.is_none() && f.scope == Scope::Descendants {
                                // One walk instead of one per child.
                                walks.entry((id, f.scope)).or_default().insert(f.target.clone());
                                continue;
                            }
                            for &c in &children {
                                if f.own.as_ref().is_some_and(|k| !k.matches(doc, c, quirks)) {
                                    continue;
                                }
                                let root = if f.scope == Scope::Document { doc.root() } else { c };
                                walks.entry((root, f.scope)).or_default().insert(f.target.clone());
                                if !matches!(f.scope, Scope::Itself | Scope::Descendants) {
                                    // The first child already covers the rest.
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        for ((root, scope), targets) in walks {
            walk(doc, root, scope, &targets, quirks);
        }
    }
}

/// Elements to search from and in which direction, with the keys to look for (`None` for all).
type Walks = FxHashMap<(NodeId, Scope), FxHashSet<Option<Key>>>;

/// Everything about an element that an effect's `own` can name.
fn keys(doc: &Document, id: NodeId) -> impl Iterator<Item = Option<Key>> + use<'_> {
    let e = doc.element(id).unwrap();
    let root = (doc.document_element() == Some(id)).then_some(Key::Root);
    let classes = e.classes().iter().map(|c| Some(Key::Class(c.clone())));
    let attrs = e.attributes().iter().map(|a| Some(Key::Attr(a.name.local.clone())));
    [None, Some(Key::Tag(e.local_name().clone())), e.id().map(|i| Key::Id(i.clone())), root]
        .into_iter()
        .enumerate()
        .filter(|(i, k)| *i == 0 || k.is_some())
        .map(|(_, k)| k)
        .chain(classes)
        .chain(attrs)
}

fn walk(doc: &mut Document, root: NodeId, scope: Scope, targets: &FxHashSet<Option<Key>>, quirks: bool) {
    let all = targets.contains(&None);
    let hit = |n: NodeId| {
        if doc.element(n).is_none() {
            return false;
        }
        if !quirks && targets.len() > 8 {
            return all || keys(doc, n).any(|k| k.is_some() && targets.contains(&k));
        }
        all || targets.iter().flatten().any(|k| k.matches(doc, n, quirks))
    };
    let mut hits = Vec::new();
    let below = |n: NodeId, hits: &mut Vec<NodeId>| hits.extend(doc.composed_descendants(n).filter(|&d| hit(d)));
    let later = || std::iter::successors(doc.next_element(root), |&n| doc.next_element(n));
    match scope {
        Scope::Itself => hits.push(root),
        Scope::Descendants | Scope::Document => below(root, &mut hits),
        Scope::LaterSiblings => hits.extend(later().filter(|&n| hit(n))),
        Scope::SiblingDescendants => later().for_each(|n| below(n, &mut hits)),
    }
    for n in hits {
        doc.mark_style_dirty(n, false);
    }
}

/// The bloom filter entries an element contributes for its descendants.
pub(crate) fn ancestor_hashes(e: El) -> Vec<u32> {
    let mut v = Vec::new();
    e.each_hash(|h| v.push(h));
    v
}
