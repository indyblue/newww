//! Binding for `worker_threads`: a context and event loop on a thread of its own. Messages go
//! through `MessagePort`s; this carries the start and the end.

use crate::clone::{self, Message};
use crate::event_loop::{EventLoop, LoopHandle, Pending, enter};
use crate::ports::PortCore;
use crate::process;
use crate::util::{functions, string_arg, uint8_array, with_bytes};
use nw_js::{ALL, Args, Context, Host, I, JsResult, Object, Value};
use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

const STACK: usize = 32 << 20;

/// How the parent reaches the thread to stop it.
#[derive(Default)]
struct Control {
    stop: AtomicBool,
    worker: Mutex<Option<LoopHandle>>,
}
impl Control {
    fn adopt(self: &Arc<Self>, ctx: &mut Context) {
        ctx.set_stack_size(STACK - (4 << 20));
        ctx.can_block = true;
        let flag = self.clone();
        ctx.interrupt = Some(Rc::new(move || flag.stop.load(Ordering::Relaxed)));
        *self.worker.lock().unwrap_or_else(PoisonError::into_inner) = Some(EventLoop::of(ctx).handle());
    }
    fn terminate(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(l) = &*self.worker.lock().unwrap_or_else(PoisonError::into_inner) {
            l.post(|ctx| EventLoop::of(ctx).stop());
        }
    }
}
/// What the parent holds. Dropping it, as when the parent ends, ends the worker.
struct Handle {
    control: Arc<Control>,
    pending: Pending,
}
impl Host for Handle {}
impl Drop for Handle {
    fn drop(&mut self) {
        self.control.terminate();
    }
}

/// A thread with a context and event loop of its own. Dropping this ends it.
pub struct Thread(Arc<Control>);
impl Thread {
    /// `setup` runs first. The loop goes on until it is stopped.
    pub fn spawn(name: &str, setup: impl FnOnce(&mut Context) + Send + 'static) -> std::io::Result<Thread> {
        let control = Arc::new(Control::default());
        let own = control.clone();
        std::thread::Builder::new().name(name.replace('\0', "")).stack_size(STACK).spawn(move || {
            // A panic ends only this thread.
            let _ = catch_unwind(AssertUnwindSafe(|| {
                let mut ctx = Context::new();
                own.adopt(&mut ctx);
                if !own.stop.load(Ordering::Relaxed) {
                    setup(&mut ctx);
                    EventLoop::of(&mut ctx).add_ref();
                    crate::event_loop::run(&mut ctx);
                }
            }));
        })?;
        Ok(Thread(control))
    }
}
impl Drop for Thread {
    fn drop(&mut self) {
        self.0.terminate();
    }
}

enum Event {
    Error(Message),
    /// Text for the parent's `worker.stdout` or `stderr`.
    Output(u8, Vec<u8>),
    Exit(i32),
}
struct Spec {
    /// File to run, or code.
    main: String,
    eval: bool,
    name: String,
    argv: Vec<String>,
    exec_argv: Vec<String>,
    env: Vec<(String, String)>,
    data: Message,
}
/// A worker context's view of itself.
struct Own {
    id: u32,
    name: String,
    data: RefCell<Option<Message>>,
    tx: crate::event_loop::Sender<Event>,
}

/// Where `postMessageToThread` finds each thread. 0 is the main one.
static THREADS: Mutex<Vec<(u32, PortCore)>> = Mutex::new(Vec::new());
fn threads() -> std::sync::MutexGuard<'static, Vec<(u32, PortCore)>> {
    THREADS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn run(mut spec: Spec, id: u32, tx: crate::event_loop::Sender<Event>, control: &Arc<Control>) -> i32 {
    let mut ctx = Context::new();
    let ctx = &mut ctx;
    control.adopt(ctx);
    crate::install(ctx, spec.argv);
    let options = crate::cli::options(&mut spec.exec_argv).unwrap_or_default();
    options.apply(ctx);
    let p = process::process(ctx);
    *p.env.borrow_mut() = Some(spec.env);
    *p.on_exit.borrow_mut() = Some(Rc::new(|ctx, _| EventLoop::of(ctx).stop()));
    ctx.set_data(Rc::new(Own { id, name: spec.name, data: RefCell::new(Some(spec.data)), tx }));
    if control.stop.load(Ordering::Relaxed) {
        return 1;
    }
    enter(ctx, |ctx| crate::builtin::require(ctx, "worker_threads"));
    options.preload(ctx);
    if spec.eval {
        crate::eval(ctx, &spec.main);
    } else {
        crate::run_main(ctx, Path::new(&spec.main));
    }
    let code = crate::runtime::run_loop(ctx);
    if control.stop.load(Ordering::Relaxed) { 1 } else { code }
}

/// ({main, eval, name, argv, execArgv, env: [name, value, ...]}, data, transfer, callback(event, ...))
/// -> [handle, id]
fn start(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let Value::Object(o) = args.at(0) else { return Err(ctx.type_error("options expected")) };
    let transfer = ctx.list_from_array_like(args.at(2))?;
    let data = clone::serialize(ctx, args.at(1), &transfer)?;
    let mut strings = |name: &str| -> JsResult<Vec<String>> {
        let l = ctx.get(o, name)?;
        ctx.list_from_array_like(&l)?.iter().map(|v| string_arg(ctx, v)).collect()
    };
    let (argv, exec_argv, env) = (strings("argv")?, strings("execArgv")?, strings("env")?);
    let mut text = |name: &str| ctx.get(o, name).and_then(|v| string_arg(ctx, &v));
    let (main, name) = (text("main")?, text("name")?);
    let env = env.as_chunks::<2>().0.iter().map(|[k, v]| (k.clone(), v.clone())).collect();
    let spec = Spec { main, eval: ctx.get(o, "eval")?.truthy(), name, argv, exec_argv, env, data };

    let l = EventLoop::of(ctx);
    let cb = args.at(3).clone();
    let tx = l.channel(move |ctx: &mut Context, e: Event| {
        enter(ctx, |ctx| {
            let args = match e {
                Event::Error(m) => ["error".into(), m.deserialize(ctx)?.0, Value::Undefined],
                Event::Output(fd, b) => ["output".into(), fd.into(), uint8_array(ctx, b)],
                Event::Exit(code) => ["exit".into(), code.into(), Value::Undefined],
            };
            ctx.call(&cb, &Value::Undefined, &args)
        });
    });
    let (id, channel) = (NEXT.fetch_add(1, Ordering::Relaxed), tx.id());
    let control = Arc::new(Control::default());
    let own = control.clone();
    let thread = std::thread::Builder::new().name(format!("worker-{id}")).stack_size(STACK);
    let spawned = thread.spawn(move || {
        let code = catch_unwind(AssertUnwindSafe(|| run(spec, id, tx.clone(), &own))).unwrap_or(1);
        tx.send(Event::Exit(code));
    });
    if let Err(e) = spawned {
        l.close(channel);
        return Err(crate::util::io_error(ctx, &e, "worker", None));
    }
    let pending = Pending::default();
    pending.set_ref(&l, true);
    let h = ctx.new_host(Handle { control, pending }, ctx.intr(I::ObjectP));
    Ok(ctx.new_array(vec![h.into(), id.into(), (channel as f64).into()]).into())
}
fn own(ctx: &mut Context) -> JsResult<Rc<Own>> {
    match ctx.data::<Own>() {
        Some(o) => Ok(o),
        None => Err(ctx.type_error("not in a worker")),
    }
}
fn handle<'a>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a Handle> {
    match v.as_object().and_then(|o| o.host::<Handle>()) {
        Some(h) => Ok(h),
        None => Err(ctx.type_error("not a worker")),
    }
}

pub(crate) fn native(ctx: &mut Context) -> JsResult<Object> {
    Ok(functions(ctx, &[
        ("start", 4, start),
        ("terminate", 1, |ctx, _, args| {
            handle(ctx, args.at(0))?.control.terminate();
            Ok(Value::Undefined)
        }),
        ("setRef", 2, |ctx, _, args| {
            let l = EventLoop::of(ctx);
            handle(ctx, args.at(0))?.pending.set_ref(&l, args.at(1).truthy());
            Ok(Value::Undefined)
        }),
        // (handle, channel): after the exit
        ("finish", 2, |ctx, _, args| {
            let l = EventLoop::of(ctx);
            handle(ctx, args.at(0))?.pending.finish(&l);
            l.close(ctx.to_number(args.at(1))? as u64);
            Ok(Value::Undefined)
        }),
        // {id, name, data} in a worker, undefined elsewhere; for one call
        ("own", 0, |ctx, _, _| {
            let Some(own) = ctx.data::<Own>() else { return Ok(Value::Undefined) };
            let o = ctx.new_object();
            ctx.def(&o, "id", own.id, ALL);
            ctx.def(&o, "name", own.name.as_str(), ALL);
            let data = own.data.take();
            let data = data.map_or(Ok(Value::Undefined), |m| m.deserialize(ctx).map(|d| d.0))?;
            ctx.def(&o, "data", data, ALL);
            Ok(o.into())
        }),
        // An uncaught error, for the parent.
        ("fail", 1, |ctx, _, args| {
            let m = clone::serialize(ctx, args.at(0), &[])?;
            own(ctx)?.tx.send(Event::Error(m));
            Ok(Value::Undefined)
        }),
        ("output", 2, |ctx, _, args| {
            let fd = ctx.to_u32(args.at(0))? as u8;
            own(ctx)?.tx.send(Event::Output(fd, with_bytes(args.at(1), <[u8]>::to_vec).unwrap_or_default()));
            Ok(Value::Undefined)
        }),
        // (thread, port): messages to the thread go through the port from now on; without one it is gone
        ("setThread", 2, |ctx, _, args| {
            let id = ctx.to_u32(args.at(0))?;
            let core = args.at(1).as_object().and_then(crate::ports::take);
            let mut all = threads();
            // Dropping a port closes it, which must not happen under the lock.
            let old = all.iter().position(|t| t.0 == id).map(|i| all.swap_remove(i));
            all.extend(core.map(|c| (id, c)));
            drop(all);
            drop(old);
            Ok(Value::Undefined)
        }),
        // (thread, message, transfer) -> whether there is such a thread
        ("postTo", 3, |ctx, _, args| {
            let id = ctx.to_u32(args.at(0))?;
            let transfer = ctx.list_from_array_like(args.at(2))?;
            let m = clone::serialize(ctx, args.at(1), &transfer)?;
            let all = threads();
            let to = all.iter().find(|t| t.0 == id);
            if let Some((_, core)) = to {
                core.post(m);
            }
            Ok(to.is_some().into())
        }),
        // (port) -> [whether it is open, whether it keeps the event loop alive], or undefined for something else
        ("state", 1, |ctx, _, args| {
            let s = crate::ports::state(args.at(0));
            Ok(s.map_or(Value::Undefined, |s| ctx.new_array(s.map(Into::into).to_vec()).into()))
        }),
        // (object, whether it may not even be cloned)
        ("mark", 2, |ctx, _, args| {
            if let Value::Object(o) = args.at(0) {
                let mark = if args.at(1).truthy() { clone::UNCLONEABLE } else { clone::UNTRANSFERABLE };
                let key = ctx.symbol_for(mark.into());
                ctx.def(o, key, true, 0);
            }
            Ok(Value::Undefined)
        }),
        ("isUntransferable", 1, |ctx, _, args| match args.at(0) {
            Value::Object(o) => Ok(clone::is_marked(ctx, o, clone::UNTRANSFERABLE)?.into()),
            _ => Ok(false.into()),
        }),
        ("watch", 1, |ctx, _, args| {
            crate::ports::watch(ctx, args.at(0));
            Ok(Value::Undefined)
        }),
        // (port) -> [message], or undefined when there is none
        ("receive", 1, |ctx, _, args| match crate::ports::poll(args.at(0)) {
            Some(m) => {
                let v = m.deserialize(ctx)?.0;
                Ok(ctx.new_array(vec![v]).into())
            }
            None => Ok(Value::Undefined),
        }),
    ]))
}
