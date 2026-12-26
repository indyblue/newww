//! The bytecode interpreter: frames, calls and the main loop.
//!
//! JS calls recurse on the Rust stack; `Context::check_stack` turns exhaustion into a RangeError.
//!
//! An activation runs on a slice of registers: `this`, `new.target`, parameters, other
//! variables, then the operand stack. A caller puts the callee's first registers on top of its
//! own stack, so arguments are passed without copying. Registers above the stack own no heap
//! values, and neither do any after a call. Generators and async functions have registers of
//! their own, to be set aside.

use crate::bytecode::*;
use crate::cold::Flow;
use crate::context::*;
use crate::function::*;
use crate::generator::GeneratorData;
use crate::heap::{CellRef, Tracer, VarCell};
use crate::object::*;
use crate::string::JsStr;
use crate::value::{Bool, JsResult, JsType, Value};
use std::cmp::Ordering;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use thin_vec::ThinVec;

/// Why a suspendable frame stopped running.
pub(crate) enum Exit {
    Return(Value),
    Yield(Value),
    /// `yield*` passing on an inner result object.
    YieldRaw(Value),
    Await(Value),
}

/// How a run of the main loop ended. The value that belongs to everything but `Return` is in
/// `Context::passed`, which keeps this small enough for two registers.
pub(crate) enum End {
    Return(Value),
    Throw,
    Yield,
    YieldRaw,
    Await,
}

/// How a suspended frame continues.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) enum Resume {
    #[default]
    Next,
    Throw,
    Return,
}

/// State of an activation apart from its registers
#[derive(Default)]
pub(crate) struct State {
    pub cells: Vec<CellRef>,
    /// All arguments, when the code needs them.
    pub args: Vec<Value>,
    pc: u32,
    /// How `yield*` was last resumed.
    pub delegate: Resume,
    /// `yield*` is awaiting the operand of a `return` request.
    delegate_await: bool,
}

/// The function being run. One reference in the main loop, which has few machine registers to spare.
pub(crate) struct Callee<'a> {
    pub func: &'a Object,
    pub closure: &'a Closure,
    pub code: &'a FunctionCode,
    pub body: &'a Body,
}

/// An activation that can be set aside: a generator, async function or module.
pub(crate) struct Frame {
    pub code: Rc<FunctionCode>,
    regs: Box<[Value]>,
    pub state: State,
}

impl Frame {
    pub fn trace(&self, t: &mut Tracer) {
        t.values(&self.regs);
        t.values(&self.state.args);
        self.state.cells.iter().for_each(|c| t.cell(c));
    }
}

/// Registers allocated at a time.
const CHUNK: usize = 512;
/// Registers before the arguments: `this` and the function, later `new.target`.
const ARGS: usize = FIRST_PARAM as usize;

pub(crate) fn two(a: &Value, b: &Value) -> Option<(f64, f64)> {
    Some((a.as_f64()?, b.as_f64()?))
}

impl Context {
    // ------------------------------------------------------------ frames and calls

    pub(crate) fn new_frame(&mut self, code: &Rc<FunctionCode>, this: Value, args: Vec<Value>) -> Box<Frame> {
        let argc = args.len();
        let size = code.body().frame_size as usize;
        let mut regs = Vec::with_capacity(ARGS + argc.max(size));
        regs.push(this);
        regs.push(Value::Undefined);
        regs.extend(args);
        if regs.len() < size {
            regs.resize(size, Value::Undefined);
        }
        let state = self.begin(code, &mut regs, argc);
        regs.truncate(size);
        Box::new(Frame { code: code.clone(), regs: regs.into(), state })
    }
    /// Prepares the registers of a new activation, which start with `this`, `new.target` and
    /// `argc` arguments.
    #[inline(always)]
    fn fill_registers(&mut self, code: &FunctionCode, regs: &mut [Value], argc: usize) {
        let given = ARGS + argc.min(code.nparams as usize);
        let end = (ARGS + argc).max(code.first_temp as usize);
        for r in &mut regs[given..end] {
            r.store(Value::Undefined);
        }
        if code.coerces_this && !regs[0].is_object() {
            let this = std::mem::take(&mut regs[0]);
            regs[0] = self.coerce_this(this);
        }
    }
    fn begin(&mut self, code: &FunctionCode, regs: &mut [Value], argc: usize) -> State {
        let args = if code.uses_args { regs[ARGS..ARGS + argc].to_vec() } else { Vec::new() };
        self.fill_registers(code, regs, argc);
        let cells = (0..code.ncells).map(|_| VarCell::new(Value::Undefined)).collect();
        State { cells, args, ..State::default() }
    }
    fn coerce_this(&mut self, this: Value) -> Value {
        match this {
            Value::Undefined | Value::Null => self.global().into(),
            Value::Uninit => this,
            v => self.to_object(&v).map_or(Value::Undefined, Value::Object),
        }
    }

    #[inline]
    fn count_interrupt(&mut self) -> JsResult<()> {
        if self.interrupt_count == 0 {
            return self.poll_interrupt();
        }
        self.interrupt_count -= 1;
        Ok(())
    }

    /// Runs `f` with the realm of the function being called.
    #[inline]
    fn in_realm<R>(&mut self, realm: &Rc<Realm>, f: impl FnOnce(&mut Context) -> JsResult<R>) -> JsResult<R> {
        if Rc::ptr_eq(&self.realm, realm) {
            return f(self);
        }
        self.check_realm(realm)?;
        self.with_realm(realm, f)
    }
    /// Functions can outlive the context they are from, for example those of a page in a frame.
    fn check_realm(&mut self, realm: &Realm) -> JsResult<()> {
        if realm.is_closed() { Err(self.type_error("This function is from a window or context that is gone")) } else { Ok(()) }
    }

    /// Runs `f` with at least `need` fresh registers.
    fn with_registers<R>(&mut self, need: usize, f: impl FnOnce(&mut Context, &mut [Value]) -> R) -> R {
        if need > CHUNK {
            return f(self, &mut vec![Value::Undefined; need]);
        }
        let mut chunk = self.stack_pool.pop().unwrap_or_else(|| vec![Value::Undefined; CHUNK].into());
        let r = f(self, &mut chunk);
        if self.stack_pool.len() < 64 {
            self.stack_pool.push(chunk);
        }
        r
    }

    fn throw(&mut self, e: Value) -> End {
        self.passed = e;
        End::Throw
    }
    fn result(&mut self, r: JsResult<Value>) -> End {
        match r {
            Ok(v) => End::Return(v),
            Err(e) => self.throw(e),
        }
    }
    fn finish_call(&mut self, r: End) -> JsResult<Value> {
        match r {
            End::Return(v) => Ok(v),
            _ => Err(std::mem::take(&mut self.passed)),
        }
    }

    /// Calls a bytecode function whose registers start with `this`, `new.target` and `argc`
    /// arguments. Those are cleared.
    #[inline(always)]
    fn enter(&mut self, o: &Object, c: &Closure, regs: &mut [Value], argc: usize) -> End {
        let code = &*c.code;
        let body = code.body();
        if !code.is_simple
            || regs.len() < body.frame_size as usize
            || self.interrupt_count == 0
            || self.stack_low()
            || !Rc::ptr_eq(&self.realm, &c.realm)
        {
            return self.enter_other(o, c, regs, argc);
        }
        self.interrupt_count -= 1;
        self.fill_registers(code, regs, argc);
        let mut state = State::default();
        let r = self.run_frame(o, c, body, regs, &mut state);
        // Nothing to drop: simple functions have no cells or saved arguments.
        std::mem::forget(state);
        r
    }
    /// The rarer cases.
    #[inline(never)]
    fn enter_other(&mut self, o: &Object, c: &Closure, regs: &mut [Value], argc: usize) -> End {
        if !Rc::ptr_eq(&self.realm, &c.realm) {
            if let Err(e) = self.check_realm(&c.realm) {
                regs[..ARGS + argc].iter_mut().for_each(Value::release);
                return self.throw(e);
            }
            return self.with_realm(&c.realm, |ctx| ctx.enter_other(o, c, regs, argc));
        }
        let body = c.code.body();
        let size = body.frame_size as usize;
        let short = regs.len() < size;
        let given = &mut regs[..ARGS + argc];
        if let Err(e) = self.check_stack().and_then(|()| self.count_interrupt()) {
            given.iter_mut().for_each(Value::release);
            return self.throw(e);
        }
        if c.code.is_generator || c.code.is_async {
            let args = given[ARGS..].iter_mut().map(std::mem::take).collect();
            let frame = self.new_frame(&c.code, std::mem::take(&mut given[0]), args);
            let r = self.start_suspendable(o, c, frame);
            return self.result(r);
        }
        if short {
            return self.with_registers(given.len().max(size), |ctx, new| {
                for (to, from) in new.iter_mut().zip(given) {
                    to.store(std::mem::take(from));
                }
                ctx.enter_other(o, c, new, argc)
            });
        }
        let mut state = self.begin(&c.code, regs, argc);
        self.run_frame(o, c, body, regs, &mut state)
    }
    #[inline(always)]
    fn run_frame(&mut self, o: &Object, c: &Closure, body: &Body, regs: &mut [Value], state: &mut State) -> End {
        let code = &*c.code;
        self.activations.push(Activation { func: o.clone(), caller_pc: self.pc });
        let r = self.run_loop(&Callee { func: o, closure: c, code, body }, regs, state);
        if let Some(a) = self.activations.pop() {
            self.pc = a.caller_pc;
        }
        regs[..code.first_temp as usize].iter_mut().for_each(Value::release);
        r
    }
    /// Calls with arguments that are not in registers yet.
    fn enter_args(&mut self, o: &Object, c: &Closure, args: &[Value], this: &Value) -> JsResult<Value> {
        // Simple functions cannot see arguments without a parameter.
        let args = if c.code.is_simple { &args[..args.len().min(c.code.nparams as usize)] } else { args };
        self.with_registers(ARGS + args.len().max(c.code.body().frame_size as usize), |ctx, regs| {
            regs[0].store(this.clone());
            regs[ARGS..].iter_mut().zip(args).for_each(|(r, a)| r.store(a.clone()));
            let r = ctx.enter(o, c, regs, args.len());
            ctx.finish_call(r)
        })
    }
    #[inline(never)]
    fn start_suspendable(&mut self, o: &Object, c: &Closure, mut frame: Box<Frame>) -> JsResult<Value> {
        if !c.code.is_generator {
            return Ok(self.start_async(o, frame));
        }
        // Binds parameters, up to `InitialYield`.
        self.resume_frame(o, &mut frame, Resume::Next, Value::Undefined, true)?;
        let proto = match self.get(o, K::prototype)? {
            Value::Object(p) => p,
            _ => self.intr(if c.code.is_async { I::AsyncGeneratorP } else { I::GeneratorP }),
        };
        let data = GeneratorData::new(o.clone(), frame, None);
        Ok(Object::new(Kind::Generator(Box::new(data)), Some(proto)).into())
    }

    fn enter_native(&mut self, n: &NativeFunc, this: &Value, args: &[Value], new_target: Option<&Object>) -> JsResult<Value> {
        self.in_realm(&n.realm, |ctx| {
            ctx.guard(|ctx| match &n.f {
                NativeKind::Fn(f) => f(ctx, this, args),
                NativeKind::Ctor(f) => f(ctx, args, new_target),
                NativeKind::Data(f) => f(ctx, this, args, &n.data),
                NativeKind::Closure(f) => f(ctx, this, args),
                NativeKind::CtorClosure(f) => f(ctx, args, new_target),
            })
        })
    }
    /// Turns a Rust panic, which is a bug in a native function, into a JS exception, so that it
    /// does not take the application down.
    #[inline]
    pub fn guard<T>(&mut self, f: impl FnOnce(&mut Context) -> JsResult<T>) -> JsResult<T> {
        let (depth, pc) = (self.activations.len(), self.pc);
        catch_unwind(AssertUnwindSafe(|| f(self))).unwrap_or_else(|p| {
            self.activations.truncate(depth);
            self.pc = pc;
            Err(self.panic_error(&*p))
        })
    }
    #[cold]
    fn panic_error(&mut self, p: &(dyn std::any::Any + Send)) -> Value {
        let text = p.downcast_ref::<String>().map(String::as_str).or_else(|| p.downcast_ref::<&str>().copied());
        self.error(&format!("internal error: {}", text.unwrap_or("unknown")))
    }

    #[cold]
    fn not_callable(&mut self, f: &Value) -> Value {
        let what = match f {
            Value::Object(o) => format!("[object {}]", o.class_name()),
            Value::String(s) => format!("{s:?}"),
            v => format!("{v:?}"),
        };
        self.type_error(&format!("{what} is not a function"))
    }
    #[cold]
    fn class_call_error(&mut self, c: &Closure) -> Value {
        self.type_error(&format!("Class constructor {} cannot be invoked without 'new'", c.code.name))
    }

    /// For the call the running function is making: names what was called, as in the source.
    #[cold]
    fn not_callable_here(&mut self, f: &Value) -> Value {
        let name = self.active_calls().next().and_then(|(code, pc)| {
            let text = &code.source.text;
            let at = code.offset(pc) as usize;
            let word = |c: &u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$' | 128..);
            let end = at + text.get(at..)?.iter().take_while(|c| word(c)).count();
            let start = at - text[..at].iter().rev().take_while(|c| word(c) || **c == b'.').count();
            let name = std::str::from_utf8(text.get(start..end)?).ok()?;
            (end > at).then(|| if name.starts_with('.') { format!("(intermediate value){name}") } else { name.to_string() })
        });
        match name {
            Some(n) => self.type_error(&format!("{n} is not a function")),
            None => self.not_callable(f),
        }
    }

    /// Calls any callable value.
    pub fn call(&mut self, f: &Value, this: &Value, args: &[Value]) -> JsResult<Value> {
        let Value::Object(o) = f else { return Err(self.not_callable(f)) };
        match o.kind() {
            Kind::Function(c) if !c.code.is_class => {
                self.enter_args(o, c, args, this)
            }
            Kind::Function(c) => self.in_realm(&c.realm, |ctx| Err(ctx.class_call_error(c))),
            Kind::Native(n) => {
                self.check_stack()?;
                self.enter_native(n, this, args, None)
            }
            Kind::Bound(b) => {
                self.check_stack()?;
                let mut all = b.args.to_vec();
                all.extend_from_slice(args);
                self.call(&Value::Object(b.target.clone()), &b.this, &all)
            }
            Kind::Proxy(p) if p.callable => {
                self.check_stack()?;
                self.proxy_call(p, this, args)
            }
            _ => Err(self.not_callable(f)),
        }
    }

    /// Calls with `[this f args..]` in the first registers, which are cleared.
    pub(crate) fn call_registers(&mut self, regs: &mut [Value], argc: usize) -> End {
        let f = std::mem::take(&mut regs[1]);
        let end = ARGS + argc;
        let r = match &f {
            Value::Object(o) => match o.kind() {
                Kind::Function(c) if !c.code.is_class => return self.enter(o, c, regs, argc),
                Kind::Native(n) => self.enter_native(n, &regs[0], &regs[ARGS..end], None),
                _ if !f.is_callable() => Err(self.not_callable_here(&f)),
                _ => self.call(&f, &regs[0], &regs[ARGS..end]),
            },
            _ => Err(self.not_callable_here(&f)),
        };
        regs[..end].iter_mut().for_each(Value::release);
        self.result(r)
    }
    /// `new` with `[_ f args..]` in the first registers, which are cleared.
    #[inline(never)]
    fn construct_registers(&mut self, regs: &mut [Value], argc: usize) -> End {
        let f = std::mem::take(&mut regs[1]);
        if let Value::Object(o) = &f
            && let Kind::Function(c) = o.kind()
            && c.code.is_ctor
        {
            return self.construct_closure(o, c, regs, argc, o);
        }
        let r = self.construct_value(&f, &regs[ARGS..ARGS + argc], None);
        regs[..ARGS + argc].iter_mut().for_each(Value::release);
        self.result(r)
    }

    /// `new f(...args)`; `new_target` defaults to `f`.
    pub fn construct(&mut self, f: &Object, args: &[Value], new_target: Option<&Object>) -> JsResult<Value> {
        let nt = new_target.unwrap_or(f);
        self.check_stack()?;
        match f.kind() {
            Kind::Function(c) if c.code.is_ctor => {
                self.with_registers(ARGS + args.len().max(c.code.body().frame_size as usize), |ctx, regs| {
                    regs[ARGS..].iter_mut().zip(args).for_each(|(r, a)| *r = a.clone());
                    let r = ctx.construct_closure(f, c, regs, args.len(), nt);
                    ctx.finish_call(r)
                })
            }
            Kind::Native(n) if f.is_constructor() => self.enter_native(n, &Value::Undefined, args, Some(nt)),
            Kind::Bound(b) if f.is_constructor() => {
                let mut all = b.args.to_vec();
                all.extend_from_slice(args);
                let nt = if nt == f { &b.target } else { nt };
                self.construct(&b.target, &all, Some(nt))
            }
            Kind::Proxy(p) if p.constructor => self.proxy_construct(p, args, nt),
            _ => {
                let name = match f.kind() {
                    Kind::Function(c) => c.code.name.to_string(),
                    _ => format!("[object {}]", f.class_name()),
                };
                Err(self.type_error(&format!("{name} is not a constructor")))
            }
        }
    }
    /// Constructs with the arguments in registers, after two free ones.
    fn construct_closure(&mut self, f: &Object, c: &Closure, regs: &mut [Value], argc: usize, nt: &Object) -> End {
        if c.code.uses_new_target {
            regs[1] = nt.into();
        }
        if c.code.is_derived {
            regs[0] = Value::Uninit;
            return match self.enter_other(f, c, regs, argc) {
                End::Return(Value::Uninit) => {
                    let e = self.reference_error(
                        "Must call super constructor in derived class before accessing 'this' or returning from derived constructor",
                    );
                    self.throw(e)
                }
                End::Return(v) if !v.is_object() => {
                    let e = self.type_error("Derived constructors may only return object or undefined");
                    self.throw(e)
                }
                r => r,
            };
        }
        let this = match self.new_this(c, nt) {
            Ok(o) => o,
            Err(e) => {
                regs[..ARGS + argc].iter_mut().for_each(Value::release);
                return self.throw(e);
            }
        };
        regs[0] = Value::Object(this.clone());
        match self.enter(f, c, regs, argc) {
            End::Return(v) if !v.is_object() => End::Return(this.into()),
            r => r,
        }
    }
    fn new_this(&mut self, c: &Closure, nt: &Object) -> JsResult<Object> {
        let proto = self.proto_from_ctor(Some(nt), I::ObjectP)?;
        let this = Object::new(Kind::Ordinary, Some(proto));
        self.run_fields(&this, c)?;
        Ok(this)
    }
    pub(crate) fn construct_value(&mut self, f: &Value, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
        match f {
            Value::Object(o) => self.construct(o, args, nt),
            v => Err(self.type_error(&format!("{v:?} is not a constructor"))),
        }
    }
    /// Defines the instance fields of class `c` on `this`.
    pub(crate) fn run_fields(&mut self, this: &Object, c: &Closure) -> JsResult<()> {
        let fields = c.fields();
        if let Some(f) = fields {
            self.call(&f.into(), &Value::Object(this.clone()), &[])?;
        }
        Ok(())
    }

    /// Function object for compiled code.
    pub(crate) fn make_closure(&mut self, code: &Rc<FunctionCode>, cells: Box<[CellRef]>) -> Object {
        let proto = self.intr(match (code.is_async, code.is_generator) {
            (false, false) => I::FunctionP,
            (false, true) => I::GeneratorFunctionP,
            (true, false) => I::AsyncFunctionP,
            (true, true) => I::AsyncGeneratorFunctionP,
        });
        let shape = self.realm.fn_shapes[code.has_prototype as usize].clone();
        let c = Closure {
            code: code.clone(),
            cells,
            realm: self.realm.clone(),
            links: std::cell::OnceCell::new(),
        };
        Object::with_layout(Kind::Function(Box::new(c)), Some(proto), shape, ThinVec::new(), ThinVec::new())
    }

    // ------------------------------------------------------------ running

    /// Continues a frame. With `start` it has not run yet, or stopped at `InitialYield` or
    /// `ModuleBody`, and `v` is ignored.
    pub(crate) fn resume_frame(&mut self, func: &Object, frame: &mut Frame, mode: Resume, v: Value, start: bool) -> JsResult<Exit> {
        self.check_stack()?;
        let Frame { code, regs, state } = frame;
        if !start {
            let at = state.pc as usize - 1;
            let op = code.body().ops[at];
            let mut thrown = false;
            if op == Op::DelegateYield {
                if code.is_async && mode == Resume::Return && !state.delegate_await {
                    state.delegate_await = true;
                    return Ok(Exit::Await(v));
                }
                let awaited = std::mem::take(&mut state.delegate_await);
                state.delegate = if awaited && mode == Resume::Next { Resume::Return } else { mode };
            } else if mode == Resume::Throw {
                thrown = true;
            } else if let Op::Yield(next) = op
                && mode == Resume::Next
            {
                state.pc = next;
            }
            if thrown {
                state.pc = catch(code, regs, at, v)? as u32;
            } else {
                // In place of what was yielded.
                regs[code.first_temp as usize + code.body().info[at].depth as usize - 1] = v;
            }
        }
        let Kind::Function(c) = func.kind() else { return Err(Value::Undefined) };
        self.in_realm(&c.realm, |ctx| {
            ctx.activations.push(Activation { func: func.clone(), caller_pc: ctx.pc });
            let r = ctx.run_loop(&Callee { func, closure: c, code: &c.code, body: c.code.body() }, regs, state);
            if let Some(a) = ctx.activations.pop() {
                ctx.pc = a.caller_pc;
            }
            let v = std::mem::take(&mut ctx.passed);
            Ok(match r {
                End::Return(v) => Exit::Return(v),
                End::Throw => return Err(v),
                End::Yield => Exit::Yield(v),
                End::YieldRaw => Exit::YieldRaw(v),
                End::Await => Exit::Await(v),
            })
        })
    }

    /// Runs until the function returns or suspends. The caller clears the variables.
    fn run_loop(&mut self, callee: &Callee, regs: &mut [Value], frame: &mut State) -> End {
        let ops = &callee.body.ops[..];
        let mut pc = frame.pc as usize;

        macro_rules! reg {
            ($i:expr) => {
                regs[$i as usize]
            };
        }
        // Reads a register whose value is not needed again if it is on the stack.
        macro_rules! last {
            ($i:expr) => {{
                let r = &mut reg!($i);
                if $i >= callee.code.first_temp { std::mem::take(r) } else { r.clone() }
            }};
        }
        loop {
            // Falls out of the inner loop with an exception.
            let err = 'run: {
                // Evaluates something that may throw or call out.
                macro_rules! ok {
                    ($e:expr) => {{
                        self.pc = pc as u32;
                        match $e {
                            Ok(v) => v,
                            Err(e) => break 'run e,
                        }
                    }};
                }
                macro_rules! end {
                    ($at:expr, $e:expr) => {{
                        self.pc = pc as u32;
                        match $e {
                            End::Return(v) => reg!($at).store(v),
                            _ => break 'run std::mem::take(&mut self.passed),
                        }
                    }};
                }
                macro_rules! checked {
                    ($v:expr) => {{
                        let v = $v;
                        if v.is_uninit() {
                            self.pc = pc as u32;
                            break 'run self.reference_error("Cannot access variable before initialization");
                        }
                        v
                    }};
                }
                macro_rules! arith {
                    ($d:expr, $a:expr, $b:expr, $int:expr, $float:expr, $op:ident) => {{
                        let (a, b) = (&reg!($a), &reg!($b));
                        #[allow(clippy::redundant_closure_call)]
                        let int = match (a, b) {
                            (Value::Int(x), Value::Int(y)) => $int(*x as i32, *y as i32),
                            _ => None,
                        };
                        if let Some(v) = int {
                            reg!($d).store_int(v);
                        } else if let Some((x, y)) = two(a, b) {
                            #[allow(clippy::redundant_closure_call)]
                            reg!($d).store(Value::num($float(x, y)));
                        } else {
                            ok!(self.arith_registers(Op::$op, regs, [$d, $a, $b], callee.code.first_temp));
                        }
                    }};
                }
                macro_rules! arith_k {
                    ($d:expr, $a:expr, $k:expr, $int:expr, $float:expr, $op:ident) => {{
                        let a = &reg!($a);
                        #[allow(clippy::redundant_closure_call)]
                        let int = match a {
                            Value::Int(x) => $int(*x as i32, $k as i32),
                            _ => None,
                        };
                        if let Some(v) = int {
                            reg!($d).store_int(v);
                        } else if let Some(x) = a.as_f64() {
                            #[allow(clippy::redundant_closure_call)]
                            reg!($d).store(Value::num($float(x, $k as f64)));
                        } else {
                            ok!(self.arith_constant(Op::$op, regs, [$d, $a], $k, callee.code.first_temp));
                        }
                    }};
                }
                macro_rules! bits {
                    ($d:expr, $a:expr, $b:expr, $int:expr, $op:ident) => {{
                        if let (Value::Int(x), Value::Int(y)) = (&reg!($a), &reg!($b)) {
                            #[allow(clippy::redundant_closure_call)]
                            let v = $int(*x as i32, *y as i32);
                            reg!($d).store_int(v);
                        } else {
                            ok!(self.arith_registers(Op::$op, regs, [$d, $a, $b], callee.code.first_temp));
                        }
                    }};
                }
                macro_rules! bits_k {
                    ($d:expr, $a:expr, $k:expr, $int:expr, $op:ident) => {{
                        if let Value::Int(x) = &reg!($a) {
                            #[allow(clippy::redundant_closure_call)]
                            let v = $int(*x as i32, $k as i32);
                            reg!($d).store_int(v);
                        } else {
                            ok!(self.arith_constant(Op::$op, regs, [$d, $a], $k, callee.code.first_temp));
                        }
                    }};
                }
                macro_rules! compare {
                    ($a:expr, $b:expr, $op:tt, $ord:pat) => {{
                        let (a, b) = (&reg!($a), &reg!($b));
                        match (a, b) {
                            (Value::Int(x), Value::Int(y)) => x $op y,
                            _ => match two(a, b) {
                                Some((x, y)) => x $op y,
                                None => matches!(ok!(self.compare_registers(regs, $a, $b, callee.code.first_temp)), Some($ord)),
                            },
                        }
                    }};
                }
                macro_rules! compare_k {
                    ($a:expr, $k:expr, $op:tt, $ord:pat) => {{
                        match &reg!($a) {
                            Value::Int(x) => *x $op $k as i64,
                            Value::Float(x) => x.get() $op $k as f64,
                            _ => {
                                let a = last!($a);
                                matches!(ok!(self.compare(&a, &Value::int($k as i32))), Some($ord))
                            }
                        }
                    }};
                }
                macro_rules! strict_eq {
                    ($a:expr, $b:expr) => {{
                        if let (Value::Int(x), Value::Int(y)) = (&reg!($a), &reg!($b)) {
                            x == y
                        } else {
                            strict_eq_registers(regs, $a, $b, callee.code.first_temp)
                        }
                    }};
                }
                macro_rules! is {
                    ($a:expr, $is:expr) => {{
                        let a = &reg!($a);
                        let r = match $is {
                            Is::Nullish => a.is_nullish() || matches!(a, Value::Object(o) if o.is_htmldda()),
                            Is::Prim(Prim::Undefined) => a.is_undefined(),
                            Is::Prim(Prim::Null) => a.is_null(),
                            Is::Prim(Prim::True) => matches!(a, Value::Bool(Bool::True)),
                            Is::Prim(Prim::False) => matches!(a, Value::Bool(Bool::False)),
                            Is::Prim(Prim::Uninit) => false,
                        };
                        release_temp(regs, $a, callee.code.first_temp);
                        r
                    }};
                }
                macro_rules! strict_eq_str {
                    ($a:expr, $c:expr) => {{
                        let r = match (&reg!($a), &callee.code.consts[$c as usize]) {
                            (Value::String(a), Value::String(c)) => a.ptr_eq(c) || a == c,
                            _ => false,
                        };
                        release_temp(regs, $a, callee.code.first_temp);
                        r
                    }};
                }
                macro_rules! eq_str {
                    ($a:expr, $c:expr) => {{
                        let r = match (&reg!($a), &callee.code.consts[$c as usize]) {
                            (Value::String(a), Value::String(c)) => a.ptr_eq(c) || a == c,
                            (Value::Undefined | Value::Null, _) => false,
                            (a, c) => ok!(self.loose_eq(a, c)),
                        };
                        release_temp(regs, $a, callee.code.first_temp);
                        r
                    }};
                }
                macro_rules! strict_eq_k {
                    ($a:expr, $k:expr) => {{
                        match &reg!($a) {
                            Value::Int(x) => *x == $k as i64,
                            Value::Float(x) => x.get() == $k as f64,
                            _ => {
                                release_temp(regs, $a, callee.code.first_temp);
                                false
                            }
                        }
                    }};
                }
                macro_rules! skip_unless {
                    ($c:expr, $rel:expr) => {
                        if !$c {
                            pc = pc.wrapping_add_signed($rel as isize);
                        }
                    };
                }
                macro_rules! truthy {
                    ($r:expr) => {{
                        let r = &mut reg!($r);
                        match r {
                            Value::Bool(b) => b.get(),
                            r => {
                                let t = r.truthy();
                                if $r >= callee.code.first_temp {
                                    r.release();
                                }
                                t
                            }
                        }
                    }};
                }
                macro_rules! step {
                    ($d:expr, $a:expr, $int:ident, $by:expr) => {{
                        let int = match &reg!($a) {
                            Value::Int(i) => (*i as i32).$int(1),
                            _ => None,
                        };
                        let v = match int {
                            Some(i) => {
                                reg!($d).store_int(i);
                                continue;
                            }
                            None => {
                                let a = last!($a);
                                ok!(self.increment(&a, $by))
                            }
                        };
                        reg!($d).store(v);
                    }};
                }
                macro_rules! post_step {
                    ($old:expr, $new:expr, $a:expr, $int:ident, $by:expr) => {{
                        if let Value::Int(i) = &reg!($a)
                            && let i = *i as i32
                            && let Some(n) = i.$int(1)
                        {
                            reg!($old).store_int(i);
                            reg!($new).store_int(n);
                        } else {
                            let old = ok!(self.to_numeric(&reg!($a)));
                            let new = ok!(self.increment(&old, $by));
                            reg!($old).store(old);
                            reg!($new).store(new);
                        }
                    }};
                }
                loop {
                    let op = ops[pc];
                    pc += 1;
                    match op {
                        // ---------------------------------------- moves
                        Op::Copy(d, s) => {
                            let v = reg!(s).clone();
                            reg!(d).store(v);
                        }
                        Op::Take(d, s) => {
                            let v = std::mem::take(&mut reg!(s));
                            reg!(d).store(v);
                        }
                        Op::Clear(r) => reg!(r).release(),
                        Op::LoadInt(d, i) => reg!(d).store_int(i),
                        Op::LoadConst(d, i) => reg!(d).store(callee.code.consts[i as usize].clone()),
                        Op::LoadPrim(d, p) => reg!(d).store(match p {
                            Prim::Undefined => Value::Undefined,
                            Prim::Null => Value::Null,
                            Prim::True => Value::TRUE,
                            Prim::False => Value::FALSE,
                            Prim::Uninit => Value::Uninit,
                        }),
                        Op::LoadUp(d, i) => reg!(d).store(callee.closure.cells[i as usize].get()),
                        Op::LoadUpCheck(d, i) => {
                            let v = checked!(callee.closure.cells[i as usize].get());
                            reg!(d).store(v);
                        }
                        Op::LoadCell(d, i) => reg!(d).store(frame.cells[i as usize].get()),
                        Op::LoadCellCheck(d, i) => {
                            let v = checked!(frame.cells[i as usize].get());
                            reg!(d).store(v);
                        }
                        Op::StoreUp(v, i) => callee.closure.cells[i as usize].set(last!(v)),
                        Op::StoreCell(v, i) => frame.cells[i as usize].set(last!(v)),
                        Op::LoadGlobal(d, i) => {
                            let v = ok!(self.get_global(&callee.code.ics[i as usize], true));
                            reg!(d).store(v);
                        }
                        Op::CheckVar(i) => {
                            checked!(&reg!(i));
                        }

                        // ---------------------------------------- properties
                        Op::Field(d, o, i) => {
                            let ic = &callee.code.ics[i as usize];
                            let o = &reg!(o);
                            let v = match Context::ic_get(o, ic) {
                                Some(v) => v,
                                None => ok!(self.get_field(o, ic)),
                            };
                            reg!(d).store(v);
                        }
                        Op::SetField(o, v, i) => {
                            let ic = &callee.code.ics[i as usize];
                            let v = last!(v);
                            if let Some(v) = Context::ic_put(&reg!(o), ic, v) {
                                ok!(self.put_field(&reg!(o), ic, v, callee.code.strict));
                            }
                            release_temp(regs, o, callee.code.first_temp);
                        }
                        Op::Length(d, o) => {
                            let v = match &reg!(o) {
                                Value::String(s) => Value::from(s.len()),
                                Value::Object(a) if let Some(n) = a.array_len() => Value::from(n),
                                o => ok!(self.get_v(o, K::length)),
                            };
                            reg!(d).store(v);
                        }
                        Op::Index(d, o, k) => {
                            let v = match Context::fast_index(&reg!(o), &reg!(k)) {
                                Some(v) => v,
                                None => {
                                    let v = ok!(self.get_index(&reg!(o), &reg!(k)));
                                    // Otherwise the key is still on the stack.
                                    if k > d {
                                        release_temp(regs, k, callee.code.first_temp);
                                    }
                                    v
                                }
                            };
                            reg!(d).store(v);
                        }
                        Op::SetIndex(o, k, v) => {
                            let v = last!(v);
                            ok!(self.put_index(&reg!(o), &reg!(k), v, callee.code.strict));
                            release_temp(regs, k, callee.code.first_temp);
                            release_temp(regs, o, callee.code.first_temp);
                        }
                        Op::CheckKey(o, k) => {
                            if reg!(o).is_nullish() || !matches!(reg!(k), Value::Int(0..) | Value::String(_) | Value::Symbol(_)) {
                                let key = ok!(self.check_key(&reg!(o), &reg!(k)));
                                reg!(k).store(key);
                            }
                        }

                        // ---------------------------------------- calls
                        Op::CallFunction(at, argc) => {
                            reg!(at).store(Value::Undefined);
                            end!(at, self.call_registers(&mut regs[at as usize..], argc as usize));
                        }
                        Op::CallMethod(at, argc) => {
                            end!(at, self.call_registers(&mut regs[at as usize..], argc as usize));
                        }
                        Op::NewR(at, argc) => {
                            end!(at, self.construct_registers(&mut regs[at as usize..], argc as usize));
                        }
                        Op::ReturnR(v) => return End::Return(std::mem::take(&mut reg!(v))),
                        Op::ReturnUndef => return End::Return(Value::Undefined),

                        // ---------------------------------------- operators
                        Op::AddR(d, a, b) => arith!(d, a, b, |x: i32, y| x.checked_add(y), |x, y| x + y, Add),
                        Op::SubR(d, a, b) => arith!(d, a, b, |x: i32, y| x.checked_sub(y), |x, y| x - y, Sub),
                        Op::MulR(d, a, b) => arith!(d, a, b, mul, |x, y| x * y, Mul),
                        Op::DivR(d, a, b) => arith!(d, a, b, div, |x, y| x / y, Div),
                        Op::ModR(d, a, b) => arith!(d, a, b, modulo, |x: f64, y: f64| x % y, Mod),
                        Op::AddK(d, a, k) => arith_k!(d, a, k, |x: i32, y| x.checked_add(y), |x, y| x + y, Add),
                        Op::SubK(d, a, k) => arith_k!(d, a, k, |x: i32, y| x.checked_sub(y), |x, y| x - y, Sub),
                        Op::MulK(d, a, k) => arith_k!(d, a, k, mul, |x, y| x * y, Mul),
                        Op::DivK(d, a, k) => arith_k!(d, a, k, div, |x, y| x / y, Div),
                        Op::ModK(d, a, k) => arith_k!(d, a, k, modulo, |x: f64, y: f64| x % y, Mod),
                        Op::ShlR(d, a, b) => bits!(d, a, b, |x: i32, y| x.wrapping_shl(y as u32), Shl),
                        Op::ShrR(d, a, b) => bits!(d, a, b, |x: i32, y| x.wrapping_shr(y as u32), Shr),
                        Op::UShrR(d, a, b) => {
                            if let (Value::Int(x), Value::Int(y)) = (&reg!(a), &reg!(b)) {
                                let v = Value::from((*x as u32).wrapping_shr(*y as u32));
                                reg!(d).store(v);
                            } else {
                                ok!(self.arith_registers(Op::UShr, regs, [d, a, b], callee.code.first_temp));
                            }
                        }
                        Op::BitAndR(d, a, b) => bits!(d, a, b, |x: i32, y| x & y, BitAnd),
                        Op::BitOrR(d, a, b) => bits!(d, a, b, |x: i32, y| x | y, BitOr),
                        Op::BitXorR(d, a, b) => bits!(d, a, b, |x: i32, y| x ^ y, BitXor),
                        Op::ShlK(d, a, k) => bits_k!(d, a, k, |x: i32, y| x.wrapping_shl(y as u32), Shl),
                        Op::ShrK(d, a, k) => bits_k!(d, a, k, |x: i32, y| x.wrapping_shr(y as u32), Shr),
                        Op::UShrK(d, a, k) => {
                            if let Value::Int(x) = &reg!(a) {
                                let v = Value::from((*x as u32).wrapping_shr(k as u32));
                                reg!(d).store(v);
                            } else {
                                ok!(self.arith_constant(Op::UShr, regs, [d, a], k, callee.code.first_temp));
                            }
                        }
                        Op::BitAndK(d, a, k) => bits_k!(d, a, k, |x: i32, y| x & y, BitAnd),
                        Op::BitOrK(d, a, k) => bits_k!(d, a, k, |x: i32, y| x | y, BitOr),
                        Op::BitXorK(d, a, k) => bits_k!(d, a, k, |x: i32, y| x ^ y, BitXor),
                        Op::LtR(d, a, b) => {
                            let r = compare!(a, b, <, Ordering::Less);
                            reg!(d).store(Value::bool(r));
                        }
                        Op::LeR(d, a, b) => {
                            let r = compare!(a, b, <=, Ordering::Less | Ordering::Equal);
                            reg!(d).store(Value::bool(r));
                        }
                        Op::GtR(d, a, b) => {
                            let r = compare!(a, b, >, Ordering::Greater);
                            reg!(d).store(Value::bool(r));
                        }
                        Op::GeR(d, a, b) => {
                            let r = compare!(a, b, >=, Ordering::Greater | Ordering::Equal);
                            reg!(d).store(Value::bool(r));
                        }
                        Op::EqR(d, a, b) | Op::NeR(d, a, b) => {
                            let r = ok!(self.loose_eq(&reg!(a), &reg!(b)));
                            release_temp(regs, a, callee.code.first_temp);
                            release_temp(regs, b, callee.code.first_temp);
                            reg!(d).store(Value::bool(r == matches!(op, Op::EqR(..))));
                        }
                        Op::StrictEqR(d, a, b) => {
                            let r = strict_eq!(a, b);
                            reg!(d).store(Value::bool(r));
                        }
                        Op::StrictNeR(d, a, b) => {
                            let r = !strict_eq!(a, b);
                            reg!(d).store(Value::bool(r));
                        }
                        Op::NotR(d, a) => {
                            let r = !truthy!(a);
                            reg!(d).store(Value::bool(r));
                        }
                        Op::TypeIsR(d, a, t) => {
                            type_is_register(regs, d, a, t, callee.code.first_temp);
                        }
                        Op::IsR(d, a, is) => {
                            let r = is!(a, is);
                            reg!(d).store(Value::bool(r));
                        }
                        Op::StrictEqStr(d, a, c) => {
                            let r = strict_eq_str!(a, c);
                            reg!(d).store(Value::bool(r));
                        }
                        Op::EqStr(d, a, c) => {
                            let r = eq_str!(a, c);
                            reg!(d).store(Value::bool(r));
                        }
                        Op::IncR(d, a) => step!(d, a, checked_add, 1),
                        Op::DecR(d, a) => step!(d, a, checked_sub, -1),
                        Op::PostIncR(old, new, a) => post_step!(old, new, a, checked_add, 1),
                        Op::PostDecR(old, new, a) => post_step!(old, new, a, checked_sub, -1),

                        // ---------------------------------------- control flow
                        Op::Jump(l) => pc = l as usize,
                        Op::Loop(l) => {
                            ok!(self.count_interrupt());
                            pc = l as usize;
                        }
                        Op::BranchIf(v, l) => {
                            if truthy!(v) {
                                pc = l as usize;
                            }
                        }
                        Op::BranchIfNot(v, l) => {
                            if !truthy!(v) {
                                pc = l as usize;
                            }
                        }
                        Op::KeepIf(v, l) => {
                            if reg!(v).truthy() {
                                pc = l as usize;
                            } else {
                                reg!(v).release();
                            }
                        }
                        Op::KeepIfNot(v, l) => {
                            if !reg!(v).truthy() {
                                pc = l as usize;
                            } else {
                                reg!(v).release();
                            }
                        }
                        Op::KeepIfNotNullish(v, l) => {
                            if !reg!(v).is_nullish() {
                                pc = l as usize;
                            }
                        }
                        Op::JumpNotLtR(a, b, r) => skip_unless!(compare!(a, b, <, Ordering::Less), r),
                        Op::JumpNotLeR(a, b, r) => skip_unless!(compare!(a, b, <=, Ordering::Less | Ordering::Equal), r),
                        Op::JumpNotGtR(a, b, r) => skip_unless!(compare!(a, b, >, Ordering::Greater), r),
                        Op::JumpNotGeR(a, b, r) => skip_unless!(compare!(a, b, >=, Ordering::Greater | Ordering::Equal), r),
                        Op::JumpNotStrictEqR(a, b, r) => skip_unless!(strict_eq!(a, b), r),
                        Op::JumpNotStrictNeR(a, b, r) => skip_unless!(!strict_eq!(a, b), r),
                        Op::JumpType(a, t, wanted, r) => {
                            let is = reg!(a).js_type() == t;
                            release_temp(regs, a, callee.code.first_temp);
                            skip_unless!(is != wanted, r);
                        }
                        Op::JumpIs(a, is, wanted, r) => skip_unless!(is!(a, is) != wanted, r),
                        Op::JumpStrictEqStr(a, c, r) => skip_unless!(!strict_eq_str!(a, c), r),
                        Op::JumpStrictNeStr(a, c, r) => skip_unless!(strict_eq_str!(a, c), r),
                        Op::JumpEqStr(a, c, r) => skip_unless!(!eq_str!(a, c), r),
                        Op::JumpNeStr(a, c, r) => skip_unless!(eq_str!(a, c), r),
                        Op::JumpNotLtK(a, k, r) => skip_unless!(compare_k!(a, k, <, Ordering::Less), r),
                        Op::JumpNotLeK(a, k, r) => skip_unless!(compare_k!(a, k, <=, Ordering::Less | Ordering::Equal), r),
                        Op::JumpNotGtK(a, k, r) => skip_unless!(compare_k!(a, k, >, Ordering::Greater), r),
                        Op::JumpNotGeK(a, k, r) => skip_unless!(compare_k!(a, k, >=, Ordering::Greater | Ordering::Equal), r),
                        Op::JumpNotStrictEqK(a, k, r) => skip_unless!(strict_eq_k!(a, k), r),
                        Op::JumpNotStrictNeK(a, k, r) => skip_unless!(!strict_eq_k!(a, k), r),

                        op => {
                            self.pc = pc as u32;
                            match self.run_stack_op(op, callee, regs, frame, pc) {
                                Flow::Go(to) => pc = to,
                                Flow::End(End::Throw) => break 'run std::mem::take(&mut self.passed),
                                Flow::End(end) => {
                                    frame.pc = pc as u32;
                                    return end;
                                }
                            }
                        }
                    }
                }
            };
            if self.terminated {
                regs[callee.code.first_temp as usize..callee.body.frame_size as usize].iter_mut().for_each(Value::release);
                return self.throw(err);
            }
            let err = if self.debugging.is_some() { self.debug_exception(callee, &frame.cells, pc - 1, err) } else { err };
            match catch(callee.code, regs, pc - 1, err) {
                Ok(to) => pc = to,
                Err(e) => return self.throw(e),
            }
        }
    }

    // Operators on registers, for operands that are not numbers. Stack operands are cleared.

    #[inline(never)]
    fn arith_registers(&mut self, op: Op, regs: &mut [Value], [d, a, b]: [u16; 3], first_temp: u16) -> JsResult<()> {
        // The left string is not needed any more if it is a temporary, or replaced as in `s += t`.
        if op == Op::Add
            && (a == d || a >= first_temp)
            && let Ok([Value::String(s), Value::String(t)]) = regs.get_disjoint_mut([a as usize, b as usize])
            && s.len() + t.len() <= MAX_STRING
        {
            s.append(t);
            release_temp(regs, b, first_temp);
            if a != d {
                regs[d as usize] = std::mem::take(&mut regs[a as usize]);
            }
            return Ok(());
        }
        let v = match (op, &regs[a as usize], &regs[b as usize]) {
            (Op::Add, Value::String(s), Value::String(t)) if s.len() + t.len() <= MAX_STRING => Value::String(s.concat(t)),
            (Op::Add, Value::String(s), Value::Int(i)) if s.len() < 1 << 20 => Value::String(s.concat(&JsStr::from(*i as i32))),
            (Op::Add, x, y) => self.add(x, y)?,
            (_, x, y) => self.arith(op, x, y)?,
        };
        release_temp(regs, a, first_temp);
        release_temp(regs, b, first_temp);
        regs[d as usize].store(v);
        Ok(())
    }
    /// With a small constant
    #[inline(never)]
    fn arith_constant(&mut self, op: Op, regs: &mut [Value], [d, a]: [u16; 2], k: i16, first_temp: u16) -> JsResult<()> {
        let (x, k) = (&regs[a as usize], Value::int(k as i32));
        let v = if op == Op::Add { self.add(x, &k)? } else { self.arith(op, x, &k)? };
        release_temp(regs, a, first_temp);
        regs[d as usize].store(v);
        Ok(())
    }
    #[inline(never)]
    fn compare_registers(&mut self, regs: &mut [Value], a: u16, b: u16, first_temp: u16) -> JsResult<Option<Ordering>> {
        let r = self.compare(&regs[a as usize], &regs[b as usize])?;
        release_temp(regs, a, first_temp);
        release_temp(regs, b, first_temp);
        Ok(r)
    }
    /// `ToKey2`
    #[inline(never)]
    fn check_key(&mut self, o: &Value, k: &Value) -> JsResult<Value> {
        if o.is_nullish() {
            return Err(self.type_error(&format!("Cannot read properties of {o:?}")));
        }
        Ok(self.to_key(k)?.to_value())
    }
}

#[inline(never)]
fn strict_eq_registers(regs: &mut [Value], a: u16, b: u16, first_temp: u16) -> bool {
    let r = regs[a as usize].strict_eq(&regs[b as usize]);
    release_temp(regs, a, first_temp);
    release_temp(regs, b, first_temp);
    r
}
#[inline(never)]
fn type_is_register(regs: &mut [Value], d: u16, a: u16, t: JsType, first_temp: u16) {
    let r = regs[a as usize].js_type() == t;
    release_temp(regs, a, first_temp);
    regs[d as usize].store(Value::bool(r));
}
#[inline(always)]
fn release_temp(regs: &mut [Value], r: u16, first_temp: u16) {
    if r >= first_temp {
        regs[r as usize].release();
    }
}

fn mul(x: i32, y: i32) -> Option<i32> {
    x.checked_mul(y).filter(|r| *r != 0 || (x >= 0 && y >= 0))
}
fn div(x: i32, y: i32) -> Option<i32> {
    (y > 0 && x > 0 && x % y == 0).then(|| x / y)
}
fn modulo(x: i32, y: i32) -> Option<i32> {
    (x >= 0 && y > 0).then(|| x % y)
}

/// Cuts the stack for the handler of the instruction at `at` and says where to continue, or
/// gives the exception back.
#[inline(never)]
fn catch(code: &FunctionCode, regs: &mut [Value], at: usize, e: Value) -> JsResult<usize> {
    let body = code.body();
    let handler = body.info[at].handler as usize;
    let h = body.handlers[handler];
    let to = code.first_temp as usize + h.depth as usize;
    regs[to..body.frame_size as usize].iter_mut().for_each(Value::release);
    if handler == 0 {
        return Err(e);
    }
    regs[to] = e;
    Ok(h.target as usize)
}

pub(crate) const MAX_STRING: usize = (1 << 30) - 1;
