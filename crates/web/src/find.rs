//! Find in page.

use crate::page::Page;
use crate::range::compare;
use crate::shared::*;
use nw_dom::values::{Display, Visibility};
use nw_dom::{Document, NodeId, StyleEngine};
use nw_gfx::{Color, Rect};
use nw_layout::{Mark, TextRange};
use std::cmp::Ordering;

const OTHERS: Color = Color::rgb(255, 235, 59);
const ACTIVE: Color = Color::rgb(255, 150, 50);

/// A search whose matches are marked.
pub struct Search {
    needle: Vec<char>,
    match_case: bool,
    matches: Vec<TextRange>,
    active: usize,
    /// The field of the page the text is typed in, which is no match.
    field: Option<NodeId>,
    /// DOM version and layout the matches belong to.
    of: (u64, u64),
}

/// What [`Page::find`] found.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Found {
    pub matches: usize,
    /// Counts from 1; 0 if there are none.
    pub active: usize,
    /// Where the active one is, in the viewport.
    pub area: Rect,
}

/// White space is all the same, and so is case unless it matters.
fn fold(c: char, match_case: bool) -> char {
    match c {
        c if c.is_whitespace() => ' ',
        c if match_case => c,
        c => c.to_lowercase().next().unwrap_or(c),
    }
}

/// Text that lines up without a break between blocks, and where each character is from.
#[derive(Default)]
struct Run {
    text: Vec<char>,
    from: Vec<(NodeId, u32, u32)>,
}
impl Run {
    fn push(&mut self, node: NodeId, text: &str, match_case: bool) {
        let mut at = 0;
        for c in text.chars() {
            let (f, end) = (fold(c, match_case), at + c.len_utf16() as u32);
            // White space collapses, soft hyphens do not show.
            if c != '\u{ad}' && !(f == ' ' && self.text.last() == Some(&' ')) {
                self.text.push(f);
                self.from.push((node, at, end));
            }
            at = end;
        }
    }
    /// Adds the matches and starts over.
    fn search(&mut self, needle: &[char], out: &mut Vec<TextRange>) {
        let mut i = 0;
        while i + needle.len() <= self.text.len() {
            if self.text[i..].starts_with(needle) {
                let (first, last) = (self.from[i], self.from[i + needle.len() - 1]);
                out.push(TextRange { start: (first.0, first.1), end: (last.0, last.2) });
                i += needle.len();
            } else {
                i += 1;
            }
        }
        self.text.clear();
        self.from.clear();
    }
}

fn matches(doc: &Document, styles: &StyleEngine, needle: &[char], match_case: bool, field: Option<NodeId>) -> Vec<TextRange> {
    let (mut out, mut run) = (Vec::new(), Run::default());
    let Some(root) = doc.document_element().filter(|_| !needle.is_empty()) else { return out };
    // Elements to enter, and the ends of blocks as `None`.
    let mut todo = vec![Some(root)];
    while let Some(next) = todo.pop() {
        let Some(id) = next else {
            run.search(needle, &mut out);
            continue;
        };
        if let Some(text) = doc.text(id) {
            let shown = doc.parent(id).and_then(|p| styles.style_of(p)).is_some_and(|s| s.inherited.visibility == Visibility::Visible);
            if shown {
                run.push(id, text, match_case);
            }
            continue;
        }
        let Some(e) = doc.element(id) else { continue };
        let Some(style) = styles.style_of(id) else { continue };
        if style.layout.display == Display::None {
            continue;
        }
        if e.is("input") || e.is("textarea") || e.is("select") {
            run.search(needle, &mut out);
            if Some(id) != field && crate::forms::shows_value(e) && style.inherited.visibility == Visibility::Visible {
                run.push(id, &doc.value(id), match_case);
                run.search(needle, &mut out);
            }
            continue;
        }
        if !matches!(style.layout.display, Display::Inline | Display::Contents) || e.is("br") {
            run.search(needle, &mut out);
            todo.push(None);
        }
        let at = todo.len();
        todo.extend(doc.flat_children(id).map(Some));
        todo[at..].reverse();
    }
    run.search(needle, &mut out);
    out
}

impl Shared {
    /// What to mark for a search, looked up again if the page changed.
    pub fn found_text(&self) -> Vec<(TextRange, Mark)> {
        let mut search = self.search.borrow_mut();
        let Some(f) = &mut *search else { return vec![] };
        let doc = self.doc();
        let now = (doc.version(), self.view.epoch.get());
        if f.of != now {
            let old = f.matches.get(f.active).map(|m| m.start).filter(|m| doc.get(m.0).is_some());
            f.matches = matches(&doc, &self.styles.borrow(), &f.needle, f.match_case, f.field);
            f.of = now;
            f.active = old.map_or(0, |old| f.matches.iter().position(|m| compare(&doc, m.start, old) != Some(Ordering::Less)).unwrap_or(0));
        }
        let mark = |(i, m): (usize, &TextRange)| (*m, Mark::Colors(Some(Color::BLACK), if i == f.active { ACTIVE } else { OTHERS }));
        f.matches.iter().enumerate().map(mark).collect()
    }
}

impl Page {
    /// Marks all places with this text and goes to the first one in view, or on to the next one
    /// if this is what the page is being searched for already.
    pub fn find(&mut self, text: &str, forward: bool, match_case: bool) -> Found {
        let s = self.shared();
        s.update_layout();
        s.hooks.request_frame();
        let mut run = Run::default();
        let Some(root) = s.doc().document_element() else { return Found::default() };
        run.push(root, text, match_case);
        let going = s.search.borrow().as_ref().is_some_and(|f| f.needle == run.text && f.match_case == match_case);
        if !going {
            // While typing, the active match stays if it still is one.
            let from = s.search.borrow().as_ref().and_then(|f| f.matches.get(f.active)).map(|m| m.start).or_else(|| s.selected_range().map(|r| r.0));
            let (doc, styles) = (s.doc(), s.styles.borrow());
            // Typing may be ahead of the search.
            let typed = |f: NodeId| { let v = doc.value(f); v.starts_with(text) || !v.is_empty() && text.starts_with(&*v) };
            let field = doc.focused().filter(|&f| doc.element(f).is_some_and(crate::forms::is_text_control) && typed(f));
            let field = field.or(s.search.borrow().as_ref().and_then(|f| f.field));
            let matches = matches(&doc, &styles, &run.text, match_case, field);
            let layout = s.view.layout.borrow();
            let first = matches.iter().position(|m| match from.filter(|f| doc.get(f.0).is_some()) {
                Some(from) => compare(&doc, m.start, from) != Some(Ordering::Less),
                None => layout.range_rects(&doc, m.start, m.end).first().is_some_and(|r| r.y >= 0.0),
            });
            let of = (doc.version(), s.view.epoch.get());
            *s.search.borrow_mut() = Some(Search { needle: run.text, match_case, active: first.unwrap_or(0), matches, field, of });
        } else {
            s.found_text();
            if let Some(f) = &mut *s.search.borrow_mut() {
                let n = f.matches.len().max(1);
                f.active = (f.active + if forward { 1 } else { n - 1 }) % n;
            }
        }
        let search = s.search.borrow();
        let Some((f, m)) = search.as_ref().and_then(|f| Some((f, *f.matches.get(f.active)?))) else { return Found::default() };
        let (matches, active) = (f.matches.len(), f.active + 1);
        let area = || s.with_layout(|l, doc| l.range_rects(doc, m.start, m.end).into_iter().reduce(|a, b| a.union(&b))).unwrap_or_default();
        let place = area();
        // In the middle, if it is not in view already.
        let steps = s.with_layout(|l, doc| {
            let steps = |align| l.reveal(doc, m.start.0, place, align);
            if steps(None).is_empty() { vec![] } else { steps(Some(0.5)) }
        });
        for (n, x, y) in steps {
            s.scroll_node(n, x, y);
        }
        Found { matches, active, area: area() }
    }
    /// Removes the marks. With `select`, the active match becomes the selection.
    pub fn stop_find(&mut self, select: bool) {
        let s = self.shared();
        s.hooks.request_frame();
        let old = s.search.take();
        if let Some(m) = old.filter(|_| select).and_then(|f| f.matches.get(f.active).copied()) {
            self.task(|ctx, s| {
                let id = m.start.0;
                if s.doc().element(id).is_some_and(crate::forms::is_text_control) {
                    s.set_focus(ctx, Some(id), false);
                    s.doc_mut().set_selection(id, m.start.1, m.end.1, nw_dom::SelectionDirection::None);
                } else if s.doc().node(id).is_text() {
                    s.select(ctx, m.start, m.end);
                }
            });
        }
    }
}
