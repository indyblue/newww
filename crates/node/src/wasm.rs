//! Binding for `WebAssembly`, over the interpreter `wasmi`. Only with the `wasm` feature.
//!
//! All modules of a context share one store. While JS runs, nothing borrows it: calls of
//! imports suspend the WebAssembly call and resume it with the results. Running out of fuel
//! suspends too, which is when interrupts are looked at.

use crate::event_loop::{EventLoop, enter};
use crate::util::{bytes_arg, functions, string_arg};
use nw_js::convert::bigint_to_u64;
use nw_js::typed::ExternalMem;
use nw_js::{Args, Context, Host, I, JsResult, Kind, Object, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use wasmi::errors::HostError;
use wasmi::{
    CompilationMode, Config, Engine, Error, Extern, ExternRef, ExternType, F32, F64, Func, FuncType, Global, Instance,
    Memory, MemoryType, Module, Mutability, Nullable, Ref, RefType, ResumableCall, Store, Table, TableType, TrapCode, Val,
    ValType,
};

/// Fuel between two looks at interrupts, some milliseconds' worth.
const SLICE: u64 = 2_000_000;
/// Name under which a module's start function is exported, so that it can be suspended as well.
const START: &str = "\0start";

struct State {
    engine: Engine,
    store: RefCell<Store<()>>,
    /// Functions, memories, tables and globals known to JS, which uses indexes into this.
    items: RefCell<Vec<Extern>>,
    /// Finds items again, by the only thing that tells handles apart: what `Debug` prints.
    ids: RefCell<HashMap<String, u32>>,
    /// Function objects by item, and items by the address of their function object.
    functions: RefCell<HashMap<u32, Object>>,
    exported: RefCell<HashMap<usize, u32>>,
    /// Imported JS functions, and which items are just those.
    imports: RefCell<Vec<Value>>,
    direct: RefCell<HashMap<u32, usize>>,
    /// The `buffer` of each memory that JS has asked for.
    buffers: RefCell<HashMap<u32, (Object, usize)>>,
    /// JS values inside WebAssembly, and where objects are among them.
    values: RefCell<Vec<Value>>,
    value_ids: RefCell<HashMap<usize, ExternRef>>,
    /// CompileError, LinkError, RuntimeError
    errors: RefCell<Vec<Object>>,
}
#[derive(Clone, Copy)]
enum Failure {
    Compile,
    Link,
    Runtime,
}

fn engine() -> Engine {
    let mut config = Config::default();
    config.consume_fuel(true).compilation_mode(CompilationMode::LazyTranslation);
    Engine::new(&config)
}
fn state(ctx: &mut Context) -> Rc<State> {
    if let Some(s) = ctx.data::<State>() {
        return s;
    }
    let engine = engine();
    let s = Rc::new(State {
        store: RefCell::new(Store::new(&engine, ())),
        engine,
        items: RefCell::default(),
        ids: RefCell::default(),
        functions: RefCell::default(),
        exported: RefCell::default(),
        imports: RefCell::default(),
        direct: RefCell::default(),
        buffers: RefCell::default(),
        values: RefCell::default(),
        value_ids: RefCell::default(),
        errors: RefCell::default(),
    });
    ctx.set_data(s.clone());
    s
}

fn failure(ctx: &mut Context, s: &State, kind: Failure, msg: &str) -> Value {
    let class = s.errors.borrow().get(kind as usize).cloned();
    match class {
        Some(c) => ctx.construct(&c, &[msg.into()], None).unwrap_or_else(|e| e),
        None => ctx.error(msg),
    }
}
/// What went wrong while running, in V8's words.
fn trap(ctx: &mut Context, s: &State, e: &Error, otherwise: Failure) -> Value {
    let msg = match e.as_trap_code() {
        Some(TrapCode::StackOverflow) => return ctx.range_error("Maximum call stack size exceeded"),
        Some(TrapCode::UnreachableCodeReached) => "unreachable",
        Some(TrapCode::MemoryOutOfBounds) => "memory access out of bounds",
        Some(TrapCode::TableOutOfBounds) => "table index is out of bounds",
        Some(TrapCode::IndirectCallToNull | TrapCode::BadSignature) => "null function or function signature mismatch",
        Some(TrapCode::IntegerDivisionByZero) => "divide by zero",
        Some(TrapCode::IntegerOverflow) => "divide result unrepresentable",
        Some(TrapCode::BadConversionToInteger) => "float unrepresentable in integer range",
        _ => return failure(ctx, s, otherwise, &e.to_string()),
    };
    failure(ctx, s, Failure::Runtime, msg)
}

// ---------------------------------------------------------------- values

impl State {
    fn id(&self, x: Extern) -> u32 {
        let key = format!("{x:?}");
        if let Some(id) = self.ids.borrow().get(&key) {
            return *id;
        }
        let mut items = self.items.borrow_mut();
        let id = items.len() as u32;
        items.push(x);
        self.ids.borrow_mut().insert(key, id);
        id
    }
    fn item(&self, ctx: &mut Context, v: &Value) -> JsResult<(u32, Extern)> {
        let id = ctx.to_u32(v)?;
        let x = self.items.borrow().get(id as usize).cloned();
        x.map(|x| (id, x)).ok_or_else(|| ctx.type_error("not a WebAssembly object"))
    }
    /// The function object for an item, always the same one.
    fn function(&self, ctx: &mut Context, f: Func) -> Object {
        let id = self.id(Extern::Func(f));
        if let Some(o) = self.functions.borrow().get(&id) {
            return o.clone();
        }
        let params = f.ty(&*self.store.borrow()).params().len() as u32;
        let o = ctx.new_data_function(&id.to_string(), params, |ctx, _, args, data| call(ctx, data.at(0), args), vec![id.into()]);
        self.exported.borrow_mut().insert(o.addr(), id);
        self.functions.borrow_mut().insert(id, o.clone());
        o
    }
    fn to_js(&self, ctx: &mut Context, v: &Val) -> Value {
        match v {
            Val::I32(n) => (*n).into(),
            Val::I64(n) => Value::bigint((*n).into()),
            Val::F32(n) => Value::num(f32::from(*n).into()),
            Val::F64(n) => Value::num((*n).into()),
            Val::FuncRef(Nullable::Val(f)) => self.function(ctx, *f).into(),
            Val::ExternRef(Nullable::Val(r)) => {
                let store = self.store.borrow();
                let index = r.data(&*store).downcast_ref::<usize>().copied();
                index.and_then(|i| self.values.borrow().get(i).cloned()).unwrap_or(Value::Undefined)
            }
            _ => Value::Null,
        }
    }
    fn to_wasm(&self, ctx: &mut Context, v: &Value, ty: ValType) -> JsResult<Val> {
        Ok(match ty {
            ValType::I32 => Val::I32(ctx.to_i32(v)?),
            ValType::I64 => Val::I64(bigint_to_u64(&*ctx.to_bigint(v)?) as i64),
            ValType::F32 => Val::F32(F32::from(ctx.to_number(v)? as f32)),
            ValType::F64 => Val::F64(F64::from(ctx.to_number(v)?)),
            ValType::V128 => return Err(ctx.type_error("v128 values cannot be passed to or from JavaScript")),
            ValType::FuncRef => match self.reference(ctx, v, RefType::Func)? {
                Ref::Func(f) => Val::FuncRef(f),
                Ref::Extern(r) => Val::ExternRef(r),
            },
            ValType::ExternRef => match self.reference(ctx, v, RefType::Extern)? {
                Ref::Func(f) => Val::FuncRef(f),
                Ref::Extern(r) => Val::ExternRef(r),
            },
        })
    }
    fn reference(&self, ctx: &mut Context, v: &Value, ty: RefType) -> JsResult<Ref> {
        if v.is_null() {
            return Ok(Ref::null(ty));
        }
        if ty == RefType::Func {
            return match self.exported_func(v) {
                Some(f) => Ok(Ref::Func(Nullable::Val(f))),
                None => Err(ctx.type_error("WebAssembly objects are opaque: function-typed object expected")),
            };
        }
        let addr = v.as_object().map(Object::addr);
        if let Some(r) = addr.and_then(|a| self.value_ids.borrow().get(&a).copied()) {
            return Ok(Ref::Extern(Nullable::Val(r)));
        }
        let mut values = self.values.borrow_mut();
        let r = ExternRef::new(&mut *self.store.borrow_mut(), values.len());
        // Kept for good, as the store never forgets a reference either.
        values.push(v.clone());
        if let Some(a) = addr {
            self.value_ids.borrow_mut().insert(a, r);
        }
        Ok(Ref::Extern(Nullable::Val(r)))
    }
    fn exported_func(&self, v: &Value) -> Option<Func> {
        let id = *self.exported.borrow().get(&v.as_object()?.addr())?;
        self.items.borrow().get(id as usize).cloned()?.into_func()
    }
    /// Memories that grew get a new `buffer`; the old one is detached.
    fn check_buffers(&self) {
        let (items, store) = (self.items.borrow(), self.store.borrow());
        self.buffers.borrow_mut().retain(|id, o| {
            let (Some(Extern::Memory(m)), Kind::ArrayBuffer(b)) = (items.get(*id as usize), &o.0.kind()) else { return false };
            let same = m.data_size(&*store) == o.1;
            if !same {
                b.detach();
            }
            same
        });
    }
    fn buffer(self: &Rc<State>, ctx: &mut Context, id: u32, memory: Memory) -> Object {
        self.check_buffers();
        if let Some((o, _)) = self.buffers.borrow().get(&id) {
            return o.clone();
        }
        let len = memory.data_size(&*self.store.borrow());
        let o = ctx.new_external_buffer(Rc::new(Shown { state: Rc::downgrade(self), memory, len }));
        self.buffers.borrow_mut().insert(id, (o.clone(), len));
        o
    }
}
/// A memory as the contents of an ArrayBuffer.
struct Shown {
    state: Weak<State>,
    memory: Memory,
    len: usize,
}
impl ExternalMem for Shown {
    fn with(&self, f: &mut dyn FnMut(&mut [u8])) {
        match self.state.upgrade() {
            Some(s) => f(&mut self.memory.data_mut(&mut *s.store.borrow_mut())[..self.len]),
            None => f(&mut []),
        }
    }
}

// ---------------------------------------------------------------- calls

/// Suspends a WebAssembly call where it wants to run a JS function.
#[derive(Debug)]
struct Import {
    index: usize,
    args: Vec<Val>,
}
impl std::fmt::Display for Import {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "call of import {}", self.index)
    }
}
impl HostError for Import {}

fn call_import(ctx: &mut Context, s: &State, call: &Import, results: &[ValType]) -> JsResult<Vec<Val>> {
    let f = s.imports.borrow()[call.index].clone();
    let args: Vec<Value> = call.args.iter().map(|v| s.to_js(ctx, v)).collect();
    let r = ctx.call(&f, &Value::Undefined, &args)?;
    match results {
        [] => Ok(Vec::new()),
        [ty] => Ok(vec![s.to_wasm(ctx, &r, *ty)?]),
        list => {
            let values = ctx.iterate_to_vec(&r)?;
            if values.len() != list.len() {
                return Err(ctx.type_error("multi-return length mismatch"));
            }
            values.iter().zip(list).map(|(v, ty)| s.to_wasm(ctx, v, *ty)).collect()
        }
    }
}

/// Calls the function `id` with JS values.
fn call(ctx: &mut Context, id: &Value, args: &[Value]) -> JsResult<Value> {
    let s = state(ctx);
    let (id, item) = s.item(ctx, id)?;
    let Some(func) = item.into_func() else { return Err(ctx.type_error("not a WebAssembly function")) };
    let ty = func.ty(&*s.store.borrow());
    let params = ty.params().iter().enumerate().map(|(i, ty)| s.to_wasm(ctx, args.at(i), *ty)).collect::<JsResult<Vec<_>>>()?;
    let direct = s.direct.borrow().get(&id).copied();
    let out = match direct {
        Some(index) => call_import(ctx, &s, &Import { index, args: params }, ty.results())?,
        None => run(ctx, &s, func, &params, ty.results())?,
    };
    match &*out {
        [] => Ok(Value::Undefined),
        [v] => Ok(s.to_js(ctx, v)),
        list => {
            let list = list.iter().map(|v| s.to_js(ctx, v)).collect();
            Ok(ctx.new_array(list).into())
        }
    }
}
fn run(ctx: &mut Context, s: &State, func: Func, params: &[Val], results: &[ValType]) -> JsResult<Vec<Val>> {
    let mut out: Vec<Val> = results.iter().map(|ty| Val::default_for_ty(*ty)).collect();
    let mut store = s.store.borrow_mut();
    let refuel = |store: &mut Store<()>, least: u64| {
        let _ = store.set_fuel(SLICE.max(least));
    };
    refuel(&mut store, 0);
    let mut state = func.call_resumable(&mut *store, params, &mut out);
    loop {
        state = match state {
            Ok(ResumableCall::Finished) => break,
            Ok(ResumableCall::OutOfFuel(paused)) => {
                if ctx.interrupt.as_ref().is_some_and(|f| f()) {
                    return Err(ctx.terminate());
                }
                refuel(&mut store, paused.required_fuel());
                paused.resume(&mut *store, &mut out)
            }
            Ok(ResumableCall::HostTrap(paused)) => {
                let results = paused.host_func().ty(&*store);
                drop(store);
                s.check_buffers();
                let Some(call) = paused.host_error().downcast_ref::<Import>() else {
                    return Err(ctx.error("WebAssembly stopped for an unknown reason"));
                };
                let values = call_import(ctx, s, call, results.results())?;
                store = s.store.borrow_mut();
                refuel(&mut store, 0);
                paused.resume(&mut *store, &values, &mut out)
            }
            Err(e) => {
                drop(store);
                s.check_buffers();
                return Err(trap(ctx, s, &e, Failure::Runtime));
            }
        };
    }
    drop(store);
    s.check_buffers();
    Ok(out)
}

// ---------------------------------------------------------------- modules

struct ModuleObject {
    module: Module,
    bytes: Vec<u8>,
    /// Names of the exports in the module's order, which `wasmi` does not keep.
    exports: Vec<String>,
}
impl ModuleObject {
    fn exports(&self) -> impl Iterator<Item = (&str, ExternType)> {
        self.exports.iter().filter_map(|n| Some((n.as_str(), self.module.get_export(n)?)))
    }
}
impl Host for ModuleObject {
    fn class_name(&self) -> &'static str {
        "WebAssembly.Module"
    }
}

/// Reads an unsigned LEB128 number.
fn leb(b: &[u8], at: &mut usize) -> Option<usize> {
    let mut n = 0u64;
    for shift in (0..35).step_by(7) {
        let byte = *b.get(*at)?;
        *at += 1;
        n |= u64::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return usize::try_from(n).ok();
        }
    }
    None
}
fn put_leb(out: &mut Vec<u8>, mut n: usize) {
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}
/// The sections of a module: (id, contents). None for what is not even that.
fn sections(b: &[u8]) -> Option<Vec<(u8, &[u8])>> {
    let (mut at, mut list) = (8, Vec::new());
    while at < b.len() {
        let id = b[at];
        at += 1;
        let size = leb(b, &mut at)?;
        list.push((id, b.get(at..at.checked_add(size)?)?));
        at += size;
    }
    Some(list)
}
const EXPORTS: u8 = 7;
const START_SECTION: u8 = 8;

fn export_names(b: &[u8]) -> Option<Vec<String>> {
    let list = sections(b)?;
    let Some((_, data)) = list.iter().find(|s| s.0 == EXPORTS) else { return Some(Vec::new()) };
    let mut at = 0;
    let count = leb(data, &mut at)?;
    let mut names = Vec::new();
    for _ in 0..count {
        let size = leb(data, &mut at)?;
        names.push(String::from_utf8(data.get(at..at.checked_add(size)?)?.to_vec()).ok()?);
        at += size + 1;
        leb(data, &mut at)?;
    }
    Some(names)
}
/// Turns the start function into an export, for us to call.
fn export_start(b: &[u8]) -> Option<Vec<u8>> {
    let list = sections(b)?;
    let start = list.iter().find(|s| s.0 == START_SECTION)?.1;
    let old = list.iter().find(|s| s.0 == EXPORTS).map_or(&[0][..], |s| s.1);
    let mut at = 0;
    let count = leb(old, &mut at)?;
    let mut exports = Vec::new();
    put_leb(&mut exports, count + 1);
    exports.extend_from_slice(&old[at..]);
    put_leb(&mut exports, START.len());
    exports.extend_from_slice(START.as_bytes());
    exports.push(0);
    exports.extend_from_slice(start);
    let mut out = b.get(..8)?.to_vec();
    for (id, data) in list {
        let (id, data) = match id {
            EXPORTS => continue,
            // Exports come right before the start function.
            START_SECTION => (EXPORTS, &*exports),
            id => (id, data),
        };
        out.push(id);
        put_leb(&mut out, data.len());
        out.extend_from_slice(data);
    }
    Some(out)
}
fn compile(engine: &Engine, bytes: Vec<u8>) -> Result<ModuleObject, String> {
    let changed = export_start(&bytes);
    let module = Module::new(engine, changed.as_deref().unwrap_or(&bytes)).map_err(|e| e.to_string())?;
    if let Some(ExternType::Func(f)) = module.get_export(START)
        && !(f.params().is_empty() && f.results().is_empty())
    {
        return Err("invalid start function type".into());
    }
    let exports = export_names(&bytes).unwrap_or_default();
    Ok(ModuleObject { module, bytes, exports })
}
fn module<'a>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a ModuleObject> {
    let m = v.as_object().and_then(|o| o.host::<ModuleObject>());
    m.ok_or_else(|| ctx.type_error("Argument 0 must be a WebAssembly.Module"))
}
fn new_module(ctx: &mut Context, m: Result<ModuleObject, String>) -> JsResult<Value> {
    let s = state(ctx);
    match m {
        Ok(m) => Ok(ctx.new_host(m, ctx.intr(I::ObjectP)).into()),
        Err(e) => Err(failure(ctx, &s, Failure::Compile, &e)),
    }
}
fn kind(ty: &ExternType) -> &'static str {
    match ty {
        ExternType::Func(_) => "function",
        ExternType::Table(_) => "table",
        ExternType::Memory(_) => "memory",
        ExternType::Global(_) => "global",
    }
}
fn strings(ctx: &Context, list: &[&str]) -> Value {
    ctx.new_array(list.iter().map(|s| (*s).into()).collect()).into()
}

/// (module, imports) -> [[name, kind, item | function]]. Imports are functions, numbers for
/// constant globals, or `[item]` for the rest, in the module's order.
fn instantiate(ctx: &mut Context, args: &[Value]) -> JsResult<Value> {
    let (s, m) = (state(ctx), module(ctx, args.at(0))?);
    let given = ctx.list_from_array_like(args.at(1))?;
    let mut imports = Vec::new();
    for (import, v) in m.module.imports().zip(&given) {
        let link = |ctx: &mut Context, want: &str| {
            let msg = format!("Import \"{}\" \"{}\": {want}", import.module(), import.name());
            Err(failure(ctx, &s, Failure::Link, &msg))
        };
        let x = match import.ty() {
            ExternType::Func(_) if !v.is_callable() => return link(ctx, "function import requires a callable"),
            ExternType::Func(ty) => Extern::Func(match s.exported_func(v) {
                Some(f) => f,
                None => import_function(&s, ty, v),
            }),
            ExternType::Global(ty) if !v.is_object() => {
                let fits = match ty.content() {
                    ValType::I64 => matches!(v, Value::BigInt(_)),
                    ValType::I32 | ValType::F32 | ValType::F64 => v.is_number(),
                    _ => true,
                };
                if ty.mutability().is_mut() || !fits {
                    return link(ctx, "global import must be a number, valid Wasm reference, or WebAssembly.Global object");
                }
                let v = s.to_wasm(ctx, v, ty.content())?;
                Extern::Global(Global::new(&mut *s.store.borrow_mut(), v, Mutability::Const))
            }
            ty => {
                let boxed = v.as_object().filter(|o| o.is_array());
                let item = match boxed {
                    Some(o) => {
                        let id = ctx.get(o, 0u32)?;
                        Some(s.item(ctx, &id)?.1)
                    }
                    None => None,
                };
                match item {
                    Some(x) if kind(&x.ty(&*s.store.borrow())) == kind(ty) => x,
                    _ => return link(ctx, &format!("{0} import must be a WebAssembly.{0} object", kind(ty))),
                }
            }
        };
        imports.push(x);
    }
    let instance = {
        let mut store = s.store.borrow_mut();
        let _ = store.set_fuel(u64::MAX);
        Instance::new(&mut *store, &m.module, &imports)
    };
    let instance = instance.map_err(|e| trap(ctx, &s, &e, Failure::Link))?;
    let start = instance.get_func(&*s.store.borrow(), START);
    if let Some(f) = start {
        run(ctx, &s, f, &[], &[])?;
    }
    let mut list = Vec::new();
    for (name, ty) in m.exports() {
        let Some(x) = instance.get_export(&*s.store.borrow(), name) else { continue };
        let v: Value = match x {
            Extern::Func(f) => s.function(ctx, f).into(),
            x => s.id(x).into(),
        };
        list.push(ctx.new_array(vec![name.into(), kind(&ty).into(), v]).into());
    }
    Ok(ctx.new_array(list).into())
}
fn import_function(s: &State, ty: &FuncType, v: &Value) -> Func {
    let index = s.imports.borrow().len();
    s.imports.borrow_mut().push(v.clone());
    let f = Func::new(&mut *s.store.borrow_mut(), ty.clone(), move |_, args, _| Err(Error::host(Import { index, args: args.to_vec() })));
    let id = s.id(Extern::Func(f));
    s.direct.borrow_mut().insert(id, index);
    f
}

// ---------------------------------------------------------------- memories, tables, globals

fn memory(ctx: &mut Context, s: &State, v: &Value) -> JsResult<(u32, Memory)> {
    let (id, x) = s.item(ctx, v)?;
    x.into_memory().map(|m| (id, m)).ok_or_else(|| ctx.type_error("not a WebAssembly.Memory"))
}
fn table(ctx: &mut Context, s: &State, v: &Value) -> JsResult<Table> {
    s.item(ctx, v)?.1.into_table().ok_or_else(|| ctx.type_error("not a WebAssembly.Table"))
}
fn global(ctx: &mut Context, s: &State, v: &Value) -> JsResult<Global> {
    s.item(ctx, v)?.1.into_global().ok_or_else(|| ctx.type_error("not a WebAssembly.Global"))
}
fn limit(ctx: &mut Context, v: &Value) -> JsResult<Option<u32>> {
    if v.is_undefined() { Ok(None) } else { ctx.to_u32(v).map(Some) }
}
fn ref_type(name: &str) -> RefType {
    if name == "externref" { RefType::Extern } else { RefType::Func }
}
fn ref_val(r: Ref) -> Val {
    match r {
        Ref::Func(f) => Val::FuncRef(f),
        Ref::Extern(r) => Val::ExternRef(r),
    }
}

pub fn native(ctx: &mut Context) -> JsResult<Object> {
    Ok(functions(ctx, &[
        // (CompileError, LinkError, RuntimeError)
        ("setErrors", 3, |ctx, _, args| {
            let s = state(ctx);
            *s.errors.borrow_mut() = args.iter().filter_map(|v| v.as_object().cloned()).collect();
            Ok(Value::Undefined)
        }),
        ("validate", 1, |ctx, _, args| {
            let b = bytes_arg(ctx, args.at(0))?;
            Ok(Module::validate(&state(ctx).engine, &b).is_ok().into())
        }),
        // (bytes, callback(error, module) | undefined)
        ("compile", 2, |ctx, _, args| {
            let b = bytes_arg(ctx, args.at(0))?;
            let engine = state(ctx).engine.clone();
            let cb = args.at(1).clone();
            if cb.is_undefined() {
                return new_module(ctx, compile(&engine, b));
            }
            EventLoop::of(ctx).spawn_blocking(move || compile(&engine, b), move |ctx, m| {
                let args = match new_module(ctx, m) {
                    Ok(m) => [Value::Null, m],
                    Err(e) => [e, Value::Undefined],
                };
                enter(ctx, |ctx| ctx.call(&cb, &Value::Undefined, &args));
            });
            Ok(Value::Undefined)
        }),
        ("isModule", 1, |_, _, args| Ok(args.at(0).as_object().is_some_and(|o| o.host::<ModuleObject>().is_some()).into())),
        // [[module, name, kind]]
        ("imports", 1, |ctx, _, args| {
            let m = module(ctx, args.at(0))?;
            let list = m.module.imports().map(|i| strings(ctx, &[i.module(), i.name(), kind(i.ty())])).collect();
            Ok(ctx.new_array(list).into())
        }),
        // [[name, kind]]
        ("exports", 1, |ctx, _, args| {
            let m = module(ctx, args.at(0))?;
            let list = m.exports().map(|(name, ty)| strings(ctx, &[name, kind(&ty)])).collect();
            Ok(ctx.new_array(list).into())
        }),
        ("customSections", 2, |ctx, _, args| {
            let (m, name) = (module(ctx, args.at(0))?, string_arg(ctx, args.at(1))?);
            let mut found = Vec::new();
            for (_, data) in sections(&m.bytes).unwrap_or_default().into_iter().filter(|s| s.0 == 0) {
                let mut at = 0;
                let size = leb(data, &mut at).unwrap_or(0);
                if data.get(at..at + size) == Some(name.as_bytes()) {
                    found.push(ctx.new_array_buffer(data[at + size..].to_vec()).into());
                }
            }
            Ok(ctx.new_array(found).into())
        }),
        ("instantiate", 2, |ctx, _, args| instantiate(ctx, args)),
        // (initial, maximum | undefined)
        ("memory", 2, |ctx, _, args| {
            let (s, min, max) = (state(ctx), ctx.to_u32(args.at(0))?, limit(ctx, args.at(1))?);
            let made = MemoryType::new(min, max);
            let made = Memory::new(&mut *s.store.borrow_mut(), made);
            match made {
                Ok(m) => Ok(s.id(Extern::Memory(m)).into()),
                Err(e) => Err(ctx.range_error(&format!("WebAssembly.Memory(): {e}"))),
            }
        }),
        ("memoryBuffer", 1, |ctx, _, args| {
            let s = state(ctx);
            let (id, m) = memory(ctx, &s, args.at(0))?;
            Ok(s.buffer(ctx, id, m).into())
        }),
        ("memoryGrow", 2, |ctx, _, args| {
            let (s, pages) = (state(ctx), ctx.to_u32(args.at(1))?);
            let (id, m) = memory(ctx, &s, args.at(0))?;
            let grown = {
                let mut store = s.store.borrow_mut();
                let _ = store.set_fuel(u64::MAX);
                m.grow(&mut *store, pages.into())
            };
            // Growing always makes a new buffer, even by nothing.
            if let Some((o, _)) = s.buffers.borrow_mut().remove(&id).filter(|_| grown.is_ok())
                && let Kind::ArrayBuffer(b) = o.kind()
            {
                b.detach();
            }
            match grown {
                Ok(old) => Ok(Value::num(old as f64)),
                Err(_) => Err(ctx.range_error("WebAssembly.Memory.grow(): Maximum memory size exceeded")),
            }
        }),
        // (element type, initial, maximum | undefined, value)
        ("table", 4, |ctx, _, args| {
            let (s, ty) = (state(ctx), ref_type(&string_arg(ctx, args.at(0))?));
            let (min, max) = (ctx.to_u32(args.at(1))?, limit(ctx, args.at(2))?);
            let init = s.reference(ctx, args.at(3), ty)?;
            let t = Table::new(&mut *s.store.borrow_mut(), TableType::new(ty, min, max), init);
            match t {
                Ok(t) => Ok(s.id(Extern::Table(t)).into()),
                Err(e) => Err(ctx.range_error(&format!("WebAssembly.Table(): {e}"))),
            }
        }),
        ("tableSize", 1, |ctx, _, args| {
            let s = state(ctx);
            let t = table(ctx, &s, args.at(0))?;
            Ok(Value::num(t.size(&*s.store.borrow()) as f64))
        }),
        ("tableGet", 2, |ctx, _, args| {
            let (s, i) = (state(ctx), ctx.to_u32(args.at(1))?);
            let t = table(ctx, &s, args.at(0))?;
            let r = t.get(&*s.store.borrow(), i.into());
            match r {
                Some(r) => Ok(s.to_js(ctx, &ref_val(r))),
                None => Err(ctx.range_error("WebAssembly.Table.get(): invalid address")),
            }
        }),
        ("tableSet", 3, |ctx, _, args| {
            let (s, i) = (state(ctx), ctx.to_u32(args.at(1))?);
            let t = table(ctx, &s, args.at(0))?;
            let ty = t.ty(&*s.store.borrow()).element();
            let r = s.reference(ctx, args.at(2), ty)?;
            let done = t.set(&mut *s.store.borrow_mut(), i.into(), r);
            done.map(|()| Value::Undefined).map_err(|_| ctx.range_error("WebAssembly.Table.set(): invalid address"))
        }),
        ("tableGrow", 3, |ctx, _, args| {
            let (s, by) = (state(ctx), ctx.to_u32(args.at(1))?);
            let t = table(ctx, &s, args.at(0))?;
            let ty = t.ty(&*s.store.borrow()).element();
            let init = s.reference(ctx, args.at(2), ty)?;
            let grown = {
                let mut store = s.store.borrow_mut();
                let _ = store.set_fuel(u64::MAX);
                t.grow(&mut *store, by.into(), init)
            };
            grown.map(|n| Value::num(n as f64)).map_err(|_| ctx.range_error("WebAssembly.Table.grow(): failed to grow table"))
        }),
        // (type, mutable, value | undefined)
        ("global", 3, |ctx, _, args| {
            let (s, name) = (state(ctx), string_arg(ctx, args.at(0))?);
            let ty = match name.as_str() {
                "i32" => ValType::I32,
                "i64" => ValType::I64,
                "f32" => ValType::F32,
                "f64" => ValType::F64,
                "externref" => ValType::ExternRef,
                "funcref" | "anyfunc" => ValType::FuncRef,
                _ => return Err(ctx.type_error("WebAssembly.Global(): Descriptor property 'value' must be a WebAssembly type")),
            };
            let v = if args.at(2).is_undefined() && ty != ValType::ExternRef { Val::default_for_ty(ty) } else { s.to_wasm(ctx, args.at(2), ty)? };
            let mutable = if args.at(1).truthy() { Mutability::Var } else { Mutability::Const };
            let g = Global::new(&mut *s.store.borrow_mut(), v, mutable);
            Ok(s.id(Extern::Global(g)).into())
        }),
        ("globalGet", 1, |ctx, _, args| {
            let s = state(ctx);
            let g = global(ctx, &s, args.at(0))?;
            let v = g.get(&*s.store.borrow());
            if matches!(v, Val::V128(_)) {
                return Err(ctx.type_error("v128 values cannot be passed to or from JavaScript"));
            }
            Ok(s.to_js(ctx, &v))
        }),
        ("globalSet", 2, |ctx, _, args| {
            let s = state(ctx);
            let g = global(ctx, &s, args.at(0))?;
            let ty = g.ty(&*s.store.borrow());
            if !ty.mutability().is_mut() {
                return Err(ctx.type_error("Can't set the value of an immutable global."));
            }
            let v = s.to_wasm(ctx, args.at(1), ty.content())?;
            let done = g.set(&mut *s.store.borrow_mut(), v);
            done.map(|()| Value::Undefined).map_err(|e| ctx.type_error(&e.to_string()))
        }),
    ]))
}
