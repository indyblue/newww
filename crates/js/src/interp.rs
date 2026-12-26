//! The bytecode interpreter: frames, calls and the main loop.
//!
//! JS calls recurse on the Rust stack; `Context::check_stack` turns exhaustion into a RangeError.
//! A frame is a plain struct, so generators and async functions are frames set aside.

use crate::builtins::new_dispose_scope;
use crate::bytecode::*;
use crate::context::*;
use crate::function::*;
use crate::generator::GeneratorData;
use crate::heap::{CellRef, Tracer, VarCell};
use crate::object::*;
use crate::shape::*;
use crate::value::{JsResult, Value};
use std::cmp::Ordering;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

/// Why a frame stopped running.
pub(crate) enum Exit {
    Return(Value),
    Yield(Value),
    /// `yield*` passing on an inner result object.
    YieldRaw(Value),
    Await(Value),
}

/// How a suspended frame continues.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Resume {
    Next,
    Throw,
    Return,
}

/// State of an activation apart from its stack.
pub(crate) struct State {
    pub cells: Vec<CellRef>,
    pub this: Value,
    pub new_target: Value,
    /// All arguments, when the code needs them.
    pub args: Vec<Value>,
    /// (handler, stack depth)
    handlers: Vec<(u32, u32)>,
    pc: u32,
    /// How `yield*` was last resumed.
    delegate: Resume,
    /// `yield*` is awaiting the operand of a `return` request.
    delegate_await: bool,
}

/// An activation that can be set aside: a generator, async function or module.
pub(crate) struct Frame {
    pub code: Rc<FunctionCode>,
    /// Parameters and locals, then the operand stack.
    pub stack: Vec<Value>,
    pub state: State,
}

impl Frame {
    pub fn trace(&self, t: &mut Tracer) {
        t.values(&self.stack);
        let s = &self.state;
        t.values(&s.args);
        s.cells.iter().for_each(|c| t.cell(c));
        t.value(&s.this);
        t.value(&s.new_target);
    }
}

fn two(a: &Value, b: &Value) -> Option<(f64, f64)> {
    Some((a.as_f64()?, b.as_f64()?))
}

impl Context {
    // ------------------------------------------------------------ frames and calls

    pub(crate) fn new_frame(&mut self, code: &Rc<FunctionCode>, this: Value, args: Vec<Value>, new_target: Value) -> Box<Frame> {
        let mut stack = args;
        let state = self.begin(code, &mut stack, 0, this, new_target);
        Box::new(Frame { code: code.clone(), stack, state })
    }
    /// Turns arguments on the stack from `base` into the locals of a new activation.
    #[inline]
    fn begin(&mut self, code: &FunctionCode, stack: &mut Vec<Value>, base: usize, this: Value, new_target: Value) -> State {
        let args = if code.uses_args { stack[base..].to_vec() } else { Vec::new() };
        if stack.len() > base + code.nparams as usize {
            stack.truncate(base + code.nparams as usize);
        }
        stack.resize(base + code.nlocals as usize, Value::Undefined);
        let this = if code.uses_this && !code.strict && !this.is_object() { self.coerce_this(this) } else { this };
        let cells = if code.ncells == 0 {
            Vec::new()
        } else {
            (0..code.ncells).map(|_| VarCell::new(Value::Undefined)).collect()
        };
        State {
            cells,
            this,
            new_target,
            args,
            handlers: Vec::new(),
            pc: 0,
            delegate: Resume::Next,
            delegate_await: false,
        }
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
    fn in_realm<R>(&mut self, realm: &Rc<Realm>, f: impl FnOnce(&mut Context) -> R) -> R {
        if Rc::ptr_eq(&self.realm, realm) {
            return f(self);
        }
        self.with_realm(realm, f)
    }

    /// Calls a bytecode function with its arguments on the stack from `base`. The caller
    /// removes what is left there.
    fn enter(&mut self, o: &Object, c: &Closure, stack: &mut Vec<Value>, base: usize, this: Value, new_target: Value) -> JsResult<Value> {
        self.check_stack()?;
        self.count_interrupt()?;
        self.in_realm(&c.realm, |ctx| {
            let code = &c.code;
            if code.is_generator || code.is_async {
                let args = stack.split_off(base);
                let frame = ctx.new_frame(code, this, args, new_target);
                return ctx.start_suspendable(o, c, frame);
            }
            let mut state = ctx.begin(code, stack, base, this, new_target);
            ctx.activations.push(Activation { code: code.clone(), pc: 0 });
            let r = ctx.run_loop(o, code, stack, base, &mut state, None);
            ctx.activations.pop();
            match r? {
                Exit::Return(v) => Ok(v),
                _ => Err(ctx.type_error("function suspended unexpectedly")),
            }
        })
    }
    /// Same, for arguments that are not on a stack yet.
    fn enter_args(&mut self, o: &Object, c: &Closure, args: &[Value], this: Value, new_target: Value) -> JsResult<Value> {
        let mut stack = self.stack_pool.pop().unwrap_or_default();
        stack.extend_from_slice(args);
        let r = self.enter(o, c, &mut stack, 0, this, new_target);
        stack.clear();
        if self.stack_pool.len() < 64 {
            self.stack_pool.push(stack);
        }
        r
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
        catch_unwind(AssertUnwindSafe(|| f(self))).unwrap_or_else(|p| Err(self.panic_error(&*p)))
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
        let name = self.activations.last().and_then(|a| {
            let text = &a.code.source.text;
            let at = a.code.offset(a.pc as usize) as usize;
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
                self.enter_args(o, c, args, this.clone(), Value::Undefined)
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

    /// Calls with `[this f args..]` on the stack from `at` and removes them.
    #[inline]
    fn call_stack(&mut self, stack: &mut Vec<Value>, at: usize) -> JsResult<Value> {
        let f = stack[at + 1].clone();
        if let Value::Object(o) = &f {
            match o.kind() {
                Kind::Function(c) if !c.code.is_class => {
                    let this = std::mem::take(&mut stack[at]);
                    let r = self.enter(o, c, stack, at + 2, this, Value::Undefined);
                    stack.truncate(at);
                    return r;
                }
                Kind::Native(n) => {
                    let r = self.enter_native(n, &stack[at], &stack[at + 2..], None);
                    stack.truncate(at);
                    return r;
                }
                _ => {}
            }
        }
        if !f.is_callable() {
            return Err(self.not_callable_here(&f));
        }
        let r = self.call(&f, &stack[at], &stack[at + 2..]);
        stack.truncate(at);
        r
    }

    /// `new f(...args)`; `new_target` defaults to `f`.
    pub fn construct(&mut self, f: &Object, args: &[Value], new_target: Option<&Object>) -> JsResult<Value> {
        let nt = new_target.unwrap_or(f);
        self.check_stack()?;
        match f.kind() {
            Kind::Function(c) if c.code.is_ctor => {
                let mut stack = args.to_vec();
                self.construct_closure(f, c, &mut stack, 0, nt)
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
    /// Constructs with the arguments on the stack from `base`.
    fn construct_closure(&mut self, f: &Object, c: &Closure, stack: &mut Vec<Value>, base: usize, nt: &Object) -> JsResult<Value> {
        if c.code.is_derived {
            return match self.enter(f, c, stack, base, Value::Uninit, nt.into())? {
                Value::Uninit => Err(self.reference_error(
                    "Must call super constructor in derived class before accessing 'this' or returning from derived constructor",
                )),
                v if !v.is_object() => Err(self.type_error("Derived constructors may only return object or undefined")),
                v => Ok(v),
            };
        }
        let proto = self.proto_from_ctor(Some(nt), I::ObjectP)?;
        let this = Object::new(Kind::Ordinary, Some(proto));
        self.run_fields(&this, c)?;
        let r = self.enter(f, c, stack, base, Value::Object(this.clone()), nt.into())?;
        Ok(if r.is_object() { r } else { this.into() })
    }
    fn construct_value(&mut self, f: &Value, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
        match f {
            Value::Object(o) => self.construct(o, args, nt),
            v => Err(self.type_error(&format!("{v:?} is not a constructor"))),
        }
    }
    /// Defines the instance fields of class `c` on `this`.
    fn run_fields(&mut self, this: &Object, c: &Closure) -> JsResult<()> {
        let fields = c.fields.borrow().clone();
        if let Some(f) = fields {
            self.call(&f.into(), &Value::Object(this.clone()), &[])?;
        }
        Ok(())
    }

    /// Function object for compiled code.
    pub(crate) fn make_closure(&mut self, code: &Rc<FunctionCode>, cells: Box<[CellRef]>, home: Option<Object>) -> Object {
        let proto = self.intr(match (code.is_async, code.is_generator) {
            (false, false) => I::FunctionP,
            (false, true) => I::GeneratorFunctionP,
            (true, false) => I::AsyncFunctionP,
            (true, true) => I::AsyncGeneratorFunctionP,
        });
        let mut slots = Vec::with_capacity(3);
        slots.push(Slot::Value(Value::int(code.length as i32)));
        slots.push(Slot::Value(Value::String(code.name.clone())));
        if code.has_prototype {
            // Created on first use; see `materialize`.
            slots.push(Slot::Value(Value::Uninit));
        }
        let shape = self.realm.fn_shapes[code.has_prototype as usize].clone();
        let c = Closure {
            code: code.clone(),
            cells,
            realm: self.realm.clone(),
            home: std::cell::RefCell::new(home),
            fields: std::cell::RefCell::default(),
        };
        Object::with_layout(Kind::Function(Box::new(c)), Some(proto), shape, slots, Vec::new())
    }

    // ------------------------------------------------------------ running

    /// Continues a frame. With `start` it has not run yet, or stopped at `InitialYield` or
    /// `ModuleBody`, and `v` is ignored.
    pub(crate) fn resume_frame(&mut self, func: &Object, frame: &mut Frame, mode: Resume, v: Value, start: bool) -> JsResult<Exit> {
        self.check_stack()?;
        let mut thrown = None;
        if !start {
            let op = frame.code.ops[frame.state.pc as usize - 1];
            if op == Op::DelegateYield {
                if frame.code.is_async && mode == Resume::Return && !frame.state.delegate_await {
                    frame.state.delegate_await = true;
                    return Ok(Exit::Await(v));
                }
                let awaited = std::mem::take(&mut frame.state.delegate_await);
                frame.state.delegate = if awaited && mode == Resume::Next { Resume::Return } else { mode };
                frame.stack.push(v);
            } else if mode == Resume::Throw {
                thrown = Some(v);
            } else {
                frame.stack.push(v);
                if let Op::Yield(next) = op
                    && mode == Resume::Next
                {
                    frame.state.pc = next;
                }
            }
        }
        let Kind::Function(c) = func.kind() else { return Err(Value::Undefined) };
        self.in_realm(&c.realm, |ctx| {
            ctx.activations.push(Activation { code: frame.code.clone(), pc: frame.state.pc });
            let Frame { code, stack, state } = frame;
            let r = ctx.run_loop(func, code, stack, 0, state, thrown);
            ctx.activations.pop();
            r
        })
    }

    fn run_loop(
        &mut self,
        func: &Object,
        code: &FunctionCode,
        stack: &mut Vec<Value>,
        base: usize,
        frame: &mut State,
        thrown: Option<Value>,
    ) -> JsResult<Exit> {
        let Kind::Function(closure) = func.kind() else { return Err(Value::Undefined) };
        let ops = &code.ops[..];
        let ups = &closure.cells[..];
        let cells = &mut frame.cells;
        let handlers = &mut frame.handlers;
        let mut pc = frame.pc as usize;
        let mut pending = thrown;

        macro_rules! pop {
            () => {
                stack.pop().unwrap_or_default()
            };
        }
        macro_rules! top {
            () => {
                top!(0)
            };
            ($n:expr) => {{
                let i = stack.len() - 1 - $n;
                &mut stack[i]
            }};
        }
        loop {
            // Falls out of the inner loop with an exception.
            let err = 'run: {
                if let Some(e) = pending.take() {
                    break 'run e;
                }
                macro_rules! fail {
                    ($e:expr) => {{
                        if let Some(a) = self.activations.last_mut() {
                            a.pc = pc as u32 - 1;
                        }
                        break 'run $e;
                    }};
                }
                // Evaluates something that may throw or call out.
                macro_rules! ok {
                    ($e:expr) => {{
                        if let Some(a) = self.activations.last_mut() {
                            a.pc = pc as u32 - 1;
                        }
                        match $e {
                            Ok(v) => v,
                            Err(e) => break 'run e,
                        }
                    }};
                }
                macro_rules! throw {
                    ($kind:ident, $msg:expr) => {{
                        if let Some(a) = self.activations.last_mut() {
                            a.pc = pc as u32 - 1;
                        }
                        break 'run self.$kind($msg);
                    }};
                }
                macro_rules! arith {
                    ($int:expr, $float:expr, $op:expr) => {{
                        let b = pop!();
                        let a = top!();
                        #[allow(clippy::redundant_closure_call)]
                        let fast = match (&*a, &b) {
                            (Value::Int(x), Value::Int(y)) => $int(*x as i32, *y as i32).map(Value::int),
                            _ => None,
                        };
                        if let Some(v) = fast {
                            a.store(v);
                            std::mem::forget(b);
                        } else if let Some((x, y)) = two(a, &b) {
                            #[allow(clippy::redundant_closure_call)]
                            let v = Value::num($float(x, y));
                            *a = v;
                        } else {
                            let a = std::mem::take(a);
                            let v = ok!(self.arith($op, &a, &b));
                            *top!() = v;
                        }
                    }};
                }
                macro_rules! bits {
                    ($int:expr, $op:expr) => {{
                        let b = pop!();
                        let a = top!();
                        if let (Value::Int(x), Value::Int(y)) = (&*a, &b) {
                            #[allow(clippy::redundant_closure_call)]
                            let v = $int(*x as i32, *y as i32);
                            a.store(v);
                            std::mem::forget(b);
                        } else {
                            let a = std::mem::take(a);
                            let v = ok!(self.arith($op, &a, &b));
                            *top!() = v;
                        }
                    }};
                }
                macro_rules! compare {
                    ($op:tt, $ord:pat) => {{
                        let b = pop!();
                        let a = pop!();
                        match (&a, &b) {
                            (Value::Int(x), Value::Int(y)) => {
                                let r = x $op y;
                                std::mem::forget((a, b));
                                r
                            }
                            _ => match two(&a, &b) {
                                Some((x, y)) => x $op y,
                                None => matches!(ok!(self.compare(&a, &b)), Some($ord)),
                            },
                        }
                    }};
                }
                macro_rules! checked {
                    ($v:expr) => {{
                        let v = $v;
                        if v.is_uninit() {
                            throw!(reference_error, "Cannot access variable before initialization");
                        }
                        v
                    }};
                }
                macro_rules! step {
                    ($op:ident, $int:ident, $f:expr) => {{
                        let a = top!();
                        if let Value::Int(i) = a
                            && let Some(n) = (*i as i32).$int(1)
                        {
                            *i = n as i64;
                        } else {
                            let a = std::mem::take(a);
                            let v = ok!(self.increment(&a, $f));
                            *top!() = v;
                        }
                    }};
                }
                loop {
                    let op = ops[pc];
                    pc += 1;
                    match op {
                        Op::GetLoc2(a, b) => {
                            let v = stack[base + a as usize].clone();
                            stack.push(v);
                            let v = stack[base + b as usize].clone();
                            stack.push(v);
                        }
                        Op::GetLocField(a, i) => {
                            let ic = &code.ics[i as usize];
                            let o = &stack[base + a as usize];
                            let v = match Context::ic_get(o, ic) {
                                Some(v) => v,
                                None => ok!(self.get_field(o, ic)),
                            };
                            stack.push(v);
                        }
                        Op::GetThisField(i) => {
                            let ic = &code.ics[i as usize];
                            let v = match Context::ic_get(&frame.this, ic) {
                                Some(v) => v,
                                None => ok!(self.get_field(&frame.this, ic)),
                            };
                            stack.push(v);
                        }
                        Op::AddInt(i) => {
                            let a = top!();
                            if let Value::Int(x) = a {
                                let v = Value::from(*x + i as i64);
                                a.store(v);
                            } else {
                                let a = std::mem::take(a);
                                let v = ok!(self.add(&a, &Value::int(i)));
                                *top!() = v;
                            }
                        }
                        Op::SubInt(i) => {
                            let a = top!();
                            if let Value::Int(x) = a {
                                let v = Value::from(*x - i as i64);
                                a.store(v);
                            } else {
                                let a = std::mem::take(a);
                                let v = ok!(self.arith(Op::Sub, &a, &Value::int(i)));
                                *top!() = v;
                            }
                        }
                        Op::JumpNotLtInt(i, l) => {
                            let a = pop!();
                            let lt = match &a {
                                Value::Int(x) => {
                                    let r = *x < i as i64;
                                    std::mem::forget(a);
                                    r
                                }
                                _ => ok!(self.compare(&a, &Value::int(i as i32))) == Some(Ordering::Less),
                            };
                            if !lt {
                                pc = l as usize;
                            }
                        }
                        Op::JumpNotStrictEqInt(i, l) => {
                            let a = pop!();
                            let eq = match &a {
                                Value::Int(x) => {
                                    let r = *x == i as i64;
                                    std::mem::forget(a);
                                    r
                                }
                                a => a.strict_eq(&Value::int(i as i32)),
                            };
                            if !eq {
                                pc = l as usize;
                            }
                        }
                        Op::Undef => stack.push(Value::Undefined),
                        Op::Null => stack.push(Value::Null),
                        Op::True => stack.push(Value::TRUE),
                        Op::False => stack.push(Value::FALSE),
                        Op::Uninit => stack.push(Value::Uninit),
                        Op::Int(i) => stack.push(Value::int(i)),
                        Op::Const(i) => stack.push(code.consts[i as usize].clone()),
                        Op::This => stack.push(frame.this.clone()),

                        // ---------------------------------------- stack
                        Op::Drop => pop!().discard(),
                        Op::Dup => {
                            let v = top!().clone();
                            stack.push(v);
                        }
                        Op::Dup2 => {
                            let (a, b) = (top!(1).clone(), top!().clone());
                            stack.push(a);
                            stack.push(b);
                        }
                        Op::Dup3 => {
                            let n = stack.len() - 3;
                            stack.extend_from_within(n..);
                        }
                        Op::Pick(n) => {
                            let v = top!(n as usize).clone();
                            stack.push(v);
                        }
                        Op::Swap => {
                            let n = stack.len();
                            stack.swap(n - 1, n - 2);
                        }
                        Op::Nip => {
                            let v = pop!();
                            *top!() = v;
                        }
                        Op::Insert2 | Op::Insert3 | Op::Insert4 => {
                            let d = match op {
                                Op::Insert2 => 2,
                                Op::Insert3 => 3,
                                _ => 4,
                            };
                            let v = top!().clone();
                            stack.insert(stack.len() - d, v);
                        }
                        Op::Perm3 | Op::Perm4 | Op::Perm5 => {
                            // The second from the top goes under everything.
                            let d = match op {
                                Op::Perm3 => 3,
                                Op::Perm4 => 4,
                                _ => 5,
                            };
                            let n = stack.len();
                            stack[n - d..n - 1].rotate_right(1);
                        }

                        // ---------------------------------------- variables
                        Op::GetLoc(i) => {
                            let v = stack[base + i as usize].clone();
                            stack.push(v);
                        }
                        Op::GetLocCheck(i) => {
                            let v = checked!(stack[base + i as usize].clone());
                            stack.push(v);
                        }
                        Op::PutLoc(i) => {
                            let v = pop!();
                            stack[base + i as usize].store(v);
                        }
                        Op::PutLocCheck(i) => {
                            checked!(&stack[base + i as usize]);
                            let v = pop!();
                            stack[base + i as usize] = v;
                        }
                        Op::UninitLoc(i) => stack[base + i as usize] = Value::Uninit,
                        Op::GetCell(i) => stack.push(cells[i as usize].get()),
                        Op::GetCellCheck(i) => {
                            let v = checked!(cells[i as usize].get());
                            stack.push(v);
                        }
                        Op::PutCell(i) => cells[i as usize].set(pop!()),
                        Op::PutCellCheck(i) => {
                            checked!(cells[i as usize].get());
                            cells[i as usize].set(pop!());
                        }
                        Op::UninitCell(i) => {
                            let c = &mut cells[i as usize];
                            if Rc::strong_count(c) == 1 {
                                c.set(Value::Uninit);
                            } else {
                                *c = VarCell::new(Value::Uninit);
                            }
                        }
                        Op::CopyCell(i) => {
                            let c = &mut cells[i as usize];
                            if Rc::strong_count(c) > 1 {
                                *c = VarCell::new(c.get());
                            }
                        }
                        Op::GetUp(i) => stack.push(ups[i as usize].get()),
                        Op::GetUpCheck(i) => {
                            let v = checked!(ups[i as usize].get());
                            stack.push(v);
                        }
                        Op::PutUp(i) | Op::InitUp(i) => ups[i as usize].set(pop!()),
                        Op::PutUpCheck(i) => {
                            checked!(ups[i as usize].get());
                            ups[i as usize].set(pop!());
                        }
                        Op::ParamToCell(p, c) => {
                            cells[c as usize].set(std::mem::take(&mut stack[base + p as usize]));
                        }
                        Op::ThrowConst(_) => throw!(type_error, "Assignment to constant variable."),
                        Op::CheckThisUninit => {
                            if !pop!().is_uninit() {
                                throw!(reference_error, "Super constructor may only be called once");
                            }
                        }
                        Op::CheckThis => {
                            if top!().is_uninit() {
                                throw!(
                                    reference_error,
                                    "Must call super constructor in derived class before accessing 'this' or returning from derived constructor"
                                );
                            }
                        }
                        Op::GetGlobal(i) => {
                            let v = ok!(self.get_global(&code.ics[i as usize], true));
                            stack.push(v);
                        }
                        Op::GetGlobalOrUndef(i) => {
                            let v = ok!(self.get_global(&code.ics[i as usize], false));
                            stack.push(v);
                        }
                        Op::PutGlobal(i) => {
                            let v = pop!();
                            ok!(self.put_global(&code.ics[i as usize], v, code.strict));
                        }
                        Op::InitGlobalLex(i) => {
                            let v = pop!();
                            self.init_global_lexical(&code.ics[i as usize].atom, v);
                        }
                        Op::DefineGlobalFunc(a) => {
                            let v = pop!();
                            ok!(self.define_global_function(&code.atoms[a as usize], v, code.globals.deletable));
                        }
                        Op::DeleteName(a) => {
                            let r = ok!(self.delete_global(&code.atoms[a as usize]));
                            stack.push(Value::bool(r));
                        }

                        // ---------------------------------------- dynamic scopes
                        Op::WithGet { atom, jump } | Op::VarGet { atom, jump } => {
                            let o = pop!();
                            let is_with = matches!(op, Op::WithGet { .. });
                            if let Some(v) = ok!(self.with_get(&o, &code.atoms[atom as usize], is_with, code.strict)) {
                                stack.push(v);
                                pc = jump as usize;
                            }
                        }
                        Op::WithCall { atom, jump } | Op::VarCall { atom, jump } => {
                            let o = pop!();
                            let is_with = matches!(op, Op::WithCall { .. });
                            if let Some(v) = ok!(self.with_get(&o, &code.atoms[atom as usize], is_with, code.strict)) {
                                stack.push(if is_with { o } else { Value::Undefined });
                                stack.push(v);
                                pc = jump as usize;
                            }
                        }
                        Op::WithRef { atom, jump } | Op::VarRef { atom, jump } => {
                            let is_with = matches!(op, Op::WithRef { .. });
                            let o = pop!();
                            if ok!(self.with_has(&o, &code.atoms[atom as usize], is_with)) {
                                stack.push(o);
                                pc = jump as usize;
                            }
                        }
                        Op::PutRef { atom, jump } => {
                            let v = pop!();
                            let o = pop!();
                            if o.is_undefined() {
                                stack.push(v);
                            } else {
                                ok!(self.with_put(&o, &code.atoms[atom as usize], v, code.strict));
                                pc = jump as usize;
                            }
                        }
                        Op::GetRef { atom, jump } => {
                            if let Value::Object(o) = top!() {
                                let o = o.clone();
                                let v = ok!(self.with_value(&o, &code.atoms[atom as usize], code.strict));
                                stack.push(v);
                                pc = jump as usize;
                            }
                        }
                        Op::WithDelete { atom, jump } | Op::VarDelete { atom, jump } => {
                            let is_with = matches!(op, Op::WithDelete { .. });
                            let o = pop!();
                            let a = &code.atoms[atom as usize];
                            if ok!(self.with_has(&o, a, is_with))
                                && let Value::Object(o) = &o
                            {
                                let r = ok!(self.delete(o, a));
                                stack.push(Value::bool(r));
                                pc = jump as usize;
                            }
                        }
                        Op::NewVarObject => stack.push(self.new_object_with_proto(None).into()),
                        Op::DefineVar(a) => {
                            let v = pop!();
                            if let Value::Object(o) = pop!() {
                                let key = crate::PropKey::Atom(code.atoms[a as usize].clone());
                                if !v.is_uninit() {
                                    o.raw_put(&key, Slot::Value(v), ALL);
                                } else if o.raw_get(&key).is_none() {
                                    o.raw_put(&key, Slot::Value(Value::Undefined), ALL);
                                }
                            }
                        }

                        // ---------------------------------------- properties
                        Op::GetField(i) => {
                            let ic = &code.ics[i as usize];
                            let v = match Context::ic_get(top!(), ic) {
                                Some(v) => v,
                                None => {
                                    let o = std::mem::take(top!());
                                    ok!(self.get_field(&o, ic))
                                }
                            };
                            *top!() = v;
                        }
                        Op::GetField2(i) => {
                            let ic = &code.ics[i as usize];
                            let v = match Context::ic_get(top!(), ic) {
                                Some(v) => v,
                                None => ok!(self.get_field(top!(), ic)),
                            };
                            stack.push(v);
                        }
                        Op::PutField(i) => {
                            let v = pop!();
                            let o = pop!();
                            let ic = &code.ics[i as usize];
                            if let Some(v) = Context::ic_put(&o, ic, v) {
                                ok!(self.put_field(&o, ic, v, code.strict));
                            }
                        }
                        Op::GetLength => {
                            let o = pop!();
                            let v = match &o {
                                Value::String(s) => Value::from(s.len()),
                                Value::Object(a) if a.is_array() => Value::from(a.array_len().unwrap_or(0)),
                                _ => ok!(self.get_v(&o, K::length)),
                            };
                            stack.push(v);
                        }
                        Op::GetIndex => {
                            let k = pop!();
                            let o = std::mem::take(top!());
                            let v = ok!(self.get_index(&o, &k));
                            *top!() = v;
                        }
                        Op::GetIndex2 => {
                            let k = pop!();
                            let v = ok!(self.get_index(top!(), &k));
                            stack.push(v);
                        }
                        Op::GetIndex3 => {
                            let v = ok!(self.get_index(&stack[stack.len() - 2], &stack[stack.len() - 1]));
                            stack.push(v);
                        }
                        Op::PutIndex => {
                            let v = pop!();
                            let k = pop!();
                            let o = pop!();
                            ok!(self.put_index(&o, &k, v, code.strict));
                        }
                        Op::DeleteField(i) => {
                            let o = pop!();
                            let key = crate::PropKey::Atom(code.ics[i as usize].atom.clone());
                            let r = ok!(self.delete_value(&o, Ok(key), code.strict));
                            stack.push(r);
                        }
                        Op::DeleteIndex => {
                            let k = pop!();
                            let o = pop!();
                            let r = ok!(self.delete_value(&o, Err(k), code.strict));
                            stack.push(r);
                        }
                        Op::ToKey | Op::ToKey2 => {
                            if op == Op::ToKey2 && top!(1).is_nullish() {
                                let msg = format!("Cannot read properties of {:?}", top!(1));
                                throw!(type_error, &msg);
                            }
                            if !matches!(top!(), Value::Int(0..) | Value::String(_) | Value::Symbol(_)) {
                                let v = pop!();
                                let k = ok!(self.to_key(&v)).to_value();
                                stack.push(k);
                            }
                        }
                        Op::SuperBase => {
                            let i = stack.len() - 2;
                            let base = match &stack[i] {
                                Value::Object(h) => ok!(self.get_proto(h)),
                                _ => None,
                            };
                            stack[i] = base.map_or(Value::Null, Value::Object);
                        }
                        Op::SuperGet => {
                            let (key, base, this) = (pop!(), pop!(), pop!());
                            let v = ok!(self.super_get(&this, &base, &key));
                            stack.push(v);
                        }
                        Op::SuperPut => {
                            let (v, key, base, this) = (pop!(), pop!(), pop!(), pop!());
                            ok!(self.super_put(&this, &base, &key, v, code.strict));
                        }
                        Op::GetPrivate => {
                            let name = pop!();
                            let o = pop!();
                            let v = ok!(self.get_private(&o, &name));
                            stack.push(v);
                        }
                        Op::GetPrivate2 => {
                            let name = pop!();
                            let v = ok!(self.get_private(top!(), &name));
                            stack.push(v);
                        }
                        Op::PutPrivate => {
                            let (v, name, o) = (pop!(), pop!(), pop!());
                            ok!(self.put_private(&o, &name, v));
                        }
                        Op::DefinePrivate => {
                            let (v, name) = (pop!(), pop!());
                            ok!(self.define_private(top!(), &name, v));
                        }
                        Op::DefinePrivateMethod(kind) => {
                            let (f, name) = (pop!(), pop!());
                            ok!(self.define_private_method(top!(), &name, f, kind));
                        }
                        Op::HasPrivate => {
                            let (name, o) = (pop!(), pop!());
                            let r = ok!(self.has_private(&o, &name));
                            stack.push(Value::bool(r));
                        }
                        Op::NewPrivateName(a) => {
                            let a = crate::Atom::new_private(code.atoms[a as usize].as_str());
                            stack.push(Value::Symbol(a));
                        }

                        // ---------------------------------------- literals
                        Op::NewObject => stack.push(self.new_object().into()),
                        Op::NewObjectLit(i) => {
                            let lit = &code.literals[i as usize];
                            let shape = lit.shape.get_or_init(|| {
                                let mut s = Shape::root();
                                lit.names.iter().for_each(|a| Shape::add(&mut s, a, ALL));
                                s
                            });
                            let at = stack.len() - lit.names.len();
                            let slots = stack.drain(at..).map(Slot::Value).collect();
                            let proto = self.intr(I::ObjectP);
                            let o = Object::with_layout(Kind::Ordinary, Some(proto), shape.clone(), slots, Vec::new());
                            stack.push(o.into());
                        }
                        Op::NewArray(n) => {
                            let at = stack.len() - n as usize;
                            let v = stack.drain(at..).collect();
                            stack.push(self.new_array(v).into());
                        }
                        Op::ArrayPush => {
                            let v = pop!();
                            array_push(top!(), v);
                        }
                        Op::ArrayHole => {
                            if let Value::Object(o) = top!()
                                && let Kind::Array(l) = o.kind()
                            {
                                l.len.set(l.len.get() + 1);
                            }
                        }
                        Op::ArraySpread => {
                            let v = pop!();
                            let items = ok!(self.iterate_to_vec(&v));
                            let a = top!();
                            items.into_iter().for_each(|v| array_push(a, v));
                        }
                        Op::CopyData => {
                            let src = pop!();
                            if let Value::Object(t) = top!() {
                                let t = t.clone();
                                ok!(self.copy_data(&t, &src, &[]));
                            }
                        }
                        Op::CopyRest(n) => {
                            let keys = stack.split_off(stack.len() - n as usize);
                            let t = self.new_object();
                            ok!(self.copy_data(&t, top!(), &keys));
                            stack.push(t.into());
                        }
                        Op::DefineField(a) => {
                            let v = pop!();
                            if let Value::Object(o) = top!() {
                                let key = crate::PropKey::Atom(code.atoms[a as usize].clone());
                                o.raw_put(&key, Slot::Value(v), ALL);
                            }
                        }
                        Op::DefineIndex => {
                            let (v, k) = (pop!(), pop!());
                            if let Value::Object(o) = top!() {
                                let o = o.clone();
                                let key = ok!(self.to_key(&k));
                                ok!(self.create_data_or_throw(&o, key, v));
                            }
                        }
                        Op::DefineMethod { kind, enumerable } => {
                            let (f, k) = (pop!(), pop!());
                            ok!(self.define_method(top!(), &k, &f, kind, enumerable));
                        }
                        Op::SetProto => {
                            let v = pop!();
                            if let Value::Object(o) = top!() {
                                match v {
                                    Value::Object(p) => o.set_raw_proto(Some(p)),
                                    Value::Null => o.set_raw_proto(None),
                                    _ => {}
                                }
                            }
                        }
                        Op::SetHome => {
                            if let (Value::Object(h), Value::Object(f)) = (top!(1).clone(), &*top!())
                                && let Kind::Function(c) = f.kind()
                            {
                                *c.home.borrow_mut() = Some(h);
                            }
                        }
                        Op::SetNameComputed(_) => {
                            let k = ok!(self.to_key(&stack[stack.len() - 2]));
                            if let Value::Object(f) = top!() {
                                self.name_function(f, fn_name(&k, ""));
                            }
                        }
                        Op::Closure(i) => {
                            let child = &code.children[i as usize];
                            let captured = child
                                .captures
                                .iter()
                                .map(|c| match *c {
                                    Capture::Local(i) => cells[i as usize].clone(),
                                    Capture::Up(i) => ups[i as usize].clone(),
                                })
                                .collect();
                            // Arrows never look at this: they capture the outer home object.
                            let f = self.make_closure(child, captured, None);
                            stack.push(f.into());
                        }
                        Op::DefineClass => {
                            let ctor = pop!();
                            let heritage = pop!();
                            let proto = ok!(self.define_class(&heritage, &ctor));
                            stack.push(ctor);
                            stack.push(proto.into());
                        }
                        Op::SetFields => {
                            let f = pop!();
                            if let (Value::Object(ctor), Value::Object(f)) = (&*top!(1), f)
                                && let Kind::Function(c) = ctor.kind()
                            {
                                *c.fields.borrow_mut() = Some(f);
                            }
                        }
                        Op::RunFields => {
                            let f = pop!();
                            if let (Value::Object(o), Value::Object(f)) = (&*top!(), &f)
                                && let Kind::Function(c) = f.kind()
                            {
                                let o = o.clone();
                                ok!(self.run_fields(&o, c));
                            }
                        }
                        Op::Regexp(i) => {
                            let v = ok!(self.regexp_literal(&code.regexes[i as usize]));
                            stack.push(v.into());
                        }
                        Op::TemplateObject(i) => {
                            stack.push(self.template_object(&code.templates[i as usize]).into());
                        }

                        // ---------------------------------------- calls
                        Op::Call(n) => {
                            let at = stack.len() - n as usize - 2;
                            let v = ok!(self.call_stack(stack, at));
                            stack.push(v);
                        }
                        Op::CallSpread => {
                            let (args, f, this) = (pop!(), pop!(), pop!());
                            let args = spread_args(&args);
                            let v = ok!(self.call(&f, &this, &args));
                            stack.push(v);
                        }
                        Op::New(n) => {
                            let at = stack.len() - n as usize - 1;
                            let f = stack[at].clone();
                            let v = match &f {
                                Value::Object(o) if let Kind::Function(c) = o.kind() && c.code.is_ctor => {
                                    ok!(self.construct_closure(o, c, stack, at + 1, o))
                                }
                                _ => ok!(self.construct_value(&f, &stack[at + 1..], None)),
                            };
                            stack.truncate(at);
                            stack.push(v);
                        }
                        Op::NewSpread => {
                            let (args, f) = (pop!(), pop!());
                            let args = spread_args(&args);
                            let v = ok!(self.construct_value(&f, &args, None));
                            stack.push(v);
                        }
                        Op::SuperCtor => {
                            let f = pop!();
                            let p = match &f {
                                Value::Object(f) => ok!(self.get_proto(f)),
                                _ => None,
                            };
                            stack.push(p.map_or(Value::Null, Value::Object));
                        }
                        Op::SuperCall(n) => {
                            let at = stack.len() - n as usize - 2;
                            let nt = stack[at + 1].as_object().cloned();
                            let v = ok!(self.super_call(&stack[at], &stack[at + 2..], nt.as_ref()));
                            stack.truncate(at);
                            stack.push(v);
                        }
                        Op::SuperCallSpread => {
                            let (args, nt, p) = (pop!(), pop!(), pop!());
                            let args = spread_args(&args);
                            let v = ok!(self.super_call(&p, &args, nt.as_object()));
                            stack.push(v);
                        }
                        Op::Eval { argc, scope } => {
                            let at = stack.len() - argc as usize - 2;
                            let v = if self.is_eval(&stack[at + 1]) {
                                let arg = if argc > 0 { stack[at + 2].clone() } else { Value::Undefined };
                                stack.truncate(at);
                                ok!(self.direct_eval(&arg, code, scope, cells, ups))
                            } else {
                                ok!(self.call_stack(stack, at))
                            };
                            stack.push(v);
                        }
                        Op::EvalSpread(scope) => {
                            let (args, f, this) = (pop!(), pop!(), pop!());
                            let args = spread_args(&args);
                            let v = if self.is_eval(&f) {
                                let arg = args.first().cloned().unwrap_or_default();
                                ok!(self.direct_eval(&arg, code, scope, cells, ups))
                            } else {
                                ok!(self.call(&f, &this, &args))
                            };
                            stack.push(v);
                        }
                        Op::ImportCall => {
                            let (options, spec) = (pop!(), pop!());
                            let v = self.import_call(&spec, &options, &code.source.name);
                            if self.is_terminated() {
                                fail!(Value::Undefined);
                            }
                            stack.push(v);
                        }
                        Op::ImportMeta => {
                            let v = ok!(self.import_meta(&code.source.name));
                            stack.push(v);
                        }

                        // ---------------------------------------- operators
                        Op::Add => {
                            let b = pop!();
                            let a = top!();
                            match (&*a, &b) {
                                (Value::Int(x), Value::Int(y)) => {
                                    let v = Value::from(x + y);
                                    a.store(v);
                                    std::mem::forget(b);
                                }
                                (Value::String(x), Value::String(y)) => {
                                    if x.len() + y.len() > MAX_STRING {
                                        throw!(range_error, "Invalid string length");
                                    }
                                    *a = Value::String(x.concat(y));
                                }
                                _ => {
                                    if let Some((x, y)) = two(a, &b) {
                                        *a = Value::num(x + y);
                                    } else {
                                        let a = std::mem::take(a);
                                        let v = ok!(self.add(&a, &b));
                                        *top!() = v;
                                    }
                                }
                            }
                        }
                        Op::Sub => arith!(|x: i32, y| x.checked_sub(y), |x, y| x - y, op),
                        Op::Mul => arith!(
                            |x: i32, y: i32| x.checked_mul(y).filter(|r| *r != 0 || (x >= 0 && y >= 0)),
                            |x, y| x * y,
                            op
                        ),
                        Op::Div => arith!(
                            |x: i32, y: i32| if y > 0 && x > 0 && x % y == 0 { Some(x / y) } else { None },
                            |x, y| x / y,
                            op
                        ),
                        Op::Mod => arith!(
                            |x: i32, y: i32| if x >= 0 && y > 0 { Some(x % y) } else { None },
                            |x: f64, y: f64| x % y,
                            op
                        ),
                        Op::Exp => arith!(|_, _| None::<i32>, crate::builtins::pow, op),
                        Op::Shl => bits!(|x: i32, y: i32| Value::int(x.wrapping_shl(y as u32)), op),
                        Op::Shr => bits!(|x: i32, y: i32| Value::int(x.wrapping_shr(y as u32)), op),
                        Op::UShr => bits!(|x: i32, y: i32| Value::from((x as u32).wrapping_shr(y as u32)), op),
                        Op::BitAnd => bits!(|x: i32, y: i32| Value::int(x & y), op),
                        Op::BitOr => bits!(|x: i32, y: i32| Value::int(x | y), op),
                        Op::BitXor => bits!(|x: i32, y: i32| Value::int(x ^ y), op),
                        Op::Lt => {
                            let r = compare!(<, Ordering::Less);
                            stack.push(Value::bool(r));
                        }
                        Op::Le => {
                            let r = compare!(<=, Ordering::Less | Ordering::Equal);
                            stack.push(Value::bool(r));
                        }
                        Op::Gt => {
                            let r = compare!(>, Ordering::Greater);
                            stack.push(Value::bool(r));
                        }
                        Op::Ge => {
                            let r = compare!(>=, Ordering::Greater | Ordering::Equal);
                            stack.push(Value::bool(r));
                        }
                        Op::Eq | Op::Ne => {
                            let (b, a) = (pop!(), pop!());
                            let r = ok!(self.loose_eq(&a, &b));
                            stack.push(Value::bool(r == (op == Op::Eq)));
                        }
                        Op::StrictEq => {
                            let (b, a) = (pop!(), pop!());
                            stack.push(Value::bool(a.strict_eq(&b)));
                        }
                        Op::StrictNe => {
                            let (b, a) = (pop!(), pop!());
                            stack.push(Value::bool(!a.strict_eq(&b)));
                        }
                        Op::In => {
                            let (o, k) = (pop!(), pop!());
                            let Value::Object(o) = &o else {
                                let msg = format!("Cannot use 'in' operator to search for a key in {o:?}");
                                throw!(type_error, &msg);
                            };
                            let key = ok!(self.to_key(&k));
                            let r = ok!(self.has_property(o, key));
                            stack.push(Value::bool(r));
                        }
                        Op::InstanceOf => {
                            let (c, v) = (pop!(), pop!());
                            let r = ok!(self.instance_of(&v, &c));
                            stack.push(Value::bool(r));
                        }
                        Op::Neg => {
                            let a = pop!();
                            let v = match &a {
                                Value::Int(i) if *i != 0 && *i != i32::MIN as i64 => Value::Int(-i),
                                Value::Int(i) => Value::num(-(*i as f64)),
                                Value::Float(f) => Value::num(-f.get()),
                                a => match ok!(self.to_numeric(a)) {
                                    Value::BigInt(b) => Value::bigint(-&*b),
                                    n => Value::num(-n.as_f64().unwrap_or(f64::NAN)),
                                },
                            };
                            stack.push(v);
                        }
                        Op::Plus => {
                            if !top!().is_number() {
                                let a = pop!();
                                let n = ok!(self.to_number(&a));
                                stack.push(Value::num(n));
                            }
                        }
                        Op::Not => {
                            let a = top!();
                            *a = Value::bool(!a.truthy());
                        }
                        Op::BitNot => {
                            let a = pop!();
                            let v = match &a {
                                Value::Int(i) => Value::Int(!i),
                                a => match ok!(self.to_numeric(a)) {
                                    Value::BigInt(b) => Value::bigint(!&*b),
                                    n => Value::int(!ok!(self.to_i32(&n))),
                                },
                            };
                            stack.push(v);
                        }
                        Op::TypeOf => {
                            let k = match top!().type_of() {
                                "undefined" => K::undefined,
                                "object" => K::object,
                                "boolean" => K::boolean,
                                "number" => K::number,
                                "string" => K::string,
                                "symbol" => K::symbol,
                                "bigint" => K::bigint,
                                _ => K::function,
                            };
                            *top!() = Value::String(self.atom(k).as_str().clone());
                        }
                        Op::Inc => step!(Inc, checked_add, 1),
                        Op::Dec => step!(Dec, checked_sub, -1),
                        Op::PostInc | Op::PostDec => {
                            let d = if op == Op::PostInc { 1 } else { -1 };
                            if !matches!(top!(), Value::Int(_) | Value::Float(_) | Value::BigInt(_)) {
                                let a = pop!();
                                let v = ok!(self.to_numeric(&a));
                                stack.push(v);
                            }
                            let v = ok!(self.increment(top!(), d));
                            stack.push(v);
                        }
                        Op::ToStr => {
                            if !top!().is_string() {
                                let a = pop!();
                                let s = ok!(self.to_string(&a));
                                stack.push(Value::String(s));
                            }
                        }
                        Op::IncLoc(i) | Op::DecLoc(i) => {
                            let d = if matches!(op, Op::IncLoc(_)) { 1 } else { -1 };
                            let a = &mut stack[base + i as usize];
                            if let Value::Int(n) = a
                                && let Some(r) = (*n as i32).checked_add(d)
                            {
                                *n = r as i64;
                            } else {
                                let a = a.clone();
                                stack[base + i as usize] = ok!(self.increment(&a, d));
                            }
                        }

                        // ---------------------------------------- control flow
                        Op::Jump(l) => pc = l as usize,
                        Op::Loop(l) => {
                            ok!(self.count_interrupt());
                            pc = l as usize;
                        }
                        Op::JumpIf(l) => {
                            let v = pop!();
                            let t = v.truthy();
                            v.discard();
                            if t {
                                pc = l as usize;
                            }
                        }
                        Op::JumpIfNot(l) => {
                            let v = pop!();
                            let t = v.truthy();
                            v.discard();
                            if !t {
                                pc = l as usize;
                            }
                        }
                        Op::JumpNotLt(l) => {
                            if !compare!(<, Ordering::Less) {
                                pc = l as usize;
                            }
                        }
                        Op::JumpNotLe(l) => {
                            if !compare!(<=, Ordering::Less | Ordering::Equal) {
                                pc = l as usize;
                            }
                        }
                        Op::JumpNotGt(l) => {
                            if !compare!(>, Ordering::Greater) {
                                pc = l as usize;
                            }
                        }
                        Op::JumpNotGe(l) => {
                            if !compare!(>=, Ordering::Greater | Ordering::Equal) {
                                pc = l as usize;
                            }
                        }
                        Op::JumpNotStrictEq(l) => {
                            if !pop!().strict_eq(&pop!()) {
                                pc = l as usize;
                            }
                        }
                        Op::JumpNotStrictNe(l) => {
                            if pop!().strict_eq(&pop!()) {
                                pc = l as usize;
                            }
                        }
                        Op::JumpIfKeep(l) => {
                            if top!().truthy() {
                                pc = l as usize;
                            } else {
                                stack.pop();
                            }
                        }
                        Op::JumpIfNotKeep(l) => {
                            if !top!().truthy() {
                                pc = l as usize;
                            } else {
                                stack.pop();
                            }
                        }
                        Op::JumpIfNotNullishKeep(l) => {
                            if !top!().is_nullish() {
                                pc = l as usize;
                            } else {
                                stack.pop();
                            }
                        }
                        Op::JumpIfDefinedKeep(l) => {
                            if !top!().is_undefined() {
                                pc = l as usize;
                            } else {
                                stack.pop();
                            }
                        }
                        Op::OptJump { drop, jump } => {
                            if top!().is_nullish() {
                                stack.truncate(stack.len() - 1 - drop as usize);
                                stack.push(Value::Undefined);
                                pc = jump as usize;
                            }
                        }
                        Op::Return => {
                            frame.pc = pc as u32;
                            return Ok(Exit::Return(pop!()));
                        }
                        Op::ReturnUndef => {
                            frame.pc = pc as u32;
                            return Ok(Exit::Return(Value::Undefined));
                        }
                        Op::CtorResult => {
                            let (this, v) = (pop!(), pop!());
                            // `construct_closure` rejects what is not an object, in the caller's realm.
                            stack.push(if v.is_undefined() { this } else { v });
                        }
                        Op::Throw => {
                            let e = pop!();
                            fail!(e);
                        }
                        Op::ThrowRef(m) => {
                            let msg = code.consts[m as usize].as_str().map(|s| s.to_string()).unwrap_or_default();
                            throw!(reference_error, &msg);
                        }
                        Op::ToObjectOp => {
                            let v = pop!();
                            let o = ok!(self.to_object(&v));
                            stack.push(o.into());
                        }
                        Op::PushHandler { target, under } => handlers.push((target, stack.len() as u32 - under as u32)),
                        Op::PopHandler => drop(handlers.pop()),
                        Op::Unwind => {
                            if let Some((_, depth)) = handlers.pop() {
                                stack.truncate(depth as usize);
                            }
                        }
                        Op::Gosub(l) => {
                            stack.push(Value::int(pc as i32));
                            pc = l as usize;
                        }
                        Op::Ret => {
                            if let Value::Int(p) = pop!() {
                                pc = p as usize;
                            }
                        }
                        Op::CheckNotNullish => {
                            if top!().is_nullish() {
                                let msg = format!("Cannot destructure '{:?}' as it is {0:?}.", top!());
                                throw!(type_error, &msg);
                            }
                        }

                        // ---------------------------------------- iteration
                        Op::ForInStart => {
                            let v = pop!();
                            let e = ok!(self.for_in_start(&v));
                            stack.push(e.into());
                        }
                        Op::ForInNext(l) => {
                            let e = top!().clone();
                            match ok!(self.for_in_next(&e)) {
                                Some(k) => stack.push(k),
                                None => pc = l as usize,
                            }
                        }
                        Op::IterStart => {
                            let v = pop!();
                            let it = ok!(self.get_iterator(&v));
                            frame.delegate = Resume::Next;
                            stack.push(it.iter.into());
                            stack.push(it.next);
                        }
                        Op::AsyncIterStart => {
                            let v = pop!();
                            let it = ok!(self.get_async_iterator(&v));
                            frame.delegate = Resume::Next;
                            stack.push(it.iter.into());
                            stack.push(it.next);
                        }
                        Op::ForOfNext(l) => {
                            let n = stack.len();
                            let r = match &stack[n - 2] {
                                Value::Object(it) => self.iter_step_raw(it, &stack[n - 1]),
                                _ => Ok(None),
                            };
                            match r {
                                Ok(Some(v)) => stack.push(v),
                                Ok(None) => {
                                    stack[n - 2] = Value::Undefined;
                                    pc = l as usize;
                                }
                                // An iterator that failed is not closed.
                                Err(e) => {
                                    stack[n - 2] = Value::Undefined;
                                    fail!(e);
                                }
                            }
                        }
                        Op::IterCallNext => {
                            let n = stack.len();
                            let v = ok!(self.call(&stack[n - 1], &stack[n - 2], &[]));
                            stack.push(v);
                        }
                        Op::IterUnwrap(l) | Op::DelegateCheck(l) => {
                            let r = pop!();
                            let Value::Object(o) = &r else {
                                throw!(type_error, "Iterator result is not an object");
                            };
                            let done = ok!(self.get(o, K::done)).truthy();
                            let unwrap = matches!(op, Op::IterUnwrap(_));
                            if done {
                                pc = l as usize;
                            }
                            if done != unwrap {
                                let v = ok!(self.get(o, K::value));
                                stack.push(v);
                            } else if !done {
                                stack.push(r);
                            }
                        }
                        Op::IterStep(d) => {
                            let at = stack.len() - 2 - d as usize;
                            let r = match &stack[at] {
                                Value::Object(it) => self.iter_step_raw(it, &stack[at + 1]),
                                _ => Ok(None),
                            };
                            if !matches!(r, Ok(Some(_))) {
                                stack[at] = Value::Undefined;
                            }
                            let v = ok!(r).unwrap_or_default();
                            stack.push(v);
                        }
                        Op::IterRest(d) => {
                            let at = stack.len() - 2 - d as usize;
                            let mut out = Vec::new();
                            let mut r = Ok(());
                            while let Value::Object(it) = &stack[at] {
                                match self.iter_step_raw(it, &stack[at + 1]) {
                                    Ok(Some(v)) => out.push(v),
                                    Ok(None) => break,
                                    Err(e) => {
                                        r = Err(e);
                                        break;
                                    }
                                }
                            }
                            stack[at] = Value::Undefined;
                            ok!(r);
                            stack.push(self.new_array(out).into());
                        }
                        Op::IterClose => {
                            stack.pop();
                            if let Value::Object(it) = pop!() {
                                ok!(self.iter_close(&it));
                            }
                        }
                        Op::IterCloseThrow => {
                            let e = pop!();
                            stack.pop();
                            if let Value::Object(it) = pop!() {
                                self.iter_close_silent(&it);
                            }
                            fail!(e);
                        }
                        Op::AsyncIterClose => {
                            stack.pop();
                            let it = pop!();
                            let v = match ok!(self.get_method(&it, K::r#return)) {
                                Some(f) => ok!(self.call(&f.into(), &it, &[])),
                                None => Value::Uninit,
                            };
                            stack.push(v);
                        }
                        Op::AsyncIterCloseCheck => {
                            let v = pop!();
                            if !v.is_object() && !v.is_uninit() {
                                throw!(type_error, "Iterator return method returned a non-object");
                            }
                        }

                        // ---------------------------------------- resource management
                        Op::NewDisposeScope => stack.push(new_dispose_scope().into()),
                        Op::AddResource(is_async) => {
                            let scope = pop!();
                            ok!(self.add_resource(&scope, top!(), is_async));
                        }
                        Op::DisposeNext(l) => {
                            let scope = pop!();
                            match ok!(self.dispose_next(&scope)) {
                                Some(v) => stack.push(v),
                                None => pc = l as usize,
                            }
                        }
                        Op::DisposeError => {
                            let (scope, e) = (pop!(), pop!());
                            self.dispose_error(&scope, e);
                        }

                        // ---------------------------------------- suspension
                        Op::InitialYield | Op::ModuleBody => {
                            frame.pc = pc as u32;
                            return Ok(Exit::Yield(Value::Undefined));
                        }
                        Op::Yield(_) => {
                            frame.pc = pc as u32;
                            return Ok(Exit::Yield(pop!()));
                        }
                        Op::Await => {
                            if !top!().is_uninit() {
                                frame.pc = pc as u32;
                                return Ok(Exit::Await(pop!()));
                            }
                        }
                        Op::DelegateCall { jump, .. } => {
                            let v = pop!();
                            let n = stack.len();
                            let (it, next) = (stack[n - 2].clone(), stack[n - 1].clone());
                            match ok!(self.delegate_call(&it, &next, frame.delegate, &v)) {
                                Some(r) => stack.push(r),
                                None => {
                                    stack.push(v);
                                    pc = jump as usize;
                                }
                            }
                        }
                        Op::DelegateYield => {
                            let r = pop!();
                            frame.pc = pc as u32;
                            if !code.is_async {
                                return Ok(Exit::YieldRaw(r));
                            }
                            if let Value::Object(r) = &r {
                                let v = ok!(self.get(r, K::value));
                                return Ok(Exit::YieldRaw(v));
                            }
                        }
                        Op::ResumedByReturn => stack.push(Value::bool(frame.delegate == Resume::Return)),

                        // ---------------------------------------- prologue
                        Op::Arguments => {
                            let o = self.new_arguments(&frame.args, None, func);
                            stack.push(o.into());
                        }
                        Op::MappedArguments => {
                            let map = code.mapped.iter().take(frame.args.len());
                            let map = map.map(|c| c.map(|c| cells[c as usize].clone())).collect();
                            let o = self.new_arguments(&frame.args, Some(map), func);
                            stack.push(o.into());
                        }
                        Op::Rest(i) => {
                            let rest = frame.args.get(i as usize..).unwrap_or(&[]).to_vec();
                            stack.push(self.new_array(rest).into());
                        }
                        Op::PushNewTarget => stack.push(frame.new_target.clone()),
                        Op::PushFunc => stack.push(func.into()),
                        Op::PushHome => stack.push(closure.home.borrow().clone().into()),

                        // Replaced by `Compiler::finish`.
                        Op::GetBind(_)
                        | Op::GetBindCheck(_)
                        | Op::PutBind(_)
                        | Op::PutBindCheck(_)
                        | Op::InitBind(_)
                        | Op::UninitBind(_)
                        | Op::CopyBind(_)
                        | Op::IncBind(_)
                        | Op::DecBind(_) => throw!(type_error, "unresolved variable access"),
                    }
                }
            };
            if self.terminated {
                return Err(err);
            }
            let Some((target, depth)) = handlers.pop() else { return Err(err) };
            stack.truncate(depth as usize);
            stack.push(err);
            pc = target as usize;
        }
    }
}

pub(crate) const MAX_STRING: usize = (1 << 30) - 1;

/// Appends to an array literal under construction.
fn array_push(a: &Value, v: Value) {
    if let Value::Object(o) = a
        && let Kind::Array(l) = o.kind()
    {
        o.raw_put(&crate::PropKey::Index(l.len.get()), Slot::Value(v), ALL);
    }
}
/// Arguments collected in an array literal.
fn spread_args(a: &Value) -> Vec<Value> {
    a.as_object().and_then(|o| o.with_dense(|v| v.to_vec())).unwrap_or_default()
}

