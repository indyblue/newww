//! Object internal methods (`[[Get]]`, `[[DefineOwnProperty]]`...) and related helpers.

use crate::atom::PropKey;
use crate::context::*;
use crate::function::{BoundFunc, NativeKind};
use crate::object::*;
use crate::shape::*;
use crate::string::JsStr;
use crate::value::{JsResult, Value};
use std::rc::Rc;

/// CanonicalNumericIndexString for typed arrays: Some(None) is numeric but not a valid index.
fn canonical_numeric(key: &PropKey) -> Option<Option<usize>> {
    match key {
        PropKey::Index(i) => Some(Some(*i as usize)),
        PropKey::Atom(a) if a.is_string() => {
            let s = a.as_str();
            if s.is_empty() || !(s.at(0) == 45 || s.at(0) == 73 || s.at(0) == 78 || (48..58).contains(&s.at(0))) {
                return None;
            }
            if s.eq_str("-0") {
                return Some(None);
            }
            let n = crate::convert::string_to_number(s);
            if crate::convert::number_to_js(n) != *s {
                return None;
            }
            Some((n >= 0.0 && n.fract() == 0.0 && n < 9e15).then_some(n as usize))
        }
        _ => None,
    }
}

impl Context {
    // ------------------------------------------------------------ get

    /// `o[key]`.
    #[inline]
    pub fn get(&mut self, o: &Object, key: impl ToKey) -> JsResult<Value> {
        let key = key.to_key(self);
        self.get_with(o, &key, None)
    }

    /// `[[Get]]` with an explicit receiver (None means `o`).
    pub fn get_with(&mut self, o: &Object, key: &PropKey, receiver: Option<&Value>) -> JsResult<Value> {
        let mut cur = o.clone();
        loop {
            let slow = match key {
                PropKey::Atom(a) => {
                    if a.is_private() {
                        false
                    } else if let Kind::Array(l) = cur.kind() {
                        if a.ptr_eq(self.atom(K::length)) {
                            return Ok(Value::from(l.len.get()));
                        }
                        false
                    } else {
                        cur.has_flag(NAMED_EXOTIC)
                    }
                }
                PropKey::Index(_) => cur.has_flag(INDEX_EXOTIC),
            };
            if slow {
                if let Kind::Proxy(p) = cur.kind() {
                    let own;
                    let r = match receiver {
                        Some(r) => r,
                        None => {
                            own = Value::Object(o.clone());
                            &own
                        }
                    };
                    return self.proxy_get(p, key, r);
                }
                if let Some(p) = self.get_own(&cur, key)? {
                    return self.slot_value(&p.slot, receiver, o);
                }
                if matches!(cur.kind(), Kind::TypedArray(_)) && canonical_numeric(key).is_some() {
                    return Ok(Value::Undefined);
                }
                match cur.raw_proto() {
                    Some(p) => cur = p,
                    None => return Ok(Value::Undefined),
                }
                continue;
            }
            cur.fill();
            let next = {
                let d = cur.0.d.borrow();
                let found = match key {
                    PropKey::Atom(a) => d.shape.find(a).map(|i| &d.slots[i]),
                    PropKey::Index(i) => match &d.elems {
                        Elems::Dense(v) => match v.get(*i as usize) {
                            Some(Value::Uninit) | None => None,
                            Some(v) => return Ok(v.clone()),
                        },
                        Elems::Sparse(m) => m.get(i).map(|p| &p.slot),
                    },
                };
                match found {
                    Some(Slot::Value(v)) if !v.is_uninit() => return Ok(v.clone()),
                    Some(s) => Err(s.clone()),
                    None => Ok(d.proto.clone()),
                }
            };
            match next {
                Ok(Some(p)) => cur = p,
                Ok(None) => return Ok(Value::Undefined),
                Err(Slot::Value(_)) => {
                    self.materialize(&cur, key);
                }
                Err(s) => return self.slot_value(&s, receiver, o),
            }
        }
    }

    /// Value of a slot, calling a getter with the receiver.
    pub(crate) fn slot_value(&mut self, s: &Slot, receiver: Option<&Value>, o: &Object) -> JsResult<Value> {
        match s {
            Slot::Value(v) => Ok(v.clone()),
            Slot::Accessor(a) => match &a.get {
                Some(g) => {
                    let g = Value::Object(g.clone());
                    match receiver {
                        Some(r) => self.call(&g, r, &[]),
                        None => self.call(&g, &Value::Object(o.clone()), &[]),
                    }
                }
                None => Ok(Value::Undefined),
            },
            Slot::Cell(c) => {
                let v = c.get();
                if v.is_uninit() {
                    return Err(self.reference_error("Cannot access binding before initialization"));
                }
                Ok(v)
            }
        }
    }

    /// Creates a property left for its first use: the `prototype` of a function, or a global.
    #[cold]
    pub(crate) fn materialize(&mut self, o: &Object, key: &PropKey) {
        let Kind::Function(f) = o.kind() else {
            let realm = Realm::with_global(o).unwrap_or_else(|| self.realm.clone());
            let v = self.with_realm(&realm, |ctx| crate::builtins::lazy_global(ctx, key));
            return o.raw_put(key, Slot::Value(v), HIDDEN);
        };
        let realm = f.realm.clone();
        let gen_parent = match (f.code.is_generator, f.code.is_async) {
            (true, false) => Some(I::GeneratorP),
            (true, true) => Some(I::AsyncGeneratorP),
            _ => None,
        };
        let proto = Object::new(Kind::Ordinary, Some(realm.intr(gen_parent.unwrap_or(I::ObjectP))));
        if gen_parent.is_none() {
            self.def(&proto, K::constructor, o, HIDDEN);
        }
        o.raw_put(key, Slot::Value(proto.into()), WRITABLE);
    }

    /// `v[key]` for any value; property lookup on primitives uses their prototype.
    pub fn get_v(&mut self, v: &Value, key: impl ToKey) -> JsResult<Value> {
        let key = key.to_key(self);
        self.get_value(v, &key)
    }
    pub(crate) fn get_value(&mut self, v: &Value, key: &PropKey) -> JsResult<Value> {
        let proto = match v {
            Value::Object(o) => return self.get_with(o, key, None),
            Value::String(s) => {
                match key {
                    PropKey::Index(i) if (*i as usize) < s.len() => {
                        return Ok(Value::String(JsStr::from_unit(s.at(*i as usize))));
                    }
                    PropKey::Atom(a) if a.ptr_eq(self.atom(K::length)) => return Ok(Value::from(s.len())),
                    _ => {}
                }
                I::StringP
            }
            Value::Int(_) | Value::Float(_) => I::NumberP,
            Value::Bool(_) => I::BooleanP,
            Value::Symbol(_) => I::SymbolP,
            Value::BigInt(_) => I::BigIntP,
            Value::Undefined | Value::Null | Value::Uninit => {
                let what = if v.is_null() { "null" } else { "undefined" };
                return Err(self.type_error(&format!(
                    "Cannot read properties of {what} (reading '{key:?}')"
                )));
            }
        };
        let proto = self.intr(proto);
        self.get_with(&proto, key, Some(v))
    }

    /// GetMethod: undefined and null give None, anything else not callable throws.
    pub fn get_method(&mut self, v: &Value, key: impl ToKey) -> JsResult<Option<Object>> {
        let key = key.to_key(self);
        let f = self.get_value(v, &key)?;
        match f {
            Value::Undefined | Value::Null => Ok(None),
            Value::Object(o) if o.is_callable() => Ok(Some(o)),
            _ => Err(self.type_error(&format!("{key:?} is not a function"))),
        }
    }
    /// Calls the method `key` of `v`.
    pub fn invoke(&mut self, v: &Value, key: impl ToKey, args: &[Value]) -> JsResult<Value> {
        let key = key.to_key(self);
        let f = self.get_value(v, &key)?;
        if !f.is_callable() {
            return Err(self.type_error(&format!("{key:?} is not a function")));
        }
        self.call(&f, v, args)
    }

    // ------------------------------------------------------------ own properties

    /// `[[GetOwnProperty]]`.
    pub fn get_own(&mut self, o: &Object, key: &PropKey) -> JsResult<Option<Prop>> {
        match (o.kind(), key) {
            (Kind::Array(l), PropKey::Atom(a)) if a.ptr_eq(self.atom(K::length)) => {
                let w = if l.writable.get() { WRITABLE } else { 0 };
                return Ok(Some(Prop::data(l.len.get(), w)));
            }
            (Kind::Array(_) | Kind::Ordinary | Kind::Function(_), _) => {}
            (Kind::String(s), PropKey::Index(i)) if (*i as usize) < s.len() => {
                return Ok(Some(Prop::data(JsStr::from_unit(s.at(*i as usize)), ENUMERABLE)));
            }
            (Kind::String(s), PropKey::Atom(a)) if a.ptr_eq(self.atom(K::length)) => {
                return Ok(Some(Prop::data(s.len(), 0)));
            }
            (Kind::TypedArray(t), _) => {
                if let Some(i) = canonical_numeric(key) {
                    let flags = if t.buf().immutable { ENUMERABLE } else { ALL };
                    return Ok(i.and_then(|i| t.get(i)).map(|v| Prop::data(v, flags)));
                }
            }
            (Kind::MappedArguments(m), PropKey::Index(i)) => {
                let cell = m.borrow().get(*i as usize).cloned().flatten();
                let p = o.raw_get(key);
                if let (Some(c), Some(p)) = (cell, &p) {
                    return Ok(Some(Prop::data(c.get(), p.flags)));
                }
                return Ok(p);
            }
            (Kind::Proxy(p), _) if !is_private(key) => return self.proxy_get_own(p, key),
            (Kind::Namespace(_), _) if key.is_string() => {
                let p = o.raw_get(key);
                if let Some(Prop { slot: s @ Slot::Cell(_), flags }) = &p {
                    let v = self.slot_value(s, None, o)?;
                    return Ok(Some(Prop::data(v, *flags)));
                }
                return Ok(p);
            }
            (Kind::Host(h), _) => {
                if let Some(e) = h.exotic()
                    && let Some(p) = e.get_own(self, o, key)?
                {
                    return Ok(Some(p));
                }
            }
            _ => {}
        }
        let p = o.raw_get(key);
        if matches!(p, Some(Prop { slot: Slot::Value(Value::Uninit), .. })) {
            self.materialize(o, key);
            return Ok(o.raw_get(key));
        }
        Ok(p)
    }

    pub fn has_own(&mut self, o: &Object, key: impl ToKey) -> JsResult<bool> {
        let key = key.to_key(self);
        Ok(self.get_own(o, &key)?.is_some())
    }

    /// `[[HasProperty]]`.
    pub fn has_property(&mut self, o: &Object, key: impl ToKey) -> JsResult<bool> {
        let key = key.to_key(self);
        let mut cur = o.clone();
        loop {
            if let Kind::Proxy(p) = cur.kind() {
                return self.proxy_has(p, &key);
            }
            if let Kind::Namespace(_) = cur.kind() {
                return Ok(cur.raw_get(&key).is_some());
            }
            if self.get_own(&cur, &key)?.is_some() {
                return Ok(true);
            }
            if matches!(cur.kind(), Kind::TypedArray(_)) && canonical_numeric(&key).is_some() {
                return Ok(false);
            }
            match cur.raw_proto() {
                Some(p) => cur = p,
                None => return Ok(false),
            }
        }
    }

    fn index_keys(&mut self, n: usize) -> JsResult<Vec<PropKey>> {
        (0..n as u32).map(|i| self.poll().map(|()| PropKey::Index(i))).collect()
    }
    /// `[[OwnPropertyKeys]]`: indexes, strings, symbols.
    pub fn own_keys(&mut self, o: &Object) -> JsResult<Vec<PropKey>> {
        let mut extra = match o.kind() {
            Kind::Proxy(p) => return self.proxy_own_keys(p),
            Kind::String(s) => self.index_keys(s.len())?,
            Kind::TypedArray(t) => self.index_keys(t.len().unwrap_or(0))?,
            Kind::Host(h) => match h.exotic() {
                Some(e) => e.keys(self, o)?,
                None => Vec::new(),
            },
            _ => Vec::new(),
        };
        let mut keys = o.raw_keys();
        if let Kind::Array(_) | Kind::String(_) = o.kind() {
            let at = keys.iter().position(|k| !matches!(k, PropKey::Index(_))).unwrap_or(keys.len());
            keys.insert(at, K::length.to_key(self));
        }
        if extra.is_empty() {
            return Ok(keys);
        }
        if matches!(o.kind(), Kind::Host(_)) {
            keys.retain(|k| !extra.contains(k));
        }
        extra.extend(keys);
        Ok(extra)
    }

    /// Own enumerable string keys, in order (EnumerableOwnProperties for keys).
    pub fn enumerable_keys(&mut self, o: &Object) -> JsResult<Vec<PropKey>> {
        let mut out = Vec::new();
        for k in self.own_keys(o)? {
            self.poll()?;
            if k.is_string() && self.get_own(o, &k)?.is_some_and(|p| p.enumerable()) {
                out.push(k);
            }
        }
        Ok(out)
    }

    // ------------------------------------------------------------ set

    /// `o[key] = v`, throwing when it fails (strict mode semantics).
    pub fn put(&mut self, o: &Object, key: impl ToKey, v: impl Into<Value>) -> JsResult<()> {
        let key = key.to_key(self);
        if !self.set_with(o, &key, v.into(), None)? {
            return Err(self.type_error(&format!("Cannot assign to read only property '{key:?}' of object")));
        }
        Ok(())
    }

    /// `[[Set]]`; `receiver` None means `o`. False means the assignment was rejected.
    pub fn set_with(&mut self, o: &Object, key: &PropKey, v: Value, receiver: Option<&Value>) -> JsResult<bool> {
        let receiver = receiver.filter(|r| !matches!(r, Value::Object(r) if r == o));
        let mut cur = o.clone();
        // Whether `o` and all its prototypes are ordinary and lack the property.
        let mut absent = receiver.is_none();
        loop {
            // Common case: an existing writable data property, or an append, on `o` itself.
            if let Some(done) = self.try_fast_set(&cur, key, &v, receiver.is_none() && cur == *o) {
                match done {
                    FastSet::Done => return Ok(true),
                    FastSet::Next(Some(p)) => {
                        cur = p;
                        continue;
                    }
                    FastSet::Next(None) => break,
                }
            }
            absent = false;
            let recv = || receiver.cloned().unwrap_or_else(|| Value::Object(o.clone()));
            match cur.kind() {
                Kind::Proxy(p) => return self.proxy_set(p, key, v, &recv()),
                Kind::Namespace(_) => return Ok(false),
                Kind::TypedArray(t) => {
                    if let Some(i) = canonical_numeric(key) {
                        if t.buf().immutable {
                            return Ok(false);
                        }
                        let r = recv();
                        if matches!(&r, Value::Object(r) if *r == cur) {
                            self.typed_store(&cur, i, &v)?;
                            return Ok(true);
                        }
                        if !i.is_some_and(|i| t.len().is_some_and(|n| i < n)) {
                            return Ok(true);
                        }
                    }
                }
                Kind::Host(h) if receiver.is_none() => {
                    if let Some(e) = h.exotic()
                        && let Some(r) = e.set(self, &cur, key, &v)?
                    {
                        return Ok(r);
                    }
                }
                _ => {}
            }
            match self.get_own(&cur, key)? {
                Some(p) => {
                    if let Slot::Accessor(a) = &p.slot {
                        return match &a.set {
                            Some(f) => {
                                self.call(&Value::Object(f.clone()), &recv(), &[v])?;
                                Ok(true)
                            }
                            None => Ok(false),
                        };
                    }
                    if !p.writable() {
                        return Ok(false);
                    }
                    break;
                }
                None => match cur.raw_proto() {
                    Some(p) => cur = p,
                    None => break,
                },
            }
        }
        let elem = o.is_array() && matches!(key, PropKey::Index(_));
        if absent && !elem && !o.has_flag(NOT_EXTENSIBLE) {
            o.raw_put(key, Slot::Value(v), ALL);
            return Ok(true);
        }
        // OrdinarySet on a data property, or a new one.
        let r = match receiver {
            Some(Value::Object(r)) => r.clone(),
            Some(_) => return Ok(false),
            None => o.clone(),
        };
        match self.get_own(&r, key)? {
            Some(p) => {
                if matches!(p.slot, Slot::Accessor(_)) || !p.writable() {
                    return Ok(false);
                }
                self.define_own(&r, key, Desc { value: Some(v), ..Desc::default() })
            }
            None => self.define_own(&r, key, Desc::data(v, ALL)),
        }
    }

    fn try_fast_set(&mut self, cur: &Object, key: &PropKey, v: &Value, is_target: bool) -> Option<FastSet> {
        match (cur.kind(), key) {
            (Kind::Array(_), PropKey::Atom(a)) if a.ptr_eq(self.atom(K::length)) => return None,
            (_, PropKey::Atom(_)) if cur.has_flag(NAMED_EXOTIC) => return None,
            (_, PropKey::Index(_)) if cur.has_flag(INDEX_EXOTIC) => return None,
            _ => {}
        }
        cur.fill();
        let mut d = cur.0.d.borrow_mut();
        let d = &mut *d;
        match key {
            PropKey::Atom(a) => match d.shape.find(a) {
                Some(i) => match &mut d.slots[i] {
                    Slot::Value(old) if is_target && d.shape.flags(i) & WRITABLE != 0 => {
                        let old = std::mem::replace(old, v.clone());
                        drop(old);
                        Some(FastSet::Done)
                    }
                    _ => None,
                },
                None => Some(FastSet::Next(d.proto.clone())),
            },
            PropKey::Index(i) => match &mut d.elems {
                Elems::Dense(e)
                    if is_target && *i as usize == e.len() && can_append(cur, *i, d.proto.as_ref()) =>
                {
                    e.push(v.clone());
                    Some(FastSet::Done)
                }
                Elems::Dense(e) => match e.get_mut(*i as usize) {
                    Some(old) if !old.is_uninit() => {
                        if !is_target {
                            return None;
                        }
                        let old = std::mem::replace(old, v.clone());
                        drop(old);
                        Some(FastSet::Done)
                    }
                    _ => Some(FastSet::Next(d.proto.clone())),
                },
                Elems::Sparse(m) if !m.contains_key(i) => Some(FastSet::Next(d.proto.clone())),
                _ => None,
            },
        }
    }

    /// Converts and stores a typed array element. `i` None: valid number but not an index.
    pub(crate) fn typed_store(&mut self, o: &Object, i: Option<usize>, v: &Value) -> JsResult<()> {
        let Kind::TypedArray(t) = o.kind() else { return Ok(()) };
        let v = if t.ty.is_bigint() {
            Value::BigInt(self.to_bigint(v)?)
        } else if v.is_number() {
            v.clone()
        } else {
            Value::num(self.to_number(v)?)
        };
        if let Some(i) = i {
            t.set(i, &v);
        }
        Ok(())
    }

    // ------------------------------------------------------------ define

    /// `[[DefineOwnProperty]]`.
    pub fn define_own(&mut self, o: &Object, key: &PropKey, d: Desc) -> JsResult<bool> {
        match (o.kind(), key) {
            (Kind::Array(_), PropKey::Atom(a)) if a.ptr_eq(self.atom(K::length)) => {
                return self.define_array_length(o, d);
            }
            (Kind::Array(l), PropKey::Index(i)) if *i >= l.len.get() && !l.writable.get() => {
                return Ok(false);
            }
            (Kind::Proxy(p), _) if !is_private(key) => return self.proxy_define(p, key, d),
            (Kind::TypedArray(t), _) => {
                if let Some(i) = canonical_numeric(key) {
                    let Some(i) = i.filter(|&i| t.len().is_some_and(|n| i < n)) else {
                        return Ok(false);
                    };
                    if t.buf().immutable {
                        let cur = self.get_own(o, key)?;
                        return Ok(apply_descriptor(cur.as_ref(), false, &d).is_some());
                    }
                    if d.configurable == Some(false)
                        || d.enumerable == Some(false)
                        || d.is_accessor()
                        || d.writable == Some(false)
                    {
                        return Ok(false);
                    }
                    if let Some(v) = &d.value {
                        self.typed_store(o, Some(i), v)?;
                    }
                    return Ok(true);
                }
            }
            (Kind::Namespace(_), _) if key.is_string() => {
                let Some(cur) = self.get_own(o, key)? else { return Ok(false) };
                let Slot::Value(v) = &cur.slot else { return Ok(false) };
                return Ok(d.configurable != Some(true)
                    && d.enumerable != Some(false)
                    && !d.is_accessor()
                    && d.writable != Some(false)
                    && d.value.is_none_or(|n| n.same_value(v)));
            }
            (Kind::MappedArguments(m), PropKey::Index(i)) => {
                let i = *i as usize;
                let cell = m.borrow().get(i).cloned().flatten();
                if let Some(c) = cell {
                    let mut nd = d.clone();
                    if d.is_data() && d.value.is_none() && d.writable == Some(false) {
                        nd.value = Some(c.get());
                    }
                    if !self.define_ordinary(o, key, nd)? {
                        return Ok(false);
                    }
                    if d.is_accessor() {
                        m.borrow_mut()[i] = None;
                    } else {
                        if let Some(v) = d.value {
                            c.set(v);
                        }
                        if d.writable == Some(false) {
                            m.borrow_mut()[i] = None;
                        }
                    }
                    return Ok(true);
                }
            }
            (Kind::Host(h), _) => {
                if let Some(e) = h.exotic()
                    && let Some(r) = e.define(self, o, key, &d)?
                {
                    return Ok(r);
                }
            }
            _ => {}
        }
        self.define_ordinary(o, key, d)
    }

    /// ValidateAndApplyPropertyDescriptor on ordinary storage.
    fn define_ordinary(&mut self, o: &Object, key: &PropKey, d: Desc) -> JsResult<bool> {
        let current = self.get_own(o, key)?;
        let extensible = !o.has_flag(NOT_EXTENSIBLE);
        let Some((slot, flags)) = apply_descriptor(current.as_ref(), extensible, &d) else {
            return Ok(false);
        };
        if let Some(slot) = slot {
            o.raw_put(key, slot, flags);
        }
        Ok(true)
    }

    fn define_array_length(&mut self, o: &Object, d: Desc) -> JsResult<bool> {
        let Kind::Array(l) = o.kind() else { return Ok(false) };
        let new_len = match &d.value {
            None => None,
            Some(v) => {
                let n = self.to_u32(v)?;
                if n as f64 != self.to_number(v)? {
                    return Err(self.range_error("Invalid array length"));
                }
                Some(n)
            }
        };
        if d.configurable == Some(true) || d.enumerable == Some(true) || d.is_accessor() {
            return Ok(false);
        }
        if !l.writable.get() && d.writable == Some(true) {
            return Ok(false);
        }
        let mut ok = true;
        if let Some(n) = new_len {
            if n != l.len.get() && !l.writable.get() {
                return Ok(false);
            }
            ok = set_array_len(o, n);
        }
        if d.writable == Some(false) {
            l.writable.set(false);
        }
        Ok(ok)
    }

    /// CreateDataProperty.
    pub fn create_data(&mut self, o: &Object, key: impl ToKey, v: impl Into<Value>) -> JsResult<bool> {
        let key = key.to_key(self);
        let v = v.into();
        // Plain append, the common case when filling results.
        if let (Kind::Ordinary | Kind::Array(_), false) = (o.kind(), o.has_flag(NOT_EXTENSIBLE))
            && !matches!(o.kind(), Kind::Array(l) if !l.writable.get() || matches!(&key, PropKey::Atom(_)))
            && o.raw_get(&key).is_none()
        {
            o.raw_put(&key, Slot::Value(v), ALL);
            return Ok(true);
        }
        self.define_own(o, &key, Desc::data(v, ALL))
    }
    /// CreateDataPropertyOrThrow.
    pub fn create_data_or_throw(&mut self, o: &Object, key: impl ToKey, v: impl Into<Value>) -> JsResult<()> {
        let key = key.to_key(self);
        if !self.create_data(o, &key, v)? {
            return Err(self.type_error(&format!("Cannot define property {key:?}, object is not extensible")));
        }
        Ok(())
    }
    /// DefinePropertyOrThrow.
    pub fn define_or_throw(&mut self, o: &Object, key: impl ToKey, d: Desc) -> JsResult<()> {
        let key = key.to_key(self);
        if !self.define_own(o, &key, d)? {
            return Err(self.type_error(&format!("Cannot redefine property: {key:?}")));
        }
        Ok(())
    }

    // ------------------------------------------------------------ delete, prototype, extensible

    /// `[[Delete]]`.
    pub fn delete(&mut self, o: &Object, key: impl ToKey) -> JsResult<bool> {
        let key = key.to_key(self);
        match o.kind() {
            Kind::Proxy(p) => return self.proxy_delete(p, &key),
            Kind::Host(h) => {
                if let Some(e) = h.exotic()
                    && let Some(r) = e.delete(self, o, &key)?
                {
                    return Ok(r);
                }
            }
            Kind::Namespace(_) if !key.is_symbol() => return Ok(o.raw_get(&key).is_none()),
            Kind::TypedArray(t) => {
                if let Some(i) = canonical_numeric(&key) {
                    return Ok(!i.is_some_and(|i| t.len().is_some_and(|n| i < n)));
                }
            }
            _ => {}
        }
        match self.get_own(o, &key)? {
            None => Ok(true),
            Some(p) if !p.configurable() => Ok(false),
            Some(_) => {
                if let (Kind::MappedArguments(m), PropKey::Index(i)) = (o.kind(), &key)
                    && let Some(c) = m.borrow_mut().get_mut(*i as usize)
                {
                    *c = None;
                }
                o.raw_delete(&key);
                Ok(true)
            }
        }
    }
    pub fn delete_or_throw(&mut self, o: &Object, key: impl ToKey) -> JsResult<()> {
        let key = key.to_key(self);
        if !self.delete(o, &key)? {
            return Err(self.type_error(&format!("Cannot delete property '{key:?}'")));
        }
        Ok(())
    }

    /// `[[GetPrototypeOf]]`.
    pub fn get_proto(&mut self, o: &Object) -> JsResult<Option<Object>> {
        match o.kind() {
            Kind::Proxy(p) => self.proxy_get_proto(p),
            _ => Ok(o.raw_proto()),
        }
    }
    /// `[[SetPrototypeOf]]`.
    pub fn set_proto(&mut self, o: &Object, proto: Option<Object>) -> JsResult<bool> {
        if let Kind::Proxy(p) = o.kind() {
            return self.proxy_set_proto(p, proto);
        }
        if o.raw_proto() == proto {
            return Ok(true);
        }
        // Object.prototype is an immutable prototype exotic object.
        if o.has_flag(NOT_EXTENSIBLE)
            || matches!(o.kind(), Kind::Namespace(_))
            || self.realm.try_intr(I::ObjectP).as_ref() == Some(o)
        {
            return Ok(false);
        }
        let mut cur = proto.clone();
        while let Some(p) = cur {
            if p == *o {
                return Ok(false);
            }
            if matches!(p.kind(), Kind::Proxy(_)) {
                break;
            }
            cur = p.raw_proto();
        }
        o.set_raw_proto(proto);
        Ok(true)
    }
    pub fn is_extensible(&mut self, o: &Object) -> JsResult<bool> {
        match o.kind() {
            Kind::Proxy(p) => self.proxy_is_extensible(p),
            Kind::Namespace(_) => Ok(false),
            _ => Ok(!o.has_flag(NOT_EXTENSIBLE)),
        }
    }
    /// `[[PreventExtensions]]`.
    pub fn prevent_extensions(&mut self, o: &Object) -> JsResult<bool> {
        match o.kind() {
            Kind::Proxy(p) => self.proxy_prevent_extensions(p),
            // A length-tracking or resizable view may gain elements later.
            Kind::TypedArray(t) if t.length.is_none() || t.buf().max.is_some() && !t.buf().shared => Ok(false),
            _ => {
                o.set_flag(NOT_EXTENSIBLE);
                Ok(true)
            }
        }
    }

    // ------------------------------------------------------------ misc helpers

    /// IsArray, looking through proxies.
    pub fn is_array(&mut self, v: &Value) -> JsResult<bool> {
        let Value::Object(o) = v else { return Ok(false) };
        let mut o = o.clone();
        loop {
            let next = match o.kind() {
                Kind::Array(_) => return Ok(true),
                Kind::Proxy(p) => p.pair.borrow().as_ref().map(|p| p.0.clone()),
                _ => return Ok(false),
            };
            match next {
                Some(t) => o = t,
                None => return Err(self.type_error("Cannot perform 'IsArray' on a proxy that has been revoked")),
            }
        }
    }
    /// LengthOfArrayLike.
    pub fn length_of(&mut self, o: &Object) -> JsResult<f64> {
        if let Some(n) = o.array_len() {
            return Ok(n as f64);
        }
        let v = self.get(o, K::length)?;
        self.to_length(&v)
    }
    /// CreateListFromArrayLike.
    pub fn list_from_array_like(&mut self, v: &Value) -> JsResult<Vec<Value>> {
        let Value::Object(o) = v else {
            return Err(self.type_error("CreateListFromArrayLike called on non-object"));
        };
        if let Some(v) = o.with_dense(|v| v.to_vec()) {
            return Ok(v);
        }
        let n = self.length_of(o)? as usize;
        let mut out = Vec::new();
        for i in 0..n {
            self.poll()?;
            out.push(self.get(o, i)?);
        }
        Ok(out)
    }
    /// GetPrototypeFromConstructor. None (called without `new`) gives the current realm's
    /// default.
    pub fn proto_from_ctor(&mut self, new_target: Option<&Object>, default: I) -> JsResult<Object> {
        if let Some(nt) = new_target {
            if let Value::Object(p) = self.get(nt, K::prototype)? {
                return Ok(p);
            }
            let realm = self.function_realm(nt)?;
            if realm.try_intr(default).is_none() {
                self.with_realm(&realm, |ctx| crate::builtins::lazy(ctx, default));
            }
            return Ok(realm.intr(default));
        }
        Ok(self.intr(default))
    }
    /// GetFunctionRealm.
    pub fn function_realm(&mut self, f: &Object) -> JsResult<Rc<Realm>> {
        let mut f = f.clone();
        loop {
            let next = match f.kind() {
                Kind::Function(c) => return Ok(c.realm.clone()),
                Kind::Native(n) => return Ok(n.realm.clone()),
                Kind::Bound(b) => Some(b.target.clone()),
                Kind::Proxy(p) => p.pair.borrow().as_ref().map(|p| p.0.clone()),
                _ => return Ok(self.realm.clone()),
            };
            match next {
                Some(n) => f = n,
                None => return Err(self.type_error("Proxy has been revoked")),
            }
        }
    }
    /// SpeciesConstructor.
    pub fn species_ctor(&mut self, o: &Object, default: &Object) -> JsResult<Object> {
        let c = self.get(o, K::constructor)?;
        let Value::Object(_) = &c else {
            if c.is_undefined() {
                return Ok(default.clone());
            }
            return Err(self.type_error("constructor is not an object"));
        };
        match self.get_v(&c, Sym::Species)? {
            Value::Undefined | Value::Null => Ok(default.clone()),
            Value::Object(s) if s.is_constructor() => Ok(s),
            _ => Err(self.type_error("Symbol.species is not a constructor")),
        }
    }

    /// Function.prototype.bind without the name and length bookkeeping.
    pub fn new_bound(&mut self, target: &Object, this: Value, args: Vec<Value>) -> JsResult<Object> {
        let proto = self.get_proto(target)?;
        let b = BoundFunc { target: target.clone(), this, args: args.into(), constructor: target.is_constructor() };
        Ok(Object::new(Kind::Bound(Box::new(b)), proto))
    }

    /// True when `f` is this exact native function.
    pub fn is_native_fn(f: &Value, native: crate::function::NativeFn) -> bool {
        matches!(f, Value::Object(o) if matches!(o.kind(), Kind::Native(n)
            if matches!(n.f, NativeKind::Fn(g) if std::ptr::fn_addr_eq(g, native))))
    }

    /// ToPropertyDescriptor.
    pub fn to_desc(&mut self, v: &Value) -> JsResult<Desc> {
        let Value::Object(o) = v else {
            return Err(self.type_error("Property description must be an object"));
        };
        let mut d = Desc::default();
        let field = |ctx: &mut Context, k: K| -> JsResult<Option<Value>> {
            Ok(if ctx.has_property(o, k)? { Some(ctx.get(o, k)?) } else { None })
        };
        d.enumerable = field(self, K::enumerable)?.map(|v| v.truthy());
        d.configurable = field(self, K::configurable)?.map(|v| v.truthy());
        d.value = field(self, K::value)?;
        d.writable = field(self, K::writable)?.map(|v| v.truthy());
        for (k, out) in [(K::get, &mut d.get), (K::set, &mut d.set)] {
            *out = match field(self, k)? {
                None => None,
                Some(Value::Undefined) => Some(None),
                Some(Value::Object(f)) if f.is_callable() => Some(Some(f)),
                Some(_) => return Err(self.type_error("Getter and setter must be functions")),
            };
        }
        if d.is_accessor() && d.is_data() {
            return Err(self.type_error(
                "Invalid property descriptor. Cannot both specify accessors and a value or writable attribute",
            ));
        }
        Ok(d)
    }
    /// FromPropertyDescriptor for a complete property.
    pub fn from_prop(&mut self, p: &Prop) -> Object {
        let o = self.new_object();
        let set = |k: K, v: Value| self.def(&o, k, v, ALL);
        match &p.slot {
            Slot::Accessor(a) => {
                set(K::get, a.get.clone().into());
                set(K::set, a.set.clone().into());
            }
            s => {
                set(K::value, match s {
                    Slot::Value(v) => v.clone(),
                    Slot::Cell(c) => c.get(),
                    Slot::Accessor(_) => Value::Undefined,
                });
                set(K::writable, p.writable().into());
            }
        }
        set(K::enumerable, p.enumerable().into());
        set(K::configurable, p.configurable().into());
        o
    }
}

/// Whether assigning to `a[i]`, just past the stored elements, is a plain append. If so, raises
/// `length` to cover it.
fn can_append(a: &Object, i: u32, proto: Option<&Object>) -> bool {
    let Kind::Array(l) = a.kind() else { return false };
    if !l.writable.get() || a.has_flag(NOT_EXTENSIBLE) {
        return false;
    }
    // An index property up the chain could be a setter or read-only.
    let mut cur = proto.cloned();
    while let Some(p) = cur {
        let d = p.0.d.borrow();
        if p.has_flag(INDEX_EXOTIC) || !matches!(&d.elems, Elems::Dense(v) if v.is_empty()) {
            return false;
        }
        let next = d.proto.clone();
        drop(d);
        cur = next;
    }
    l.len.set(l.len.get().max(i + 1));
    true
}

enum FastSet {
    Done,
    /// Not found here; continue with the prototype.
    Next(Option<Object>),
}

fn is_private(key: &PropKey) -> bool {
    matches!(key, PropKey::Atom(a) if a.is_private())
}

/// Sets the length of an array, deleting elements above it. False if a non-configurable
/// element is in the way.
fn set_array_len(o: &Object, n: u32) -> bool {
    let Kind::Array(l) = o.kind() else { return false };
    let mut d = o.0.d.borrow_mut();
    let mut ok = true;
    let mut dead: Vec<Prop> = Vec::new();
    let mut len = n;
    match &mut d.elems {
        Elems::Dense(v) => {
            if v.len() > n as usize {
                let tail = v.split_off(n as usize);
                dead.extend(tail.into_iter().map(|v| Prop::data(v, 0)));
            }
        }
        Elems::Sparse(m) => {
            while let Some(e) = m.last_entry() {
                if *e.key() < n {
                    break;
                }
                if !e.get().configurable() {
                    len = *e.key() + 1;
                    ok = false;
                    break;
                }
                dead.push(e.remove());
            }
        }
    }
    l.len.set(len);
    drop(d);
    drop(dead);
    ok
}

/// Core of ValidateAndApplyPropertyDescriptor. None: rejected. The slot to store is None when
/// nothing changes.
pub(crate) fn apply_descriptor(cur: Option<&Prop>, extensible: bool, d: &Desc) -> Option<(Option<Slot>, u8)> {
    let bit = |b: Option<bool>, f: u8| if b == Some(true) { f } else { 0 };
    let Some(cur) = cur else {
        if !extensible {
            return None;
        }
        let base = bit(d.enumerable, ENUMERABLE) | bit(d.configurable, CONFIGURABLE);
        return Some(if d.is_accessor() {
            let a = Accessor { get: d.get.clone().flatten(), set: d.set.clone().flatten() };
            (Some(Slot::Accessor(Rc::new(a))), base | ACCESSOR)
        } else {
            let v = d.value.clone().unwrap_or_default();
            (Some(Slot::Value(v)), base | bit(d.writable, WRITABLE))
        });
    };
    let cur_acc = match &cur.slot {
        Slot::Accessor(a) => Some(a),
        _ => None,
    };
    let cur_val = match &cur.slot {
        Slot::Value(v) => v.clone(),
        Slot::Cell(c) => c.get(),
        Slot::Accessor(_) => Value::Undefined,
    };
    if !cur.configurable() {
        if d.configurable == Some(true)
            || d.enumerable.is_some_and(|e| e != cur.enumerable())
            || (d.is_accessor() && cur_acc.is_none())
            || (d.is_data() && cur_acc.is_some())
        {
            return None;
        }
        if let Some(a) = cur_acc {
            if d.get.as_ref().is_some_and(|g| *g != a.get) || d.set.as_ref().is_some_and(|s| *s != a.set) {
                return None;
            }
        } else if !cur.writable()
            && (d.writable == Some(true) || d.value.as_ref().is_some_and(|v| !v.same_value(&cur_val)))
        {
            return None;
        }
    }
    let base = if d.enumerable.unwrap_or(cur.enumerable()) { ENUMERABLE } else { 0 }
        | if d.configurable.unwrap_or(cur.configurable()) { CONFIGURABLE } else { 0 };
    if d.is_accessor() || (cur_acc.is_some() && !d.is_data()) {
        let (g, s) = cur_acc.map_or((None, None), |a| (a.get.clone(), a.set.clone()));
        let a = Accessor { get: d.get.clone().unwrap_or(g), set: d.set.clone().unwrap_or(s) };
        return Some((Some(Slot::Accessor(Rc::new(a))), base | ACCESSOR));
    }
    let was_writable = cur_acc.is_none() && cur.writable();
    let w = if d.writable.unwrap_or(was_writable) { WRITABLE } else { 0 };
    let slot = match (&cur.slot, &d.value) {
        (Slot::Cell(c), v) => {
            if let Some(v) = v {
                c.set(v.clone());
            }
            Slot::Cell(c.clone())
        }
        (_, Some(v)) => Slot::Value(v.clone()),
        _ => Slot::Value(cur_val),
    };
    Some((Some(slot), base | w))
}

