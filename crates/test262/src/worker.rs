//! Child process: worker threads that run tests, and a watchdog.

use crate::host::{self, Loader};
use crate::meta::Meta;
use crate::{Options, Outcome};
use nw_js::promise::PromiseState;
use nw_js::debug::{Debugger, Go, PauseOn, Stop};
use nw_js::{Context, Source, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant};

const STACK: usize = 64 << 20;
/// Objects a single test may keep alive before it is stopped.
const MAX_OBJECTS: usize = 20_000_000;

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a worker is doing: (test id, start of the current mode). None once abandoned.
type Slot = Arc<Mutex<Option<(usize, Instant)>>>;

struct Shared {
    o: Options,
    tests: Vec<(usize, String)>,
    next: AtomicUsize,
    left: AtomicUsize,
    harness: RwLock<HashMap<String, Arc<[u8]>>>,
    slots: Mutex<Vec<Slot>>,
}

fn send(line: String) {
    let mut out = std::io::stdout().lock();
    // The parent is gone if this fails.
    if out.write_all(line.as_bytes()).and_then(|_| out.flush()).is_err() {
        std::process::exit(1);
    }
}

fn send_result(id: usize, start: Instant, outcome: Outcome) {
    let ms = start.elapsed().as_millis();
    let (k, reason) = match outcome {
        Outcome::Pass => ("P", String::new()),
        Outcome::Skip => ("K", String::new()),
        Outcome::Fail(r) => ("F", r.replace('\n', "\u{1}")),
    };
    send(format!("R\t{id}\t{ms}\t{k}\t{reason}\n"));
}

thread_local! {
    static PANIC: RefCell<String> = const { RefCell::new(String::new()) };
}

pub fn child_main(o: Options) -> ! {
    let show = o.show_output;
    std::panic::set_hook(Box::new(move |info| {
        let text = info.to_string().replace('\n', " ");
        if show {
            eprintln!("{text}\n{}", std::backtrace::Backtrace::capture());
        }
        PANIC.with_borrow_mut(|p| *p = text);
    }));
    let mut list = String::new();
    if std::io::stdin().read_to_string(&mut list).is_err() {
        std::process::exit(1);
    }
    let tests: Vec<(usize, String)> = list
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .filter_map(|(i, t)| Some((i.parse().ok()?, t.to_string())))
        .collect();
    let jobs = o.jobs.clamp(1, tests.len().max(1));
    let limit = o.timeout * 2 + Duration::from_secs(3);
    let shared = Arc::new(Shared {
        o,
        next: AtomicUsize::new(0),
        left: AtomicUsize::new(tests.len()),
        tests,
        harness: RwLock::default(),
        slots: Mutex::default(),
    });
    for _ in 0..jobs {
        spawn_worker(&shared);
    }
    // Watchdog for loops that never poll the interrupt handler. Threads cannot be killed, so a
    // stuck one is replaced and left behind.
    while shared.left.load(Ordering::SeqCst) > 0 {
        std::thread::sleep(Duration::from_millis(5));
        let slots = lock(&shared.slots).clone();
        for s in slots {
            let mut state = lock(&s);
            if let Some((id, start)) = *state
                && start.elapsed() > limit
            {
                *state = None;
                drop(state);
                lock(&shared.slots).retain(|x| !Arc::ptr_eq(x, &s));
                send_result(id, start, Outcome::Fail("hang outside the interpreter".into()));
                shared.left.fetch_sub(1, Ordering::SeqCst);
                spawn_worker(&shared);
            }
        }
    }
    send("E\n".into());
    std::process::exit(0);
}

fn spawn_worker(shared: &Arc<Shared>) {
    let slot = Slot::default();
    lock(&shared.slots).push(slot.clone());
    let s = shared.clone();
    let r = std::thread::Builder::new().stack_size(STACK).spawn(move || work(&s, &slot));
    if let Err(e) = r {
        eprintln!("cannot start a thread: {e}");
        std::process::exit(1);
    }
}

fn work(shared: &Shared, slot: &Slot) {
    while let Some((id, path)) = shared.tests.get(shared.next.fetch_add(1, Ordering::SeqCst)) {
        let start = Instant::now();
        *lock(slot) = Some((*id, start));
        send(format!("S\t{id}\n"));
        let outcome = run_test(shared, path, slot);
        if lock(slot).take().is_none() {
            // The watchdog gave up on this thread and reported the test.
            return;
        }
        send_result(*id, start, outcome);
        shared.left.fetch_sub(1, Ordering::SeqCst);
        if nw_js::heap::gc_due() {
            let _ = catch_unwind(nw_js::heap::collect);
        }
    }
}

fn harness_file(shared: &Shared, name: &str) -> Result<Arc<[u8]>, String> {
    let cached = shared.harness.read().unwrap_or_else(PoisonError::into_inner).get(name).cloned();
    if let Some(f) = cached {
        return Ok(f);
    }
    let f: Arc<[u8]> = std::fs::read(shared.o.root.join("harness").join(name))
        .map_err(|e| format!("harness/{name}: {e}"))?
        .into();
    let mut map = shared.harness.write().unwrap_or_else(PoisonError::into_inner);
    map.insert(name.to_string(), f.clone());
    Ok(f)
}

fn run_test(shared: &Shared, path: &str, slot: &Slot) -> Outcome {
    let file = shared.o.root.join("test").join(path);
    let src = match std::fs::read(&file) {
        Ok(s) => s,
        Err(e) => return Outcome::Fail(e.to_string()),
    };
    let meta = Meta::parse(&String::from_utf8_lossy(&src));
    if meta.features.iter().any(|f| shared.o.skip.contains(f)) {
        return Outcome::Skip;
    }
    let mut includes = Vec::new();
    if !meta.flag("raw") {
        let mut names = vec!["assert.js", "sta.js"];
        if meta.flag("async") {
            names.push("doneprintHandle.js");
        }
        names.extend(meta.includes.iter().map(|s| s.as_str()));
        for n in names {
            match harness_file(shared, n) {
                Ok(f) => includes.push((n.to_string(), f)),
                Err(e) => return Outcome::Fail(e),
            }
        }
    }
    let modes: &[&str] = if meta.flag("module") {
        &["module"]
    } else if meta.flag("raw") || meta.flag("noStrict") {
        &["sloppy"]
    } else if meta.flag("onlyStrict") {
        &["strict"]
    } else {
        &["sloppy", "strict"]
    };
    let mut fails: Vec<(&str, String)> = Vec::new();
    for mode in modes {
        match &mut *lock(slot) {
            Some((_, start)) => *start = Instant::now(),
            None => break,
        }
        let test = Test { file: &file, src: &src, meta: &meta, includes: &includes, mode };
        let r = catch_unwind(AssertUnwindSafe(|| test.run(&shared.o)))
            .unwrap_or_else(|_| Err(format!("panic: {}", PANIC.with_borrow(|p| p.clone()))));
        if let Err(e) = r {
            fails.push((mode, e));
        }
    }
    match &fails[..] {
        [] => Outcome::Pass,
        [(_, e)] if modes.len() == 1 => Outcome::Fail(e.clone()),
        [(m, e)] => Outcome::Fail(format!("[{m} only] {e}")),
        [(_, e), ..] => Outcome::Fail(e.clone()),
    }
}

struct Test<'a> {
    file: &'a PathBuf,
    src: &'a [u8],
    meta: &'a Meta,
    includes: &'a [(String, Arc<[u8]>)],
    mode: &'a str,
}

/// Context as tests and agents need it, stopping at `deadline` or when `stop` says so.
pub fn new_context(deadline: Instant, stop: Arc<host::Hub>) -> Context {
    let mut ctx = Context::new();
    ctx.set_stack_size(STACK - (16 << 20));
    ctx.interrupt = Some(Rc::new(move || {
        Instant::now() > deadline || stop.stopped() || nw_js::heap::live_objects() > MAX_OBJECTS
    }));
    host::install(&mut ctx);
    ctx
}

fn error_name(ctx: &mut Context, e: &Value) -> String {
    let Value::Object(o) = e else { return format!("{e:?}") };
    // Test262Error has no `name`, only a constructor with one.
    fn name(ctx: &mut Context, o: &nw_js::Object) -> Option<Value> {
        ctx.get(o, "name").ok().filter(Value::is_string)
    }
    if let Ok(Value::Object(c)) = ctx.get(o, "constructor")
        && let Some(Value::String(s)) = name(ctx, &c)
    {
        return s.to_string();
    }
    name(ctx, o).and_then(|v| Some(v.as_str()?.to_string())).unwrap_or_else(|| "an object".into())
}

/// Checks that code compiled for a debugger does the same.
#[derive(Default)]
struct NeverStops(Cell<u8>);
impl Debugger for NeverStops {
    fn wants(&self, _: &str) -> bool {
        true
    }
    fn compiled(&self, _: &mut Context, source: &Rc<Source>) {
        source.set_breakpoints(source.stops());
    }
    fn attend(&self, _: &mut Context) {}
    fn paused(&self, ctx: &mut Context, _: Stop) -> Go {
        // Not every time: some tests recurse deeply.
        self.0.set(self.0.get().wrapping_add(1));
        if self.0.get() == 0 {
            ctx.call_frames();
        }
        Go::Into
    }
}

impl Test<'_> {
    fn run(&self, options: &Options) -> Result<(), String> {
        let hub = Arc::new(host::Hub::default());
        // Agent threads stop when the test is over, however it ends.
        let _guard = host::StopOnDrop(hub.clone());
        let mut ctx = new_context(Instant::now() + options.timeout, hub.clone());
        ctx.can_block = !self.meta.flag("CanBlockIsFalse");
        ctx.set_data(Rc::new(host::State::new(hub, None, options.show_output)));
        ctx.loader = Some(Rc::new(Loader));
        if options.debugger {
            let d = ctx.attach_debugger(Rc::new(NeverStops::default()), Arc::default());
            d.enabled.set(true);
            d.exceptions.set(PauseOn::All);
        }
        let r = self.run_in(&mut ctx);
        if ctx.is_terminated() {
            return Err("timeout".into());
        }
        r
    }

    fn run_in(&self, ctx: &mut Context) -> Result<(), String> {
        let module = self.mode == "module";
        let mut strict_src;
        let src = if self.mode == "strict" {
            strict_src = b"\"use strict\";".to_vec();
            strict_src.extend_from_slice(self.src);
            &strict_src[..]
        } else {
            self.src
        };
        let name = self.file.to_string_lossy();
        if let Some((phase, want)) = &self.meta.negative {
            match ctx.parse_only(src, module) {
                Err(e) if phase == "parse" => return self.expect(ctx, want, &e),
                Err(e) => return Err(format!("unexpected parse error: {}", ctx.describe_error(&e))),
                Ok(_) if phase == "parse" => return Err(format!("expected {want} while parsing")),
                Ok(_) => {}
            }
            if phase == "resolution" && module {
                let m = ctx.add_module(src, &name).map_err(|e| ctx.describe_error(&e))?;
                return match ctx.link_module(&m) {
                    Err(e) => self.expect(ctx, want, &e),
                    Ok(()) => Err(format!("expected {want} during resolution")),
                };
            }
            if phase != "runtime" {
                return Err(format!("unsupported negative phase: {phase}"));
            }
        }
        for (name, f) in self.includes {
            if let Err(e) = ctx.eval(f, name) {
                return Err(format!("in harness/{name}: {}", ctx.describe_error(&e)));
            }
        }
        let r = if module {
            // Loading and linking throw synchronously. Only evaluation rejects the promise.
            let p = ctx.eval_module(src, &name).map_err(|e| format!("before evaluation: {}", ctx.describe_error(&e)))?;
            host::run_loop(ctx, || false).map_err(|e| ctx.describe_error(&e))?;
            match ctx.promise_state(&p) {
                Some((PromiseState::Rejected, e)) => Err(e),
                Some((PromiseState::Fulfilled, _)) => Ok(()),
                _ => return Err("module evaluation never finished".into()),
            }
        } else {
            ctx.eval(src, &name).map(drop)
        };
        match (&self.meta.negative, r) {
            (None, Ok(())) => {}
            (None, Err(e)) => return Err(ctx.describe_error(&e)),
            (Some((phase, want)), Ok(())) => return Err(format!("expected {want} ({phase})")),
            (Some((_, want)), Err(e)) => return self.expect(ctx, want, &e),
        }
        if self.meta.flag("async") {
            let Some(state) = ctx.data::<host::State>() else { return Err("no state".into()) };
            host::run_loop(ctx, || state.done().is_some()).map_err(|e| ctx.describe_error(&e))?;
            return match state.done() {
                Some(r) => r,
                None => Err("async test did not call $DONE".into()),
            };
        }
        Ok(())
    }

    fn expect(&self, ctx: &mut Context, want: &str, e: &Value) -> Result<(), String> {
        let got = error_name(ctx, e);
        if got == want {
            return Ok(());
        }
        Err(format!("expected {want}, got {}", ctx.describe_error(e)))
    }
}

#[test]
fn negative_phase() {
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("case.js");
    let check = |phase: &str, src: &[u8]| {
        let meta = Meta { negative: Some((phase.into(), "TypeError".into())), ..Default::default() };
        let test = Test { file: &file, src, meta: &meta, includes: &[], mode: "module" };
        let mut ctx = Context::new();
        ctx.loader = Some(Rc::new(Loader));
        ctx.set_data(Rc::new(host::State::new(Arc::default(), None, false)));
        test.run_in(&mut ctx).is_ok()
    };
    for phase in ["runtime", "resolution"] {
        assert_eq!(check(phase, b"throw new TypeError()"), phase == "runtime");
        assert_eq!(check(phase, b"import './missing.js'"), phase == "resolution");
    }
}
