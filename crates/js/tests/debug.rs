//! Breakpoints, stepping, exceptions, and variables of call frames.

use nw_js::debug::{CallFrame, Debugger, Debugging, Go, PauseOn, Stop};
use nw_js::{Context, JsStr, Source, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Notes where execution stops, and goes on as planned.
#[derive(Default)]
struct Log {
    lines: RefCell<Vec<String>>,
    plan: RefCell<VecDeque<Go>>,
    /// Lines to set breakpoints on
    breaks: Vec<u32>,
    /// Evaluated in the innermost frame at each stop
    eval: RefCell<Vec<&'static str>>,
    attended: Cell<u32>,
}

impl Debugger for Log {
    fn wants(&self, name: &str) -> bool {
        name.ends_with(".js")
    }
    fn compiled(&self, _: &mut Context, source: &Rc<Source>) {
        let stops = source.stops();
        let at = self.breaks.iter().filter_map(|l| stops.iter().copied().find(|s| source.line_col(*s).0 >= *l)).collect();
        source.set_breakpoints(at);
    }
    fn attend(&self, _: &mut Context) {
        self.attended.set(self.attended.get() + 1);
    }
    fn paused(&self, ctx: &mut Context, why: Stop) -> Go {
        let frames = ctx.call_frames();
        let mut line = match why {
            Stop::Breakpoint => "break".to_string(),
            Stop::Statement => "debugger".into(),
            Stop::Step => "step".into(),
            Stop::Request => "request".into(),
            Stop::Exception { value, uncaught } => {
                format!("{} {}", if uncaught { "uncaught" } else { "caught" }, show(ctx, value))
            }
        };
        for f in &frames {
            line += &format!(" {}", f.source.line_col(f.pos).0);
        }
        for e in self.eval.borrow().iter() {
            line += &format!(" {e}={}", eval(ctx, &frames[0], e));
        }
        self.lines.borrow_mut().push(line);
        self.plan.borrow_mut().pop_front().unwrap_or(Go::Run)
    }
}

fn show(ctx: &mut Context, v: &Value) -> String {
    ctx.to_string(v).map_or_else(|_| "?".into(), |s| s.to_string())
}
fn eval(ctx: &mut Context, frame: &CallFrame, code: &str) -> String {
    match ctx.eval_in_frame(frame, &JsStr::from(code)) {
        Ok(v) => show(ctx, &v),
        Err(e) => show(ctx, &e),
    }
}

fn run(log: Log, src: &str, set: impl FnOnce(&Debugging)) -> Vec<String> {
    let log = Rc::new(log);
    let mut ctx = Context::new();
    let d = ctx.attach_debugger(log.clone(), Arc::default());
    d.enabled.set(true);
    set(&d);
    let _ = ctx.eval(src.as_bytes(), "test.js");
    let _ = ctx.run_jobs();
    log.lines.take()
}
fn steps(plan: &[Go], src: &str) -> Vec<String> {
    run(Log { plan: RefCell::new(plan.iter().copied().collect()), ..Log::default() }, src, |_| {})
}
fn values(names: &[&'static str], src: &str) -> Vec<String> {
    run(Log { eval: RefCell::new(names.to_vec()), ..Log::default() }, src, |_| {})
}
fn exceptions(on: PauseOn, src: &str) -> Vec<String> {
    run(Log::default(), src, |d| d.exceptions.set(on))
}

const CALLS: &str = "function f(x) {
  const y = x + 1;
  return y;
}
debugger;
f(1);
const z = f(2) + f(3);
z;
";

#[test]
fn stepping() {
    use Go::*;
    assert_eq!(steps(&[Over, Over, Over, Over], CALLS), ["debugger 5", "step 6", "step 7", "step 8"]);
    assert_eq!(steps(&[Into, Into, Into, Out, Run], CALLS), ["debugger 5", "step 6", "step 2 6", "step 3 6", "step 7"]);
    assert_eq!(steps(&[Into, Into, Over, Over, Over], CALLS), ["debugger 5", "step 6", "step 2 6", "step 3 6", "step 7", "step 8"]);
    assert_eq!(
        steps(&[Over; 9], "debugger;\nfor (let i = 0;\n i < 2;\n i++)\n  i;\nwhile (false);\n"),
        ["debugger 1", "step 2", "step 3", "step 5", "step 4", "step 3", "step 5", "step 4", "step 3", "step 6"]
    );
}

#[test]
fn stepping_over_await() {
    let src = "async function g() { return 1; }
async function f() {
  debugger;
  const a = await g();
  a;
}
f();
Promise.resolve().then(() => {
  0;
});
";
    use Go::*;
    assert_eq!(steps(&[Over, Over, Over], src), ["debugger 3 7", "step 4 7", "step 5", "step 6"]);
}

#[test]
fn breakpoints() {
    let log = |breaks: &[u32]| Log { breaks: breaks.to_vec(), ..Log::default() };
    assert_eq!(run(log(&[3, 8]), CALLS, |_| {}), ["debugger 5", "break 3 6", "break 3 7", "break 3 7", "break 8"]);
    assert_eq!(run(log(&[]), "1;\n2;", |d| d.pause()), ["request 1"]);
    // A breakpoint whose condition fails does not end a step.
    let plan = RefCell::new([Go::Over, Go::Ignore, Go::Run].into());
    assert_eq!(run(Log { breaks: vec![3], plan, ..Log::default() }, "debugger;\n1\n3;", |_| {}), ["debugger 1", "step 2", "break 3"]);
}

#[test]
fn variables() {
    let src = "const outer = 5, unused = 6;
class A { #p = 7; m(a, ...rest) {
  let x = a + outer;
  { let x = 'inner'; const c = 1; debugger; }
  debugger;
  return () => { debugger; return x };
} }
new A().m(1, 2, 3)();
";
    assert_eq!(
        values(&["x", "a", "rest", "outer", "unused", "typeof c", "this.#p", "typeof nope"], src),
        [
            "debugger 4 8 x=inner a=1 rest=2,3 outer=5 unused=6 typeof c=number this.#p=7 typeof nope=undefined",
            "debugger 5 8 x=6 a=1 rest=2,3 outer=5 unused=6 typeof c=undefined this.#p=7 typeof nope=undefined",
            "debugger 6 8 x=6 a=1 rest=2,3 outer=5 unused=6 typeof c=undefined this.#p=7 typeof nope=undefined",
        ]
    );
    // Assignments reach the running code.
    assert_eq!(values(&["v = 3", "v++", "v"], "(function (v) { debugger; debugger; })(1)"), [
        "debugger 1 1 v = 3=3 v++=3 v=4",
        "debugger 1 1 v = 3=3 v++=3 v=4"
    ]);
    assert_eq!(values(&["b"], "{ debugger; let b = 1; debugger; }"), [
        "debugger 1 b=ReferenceError: Cannot access variable before initialization",
        "debugger 1 b=1"
    ]);
    assert_eq!(values(&["p", "e", "arguments.length"], "(function () { with ({p: 1}) { try { throw 2 } catch (e) { debugger } } arguments; })(0)"), [
        "debugger 1 1 p=1 e=2 arguments.length=1"
    ]);
    // Closures made in a loop keep their own variable.
    assert_eq!(values(&["r"], "let r = []; for (let i = 0; i < 3; i++) r.push(() => i); r = r.map(f => f()); debugger"), [
        "debugger 1 r=0,1,2"
    ]);
}

#[test]
fn scopes() {
    struct Scopes(RefCell<Vec<String>>);
    impl Debugger for Scopes {
        fn wants(&self, _: &str) -> bool {
            true
        }
        fn compiled(&self, _: &mut Context, _: &Rc<Source>) {}
        fn attend(&self, _: &mut Context) {}
        fn paused(&self, ctx: &mut Context, _: Stop) -> Go {
            for s in &ctx.call_frames()[0].scopes {
                let names: Vec<_> = s.vars.iter().map(|v| &*v.name).collect();
                self.0.borrow_mut().push(format!("{:?} {}", s.kind, names.join(" ")));
            }
            Go::Run
        }
    }
    let log = Rc::new(Scopes(RefCell::default()));
    let mut ctx = Context::new();
    ctx.attach_debugger(log.clone(), Arc::default()).enabled.set(true);
    let src = "function f(a) { let k; return function g(b, c) { var v; let l; { let m; try { a; throw 1 } catch (e) { debugger } } } } f()()";
    ctx.eval(src.as_bytes(), "x.js").unwrap_or_default();
    assert_eq!(log.0.take(), ["Catch e", "Block m", "Local l", "Local b c v", "Closure a k"]);
}

#[test]
fn exceptions_seen_once() {
    let src = "function f() {
  throw 1;
}
function g() { try { f(); } finally { 0; } }
try { g(); } catch {}
g();
";
    assert_eq!(exceptions(PauseOn::All, src), ["caught 1 2 4 5", "uncaught 1 2 4 6"]);
    assert_eq!(exceptions(PauseOn::Uncaught, src), ["uncaught 1 2 4 6"]);
    assert_eq!(exceptions(PauseOn::None, src), [""; 0]);
    let src = "async function f() {
  await 0;
  throw 1;
}
async function g() { try { await f(); } catch {} }
g();
Promise.resolve().then(() => { throw 2; }).catch(() => {});
Promise.resolve().then(() => { throw 3; });
";
    assert_eq!(exceptions(PauseOn::Uncaught, src), ["uncaught 3 8"]);
    assert_eq!(exceptions(PauseOn::All, src), ["caught 1 3", "caught 2 7", "uncaught 3 8"].map(String::from).to_vec());
}

#[test]
fn attention_and_wrappers() {
    let log = Rc::new(Log::default());
    let attention = Arc::new(AtomicBool::new(true));
    let mut ctx = Context::new();
    ctx.attach_debugger(log.clone(), attention.clone()).enabled.set(true);
    // Not debugged
    ctx.eval(b"debugger; 1;", "internal").unwrap_or_default();
    assert!(attention.load(Ordering::Relaxed));
    // Positions are those of the file, without the function around it.
    let f = ctx.compile_function(&["a"], b"debugger; return a", "file.js").unwrap_or_else(|_| panic!("compiles"));
    ctx.call(&f.into(), &Value::Undefined, &[]).unwrap_or_default();
    assert_eq!(log.lines.take(), ["debugger 1"]);
    assert_eq!(log.attended.get(), 1);
}

/// Not about debugging, but found by it.
#[test]
fn finalizers_stay_in_their_context() {
    let src = b"globalThis.log = []; globalThis.r = new FinalizationRegistry(function (v) { log.push(v + typeof this); }); r.register({}, 'x'); 0";
    let mut a = Context::new();
    let mut b = Context::new();
    let mut gone = Context::new();
    for c in [&mut a, &mut gone] {
        c.eval(src, "x").unwrap_or_default();
    }
    nw_js::heap::collect();
    drop(gone);
    for c in [&mut b, &mut a] {
        assert!(c.run_jobs().is_ok());
    }
    let log = a.eval(b"log.join()", "x").unwrap_or_default();
    assert_eq!(show(&mut a, &log), "xobject");
}
