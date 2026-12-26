//! Editing of `contenteditable` elements: typing, line and block breaks, deleting, undo.
//! Formatting commands are in `js/format.js`.

use crate::bind::*;
use crate::editing::{self, Snapshot};
use crate::html::is_block;
use crate::input::Key;
use crate::range::{self, Point};
use crate::shared::*;
use nw_dom::{Document, NodeId, SelectionDirection};
use nw_js::{Args, Context, JsResult, Value};
use std::cmp::Ordering;
use std::rc::Rc;

pub fn block_of(doc: &Document, host: NodeId, id: NodeId) -> Option<NodeId> {
    doc.ancestors_or_self(id).take_while(|&n| n != host).find(|&n| is_block(doc, n))
}

// Positions that survive replacing the content: text counts by its length, line breaks and the
// start of blocks as one.

fn weight(doc: &Document, id: NodeId) -> u32 {
    match doc.text(id) {
        Some(t) => utf16_len(t) as u32,
        None => (is_block(doc, id) || doc.element(id).is_some_and(|e| e.is("br"))) as u32,
    }
}
fn offset_of(doc: &Document, host: NodeId, p: Point) -> u32 {
    let mut sum = 0;
    for n in doc.descendants(host) {
        if n == p.0 && doc.text(n).is_some() {
            return sum + p.1;
        }
        if range::compare(doc, (n, 0), p) == Some(Ordering::Greater) {
            break;
        }
        sum += weight(doc, n);
    }
    sum
}
fn point_at(doc: &Document, host: NodeId, mut offset: u32) -> Point {
    for n in doc.descendants(host) {
        let w = weight(doc, n);
        if doc.text(n).is_some() && offset <= w {
            return (n, offset);
        }
        if offset == 0 && w > 0 {
            return doc.parent(n).map_or((host, 0), |p| (p, doc.child_index(n) as u32));
        }
        offset -= w;
    }
    (host, range::length(doc, host))
}

pub fn snapshot(s: &Shared, host: NodeId) -> Snapshot {
    let doc = s.doc();
    let selection = selected(s, host).map_or((0, 0), |(a, b)| (offset_of(&doc, host, a), offset_of(&doc, host, b)));
    Snapshot { value: doc.inner_html(host), selection: (selection.0, selection.1, SelectionDirection::None) }
}
pub fn restore(ctx: &mut Context, s: &Rc<Shared>, host: NodeId, step: &Snapshot) {
    s.set_inner_html(ctx, host, &step.value);
    let (a, b) = {
        let doc = s.doc();
        (point_at(&doc, host, step.selection.0), point_at(&doc, host, step.selection.1))
    };
    s.select(ctx, a, b);
}

/// The selection, if it is inside the host.
fn selected(s: &Shared, host: NodeId) -> Option<(Point, Point)> {
    let doc = s.doc();
    s.selected_range().filter(|(a, b)| doc.contains(host, a.0) && doc.contains(host, b.0))
}

/// Puts the caret at the start of an element that is edited, unless the selection is there already.
pub fn focused(ctx: &mut Context, s: &Rc<Shared>, host: NodeId) {
    if selected(s, host).is_none() {
        let p = {
            let doc = s.doc();
            let mut n = host;
            let first = |n| doc.children(n).next();
            while let Some(c) = first(n).filter(|&c| doc.text(c).is_some() || first(c).is_some()) {
                n = c;
            }
            (n, 0)
        };
        s.select(ctx, p, p);
    }
}

/// Announces and makes a change. `f` gets the selected part and returns where the caret goes.
fn change(
    ctx: &mut Context,
    s: &Rc<Shared>,
    host: NodeId,
    kind: &'static str,
    text: &str,
    f: impl FnOnce(&mut Context, (Point, Point)) -> JsResult<Point>,
) -> bool {
    let data = matches!(kind, "insertText" | "insertCompositionText" | "insertFromPaste").then_some(text);
    if !editing::before_input(ctx, s, host, kind, data) {
        return false;
    }
    let (start, end) = selected(s, host).unwrap_or_else(|| {
        let len = range::length(&s.doc(), host);
        ((host, len), (host, len))
    });
    if start == end && text.is_empty() && kind.starts_with("delete") {
        return false;
    }
    let at = {
        let doc = s.doc();
        (offset_of(&doc, host, start), offset_of(&doc, host, end))
    };
    editing::remember(s, host, kind, at, text, || snapshot(s, host));
    match f(ctx, (start, end)) {
        Ok(p) => s.select(ctx, p, p),
        Err(e) => nw_node::event_loop::report_uncaught(ctx, &e),
    }
    editing::after_input(ctx, s, host, kind, data);
    s.selection_changed(ctx, None);
    true
}

pub fn insert(ctx: &mut Context, s: &Rc<Shared>, host: NodeId, text: &str, kind: &'static str) -> bool {
    change(ctx, s, host, kind, text, |ctx, (start, end)| {
        let styled = s.selection.styled.get() && !text.contains('\n');
        let at = clear(ctx, s, host, start, end)?;
        let end = range::insert_text(ctx, s, at, text)?;
        let from = end.1.checked_sub(utf16_len(text) as u32).filter(|_| styled && !text.is_empty() && s.doc().text(end.0).is_some());
        let Some(from) = from else { return Ok(end) };
        let args = [s.wrap(host).into(), s.wrap(end.0).into(), from.into(), end.1.into()];
        let at = format_part(ctx, "typed", &args)?;
        let at = ctx.list_from_array_like(&at)?;
        point(ctx, &at)
    })
}
/// `execCommand('insertHTML')`, or pasting, which leaves out what could run or change the page.
pub fn insert_html(ctx: &mut Context, s: &Rc<Shared>, host: NodeId, html: &str, pasted: bool) -> bool {
    change(ctx, s, host, if pasted { "insertFromPaste" } else { "insertHTML" }, html, |ctx, (start, end)| {
        let at = clear(ctx, s, host, start, end)?;
        let f = s.fragment(ctx, host, html, false);
        if pasted {
            clean(&mut s.doc_mut(), f);
        }
        let Some(last) = s.doc().node(f).last_child() else { return Ok(at) };
        range::insert_at(ctx, s, at, f)?;
        let doc = s.doc();
        Ok(if doc.text(last).is_some() { (last, range::length(&doc, last)) } else { after(&doc, last) })
    })
}
/// Removes scripts, styles, comments and handlers.
fn clean(doc: &mut Document, root: NodeId) {
    let all: Vec<NodeId> = doc.descendants(root).collect();
    for n in all {
        if doc.get(n).is_none() {
            continue;
        }
        let Some(e) = doc.element(n) else {
            if !doc.node(n).is_text() {
                doc.remove(n);
            }
            continue;
        };
        if ["script", "style", "meta", "link", "title", "base", "iframe", "object", "embed", "template"].iter().any(|t| e.is(t)) {
            doc.remove(n);
            continue;
        }
        let bad = |name: &str, v: &str| name.starts_with("on") || matches!(name, "href" | "src" | "action" | "formaction") && v.trim_start().to_ascii_lowercase().starts_with("javascript:");
        let names: Vec<String> = e.attributes().iter().filter(|a| bad(&a.name.local, &a.value)).map(|a| a.name.local.to_string()).collect();
        for name in names {
            doc.remove_attribute(n, &name);
        }
    }
}
fn after(doc: &Document, id: NodeId) -> Point {
    doc.parent(id).map_or((id, 0), |p| (p, doc.child_index(id) as u32 + 1))
}

/// Deletes between two points and joins the blocks they were in.
fn clear(ctx: &mut Context, s: &Rc<Shared>, host: NodeId, start: Point, end: Point) -> JsResult<Point> {
    if start == end {
        return Ok(start);
    }
    let blocks = {
        let doc = s.doc();
        (block_of(&doc, host, start.0), block_of(&doc, host, end.0))
    };
    let (_, rest) = range::cut_out(ctx, s, start, end)?;
    // Keep typing in the text the selection started in.
    let at = if s.doc().text(start.0).is_some() { start } else { rest };
    if let (Some(a), Some(b)) = blocks
        && a != b
    {
        join(ctx, s, host, a, b)?;
    }
    Ok(at)
}
/// Moves the content of block `b` to the end of block `a`.
fn join(ctx: &mut Context, s: &Rc<Shared>, host: NodeId, a: NodeId, b: NodeId) -> JsResult<()> {
    let (filler, moved, nested) = {
        let doc = s.doc();
        let last = doc.node(a).last_child().filter(|&n| doc.element(n).is_some_and(|e| e.is("br")));
        (last, doc.children(b).collect::<Vec<_>>(), doc.contains(b, a) || doc.contains(a, b))
    };
    if nested {
        return Ok(());
    }
    if let Some(br) = filler {
        s.remove(ctx, br);
    }
    for n in moved {
        s.insert(ctx, a, n, None)?;
    }
    // Containers that are empty now go too, like a list that lost its only item.
    let mut gone = b;
    loop {
        let parent = s.doc().parent(gone);
        s.remove(ctx, gone);
        match parent {
            Some(p) if p != host && s.doc().node(p).first_child().is_none() => gone = p,
            _ => return Ok(()),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Formatting

/// Calls a function of `js/format.js`.
fn format_part(ctx: &mut Context, name: &str, args: &[Value]) -> R {
    let part = crate::script::part(ctx, "format")?;
    let f = ctx.get(&part, name)?;
    ctx.call(&f, &U, args)
}
fn point(ctx: &mut Context, v: &[Value]) -> JsResult<Point> {
    let id = this_node(ctx, v.at(0))?.id;
    Ok((id, num(ctx, v.at(1))? as u32))
}

/// What `js/format.js` needs besides the DOM.
pub const NATIVE: Methods = &[
    // (host, input type, data): announces a change; false if the page does not want it.
    ("announce", 3, |ctx, _, args| {
        let (host, kind, data) = change_args(ctx, args)?;
        Ok(editing::before_input(ctx, &shared(ctx), host, &kind, data.as_deref()).into())
    }),
    // The same, and makes a step for undo.
    ("begin", 3, |ctx, _, args| {
        let (host, kind, data) = change_args(ctx, args)?;
        let s = shared(ctx);
        if !editing::before_input(ctx, &s, host, &kind, data.as_deref()) || selected(&s, host).is_none() {
            return Ok(false.into());
        }
        editing::remember(&s, host, "format", (0, 0), "", || snapshot(&s, host));
        Ok(true.into())
    }),
    ("end", 3, |ctx, _, args| {
        let (host, kind, data) = change_args(ctx, args)?;
        let s = shared(ctx);
        editing::after_input(ctx, &s, host, &kind, data.as_deref());
        s.selection_changed(ctx, None);
        Ok(U)
    }),
    // Deletes what is selected.
    ("clear", 0, |ctx, _, _| {
        let s = shared(ctx);
        if let Some(host) = editing_host(&s)
            && let Some((a, b)) = selected(&s, host)
        {
            let at = clear(ctx, &s, host, a, b)?;
            s.select(ctx, at, at);
        }
        Ok(U)
    }),
    // Styles wait for the text typed next, until the selection changes.
    ("pend", 0, |ctx, _, _| {
        shared(ctx).selection.styled.set(true);
        Ok(U)
    }),
    ("pending", 0, |ctx, _, _| Ok(shared(ctx).selection.styled.get().into())),
    ("color", 1, |ctx, _, args| Ok(crate::canvas::parse_color(&str_arg(ctx, args, 0)?).map_or(Value::Null, |c| js_str(&crate::canvas::css_color(c))))),
];
fn change_args(ctx: &mut Context, args: &[Value]) -> JsResult<(NodeId, String, Option<String>)> {
    let host = this_node(ctx, args.at(0))?.id;
    let data = if args.at(2).is_nullish() { None } else { Some(string(ctx, args.at(2))?) };
    Ok((host, str_arg(ctx, args, 1)?, data))
}

pub const FORMATS: &[&str] = &[
    "bold", "italic", "underline", "strikethrough", "subscript", "superscript", "forecolor", "backcolor", "hilitecolor", "fontname", "fontsize",
    "formatblock", "insertunorderedlist", "insertorderedlist", "indent", "outdent", "justifyleft", "justifycenter", "justifyright", "justifyfull",
    "createlink", "unlink", "removeformat", "inserthorizontalrule", "insertparagraph", "insertlinebreak", "stylewithcss", "defaultparagraphseparator",
];
/// The outermost element being edited that has the selection.
pub fn editing_host(s: &Shared) -> Option<NodeId> {
    let doc = s.doc();
    if doc.focused().is_some_and(|f| doc.element(f).is_some_and(crate::forms::is_text_control)) {
        return None;
    }
    let host = |id| doc.ancestors_or_self(id).take_while(|&n| editing::is_editable(&doc, n) || doc.text(n).is_some()).filter(|&n| doc.text(n).is_none()).last();
    let (a, b) = s.selected_range()?;
    host(a.0).filter(|&h| host(b.0) == Some(h))
}
/// Runs one of [`FORMATS`] on the selection.
pub fn format(ctx: &mut Context, s: &Rc<Shared>, name: &str, value: &str) -> bool {
    let host = editing_host(s).filter(|&h| !is_plain(s, h));
    match (name, host) {
        ("insertparagraph", Some(h)) => split(ctx, s, h),
        ("insertlinebreak", Some(h)) => insert(ctx, s, h, "\n", "insertLineBreak"),
        (_, None) if !matches!(name, "stylewithcss" | "defaultparagraphseparator") => false,
        _ => format_part(ctx, "exec", &[node_value(s, host), js_str(name), js_str(value)]).unwrap_or_else(|e| {
            nw_node::event_loop::report_uncaught(ctx, &e);
            false.into()
        }).truthy(),
    }
}
/// `queryCommandState`, null where only parts of the selection have it, and `queryCommandValue`.
pub fn query(ctx: &mut Context, s: &Rc<Shared>, name: &str, value: bool) -> R {
    if !FORMATS.contains(&name) {
        return Ok(if value { js_str("") } else { false.into() });
    }
    let host = editing_host(s);
    format_part(ctx, if value { "read" } else { "query" }, &[node_value(s, host), js_str(name)])
}
/// `queryCommandEnabled`
pub fn is_enabled(s: &Rc<Shared>, name: &str) -> bool {
    let control = {
        let doc = s.doc();
        doc.focused().filter(|&f| doc.element(f).is_some_and(crate::forms::is_text_control))
    };
    let host = editing_host(s);
    let editable = control.is_some_and(|c| editing::is_mutable(&s.doc(), c)) || host.is_some();
    let ranged = match control {
        Some(c) => {
            let (a, b, _) = editing::selection(s, c);
            a != b
        }
        None => s.selected_range().is_some_and(|(a, b)| a != b),
    };
    match name {
        "stylewithcss" | "defaultparagraphseparator" | "selectall" => true,
        "copy" => ranged,
        "cut" => ranged && editable,
        "undo" | "redo" => control.or(host).is_some_and(|id| {
            let steps = s.edit_steps(id);
            if name == "undo" { steps.0 } else { steps.1 }
        }),
        "unlink" => ranged && host.is_some_and(|h| !is_plain(s, h)),
        "insertlinebreak" => editable,
        _ if FORMATS.contains(&name) => host.is_some_and(|h| !is_plain(s, h)),
        _ => editable && editing::COMMANDS.contains(&name),
    }
}

/// Whether only text can be put in.
pub fn is_plain(s: &Shared, host: NodeId) -> bool {
    s.attr(host, "contenteditable").is_some_and(|v| v.eq_ignore_ascii_case("plaintext-only"))
}

fn is_empty(doc: &Document, id: NodeId) -> bool {
    !doc.descendants(id).any(|n| weight(doc, n) > 0 || doc.element(n).is_some_and(|e| e.is("img")))
}
/// Whether nothing is there but the break that keeps a line open.
fn is_blank(doc: &Document, id: NodeId) -> bool {
    doc.descendants(id).filter(|&n| weight(doc, n) > 0 || doc.element(n).is_some_and(|e| e.is("img"))).all(|n| doc.element(n).is_some_and(|e| e.is("br")))
}

/// Enter: splits the block, makes one where there is none, or ends a list in an empty item.
fn split(ctx: &mut Context, s: &Rc<Shared>, host: NodeId) -> bool {
    let start = selected(s, host).map_or(host, |r| r.0.0);
    let in_pre = {
        let doc = s.doc();
        doc.ancestors_or_self(start).take_while(|&n| n != host).any(|n| doc.element(n).is_some_and(|e| e.is("pre")))
    };
    if is_plain(s, host) || in_pre {
        return insert(ctx, s, host, "\n", if in_pre { "insertParagraph" } else { "insertLineBreak" });
    }
    change(ctx, s, host, "insertParagraph", "\n", |ctx, (start, end)| {
        let mut at = clear(ctx, s, host, start, end)?;
        let (mut block, leaves) = {
            let doc = s.doc();
            let block = block_of(&doc, host, at.0);
            (block, block.is_some_and(|b| doc.element(b).is_some_and(|e| e.is("li")) && is_blank(&doc, b)))
        };
        let mut made = None;
        if block.is_none() || leaves {
            let args = [s.wrap(host).into(), s.wrap(at.0).into(), at.1.into()];
            let r = format_part(ctx, "enter", &args)?;
            let r = ctx.list_from_array_like(&r)?;
            at = point(ctx, &r[1..])?;
            made = node_of(r.at(0)).map(|h| h.id);
            block = made;
        }
        let Some(block) = block else { return Ok(at) };
        let to = (block, range::length(&s.doc(), block));
        let tail = range::take(ctx, s, at, to, true)?;
        let new = {
            let mut doc = s.doc_mut();
            let new = doc.clone_node(block, false);
            doc.remove_attribute(new, "id");
            new
        };
        s.insert(ctx, new, tail, None)?;
        for b in [block, new] {
            let empty = is_empty(&s.doc(), b);
            if empty {
                // Splitting text at its end leaves nothing of it. The styles around stay for what
                // is typed next, but links end.
                let (texts, links, inner) = {
                    let doc = s.doc();
                    let all = |f: &dyn Fn(NodeId) -> bool| doc.descendants(b).filter(|&n| f(n)).collect::<Vec<_>>();
                    let links = all(&|n| doc.element(n).is_some_and(|e| e.is("a")));
                    let inner = std::iter::successors(Some(b), |&n| doc.children(n).find(|&c| doc.element(c).is_some_and(|e| !e.is("a")))).last();
                    (all(&|n| doc.text(n).is_some()), links, inner.unwrap_or(b))
                };
                texts.into_iter().chain(links).for_each(|n| s.remove(ctx, n));
                let br = s.doc_mut().create_element("br");
                s.insert(ctx, inner, br, None)?;
            }
        }
        let (parent, next) = {
            let doc = s.doc();
            (doc.parent(block).unwrap_or(host), doc.node(block).next_sibling())
        };
        s.insert(ctx, parent, new, next)?;
        let (heading, blank, kept) = {
            let doc = s.doc();
            let heading = doc.element(new).is_some_and(|e| matches!(&**e.local_name(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6"));
            (heading, is_blank(&doc, new), made.filter(|&m| !is_blank(&doc, m)))
        };
        let new = match heading && blank {
            true => {
                let e = format_part(ctx, "plain", &[s.wrap(new).into()])?;
                this_node(ctx, &e)?.id
            }
            false => new,
        };
        // Chromium leaves the first line as it was.
        if let Some(m) = kept {
            format_part(ctx, "unwrap", &[s.wrap(m).into()])?;
        }
        let doc = s.doc();
        let first = doc.descendants(new).find(|&n| doc.text(n).is_some_and(|t| !t.is_empty()));
        let filler = || doc.descendants(new).find(|&n| doc.element(n).is_some_and(|e| e.is("br"))).and_then(|n| doc.parent(n));
        Ok(first.or_else(filler).map_or((new, 0), |t| (t, 0)))
    })
}

/// Backspace and Delete.
pub fn delete(ctx: &mut Context, s: &Rc<Shared>, host: NodeId, back: bool, word: bool) -> bool {
    let Some((a, b)) = selected(s, host) else { return true };
    let kind = if back { "deleteContentBackward" } else { "deleteContentForward" };
    if a == b {
        // At the edge of a block, join it with the one before or after.
        let blocks = {
            let doc = s.doc();
            let own = block_of(&doc, host, a.0);
            let edge = own.is_some_and(|o| {
                let (from, to) = if back { ((o, 0), a) } else { (a, (o, range::length(&doc, o))) };
                doc.descendants(o).filter(|&n| weight(&doc, n) > 0).all(|n| {
                    let filler = !back && doc.node(n).next_sibling().is_none() && doc.element(n).is_some_and(|e| e.is("br"));
                    filler || range::clip(&doc, n, from, to).is_none_or(|r| r.is_empty() && doc.text(n).is_some())
                })
            });
            let other = |o: NodeId| {
                let order = |n: &NodeId| doc.compare_order(*n, o) == Some(if back { Ordering::Less } else { Ordering::Greater });
                let mut all = doc.descendants(host).filter(|&n| order(&n) && is_block(&doc, n) && !doc.contains(n, o) && !doc.contains(o, n));
                let near = if back { all.last() } else { all.next() }?;
                // The innermost block at that edge.
                Some(near).filter(|&n| back || !doc.descendants(n).any(|c| is_block(&doc, c))).or_else(|| doc.descendants(near).find(|&c| is_block(&doc, c)))
            };
            own.filter(|_| edge).and_then(|o| Some(if back { (other(o)?, o) } else { (o, other(o)?) }))
        };
        if let Some((first, second)) = blocks {
            return change(ctx, s, host, kind, "\n", |ctx, _| {
                let end = {
                    let doc = s.doc();
                    let last = doc.descendants(first).filter(|&n| doc.text(n).is_some_and(|t| !t.is_empty())).last();
                    last.map_or((first, 0), |t| (t, range::length(&doc, t)))
                };
                join(ctx, s, host, first, second)?;
                Ok(end)
            });
        }
        range::extend_if_collapsed(ctx, s, host, |text, at| editing::step(text, at, back, word));
    }
    insert(ctx, s, host, "", kind);
    true
}

/// Unfinished text of an input method, in place of the `old` units before the caret.
pub fn compose(ctx: &mut Context, s: &Rc<Shared>, host: NodeId, text: &str, old: u32) -> u32 {
    if let Some((_, at)) = selected(s, host).filter(|(_, b)| old > 0 && b.1 >= old && s.doc().text(b.0).is_some()) {
        s.select(ctx, (at.0, at.1 - old), at);
    } else if text.is_empty() && old == 0 {
        return 0;
    }
    if insert(ctx, s, host, text, "insertCompositionText") { utf16_len(text) as u32 } else { old }
}

/// The position a line above or below.
fn vertical(s: &Shared, host: NodeId, at: Point, up: bool) -> Option<Point> {
    let r = s.with_layout(|l, doc| l.caret_rect(doc, at))?;
    let x = s.view.goal.get().filter(|g| (g.0, g.1) == at).map_or(r.x, |g| g.2);
    // Lines may be apart, so look further until the caret moves up or down.
    for n in 1..=8 {
        let y = r.y + r.h * (0.5 + if up { -n as f32 } else { n as f32 } * 0.75);
        let to = s.position_at(x as f64, y as f64, Some(host))?;
        let t = s.with_layout(|l, doc| l.caret_rect(doc, to))?;
        if if up { t.y < r.y - 1.0 } else { t.y > r.y + 1.0 } {
            s.view.goal.set(Some((to.0, to.1, x)));
            return Some(to);
        }
    }
    None
}

/// Start or end of the line shown around a position.
fn line_edge(s: &Shared, host: NodeId, at: Point, end: bool) -> Option<Point> {
    let (x, y) = s.with_layout(|l, doc| {
        let block = block_of(doc, host, at.0).unwrap_or(host);
        let (r, b) = (l.caret_rect(doc, at)?, l.bounding_rect(doc, block));
        Some((if end { b.right() - 1.0 } else { b.x + 1.0 }, r.y + r.h / 2.0))
    })?;
    s.position_at(x as f64, y as f64, Some(host))
}

/// `Selection.modify()`
pub fn modify(ctx: &mut Context, s: &Rc<Shared>, extend: bool, back: bool, unit: &str) {
    let Some((anchor, at)) = s.anchor_focus() else { return };
    let host = {
        let doc = s.doc();
        match doc.ancestors_or_self(at.0).take_while(|&n| editing::is_editable(&doc, n)).last().or(doc.body()) {
            Some(h) => h,
            None => return,
        }
    };
    if !extend && anchor != at && unit == "character" {
        if let Some((a, b)) = s.selected_range() {
            let to = if back { a } else { b };
            s.select(ctx, to, to);
        }
        return;
    }
    let to = match unit {
        "character" | "word" => return range::move_caret(ctx, s, host, extend, |text, p| editing::step(text, p, back, unit == "word")),
        "line" => vertical(s, host, at, back),
        "lineboundary" => match line_edge(s, host, at, !back) {
            Some(to) => Some(to),
            None => {
                let edge = |text: &str, p| editing::line_at(text, p, true);
                return range::move_caret(ctx, s, host, extend, |text, p| if back { edge(text, p).0 } else { edge(text, p).1 });
            }
        },
        "documentboundary" => {
            let doc = s.doc();
            let mut texts = doc.descendants(host).filter(|&n| doc.text(n).is_some());
            if back { texts.next().map(|t| (t, 0)) } else { texts.last().map(|t| (t, range::length(&doc, t))) }
        }
        _ => {
            let doc = s.doc();
            let block = block_of(&doc, host, at.0).unwrap_or(host);
            let mut texts = doc.descendants(block).filter(|&n| doc.text(n).is_some());
            if back { texts.next().map(|t| (t, 0)) } else { texts.last().map(|t| (t, range::length(&doc, t))) }
        }
    };
    if let Some(to) = to {
        s.select(ctx, if extend { anchor } else { to }, to);
    }
}

pub fn key(ctx: &mut Context, s: &Rc<Shared>, host: NodeId, k: &Key) -> bool {
    let m = k.modifiers;
    match k.key.as_str() {
        "Backspace" => delete(ctx, s, host, true, m.ctrl),
        "Delete" => delete(ctx, s, host, false, m.ctrl),
        "Enter" if m.shift => insert(ctx, s, host, "\n", "insertLineBreak"),
        "Enter" if !m.ctrl && !m.meta => split(ctx, s, host),
        "ArrowUp" | "ArrowDown" => {
            if let Some(from) = s.anchor_focus()
                && let Some(to) = vertical(s, host, from.1, k.key == "ArrowUp")
            {
                s.select(ctx, if m.shift { from.0 } else { to }, to);
            }
            true
        }
        "ArrowLeft" | "ArrowRight" => {
            modify(ctx, s, m.shift, k.key == "ArrowLeft", if m.ctrl { "word" } else { "character" });
            true
        }
        "Home" | "End" => {
            modify(ctx, s, m.shift, k.key == "Home", if m.ctrl { "documentboundary" } else { "lineboundary" });
            true
        }
        t if t.chars().count() == 1 && !m.meta && m.ctrl == m.alt => insert(ctx, s, host, t, "insertText"),
        _ => false,
    }
}
