//! Text editing: caret movement, insertion and deletion, clipboard and undo.
//!
//! Text controls are edited as strings. `contenteditable` supports typing, deleting and line
//! breaks within its text nodes.

use crate::bind::*;
use crate::forms::is_text_control;
use crate::input::Key;
use crate::shared::*;
use nw_dom::{Document, NodeId, SelectionDirection};
use nw_js::{Args, Context, Host, Object, Value};
use nw_node::events::{EventInit, fire};
use std::cell::RefCell;
use std::rc::Rc;

type Selection = (u32, u32, SelectionDirection);
#[derive(Clone)]
struct Snapshot {
    value: String,
    selection: Selection,
}
/// Undo history of the control edited last.
#[derive(Default)]
pub struct History {
    id: Option<NodeId>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// Kind of the last edit and the caret after it, to merge typing into one step.
    last: Option<(&'static str, u32)>,
}

impl Shared {
    /// A script replaced the value, so old steps no longer apply. Frameworks that write back
    /// what the user typed do not get here, because then the value does not change.
    pub fn forget_edits(&self, id: NodeId) {
        let mut h = self.history.borrow_mut();
        if h.id == Some(id) {
            *h = History::default();
        }
    }
}

/// In an editing host.
pub fn is_editable(doc: &Document, id: NodeId) -> bool {
    let state = |n| doc.attr(n, "contenteditable").map(|v| !v.eq_ignore_ascii_case("false"));
    doc.ancestors_or_self(id).find_map(state).unwrap_or(false)
}
fn is_multiline(doc: &Document, id: NodeId) -> bool {
    doc.element(id).is_some_and(|e| e.is("textarea"))
}
/// Whether the user may change the control.
fn is_mutable(doc: &Document, id: NodeId) -> bool {
    doc.element(id).is_some_and(|e| !e.has_attr("readonly")) && !doc.is_disabled(id)
}

/// Selection of a text control, clamped to its value.
pub fn selection(s: &Shared, id: NodeId) -> Selection {
    let doc = s.doc();
    let len = utf16_len(&doc.value(id)) as u32;
    doc.element(id).and_then(|e| e.form()).map_or((0, 0, SelectionDirection::None), |f| {
        (f.selection_start.min(len), f.selection_end.min(len), f.selection_direction)
    })
}

// ---------------------------------------------------------------------------------------------
// Movement. Offsets are UTF-16 code units.

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}
#[derive(PartialEq, Clone, Copy)]
enum Class {
    Space,
    Word,
    Other,
}
fn class_of(u: u16) -> Class {
    match char::from_u32(u as u32) {
        Some(c) if c.is_whitespace() => Class::Space,
        Some(c) if c.is_alphanumeric() || c == '_' => Class::Word,
        None => Class::Word,
        _ => Class::Other,
    }
}
/// Joins what belongs to the character before: low surrogates, combining marks, joiners.
fn continues(u: &[u16], i: usize) -> bool {
    let Some(&c) = u.get(i) else { return false };
    let low = (0xDC00..0xE000).contains(&c);
    let mark = matches!(c, 0x300..=0x36F | 0x200D | 0xFE00..=0xFE0F | 0x20D0..=0x20FF);
    let skin_tone = c == 0xD83C && u.get(i + 1).is_some_and(|l| (0xDFFB..=0xDFFF).contains(l));
    low || mark || skin_tone || i > 0 && u[i - 1] == 0x200D || c == 0x0A && i > 0 && u[i - 1] == 0x0D
}
fn next_char(u: &[u16], mut i: usize) -> usize {
    if i < u.len() {
        i += 1;
        while continues(u, i) {
            i += 1;
        }
    }
    i.min(u.len())
}
fn prev_char(u: &[u16], mut i: usize) -> usize {
    i = i.saturating_sub(1);
    while i > 0 && continues(u, i) {
        i -= 1;
    }
    i
}
fn next_word(u: &[u16], mut i: usize) -> usize {
    while i < u.len() && class_of(u[i]) == Class::Space {
        i += 1;
    }
    if i < u.len() {
        let c = class_of(u[i]);
        while i < u.len() && class_of(u[i]) == c {
            i += 1;
        }
    }
    i
}
fn prev_word(u: &[u16], mut i: usize) -> usize {
    while i > 0 && class_of(u[i - 1]) == Class::Space {
        i -= 1;
    }
    if i > 0 {
        let c = class_of(u[i - 1]);
        while i > 0 && class_of(u[i - 1]) == c {
            i -= 1;
        }
    }
    i
}
fn line_start(u: &[u16], i: usize) -> usize {
    u[..i].iter().rposition(|&c| c == 10).map_or(0, |p| p + 1)
}
fn line_end(u: &[u16], i: usize) -> usize {
    u[i..].iter().position(|&c| c == 10).map_or(u.len(), |p| i + p)
}
/// The word around an offset, for double clicks.
pub fn word_at(value: &str, at: u32) -> (u32, u32) {
    let u = units(value);
    let i = (at as usize).min(u.len());
    let Some(&c) = u.get(i).or(u.last()) else { return (0, 0) };
    let class = class_of(c);
    let i = i.min(u.len() - 1);
    let start = u[..i].iter().rposition(|&c| class_of(c) != class).map_or(0, |p| p + 1);
    let end = u[i..].iter().position(|&c| class_of(c) != class).map_or(u.len(), |p| i + p);
    (start as u32, end as u32)
}
/// The line around an offset, for triple clicks.
pub fn line_at(value: &str, at: u32, multiline: bool) -> (u32, u32) {
    let u = units(value);
    let i = (at as usize).min(u.len());
    if multiline { (line_start(&u, i) as u32, line_end(&u, i) as u32) } else { (0, u.len() as u32) }
}

// ---------------------------------------------------------------------------------------------
// Editing text controls

/// Fires `beforeinput`; false when canceled.
fn before_input(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, kind: &str, data: Option<&str>) -> bool {
    let init = EventInit { bubbles: true, cancelable: true, composed: true };
    let fields = [
        ("inputType", js_str(kind)),
        ("data", data.map_or(Value::Null, js_str)),
        ("isComposing", s.input.composing.get().into()),
        ("view", ctx.global().into()),
    ];
    fire(ctx, &s.wrap(id), "InputEvent", "beforeinput", init, &fields) && s.doc().get(id).is_some()
}
fn after_input(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, kind: &str, data: Option<&str>) {
    s.input.edited.set(true);
    s.version.set(s.version.get() + 1);
    let init = EventInit { bubbles: true, cancelable: false, composed: true };
    let fields = [
        ("inputType", js_str(kind)),
        ("data", data.map_or(Value::Null, js_str)),
        ("isComposing", s.input.composing.get().into()),
        ("view", ctx.global().into()),
    ];
    fire(ctx, &s.wrap(id), "InputEvent", "input", init, &fields);
    s.reveal_caret(id);
}

/// Replaces `start..end` of the value on behalf of the user.
fn edit(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, start: u32, end: u32, text: &str, kind: &'static str) -> bool {
    if !is_mutable(&s.doc(), id) {
        return false;
    }
    let data = (kind.starts_with("insert") && !kind.ends_with("Break")).then_some(text);
    if !before_input(ctx, s, id, kind, data) {
        return false;
    }
    let old = Snapshot { value: s.doc().value(id), selection: selection(s, id) };
    let mut value = old.value.clone();
    let range = byte_at(&value, start as usize)..byte_at(&value, end.max(start) as usize);
    let mut text = text.to_owned();
    if !is_multiline(&s.doc(), id) {
        text = text.replace("\r\n", " ").replace(['\n', '\r'], " ");
    }
    let max = s.attr(id, "maxlength").and_then(|m| crate::reflect::parse_int(&m)).filter(|&m| m >= 0);
    if let Some(max) = max {
        let kept = utf16_len(&value) - utf16_len(&value[range.clone()]);
        let room = (max as usize).saturating_sub(kept);
        text.truncate(byte_at(&text, room));
    }
    if text.is_empty() && range.is_empty() {
        return false;
    }
    value.replace_range(range, &text);
    let caret = start + utf16_len(&text) as u32;
    {
        let mut h = s.history.borrow_mut();
        if h.id != Some(id) {
            *h = History { id: Some(id), ..Default::default() };
        }
        let typing = matches!(kind, "insertText" | "deleteContentBackward" | "deleteContentForward");
        let merge = typing && start.abs_diff(end) <= 1 && h.last.is_some_and(|(k, at)| k == kind && at == old.selection.1) && text != " ";
        let merge = merge || kind == COMPOSE && s.input.composed.get() > 0 && h.last == Some((kind, old.selection.1));
        if !merge {
            h.undo.push(old);
        }
        h.redo.clear();
        h.last = Some((kind, caret));
    }
    let mut doc = s.doc_mut();
    doc.set_value(id, &value);
    doc.set_selection(id, caret, caret, SelectionDirection::None);
    drop(doc);
    after_input(ctx, s, id, kind, data);
    s.selection_changed(ctx, Some(id));
    true
}

/// Inserts text at the caret, replacing the selection.
const COMPOSE: &str = "insertCompositionText";
/// Shows text from an input method in place of the `old` units before the caret. Returns its length.
/// Editing hosts only get the finished text.
pub fn compose(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, text: &str, old: u32, done: bool) -> u32 {
    if s.doc().element(id).is_some_and(is_text_control) {
        let (start, end, _) = selection(s, id);
        let start = start.saturating_sub(old);
        let changed = edit(ctx, s, id, start, end, text, COMPOSE);
        return if changed { selection(s, id).1.saturating_sub(start) } else { old };
    }
    if done && !text.is_empty() {
        insert(ctx, s, id, text, COMPOSE);
    }
    0
}
pub fn insert(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, text: &str, kind: &'static str) -> bool {
    if s.doc().element(id).is_some_and(is_text_control) {
        let (start, end, _) = selection(s, id);
        return edit(ctx, s, id, start, end, text, kind);
    }
    if is_editable(&s.doc(), id) { rich_insert(ctx, s, id, text, kind) } else { false }
}

fn delete(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, back: bool, word: bool) -> bool {
    let (mut start, mut end, _) = selection(s, id);
    let u = units(&s.doc().value(id));
    if start == end {
        let at = start as usize;
        match (back, word) {
            (true, false) => start = prev_char(&u, at) as u32,
            (true, true) => start = prev_word(&u, at) as u32,
            (false, false) => end = next_char(&u, at) as u32,
            (false, true) => end = next_word(&u, at) as u32,
        }
    }
    let kind = match (back, word) {
        (true, false) => "deleteContentBackward",
        (true, true) => "deleteWordBackward",
        (false, false) => "deleteContentForward",
        (false, true) => "deleteWordForward",
    };
    if start != end {
        edit(ctx, s, id, start, end, "", kind);
    }
    true
}

fn undo(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, redo: bool) -> bool {
    let kind = if redo { "historyRedo" } else { "historyUndo" };
    let available = {
        let h = s.history.borrow();
        h.id == Some(id) && !(if redo { &h.redo } else { &h.undo }).is_empty()
    };
    if !available || !is_mutable(&s.doc(), id) || !before_input(ctx, s, id, kind, None) {
        return true;
    }
    let current = Snapshot { value: s.doc().value(id), selection: selection(s, id) };
    let step = {
        let mut h = s.history.borrow_mut();
        h.last = None;
        let step = if redo { h.redo.pop() } else { h.undo.pop() };
        if step.is_some() {
            if redo { h.undo.push(current) } else { h.redo.push(current) }
        }
        step
    };
    if let Some(step) = step {
        let mut doc = s.doc_mut();
        doc.set_value(id, &step.value);
        doc.set_selection(id, step.selection.0, step.selection.1, step.selection.2);
        drop(doc);
        after_input(ctx, s, id, kind, None);
    }
    true
}

/// Moves the caret to `to`, extending the selection with shift.
fn move_to(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, to: usize, extend: bool) {
    let (start, end, dir) = selection(s, id);
    let to = to as u32;
    let (a, b, dir) = if extend {
        let anchor = if dir == SelectionDirection::Backward { end } else { start };
        if to < anchor { (to, anchor, SelectionDirection::Backward) } else { (anchor, to, SelectionDirection::Forward) }
    } else {
        (to, to, SelectionDirection::None)
    };
    if (a, b, dir) != selection(s, id) {
        s.history.borrow_mut().last = None;
        s.doc_mut().set_selection(id, a, b, dir);
        s.selection_changed(ctx, Some(id));
        s.reveal_caret(id);
    }
}

/// Editing keys. Returns whether the key was used.
pub fn key(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, k: &Key) -> bool {
    let m = k.modifiers;
    let mac = cfg!(target_os = "macos");
    let command = if mac { m.meta } else { m.ctrl && !m.alt };
    let word = if mac { m.alt } else { m.ctrl };
    if command {
        let cmd = match k.key.to_ascii_lowercase().as_str() {
            "a" => "selectall",
            "c" | "insert" => "copy",
            "x" => "cut",
            "v" => "paste",
            "z" if m.shift => "redo",
            "z" => "undo",
            "y" => "redo",
            _ => "",
        };
        if !cmd.is_empty() {
            return run(ctx, s, id, cmd);
        }
    }
    if m.shift && k.key == "Insert" {
        return run(ctx, s, id, "paste");
    }
    if m.shift && k.key == "Delete" {
        return run(ctx, s, id, "cut");
    }
    if !s.doc().element(id).is_some_and(is_text_control) {
        return rich_key(ctx, s, id, k);
    }
    let number = s.doc().element(id).is_some_and(|e| crate::forms::control_type(e) == "number");
    if number && matches!(k.key.as_str(), "ArrowUp" | "ArrowDown") && is_mutable(&s.doc(), id) {
        return crate::input::step_by_user(ctx, s, id, if k.key == "ArrowUp" { 1.0 } else { -1.0 });
    }
    let multiline = is_multiline(&s.doc(), id);
    let u = units(&s.doc().value(id));
    let (start, end, dir) = selection(s, id);
    let caret = if dir == SelectionDirection::Backward { start } else { end } as usize;
    let collapse = start != end && !m.shift;
    let to = match k.key.as_str() {
        "ArrowLeft" if mac && m.meta => line_start(&u, caret),
        "ArrowRight" if mac && m.meta => line_end(&u, caret),
        "ArrowLeft" if word => prev_word(&u, caret),
        "ArrowRight" if word => next_word(&u, caret),
        "ArrowLeft" if collapse => start as usize,
        "ArrowRight" if collapse => end as usize,
        "ArrowLeft" => prev_char(&u, caret),
        "ArrowRight" => next_char(&u, caret),
        "Home" if multiline && !m.ctrl => line_start(&u, caret),
        "End" if multiline && !m.ctrl => line_end(&u, caret),
        "Home" => 0,
        "End" => u.len(),
        "ArrowUp" | "PageUp" if !multiline => 0,
        "ArrowDown" | "PageDown" if !multiline => u.len(),
        "ArrowUp" => s.caret_vertical(id, caret as u32, -1.0).map_or_else(
            || {
                let line = line_start(&u, caret);
                if line == 0 { 0 } else { (line_start(&u, line - 1) + caret - line).min(line - 1) }
            },
            |c| c as usize,
        ),
        "ArrowDown" => s.caret_vertical(id, caret as u32, 1.0).map_or_else(
            || {
                let line = line_end(&u, caret);
                if line == u.len() { line } else { (line + 1 + caret - line_start(&u, caret)).min(line_end(&u, line + 1)) }
            },
            |c| c as usize,
        ),
        "PageUp" => (0..10).fold(caret, |c, _| line_start(&u, c).saturating_sub(1)),
        "PageDown" => (0..10).fold(caret, |c, _| (line_end(&u, c) + 1).min(u.len())),
        "Backspace" => return delete(ctx, s, id, true, word),
        "Delete" => return delete(ctx, s, id, false, word),
        "Enter" if multiline => {
            edit(ctx, s, id, start, end, "\n", "insertLineBreak");
            return true;
        }
        t if t.chars().count() == 1 && !m.meta && (m.ctrl == m.alt) => {
            insert(ctx, s, id, t, "insertText");
            return true;
        }
        _ => return false,
    };
    move_to(ctx, s, id, to, m.shift);
    true
}

// ---------------------------------------------------------------------------------------------
// Clipboard and commands

/// `DataTransfer` for clipboard events, holding text by format.
#[derive(Default)]
pub struct DataTransfer {
    items: RefCell<Vec<(String, String)>>,
}
impl Host for DataTransfer {}
pub fn new_transfer(ctx: &mut Context, s: &Shared, text: Option<&str>) -> Object {
    let t = DataTransfer { items: RefCell::new(text.map(|t| ("text/plain".into(), t.into())).into_iter().collect()) };
    ctx.new_host(t, s.proto("DataTransfer"))
}
fn format(name: &str) -> String {
    match name.to_ascii_lowercase().as_str() {
        "text" => "text/plain".into(),
        "url" => "text/uri-list".into(),
        n => n.into(),
    }
}
fn this_transfer<'a>(ctx: &mut Context, v: &'a Value) -> nw_js::JsResult<&'a DataTransfer> {
    v.as_object().and_then(|o| o.host::<DataTransfer>()).ok_or_else(|| ctx.type_error("Illegal invocation"))
}

fn selected_text(s: &Rc<Shared>, id: NodeId) -> String {
    if s.doc().element(id).is_some_and(is_text_control) {
        if s.attr(id, "type").is_some_and(|t| t.eq_ignore_ascii_case("password")) {
            return String::new();
        }
        let (a, b, _) = selection(s, id);
        let v = s.doc().value(id);
        return v[byte_at(&v, a as usize)..byte_at(&v, b as usize)].to_owned();
    }
    crate::range::selected_text(s)
}

fn delete_selection(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, kind: &'static str) -> bool {
    if s.doc().element(id).is_some_and(is_text_control) {
        let (a, b, _) = selection(s, id);
        return a != b && edit(ctx, s, id, a, b, "", kind);
    }
    is_editable(&s.doc(), id) && rich_insert(ctx, s, id, "", kind)
}

pub const COMMANDS: &[&str] = &["copy", "cut", "paste", "selectall", "undo", "redo", "inserttext", "delete", "forwarddelete"];

fn run(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, cmd: &str) -> bool {
    let text_control = s.doc().element(id).is_some_and(is_text_control);
    match cmd {
        "selectall" => {
            if text_control {
                let len = u32::MAX;
                s.doc_mut().set_selection(id, 0, len, SelectionDirection::Forward);
                s.selection_changed(ctx, Some(id));
            } else {
                crate::range::select_all(ctx, s, id);
            }
            true
        }
        "copy" | "cut" | "paste" => {
            let pasted = (cmd == "paste").then(|| s.hooks.shell.clipboard_read());
            let transfer = new_transfer(ctx, s, pasted.as_deref());
            let init = EventInit { bubbles: true, cancelable: true, composed: true };
            let go = fire(ctx, &s.wrap(id), "ClipboardEvent", cmd, init, &[("clipboardData", (&transfer).into())]);
            if cmd == "paste" {
                if let Some(t) = pasted.filter(|t| go && !t.is_empty()) {
                    insert(ctx, s, id, &t.replace("\r\n", "\n"), "insertFromPaste");
                }
                return true;
            }
            if go {
                let text = selected_text(s, id);
                if !text.is_empty() {
                    s.hooks.shell.clipboard_write(&text);
                    if cmd == "cut" {
                        delete_selection(ctx, s, id, "deleteByCut");
                    }
                }
            } else if let Some(t) = transfer.host::<DataTransfer>() {
                // The page supplied its own data.
                if let Some((_, text)) = t.items.borrow().iter().find(|i| i.0 == "text/plain") {
                    s.hooks.shell.clipboard_write(text);
                }
            }
            true
        }
        "undo" | "redo" if text_control => undo(ctx, s, id, cmd == "redo"),
        "delete" if text_control => delete(ctx, s, id, true, false),
        "forwarddelete" if text_control => delete(ctx, s, id, false, false),
        _ => false,
    }
}

/// `document.execCommand` and shell menu items.
pub fn command(ctx: &mut Context, s: &Rc<Shared>, cmd: &str, value: &str) -> bool {
    let target = {
        let doc = s.doc();
        doc.focused().or_else(|| doc.body())
    };
    let Some(id) = target else { return false };
    if cmd == "inserttext" { insert(ctx, s, id, value, "insertText") } else { run(ctx, s, id, cmd) }
}

// ---------------------------------------------------------------------------------------------
// contenteditable

fn rich_insert(ctx: &mut Context, s: &Rc<Shared>, host: NodeId, text: &str, kind: &'static str) -> bool {
    let data = kind.starts_with("insert").then_some(text);
    if !before_input(ctx, s, host, kind, data) || !crate::range::replace_selection(ctx, s, host, text) {
        return false;
    }
    after_input(ctx, s, host, kind, data);
    s.selection_changed(ctx, None);
    true
}
fn rich_key(ctx: &mut Context, s: &Rc<Shared>, host: NodeId, k: &Key) -> bool {
    let m = k.modifiers;
    match k.key.as_str() {
        "Backspace" | "Delete" => {
            let back = k.key == "Backspace";
            crate::range::extend_if_collapsed(ctx, s, host, |text, at| {
                let u = units(text);
                let at = at as usize;
                let to = match (back, m.ctrl) {
                    (true, false) => prev_char(&u, at),
                    (true, true) => prev_word(&u, at),
                    (false, false) => next_char(&u, at),
                    (false, true) => next_word(&u, at),
                };
                to as u32
            });
            rich_insert(ctx, s, host, "", if back { "deleteContentBackward" } else { "deleteContentForward" });
            true
        }
        "Enter" => rich_insert(ctx, s, host, "\n", "insertLineBreak"),
        "ArrowLeft" | "ArrowRight" | "Home" | "End" => {
            crate::range::move_caret(ctx, s, host, m.shift, |text, at| {
                let u = units(text);
                let at = at as usize;
                (match k.key.as_str() {
                    "ArrowLeft" if m.ctrl => prev_word(&u, at),
                    "ArrowRight" if m.ctrl => next_word(&u, at),
                    "ArrowLeft" => prev_char(&u, at),
                    "ArrowRight" => next_char(&u, at),
                    "Home" => line_start(&u, at),
                    _ => line_end(&u, at),
                }) as u32
            });
            true
        }
        t if t.chars().count() == 1 && !m.meta && m.ctrl == m.alt => rich_insert(ctx, s, host, t, "insertText"),
        _ => false,
    }
}

pub fn setup(ctx: &mut Context, s: &Rc<Shared>) {
    let c = class(ctx, "DataTransfer", None, 0, |ctx, _, nt| {
        let proto = ctor_proto(ctx, nt)?;
        Ok(ctx.new_host(DataTransfer::default(), proto).into())
    });
    methods(
        ctx,
        &c.1,
        &[
            ("getData", 1, |ctx, this, args| {
                let f = format(&str_arg(ctx, args, 0)?);
                let t = this_transfer(ctx, this)?;
                Ok(t.items.borrow().iter().find(|i| i.0 == f).map_or(js_str(""), |i| js_str(&i.1)))
            }),
            ("setData", 2, |ctx, this, args| {
                let (f, v) = (format(&str_arg(ctx, args, 0)?), str_arg(ctx, args, 1)?);
                let t = this_transfer(ctx, this)?;
                t.items.borrow_mut().retain(|i| i.0 != f);
                t.items.borrow_mut().push((f, v));
                Ok(U)
            }),
            ("clearData", 0, |ctx, this, args| {
                let f = if args.at(0).is_undefined() { None } else { Some(format(&string(ctx, &args[0])?)) };
                this_transfer(ctx, this)?.items.borrow_mut().retain(|i| f.as_ref().is_some_and(|f| i.0 != *f));
                Ok(U)
            }),
            ("setDragImage", 3, |_, _, _| Ok(U)),
        ],
    );
    getters(
        ctx,
        &c.1,
        &[
            ("types", |ctx, this, _| {
                let types = this_transfer(ctx, this)?.items.borrow().iter().map(|i| js_str(&i.0)).collect();
                Ok(ctx.new_array(types).into())
            }),
            ("files", |ctx, _, _| Ok(ctx.new_array(vec![]).into())),
            ("items", |ctx, _, _| Ok(ctx.new_array(vec![]).into())),
        ],
    );
    ctx.def(&c.1, "dropEffect", "none", nw_js::ALL);
    ctx.def(&c.1, "effectAllowed", "uninitialized", nw_js::ALL);
    s.classes.borrow_mut().insert("DataTransfer", c.1);
}
