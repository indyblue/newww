//! `Array.fromAsync`, written as a state machine that resumes after every await.

use super::array::{Out, ctor_create};
use crate::context::*;
use crate::heap::Tracer;
use crate::iter::IterRecord;
use crate::object::*;
use crate::*;
use std::cell::{Cell, RefCell};

enum Source {
    Async(IterRecord),
    /// Behaves like an AsyncFromSyncIterator around the iterator.
    Sync(IterRecord),
    ArrayLike(Object, usize),
}

/// What the pending await is for.
#[derive(Clone, Copy)]
enum Stage {
    /// Result of an async iterator's `next`.
    Next,
    /// Value of a sync iterator result; the flag is its `done`.
    SyncValue(bool),
    /// The extra turn a wrapped sync iterator takes.
    SyncTurn(bool),
    /// Element of an array-like.
    Element,
    /// Result of the mapping function.
    Mapped,
    /// `return` of the iterator, after an error.
    Closing,
}

struct FromAsync {
    source: Source,
    mapper: Value,
    this_arg: Value,
    promise: Object,
    out: RefCell<Option<Out>>,
    k: Cell<usize>,
    stage: Cell<Stage>,
    /// The error while closing, or the value during `SyncTurn`.
    saved: RefCell<Value>,
}

impl Host for FromAsync {
    fn trace(&self, t: &mut Tracer) {
        match &self.source {
            Source::Async(r) | Source::Sync(r) => {
                t.object(&r.iter);
                t.value(&r.next);
            }
            Source::ArrayLike(o, _) => t.object(o),
        }
        t.value(&self.mapper);
        t.value(&self.this_arg);
        t.object(&self.promise);
        self.out.borrow().iter().for_each(|o| o.trace(t));
        t.value(&self.saved.borrow());
    }
    fn clear(&self) {
        drop(self.out.take());
        drop(self.saved.take());
    }
}

/// The value to await next and why; None when finished.
type Step = JsResult<Option<(Value, Stage)>>;

pub(super) fn from_async(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let promise = ctx.new_promise();
    match start(ctx, this, args, &promise) {
        Ok(state) => {
            let Some(s) = state.host::<FromAsync>() else { return Ok(promise.into()) };
            let step = s.pull(ctx);
            s.wait(ctx, &state, step);
        }
        Err(e) => ctx.reject_promise(&promise, e),
    }
    Ok(promise.into())
}

fn start(ctx: &mut Context, c: &Value, args: &[Value], promise: &Object) -> JsResult<Object> {
    let (items, mapper) = (args.at(0), args.at(1));
    if !mapper.is_undefined() && !mapper.is_callable() {
        return Err(ctx.type_error("Array.fromAsync mapping argument is not a function"));
    }
    let method = match ctx.get_method(items, Sym::AsyncIterator)? {
        Some(f) => Some((f, true)),
        None => ctx.get_method(items, Sym::Iterator)?.map(|f| (f, false)),
    };
    let (source, out) = match method {
        Some((f, is_async)) => {
            let it = ctx.iterator_from_method(items, &f.into())?;
            let out = ctor_create(ctx, c, None)?;
            (if is_async { Source::Async(it) } else { Source::Sync(it) }, out)
        }
        None => {
            let o = ctx.to_object(items)?;
            let len = ctx.length_of(&o)? as usize;
            let out = ctor_create(ctx, c, Some(len))?;
            (Source::ArrayLike(o, len), out)
        }
    };
    let state = FromAsync {
        source,
        mapper: mapper.clone(),
        this_arg: args.at(2).clone(),
        promise: promise.clone(),
        out: RefCell::new(Some(out)),
        k: Cell::new(0),
        stage: Cell::new(Stage::Next),
        saved: RefCell::new(Value::Undefined),
    };
    Ok(Object::new(Kind::Host(Box::new(state)), None))
}

/// Continues after an await.
fn resume(ctx: &mut Context, state: &Object, v: Value, ok: bool) {
    if let Some(s) = state.host::<FromAsync>() {
        let step = s.advance(ctx, v, ok);
        s.wait(ctx, state, step);
    }
}

impl FromAsync {
    /// Awaits the next value or settles the promise.
    fn wait(&self, ctx: &mut Context, state: &Object, step: Step) {
        if ctx.is_terminated() {
            return;
        }
        let r = match step {
            Ok(Some((v, stage))) => {
                self.stage.set(stage);
                match ctx.promise_resolve_intrinsic(&v) {
                    Ok(p) => ctx.promise_react(&p, state, resume),
                    Err(e) => resume(ctx, state, e, false),
                }
                return;
            }
            Ok(None) => {
                let out = self.out.take();
                out.map_or(Ok(Value::Undefined), |out| out.finish(ctx, self.k.get()))
            }
            Err(e) => Err(e),
        };
        self.clear();
        match r {
            Ok(v) => ctx.resolve_promise(&self.promise, v),
            Err(e) => ctx.reject_promise(&self.promise, e),
        }
    }

    fn advance(&self, ctx: &mut Context, v: Value, ok: bool) -> Step {
        match self.stage.get() {
            Stage::Closing => Err(self.saved.take()),
            Stage::Mapped if !ok => self.close(ctx, v),
            Stage::Mapped => self.store(ctx, v),
            Stage::SyncValue(done) if !ok => {
                if let (Source::Sync(it), false) = (&self.source, done) {
                    ctx.iter_close_silent(&it.iter);
                }
                Err(v)
            }
            _ if !ok => Err(v),
            Stage::SyncValue(done) => {
                *self.saved.borrow_mut() = v;
                Ok(Some((Value::Undefined, Stage::SyncTurn(done))))
            }
            Stage::SyncTurn(true) => Ok(None),
            Stage::SyncTurn(false) => {
                let v = self.saved.take();
                self.element(ctx, v)
            }
            Stage::Element => self.element(ctx, v),
            Stage::Next => {
                let (value, done) = read_result(ctx, &v, false)?;
                if done { Ok(None) } else { self.element(ctx, value) }
            }
        }
    }

    /// Requests the next element.
    fn pull(&self, ctx: &mut Context) -> Step {
        match &self.source {
            Source::Async(it) => {
                let r = ctx.call(&it.next, &Value::Object(it.iter.clone()), &[])?;
                Ok(Some((r, Stage::Next)))
            }
            Source::Sync(it) => {
                let r = ctx.call(&it.next, &Value::Object(it.iter.clone()), &[])?;
                let (value, done) = read_result(ctx, &r, true)?;
                Ok(Some((value, Stage::SyncValue(done))))
            }
            Source::ArrayLike(o, len) => {
                let k = self.k.get();
                if k >= *len {
                    return Ok(None);
                }
                Ok(Some((ctx.get(o, k)?, Stage::Element)))
            }
        }
    }

    fn element(&self, ctx: &mut Context, v: Value) -> Step {
        if self.mapper.is_undefined() {
            return self.store(ctx, v);
        }
        match ctx.call(&self.mapper, &self.this_arg, &[v, self.k.get().into()]) {
            Ok(v) => Ok(Some((v, Stage::Mapped))),
            Err(e) => self.close(ctx, e),
        }
    }

    fn store(&self, ctx: &mut Context, v: Value) -> Step {
        // Taken out because a custom target may run user code.
        let Some(mut out) = self.out.take() else { return Ok(None) };
        let r = out.set(ctx, self.k.get(), v);
        *self.out.borrow_mut() = Some(out);
        match r {
            Ok(()) => {
                self.k.set(self.k.get() + 1);
                self.pull(ctx)
            }
            Err(e) => self.close(ctx, e),
        }
    }

    /// AsyncIteratorClose because of `e`: fails with it once `return` has settled.
    fn close(&self, ctx: &mut Context, e: Value) -> Step {
        let (it, is_sync) = match &self.source {
            Source::Async(it) => (it, false),
            Source::Sync(it) => (it, true),
            Source::ArrayLike(..) => return Err(e),
        };
        let iter = Value::Object(it.iter.clone());
        let Ok(Some(f)) = ctx.get_method(&iter, K::r#return) else { return Err(e) };
        let Ok(mut r) = ctx.call(&f.into(), &iter, &[]) else { return Err(e) };
        if is_sync {
            let Ok((value, _)) = read_result(ctx, &r, true) else { return Err(e) };
            r = value;
        }
        *self.saved.borrow_mut() = e;
        Ok(Some((r, Stage::Closing)))
    }
}

/// `value` and `done` of an iterator result. A finished result's value is only read if `always`.
fn read_result(ctx: &mut Context, r: &Value, always: bool) -> JsResult<(Value, bool)> {
    let Value::Object(r) = r else {
        return Err(ctx.type_error("Iterator result is not an object"));
    };
    let done = ctx.get(r, K::done)?.truthy();
    let value = if done && !always { Value::Undefined } else { ctx.get(r, K::value)? };
    Ok((value, done))
}
