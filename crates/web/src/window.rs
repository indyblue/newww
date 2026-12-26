//! The global object: `window` members that are not defined elsewhere, `navigator`, `screen`.

use crate::bind::*;
use crate::page::Event;
use crate::shared::*;
use nw_js::{ALL, Args, Context, Exotic, Host, JsResult, Object, Prop, PropKey, Value};
use nw_node::event_loop::EventLoop;
use nw_node::{builtin, events};
use std::cell::Cell;
use std::rc::{Rc, Weak};
use std::time::Duration;

/// Events only windows have.
pub const HANDLERS: &[&str] = &[
    "afterprint", "beforeprint", "beforeunload", "hashchange", "languagechange", "message", "messageerror", "offline", "online", "pagehide", "pageshow", "popstate",
    "storage", "unload",
];

fn alert(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let text = if args.is_empty() { String::new() } else { string(ctx, &args[0])? };
    shared(ctx).hooks.shell.alert(&text);
    Ok(U)
}
fn confirm(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let text = if args.is_empty() { String::new() } else { string(ctx, &args[0])? };
    Ok(shared(ctx).hooks.shell.confirm(&text).into())
}
fn prompt(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let text = if args.is_empty() { String::new() } else { string(ctx, &args[0])? };
    let default = if args.at(1).is_undefined() { String::new() } else { string(ctx, &args[1])? };
    Ok(shared(ctx).hooks.shell.prompt(&text, &default).map_or(Value::Null, |t| js_str(&t)))
}
/// `window.open`: up to the embedder. There is no connection to the new window.
fn open(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let mut text = [String::new(), "_blank".to_owned(), String::new()];
    for (i, t) in text.iter_mut().enumerate() {
        if !args.at(i).is_nullish() {
            *t = string(ctx, &args[i])?;
        }
    }
    let [url, target, features] = text;
    let s = shared(ctx);
    let url = if url.is_empty() { "about:blank".to_owned() } else { s.resolve_url(&url) };
    s.hooks.emit(Event::Open { url, target, features });
    Ok(Value::Null)
}

/// `postMessage(message, targetOrigin, transfer)` or `postMessage(message, { targetOrigin, transfer })`,
/// from the window to itself.
fn post_message(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let origin = shared(ctx).location.url.borrow().origin();
    let (target, transfer) = match args.at(1) {
        Value::Object(o) => (ctx.get(o, "targetOrigin")?, args.at(1)),
        v => (v.clone(), args.at(2)),
    };
    let transfer = nw_node::ports::transfer_arg(ctx, transfer)?;
    let message = Cell::new(Some(nw_node::clone::serialize(ctx, args.at(0), &transfer)?));
    if !target.is_undefined() {
        let target = string(ctx, &target)?;
        let same = matches!(target.as_str(), "*" | "/") || target.trim_end_matches('/') == origin || target.starts_with("file:") && origin == "null";
        if !same {
            return Ok(U);
        }
    }
    EventLoop::of(ctx).add_timer(Duration::ZERO, false, move |ctx| {
        let Some(message) = message.take() else { return Ok(()) };
        let window = ctx.global();
        let (data, ports) = message.deserialize(ctx)?;
        let ports = ctx.new_array(ports);
        let fields = [("data", data), ("ports", ports.into()), ("origin", js_str(&origin)), ("source", (&window).into())];
        events::fire(ctx, &window, "MessageEvent", "message", events::EventInit::default(), &fields);
        Ok(())
    });
    Ok(U)
}

/// Sits on the prototype chain of the window and makes elements global variables by `id`.
struct Named(Weak<Shared>);
impl Host for Named {
    fn exotic(&self) -> Option<&dyn Exotic> {
        Some(self)
    }
}
impl Exotic for Named {
    fn get_own(&self, _: &mut Context, _: &Object, key: &PropKey) -> JsResult<Option<Prop>> {
        let (Some(s), PropKey::Atom(a)) = (self.0.upgrade(), key) else { return Ok(None) };
        if !a.is_string() {
            return Ok(None);
        }
        let found = s.doc().get_element_by_id(&a.as_str().to_string());
        Ok(found.map(|id| Prop::data(s.wrap(id), nw_js::HIDDEN)))
    }
}

/// Read-only numbers that depend on the window.
fn number(name: &str, s: &Shared) -> f64 {
    let (m, at, screen) = (s.view.media.get(), s.view.screen_position.get(), s.view.screen_size.get());
    match name {
        "innerWidth" | "outerWidth" => m.width as f64,
        "innerHeight" | "outerHeight" => m.height as f64,
        "devicePixelRatio" => m.scale as f64,
        "screenX" | "screenLeft" => at.0,
        "screenY" | "screenTop" => at.1,
        "scrollX" | "pageXOffset" => s.page_scroll().0 as f64,
        "scrollY" | "pageYOffset" => s.page_scroll().1 as f64,
        "width" | "availWidth" => screen.0,
        "height" | "availHeight" => screen.1,
        _ => 0.0,
    }
}
fn numbers(ctx: &mut Context, o: &Object, names: &[&str]) {
    let get: nw_js::function::NativeDataFn = |ctx, _, _, d| {
        let name = string(ctx, &d[0])?;
        Ok(number(&name, &shared(ctx)).into())
    };
    // Pages may overwrite these with values of their own.
    let set: nw_js::function::NativeDataFn = |ctx, this, args, d| {
        let o = this.as_object().cloned().unwrap_or_else(|| ctx.global());
        let name = string(ctx, &d[0])?;
        ctx.def(&o, name.as_str(), args.at(0).clone(), ALL);
        Ok(U)
    };
    for name in names {
        data_accessor(ctx, o, name, get, Some(set), vec![js_str(name)]);
    }
}

fn navigator(ctx: &mut Context, user_agent: &str) {
    let n = class(ctx, "Navigator", None, 0, illegal);
    let platform = if cfg!(windows) {
        "Win32"
    } else if cfg!(target_os = "macos") {
        "MacIntel"
    } else {
        "Linux x86_64"
    };
    let language = std::env::var("LC_ALL").or_else(|_| std::env::var("LANG")).unwrap_or_default();
    let language = language.split('.').next().unwrap_or("").replace('_', "-");
    let language = if language.len() < 2 || language == "POSIX" { "en-US".to_owned() } else { language };
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let languages = ctx.new_array(vec![js_str(&language)]);
    let o = ctx.new_object_with_proto(Some(n.1.clone()));
    let values: [(&str, Value); 14] = [
        ("userAgent", js_str(user_agent)),
        ("appVersion", js_str(user_agent.trim_start_matches("Mozilla/"))),
        ("appName", js_str("Netscape")),
        ("appCodeName", js_str("Mozilla")),
        ("product", js_str("Gecko")),
        ("vendor", js_str("")),
        ("platform", js_str(platform)),
        ("language", js_str(&language)),
        ("languages", languages.into()),
        ("onLine", true.into()),
        ("cookieEnabled", true.into()),
        ("webdriver", false.into()),
        ("maxTouchPoints", 0.into()),
        ("hardwareConcurrency", threads.into()),
    ];
    for (name, v) in values {
        data_accessor(ctx, &n.1, name, |_, _, _, d| Ok(d[0].clone()), None, vec![v]);
    }
    methods(
        ctx,
        &n.1,
        &[("vibrate", 1, |_, _, _| Ok(false.into())), ("javaEnabled", 0, |_, _, _| Ok(false.into()))],
    );
    crate::script::members(ctx, &n.1, "platform", "sendBeacon", "locks permissions");
    let c = class(ctx, "Clipboard", None, 0, illegal);
    methods(
        ctx,
        &c.1,
        &[
            ("readText", 0, |ctx, _, _| {
                let text = shared(ctx).hooks.shell.clipboard_get("text/plain").unwrap_or_default();
                let p = ctx.new_promise();
                ctx.resolve_promise(&p, js_str(&String::from_utf8_lossy(&text)));
                Ok(p.into())
            }),
            ("writeText", 1, |ctx, _, args| {
                let text = str_arg(ctx, args, 0)?;
                shared(ctx).hooks.shell.clipboard_set(vec![("text/plain".into(), text.into())]);
                let p = ctx.new_promise();
                ctx.resolve_promise(&p, U);
                Ok(p.into())
            }),
        ],
    );
    let g = ctx.global();
    builtin::register_native(ctx, "web/clipboard", crate::editing::clipboard_native);
    builtin::register_module(ctx, "web/clipboard", include_str!("../js/clipboard.js"));
    builtin::lazy_property(ctx, &g, "ClipboardItem", "web/clipboard", false);
    builtin::lazy_property(ctx, &c.1, "read", "web/clipboard", false);
    builtin::lazy_property(ctx, &c.1, "write", "web/clipboard", false);
    let clipboard = ctx.new_object_with_proto(Some(c.1));
    ctx.def(&o, "clipboard", clipboard, ALL);
    ctx.def(&ctx.global(), "navigator", o, ALL);
}

/// `document.fonts`: everything counts as loaded.
fn font_set(ctx: &mut Context, s: &Shared) {
    let target = events::event_target_proto(ctx);
    let o = ctx.new_object_with_proto(Some(target));
    let ready = ctx.new_promise();
    ctx.resolve_promise(&ready, (&o).into());
    ctx.def(&o, "ready", ready, ALL);
    ctx.def(&o, "status", "loaded", ALL);
    methods(
        ctx,
        &o,
        &[
            ("check", 1, |_, _, _| Ok(true.into())),
            ("load", 1, |ctx, _, _| {
                let p = ctx.new_promise();
                let list = ctx.new_array(vec![]);
                ctx.resolve_promise(&p, list.into());
                Ok(p.into())
            }),
            ("add", 1, |_, this, _| Ok(this.clone())),
            ("delete", 1, |_, _, _| Ok(false.into())),
            ("forEach", 1, |_, _, _| Ok(U)),
        ],
    );
    *s.view.fonts.borrow_mut() = Some(o);
}

pub fn setup(ctx: &mut Context, s: &Rc<Shared>, user_agent: &str) {
    let target = event_target(ctx);
    let w = class(ctx, "Window", Some((&target.0, &target.1)), 0, illegal);
    let g = ctx.global();
    let named = ctx.new_host(Named(Rc::downgrade(s)), target.1.clone());
    let _ = ctx.set_proto(&w.1, Some(named));
    let _ = ctx.set_proto(&g, Some(w.1));
    events::install_global(ctx);
    events::define_handlers(ctx, &g, crate::html::HANDLERS);
    events::define_handlers(ctx, &g, HANDLERS);
    for name in ["window", "self", "top", "parent", "frames"] {
        ctx.def(&g, name, &g, ALL);
    }
    let document = s.document();
    ctx.def(&g, "document", document, nw_js::ENUMERABLE);
    for (name, v) in [
        ("name", js_str("")),
        ("status", js_str("")),
        ("closed", false.into()),
        ("length", 0.into()),
        ("opener", Value::Null),
        ("frameElement", Value::Null),
        ("isSecureContext", true.into()),
        ("crossOriginIsolated", false.into()),
        ("origin", js_str(&s.location.url.borrow().origin())),
    ] {
        ctx.def(&g, name, v, ALL);
    }
    numbers(
        ctx,
        &g,
        &[
            "innerWidth", "innerHeight", "outerWidth", "outerHeight", "devicePixelRatio", "screenX", "screenY", "screenLeft", "screenTop", "scrollX",
            "scrollY", "pageXOffset", "pageYOffset",
        ],
    );
    let screen = class(ctx, "Screen", None, 0, illegal);
    let o = ctx.new_object_with_proto(Some(screen.1.clone()));
    numbers(ctx, &screen.1, &["width", "height", "availWidth", "availHeight", "availLeft", "availTop"]);
    ctx.def(&o, "colorDepth", 24, ALL);
    ctx.def(&o, "pixelDepth", 24, ALL);
    ctx.def(&g, "screen", o, ALL);
    methods(
        ctx,
        &g,
        &[
            ("alert", 0, alert),
            ("confirm", 0, confirm),
            ("prompt", 0, prompt),
            ("open", 0, open),
            ("close", 0, |ctx, _, _| {
                shared(ctx).hooks.emit(Event::Close);
                Ok(U)
            }),
            ("postMessage", 1, post_message),
            ("focus", 0, |_, _, _| Ok(U)),
            ("blur", 0, |_, _, _| Ok(U)),
            ("print", 0, |ctx, _, _| {
                shared(ctx).hooks.emit(Event::Print);
                Ok(U)
            }),
            ("stop", 0, |_, _, _| Ok(U)),
        ],
    );
    navigator(ctx, user_agent);
    font_set(ctx, s);
}
