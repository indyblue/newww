//! The main process: a thread with a Node-style context, and the native half of `js/main.js`.

use crate::data::{Data, install_packing};
use crate::ui::{Answer, Op, UiHandle};
use nw_js::{Args, Context, Host, JsResult, Object, Value};
use nw_node::clone::Message;
use nw_node::event_loop::{EventLoop, LoopHandle, enter};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{Sender, channel as channel_of_one};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// What to run, found out by the command line.
#[derive(Clone, Default)]
pub struct AppInfo {
    /// App folder, or the folder of a single script.
    pub path: PathBuf,
    pub name: String,
    pub version: String,
    pub packaged: bool,
    pub headless: bool,
}

/// Per-context state of the bridge.
pub struct Bridge {
    ui: UiHandle,
    info: AppInfo,
    on_event: RefCell<Option<Object>>,
    replies: RefCell<HashMap<u64, Object>>,
    next: Cell<u64>,
    started: Cell<bool>,
}
impl Host for Bridge {}

/// Sends events to the main process from the UI thread.
#[derive(Clone)]
pub struct MainHandle(LoopHandle);

/// Windows waiting for an answer to `sendSync`.
static WAITING: Mutex<BTreeMap<u32, Sender<Message>>> = Mutex::new(BTreeMap::new());

fn waiting() -> MutexGuard<'static, BTreeMap<u32, Sender<Message>>> {
    WAITING.lock().unwrap_or_else(PoisonError::into_inner)
}

impl MainHandle {
    /// Sends a message of window `id` and blocks until a listener answers. The main process never
    /// waits for the UI thread, so this cannot lock up.
    pub fn ask(&self, id: u32, channel: String, m: Message) -> Option<Message> {
        let (tx, rx) = channel_of_one();
        waiting().insert(id, tx);
        self.emit(id, "ipc-sync", vec![channel.into(), Data::Message(m), Data::Num(id as f64)]);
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

/// Makes `require('newww')` available; the UI starts when it is first used.
pub fn install(ctx: &mut Context, ui: UiHandle, info: AppInfo) {
    ctx.set_data(Rc::new(Bridge {
        ui,
        info,
        on_event: RefCell::default(),
        replies: RefCell::default(),
        next: Cell::new(1),
        started: Cell::new(false),
    }));
    let main = include_str!("../js/main.js");
    nw_node::builtin::register_module(ctx, "newww", main);
    nw_node::builtin::register_module(ctx, "electron", "module.exports = require('newww');");
    nw_node::builtin::register_module(ctx, "newww/dialog", include_str!("../js/dialog.js"));
    nw_node::builtin::register_module(ctx, "newww/watch", include_str!("../js/watch.js"));
    nw_node::builtin::register_module(ctx, "newww/dbus", include_str!("../js/dbus.js"));
    nw_node::builtin::register_module(ctx, "newww/notifier", include_str!("../js/notifier.js"));
    nw_node::builtin::register_module(ctx, "newww/tray", include_str!("../js/tray.js"));
    nw_node::builtin::register_native(ctx, "tray", crate::tray::native);
    nw_node::builtin::register_native(ctx, "ui", native);
}

fn bridge(ctx: &mut Context) -> JsResult<Rc<Bridge>> {
    ctx.data::<Bridge>().ok_or_else(|| ctx.type_error("not the main process"))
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
                let id = ctx.to_u32(args.at(0))?;
                if let (Data::Message(m), Some(to)) = (Data::from_js(ctx, args.at(1))?, waiting().remove(&id)) {
                    let _ = to.send(m);
                }
                Ok(Value::Undefined)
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
            ("quit", 0, |ctx, _, _| {
                bridge(ctx)?.ui.quit();
                Ok(Value::Undefined)
            }),
            ("clipboardRead", 0, |_, _, _| Ok(crate::clipboard::read().as_str().into())),
            ("clipboardWrite", 1, |ctx, _, args| {
                crate::clipboard::write(&ctx.to_string(args.at(0))?.to_string());
                Ok(Value::Undefined)
            }),
        ],
    );
    Ok(o)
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
