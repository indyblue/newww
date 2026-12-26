//! Generator, async generator and async function prototypes, and their hidden constructors.

use crate::interp::Resume;
use crate::*;

pub(crate) fn init(ctx: &mut Context) {
    let function_ctor = ctx.realm.try_intr(I::Function);
    let kinds: [(&str, I, Option<(I, I)>, function::NativeCtor); 3] = [
        ("GeneratorFunction", I::GeneratorFunctionP, Some((I::GeneratorP, I::IteratorP)), |c, a, nt| {
            c.dynamic_function(a, nt, false, true)
        }),
        (
            "AsyncGeneratorFunction",
            I::AsyncGeneratorFunctionP,
            Some((I::AsyncGeneratorP, I::AsyncIteratorP)),
            |c, a, nt| c.dynamic_function(a, nt, true, true),
        ),
        ("AsyncFunction", I::AsyncFunctionP, None, |c, a, nt| c.dynamic_function(a, nt, true, false)),
    ];
    for (name, fp, inst, ctor_fn) in kinds {
        let proto = ctx.new_object_with_proto(Some(ctx.intr(I::FunctionP)));
        ctx.realm.set_intr(fp, &proto);
        let ctor = ctx.new_ctor(name, 1, ctor_fn);
        if let Some(f) = &function_ctor {
            let _ = ctx.set_proto(&ctor, Some(f.clone()));
        }
        ctx.def(&ctor, K::prototype, &proto, 0);
        ctx.def(&proto, K::constructor, &ctor, CONFIG);
        ctx.def(&proto, Sym::ToStringTag, name, CONFIG);
        let Some((ip, parent)) = inst else { continue };
        let parent = ctx.realm.try_intr(parent).unwrap_or_else(|| ctx.intr(I::ObjectP));
        let iproto = ctx.new_object_with_proto(Some(parent));
        ctx.realm.set_intr(ip, &iproto);
        ctx.def(&proto, K::prototype, &iproto, CONFIG);
        ctx.def(&iproto, K::constructor, &proto, CONFIG);
        ctx.def(&iproto, Sym::ToStringTag, name.replace("Function", ""), CONFIG);
        if ip == I::GeneratorP {
            ctx.methods(&iproto, &[
                ("next", 1, |c, t, a| c.generator_resume(t, Resume::Next, a.at(0).clone())),
                ("return", 1, |c, t, a| c.generator_resume(t, Resume::Return, a.at(0).clone())),
                ("throw", 1, |c, t, a| c.generator_resume(t, Resume::Throw, a.at(0).clone())),
            ]);
        } else {
            ctx.methods(&iproto, &[
                ("next", 1, |c, t, a| Ok(c.async_generator_enqueue(t, Resume::Next, a.at(0).clone()))),
                ("return", 1, |c, t, a| Ok(c.async_generator_enqueue(t, Resume::Return, a.at(0).clone()))),
                ("throw", 1, |c, t, a| Ok(c.async_generator_enqueue(t, Resume::Throw, a.at(0).clone()))),
            ]);
        }
    }
    async_from_sync::init(ctx);
}

/// `%AsyncFromSyncIteratorPrototype%`: lets `for await` and async `yield*` use sync iterators.
pub(crate) mod async_from_sync {
    use crate::iter::IterRecord;
    use crate::*;

    struct Wrapper(IterRecord);
    impl Host for Wrapper {
        fn trace(&self, t: &mut heap::Tracer) {
            t.object(&self.0.iter);
            t.value(&self.0.next);
        }
    }

    pub(crate) fn wrap(ctx: &mut Context, rec: IterRecord) -> JsResult<IterRecord> {
        let proto = ctx.intr(I::AsyncFromSyncIteratorP);
        let iter = ctx.new_host(Wrapper(rec), proto);
        ctx.iterator_direct(iter)
    }

    /// Awaits `result.value`, closing the iterator if that rejects and `close` is set.
    fn continuation(ctx: &mut Context, r: JsResult<Value>, rec: &IterRecord, close: bool) -> Value {
        let p = ctx.new_promise();
        let step = (|| {
            let Value::Object(r) = r? else {
                return Err(ctx.type_error("iterator result is not an object"));
            };
            let done = ctx.get(&r, K::done)?.truthy();
            let v = ctx.get(&r, K::value)?;
            let inner = match ctx.promise_resolve_intrinsic(&v) {
                Ok(p) => p,
                Err(e) => {
                    if !done && close {
                        ctx.iter_close_silent(&rec.iter);
                    }
                    return Err(e);
                }
            };
            Ok((inner, done))
        })();
        match step {
            Err(e) => ctx.reject_promise(&p, e),
            Ok((inner, done)) => {
                let ok = ctx.new_data_function(
                    "",
                    1,
                    |ctx, _, a, d| {
                        if let Value::Object(p) = &d[0] {
                            let r = ctx.iter_result(a.at(0).clone(), d[1].truthy());
                            ctx.resolve_promise(p, r.into());
                        }
                        Ok(Value::Undefined)
                    },
                    vec![Value::from(&p), Value::bool(done)],
                );
                let err = ctx.new_data_function(
                    "",
                    1,
                    |ctx, _, a, d| {
                        if let Value::Object(it) = &d[1] {
                            ctx.iter_close_silent(it);
                        }
                        if let Value::Object(p) = &d[0] {
                            ctx.reject_promise(p, a.at(0).clone());
                        }
                        Ok(Value::Undefined)
                    },
                    vec![Value::from(&p), if done || !close { Value::Undefined } else { Value::from(&rec.iter) }],
                );
                ctx.promise_then(&inner, Some(ok), Some(err));
            }
        }
        p.into()
    }

    fn rec(this: &Value) -> Option<IterRecord> {
        this.as_object()?.host::<Wrapper>().map(|w| w.0.clone())
    }

    pub(super) fn init(ctx: &mut Context) {
        let parent = ctx.realm.try_intr(I::AsyncIteratorP).unwrap_or_else(|| ctx.intr(I::ObjectP));
        let p = ctx.new_object_with_proto(Some(parent));
        ctx.realm.set_intr(I::AsyncFromSyncIteratorP, &p);
        ctx.method(&p, K::next, 1, |ctx, this, args| {
            let Some(r) = rec(this) else { return Ok(Value::Undefined) };
            let v = ctx.call(&r.next, &Value::from(&r.iter), &args[..args.len().min(1)]);
            Ok(continuation(ctx, v, &r, true))
        });
        ctx.method(&p, K::r#return, 1, |ctx, this, args| {
            let Some(r) = rec(this) else { return Ok(Value::Undefined) };
            let it = Value::from(&r.iter);
            let v = match ctx.get_method(&it, K::r#return) {
                Ok(None) => {
                    let p = ctx.new_promise();
                    let res = ctx.iter_result(args.at(0).clone(), true);
                    ctx.resolve_promise(&p, res.into());
                    return Ok(p.into());
                }
                Ok(Some(f)) => ctx.call(&f.into(), &it, &args[..args.len().min(1)]),
                Err(e) => Err(e),
            };
            Ok(continuation(ctx, v, &r, false))
        });
        ctx.method(&p, K::throw, 1, |ctx, this, args| {
            let Some(r) = rec(this) else { return Ok(Value::Undefined) };
            let it = Value::from(&r.iter);
            let v = match ctx.get_method(&it, K::throw) {
                Ok(None) => match ctx.iter_close(&r.iter) {
                    Ok(()) => Err(ctx.type_error("The iterator does not provide a 'throw' method")),
                    Err(e) => Err(e),
                },
                Ok(Some(f)) => ctx.call(&f.into(), &it, &args[..args.len().min(1)]),
                Err(e) => Err(e),
            };
            Ok(continuation(ctx, v, &r, true))
        });
    }
}
