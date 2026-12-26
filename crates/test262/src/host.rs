//! What tests expect from the host: `print`, `$262`, agents, timers and module loading.

use crate::worker::{lock, new_context};
use nw_js::module::{ModuleLoader, ModuleSource};
use nw_js::typed::SharedMem;
use nw_js::{Args, Context, HIDDEN, I, JsResult, JsStr, Object, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Shared between a test and its agents.
#[derive(Default)]
pub struct Hub {
    stop: AtomicBool,
    reports: Mutex<VecDeque<String>>,
    agents: Mutex<Vec<Sender<Arc<SharedMem>>>>,
}
impl Hub {
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

pub struct StopOnDrop(pub Arc<Hub>);
impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.stop.store(true, Ordering::Relaxed);
    }
}

/// Per-context state.
pub struct State {
    hub: Arc<Hub>,
    /// Agents only: buffers from `broadcast`.
    inbox: Option<Receiver<Arc<SharedMem>>>,
    show: bool,
    done: RefCell<Option<Result<(), String>>>,
    timers: RefCell<Vec<(Instant, u64, Value)>>,
    next_timer: Cell<u64>,
    start: Instant,
}

impl State {
    pub fn new(hub: Arc<Hub>, inbox: Option<Receiver<Arc<SharedMem>>>, show: bool) -> State {
        State {
            hub,
            inbox,
            show,
            done: RefCell::default(),
            timers: RefCell::default(),
            next_timer: Cell::new(1),
            start: Instant::now(),
        }
    }
    /// Result reported through `$DONE`.
    pub fn done(&self) -> Option<Result<(), String>> {
        self.done.borrow().clone()
    }
}

fn state(ctx: &mut Context) -> JsResult<Rc<State>> {
    match ctx.data::<State>() {
        Some(s) => Ok(s),
        None => Err(ctx.error("no host state")),
    }
}

/// Runs jobs, timers and async waits until `done` or nothing is left to do.
pub fn run_loop(ctx: &mut Context, done: impl Fn() -> bool) -> JsResult<()> {
    let st = state(ctx)?;
    loop {
        ctx.run_jobs()?;
        if done() || ctx.is_terminated() {
            return Ok(());
        }
        if ctx.interrupt.as_ref().is_some_and(|f| f()) {
            return Err(ctx.error("timeout"));
        }
        let now = Instant::now();
        let mut due: Vec<_> = {
            let mut t = st.timers.borrow_mut();
            t.extract_if(.., |t| t.0 <= now).collect()
        };
        due.sort_by_key(|t| (t.0, t.1));
        if due.is_empty() {
            if st.timers.borrow().is_empty() && !ctx.has_async_waits() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        for (_, _, f) in due {
            ctx.call(&f, &Value::Undefined, &[])?;
            ctx.run_jobs()?;
        }
    }
}

/// Adds `print`, `setTimeout` and `$262` to the current realm. Returns `$262`.
pub fn install(ctx: &mut Context) -> Object {
    let global = ctx.global();
    ctx.method(&global, "print", 1, print);
    ctx.method(&global, "setTimeout", 2, set_timeout);
    let host = ctx.new_object();
    ctx.def(&host, "global", &global, HIDDEN);
    ctx.methods(
        &host,
        &[
            ("createRealm", 0, create_realm),
            ("evalScript", 1, eval_script),
            ("detachArrayBuffer", 1, detach),
            ("gc", 0, gc),
        ],
    );
    let dda = ctx.new_htmldda();
    ctx.def(&host, "IsHTMLDDA", dda, HIDDEN);
    let agent = ctx.new_object();
    ctx.methods(
        &agent,
        &[
            ("start", 1, agent_start),
            ("broadcast", 1, agent_broadcast),
            ("getReport", 0, agent_get_report),
            ("receiveBroadcast", 1, agent_receive),
            ("report", 1, agent_report),
            ("sleep", 1, agent_sleep),
            ("leaving", 0, |_, _, _| Ok(Value::Undefined)),
            ("monotonicNow", 0, monotonic_now),
        ],
    );
    ctx.def(&host, "agent", agent, HIDDEN);
    ctx.def(&global, "$262", &host, HIDDEN);
    host
}

fn print(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let s = ctx.to_string(args.at(0))?.to_string();
    let st = state(ctx)?;
    if st.show {
        eprintln!("{s}");
    }
    let mut done = st.done.borrow_mut();
    if let Some(e) = s.strip_prefix("Test262:AsyncTestFailure:") {
        *done = Some(Err(e.to_string()));
    } else if s == "Test262:AsyncTestComplete" {
        // Reporting twice is a failure, but an earlier failure stays.
        *done = Some(match done.take() {
            None => Ok(()),
            Some(Ok(())) => Err("$DONE called twice".into()),
            Some(e) => e,
        });
    }
    Ok(Value::Undefined)
}

fn set_timeout(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let ms = ctx.to_number(args.at(1))?.clamp(0.0, 1e9);
    let st = state(ctx)?;
    let id = st.next_timer.replace(st.next_timer.get() + 1);
    let at = Instant::now() + Duration::from_secs_f64(ms / 1000.0);
    st.timers.borrow_mut().push((at, id, args.at(0).clone()));
    Ok(Value::from(id))
}

fn create_realm(ctx: &mut Context, _: &Value, _: &[Value]) -> JsResult<Value> {
    let realm = ctx.new_realm();
    Ok(ctx.with_realm(&realm, install).into())
}

fn eval_script(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    // Native functions run in their own realm, which is the one wanted here.
    let src = ctx.to_string(args.at(0))?;
    ctx.eval(&src.to_wtf8(), "<evalScript>")
}

fn detach(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    ctx.detach_buffer(args.at(0))?;
    Ok(Value::Null)
}

fn gc(_: &mut Context, _: &Value, _: &[Value]) -> JsResult<Value> {
    nw_js::heap::collect();
    Ok(Value::Undefined)
}

fn agent_start(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let src = ctx.to_string(args.at(0))?.to_wtf8();
    let st = state(ctx)?;
    let hub = st.hub.clone();
    let show = st.show;
    let (tx, rx) = channel();
    lock(&hub.agents).push(tx);
    let spawned = std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
        let mut ctx = new_context(Instant::now() + Duration::from_secs(60), hub.clone());
        ctx.set_data(Rc::new(State::new(hub, Some(rx), show)));
        let r = ctx.eval(&src, "<agent>").map(drop).and_then(|_| run_loop(&mut ctx, || false));
        if let Err(e) = r
            && show
        {
            eprintln!("agent: {}", ctx.describe_error(&e));
        }
    });
    match spawned {
        Ok(_) => Ok(Value::Undefined),
        Err(e) => Err(ctx.error(&e.to_string())),
    }
}

fn agent_broadcast(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let Some(mem) = args.at(0).as_object().and_then(nw_js::typed::shared_mem) else {
        return Err(ctx.type_error("broadcast needs a SharedArrayBuffer"));
    };
    let st = state(ctx)?;
    // Agents that already ended have dropped their receiver.
    lock(&st.hub.agents).retain(|a| a.send(mem.clone()).is_ok());
    Ok(Value::Undefined)
}

fn agent_receive(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let st = state(ctx)?;
    let Some(inbox) = &st.inbox else {
        return Err(ctx.error("receiveBroadcast is for agents"));
    };
    loop {
        match inbox.recv_timeout(Duration::from_millis(20)) {
            Ok(mem) => {
                let buf = ctx.new_shared_buffer(mem);
                return ctx.call(args.at(0), &Value::Undefined, &[buf.into()]);
            }
            Err(RecvTimeoutError::Timeout) if !st.hub.stopped() => {}
            Err(_) => return Err(ctx.error("the test ended")),
        }
    }
}

fn agent_report(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let s = ctx.to_string(args.at(0))?.to_string();
    let st = state(ctx)?;
    lock(&st.hub.reports).push_back(s);
    Ok(Value::Undefined)
}

fn agent_get_report(ctx: &mut Context, _: &Value, _: &[Value]) -> JsResult<Value> {
    let st = state(ctx)?;
    let r = lock(&st.hub.reports).pop_front();
    Ok(r.map_or(Value::Null, |s| Value::str(&s)))
}

fn agent_sleep(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let ms = ctx.to_number(args.at(0))?.clamp(0.0, 10_000.0);
    std::thread::sleep(Duration::from_secs_f64(ms / 1000.0));
    Ok(Value::Undefined)
}

fn monotonic_now(ctx: &mut Context, _: &Value, _: &[Value]) -> JsResult<Value> {
    Ok(Value::num(state(ctx)?.start.elapsed().as_secs_f64() * 1000.0))
}

/// Loads modules from files. Names are absolute paths.
pub struct Loader;

impl ModuleLoader for Loader {
    fn resolve(&self, ctx: &mut Context, specifier: &JsStr, referrer: &str) -> JsResult<String> {
        let spec = specifier.to_string();
        let mut out = Path::new(referrer).parent().unwrap_or(Path::new("/")).to_path_buf();
        for part in Path::new(&spec).components() {
            match part {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => drop(out.pop()),
                p => out.push(p),
            }
        }
        if !out.is_file() {
            return Err(ctx.type_error(&format!("Cannot find module '{spec}'")));
        }
        Ok(out.to_string_lossy().into_owned())
    }

    fn load(&self, ctx: &mut Context, name: &str, attributes: &[(JsStr, JsStr)]) -> JsResult<ModuleSource> {
        let src = std::fs::read(name).map_err(|e| ctx.type_error(&format!("{name}: {e}")))?;
        match attributes.iter().find(|(k, _)| k.eq_str("type")) {
            None => Ok(ModuleSource::Js(src)),
            Some((_, t)) if t.eq_str("json") => Ok(ModuleSource::Json(src)),
            Some((_, t)) if t.eq_str("text") => Ok(ModuleSource::Text(src)),
            Some((_, t)) if t.eq_str("bytes") => {
                // A Uint8Array on an immutable buffer.
                let buf = ctx.new_array_buffer(src).into();
                let buf = ctx.invoke(&buf, "transferToImmutable", &[])?;
                let ctor = ctx.intr(I::Uint8Array);
                let bytes = ctx.construct(&ctor, &[buf], None)?;
                Ok(ModuleSource::Synthetic(vec![("default".into(), bytes)]))
            }
            Some((_, t)) => Err(ctx.type_error(&format!("Unsupported module type '{t}'"))),
        }
    }
}
