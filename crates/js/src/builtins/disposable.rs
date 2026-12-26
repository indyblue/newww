//! Explicit resource management: `DisposableStack`, `AsyncDisposableStack` and the scopes of
//! `using` declarations, which share their data structure.

use super::error::new_suppressed_error;
use crate::heap::Tracer;
use crate::*;
use std::cell::{Cell, RefCell};

/// How to dispose a resource.
#[derive(Clone, Copy, PartialEq)]
enum How {
    /// `method.call(value)`
    Sync,
    /// The same, awaiting the result.
    Async,
    /// A sync method standing in for a missing async one: awaits, but not its result.
    SyncAsAsync,
    /// `method(value)`, from `adopt`.
    Adopted,
    AdoptedAsync,
    /// Null under `await using`: nothing but the await.
    Nothing,
}

struct Resource {
    value: Value,
    method: Value,
    how: How,
}

/// DisposeCapability Record plus the state of disposing it.
#[derive(Default)]
struct Stack {
    is_async: bool,
    disposed: Cell<bool>,
    resources: RefCell<Vec<Resource>>,
    /// Thrown once everything is disposed.
    error: RefCell<Option<Value>>,
    needs_await: Cell<bool>,
    has_awaited: Cell<bool>,
    /// Result of `disposeAsync`.
    promise: RefCell<Option<Object>>,
}

impl Host for Stack {
    fn trace(&self, t: &mut Tracer) {
        for r in self.resources.borrow().iter() {
            t.value(&r.value);
            t.value(&r.method);
        }
        self.error.borrow().iter().for_each(|e| t.value(e));
        self.promise.borrow().iter().for_each(|p| t.object(p));
    }
    fn clear(&self) {
        drop(self.resources.take());
        drop(self.error.take());
        drop(self.promise.take());
    }
}

impl Stack {
    fn push(&self, value: Value, method: Value, how: How) {
        self.resources.borrow_mut().push(Resource { value, method, how });
    }
    fn fail(&self, ctx: &mut Context, e: Value) {
        let old = self.error.take();
        let e = match old {
            Some(old) => new_suppressed_error(ctx, &e, &old),
            None => e,
        };
        *self.error.borrow_mut() = Some(e);
    }

    /// AddDisposableResource without a method.
    fn add(&self, ctx: &mut Context, v: &Value, is_async: bool) -> JsResult<()> {
        if v.is_nullish() {
            if is_async {
                self.push(Value::Undefined, Value::Undefined, How::Nothing);
            }
            return Ok(());
        }
        if !v.is_object() {
            return Err(ctx.type_error(&format!("{v:?} is not disposable")));
        }
        let mut found = None;
        if is_async {
            found = ctx.get_method(v, Sym::AsyncDispose)?.map(|f| (f, How::Async));
        }
        if found.is_none() {
            let how = if is_async { How::SyncAsAsync } else { How::Sync };
            found = ctx.get_method(v, Sym::Dispose)?.map(|f| (f, how));
        }
        let Some((f, how)) = found else {
            let name = if is_async { "Symbol.asyncDispose" } else { "Symbol.dispose" };
            return Err(ctx.type_error(&format!("{v:?} is not disposable: it has no {name} method")));
        };
        self.push(v.clone(), f.into(), how);
        Ok(())
    }

    /// Disposes resources, last one first, until a value must be awaited. None when all are
    /// done; then the collected error is thrown.
    fn next(&self, ctx: &mut Context) -> JsResult<Option<Value>> {
        loop {
            let last = self.resources.borrow_mut().pop();
            let Some(r) = last else {
                if self.needs_await.take() && !self.has_awaited.get() {
                    return Ok(Some(Value::Undefined));
                }
                return self.error.take().map_or(Ok(None), Err);
            };
            let is_sync = matches!(r.how, How::Sync | How::Adopted);
            if is_sync && self.needs_await.get() && !self.has_awaited.get() {
                self.needs_await.set(false);
                self.resources.borrow_mut().push(r);
                return Ok(Some(Value::Undefined));
            }
            let result = match r.how {
                How::Nothing => {
                    self.needs_await.set(true);
                    continue;
                }
                How::Adopted | How::AdoptedAsync => ctx.call(&r.method, &Value::Undefined, &[r.value]),
                _ => ctx.call(&r.method, &r.value, &[]),
            };
            if ctx.is_terminated() {
                return result.map(Some);
            }
            let awaited = match (result, r.how) {
                (Ok(v), How::Async | How::AdoptedAsync) => v,
                // As if through a promise: a failure takes a turn too.
                (Ok(_), How::SyncAsAsync) => Value::Undefined,
                (Err(e), How::SyncAsAsync) => {
                    self.fail(ctx, e);
                    Value::Undefined
                }
                (Ok(_), _) => continue,
                (Err(e), _) => {
                    self.fail(ctx, e);
                    continue;
                }
            };
            self.has_awaited.set(true);
            return Ok(Some(awaited));
        }
    }
}

/// Holds the resources of one scope with `using` declarations.
pub(crate) fn new_dispose_scope() -> Object {
    Object::new(Kind::Host(Box::<Stack>::default()), None)
}

fn stack_of(v: &Value) -> Option<&Stack> {
    v.as_object()?.host::<Stack>()
}

impl Context {
    /// The value of a `using` declaration.
    #[inline(never)]
    pub(crate) fn add_resource(&mut self, scope: &Value, v: &Value, is_async: bool) -> JsResult<()> {
        stack_of(scope).map_or(Ok(()), |s| s.add(self, v, is_async))
    }
    /// See `Stack::next`.
    #[inline(never)]
    pub(crate) fn dispose_next(&mut self, scope: &Value) -> JsResult<Option<Value>> {
        stack_of(scope).map_or(Ok(None), |s| s.next(self))
    }
    /// Records an error thrown in the scope or by an awaited disposal.
    #[inline(never)]
    pub(crate) fn dispose_error(&mut self, scope: &Value, e: Value) {
        if let Some(s) = stack_of(scope) {
            s.fail(self, e);
        }
    }
}

const fn class_name(is_async: bool) -> &'static str {
    if is_async { "AsyncDisposableStack" } else { "DisposableStack" }
}
const fn proto_id(is_async: bool) -> I {
    if is_async { I::AsyncDisposableStackP } else { I::DisposableStackP }
}

fn construct<const ASYNC: bool>(ctx: &mut Context, _: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    if nt.is_none() {
        return Err(ctx.type_error(&format!("Constructor {} requires 'new'", class_name(ASYNC))));
    }
    let proto = ctx.proto_from_ctor(nt, proto_id(ASYNC))?;
    Ok(ctx.new_host(Stack { is_async: ASYNC, ..Stack::default() }, proto).into())
}

/// The receiver of a method.
fn this_stack<'a, const ASYNC: bool>(ctx: &mut Context, this: &'a Value) -> JsResult<&'a Stack> {
    match stack_of(this) {
        Some(s) if s.is_async == ASYNC => Ok(s),
        _ => Err(ctx.type_error(&format!("receiver {this:?} is not a {}", class_name(ASYNC)))),
    }
}
/// The same, when it must not be disposed yet.
fn open_stack<'a, const ASYNC: bool>(ctx: &mut Context, this: &'a Value) -> JsResult<&'a Stack> {
    let s = this_stack::<ASYNC>(ctx, this)?;
    if s.disposed.get() {
        return Err(ctx.reference_error(&format!("{} is already disposed", class_name(ASYNC))));
    }
    Ok(s)
}
fn callable(ctx: &mut Context, f: &Value) -> JsResult<Value> {
    if f.is_callable() { Ok(f.clone()) } else { Err(ctx.type_error(&format!("{f:?} is not a function"))) }
}

fn use_<const ASYNC: bool>(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    open_stack::<ASYNC>(ctx, this)?.add(ctx, args.at(0), ASYNC)?;
    Ok(args.at(0).clone())
}
fn adopt<const ASYNC: bool>(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = open_stack::<ASYNC>(ctx, this)?;
    let f = callable(ctx, args.at(1))?;
    s.push(args.at(0).clone(), f, if ASYNC { How::AdoptedAsync } else { How::Adopted });
    Ok(args.at(0).clone())
}
fn defer<const ASYNC: bool>(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = open_stack::<ASYNC>(ctx, this)?;
    let f = callable(ctx, args.at(0))?;
    s.push(Value::Undefined, f, if ASYNC { How::Async } else { How::Sync });
    Ok(Value::Undefined)
}
fn move_<const ASYNC: bool>(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let s = open_stack::<ASYNC>(ctx, this)?;
    s.disposed.set(true);
    let moved = Stack { is_async: ASYNC, resources: RefCell::new(s.resources.take()), ..Stack::default() };
    Ok(ctx.new_host(moved, ctx.intr(proto_id(ASYNC))).into())
}
fn disposed<const ASYNC: bool>(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    Ok(this_stack::<ASYNC>(ctx, this)?.disposed.get().into())
}

fn dispose(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let s = this_stack::<false>(ctx, this)?;
    if !s.disposed.replace(true) {
        s.next(ctx)?;
    }
    Ok(Value::Undefined)
}

fn dispose_async(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let promise = ctx.new_promise();
    match (this_stack::<true>(ctx, this), this) {
        (Ok(s), Value::Object(o)) if !s.disposed.replace(true) => {
            *s.promise.borrow_mut() = Some(promise.clone());
            advance(ctx, o, s);
        }
        (Err(e), _) => ctx.reject_promise(&promise, e),
        _ => ctx.resolve_promise(&promise, Value::Undefined),
    }
    Ok(promise.into())
}
/// Runs `disposeAsync` up to its next await or its end.
fn advance(ctx: &mut Context, o: &Object, s: &Stack) {
    let result = loop {
        match s.next(ctx) {
            Ok(Some(v)) => match ctx.promise_resolve_intrinsic(&v) {
                Ok(p) => return ctx.promise_react(&p, o, resume),
                Err(e) => s.fail(ctx, e),
            },
            Ok(None) => break Ok(()),
            Err(e) => break Err(e),
        }
    };
    let promise = s.promise.take();
    if let Some(p) = promise.filter(|_| !ctx.is_terminated()) {
        match result {
            Ok(()) => ctx.resolve_promise(&p, Value::Undefined),
            Err(e) => ctx.reject_promise(&p, e),
        }
    }
}
fn resume(ctx: &mut Context, o: &Object, v: Value, ok: bool) {
    if let Some(s) = o.host::<Stack>() {
        if !ok {
            s.fail(ctx, v);
        }
        advance(ctx, o, s);
    }
}

fn init_class<const ASYNC: bool>(ctx: &mut Context, dispose_name: &str, dispose: function::NativeFn, sym: Sym) {
    let name = class_name(ASYNC);
    let (_, p) = ctx.new_class(name, 0, construct::<ASYNC>, I::ObjectP, Some(proto_id(ASYNC)));
    let f = ctx.method(&p, dispose_name, 0, dispose);
    ctx.def(&p, sym, f, HIDDEN);
    ctx.methods(
        &p,
        &[
            ("use", 1, use_::<ASYNC>),
            ("adopt", 2, adopt::<ASYNC>),
            ("defer", 1, defer::<ASYNC>),
            ("move", 0, move_::<ASYNC>),
        ],
    );
    ctx.getter(&p, "disposed", disposed::<ASYNC>);
    ctx.def(&p, Sym::ToStringTag, name, CONFIG);
}

/// `%AsyncIteratorPrototype%[Symbol.asyncDispose]`: calls `return` and awaits its result.
fn async_iterator_dispose(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let promise = ctx.new_promise();
    let inner = (|| {
        let Some(f) = ctx.get_method(this, K::r#return)? else { return Ok(None) };
        let r = ctx.call(&f.into(), this, &[])?;
        ctx.promise_resolve_intrinsic(&r).map(Some)
    })();
    match inner {
        Ok(Some(inner)) => ctx.promise_react(&inner, &promise, |ctx, p, v, ok| {
            if ok { ctx.resolve_promise(p, Value::Undefined) } else { ctx.reject_promise(p, v) }
        }),
        Ok(None) => ctx.resolve_promise(&promise, Value::Undefined),
        Err(e) => ctx.reject_promise(&promise, e),
    }
    Ok(promise.into())
}

pub(crate) fn init(ctx: &mut Context) {
    init_class::<false>(ctx, "dispose", dispose, Sym::Dispose);
    init_class::<true>(ctx, "disposeAsync", dispose_async, Sym::AsyncDispose);
    let p = ctx.intr(I::AsyncIteratorP);
    ctx.method(&p, Sym::AsyncDispose, 0, async_iterator_dispose);
}
