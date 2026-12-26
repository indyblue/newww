//! Slow paths and helpers of the interpreter.

use crate::atom::{Atom, PropKey};
use crate::bytecode::*;
use crate::context::*;
use crate::convert::Hint;
use crate::heap::{CellRef, Tracer};
use crate::interp::Resume;
use crate::iter::{ArrayIter, IterRecord};
use crate::ic::Ic;
use crate::object::*;
use crate::shape::*;
use crate::string::JsStr;
use crate::value::{JsResult, Value};
use num_bigint::{BigInt, Sign};
use num_traits::{Signed, ToPrimitive, Zero};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use thin_vec::ThinVec;

/// Largest BigInt, in bits. Converting one of this size to decimal takes seconds, as division is
/// quadratic.
pub(crate) const MAX_BIGINT_BITS: u64 = 1 << 24;

/// State of a `for-in` loop.
struct ForIn {
    cur: RefCell<Option<Object>>,
    keys: RefCell<Vec<PropKey>>,
    pos: Cell<usize>,
    seen: RefCell<HashSet<PropKey>>,
    /// Layout at the start of a plain object, which then lists the keys instead of `keys`.
    shape: Option<Rc<Shape>>,
}
impl Host for ForIn {
    fn trace(&self, t: &mut Tracer) {
        self.cur.borrow().iter().for_each(|o| t.object(o));
    }
    fn clear(&self) {
        drop(self.cur.take());
    }
}

/// Copies the enumerable properties of an ordinary object without getters, where no JS code can
/// run. False if `src` is not one. `target` is a literal under construction.
fn copy_plain(target: &Object, src: &Object, excluded: &[PropKey]) -> bool {
    if src.has_flag(NAMED_EXOTIC | INDEX_EXOTIC) || src == target {
        return false;
    }
    let s = src.0.d.borrow();
    let Elems::Dense(elems) = &s.elems else { return false };
    if s.slots.iter().any(|s| !matches!(s, Slot::Value(v) if !v.is_uninit())) {
        return false;
    }
    let all = excluded.is_empty() && !s.shape.is_dict() && s.shape.props.iter().flatten().all(|p| p.1 == ALL && !p.0.is_private());
    if all && target.is_blank() {
        let mut t = target.0.d.borrow_mut();
        t.shape = s.shape.clone();
        t.slots = s.slots.clone();
        t.elems = Elems::Dense(elems.clone());
        return true;
    }
    for (i, v) in elems.iter().enumerate().filter(|(_, v)| !v.is_uninit()) {
        let key = PropKey::Index(i as u32);
        if !excluded.contains(&key) {
            target.raw_put(&key, Slot::Value(v.clone()), ALL);
        }
    }
    for symbols in [false, true] {
        for (p, v) in s.shape.props.iter().zip(&s.slots) {
            if let Some((a, flags)) = p
                && flags & ENUMERABLE != 0
                && !a.is_private()
                && a.is_symbol() == symbols
                && !excluded.iter().any(|k| k.as_atom() == Some(a))
            {
                target.raw_put(&PropKey::Atom(a.clone()), v.clone(), ALL);
            }
        }
    }
    true
}

fn private_key(name: &Value) -> PropKey {
    match name {
        Value::Symbol(a) => PropKey::Atom(a.clone()),
        _ => PropKey::Index(0),
    }
}

impl Context {
    // ------------------------------------------------------------ operators

    pub(crate) fn add(&mut self, a: &Value, b: &Value) -> JsResult<Value> {
        let a = self.to_primitive(a, Hint::Default)?;
        let b = self.to_primitive(b, Hint::Default)?;
        if a.is_string() || b.is_string() {
            let (a, b) = (self.to_string(&a)?, self.to_string(&b)?);
            return self.concat(&a, &b);
        }
        self.arith(Op::Add, &a, &b)
    }
    pub(crate) fn concat(&mut self, a: &JsStr, b: &JsStr) -> JsResult<Value> {
        let len = a.len() + b.len();
        self.check_string_len(len)?;
        self.charge(len);
        Ok(Value::String(a.concat(b)))
    }
    /// Any arithmetic or bitwise operator, after the fast paths failed.
    #[inline(never)]
    pub(crate) fn arith(&mut self, op: Op, a: &Value, b: &Value) -> JsResult<Value> {
        let a = self.to_numeric(a)?;
        let b = self.to_numeric(b)?;
        if let (Value::BigInt(x), Value::BigInt(y)) = (&a, &b) {
            return self.bigint_op(op, x, y).map(Value::bigint);
        }
        let (Some(x), Some(y)) = (a.as_f64(), b.as_f64()) else {
            return Err(self.type_error("Cannot mix BigInt and other types, use explicit conversions"));
        };
        let (i, j) = (crate::convert::f64_to_i32(x), crate::convert::f64_to_i32(y));
        Ok(match op {
            Op::Add => Value::num(x + y),
            Op::Sub => Value::num(x - y),
            Op::Mul => Value::num(x * y),
            Op::Div => Value::num(x / y),
            Op::Mod => Value::num(x % y),
            Op::Exp => Value::num(crate::builtins::pow(x, y)),
            Op::Shl => Value::int(i.wrapping_shl(j as u32)),
            Op::Shr => Value::int(i.wrapping_shr(j as u32)),
            Op::UShr => Value::from((i as u32).wrapping_shr(j as u32)),
            Op::BitAnd => Value::int(i & j),
            Op::BitOr => Value::int(i | j),
            _ => Value::int(i ^ j),
        })
    }
    fn bigint_op(&mut self, op: Op, x: &BigInt, y: &BigInt) -> JsResult<BigInt> {
        let too_big = "Maximum BigInt size exceeded";
        Ok(match op {
            Op::Add => x + y,
            Op::Sub => x - y,
            Op::Mul => {
                if x.bits() + y.bits() > MAX_BIGINT_BITS {
                    return Err(self.range_error(too_big));
                }
                x * y
            }
            Op::Div | Op::Mod => {
                if y.is_zero() {
                    return Err(self.range_error("Division by zero"));
                }
                if op == Op::Div { x / y } else { x % y }
            }
            Op::Exp => {
                if y.is_negative() {
                    return Err(self.range_error("Exponent must be non-negative"));
                }
                let small = x.bits() <= 1;
                match y.to_u32() {
                    Some(n) if small || x.bits() * n as u64 <= MAX_BIGINT_BITS => x.pow(n),
                    // 0, 1 and -1 to a huge power
                    None if small => {
                        if x.is_negative() && !y.bit(0) { -x } else { x.clone() }
                    }
                    _ => return Err(self.range_error(too_big)),
                }
            }
            Op::Shl | Op::Shr => {
                let left = (op == Op::Shl) == (y.sign() != Sign::Minus);
                match y.magnitude().to_u64() {
                    Some(n) if left && (x.is_zero() || x.bits() + n <= MAX_BIGINT_BITS) => {
                        if x.is_zero() { BigInt::ZERO } else { x << n }
                    }
                    _ if left && !x.is_zero() => return Err(self.range_error(too_big)),
                    Some(n) if !left => x >> n,
                    _ if x.is_negative() => BigInt::from(-1),
                    _ => BigInt::ZERO,
                }
            }
            Op::BitAnd => x & y,
            Op::BitOr => x | y,
            Op::BitXor => x ^ y,
            _ => return Err(self.type_error("BigInts have no unsigned right shift, use >> instead")),
        })
    }
    /// ToNumeric(v) + d
    pub(crate) fn increment(&mut self, v: &Value, d: i32) -> JsResult<Value> {
        Ok(match self.to_numeric(v)? {
            Value::BigInt(b) => Value::bigint(&*b + d),
            n => Value::num(n.as_f64().unwrap_or(f64::NAN) + d as f64),
        })
    }

    // ------------------------------------------------------------ properties

    /// `target[key] = v` for any value.
    pub(crate) fn put_value(&mut self, target: &Value, key: &PropKey, v: Value, strict: bool) -> JsResult<()> {
        let done = match target {
            Value::Object(o) => self.set_with(o, key, v, None)?,
            Value::Undefined | Value::Null | Value::Uninit => {
                return Err(self.type_error(&format!("Cannot set properties of {target:?} (setting '{key:?}')")));
            }
            _ => {
                let o = self.to_object(target)?;
                // Setters on the wrapper's prototype chain see the primitive.
                match self.get_own(&o, key)? {
                    Some(_) => false,
                    None => match o.raw_proto() {
                        Some(p) => self.set_with(&p, key, v, Some(target))?,
                        None => false,
                    },
                }
            }
        };
        if !done && strict {
            return Err(self.type_error(&format!("Cannot assign to read only property '{key:?}' of object")));
        }
        Ok(())
    }

    /// Elements of arrays, typed arrays and strings
    #[inline]
    pub(crate) fn fast_index(o: &Value, k: &Value) -> Option<Value> {
        if let Value::Int(i @ 0..) = k {
            let i = *i as usize;
            match o {
                Value::Object(ob) => {
                    if let Kind::TypedArray(t) = ob.kind() {
                        return t.get(i);
                    } else if !ob.has_flag(INDEX_EXOTIC)
                        && let Elems::Dense(e) = &ob.0.d.borrow().elems
                        && let Some(v) = e.get(i)
                        && !v.is_uninit()
                    {
                        return Some(v.clone());
                    }
                }
                Value::String(s) if i < s.len() => return Some(Value::String(JsStr::from_unit(s.at(i)))),
                _ => {}
            }
        }
        None
    }
    #[inline(never)]
    pub(crate) fn get_index(&mut self, o: &Value, k: &Value) -> JsResult<Value> {
        if o.is_nullish() {
            let k = match k {
                Value::String(s) => s.to_string(),
                k => format!("{k:?}"),
            };
            return Err(self.type_error(&format!("Cannot read properties of {o:?} (reading '{k}')")));
        }
        let key = self.to_key(k)?;
        self.get_value(o, &key)
    }
    #[inline]
    pub(crate) fn put_index(&mut self, o: &Value, k: &Value, v: Value, strict: bool) -> JsResult<()> {
        if let (Value::Object(ob), Value::Int(i @ 0..)) = (o, k) {
            let i = *i as usize;
            match ob.kind() {
                Kind::Array(_) => {
                    let mut d = ob.0.d.borrow_mut();
                    if let Elems::Dense(e) = &mut d.elems
                        && let Some(slot) = e.get_mut(i)
                        && !slot.is_uninit()
                    {
                        let old = std::mem::replace(slot, v);
                        drop(d);
                        drop(old);
                        return Ok(());
                    }
                }
                Kind::TypedArray(t) if v.is_number() && !t.ty.is_bigint() && !t.buf().immutable => {
                    t.set(i, &v);
                    return Ok(());
                }
                _ => {}
            }
        }
        self.put_index_slow(o, k, v, strict)
    }
    #[inline(never)]
    fn put_index_slow(&mut self, o: &Value, k: &Value, v: Value, strict: bool) -> JsResult<()> {
        if o.is_nullish() {
            return Err(self.type_error(&format!("Cannot set properties of {o:?}")));
        }
        let key = self.to_key(k)?;
        self.put_value(o, &key, v, strict)
    }
    pub(crate) fn delete_value(&mut self, o: &Value, key: Result<PropKey, Value>, strict: bool) -> JsResult<Value> {
        if o.is_nullish() {
            return Err(self.type_error(&format!("Cannot convert {o:?} to object")));
        }
        let key = match key {
            Ok(k) => k,
            Err(v) => self.to_key(&v)?,
        };
        let o = self.to_object(o)?;
        let r = self.delete(&o, &key)?;
        if !r && strict {
            return Err(self.type_error(&format!("Cannot delete property '{key:?}' of object")));
        }
        Ok(Value::bool(r))
    }

    pub(crate) fn super_get(&mut self, this: &Value, base: &Value, key: &Value) -> JsResult<Value> {
        let key = self.to_key(key)?;
        match base {
            Value::Object(b) => self.get_with(b, &key, Some(this)),
            _ => Err(self.type_error(&format!("Cannot read properties of null (reading '{key:?}')"))),
        }
    }
    pub(crate) fn super_put(&mut self, this: &Value, base: &Value, key: &Value, v: Value, strict: bool) -> JsResult<()> {
        let key = self.to_key(key)?;
        let Value::Object(b) = base else {
            return Err(self.type_error(&format!("Cannot set properties of null (setting '{key:?}')")));
        };
        if !self.set_with(b, &key, v, Some(this))? && strict {
            return Err(self.type_error(&format!("Cannot assign to read only property '{key:?}' of object")));
        }
        Ok(())
    }

    // ------------------------------------------------------------ private names

    fn private_slot(&mut self, o: &Value, name: &Value, write: bool) -> JsResult<(Object, Prop)> {
        let key = private_key(name);
        if let Value::Object(o) = o
            && let Some(p) = o.raw_get(&key)
        {
            return Ok((o.clone(), p));
        }
        let what = if write { "write" } else { "read" };
        let name = fn_name(&key, "");
        Err(self.type_error(&format!("Cannot {what} private member {name} from an object whose class did not declare it")))
    }
    pub(crate) fn get_private(&mut self, o: &Value, name: &Value) -> JsResult<Value> {
        if let Value::Object(ob) = o
            && let Some(Slot::Value(v)) = ob.raw_get(&private_key(name)).map(|p| p.slot)
        {
            return Ok(v);
        }
        match self.private_slot(o, name, false)?.1.slot {
            Slot::Value(v) => Ok(v),
            Slot::Accessor(a) => match &a.get {
                Some(f) => self.call(&f.into(), o, &[]),
                None => Err(self.type_error("Private accessor was defined without a getter")),
            },
            Slot::Cell(c) => Ok(c.get()),
        }
    }
    pub(crate) fn put_private(&mut self, o: &Value, name: &Value, v: Value) -> JsResult<()> {
        let (ob, p) = self.private_slot(o, name, true)?;
        match &p.slot {
            Slot::Accessor(a) => match &a.set {
                Some(f) => {
                    self.call(&f.into(), o, &[v])?;
                }
                None => return Err(self.type_error("Private accessor was defined without a setter")),
            },
            _ if p.writable() => ob.raw_put(&private_key(name), Slot::Value(v), WRITABLE),
            _ => return Err(self.type_error("Private method is not writable")),
        }
        Ok(())
    }
    pub(crate) fn define_private(&mut self, o: &Value, name: &Value, v: Value) -> JsResult<()> {
        let key = private_key(name);
        if let Value::Object(o) = o {
            if o.raw_get(&key).is_some() {
                return Err(self.type_error("Cannot initialize a private field twice on the same object"));
            }
            self.check_private_extensible(o)?;
            o.raw_put(&key, Slot::Value(v), WRITABLE);
        }
        Ok(())
    }
    fn check_private_extensible(&mut self, o: &Object) -> JsResult<()> {
        if o.has_flag(NOT_EXTENSIBLE) {
            return Err(self.type_error("Cannot define a private member on a non-extensible object"));
        }
        Ok(())
    }
    pub(crate) fn define_private_method(&mut self, o: &Value, name: &Value, f: Value, kind: u8) -> JsResult<()> {
        let key = private_key(name);
        let (Value::Object(o), Value::Object(func)) = (o, &f) else { return Ok(()) };
        self.check_private_extensible(o)?;
        let old = o.raw_get(&key);
        if kind == 0 {
            if old.is_some() {
                return Err(self.type_error("Cannot initialize a private method twice on the same object"));
            }
            o.raw_put(&key, Slot::Value(f), 0);
            return Ok(());
        }
        let (mut get, mut set) = match old.map(|p| p.slot) {
            Some(Slot::Accessor(a)) => (a.get.clone(), a.set.clone()),
            _ => (None, None),
        };
        let half = if kind == 1 { &mut get } else { &mut set };
        if half.is_some() {
            return Err(self.type_error("Cannot initialize a private accessor twice on the same object"));
        }
        *half = Some(func.clone());
        o.raw_put(&key, Slot::Accessor(Rc::new(Accessor { get, set })), ACCESSOR);
        Ok(())
    }
    pub(crate) fn has_private(&mut self, o: &Value, name: &Value) -> JsResult<bool> {
        match o {
            Value::Object(o) => Ok(o.raw_get(&private_key(name)).is_some()),
            _ => Err(self.type_error("Cannot use 'in' operator to search for a private field in a non-object")),
        }
    }

    // ------------------------------------------------------------ literals and classes

    /// CopyDataProperties.
    pub(crate) fn copy_data(&mut self, target: &Object, src: &Value, excluded: &[Value]) -> JsResult<()> {
        if src.is_nullish() {
            return Ok(());
        }
        let excluded = excluded.iter().map(|k| self.to_key(k)).collect::<JsResult<Vec<_>>>()?;
        let src = self.to_object(src)?;
        if copy_plain(target, &src, &excluded) {
            return Ok(());
        }
        for key in self.own_keys(&src)? {
            self.poll()?;
            if excluded.contains(&key) {
                continue;
            }
            if self.get_own(&src, &key)?.is_some_and(|p| p.enumerable()) {
                let v = self.get(&src, &key)?;
                self.create_data(target, &key, v)?;
            }
        }
        Ok(())
    }
    pub(crate) fn name_function(&self, f: &Object, name: JsStr) {
        self.def(f, K::name, name, CONFIG);
    }
    /// `kind`: 0 method, 1 getter, 2 setter, +4 to name the function after the key.
    pub(crate) fn define_method(&mut self, o: &Value, key: &Value, f: &Value, kind: u8, enumerable: bool) -> JsResult<()> {
        let (Value::Object(o), Value::Object(f)) = (o, f) else { return Ok(()) };
        let key = self.to_key(key)?;
        if kind & 4 != 0 {
            self.name_function(f, fn_name(&key, ["", "get ", "set "][kind as usize & 3]));
        }
        if let Kind::Function(c) = f.kind() {
            *c.links().home.borrow_mut() = Some(o.clone());
        }
        let e = if enumerable { ENUMERABLE } else { 0 };
        let desc = match kind & 3 {
            0 => Desc::data(f, WRITABLE | CONFIGURABLE | e),
            // An existing other half is kept.
            1 => Desc { set: None, ..Desc::accessor(Some(f.clone()), None, CONFIGURABLE | e) },
            _ => Desc { get: None, ..Desc::accessor(None, Some(f.clone()), CONFIGURABLE | e) },
        };
        self.define_or_throw(o, &key, desc)
    }
    /// Links a class constructor with its parent. Returns the prototype.
    pub(crate) fn define_class(&mut self, heritage: &Value, ctor: &Value) -> JsResult<Object> {
        let (proto_parent, ctor_parent) = match heritage {
            Value::Uninit => (Some(self.intr(I::ObjectP)), None),
            Value::Null => (None, None),
            Value::Object(h) if h.is_constructor() => match self.get(h, K::prototype)? {
                Value::Object(p) => (Some(p), Some(h.clone())),
                Value::Null => (None, Some(h.clone())),
                _ => return Err(self.type_error("Class extends value does not have valid prototype property")),
            },
            v => return Err(self.type_error(&format!("Class extends value {v:?} is not a constructor or null"))),
        };
        let proto = Object::new(Kind::Ordinary, proto_parent);
        if let Value::Object(c) = ctor {
            if let Some(p) = ctor_parent {
                c.set_raw_proto(Some(p));
            }
            if let Kind::Function(f) = c.kind() {
                *f.links().home.borrow_mut() = Some(proto.clone());
            }
            self.link_class(c, &proto);
        }
        Ok(proto)
    }
    pub(crate) fn super_call(&mut self, parent: &Value, args: &[Value], new_target: Option<&Object>) -> JsResult<Value> {
        match parent {
            Value::Object(p) if p.is_constructor() => self.construct(p, args, new_target),
            _ => Err(self.type_error("Super constructor is not a constructor")),
        }
    }
    pub(crate) fn regexp_literal(&mut self, lit: &RegexLit) -> JsResult<Object> {
        let cached = lit.program.borrow().clone();
        let program = match cached {
            Some(p) => p,
            None => match nw_regexp::Regex::compile(&lit.source.units(), &lit.flags.to_string()) {
                Ok(p) => {
                    let p = Rc::new(p);
                    *lit.program.borrow_mut() = Some(p.clone());
                    p
                }
                Err(e) => return Err(self.syntax_error(&e.message)),
            },
        };
        Ok(crate::builtins::new_regexp(self, &lit.source, &lit.flags, program))
    }
    pub(crate) fn template_object(&mut self, lit: &TemplateLit) -> Object {
        if let Some(o) = &*lit.object.borrow() {
            return o.clone();
        }
        let cooked = lit.parts.iter().map(|p| p.0.clone().into()).collect();
        let raw = lit.parts.iter().map(|p| Value::from(&p.1)).collect();
        let (o, raw) = (self.new_array(cooked), self.new_array(raw));
        self.def(&o, K::raw, &raw, 0);
        for a in [&raw, &o] {
            // Cannot fail on fresh arrays.
            let _ = self.freeze(a);
        }
        *lit.object.borrow_mut() = Some(o.clone());
        o
    }
    fn freeze(&mut self, o: &Object) -> JsResult<()> {
        self.prevent_extensions(o)?;
        for k in self.own_keys(o)? {
            let d = Desc { writable: Some(false), configurable: Some(false), ..Desc::default() };
            self.define_own(o, &k, d)?;
        }
        Ok(())
    }

    pub(crate) fn new_arguments(&mut self, args: &[Value], mapped: Option<Vec<Option<CellRef>>>, func: &Object) -> Object {
        let sloppy = matches!(func.kind(), Kind::Function(f) if !f.code.strict) && mapped.is_some();
        let kind = match mapped {
            Some(m) => Kind::MappedArguments(Box::new(RefCell::new(m))),
            None => Kind::Arguments,
        };
        let proto = self.intr(I::ObjectP);
        let o = Object::with_layout(kind, Some(proto), Shape::root(), ThinVec::new(), args.into());
        self.def(&o, K::length, args.len(), HIDDEN);
        if let Some(v) = self.realm.try_intr(I::ArrayValues) {
            self.def(&o, Sym::Iterator, v, HIDDEN);
        }
        if sloppy {
            self.def(&o, K::callee, func, HIDDEN);
        } else if let Some(t) = self.realm.try_intr(I::ThrowTypeError) {
            let a = Accessor { get: Some(t.clone()), set: Some(t) };
            o.raw_put(&PropKey::Atom(self.atom(K::callee).clone()), Slot::Accessor(Rc::new(a)), ACCESSOR);
        }
        o
    }

    // ------------------------------------------------------------ iteration

    pub(crate) fn for_in_start(&mut self, v: &Value) -> JsResult<Object> {
        let cur = if v.is_nullish() { None } else { Some(self.to_object(v)?) };
        let shape = cur.as_ref().and_then(Object::for_in_shape);
        let keys = match &cur {
            Some(o) if shape.is_none() => self.own_keys(o)?,
            _ => Vec::new(),
        };
        let state = ForIn {
            shape,
            cur: RefCell::new(cur),
            keys: RefCell::new(keys),
            pos: Cell::new(0),
            seen: RefCell::default(),
        };
        Ok(Object::new_host(state, None))
    }
    pub(crate) fn for_in_next(&mut self, e: &Value) -> JsResult<Option<Value>> {
        let Some(s) = e.as_object().and_then(|o| o.host::<ForIn>()) else { return Ok(None) };
        if let (Some(shape), Some(cur)) = (&s.shape, &*s.cur.borrow()) {
            let same = Rc::ptr_eq(shape, &cur.0.d.borrow().shape);
            while let Some(p) = shape.props.get(s.pos.get()) {
                s.pos.set(s.pos.get() + 1);
                if let Some((a, flags)) = p
                    && a.is_string()
                    && let Some(flags) = if same { Some(*flags) } else { cur.raw_flags(&PropKey::Atom(a.clone())) }
                    && flags & ENUMERABLE != 0
                {
                    return Ok(Some(a.as_str().clone().into()));
                }
            }
            return Ok(None);
        }
        loop {
            let Some(cur) = s.cur.borrow().clone() else { return Ok(None) };
            let i = s.pos.get();
            let key = s.keys.borrow().get(i).cloned();
            let Some(key) = key else {
                let next = self.get_proto(&cur)?;
                if next.as_ref().is_none_or(Object::nothing_enumerable) {
                    *s.cur.borrow_mut() = None;
                    return Ok(None);
                }
                let keys = match &next {
                    Some(o) => self.own_keys(o)?,
                    None => Vec::new(),
                };
                *s.cur.borrow_mut() = next;
                // Deleted properties were removed from the list.
                s.seen.borrow_mut().extend(s.keys.replace(keys));
                s.pos.set(0);
                continue;
            };
            if key.is_symbol() || s.seen.borrow().contains(&key) {
                s.pos.set(i + 1);
                continue;
            }
            // Deleted meanwhile?
            let flags = if cur.has_flag(NAMED_EXOTIC | INDEX_EXOTIC) || cur.is_array() {
                self.get_own(&cur, &key)?.map(|p| p.flags)
            } else {
                cur.raw_flags(&key)
            };
            let Some(flags) = flags else {
                s.keys.borrow_mut().remove(i);
                continue;
            };
            s.pos.set(i + 1);
            if flags & ENUMERABLE != 0 {
                return Ok(Some(key.to_js_str().into()));
            }
        }
    }
    pub(crate) fn get_async_iterator(&mut self, v: &Value) -> JsResult<IterRecord> {
        let f = if v.is_nullish() { None } else { self.get_method(v, Sym::AsyncIterator)? };
        match f {
            Some(f) => self.iterator_from_method(v, &f.into()),
            None => {
                let it = self.get_iterator(v)?;
                crate::builtins::async_from_sync(self, it)
            }
        }
    }
    /// IteratorStepValue; None when done.
    #[inline]
    pub(crate) fn iter_step_raw(&mut self, iter: &Object, next: &Value) -> JsResult<Option<Value>> {
        self.poll()?;
        // Built-in array iteration without allocating result objects.
        if let Some(a) = iter.host::<ArrayIter>()
            && Context::is_native_fn(next, crate::builtins::array_iterator_next)
        {
            return self.array_iter_step(a);
        }
        if let Some(v) = crate::builtins::fast_step(self, iter, next) {
            return Ok(v);
        }
        if let Some(v) = crate::builtins::string_step(iter, next) {
            return Ok(v);
        }
        let r = self.call(next, &Value::Object(iter.clone()), &[])?;
        let Value::Object(r) = r else {
            return Err(self.type_error(&format!("Iterator result {r:?} is not an object")));
        };
        if self.get(&r, K::done)?.truthy() {
            return Ok(None);
        }
        Ok(Some(self.get(&r, K::value)?))
    }
    /// One `yield*` step. None when asked to return and the iterator has no `return` method.
    pub(crate) fn delegate_call(&mut self, it: &Value, next: &Value, mode: Resume, v: &Value) -> JsResult<Option<Value>> {
        let args = std::slice::from_ref(v);
        match mode {
            Resume::Next => self.call(next, it, args).map(Some),
            Resume::Return => match self.get_method(it, K::r#return)? {
                Some(f) => self.call(&f.into(), it, args).map(Some),
                None => Ok(None),
            },
            Resume::Throw => match self.get_method(it, K::throw)? {
                Some(f) => self.call(&f.into(), it, args).map(Some),
                None => {
                    if let Value::Object(it) = it {
                        self.iter_close(it)?;
                    }
                    Err(self.type_error("The iterator does not provide a 'throw' method"))
                }
            },
        }
    }

    // ------------------------------------------------------------ globals

    #[inline]
    pub(crate) fn get_global(&mut self, ic: &Ic, must_exist: bool) -> JsResult<Value> {
        {
            let lex = self.realm.lexicals.borrow();
            if ic.shape.get() == LEXICAL {
                if let Some((c, _)) = lex.cells.get(ic.slot.get() as usize) {
                    let v = c.get();
                    if !v.is_uninit() {
                        return Ok(v);
                    }
                }
            } else if ic.holder.get() == lex.cells.len() as u64
                && let Some(g) = &*self.realm.global.borrow()
            {
                let d = g.0.d.borrow();
                if d.shape.id.get() == ic.shape.get()
                    && let Some(Slot::Value(v)) = d.slots.get(ic.slot.get() as usize)
                    && !v.is_uninit()
                {
                    return Ok(v.clone());
                }
            }
        }
        self.get_global_slow(ic, must_exist)
    }
    #[inline(never)]
    fn get_global_slow(&mut self, ic: &Ic, must_exist: bool) -> JsResult<Value> {
        let lexical = self.realm.lexicals.borrow().find(&ic.atom);
        if let Some((i, c, _)) = lexical {
            ic.shape.set(LEXICAL);
            ic.slot.set(i);
            let v = c.get();
            if v.is_uninit() {
                return Err(self.reference_error(&format!("Cannot access '{}' before initialization", ic.atom.as_str())));
            }
            return Ok(v);
        }
        let g = self.global();
        if !g.has_flag(NAMED_EXOTIC) {
            let d = g.0.d.borrow();
            if let Some(i) = d.shape.find(&ic.atom)
                && matches!(d.slots[i], Slot::Value(_))
            {
                ic.shape.set(d.shape.id.get());
                ic.holder.set(self.realm.lexicals.borrow().cells.len() as u64);
                ic.slot.set(i as u32);
            }
        }
        if self.has_property(&g, &ic.atom)? {
            return self.get(&g, &ic.atom);
        }
        if must_exist {
            return Err(self.reference_error(&format!("{} is not defined", ic.atom.as_str())));
        }
        Ok(Value::Undefined)
    }
    pub(crate) fn put_global(&mut self, ic: &Ic, mut v: Value, strict: bool) -> JsResult<()> {
        let g = Value::Object(self.global());
        let lexicals = self.realm.lexicals.borrow().cells.len() as u64;
        if ic.shape.get() == LEXICAL {
            let cell = self.realm.lexicals.borrow().cells.get(ic.slot.get() as usize).map(|(c, _)| c.clone());
            if let Some(c) = cell.filter(|c| !c.get().is_uninit()) {
                c.set(v);
                return Ok(());
            }
        } else if ic.holder.get() == lexicals {
            match Self::ic_put(&g, ic, v) {
                Some(back) => v = back,
                None => return Ok(()),
            }
        }
        let lexical = self.realm.lexicals.borrow().find(&ic.atom);
        if let Some((i, c, is_const)) = lexical {
            if c.get().is_uninit() {
                return Err(self.reference_error(&format!("Cannot access '{}' before initialization", ic.atom.as_str())));
            }
            if is_const {
                return Err(self.type_error("Assignment to constant variable."));
            }
            c.set(v);
            ic.shape.set(LEXICAL);
            ic.slot.set(i);
            return Ok(());
        }
        if strict && !self.has_property(&self.global(), &ic.atom)? {
            return Err(self.reference_error(&format!("{} is not defined", ic.atom.as_str())));
        }
        let done = self.put_field(&g, ic, v, strict);
        ic.holder.set(lexicals);
        done
    }
    pub(crate) fn init_global_lexical(&mut self, name: &Atom, v: Value) {
        let c = self.realm.lexicals.borrow().find(name);
        if let Some((_, c, _)) = c {
            c.set(v);
        }
    }
    pub(crate) fn delete_global(&mut self, name: &Atom) -> JsResult<bool> {
        if self.realm.lexicals.borrow().find(name).is_some() {
            return Ok(false);
        }
        let g = self.global();
        self.delete(&g, name)
    }
    /// CreateGlobalFunctionBinding.
    pub(crate) fn define_global_function(&mut self, name: &Atom, f: Value, deletable: bool) -> JsResult<()> {
        let g = self.global();
        let key = PropKey::Atom(name.clone());
        let old = self.get_own(&g, &key)?;
        let desc = if old.is_none_or(|p| p.configurable()) {
            Desc::data(f.clone(), WRITABLE | ENUMERABLE | if deletable { CONFIGURABLE } else { 0 })
        } else {
            Desc { value: Some(f.clone()), ..Desc::default() }
        };
        self.define_or_throw(&g, &key, desc)?;
        self.set_with(&g, &key, f, None)?;
        Ok(())
    }
    /// GlobalDeclarationInstantiation, except for creating the functions.
    pub(crate) fn declare_globals(&mut self, g: &GlobalDecls) -> JsResult<()> {
        let global = self.global();
        let is_lexical = |ctx: &Context, a: &Atom| ctx.realm.lexicals.borrow().find(a).is_some();
        let redeclared = |ctx: &mut Context, a: &Atom| {
            Err(ctx.syntax_error(&format!("Identifier '{}' has already been declared", a.as_str())))
        };
        for (a, _) in &g.lexicals {
            let own = self.get_own(&global, &PropKey::Atom(a.clone()))?;
            if is_lexical(self, a) || own.is_some_and(|p| !p.configurable()) {
                return redeclared(self, a);
            }
        }
        for a in g.functions.iter().chain(&g.vars) {
            if is_lexical(self, a) {
                return redeclared(self, a);
            }
        }
        for a in &g.functions {
            let ok = match self.get_own(&global, &PropKey::Atom(a.clone()))? {
                None => self.is_extensible(&global)?,
                Some(p) => {
                    p.configurable() || !matches!(p.slot, Slot::Accessor(_)) && p.writable() && p.enumerable()
                }
            };
            if !ok {
                return Err(self.type_error(&format!("Cannot declare global function '{}'", a.as_str())));
            }
        }
        let mut create = Vec::new();
        for (a, annex_b) in g.vars.iter().map(|a| (a, false)).chain(g.annex_b.iter().map(|a| (a, true))) {
            if annex_b && is_lexical(self, a) {
                continue;
            }
            if self.get_own(&global, &PropKey::Atom(a.clone()))?.is_none() {
                if self.is_extensible(&global)? {
                    create.push(a);
                } else if !annex_b {
                    return Err(self.type_error(&format!("Cannot declare global variable '{}'", a.as_str())));
                }
            }
        }
        for a in create {
            let flags = WRITABLE | ENUMERABLE | if g.deletable { CONFIGURABLE } else { 0 };
            self.define_or_throw(&global, a, Desc::data(Value::Undefined, flags))?;
        }
        let mut lex = self.realm.lexicals.borrow_mut();
        for (a, is_const) in &g.lexicals {
            lex.add(a, *is_const);
        }
        Ok(())
    }

    // ------------------------------------------------------------ `with` and eval variables

    pub(crate) fn with_has(&mut self, o: &Value, name: &Atom, is_with: bool) -> JsResult<bool> {
        let Value::Object(o) = o else { return Ok(false) };
        if !self.has_property(o, name)? {
            return Ok(false);
        }
        if is_with && let Value::Object(u) = self.get(o, Sym::Unscopables)? {
            return Ok(!self.get(&u, name)?.truthy());
        }
        Ok(true)
    }
    pub(crate) fn with_get(&mut self, o: &Value, name: &Atom, is_with: bool, strict: bool) -> JsResult<Option<Value>> {
        if !self.with_has(o, name, is_with)? {
            return Ok(None);
        }
        let Value::Object(o) = o else { return Ok(None) };
        self.with_value(o, name, strict).map(Some)
    }
    /// GetBindingValue of an object environment.
    pub(crate) fn with_value(&mut self, o: &Object, name: &Atom, strict: bool) -> JsResult<Value> {
        if !self.has_property(o, name)? {
            if strict {
                return Err(self.reference_error(&format!("{} is not defined", name.as_str())));
            }
            return Ok(Value::Undefined);
        }
        self.get(o, name)
    }
    pub(crate) fn with_put(&mut self, o: &Value, name: &Atom, v: Value, strict: bool) -> JsResult<()> {
        let Value::Object(ob) = o else { return Ok(()) };
        if !self.has_property(ob, name)? && strict {
            return Err(self.reference_error(&format!("{} is not defined", name.as_str())));
        }
        self.put_value(o, &PropKey::Atom(name.clone()), v, strict)
    }
}

/// Marks a global access cache that points into `Lexicals::cells`.
const LEXICAL: u64 = u64::MAX;

/// Top-level let, const and class of scripts.
#[derive(Default)]
pub(crate) struct Lexicals {
    ids: std::collections::HashMap<Atom, u32>,
    /// Variable and whether it is constant.
    pub cells: Vec<(CellRef, bool)>,
}

impl Lexicals {
    pub(crate) fn variables(&self) -> Vec<crate::debug::Variable> {
        let mut ids: Vec<_> = self.ids.iter().collect();
        ids.sort_unstable_by_key(|(_, i)| **i);
        let one = |(a, i): (&Atom, &u32)| {
            let (c, is_const) = &self.cells[*i as usize];
            crate::debug::Variable::lexical(&a.as_str().to_string(), *is_const, c.clone())
        };
        ids.into_iter().map(one).collect()
    }
    fn find(&self, a: &Atom) -> Option<(u32, CellRef, bool)> {
        if self.cells.is_empty() {
            return None;
        }
        let i = *self.ids.get(a)?;
        let (c, k) = &self.cells[i as usize];
        Some((i, c.clone(), *k))
    }
    fn add(&mut self, a: &Atom, is_const: bool) {
        self.ids.insert(a.clone(), self.cells.len() as u32);
        self.cells.push((crate::heap::VarCell::new(Value::Uninit), is_const));
    }
}
