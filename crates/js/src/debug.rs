//! What a debugger needs: a hook before statements and at exceptions, call frames with their
//! variables, and evaluation in them.
//!
//! Code compiled while a [`Debugger`] is attached has an `Op::Statement` before each statement
//! and keeps its variables in cells, which can be reached from outside the running function.
//! Other code is the same as without a debugger, and cannot be stepped through.

use crate::bytecode::*;
use crate::context::Context;
use crate::heap::{CellRef, VarCell};
use crate::interp::Callee;
use crate::object::{Kind, Object};
use crate::string::JsStr;
use crate::value::{JsResult, Value};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Follows the code that runs in a context.
pub trait Debugger {
    /// Whether to debug the code of this file. Asked when it is compiled.
    fn wants(&self, name: &str) -> bool;
    /// A script, module or eval was compiled and is about to run.
    fn compiled(&self, ctx: &mut Context, source: &Rc<Source>);
    /// Called between statements after [`Debugging::attention`] was set.
    fn attend(&self, ctx: &mut Context);
    /// Execution stands still until this returns.
    fn paused(&self, ctx: &mut Context, why: Stop) -> Go;
}

/// Why execution stopped.
#[derive(Clone, Copy)]
pub enum Stop<'a> {
    Breakpoint,
    /// A `debugger` statement
    Statement,
    Step,
    /// See [`Debugging::pause`].
    Request,
    Exception { value: &'a Value, uncaught: bool },
}

/// How to go on after a stop.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Go {
    Run,
    Into,
    Over,
    Out,
    /// As if the breakpoint were not there: its condition does not hold.
    Ignore,
}

/// Which exceptions stop execution.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum PauseOn {
    #[default]
    None,
    Uncaught,
    Caught,
    All,
}

/// Where stepping stops next.
#[derive(Clone, Default)]
enum Step {
    #[default]
    None,
    Into,
    /// With that many active calls, or fewer. The first cell of the frame identifies it.
    Over(usize, Weak<VarCell>),
    Out(usize),
    /// Once this frame continues after an `await`.
    Resumed(Weak<VarCell>),
}

/// The state of debugging in one context.
pub struct Debugging {
    debugger: Rc<dyn Debugger>,
    /// Set from any thread to have [`Debugger::attend`] called.
    pub attention: Arc<AtomicBool>,
    pub exceptions: Cell<PauseOn>,
    /// While false, nothing stops.
    pub enabled: Cell<bool>,
    requested: Cell<bool>,
    /// The debugger is at work, so that code it runs does not stop.
    busy: Cell<bool>,
    step: RefCell<Step>,
    /// Variables of the active calls as of their last statement, by position in
    /// `Context::activations`. Only meaningful for code being debugged.
    live: RefCell<Vec<Vec<CellRef>>>,
    /// Exception on its way up that was already looked at.
    thrown: RefCell<Option<Value>>,
    /// Results of the running async functions and promise reactions.
    promises: RefCell<Vec<Object>>,
}

impl Debugging {
    /// Stops at the next statement.
    pub fn pause(&self) {
        self.requested.set(true);
    }
    fn publish(&self, depth: usize, cells: &[CellRef]) {
        let mut live = self.live.borrow_mut();
        live.resize_with(depth, Vec::new);
        if let Some(l) = live.last_mut()
            && (l.len() != cells.len() || !l.iter().zip(cells).all(|(a, b)| Rc::ptr_eq(a, b)))
        {
            *l = cells.to_vec();
        }
    }
}

/// An active call that is being debugged.
pub struct CallFrame {
    pub func: Object,
    pub source: Rc<Source>,
    /// Offset in the source text
    pub pos: u32,
    pub this: Value,
    /// Innermost first, ending with what the function captured.
    pub scopes: Vec<FrameScope>,
}
pub struct FrameScope {
    pub kind: ScopeKind,
    pub vars: Vec<Variable>,
    /// Object of a `with` statement
    pub object: Option<Object>,
}
#[derive(Clone)]
pub struct Variable {
    pub name: Rc<str>,
    kind: EvalNameKind,
    cell: CellRef,
}
impl Variable {
    /// None before its declaration has run.
    pub fn get(&self) -> Option<Value> {
        Some(self.cell.get()).filter(|v| !v.is_uninit())
    }
    pub fn set(&self, v: Value) {
        self.cell.set(v);
    }
    pub fn is_const(&self) -> bool {
        matches!(self.kind, EvalNameKind::Const { .. })
    }
}

impl Context {
    /// Debugs what is compiled from now on.
    pub fn attach_debugger(&mut self, debugger: Rc<dyn Debugger>, attention: Arc<AtomicBool>) -> Rc<Debugging> {
        let d = Rc::new(Debugging {
            debugger,
            attention,
            exceptions: Cell::default(),
            enabled: Cell::default(),
            requested: Cell::default(),
            busy: Cell::default(),
            step: RefCell::default(),
            live: RefCell::default(),
            thrown: RefCell::default(),
            promises: RefCell::default(),
        });
        self.debugging = Some(d.clone());
        d
    }
    /// Makes the source of something about to be compiled. The first `hidden` bytes, and the last
    /// `hidden_end`, are not part of the file.
    pub(crate) fn source(&self, name: &str, text: Vec<u8>, hidden: (u32, u32)) -> Rc<Source> {
        let debug = self.debugging.as_ref().is_some_and(|d| d.debugger.wants(name));
        Rc::new(Source { hidden, debug, ..Source::new(name, text) })
    }
    /// The same for code made by `eval` or `Function` in this file.
    pub(crate) fn eval_source(&self, name: &str, text: Vec<u8>) -> Rc<Source> {
        let debug = self.debugging.as_ref().is_some_and(|d| d.debugger.wants(name));
        Rc::new(Source { is_eval: true, debug, ..Source::new(name, text) })
    }
    pub(crate) fn source_compiled(&mut self, source: &Rc<Source>) {
        if source.debug
            && let Some(d) = self.debugging.clone()
        {
            source.stops.borrow_mut().sort_unstable();
            source.stops.borrow_mut().dedup();
            d.debugger.compiled(self, source);
        }
    }

    /// Calls `f`, whose exceptions will reject `promise`.
    pub(crate) fn settling<R>(&mut self, promise: Option<&Object>, f: impl FnOnce(&mut Context) -> R) -> R {
        let Some((d, p)) = self.debugging.clone().zip(promise) else { return f(self) };
        d.promises.borrow_mut().push(p.clone());
        let r = f(self);
        d.promises.borrow_mut().pop();
        r
    }

    /// Runs `Op::Statement`.
    pub(crate) fn debug_statement(&mut self, code: &FunctionCode, cells: &[CellRef], i: u32) -> JsResult<()> {
        let (Some(d), Some(info)) = (self.debugging.clone(), &code.debug) else { return Ok(()) };
        let Statement { kind, pos, .. } = info.statements[i as usize];
        let depth = self.activations.len();
        d.publish(depth, cells);
        if d.attention.load(Ordering::Relaxed) && !d.busy.get() {
            d.attention.store(false, Ordering::Relaxed);
            self.while_busy(&d, |ctx| d.debugger.attend(ctx));
        }
        if !d.enabled.get() || d.busy.get() {
            return Ok(());
        }
        let this_frame = |f: &Weak<VarCell>| f.upgrade().is_some_and(|f| cells.first().is_some_and(|c| Rc::ptr_eq(c, &f)));
        let step = d.step.borrow().clone();
        if kind == StatementKind::Entry {
            if depth == 1 {
                *d.thrown.borrow_mut() = None;
            }
            let next = match step {
                Step::Resumed(f) if this_frame(&f) => Step::Over(depth, f),
                // Called by the host: what was stepped through has ended.
                Step::Into | Step::Over(..) | Step::Out(_) if depth == 1 => Step::None,
                step => step,
            };
            *d.step.borrow_mut() = next;
            return Ok(());
        }
        if kind == StatementKind::Await {
            if let (Step::Into | Step::Over(..), Some(c)) = (&step, cells.first())
                && !matches!(&step, Step::Over(_, f) if !this_frame(f))
            {
                *d.step.borrow_mut() = Step::Resumed(Rc::downgrade(c));
            }
            return Ok(());
        }
        let here = match step {
            Step::Into => true,
            Step::Over(n, _) => depth <= n,
            Step::Out(n) => depth < n,
            Step::None | Step::Resumed(_) => false,
        };
        let stop = if kind == StatementKind::Debugger {
            Stop::Statement
        } else if code.source.breaks.borrow().contains(&pos) && self.debug_stop(&d, cells, Stop::Breakpoint)? {
            return Ok(());
        } else if d.requested.take() {
            Stop::Request
        } else if here {
            Stop::Step
        } else {
            return Ok(());
        };
        self.debug_stop(&d, cells, stop).map(drop)
    }
    fn while_busy<R>(&mut self, d: &Debugging, f: impl FnOnce(&mut Context) -> R) -> R {
        let busy = d.busy.replace(true);
        let pc = self.pc;
        let r = f(self);
        self.pc = pc;
        d.busy.set(busy);
        r
    }
    /// Lets the debugger decide how to go on. False if there is no reason to stop.
    fn debug_stop(&mut self, d: &Debugging, cells: &[CellRef], why: Stop) -> JsResult<bool> {
        let go = self.while_busy(d, |ctx| d.debugger.paused(ctx, why));
        if self.is_terminated() {
            return Err(self.terminate());
        }
        let depth = self.activations.len();
        *d.step.borrow_mut() = match go {
            Go::Ignore => return Ok(false),
            Go::Run => Step::None,
            Go::Into => Step::Into,
            Go::Over => Step::Over(depth, cells.first().map(Rc::downgrade).unwrap_or_default()),
            Go::Out => Step::Out(depth),
        };
        Ok(true)
    }

    /// Looks at the exception `e` thrown by the instruction at `at`, or passed on by it.
    #[cold]
    pub(crate) fn debug_exception(&mut self, callee: &Callee, cells: &[CellRef], at: usize, e: Value) -> Value {
        let Some(d) = self.debugging.clone() else { return e };
        if callee.code.debug.is_none() || !d.enabled.get() || d.busy.get() || self.is_terminated() {
            return e;
        }
        let seen = d.thrown.borrow().as_ref().is_some_and(|t| t.strict_eq(&e));
        self.pc = at as u32 + 1;
        let caught_here = callee.code.catches(at);
        *d.thrown.borrow_mut() = if caught_here { None } else { Some(e.clone()) };
        if seen || d.exceptions.get() == PauseOn::None {
            return e;
        }
        let uncaught = !caught_here && !self.will_catch(&d);
        if match d.exceptions.get() {
            PauseOn::None => false,
            PauseOn::Uncaught => uncaught,
            PauseOn::Caught => !uncaught,
            PauseOn::All => true,
        } {
            d.publish(self.activations.len(), cells);
            if let Err(e) = self.debug_stop(&d, cells, Stop::Exception { value: &e, uncaught }) {
                return e;
            }
        }
        e
    }
    /// Whether an exception in the innermost call will be caught, as far as one can tell.
    fn will_catch(&self, d: &Debugging) -> bool {
        self.active_calls().any(|(code, pc)| code.catches(pc))
            || d.promises.borrow().iter().any(|p| matches!(p.kind(), Kind::Promise(p) if p.borrow().is_awaited()))
    }

    /// Active calls of code that is being debugged, innermost first.
    pub fn call_frames(&self) -> Vec<CallFrame> {
        let Some(d) = &self.debugging else { return Vec::new() };
        let live = d.live.borrow();
        let n = self.activations.len();
        let mut frames = Vec::new();
        for (i, (code, pc)) in self.active_calls().enumerate() {
            let (Some(info), Some(cells)) = (&code.debug, live.get(n - 1 - i)) else { continue };
            let func = &self.activations[n - 1 - i].func;
            let Kind::Function(closure) = func.kind() else { continue };
            // None are known yet when the function has only just started.
            let cell = |c: &Capture| match c {
                Capture::Local(i) => cells.get(*i as usize).cloned(),
                Capture::Up(i) => closure.cells.get(*i as usize).cloned(),
            };
            let list = |names: &[EvalName]| -> Vec<Variable> {
                names.iter().filter_map(|n| Some(Variable { name: n.name.clone(), kind: n.kind, cell: cell(&n.cell)? })).collect()
            };
            let mut scopes: Vec<FrameScope> = Vec::new();
            // Each piece of code follows its statement.
            let statement = code.body().ops[..=pc].iter().rev().find_map(|op| match op {
                Op::Statement(i) => Some(info.statements[*i as usize]),
                _ => None,
            });
            let mut at = statement.map_or(NO_SCOPE, |s| s.scope);
            while let Some(s) = info.scopes.get(at as usize) {
                let mut vars = list(&s.names);
                let dynamic = vars.pop_if(|v| v.kind == EvalNameKind::With);
                let object = dynamic.and_then(|v| v.get()?.as_object().cloned());
                scopes.push(FrameScope { kind: s.kind, vars, object });
                at = s.parent;
            }
            let captured = list(&info.captured);
            if !captured.is_empty() {
                scopes.push(FrameScope { kind: ScopeKind::Closure, vars: captured, object: None });
            }
            let this = info.this.as_ref().and_then(cell).map(|c| c.get()).filter(|v| !v.is_uninit()).unwrap_or_default();
            frames.push(CallFrame { func: func.clone(), source: code.source.clone(), pos: code.offset(pc), this, scopes });
        }
        frames
    }

    /// Runs `code` as if by a direct `eval` in `frame`.
    pub fn eval_in_frame(&mut self, frame: &CallFrame, code: &JsStr) -> JsResult<Value> {
        let Kind::Function(closure) = frame.func.kind() else { return Ok(Value::Undefined) };
        let mut names = Vec::new();
        let mut cells = Vec::new();
        let mut push = |name: Rc<str>, kind, cell| {
            names.push(EvalName { name, kind, cell: Capture::Up(names.len() as u32) });
            cells.push(cell);
        };
        for s in &frame.scopes {
            s.vars.iter().for_each(|v| push(v.name.clone(), v.kind, v.cell.clone()));
            if let Some(o) = &s.object {
                push("".into(), EvalNameKind::With, VarCell::new(o.clone().into()));
            }
        }
        push("this".into(), EvalNameKind::Special, VarCell::new(frame.this.clone()));
        let scope = EvalScope {
            names: Rc::new(names),
            strict: closure.code.strict,
            in_function: false,
            in_params: false,
            allow_super_prop: false,
            allow_super_call: false,
            forbid_arguments: false,
            global_vars: true,
        };
        self.with_realm(&closure.realm, |ctx| ctx.eval_in(code, &scope, cells.into(), "<debugger>"))
    }
    /// Variables that scripts declare globally with `let`, `const` and `class`.
    pub fn global_lexicals(&self) -> Vec<Variable> {
        self.realm.lexicals.borrow().variables()
    }
}

/// Where a function written in JS starts.
pub fn function_place(f: &Object) -> Option<(Rc<Source>, u32)> {
    match f.kind() {
        Kind::Function(c) => Some((c.code.source.clone(), c.code.span.start)),
        _ => None,
    }
}

impl Variable {
    pub(crate) fn lexical(name: &str, is_const: bool, cell: CellRef) -> Variable {
        let kind = if is_const { EvalNameKind::Const { silent: false, check: true } } else { EvalNameKind::Var { check: true, lexical: true } };
        Variable { name: name.into(), kind, cell }
    }
}
