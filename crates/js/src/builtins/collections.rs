//! Map, Set and their iterators.

use crate::heap::Tracer;
use crate::iter::{IterKind, IterRecord};
use crate::object::*;
use crate::*;
use hashbrown::HashTable;
use std::cell::{Cell, RefCell};
use std::hash::{Hash, Hasher};
use std::rc::{Rc, Weak};
use thin_vec::thin_vec;

struct Entry {
    /// `Uninit` once deleted.
    key: Value,
    value: Value,
    hash: u64,
}

/// Position in a table, kept valid while entries move.
type Cursor = Rc<Cell<usize>>;

/// Hash table in insertion order. Deleted entries leave a gap until the next compaction, which
/// also adjusts the cursors of running iterations.
#[derive(Default)]
struct Table {
    index: HashTable<u32>,
    entries: Vec<Entry>,
    /// No live entry comes before this one, so that queues (delete first, add last) stay fast.
    first: usize,
    cursors: Vec<Weak<Cell<usize>>>,
}

/// Canonical form: -0 becomes 0 and integral doubles become `Int`, so that SameValueZero is
/// equality of representation.
fn normalize(v: &Value) -> Value {
    match v {
        Value::Float(f) if f.get() == 0.0 => Value::int(0),
        Value::Float(f) => Value::num(f.get()),
        _ => v.clone(),
    }
}

/// Hash of a normalized key.
fn hash_key(v: &Value) -> u64 {
    let h = match v {
        Value::Int(i) => *i as u32 as u64,
        Value::Float(f) if f.get().is_nan() => 7,
        Value::Float(f) => f.get().to_bits(),
        Value::String(s) => s.hash() as u64 | 1 << 32,
        Value::Symbol(a) => a.hash() as u64 | 1 << 33,
        Value::Object(o) => o.addr() as u64 >> 3,
        Value::Bool(b) => 2 + *b as u64,
        Value::Undefined | Value::Uninit => 4,
        Value::Null => 5,
        Value::BigInt(b) => {
            let mut h = std::hash::DefaultHasher::new();
            b.hash(&mut h);
            h.finish()
        }
    };
    let h = h.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    h ^ (h >> 32)
}

impl Table {
    fn len(&self) -> usize {
        self.index.len()
    }
    /// Position of a normalized key.
    fn find(&self, k: &Value, hash: u64) -> Option<usize> {
        let e = &self.entries;
        self.index
            .find(hash, |&i| e[i as usize].hash == hash && e[i as usize].key.same_value_zero(k))
            .map(|&i| i as usize)
    }
    fn get(&self, k: &Value) -> Option<Value> {
        let k = normalize(k);
        self.find(&k, hash_key(&k)).map(|i| self.entries[i].value.clone())
    }
    fn has(&self, k: &Value) -> bool {
        let k = normalize(k);
        self.find(&k, hash_key(&k)).is_some()
    }
    /// Adds or replaces. Returns the old value, for the caller to drop outside the borrow.
    fn set(&mut self, k: &Value, v: Value) -> Option<Value> {
        let k = normalize(k);
        let hash = hash_key(&k);
        if let Some(i) = self.find(&k, hash) {
            return Some(std::mem::replace(&mut self.entries[i].value, v));
        }
        let e = &self.entries;
        self.index.insert_unique(hash, e.len() as u32, |&i| e[i as usize].hash);
        self.entries.push(Entry { key: k, value: v, hash });
        None
    }
    fn add(&mut self, k: &Value) {
        if !self.has(k) {
            self.set(k, Value::Undefined);
        }
    }
    fn delete(&mut self, k: &Value) -> Option<(Value, Value)> {
        let k = normalize(k);
        let hash = hash_key(&k);
        let at = self.find(&k, hash)?;
        if let Ok(slot) = self.index.find_entry(hash, |&i| i as usize == at) {
            slot.remove();
        }
        let e = &mut self.entries[at];
        let old = (std::mem::replace(&mut e.key, Value::Uninit), std::mem::take(&mut e.value));
        if at == self.first {
            let rest = &self.entries[at..];
            self.first += rest.iter().position(|e| !e.key.is_uninit()).unwrap_or(rest.len());
        }
        if self.entries.len() > 16 && self.len() * 2 < self.entries.len() {
            self.compact();
        }
        Some(old)
    }
    fn compact(&mut self) {
        let mut cursors: Vec<Cursor> = self.cursors.iter().filter_map(Weak::upgrade).collect();
        cursors.sort_by_key(|c| c.get());
        let mut cursors = cursors.into_iter().peekable();
        let mut live = 0;
        for (i, e) in self.entries.iter().enumerate() {
            while let Some(c) = cursors.next_if(|c| c.get() <= i) {
                c.set(live);
            }
            live += !e.key.is_uninit() as usize;
        }
        cursors.for_each(|c| c.set(live));
        self.entries.retain(|e| !e.key.is_uninit());
        self.first = 0;
        self.index.clear();
        let e = &self.entries;
        for i in 0..e.len() {
            self.index.insert_unique(e[i].hash, i as u32, |&i| e[i as usize].hash);
        }
    }
    fn clear(&mut self) -> Vec<Entry> {
        for c in self.cursors.iter().filter_map(Weak::upgrade) {
            c.set(0);
        }
        self.index.clear();
        self.first = 0;
        std::mem::take(&mut self.entries)
    }
    fn cursor(&mut self) -> Cursor {
        if self.cursors.len() == self.cursors.capacity() {
            self.cursors.retain(|c| c.strong_count() > 0);
        }
        let c = Rc::new(Cell::new(0));
        self.cursors.push(Rc::downgrade(&c));
        c
    }
    /// Next live entry at or after the cursor, which moves past it.
    fn next(&self, c: &Cell<usize>) -> Option<&Entry> {
        let mut i = c.get().max(self.first);
        while let Some(e) = self.entries.get(i) {
            i += 1;
            if !e.key.is_uninit() {
                c.set(i);
                return Some(e);
            }
        }
        c.set(i);
        None
    }
}

/// Payload of Map (`SET` false) and Set (`SET` true) objects.
#[derive(Default)]
struct Coll<const SET: bool>(RefCell<Table>);
type MapData = Coll<false>;
type SetData = Coll<true>;

impl<const SET: bool> Host for Coll<SET> {
    fn trace(&self, t: &mut Tracer) {
        for e in &self.0.borrow().entries {
            t.value(&e.key);
            t.value(&e.value);
        }
    }
    fn clear(&self) {
        let old = self.0.borrow_mut().clear();
        drop(old);
    }
    fn class_name(&self) -> &'static str {
        if SET { "Set" } else { "Map" }
    }
}

impl<const SET: bool> Coll<SET> {
    /// Next (key, value) for a cursor.
    fn step(&self, c: &Cell<usize>) -> Option<(Value, Value)> {
        self.0.borrow().next(c).map(|e| (e.key.clone(), e.value.clone()))
    }
    fn set(&self, k: &Value, v: Value) {
        let old = self.0.borrow_mut().set(k, v);
        drop(old);
    }
    fn delete(&self, k: &Value) -> bool {
        let old = self.0.borrow_mut().delete(k);
        old.is_some()
    }
}

/// `this` as a Map or Set.
fn this_coll<'a, const SET: bool>(ctx: &mut Context, this: &'a Value, name: &str) -> JsResult<&'a Coll<SET>> {
    if let Value::Object(o) = this
        && let Some(c) = o.host::<Coll<SET>>()
    {
        return Ok(c);
    }
    let class = if SET { "Set" } else { "Map" };
    Err(ctx.type_error(&format!("{class}.prototype.{name} called on incompatible receiver {this:?}")))
}
fn this_map<'a>(ctx: &mut Context, this: &'a Value, name: &str) -> JsResult<&'a MapData> {
    this_coll(ctx, this, name)
}
fn this_set<'a>(ctx: &mut Context, this: &'a Value, name: &str) -> JsResult<&'a SetData> {
    this_coll(ctx, this, name)
}

pub(super) fn callable(ctx: &mut Context, f: &Value) -> JsResult<()> {
    if f.is_callable() { Ok(()) } else { Err(ctx.type_error(&format!("{f:?} is not a function"))) }
}

/// `get [Symbol.species]`
pub(super) fn species(_: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    Ok(this.clone())
}

/// AddEntriesFromIterable: calls `add(key, value)` for each `[key, value]`.
pub(super) fn add_entries(
    ctx: &mut Context,
    iterable: &Value,
    mut add: impl FnMut(&mut Context, Value, Value) -> JsResult<()>,
) -> JsResult<()> {
    ctx.for_each_of(iterable, |ctx, item| {
        let Value::Object(o) = &item else {
            return Err(ctx.type_error(&format!("Iterator value {item:?} is not an entry object")));
        };
        let k = ctx.get(o, 0u32)?;
        let v = ctx.get(o, 1u32)?;
        add(ctx, k, v)
    })
}

/// The method `key` of a new collection, used by its constructor to add items.
pub(super) fn adder(ctx: &mut Context, o: &Object, key: K) -> JsResult<Value> {
    let f = ctx.get(o, key)?;
    callable(ctx, &f)?;
    Ok(f)
}

// ---------------------------------------------------------------- Map

fn map_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    if nt.is_none() {
        return Err(ctx.type_error("Constructor Map requires 'new'"));
    }
    let proto = ctx.proto_from_ctor(nt, I::MapP)?;
    let map = ctx.new_host(MapData::default(), proto);
    let this = Value::Object(map.clone());
    if !args.at(0).is_nullish() {
        let f = adder(ctx, &map, K::set)?;
        let fast = Context::is_native_fn(&f, map_set);
        add_entries(ctx, args.at(0), |ctx, k, v| {
            match map.host::<MapData>() {
                Some(m) if fast => m.set(&k, v),
                _ => drop(ctx.call(&f, &this, &[k, v])?),
            }
            Ok(())
        })?;
    }
    Ok(this)
}

fn map_get(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let r = this_map(ctx, this, "get")?.0.borrow().get(args.at(0));
    Ok(r.unwrap_or_default())
}
fn map_set(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    this_map(ctx, this, "set")?.set(args.at(0), args.at(1).clone());
    Ok(this.clone())
}
fn map_get_or_insert(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let m = this_map(ctx, this, "getOrInsert")?;
    let found = m.0.borrow().get(args.at(0));
    Ok(match found {
        Some(v) => v,
        None => {
            m.set(args.at(0), args.at(1).clone());
            args.at(1).clone()
        }
    })
}
fn map_get_or_insert_computed(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let m = this_map(ctx, this, "getOrInsertComputed")?;
    callable(ctx, args.at(1))?;
    let k = normalize(args.at(0));
    let found = m.0.borrow().get(&k);
    if let Some(v) = found {
        return Ok(v);
    }
    let v = ctx.call(args.at(1), &Value::Undefined, std::slice::from_ref(&k))?;
    m.set(&k, v.clone());
    Ok(v)
}
fn map_group_by(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    if args.at(0).is_nullish() {
        return Err(ctx.type_error("Map.groupBy called on null or undefined"));
    }
    callable(ctx, args.at(1))?;
    let mut keys = Table::default();
    let mut groups: Vec<Vec<Value>> = Vec::new();
    let mut n = 0usize;
    ctx.for_each_of(args.at(0), |ctx, v| {
        let k = ctx.call(args.at(1), &Value::Undefined, &[v.clone(), Value::from(n)])?;
        n += 1;
        match keys.get(&k) {
            Some(Value::Int(i)) => groups[i as usize].push(v),
            _ => {
                keys.set(&k, Value::from(groups.len()));
                groups.push(vec![v]);
            }
        }
        Ok(())
    })?;
    let map = MapData::default();
    for (e, g) in keys.entries.iter().zip(groups) {
        map.set(&e.key, ctx.new_array(g).into());
    }
    Ok(ctx.new_host(map, ctx.intr(I::MapP)).into())
}

// ---------------------------------------------------------------- shared by both

fn has<const SET: bool>(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let c: &Coll<SET> = this_coll(ctx, this, "has")?;
    let r = c.0.borrow().has(args.at(0));
    Ok(r.into())
}
fn delete<const SET: bool>(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let c: &Coll<SET> = this_coll(ctx, this, "delete")?;
    Ok(c.delete(args.at(0)).into())
}
fn clear<const SET: bool>(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let c: &Coll<SET> = this_coll(ctx, this, "clear")?;
    c.clear();
    Ok(Value::Undefined)
}
fn size<const SET: bool>(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let c: &Coll<SET> = this_coll(ctx, this, "size")?;
    let n = c.0.borrow().len();
    Ok(n.into())
}
fn for_each<const SET: bool>(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let c: &Coll<SET> = this_coll(ctx, this, "forEach")?;
    callable(ctx, args.at(0))?;
    let cur = c.0.borrow_mut().cursor();
    while let Some((k, v)) = c.step(&cur) {
        let v = if SET { k.clone() } else { v };
        ctx.call(args.at(0), args.at(1), &[v, k, this.clone()])?;
    }
    Ok(Value::Undefined)
}

// ---------------------------------------------------------------- iterators

/// State of Map and Set iterators.
pub(crate) struct CollIter {
    /// None when finished.
    target: RefCell<Option<Object>>,
    cursor: Cursor,
    kind: IterKind,
    set: bool,
}
impl Host for CollIter {
    fn trace(&self, t: &mut Tracer) {
        self.target.borrow().iter().for_each(|o| t.object(o));
    }
    fn clear(&self) {
        drop(self.target.take());
    }
    fn class_name(&self) -> &'static str {
        if self.set { "Set Iterator" } else { "Map Iterator" }
    }
}

impl CollIter {
    /// Next key and value; None when finished.
    fn advance(&self) -> Option<(Value, Value)> {
        let target = self.target.borrow().clone()?;
        let r = if self.set {
            target.host::<SetData>()?.step(&self.cursor).map(|(k, _)| (k.clone(), k))
        } else {
            target.host::<MapData>()?.step(&self.cursor)
        };
        if r.is_none() {
            drop(self.target.take());
        }
        r
    }
    fn step(&self, ctx: &Context) -> Option<Value> {
        let (k, v) = self.advance()?;
        Some(match self.kind {
            IterKind::Keys => k,
            IterKind::Values => v,
            IterKind::Entries => ctx.array_of(thin_vec![k, v]).into(),
        })
    }
}

/// Steps a Map or Set iterator whose `next` is the built-in one, without a result object. The
/// outer None means the slow path is needed.
#[inline]
pub(crate) fn fast_step(ctx: &Context, iter: &Object, next: &Value) -> Option<Option<Value>> {
    let c = iter.host::<CollIter>()?;
    let native = if c.set { iter_next::<true> } else { iter_next::<false> };
    Context::is_native_fn(next, native).then(|| c.step(ctx))
}

fn iter_next<const SET: bool>(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    if let Value::Object(o) = this
        && let Some(c) = o.host::<CollIter>()
        && c.set == SET
    {
        let v = c.step(ctx);
        let done = v.is_none();
        return Ok(ctx.iter_result(v.unwrap_or_default(), done).into());
    }
    let class = if SET { "Set" } else { "Map" };
    Err(ctx.type_error(&format!("next method called on incompatible {class} Iterator {this:?}")))
}

fn make_iter<const SET: bool>(ctx: &mut Context, this: &Value, name: &str, kind: IterKind) -> JsResult<Value> {
    let c: &Coll<SET> = this_coll(ctx, this, name)?;
    let cursor = c.0.borrow_mut().cursor();
    let it = CollIter { target: RefCell::new(this.as_object().cloned()), cursor, kind, set: SET };
    let proto = ctx.intr(if SET { I::SetIteratorP } else { I::MapIteratorP });
    Ok(ctx.new_host(it, proto).into())
}
fn keys<const SET: bool>(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    make_iter::<SET>(ctx, this, "keys", IterKind::Keys)
}
fn values<const SET: bool>(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    make_iter::<SET>(ctx, this, "values", IterKind::Values)
}
fn entries<const SET: bool>(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    make_iter::<SET>(ctx, this, "entries", IterKind::Entries)
}

// ---------------------------------------------------------------- Set

fn set_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    if nt.is_none() {
        return Err(ctx.type_error("Constructor Set requires 'new'"));
    }
    let proto = ctx.proto_from_ctor(nt, I::SetP)?;
    let set = ctx.new_host(SetData::default(), proto);
    let this = Value::Object(set.clone());
    if !args.at(0).is_nullish() {
        let f = adder(ctx, &set, K::add)?;
        let fast = Context::is_native_fn(&f, set_add);
        ctx.for_each_of(args.at(0), |ctx, v| {
            match set.host::<SetData>() {
                Some(s) if fast => s.0.borrow_mut().add(&v),
                _ => drop(ctx.call(&f, &this, &[v])?),
            }
            Ok(())
        })?;
    }
    Ok(this)
}
fn set_add(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    this_set(ctx, this, "add")?.0.borrow_mut().add(args.at(0));
    Ok(this.clone())
}

/// Set Record: a set-like argument.
struct SetRecord {
    obj: Value,
    size: f64,
    has: Value,
    keys: Value,
}

impl SetRecord {
    /// GetSetRecord.
    fn new(ctx: &mut Context, v: &Value) -> JsResult<SetRecord> {
        let Value::Object(o) = v else {
            return Err(ctx.type_error(&format!("{v:?} is not a set-like object")));
        };
        let size = ctx.get(o, K::size)?;
        let n = ctx.to_number(&size)?;
        if n.is_nan() {
            return Err(ctx.type_error("The 'size' property of a set-like object must be a number"));
        }
        let size = n.trunc();
        if size < 0.0 {
            return Err(ctx.range_error("The 'size' property of a set-like object must not be negative"));
        }
        let has = ctx.get(o, K::has)?;
        callable(ctx, &has)?;
        let keys = ctx.get(o, K::keys)?;
        callable(ctx, &keys)?;
        Ok(SetRecord { obj: v.clone(), size, has, keys })
    }
    fn has(&self, ctx: &mut Context, v: &Value) -> JsResult<bool> {
        Ok(ctx.call(&self.has, &self.obj, std::slice::from_ref(v))?.truthy())
    }
    fn iter(&self, ctx: &mut Context) -> JsResult<IterRecord> {
        ctx.iterator_from_method(&self.obj, &self.keys)
    }
}

impl SetData {
    fn has(&self, v: &Value) -> bool {
        self.0.borrow().has(v)
    }
    fn len(&self) -> f64 {
        self.0.borrow().len() as f64
    }
    fn copy(&self) -> Table {
        let mut t = Table::default();
        self.0.borrow().entries.iter().filter(|e| !e.key.is_uninit()).for_each(|e| t.add(&e.key));
        t
    }
    /// Calls `f` for each value until it returns false.
    fn each(&self, mut f: impl FnMut(Value) -> JsResult<bool>) -> JsResult<()> {
        let cur = self.0.borrow_mut().cursor();
        while let Some((v, _)) = self.step(&cur) {
            if !f(v)? {
                break;
            }
        }
        Ok(())
    }
}

fn new_set(ctx: &Context, t: Table) -> JsResult<Value> {
    Ok(ctx.new_host(Coll::<true>(RefCell::new(t)), ctx.intr(I::SetP)).into())
}

fn set_union(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_set(ctx, this, "union")?;
    let other = SetRecord::new(ctx, args.at(0))?;
    let it = other.iter(ctx)?;
    let mut out = s.copy();
    while let Some(v) = ctx.iter_step(&it)? {
        out.add(&v);
    }
    new_set(ctx, out)
}
fn set_intersection(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_set(ctx, this, "intersection")?;
    let other = SetRecord::new(ctx, args.at(0))?;
    let mut out = Table::default();
    if s.len() <= other.size {
        s.each(|v| {
            if other.has(ctx, &v)? {
                out.add(&v);
            }
            Ok(true)
        })?;
    } else {
        let it = other.iter(ctx)?;
        while let Some(v) = ctx.iter_step(&it)? {
            if s.has(&v) {
                out.add(&v);
            }
        }
    }
    new_set(ctx, out)
}
fn set_difference(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_set(ctx, this, "difference")?;
    let other = SetRecord::new(ctx, args.at(0))?;
    // Walks the copy: values that `has` adds to `this` are not visited.
    let out = Coll::<true>(RefCell::new(s.copy()));
    if s.len() <= other.size {
        out.each(|v| {
            if other.has(ctx, &v)? {
                out.delete(&v);
            }
            Ok(true)
        })?;
    } else {
        let it = other.iter(ctx)?;
        while let Some(v) = ctx.iter_step(&it)? {
            out.delete(&v);
        }
    }
    new_set(ctx, out.0.into_inner())
}
fn set_symmetric_difference(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_set(ctx, this, "symmetricDifference")?;
    let other = SetRecord::new(ctx, args.at(0))?;
    let it = other.iter(ctx)?;
    let mut out = s.copy();
    while let Some(v) = ctx.iter_step(&it)? {
        if s.has(&v) {
            out.delete(&v);
        } else {
            out.add(&v);
        }
    }
    new_set(ctx, out)
}
fn set_is_subset_of(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_set(ctx, this, "isSubsetOf")?;
    let other = SetRecord::new(ctx, args.at(0))?;
    if s.len() > other.size {
        return Ok(Value::FALSE);
    }
    let mut r = true;
    s.each(|v| {
        r = other.has(ctx, &v)?;
        Ok(r)
    })?;
    Ok(r.into())
}
/// Iterates `other` until a value's membership in `s` is `stop`; false when that happens.
fn check_all(ctx: &mut Context, s: &SetData, other: &SetRecord, stop: bool) -> JsResult<Value> {
    let it = other.iter(ctx)?;
    while let Some(v) = ctx.iter_step(&it)? {
        if s.has(&v) == stop {
            ctx.iter_close(&it.iter)?;
            return Ok(Value::FALSE);
        }
    }
    Ok(Value::TRUE)
}
fn set_is_superset_of(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_set(ctx, this, "isSupersetOf")?;
    let other = SetRecord::new(ctx, args.at(0))?;
    if s.len() < other.size {
        return Ok(Value::FALSE);
    }
    check_all(ctx, s, &other, false)
}
fn set_is_disjoint_from(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let s = this_set(ctx, this, "isDisjointFrom")?;
    let other = SetRecord::new(ctx, args.at(0))?;
    if s.len() > other.size {
        return check_all(ctx, s, &other, true);
    }
    let mut r = true;
    s.each(|v| {
        r = !other.has(ctx, &v)?;
        Ok(r)
    })?;
    Ok(r.into())
}

fn init_iter_proto<const SET: bool>(ctx: &mut Context, id: I, tag: &str) {
    let parent = ctx.realm.try_intr(I::IteratorP);
    let p = Object::new(Kind::Ordinary, parent);
    ctx.method(&p, K::next, 0, iter_next::<SET>);
    ctx.def(&p, Sym::ToStringTag, tag, CONFIG);
    ctx.realm.set_intr(id, &p);
}

pub(crate) fn init(ctx: &mut Context) {
    init_iter_proto::<false>(ctx, I::MapIteratorP, "Map Iterator");
    init_iter_proto::<true>(ctx, I::SetIteratorP, "Set Iterator");

    let (ctor, p) = ctx.new_class("Map", 0, map_ctor, I::ObjectP, Some(I::MapP));
    ctx.realm.set_intr(I::Map, &ctor);
    ctx.getter(&ctor, Sym::Species, species);
    ctx.method(&ctor, "groupBy", 2, map_group_by);
    ctx.methods(
        &p,
        &[
            ("get", 1, map_get),
            ("set", 2, map_set),
            ("has", 1, has::<false>),
            ("delete", 1, delete::<false>),
            ("clear", 0, clear::<false>),
            ("getOrInsert", 2, map_get_or_insert),
            ("getOrInsertComputed", 2, map_get_or_insert_computed),
            ("forEach", 1, for_each::<false>),
            ("keys", 0, keys::<false>),
            ("values", 0, values::<false>),
        ],
    );
    ctx.getter(&p, K::size, size::<false>);
    let f = ctx.method(&p, "entries", 0, entries::<false>);
    ctx.def(&p, Sym::Iterator, f, HIDDEN);
    ctx.def(&p, Sym::ToStringTag, "Map", CONFIG);

    let (ctor, p) = ctx.new_class("Set", 0, set_ctor, I::ObjectP, Some(I::SetP));
    ctx.realm.set_intr(I::Set, &ctor);
    ctx.getter(&ctor, Sym::Species, species);
    ctx.methods(
        &p,
        &[
            ("add", 1, set_add),
            ("has", 1, has::<true>),
            ("delete", 1, delete::<true>),
            ("clear", 0, clear::<true>),
            ("forEach", 1, for_each::<true>),
            ("entries", 0, entries::<true>),
            ("union", 1, set_union),
            ("intersection", 1, set_intersection),
            ("difference", 1, set_difference),
            ("symmetricDifference", 1, set_symmetric_difference),
            ("isSubsetOf", 1, set_is_subset_of),
            ("isSupersetOf", 1, set_is_superset_of),
            ("isDisjointFrom", 1, set_is_disjoint_from),
        ],
    );
    ctx.getter(&p, K::size, size::<true>);
    let f = ctx.method(&p, "values", 0, values::<true>);
    ctx.def(&p, "keys", &f, HIDDEN);
    ctx.def(&p, Sym::Iterator, f, HIDDEN);
    ctx.def(&p, Sym::ToStringTag, "Set", CONFIG);
}
