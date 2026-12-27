//! The style engine: cascades stylesheets over a document into `ComputedStyle`s.

use crate::animate::{AnimationEngine, AnimationEvent, AnimationTarget, Clock, Update};
use crate::cascade::{Animated, Cascader, Inputs, MetricsFn, Output, keyframe_values};
use crate::css::{Deps, Env};
use crate::dom::STYLE_FLAGS;
use crate::rules::{RuleSet, ancestor_hashes};
use crate::selector::El;
use crate::shadow::FlatCursor;
use crate::style::ComputedStyle;
use crate::selector::SelectorList;
use crate::stylesheet::{DeclarationBlock, FontFace, ImportRule, Keyframe, Keyframes, Origin, PageRule, Rule, StyleRule, StyleSheet, join_url};
use crate::tree::{Document, ElementState, NodeFlags, NodeId, QuirksMode};
use crate::values::{ContainerType, Content, Display, Overflow, Str};
use rustc_hash::{FxHashMap, FxHashSet};
use selectors::bloom::BloomFilter;
use selectors::context::{MatchingContext, MatchingForInvalidation, MatchingMode, NeedsSelectorFlags, SelectorCaches};
use std::rc::{Rc, Weak};
use std::sync::{Mutex, PoisonError};

/// How much work a style change causes, in increasing order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Damage {
    #[default]
    None,
    /// Same geometry.
    Repaint,
    /// Same boxes, new geometry.
    Relayout,
    /// `display`, generated content or similar changed: rebuild this subtree's boxes.
    Rebuild,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PseudoElement {
    Before,
    After,
    Placeholder,
    Selection,
    Marker,
    Backdrop,
    FirstLetter,
    FirstLine,
    FileSelectorButton,
    Scrollbar,
    ScrollbarTrack,
    ScrollbarThumb,
    ScrollbarButton,
    ScrollbarCorner,
    /// `<input type=range>` parts.
    SliderTrack,
    SliderThumb,
    /// `<progress>` parts.
    ProgressBar,
    ProgressValue,
    /// A `::-webkit-` pseudo-element we do not know: valid in selectors, matches nothing.
    Unknown,
    /// `::highlight(name)`, with the place of its name in [`HIGHLIGHTS`].
    Highlight(u32),
}
/// Names of highlights, whichever page they are from.
static HIGHLIGHTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
impl PseudoElement {
    pub fn highlight(name: &str) -> Self {
        let mut all = HIGHLIGHTS.lock().unwrap_or_else(PoisonError::into_inner);
        let at = all.iter().position(|n| n == name).unwrap_or_else(|| {
            all.push(name.to_owned());
            all.len() - 1
        });
        Self::Highlight(at as u32)
    }
    pub(crate) fn highlight_name(index: u32) -> String {
        HIGHLIGHTS.lock().unwrap_or_else(PoisonError::into_inner).get(index as usize).cloned().unwrap_or_default()
    }
    /// Styles for a stretch of text. They change no boxes, and come from the highlight of the parent.
    fn is_highlight(self) -> bool {
        matches!(self, Self::Selection | Self::Highlight(_))
    }
}

/// Everything media queries and viewport units can ask about.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MediaContext {
    pub width: f32,
    pub height: f32,
    /// Device pixels per CSS px.
    pub scale: f32,
    pub dark: bool,
    pub reduced_motion: bool,
    pub print: bool,
}

impl Default for MediaContext {
    fn default() -> Self {
        Self { width: 1280.0, height: 720.0, scale: 1.0, dark: false, reduced_motion: false, print: false }
    }
}

/// Result of `StyleEngine::update`: nodes whose style changed, in document order.
#[derive(Clone, Debug, Default)]
pub struct StyleUpdate {
    pub changed: Vec<(NodeId, Damage)>,
    /// The largest damage in `changed`.
    pub damage: Damage,
}

/// A stylesheet known to the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SheetId(u32);
impl SheetId {
    pub fn number(self) -> u32 {
        self.0
    }
}

struct SheetEntry {
    id: SheetId,
    /// The `<style>` or `<link>` element; `None` for sheets added by script.
    owner: Option<NodeId>,
    /// The document or shadow root the owner is in.
    tree: Option<NodeId>,
    /// Source text or URL, to notice real changes.
    key: String,
    sheet: Rc<StyleSheet>,
    /// The owner's `disabled` attribute. Scripts can change the sheet's own state apart from it.
    disabled: bool,
    /// Changes with every edit; equal versions mean equal sheets.
    version: u64,
    /// A script changed it.
    edited: bool,
    /// Ends with the script's last reference, if one has a say in how long the sheet is needed.
    held: Option<Weak<()>>,
}

impl SheetEntry {
    /// The element is gone. Only scripts may still know the sheet.
    fn detach(&mut self) {
        (self.owner, self.tree) = (None, None);
        self.held.get_or_insert_default();
    }
}

/// Fetches a stylesheet by absolute URL.
pub type Loader = Box<dyn FnMut(&str) -> Option<String>>;

const SIZED: Deps = Deps::VIEWPORT.union(Deps::CONTAINER);

/// A cascade result before animations.
struct Base {
    style: Rc<ComputedStyle>,
    important: Rc<[crate::properties::LonghandId]>,
    inherits: bool,
    /// Has lengths in units of the viewport or a container.
    sized: bool,
}

struct Pseudo {
    which: PseudoElement,
    matched: Rc<[u32]>,
    base: Rc<Base>,
    style: Rc<ComputedStyle>,
}

struct Data {
    generation: u32,
    matched: Rc<[u32]>,
    base: Rc<Base>,
    /// `base` plus running animations.
    style: Rc<ComputedStyle>,
    pseudos: Vec<Pseudo>,
}

/// Work needed for an element, in increasing order.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Need {
    #[default]
    None,
    /// Reapply animations only.
    Animate,
    /// Same rules, new inputs.
    Cascade,
    Match,
}

/// An ancestor that container queries can refer to.
#[derive(Clone)]
struct Container {
    kind: ContainerType,
    names: Rc<[Str]>,
    size: Option<(f32, f32)>,
}

/// One open element during the tree walk.
struct Frame {
    next: FlatCursor,
    style: Rc<ComputedStyle>,
    /// Need of all descendants, and of the children only.
    deep: Need,
    children: Need,
    /// Children that explicitly inherit must be cascaded again.
    changed: bool,
    hashes: Vec<u32>,
    container: bool,
}

/// What a cascaded style can depend on besides the document: the parent, rules and container size.
type SharedKey = (ParentKey, Rc<[u32]>, Option<PseudoElement>, [u32; 2]);

/// The inherited groups of the parent by address and its `display`. The last part is the address of
/// the whole style, set only for elements that explicitly inherit something else.
type ParentKey = ([usize; 6], Display, usize);

#[derive(Default)]
pub struct StyleEngine {
    data: Vec<Option<Box<Data>>>,
    sheets: Vec<SheetEntry>,
    next_sheet: u32,
    versions: u64,
    /// Sheets that belong to the document although no element or script says so.
    added: Vec<SheetId>,
    /// `adoptedStyleSheets` by document or shadow root.
    adopted: FxHashMap<NodeId, Vec<SheetId>>,
    /// Shadow roots whose sheets changed.
    stale: FxHashSet<NodeId>,
    /// `<style>` texts of shadow trees, which often repeat.
    texts: FxHashMap<String, (u64, Rc<StyleSheet>)>,
    rules: Rc<RuleSet>,
    rules_dirty: bool,
    media: Option<MediaContext>,
    loader: Option<Loader>,
    base_url: String,
    /// With `<base>`.
    document_base: String,
    /// Sheets delivered through `provide_sheet`.
    provided: FxHashMap<String, String>,
    missing: Vec<String>,
    /// Remember the source of loaded sheets.
    keep_sources: bool,
    /// Every URL ever put in `missing`.
    requested: FxHashSet<String>,
    sheets_dirty: bool,
    cascader: Cascader,
    animations: AnimationEngine,
    containers: FxHashMap<NodeId, (f32, f32)>,
    /// Parsed presentational hints by their text.
    hints: FxHashMap<String, Rc<DeclarationBlock>>,
    /// Results for elements with the same parent style and rules. `None` if the whole parent
    /// matters. Keeps parents alive so that addresses stay unique.
    shared: FxHashMap<SharedKey, (Rc<ComputedStyle>, Option<Rc<Base>>)>,
    /// Union of what any style depended on.
    deps: Deps,
    /// Root font size and line height.
    root_font: (f32, f32),
}

pub(crate) const PSEUDOS: [PseudoElement; 18] = {
    use PseudoElement::*;
    [
        Before,
        After,
        Placeholder,
        Selection,
        Marker,
        Backdrop,
        FirstLetter,
        FirstLine,
        FileSelectorButton,
        Scrollbar,
        ScrollbarTrack,
        ScrollbarThumb,
        ScrollbarButton,
        ScrollbarCorner,
        SliderTrack,
        SliderThumb,
        ProgressBar,
        ProgressValue,
    ]
};

/// Whether an element can have this pseudo-element at all.
fn has_pseudo(doc: &Document, id: NodeId, which: PseudoElement, style: &ComputedStyle) -> bool {
    let e = doc.element(id).unwrap();
    match which {
        PseudoElement::Before | PseudoElement::After | PseudoElement::Selection | PseudoElement::Highlight(_) => true,
        PseudoElement::FirstLetter | PseudoElement::FirstLine => !matches!(style.layout.display, Display::Inline | Display::Contents),
        PseudoElement::Placeholder => e.is("input") || e.is("textarea"),
        PseudoElement::FileSelectorButton => e.is("input") && e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("file")),
        PseudoElement::Marker => style.layout.display == Display::ListItem,
        PseudoElement::Backdrop => e.state().intersects(ElementState::MODAL | ElementState::POPOVER_OPEN | ElementState::FULLSCREEN),
        PseudoElement::SliderTrack | PseudoElement::SliderThumb => e.is("input") && e.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("range")),
        PseudoElement::ProgressBar | PseudoElement::ProgressValue => e.is("progress"),
        PseudoElement::Unknown => false,
        // The viewport takes its scrollbars from the root or body.
        _ => {
            let l = &style.layout;
            l.overflow_x != Overflow::Visible
                || l.overflow_y != Overflow::Visible
                || e.is("html")
                || e.is("body")
                || e.is("textarea")
                || e.is("select")
        }
    }
}

/// Selector matching state shared by one update.
struct Matcher {
    bloom: Option<Box<BloomFilter>>,
    caches: SelectorCaches,
}

impl Matcher {
    fn run(&mut self, rules: &RuleSet, doc: &Document, id: NodeId, pseudo: Option<PseudoElement>) -> Rc<[u32]> {
        let mode = if pseudo.is_some() { MatchingMode::ForStatelessPseudoElement } else { MatchingMode::Normal };
        let quirks = crate::selector::quirks(doc);
        let mut cx =
            MatchingContext::new(mode, self.bloom.as_deref(), &mut self.caches, quirks, NeedsSelectorFlags::Yes, MatchingForInvalidation::No);
        rules.matching(El::new(doc, id), pseudo, &mut cx).into()
    }
}

fn ua_sheet() -> Rc<StyleSheet> {
    thread_local! {
        static SHEET: Rc<StyleSheet> = Rc::new(StyleSheet::parse(include_str!("ua.css"), Origin::UserAgent));
    }
    SHEET.with(Rc::clone)
}

// ---------------------------------------------------------------------------------------------
// Stylesheets

impl StyleEngine {
    pub fn new() -> Self {
        Self { sheets_dirty: true, root_font: (16.0, 19.2), ..Self::default() }
    }

    /// Called for `<link rel=stylesheet>` and `@import`. URLs it returns `None` for (or all,
    /// without a loader) are listed by `take_missing_sheets` for `provide_sheet`.
    pub fn set_loader(&mut self, loader: Loader) {
        self.loader = Some(loader);
        self.sheets_dirty = true;
    }

    /// Document URL, for resolving relative stylesheet URLs.
    pub fn set_base_url(&mut self, url: &str) {
        self.base_url = url.to_owned();
        self.sheets_dirty = true;
    }

    /// Stylesheets that are needed but not available, once each.
    pub fn take_missing_sheets(&mut self) -> Vec<String> {
        std::mem::take(&mut self.missing)
    }

    pub fn has_sheet(&self, url: &str) -> bool {
        self.provided.contains_key(url)
    }
    pub fn provide_sheet(&mut self, url: &str, css: &str) {
        self.provided.insert(url.to_owned(), css.to_owned());
        self.sheets_dirty = true;
    }

    /// Lookup used for `ex`, `ch`, `cap` and `ic` units.
    pub fn set_font_metrics(&mut self, f: MetricsFn) {
        self.cascader.metrics = Some(f);
        self.rules_dirty = true;
    }

    /// Set a value for `env(name)`.
    pub fn set_environment(&mut self, name: &str, value: &str) {
        self.cascader.environment.insert(name.into(), value.into());
        self.rules_dirty = true;
    }

    /// Add a sheet after those in the document (`insertCSS`).
    pub fn add_sheet(&mut self, sheet: StyleSheet) -> SheetId {
        self.rules_dirty = true;
        let id = self.create_sheet(sheet);
        self.added.push(id);
        id
    }
    /// A sheet that has no effect until some tree adopts it.
    pub fn create_sheet(&mut self, sheet: StyleSheet) -> SheetId {
        self.push_sheet(None, None, String::new(), Rc::new(sheet))
    }
    /// `adoptedStyleSheets` of the document or a shadow root.
    pub fn adopt_sheets(&mut self, doc: &Document, root: NodeId, sheets: Vec<SheetId>) {
        if self.adopted.get(&root).map_or(&[][..], |v| v) == sheets {
            return;
        }
        if root == doc.root() {
            self.rules_dirty = true;
        } else {
            self.stale.insert(root);
            self.adopted.retain(|&n, _| doc.get(n).is_some());
        }
        self.adopted.insert(root, sheets);
    }
    pub fn adopted_sheets(&self, root: NodeId) -> &[SheetId] {
        self.adopted.get(&root).map_or(&[], |v| v)
    }

    /// The `<style>` or `<link>` element of a sheet, while that is in the document.
    pub fn sheet_owner(&self, id: SheetId) -> Option<NodeId> {
        self.sheets.iter().find(|s| s.id == id)?.owner
    }

    pub fn remove_sheet(&mut self, id: SheetId) {
        self.sheets.retain(|s| s.id != id);
        self.added.retain(|s| *s != id);
        self.rules_dirty = true;
    }

    /// The elements of a document or shadow root that have a style sheet, in order.
    pub fn sheet_owners(&self, root: NodeId) -> Vec<NodeId> {
        self.sheets.iter().filter(|s| s.tree == Some(root)).filter_map(|s| s.owner).collect()
    }

    /// All sheets; those of one tree are in order.
    pub fn sheets(&self) -> impl Iterator<Item = (SheetId, Option<NodeId>, &StyleSheet)> {
        self.sheets.iter().map(|s| (s.id, s.owner, &*s.sheet))
    }

    pub fn sheet(&self, id: SheetId) -> Option<&StyleSheet> {
        self.sheets.iter().find(|s| s.id == id).map(|s| &*s.sheet)
    }

    /// The sheet of a `<style>` or `<link>` element.
    pub fn sheet_of(&self, owner: NodeId) -> Option<SheetId> {
        self.sheets.iter().find(|s| s.owner == Some(owner)).map(|s| s.id)
    }

    /// Edit a sheet (`insertRule`, `disabled`, ...). Assumes something changes.
    pub fn sheet_mut(&mut self, id: SheetId) -> Option<&mut StyleSheet> {
        let sheet = self.sheets.iter_mut().find(|s| s.id == id)?;
        self.versions += 1;
        sheet.version = self.versions;
        sheet.edited = true;
        let uses = |l: &Vec<SheetId>| l.contains(&id);
        let trees = self.adopted.iter().filter(|(_, l)| uses(l)).map(|(r, _)| *r).chain(sheet.tree);
        self.stale.extend(trees);
        self.rules_dirty |= uses(&self.added);
        Some(Rc::make_mut(&mut sheet.sheet))
    }

    /// `@font-face` rules in effect.
    pub fn font_faces(&self) -> &[Rc<FontFace>] {
        &self.rules.font_faces
    }

    /// What the `@page` rules say about paper, in the given medium.
    pub fn page_rule(&self, context: &MediaContext) -> PageRule {
        let mut page = PageRule::default();
        for s in self.sheets.iter().filter(|s| s.tree.is_some() || self.added.contains(&s.id)) {
            crate::rules::pages(&s.sheet, context, &mut page);
        }
        page
    }

    fn push_sheet(&mut self, owner: Option<NodeId>, tree: Option<NodeId>, key: String, sheet: Rc<StyleSheet>) -> SheetId {
        let id = SheetId(self.next_sheet);
        self.next_sheet += 1;
        self.versions += 1;
        self.sheets.push(SheetEntry { id, owner, tree, key, disabled: sheet.disabled, sheet, version: self.versions, edited: false, held: None });
        id
    }

    /// Keeps a sheet that is no longer in use for as long as the result exists.
    pub fn hold_sheet(&mut self, id: SheetId) -> Option<Rc<()>> {
        let hold = Rc::new(());
        self.sheets.iter_mut().find(|s| s.id == id)?.held = Some(Rc::downgrade(&hold));
        Some(hold)
    }

    fn load(&mut self, url: &str) -> Option<String> {
        if let Some(css) = self.provided.get(url) {
            return Some(css.clone());
        }
        let css = self.loader.as_mut().and_then(|l| l(url));
        if css.is_none() && self.requested.insert(url.to_owned()) {
            self.missing.push(url.to_owned());
        }
        css
    }

    fn parse(&self, css: &str, url: &str, origin: Origin) -> StyleSheet {
        if self.keep_sources { StyleSheet::parse_kept(css, url, origin) } else { StyleSheet::parse_from(css, url, origin) }
    }

    fn load_imports(&mut self, sheet: &mut StyleSheet, base: &str, depth: u32) {
        for rule in &mut sheet.rules {
            let Rule::Import(import) = rule else { continue };
            if !import.supported || depth >= 16 {
                continue;
            }
            let url = join_url(base, &import.url);
            if import.sheet.is_none() {
                import.sheet = self.load(&url).map(|css| Box::new(self.parse(&css, &url, sheet.origin)));
            }
            if let Some(inner) = &mut import.sheet {
                self.load_imports(inner, &url, depth + 1);
            }
        }
    }

    /// Addresses of the sheets that an element's sheet imports and that are not here.
    pub fn missing_imports(&self, owner: NodeId) -> Vec<String> {
        fn add(sheet: &StyleSheet, base: &str, depth: u32, out: &mut Vec<String>) {
            for rule in &sheet.rules {
                if let Rule::Import(i) = rule
                    && i.supported
                    && depth < 16
                {
                    let url = join_url(base, &i.url);
                    match &i.sheet {
                        Some(s) => add(s, &url, depth + 1, out),
                        None => out.push(url),
                    }
                }
            }
        }
        let mut out = Vec::new();
        if let Some(s) = self.sheets.iter().find(|s| s.owner == Some(owner)) {
            add(&s.sheet, s.sheet.href.as_deref().unwrap_or(&self.document_base), 0, &mut out);
        }
        out
    }

    /// Sync with the `<style>` and `<link>` elements, reusing sheets whose source is unchanged.
    /// `update` does this; call it to see the CSSOM right after a DOM change.
    pub fn sync_sheets(&mut self, doc: &mut Document) {
        let mut trees = std::mem::take(&mut doc.track.sheets_changed);
        if std::mem::take(&mut self.sheets_dirty) {
            trees.extend(doc.shadows.iter().copied().chain([doc.root()]));
        }
        if trees.remove(&doc.root()) {
            self.sync_tree(doc, doc.root());
        }
        for root in trees {
            if doc.get(root).is_some() && doc.is_connected(root) {
                self.sync_tree(doc, root);
            } else {
                self.sheets.iter_mut().filter(|s| s.tree == Some(root)).for_each(SheetEntry::detach);
            }
            self.stale.insert(root);
        }
        let used = |id| self.added.contains(&id) || self.adopted.values().any(|l| l.contains(&id));
        self.sheets.retain(|s| s.tree.is_some() || s.held.as_ref().is_none_or(|h| h.strong_count() > 0) || used(s.id));
    }

    fn sync_tree(&mut self, doc: &Document, root: NodeId) {
        let main = root == doc.root();
        let (mut old, others): (Vec<_>, Vec<_>) = std::mem::take(&mut self.sheets).into_iter().partition(|s| s.tree == Some(root));
        self.sheets = others;
        let mut changed = false;
        let mut base = if main { self.base_url.clone() } else { self.document_base.clone() };
        let mut based = !main;
        let owners: Vec<NodeId> =
            doc.descendants(root).filter(|&n| doc.element(n).is_some_and(|e| matches!(&**e.local_name(), "style" | "link" | "base"))).collect();
        for id in owners {
            let e = doc.element(id).unwrap();
            let link = e.is("link");
            if e.is("base") {
                if let (false, Some(href)) = (based, e.attr("href")) {
                    base = join_url(&self.base_url, href);
                    based = true;
                }
                continue;
            }
            let css_type = e.attr("type").is_none_or(|t| t.is_empty() || t.eq_ignore_ascii_case("text/css"));
            let rel = |name: &str| e.attr("rel").unwrap_or("").split_ascii_whitespace().any(|r| r.eq_ignore_ascii_case(name));
            if !css_type || link && (!rel("stylesheet") || rel("alternate")) {
                continue;
            }
            let key = match (link, e.attr("href")) {
                (true, Some(href)) if !href.is_empty() => join_url(&base, href),
                (true, _) => continue,
                (false, _) => doc.text_content(id),
            };
            let media = e.attr("media").unwrap_or("");
            let disabled = link && e.has_attr("disabled");
            if let Some(i) = old.iter().position(|s| s.owner == Some(id) && s.key == key) {
                let mut entry = old.remove(i);
                changed |= i != 0;
                if entry.sheet.media.css_text() != crate::media::squeeze(media) {
                    Rc::make_mut(&mut entry.sheet).media = crate::media::MediaQueryList::parse(media);
                    self.versions += 1;
                    entry.version = self.versions;
                    changed = true;
                }
                if entry.disabled != disabled {
                    entry.disabled = disabled;
                    Rc::make_mut(&mut entry.sheet).disabled = disabled;
                    self.versions += 1;
                    entry.version = self.versions;
                    changed = true;
                }
                self.sheets.push(entry);
                continue;
            }
            // Every instance of a component brings the same text.
            let repeats = !main && !link && media.is_empty();
            if repeats && let Some((version, sheet)) = self.texts.get(&key).cloned() {
                self.push_sheet(Some(id), Some(root), key, sheet);
                self.sheets.last_mut().unwrap().version = version;
                continue;
            }
            let (mut sheet, from) = if link {
                let Some(css) = self.load(&key) else { continue };
                (self.parse(&css, &key, Origin::Author), key.clone())
            } else {
                (StyleSheet::parse(&key, Origin::Author), base.clone())
            };
            sheet.media = crate::media::MediaQueryList::parse(media);
            sheet.disabled = disabled;
            self.load_imports(&mut sheet, &from, 0);
            let sheet = Rc::new(sheet);
            if repeats {
                if self.texts.len() >= 256 {
                    self.texts.clear();
                }
                self.texts.insert(key.clone(), (self.versions + 1, sheet.clone()));
            }
            self.push_sheet(Some(id), Some(root), key, sheet);
            changed = true;
        }
        changed |= !old.is_empty();
        old.iter_mut().for_each(SheetEntry::detach);
        self.sheets.append(&mut old);
        if main {
            self.document_base = base.clone();
        }
        // Imports may have been provided since.
        let mut sheets = std::mem::take(&mut self.sheets);
        for s in sheets.iter_mut().filter(|s| s.tree == Some(root) || s.tree.is_none()) {
            fn pending(r: &Rule) -> bool {
                matches!(r, Rule::Import(i) if i.supported && i.sheet.as_ref().is_none_or(|s| s.rules.iter().any(pending)))
            }
            if s.sheet.rules.iter().any(pending) {
                let from = s.sheet.href.as_ref().map_or(base.clone(), |h| h.to_string());
                self.load_imports(Rc::make_mut(&mut s.sheet), &from, 0);
                self.versions += 1;
                s.version = self.versions;
                changed = true;
            }
        }
        self.sheets = sheets;
        self.rules_dirty |= changed && main;
    }

    /// The sheets that apply to a tree, with their versions.
    fn sheets_of(&self, root: NodeId) -> Vec<(u64, &StyleSheet)> {
        let own = self.sheets.iter().filter(|s| s.tree == Some(root));
        let adopted = self.adopted_sheets(root).iter().filter_map(|id| self.sheets.iter().find(|s| s.id == *id));
        own.chain(adopted).map(|s| (s.version, &*s.sheet)).collect()
    }

    /// Rebuild what the changed sheets are part of. Returns whether that was everything.
    fn update_rules(&mut self, doc: &mut Document, media: &MediaContext) -> bool {
        let mut stale = std::mem::take(&mut self.stale);
        self.rules_dirty |= stale.remove(&doc.root());
        let mut rules = std::mem::take(&mut self.rules);
        let all = self.rules_dirty || rules.is_stale() || Rc::get_mut(&mut rules).is_none();
        self.rules_dirty = false;
        if all {
            let quirks = doc.quirks_mode() == QuirksMode::Quirks;
            let added = self.added.iter().filter_map(|&id| self.sheet(id));
            let sheets = self.sheets_of(doc.root());
            rules = Rc::new(RuleSet::build(&ua_sheet(), sheets.iter().map(|s| s.1).chain(added), media, quirks));
            stale = doc.shadows.clone();
        }
        if let Some(set) = Rc::get_mut(&mut rules) {
            for root in stale {
                let Some(host) = doc.shadows.contains(&root).then(|| doc.as_shadow(root).unwrap().host()) else {
                    set.remove_tree(root);
                    continue;
                };
                if set.set_tree(root, &self.sheets_of(root), media) {
                    doc.mark_style_dirty(host, true);
                }
            }
        }
        self.rules = rules;
        all
    }
}

// ---------------------------------------------------------------------------------------------
// Updating

impl StyleEngine {
    /// Whether `update` has anything to do for an unchanged media context.
    pub fn needs_update(&self, doc: &Document) -> bool {
        self.rules_dirty || self.sheets_dirty || !self.stale.is_empty() || self.media.is_none() || doc.needs_restyle()
    }

    /// Advance animations to `now`, in seconds on any monotonic clock. Call before `update` in
    /// every frame. Returns whether another frame is needed.
    pub fn tick(&mut self, doc: &mut Document, now: f64) -> bool {
        self.animations.forget_effects(|n| doc.get(n).is_some());
        for node in self.animations.tick(now) {
            if doc.get(node).is_some_and(|n| n.flags.contains(NodeFlags::CONNECTED)) {
                doc.mark_animated(node);
            } else {
                self.animations.remove(node);
            }
        }
        self.animations.running()
    }

    /// Lets keyframes with offsets in `0..=1` act on an element, as `Element.animate` does.
    /// Later ids win. They do nothing until [`Self::set_effect_progress`].
    pub fn set_effect(&mut self, doc: &mut Document, target: AnimationTarget, id: u32, frames: Vec<(f32, String)>, easing: &str) {
        let frame = |(offset, css): (f32, String)| Rule::Keyframe(Keyframe { offsets: vec![offset], style: Rc::new(DeclarationBlock::parse(&css)) });
        let keyframes = Keyframes { name: "".into(), rules: frames.into_iter().map(frame).collect() };
        if doc.get(target.node).is_some() {
            self.animations.set_effect(target, id, keyframes, easing);
            doc.mark_animated(target.node);
        }
    }
    /// `None` takes the effect away for now.
    pub fn set_effect_progress(&mut self, doc: &mut Document, target: AnimationTarget, id: u32, progress: Option<f32>) {
        if self.animations.set_progress(target, id, progress) && doc.get(target.node).is_some() {
            doc.mark_animated(target.node);
        }
    }
    pub fn remove_effect(&mut self, doc: &mut Document, target: AnimationTarget, id: u32) {
        self.animations.remove_effect(target, id);
        if doc.get(target.node).is_some() {
            doc.mark_animated(target.node);
        }
    }

    /// A script moves a CSS transition or animation; without a clock it is cancelled.
    pub fn control_animation(&mut self, doc: &mut Document, target: AnimationTarget, id: u32, now: f64, clock: Option<Clock>) {
        self.animations.control(target, id, now, clock);
        if doc.get(target.node).is_some() {
            doc.mark_animated(target.node);
        }
    }

    pub fn take_animation_events(&mut self) -> Vec<AnimationEvent> {
        self.animations.take_events()
    }

    pub fn animations(&self) -> &AnimationEngine {
        &self.animations
    }

    /// Report the content box size of an element with a `container-type`, after layout. If it
    /// changed, dependent styles become dirty: update and lay out again.
    pub fn set_container_size(&mut self, doc: &mut Document, id: NodeId, width: f32, height: f32) {
        if self.containers.insert(id, (width, height)) == Some((width, height)) {
            return;
        }
        if self.rules.has_containers || self.deps.contains(Deps::CONTAINER) {
            let children: Vec<NodeId> = doc.flat_children(id).collect();
            for c in children {
                doc.mark_style_dirty(c, true);
            }
            // `::before` and `::after` can query the element itself.
            doc.mark_style_dirty(id, false);
        }
    }

    /// Bring styles up to date. Cheap when nothing is dirty.
    pub fn update(&mut self, doc: &mut Document, media: &MediaContext) -> StyleUpdate {
        let mut out = StyleUpdate::default();
        self.sync_sheets(doc);
        let mut deep = Need::None;
        if self.media != Some(*media) {
            let old = self.media.replace(*media);
            self.rules_dirty |= old.is_none() || self.rules.media_flipped(media);
            let resized = old.is_some_and(|o| (o.width, o.height) != (media.width, media.height));
            if resized && self.deps.intersects(SIZED) {
                self.shared.clear();
                self.mark_sized(doc);
            }
            if old.is_some_and(|o| (o.dark, o.scale) != (media.dark, media.scale)) {
                deep = Need::Cascade;
            }
        }
        if (self.rules_dirty || !self.stale.is_empty()) && self.update_rules(doc, media) {
            self.cascader.clear();
            deep = Need::Match;
        }
        if deep != Need::None {
            self.shared.clear();
        }
        for id in std::mem::take(&mut doc.track.removed) {
            if doc.get(id).is_some() {
                self.forget(doc, id, true);
            }
        }
        if deep == Need::Match {
            doc.track.style_changes.clear();
        } else {
            self.rules.clone().invalidate(doc);
        }
        if deep == Need::None && !doc.node(doc.root()).flags.intersects(STYLE_FLAGS) {
            return out;
        }
        self.walk(doc, deep, &mut out);
        out.damage = out.changed.iter().map(|c| c.1).max().unwrap_or_default();
        for &(id, damage) in &out.changed {
            match damage {
                Damage::Rebuild => doc.mark_boxes_dirty(id),
                Damage::Relayout => doc.mark_layout_dirty(id),
                _ => doc.mark_paint_dirty(id),
            }
        }
        out
    }

    /// The elements whose style depends on the size of the viewport need a new one.
    fn mark_sized(&self, doc: &mut Document) {
        for (i, d) in self.data.iter().enumerate() {
            let Some(d) = d else { continue };
            let id = NodeId::new(i, d.generation);
            if doc.get(id).is_none() {
                continue;
            }
            let animated = |pseudo| self.animations.is_animated(AnimationTarget { node: id, pseudo });
            if d.base.sized || animated(None) || d.pseudos.iter().any(|p| p.base.sized || animated(Some(p.which))) {
                doc.mark_style_dirty(id, false);
            }
        }
    }

    fn walk(&mut self, doc: &mut Document, deep: Need, out: &mut StyleUpdate) {
        let mut matcher = Matcher { bloom: Some(Box::new(BloomFilter::new())), caches: SelectorCaches::default() };
        let mut containers: Vec<Container> = Vec::new();
        let initial = Rc::new(ComputedStyle::initial());
        let root = doc.root();
        let subtree = doc.node(root).flags.contains(NodeFlags::STYLE_SUBTREE);
        doc.clear_style_flags(root);
        let first = Frame {
            next: doc.flat_cursor(root),
            style: initial,
            deep: if subtree { Need::Match } else { deep },
            children: Need::None,
            changed: false,
            hashes: Vec::new(),
            container: false,
        };
        // An explicit stack: documents can nest deeper than the native one allows.
        let mut stack = vec![first];
        while let Some(frame) = stack.last_mut() {
            let Some(id) = doc.advance(&mut frame.next) else {
                let done = stack.pop().unwrap();
                let bloom = matcher.bloom.as_mut().unwrap();
                done.hashes.iter().for_each(|h| bloom.remove_hash(*h));
                if done.container {
                    containers.pop();
                }
                continue;
            };
            let node = doc.node(id);
            let flags = node.flags;
            if !node.is_element() {
                if flags.intersects(STYLE_FLAGS) {
                    doc.clear_style_flags(id);
                }
                continue;
            }
            let old = self.data(id);
            let own = if flags.intersects(NodeFlags::STYLE_SUBTREE | NodeFlags::STYLE_DIRTY) || old.is_none() {
                Need::Match
            } else if frame.changed && old.is_some_and(|d| d.base.inherits) {
                Need::Cascade
            } else if flags.contains(NodeFlags::STYLE_ANIMATED) {
                Need::Animate
            } else {
                Need::None
            };
            let need = own.max(frame.deep).max(frame.children);
            let shadow = doc.shadow_root(id);
            let whole = flags.union(shadow.map_or(NodeFlags::empty(), |r| doc.node(r).flags)).contains(NodeFlags::STYLE_SUBTREE);
            let mut deep = if whole { Need::Match } else { frame.deep };
            let parent = frame.style.clone();
            let is_root = stack.len() == 1;
            let (mut children, mut changed) = (Need::None, false);
            if need != Need::None {
                let before = self.data(id).map(|d| d.style.clone());
                let damage = self.restyle(doc, id, need, &parent, is_root, &mut matcher, &containers);
                let style = &self.data(id).unwrap().style;
                if damage > Damage::None {
                    out.changed.push((id, damage));
                }
                // Children of an element that just got a style have none yet.
                if before.is_none() {
                    children = Need::Cascade;
                }
                if let Some(before) = before {
                    changed = !Rc::ptr_eq(&before, style);
                    if changed && (!same_inherited(&before, style) || before.layout.display != style.layout.display) {
                        children = Need::Cascade;
                    }
                    let kind = |s: &ComputedStyle| (s.layout.container_type, s.layout.container_name.clone());
                    if changed && self.rules.has_containers && kind(&before) != kind(style) {
                        deep = deep.max(Need::Cascade);
                    }
                }
                if is_root {
                    let font = (style.font.size, crate::cascade::line_height(&style.font));
                    if font != self.root_font {
                        self.root_font = font;
                        self.shared.clear();
                        deep = deep.max(Need::Cascade);
                    }
                }
            }
            doc.clear_style_flags(id);
            if let Some(r) = shadow {
                doc.clear_style_flags(r);
            }
            let style = self.data(id).unwrap().style.clone();
            if style.layout.display == Display::None {
                self.forget(doc, id, false);
                continue;
            }
            if deep == Need::None && children == Need::None && !changed && !flags.contains(NodeFlags::STYLE_DESCENDANT) {
                continue;
            }
            for c in doc.hidden_children(id) {
                self.forget(doc, c, true);
            }
            let hashes = ancestor_hashes(El::new(doc, id));
            let bloom = matcher.bloom.as_mut().unwrap();
            hashes.iter().for_each(|h| bloom.insert_hash(*h));
            let container = self.container(id, &style);
            let is_container = container.is_some();
            containers.extend(container);
            stack.push(Frame { next: doc.flat_cursor(id), style, deep, children, changed, hashes, container: is_container });
        }
    }

    fn container(&self, id: NodeId, style: &ComputedStyle) -> Option<Container> {
        let l = &style.layout;
        let relevant = l.container_type != ContainerType::Normal || !l.container_name.is_empty();
        relevant.then(|| Container { kind: l.container_type, names: l.container_name.clone(), size: self.containers.get(&id).copied() })
    }

    fn data(&self, id: NodeId) -> Option<&Data> {
        self.data.get(id.index())?.as_deref().filter(|d| d.generation == id.generation())
    }

    /// Drop the styles below a node (and its own with `itself`), for hidden or removed subtrees.
    fn forget(&mut self, doc: &mut Document, id: NodeId, itself: bool) {
        let below = |doc: &Document, n| -> Vec<NodeId> { doc.shadow_root(n).into_iter().chain(doc.children(n)).collect() };
        let mut stack = below(doc, id);
        if itself {
            stack.push(id);
        }
        while let Some(n) = stack.pop() {
            let flagged = doc.node(n).flags.intersects(STYLE_FLAGS);
            let known = self.data(n).is_some();
            if known {
                self.data[n.index()] = None;
                self.animations.remove(n);
                self.containers.remove(&n);
            }
            if flagged {
                doc.clear_style_flags(n);
            }
            if known || flagged || doc.as_shadow(n).is_some() {
                stack.extend(below(doc, n));
            }
        }
    }

    /// Compute one element and its pseudo-elements.
    #[allow(clippy::too_many_arguments)]
    fn restyle(
        &mut self,
        doc: &Document,
        id: NodeId,
        need: Need,
        parent: &Rc<ComputedStyle>,
        root: bool,
        matcher: &mut Matcher,
        containers: &[Container],
    ) -> Damage {
        if self.data.len() <= id.index() {
            self.data.resize_with(id.index() + 1, || None);
        }
        let old = self.data[id.index()].take().filter(|d| d.generation == id.generation());
        let rules = self.rules.clone();
        let target = AnimationTarget { node: id, pseudo: None };
        let matched = match &old {
            Some(o) if need < Need::Match => o.matched.clone(),
            _ => matcher.run(&rules, doc, id, None),
        };
        let input = Subject { doc, id, root, pseudo: None, parent, containers };
        let base = match &old {
            Some(o) if need == Need::Animate => o.base.clone(),
            _ => self.base(&input, &matched, None, false),
        };
        let style = self.animate(&input, target, need, old.as_ref().map(|o| (&*o.base, &o.style)), &base, &matched);
        let mut damage = match &old {
            Some(o) => diff(&o.style, &style),
            None if style.layout.display == Display::None => Damage::None,
            None => Damage::Rebuild,
        };

        let mut pseudos = Vec::new();
        let mut old_pseudos = Vec::new();
        let (generation, old_style) = (id.generation(), old.as_ref().map(|o| o.style.clone()));
        if let Some(o) = old {
            old_pseudos = o.pseudos;
        }
        let mut own_container = Vec::new();
        for &which in &rules.pseudos {
            if style.layout.display == Display::None || !has_pseudo(doc, id, which, &style) {
                continue;
            }
            let old = old_pseudos.iter().position(|p| p.which == which).map(|i| old_pseudos.swap_remove(i));
            let mut matched = match &old {
                Some(o) if need < Need::Match => o.matched.clone(),
                // Known not to match.
                None if need < Need::Match
                    && old_style.as_ref().is_some_and(|s| has_pseudo(doc, id, which, s))
                    && !which.is_highlight() =>
                {
                    continue;
                }
                _ => matcher.run(&rules, doc, id, Some(which)),
            };
            let generated = matches!(which, PseudoElement::Before | PseudoElement::After);
            if generated && !matched.iter().any(|&r| rules.rules[r as usize].has_content) || matched.is_empty() && !which.is_highlight() {
                old_pseudos.extend(old);
                continue;
            }
            if which.is_highlight() {
                // Highlights inherit from the parent's highlight.
                let parent = doc.flat_parent_element(id).and_then(|p| self.data(p));
                let above = parent.and_then(|d| Some((d, d.pseudos.iter().find(|p| p.which == which)?)));
                if let Some((parent, above)) = above.filter(|a| matched.is_empty() || a.1.matched == matched) {
                    matched = above.matched.clone();
                    // Without a color of its own the text keeps the one it has here.
                    if parent.style.text.color == style.text.color {
                        let p = Pseudo { which, matched, base: above.base.clone(), style: above.style.clone() };
                        if old.as_ref().is_none_or(|o| !Rc::ptr_eq(&o.style, &p.style)) {
                            damage = damage.max(Damage::Repaint);
                        }
                        pseudos.push(p);
                        continue;
                    }
                }
                if matched.is_empty() {
                    old_pseudos.extend(old);
                    continue;
                }
            }
            if own_container.is_empty() {
                own_container = containers.to_vec();
                own_container.extend(self.container(id, &style));
            }
            let input = Subject { doc, id, root: false, pseudo: Some(which), parent: &style, containers: &own_container };
            let parent_same = old_style.as_ref().is_some_and(|o| Rc::ptr_eq(o, &style));
            let base = match &old {
                Some(o) if need == Need::Animate && parent_same => o.base.clone(),
                _ => self.base(&input, &matched, None, false),
            };
            let target = AnimationTarget { node: id, pseudo: Some(which) };
            let pseudo_style = self.animate(&input, target, need, old.as_ref().map(|o| (&*o.base, &o.style)), &base, &matched);
            let change = match &old {
                Some(o) => diff(&o.style, &pseudo_style),
                None if which.is_highlight() => Damage::Repaint,
                None => Damage::Rebuild,
            };
            damage = damage.max(change);
            pseudos.push(Pseudo { which, matched, base, style: pseudo_style });
        }
        // Whatever is left has disappeared.
        for p in old_pseudos {
            self.animations.remove_pseudo(AnimationTarget { node: id, pseudo: Some(p.which) });
            damage = damage.max(if p.which.is_highlight() { Damage::Repaint } else { Damage::Rebuild });
        }
        self.data[id.index()] = Some(Box::new(Data { generation, matched, base, style, pseudos }));
        damage
    }

    /// Cascade without animations. `vars` overrides custom properties, `starting` lets
    /// `@starting-style` count.
    fn base(&mut self, s: &Subject, matched: &Rc<[u32]>, animated: Option<&Animated>, starting: bool) -> Rc<Base> {
        let rules = self.rules.clone();
        let rule = |r: u32| &rules.rules[r as usize];
        // Drop rules whose container query does not hold.
        let conditional = |&r: &u32| !rule(r).containers.is_empty() || rule(r).starting;
        let matched = if matched.iter().any(conditional) {
            let holds = |&r: &u32| rule(r).containers.iter().all(|c| s.satisfies(c)) && (starting || !rule(r).starting);
            matched.iter().copied().filter(holds).collect()
        } else {
            matched.clone()
        };
        let element = s.doc.element(s.id).unwrap();
        let (inline, hints) = match s.pseudo {
            None => (element.inline_style().filter(|b| !b.is_empty()), self.hints(s.doc, s.id)),
            Some(_) => (None, None),
        };
        let env = self.env(s);
        let attrs = s.pseudo.is_some() && matched.iter().any(|&r| rules.rules[r as usize].has_content);
        let shareable = !s.root && inline.is_none() && hints.is_none() && animated.is_none() && !attrs && element.language().is_none();
        let p = s.parent;
        let at = |p: *const ()| p as usize;
        let groups = [
            at(Rc::as_ptr(&p.font).cast()),
            at(Rc::as_ptr(&p.text).cast()),
            at(Rc::as_ptr(&p.inherited).cast()),
            at(Rc::as_ptr(&p.svg).cast()),
            at(Rc::as_ptr(&p.vars).cast()),
            at(Rc::as_ptr(&p.own_vars).cast()),
        ];
        let mut key = ((groups, p.layout.display, 0), matched, s.pseudo, [env.cqw.to_bits(), env.cqh.to_bits()]);
        if shareable {
            let mut found = self.shared.get(&key);
            if let Some((_, None)) = found {
                key.0.2 = Rc::as_ptr(p) as usize;
                found = self.shared.get(&key);
            }
            if let Some((_, Some(base))) = found {
                return base.clone();
            }
        }
        let output = self.cascader.cascade(&Inputs {
            rules: &rules,
            matched: &key.1,
            inline,
            hints: hints.as_deref(),
            parent: s.parent,
            root: s.root,
            element: Some(element),
            pseudo: s.pseudo,
            env,
            dark: self.media.is_some_and(|m| m.dark),
            scale: self.media.map_or(1.0, |m| m.scale),
            animated: animated.unwrap_or(&Animated::default()),
        });
        let Output { style, important, inherits, deps } = output;
        self.deps |= deps;
        let base = Rc::new(Base { style: Rc::new(style), important, inherits, sized: deps.intersects(SIZED) });
        if shareable {
            if self.shared.len() > 8192 {
                self.shared.clear();
            }
            if inherits && key.0.2 == 0 {
                self.shared.insert(key.clone(), (s.parent.clone(), None));
                key.0.2 = Rc::as_ptr(p) as usize;
            }
            self.shared.insert(key, (s.parent.clone(), Some(base.clone())));
        }
        base
    }

    fn env(&self, s: &Subject) -> Env {
        let m = self.media.unwrap_or_default();
        let size = |inline_only: bool| {
            let fits = |c: &&Container| c.kind == ContainerType::Size || inline_only && c.kind == ContainerType::InlineSize;
            s.containers.iter().rev().find(fits).and_then(|c| c.size)
        };
        Env {
            rem: self.root_font.0,
            rlh: self.root_font.1,
            vw: m.width,
            vh: m.height,
            cqw: size(true).map_or(m.width, |s| s.0),
            cqh: size(false).map_or(m.height, |s| s.1),
            ..Env::default()
        }
    }

    fn hints(&mut self, doc: &Document, id: NodeId) -> Option<Rc<DeclarationBlock>> {
        let css = crate::hints::css(doc, id);
        if css.is_empty() {
            return None;
        }
        if let Some(b) = self.hints.get(&css) {
            return Some(b.clone());
        }
        if self.hints.len() > 4096 {
            self.hints.clear();
        }
        let block = Rc::new(DeclarationBlock::parse(&css));
        self.hints.insert(css, block.clone());
        Some(block)
    }

    /// Apply transitions and animations. Returns the previous style if the result equals it.
    fn animate(
        &mut self,
        s: &Subject,
        target: AnimationTarget,
        need: Need,
        old: Option<(&Base, &Rc<ComputedStyle>)>,
        base: &Rc<Base>,
        matched: &Rc<[u32]>,
    ) -> Rc<ComputedStyle> {
        let rules = self.rules.clone();
        let mut style = base.style.clone();
        let hidden = style.layout.display == Display::None;
        // What was not visible has nothing to transition from but `@starting-style`.
        let shown = old.filter(|o| o.1.layout.display != Display::None);
        let mut active = if hidden && shown.is_none() {
            false
        } else if need == Need::Animate {
            self.animations.is_animated(target)
        } else {
            let starting = |&r: &u32| rules.rules[r as usize].starting;
            let from = match shown {
                Some(o) => Some(o.0.style.clone()),
                None if matched.iter().any(starting) => Some(self.base(s, matched, None, true).style.clone()),
                None => None,
            };
            self.animations.restyle(&Update {
                target,
                old: from.as_deref(),
                base: &base.style,
                keyframes: &|name| rules.keyframes(s.doc, s.id, name).cloned(),
                properties: &rules.properties,
            })
        };
        if hidden && !self.animations.delays_hiding(target) {
            self.animations.remove_pseudo(target);
            active = false;
        }
        if active {
            let vars = self.animations.custom_values(target, &base.style, &rules.properties);
            let mut animated = Animated { vars, font_size: None };
            let mut under = if animated.vars.is_empty() { base.clone() } else { self.base(s, matched, Some(&animated), false) };
            style = self.run_animations(s, target, &under);
            if style.font.size != under.style.font.size {
                animated.font_size = Some(style.font.size);
                under = self.base(s, matched, Some(&animated), false);
                style = self.run_animations(s, target, &under);
            }
        }
        match old {
            Some((_, old)) if same_style(old, &style) => old.clone(),
            _ => style,
        }
    }

    /// `under` with what transitions and animations make of it.
    fn run_animations(&mut self, s: &Subject, target: AnimationTarget, under: &Base) -> Rc<ComputedStyle> {
        let (env, rules) = (self.env(s), self.rules.clone());
        let Self { animations, cascader, media, .. } = self;
        animations.apply(target, &under.style, &under.important, &mut |block| {
            let inputs = Inputs {
                rules: &rules,
                matched: &[],
                inline: None,
                hints: None,
                parent: s.parent,
                root: false,
                element: s.doc.element(s.id),
                pseudo: s.pseudo,
                env,
                dark: media.is_some_and(|m| m.dark),
                scale: media.map_or(1.0, |m| m.scale),
                animated: &Animated::default(),
            };
            keyframe_values(cascader, &inputs, block, &under.style)
        })
    }
}

/// What a style is computed for.
struct Subject<'a> {
    doc: &'a Document,
    id: NodeId,
    root: bool,
    pseudo: Option<PseudoElement>,
    parent: &'a Rc<ComputedStyle>,
    containers: &'a [Container],
}

impl Subject<'_> {
    fn satisfies(&self, c: &crate::stylesheet::ContainerCondition) -> bool {
        let needs_height = c.condition.needs_height();
        let candidate = self.containers.iter().rev().find(|k| {
            c.name.as_ref().is_none_or(|n| k.names.contains(n))
                && (k.kind == ContainerType::Size || !needs_height && k.kind == ContainerType::InlineSize)
        });
        let Some((kind, (w, h))) = candidate.and_then(|k| Some((k.kind, k.size?))) else { return false };
        c.condition.eval_container(Some(w), (kind == ContainerType::Size).then_some(h))
    }
}

// ---------------------------------------------------------------------------------------------
// Reading styles

/// A sheet, or one that it imports: the places of the `@import` rules that lead there.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SheetRef {
    pub id: SheetId,
    pub imports: Vec<usize>,
}

/// A style rule that applies to an element.
#[derive(Clone, Debug)]
pub struct MatchedRule {
    /// `None` for the built-in sheet.
    pub sheet: Option<SheetRef>,
    pub path: Vec<usize>,
    pub origin: Origin,
    pub rule: StyleRule,
    /// Which of its selectors match.
    pub selectors: Vec<usize>,
}

/// For developer tools.
impl StyleEngine {
    /// From now on, keep the source of sheets that are loaded.
    pub fn keep_sources(&mut self) {
        self.keep_sources = true;
    }

    /// All sheets with those they import. Also returns the owner and a number that changes with
    /// every edit.
    pub fn all_sheets(&self) -> Vec<(SheetRef, Option<NodeId>, u64)> {
        fn add(sheet: &StyleSheet, at: SheetRef, entry: &SheetEntry, out: &mut Vec<(SheetRef, Option<NodeId>, u64)>) {
            out.push((at.clone(), entry.owner, entry.version));
            for (i, r) in sheet.rules.iter().enumerate() {
                if let Rule::Import(ImportRule { sheet: Some(s), .. }) = r {
                    let mut at = at.clone();
                    at.imports.push(i);
                    add(s, at, entry, out);
                }
            }
        }
        let mut out = Vec::new();
        for s in &self.sheets {
            add(&s.sheet, SheetRef { id: s.id, imports: vec![] }, s, &mut out);
        }
        out
    }

    pub fn sheet_at(&self, at: &SheetRef) -> Option<&StyleSheet> {
        at.imports.iter().try_fold(self.sheet(at.id)?, |s, i| match s.rules.get(*i)? {
            Rule::Import(i) => i.sheet.as_deref(),
            _ => None,
        })
    }

    /// The text a sheet was parsed from. `None` if it is unknown or a script changed the sheet.
    pub fn source(&self, at: &SheetRef) -> Option<Rc<str>> {
        let entry = self.sheets.iter().find(|s| s.id == at.id)?;
        let sheet = self.sheet_at(at).filter(|_| !entry.edited)?;
        sheet.source.clone().or_else(|| (sheet.href.is_none() && entry.owner.is_some()).then(|| (&*entry.key).into()))
    }

    /// Replaces the rules of a sheet with those in `css`.
    pub fn set_source(&mut self, at: &SheetRef, css: &str) {
        let base = self.document_base.clone();
        let Some(entry) = self.sheets.iter().position(|s| s.id == at.id) else { return };
        let was_edited = self.sheets[entry].edited;
        let Some(root) = self.sheet_mut(at.id) else { return };
        let sheet = at.imports.iter().try_fold(root, |s, i| match s.rules.get_mut(*i)? {
            Rule::Import(i) => i.sheet.as_deref_mut(),
            _ => None,
        });
        let Some(sheet) = sheet else { return };
        let from = sheet.href.as_ref().map_or(base, |h| h.to_string());
        let mut new = StyleSheet::parse(css, sheet.origin);
        self.load_imports(&mut new, &from, 0);
        let Some(root) = self.sheet_mut(at.id) else { return };
        let sheet = at.imports.iter().fold(root, |s, i| match &mut s.rules[*i] {
            Rule::Import(ImportRule { sheet: Some(s), .. }) => s,
            _ => unreachable!("it was there a moment ago"),
        });
        sheet.rules = new.rules;
        sheet.source = Some(css.into());
        self.sheets[entry].edited = was_edited && !at.imports.is_empty();
    }

    /// The rules for elements or pseudo-elements of them, from the least to the most important.
    pub fn matched_rules(&self, doc: &Document, subjects: impl IntoIterator<Item = (NodeId, Option<PseudoElement>)>) -> Vec<Vec<MatchedRule>> {
        let ua = ua_sheet();
        // The blocks of rules tell where they are from.
        let mut places = FxHashMap::default();
        let mut path = Vec::new();
        for (at, ..) in self.all_sheets() {
            if let Some(s) = self.sheet_at(&at) {
                rule_places(&s.rules, &Some(at), &mut path, None, &mut places);
            }
        }
        rule_places(&ua.rules, &None, &mut path, None, &mut places);
        let mut matcher = Matcher { bloom: None, caches: SelectorCaches::default() };
        let rules_of = |(id, pseudo)| {
            let mut out: Vec<(*const DeclarationBlock, MatchedRule)> = Vec::new();
            for &i in matcher.run(&self.rules, doc, id, pseudo).iter() {
                let flat = &self.rules.rules[i as usize];
                let key = Rc::as_ptr(&flat.block);
                let Some((sheet, path, rule, selectors)) = places.get(&key) else { continue };
                let mut found = vec![];
                // With several matching selectors, the strongest counts.
                if let Some(i) = out.iter().position(|o| o.0 == key) {
                    found = out.remove(i).1.selectors;
                }
                found.extend(selectors.slice().iter().position(|s| *s == flat.selector));
                let rule = StyleRule { rules: vec![], ..(*rule).clone() };
                out.push((key, MatchedRule { sheet: sheet.clone(), path: path.clone(), origin: flat.origin, rule, selectors: found }));
            }
            out.into_iter().map(|o| o.1).collect()
        };
        subjects.into_iter().map(rules_of).collect()
    }

    /// `@keyframes` that an animation name stands for.
    pub fn keyframes(&self, doc: &Document, id: NodeId, name: &str) -> Option<Rc<Keyframes>> {
        self.rules.keyframes(doc, id, name).cloned()
    }
}

type Place<'a> = (Option<SheetRef>, Vec<usize>, &'a StyleRule, SelectorList);
/// Finds the style rules in a list, with their selectors after nesting is resolved.
fn rule_places<'a>(
    rules: &'a [Rule], at: &Option<SheetRef>, path: &mut Vec<usize>, parent: Option<&SelectorList>, out: &mut FxHashMap<*const DeclarationBlock, Place<'a>>,
) {
    for (i, r) in rules.iter().enumerate() {
        path.push(i);
        let mut own = None;
        if let Rule::Style(r) = r {
            let selectors = parent.map_or_else(|| r.selectors.clone(), |p| r.selectors.replace_parent_selector(p));
            out.entry(Rc::as_ptr(&r.style)).or_insert_with(|| (at.clone(), path.clone(), r, selectors.clone()));
            own = Some(selectors);
        }
        if let Some(inner) = r.rules() {
            rule_places(inner, at, path, own.as_ref().or(parent), out);
        }
        path.pop();
    }
}

impl StyleEngine {
    /// Style of an element after `update`. `None` for non-elements and inside `display: none`.
    /// Text nodes use their parent's style.
    pub fn style_of(&self, id: NodeId) -> Option<&Rc<ComputedStyle>> {
        self.data(id).map(|d| &d.style)
    }

    /// `None` when no rule applies or, for `Before`/`After`, when no box is generated.
    pub fn pseudo_style(&self, id: NodeId, pseudo: PseudoElement) -> Option<Rc<ComputedStyle>> {
        let style = &self.data(id)?.pseudos.iter().find(|p| p.which == pseudo)?.style;
        let generated = !matches!(pseudo, PseudoElement::Before | PseudoElement::After)
            || matches!(style.misc.content, Content::Items(_)) && style.layout.display != Display::None;
        generated.then(|| style.clone())
    }

    /// Like `style_of`/`pseudo_style`, but also works inside `display: none` and for
    /// pseudo-elements without a box, as `getComputedStyle` must. Call after `update`.
    pub fn computed_style(&mut self, doc: &Document, id: NodeId, pseudo: Option<PseudoElement>) -> Rc<ComputedStyle> {
        // Style the hidden ancestors from the outside in.
        let mut chain: Vec<NodeId> = doc.flat_ancestors(id).filter(|&n| doc.node(n).is_element()).collect();
        let known = chain.iter().position(|&n| self.data(n).is_some()).unwrap_or(chain.len());
        let mut style = chain.get(known).and_then(|&n| self.data(n)).map_or_else(|| Rc::new(ComputedStyle::initial()), |d| d.style.clone());
        let root = doc.document_element();
        chain.truncate(known);
        let rules = self.rules.clone();
        let mut matcher = Matcher { bloom: None, caches: SelectorCaches::default() };
        for n in chain.into_iter().rev() {
            let matched = matcher.run(&rules, doc, n, None);
            let subject = Subject { doc, id: n, root: Some(n) == root, pseudo: None, parent: &style, containers: &[] };
            style = self.base(&subject, &matched, None, false).style.clone();
        }
        let Some(which) = pseudo else { return style };
        if let Some(p) = self.data(id).and_then(|d| d.pseudos.iter().find(|p| p.which == which)) {
            return p.style.clone();
        }
        let matched = matcher.run(&rules, doc, id, pseudo);
        self.base(&Subject { doc, id, root: false, pseudo, parent: &style, containers: &[] }, &matched, None, false).style.clone()
    }
}

fn same_inherited(a: &ComputedStyle, b: &ComputedStyle) -> bool {
    macro_rules! eq {
        ($($g:ident)*) => { $((Rc::ptr_eq(&a.$g, &b.$g) || a.$g == b.$g))&&* };
    }
    eq!(font text inherited svg vars)
}

fn same_style(a: &ComputedStyle, b: &ComputedStyle) -> bool {
    macro_rules! eq {
        ($($g:ident)*) => { $((Rc::ptr_eq(&a.$g, &b.$g) || a.$g == b.$g))&&* };
    }
    same_inherited(a, b) && eq!(own_vars layout flex background border effects misc animation)
}

/// Compare two groups after making the listed fields equal.
macro_rules! differs_beyond {
    ($a:expr, $b:expr; $($($f:ident).+),*) => {{
        let mut a = (**$a).clone();
        $(a.$($f).+ = $b.$($f).+.clone();)*
        a != **$b
    }};
}

/// What must be redone when an element goes from one style to the other.
fn diff(a: &Rc<ComputedStyle>, b: &Rc<ComputedStyle>) -> Damage {
    if Rc::ptr_eq(a, b) {
        return Damage::None;
    }
    let mut damage = Damage::None;
    let mut raise = |d: Damage| damage = damage.max(d);
    if a.layout != b.layout {
        let (x, y) = (&a.layout, &b.layout);
        let boxes = |l: &crate::style::BoxStyle| (l.display, l.position, l.float, l.content_visibility);
        raise(if boxes(x) != boxes(y) {
            Damage::Rebuild
        } else if differs_beyond!(x, y; z_index, object_fit, object_position) {
            Damage::Relayout
        } else {
            Damage::Repaint
        });
    }
    if a.misc != b.misc {
        let (x, y) = (&a.misc, &b.misc);
        let generated = x.content != y.content
            || (&x.counter_reset, &x.counter_increment, &x.counter_set) != (&y.counter_reset, &y.counter_increment, &y.counter_set)
            || (x.appearance, x.line_clamp) != (y.appearance, y.line_clamp);
        raise(if generated {
            Damage::Rebuild
        } else if differs_beyond!(x, y; decoration_line, decoration_style, decoration_color, decoration_thickness, resize, app_region, touch_action,
            scroll_behavior, overscroll_x, overscroll_y, scroll_margin, scroll_padding, scroll_snap_type, scroll_snap_align, scroll_snap_stop,
            column_rule_style, column_rule_color, stop_color, stop_opacity, flood_color, flood_opacity, vector_effect)
        {
            Damage::Relayout
        } else {
            Damage::Repaint
        });
    }
    if a.inherited != b.inherited {
        let (x, y) = (&a.inherited, &b.inherited);
        let list =
            |i: &crate::style::InheritedStyle| (i.list_style_type.clone(), i.list_style_position, i.list_style_image.clone(), i.quotes.clone());
        raise(if list(x) != list(y) {
            Damage::Rebuild
        } else if differs_beyond!(x, y; visibility, cursor, pointer_events, user_select, color_scheme, accent_color, caret_color, image_rendering,
            scrollbar_color, forced_color_adjust, empty_cells)
        {
            Damage::Relayout
        } else {
            Damage::Repaint
        });
    }
    if a.text != b.text {
        let (x, y) = (&a.text, &b.text);
        raise(if (x.white_space_collapse, x.transform, x.casing) != (y.white_space_collapse, y.transform, y.casing) {
            Damage::Rebuild
        } else if differs_beyond!(x, y; color, shadow, underline_offset, underline_position, skip_ink, fill_color, stroke_width, stroke_color) {
            Damage::Relayout
        } else {
            Damage::Repaint
        });
    }
    if a.font != b.font || a.flex != b.flex {
        raise(Damage::Relayout);
    }
    if a.border != b.border {
        // Only the widths take space.
        raise(if a.border.width != b.border.width { Damage::Relayout } else { Damage::Repaint });
    }
    if a.effects != b.effects {
        // These make an element the containing block of fixed and absolute descendants.
        let holds = |s: &ComputedStyle| {
            let e = &s.effects;
            (e.has_transform(), e.perspective.is_some(), e.filter.is_empty(), e.backdrop_filter.is_empty(), e.will_change, e.transform_style)
        };
        raise(if holds(a) != holds(b) { Damage::Relayout } else { Damage::Repaint });
    }
    if a.svg != b.svg || a.background != b.background {
        raise(Damage::Repaint);
    }
    damage
}
