//! `Iterator`, iterator helpers and the prototypes shared by all iterators.

use super::object::{def_accessor, set_ignoring_proto};
use crate::context::*;
use crate::function::NativeKind;
use crate::heap::Tracer;
use crate::iter::{ArrayIter, IterRecord};
use crate::object::*;
use crate::shape::*;
use crate::string::{MAX_LEN, StrBuilder};
use crate::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

const MAX_SAFE: f64 = 9007199254740991.0;

pub(crate) fn init(ctx: &mut Context) {
    let object_p = ctx.intr(I::ObjectP);
    let proto = Object::new(Kind::Ordinary, Some(object_p.clone()));
    ctx.realm.set_intr(I::IteratorP, &proto);
    let ctor = ctx.new_ctor("Iterator", 0, iterator_ctor);
    ctx.def(&ctor, K::prototype, &proto, 0);
    ctx.def(&ctx.global(), "Iterator", &ctor, HIDDEN);
    ctx.methods(&ctor, &[("concat", 0, concat), ("from", 1, from), ("zip", 1, zip), ("zipKeyed", 1, zip_keyed)]);

    // Accessors for web compatibility: assigning them on derived objects must work.
    let get = ctx.new_data_function("get constructor", 0, |_, _, _, d| Ok(d[0].clone()), vec![ctor.into()]);
    let set = ctx.new_function("set constructor", 1, |ctx, this, a| {
        let home = ctx.intr(I::IteratorP);
        set_ignoring_proto(ctx, this, &home, K::constructor, a.at(0))
    });
    def_accessor(ctx, &proto, K::constructor, Some(get), Some(set), CONFIG);
    ctx.accessor(
        &proto,
        Sym::ToStringTag,
        Some(|_, _, _| Ok("Iterator".into())),
        Some(|ctx, this, a| {
            let home = ctx.intr(I::IteratorP);
            set_ignoring_proto(ctx, this, &home, Sym::ToStringTag, a.at(0))
        }),
        CONFIG,
    );
    ctx.method(&proto, Sym::Iterator, 0, |_, this, _| Ok(this.clone()));
    ctx.method(&proto, Sym::Dispose, 0, dispose);
    ctx.methods(
        &proto,
        &[
            ("chunks", 1, chunks),
            ("drop", 1, |ctx, this, a| take_drop(ctx, this, a.at(0), Op::Drop)),
            ("every", 1, |ctx, this, a| search(ctx, this, a.at(0), Search::Every)),
            ("filter", 1, |ctx, this, a| mapper_helper(ctx, this, a.at(0), Op::Filter)),
            ("find", 1, |ctx, this, a| search(ctx, this, a.at(0), Search::Find)),
            ("flatMap", 1, |ctx, this, a| mapper_helper(ctx, this, a.at(0), Op::FlatMap)),
            ("forEach", 1, |ctx, this, a| search(ctx, this, a.at(0), Search::ForEach)),
            ("includes", 1, includes),
            ("join", 1, join),
            ("map", 1, |ctx, this, a| mapper_helper(ctx, this, a.at(0), Op::Map)),
            ("reduce", 1, reduce),
            ("some", 1, |ctx, this, a| search(ctx, this, a.at(0), Search::Some)),
            ("take", 1, |ctx, this, a| take_drop(ctx, this, a.at(0), Op::Take)),
            ("toArray", 0, to_array),
            ("windows", 1, windows),
        ],
    );

    let array_p = Object::new(Kind::Ordinary, Some(proto.clone()));
    let next = ctx.method(&array_p, K::next, 0, array_iterator_next);
    ctx.def(&array_p, Sym::ToStringTag, "Array Iterator", CONFIG);
    ctx.realm.set_intr(I::ArrayIteratorP, &array_p);
    ctx.realm.set_intr(I::ArrayIteratorNext, &next);

    let helper_p = Object::new(Kind::Ordinary, Some(proto.clone()));
    ctx.method(&helper_p, K::next, 0, helper_next);
    ctx.method(&helper_p, K::r#return, 0, helper_return);
    ctx.def(&helper_p, Sym::ToStringTag, "Iterator Helper", CONFIG);
    ctx.realm.set_intr(I::IteratorHelperP, &helper_p);

    let wrap_p = Object::new(Kind::Ordinary, Some(proto));
    ctx.method(&wrap_p, K::next, 0, wrap_next);
    ctx.method(&wrap_p, K::r#return, 0, wrap_return);
    ctx.realm.set_intr(I::WrapForValidIteratorP, &wrap_p);

    let async_p = Object::new(Kind::Ordinary, Some(object_p));
    ctx.method(&async_p, Sym::AsyncIterator, 0, |_, this, _| Ok(this.clone()));
    ctx.method(&async_p, Sym::AsyncDispose, 0, async_dispose);
    ctx.realm.set_intr(I::AsyncIteratorP, &async_p);
}

fn iterator_ctor(ctx: &mut Context, _: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    let is_self = |nt: &Object| {
        matches!(nt.kind(), Kind::Native(n) if Rc::ptr_eq(&n.realm, &ctx.realm)
            && matches!(n.f, NativeKind::Ctor(f) if std::ptr::fn_addr_eq(f, iterator_ctor as crate::function::NativeCtor)))
    };
    if nt.is_none_or(is_self) {
        return Err(ctx.type_error("Iterator is an abstract class and cannot be instantiated directly"));
    }
    let proto = ctx.proto_from_ctor(nt, I::IteratorP)?;
    Ok(ctx.new_object_with_proto(Some(proto)).into())
}

pub(crate) fn array_iterator_next(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let Some(it) = this.as_object().and_then(|o| o.host::<ArrayIter>()) else {
        return Err(ctx.type_error("next method called on an incompatible receiver, expected an Array Iterator"));
    };
    let r = ctx.array_iter_step(it)?;
    let done = r.is_none();
    Ok(ctx.iter_result(r.unwrap_or_default(), done).into())
}

fn dispose(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    if let Some(f) = ctx.get_method(this, K::r#return)? {
        ctx.call(&f.into(), this, &[])?;
    }
    Ok(Value::Undefined)
}

fn async_dispose(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let promise = ctx.new_promise();
    let r = match ctx.get_method(this, K::r#return) {
        Ok(None) => Ok(None),
        Ok(Some(f)) => ctx.call(&f.into(), this, &[]).and_then(|v| ctx.promise_resolve_intrinsic(&v)).map(Some),
        Err(e) => Err(e),
    };
    match r {
        Ok(None) => ctx.resolve_promise(&promise, Value::Undefined),
        Ok(Some(p)) => ctx.promise_react(&p, &promise, |ctx, promise, v, ok| {
            if ok { ctx.resolve_promise(promise, Value::Undefined) } else { ctx.reject_promise(promise, v) }
        }),
        Err(e) => ctx.reject_promise(&promise, e),
    }
    Ok(promise.into())
}

// ------------------------------------------------------------ shared steps

fn this_object(ctx: &mut Context, this: &Value) -> JsResult<Object> {
    match this {
        Value::Object(o) => Ok(o.clone()),
        _ => Err(ctx.type_error("Iterator method called on non-object")),
    }
}

/// Closes `iter` because of `e`, giving `e` back.
fn fail<T>(ctx: &mut Context, iter: &Object, e: Value) -> JsResult<T> {
    ctx.iter_close_silent(iter);
    Err(e)
}

/// GetIteratorFlattenable.
fn flattenable(ctx: &mut Context, v: &Value, allow_strings: bool) -> JsResult<IterRecord> {
    if !(v.is_object() || (allow_strings && v.is_string())) {
        return Err(ctx.type_error("Value is not an object"));
    }
    let iter = match ctx.get_method(v, Sym::Iterator)? {
        None => v.clone(),
        Some(f) => ctx.call(&f.into(), v, &[])?,
    };
    let Value::Object(iter) = iter else {
        return Err(ctx.type_error("Result of the Symbol.iterator method is not an object"));
    };
    ctx.iterator_direct(iter)
}

/// The receiver after checking that `f` is callable, closing it otherwise.
fn direct_with_fn(ctx: &mut Context, this: &Value, f: &Value) -> JsResult<IterRecord> {
    let o = this_object(ctx, this)?;
    if !f.is_callable() {
        let e = ctx.type_error("Iterator method argument is not a function");
        return fail(ctx, &o, e);
    }
    ctx.iterator_direct(o)
}

// ------------------------------------------------------------ helper objects

#[derive(Clone, Copy, PartialEq)]
enum State {
    Start,
    Suspended,
    Running,
    Done,
}

enum Op {
    Map(Value),
    Filter(Value),
    FlatMap(Value),
    /// The count is in `Helper::count`.
    Take,
    Drop,
    /// (iterable, its iterator method)
    Concat(Vec<(Value, Value)>),
    Chunks(usize),
    Windows { size: usize, partial: bool },
    Zip(Zip),
}

struct Zip {
    mode: Mode,
    /// Open iterators; None once exhausted or closed.
    iters: RefCell<Vec<Option<IterRecord>>>,
    padding: Vec<Value>,
    /// Property names of `zipKeyed` results.
    keys: Option<Vec<PropKey>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Shortest,
    Longest,
    Strict,
}

struct Helper {
    state: Cell<State>,
    op: Op,
    /// Underlying iterator, None once it needs no closing.
    iter: RefCell<Option<IterRecord>>,
    /// Current inner iterator of flatMap and concat.
    inner: RefCell<Option<IterRecord>>,
    /// Elements seen, or left for take and drop.
    count: Cell<f64>,
    window: RefCell<Vec<Value>>,
}

fn trace_record(r: &IterRecord, t: &mut Tracer) {
    t.object(&r.iter);
    t.value(&r.next);
}

impl Host for Helper {
    fn trace(&self, t: &mut Tracer) {
        match &self.op {
            Op::Map(f) | Op::Filter(f) | Op::FlatMap(f) => t.value(f),
            Op::Concat(list) => list.iter().for_each(|(a, b)| {
                t.value(a);
                t.value(b);
            }),
            Op::Zip(z) => {
                z.iters.borrow().iter().flatten().for_each(|r| trace_record(r, t));
                t.values(&z.padding);
            }
            _ => {}
        }
        self.iter.borrow().iter().chain(self.inner.borrow().iter()).for_each(|r| trace_record(r, t));
        t.values(&self.window.borrow());
    }
    fn clear(&self) {
        drop(self.iter.take());
        drop(self.inner.take());
        drop(self.window.take());
        if let Op::Zip(z) = &self.op {
            drop(z.iters.take());
        }
    }
}

fn new_helper(ctx: &mut Context, op: Op, iter: Option<IterRecord>, count: f64) -> Value {
    let h = Helper {
        state: Cell::new(State::Start),
        op,
        iter: RefCell::new(iter),
        inner: RefCell::new(None),
        count: Cell::new(count),
        window: RefCell::new(Vec::new()),
    };
    ctx.new_host(h, ctx.intr(I::IteratorHelperP)).into()
}

fn this_helper<'a>(ctx: &mut Context, this: &'a Value) -> JsResult<&'a Helper> {
    let Some(h) = this.as_object().and_then(|o| o.host::<Helper>()) else {
        return Err(ctx.type_error("Method called on an object that is not an Iterator Helper"));
    };
    if h.state.get() == State::Running {
        return Err(ctx.type_error("Iterator Helper is already running"));
    }
    Ok(h)
}

fn helper_next(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let h = this_helper(ctx, this)?;
    if h.state.get() == State::Done {
        return Ok(ctx.iter_result(Value::Undefined, true).into());
    }
    h.state.set(State::Running);
    match h.step(ctx) {
        Ok(Some(v)) => {
            h.state.set(State::Suspended);
            Ok(ctx.iter_result(v, false).into())
        }
        r => {
            h.state.set(State::Done);
            h.clear();
            r?;
            Ok(ctx.iter_result(Value::Undefined, true).into())
        }
    }
}

fn helper_return(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let h = this_helper(ctx, this)?;
    let state = h.state.get();
    if state != State::Done {
        // A generator that never started completes before closing its iterators.
        h.state.set(if state == State::Start { State::Done } else { State::Running });
        let r = h.close(ctx);
        h.state.set(State::Done);
        h.clear();
        r?;
    }
    Ok(ctx.iter_result(Value::Undefined, true).into())
}

impl Helper {
    fn next_count(&self) -> Value {
        let n = self.count.get();
        self.count.set(n + 1.0);
        Value::num(n)
    }

    /// Closes everything still open, innermost first.
    fn close(&self, ctx: &mut Context) -> JsResult<()> {
        if let Op::Zip(z) = &self.op {
            return z.close_all(ctx, Ok(()));
        }
        let mut r = Ok(());
        for it in [self.inner.take(), self.iter.take()].into_iter().flatten() {
            r = close_with(ctx, &it.iter, r);
        }
        r
    }

    fn step(&self, ctx: &mut Context) -> JsResult<Option<Value>> {
        if let Op::Zip(z) = &self.op {
            return z.step(ctx);
        }
        if let Op::Concat(list) = &self.op {
            return self.step_concat(ctx, list);
        }
        let Some(it) = self.iter.borrow().clone() else { return Ok(None) };
        match &self.op {
            Op::Map(f) => {
                let Some(v) = ctx.iter_step(&it)? else { return Ok(None) };
                match ctx.call(f, &Value::Undefined, &[v, self.next_count()]) {
                    Ok(v) => Ok(Some(v)),
                    Err(e) => fail(ctx, &it.iter, e),
                }
            }
            Op::Filter(f) => {
                while let Some(v) = ctx.iter_step(&it)? {
                    match ctx.call(f, &Value::Undefined, &[v.clone(), self.next_count()]) {
                        Ok(r) if r.truthy() => return Ok(Some(v)),
                        Ok(_) => {}
                        Err(e) => return fail(ctx, &it.iter, e),
                    }
                }
                Ok(None)
            }
            Op::FlatMap(f) => loop {
                let inner = self.inner.borrow().clone();
                if let Some(inner) = inner {
                    match ctx.iter_step(&inner) {
                        Ok(Some(v)) => return Ok(Some(v)),
                        Ok(None) => drop(self.inner.take()),
                        Err(e) => return fail(ctx, &it.iter, e),
                    }
                }
                let Some(v) = ctx.iter_step(&it)? else { return Ok(None) };
                let r = ctx.call(f, &Value::Undefined, &[v, self.next_count()]);
                match r.and_then(|v| flattenable(ctx, &v, false)) {
                    Ok(r) => *self.inner.borrow_mut() = Some(r),
                    Err(e) => return fail(ctx, &it.iter, e),
                }
            },
            Op::Take => {
                let left = self.count.get();
                if left == 0.0 {
                    ctx.iter_close(&it.iter)?;
                    return Ok(None);
                }
                self.count.set(left - 1.0);
                ctx.iter_step(&it)
            }
            Op::Drop => {
                while self.count.get() > 0.0 {
                    self.count.set(self.count.get() - 1.0);
                    if step_done(ctx, &it)? {
                        return Ok(None);
                    }
                }
                ctx.iter_step(&it)
            }
            Op::Chunks(size) => {
                let mut buf = Vec::new();
                while buf.len() < *size {
                    let Some(v) = ctx.iter_step(&it)? else {
                        drop(self.iter.take());
                        break;
                    };
                    buf.push(v);
                }
                Ok((!buf.is_empty()).then(|| ctx.new_array(buf).into()))
            }
            Op::Windows { size, partial } => loop {
                let Some(v) = ctx.iter_step(&it)? else {
                    drop(self.iter.take());
                    let buf = self.window.take();
                    let some = *partial && !buf.is_empty() && buf.len() < *size;
                    return Ok(some.then(|| ctx.new_array(buf).into()));
                };
                let mut w = self.window.borrow_mut();
                if w.len() == *size {
                    w.remove(0);
                }
                w.push(v);
                if w.len() == *size {
                    return Ok(Some(ctx.new_array(w.clone()).into()));
                }
            },
            Op::Concat(_) | Op::Zip(_) => Ok(None),
        }
    }

    fn step_concat(&self, ctx: &mut Context, list: &[(Value, Value)]) -> JsResult<Option<Value>> {
        loop {
            let inner = self.inner.borrow().clone();
            if let Some(inner) = inner {
                if let Some(v) = ctx.iter_step(&inner)? {
                    return Ok(Some(v));
                }
                drop(self.inner.take());
            }
            let Some((v, f)) = list.get(self.count.get() as usize) else { return Ok(None) };
            self.count.set(self.count.get() + 1.0);
            let r = ctx.iterator_from_method(v, f)?;
            *self.inner.borrow_mut() = Some(r);
        }
    }
}

/// IteratorClose with either kind of completion.
fn close_with(ctx: &mut Context, iter: &Object, r: JsResult<()>) -> JsResult<()> {
    match r {
        Ok(()) => ctx.iter_close(iter),
        Err(e) => fail(ctx, iter, e),
    }
}

// ------------------------------------------------------------ helper methods

fn mapper_helper(ctx: &mut Context, this: &Value, f: &Value, op: fn(Value) -> Op) -> JsResult<Value> {
    let it = direct_with_fn(ctx, this, f)?;
    Ok(new_helper(ctx, op(f.clone()), Some(it), 0.0))
}

fn take_drop(ctx: &mut Context, this: &Value, limit: &Value, op: Op) -> JsResult<Value> {
    let o = this_object(ctx, this)?;
    let n = match ctx.to_number(limit) {
        Ok(n) => n.trunc(),
        Err(e) => return fail(ctx, &o, e),
    };
    if n.is_nan() || n < 0.0 || (n.is_finite() && n > MAX_SAFE) {
        let e = ctx.range_error("Iterator limit must be a non-negative safe integer or Infinity");
        return fail(ctx, &o, e);
    }
    let it = ctx.iterator_direct(o)?;
    Ok(new_helper(ctx, op, Some(it), n))
}

/// Checks the size argument of chunks and windows, which is not coerced.
fn check_size(ctx: &mut Context, v: &Value) -> JsResult<usize> {
    match v.as_f64() {
        Some(n) if n.fract() == 0.0 => {
            if (1.0..=4294967295.0).contains(&n) {
                Ok(n as usize)
            } else {
                Err(ctx.range_error("Size must be between 1 and 2^32 - 1"))
            }
        }
        _ => Err(ctx.type_error("Size must be an integral number")),
    }
}

fn chunks(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let o = this_object(ctx, this)?;
    let size = match check_size(ctx, args.at(0)) {
        Ok(n) => n,
        Err(e) => return fail(ctx, &o, e),
    };
    let it = ctx.iterator_direct(o)?;
    Ok(new_helper(ctx, Op::Chunks(size), Some(it), 0.0))
}

fn windows(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let o = this_object(ctx, this)?;
    let size = match check_size(ctx, args.at(0)) {
        Ok(n) => n,
        Err(e) => return fail(ctx, &o, e),
    };
    let partial = match args.at(1) {
        Value::Undefined => false,
        Value::String(s) if s.eq_str("only-full") => false,
        Value::String(s) if s.eq_str("allow-partial") => true,
        _ => {
            let e = ctx.type_error("undersized must be \"only-full\" or \"allow-partial\"");
            return fail(ctx, &o, e);
        }
    };
    let it = ctx.iterator_direct(o)?;
    Ok(new_helper(ctx, Op::Windows { size, partial }, Some(it), 0.0))
}

#[derive(Clone, Copy, PartialEq)]
enum Search {
    Every,
    Some,
    Find,
    ForEach,
}

fn search(ctx: &mut Context, this: &Value, f: &Value, what: Search) -> JsResult<Value> {
    let it = direct_with_fn(ctx, this, f)?;
    let mut k = 0usize;
    while let Some(v) = ctx.iter_step(&it)? {
        let r = match ctx.call(f, &Value::Undefined, &[v.clone(), k.into()]) {
            Ok(r) => what != Search::ForEach && r.truthy(),
            Err(e) => return fail(ctx, &it.iter, e),
        };
        let hit = match what {
            Search::Every if !r => Value::FALSE,
            Search::Some if r => Value::TRUE,
            Search::Find if r => v,
            _ => {
                k += 1;
                continue;
            }
        };
        ctx.iter_close(&it.iter)?;
        return Ok(hit);
    }
    Ok(match what {
        Search::Every => Value::TRUE,
        Search::Some => Value::FALSE,
        _ => Value::Undefined,
    })
}

/// Checks the `skippedElements` argument of `includes`, which is not coerced.
fn check_skip(ctx: &mut Context, v: &Value) -> JsResult<f64> {
    match v.as_f64() {
        None if v.is_undefined() => Ok(0.0),
        Some(n) if n.is_infinite() || n.fract() == 0.0 => {
            if n < 0.0 || (n.is_finite() && n > MAX_SAFE) {
                return Err(ctx.range_error("skippedElements is out of range"));
            }
            Ok(n)
        }
        _ => Err(ctx.type_error("skippedElements must be an integral number or Infinity")),
    }
}

fn includes(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let o = this_object(ctx, this)?;
    let skip = match check_skip(ctx, args.at(1)) {
        Ok(n) => n,
        Err(e) => return fail(ctx, &o, e),
    };
    let it = ctx.iterator_direct(o)?;
    let mut skipped = 0.0;
    while let Some(v) = ctx.iter_step(&it)? {
        if skipped < skip {
            skipped += 1.0;
        } else if v.same_value_zero(args.at(0)) {
            ctx.iter_close(&it.iter)?;
            return Ok(Value::TRUE);
        }
    }
    Ok(Value::FALSE)
}

fn join(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let o = this_object(ctx, this)?;
    let sep = match args.at(0) {
        Value::Undefined => JsStr::from(","),
        v => match ctx.to_string(v) {
            Ok(s) => s,
            Err(e) => return fail(ctx, &o, e),
        },
    };
    let it = ctx.iterator_direct(o)?;
    let mut out = StrBuilder::new();
    let mut first = true;
    while let Some(v) = ctx.iter_step(&it)? {
        if !std::mem::take(&mut first) {
            out.push(&sep);
        }
        if !v.is_nullish() {
            match ctx.to_string(&v) {
                Ok(s) => out.push(&s),
                Err(e) => return fail(ctx, &it.iter, e),
            }
        }
        if out.len() > MAX_LEN {
            let e = ctx.range_error("Invalid string length");
            return fail(ctx, &it.iter, e);
        }
    }
    Ok(out.finish().into())
}

fn reduce(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let f = args.at(0);
    let it = direct_with_fn(ctx, this, f)?;
    let (mut acc, mut k) = match args.get(1) {
        Some(v) => (v.clone(), 0usize),
        None => match ctx.iter_step(&it)? {
            Some(v) => (v, 1),
            None => return Err(ctx.type_error("Reduce of a done iterator with no initial value")),
        },
    };
    while let Some(v) = ctx.iter_step(&it)? {
        acc = match ctx.call(f, &Value::Undefined, &[acc, v, k.into()]) {
            Ok(v) => v,
            Err(e) => return fail(ctx, &it.iter, e),
        };
        k += 1;
    }
    Ok(acc)
}

fn to_array(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let o = this_object(ctx, this)?;
    let it = ctx.iterator_direct(o)?;
    let mut out = Vec::new();
    while let Some(v) = ctx.iter_step(&it)? {
        out.push(v);
    }
    Ok(ctx.new_array(out).into())
}

// ------------------------------------------------------------ Iterator.from

/// Payload of `%WrapForValidIteratorPrototype%` objects.
struct Wrap(RefCell<Option<IterRecord>>);

impl Host for Wrap {
    fn trace(&self, t: &mut Tracer) {
        self.0.borrow().iter().for_each(|r| trace_record(r, t));
    }
    fn clear(&self) {
        drop(self.0.take());
    }
}

fn from(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let r = flattenable(ctx, args.at(0), true)?;
    // OrdinaryHasInstance(%Iterator%, iterator).
    let proto = ctx.intr(I::IteratorP);
    let mut cur = ctx.get_proto(&r.iter)?;
    while let Some(p) = cur {
        if p == proto {
            return Ok(r.iter.into());
        }
        cur = ctx.get_proto(&p)?;
    }
    Ok(ctx.new_host(Wrap(RefCell::new(Some(r))), ctx.intr(I::WrapForValidIteratorP)).into())
}

fn wrapped(ctx: &mut Context, this: &Value) -> JsResult<IterRecord> {
    match this.as_object().and_then(|o| o.host::<Wrap>()).and_then(|w| w.0.borrow().clone()) {
        Some(r) => Ok(r),
        None => Err(ctx.type_error("Method called on an object that is not a wrapped iterator")),
    }
}

fn wrap_next(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let r = wrapped(ctx, this)?;
    ctx.call(&r.next, &r.iter.into(), &[])
}

fn wrap_return(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let it = Value::Object(wrapped(ctx, this)?.iter);
    match ctx.get_method(&it, K::r#return)? {
        Some(f) => ctx.call(&f.into(), &it, &[]),
        None => Ok(ctx.iter_result(Value::Undefined, true).into()),
    }
}

// ------------------------------------------------------------ concat and zip

fn concat(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let mut list = Vec::with_capacity(args.len());
    for v in args {
        if !v.is_object() {
            return Err(ctx.type_error("Iterator.concat argument is not an object"));
        }
        let Some(f) = ctx.get_method(v, Sym::Iterator)? else {
            return Err(ctx.type_error("Iterator.concat argument is not iterable"));
        };
        list.push((v.clone(), f.into()));
    }
    Ok(new_helper(ctx, Op::Concat(list), None, 0.0))
}

impl Zip {
    /// IteratorCloseAll on the iterators still open.
    fn close_all(&self, ctx: &mut Context, mut r: JsResult<()>) -> JsResult<()> {
        let open = self.iters.take();
        for it in open.iter().rev().flatten() {
            r = close_with(ctx, &it.iter, r);
        }
        r
    }
    fn fail(&self, ctx: &mut Context, e: Value) -> JsResult<Option<Value>> {
        self.close_all(ctx, Err(e)).map(|_| None)
    }
    fn remove(&self, i: usize) {
        let old = self.iters.borrow_mut()[i].take();
        drop(old);
    }

    fn step(&self, ctx: &mut Context) -> JsResult<Option<Value>> {
        let n = self.iters.borrow().len();
        if n == 0 {
            return Ok(None);
        }
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let it = self.iters.borrow()[i].clone();
            let Some(it) = it else {
                out.push(self.padding[i].clone());
                continue;
            };
            match ctx.iter_step(&it) {
                Ok(Some(v)) => {
                    out.push(v);
                    continue;
                }
                Ok(None) => self.remove(i),
                Err(e) => {
                    self.remove(i);
                    return self.fail(ctx, e);
                }
            }
            match self.mode {
                Mode::Shortest => return self.close_all(ctx, Ok(())).map(|_| None),
                Mode::Strict => return self.finish_strict(ctx, i, n),
                Mode::Longest => {
                    if self.iters.borrow().iter().all(|x| x.is_none()) {
                        return Ok(None);
                    }
                    out.push(self.padding[i].clone());
                }
            }
        }
        let Some(keys) = &self.keys else { return Ok(Some(ctx.new_array(out).into())) };
        let o = ctx.new_object_with_proto(None);
        for (k, v) in keys.iter().zip(out) {
            ctx.create_data(&o, k, v)?;
        }
        Ok(Some(o.into()))
    }

    /// Iterator `i` finished: in strict mode it must be the first, and all others must be done.
    fn finish_strict(&self, ctx: &mut Context, i: usize, n: usize) -> JsResult<Option<Value>> {
        if i == 0 {
            for k in 1..n {
                let Some(it) = self.iters.borrow()[k].clone() else { continue };
                match step_done(ctx, &it) {
                    Ok(true) => self.remove(k),
                    Ok(false) => {
                        let e = ctx.type_error("Iterators passed to zip have different lengths");
                        return self.fail(ctx, e);
                    }
                    Err(e) => {
                        self.remove(k);
                        return self.fail(ctx, e);
                    }
                }
            }
            return Ok(None);
        }
        let e = ctx.type_error("Iterators passed to zip have different lengths");
        self.fail(ctx, e)
    }
}

/// IteratorStep without reading `value`: true when done.
fn step_done(ctx: &mut Context, it: &IterRecord) -> JsResult<bool> {
    if it.iter.host::<ArrayIter>().is_some() && Context::is_native_fn(&it.next, array_iterator_next) {
        return Ok(ctx.iter_step(it)?.is_none());
    }
    let r = ctx.call(&it.next, &Value::Object(it.iter.clone()), &[])?;
    let Value::Object(r) = r else {
        return Err(ctx.type_error("Iterator result is not an object"));
    };
    Ok(ctx.get(&r, K::done)?.truthy())
}

/// Closes the collected iterators in reverse, then the input iterator, because of `e`.
fn abandon<T>(ctx: &mut Context, input: Option<&IterRecord>, iters: &[Option<IterRecord>], e: Value) -> JsResult<T> {
    for it in iters.iter().rev().flatten().chain(input) {
        ctx.iter_close_silent(&it.iter);
    }
    Err(e)
}

/// Reads the `mode` option, and `padding` when it applies.
fn zip_options(ctx: &mut Context, options: &Value) -> JsResult<(Mode, Value)> {
    let o = match options {
        Value::Undefined => return Ok((Mode::Shortest, Value::Undefined)),
        Value::Object(o) => o,
        _ => return Err(ctx.type_error("zip options must be an object")),
    };
    let mode = match ctx.get(o, "mode")? {
        Value::Undefined => Mode::Shortest,
        Value::String(s) if s.eq_str("shortest") => Mode::Shortest,
        Value::String(s) if s.eq_str("longest") => Mode::Longest,
        Value::String(s) if s.eq_str("strict") => Mode::Strict,
        _ => return Err(ctx.type_error("zip mode must be \"shortest\", \"longest\" or \"strict\"")),
    };
    let mut padding = Value::Undefined;
    if mode == Mode::Longest {
        padding = ctx.get(o, "padding")?;
        if !padding.is_undefined() && !padding.is_object() {
            return Err(ctx.type_error("zip padding must be an object"));
        }
    }
    Ok((mode, padding))
}

fn new_zip(ctx: &mut Context, mode: Mode, iters: Vec<Option<IterRecord>>, padding: Vec<Value>, keys: Option<Vec<PropKey>>) -> Value {
    new_helper(ctx, Op::Zip(Zip { mode, iters: RefCell::new(iters), padding, keys }), None, 0.0)
}

fn zip(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    if !args.at(0).is_object() {
        return Err(ctx.type_error("Iterator.zip argument is not an object"));
    }
    let (mode, pad) = zip_options(ctx, args.at(1))?;
    let input = ctx.get_iterator(args.at(0))?;
    let mut iters = Vec::new();
    loop {
        match ctx.iter_step(&input) {
            Ok(None) => break,
            Ok(Some(v)) => match flattenable(ctx, &v, false) {
                Ok(r) => iters.push(Some(r)),
                Err(e) => return abandon(ctx, Some(&input), &iters, e),
            },
            Err(e) => return abandon(ctx, None, &iters, e),
        }
    }
    let mut padding = Vec::new();
    if pad.is_object() {
        let it = match ctx.get_iterator(&pad) {
            Ok(it) => it,
            Err(e) => return abandon(ctx, None, &iters, e),
        };
        let mut open = true;
        while open && padding.len() < iters.len() {
            match ctx.iter_step(&it) {
                Ok(Some(v)) => padding.push(v),
                Ok(None) => open = false,
                Err(e) => return abandon(ctx, None, &iters, e),
            }
        }
        if open && let Err(e) = ctx.iter_close(&it.iter) {
            return abandon(ctx, None, &iters, e);
        }
    }
    padding.resize(iters.len(), Value::Undefined);
    Ok(new_zip(ctx, mode, iters, padding, None))
}

fn zip_keyed(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let Value::Object(src) = args.at(0) else {
        return Err(ctx.type_error("Iterator.zipKeyed argument is not an object"));
    };
    let (mode, pad) = zip_options(ctx, args.at(1))?;
    let mut iters = Vec::new();
    let mut keys = Vec::new();
    for key in ctx.own_keys(src)? {
        let mut open = || -> JsResult<Option<IterRecord>> {
            if !ctx.get_own(src, &key)?.is_some_and(|p| p.enumerable()) {
                return Ok(None);
            }
            let v = ctx.get(src, &key)?;
            if v.is_undefined() { Ok(None) } else { flattenable(ctx, &v, false).map(Some) }
        };
        match open() {
            Ok(None) => {}
            Ok(r) => {
                iters.push(r);
                keys.push(key);
            }
            Err(e) => return abandon(ctx, None, &iters, e),
        }
    }
    let mut padding = Vec::new();
    if let Value::Object(pad) = &pad {
        for key in &keys {
            match ctx.get(pad, key) {
                Ok(v) => padding.push(v),
                Err(e) => return abandon(ctx, None, &iters, e),
            }
        }
    }
    padding.resize(iters.len(), Value::Undefined);
    Ok(new_zip(ctx, mode, iters, padding, Some(keys)))
}
