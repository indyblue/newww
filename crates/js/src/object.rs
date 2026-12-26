//! Objects: storage and raw access without JS semantics. See `props.rs` for `[[Get]]` etc.

use crate::atom::{Atom, PropKey};
use crate::context::Context;
use crate::function::{BoundFunc, Closure, NativeFunc, NativeKind};
use crate::generator::GeneratorData;
use crate::heap::{self, CellRef, Header, Tracer};
use crate::module::Module;
use crate::promise::PromiseData;
use crate::shape::*;
use crate::string::JsStr;
use crate::typed::{BufferData, ViewData};
use crate::value::{JsResult, Value};
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use thin_vec::ThinVec;

/// Reference to a JS object. Equality is identity.
#[derive(Clone)]
pub struct Object(pub(crate) Rc<ObjInner>);

pub struct ObjInner {
    pub(crate) header: Header,
    pub(crate) kind: Kind,
    pub(crate) d: RefCell<ObjData>,
}

pub(crate) const NOT_EXTENSIBLE: u8 = 1;
/// Named (non-index) keys need the slow path: proxies, namespaces, strings, typed arrays, hosts.
pub(crate) const NAMED_EXOTIC: u8 = 2;
/// Index keys need the slow path: the above plus mapped arguments.
pub(crate) const INDEX_EXOTIC: u8 = 4;
pub(crate) const HTMLDDA: u8 = 8;

/// What an object is, fixed at creation. Payloads that change use interior mutability.
pub enum Kind {
    Ordinary,
    Array(ArrayLen),
    Function(Box<Closure>),
    Native(Box<NativeFunc>),
    Bound(Box<BoundFunc>),
    Error,
    Boolean(bool),
    Number(f64),
    String(JsStr),
    Symbol(Atom),
    BigInt(Rc<num_bigint::BigInt>),
    /// Time value in milliseconds.
    Date(Cell<f64>),
    RegExp(Box<RegExpData>),
    /// Strict or otherwise unmapped arguments.
    Arguments,
    /// Sloppy arguments aliasing parameters. None once unmapped.
    MappedArguments(Box<RefCell<Vec<Option<CellRef>>>>),
    Promise(Box<RefCell<PromiseData>>),
    Proxy(Box<ProxyData>),
    /// Sync and async generators and async function activations.
    Generator(Box<GeneratorData>),
    ArrayBuffer(Box<BufferData>),
    TypedArray(Box<ViewData>),
    DataView(Box<ViewData>),
    Namespace(Rc<Module>),
    /// Anything defined outside the core: collections, iterators, DOM nodes... Boxed twice to keep
    /// this enum, which every object has, to two words.
    Host(Box<Box<dyn Host>>),
}

pub struct ArrayLen {
    pub(crate) len: Cell<u32>,
    pub(crate) writable: Cell<bool>,
}

pub struct RegExpData {
    pub source: RefCell<JsStr>,
    pub flags: RefCell<JsStr>,
    pub program: RefCell<Rc<nw_regexp::Regex>>,
    /// Realm whose `RegExp` made this directly; None for subclass instances.
    pub(crate) legacy: Option<Rc<crate::context::Realm>>,
}

pub struct ProxyData {
    /// (target, handler), None once revoked.
    pub pair: RefCell<Option<(Object, Object)>>,
    pub callable: bool,
    pub constructor: bool,
}

/// Payload of a [`Kind::Host`] object.
pub trait Host: Any {
    /// Report every strong `Object`, `Value` or cell held. Forgetting one leaks cycles but is
    /// otherwise safe.
    fn trace(&self, _t: &mut Tracer) {}
    /// Drop references held in mutable places, to break a garbage cycle.
    fn clear(&self) {}
    fn class_name(&self) -> &'static str {
        "Object"
    }
    /// Custom property behaviour.
    fn exotic(&self) -> Option<&dyn Exotic> {
        None
    }
}

/// Property hooks tried before an object's ordinary properties. `None` falls through.
pub trait Exotic {
    fn get_own(&self, ctx: &mut Context, obj: &Object, key: &PropKey) -> JsResult<Option<Prop>>;
    fn set(&self, _ctx: &mut Context, _obj: &Object, _key: &PropKey, _v: &Value) -> JsResult<Option<bool>> {
        Ok(None)
    }
    /// `Object.defineProperty`. By default, a value is set and its attributes are ignored.
    fn define(&self, ctx: &mut Context, obj: &Object, key: &PropKey, d: &Desc) -> JsResult<Option<bool>> {
        match &d.value {
            Some(v) if d.is_data() => self.set(ctx, obj, key, v),
            _ => Ok(None),
        }
    }
    fn delete(&self, _ctx: &mut Context, _obj: &Object, _key: &PropKey) -> JsResult<Option<bool>> {
        Ok(None)
    }
    /// Extra own keys, listed first.
    fn keys(&self, _ctx: &mut Context, _obj: &Object) -> JsResult<Vec<PropKey>> {
        Ok(Vec::new())
    }
}

pub struct Accessor {
    pub get: Option<Object>,
    pub set: Option<Object>,
}

#[derive(Clone)]
pub enum Slot {
    Value(Value),
    Accessor(Rc<Accessor>),
    /// Live binding, for module namespaces and global lexicals.
    Cell(CellRef),
}

/// An own property as stored.
#[derive(Clone)]
pub struct Prop {
    pub slot: Slot,
    pub flags: u8,
}

impl Prop {
    pub fn data(v: impl Into<Value>, flags: u8) -> Prop {
        Prop { slot: Slot::Value(v.into()), flags }
    }
    pub fn enumerable(&self) -> bool {
        self.flags & ENUMERABLE != 0
    }
    pub fn configurable(&self) -> bool {
        self.flags & CONFIGURABLE != 0
    }
    pub fn writable(&self) -> bool {
        self.flags & WRITABLE != 0
    }
}

/// Property descriptor with optional fields, as taken by `Object.defineProperty`.
#[derive(Clone, Default)]
pub struct Desc {
    pub value: Option<Value>,
    /// Outer None: absent. Inner None: undefined.
    pub get: Option<Option<Object>>,
    pub set: Option<Option<Object>>,
    pub writable: Option<bool>,
    pub enumerable: Option<bool>,
    pub configurable: Option<bool>,
}

impl Desc {
    /// Complete data descriptor with the given `WRITABLE | ENUMERABLE | CONFIGURABLE` flags.
    pub fn data(v: impl Into<Value>, flags: u8) -> Desc {
        Desc {
            value: Some(v.into()),
            get: None,
            set: None,
            writable: Some(flags & WRITABLE != 0),
            enumerable: Some(flags & ENUMERABLE != 0),
            configurable: Some(flags & CONFIGURABLE != 0),
        }
    }
    pub fn accessor(get: Option<Object>, set: Option<Object>, flags: u8) -> Desc {
        Desc {
            value: None,
            get: Some(get),
            set: Some(set),
            writable: None,
            enumerable: Some(flags & ENUMERABLE != 0),
            configurable: Some(flags & CONFIGURABLE != 0),
        }
    }
    pub fn is_accessor(&self) -> bool {
        self.get.is_some() || self.set.is_some()
    }
    pub fn is_data(&self) -> bool {
        self.value.is_some() || self.writable.is_some()
    }
}

pub(crate) enum Elems {
    /// Values 0..len, all plain data properties. `Uninit` is a hole.
    Dense(ThinVec<Value>),
    Sparse(Box<BTreeMap<u32, Prop>>),
}

pub(crate) struct ObjData {
    pub shape: Rc<Shape>,
    /// As many as the shape has properties, or none yet; see `Object::fill`.
    pub slots: ThinVec<Slot>,
    pub elems: Elems,
    pub proto: Option<Object>,
}

impl ObjData {
    /// Grows in smaller steps than vectors do: most objects have few properties, and are many.
    #[inline]
    pub fn push_slot(&mut self, s: Slot) {
        let n = self.slots.len();
        if n == self.slots.capacity() {
            self.slots.reserve_exact((n / 2).max(3));
        }
        self.slots.push(s);
    }
}

impl Default for ObjData {
    fn default() -> ObjData {
        ObjData { shape: Shape::root(), slots: ThinVec::new(), elems: Elems::Dense(ThinVec::new()), proto: None }
    }
}

impl PartialEq for Object {
    #[inline]
    fn eq(&self, o: &Object) -> bool {
        Rc::ptr_eq(&self.0, &o.0)
    }
}
impl Eq for Object {}
impl std::hash::Hash for Object {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        h.write_usize(self.addr());
    }
}
impl std::fmt::Debug for Object {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[object {}]", self.class_name())
    }
}

impl Object {
    /// New object of any kind. Prefer the constructors on `Context`.
    pub fn new(kind: Kind, proto: Option<Object>) -> Object {
        Object::with_layout(kind, proto, Shape::root(), ThinVec::new(), ThinVec::new())
    }

    /// New object with a payload of its own.
    pub fn new_host(host: impl Host, proto: Option<Object>) -> Object {
        Object::new(Kind::Host(Box::new(Box::new(host))), proto)
    }

    pub(crate) fn with_layout(
        kind: Kind,
        proto: Option<Object>,
        shape: Rc<Shape>,
        slots: ThinVec<Slot>,
        elems: ThinVec<Value>,
    ) -> Object {
        let flags = match &kind {
            Kind::Proxy(_) | Kind::Namespace(_) | Kind::String(_) | Kind::TypedArray(_) => {
                NAMED_EXOTIC | INDEX_EXOTIC
            }
            Kind::Host(h) if h.exotic().is_some() => NAMED_EXOTIC | INDEX_EXOTIC,
            Kind::MappedArguments(_) => INDEX_EXOTIC,
            _ => 0,
        };
        let header = Header::default();
        header.flags.set(flags);
        let o = Object(Rc::new(ObjInner {
            header,
            kind,
            d: RefCell::new(ObjData { shape, slots, elems: Elems::Dense(elems), proto }),
        }));
        heap::register(&o);
        o
    }

    #[inline]
    pub fn kind(&self) -> &Kind {
        &self.0.kind
    }
    /// Address, usable as an identity hash.
    #[inline]
    pub fn addr(&self) -> usize {
        Rc::as_ptr(&self.0) as usize
    }
    /// Number of references, including this one.
    pub fn ref_count(&self) -> usize {
        Rc::strong_count(&self.0)
    }
    #[inline]
    pub(crate) fn has_flag(&self, f: u8) -> bool {
        self.0.header.flags.get() & f != 0
    }
    pub(crate) fn set_flag(&self, f: u8) {
        self.0.header.flags.set(self.0.header.flags.get() | f);
    }
    pub fn is_htmldda(&self) -> bool {
        self.has_flag(HTMLDDA)
    }
    /// Host payload of type `T`.
    #[inline]
    pub fn host<T: Host>(&self) -> Option<&T> {
        match &self.0.kind {
            Kind::Host(h) => (&***h as &dyn Any).downcast_ref::<T>(),
            _ => None,
        }
    }
    /// Whether there is an ordinary own property, apart from what `Exotic` adds.
    pub fn has_stored(&self, key: &PropKey) -> bool {
        self.raw_get(key).is_some()
    }
    /// Whether this is a function of a context that is gone.
    pub fn is_from_closed_realm(&self) -> bool {
        match &self.0.kind {
            Kind::Function(c) => c.realm.is_closed(),
            Kind::Native(n) => n.realm.is_closed(),
            _ => false,
        }
    }
    #[inline]
    pub fn is_callable(&self) -> bool {
        match &self.0.kind {
            Kind::Function(_) | Kind::Native(_) | Kind::Bound(_) => true,
            Kind::Proxy(p) => p.callable,
            _ => false,
        }
    }
    pub fn is_constructor(&self) -> bool {
        match &self.0.kind {
            Kind::Function(f) => f.code.is_constructor(),
            Kind::Native(n) => matches!(n.f, NativeKind::Ctor(_) | NativeKind::CtorClosure(_)),
            Kind::Bound(b) => b.target.is_constructor(),
            Kind::Proxy(p) => p.constructor,
            _ => false,
        }
    }
    /// True for genuine arrays; `Context::is_array` also looks through proxies.
    #[inline]
    pub fn is_array(&self) -> bool {
        matches!(self.0.kind, Kind::Array(_))
    }
    pub fn class_name(&self) -> &'static str {
        match &self.0.kind {
            Kind::Array(_) => "Array",
            Kind::Function(_) | Kind::Native(_) | Kind::Bound(_) => "Function",
            Kind::Error => "Error",
            Kind::Boolean(_) => "Boolean",
            Kind::Number(_) => "Number",
            Kind::String(_) => "String",
            Kind::Date(_) => "Date",
            Kind::RegExp(_) => "RegExp",
            Kind::Arguments | Kind::MappedArguments(_) => "Arguments",
            Kind::Promise(_) => "Promise",
            Kind::Host(h) => h.class_name(),
            _ => "Object",
        }
    }

    // ------------------------------------------------------------ raw storage

    /// Stored prototype. Proxies have none here.
    #[inline]
    pub fn raw_proto(&self) -> Option<Object> {
        self.0.d.borrow().proto.clone()
    }
    pub(crate) fn set_raw_proto(&self, p: Option<Object>) {
        let old = std::mem::replace(&mut self.0.d.borrow_mut().proto, p);
        drop(old);
    }

    /// Makes sure that there are slots. Most functions are never looked at, only called, so they
    /// get those for `length`, `name` and `prototype` here.
    #[inline]
    pub(crate) fn fill(&self) {
        if let Kind::Function(_) | Kind::Native(_) = &self.0.kind {
            self.fill_function();
        }
    }
    fn fill_function(&self) {
        let d = &mut *self.0.d.borrow_mut();
        if !d.slots.is_empty() || d.shape.props.is_empty() {
            return;
        }
        let (length, name) = match &self.0.kind {
            Kind::Function(f) => (f.code.length, &f.code.name),
            Kind::Native(f) => (f.length, &f.name),
            _ => return,
        };
        d.slots.reserve_exact(d.shape.props.len());
        d.slots.push(Slot::Value(Value::from(length)));
        d.slots.push(Slot::Value(Value::String(name.clone())));
        if d.shape.props.len() > 2 {
            // Created on first use; see `Context::materialize`.
            d.slots.push(Slot::Value(Value::Uninit));
        }
    }

    /// Own property from ordinary storage, ignoring exotic behaviour.
    pub(crate) fn raw_get(&self, key: &PropKey) -> Option<Prop> {
        self.fill();
        let d = self.0.d.borrow();
        match key {
            PropKey::Atom(a) => {
                let i = d.shape.find(a)?;
                Some(Prop { slot: d.slots[i].clone(), flags: d.shape.flags(i) })
            }
            PropKey::Index(i) => match &d.elems {
                Elems::Dense(v) => match v.get(*i as usize) {
                    None | Some(Value::Uninit) => None,
                    Some(v) => Some(Prop { slot: Slot::Value(v.clone()), flags: ALL }),
                },
                Elems::Sparse(m) => m.get(i).cloned(),
            },
        }
    }

    /// Whether this is an ordinary object without properties.
    pub(crate) fn is_blank(&self) -> bool {
        let d = self.0.d.borrow();
        matches!(self.0.kind, Kind::Ordinary)
            && d.shape.props.is_empty()
            && !d.shape.is_dict()
            && matches!(&d.elems, Elems::Dense(v) if v.is_empty())
    }
    /// Flags of an own property in ordinary storage.
    pub(crate) fn raw_flags(&self, key: &PropKey) -> Option<u8> {
        let d = self.0.d.borrow();
        match key {
            PropKey::Atom(a) => d.shape.find(a).map(|i| d.shape.flags(i)),
            PropKey::Index(i) => match &d.elems {
                Elems::Dense(v) => v.get(*i as usize).filter(|v| !v.is_uninit()).map(|_| ALL),
                Elems::Sparse(m) => m.get(i).map(|p| p.flags),
            },
        }
    }

    /// Adds or replaces an own property in ordinary storage. No checks. Keeps an array's
    /// `length` above the index.
    pub(crate) fn raw_put(&self, key: &PropKey, slot: Slot, flags: u8) {
        self.fill();
        let mut d = self.0.d.borrow_mut();
        let d = &mut *d;
        let old = match key {
            PropKey::Atom(a) => match d.shape.find(a) {
                Some(i) => {
                    Shape::set_flags(&mut d.shape, i, flags);
                    Some(std::mem::replace(&mut d.slots[i], slot))
                }
                None => {
                    Shape::add(&mut d.shape, a, flags);
                    d.push_slot(slot);
                    None
                }
            },
            PropKey::Index(i) => {
                let i = *i;
                if let Kind::Array(l) = &self.0.kind
                    && i >= l.len.get()
                {
                    l.len.set(i + 1);
                }
                if let Elems::Dense(v) = &mut d.elems {
                    let n = v.len();
                    let near = (i as usize) <= n + 64 + n / 4;
                    match slot {
                        Slot::Value(val) if flags == ALL && near && !val.is_uninit() => {
                            if (i as usize) < n {
                                let old = std::mem::replace(&mut v[i as usize], val);
                                Some(Slot::Value(old))
                            } else {
                                if i as usize > n {
                                    v.resize(i as usize, Value::Uninit);
                                }
                                v.push(val);
                                None
                            }
                        }
                        slot => {
                            make_sparse(&mut d.elems).insert(i, Prop { slot, flags });
                            None
                        }
                    }
                } else {
                    make_sparse(&mut d.elems).insert(i, Prop { slot, flags }).map(|p| p.slot)
                }
            }
        };
        drop(old);
    }

    pub(crate) fn raw_delete(&self, key: &PropKey) {
        self.fill();
        let mut d = self.0.d.borrow_mut();
        let d = &mut *d;
        match key {
            PropKey::Atom(a) => {
                if let Some(i) = d.shape.find(a) {
                    let compact = Shape::remove(&mut d.shape, i);
                    d.slots[i] = Slot::Value(Value::Undefined);
                    if compact {
                        let props = &d.shape.props;
                        let mut n = 0;
                        d.slots.retain(|_| {
                            n += 1;
                            props[n - 1].is_some()
                        });
                        Shape::compact(&mut d.shape);
                    }
                }
            }
            PropKey::Index(i) => match &mut d.elems {
                Elems::Dense(v) => {
                    let i = *i as usize;
                    if i + 1 == v.len() {
                        v.pop();
                        while matches!(v.last(), Some(Value::Uninit)) {
                            v.pop();
                        }
                    } else if i < v.len() {
                        v[i] = Value::Uninit;
                    }
                }
                Elems::Sparse(m) => {
                    m.remove(i);
                }
            },
        }
    }

    /// Own keys in ordinary storage: indexes, then strings, then symbols. No private names.
    pub fn raw_keys(&self) -> Vec<PropKey> {
        let d = self.0.d.borrow();
        let mut out = Vec::with_capacity(d.slots.len());
        match &d.elems {
            Elems::Dense(v) => out.extend(
                v.iter()
                    .enumerate()
                    .filter(|(_, v)| !v.is_uninit())
                    .map(|(i, _)| PropKey::Index(i as u32)),
            ),
            Elems::Sparse(m) => out.extend(m.keys().map(|&i| PropKey::Index(i))),
        }
        let mut symbols = false;
        for (a, _) in d.shape.props.iter().flatten() {
            if a.is_string() {
                out.push(PropKey::Atom(a.clone()));
            } else {
                symbols |= a.is_symbol();
            }
        }
        if symbols {
            for (a, _) in d.shape.props.iter().flatten() {
                if a.is_symbol() {
                    out.push(PropKey::Atom(a.clone()));
                }
            }
        }
        out
    }

    /// The layout, if it lists all that a `for-in` loop visits.
    pub(crate) fn for_in_shape(&self) -> Option<Rc<Shape>> {
        let d = self.0.d.borrow();
        let plain = matches!(self.0.kind, Kind::Ordinary)
            && matches!(&d.elems, Elems::Dense(v) if v.is_empty())
            && d.proto.as_ref().is_none_or(Object::nothing_enumerable);
        plain.then(|| d.shape.clone())
    }

    /// Whether plain objects all the way up the prototype chain have no enumerable properties,
    /// like the built-in prototypes. False when unsure.
    pub(crate) fn nothing_enumerable(&self) -> bool {
        let mut o = Some(self.clone());
        while let Some(this) = o {
            let d = this.0.d.borrow();
            let plain = matches!(this.0.kind, Kind::Ordinary | Kind::Array(_));
            let empty = match &d.elems {
                Elems::Dense(v) => v.is_empty(),
                Elems::Sparse(m) => m.is_empty(),
            };
            if !plain || !empty || d.shape.any_enumerable() {
                return false;
            }
            o = d.proto.clone();
        }
        true
    }

    /// Length of a genuine array.
    #[inline]
    pub fn array_len(&self) -> Option<u32> {
        match &self.0.kind {
            Kind::Array(l) => Some(l.len.get()),
            _ => None,
        }
    }

    /// Runs `f` on the elements when this is a dense array without holes whose elements cover
    /// its whole length. `f` must not run JS code.
    pub fn with_dense<R>(&self, f: impl FnOnce(&[Value]) -> R) -> Option<R> {
        let d = self.0.d.borrow();
        match (&self.0.kind, &d.elems) {
            (Kind::Array(l), Elems::Dense(v))
                if v.len() == l.len.get() as usize && !v.iter().any(|v| v.is_uninit()) =>
            {
                Some(f(v))
            }
            _ => None,
        }
    }

    /// Like [`Object::with_dense`], but may change the elements; `length` follows the vector.
    /// Fails for arrays that are frozen, sealed, non-extensible or have a read-only length.
    pub fn with_dense_mut<R>(&self, f: impl FnOnce(&mut ThinVec<Value>) -> R) -> Option<R> {
        let mut d = self.0.d.borrow_mut();
        match (&self.0.kind, &mut d.elems) {
            (Kind::Array(l), Elems::Dense(v))
                if l.writable.get()
                    && !self.has_flag(NOT_EXTENSIBLE)
                    && v.len() == l.len.get() as usize
                    && !v.iter().any(|v| v.is_uninit()) =>
            {
                let r = f(v);
                l.len.set(v.len() as u32);
                Some(r)
            }
            _ => None,
        }
    }

    pub(crate) fn trace(&self, t: &mut Tracer) {
        let d = self.0.d.borrow();
        if let Some(p) = &d.proto {
            t.object(p);
        }
        d.slots.iter().for_each(|s| trace_slot(s, t));
        match &d.elems {
            Elems::Dense(v) => t.values(v),
            Elems::Sparse(m) => m.values().for_each(|p| trace_slot(&p.slot, t)),
        }
        match &self.0.kind {
            Kind::Function(f) => f.trace(t),
            Kind::Native(n) => n.trace(t),
            Kind::Bound(b) => {
                t.object(&b.target);
                t.value(&b.this);
                t.values(&b.args);
            }
            Kind::MappedArguments(m) => m.borrow().iter().flatten().for_each(|c| t.cell(c)),
            Kind::Promise(p) => p.borrow().trace(t),
            Kind::Proxy(p) => {
                if let Some((a, b)) = &*p.pair.borrow() {
                    t.object(a);
                    t.object(b);
                }
            }
            Kind::Generator(g) => g.trace(t),
            Kind::TypedArray(v) | Kind::DataView(v) => t.object(&v.buffer),
            Kind::Host(h) => h.trace(t),
            Kind::RegExp(r) => r.legacy.iter().for_each(|r| t.realm(r)),
            _ => {}
        }
    }

    /// Empties a garbage object. Fields fixed at creation can stay: every cycle passes through
    /// something mutable.
    pub(crate) fn clear(&self) {
        let old = std::mem::take(&mut *self.0.d.borrow_mut());
        drop(old);
        match &self.0.kind {
            Kind::Function(f) => f.clear(),
            Kind::MappedArguments(m) => drop(std::mem::take(&mut *m.borrow_mut())),
            Kind::Promise(p) => {
                let old = p.replace(PromiseData::default());
                drop(old);
            }
            Kind::Proxy(p) => drop(p.pair.take()),
            Kind::Generator(g) => g.clear(),
            Kind::Host(h) => h.clear(),
            _ => {}
        }
    }
}

fn trace_slot(s: &Slot, t: &mut Tracer) {
    match s {
        Slot::Value(v) => t.value(v),
        Slot::Accessor(a) => {
            // The Rc is only shared for the duration of a copy, so its contents count once.
            a.get.iter().chain(a.set.iter()).for_each(|o| t.object(o));
        }
        Slot::Cell(c) => t.cell(c),
    }
}

/// Switches element storage to the sparse form.
pub(crate) fn make_sparse(e: &mut Elems) -> &mut BTreeMap<u32, Prop> {
    if let Elems::Dense(v) = e {
        let m = std::mem::take(v)
            .into_iter()
            .enumerate()
            .filter(|(_, v)| !v.is_uninit())
            .map(|(i, v)| (i as u32, Prop { slot: Slot::Value(v), flags: ALL }))
            .collect();
        *e = Elems::Sparse(Box::new(m));
    }
    match e {
        Elems::Sparse(m) => m,
        Elems::Dense(_) => unreachable!(),
    }
}
