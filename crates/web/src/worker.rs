//! Dedicated workers: a context on a thread of its own, without a document.

use crate::bind::*;
use crate::client::Client;
use crate::loader::{Modules, Reader, is_file, not_allowed};
use crate::page::{ConsoleLevel, WorkerPreload};
use crate::shared::Shared;
use nw_js::{Args, Context, Host, I, Value};
use nw_node::event_loop::{EventLoop, LoopHandle, Uncaught, enter};
use nw_node::worker::Thread;
use nw_node::{clone, web_api};
use std::rc::Rc;
use std::sync::mpsc;

/// Ends the thread when nothing refers to the `Worker` any more.
struct Handle(#[expect(dead_code, reason = "dropped with the object")] Thread);
impl Host for Handle {}

fn console(page: &LoopHandle, level: ConsoleLevel, text: String) {
    page.post(move |ctx| web_api::console_write(ctx, level, &text));
}

/// (url, is module, name, port, on error) -> handle
pub fn start(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let (url, module, name) = (str_arg(ctx, args, 0)?, args.at(1).truthy(), str_arg(ctx, args, 2)?);
    let message = clone::serialize(ctx, args.at(3), std::slice::from_ref(args.at(3)))?;
    let on_error = args.at(4).clone();
    let l = EventLoop::of(ctx);
    let errors = l.channel(move |ctx: &mut Context, (text, file, line, col): (String, String, u32, u32)| {
        enter(ctx, |ctx| ctx.call(&on_error, &U, &[js_str(&text), js_str(&file), line.into(), col.into()]).map(drop));
    });
    let page = l.handle();
    let own = match ctx.data::<Shared>() {
        Some(s) => Inherited { client: s.hooks.client(), preload: s.hooks.worker_preload, local: s.local },
        None => ctx.data::<Inherited>().map(|i| (*i).clone()).unwrap_or_default(),
    };
    let databases = ctx.data::<crate::indexeddb::Place>().and_then(|p| p.0.clone());
    let fonts = crate::canvas::fonts_to_share(ctx);
    let g = ctx.global();
    let navigator = ctx.get(&g, "navigator")?;
    let language = opt(ctx, &navigator, "language")?;
    let (language, title) = (string(ctx, &language)?, name.clone());
    // A page may take the URL back as soon as the worker is made.
    let blob = nw_node::blob_urls::get(&url);
    let thread = Thread::spawn(&title, move |ctx| {
        ctx.set_data(Rc::new(nw_node::cookies::Partition(own.client.partition)));
        web_api::install(ctx);
        EventLoop::of(ctx).report_rejections_later();
        nw_node::events::install_global(ctx);
        crate::canvas::setup_worker(ctx, fonts.clone());
        ctx.set_data(Rc::new(own.clone()));
        ctx.set_data(Rc::new(crate::indexeddb::Place(databases.clone())));
        let to = page.clone();
        web_api::set_console_hook(ctx, move |_, level, text| console(&to, level, text.to_owned()));
        EventLoop::of(ctx).set_uncaught_hook(move |ctx, e, kind, promise| {
            // The global object's own handlers come first; what they leave is for the page.
            if web_api::fire_error(ctx, e, kind, promise) {
                return;
            }
            let text = ctx.describe_error(e);
            if kind == Uncaught::Rejection {
                return web_api::console_write(ctx, ConsoleLevel::Error, &format!("Uncaught (in promise) {text}"));
            }
            let (file, line, col) = web_api::position(&text);
            errors.send((format!("Uncaught {}", text.lines().next().unwrap_or_default()), file.to_owned(), line, col));
        });
        let Inherited { client, preload, local } = own.clone();
        let (to, agent) = (page.clone(), client.user_agent.clone());
        let own = url.clone();
        ctx.set_data(Rc::new(Reader(Box::new(move |url| {
            if let Some(b) = blob.as_ref().filter(|_| url == own) {
                return Ok(b.0.to_vec());
            }
            if let Some(r) = crate::loader::fetch_here(url, &client) {
                return r;
            }
            if !local && is_file(url) {
                return Err(not_allowed(url));
            }
            if let Some(path) = nw_node::url::file_url_to_path(url) {
                return std::fs::read(path).map_err(|e| e.to_string());
            }
            // Other schemes are up to the shell, which only the page can ask.
            let (tx, rx) = mpsc::channel();
            let url = url.to_owned();
            to.post(move |ctx| drop(tx.send(crate::loader::read(ctx, &url))));
            rx.recv().unwrap_or_else(|_| Err("the page is gone".into()))
        }))));
        nw_node::modules::install(ctx);
        nw_node::modules::modules(ctx).conditions.borrow_mut().push("browser".into());
        if let Some(fallback) = ctx.loader.take() {
            ctx.loader = Some(Rc::new(Modules { page: None, base: url.clone(), fallback }));
        }
        if let Some(f) = preload {
            f(ctx, page.clone());
        }
        crate::script::globals(ctx, &["animate", "fonts", "media", "platform", "shadow", "socket", "svg", "webaudio", "xpath"]);
        enter(ctx, |ctx| {
            let port = message.deserialize(ctx)?.0;
            let scope = crate::script::part(ctx, "worker_scope")?;
            let navigator = ctx.new_object();
            let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
            for (name, v) in [("userAgent", js_str(&agent)), ("language", js_str(&language)), ("onLine", true.into()), ("hardwareConcurrency", threads.into())] {
                ctx.def(&navigator, name, v, nw_js::ALL);
            }
            ctx.invoke(&scope.into(), "start", &[port, js_str(&url), js_str(&name), module.into(), navigator.into()]).map(drop)
        });
    });
    match thread {
        Ok(t) => Ok(ctx.new_host(Handle(t), ctx.intr(I::ObjectP)).into()),
        Err(e) => Err(ctx.error(&format!("Cannot start a worker: {e}"))),
    }
}

/// What workers have from their page, also those that a worker starts.
#[derive(Clone, Default)]
struct Inherited {
    client: Client,
    /// [`crate::Options::worker_preload`]
    preload: Option<WorkerPreload>,
    /// See [`Shared::may_load`].
    local: bool,
}
/// Who requests of scripts are from.
pub fn client(ctx: &Context) -> Client {
    match ctx.data::<Shared>() {
        Some(s) => s.hooks.client(),
        None => ctx.data::<Inherited>().map(|i| i.client.clone()).unwrap_or_default(),
    }
}
pub fn is_local(ctx: &Context) -> bool {
    ctx.data::<Inherited>().is_some_and(|i| i.local)
}
