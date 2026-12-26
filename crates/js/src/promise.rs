//! Promises.

use crate::atom::PropKey;
use crate::context::*;
use crate::heap::Tracer;
use crate::iter::IterRecord;
use crate::object::*;
use crate::value::{Args, JsResult, Value};
use std::cell::{Cell, RefCell};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum PromiseState {
    #[default]
    Pending,
    Fulfilled,
    Rejected,
}

type NativeReaction = fn(&mut Context, &Object, Value, bool);

enum Capability {
    /// Result nobody can observe.
    None,
    /// Promise made by the intrinsic constructor: settled directly.
    Direct(Object),
    Custom { promise: Value, resolve: Value, reject: Value },
}

impl Capability {
    fn promise(&self) -> Value {
        match self {
            Capability::None => Value::Undefined,
            Capability::Direct(o) => o.clone().into(),
            Capability::Custom { promise, .. } => promise.clone(),
        }
    }
    fn trace(&self, t: &mut Tracer) {
        match self {
            Capability::None => {}
            Capability::Direct(o) => t.object(o),
            Capability::Custom { promise, resolve, reject } => {
                t.value(promise);
                t.value(resolve);
                t.value(reject);
            }
        }
    }
}

enum Reaction {
    Js { ok: Option<Object>, err: Option<Object>, cap: Capability },
    /// Continues an async function or generator.
    Native { target: Object, f: NativeReaction },
}

#[derive(Default)]
pub struct PromiseData {
    pub state: PromiseState,
    pub result: Value,
    /// Each with the async context it was made in.
    reactions: Vec<(Reaction, Value)>,
    pub handled: bool,
}

impl PromiseData {
    /// Whether something will take a rejection.
    pub(crate) fn is_awaited(&self) -> bool {
        self.handled || !self.reactions.is_empty()
    }
    pub(crate) fn trace(&self, t: &mut Tracer) {
        t.value(&self.result);
        for (r, context) in &self.reactions {
            t.value(context);
            match r {
                Reaction::Js { ok, err, cap } => {
                    ok.iter().chain(err).for_each(|o| t.object(o));
                    cap.trace(t);
                }
                Reaction::Native { target, .. } => t.object(target),
            }
        }
    }
}

struct Flag(Cell<bool>);
impl Host for Flag {}

fn cell(o: &Object) -> Option<&RefCell<PromiseData>> {
    match o.kind() {
        Kind::Promise(p) => Some(p),
        _ => None,
    }
}

impl Context {
    pub fn new_promise(&mut self) -> Object {
        let proto = self.intr(I::PromiseP);
        Object::new(Kind::Promise(Box::default()), Some(proto))
    }

    /// State and result of a promise object.
    pub fn promise_state(&self, o: &Object) -> Option<(PromiseState, Value)> {
        cell(o).map(|p| (p.borrow().state, p.borrow().result.clone()))
    }

    /// `resolve` and `reject` functions sharing one "already resolved" flag.
    pub fn resolving_functions(&mut self, p: &Object) -> (Object, Object) {
        let flag = Object::new(Kind::Host(Box::new(Flag(Cell::new(false)))), None);
        let data = vec![Value::from(p), Value::from(flag)];
        let res = self.new_data_function("", 1, |ctx, _, args, d| ctx.settle_once(args, d, true), data.clone());
        let rej = self.new_data_function("", 1, |ctx, _, args, d| ctx.settle_once(args, d, false), data);
        (res, rej)
    }
    fn settle_once(&mut self, args: &[Value], d: &[Value], ok: bool) -> JsResult<Value> {
        if let (Value::Object(p), Value::Object(flag)) = (&d[0], &d[1])
            && let Some(f) = flag.host::<Flag>()
            && !f.0.replace(true)
        {
            if ok {
                self.resolve_promise(p, args.at(0).clone());
            } else {
                self.reject_promise(p, args.at(0).clone());
            }
        }
        Ok(Value::Undefined)
    }

    /// Promise resolve function steps, without the "already resolved" check.
    pub fn resolve_promise(&mut self, p: &Object, v: Value) {
        let Value::Object(o) = &v else { return self.settle(p, PromiseState::Fulfilled, v) };
        if o == p {
            let e = self.type_error("Chaining cycle detected for promise");
            return self.reject_promise(p, e);
        }
        let then = match self.get(o, K::then) {
            Ok(t) => t,
            Err(e) => return self.reject_promise(p, e),
        };
        if !then.is_callable() {
            return self.settle(p, PromiseState::Fulfilled, v);
        }
        let (p, context) = (p.clone(), self.async_context.clone());
        self.enqueue_job(move |ctx| {
            let (res, rej) = ctx.resolving_functions(&p);
            let outer = std::mem::replace(&mut ctx.async_context, context);
            let r = ctx.call(&then, &v, &[res.into(), rej.clone().into()]);
            ctx.async_context = outer;
            if let Err(e) = r {
                ctx.call(&rej.into(), &Value::Undefined, &[e])?;
            }
            Ok(())
        });
    }
    pub fn reject_promise(&mut self, p: &Object, e: Value) {
        self.settle(p, PromiseState::Rejected, e);
    }
    fn settle(&mut self, p: &Object, state: PromiseState, v: Value) {
        let Some(c) = cell(p) else { return };
        let reactions = {
            let mut d = c.borrow_mut();
            if d.state != PromiseState::Pending {
                return;
            }
            d.state = state;
            d.result = v.clone();
            std::mem::take(&mut d.reactions)
        };
        if state == PromiseState::Rejected
            && !c.borrow().handled
            && let Some(h) = self.on_rejection.clone()
        {
            h(self, p, &v, RejectionEvent::Reject);
        }
        for (r, context) in reactions {
            self.enqueue_reaction(r, context, state == PromiseState::Fulfilled, v.clone());
        }
    }

    fn enqueue_reaction(&mut self, r: Reaction, context: Value, ok: bool, v: Value) {
        self.enqueue_job(move |ctx| {
            let outer = std::mem::replace(&mut ctx.async_context, context);
            let r = ctx.run_reaction(r, ok, v);
            ctx.async_context = outer;
            r
        });
    }
    fn run_reaction(&mut self, r: Reaction, ok: bool, v: Value) -> JsResult<()> {
        match r {
            Reaction::Native { target, f } => f(self, &target, v, ok),
            Reaction::Js { ok: on_ok, err: on_err, cap } => {
                let handler = if ok { on_ok } else { on_err };
                let r = match (handler, &cap) {
                    (Some(h), Capability::Direct(p)) => self.settling(Some(p), |ctx| ctx.call(&h.into(), &Value::Undefined, &[v])),
                    (Some(h), _) => self.call(&h.into(), &Value::Undefined, &[v]),
                    (None, _) if ok => Ok(v),
                    (None, _) => Err(v),
                };
                if !self.is_terminated() {
                    self.settle_capability(&cap, r)?;
                }
            }
        }
        Ok(())
    }
    fn settle_capability(&mut self, cap: &Capability, r: JsResult<Value>) -> JsResult<()> {
        match (cap, r) {
            (Capability::None, _) => {}
            (Capability::Direct(p), Ok(v)) => self.resolve_promise(p, v),
            (Capability::Direct(p), Err(e)) => self.reject_promise(p, e),
            (Capability::Custom { resolve, .. }, Ok(v)) => {
                self.call(resolve, &Value::Undefined, &[v])?;
            }
            (Capability::Custom { reject, .. }, Err(e)) => {
                self.call(reject, &Value::Undefined, &[e])?;
            }
        }
        Ok(())
    }

    fn add_reaction(&mut self, p: &Object, r: Reaction) {
        let Some(c) = cell(p) else { return };
        let (state, result, handled) = {
            let mut d = c.borrow_mut();
            let handled = std::mem::replace(&mut d.handled, true);
            if d.state == PromiseState::Pending {
                d.reactions.push((r, self.async_context.clone()));
                return;
            }
            (d.state, d.result.clone(), handled)
        };
        if state == PromiseState::Rejected
            && !handled
            && let Some(h) = self.on_rejection.clone()
        {
            h(self, p, &result, RejectionEvent::Handle);
        }
        self.enqueue_reaction(r, self.async_context.clone(), state == PromiseState::Fulfilled, result);
    }

    /// Calls `f(target, value, fulfilled)` in a job once `p` settles.
    pub fn promise_react(&mut self, p: &Object, target: &Object, f: NativeReaction) {
        self.add_reaction(p, Reaction::Native { target: target.clone(), f });
    }
    /// `p.then(ok, err)` with native handlers, for embedders.
    pub fn promise_then(&mut self, p: &Object, ok: Option<Object>, err: Option<Object>) {
        self.add_reaction(p, Reaction::Js { ok, err, cap: Capability::None });
    }

    /// PromiseResolve(%Promise%, v).
    pub fn promise_resolve_intrinsic(&mut self, v: &Value) -> JsResult<Object> {
        let c = self.intr(I::Promise);
        if let Value::Object(o) = v
            && cell(o).is_some()
            && matches!(self.get(o, K::constructor)?, Value::Object(x) if x == c)
        {
            return Ok(o.clone());
        }
        let p = self.new_promise();
        self.resolve_promise(&p, v.clone());
        Ok(p)
    }
    fn promise_resolve(&mut self, c: &Value, v: &Value) -> JsResult<Value> {
        if matches!(c, Value::Object(c) if *c == self.intr(I::Promise)) {
            return Ok(self.promise_resolve_intrinsic(v)?.into());
        }
        if let Value::Object(o) = v
            && cell(o).is_some()
            && self.get(o, K::constructor)?.strict_eq(c)
        {
            return Ok(v.clone());
        }
        let cap = self.new_capability(c)?;
        self.settle_capability(&cap, Ok(v.clone()))?;
        Ok(cap.promise())
    }

    fn new_capability(&mut self, c: &Value) -> JsResult<Capability> {
        let Value::Object(ctor) = c else {
            return Err(self.type_error("Promise capability constructor is not an object"));
        };
        if *ctor == self.intr(I::Promise) {
            return Ok(Capability::Direct(self.new_promise()));
        }
        if !ctor.is_constructor() {
            return Err(self.type_error("Promise capability constructor is not a constructor"));
        }
        let slots = self.new_array(vec![Value::Undefined, Value::Undefined]);
        let executor = self.new_data_function(
            "",
            2,
            |ctx, _, args, d| {
                let Value::Object(s) = &d[0] else { return Ok(Value::Undefined) };
                let busy = s.with_dense(|v| !v[0].is_undefined() || !v[1].is_undefined());
                if busy != Some(false) {
                    return Err(ctx.type_error("Promise executor has already been invoked"));
                }
                s.with_dense_mut(|v| {
                    v[0] = args.at(0).clone();
                    v[1] = args.at(1).clone();
                });
                Ok(Value::Undefined)
            },
            vec![slots.clone().into()],
        );
        let promise = self.construct(ctor, &[executor.into()], None)?;
        let (resolve, reject) = slots.with_dense(|v| (v[0].clone(), v[1].clone())).unwrap_or_default();
        if !resolve.is_callable() || !reject.is_callable() {
            return Err(self.type_error("Promise resolve or reject function is not callable"));
        }
        Ok(Capability::Custom { promise, resolve, reject })
    }
}

fn promise_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    let Some(nt) = nt else {
        return Err(ctx.type_error("Promise constructor cannot be invoked without 'new'"));
    };
    let executor = args.at(0);
    if !executor.is_callable() {
        return Err(ctx.type_error("Promise resolver is not a function"));
    }
    let proto = ctx.proto_from_ctor(Some(nt), I::PromiseP)?;
    let p = Object::new(Kind::Promise(Box::default()), Some(proto));
    let (res, rej) = ctx.resolving_functions(&p);
    if let Err(e) = ctx.call(executor, &Value::Undefined, &[res.into(), rej.clone().into()]) {
        ctx.call(&rej.into(), &Value::Undefined, &[e])?;
    }
    Ok(p.into())
}

fn then(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let p = match this {
        Value::Object(o) if cell(o).is_some() => o.clone(),
        _ => return Err(ctx.type_error("Promise.prototype.then called on incompatible receiver")),
    };
    let default = ctx.intr(I::Promise);
    let c = ctx.species_ctor(&p, &default)?;
    let cap = ctx.new_capability(&c.into())?;
    let result = cap.promise();
    let func = |v: &Value| v.as_object().filter(|o| o.is_callable()).cloned();
    ctx.add_reaction(&p, Reaction::Js { ok: func(args.at(0)), err: func(args.at(1)), cap });
    Ok(result)
}

fn finally(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let Value::Object(p) = this else {
        return Err(ctx.type_error("Promise.prototype.finally called on a non-object"));
    };
    let default = ctx.intr(I::Promise);
    let c = ctx.species_ctor(p, &default)?;
    let f = args.at(0);
    if !f.is_callable() {
        return ctx.invoke(this, K::then, &[f.clone(), f.clone()]);
    }
    let data = vec![f.clone(), c.into()];
    let ok = ctx.new_data_function(
        "",
        1,
        |ctx, _, args, d| {
            let r = ctx.call(&d[0], &Value::Undefined, &[])?;
            let p = ctx.promise_resolve(&d[1], &r)?;
            let v = ctx.new_data_function("", 0, |_, _, _, d| Ok(d[0].clone()), vec![args.at(0).clone()]);
            ctx.invoke(&p, K::then, &[v.into()])
        },
        data.clone(),
    );
    let err = ctx.new_data_function(
        "",
        1,
        |ctx, _, args, d| {
            let r = ctx.call(&d[0], &Value::Undefined, &[])?;
            let p = ctx.promise_resolve(&d[1], &r)?;
            let v = ctx.new_data_function("", 0, |_, _, _, d| Err(d[0].clone()), vec![args.at(0).clone()]);
            ctx.invoke(&p, K::then, &[v.into()])
        },
        data,
    );
    ctx.invoke(this, K::then, &[ok.into(), err.into()])
}

#[derive(Clone, Copy, PartialEq)]
enum Combinator {
    All,
    AllSettled,
    Any,
    Race,
}

/// Where a combinator gets its promises from.
enum Source {
    Iterator(IterRecord),
    /// Object, its keys, next position, and the keys used so far.
    Keyed { object: Object, keys: Vec<PropKey>, next: usize, used: Object },
}

impl Source {
    fn next(&mut self, ctx: &mut Context) -> JsResult<Option<Value>> {
        match self {
            Source::Iterator(it) => ctx.iter_step(it),
            Source::Keyed { object, keys, next, used } => {
                while let Some(k) = keys.get(*next) {
                    *next += 1;
                    if ctx.get_own(object, k)?.is_some_and(|p| p.enumerable()) {
                        let v = ctx.get(object, k)?;
                        used.with_dense_mut(|u| u.push(k.to_value()));
                        return Ok(Some(v));
                    }
                }
                Ok(None)
            }
        }
    }
    fn close(&self, ctx: &mut Context) {
        if let Source::Iterator(it) = self {
            ctx.iter_close_silent(&it.iter);
        }
    }
    fn used_keys(&self) -> Value {
        match self {
            Source::Keyed { used, .. } => used.into(),
            Source::Iterator(_) => Value::Undefined,
        }
    }
}

fn combinator(ctx: &mut Context, c: &Value, input: &Value, kind: Combinator, keyed: bool) -> JsResult<Value> {
    let cap = ctx.new_capability(c)?;
    let r = combinator_inner(ctx, c, input, kind, keyed, &cap);
    if let Err(e) = r {
        if ctx.is_terminated() {
            return Err(e);
        }
        ctx.settle_capability(&cap, Err(e))?;
    }
    Ok(cap.promise())
}

fn combinator_inner(ctx: &mut Context, c: &Value, input: &Value, kind: Combinator, keyed: bool, cap: &Capability) -> JsResult<()> {
    let resolve = ctx.get_v(c, K::resolve)?;
    if !resolve.is_callable() {
        return Err(ctx.type_error("Promise.resolve is not a function"));
    }
    let source = if keyed {
        let Value::Object(o) = input else {
            return Err(ctx.type_error("Promise combinator argument must be an object"));
        };
        Source::Keyed { object: o.clone(), keys: ctx.own_keys(o)?, next: 0, used: ctx.new_array(Vec::new()) }
    } else {
        Source::Iterator(ctx.get_iterator(input)?)
    };
    // One closure pair for every element would be observable, so each gets its own.
    let (res, rej) = match cap {
        Capability::Direct(p) => {
            let (a, b) = ctx.resolving_functions(p);
            (Value::from(a), Value::from(b))
        }
        Capability::Custom { resolve, reject, .. } => (resolve.clone(), reject.clone()),
        Capability::None => return Ok(()),
    };
    combinator_loop(ctx, c, source, kind, &resolve, res, rej)
}

fn combinator_loop(ctx: &mut Context, c: &Value, mut source: Source, kind: Combinator, resolve: &Value, res: Value, rej: Value) -> JsResult<()> {
    let values = ctx.new_array(Vec::new());
    let remaining = ctx.new_array(vec![Value::int(1)]);
    let mut index = 0i32;
    loop {
        let Some(v) = source.next(ctx)? else {
            if kind != Combinator::Race && count(&remaining, -1) == 0 {
                finish(ctx, kind, &values, &source.used_keys(), &res, &rej)?;
            }
            return Ok(());
        };
        let r = (|ctx: &mut Context| -> JsResult<()> {
            if kind != Combinator::Race {
                values.with_dense_mut(|v| v.push(Value::Undefined));
            }
            let next = ctx.call(resolve, c, &[v])?;
            let (a, b) = if kind == Combinator::Race {
                (res.clone(), rej.clone())
            } else {
                count(&remaining, 1);
                let done = Object::new(Kind::Host(Box::new(Flag(Cell::new(false)))), None);
                let mk = |ctx: &mut Context, how: i32| -> Value {
                    let data = vec![
                        Value::from(&values),
                        Value::from(&remaining),
                        res.clone(),
                        rej.clone(),
                        Value::int(index),
                        Value::int(how),
                        Value::from(&done),
                        Value::int(kind as i32),
                        source.used_keys(),
                    ];
                    ctx.new_data_function("", 1, element_done, data).into()
                };
                match kind {
                    Combinator::All => (mk(ctx, 0), rej.clone()),
                    Combinator::AllSettled => (mk(ctx, 1), mk(ctx, 2)),
                    _ => (res.clone(), mk(ctx, 0)),
                }
            };
            ctx.invoke(&next, K::then, &[a, b])?;
            Ok(())
        })(ctx);
        if let Err(e) = r {
            source.close(ctx);
            return Err(e);
        }
        index += 1;
    }
}

fn count(remaining: &Object, delta: i32) -> i32 {
    remaining
        .with_dense_mut(|v| {
            let n = v[0].as_f64().unwrap_or(0.0) as i32 + delta;
            v[0] = Value::int(n);
            n
        })
        .unwrap_or(0)
}

fn element_done(ctx: &mut Context, _: &Value, args: &[Value], d: &[Value]) -> JsResult<Value> {
    let (Value::Object(values), Value::Object(remaining), Value::Object(done)) = (&d[0], &d[1], &d[6]) else {
        return Ok(Value::Undefined);
    };
    if done.host::<Flag>().is_some_and(|f| f.0.replace(true)) {
        return Ok(Value::Undefined);
    }
    let v = args.at(0).clone();
    let v = match &d[5] {
        Value::Int(0) => v,
        how => {
            let ok = matches!(how, Value::Int(1));
            let o = ctx.new_object();
            let status = ctx.atom(if ok { K::fulfilled } else { K::rejected }).as_str().clone();
            ctx.def(&o, K::status, status, crate::ALL);
            ctx.def(&o, if ok { K::value } else { K::reason }, v, crate::ALL);
            o.into()
        }
    };
    let i = d[4].as_f64().unwrap_or(0.0) as usize;
    values.with_dense_mut(|a| {
        if let Some(s) = a.get_mut(i) {
            *s = v;
        }
    });
    if count(remaining, -1) == 0 {
        let kind = match d[7] {
            Value::Int(0) => Combinator::All,
            Value::Int(1) => Combinator::AllSettled,
            _ => Combinator::Any,
        };
        return finish(ctx, kind, values, &d[8], &d[2], &d[3]);
    }
    Ok(Value::Undefined)
}

fn finish(ctx: &mut Context, kind: Combinator, values: &Object, keys: &Value, res: &Value, rej: &Value) -> JsResult<Value> {
    if kind == Combinator::Any {
        let e = ctx.new_error(I::AggregateErrorP, "All promises were rejected");
        ctx.def(&e, K::errors, values, crate::HIDDEN);
        return ctx.call(rej, &Value::Undefined, &[e.into()]);
    }
    if let Value::Object(keys) = keys {
        let o = ctx.new_object_with_proto(None);
        let list = |a: &Object| a.with_dense_mut(|v| v.clone()).unwrap_or_default();
        for (k, v) in list(keys).iter().zip(list(values)) {
            let k = ctx.to_key(k)?;
            o.raw_put(&k, Slot::Value(v), crate::ALL);
        }
        return ctx.call(res, &Value::Undefined, &[o.into()]);
    }
    ctx.call(res, &Value::Undefined, &[values.into()])
}

pub(crate) fn init(ctx: &mut Context) {
    let (ctor, proto) = ctx.new_class("Promise", 1, promise_ctor, I::ObjectP, Some(I::PromiseP));
    ctx.realm.set_intr(I::Promise, &ctor);
    let t = ctx.method(&proto, K::then, 2, then);
    ctx.realm.set_intr(I::PromiseThen, &t);
    ctx.method(&proto, "catch", 1, |ctx, this, args| {
        ctx.invoke(this, K::then, &[Value::Undefined, args.at(0).clone()])
    });
    ctx.method(&proto, "finally", 1, finally);
    ctx.def(&proto, Sym::ToStringTag, "Promise", crate::CONFIG);
    let r = ctx.method(&ctor, K::resolve, 1, |ctx, this, args| {
        if !this.is_object() {
            return Err(ctx.type_error("PromiseResolve called on non-object"));
        }
        ctx.promise_resolve(this, args.at(0))
    });
    ctx.realm.set_intr(I::PromiseResolve, &r);
    ctx.method(&ctor, K::reject, 1, |ctx, this, args| {
        let cap = ctx.new_capability(this)?;
        ctx.settle_capability(&cap, Err(args.at(0).clone()))?;
        Ok(cap.promise())
    });
    ctx.method(&ctor, "all", 1, |ctx, this, a| combinator(ctx, this, a.at(0), Combinator::All, false));
    ctx.method(&ctor, "allSettled", 1, |ctx, this, a| combinator(ctx, this, a.at(0), Combinator::AllSettled, false));
    ctx.method(&ctor, "allKeyed", 1, |ctx, this, a| combinator(ctx, this, a.at(0), Combinator::All, true));
    ctx.method(&ctor, "allSettledKeyed", 1, |ctx, this, a| combinator(ctx, this, a.at(0), Combinator::AllSettled, true));
    ctx.method(&ctor, "any", 1, |ctx, this, a| combinator(ctx, this, a.at(0), Combinator::Any, false));
    ctx.method(&ctor, "race", 1, |ctx, this, a| combinator(ctx, this, a.at(0), Combinator::Race, false));
    ctx.method(&ctor, "try", 1, |ctx, this, args| {
        if !this.is_object() {
            return Err(ctx.type_error("Promise.try called on non-object"));
        }
        match ctx.call(args.at(0), &Value::Undefined, args.get(1..).unwrap_or(&[])) {
            Ok(v) => ctx.promise_resolve(this, &v),
            Err(e) if ctx.is_terminated() => Err(e),
            Err(e) => {
                let cap = ctx.new_capability(this)?;
                ctx.settle_capability(&cap, Err(e))?;
                Ok(cap.promise())
            }
        }
    });
    ctx.method(&ctor, "withResolvers", 0, |ctx, this, _| {
        let (p, res, rej) = match ctx.new_capability(this)? {
            Capability::Direct(p) => {
                let (a, b) = ctx.resolving_functions(&p);
                (p.into(), a.into(), b.into())
            }
            Capability::Custom { promise, resolve, reject } => (promise, resolve, reject),
            Capability::None => return Ok(Value::Undefined),
        };
        let o = ctx.new_object();
        ctx.def(&o, K::promise, p, crate::ALL);
        ctx.def(&o, K::resolve, res, crate::ALL);
        ctx.def(&o, K::reject, rej, crate::ALL);
        Ok(o.into())
    });
    ctx.getter(&ctor, Sym::Species, |_, this, _| Ok(this.clone()));
}
