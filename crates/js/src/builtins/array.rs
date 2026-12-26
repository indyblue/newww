//! `Array`.
//!
//! Methods follow the specification step by step through [`next_elem`] and friends, which skip
//! the generic property lookup for ordinary dense arrays. Where running user code is impossible
//! they work on the element vector directly (see [`dense`] and [`dense_mut`]).

use crate::context::*;
use crate::heap::Tracer;
use crate::iter::IterKind;
use crate::object::*;
use crate::shape::*;
use crate::string::{MAX_LEN, StrBuilder};
use crate::*;
use std::cell::{Cell, RefCell};
use thin_vec::ThinVec;

const MAX_SAFE: usize = 9007199254740991;
/// Longest gap filled with holes instead of switching to sparse storage.
const MAX_GAP: usize = 1024;

pub(crate) fn init(ctx: &mut Context) {
    let len = ArrayLen { len: Cell::new(0), writable: Cell::new(true) };
    let proto = Object::new(Kind::Array(len), Some(ctx.intr(I::ObjectP)));
    ctx.realm.set_intr(I::ArrayP, &proto);
    let ctor = ctx.new_ctor("Array", 1, array_ctor);
    ctx.link_class(&ctor, &proto);
    ctx.def(&ctx.global(), "Array", &ctor, HIDDEN);
    ctx.realm.set_intr(I::Array, &ctor);
    ctx.methods(
        &ctor,
        &[
            ("from", 1, from),
            ("fromAsync", 1, super::from_async::from_async),
            ("isArray", 1, |ctx, _, a| Ok(ctx.is_array(a.at(0))?.into())),
            ("of", 0, of),
        ],
    );
    ctx.getter(&ctor, Sym::Species, species);
    ctx.methods(
        &proto,
        &[
            ("at", 1, at),
            ("concat", 1, concat),
            ("copyWithin", 2, copy_within),
            ("entries", 0, |ctx, this, _| iter(ctx, this, IterKind::Entries)),
            ("every", 1, |ctx, this, a| test_all(ctx, this, a, false)),
            ("fill", 1, fill),
            ("filter", 1, filter),
            ("find", 1, |ctx, this, a| Ok(find(ctx, this, a, false)?.1)),
            ("findIndex", 1, |ctx, this, a| Ok(find(ctx, this, a, false)?.0)),
            ("findLast", 1, |ctx, this, a| Ok(find(ctx, this, a, true)?.1)),
            ("findLastIndex", 1, |ctx, this, a| Ok(find(ctx, this, a, true)?.0)),
            ("flat", 0, flat),
            ("flatMap", 1, flat_map),
            ("forEach", 1, for_each),
            ("includes", 1, includes),
            ("indexOf", 1, index_of),
            ("join", 1, join),
            ("keys", 0, |ctx, this, _| iter(ctx, this, IterKind::Keys)),
            ("lastIndexOf", 1, last_index_of),
            ("map", 1, map),
            ("pop", 0, pop),
            ("push", 1, push),
            ("reduce", 1, reduce),
            ("reduceRight", 1, reduce_right),
            ("reverse", 0, reverse),
            ("shift", 0, shift),
            ("slice", 2, slice),
            ("some", 1, |ctx, this, a| test_all(ctx, this, a, true)),
            ("sort", 1, sort),
            ("splice", 2, splice),
            ("toLocaleString", 0, to_locale_string),
            ("toReversed", 0, to_reversed),
            ("toSorted", 1, to_sorted),
            ("toSpliced", 2, to_spliced),
            ("toString", 0, to_string),
            ("unshift", 1, unshift),
            ("with", 2, with),
        ],
    );
    let values = ctx.method(&proto, "values", 0, |ctx, this, _| iter(ctx, this, IterKind::Values));
    ctx.def(&proto, Sym::Iterator, &values, HIDDEN);
    ctx.realm.set_intr(I::ArrayValues, &values);

    let list = ctx.new_object_with_proto(None);
    for name in [
        "at", "copyWithin", "entries", "fill", "find", "findIndex", "findLast", "findLastIndex", "flat",
        "flatMap", "includes", "keys", "toReversed", "toSorted", "toSpliced", "values",
    ] {
        ctx.def(&list, name, true, ALL);
    }
    ctx.def(&proto, Sym::Unscopables, list, CONFIG);
}

fn species(_: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    Ok(this.clone())
}

// ------------------------------------------------------------ raw access

/// Checks for an interrupt every so often. For loops whose length the script chooses.
#[inline]
pub(super) fn poll(ctx: &mut Context) -> JsResult<()> {
    if ctx.interrupt_count == 0 {
        return ctx.poll_interrupt();
    }
    ctx.interrupt_count -= 1;
    Ok(())
}

/// True when no object on the prototype chain has or intercepts index properties, so that
/// reading a hole gives undefined and writing to one creates an own property.
fn holes_are_plain(o: &Object) -> bool {
    match &o.0.d.borrow().proto {
        None => true,
        Some(p) => {
            !p.has_flag(INDEX_EXOTIC)
                && match &p.0.d.borrow().elems {
                    Elems::Dense(v) => v.is_empty(),
                    Elems::Sparse(m) => m.is_empty(),
                }
                && holes_are_plain(p)
        }
    }
}

/// Element `i` when it is an own plain data property of a genuine array.
#[inline]
fn own_elem(o: &Object, i: usize) -> Option<Value> {
    match (o.kind(), &o.0.d.borrow().elems) {
        (Kind::Array(_), Elems::Dense(v)) => v.get(i).filter(|v| !v.is_uninit()).cloned(),
        _ => None,
    }
}

/// `o[i]`
#[inline]
fn elem(ctx: &mut Context, o: &Object, i: usize) -> JsResult<Value> {
    match own_elem(o, i) {
        Some(v) => Ok(v),
        None => ctx.get(o, i),
    }
}

/// `o[i]` if the property exists.
#[inline]
fn elem_if_present(ctx: &mut Context, o: &Object, i: usize) -> JsResult<Option<Value>> {
    if let Some(v) = own_elem(o, i) {
        return Ok(Some(v));
    }
    if ctx.has_property(o, i)? { Ok(Some(ctx.get(o, i)?)) } else { Ok(None) }
}

/// Runs `f` on the elements of a genuine array of length `len` stored densely. Holes are
/// `Uninit`, and are plain. `f` must not run JS code.
fn dense<R>(o: &Object, len: usize, f: impl FnOnce(&[Value]) -> R) -> Option<R> {
    let Some(n) = o.array_len() else { return None };
    if n as usize != len || !holes_are_plain(o) {
        return None;
    }
    match &o.0.d.borrow().elems {
        Elems::Dense(v) if v.len() == len => Some(f(v)),
        _ => None,
    }
}

/// Like [`dense`] with mutable access; `length` follows the vector. Requires that elements can
/// be added and removed.
fn dense_mut<R>(o: &Object, len: usize, f: impl FnOnce(&mut ThinVec<Value>) -> R) -> Option<R> {
    dense_mut_gap(o, len, MAX_GAP, f)
}

/// `gap` limits how many missing elements at the end may be stored as holes.
fn dense_mut_gap<R>(o: &Object, len: usize, gap: usize, f: impl FnOnce(&mut ThinVec<Value>) -> R) -> Option<R> {
    let Kind::Array(l) = o.kind() else { return None };
    if l.len.get() as usize != len || !l.writable.get() || o.has_flag(NOT_EXTENSIBLE) || !holes_are_plain(o) {
        return None;
    }
    let mut d = o.0.d.borrow_mut();
    let Elems::Dense(v) = &mut d.elems else { return None };
    if v.len() != len {
        if len - v.len() > gap.max(v.len()) {
            return None;
        }
        v.resize(len, Value::Uninit);
    }
    let r = f(v);
    l.len.set(v.len() as u32);
    Some(r)
}

/// For an absent element of a genuine array with plain holes: the next stored index after `i`,
/// or `usize::MAX`.
fn after_hole(o: &Object, i: usize) -> Option<usize> {
    if !o.is_array() || !holes_are_plain(o) {
        return None;
    }
    let next = match &o.0.d.borrow().elems {
        Elems::Dense(v) => {
            v.iter().skip(i + 1).position(|v| !v.is_uninit()).map(|n| n + i + 1)
        }
        Elems::Sparse(m) => {
            u32::try_from(i + 1).ok().and_then(|i| m.range(i..).next()).map(|(&k, _)| k as usize)
        }
    };
    Some(next.unwrap_or(usize::MAX))
}

/// Finds the next existing element at `*k` or later, moving `*k` to it. Sets `*k` to `len` when
/// there are none.
fn next_elem(ctx: &mut Context, o: &Object, k: &mut usize, len: usize) -> JsResult<Option<Value>> {
    while *k < len {
        if let Some(v) = elem_if_present(ctx, o, *k)? {
            return Ok(Some(v));
        }
        *k = match after_hole(o, *k) {
            Some(n) => n.min(len),
            None => *k + 1,
        };
        poll(ctx)?;
    }
    Ok(None)
}

/// Finds the last existing element below `*end`, moving `*end` to its index.
fn prev_elem(ctx: &mut Context, o: &Object, end: &mut usize) -> JsResult<Option<Value>> {
    while *end > 0 {
        *end -= 1;
        if let Some(v) = elem_if_present(ctx, o, *end)? {
            return Ok(Some(v));
        }
        if o.is_array()
            && holes_are_plain(o)
        {
            // Stored elements below the hole, if any, end here.
            *end = match &o.0.d.borrow().elems {
                Elems::Dense(v) => v.iter().take(*end).rposition(|v| !v.is_uninit()).map_or(0, |i| i + 1),
                Elems::Sparse(m) => {
                    let below = u32::try_from(*end).unwrap_or(u32::MAX);
                    m.range(..below).next_back().map_or(0, |(&i, _)| i as usize + 1)
                }
            };
        }
        poll(ctx)?;
    }
    Ok(None)
}

// ------------------------------------------------------------ creation

/// New array of any length up to 2^32 - 1 with the first elements given.
fn new_array_len(ctx: &mut Context, elems: ThinVec<Value>, len: usize) -> JsResult<Object> {
    if len > u32::MAX as usize {
        return Err(ctx.range_error("Invalid array length"));
    }
    let a = ctx.array_of(elems);
    if let Kind::Array(l) = a.kind() {
        l.len.set(len as u32);
    }
    Ok(a)
}

/// Result array of a method. A plain new array cannot be seen by user code before the method
/// returns, so it is built as a vector.
pub(super) enum Out {
    Vec(ThinVec<Value>),
    /// What a vector turns into when the elements are too far apart.
    Sparse(Object),
    /// Made by a constructor chosen by the script.
    Custom(Object),
}

impl Out {
    /// CreateDataPropertyOrThrow.
    pub(super) fn set(&mut self, ctx: &mut Context, i: usize, v: Value) -> JsResult<()> {
        match self {
            Out::Vec(out) if i <= out.len() + MAX_GAP => {
                if i > out.len() {
                    out.resize(i, Value::Uninit);
                }
                if i == out.len() {
                    out.push(v);
                } else {
                    out[i] = v;
                }
                Ok(())
            }
            Out::Vec(out) => {
                let a = ctx.array_of(std::mem::take(out));
                *self = Out::Sparse(a);
                self.set(ctx, i, v)
            }
            Out::Sparse(a) | Out::Custom(a) => ctx.create_data_or_throw(a, i, v),
        }
    }
    /// The result, after setting its `length`.
    pub(super) fn finish(self, ctx: &mut Context, len: usize) -> JsResult<Value> {
        Ok(match self {
            Out::Vec(v) => new_array_len(ctx, v, len)?.into(),
            Out::Sparse(a) | Out::Custom(a) => {
                ctx.put(&a, K::length, len)?;
                a.into()
            }
        })
    }
    pub(super) fn trace(&self, t: &mut Tracer) {
        match self {
            Out::Vec(v) => t.values(v),
            Out::Sparse(o) | Out::Custom(o) => t.object(o),
        }
    }
    /// Like `finish`, but leaves the length of a custom object alone.
    fn finish_elems(self, ctx: &mut Context, len: usize) -> JsResult<Value> {
        match self {
            Out::Custom(a) => Ok(a.into()),
            v => v.finish(ctx, len),
        }
    }
}

/// ArrayCreate as an [`Out`].
fn out_create(ctx: &mut Context, len: usize) -> JsResult<Out> {
    if len > u32::MAX as usize {
        return Err(ctx.range_error("Invalid array length"));
    }
    Ok(Out::Vec(ThinVec::with_capacity(len.min(MAX_GAP))))
}

/// ArraySpeciesCreate.
fn species_create(ctx: &mut Context, o: &Object, len: usize) -> JsResult<Out> {
    if !ctx.is_array(&Value::Object(o.clone()))? {
        return out_create(ctx, len);
    }
    let mut c = ctx.get(o, K::constructor)?;
    if let Value::Object(f) = &c {
        let array = ctx.intr(I::Array);
        if *f != array && f.is_constructor() {
            let realm = ctx.function_realm(f)?;
            if !std::rc::Rc::ptr_eq(&realm, &ctx.realm) && realm.intr(I::Array) == *f {
                return out_create(ctx, len);
            }
        }
        c = ctx.get_v(&c, Sym::Species)?;
        if c.is_null() || matches!(&c, Value::Object(s) if *s == array) {
            return out_create(ctx, len);
        }
    }
    match &c {
        Value::Undefined => out_create(ctx, len),
        Value::Object(s) if s.is_constructor() => construct_out(ctx, s, &[len.into()]),
        _ => Err(ctx.type_error("Array species is not a constructor")),
    }
}

fn construct_out(ctx: &mut Context, c: &Object, args: &[Value]) -> JsResult<Out> {
    match ctx.construct(c, args, None)? {
        Value::Object(o) => Ok(Out::Custom(o)),
        _ => Err(ctx.type_error("Constructor returned a non-object")),
    }
}

/// `IsConstructor(C) ? Construct(C, args) : ArrayCreate(len)`, for the static methods.
pub(super) fn ctor_create(ctx: &mut Context, c: &Value, len: Option<usize>) -> JsResult<Out> {
    match c {
        Value::Object(c) if c.is_constructor() && *c != ctx.intr(I::Array) => match len {
            Some(n) => construct_out(ctx, c, &[n.into()]),
            None => construct_out(ctx, c, &[]),
        },
        _ => out_create(ctx, len.unwrap_or(0)),
    }
}

fn array_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    let proto = ctx.proto_from_ctor(nt, I::ArrayP)?;
    let a = match args {
        [n] if n.is_number() => {
            let n = n.as_f64().unwrap_or(0.0);
            if n < 0.0 || n > u32::MAX as f64 || n.fract() != 0.0 || n.is_nan() {
                return Err(ctx.range_error("Invalid array length"));
            }
            new_array_len(ctx, ThinVec::new(), n as usize)?
        }
        _ => ctx.array_of(args.into()),
    };
    if a.raw_proto().as_ref() != Some(&proto) {
        a.set_raw_proto(Some(proto));
    }
    Ok(a.into())
}

fn callback(ctx: &mut Context, f: &Value) -> JsResult<()> {
    if !f.is_callable() {
        return Err(ctx.type_error(&format!("{f:?} is not a function")));
    }
    Ok(())
}

fn from(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (items, f, this_arg) = (args.at(0), args.at(1), args.at(2));
    let mapping = !f.is_undefined();
    if mapping {
        callback(ctx, f)?;
    }
    if let Some(method) = ctx.get_method(items, Sym::Iterator)? {
        let mut out = ctor_create(ctx, this, None)?;
        let it = ctx.iterator_from_method(items, &method.into())?;
        let mut k = 0;
        while let Some(v) = ctx.iter_step(&it)? {
            let r = if mapping { ctx.call(f, this_arg, &[v, k.into()]) } else { Ok(v) };
            if let Err(e) = r.and_then(|v| out.set(ctx, k, v)) {
                ctx.iter_close_silent(&it.iter);
                return Err(e);
            }
            k += 1;
        }
        return out.finish(ctx, k);
    }
    let o = ctx.to_object(items)?;
    let len = length(ctx, &o)?;
    let mut out = ctor_create(ctx, this, Some(len))?;
    for k in 0..len {
        let mut v = elem(ctx, &o, k)?;
        if mapping {
            v = ctx.call(f, this_arg, &[v, k.into()])?;
        }
        out.set(ctx, k, v)?;
        poll(ctx)?;
    }
    out.finish(ctx, len)
}

fn of(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let mut out = ctor_create(ctx, this, Some(args.len()))?;
    for (k, v) in args.iter().enumerate() {
        out.set(ctx, k, v.clone())?;
    }
    out.finish(ctx, args.len())
}

// ------------------------------------------------------------ common steps

fn length(ctx: &mut Context, o: &Object) -> JsResult<usize> {
    Ok(ctx.length_of(o)? as usize)
}

/// ToObject(this) and its length.
fn this_len(ctx: &mut Context, this: &Value) -> JsResult<(Object, usize)> {
    let o = ctx.to_object(this)?;
    let len = length(ctx, &o)?;
    Ok((o, len))
}

/// Relative index argument, see `Context::to_relative`.
fn relative(ctx: &mut Context, v: &Value, len: usize, default: usize) -> JsResult<usize> {
    Ok(ctx.to_relative(v, len as f64, default as f64)? as usize)
}

/// Moves `o[from]` to `o[to]`, or deletes the target when the source is a hole.
fn move_elem(ctx: &mut Context, o: &Object, from: usize, to: usize) -> JsResult<()> {
    poll(ctx)?;
    match elem_if_present(ctx, o, from)? {
        Some(v) => ctx.put(o, to, v),
        None => ctx.delete_or_throw(o, to),
    }
}

fn too_long(ctx: &mut Context) -> Value {
    ctx.type_error("Array length exceeds 2^53 - 1")
}

/// Value of a possible hole.
fn plain(v: &Value) -> Value {
    if v.is_uninit() { Value::Undefined } else { v.clone() }
}

fn iter(ctx: &mut Context, this: &Value, kind: IterKind) -> JsResult<Value> {
    let o = ctx.to_object(this)?;
    Ok(ctx.new_array_iter(&o, kind).into())
}

// ------------------------------------------------------------ element access and search

fn at(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    let n = ctx.to_integer(args.at(0))?;
    let k = if n < 0.0 { n + len as f64 } else { n };
    if k < 0.0 || k >= len as f64 {
        return Ok(Value::Undefined);
    }
    elem(ctx, &o, k as usize)
}

/// First index to look at for `includes` and `indexOf`; `len` when there is nothing to search.
fn search_start(ctx: &mut Context, from: &Value, len: usize) -> JsResult<usize> {
    if len == 0 { Ok(0) } else { relative(ctx, from, len, 0) }
}

fn includes(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    let k = search_start(ctx, args.at(1), len)?;
    let x = args.at(0);
    let hit = dense(&o, len, |v| {
        v[k..].iter().any(|e| e.same_value_zero(x) || (e.is_uninit() && x.is_undefined()))
    });
    if let Some(hit) = hit {
        return Ok(hit.into());
    }
    for k in k..len {
        if elem(ctx, &o, k)?.same_value_zero(x) {
            return Ok(Value::TRUE);
        }
        poll(ctx)?;
    }
    Ok(Value::FALSE)
}

fn index_of(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    let mut k = search_start(ctx, args.at(1), len)?;
    let x = args.at(0);
    if let Some(hit) = dense(&o, len, |v| v[k..].iter().position(|e| e.strict_eq(x))) {
        return Ok(hit.map_or(Value::int(-1), |i| (i + k).into()));
    }
    while let Some(v) = next_elem(ctx, &o, &mut k, len)? {
        if v.strict_eq(x) {
            return Ok(k.into());
        }
        k += 1;
    }
    Ok(Value::int(-1))
}

fn last_index_of(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    if len == 0 {
        return Ok(Value::int(-1));
    }
    let n = match args.get(1) {
        Some(v) => ctx.to_integer(v)?,
        None => len as f64 - 1.0,
    };
    let last = if n >= 0.0 { n.min(len as f64 - 1.0) } else { len as f64 + n };
    if last < 0.0 {
        return Ok(Value::int(-1));
    }
    let mut end = last as usize + 1;
    let x = args.at(0);
    if let Some(hit) = dense(&o, len, |v| v[..end].iter().rposition(|e| e.strict_eq(x))) {
        return Ok(hit.map_or(Value::int(-1), Value::from));
    }
    while let Some(v) = prev_elem(ctx, &o, &mut end)? {
        if v.strict_eq(x) {
            return Ok(end.into());
        }
    }
    Ok(Value::int(-1))
}

/// Index and value of the first (or last) match; `(-1, undefined)` without one.
fn find(ctx: &mut Context, this: &Value, args: &[Value], last: bool) -> JsResult<(Value, Value)> {
    let (o, len) = this_len(ctx, this)?;
    let (f, this_arg) = (args.at(0), args.at(1));
    callback(ctx, f)?;
    for i in 0..len {
        let k = if last { len - 1 - i } else { i };
        let v = elem(ctx, &o, k)?;
        if ctx.call(f, this_arg, &[v.clone(), k.into(), o.clone().into()])?.truthy() {
            return Ok((k.into(), v));
        }
        poll(ctx)?;
    }
    Ok((Value::int(-1), Value::Undefined))
}

// ------------------------------------------------------------ iteration with callbacks

fn for_each(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    let (f, this_arg) = (args.at(0), args.at(1));
    callback(ctx, f)?;
    let mut k = 0;
    while let Some(v) = next_elem(ctx, &o, &mut k, len)? {
        ctx.call(f, this_arg, &[v, k.into(), o.clone().into()])?;
        k += 1;
    }
    Ok(Value::Undefined)
}

/// `some` (stops at true) and `every` (stops at false).
fn test_all(ctx: &mut Context, this: &Value, args: &[Value], stop: bool) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    let (f, this_arg) = (args.at(0), args.at(1));
    callback(ctx, f)?;
    let mut k = 0;
    while let Some(v) = next_elem(ctx, &o, &mut k, len)? {
        if ctx.call(f, this_arg, &[v, k.into(), o.clone().into()])?.truthy() == stop {
            return Ok(stop.into());
        }
        k += 1;
    }
    Ok((!stop).into())
}

fn map(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    let (f, this_arg) = (args.at(0), args.at(1));
    callback(ctx, f)?;
    let mut out = species_create(ctx, &o, len)?;
    let mut k = 0;
    while let Some(v) = next_elem(ctx, &o, &mut k, len)? {
        let v = ctx.call(f, this_arg, &[v, k.into(), o.clone().into()])?;
        out.set(ctx, k, v)?;
        k += 1;
    }
    out.finish_elems(ctx, len)
}

fn filter(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    let (f, this_arg) = (args.at(0), args.at(1));
    callback(ctx, f)?;
    let mut out = species_create(ctx, &o, 0)?;
    let (mut k, mut n) = (0, 0);
    while let Some(v) = next_elem(ctx, &o, &mut k, len)? {
        if ctx.call(f, this_arg, &[v.clone(), k.into(), o.clone().into()])?.truthy() {
            out.set(ctx, n, v)?;
            n += 1;
        }
        k += 1;
    }
    out.finish_elems(ctx, n)
}

fn reduce(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    let f = args.at(0);
    callback(ctx, f)?;
    let mut k = 0;
    let mut acc = match args.get(1) {
        Some(v) => v.clone(),
        None => match next_elem(ctx, &o, &mut k, len)? {
            Some(v) => {
                k += 1;
                v
            }
            None => return Err(ctx.type_error("Reduce of empty array with no initial value")),
        },
    };
    while let Some(v) = next_elem(ctx, &o, &mut k, len)? {
        acc = ctx.call(f, &Value::Undefined, &[acc, v, k.into(), o.clone().into()])?;
        k += 1;
    }
    Ok(acc)
}

fn reduce_right(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    let f = args.at(0);
    callback(ctx, f)?;
    let mut end = len;
    let mut acc = match args.get(1) {
        Some(v) => v.clone(),
        None => match prev_elem(ctx, &o, &mut end)? {
            Some(v) => v,
            None => return Err(ctx.type_error("Reduce of empty array with no initial value")),
        },
    };
    while let Some(v) = prev_elem(ctx, &o, &mut end)? {
        acc = ctx.call(f, &Value::Undefined, &[acc, v, end.into(), o.clone().into()])?;
    }
    Ok(acc)
}

/// FlattenIntoArray. Returns the next target index.
fn flatten(ctx: &mut Context, out: &mut Out, src: &Object, len: usize, mut at: usize, depth: f64, mapper: Option<(&Value, &Value)>) -> JsResult<usize> {
    ctx.check_stack()?;
    let mut k = 0;
    while let Some(mut v) = next_elem(ctx, src, &mut k, len)? {
        if let Some((f, this_arg)) = mapper {
            v = ctx.call(f, this_arg, &[v, k.into(), src.clone().into()])?;
        }
        k += 1;
        if depth > 0.0
            && ctx.is_array(&v)?
            && let Value::Object(inner) = &v
        {
            let n = length(ctx, inner)?;
            at = flatten(ctx, out, inner, n, at, depth - 1.0, None)?;
        } else {
            if at >= MAX_SAFE {
                return Err(too_long(ctx));
            }
            out.set(ctx, at, v)?;
            at += 1;
        }
    }
    Ok(at)
}

fn flat(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    let depth = if args.at(0).is_undefined() { 1.0 } else { ctx.to_integer(args.at(0))? };
    let mut out = species_create(ctx, &o, 0)?;
    let n = flatten(ctx, &mut out, &o, len, 0, depth, None)?;
    out.finish_elems(ctx, n)
}

fn flat_map(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    callback(ctx, args.at(0))?;
    let mut out = species_create(ctx, &o, 0)?;
    let n = flatten(ctx, &mut out, &o, len, 0, 1.0, Some((args.at(0), args.at(1))))?;
    out.finish_elems(ctx, n)
}

// ------------------------------------------------------------ strings

thread_local! {
    /// Arrays being joined, so that cyclic ones print as empty instead of recursing forever.
    static JOINING: RefCell<Vec<Object>> = const { RefCell::new(Vec::new()) };
}

/// Appends converted elements separated by `sep`.
fn join_elems(
    ctx: &mut Context,
    o: &Object,
    len: usize,
    sep: &JsStr,
    convert: impl Fn(&mut Context, &Value) -> JsResult<JsStr>,
) -> JsResult<Value> {
    if len > 1 && (len - 1).saturating_mul(sep.len()) > MAX_LEN {
        return Err(ctx.range_error("Invalid string length"));
    }
    ctx.check_stack()?;
    if JOINING.with_borrow(|j| j.contains(o)) {
        return Ok(JsStr::empty().into());
    }
    JOINING.with_borrow_mut(|j| j.push(o.clone()));
    let mut out = StrBuilder::new();
    let mut run = || {
        for k in 0..len {
            if k > 0 {
                out.push(sep);
            }
            match elem(ctx, o, k)? {
                Value::Undefined | Value::Null => {}
                v => {
                    let s = convert(ctx, &v)?;
                    if out.len() + s.len() > MAX_LEN {
                        return Err(ctx.range_error("Invalid string length"));
                    }
                    out.push(&s);
                }
            }
            poll(ctx)?;
        }
        Ok(())
    };
    let r = run();
    drop(JOINING.with_borrow_mut(|j| j.pop()));
    r?;
    Ok(out.finish().into())
}

fn join(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    let sep = match args.at(0) {
        Value::Undefined => JsStr::from_unit(b',' as u16),
        v => ctx.to_string(v)?,
    };
    join_elems(ctx, &o, len, &sep, |ctx, v| ctx.to_string(v))
}

fn to_locale_string(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    let sep = JsStr::from_unit(b',' as u16);
    join_elems(ctx, &o, len, &sep, |ctx, v| {
        let s = ctx.invoke(v, "toLocaleString", &[args.at(0).clone(), args.at(1).clone()])?;
        ctx.to_string(&s)
    })
}

fn to_string(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let o = ctx.to_object(this)?;
    let mut f = ctx.get(&o, K::join)?;
    if !f.is_callable() {
        f = ctx.intr(I::ObjectToString).into();
    }
    ctx.call(&f, &o.into(), &[])
}

// ------------------------------------------------------------ changes in place

fn push(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    if let Value::Object(o) = this
        && let Some(n) = o.array_len()
        && n as usize + args.len() <= u32::MAX as usize
        && let Some(n) = dense_mut(o, n as usize, |v| {
            v.extend_from_slice(args);
            v.len()
        })
    {
        return Ok(n.into());
    }
    let (o, len) = this_len(ctx, this)?;
    if len + args.len() > MAX_SAFE {
        return Err(too_long(ctx));
    }
    for (i, v) in args.iter().enumerate() {
        ctx.put(&o, len + i, v.clone())?;
    }
    ctx.put(&o, K::length, len + args.len())?;
    Ok((len + args.len()).into())
}

fn pop(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    if let Value::Object(o) = this
        && let Some(n) = o.array_len()
        && let Some(v) = dense_mut(o, n as usize, |v| v.pop())
    {
        return Ok(v.as_ref().map_or(Value::Undefined, plain));
    }
    let (o, len) = this_len(ctx, this)?;
    if len == 0 {
        ctx.put(&o, K::length, 0)?;
        return Ok(Value::Undefined);
    }
    let v = elem(ctx, &o, len - 1)?;
    ctx.delete_or_throw(&o, len - 1)?;
    ctx.put(&o, K::length, len - 1)?;
    Ok(v)
}

fn shift(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    if len == 0 {
        ctx.put(&o, K::length, 0)?;
        return Ok(Value::Undefined);
    }
    if let Some(v) = dense_mut(&o, len, |v| v.remove(0)) {
        return Ok(plain(&v));
    }
    let first = elem(ctx, &o, 0)?;
    for k in 1..len {
        move_elem(ctx, &o, k, k - 1)?;
    }
    ctx.delete_or_throw(&o, len - 1)?;
    ctx.put(&o, K::length, len - 1)?;
    Ok(first)
}

fn unshift(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    let n = args.len();
    if n > 0 {
        if len + n > MAX_SAFE {
            return Err(too_long(ctx));
        }
        if len + n <= u32::MAX as usize
            && dense_mut(&o, len, |v| drop(v.splice(0..0, args.iter().cloned()))).is_some()
        {
            return Ok((len + n).into());
        }
        for k in (0..len).rev() {
            move_elem(ctx, &o, k, k + n)?;
        }
        for (i, v) in args.iter().enumerate() {
            ctx.put(&o, i, v.clone())?;
        }
    }
    ctx.put(&o, K::length, len + n)?;
    Ok((len + n).into())
}

fn reverse(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    if dense_mut(&o, len, |v| v.reverse()).is_some() {
        return Ok(o.into());
    }
    for lower in 0..len / 2 {
        let upper = len - 1 - lower;
        let a = elem_if_present(ctx, &o, lower)?;
        let b = elem_if_present(ctx, &o, upper)?;
        match (a, b) {
            (Some(a), Some(b)) => {
                ctx.put(&o, lower, b)?;
                ctx.put(&o, upper, a)?;
            }
            (None, Some(b)) => {
                ctx.put(&o, lower, b)?;
                ctx.delete_or_throw(&o, upper)?;
            }
            (Some(a), None) => {
                ctx.delete_or_throw(&o, lower)?;
                ctx.put(&o, upper, a)?;
            }
            (None, None) => {}
        }
        poll(ctx)?;
    }
    Ok(o.into())
}

fn fill(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    let start = relative(ctx, args.at(1), len, 0)?;
    let end = relative(ctx, args.at(2), len, len)?;
    let x = args.at(0);
    // `new Array(n).fill(x)` stores all elements anyway.
    let gap = if start == 0 && end == len { 1 << 26 } else { MAX_GAP };
    let done = dense_mut_gap(&o, len, gap, |v| {
        if start < end {
            v[start..end].fill(x.clone());
        }
    });
    if done.is_none() {
        for k in start..end {
            ctx.put(&o, k, x.clone())?;
            poll(ctx)?;
        }
    }
    Ok(o.into())
}

fn copy_within(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    let to = relative(ctx, args.at(0), len, 0)?;
    let from = relative(ctx, args.at(1), len, 0)?;
    let end = relative(ctx, args.at(2), len, len)?;
    let count = end.saturating_sub(from).min(len - to);
    if count == 0 {
        return Ok(o.into());
    }
    let done = dense_mut(&o, len, |v| {
        let part = v[from..from + count].to_vec();
        v.splice(to..to + count, part).for_each(drop);
    });
    if done.is_none() {
        for i in 0..count {
            let i = if from < to { count - 1 - i } else { i };
            move_elem(ctx, &o, from + i, to + i)?;
        }
    }
    Ok(o.into())
}

/// Start and count arguments of `splice` and `toSpliced`.
fn splice_range(ctx: &mut Context, args: &[Value], len: usize) -> JsResult<(usize, usize)> {
    let start = relative(ctx, args.at(0), len, 0)?;
    let count = match args.len() {
        0 => 0,
        1 => len - start,
        _ => ctx.to_integer(&args[1])?.clamp(0.0, (len - start) as f64) as usize,
    };
    Ok((start, count))
}

fn splice(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    let (start, count) = splice_range(ctx, args, len)?;
    let items = args.get(2..).unwrap_or(&[]);
    let new_len = len - count + items.len();
    if new_len > MAX_SAFE {
        return Err(too_long(ctx));
    }
    let mut out = species_create(ctx, &o, count)?;
    if new_len <= u32::MAX as usize && matches!(out, Out::Vec(_)) {
        let removed =
            dense_mut(&o, len, |v| v.splice(start..start + count, items.iter().cloned()).collect::<ThinVec<_>>());
        if let Some(removed) = removed {
            return Ok(ctx.array_of(removed).into());
        }
    }
    let mut k = start;
    while let Some(v) = next_elem(ctx, &o, &mut k, start + count)? {
        out.set(ctx, k - start, v)?;
        k += 1;
    }
    let out = out.finish(ctx, count)?;
    if items.len() < count {
        for k in start..len - count {
            move_elem(ctx, &o, k + count, k + items.len())?;
        }
        for k in (new_len..len).rev() {
            ctx.delete_or_throw(&o, k)?;
            poll(ctx)?;
        }
    } else if items.len() > count {
        for k in (start..len - count).rev() {
            move_elem(ctx, &o, k + count, k + items.len())?;
        }
    }
    for (i, v) in items.iter().enumerate() {
        ctx.put(&o, start + i, v.clone())?;
    }
    ctx.put(&o, K::length, new_len)?;
    Ok(out)
}

// ------------------------------------------------------------ copies

fn is_concat_spreadable(ctx: &mut Context, v: &Value) -> JsResult<bool> {
    let Value::Object(o) = v else { return Ok(false) };
    let s = ctx.get(o, Sym::IsConcatSpreadable)?;
    if s.is_undefined() { ctx.is_array(v) } else { Ok(s.truthy()) }
}

fn concat(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let first = Value::Object(ctx.to_object(this)?);
    let mut out = match &first {
        Value::Object(o) => species_create(ctx, o, 0)?,
        _ => out_create(ctx, 0)?,
    };
    let mut n = 0;
    for v in std::iter::once(&first).chain(args) {
        if !is_concat_spreadable(ctx, v)? {
            if n >= MAX_SAFE {
                return Err(too_long(ctx));
            }
            out.set(ctx, n, v.clone())?;
            n += 1;
            continue;
        }
        let Value::Object(src) = v else { continue };
        let len = length(ctx, src)?;
        if n + len > MAX_SAFE {
            return Err(too_long(ctx));
        }
        let copied = match &mut out {
            Out::Vec(out) if n - out.len() <= MAX_GAP => dense(src, len, |v| {
                out.resize(n, Value::Uninit);
                out.extend_from_slice(v);
            }),
            _ => None,
        };
        if copied.is_none() {
            let mut k = 0;
            while let Some(v) = next_elem(ctx, src, &mut k, len)? {
                out.set(ctx, n + k, v)?;
                k += 1;
            }
        }
        n += len;
    }
    out.finish(ctx, n)
}

fn slice(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    let start = relative(ctx, args.at(0), len, 0)?;
    let end = relative(ctx, args.at(1), len, len)?.max(start);
    let mut out = species_create(ctx, &o, end - start)?;
    if matches!(out, Out::Vec(_))
        && let Some(v) = dense(&o, len, |v| v[start..end].into())
    {
        return Ok(ctx.array_of(v).into());
    }
    let mut k = start;
    while let Some(v) = next_elem(ctx, &o, &mut k, end)? {
        out.set(ctx, k - start, v)?;
        k += 1;
    }
    out.finish(ctx, end - start)
}

/// Checks that a new array may have `len` elements.
fn check_len(ctx: &mut Context, len: usize) -> JsResult<()> {
    if len > u32::MAX as usize {
        return Err(ctx.range_error("Invalid array length"));
    }
    Ok(())
}

/// All elements in order, reading holes through the prototype chain.
fn read_all(ctx: &mut Context, o: &Object, len: usize) -> JsResult<ThinVec<Value>> {
    if let Some(v) = dense(o, len, |v| v.iter().map(plain).collect()) {
        return Ok(v);
    }
    read_range(ctx, o, 0, len)
}

fn read_range(ctx: &mut Context, o: &Object, start: usize, end: usize) -> JsResult<ThinVec<Value>> {
    let mut out = ThinVec::new();
    for k in start..end {
        out.push(elem(ctx, o, k)?);
        poll(ctx)?;
    }
    Ok(out)
}

fn to_reversed(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    check_len(ctx, len)?;
    let out = match dense(&o, len, |v| v.iter().rev().map(plain).collect::<ThinVec<_>>()) {
        Some(v) => v,
        None => {
            let mut out = ThinVec::new();
            for k in (0..len).rev() {
                out.push(elem(ctx, &o, k)?);
                poll(ctx)?;
            }
            out
        }
    };
    Ok(ctx.array_of(out).into())
}

fn to_spliced(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    let (start, skip) = splice_range(ctx, args, len)?;
    let items = args.get(2..).unwrap_or(&[]);
    let new_len = len - skip + items.len();
    if new_len > MAX_SAFE {
        return Err(too_long(ctx));
    }
    check_len(ctx, new_len)?;
    let out = dense(&o, len, |v| {
        let tail = v[start + skip..].iter();
        v[..start].iter().chain(items).chain(tail).map(plain).collect::<ThinVec<_>>()
    });
    let out = match out {
        Some(v) => v,
        None => {
            let mut out = read_range(ctx, &o, 0, start)?;
            out.extend_from_slice(items);
            out.extend(read_range(ctx, &o, start + skip, len)?);
            out
        }
    };
    Ok(ctx.array_of(out).into())
}

fn with(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (o, len) = this_len(ctx, this)?;
    let n = ctx.to_integer(args.at(0))?;
    let k = if n < 0.0 { n + len as f64 } else { n };
    if k < 0.0 || k >= len as f64 {
        return Err(ctx.range_error("Invalid array index"));
    }
    check_len(ctx, len)?;
    let k = k as usize;
    let out = match dense(&o, len, |v| v.iter().map(plain).collect::<ThinVec<_>>()) {
        Some(mut v) => {
            v[k] = args.at(1).clone();
            v
        }
        None => {
            let mut out = read_range(ctx, &o, 0, k)?;
            out.push(args.at(1).clone());
            out.extend(read_range(ctx, &o, k + 1, len)?);
            out
        }
    };
    Ok(ctx.array_of(out).into())
}

// ------------------------------------------------------------ sorting

fn check_compare(ctx: &mut Context, f: &Value) -> JsResult<()> {
    if !f.is_undefined() && !f.is_callable() {
        return Err(ctx.type_error("The comparison function must be either a function or undefined"));
    }
    Ok(())
}

fn sort(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let f = args.at(0);
    check_compare(ctx, f)?;
    let (o, len) = this_len(ctx, this)?;
    if len < 2 {
        return Ok(o.into());
    }
    let mut items = ThinVec::new();
    let mut k = 0;
    while let Some(v) = next_elem(ctx, &o, &mut k, len)? {
        items.push(v);
        k += 1;
    }
    let mut items = sort_values(ctx, items, f)?;
    let n = items.len();
    let done = dense_mut(&o, len, |v| {
        items.resize(len, Value::Uninit);
        std::mem::swap(v, &mut items);
    });
    if done.is_some() {
        return Ok(o.into());
    }
    for (i, v) in items.into_iter().enumerate() {
        ctx.put(&o, i, v)?;
    }
    let mut k = n;
    while k < len {
        ctx.delete_or_throw(&o, k)?;
        k = match after_hole(&o, k) {
            Some(n) => n,
            None => k + 1,
        };
        poll(ctx)?;
    }
    Ok(o.into())
}

fn to_sorted(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    check_compare(ctx, args.at(0))?;
    let (o, len) = this_len(ctx, this)?;
    check_len(ctx, len)?;
    let items = read_all(ctx, &o, len)?;
    let items = sort_values(ctx, items, args.at(0))?;
    Ok(ctx.array_of(items).into())
}

/// Stable sort with CompareArrayElements: undefined goes last and is never compared.
fn sort_values(ctx: &mut Context, mut items: ThinVec<Value>, f: &Value) -> JsResult<ThinVec<Value>> {
    let total = items.len();
    items.retain(|v| !v.is_undefined());
    if !f.is_undefined() {
        merge_sort(ctx, &mut items, f)?;
    } else if items.iter().all(|v| v.is_string()) {
        items.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
    } else {
        let mut keyed = Vec::with_capacity(items.len());
        for v in items {
            keyed.push((ctx.to_string(&v)?, v));
        }
        keyed.sort_by(|a, b| a.0.cmp(&b.0));
        items = keyed.into_iter().map(|p| p.1).collect();
    }
    items.resize(total, Value::Undefined);
    Ok(items)
}

/// True when the comparison function puts `a` after `b`.
#[inline]
fn is_after(ctx: &mut Context, f: &Value, a: &Value, b: &Value) -> JsResult<bool> {
    let r = ctx.call(f, &Value::Undefined, &[a.clone(), b.clone()])?;
    Ok(match r {
        Value::Int(i) => i > 0,
        v => ctx.to_number(&v)? > 0.0,
    })
}

/// Merge sort that tolerates comparison functions that throw or are inconsistent, which the
/// standard library sort does not.
pub(super) fn merge_sort(ctx: &mut Context, v: &mut [Value], f: &Value) -> JsResult<()> {
    const RUN: usize = 8;
    let n = v.len();
    for start in (0..n).step_by(RUN) {
        for i in start + 1..(start + RUN).min(n) {
            if !is_after(ctx, f, &v[i - 1], &v[i])? {
                continue;
            }
            let (mut lo, mut hi) = (start, i - 1);
            while lo < hi {
                let mid = (lo + hi) / 2;
                if is_after(ctx, f, &v[mid], &v[i])? {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }
            v[lo..=i].rotate_right(1);
        }
    }
    let mut width = RUN;
    let mut left = Vec::new();
    while width < n {
        for start in (0..n - width).step_by(2 * width) {
            let mid = start + width;
            let end = (mid + width).min(n);
            if !is_after(ctx, f, &v[mid - 1], &v[mid])? {
                continue;
            }
            left.clear();
            left.extend(v[start..mid].iter_mut().map(std::mem::take));
            let (mut a, mut b, mut out) = (0, mid, start);
            while a < left.len() && b < end {
                if is_after(ctx, f, &left[a], &v[b])? {
                    v.swap(out, b);
                    b += 1;
                } else {
                    v[out] = std::mem::take(&mut left[a]);
                    a += 1;
                }
                out += 1;
            }
            for x in &mut left[a..] {
                v[out] = std::mem::take(x);
                out += 1;
            }
        }
        width *= 2;
    }
    Ok(())
}
