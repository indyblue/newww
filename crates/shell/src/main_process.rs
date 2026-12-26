//! The main process: a thread with a Node-style context, and the native half of `js/main.js`.

use crate::data::{Data, install_packing};
use crate::ui::{Answer, Op, UiHandle};
use nw_js::{Args, Context, Host, JsResult, Object, Value};
use nw_node::event_loop::{EventLoop, LoopHandle, enter};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{Sender, channel as channel_of_one};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// What to run, found out by the command line.
#[derive(Clone, Default)]
pub struct AppInfo {
    /// App folder, or the folder of a single script.
    pub path: PathBuf,
    pub name: String,
    pub version: String,
    pub packaged: bool,
    pub headless: bool,
    /// For debugging the windows
    pub inspector: Option<nw_inspect::Inspector>,
}

/// Per-context state of the bridge.
pub struct Bridge {
    ui: UiHandle,
    info: AppInfo,
    on_event: RefCell<Option<Object>>,
    replies: RefCell<HashMap<u64, Object>>,
    next: Cell<u64>,
    started: Cell<bool>,
    lock: RefCell<Option<crate::instance::Lock>>,
    shortcuts: RefCell<crate::global::Shortcuts>,
}
impl Host for Bridge {}

/// Sends events to the main process from the UI thread.
#[derive(Clone)]
pub struct MainHandle(LoopHandle);

/// Calls of [`MainHandle::ask`] without an answer, by number.
static WAITING: Mutex<BTreeMap<u32, Sender<Data>>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicU32 = AtomicU32::new(0);

fn waiting() -> MutexGuard<'static, BTreeMap<u32, Sender<Data>>> {
    WAITING.lock().unwrap_or_else(PoisonError::into_inner)
}

impl MainHandle {
    /// Sends an event of window `id`, with a number for the answer as its last argument, and blocks
    /// until the answer comes. The main process never waits for the UI thread, so this cannot lock up.
    pub fn ask(&self, id: u32, name: &'static str, mut args: Vec<Data>) -> Option<Data> {
        let (tx, rx) = channel_of_one();
        let call = NEXT.fetch_add(1, Ordering::Relaxed);
        waiting().insert(call, tx);
        args.push(Data::Num(call as f64));
        self.emit(id, name, args);
        rx.recv().ok()
    }
    pub fn emit(&self, id: u32, name: &'static str, args: Vec<Data>) {
        self.0.post(move |ctx| {
            let Some(b) = ctx.data::<Bridge>() else { return };
            let f = b.on_event.borrow().clone();
            if let Some(f) = f {
                enter(ctx, |ctx| {
                    let mut all = vec![Value::int(id as i32), name.into()];
                    for a in args {
                        all.push(a.into_js(ctx)?);
                    }
                    ctx.call(&f.into(), &Value::Undefined, &all)
                });
            }
        });
    }
}

pub const ELECTRON: &str = "module.exports = require('newww');";
/// Utility processes have only this, which here is Node's.
const UTILITY: &str = "exports.net = { fetch: (...args) => fetch(...args), isOnline: () => Object.values(require('os').networkInterfaces()).flat().some((a) => !a.internal) };";

/// Makes `require('newww')` available; the UI starts when it is first used.
pub fn install(ctx: &mut Context, ui: UiHandle, info: AppInfo) {
    ctx.set_data(Rc::new(Bridge {
        ui,
        info,
        on_event: RefCell::default(),
        replies: RefCell::default(),
        next: Cell::new(1),
        started: Cell::new(false),
        lock: RefCell::default(),
        shortcuts: RefCell::default(),
    }));
    for (name, source) in [
        ("newww", include_str!("../js/main.js")),
        ("electron", ELECTRON),
        ("electron/main", ELECTRON),
        ("electron/common", ELECTRON),
        ("newww/net", include_str!("../js/net.js")),
        ("newww/remote", include_str!("../js/remote.js")),
        // Always on here.
        ("@electron/remote/main", "module.exports = { initialize() {}, enable() {}, isInitialized: () => true };"),
        ("newww/dialog", include_str!("../js/dialog.js")),
        ("newww/compat", include_str!("../js/compat.js")),
        ("newww/print", include_str!("../js/print.js")),
        ("newww/watch", include_str!("../js/watch.js")),
        ("newww/dbus", include_str!("../js/dbus.js")),
        ("newww/bus-sync", include_str!("../js/bus_sync.js")),
        ("newww/notifier", include_str!("../js/notifier.js")),
        ("newww/tray", include_str!("../js/tray.js")),
        ("newww/safe-storage", include_str!("../js/safe_storage.js")),
        ("newww/power", include_str!("../js/power.js")),
        ("newww/ports", include_str!("../js/ports.js")),
        ("newww/port-bridge", include_str!("../js/port_bridge.js")),
        ("newww/utility", include_str!("../js/utility.js")),
        ("newww/request", include_str!("../js/request.js")),
        ("newww/session", include_str!("../js/session.js")),
        ("newww/downloads", include_str!("../js/downloads.js")),
        ("newww/views", include_str!("../js/views.js")),
        ("newww/stubs", include_str!("../js/stubs.js")),
        ("newww/debugger", include_str!("../js/debugger.js")),
        ("newww/net-request", include_str!("../js/net_request.js")),
    ] {
        nw_node::builtin::register_module(ctx, name, source);
    }
    nw_node::builtin::register_native(ctx, "tray", crate::tray::native);
    nw_node::builtin::register_native(ctx, "bus", crate::bus::native);
    nw_node::builtin::register_native(ctx, "ui", native);
}

/// Gives a child of `utilityProcess.fork` its `process.parentPort`.
pub fn install_utility(ctx: &mut Context) {
    for (name, source) in [
        ("newww/ports", include_str!("../js/ports.js")),
        ("newww/port-bridge", include_str!("../js/port_bridge.js")),
        ("newww/utility-child", include_str!("../js/utility_child.js")),
        ("electron", UTILITY),
        ("electron/utility", UTILITY),
        ("electron/common", UTILITY),
    ] {
        nw_node::builtin::register_module(ctx, name, source);
    }
    enter(ctx, |ctx| nw_node::builtin::require(ctx, "newww/utility-child"));
}

fn bridge(ctx: &mut Context) -> JsResult<Rc<Bridge>> {
    ctx.data::<Bridge>().ok_or_else(|| ctx.type_error("not the main process"))
}

pub fn is_headless(ctx: &mut Context) -> JsResult<bool> {
    Ok(bridge(ctx)?.info.headless)
}

fn native(ctx: &mut Context) -> JsResult<Object> {
    let b = bridge(ctx)?;
    if !b.started.replace(true) {
        let l = EventLoop::of(ctx);
        // The app lives until it quits, as in Electron.
        l.add_ref();
        b.ui.start(MainHandle(l.handle()), b.info.clone());
    }
    let o = ctx.new_object();
    install_packing(ctx, &o);
    ctx.methods(
        &o,
        &[
            ("appInfo", 0, |ctx, _, _| {
                let i = bridge(ctx)?.info.clone();
                let d = crate::data::map([
                    ("path", i.path.to_string_lossy().into_owned().into()),
                    ("name", i.name.into()),
                    ("version", i.version.into()),
                    ("packaged", i.packaged.into()),
                    ("headless", i.headless.into()),
                    ("locale", nw_js::default_locale().into()),
                    ("args", Data::List(std::env::args().skip(1).map(Into::into).collect())),
                ]);
                d.into_js(ctx)
            }),
            ("onEvent", 1, |ctx, _, args| {
                *bridge(ctx)?.on_event.borrow_mut() = args.at(0).as_object().cloned();
                Ok(Value::Undefined)
            }),
            ("op", 2, |ctx, _, args| {
                let op = read_op(ctx, args, None)?;
                bridge(ctx)?.ui.send(op);
                Ok(Value::Undefined)
            }),
            ("ask", 2, |ctx, _, args| {
                let b = bridge(ctx)?;
                let id = b.next.replace(b.next.get() + 1);
                let handle = EventLoop::of(ctx).handle();
                let answer = Answer::new(move |r| handle.post(move |ctx| settle(ctx, id, r)));
                let op = read_op(ctx, args, Some(answer))?;
                let p = ctx.new_promise();
                b.replies.borrow_mut().insert(id, p.clone());
                b.ui.send(op);
                Ok(p.into())
            }),
            ("answerSync", 2, |ctx, _, args| {
                let call = ctx.to_u32(args.at(0))?;
                let answer = Data::from_js(ctx, args.at(1))?;
                if let Some(to) = waiting().remove(&call) {
                    let _ = to.send(answer);
                }
                Ok(Value::Undefined)
            }),
            // (folder, message for the run that has the lock)
            ("lock", 2, |ctx, _, args| {
                let (dir, message) = (ctx.to_string(args.at(0))?.to_string(), ctx.to_string(args.at(1))?.to_string());
                let main = MainHandle(EventLoop::of(ctx).handle());
                let b = bridge(ctx)?;
                let mut lock = b.lock.borrow_mut();
                if lock.is_none() {
                    *lock = crate::instance::lock(dir.as_ref(), &message, main);
                }
                Ok(lock.is_some().into())
            }),
            ("register", 1, |ctx, _, args| {
                let name = ctx.to_string(args.at(0))?.to_string();
                let main = MainHandle(EventLoop::of(ctx).handle());
                let b = bridge(ctx)?;
                let ok = b.shortcuts.borrow_mut().register(&name, b.info.headless, main);
                Ok(ok.into())
            }),
            ("unregister", 1, |ctx, _, args| {
                let name = ctx.to_string(args.at(0))?.to_string();
                bridge(ctx)?.shortcuts.borrow_mut().unregister(&name);
                Ok(Value::Undefined)
            }),
            ("pointer", 0, |ctx, _, _| {
                let headless = bridge(ctx)?.info.headless;
                let at = if headless { None } else { crate::global::pointer() };
                at.map_or(Data::Null, |(x, y)| crate::data::map([("x", x.into()), ("y", y.into())])).into_js(ctx)
            }),
            ("unlock", 0, |ctx, _, _| {
                bridge(ctx)?.lock.take();
                Ok(Value::Undefined)
            }),
            // (file contents, [x, y, w, h] to cut out, [w, h] to scale to): pixel size and PNG data.
            ("image", 3, |ctx, _, args| {
                let bytes = Data::from_js(ctx, args.at(0))?;
                let (cut, size) = (Data::from_js(ctx, args.at(1))?, Data::from_js(ctx, args.at(2))?);
                image(bytes.bytes().unwrap_or_default(), &cut, &size).unwrap_or(Data::Null).into_js(ctx)
            }),
            // (file contents, quality): pixels as BGRA, or JPEG data if there is a quality.
            ("pixels", 2, |ctx, _, args| {
                let bytes = Data::from_js(ctx, args.at(0))?;
                let quality = Data::from_js(ctx, args.at(1))?.num();
                let Ok(i) = nw_gfx::image::decode(bytes.bytes().unwrap_or_default()) else { return Data::Null.into_js(ctx) };
                Data::Bytes(match quality {
                    Some(q) => nw_gfx::image::encode_jpeg(i.w, i.h, &i.data, (q / 100.0) as f32),
                    None => i.data.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]).collect(),
                })
                .into_js(ctx)
            }),
            // (program, arguments): becomes another run of the program, if that works.
            ("relaunch", 2, |ctx, _, args| {
                let program = ctx.to_string(args.at(0))?.to_string();
                let mut list = Vec::new();
                for a in ctx.list_from_array_like(args.at(1))? {
                    list.push(ctx.to_string(&a)?.to_string());
                }
                let mut c = std::process::Command::new(program);
                c.args(list);
                #[cfg(unix)]
                let e = Some(std::os::unix::process::CommandExt::exec(&mut c));
                #[cfg(not(unix))]
                let e = c.spawn().err();
                if let Some(e) = e {
                    eprintln!("newww: cannot start again: {e}");
                }
                Ok(Value::Undefined)
            }),
            ("debuggerSend", 2, crate::debugger::send),
            ("debuggerDetach", 1, crate::debugger::detach),
            ("clearStorage", 5, crate::session::clear_storage),
            ("askForFiles", 2, crate::session::set_asks_for_files),
            ("userAgent", 0, crate::session::get_user_agent),
            ("setUserAgent", 1, crate::session::set_user_agent),
            ("requestHandlers", 0, crate::session::get_handlers),
            ("setRequestHandlers", 2, crate::session::set_handlers),
            ("quit", 0, |ctx, _, _| {
                bridge(ctx)?.ui.quit();
                Ok(Value::Undefined)
            }),
        ],
    );
    crate::clipboard::install(ctx, &o);
    Ok(o)
}

fn image(bytes: &[u8], cut: &Data, size: &Data) -> Option<Data> {
    let mut i = Arc::new(nw_gfx::image::decode(bytes).ok()?);
    let int = |d: &Data, n: usize| d.at(n).num().unwrap_or_default().max(0.0).round() as u32;
    if !cut.list().is_empty() {
        let (x, y) = (int(cut, 0).min(i.w), int(cut, 1).min(i.h));
        let (w, h) = (int(cut, 2).min(i.w - x), int(cut, 3).min(i.h - y));
        let rows = i.data.chunks(i.w.max(1) as usize).skip(y as usize).take(h as usize);
        let data = rows.flat_map(|r| &r[x as usize..(x + w) as usize]).copied().collect();
        i = Arc::new(nw_gfx::Image::from_premul(w, h, data));
    }
    if !size.list().is_empty() {
        i = i.resized(int(size, 0).max(1), int(size, 1).max(1));
    }
    let png = nw_gfx::image::encode_png(i.w, i.h, &i.data);
    Some(crate::data::map([("width", (i.w as f64).into()), ("height", (i.h as f64).into()), ("png", Data::Bytes(png))]))
}

/// `(id, name, ...args)`
fn read_op(ctx: &mut Context, args: &[Value], answer: Option<Answer>) -> JsResult<Op> {
    let id = ctx.to_u32(args.at(0))?;
    let name = ctx.to_string(args.at(1))?.to_string();
    let rest = args.iter().skip(2).map(|v| Data::from_js(ctx, v)).collect::<JsResult<_>>()?;
    Ok(Op { id, name, args: Data::List(rest), answer })
}

fn settle(ctx: &mut Context, id: u64, r: Result<Data, String>) {
    let p = ctx.data::<Bridge>().and_then(|b| b.replies.borrow_mut().remove(&id));
    let Some(p) = p else { return };
    enter(ctx, |ctx| {
        match r {
            Ok(d) => {
                let v = d.into_js(ctx)?;
                ctx.resolve_promise(&p, v);
            }
            Err(e) => {
                let e = ctx.new_error(nw_js::I::ErrorP, &e);
                ctx.reject_promise(&p, e.into());
            }
        }
        Ok(())
    });
}
