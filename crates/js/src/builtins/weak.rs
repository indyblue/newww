//! WeakMap, WeakSet, WeakRef and FinalizationRegistry.

use super::collections::{add_entries, adder, callable};
use crate::context::SymbolRegistry;
use crate::heap::{self, Tracer, WeakKey};
use crate::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

/// Payload of WeakMap (`SET` false) and WeakSet (`SET` true). Values live with their key, see
/// `heap.rs`. Symbols have no identity the collector tracks, so symbol keys are kept.
struct WeakColl<const SET: bool> {
    id: u64,
    used: Cell<bool>,
    symbols: RefCell<HashMap<Atom, Value>>,
}
type WeakMapData = WeakColl<false>;
type WeakSetData = WeakColl<true>;

impl<const SET: bool> Host for WeakColl<SET> {
    fn trace(&self, t: &mut Tracer) {
        self.symbols.borrow().values().for_each(|v| t.value(v));
    }
    fn clear(&self) {
        drop(self.symbols.take());
    }
    fn class_name(&self) -> &'static str {
        if SET { "WeakSet" } else { "WeakMap" }
    }
}
impl<const SET: bool> Drop for WeakColl<SET> {
    fn drop(&mut self) {
        if self.used.get() {
            heap::drop_weak_id(self.id);
        }
    }
}

/// CanBeHeldWeakly.
fn weak_key(v: &Value) -> bool {
    match v {
        Value::Object(_) => true,
        Value::Symbol(a) => !a.is_registered_symbol(),
        _ => false,
    }
}

impl<const SET: bool> WeakColl<SET> {
    fn new() -> Self {
        WeakColl { id: heap::new_weak_id(), used: Cell::new(false), symbols: RefCell::default() }
    }
    fn get(&self, k: &Value) -> Option<Value> {
        match k {
            Value::Object(o) => o.weak_get(self.id),
            Value::Symbol(a) => self.symbols.borrow().get(a).cloned(),
            _ => None,
        }
    }
    fn set(&self, ctx: &mut Context, k: &Value, v: Value) -> JsResult<()> {
        self.check_key(ctx, k)?;
        match k {
            Value::Object(o) => {
                self.used.set(true);
                o.weak_set(self.id, v);
            }
            Value::Symbol(a) => {
                let old = self.symbols.borrow_mut().insert(a.clone(), v);
                drop(old);
            }
            _ => {}
        }
        Ok(())
    }
    fn delete(&self, k: &Value) -> bool {
        match k {
            Value::Object(o) => o.weak_remove(self.id),
            Value::Symbol(a) => {
                let old = self.symbols.borrow_mut().remove(a);
                old.is_some()
            }
            _ => false,
        }
    }
    fn check_key(&self, ctx: &mut Context, k: &Value) -> JsResult<()> {
        if weak_key(k) {
            return Ok(());
        }
        let class = self.class_name();
        Err(ctx.type_error(&format!("Invalid value used as {class} key: {k:?}")))
    }
}

fn this_weak<'a, const SET: bool>(ctx: &mut Context, this: &'a Value, name: &str) -> JsResult<&'a WeakColl<SET>> {
    if let Value::Object(o) = this
        && let Some(c) = o.host::<WeakColl<SET>>()
    {
        return Ok(c);
    }
    let class = if SET { "WeakSet" } else { "WeakMap" };
    Err(ctx.type_error(&format!("{class}.prototype.{name} called on incompatible receiver {this:?}")))
}

fn has<const SET: bool>(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let c: &WeakColl<SET> = this_weak(ctx, this, "has")?;
    Ok(c.get(args.at(0)).is_some().into())
}
fn delete<const SET: bool>(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let c: &WeakColl<SET> = this_weak(ctx, this, "delete")?;
    Ok(c.delete(args.at(0)).into())
}

// ---------------------------------------------------------------- WeakMap

fn weak_map_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    if nt.is_none() {
        return Err(ctx.type_error("Constructor WeakMap requires 'new'"));
    }
    let proto = ctx.proto_from_ctor(nt, I::WeakMapP)?;
    let map = ctx.new_host(WeakMapData::new(), proto);
    let this = Value::Object(map.clone());
    if !args.at(0).is_nullish() {
        let f = adder(ctx, &map, K::set)?;
        add_entries(ctx, args.at(0), |ctx, k, v| ctx.call(&f, &this, &[k, v]).map(drop))?;
    }
    Ok(this)
}
fn weak_map_get(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let m: &WeakMapData = this_weak(ctx, this, "get")?;
    Ok(m.get(args.at(0)).unwrap_or_default())
}
fn weak_map_set(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let m: &WeakMapData = this_weak(ctx, this, "set")?;
    m.set(ctx, args.at(0), args.at(1).clone())?;
    Ok(this.clone())
}
fn weak_map_get_or_insert(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let m: &WeakMapData = this_weak(ctx, this, "getOrInsert")?;
    if let Some(v) = m.get(args.at(0)) {
        return Ok(v);
    }
    m.set(ctx, args.at(0), args.at(1).clone())?;
    Ok(args.at(1).clone())
}
fn weak_map_get_or_insert_computed(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let m: &WeakMapData = this_weak(ctx, this, "getOrInsertComputed")?;
    m.check_key(ctx, args.at(0))?;
    callable(ctx, args.at(1))?;
    if let Some(v) = m.get(args.at(0)) {
        return Ok(v);
    }
    let v = ctx.call(args.at(1), &Value::Undefined, std::slice::from_ref(args.at(0)))?;
    m.set(ctx, args.at(0), v.clone())?;
    Ok(v)
}

// ---------------------------------------------------------------- WeakSet

fn weak_set_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    if nt.is_none() {
        return Err(ctx.type_error("Constructor WeakSet requires 'new'"));
    }
    let proto = ctx.proto_from_ctor(nt, I::WeakSetP)?;
    let set = ctx.new_host(WeakSetData::new(), proto);
    let this = Value::Object(set.clone());
    if !args.at(0).is_nullish() {
        let f = adder(ctx, &set, K::add)?;
        ctx.for_each_of(args.at(0), |ctx, v| ctx.call(&f, &this, &[v]).map(drop))?;
    }
    Ok(this)
}
fn weak_set_add(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s: &WeakSetData = this_weak(ctx, this, "add")?;
    s.set(ctx, args.at(0), Value::TRUE)?;
    Ok(this.clone())
}

// ---------------------------------------------------------------- WeakRef

struct WeakRefData(WeakKey);
impl Host for WeakRefData {
    fn class_name(&self) -> &'static str {
        "WeakRef"
    }
}

/// AddToKeptObjects.
fn keep_alive(ctx: &mut Context, v: &Value) {
    if !ctx.kept_alive.last().is_some_and(|l| l.strict_eq(v)) {
        ctx.kept_alive.push(v.clone());
    }
}

fn weak_ref_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    if nt.is_none() {
        return Err(ctx.type_error("Constructor WeakRef requires 'new'"));
    }
    let Some(key) = WeakKey::new(args.at(0)).filter(|_| weak_key(args.at(0))) else {
        return Err(ctx.type_error("WeakRef: target must be an object or a non-registered symbol"));
    };
    let proto = ctx.proto_from_ctor(nt, I::WeakRefP)?;
    keep_alive(ctx, args.at(0));
    Ok(ctx.new_host(WeakRefData(key), proto).into())
}
fn weak_ref_deref(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    if let Value::Object(o) = this
        && let Some(r) = o.host::<WeakRefData>()
    {
        let v = r.0.upgrade();
        if let Some(v) = &v {
            keep_alive(ctx, v);
        }
        return Ok(v.unwrap_or_default());
    }
    Err(ctx.type_error(&format!("WeakRef.prototype.deref called on incompatible receiver {this:?}")))
}

// ---------------------------------------------------------------- FinalizationRegistry

struct RegistryData {
    cleanup: Object,
    /// Context it was made in, by its symbol registry. Others on the same thread share the heap.
    owner: Weak<SymbolRegistry>,
    /// Unregister tokens of symbol targets, which are never finalized.
    symbols: RefCell<Vec<WeakKey>>,
}
impl Host for RegistryData {
    fn trace(&self, t: &mut Tracer) {
        t.object(&self.cleanup);
    }
    fn class_name(&self) -> &'static str {
        "FinalizationRegistry"
    }
}

fn registry_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    if nt.is_none() {
        return Err(ctx.type_error("Constructor FinalizationRegistry requires 'new'"));
    }
    let Value::Object(cleanup) = args.at(0) else {
        return Err(ctx.type_error("FinalizationRegistry: cleanup must be callable"));
    };
    callable(ctx, args.at(0))?;
    let proto = ctx.proto_from_ctor(nt, I::FinalizationRegistryP)?;
    let data = RegistryData { cleanup: cleanup.clone(), owner: Rc::downgrade(&ctx.symbol_registry), symbols: RefCell::default() };
    Ok(ctx.new_host(data, proto).into())
}
fn this_registry<'a>(ctx: &mut Context, this: &'a Value) -> JsResult<(&'a Object, &'a RegistryData)> {
    if let Value::Object(o) = this
        && let Some(r) = o.host::<RegistryData>()
    {
        return Ok((o, r));
    }
    Err(ctx.type_error(&format!("receiver {this:?} is not a FinalizationRegistry")))
}
fn registry_register(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, r) = this_registry(ctx, this)?;
    let (target, held, token) = (args.at(0), args.at(1), args.at(2));
    if !weak_key(target) {
        return Err(ctx.type_error("register: invalid target"));
    }
    if target.same_value(held) {
        return Err(ctx.type_error("register: target and holdings must not be same"));
    }
    if !weak_key(token) && !token.is_undefined() {
        return Err(ctx.type_error(&format!("register: invalid unregister token {token:?}")));
    }
    let token = WeakKey::new(token);
    match target {
        Value::Object(t) => t.add_finalizer(o, held.clone(), token),
        _ => r.symbols.borrow_mut().extend(token),
    }
    Ok(Value::Undefined)
}
fn registry_unregister(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, r) = this_registry(ctx, this)?;
    let Some(token) = WeakKey::new(args.at(0)).filter(|_| weak_key(args.at(0))) else {
        return Err(ctx.type_error(&format!("unregister: invalid token {:?}", args.at(0))));
    };
    let mut symbols = r.symbols.borrow_mut();
    let before = symbols.len();
    symbols.retain(|t| *t != token);
    let removed = symbols.len() != before;
    Ok((heap::remove_finalizers(o, &token) || removed).into())
}

/// Whether `ctx` runs the callbacks of this registry, or nobody does any more.
pub(crate) fn runs_finalizers(ctx: &Context, registry: &Object) -> bool {
    registry.host::<RegistryData>().is_none_or(|r| r.owner.upgrade().is_none_or(|o| Rc::ptr_eq(&o, &ctx.symbol_registry)))
}
/// Calls the cleanup function for one dead target.
pub(crate) fn run_finalizer(ctx: &mut Context, registry: &Object, held: Value) -> JsResult<()> {
    if let Some(r) = registry.host::<RegistryData>()
        && r.owner.strong_count() > 0
    {
        ctx.call(&Value::Object(r.cleanup.clone()), &Value::Undefined, &[held])?;
    }
    Ok(())
}

pub(crate) fn init(ctx: &mut Context) {
    let (_, p) = ctx.new_class("WeakMap", 0, weak_map_ctor, I::ObjectP, Some(I::WeakMapP));
    ctx.methods(
        &p,
        &[
            ("delete", 1, delete::<false>),
            ("get", 1, weak_map_get),
            ("set", 2, weak_map_set),
            ("has", 1, has::<false>),
            ("getOrInsert", 2, weak_map_get_or_insert),
            ("getOrInsertComputed", 2, weak_map_get_or_insert_computed),
        ],
    );
    ctx.def(&p, Sym::ToStringTag, "WeakMap", CONFIG);

    let (_, p) = ctx.new_class("WeakSet", 0, weak_set_ctor, I::ObjectP, Some(I::WeakSetP));
    ctx.methods(&p, &[("delete", 1, delete::<true>), ("has", 1, has::<true>), ("add", 1, weak_set_add)]);
    ctx.def(&p, Sym::ToStringTag, "WeakSet", CONFIG);

    let (_, p) = ctx.new_class("WeakRef", 1, weak_ref_ctor, I::ObjectP, Some(I::WeakRefP));
    ctx.method(&p, "deref", 0, weak_ref_deref);
    ctx.def(&p, Sym::ToStringTag, "WeakRef", CONFIG);

    let (_, p) =
        ctx.new_class("FinalizationRegistry", 1, registry_ctor, I::ObjectP, Some(I::FinalizationRegistryP));
    ctx.methods(&p, &[("register", 2, registry_register), ("unregister", 1, registry_unregister)]);
    ctx.def(&p, Sym::ToStringTag, "FinalizationRegistry", CONFIG);
}
