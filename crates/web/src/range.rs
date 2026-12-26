//! `Range`, `Selection`, `TreeWalker` and `NodeIterator`, and editing on the selection.

use crate::bind::*;
use crate::node::node_type;
use crate::shared::*;
use nw_dom::{Document, MutationRecord, NodeId, NodeKind, PseudoElement};
use nw_js::heap::Tracer;
use nw_layout::{Mark, TextRange};
use nw_js::{Args, Context, Host, JsResult, Object, Value};
use nw_node::events::{EventInit, fire};
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::rc::{Rc, Weak};

/// A position: UTF-16 offset in text, child index in anything else.
pub type Point = (NodeId, u32);

/// Boundary points with their nodes' wrappers, which keep the nodes alive.
struct Data {
    start: RefCell<(Object, u32)>,
    end: RefCell<(Object, u32)>,
}
impl Data {
    fn points(&self) -> (Point, Point) {
        let id = |p: &RefCell<(Object, u32)>| {
            let p = p.borrow();
            (node_of(&(&p.0).into()).unwrap().id, p.1)
        };
        (id(&self.start), id(&self.end))
    }
    fn set(&self, s: &Rc<Shared>, start: Point, end: Point) {
        let old = (self.start.replace((s.wrap(start.0), start.1)), self.end.replace((s.wrap(end.0), end.1)));
        drop(old);
        if !s.selection.highlights.borrow().is_empty() {
            s.hooks.request_frame();
        }
    }
}
struct RangeHost(Rc<Data>);
impl Host for RangeHost {
    fn trace(&self, t: &mut Tracer) {
        t.object(&self.0.start.borrow().0);
        t.object(&self.0.end.borrow().0);
    }
}

#[derive(Default)]
pub struct State {
    /// The selected range and whether its focus is the start.
    selected: RefCell<Option<Object>>,
    backward: Cell<bool>,
    ranges: RefCell<Vec<Weak<Data>>>,
    object: RefCell<Option<Object>>,
    scheduled: Cell<bool>,
    /// A formatting command without selected text waits for what is typed next.
    pub styled: Cell<bool>,
    /// The ranges in `CSS.highlights` by the names there, those of higher priority last.
    highlights: RefCell<Vec<(PseudoElement, Vec<Object>)>>,
}
impl State {
    pub fn clear(&self) {
        self.selected.take();
        self.object.take();
        self.highlights.take();
    }
}
/// For `js/highlight.js`: [[name, …ranges], …]
pub fn set_highlights(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let mut all = Vec::new();
    for l in ctx.iterate_to_vec(args.at(0))? {
        let mut l = ctx.iterate_to_vec(&l)?.into_iter();
        let name = string(ctx, &l.next().unwrap_or_default())?;
        let ranges = l.filter_map(|r| r.as_object().filter(|o| o.host::<RangeHost>().is_some()).cloned()).collect();
        all.push((PseudoElement::highlight(&name), ranges));
    }
    let s = shared(ctx);
    let old = s.selection.highlights.replace(all);
    drop(old);
    s.hooks.request_frame();
    Ok(U)
}
impl Shared {
    pub fn highlighted_text(&self) -> Vec<(TextRange, Mark)> {
        let doc = self.doc();
        let mut out = Vec::new();
        for (which, ranges) in &*self.selection.highlights.borrow() {
            let points = ranges.iter().filter_map(|r| Some(r.host::<RangeHost>()?.0.points()));
            let shown = points.filter(|(a, b)| a != b && doc.is_connected(a.0));
            out.extend(shown.map(|(start, end)| (TextRange { start, end }, Mark::Styled(*which))));
        }
        out
    }
}

// ---------------------------------------------------------------------------------------------
// Positions

pub fn length(doc: &Document, id: NodeId) -> u32 {
    match doc.text(id) {
        Some(t) => utf16_len(t) as u32,
        None => doc.children(id).count() as u32,
    }
}
/// The child of `ancestor` that contains `id`.
fn child_towards(doc: &Document, ancestor: NodeId, id: NodeId) -> Option<NodeId> {
    doc.ancestors_or_self(id).find(|&n| doc.parent(n) == Some(ancestor))
}
pub fn compare(doc: &Document, a: Point, b: Point) -> Option<Ordering> {
    if a.0 == b.0 {
        return Some(a.1.cmp(&b.1));
    }
    if let Some(c) = child_towards(doc, a.0, b.0) {
        return Some(if (doc.child_index(c) as u32) < a.1 { Ordering::Greater } else { Ordering::Less });
    }
    if let Some(c) = child_towards(doc, b.0, a.0) {
        return Some(if (doc.child_index(c) as u32) < b.1 { Ordering::Less } else { Ordering::Greater });
    }
    doc.compare_order(a.0, b.0)
}

fn new_range(ctx: &mut Context, s: &Rc<Shared>, start: Point, end: Point) -> Object {
    let data = Rc::new(Data { start: RefCell::new((s.wrap(start.0), start.1)), end: RefCell::new((s.wrap(end.0), end.1)) });
    let mut all = s.selection.ranges.borrow_mut();
    all.retain(|r| r.strong_count() > 0);
    all.push(Rc::downgrade(&data));
    drop(all);
    s.doc_mut().record_mutations(true);
    ctx.new_host(RangeHost(data), s.proto("Range"))
}

/// Changes the boundaries of all ranges.
fn move_points(s: &Rc<Shared>, f: impl Fn(&Document, &mut Point)) {
    let ranges: Vec<_> = s.selection.ranges.borrow().iter().filter_map(Weak::upgrade).collect();
    for data in ranges {
        let old = data.points();
        let mut new = old;
        for p in [&mut new.0, &mut new.1] {
            f(&s.doc(), p);
        }
        if new != old {
            data.set(s, new.0, new.1);
        }
    }
}
/// Moves range boundaries along with DOM changes.
pub fn adjust(s: &Rc<Shared>, records: &[MutationRecord]) {
    move_points(s, |doc, p| {
        for r in records {
            match r {
                MutationRecord::ChildList { target, added, removed, previous_sibling, .. } => {
                    // A sibling may have moved on since; then the start is a safe guess.
                    let known = previous_sibling.filter(|&n| doc.get(n).is_some() && doc.parent(n) == Some(*target));
                    let index = known.map_or(0, |n| doc.child_index(n) as u32 + 1);
                    if removed.iter().any(|&n| doc.get(n).is_some() && doc.contains(n, p.0)) {
                        *p = (*target, index);
                    } else if p.0 == *target && p.1 > index {
                        let gone = (removed.len() as u32).min(p.1 - index);
                        p.1 = p.1 - gone + added.len() as u32;
                    }
                }
                MutationRecord::CharacterData { target, .. } if p.0 == *target => {}
                _ => continue,
            }
            p.1 = p.1.min(length(doc, p.0));
        }
    });
}
/// `count` units of a text from `at` on are about to be replaced by `added` others.
pub fn text_replaced(s: &Rc<Shared>, id: NodeId, at: u32, count: u32, added: u32) {
    move_points(s, |_, p| {
        if p.0 == id && p.1 > at {
            p.1 = if p.1 <= at + count { at } else { p.1 - count + added };
        }
    });
}
/// What a text has from `at` on is now in `rest`, right after it.
pub fn text_split(s: &Rc<Shared>, id: NodeId, at: u32, rest: NodeId) {
    move_points(s, |doc, p| {
        if p.0 == id && p.1 > at {
            *p = (rest, p.1 - at);
        } else if doc.parent(id) == Some(p.0) && p.1 == doc.child_index(id) as u32 + 1 {
            p.1 += 1;
        }
    });
}
/// The text of `old` is now in `new` from `at` on, and `old` is about to go.
pub fn text_merged(s: &Rc<Shared>, old: NodeId, new: NodeId, at: u32) {
    move_points(s, |doc, p| {
        if p.0 == old {
            *p = (new, at + p.1);
        } else if doc.parent(old) == Some(p.0) && p.1 == doc.child_index(old) as u32 {
            *p = (new, at);
        }
    });
}

// ---------------------------------------------------------------------------------------------
// Contents

/// Text between two points.
fn text_between(doc: &Document, start: Point, end: Point) -> String {
    let mut out = String::new();
    let slice = |id: NodeId, from: u32, to: u32| {
        let t = doc.text(id).unwrap_or("");
        t[byte_at(t, from as usize)..byte_at(t, to.max(from) as usize)].to_owned()
    };
    let root = doc.root_of(start.0);
    if start.0 == end.0 && doc.text(start.0).is_some() {
        return slice(start.0, start.1, end.1);
    }
    let mut next = match doc.text(start.0) {
        Some(_) => {
            out.push_str(&slice(start.0, start.1, u32::MAX));
            doc.next_in(root, start.0)
        }
        None => match doc.children(start.0).nth(start.1 as usize) {
            Some(c) => Some(c),
            None => doc.next_skipping_children(root, start.0),
        },
    };
    while let Some(n) = next {
        if compare(doc, (n, 0), end) != Some(Ordering::Less) {
            break;
        }
        if matches!(doc.node(n).kind, NodeKind::Text(_)) {
            out.push_str(&slice(n, 0, if n == end.0 { end.1 } else { u32::MAX }));
        }
        next = doc.next_in(root, n);
    }
    out
}

/// The part of a node between two points, in bytes for text. None if it is outside.
pub fn clip(doc: &Document, id: NodeId, start: Point, end: Point) -> Option<std::ops::Range<usize>> {
    if compare(doc, (id, length(doc, id)), start) == Some(Ordering::Less) || compare(doc, (id, 0), end) == Some(Ordering::Greater) {
        return None;
    }
    let text = doc.text(id).unwrap_or("");
    let from = if id == start.0 { byte_at(text, start.1 as usize) } else { 0 };
    let to = if id == end.0 { byte_at(text, end.1 as usize) } else { text.len() };
    Some(from..to.max(from))
}

/// Copies or moves everything between two points into a fragment.
pub fn take(ctx: &mut Context, s: &Rc<Shared>, start: Point, end: Point, remove: bool) -> JsResult<NodeId> {
    let fragment = s.doc_mut().create_fragment();
    s.set_owner(&[fragment], s.owner_document(start.0));
    if start == end {
        return Ok(fragment);
    }
    /// Copies part of a text node, cutting it out if asked to.
    fn cut(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, from: u32, to: u32, remove: bool) -> NodeId {
        let text = s.doc().text(id).unwrap_or("").to_owned();
        let range = byte_at(&text, from as usize)..byte_at(&text, to as usize);
        let copy = s.doc_mut().clone_node(id, false);
        s.doc_mut().set_text(copy, &text[range.clone()]);
        if remove {
            s.replace_text(ctx, id, from, to - from, "");
        }
        copy
    }
    if start.0 == end.0 && s.doc().text(start.0).is_some() {
        let copy = cut(ctx, s, start.0, start.1, end.1, remove);
        s.insert(ctx, fragment, copy, None)?;
        return Ok(fragment);
    }
    let (first, middle, last) = {
        let doc = s.doc();
        let common = doc.ancestors_or_self(start.0).find(|&n| doc.contains(n, end.0)).unwrap_or(start.0);
        let first = child_towards(&doc, common, start.0);
        let last = child_towards(&doc, common, end.0);
        let from = first.map_or(start.1, |f| doc.child_index(f) as u32 + 1);
        let to = last.map_or(end.1, |l| doc.child_index(l) as u32);
        let middle: Vec<_> = doc.children(common).skip(from as usize).take(to.saturating_sub(from) as usize).collect();
        (first, middle, last)
    };
    if middle.iter().any(|&n| matches!(s.doc().node(n).kind, NodeKind::Doctype(_))) {
        return Err(exception(ctx, "HierarchyRequestError", "The range contains a doctype."));
    }
    let partial = |ctx: &mut Context, child: NodeId, start: Point, end: Point| -> JsResult<()> {
        let copy = if s.doc().text(child).is_some() {
            cut(ctx, s, child, start.1, end.1, remove)
        } else {
            let copy = s.doc_mut().clone_node(child, false);
            let inner = take(ctx, s, start, end, remove)?;
            s.insert(ctx, copy, inner, None)?;
            copy
        };
        s.insert(ctx, fragment, copy, None)
    };
    if let Some(f) = first {
        let len = length(&s.doc(), f);
        partial(ctx, f, start, (f, len))?;
    }
    for n in middle {
        let n = if remove { n } else { s.doc_mut().clone_node(n, true) };
        s.insert(ctx, fragment, n, None)?;
    }
    if let Some(l) = last {
        partial(ctx, l, (l, 0), end)?;
    }
    Ok(fragment)
}

/// Removes everything between two points. Returns where they collapse to.
pub fn cut_out(ctx: &mut Context, s: &Rc<Shared>, start: Point, end: Point) -> JsResult<(NodeId, Point)> {
    let after = {
        let doc = s.doc();
        if doc.contains(start.0, end.0) {
            start
        } else {
            let top = doc.ancestors_or_self(start.0).take_while(|&n| !doc.contains(n, end.0)).last().unwrap_or(start.0);
            doc.parent(top).map_or(start, |p| (p, doc.child_index(top) as u32 + 1))
        }
    };
    let f = take(ctx, s, start, end, true)?;
    Ok((f, after))
}

/// Inserts a node at a point, splitting text.
pub fn insert_at(ctx: &mut Context, s: &Rc<Shared>, at: Point, node: NodeId) -> JsResult<()> {
    let text = s.doc().text(at.0).map(|t| utf16_len(t) as u32);
    let (parent, before) = match text {
        Some(len) => {
            let Some(parent) = s.doc().parent(at.0) else {
                return Err(exception(ctx, "HierarchyRequestError", "The text node has no parent."));
            };
            let next = s.doc().node(at.0).next_sibling();
            (parent, if at.1 == 0 { Some(at.0) } else if at.1 == len { next } else { Some(s.split_text(ctx, at.0, at.1)?) })
        }
        None => (at.0, s.doc().children(at.0).nth(at.1 as usize)),
    };
    if before == Some(node) {
        return Ok(());
    }
    s.insert(ctx, parent, node, before)
}
/// `insertNode`. Unlike [`insert_at`] it splits text at its ends too, as pages may rely on that.
fn insert_node(ctx: &mut Context, s: &Rc<Shared>, r: &Data, node: NodeId) -> JsResult<()> {
    let (start, end) = r.points();
    let (parent, mut before, is_text) = {
        let doc = s.doc();
        let is_text = doc.node(start.0).is_text();
        let place = if is_text { (doc.parent(start.0), Some(start.0)) } else { (Some(start.0), doc.children(start.0).nth(start.1 as usize)) };
        (place.0.filter(|&p| start.0 != node && doc.can_insert(p, node, place.1)), place.1, is_text)
    };
    let Some(parent) = parent else {
        return Err(exception(ctx, "HierarchyRequestError", "The new node cannot be inserted at the start of the range."));
    };
    if is_text {
        before = Some(s.split_text(ctx, start.0, start.1)?);
    }
    if before == Some(node) {
        before = s.doc().node(node).next_sibling();
    }
    let last = {
        let doc = s.doc();
        if matches!(doc.node(node).kind, NodeKind::Fragment { .. }) { doc.node(node).last_child() } else { Some(node) }
    };
    s.insert(ctx, parent, node, before)?;
    if start == end && let Some(last) = last {
        let after = s.doc().child_index(last) as u32 + 1;
        r.set(s, r.points().0, (parent, after));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The selection

impl Shared {
    /// Start and end of the page's selection.
    pub fn selected_range(&self) -> Option<(Point, Point)> {
        Some(self.selection.selected.borrow().as_ref()?.host::<RangeHost>()?.0.points())
    }
    /// Anchor and focus.
    pub fn anchor_focus(&self) -> Option<(Point, Point)> {
        let (a, b) = self.selected_range()?;
        Some(if self.selection.backward.get() { (b, a) } else { (a, b) })
    }
    pub fn anchor(&self) -> Option<Point> {
        self.anchor_focus().map(|a| a.0)
    }
    pub fn select(self: &Rc<Self>, ctx: &mut Context, anchor: Point, focus: Point) {
        let backward = compare(&self.doc(), focus, anchor) == Some(Ordering::Less);
        let (a, b) = if backward { (focus, anchor) } else { (anchor, focus) };
        if self.selected_range() == Some((a, b)) && self.selection.backward.get() == backward {
            return;
        }
        let r = new_range(ctx, self, a, b);
        self.selection.backward.set(backward);
        self.set_selected(ctx, Some(r));
    }
    fn set_selected(self: &Rc<Self>, ctx: &mut Context, range: Option<Object>) {
        let old = self.selection.selected.replace(range);
        self.selection.styled.set(false);
        drop(old);
        self.selection_changed(ctx, None);
    }
    /// Announces a new selection in a text control, or in the page, in a later task.
    pub fn selection_changed(self: &Rc<Self>, ctx: &mut Context, control: Option<NodeId>) {
        self.hooks.request_frame();
        if self.selection.scheduled.replace(true) {
            return;
        }
        let s = self.clone();
        nw_node::event_loop::EventLoop::of(ctx).add_timer(std::time::Duration::ZERO, false, move |ctx| {
            s.selection.scheduled.set(false);
            let control = control.filter(|&c| s.doc().get(c).is_some());
            let target = control.map_or_else(|| s.document(), |c| s.wrap(c));
            fire(ctx, &target, "Event", "selectionchange", EventInit { bubbles: control.is_some(), ..Default::default() }, &[]);
            if let Some(c) = control {
                let (a, b, _) = crate::editing::selection(&s, c);
                if a != b {
                    fire(ctx, &target, "Event", "select", crate::forms::BUBBLE, &[]);
                }
            }
            Ok(())
        });
    }
}

pub fn selected_text(s: &Rc<Shared>) -> String {
    let Some((a, b)) = s.selected_range() else { return String::new() };
    let doc = s.doc();
    let Some(scope) = common(&doc, a.0, b.0) else { return String::new() };
    let scope = if doc.text(scope).is_some() { doc.parent(scope).unwrap_or(scope) } else { scope };
    drop(doc);
    crate::rendered::text(s, scope, Some((a, b)))
}
/// The selection as HTML, for the clipboard.
pub fn selected_html(ctx: &mut Context, s: &Rc<Shared>) -> String {
    let Some((a, b)) = s.selected_range() else { return String::new() };
    take(ctx, s, a, b, false).map_or(String::new(), |f| s.doc().inner_html(f))
}
pub fn select_all(ctx: &mut Context, s: &Rc<Shared>, id: NodeId) {
    let scope = {
        let doc = s.doc();
        let host = doc.ancestors_or_self(id).filter(|&n| crate::editing::is_editable(&doc, n)).last();
        host.or_else(|| doc.body()).unwrap_or(id)
    };
    let len = length(&s.doc(), scope);
    s.select(ctx, (scope, 0), (scope, len));
}

/// Neighbouring text or line break within an editing host.
fn neighbour(doc: &Document, host: NodeId, at: NodeId, back: bool) -> Option<NodeId> {
    let leaf = |&n: &NodeId| n != at && (doc.text(n).is_some_and(|t| !t.is_empty()) || doc.element(n).is_some_and(|e| e.is("br")));
    let order = |n: &NodeId| doc.compare_order(*n, at) == Some(if back { Ordering::Less } else { Ordering::Greater });
    let mut all = doc.descendants(host).filter(|n| leaf(n) && order(n));
    if back { all.last() } else { all.next() }
}
fn caret_step(s: &Shared, host: NodeId, at: Point, f: &dyn Fn(&str, u32) -> u32) -> Option<Point> {
    let doc = s.doc();
    // Resolve a position between children to the text around it.
    let at = if doc.text(at.0).is_some() {
        at
    } else {
        let before = at.1.checked_sub(1).and_then(|i| doc.children(at.0).nth(i as usize));
        match (before, doc.children(at.0).nth(at.1 as usize)) {
            (Some(n), _) if doc.text(n).is_some() => (n, length(&doc, n)),
            (_, Some(n)) if doc.text(n).is_some() => (n, 0),
            _ => at,
        }
    };
    let text = doc.text(at.0).unwrap_or("");
    let to = f(text, at.1);
    if to != at.1 {
        return Some((at.0, to));
    }
    let back = f("aa", 1) < 1;
    let n = neighbour(&doc, host, at.0, back)?;
    match doc.text(n) {
        Some(t) => {
            let len = utf16_len(t) as u32;
            // Deleting takes a character of the next node; moving goes to its near edge.
            // The gap between two blocks counts as a character itself.
            let same = crate::rich::block_of(&doc, host, at.0) == crate::rich::block_of(&doc, host, n);
            Some((n, match (same, back) {
                (true, true) => f(t, len),
                (true, false) => f(t, 0),
                (false, true) => len,
                (false, false) => 0,
            }))
        }
        None => {
            let (p, i) = (doc.parent(n)?, doc.child_index(n) as u32);
            Some((p, if back { i } else { i + 1 }))
        }
    }
}

/// Selects what Backspace or Delete would remove, unless something is selected already.
pub fn extend_if_collapsed(ctx: &mut Context, s: &Rc<Shared>, host: NodeId, f: impl Fn(&str, u32) -> u32) {
    if let Some((a, b)) = s.anchor_focus()
        && a == b
        && let Some(to) = caret_step(s, host, b, &f)
    {
        s.select(ctx, b, to);
    }
}
pub fn move_caret(ctx: &mut Context, s: &Rc<Shared>, host: NodeId, extend: bool, f: impl Fn(&str, u32) -> u32) {
    if let Some((a, b)) = s.anchor_focus()
        && let Some(to) = caret_step(s, host, b, &f)
    {
        s.select(ctx, if extend { a } else { to }, to);
    }
}

/// Replaces the selection inside an editing host with text; line feeds become `<br>`.
/// Inserts text, with `<br>` for line breaks. Returns where it ends.
pub fn insert_text(ctx: &mut Context, s: &Rc<Shared>, mut at: Point, text: &str) -> JsResult<Point> {
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            let br = s.doc_mut().create_element("br");
            insert_at(ctx, s, at, br)?;
            let (parent, next) = {
                let doc = s.doc();
                (doc.parent(br), doc.node(br).next_sibling())
            };
            let Some(parent) = parent else { return Ok(at) };
            if next.is_none() {
                // The last break in a block needs another one to make an empty line.
                let filler = s.doc_mut().create_element("br");
                s.insert(ctx, parent, filler, None)?;
            }
            at = (parent, s.doc().child_index(br) as u32 + 1);
        }
        if line.is_empty() {
            continue;
        }
        let is_text = s.doc().text(at.0).is_some();
        at = if is_text {
            s.replace_text(ctx, at.0, at.1, 0, line);
            (at.0, at.1 + utf16_len(line) as u32)
        } else {
            // Text replaces the break that kept the block open.
            let filler = {
                let doc = s.doc();
                let next = doc.children(at.0).nth(at.1 as usize);
                next.filter(|&n| doc.element(n).is_some_and(|e| e.is("br")) && doc.node(n).next_sibling().is_none())
            };
            let n = s.doc_mut().create_text(line);
            insert_at(ctx, s, at, n)?;
            if let Some(br) = filler {
                s.remove(ctx, br);
            }
            (n, utf16_len(line) as u32)
        };
    }
    Ok(at)
}

// ---------------------------------------------------------------------------------------------
// Range objects

fn this_range<'a>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a Data> {
    v.as_object().and_then(|o| o.host::<RangeHost>()).map(|r| &*r.0).ok_or_else(|| ctx.type_error("Illegal invocation"))
}
/// `(node, offset)` arguments.
fn point_arg(ctx: &mut Context, args: &[Value], i: usize) -> JsResult<Point> {
    let id = node_arg(ctx, args, i)?;
    let offset = u32_arg(ctx, args, i + 1)?;
    not_doctype(ctx, id)?;
    if offset > length(&shared(ctx).doc(), id) {
        return Err(exception(ctx, "IndexSizeError", &format!("There is no child at offset {offset}.")));
    }
    Ok((id, offset))
}
fn not_doctype(ctx: &mut Context, id: NodeId) -> JsResult<()> {
    match shared(ctx).doc().node(id).kind {
        NodeKind::Doctype(_) => Err(exception(ctx, "InvalidNodeTypeError", "A doctype cannot be part of a range.")),
        _ => Ok(()),
    }
}
/// Whether a node is in the same tree as the range.
fn same_tree(ctx: &mut Context, r: &Data, id: NodeId) -> bool {
    let s = shared(ctx);
    let doc = s.doc();
    doc.root_of(r.points().0.0) == doc.root_of(id)
}
fn compare_point(ctx: &mut Context, r: &Data, p: Point) -> i32 {
    let (s, (a, b)) = (shared(ctx), r.points());
    let doc = s.doc();
    let before = compare(&doc, p, a) == Some(Ordering::Less);
    if before { -1 } else { (compare(&doc, p, b) == Some(Ordering::Greater)) as i32 }
}
fn around(ctx: &mut Context, args: &[Value]) -> JsResult<(Point, Point)> {
    let id = node_arg(ctx, args, 0)?;
    let s = shared(ctx);
    let place = {
        let doc = s.doc();
        doc.parent(id).map(|p| (p, doc.child_index(id) as u32))
    };
    let Some((p, i)) = place else { return Err(exception(ctx, "InvalidNodeTypeError", "The given Node has no parent.")) };
    Ok(((p, i), (p, i + 1)))
}
fn set_start(ctx: &mut Context, r: &Data, p: Point) -> R {
    let s = shared(ctx);
    let end = r.points().1;
    let crossed = matches!(compare(&s.doc(), p, end), Some(Ordering::Greater) | None);
    r.set(&s, p, if crossed { p } else { end });
    Ok(U)
}
fn set_end(ctx: &mut Context, r: &Data, p: Point) -> R {
    let s = shared(ctx);
    let start = r.points().0;
    let crossed = matches!(compare(&s.doc(), start, p), Some(Ordering::Greater) | None);
    r.set(&s, if crossed { p } else { start }, p);
    Ok(U)
}
fn common(doc: &Document, a: NodeId, b: NodeId) -> Option<NodeId> {
    doc.ancestors_or_self(a).find(|&n| doc.contains(n, b))
}
fn rects(s: &Rc<Shared>, r: &Data) -> Vec<nw_gfx::Rect> {
    let (a, b) = r.points();
    s.with_layout(|l, doc| {
        if a == b { l.caret_rect(doc, a).into_iter().collect() } else { l.range_rects(doc, a, b) }
    })
}

fn range_class(ctx: &mut Context, s: &Rc<Shared>) {
    let c = class(ctx, "Range", None, 0, |ctx, _, nt| {
        let proto = ctor_proto(ctx, nt)?;
        let s = shared(ctx);
        let root = s.doc().root();
        let o = new_range(ctx, &s, (root, 0), (root, 0));
        ctx.set_proto(&o, Some(proto))?;
        Ok(o.into())
    });
    constants(ctx, &c.0, &c.1, &[("START_TO_START", 0), ("START_TO_END", 1), ("END_TO_END", 2), ("END_TO_START", 3)]);
    getters(
        ctx,
        &c.1,
        &[
            ("startContainer", |ctx, this, _| Ok((&this_range(ctx, this)?.start.borrow().0).into())),
            ("startOffset", |ctx, this, _| Ok(this_range(ctx, this)?.start.borrow().1.into())),
            ("endContainer", |ctx, this, _| Ok((&this_range(ctx, this)?.end.borrow().0).into())),
            ("endOffset", |ctx, this, _| Ok(this_range(ctx, this)?.end.borrow().1.into())),
            ("collapsed", |ctx, this, _| {
                let (a, b) = this_range(ctx, this)?.points();
                Ok((a == b).into())
            }),
            ("commonAncestorContainer", |ctx, this, _| {
                let (a, b) = this_range(ctx, this)?.points();
                let s = shared(ctx);
                let c = common(&s.doc(), a.0, b.0);
                Ok(node_value(&s, c))
            }),
        ],
    );
    methods(
        ctx,
        &c.1,
        &[
            ("setStart", 2, |ctx, this, args| {
                let (r, p) = (this_range(ctx, this)?, point_arg(ctx, args, 0)?);
                set_start(ctx, r, p)
            }),
            ("setEnd", 2, |ctx, this, args| {
                let (r, p) = (this_range(ctx, this)?, point_arg(ctx, args, 0)?);
                set_end(ctx, r, p)
            }),
            ("setStartBefore", 1, |ctx, this, args| {
                let (r, p) = (this_range(ctx, this)?, around(ctx, args)?);
                set_start(ctx, r, p.0)
            }),
            ("setStartAfter", 1, |ctx, this, args| {
                let (r, p) = (this_range(ctx, this)?, around(ctx, args)?);
                set_start(ctx, r, p.1)
            }),
            ("setEndBefore", 1, |ctx, this, args| {
                let (r, p) = (this_range(ctx, this)?, around(ctx, args)?);
                set_end(ctx, r, p.0)
            }),
            ("setEndAfter", 1, |ctx, this, args| {
                let (r, p) = (this_range(ctx, this)?, around(ctx, args)?);
                set_end(ctx, r, p.1)
            }),
            ("selectNode", 1, |ctx, this, args| {
                let (r, p) = (this_range(ctx, this)?, around(ctx, args)?);
                r.set(&shared(ctx), p.0, p.1);
                Ok(U)
            }),
            ("selectNodeContents", 1, |ctx, this, args| {
                let (r, id) = (this_range(ctx, this)?, node_arg(ctx, args, 0)?);
                not_doctype(ctx, id)?;
                let s = shared(ctx);
                let len = length(&s.doc(), id);
                r.set(&s, (id, 0), (id, len));
                Ok(U)
            }),
            ("collapse", 0, |ctx, this, args| {
                let r = this_range(ctx, this)?;
                let (a, b) = r.points();
                let p = if args.at(0).truthy() { a } else { b };
                r.set(&shared(ctx), p, p);
                Ok(U)
            }),
            ("cloneRange", 0, |ctx, this, _| {
                let (a, b) = this_range(ctx, this)?.points();
                let s = shared(ctx);
                Ok(new_range(ctx, &s, a, b).into())
            }),
            ("cloneContents", 0, |ctx, this, _| {
                let (a, b) = this_range(ctx, this)?.points();
                let s = shared(ctx);
                let f = take(ctx, &s, a, b, false)?;
                Ok(s.wrap(f).into())
            }),
            ("extractContents", 0, |ctx, this, _| {
                let r = this_range(ctx, this)?;
                let (a, b) = r.points();
                let s = shared(ctx);
                let (f, at) = cut_out(ctx, &s, a, b)?;
                r.set(&s, at, at);
                Ok(s.wrap(f).into())
            }),
            ("deleteContents", 0, |ctx, this, _| {
                let r = this_range(ctx, this)?;
                let (a, b) = r.points();
                let s = shared(ctx);
                let at = cut_out(ctx, &s, a, b)?.1;
                r.set(&s, at, at);
                Ok(U)
            }),
            ("insertNode", 1, |ctx, this, args| {
                let (r, id) = (this_range(ctx, this)?, new_node_arg(ctx, args, 0)?);
                insert_node(ctx, &shared(ctx), r, id).map(|_| U)
            }),
            ("surroundContents", 1, |ctx, this, args| {
                let (r, id) = (this_range(ctx, this)?, new_node_arg(ctx, args, 0)?);
                let s = shared(ctx);
                let (a, b) = r.points();
                let (partial, fits) = {
                    let doc = s.doc();
                    let cuts = |x: Point, y: Point| doc.ancestors_or_self(x.0).take_while(|&n| !doc.contains(n, y.0)).any(|n| !doc.node(n).is_text());
                    (cuts(a, b) || cuts(b, a), !matches!(doc.node(id).kind, NodeKind::Document | NodeKind::Doctype(_) | NodeKind::Fragment { .. }))
                };
                if partial {
                    return Err(exception(ctx, "InvalidStateError", "The range contains only a part of a node that is not a text."));
                }
                if !fits {
                    return Err(exception(ctx, "InvalidNodeTypeError", "This kind of node cannot surround others."));
                }
                let (f, at) = cut_out(ctx, &s, a, b)?;
                r.set(&s, at, at);
                let old: Vec<_> = s.doc().children(id).collect();
                old.into_iter().for_each(|n| s.remove(ctx, n));
                insert_node(ctx, &s, r, id)?;
                s.insert(ctx, id, f, None)?;
                let around = around(ctx, args)?;
                r.set(&s, around.0, around.1);
                Ok(U)
            }),
            ("compareBoundaryPoints", 2, |ctx, this, args| {
                let how = u32_arg(ctx, args, 0)? & 0xFFFF;
                let (r, other) = (this_range(ctx, this)?, this_range(ctx, args.at(1))?);
                let ((a, b), (c, d)) = (r.points(), other.points());
                if how > 3 {
                    return Err(exception(ctx, "NotSupportedError", "The comparison method provided is not one of the four supported ones."));
                }
                if !same_tree(ctx, r, c.0) {
                    return Err(exception(ctx, "WrongDocumentError", "The two ranges are not in the same tree."));
                }
                let (x, y) = match how {
                    0 => (a, c),
                    1 => (b, c),
                    2 => (b, d),
                    _ => (a, d),
                };
                let o = compare(&shared(ctx).doc(), x, y);
                Ok((o.map_or(0, |o| o as i32)).into())
            }),
            ("comparePoint", 2, |ctx, this, args| {
                let (r, id) = (this_range(ctx, this)?, node_arg(ctx, args, 0)?);
                if !same_tree(ctx, r, id) {
                    return Err(exception(ctx, "WrongDocumentError", "The point is not in the same tree as the range."));
                }
                let p = point_arg(ctx, args, 0)?;
                Ok(compare_point(ctx, r, p).into())
            }),
            ("isPointInRange", 2, |ctx, this, args| {
                let (r, id) = (this_range(ctx, this)?, node_arg(ctx, args, 0)?);
                if !same_tree(ctx, r, id) {
                    return Ok(false.into());
                }
                let p = point_arg(ctx, args, 0)?;
                Ok((compare_point(ctx, r, p) == 0).into())
            }),
            ("intersectsNode", 1, |ctx, this, args| {
                let (r, id) = (this_range(ctx, this)?, node_arg(ctx, args, 0)?);
                let ((a, b), s) = (r.points(), shared(ctx));
                let whole = s.doc().parent(id).is_none();
                if whole || !same_tree(ctx, r, id) {
                    return Ok((whole && same_tree(ctx, r, id)).into());
                }
                let (x, y) = around(ctx, args)?;
                let doc = s.doc();
                Ok((compare(&doc, x, b) == Some(Ordering::Less) && compare(&doc, y, a) == Some(Ordering::Greater)).into())
            }),
            ("createContextualFragment", 1, |ctx, this, args| {
                let html = str_arg(ctx, args, 0)?;
                let start = this_range(ctx, this)?.points().0.0;
                let s = shared(ctx);
                let context = {
                    let doc = s.doc();
                    doc.ancestors_or_self(start).find(|&n| doc.node(n).is_element()).or_else(|| doc.body())
                };
                let context = context.unwrap_or(start);
                let f = s.fragment(ctx, context, &html, false);
                s.set_scripts_started(f, false);
                Ok(s.wrap(f).into())
            }),
            ("getBoundingClientRect", 0, |ctx, this, _| {
                let r = this_range(ctx, this)?;
                let s = shared(ctx);
                let all = rects(&s, r);
                let union = all.iter().copied().reduce(|a, b| a.union(&b)).unwrap_or_default();
                Ok(crate::view::rect_object(ctx, &s, union))
            }),
            ("getClientRects", 0, |ctx, this, _| {
                let r = this_range(ctx, this)?;
                let s = shared(ctx);
                let all = rects(&s, r);
                Ok(crate::view::rect_list(ctx, &s, all))
            }),
            ("toString", 0, |ctx, this, _| {
                let (a, b) = this_range(ctx, this)?.points();
                Ok(js_str(&text_between(&shared(ctx).doc(), a, b)))
            }),
            ("detach", 0, |_, _, _| Ok(U)),
        ],
    );
    s.classes.borrow_mut().insert("Range", c.1);
}

fn selection_class(ctx: &mut Context, s: &Rc<Shared>) {
    let c = class(ctx, "Selection", None, 0, illegal);
    /// Only what is on the page can be selected.
    fn select(ctx: &mut Context, anchor: Point, focus: Point) -> R {
        let s = shared(ctx);
        let shown = s.doc().is_connected(anchor.0) && s.doc().is_connected(focus.0);
        if shown {
            s.select(ctx, anchor, focus);
        }
        Ok(U)
    }
    fn point(ctx: &mut Context, focus: bool) -> Option<(Value, u32)> {
        let s = shared(ctx);
        let (a, f) = s.anchor_focus()?;
        let p = if focus { f } else { a };
        Some((s.wrap(p.0).into(), p.1))
    }
    fn collapse(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
        let s = shared(ctx);
        if args.at(0).is_nullish() {
            s.set_selected(ctx, None);
            return Ok(U);
        }
        let p = point_arg(ctx, args, 0)?;
        select(ctx, p, p)
    }
    fn clear(ctx: &mut Context, _: &Value, _: &[Value]) -> R {
        let s = shared(ctx);
        if s.selected_range().is_some() {
            s.set_selected(ctx, None);
        }
        Ok(U)
    }
    fn collapse_to(ctx: &mut Context, end: bool) -> R {
        let s = shared(ctx);
        let Some((a, b)) = s.selected_range() else {
            return Err(exception(ctx, "InvalidStateError", "There is no selection."));
        };
        let p = if end { b } else { a };
        s.select(ctx, p, p);
        Ok(U)
    }
    getters(
        ctx,
        &c.1,
        &[
            ("anchorNode", |ctx, _, _| Ok(point(ctx, false).map_or(Value::Null, |p| p.0))),
            ("anchorOffset", |ctx, _, _| Ok(point(ctx, false).map_or(0, |p| p.1).into())),
            ("focusNode", |ctx, _, _| Ok(point(ctx, true).map_or(Value::Null, |p| p.0))),
            ("focusOffset", |ctx, _, _| Ok(point(ctx, true).map_or(0, |p| p.1).into())),
            ("isCollapsed", |ctx, _, _| Ok(shared(ctx).selected_range().is_none_or(|(a, b)| a == b).into())),
            ("rangeCount", |ctx, _, _| Ok((shared(ctx).selected_range().is_some() as i32).into())),
            ("type", |ctx, _, _| {
                Ok(js_str(match shared(ctx).selected_range() {
                    None => "None",
                    Some((a, b)) if a == b => "Caret",
                    _ => "Range",
                }))
            }),
            ("direction", |ctx, _, _| {
                let s = shared(ctx);
                Ok(js_str(match s.selected_range() {
                    Some((a, b)) if a != b => if s.selection.backward.get() { "backward" } else { "forward" },
                    _ => "none",
                }))
            }),
        ],
    );
    methods(
        ctx,
        &c.1,
        &[
            ("getRangeAt", 1, |ctx, _, args| {
                let i = u32_arg(ctx, args, 0)?;
                let range = shared(ctx).selection.selected.borrow().clone();
                match range {
                    Some(r) if i == 0 => Ok(r.into()),
                    _ => Err(exception(ctx, "IndexSizeError", &format!("{i} is not a valid index."))),
                }
            }),
            ("addRange", 1, |ctx, _, args| {
                let start = this_range(ctx, args.at(0))?.points().0;
                let s = shared(ctx);
                if s.selected_range().is_none() && s.doc().is_connected(start.0) {
                    s.selection.backward.set(false);
                    s.set_selected(ctx, args[0].as_object().cloned());
                }
                Ok(U)
            }),
            ("removeRange", 1, |ctx, this, args| {
                let same = shared(ctx).selection.selected.borrow().as_ref() == args.at(0).as_object();
                if same { clear(ctx, this, &[]) } else { Ok(U) }
            }),
            ("removeAllRanges", 0, clear),
            ("empty", 0, clear),
            ("collapse", 1, collapse),
            ("setPosition", 1, collapse),
            ("modify", 0, |ctx, _, args| {
                let mut words = [String::new(), String::new(), String::new()];
                for (i, w) in words.iter_mut().enumerate() {
                    *w = string(ctx, args.at(i))?.to_ascii_lowercase();
                }
                let s = shared(ctx);
                let [alter, to, unit] = words;
                if matches!(&*alter, "move" | "extend") && matches!(&*to, "forward" | "backward" | "left" | "right") {
                    crate::rich::modify(ctx, &s, alter == "extend", matches!(&*to, "backward" | "left"), &unit);
                }
                Ok(U)
            }),
            ("collapseToStart", 0, |ctx, _, _| collapse_to(ctx, false)),
            ("collapseToEnd", 0, |ctx, _, _| collapse_to(ctx, true)),
            ("extend", 1, |ctx, _, args| {
                let (id, s) = (node_arg(ctx, args, 0)?, shared(ctx));
                if !s.doc().is_connected(id) {
                    return Ok(U);
                }
                let Some((anchor, _)) = s.anchor_focus() else {
                    return Err(exception(ctx, "InvalidStateError", "There is no selection to extend."));
                };
                let p = point_arg(ctx, args, 0)?;
                select(ctx, anchor, p)
            }),
            ("setBaseAndExtent", 4, |ctx, _, args| {
                let (a, b) = (point_arg(ctx, args, 0)?, point_arg(ctx, args, 2)?);
                select(ctx, a, b)
            }),
            ("selectAllChildren", 1, |ctx, _, args| {
                let id = node_arg(ctx, args, 0)?;
                not_doctype(ctx, id)?;
                let children = shared(ctx).doc().children(id).count() as u32;
                select(ctx, (id, 0), (id, children))
            }),
            ("containsNode", 1, |ctx, _, args| {
                let partly = args.at(1).truthy();
                let s = shared(ctx);
                let (Some((a, b)), (x, y)) = (s.selected_range(), around(ctx, args)?) else { return Ok(false.into()) };
                let doc = s.doc();
                let less = |p, q| compare(&doc, p, q) == Some(Ordering::Less);
                Ok(if partly { less(x, b) && less(a, y) } else { !less(x, a) && !less(b, y) }.into())
            }),
            ("deleteFromDocument", 0, |ctx, _, _| {
                let s = shared(ctx);
                if let Some((a, b)) = s.selected_range() {
                    let at = cut_out(ctx, &s, a, b)?.1;
                    s.select(ctx, at, at);
                }
                Ok(U)
            }),
            ("toString", 0, |ctx, _, _| Ok(js_str(&selected_text(&shared(ctx))))),
        ],
    );
    s.classes.borrow_mut().insert("Selection", c.1);
}

// ---------------------------------------------------------------------------------------------
// TreeWalker and NodeIterator

struct Walker {
    root: Object,
    current: RefCell<Object>,
    /// `pointerBeforeReferenceNode` of a `NodeIterator`.
    before: Cell<bool>,
    show: u32,
    filter: Value,
}
impl Host for Walker {
    fn trace(&self, t: &mut Tracer) {
        t.object(&self.root);
        t.object(&self.current.borrow());
        t.value(&self.filter);
    }
}
const ACCEPT: i32 = 1;
const REJECT: i32 = 2;
const SKIP: i32 = 3;

fn this_walker<'a>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a Walker> {
    v.as_object().and_then(|o| o.host::<Walker>()).ok_or_else(|| ctx.type_error("Illegal invocation"))
}
impl Walker {
    fn ids(&self) -> (Rc<Shared>, NodeId, NodeId) {
        let id = |o: &Object| node_of(&o.into()).unwrap().id;
        let s = node_of(&(&self.root).into()).unwrap().s.clone();
        (s, id(&self.root), id(&self.current.borrow()))
    }
    fn test(&self, ctx: &mut Context, s: &Rc<Shared>, id: NodeId) -> JsResult<i32> {
        if self.show & (1 << (node_type(&s.doc(), id) - 1)) == 0 {
            return Ok(SKIP);
        }
        let node = [s.wrap(id).into()];
        let r = match &self.filter {
            f if f.is_callable() => ctx.call(f, &U, &node)?,
            f @ Value::Object(_) => ctx.invoke(f, "acceptNode", &node)?,
            _ => return Ok(ACCEPT),
        };
        Ok(num(ctx, &r)? as i32)
    }
    fn found(&self, s: &Rc<Shared>, id: NodeId) -> R {
        let o = s.wrap(id);
        drop(self.current.replace(o.clone()));
        Ok(o.into())
    }
}
type Step = fn(&Document, NodeId) -> Option<NodeId>;
const FIRST: Step = |d, n| d.node(n).first_child();
const LAST: Step = |d, n| d.node(n).last_child();
const NEXT: Step = |d, n| d.node(n).next_sibling();
const PREVIOUS: Step = |d, n| d.node(n).prev_sibling();

/// `firstChild` and `lastChild`: looks through skipped nodes.
fn walk_child(ctx: &mut Context, this: &Value, child: Step, sibling: Step) -> R {
    let w = this_walker(ctx, this)?;
    let (s, _, current) = w.ids();
    let mut node = child(&s.doc(), current);
    while let Some(n) = node {
        match w.test(ctx, &s, n)? {
            ACCEPT => return w.found(&s, n),
            SKIP => {
                let inner = child(&s.doc(), n);
                if inner.is_some() {
                    node = inner;
                    continue;
                }
            }
            _ => {}
        }
        let mut at = n;
        node = loop {
            let doc = s.doc();
            if let Some(next) = sibling(&doc, at) {
                break Some(next);
            }
            match doc.parent(at) {
                Some(p) if p != current => at = p,
                _ => break None,
            }
        };
    }
    Ok(Value::Null)
}
fn walk_sibling(ctx: &mut Context, this: &Value, child: Step, sibling: Step) -> R {
    let w = this_walker(ctx, this)?;
    let (s, root, mut node) = w.ids();
    if node == root {
        return Ok(Value::Null);
    }
    loop {
        let mut next = sibling(&s.doc(), node);
        while let Some(n) = next {
            node = n;
            let r = w.test(ctx, &s, n)?;
            if r == ACCEPT {
                return w.found(&s, n);
            }
            next = if r == REJECT { None } else { child(&s.doc(), n) }.or_else(|| sibling(&s.doc(), n));
        }
        let parent = s.doc().parent(node).filter(|&p| p != root);
        let Some(p) = parent else { return Ok(Value::Null) };
        node = p;
        if w.test(ctx, &s, p)? == ACCEPT {
            return Ok(Value::Null);
        }
    }
}
fn walk_next(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let w = this_walker(ctx, this)?;
    let (s, root, mut node) = w.ids();
    let mut result = ACCEPT;
    loop {
        let next = if result == REJECT { s.doc().next_skipping_children(root, node) } else { s.doc().next_in(root, node) };
        let Some(n) = next else { return Ok(Value::Null) };
        node = n;
        result = w.test(ctx, &s, n)?;
        if result == ACCEPT {
            return w.found(&s, n);
        }
    }
}
fn walk_previous(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let w = this_walker(ctx, this)?;
    let (s, root, mut node) = w.ids();
    while node != root {
        let mut sibling = s.doc().node(node).prev_sibling();
        while let Some(n) = sibling {
            node = n;
            let mut r = w.test(ctx, &s, n)?;
            while r != REJECT {
                let Some(last) = s.doc().node(node).last_child() else { break };
                node = last;
                r = w.test(ctx, &s, last)?;
            }
            if r == ACCEPT {
                return w.found(&s, node);
            }
            sibling = s.doc().node(node).prev_sibling();
        }
        let Some(p) = s.doc().parent(node) else { break };
        node = p;
        if w.test(ctx, &s, p)? == ACCEPT {
            return w.found(&s, p);
        }
    }
    Ok(Value::Null)
}
fn walk_parent(ctx: &mut Context, this: &Value, _: &[Value]) -> R {
    let w = this_walker(ctx, this)?;
    let (s, root, mut node) = w.ids();
    while node != root {
        let Some(p) = s.doc().parent(node) else { break };
        node = p;
        if w.test(ctx, &s, p)? == ACCEPT {
            return w.found(&s, p);
        }
    }
    Ok(Value::Null)
}
fn iterate(ctx: &mut Context, this: &Value, forward: bool) -> R {
    let w = this_walker(ctx, this)?;
    let (s, root, mut node) = w.ids();
    let mut before = w.before.get();
    loop {
        if forward == before {
            before = !before;
        } else {
            let doc = s.doc();
            let next = if forward {
                doc.next_in(root, node)
            } else if node == root {
                None
            } else {
                let mut at = doc.node(node).prev_sibling();
                while let Some(last) = at.and_then(|n| doc.node(n).last_child()) {
                    at = Some(last);
                }
                at.or_else(|| doc.parent(node))
            };
            let Some(n) = next else { return Ok(Value::Null) };
            node = n;
        }
        if w.test(ctx, &s, node)? == ACCEPT {
            w.before.set(before);
            return w.found(&s, node);
        }
    }
}

fn new_walker(ctx: &mut Context, args: &[Value], class: &str) -> R {
    any_node_arg(ctx, args, 0)?;
    let s = shared(ctx);
    let root = args[0].as_object().unwrap().clone();
    let show = if args.at(1).is_undefined() { u32::MAX } else { u32_arg(ctx, args, 1)? };
    let filter = args.at(2).clone();
    let w = Walker { current: RefCell::new(root.clone()), root, before: Cell::new(true), show, filter };
    Ok(ctx.new_host(w, s.proto(class)).into())
}

fn walkers(ctx: &mut Context, s: &Rc<Shared>) {
    let root: nw_js::function::NativeFn = |ctx, this, _| Ok((&this_walker(ctx, this)?.root).into());
    let show: nw_js::function::NativeFn = |ctx, this, _| Ok((this_walker(ctx, this)?.show as f64).into());
    let filter: nw_js::function::NativeFn = |ctx, this, _| {
        let f = this_walker(ctx, this)?.filter.clone();
        Ok(if f.is_undefined() { Value::Null } else { f })
    };
    let current: nw_js::function::NativeFn = |ctx, this, _| Ok((&*this_walker(ctx, this)?.current.borrow()).into());
    let t = class(ctx, "TreeWalker", None, 0, illegal);
    getters(ctx, &t.1, &[("root", root), ("whatToShow", show), ("filter", filter)]);
    accessors(
        ctx,
        &t.1,
        &[("currentNode", current, |ctx, this, args| {
            let (w, node) = (this_walker(ctx, this)?, any_node_arg(ctx, args, 0)?);
            if !Rc::ptr_eq(&node.s, &w.ids().0) {
                return Err(exception(ctx, "NotFoundError", "The node belongs to another window."));
            }
            drop(w.current.replace(args[0].as_object().unwrap().clone()));
            Ok(U)
        })],
    );
    methods(
        ctx,
        &t.1,
        &[
            ("parentNode", 0, walk_parent),
            ("firstChild", 0, |ctx, this, _| walk_child(ctx, this, FIRST, NEXT)),
            ("lastChild", 0, |ctx, this, _| walk_child(ctx, this, LAST, PREVIOUS)),
            ("nextSibling", 0, |ctx, this, _| walk_sibling(ctx, this, FIRST, NEXT)),
            ("previousSibling", 0, |ctx, this, _| walk_sibling(ctx, this, LAST, PREVIOUS)),
            ("nextNode", 0, walk_next),
            ("previousNode", 0, walk_previous),
        ],
    );
    let n = class(ctx, "NodeIterator", None, 0, illegal);
    getters(
        ctx,
        &n.1,
        &[
            ("root", root),
            ("whatToShow", show),
            ("filter", filter),
            ("referenceNode", current),
            ("pointerBeforeReferenceNode", |ctx, this, _| Ok(this_walker(ctx, this)?.before.get().into())),
        ],
    );
    methods(
        ctx,
        &n.1,
        &[
            ("nextNode", 0, |ctx, this, _| iterate(ctx, this, true)),
            ("previousNode", 0, |ctx, this, _| iterate(ctx, this, false)),
            ("detach", 0, |_, _, _| Ok(U)),
        ],
    );
    let f = ctx.new_object();
    for (name, v) in [("FILTER_ACCEPT", 1), ("FILTER_REJECT", 2), ("FILTER_SKIP", 3)] {
        ctx.def(&f, name, v, nw_js::ENUMERABLE);
    }
    ctx.def(&f, "SHOW_ALL", u32::MAX as f64, nw_js::ENUMERABLE);
    for (name, ty) in crate::node::NODE_TYPES.iter().filter(|(n, _)| n.ends_with("_NODE")) {
        ctx.def(&f, format!("SHOW_{}", name.trim_end_matches("_NODE")).as_str(), 1u32 << (ty - 1), nw_js::ENUMERABLE);
    }
    ctx.def(&ctx.global(), "NodeFilter", f, nw_js::HIDDEN);
    let mut classes = s.classes.borrow_mut();
    classes.insert("TreeWalker", t.1);
    classes.insert("NodeIterator", n.1);
}

pub fn setup(ctx: &mut Context, s: &Rc<Shared>) {
    range_class(ctx, s);
    selection_class(ctx, s);
    walkers(ctx, s);
    fn selection(ctx: &mut Context, _: &Value, _: &[Value]) -> R {
        let s = shared(ctx);
        let old = s.selection.object.borrow().clone();
        Ok(old
            .unwrap_or_else(|| {
                let o = ctx.new_object_with_proto(Some(s.proto("Selection")));
                *s.selection.object.borrow_mut() = Some(o.clone());
                o
            })
            .into())
    }
    let html = s.protos.get().expect("classes are set up").document.clone();
    let document = ctx.get_proto(&html).ok().flatten().unwrap_or(html);
    methods(
        ctx,
        &document,
        &[
            ("createRange", 0, |ctx, this, _| {
                let h = this_node(ctx, this)?;
                Ok(new_range(ctx, &h.s, (h.id, 0), (h.id, 0)).into())
            }),
            ("getSelection", 0, |ctx, this, args| {
                let h = this_node(ctx, this)?;
                let shown = h.id == h.s.doc().root();
                if shown { selection(ctx, this, args) } else { Ok(Value::Null) }
            }),
            ("createTreeWalker", 1, |ctx, _, args| new_walker(ctx, args, "TreeWalker")),
            ("createNodeIterator", 1, |ctx, _, args| new_walker(ctx, args, "NodeIterator")),
        ],
    );
    methods(ctx, &ctx.global(), &[("getSelection", 0, selection)]);
}
