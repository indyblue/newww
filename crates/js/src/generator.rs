//! Generator objects, async functions and async generators.

use crate::context::*;
use crate::heap::Tracer;
use crate::interp::{Exit, Frame, Resume};
use crate::object::*;
use crate::value::{JsResult, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum GenState {
    SuspendedStart,
    SuspendedYield,
    Running,
    /// Async generators: completed but still awaiting the value of a `return` request.
    AwaitingReturn,
    Completed,
}

pub(crate) struct Request {
    mode: Resume,
    value: Value,
    /// Promise and its resolving functions.
    promise: Object,
}

/// A suspended activation: a generator, async generator, or a running async function.
pub struct GeneratorData {
    pub(crate) func: Object,
    pub(crate) state: Cell<GenState>,
    pub(crate) frame: RefCell<Option<Box<Frame>>>,
    /// Async generator requests, oldest first.
    queue: RefCell<VecDeque<Request>>,
    /// Async function result.
    promise: Option<Object>,
}

impl GeneratorData {
    pub(crate) fn new(func: Object, frame: Box<Frame>, promise: Option<Object>) -> GeneratorData {
        GeneratorData {
            func,
            state: Cell::new(GenState::SuspendedStart),
            frame: RefCell::new(Some(frame)),
            queue: RefCell::default(),
            promise,
        }
    }
    pub(crate) fn trace(&self, t: &mut Tracer) {
        t.object(&self.func);
        self.frame.borrow().iter().for_each(|f| f.trace(t));
        for r in self.queue.borrow().iter() {
            t.value(&r.value);
            t.object(&r.promise);
        }
        self.promise.iter().for_each(|p| t.object(p));
    }
    pub(crate) fn clear(&self) {
        drop(self.frame.take());
        drop(self.queue.take());
    }
}

fn data(o: &Object) -> &GeneratorData {
    match o.kind() {
        Kind::Generator(g) => g,
        _ => unreachable!("not a generator"),
    }
}

impl Context {
    fn run_generator(&mut self, g: &GeneratorData, mode: Resume, v: Value) -> JsResult<Exit> {
        let frame = g.frame.borrow_mut().take();
        let Some(mut frame) = frame else { return Err(self.type_error("Generator is already running")) };
        let start = g.state.replace(GenState::Running) == GenState::SuspendedStart;
        let r = self.resume_frame(&g.func, &mut frame, mode, v, start);
        match &r {
            Ok(Exit::Return(_)) | Err(_) => g.state.set(GenState::Completed),
            Ok(_) => {
                *g.frame.borrow_mut() = Some(frame);
                g.state.set(GenState::SuspendedYield);
            }
        }
        r
    }

    /// `next`, `throw` and `return` of sync generators.
    pub(crate) fn generator_resume(&mut self, this: &Value, mode: Resume, v: Value) -> JsResult<Value> {
        let o = match this {
            Value::Object(o) if matches!(o.kind(), Kind::Generator(g) if !is_async(g)) => o.clone(),
            _ => return Err(self.type_error("not a generator object")),
        };
        let g = data(&o);
        match (g.state.get(), mode) {
            (GenState::Running, _) => return Err(self.type_error("Generator is already running")),
            (GenState::SuspendedStart, Resume::Throw | Resume::Return) => {
                g.state.set(GenState::Completed);
                drop(g.frame.take());
            }
            _ => {}
        }
        if g.state.get() == GenState::Completed {
            return match mode {
                Resume::Next => Ok(self.iter_result(Value::Undefined, true).into()),
                Resume::Return => Ok(self.iter_result(v, true).into()),
                Resume::Throw => Err(v),
            };
        }
        match self.run_generator(g, mode, v)? {
            Exit::Yield(v) => Ok(self.iter_result(v, false).into()),
            // `yield*` passes the inner result object through.
            Exit::YieldRaw(r) => Ok(r),
            Exit::Return(v) => Ok(self.iter_result(v, true).into()),
            Exit::Await(_) => Err(self.type_error("await in a sync generator")),
        }
    }

    // ------------------------------------------------------------ async functions

    /// Starts an async function whose frame is ready; returns its promise.
    pub(crate) fn start_async(&mut self, func: &Object, frame: Box<Frame>) -> Value {
        let promise = self.new_promise();
        let act = Object::new(
            Kind::Generator(Box::new(GeneratorData::new(func.clone(), frame, Some(promise.clone())))),
            None,
        );
        self.async_step(&act, Resume::Next, Value::Undefined);
        promise.into()
    }
    /// Runs until the next await or the end.
    fn async_step(&mut self, act: &Object, mode: Resume, v: Value) {
        let g = data(act);
        let r = self.settling(g.promise.as_ref(), |ctx| ctx.run_generator(g, mode, v));
        if self.is_terminated() {
            return;
        }
        let Some(p) = &g.promise else { return };
        match r {
            Ok(Exit::Await(v)) => self.await_then(&v, act, async_continue),
            Ok(Exit::Return(v)) => self.resolve_promise(p, v),
            Ok(_) => {}
            Err(e) => self.reject_promise(p, e),
        }
    }
    /// PerformPromiseThen(PromiseResolve(v)) continuing `act` through `f(act, value, ok)`.
    fn await_then(&mut self, v: &Value, act: &Object, f: fn(&mut Context, &Object, Value, bool)) {
        match self.promise_resolve_intrinsic(v) {
            Ok(p) => self.promise_react(&p, act, f),
            Err(e) => {
                // Reading `constructor` threw: that happens synchronously inside the await.
                f(self, act, e, false);
            }
        }
    }

    // ------------------------------------------------------------ async generators

    /// Queues a request; returns the promise for its result.
    pub(crate) fn async_generator_enqueue(&mut self, this: &Value, mode: Resume, v: Value) -> Value {
        let promise = self.new_promise();
        let g = match this {
            Value::Object(o) if matches!(o.kind(), Kind::Generator(g) if is_async(g)) => o.clone(),
            _ => {
                let e = self.type_error("not an async generator object");
                self.reject_promise(&promise, e);
                return promise.into();
            }
        };
        let d = data(&g);
        d.queue.borrow_mut().push_back(Request { mode, value: v, promise: promise.clone() });
        if !matches!(d.state.get(), GenState::Running | GenState::AwaitingReturn) {
            self.async_generator_drain(&g);
        }
        promise.into()
    }
    /// Processes requests until one has to wait.
    fn async_generator_drain(&mut self, o: &Object) {
        let g = data(o);
        loop {
            let (mode, v) = match g.queue.borrow().front() {
                Some(r) => (r.mode, r.value.clone()),
                None => return,
            };
            if g.state.get() == GenState::SuspendedStart && mode != Resume::Next {
                g.state.set(GenState::Completed);
                drop(g.frame.take());
            }
            if g.state.get() == GenState::Completed {
                match mode {
                    Resume::Next => self.async_generator_settle(g, Ok((Value::Undefined, true))),
                    Resume::Throw => self.async_generator_settle(g, Err(v)),
                    Resume::Return => {
                        g.state.set(GenState::AwaitingReturn);
                        self.await_then(&v, o, |ctx, o, v, ok| {
                            let g = data(o);
                            g.state.set(GenState::Completed);
                            ctx.async_generator_settle(g, if ok { Ok((v, true)) } else { Err(v) });
                            ctx.async_generator_drain(o);
                        });
                        return;
                    }
                }
                continue;
            }
            if !self.async_generator_run(o, mode, v) {
                return;
            }
        }
    }
    /// Runs the body. False when it is now awaiting.
    fn async_generator_run(&mut self, o: &Object, mode: Resume, v: Value) -> bool {
        let g = data(o);
        match self.run_generator(g, mode, v) {
            Ok(Exit::Await(v)) => {
                g.state.set(GenState::Running);
                self.await_then(&v, o, |ctx, o, v, ok| {
                    let mode = if ok { Resume::Next } else { Resume::Throw };
                    if ctx.async_generator_run(o, mode, v) {
                        ctx.async_generator_drain(o);
                    }
                });
                return false;
            }
            Ok(Exit::Yield(v) | Exit::YieldRaw(v)) => self.async_generator_settle(g, Ok((v, false))),
            Ok(Exit::Return(v)) => self.async_generator_settle(g, Ok((v, true))),
            Err(e) => self.async_generator_settle(g, Err(e)),
        }
        !self.is_terminated()
    }
    fn async_generator_settle(&mut self, g: &GeneratorData, r: Result<(Value, bool), Value>) {
        let req = g.queue.borrow_mut().pop_front();
        let Some(req) = req else { return };
        match r {
            Ok((v, done)) => {
                let r = self.iter_result(v, done);
                self.resolve_promise(&req.promise, r.into());
            }
            Err(e) => self.reject_promise(&req.promise, e),
        }
    }
}

fn async_continue(ctx: &mut Context, act: &Object, v: Value, ok: bool) {
    ctx.async_step(act, if ok { Resume::Next } else { Resume::Throw }, v);
}

fn is_async(g: &GeneratorData) -> bool {
    matches!(g.func.kind(), Kind::Function(f) if f.code.is_async)
}
