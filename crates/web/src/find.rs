//! Find in page.

use crate::page::Page;
use crate::range::compare;
use crate::shared::*;
use nw_dom::values::{Display, Visibility};
use nw_dom::{Document, Element, NodeId, StyleEngine};
use nw_gfx::{Color, Rect};
use nw_layout::{Mark, TextRange};
use std::cmp::Ordering;
use std::rc::Rc;

const OTHERS: Color = Color::rgb(255, 235, 59);
const ACTIVE: Color = Color::rgb(255, 150, 50);

/// A search in a document whose matches are marked.
pub struct Search {
    needle: Vec<char>,
    match_case: bool,
    matches: Vec<TextRange>,
    /// Unless the active match is in another frame.
    active: Option<usize>,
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

/// What there is to find in a form control. As in Chrome, passwords and what a drop-down list
/// shows are not.
fn control_text(doc: &Document, id: NodeId, e: &Element) -> Vec<(NodeId, String)> {
    if e.is("select") {
        let options = if nw_layout::is_list_box(e) { doc.options(id) } else { vec![] };
        return options.into_iter().map(|o| (o, nw_layout::option_label(doc, o))).collect();
    }
    let value = doc.value(id);
    let text = if value.is_empty() { nw_layout::placeholder(e) } else { Some(value).filter(|_| crate::forms::shows_value(e)) };
    text.into_iter().map(|t| (id, t)).collect()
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
            if Some(id) != field && style.inherited.visibility == Visibility::Visible {
                for (node, text) in control_text(doc, id, e) {
                    run.push(node, &text, match_case);
                    run.search(needle, &mut out);
                }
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
            let old = f.active_match().map(|m| m.start);
            f.matches = matches(&doc, &self.styles.borrow(), &f.needle, f.match_case, f.field);
            f.of = now;
            f.active = old.map(|old| f.first_from(&doc, old).unwrap_or(0));
        }
        let mark = |(i, m): (usize, &TextRange)| (*m, Mark::Colors(Some(Color::BLACK), if Some(i) == f.active { ACTIVE } else { OTHERS }));
        f.matches.iter().enumerate().map(mark).collect()
    }
    fn active_match(&self) -> Option<TextRange> {
        self.search.borrow().as_ref()?.active_match()
    }
    fn start_search(&self, needle: &[char], match_case: bool, text: &str) {
        self.update_layout();
        let (doc, styles) = (self.doc(), self.styles.borrow());
        // Typing may be ahead of the search.
        let typed = |f: NodeId| { let v = doc.value(f); v.starts_with(text) || !v.is_empty() && text.starts_with(&*v) };
        let field = doc.focused().filter(|&f| doc.element(f).is_some_and(crate::forms::is_text_control) && typed(f));
        let field = field.or(self.search.borrow().as_ref().and_then(|f| f.field));
        let matches = matches(&doc, &styles, needle, match_case, field);
        let of = (doc.version(), self.view.epoch.get());
        *self.search.borrow_mut() = Some(Search { needle: needle.into(), match_case, active: None, matches, field, of });
    }
    /// Scrolls until an area of a node is in view, in the middle if it was not. Returns where it
    /// is then, as seen from around all frames.
    fn bring_into_view(&self, id: NodeId, area: &dyn Fn() -> Rect) -> Rect {
        let place = area();
        let steps = self.with_layout(|l, doc| {
            let steps = |align| l.reveal(doc, id, place, align);
            if steps(None).is_empty() { vec![] } else { steps(Some(0.5)) }
        });
        for (n, x, y) in steps {
            self.scroll_node(n, x, y);
        }
        match self.hooks.outer.as_ref().and_then(|o| Some((o.s.upgrade()?, o.element))) {
            Some((s, frame)) => s.bring_into_view(frame, &|| {
                let at = s.content_rect(frame).unwrap_or_default();
                area().translate(at.x, at.y)
            }),
            None => area(),
        }
    }
}
impl Search {
    fn active_match(&self) -> Option<TextRange> {
        self.matches.get(self.active?).copied()
    }
    /// The first match at a place or after it
    fn first_from(&self, doc: &Document, place: (NodeId, u32)) -> Option<usize> {
        doc.get(place.0)?;
        self.matches.iter().position(|m| compare(doc, m.start, place) != Some(Ordering::Less))
    }
}

impl Page {
    /// Marks all places with this text and goes to the first one in view, or on to the next one
    /// if this is what the page is being searched for already. Frames come after the page.
    pub fn find(&mut self, text: &str, forward: bool, match_case: bool) -> Found {
        let all = self.shared().documents();
        let mut run = Run::default();
        run.push(all[0].doc().root(), text, match_case);
        let going = |s: &Rc<Shared>| s.search.borrow().as_ref().is_some_and(|f| f.needle == run.text && f.match_case == match_case);
        // The active match by document and place there.
        let old = all.iter().enumerate().find_map(|(i, s)| Some((i, s.active_match()?.start)));
        // How many to go on from the first match at the old place.
        let (mut from, mut step) = (old, 0);
        if all.iter().all(going) {
            all.iter().for_each(|s| drop(s.found_text()));
            step = if forward { 1 } else { -1 };
        } else {
            // While typing, the active match stays if it still is one.
            all.iter().for_each(|s| s.start_search(&run.text, match_case, text));
            from = old.or_else(|| Some((0, all[0].selected_range()?.0)));
        }
        let counts: Vec<_> = all.iter().map(|s| s.search.borrow().as_ref().map_or(0, |f| f.matches.len())).collect();
        let matches = counts.iter().sum::<usize>();
        if matches == 0 {
            return Found::default();
        }
        let (i, place) = from.map_or((0, None), |(i, place)| (i, Some(place)));
        let first = all[i].with_layout(|l, doc| {
            let search = all[i].search.borrow();
            let f = search.as_ref()?;
            match place {
                Some(p) => f.first_from(doc, p),
                None => f.matches.iter().position(|m| l.range_rects(doc, m.start, m.end).first().is_some_and(|r| r.y >= 0.0)),
            }
        });
        let index = counts[..i].iter().sum::<usize>() + first.unwrap_or(counts[i]);
        let active = (index as isize + step).rem_euclid(matches as isize) as usize;
        let mut before = 0;
        let mut area = Rect::default();
        for (s, n) in all.iter().zip(counts) {
            if let Some(f) = &mut *s.search.borrow_mut() {
                f.active = active.checked_sub(before).filter(|&k| k < n);
            }
            before += n;
            s.hooks.request_frame();
            if let Some(m) = s.active_match() {
                let place = || s.with_layout(|l, doc| l.range_rects(doc, m.start, m.end).into_iter().reduce(|a, b| a.union(&b))).unwrap_or_default();
                area = s.bring_into_view(m.start.0, &place);
            }
        }
        Found { matches, active: active + 1, area }
    }
    /// Removes the marks. With `select`, the active match becomes the selection.
    pub fn stop_find(&mut self, select: bool) {
        for s in self.shared().documents() {
            s.hooks.request_frame();
            let old = s.search.take();
            let Some(m) = old.filter(|_| select).and_then(|f| f.active_match()) else { continue };
            self.task(|ctx, _| {
                let (s, id) = (&s, m.start.0);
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
