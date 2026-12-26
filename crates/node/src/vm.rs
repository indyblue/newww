//! Binding for `vm`: scripts in this realm or in another one.

use crate::util::{coded_error, functions, string_arg, utf8};
use nw_js::{Args, CONFIGURABLE, Context, Desc, Exotic, Host, I, JsResult, Object, Prop, PropKey, Realm, Slot, Value, WRITABLE};
use nw_js::heap::Tracer;
use std::rc::Rc;
use std::time::{Duration, Instant};

struct RealmHandle(Rc<Realm>);
impl Host for RealmHandle {
    fn trace(&self, t: &mut Tracer) {
        t.realm(&self.0);
    }
}

/// The global object of a context: properties are those of the object given to `createContext`,
/// before the built-in ones.
struct ContextGlobal(Object);

impl ContextGlobal {
    /// The sandbox or a prototype of it that has the property, except for `Object.prototype`.
    fn owner(&self, ctx: &mut Context, key: &PropKey) -> JsResult<Option<(Object, Prop)>> {
        let mut o = self.0.clone();
        loop {
            if let Some(p) = ctx.get_own(&o, key)? {
                return Ok(Some((o, p)));
            }
            match ctx.get_proto(&o)? {
                Some(next) if ctx.get_proto(&next)?.is_some() => o = next,
                _ => return Ok(None),
            }
        }
    }
}
impl Host for ContextGlobal {
    fn trace(&self, t: &mut Tracer) {
        t.object(&self.0);
    }
    fn exotic(&self) -> Option<&dyn Exotic> {
        Some(self)
    }
}
impl Exotic for ContextGlobal {
    fn get_own(&self, ctx: &mut Context, global: &Object, key: &PropKey) -> JsResult<Option<Prop>> {
        let Some((_, p)) = self.owner(ctx, key)? else { return Ok(None) };
        let v = ctx.get(&self.0, key)?;
        // The sandbox means the global object inside.
        let v = if v.as_object() == Some(&self.0) { global.clone().into() } else { v };
        // Accessors look like values, which may change at any time.
        Ok(Some(Prop::data(v, if matches!(p.slot, Slot::Accessor(_)) { p.flags | WRITABLE | CONFIGURABLE } else { p.flags })))
    }
    fn set(&self, ctx: &mut Context, _: &Object, key: &PropKey, v: &Value) -> JsResult<Option<bool>> {
        ctx.set_with(&self.0, key, v.clone(), None).map(Some)
    }
    fn define(&self, ctx: &mut Context, _: &Object, key: &PropKey, d: &Desc) -> JsResult<Option<bool>> {
        // Declared variables come as not configurable, but Node lets go of them.
        let variable = (d.writable, d.enumerable, d.configurable) == (Some(true), Some(true), Some(false));
        let configurable = if variable { Some(true) } else { d.configurable };
        ctx.define_own(&self.0, key, Desc { configurable, ..d.clone() }).map(Some)
    }
    fn delete(&self, ctx: &mut Context, _: &Object, key: &PropKey) -> JsResult<Option<bool>> {
        if ctx.get_own(&self.0, key)?.is_none() {
            return Ok(None);
        }
        ctx.delete(&self.0, key).map(Some)
    }
    fn keys(&self, ctx: &mut Context, _: &Object) -> JsResult<Vec<PropKey>> {
        ctx.own_keys(&self.0)
    }
}

/// A realm whose global object shows the properties of `sandbox`, if there is one.
fn new_realm(ctx: &mut Context, sandbox: Option<Object>) -> JsResult<Rc<Realm>> {
    let r = ctx.new_realm();
    let Some(sandbox) = sandbox else { return Ok(r) };
    let global = ctx.new_host(ContextGlobal(sandbox), r.intr(I::ObjectP));
    r.set_global(global);
    Ok(r)
}

fn realm(ctx: &mut Context, v: &Value) -> JsResult<Rc<Realm>> {
    match v.as_object().and_then(|o| o.host::<RealmHandle>()) {
        Some(r) => Ok(r.0.clone()),
        None => Err(ctx.type_error("not a realm")),
    }
}
/// Runs `f`, stopping scripts after `ms`.
fn with_timeout(ctx: &mut Context, ms: f64, f: impl FnOnce(&mut Context) -> JsResult<Value>) -> JsResult<Value> {
    if ms.is_nan() || ms <= 0.0 {
        return f(ctx);
    }
    let deadline = Instant::now() + Duration::from_secs_f64(ms / 1000.0);
    let outer = ctx.interrupt.take();
    let before = outer.clone();
    ctx.interrupt = Some(Rc::new(move || Instant::now() >= deadline || before.as_ref().is_some_and(|f| f())));
    let r = f(ctx);
    ctx.interrupt = outer;
    // Stopped from further out, it stays stopped.
    if r.is_err() && ctx.is_terminated() && !ctx.interrupt.clone().is_some_and(|f| f()) {
        ctx.reset_termination();
        return Err(coded_error(ctx, "ERR_SCRIPT_EXECUTION_TIMEOUT", &format!("Script execution timed out after {ms}ms")));
    }
    r
}

pub(crate) fn native(ctx: &mut Context) -> JsResult<Object> {
    Ok(functions(ctx, &[
        // (sandbox?)
        ("newRealm", 1, |ctx, _, args| {
            let r = new_realm(ctx, args.at(0).as_object().cloned())?;
            Ok(ctx.new_host(RealmHandle(r), ctx.intr(I::ObjectP)).into())
        }),
        ("global", 1, |ctx, _, args| {
            let r = realm(ctx, args.at(0))?;
            Ok(ctx.with_realm(&r, |ctx| ctx.global()).into())
        }),
        // (code, file name, realm | undefined, timeout)
        ("run", 4, |ctx, _, args| {
            let Value::String(code) = args.at(0) else { return Err(ctx.type_error("code must be a string")) };
            let (code, name) = (utf8(code), string_arg(ctx, args.at(1))?);
            let ms = ctx.to_number(args.at(3))?;
            if args.at(2).is_undefined() {
                return with_timeout(ctx, ms, |ctx| ctx.eval(&code, &name));
            }
            let r = realm(ctx, args.at(2))?;
            with_timeout(ctx, ms, |ctx| ctx.with_realm(&r, |ctx| ctx.eval(&code, &name)))
        }),
        // Throws if the code does not parse.
        ("check", 1, |ctx, _, args| {
            let code = string_arg(ctx, args.at(0))?;
            ctx.parse_only(code.as_bytes(), false)?;
            Ok(Value::Undefined)
        }),
        // (parameter names, body, file name, realm | undefined)
        ("compileFunction", 4, |ctx, _, args| {
            let params: Vec<String> = ctx.list_from_array_like(args.at(0))?.iter().map(|v| string_arg(ctx, v)).collect::<JsResult<_>>()?;
            let params: Vec<&str> = params.iter().map(String::as_str).collect();
            let (code, name) = (string_arg(ctx, args.at(1))?, string_arg(ctx, args.at(2))?);
            if args.at(3).is_undefined() {
                return Ok(ctx.compile_function(&params, code.as_bytes(), &name)?.into());
            }
            let r = realm(ctx, args.at(3))?;
            Ok(ctx.with_realm(&r, |ctx| ctx.compile_function(&params, code.as_bytes(), &name))?.into())
        }),
    ]))
}
