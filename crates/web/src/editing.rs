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
pub struct Snapshot {
    pub value: String,
    pub selection: Selection,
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
    /// Whether there are steps to undo and to redo.
    pub fn edit_steps(&self, id: NodeId) -> (bool, bool) {
        let h = self.history.borrow();
        if h.id == Some(id) { (!h.undo.is_empty(), !h.redo.is_empty()) } else { (false, false) }
    }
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
pub fn is_mutable(doc: &Document, id: NodeId) -> bool {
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
/// Where a character or word ends, from a position.
pub fn step(text: &str, at: u32, back: bool, word: bool) -> u32 {
    let (u, at) = (units(text), at as usize);
    (match (back, word) {
        (true, false) => prev_char(&u, at),
        (true, true) => prev_word(&u, at),
        (false, false) => next_char(&u, at),
        (false, true) => next_word(&u, at),
    }) as u32
}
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

/// Fires `beforeinput`; false when canceled. Changes that a listener makes itself are not announced.
pub fn before_input(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, kind: &str, data: Option<&str>) -> bool {
    if s.input.announcing.replace(true) {
        return true;
    }
    let init = EventInit { bubbles: true, cancelable: true, composed: true };
    let fields = [
        ("inputType", js_str(kind)),
        ("data", data.map_or(Value::Null, js_str)),
        ("isComposing", s.input.composing.get().into()),
        ("view", ctx.global().into()),
    ];
    let go = fire(ctx, &s.wrap(id), "InputEvent", "beforeinput", init, &fields);
    s.input.announcing.set(false);
    go && s.doc().get(id).is_some()
}
pub fn after_input(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, kind: &str, data: Option<&str>) {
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
fn snapshot(s: &Shared, id: NodeId) -> Snapshot {
    if s.doc().element(id).is_some_and(is_text_control) {
        Snapshot { value: s.doc().value(id), selection: selection(s, id) }
    } else {
        crate::rich::snapshot(s, id)
    }
}
/// Makes a step for undo before the part `at` is replaced by `text`, unless it belongs to the last one.
pub fn remember(s: &Shared, id: NodeId, kind: &'static str, (start, end): (u32, u32), text: &str, old: impl FnOnce() -> Snapshot) {
    let mut h = s.history.borrow_mut();
    if h.id != Some(id) {
        *h = History { id: Some(id), ..Default::default() };
    }
    let follows = h.last == Some((kind, if kind == "deleteContentForward" { start } else { end }));
    let typing = matches!(kind, "insertText" | "deleteContentBackward" | "deleteContentForward") && end - start <= 1 && !matches!(text, " " | "\n");
    let composing = kind == COMPOSE && s.input.composed.get() > 0;
    if !(follows && (typing || composing)) {
        h.undo.push(old());
    }
    h.redo.clear();
    h.last = Some((kind, start + utf16_len(text) as u32));
}
fn edit(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, start: u32, end: u32, text: &str, kind: &'static str) -> bool {
    if !is_mutable(&s.doc(), id) {
        return false;
    }
    let data = (kind.starts_with("insert") && !kind.ends_with("Break")).then_some(text);
    if !before_input(ctx, s, id, kind, data) {
        return false;
    }
    let mut value = s.doc().value(id);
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
    remember(s, id, kind, (start, end), &text, || snapshot(s, id));
    let mut doc = s.doc_mut();
    doc.edit_value(id, &value);
    doc.set_selection(id, caret, caret, SelectionDirection::None);
    drop(doc);
    after_input(ctx, s, id, kind, data);
    s.selection_changed(ctx, Some(id));
    true
}

/// Inserts text at the caret, replacing the selection.
const COMPOSE: &str = "insertCompositionText";
/// Shows text from an input method in place of the `old` units before the caret. Returns its length.
pub fn compose(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, text: &str, old: u32) -> u32 {
    if s.doc().element(id).is_some_and(is_text_control) {
        let (start, end, _) = selection(s, id);
        let start = start.saturating_sub(old);
        let changed = edit(ctx, s, id, start, end, text, COMPOSE);
        return if changed { selection(s, id).1.saturating_sub(start) } else { old };
    }
    if is_editable(&s.doc(), id) { crate::rich::compose(ctx, s, id, text, old) } else { 0 }
}
pub fn insert(ctx: &mut Context, s: &Rc<Shared>, id: NodeId, text: &str, kind: &'static str) -> bool {
    if s.doc().element(id).is_some_and(is_text_control) {
        let (start, end, _) = selection(s, id);
        return edit(ctx, s, id, start, end, text, kind);
    }
    if is_editable(&s.doc(), id) { crate::rich::insert(ctx, s, id, text, kind) } else { false }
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
    if !is_editable(&s.doc(), id) && !is_mutable(&s.doc(), id) {
        return true;
    }
    let kind = if redo { "historyRedo" } else { "historyUndo" };
    let available = {
        let h = s.history.borrow();
        h.id == Some(id) && !(if redo { &h.redo } else { &h.undo }).is_empty()
    };
    if !available || !before_input(ctx, s, id, kind, None) {
        return true;
    }
    let current = snapshot(s, id);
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
        if s.doc().element(id).is_some_and(is_text_control) {
            let mut doc = s.doc_mut();
            doc.edit_value(id, &step.value);
            doc.set_selection(id, step.selection.0, step.selection.1, step.selection.2);
        } else {
            crate::rich::restore(ctx, s, id, &step);
        }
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
            "v" if m.shift => "pasteandmatchstyle",
            "v" => "paste",
            "z" if m.shift => "redo",
            "z" => "undo",
            "y" => "redo",
            _ => "",
        };
        let style = match k.key.to_ascii_lowercase().as_str() {
            "b" => "bold",
            "i" => "italic",
            "u" => "underline",
            _ => "",
        };
        if !style.is_empty() && !m.shift && !s.doc().element(id).is_some_and(is_text_control) && !crate::rich::is_plain(s, id) {
            crate::rich::format(ctx, s, style, "");
            return true;
        }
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
        return crate::rich::key(ctx, s, id, k);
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
        "Enter" if multiline && !command => {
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

/// `DataTransfer` for clipboard and drag events.
#[derive(Default)]
pub struct DataTransfer {
    /// Text by format.
    items: RefCell<Vec<(String, String)>>,
    /// Type and `File`, which is null while it is still being dragged.
    files: RefCell<Vec<(String, Value)>>,
    /// Where the files were dropped from.
    paths: Vec<std::path::PathBuf>,
}
impl Host for DataTransfer {}
pub fn new_transfer(ctx: &mut Context, s: &Shared, items: Vec<(String, String)>, files: Vec<(String, Value)>, paths: &[std::path::PathBuf]) -> Object {
    let t = DataTransfer { items: items.into(), files: files.into(), paths: paths.to_vec() };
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

/// What pages can see of the clipboard: every kind of text, and pictures as files.
type Pasted = (Vec<(String, String)>, Vec<(String, Value)>);
fn pasted(ctx: &mut Context, s: &Rc<Shared>) -> Pasted {
    let shell = &s.hooks.shell;
    let (mut texts, mut files) = (Vec::new(), Vec::new());
    for f in shell.clipboard_formats() {
        if f == "image/png" {
            let bytes = shell.clipboard_get(&f).unwrap_or_default();
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as f64;
            if let Ok(file) = crate::desktop::new_file(ctx, "image.png", &f, bytes, now) {
                files.push((f, file));
            }
        } else if (f.starts_with("text/") || f.starts_with("application/")) && let Some(b) = shell.clipboard_get(&f) {
            // Browsers put a mark at the end of HTML.
            texts.push((f, String::from_utf8_lossy(&b).trim_end_matches('\0').to_owned()));
        }
    }
    (texts, files)
}

/// The native half of `js/clipboard.js`.
pub fn clipboard_native(ctx: &mut Context) -> nw_js::JsResult<Object> {
    let o = ctx.new_object();
    methods(
        ctx,
        &o,
        &[
            ("formats", 0, |ctx, _, _| {
                let list = shared(ctx).hooks.shell.clipboard_formats().iter().map(|f| js_str(f)).collect();
                Ok(ctx.new_array(list).into())
            }),
            ("get", 1, |ctx, _, args| {
                let f = str_arg(ctx, args, 0)?;
                Ok(shared(ctx).hooks.shell.clipboard_get(&f).map_or(Value::Null, |b| ctx.new_array_buffer(b).into()))
            }),
            ("set", 1, |ctx, _, args| {
                let mut out = Vec::new();
                for pair in ctx.list_from_array_like(args.at(0))? {
                    let pair = ctx.list_from_array_like(&pair)?;
                    out.push((string(ctx, pair.at(0))?, nw_node::util::with_bytes(pair.at(1), <[u8]>::to_vec).unwrap_or_default()));
                }
                shared(ctx).hooks.shell.clipboard_set(out);
                Ok(U)
            }),
        ],
    );
    Ok(o)
}

pub fn selected_text(s: &Rc<Shared>, id: NodeId) -> String {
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
    is_editable(&s.doc(), id) && crate::rich::insert(ctx, s, id, "", kind)
}

pub const COMMANDS: &[&str] = &["copy", "cut", "paste", "selectall", "pasteandmatchstyle", "undo", "redo", "inserttext", "inserthtml", "delete", "forwarddelete"];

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
        "copy" | "cut" | "paste" | "pasteandmatchstyle" => {
            let pastes = cmd.starts_with("paste");
            let event = if pastes { "paste" } else { cmd };
            let (texts, files) = if pastes { pasted(ctx, s) } else { Default::default() };
            let find = |f: &str| texts.iter().find(|t| t.0 == f).map(|t| t.1.replace("\r\n", "\n")).filter(|t| !t.is_empty());
            let (plain, html) = (find("text/plain"), find("text/html"));
            let transfer = new_transfer(ctx, s, texts, files, &[]);
            let init = EventInit { bubbles: true, cancelable: true, composed: true };
            let go = fire(ctx, &s.wrap(id), "ClipboardEvent", event, init, &[("clipboardData", (&transfer).into())]);
            if pastes {
                let rich = !text_control && cmd == "paste" && !crate::rich::is_plain(s, id);
                match (html.filter(|_| rich && go), plain.filter(|_| go)) {
                    (Some(h), _) => drop(crate::rich::insert_html(ctx, s, id, &h, true)),
                    (None, Some(t)) => drop(insert(ctx, s, id, &t, "insertFromPaste")),
                    _ => {}
                }
                return true;
            }
            let bytes = |f: &str, t: String| (f.to_owned(), t.into_bytes());
            if go {
                let text = selected_text(s, id);
                if !text.is_empty() {
                    let mut out = vec![bytes("text/plain", text)];
                    if !text_control {
                        out.push(bytes("text/html", crate::range::selected_html(ctx, s)));
                    }
                    s.hooks.shell.clipboard_set(out);
                    if cmd == "cut" {
                        delete_selection(ctx, s, id, "deleteByCut");
                    }
                }
            } else if let Some(t) = transfer.host::<DataTransfer>() {
                // The page supplied its own data.
                let items = t.items.borrow();
                if !items.is_empty() {
                    s.hooks.shell.clipboard_set(items.iter().map(|(f, t)| bytes(f, t.clone())).collect());
                }
            }
            true
        }
        "undo" | "redo" if text_control || is_editable(&s.doc(), id) => undo(ctx, s, id, cmd == "redo"),
        "delete" | "forwarddelete" if text_control => delete(ctx, s, id, cmd == "delete", false),
        "delete" | "forwarddelete" if is_editable(&s.doc(), id) => crate::rich::delete(ctx, s, id, cmd == "delete", false),
        _ => false,
    }
}

/// `document.execCommand` and shell menu items.
pub fn command(ctx: &mut Context, s: &Rc<Shared>, cmd: &str, value: &str) -> bool {
    if crate::rich::FORMATS.contains(&cmd) {
        return crate::rich::format(ctx, s, cmd, value);
    }
    // The focus may be on a button of a toolbar meanwhile.
    let target = crate::rich::editing_host(s).or_else(|| {
        let doc = s.doc();
        doc.focused().or_else(|| doc.body())
    });
    let Some(id) = target else { return false };
    match cmd {
        "inserttext" => insert(ctx, s, id, value, "insertText"),
        "inserthtml" => is_editable(&s.doc(), id) && crate::rich::insert_html(ctx, s, id, value, false),
        _ => run(ctx, s, id, cmd),
    }
}

/// `items.add(file)` and `items.add(text, type)`
fn add_item(ctx: &mut Context, _: &Value, args: &[Value], d: &[Value]) -> R {
    if args.at(0).as_object().is_some() {
        let ty = opt(ctx, args.at(0), "type")?;
        let ty = string(ctx, &ty)?;
        this_transfer(ctx, &d[0])?.files.borrow_mut().push((ty, args[0].clone()));
        return Ok(U);
    }
    let (text, ty) = (str_arg(ctx, args, 0)?, format(&str_arg(ctx, args, 1)?));
    this_transfer(ctx, &d[0])?.items.borrow_mut().push((ty, text));
    Ok(U)
}
/// `items.remove(index)` and `items.clear()`
fn remove_item(ctx: &mut Context, _: &Value, args: &[Value], d: &[Value]) -> R {
    let index = args.at(0).as_f64().map(|n| n as usize);
    let t = this_transfer(ctx, &d[0])?;
    let (mut items, mut files) = (t.items.borrow_mut(), t.files.borrow_mut());
    match index {
        None => {
            items.clear();
            files.clear();
        }
        Some(i) if i < items.len() => drop(items.remove(i)),
        Some(i) if i - items.len() < files.len() => drop(files.remove(i - items.len())),
        _ => {}
    }
    Ok(U)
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
            ("setDragImage", 3, crate::drag::set_drag_image),
        ],
    );
    getters(
        ctx,
        &c.1,
        &[
            ("types", |ctx, this, _| {
                let t = this_transfer(ctx, this)?;
                let mut types: Vec<Value> = t.items.borrow().iter().map(|i| js_str(&i.0)).collect();
                if !t.files.borrow().is_empty() {
                    types.push(js_str("Files"));
                }
                Ok(ctx.new_array(types).into())
            }),
            ("files", |ctx, this, _| {
                let files = this_transfer(ctx, this)?.files.borrow().iter().filter(|f| !f.1.is_null()).map(|f| f.1.clone()).collect();
                Ok(crate::desktop::file_list(ctx, files)?.into())
            }),
            ("items", |ctx, this, _| {
                let t = this_transfer(ctx, this)?;
                let texts = t.items.borrow().iter().map(|(f, t)| (f.clone(), js_str(t))).collect::<Vec<_>>();
                let mut out = Vec::new();
                let files = t.files.borrow().clone();
                for (i, (ty, v)) in texts.iter().chain(&files).enumerate() {
                    let o = ctx.new_object();
                    let text = i < texts.len();
                    ctx.def(&o, "kind", js_str(if text { "string" } else { "file" }), nw_js::ENUMERABLE);
                    ctx.def(&o, "type", js_str(ty), nw_js::ENUMERABLE);
                    let file = if text { Value::Null } else { v.clone() };
                    let f = ctx.new_data_function("getAsFile", 0, |_, _, _, d| Ok(d[0].clone()), vec![file]);
                    ctx.def(&o, "getAsFile", f, nw_js::HIDDEN);
                    let f = |ctx: &mut Context, _: &Value, args: &[Value], d: &[Value]| {
                        if let (Value::Object(f), false) = (args.at(0), d[0].is_null()) {
                            let (f, v) = (f.clone(), d[0].clone());
                            nw_node::event_loop::EventLoop::of(ctx).add_timer(std::time::Duration::ZERO, false, move |ctx| ctx.call(&Value::Object(f.clone()), &U, std::slice::from_ref(&v)).map(drop));
                        }
                        Ok(U)
                    };
                    let f = ctx.new_data_function("getAsString", 1, f, vec![if text { v.clone() } else { Value::Null }]);
                    ctx.def(&o, "getAsString", f, nw_js::HIDDEN);
                    if let Some(p) = i.checked_sub(texts.len()).and_then(|i| t.paths.get(i)) {
                        let entry = crate::files::dropped(ctx, p);
                        let f = |ctx: &mut Context, _: &Value, _: &[Value], d: &[Value]| {
                            let files = crate::script::part(ctx, "files")?;
                            ctx.invoke(&files.into(), "dropped", d)
                        };
                        let f = ctx.new_data_function("getAsFileSystemHandle", 0, f, vec![entry]);
                        ctx.def(&o, "getAsFileSystemHandle", f, nw_js::HIDDEN);
                    }
                    out.push(o.into());
                }
                let list = ctx.new_array(out);
                for (name, f) in [("add", add_item as nw_js::function::NativeDataFn), ("remove", remove_item), ("clear", remove_item)] {
                    let f = ctx.new_data_function(name, 0, f, vec![this.clone()]);
                    ctx.def(&list, name, f, nw_js::HIDDEN);
                }
                Ok(list.into())
            }),
        ],
    );
    ctx.def(&c.1, "dropEffect", "none", nw_js::ALL);
    ctx.def(&c.1, "effectAllowed", "uninitialized", nw_js::ALL);
    s.classes.borrow_mut().insert("DataTransfer", c.1);
}
