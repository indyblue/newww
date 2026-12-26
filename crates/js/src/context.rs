//! Execution context, realms, and the embedding API.

use crate::atom::{Atom, PropKey};
use crate::bytecode::FunctionCode;
use crate::function::*;
use crate::heap::Tracer;
use crate::module::{Module, ModuleLoader};
use crate::object::*;
use crate::ops::Lexicals;
use crate::shape::{CONFIG, HIDDEN, Shape};
use crate::string::{JsStr, MAX_LEN, StrBuilder};
use crate::value::{JsResult, Value};
use std::any::{Any, TypeId};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use thin_vec::{ThinVec, thin_vec};

macro_rules! common_names {
    ($($name:ident $(= $text:literal)?),* $(,)?) => {
        /// Frequently used property names, usable as keys without hashing.
        #[allow(non_camel_case_types)]
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum K { $($name),* }
        fn common_names() -> Vec<Atom> {
            vec![$(Atom::from(common_names!(@ $name $($text)?))),*]
        }
    };
    (@ $name:ident) => { stringify!($name) };
    (@ $name:ident $text:literal) => { $text };
}
common_names! {
    length, prototype, constructor, name, message, stack, cause, errors, value, done, next,
    r#return = "return", throw, get, set, writable, enumerable, configurable, toString, valueOf,
    toJSON, index, input, groups, indices, lastIndex, source, flags, exec, callee, caller,
    arguments, raw, then, resolve, reject, promise, proxy, revoke, eval, undefined, NaN, Infinity,
    globalThis, default, proto = "__proto__", join, has, add, delete, size, keys, status, reason,
    global, ignoreCase, multiline, dotAll, unicode, unicodeSets, sticky, hasIndices, concat,
    fulfilled, rejected, empty = "", async_ = "async", anonymous, object, function, number, string,
    boolean, symbol, bigint, with,
}

/// Well-known symbols.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sym {
    Iterator,
    AsyncIterator,
    HasInstance,
    ToPrimitive,
    ToStringTag,
    Species,
    IsConcatSpreadable,
    Unscopables,
    Match,
    MatchAll,
    Replace,
    Search,
    Split,
    Dispose,
    AsyncDispose,
}
pub const SYMBOL_NAMES: [&str; 15] = [
    "iterator", "asyncIterator", "hasInstance", "toPrimitive", "toStringTag", "species",
    "isConcatSpreadable", "unscopables", "match", "matchAll", "replace", "search", "split",
    "dispose", "asyncDispose",
];

/// Intrinsic objects of a realm. Prototypes end in `P`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub enum I {
    ObjectP,
    FunctionP,
    ArrayP,
    StringP,
    NumberP,
    BooleanP,
    SymbolP,
    BigIntP,
    DateP,
    RegExpP,
    PromiseP,
    ErrorP,
    TypeErrorP,
    RangeErrorP,
    SyntaxErrorP,
    ReferenceErrorP,
    EvalErrorP,
    UriErrorP,
    AggregateErrorP,
    SuppressedErrorP,
    IteratorP,
    AsyncIteratorP,
    ArrayIteratorP,
    StringIteratorP,
    RegExpStringIteratorP,
    MapIteratorP,
    SetIteratorP,
    IteratorHelperP,
    WrapForValidIteratorP,
    AsyncFromSyncIteratorP,
    /// `%GeneratorFunction.prototype%`
    GeneratorFunctionP,
    /// `%GeneratorFunction.prototype.prototype%`
    GeneratorP,
    AsyncFunctionP,
    AsyncGeneratorFunctionP,
    AsyncGeneratorP,
    MapP,
    SetP,
    WeakMapP,
    WeakSetP,
    WeakRefP,
    FinalizationRegistryP,
    DisposableStackP,
    AsyncDisposableStackP,
    ArrayBufferP,
    SharedArrayBufferP,
    DataViewP,
    TypedArrayP,
    Int8ArrayP,
    Uint8ArrayP,
    Uint8ClampedArrayP,
    Int16ArrayP,
    Uint16ArrayP,
    Int32ArrayP,
    Uint32ArrayP,
    Float16ArrayP,
    Float32ArrayP,
    Float64ArrayP,
    BigInt64ArrayP,
    BigUint64ArrayP,
    // Constructors and functions other code needs.
    Object,
    Function,
    Array,
    Promise,
    RegExp,
    TypedArray,
    ArrayBuffer,
    SharedArrayBuffer,
    Map,
    Set,
    Eval,
    ThrowTypeError,
    /// `Array.prototype.values`
    ArrayValues,
    ArrayIteratorNext,
    PromiseThen,
    PromiseResolve,
    RegExpExec,
    ObjectToString,
    // In the order of the prototypes above.
    Int8Array,
    Uint8Array,
    Uint8ClampedArray,
    Int16Array,
    Uint16Array,
    Int32Array,
    Uint32Array,
    Float16Array,
    Float32Array,
    Float64Array,
    BigInt64Array,
    BigUint64Array,
    Intl,
    IntlNumberFormatP,
    IntlDateTimeFormatP,
    IntlCollatorP,
    IntlPluralRulesP,
    IntlRelativeTimeFormatP,
    IntlListFormatP,
    IntlSegmenterP,
    IntlSegmentsP,
    IntlSegmentIteratorP,
    IntlLocaleP,
    IntlDisplayNamesP,
    IntlDurationFormatP,
    Temporal,
    TemporalInstantP,
    TemporalZonedDateTimeP,
    TemporalPlainDateTimeP,
    TemporalPlainDateP,
    TemporalPlainTimeP,
    TemporalPlainYearMonthP,
    TemporalPlainMonthDayP,
    TemporalDurationP,
    Count,
}

/// A global environment with its own set of intrinsics.
pub struct Realm {
    pub(crate) global: RefCell<Option<Object>>,
    intrinsics: RefCell<Vec<Option<Object>>>,
    pub(crate) lexicals: RefCell<Lexicals>,
    pub(crate) modules: RefCell<HashMap<JsStr, Rc<Module>>>,
    pub(crate) waiting: RefCell<Vec<crate::module::Waiting>>,
    pub(crate) fn_shapes: [Rc<Shape>; 2],
    /// Last match, for `RegExp.$1` etc.
    pub(crate) regexp_statics: RefCell<crate::builtins::RegExpStatics>,
    /// Embedder data for this realm.
    pub host: RefCell<Option<Rc<dyn Any>>>,
    /// See [`Context::set_data`].
    data: Data,
    pub(crate) found: crate::heap::Found,
    /// Made by [`Context::new_realm`], so that it may go before the context does.
    pub(crate) secondary: Cell<bool>,
}
type Data = Rc<RefCell<HashMap<TypeId, Rc<dyn Any>>>>;

thread_local! {
    /// Of all contexts, for globals that are made when first read.
    static REALMS: RefCell<Vec<std::rc::Weak<Realm>>> = const { RefCell::new(Vec::new()) };
}

impl Realm {
    /// The realm that `o` is the global object of.
    pub(crate) fn with_global(o: &Object) -> Option<Rc<Realm>> {
        REALMS.with_borrow(|l| l.iter().filter_map(|r| r.upgrade()).find(|r| r.global.borrow().as_ref() == Some(o)))
    }
    /// Modules and embedder data are left out. If they refer to objects, those count as in use.
    pub(crate) fn trace(&self, t: &mut Tracer) {
        self.intrinsics.borrow().iter().chain([&*self.global.borrow()]).flatten().for_each(|o| t.object(o));
        self.lexicals.borrow().cells.iter().for_each(|(c, _)| t.cell(c));
    }
    /// Realms, functions and globals refer to each other through plain `Rc`s, so this takes them apart.
    pub(crate) fn clear(&self) {
        drop(self.waiting.take());
        for m in self.modules.take().values() {
            m.dispose();
        }
        self.lexicals.take().cells.iter().for_each(|(c, _)| c.set(Value::Undefined));
        drop(self.intrinsics.take());
        drop(self.global.take());
        drop(self.host.take());
    }
    /// Whether the context it is of was dropped.
    pub fn is_closed(&self) -> bool {
        self.global.borrow().is_none()
    }
    /// Makes `o`, which may have behaviour of its own, the global object. It gets the properties
    /// of the old one.
    pub fn set_global(&self, o: Object) {
        let old = self.global();
        for k in old.raw_keys() {
            if let Some(p) = old.raw_get(&k) {
                let this = matches!(&p.slot, Slot::Value(Value::Object(v)) if *v == old);
                o.raw_put(&k, if this { Slot::Value(o.clone().into()) } else { p.slot }, p.flags);
            }
        }
        self.global.replace(Some(o));
    }
    /// Panics if the intrinsic has not been created; only possible during startup.
    pub fn intr(&self, i: I) -> Object {
        match &self.intrinsics.borrow()[i as usize] {
            Some(o) => o.clone(),
            None => panic!("intrinsic {i:?} used before setup"),
        }
    }
    pub fn try_intr(&self, i: I) -> Option<Object> {
        self.intrinsics.borrow().get(i as usize)?.clone()
    }
    pub fn set_intr(&self, i: I, o: &Object) {
        self.intrinsics.borrow_mut()[i as usize] = Some(o.clone());
    }
    /// What [`Context::set_data`] stored.
    pub fn data<T: Any>(&self) -> Option<Rc<T>> {
        self.data.borrow().get(&TypeId::of::<T>())?.clone().downcast().ok()
    }
    pub fn global(&self) -> Object {
        self.global.borrow().clone().unwrap_or_else(|| panic!("realm without global"))
    }
}

/// The symbols of `Symbol.for`. Contexts whose objects may meet have one in common.
pub(crate) type SymbolRegistry = RefCell<HashMap<JsStr, Atom>>;
pub(crate) type Job = Box<dyn FnOnce(&mut Context) -> JsResult<()>>;

/// One active call, for stack traces.
pub(crate) struct Activation {
    pub func: Object,
    /// `Context::pc` before the call
    pub caller_pc: u32,
}
impl Activation {
    pub(crate) fn code(&self) -> &Rc<FunctionCode> {
        match self.func.kind() {
            Kind::Function(c) => &c.code,
            _ => unreachable!("active calls are of closures"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RejectionEvent {
    /// Rejected with no handler.
    Reject,
    /// A handler was added later.
    Handle,
}

type RejectionHook = Rc<dyn Fn(&mut Context, &Object, &Value, RejectionEvent)>;

/// A JS runtime: job queue, realms and embedder state. Values can move between contexts on
/// the same thread, but normally there is one per thread.
pub struct Context {
    pub realm: Rc<Realm>,
    /// The first realm, current while nothing runs.
    home: Rc<Realm>,
    names: Rc<[Atom]>,
    pub(crate) symbols: Rc<[Atom]>,
    pub(crate) jobs: VecDeque<Job>,
    pub(crate) activations: Vec<Activation>,
    pub(crate) debugging: Option<Rc<crate::debug::Debugging>>,
    /// After the instruction of the innermost activation that last called out of the main loop.
    pub(crate) pc: u32,
    /// Value going with an `End`.
    pub(crate) passed: Value,
    /// Lowest stack address JS may reach.
    stack_limit: usize,
    pub(crate) symbol_registry: Rc<SymbolRegistry>,
    /// Objects a `WeakRef` returned during this job.
    pub(crate) kept_alive: Vec<Value>,
    pub loader: Option<Rc<dyn ModuleLoader>>,
    /// Called for unhandled promise rejections.
    pub on_rejection: Option<RejectionHook>,
    /// Value that promise reactions carry from where they were made to where they run, for
    /// `AsyncLocalStorage`. Embedders do the same for their callbacks.
    pub async_context: Value,
    /// Polled during long loops and regex matches; true aborts with an uncatchable error.
    pub interrupt: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) interrupt_count: Cell<u32>,
    /// Whether `Atomics.wait` may block this thread.
    pub can_block: bool,
    /// Pending `Atomics.waitAsync` calls.
    pub(crate) async_waits: Vec<crate::builtins::AsyncWait>,
    pub(crate) terminated: bool,
    pub(crate) stack_pool: Vec<Box<[Value]>>,
    pub(crate) async_ids: Cell<u64>,
    /// Every realm made here, to take apart at the end.
    realms: Vec<std::rc::Weak<Realm>>,
}

fn stack_pointer() -> usize {
    let here = 0u8;
    std::hint::black_box(&here) as *const u8 as usize
}

impl Default for Context {
    fn default() -> Self {
        Context::new()
    }
}

impl Context {
    /// Context with a full realm. Assumes the current thread has at least 6 MB of stack left;
    /// see [`Context::set_stack_size`].
    pub fn new() -> Context {
        // One set per thread, so that contexts also share the layouts of objects with them.
        thread_local! {
            static SYMBOLS: Rc<[Atom]> = SYMBOL_NAMES.iter().map(|n| Atom::new_symbol(Some(&JsStr::from(format!("Symbol.{n}"))))).collect();
        }
        let mut ctx = Context::bare(SYMBOLS.with(Rc::clone), Rc::default());
        ctx.set_stack_size(6 << 20);
        ctx.init_realm();
        ctx
    }

    /// Another context for this thread whose objects may meet those of this one, as in the
    /// frames of a page. It shares symbols, stack and interruption, but has its own jobs and data.
    /// A function called from the other context runs with the realm and data it was made with.
    pub fn sibling(&self) -> Context {
        let mut ctx = Context::bare(self.symbols.clone(), self.symbol_registry.clone());
        ctx.stack_limit = self.stack_limit;
        ctx.interrupt = self.interrupt.clone();
        ctx.can_block = self.can_block;
        ctx.init_realm();
        ctx
    }

    fn bare(symbols: Rc<[Atom]>, symbol_registry: Rc<SymbolRegistry>) -> Context {
        let realm = Context::empty_realm(Rc::default());
        Context {
            home: realm.clone(),
            realm,
            names: common_names().into(),
            symbols,
            jobs: VecDeque::new(),
            activations: Vec::new(),
            debugging: None,
            pc: 0,
            passed: Value::Undefined,
            stack_limit: 0,
            symbol_registry,
            kept_alive: Vec::new(),
            loader: None,
            on_rejection: None,
            async_context: Value::Undefined,
            interrupt: None,
            interrupt_count: Cell::new(0),
            can_block: true,
            async_waits: Vec::new(),
            terminated: false,
            stack_pool: Vec::new(),
            async_ids: Cell::new(1),
            realms: Vec::new(),
        }
    }

    fn empty_realm(data: Data) -> Rc<Realm> {
        // Functions carry `length`, `name` and lazily `prototype`, so preset their layouts.
        let mut plain = Shape::root();
        Shape::add(&mut plain, &Atom::from("length"), CONFIG);
        Shape::add(&mut plain, &Atom::from("name"), CONFIG);
        let mut ctor = plain.clone();
        Shape::add(&mut ctor, &Atom::from("prototype"), crate::shape::WRITABLE);
        Rc::new(Realm {
            global: RefCell::new(None),
            intrinsics: RefCell::new(vec![None; I::Count as usize]),
            lexicals: RefCell::default(),
            modules: RefCell::new(HashMap::new()),
            waiting: RefCell::default(),
            fn_shapes: [plain, ctor],
            regexp_statics: RefCell::default(),
            host: RefCell::new(None),
            data,
            found: Default::default(),
            secondary: Cell::new(false),
        })
    }

    fn init_realm(&mut self) {
        self.realms.retain(|r| r.strong_count() > 0);
        self.realms.push(Rc::downgrade(&self.realm));
        REALMS.with_borrow_mut(|l| {
            l.retain(|r| r.strong_count() > 0);
            l.push(Rc::downgrade(&self.realm));
        });
        let object_p = Object::new(Kind::Ordinary, None);
        self.realm.set_intr(I::ObjectP, &object_p);
        let global = Object::new(Kind::Ordinary, Some(object_p));
        *self.realm.global.borrow_mut() = Some(global);
        crate::builtins::init(self);
    }

    /// Creates another realm sharing this context's jobs, symbols and data. It is freed when
    /// neither the embedder nor a function or regular expression from it refers to it any more.
    pub fn new_realm(&mut self) -> Rc<Realm> {
        let new = Context::empty_realm(self.realm.data.clone());
        let old = std::mem::replace(&mut self.realm, new);
        self.init_realm();
        self.realm.secondary.set(true);
        std::mem::replace(&mut self.realm, old)
    }

    /// Runs `f` with `realm` current.
    pub fn with_realm<R>(&mut self, realm: &Rc<Realm>, f: impl FnOnce(&mut Context) -> R) -> R {
        let old = std::mem::replace(&mut self.realm, realm.clone());
        let r = f(self);
        self.realm = old;
        r
    }

    /// The realm this context was made with; [`Context::realm`] is another one during calls into it.
    pub fn home(&self) -> &Rc<Realm> {
        &self.home
    }
    /// Whether JS is running.
    pub fn is_running(&self) -> bool {
        !self.activations.is_empty()
    }

    /// Active calls, innermost first, each with the index of its current instruction.
    pub(crate) fn active_calls(&self) -> impl Iterator<Item = (&Rc<FunctionCode>, usize)> {
        let mut pc = self.pc;
        self.activations.iter().rev().map(move |a| {
            let at = std::mem::replace(&mut pc, a.caller_pc);
            (a.code(), at.saturating_sub(1) as usize)
        })
    }

    /// Stack bytes JS may use, counted from the caller's frame.
    pub fn set_stack_size(&mut self, bytes: usize) {
        self.stack_limit = stack_pointer().saturating_sub(bytes);
    }
    pub(crate) fn stack_left(&self) -> usize {
        stack_pointer().saturating_sub(self.stack_limit)
    }
    #[inline]
    pub(crate) fn stack_low(&self) -> bool {
        stack_pointer() < self.stack_limit
    }
    #[inline]
    pub(crate) fn check_stack(&mut self) -> JsResult<()> {
        if self.stack_low() {
            return Err(self.stack_overflow());
        }
        Ok(())
    }
    #[cold]
    fn stack_overflow(&mut self) -> Value {
        // Leave room to build the error.
        let limit = std::mem::replace(&mut self.stack_limit, 0);
        let e = self.range_error("Maximum call stack size exceeded");
        self.stack_limit = limit;
        e
    }

    // ------------------------------------------------------------ embedder data

    /// Stores a value by its type, for the current realm and those made from it.
    pub fn set_data<T: Any>(&mut self, v: Rc<T>) {
        let old = self.realm.data.borrow_mut().insert(TypeId::of::<T>(), v);
        drop(old);
    }
    pub fn data<T: Any>(&self) -> Option<Rc<T>> {
        self.realm.data::<T>()
    }
    pub fn remove_data<T: Any>(&mut self) {
        let old = self.realm.data.borrow_mut().remove(&TypeId::of::<T>());
        drop(old);
    }

    // ------------------------------------------------------------ names

    #[inline]
    pub fn atom(&self, k: K) -> &Atom {
        &self.names[k as usize]
    }
    /// What `Symbol.for` gives.
    pub fn symbol_for(&self, key: JsStr) -> Atom {
        self.symbol_registry.borrow_mut().entry(key).or_insert_with_key(Atom::new_registered_symbol).clone()
    }
    #[inline]
    pub fn sym(&self, s: Sym) -> &Atom {
        &self.symbols[s as usize]
    }
    /// Symbols in the order of [`SYMBOL_NAMES`].
    pub(crate) fn well_known_symbols(&self) -> &[Atom] {
        &self.symbols
    }
    #[inline]
    pub fn intr(&self, i: I) -> Object {
        self.realm.intr(i)
    }
    pub fn global(&self) -> Object {
        self.realm.global()
    }

    // ------------------------------------------------------------ object creation

    /// `{}`
    pub fn new_object(&self) -> Object {
        Object::new(Kind::Ordinary, Some(self.intr(I::ObjectP)))
    }
    pub fn new_object_with_proto(&self, proto: Option<Object>) -> Object {
        Object::new(Kind::Ordinary, proto)
    }
    pub fn new_array(&self, elems: Vec<Value>) -> Object {
        self.array_of(elems.into())
    }
    pub(crate) fn array_of(&self, elems: ThinVec<Value>) -> Object {
        self.charge(elems.len() * size_of::<Value>());
        let len = ArrayLen { len: Cell::new(elems.len() as u32), writable: Cell::new(true) };
        Object::with_layout(
            Kind::Array(len),
            Some(self.intr(I::ArrayP)),
            Shape::root(),
            ThinVec::new(),
            elems,
        )
    }
    /// Host object with a class prototype.
    pub fn new_host(&self, host: impl Host, proto: Object) -> Object {
        Object::new_host(host, Some(proto))
    }
    /// `{ value, done }`
    pub fn iter_result(&self, value: Value, done: bool) -> Object {
        thread_local! {
            static SHAPE: Rc<Shape> = {
                let mut s = Shape::root();
                Shape::add(&mut s, &Atom::from("value"), crate::shape::ALL);
                Shape::add(&mut s, &Atom::from("done"), crate::shape::ALL);
                s
            };
        }
        Object::with_layout(
            Kind::Ordinary,
            Some(self.intr(I::ObjectP)),
            SHAPE.with(|s| s.clone()),
            thin_vec![Slot::Value(value), Slot::Value(Value::bool(done))],
            ThinVec::new(),
        )
    }

    fn native(&self, f: NativeKind, data: Box<[Value]>, name: JsStr, length: u32) -> Object {
        Object::with_layout(
            Kind::Native(Box::new(NativeFunc { f, data, realm: self.realm.clone(), name, length })),
            Some(self.intr(I::FunctionP)),
            self.realm.fn_shapes[0].clone(),
            ThinVec::new(),
            ThinVec::new(),
        )
    }
    pub fn new_function(&self, name: &str, len: u32, f: NativeFn) -> Object {
        self.native(NativeKind::Fn(f), Box::new([]), JsStr::from(name), len)
    }
    /// Function with traced data, for resolvers and other functions that must be collectable.
    pub fn new_data_function(&self, name: &str, len: u32, f: NativeDataFn, data: Vec<Value>) -> Object {
        self.native(NativeKind::Data(f), data.into(), JsStr::from(name), len)
    }
    pub fn new_closure(
        &self,
        name: &str,
        len: u32,
        f: impl Fn(&mut Context, &Value, &[Value]) -> JsResult<Value> + 'static,
    ) -> Object {
        self.native(NativeKind::Closure(Rc::new(f)), Box::new([]), JsStr::from(name), len)
    }
    /// Constructor function without a `prototype` property; see [`Context::link_class`].
    pub fn new_ctor(&self, name: &str, len: u32, f: NativeCtor) -> Object {
        self.native(NativeKind::Ctor(f), Box::new([]), JsStr::from(name), len)
    }
    pub fn new_ctor_closure(&self, name: &str, len: u32, f: NativeCtorClosure) -> Object {
        self.native(NativeKind::CtorClosure(f), Box::new([]), JsStr::from(name), len)
    }

    /// An object like `document.all`: `typeof` gives "undefined" and calling it gives null.
    pub fn new_htmldda(&self) -> Object {
        let o = self.new_function("", 0, |_, _, _| Ok(Value::Null));
        o.set_flag(HTMLDDA);
        o
    }

    // ------------------------------------------------------------ class setup helpers

    /// Connects `ctor.prototype` (fixed) and `proto.constructor`.
    pub fn link_class(&self, ctor: &Object, proto: &Object) {
        self.def(ctor, K::prototype, proto, 0);
        self.def(proto, K::constructor, ctor, HIDDEN);
    }
    /// Defines a built-in class: a constructor linked with a new prototype (inheriting from
    /// `parent`, usually `I::ObjectP`), exposed as a global. Returns `(ctor, proto)`.
    pub fn new_class(&self, name: &str, len: u32, f: NativeCtor, parent: I, proto_id: Option<I>) -> (Object, Object) {
        let proto = Object::new(Kind::Ordinary, Some(self.intr(parent)));
        if let Some(i) = proto_id {
            self.realm.set_intr(i, &proto);
        }
        let ctor = self.new_ctor(name, len, f);
        self.link_class(&ctor, &proto);
        self.def(&self.global(), name, &ctor, HIDDEN);
        (ctor, proto)
    }
    /// Defines a data property directly, bypassing setters and checks.
    pub fn def(&self, o: &Object, key: impl ToKey, v: impl Into<Value>, flags: u8) {
        o.raw_put(&key.to_key(self), Slot::Value(v.into()), flags);
    }
    /// Defines a hidden method. The key may be a symbol, giving the name `[Symbol.x]`.
    pub fn method(&self, o: &Object, key: impl ToKey, len: u32, f: NativeFn) -> Object {
        let key = key.to_key(self);
        let func = self.native(NativeKind::Fn(f), Box::new([]), fn_name(&key, ""), len);
        o.raw_put(&key, Slot::Value(Value::Object(func.clone())), HIDDEN);
        func
    }
    /// Defines several methods given as `(name, length, function)`.
    pub fn methods(&self, o: &Object, list: &[(&str, u32, NativeFn)]) {
        for (name, len, f) in list {
            self.method(o, *name, *len, *f);
        }
    }
    /// Defines a hidden accessor.
    pub fn getter(&self, o: &Object, key: impl ToKey, get: NativeFn) {
        self.accessor(o, key, Some(get), None, CONFIG);
    }
    pub fn accessor(&self, o: &Object, key: impl ToKey, get: Option<NativeFn>, set: Option<NativeFn>, flags: u8) {
        let key = key.to_key(self);
        let mk = |f: Option<NativeFn>, p: &str, n| {
            f.map(|f| self.native(NativeKind::Fn(f), Box::new([]), fn_name(&key, p), n))
        };
        let a = Accessor { get: mk(get, "get ", 0), set: mk(set, "set ", 1) };
        o.raw_put(&key, Slot::Accessor(Rc::new(a)), flags | crate::shape::ACCESSOR);
    }

    // ------------------------------------------------------------ jobs

    pub fn enqueue_job(&mut self, job: impl FnOnce(&mut Context) -> JsResult<()> + 'static) {
        if Rc::ptr_eq(&self.realm, &self.home) {
            return self.jobs.push_back(Box::new(job));
        }
        let realm = self.realm.clone();
        self.jobs.push_back(Box::new(move |ctx| ctx.with_realm(&realm, job)));
    }
    pub fn has_jobs(&self) -> bool {
        !self.jobs.is_empty()
    }
    /// Runs promise jobs until none are left. Returns the first error thrown by a job itself
    /// (promise reactions never throw here).
    pub fn run_jobs(&mut self) -> JsResult<()> {
        let mut first = Ok(());
        let mut finalized = false;
        loop {
            if !self.async_waits.is_empty() {
                self.poll_async_waits();
            }
            while let Some(job) = self.jobs.pop_front() {
                // Chains of promises can go on forever without a call that polls.
                let r = self.poll().and_then(|()| job(self));
                if !self.async_waits.is_empty() {
                    self.poll_async_waits();
                }
                self.kept_alive.clear();
                if self.terminated {
                    self.jobs.clear();
                    return r;
                }
                if first.is_ok() {
                    first = r;
                }
            }
            self.kept_alive.clear();
            // Once, as finalizers can make more garbage forever.
            if !std::mem::replace(&mut finalized, true) {
                for (registry, held) in crate::heap::take_finalized(|r| crate::builtins::runs_finalizers(self, r)) {
                    self.enqueue_job(move |ctx| crate::builtins::run_finalizer(ctx, &registry, held));
                }
            }
            if self.jobs.is_empty() {
                break;
            }
        }
        if crate::heap::gc_due() {
            crate::heap::collect_due();
        }
        first
    }

    /// True once `interrupt` asked to stop. The pending `Err` must propagate to the embedder.
    pub fn is_terminated(&self) -> bool {
        self.terminated
    }
    /// Stops all running code, as when `interrupt` asks to. Native functions return the error.
    pub fn terminate(&mut self) -> Value {
        self.terminated = true;
        self.new_error(I::ErrorP, "terminated").into()
    }
    /// Clears the terminated state so the context can be used again.
    pub fn reset_termination(&mut self) {
        self.terminated = false;
    }
    /// Looks for an interrupt, garbage and the memory limit every so often. For calls, jumps back and
    /// native loops whose length the script chooses.
    #[inline]
    pub fn poll(&mut self) -> JsResult<()> {
        let left = self.interrupt_count.get();
        if left == 0 {
            return self.poll_interrupt();
        }
        self.interrupt_count.set(left - 1);
        Ok(())
    }
    /// Counts large allocations as work, so that the next poll comes in time to notice them.
    #[inline]
    pub(crate) fn charge(&self, bytes: usize) {
        self.interrupt_count.set(self.interrupt_count.get().saturating_sub((bytes >> 12).min(10_000) as u32));
    }
    pub(crate) fn check_string_len(&mut self, len: usize) -> JsResult<()> {
        if len > MAX_LEN {
            return Err(self.range_error("Invalid string length"));
        }
        Ok(())
    }
    /// The string that a native loop has put together.
    pub(crate) fn finish_string(&mut self, s: StrBuilder) -> JsResult<Value> {
        self.check_string_len(s.len())?;
        self.charge(s.len());
        Ok(s.finish().into())
    }
    #[cold]
    pub(crate) fn poll_interrupt(&mut self) -> JsResult<()> {
        self.interrupt_count.set(10_000);
        if crate::heap::gc_due() {
            crate::heap::collect_due();
        }
        if crate::heap::out_of_memory() {
            return Err(self.range_error("Out of memory"));
        }
        if self.interrupt.as_ref().is_some_and(|f| f()) {
            self.terminated = true;
            return Err(self.new_error(I::ErrorP, "interrupted").into());
        }
        Ok(())
    }
}

/// Function name for a property key, with a `get `/`set ` prefix.
pub(crate) fn fn_name(key: &PropKey, prefix: &str) -> JsStr {
    let base = match key {
        PropKey::Atom(a) if a.is_symbol() => match a.description() {
            Some(d) => JsStr::from("[").concat(&d).concat(&JsStr::from("]")),
            None => JsStr::empty(),
        },
        PropKey::Atom(a) if a.is_private() => JsStr::from("#").concat(a.as_str()),
        k => k.to_js_str(),
    };
    JsStr::from(prefix).concat(&base)
}

/// Anything usable as a property key: strings, [`K`], [`Sym`], indexes, atoms.
pub trait ToKey {
    fn to_key(&self, ctx: &Context) -> PropKey;
}
impl ToKey for K {
    #[inline]
    fn to_key(&self, ctx: &Context) -> PropKey {
        PropKey::Atom(ctx.atom(*self).clone())
    }
}
impl ToKey for Sym {
    fn to_key(&self, ctx: &Context) -> PropKey {
        PropKey::Atom(ctx.sym(*self).clone())
    }
}
impl ToKey for str {
    fn to_key(&self, _: &Context) -> PropKey {
        PropKey::from(self)
    }
}
impl ToKey for PropKey {
    #[inline]
    fn to_key(&self, _: &Context) -> PropKey {
        self.clone()
    }
}
impl ToKey for Atom {
    fn to_key(&self, _: &Context) -> PropKey {
        PropKey::Atom(self.clone())
    }
}
impl ToKey for JsStr {
    fn to_key(&self, _: &Context) -> PropKey {
        PropKey::from_js(self)
    }
}
impl ToKey for u32 {
    #[inline]
    fn to_key(&self, _: &Context) -> PropKey {
        PropKey::from(*self)
    }
}
impl ToKey for usize {
    /// Indexes past the array range become string keys.
    #[inline]
    fn to_key(&self, _: &Context) -> PropKey {
        if *self < u32::MAX as usize {
            PropKey::Index(*self as u32)
        } else {
            PropKey::from(self.to_string().as_str())
        }
    }
}
impl ToKey for f64 {
    /// For array-like lengths up to 2^53 - 1.
    fn to_key(&self, _: &Context) -> PropKey {
        if *self >= 0.0 && *self < u32::MAX as f64 && self.fract() == 0.0 {
            PropKey::Index(*self as u32)
        } else {
            PropKey::from_js(&crate::convert::number_to_js(*self))
        }
    }
}
impl<T: ToKey + ?Sized> ToKey for &T {
    #[inline]
    fn to_key(&self, ctx: &Context) -> PropKey {
        (**self).to_key(ctx)
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        drop(crate::heap::take_finalized(|r| crate::builtins::runs_finalizers(self, r)));
        self.jobs.clear();
        self.async_waits.clear();
        self.kept_alive.clear();
        self.on_rejection = None;
        self.async_context = Value::Undefined;
        self.loader = None;
        self.debugging = None;
        let data = self.home.data.take();
        drop(data);
        self.realms.iter().filter_map(|r| r.upgrade()).for_each(|r| r.clear());
        let is_other = |r: &std::rc::Weak<Realm>| r.strong_count() > 0 && !self.realms.iter().any(|own| own.ptr_eq(r));
        if REALMS.with(|all| all.borrow().iter().any(is_other)) {
            // Pages lose many frames, often several at once.
            crate::heap::collect_soon();
        } else {
            crate::heap::collect();
        }
    }
}
