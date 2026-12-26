//! What pages get from the desktop: notifications, dropped files and file inputs.

use crate::bind::*;
use crate::shared::*;
use nw_dom::NodeId;
use nw_js::{Args, Context, Host, JsResult, Object, Value};
use nw_node::events::{EventInit, fire};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// A message for the user, from `new Notification()`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Notification {
    /// For [`crate::Page::notification`].
    pub id: u32,
    pub title: String,
    pub body: String,
    /// Absolute URL, or empty.
    pub icon: String,
    /// A new notification replaces an old one with the same tag, unless empty.
    pub tag: String,
    pub silent: bool,
}
/// What an `<input type=file>` asks for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileRequest {
    /// Extensions like `.png` and types like `image/*`; empty for all files.
    pub accept: Vec<String>,
    pub multiple: bool,
    pub directory: bool,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DragKind {
    /// Files are held over the page. Repeat this while they move.
    Over,
    /// They left the window, or the user gave up.
    Leave,
    Drop,
}

#[derive(Default)]
pub struct State {
    /// Notifications that are still shown.
    shown: RefCell<Vec<(u32, Object)>>,
    last_id: Cell<u32>,
    /// What files are held over, and whether the page takes them.
    over: Cell<Option<(NodeId, bool)>>,
}

struct Shown(u32);
impl Host for Shown {}

fn notification(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> R {
    let proto = ctor_proto(ctx, nt)?;
    need(ctx, args, 1)?;
    let s = shared(ctx);
    let title = string(ctx, &args[0])?;
    let options = args.at(1);
    let mut get = |name: &str| -> JsResult<String> {
        let v = opt(ctx, options, name)?;
        if v.is_undefined() { Ok(String::new()) } else { string(ctx, &v) }
    };
    let (body, icon, tag) = (get("body")?, get("icon")?, get("tag")?);
    let icon = if icon.is_empty() { icon } else { s.resolve_url(&icon) };
    let silent = opt_bool(ctx, options, "silent")?;
    let data = opt(ctx, options, "data")?;
    let id = s.desktop.last_id.get() + 1;
    s.desktop.last_id.set(id);
    let o = ctx.new_host(Shown(id), proto);
    for (name, v) in [("title", js_str(&title)), ("body", js_str(&body)), ("icon", js_str(&icon)), ("tag", js_str(&tag))] {
        ctx.def(&o, name, v, nw_js::ENUMERABLE);
    }
    ctx.def(&o, "data", if data.is_undefined() { Value::Null } else { data }, nw_js::ENUMERABLE);
    s.desktop.shown.borrow_mut().push((id, o.clone()));
    s.hooks.shell.notify(&Notification { id, title, body, icon, tag, silent });
    let shown = o.clone();
    nw_node::event_loop::EventLoop::of(ctx).add_timer(std::time::Duration::ZERO, false, move |ctx| {
        fire(ctx, &shown, "Event", "show", EventInit::default(), &[]);
        Ok(())
    });
    Ok(o.into())
}

/// The user clicked or closed a notification.
pub fn notification_event(ctx: &mut Context, s: &Rc<Shared>, id: u32, clicked: bool) {
    let found = s.desktop.shown.borrow().iter().position(|n| n.0 == id);
    let Some(i) = found else { return };
    let o = s.desktop.shown.borrow()[i].1.clone();
    if clicked {
        fire(ctx, &o, "Event", "click", EventInit { cancelable: true, ..Default::default() }, &[]);
    } else {
        s.desktop.shown.borrow_mut().retain(|n| n.0 != id);
        fire(ctx, &o, "Event", "close", EventInit::default(), &[]);
    }
}

/// A type by extension, for the few that pages look at.
fn mime(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "json" => "application/json",
        "zip" => "application/zip",
        "txt" | "log" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "mp4" => "video/mp4",
        _ => "",
    }
}
/// A list of `File`s with their content. As in Electron, each has a `path`.
fn file_list(ctx: &mut Context, paths: &[PathBuf]) -> JsResult<Object> {
    let g = ctx.global();
    let class = ctx.get(&g, "File")?;
    let mut files = Vec::new();
    for p in paths {
        let Value::Object(class) = &class else { break };
        // Folders have no content.
        let bytes = std::fs::read(p).unwrap_or_default();
        let modified = std::fs::metadata(p).and_then(|m| m.modified()).ok();
        let modified = modified.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0.0, |d| d.as_millis() as f64);
        let part = ctx.new_array_buffer(bytes);
        let options = ctx.new_object();
        ctx.def(&options, "type", js_str(mime(p)), nw_js::ALL);
        ctx.def(&options, "lastModified", modified, nw_js::ALL);
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        let parts = ctx.new_array(vec![part.into()]);
        let file = ctx.construct(class, &[parts.into(), js_str(&name), options.into()], None)?;
        if let Value::Object(f) = &file {
            ctx.def(f, "path", js_str(&p.to_string_lossy()), nw_js::ENUMERABLE);
        }
        files.push(file);
    }
    let list = ctx.new_array(files);
    let item = ctx.get(&list, "at")?;
    ctx.def(&list, "item", item, nw_js::HIDDEN);
    Ok(list)
}

/// `dataTransfer` for files. Their content is only there once they are dropped.
fn transfer(ctx: &mut Context, s: &Shared, paths: &[PathBuf], dropped: bool) -> JsResult<Object> {
    let t = crate::editing::new_transfer(ctx, s, None);
    let files = file_list(ctx, if dropped { paths } else { &[] })?;
    let mut items = Vec::new();
    for (i, p) in paths.iter().enumerate() {
        let item = ctx.new_object();
        ctx.def(&item, "kind", js_str("file"), nw_js::ENUMERABLE);
        ctx.def(&item, "type", js_str(mime(p)), nw_js::ENUMERABLE);
        let file = ctx.get(&files, i as u32)?;
        let get = ctx.new_data_function("getAsFile", 0, |_, _, _, d| Ok(if d[0].is_undefined() { Value::Null } else { d[0].clone() }), vec![file]);
        ctx.def(&item, "getAsFile", get, nw_js::HIDDEN);
        items.push(item.into());
    }
    let (items, types) = (ctx.new_array(items), ctx.new_array(vec![js_str("Files")]));
    ctx.def(&t, "files", files, nw_js::ENUMERABLE);
    ctx.def(&t, "items", items, nw_js::ENUMERABLE);
    ctx.def(&t, "types", types, nw_js::ENUMERABLE);
    ctx.def(&t, "effectAllowed", js_str("all"), nw_js::ALL);
    Ok(t)
}

/// Files dragged in from outside. `fields` are those of a mouse event. Returns whether the page
/// takes them there.
pub fn drag(ctx: &mut Context, s: &Rc<Shared>, kind: DragKind, target: Option<NodeId>, fields: &[(&'static str, Value)], paths: &[PathBuf]) -> JsResult<bool> {
    let data = transfer(ctx, s, paths, kind == DragKind::Drop)?;
    let mut fields = fields.to_vec();
    fields.push(("dataTransfer", data.into()));
    let mut send = |id: NodeId, ty: &str| {
        let init = EventInit { bubbles: true, cancelable: ty != "dragleave", composed: true };
        // True if the page called `preventDefault`, which here means yes.
        s.doc().get(id).is_some() && !fire(ctx, &s.wrap(id), "DragEvent", ty, init, &fields)
    };
    let old = s.desktop.over.take();
    let target = target.filter(|_| kind != DragKind::Leave);
    if target != old.map(|o| o.0) {
        if let Some(t) = target {
            send(t, "dragenter");
        }
        if let Some((o, _)) = old {
            send(o, "dragleave");
        }
    }
    let Some(t) = target else { return Ok(false) };
    if kind == DragKind::Over {
        let accepted = send(t, "dragover");
        s.desktop.over.set(Some((t, accepted)));
        return Ok(accepted);
    }
    // Dropping without any move before counts as a move first.
    let accepted = match old {
        Some((o, accepted)) if o == t => accepted,
        _ => send(t, "dragover"),
    };
    if accepted {
        send(t, "drop");
    } else {
        send(t, "dragleave");
    }
    Ok(accepted)
}

/// Click on an `<input type=file>`.
pub fn choose_files(ctx: &mut Context, s: &Rc<Shared>, id: NodeId) -> JsResult<()> {
    let request = FileRequest {
        accept: s.attr(id, "accept").unwrap_or_default().split(',').map(|a| a.trim().to_owned()).filter(|a| !a.is_empty()).collect(),
        multiple: s.attr(id, "multiple").is_some(),
        directory: s.attr(id, "webkitdirectory").is_some(),
    };
    let o = s.wrap(id);
    match s.hooks.shell.choose_files(&request) {
        Some(paths) => {
            let list = file_list(ctx, &paths)?;
            set_files(&o, Some(list));
            fire(ctx, &o, "Event", "input", EventInit { bubbles: true, composed: true, ..Default::default() }, &[]);
            fire(ctx, &o, "Event", "change", crate::forms::BUBBLE, &[]);
        }
        None => {
            fire(ctx, &o, "Event", "cancel", crate::forms::BUBBLE, &[]);
        }
    }
    Ok(())
}
pub fn set_files(input: &Object, list: Option<Object>) {
    if let Some(h) = input.host::<NodeHost>() {
        let old = std::mem::replace(&mut h.extra().files, list);
        drop(old);
    }
}
/// `input.files`
pub fn files(ctx: &mut Context, h: &NodeHost) -> JsResult<Object> {
    let known = h.extra().files.clone();
    if let Some(f) = known {
        return Ok(f);
    }
    let list = file_list(ctx, &[])?;
    h.extra().files = Some(list.clone());
    Ok(list)
}

pub fn setup(ctx: &mut Context, s: &Rc<Shared>) {
    let target = event_target(ctx);
    let c = class(ctx, "Notification", Some((&target.0, &target.1)), 1, notification);
    methods(
        ctx,
        &c.1,
        &[("close", 0, |ctx, this, _| {
            let Some(id) = this.as_object().and_then(|o| o.host::<Shown>()).map(|n| n.0) else { return illegal(ctx, &[], None) };
            let s = shared(ctx);
            s.hooks.shell.close_notification(id);
            nw_node::event_loop::EventLoop::of(ctx).add_timer(std::time::Duration::ZERO, false, move |ctx| {
                notification_event(ctx, &s, id, false);
                Ok(())
            });
            Ok(U)
        })],
    );
    nw_node::events::define_handlers(ctx, &c.1, &["show", "click", "close", "error"]);
    ctx.def(&c.0, "permission", js_str("granted"), nw_js::ENUMERABLE);
    methods(
        ctx,
        &c.0,
        &[("requestPermission", 0, |ctx, _, args| {
            if args.at(0).is_callable() {
                ctx.call(args.at(0), &U, &[js_str("granted")])?;
            }
            let p = ctx.new_promise();
            ctx.resolve_promise(&p, js_str("granted"));
            Ok(p.into())
        })],
    );
    s.classes.borrow_mut().insert("Notification", c.1);
}
