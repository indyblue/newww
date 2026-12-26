//! ArrayBuffer, SharedArrayBuffer, typed arrays and DataView.

use super::array::merge_sort;
use super::collections::{callable, species};
use crate::iter::IterKind;
use crate::object::*;
use crate::typed::*;
use crate::*;
use std::cmp::Ordering;
use std::rc::Rc;
use std::sync::Arc;

/// Largest buffer allowed, as in QuickJS.
const MAX_BYTES: f64 = i32::MAX as f64;

const TYPES: [ElemType; 12] = [
    ElemType::I8,
    ElemType::U8,
    ElemType::U8C,
    ElemType::I16,
    ElemType::U16,
    ElemType::I32,
    ElemType::U32,
    ElemType::F16,
    ElemType::F32,
    ElemType::F64,
    ElemType::I64,
    ElemType::U64,
];
const PROTOS: [I; 12] = [
    I::Int8ArrayP,
    I::Uint8ArrayP,
    I::Uint8ClampedArrayP,
    I::Int16ArrayP,
    I::Uint16ArrayP,
    I::Int32ArrayP,
    I::Uint32ArrayP,
    I::Float16ArrayP,
    I::Float32ArrayP,
    I::Float64ArrayP,
    I::BigInt64ArrayP,
    I::BigUint64ArrayP,
];
const CTORS: [I; 12] = [
    I::Int8Array,
    I::Uint8Array,
    I::Uint8ClampedArray,
    I::Int16Array,
    I::Uint16Array,
    I::Int32Array,
    I::Uint32Array,
    I::Float16Array,
    I::Float32Array,
    I::Float64Array,
    I::BigInt64Array,
    I::BigUint64Array,
];
fn type_index(ty: ElemType) -> usize {
    TYPES.iter().position(|t| *t == ty).unwrap_or(0)
}

// ---------------------------------------------------------------- public API

impl Context {
    /// ArrayBuffer owning `bytes`.
    pub fn new_array_buffer(&self, bytes: Vec<u8>) -> Object {
        buffer_object(BufferData::new(bytes, None), self.intr(I::ArrayBufferP))
    }
    /// SharedArrayBuffer onto memory that other threads may use too.
    pub fn new_shared_buffer(&self, mem: Arc<SharedMem>) -> Object {
        buffer_object(BufferData::new_shared(mem), self.intr(I::SharedArrayBufferP))
    }
    /// ArrayBuffer showing memory of the embedder, who can detach it with
    /// [`BufferData::detach`].
    pub fn new_external_buffer(&self, mem: Rc<dyn ExternalMem>) -> Object {
        buffer_object(BufferData::new_external(mem), self.intr(I::ArrayBufferP))
    }
    /// Typed array covering a new buffer with `bytes`, whose length must suit `ty`.
    pub fn new_typed_array(&self, ty: ElemType, bytes: Vec<u8>) -> Object {
        let proto = self.intr(PROTOS[type_index(ty)]);
        let len = bytes.len() / ty.size();
        let buffer = self.new_array_buffer(bytes);
        typed_object(ty, proto, buffer, 0, Some(len))
    }
    /// Detaches an ArrayBuffer, as when transferring it to another thread, and returns its
    /// contents.
    pub fn detach_buffer(&mut self, v: &Value) -> JsResult<Vec<u8>> {
        let b = this_buffer(self, v, "detach")?;
        check_detachable(self, b)?;
        Ok(b.detach())
    }
}

fn buffer_object(b: BufferData, proto: Object) -> Object {
    Object::new(Kind::ArrayBuffer(Box::new(b)), Some(proto))
}
fn typed_object(ty: ElemType, proto: Object, buffer: Object, offset: usize, length: Option<usize>) -> Object {
    Object::new(Kind::TypedArray(Box::new(ViewData { buffer, ty, offset, length })), Some(proto))
}

fn check_detachable(ctx: &mut Context, b: &BufferData) -> JsResult<()> {
    if b.immutable {
        return Err(immutable_error(ctx));
    }
    if b.is_external() {
        return Err(ctx.type_error("This ArrayBuffer cannot be detached"));
    }
    Ok(())
}
fn immutable_error(ctx: &mut Context) -> Value {
    ctx.type_error("ArrayBuffer is immutable")
}
fn detached_error(ctx: &mut Context) -> Value {
    ctx.type_error("ArrayBuffer is detached")
}
fn bounds_error(ctx: &mut Context) -> Value {
    ctx.type_error("typed array is detached or out of bounds")
}

/// CreateByteDataBlock.
fn alloc(ctx: &mut Context, n: f64) -> JsResult<Vec<u8>> {
    // Large blocks are tried first, because running out of memory otherwise aborts.
    if n > MAX_BYTES || (n > 64e6 && Vec::<u8>::new().try_reserve_exact(n as usize).is_err()) {
        return Err(ctx.range_error("Array buffer allocation failed"));
    }
    ctx.charge(n as usize);
    Ok(vec![0; n as usize])
}

// ---------------------------------------------------------------- ArrayBuffer

fn any_buffer(v: &Value) -> Option<&BufferData> {
    match v.as_object()?.kind() {
        Kind::ArrayBuffer(b) => Some(b),
        _ => None,
    }
}
fn receiver<'a>(ctx: &mut Context, v: &'a Value, shared: bool, name: &str) -> JsResult<&'a BufferData> {
    match any_buffer(v) {
        Some(b) if b.shared == shared => Ok(b),
        _ => {
            let class = if shared { "SharedArrayBuffer" } else { "ArrayBuffer" };
            Err(ctx.type_error(&format!("{class}.prototype.{name} called on incompatible receiver {v:?}")))
        }
    }
}
fn this_buffer<'a>(ctx: &mut Context, v: &'a Value, name: &str) -> JsResult<&'a BufferData> {
    receiver(ctx, v, false, name)
}
fn this_shared<'a>(ctx: &mut Context, v: &'a Value, name: &str) -> JsResult<&'a BufferData> {
    receiver(ctx, v, true, name)
}

/// Common part of both constructors: lengths, then the prototype, then the memory.
fn new_buffer(ctx: &mut Context, args: &[Value], nt: &Object, proto: I) -> JsResult<(Vec<u8>, Option<usize>, Object)> {
    let len = ctx.to_index(args.at(0))?;
    let max = match args.at(1) {
        Value::Object(o) => match ctx.get(o, "maxByteLength")? {
            Value::Undefined => None,
            v => Some(ctx.to_index(&v)?),
        },
        _ => None,
    };
    if max.is_some_and(|m| len > m) {
        return Err(ctx.range_error("Invalid array buffer max length"));
    }
    let proto = ctx.proto_from_ctor(Some(nt), proto)?;
    if max.is_some_and(|m| m > MAX_BYTES) {
        return Err(ctx.range_error("Array buffer allocation failed"));
    }
    Ok((alloc(ctx, len)?, max.map(|m| m as usize), proto))
}

fn array_buffer_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    let Some(nt) = nt else { return Err(ctx.type_error("Constructor ArrayBuffer requires 'new'")) };
    let (data, max, proto) = new_buffer(ctx, args, nt, I::ArrayBufferP)?;
    Ok(buffer_object(BufferData::new(data, max), proto).into())
}
fn shared_array_buffer_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    let Some(nt) = nt else { return Err(ctx.type_error("Constructor SharedArrayBuffer requires 'new'")) };
    let (data, max, proto) = new_buffer(ctx, args, nt, I::SharedArrayBufferP)?;
    Ok(buffer_object(BufferData::new_shared(SharedMem::new(data, max)), proto).into())
}

fn is_view(_: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let r = args.at(0).as_object().is_some_and(|o| matches!(o.kind(), Kind::TypedArray(_) | Kind::DataView(_)));
    Ok(r.into())
}
fn buffer_byte_length<const SHARED: bool>(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    Ok(receiver(ctx, this, SHARED, "byteLength")?.len().into())
}
fn buffer_max_byte_length<const SHARED: bool>(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let b = receiver(ctx, this, SHARED, "maxByteLength")?;
    if b.detached.get() {
        return Ok(Value::int(0));
    }
    Ok(b.max.unwrap_or_else(|| b.len()).into())
}
fn buffer_resizable<const SHARED: bool>(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let name = if SHARED { "growable" } else { "resizable" };
    Ok(receiver(ctx, this, SHARED, name)?.max.is_some().into())
}
fn buffer_detached(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    Ok(this_buffer(ctx, this, "detached")?.detached.get().into())
}
fn buffer_immutable(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    Ok(this_buffer(ctx, this, "immutable")?.immutable.into())
}

fn slice_bounds(ctx: &mut Context, args: &[Value], len: usize) -> JsResult<(usize, usize)> {
    let first = ctx.to_relative(args.at(0), len as f64, 0.0)?;
    let last = ctx.to_relative(args.at(1), len as f64, len as f64)?;
    Ok((first as usize, last as usize))
}

fn buffer_slice<const SHARED: bool>(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let b = receiver(ctx, this, SHARED, "slice")?;
    if b.detached.get() {
        return Err(detached_error(ctx));
    }
    let (first, last) = slice_bounds(ctx, args, b.len())?;
    let new_len = last.saturating_sub(first);
    let default = ctx.intr(if SHARED { I::SharedArrayBuffer } else { I::ArrayBuffer });
    let ctor = match this {
        Value::Object(o) => ctx.species_ctor(o, &default)?,
        _ => default,
    };
    let new = ctx.construct(&ctor, &[new_len.into()], Some(&ctor))?;
    let nb = receiver(ctx, &new, SHARED, "slice")?;
    if nb.detached.get() {
        return Err(detached_error(ctx));
    }
    if nb.immutable {
        return Err(immutable_error(ctx));
    }
    let same = match (b.shared_mem(), nb.shared_mem()) {
        (Some(x), Some(y)) => Arc::ptr_eq(x, y),
        _ => new.strict_eq(this),
    };
    if same {
        return Err(ctx.type_error("ArrayBuffer species constructor returned the same buffer"));
    }
    if nb.len() < new_len {
        return Err(ctx.type_error("Species constructor returned a too small ArrayBuffer"));
    }
    if b.detached.get() {
        return Err(detached_error(ctx));
    }
    let part = b.with(|d| {
        let end = (first + new_len).min(d.len());
        d.get(first..end).map(<[u8]>::to_vec).unwrap_or_default()
    });
    nb.with_mut(|d| {
        let n = part.len().min(d.len());
        d[..n].copy_from_slice(&part[..n]);
    });
    Ok(new)
}

fn buffer_slice_to_immutable(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let b = this_buffer(ctx, this, "sliceToImmutable")?;
    if b.detached.get() {
        return Err(detached_error(ctx));
    }
    let (first, last) = slice_bounds(ctx, args, b.len())?;
    if b.detached.get() {
        return Err(detached_error(ctx));
    }
    if b.len() < last {
        return Err(ctx.range_error("ArrayBuffer was resized below the requested range"));
    }
    let data = b.with(|d| d[first..last.max(first)].to_vec());
    let mut new = BufferData::new(data, None);
    new.immutable = true;
    Ok(buffer_object(new, ctx.intr(I::ArrayBufferP)).into())
}

fn buffer_resize(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let b = this_buffer(ctx, this, "resize")?;
    let Some(max) = b.max else { return Err(ctx.type_error("ArrayBuffer is not resizable")) };
    let n = ctx.to_index(args.at(0))?;
    if b.detached.get() {
        return Err(detached_error(ctx));
    }
    if n > max as f64 {
        return Err(ctx.range_error("ArrayBuffer length exceeds its maximum"));
    }
    b.with_vec(|d| d.resize(n as usize, 0));
    Ok(Value::Undefined)
}
fn shared_grow(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let b = this_shared(ctx, this, "grow")?;
    let Some(max) = b.max else { return Err(ctx.type_error("SharedArrayBuffer is not growable")) };
    let n = ctx.to_index(args.at(0))?;
    let ok = n <= max as f64
        && b.with_vec(|d| {
            let grows = n as usize >= d.len();
            if grows {
                d.resize(n as usize, 0);
            }
            grows
        });
    if !ok {
        return Err(ctx.range_error("SharedArrayBuffer length is out of range"));
    }
    Ok(Value::Undefined)
}

/// ArrayBufferCopyAndDetach.
fn transfer(ctx: &mut Context, this: &Value, args: &[Value], keep_max: bool, immutable: bool) -> JsResult<Value> {
    let b = this_buffer(ctx, this, "transfer")?;
    let n = match args.at(0) {
        Value::Undefined => b.len() as f64,
        v => ctx.to_index(v)?,
    };
    if b.detached.get() {
        return Err(detached_error(ctx));
    }
    check_detachable(ctx, b)?;
    let max = b.max.filter(|_| keep_max);
    if n > max.map_or(MAX_BYTES, |m| m as f64) {
        return Err(ctx.range_error("Array buffer allocation failed"));
    }
    let mut data = b.detach();
    if n as usize > data.capacity() {
        let mut bigger = match alloc(ctx, n) {
            Ok(v) => v,
            Err(e) => {
                // Failing must leave the source as it was.
                b.detached.set(false);
                b.with_vec(|d| *d = data);
                return Err(e);
            }
        };
        bigger[..data.len()].copy_from_slice(&data);
        data = bigger;
    }
    data.resize(n as usize, 0);
    let mut new = BufferData::new(data, max);
    new.immutable = immutable;
    Ok(buffer_object(new, ctx.intr(I::ArrayBufferP)).into())
}

// ---------------------------------------------------------------- typed array helpers

fn as_typed(v: &Value) -> Option<&ViewData> {
    match v.as_object()?.kind() {
        Kind::TypedArray(t) => Some(t),
        _ => None,
    }
}
fn this_typed<'a>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a ViewData> {
    match as_typed(v) {
        Some(t) => Ok(t),
        None => Err(ctx.type_error(&format!("{v:?} is not a typed array"))),
    }
}
/// ValidateTypedArray. Returns the current length too.
pub(super) fn validate<'a>(ctx: &mut Context, v: &'a Value, write: bool) -> JsResult<(&'a ViewData, usize)> {
    let t = this_typed(ctx, v)?;
    if write && t.buf().immutable {
        return Err(immutable_error(ctx));
    }
    match t.len() {
        Some(n) => Ok((t, n)),
        None => Err(bounds_error(ctx)),
    }
}

/// Conversion done by TypedArraySetElement.
fn to_element(ctx: &mut Context, ty: ElemType, v: &Value) -> JsResult<Value> {
    Ok(match v {
        _ if ty.is_bigint() => Value::BigInt(ctx.to_bigint(v)?),
        Value::Int(_) | Value::Float(_) => v.clone(),
        _ => Value::num(ctx.to_number(v)?),
    })
}
/// Element for reads that may run past a shrunk array.
fn elem(t: &ViewData, i: usize) -> Value {
    t.get(i).unwrap_or_default()
}

/// TypedArrayCreateFromConstructor.
fn create_from_ctor(ctx: &mut Context, ctor: &Object, args: &[Value], write: bool) -> JsResult<Value> {
    let new = ctx.construct(ctor, args, Some(ctor))?;
    let (_, len) = validate(ctx, &new, write)?;
    if let [n] = args
        && let Some(n) = n.as_f64()
        && (len as f64) < n
    {
        return Err(ctx.type_error("Species constructor returned a too small typed array"));
    }
    Ok(new)
}
/// TypedArraySpeciesCreate.
fn species_create(ctx: &mut Context, this: &Value, t: &ViewData, args: &[Value], write: bool) -> JsResult<Value> {
    let default = ctx.intr(CTORS[type_index(t.ty)]);
    let ctor = match this {
        Value::Object(o) => ctx.species_ctor(o, &default)?,
        _ => default,
    };
    let new = create_from_ctor(ctx, &ctor, args, write)?;
    if as_typed(&new).is_some_and(|n| n.ty.is_bigint() != t.ty.is_bigint()) {
        return Err(ctx.type_error("Species constructor returned a typed array of another content type"));
    }
    Ok(new)
}
/// `Set(target, i, v, true)` on a typed array.
fn store(ctx: &mut Context, target: &Value, i: usize, v: &Value) -> JsResult<()> {
    match target {
        Value::Object(o) => ctx.typed_store(o, Some(i), v),
        _ => Ok(()),
    }
}

/// Re-encodes elements for another type of the same content (number or BigInt).
fn convert(src: &[u8], from: ElemType, to: ElemType) -> Vec<u8> {
    let same_bits = from == to
        || (from.size() == to.size()
            && !matches!(to, ElemType::U8C | ElemType::F16 | ElemType::F32 | ElemType::F64)
            && !matches!(from, ElemType::F16 | ElemType::F32 | ElemType::F64));
    if same_bits {
        return src.to_vec();
    }
    let n = to.size();
    let mut out = Vec::with_capacity(src.len() / from.size() * n);
    for c in src.chunks_exact(from.size()) {
        out.extend_from_slice(&to.write(&from.read(c))[..n]);
    }
    out
}

// ---------------------------------------------------------------- constructors

fn abstract_ctor(ctx: &mut Context, _: &[Value], _: Option<&Object>) -> JsResult<Value> {
    Err(ctx.type_error("Abstract class TypedArray not directly constructable"))
}

/// Converts all values into the bytes of a new typed array.
fn encode_values(ctx: &mut Context, ty: ElemType, n: f64, mut next: impl FnMut(&mut Context, usize) -> JsResult<Value>) -> JsResult<Vec<u8>> {
    let size = ty.size();
    let mut data = alloc(ctx, n * size as f64)?;
    for i in 0..n as usize {
        ctx.poll()?;
        let v = next(ctx, i)?;
        let v = to_element(ctx, ty, &v)?;
        data[i * size..(i + 1) * size].copy_from_slice(&ty.write(&v)[..size]);
    }
    Ok(data)
}

fn typed_ctor<const T: usize>(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    new_typed(ctx, TYPES[T], PROTOS[T], args, nt)
}
fn new_typed(ctx: &mut Context, ty: ElemType, proto: I, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    if nt.is_none() {
        return Err(ctx.type_error(&format!("Constructor {} requires 'new'", ty.name())));
    }
    let size = ty.size();
    let Value::Object(first) = args.at(0) else {
        let n = ctx.to_index(args.at(0))?;
        let proto = ctx.proto_from_ctor(nt, proto)?;
        let data = alloc(ctx, n * size as f64)?;
        let buffer = ctx.new_array_buffer(data);
        return Ok(typed_object(ty, proto, buffer, 0, Some(n as usize)).into());
    };
    let proto = ctx.proto_from_ctor(nt, proto)?;
    let data = match first.kind() {
        Kind::ArrayBuffer(b) => {
            let (offset, length) = view_on_buffer(ctx, b, args, size)?;
            return Ok(typed_object(ty, proto, first.clone(), offset, length).into());
        }
        Kind::TypedArray(src) => {
            let Some(n) = src.len() else { return Err(bounds_error(ctx)) };
            if (n * size) as f64 > MAX_BYTES {
                return Err(ctx.range_error("Array buffer allocation failed"));
            }
            if src.ty.is_bigint() != ty.is_bigint() {
                return Err(ctx.type_error("Cannot mix BigInt and other types in typed arrays"));
            }
            src.with_bytes(|b| convert(b, src.ty, ty))
        }
        _ => match ctx.get_method(args.at(0), Sym::Iterator)? {
            Some(f) => {
                let list = collect_iterable(ctx, args.at(0), &f)?;
                encode_values(ctx, ty, list.len() as f64, |_, i| Ok(list[i].clone()))?
            }
            None => {
                let n = ctx.length_of(first)?;
                encode_values(ctx, ty, n, |ctx, i| ctx.get(first, i))?
            }
        },
    };
    let len = data.len() / size;
    let buffer = ctx.new_array_buffer(data);
    Ok(typed_object(ty, proto, buffer, 0, Some(len)).into())
}

/// IteratorToList(GetIteratorFromMethod(v, f)).
fn collect_iterable(ctx: &mut Context, v: &Value, f: &Object) -> JsResult<Vec<Value>> {
    let it = ctx.iterator_from_method(v, &Value::Object(f.clone()))?;
    let mut out = Vec::new();
    while let Some(x) = ctx.iter_step(&it)? {
        out.push(x);
    }
    Ok(out)
}

/// InitializeTypedArrayFromArrayBuffer: offset and length of the view.
fn view_on_buffer(ctx: &mut Context, b: &BufferData, args: &[Value], size: usize) -> JsResult<(usize, Option<usize>)> {
    let offset = ctx.to_index(args.at(1))?;
    if offset % size as f64 != 0.0 {
        return Err(ctx.range_error(&format!("start offset must be a multiple of {size}")));
    }
    let length = match args.at(2) {
        Value::Undefined => None,
        v => Some(ctx.to_index(v)?),
    };
    if b.detached.get() {
        return Err(detached_error(ctx));
    }
    let bytes = b.len();
    let offset_error = |ctx: &mut Context| {
        Err(ctx.range_error(&format!("Start offset {offset} is outside the bounds of the buffer")))
    };
    let length = match length {
        Some(n) => {
            if offset + n * size as f64 > bytes as f64 {
                return Err(ctx.range_error(&format!("Invalid typed array length: {n}")));
            }
            Some(n as usize)
        }
        None if b.max.is_some() => {
            if offset > bytes as f64 {
                return offset_error(ctx);
            }
            None
        }
        None => {
            if bytes % size != 0 {
                return Err(ctx.range_error(&format!("buffer length must be a multiple of {size}")));
            }
            if offset > bytes as f64 {
                return offset_error(ctx);
            }
            Some((bytes - offset as usize) / size)
        }
    };
    Ok((offset as usize, length))
}

/// `this` of the static methods.
fn this_ctor<'a>(ctx: &mut Context, this: &'a Value) -> JsResult<&'a Object> {
    match this {
        Value::Object(c) if c.is_constructor() => Ok(c),
        _ => Err(ctx.type_error(&format!("{this:?} is not a constructor"))),
    }
}
fn typed_from(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let c = this_ctor(ctx, this)?;
    let map = args.at(1);
    if !map.is_undefined() {
        callable(ctx, map)?;
    }
    // Either the iterated values or an array-like.
    let mut list = None;
    let mut like = None;
    let len = match ctx.get_method(args.at(0), Sym::Iterator)? {
        Some(f) => {
            let l = list.insert(collect_iterable(ctx, args.at(0), &f)?);
            l.len() as f64
        }
        None => {
            let o = like.insert(ctx.to_object(args.at(0))?);
            ctx.length_of(o)?
        }
    };
    let out = create_from_ctor(ctx, c, &[len.into()], true)?;
    for i in 0..len as usize {
        ctx.poll()?;
        let mut v = match (&list, &like) {
            (Some(l), _) => l[i].clone(),
            (_, Some(o)) => ctx.get(o, i)?,
            _ => Value::Undefined,
        };
        if !map.is_undefined() {
            v = ctx.call(map, args.at(2), &[v, i.into()])?;
        }
        store(ctx, &out, i, &v)?;
    }
    Ok(out)
}
fn typed_of(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let c = this_ctor(ctx, this)?;
    let out = create_from_ctor(ctx, c, &[args.len().into()], true)?;
    for (i, v) in args.iter().enumerate() {
        store(ctx, &out, i, v)?;
    }
    Ok(out)
}

// ---------------------------------------------------------------- accessors

fn typed_buffer(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    Ok(Value::Object(this_typed(ctx, this)?.buffer.clone()))
}
fn typed_byte_length(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let t = this_typed(ctx, this)?;
    Ok((t.len().unwrap_or(0) * t.ty.size()).into())
}
fn typed_byte_offset(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let t = this_typed(ctx, this)?;
    Ok(t.len().map_or(0, |_| t.offset).into())
}
fn typed_length(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    Ok(this_typed(ctx, this)?.len().unwrap_or(0).into())
}
fn typed_tag(_: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    Ok(as_typed(this).map(|t| t.ty.name()).into())
}

// ---------------------------------------------------------------- methods without callbacks

fn at(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (t, len) = validate(ctx, this, false)?;
    let n = ctx.to_integer(args.at(0))?;
    let k = if n < 0.0 { len as f64 + n } else { n };
    Ok(if k < 0.0 || k >= len as f64 { Value::Undefined } else { elem(t, k as usize) })
}

fn copy_within(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (t, len) = validate(ctx, this, true)?;
    let n = len as f64;
    let to = ctx.to_relative(args.at(0), n, 0.0)? as usize;
    let from = ctx.to_relative(args.at(1), n, 0.0)? as usize;
    let end = ctx.to_relative(args.at(2), n, n)? as usize;
    let count = end.saturating_sub(from).min(len - to);
    if count > 0 {
        let Some(now) = t.len() else { return Err(bounds_error(ctx)) };
        // The array may have shrunk while converting the arguments.
        let count = count.min(now.saturating_sub(from)).min(now.saturating_sub(to));
        let s = t.ty.size();
        if count > 0 {
            t.with_bytes_mut(|b| b.copy_within(from * s..(from + count) * s, to * s));
        }
    }
    Ok(this.clone())
}

fn fill(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (t, len) = validate(ctx, this, true)?;
    let v = to_element(ctx, t.ty, args.at(0))?;
    let n = len as f64;
    let start = ctx.to_relative(args.at(1), n, 0.0)? as usize;
    let end = ctx.to_relative(args.at(2), n, n)? as usize;
    let Some(now) = t.len() else { return Err(bounds_error(ctx)) };
    let end = end.min(now);
    if start < end {
        let s = t.ty.size();
        let e = t.ty.write(&v);
        t.with_bytes_mut(|b| {
            let part = &mut b[start * s..end * s];
            if e[..s].iter().all(|x| *x == e[0]) {
                part.fill(e[0]);
            } else {
                part.chunks_exact_mut(s).for_each(|c| c.copy_from_slice(&e[..s]));
            }
        });
    }
    Ok(this.clone())
}

fn reverse(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let (t, _) = validate(ctx, this, true)?;
    t.with_bytes_mut(|b| reverse_bytes(b, t.ty.size()));
    Ok(this.clone())
}
/// Reverses elements of `size` bytes.
fn reverse_bytes(b: &mut [u8], size: usize) {
    b.reverse();
    if size > 1 {
        b.chunks_exact_mut(size).for_each(<[u8]>::reverse);
    }
}
fn to_reversed(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let (t, _) = validate(ctx, this, false)?;
    let mut b = t.bytes();
    reverse_bytes(&mut b, t.ty.size());
    Ok(ctx.new_typed_array(t.ty, b).into())
}

/// First (or last) index in the range whose element equals `v`.
fn search(t: &ViewData, v: &Value, range: std::ops::Range<usize>, back: bool, nan: bool) -> Option<usize> {
    let find = |f: &dyn Fn(&[u8]) -> bool| {
        let s = t.ty.size();
        t.with_bytes(|b| {
            let end = range.end.min(b.len() / s);
            let start = range.start.min(end);
            let mut it = b[start * s..end * s].chunks_exact(s);
            let i = if back { it.rposition(f) } else { it.position(f) };
            i.map(|i| start + i)
        })
    };
    let float = matches!(t.ty, ElemType::F16 | ElemType::F32 | ElemType::F64);
    match v {
        Value::BigInt(_) if !t.ty.is_bigint() => None,
        Value::BigInt(_) | Value::Int(_) | Value::Float(_) => {
            if t.ty.is_bigint() != matches!(v, Value::BigInt(_)) {
                return None;
            }
            let bytes = t.ty.write(v);
            let bytes = &bytes[..t.ty.size()];
            if v.as_f64().is_some_and(f64::is_nan) {
                return if nan && float {
                    find(&|c| t.ty.read(c).as_f64().is_some_and(f64::is_nan))
                } else {
                    None
                };
            }
            if !t.ty.read(bytes).strict_eq(v) {
                // Not representable, so not present.
                return None;
            }
            if float && v.as_f64() == Some(0.0) {
                return find(&|c| t.ty.read(c).as_f64() == Some(0.0));
            }
            find(&|c| c == bytes)
        }
        _ => None,
    }
}

fn includes(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (t, len) = validate(ctx, this, false)?;
    if len == 0 {
        return Ok(Value::FALSE);
    }
    let from = ctx.to_relative(args.at(1), len as f64, 0.0)? as usize;
    // Elements lost while converting the argument read as undefined.
    let lost = args.at(0).is_undefined() && from.max(t.len().unwrap_or(0)) < len;
    Ok((lost || search(t, args.at(0), from..len, false, true).is_some()).into())
}
fn index_of(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (t, len) = validate(ctx, this, false)?;
    if len == 0 {
        return Ok(Value::int(-1));
    }
    let from = ctx.to_relative(args.at(1), len as f64, 0.0)? as usize;
    Ok(search(t, args.at(0), from..len, false, false).map_or(Value::int(-1), Value::from))
}
fn last_index_of(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (t, len) = validate(ctx, this, false)?;
    if len == 0 {
        return Ok(Value::int(-1));
    }
    let n = if args.len() > 1 { ctx.to_integer(args.at(1))? } else { len as f64 - 1.0 };
    let last = if n < 0.0 { len as f64 + n } else { n.min(len as f64 - 1.0) };
    if last < 0.0 {
        return Ok(Value::int(-1));
    }
    Ok(search(t, args.at(0), 0..last as usize + 1, true, false).map_or(Value::int(-1), Value::from))
}

fn join(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (t, len) = validate(ctx, this, false)?;
    let sep = match args.at(0) {
        Value::Undefined => JsStr::from(","),
        v => ctx.to_string(v)?,
    };
    let mut out = StrBuilder::new();
    for i in 0..len {
        if i > 0 {
            out.push(&sep);
        }
        if let Some(v) = t.get(i) {
            out.push(&ctx.to_string(&v)?);
        }
        ctx.check_string_len(out.len())?;
        ctx.poll()?;
    }
    ctx.finish_string(out)
}
fn to_locale_string(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (t, len) = validate(ctx, this, false)?;
    let mut out = StrBuilder::new();
    for i in 0..len {
        if i > 0 {
            out.push_unit(b',' as u16);
        }
        if let Some(v) = t.get(i) {
            let s = ctx.invoke(&v, "toLocaleString", &[args.at(0).clone(), args.at(1).clone()])?;
            out.push(&ctx.to_string(&s)?);
        }
        ctx.check_string_len(out.len())?;
        ctx.poll()?;
    }
    ctx.finish_string(out)
}

fn set(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let t = this_typed(ctx, this)?;
    if t.buf().immutable {
        return Err(immutable_error(ctx));
    }
    let offset = ctx.to_integer(args.at(1))?;
    if offset < 0.0 {
        return Err(ctx.range_error("offset is out of bounds"));
    }
    let Some(len) = t.len() else { return Err(bounds_error(ctx)) };
    let size = t.ty.size();
    if let Some(src) = as_typed(args.at(0)) {
        let Some(n) = src.len() else { return Err(bounds_error(ctx)) };
        if src.ty.is_bigint() != t.ty.is_bigint() {
            return Err(ctx.type_error("Cannot mix BigInt and other types in typed arrays"));
        }
        if n as f64 + offset > len as f64 {
            return Err(ctx.range_error("offset is out of bounds"));
        }
        // Copying first makes overlapping views of one buffer work.
        let data = src.with_bytes(|b| convert(b, src.ty, t.ty));
        let at = offset as usize * size;
        t.with_bytes_mut(|b| b[at..at + data.len()].copy_from_slice(&data));
        return Ok(Value::Undefined);
    }
    let src = ctx.to_object(args.at(0))?;
    let n = ctx.length_of(&src)?;
    if n + offset > len as f64 {
        return Err(ctx.range_error("offset is out of bounds"));
    }
    for i in 0..n as usize {
        ctx.poll()?;
        let v = ctx.get(&src, i)?;
        store(ctx, this, offset as usize + i, &v)?;
    }
    Ok(Value::Undefined)
}

fn slice(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (t, len) = validate(ctx, this, false)?;
    let (start, end) = slice_bounds(ctx, args, len)?;
    let count = end.saturating_sub(start);
    let out = species_create(ctx, this, t, &[count.into()], true)?;
    if count == 0 {
        return Ok(out);
    }
    let Some(now) = t.len() else { return Err(bounds_error(ctx)) };
    let end = end.min(now);
    let a = this_typed(ctx, &out)?;
    if a.ty != t.ty {
        for (n, k) in (start..end).enumerate() {
            store(ctx, &out, n, &elem(t, k))?;
        }
        return Ok(out);
    }
    let s = t.ty.size();
    let n = end.saturating_sub(start) * s;
    if a.buffer == t.buffer {
        // The spec copies single bytes forward, which shows when the ranges overlap.
        let (from, to) = (t.offset + start * s, a.offset);
        a.buf().with_mut(|b| {
            for i in 0..n {
                if from + i < b.len() && to + i < b.len() {
                    b[to + i] = b[from + i];
                }
            }
        });
    } else if n > 0 {
        let part = t.with_bytes(|b| b[start * s..start * s + n].to_vec());
        a.with_bytes_mut(|b| {
            let n = n.min(b.len());
            b[..n].copy_from_slice(&part[..n]);
        });
    }
    Ok(out)
}

fn subarray(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let t = this_typed(ctx, this)?;
    let len = t.len().unwrap_or(0) as f64;
    let begin = ctx.to_relative(args.at(0), len, 0.0)?;
    let tracks = t.length.is_none() && args.at(1).is_undefined();
    let end = ctx.to_relative(args.at(1), len, len)?;
    let offset = t.offset as f64 + begin * t.ty.size() as f64;
    let mut a = vec![Value::Object(t.buffer.clone()), offset.into()];
    if !tracks {
        a.push((end - begin).max(0.0).into());
    }
    species_create(ctx, this, t, &a, false)
}

fn with(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (t, len) = validate(ctx, this, false)?;
    let n = ctx.to_integer(args.at(0))?;
    let i = if n < 0.0 { len as f64 + n } else { n };
    let v = to_element(ctx, t.ty, args.at(1))?;
    if i < 0.0 || i >= t.len().unwrap_or(0) as f64 {
        return Err(ctx.range_error("Invalid typed array index"));
    }
    let mut b = t.bytes();
    let s = t.ty.size();
    if b.len() < len * s && t.ty.is_bigint() {
        // Elements lost while converting read as undefined.
        return Err(ctx.type_error("Cannot convert undefined to a BigInt"));
    }
    b.truncate(len * s);
    let gap = t.ty.write(&Value::float(f64::NAN));
    while b.len() < len * s {
        b.extend_from_slice(&gap[..s]);
    }
    let at = i as usize * s;
    if at < b.len() {
        b[at..at + s].copy_from_slice(&t.ty.write(&v)[..s]);
    }
    Ok(ctx.new_typed_array(t.ty, b).into())
}

fn make_iter(ctx: &mut Context, this: &Value, kind: IterKind) -> JsResult<Value> {
    validate(ctx, this, false)?;
    Ok(this.as_object().map(|o| ctx.new_array_iter(o, kind)).into())
}
fn keys(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    make_iter(ctx, this, IterKind::Keys)
}
fn values(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    make_iter(ctx, this, IterKind::Values)
}
fn entries(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    make_iter(ctx, this, IterKind::Entries)
}

// ---------------------------------------------------------------- methods with callbacks

/// Validates, then calls `args[0](element, index, this)` in order until `f(index, element,
/// result)` returns Some.
fn each<R>(
    ctx: &mut Context,
    this: &Value,
    args: &[Value],
    back: bool,
    mut f: impl FnMut(usize, Value, Value) -> Option<R>,
) -> JsResult<Option<R>> {
    let (t, len) = validate(ctx, this, false)?;
    callable(ctx, args.at(0))?;
    for n in 0..len {
        let i = if back { len - 1 - n } else { n };
        let v = elem(t, i);
        let r = ctx.call(args.at(0), args.at(1), &[v.clone(), i.into(), this.clone()])?;
        if let Some(r) = f(i, v, r) {
            return Ok(Some(r));
        }
    }
    Ok(None)
}
fn every(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let r = each(ctx, this, args, false, |_, _, r| (!r.truthy()).then_some(()))?;
    Ok(r.is_none().into())
}
fn some(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let r = each(ctx, this, args, false, |_, _, r| r.truthy().then_some(()))?;
    Ok(r.is_some().into())
}
fn for_each(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    each(ctx, this, args, false, |_, _, _| None::<()>)?;
    Ok(Value::Undefined)
}
fn find<const BACK: bool>(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let r = each(ctx, this, args, BACK, |_, v, r| r.truthy().then_some(v))?;
    Ok(r.unwrap_or_default())
}
fn find_index<const BACK: bool>(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let r = each(ctx, this, args, BACK, |i, _, r| r.truthy().then_some(i))?;
    Ok(r.map_or(Value::int(-1), Value::from))
}
fn filter(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let mut kept = Vec::new();
    each(ctx, this, args, false, |_, v, r| {
        if r.truthy() {
            kept.push(v);
        }
        None::<()>
    })?;
    let t = this_typed(ctx, this)?;
    let out = species_create(ctx, this, t, &[kept.len().into()], true)?;
    for (i, v) in kept.iter().enumerate() {
        store(ctx, &out, i, v)?;
    }
    Ok(out)
}
fn map(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (t, len) = validate(ctx, this, false)?;
    callable(ctx, args.at(0))?;
    let out = species_create(ctx, this, t, &[len.into()], true)?;
    for i in 0..len {
        let v = ctx.call(args.at(0), args.at(1), &[elem(t, i), i.into(), this.clone()])?;
        store(ctx, &out, i, &v)?;
    }
    Ok(out)
}
fn reduce<const BACK: bool>(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let (t, len) = validate(ctx, this, false)?;
    callable(ctx, args.at(0))?;
    let mut order = (0..len).map(|n| if BACK { len - 1 - n } else { n });
    let mut acc = match args.get(1) {
        Some(v) => v.clone(),
        None => match order.next() {
            Some(i) => elem(t, i),
            None => return Err(ctx.type_error("Reduce of empty array with no initial value")),
        },
    };
    for i in order {
        acc = ctx.call(args.at(0), &Value::Undefined, &[acc, elem(t, i), i.into(), this.clone()])?;
    }
    Ok(acc)
}

/// Sorts encoded elements by value: -0 before 0, NaN last.
fn sort_bytes(b: &mut [u8], ty: ElemType) {
    let s = ty.size();
    fn run<T: Copy>(
        b: &mut [u8],
        s: usize,
        read: impl Fn(&[u8]) -> T,
        cmp: impl Fn(&T, &T) -> Ordering,
        write: impl Fn(T) -> [u8; 8],
    ) {
        let mut v: Vec<T> = b.chunks_exact(s).map(read).collect();
        v.sort_unstable_by(cmp);
        b.chunks_exact_mut(s).zip(v).for_each(|(c, x)| c.copy_from_slice(&write(x)[..s]));
    }
    let wide = |c: &[u8]| {
        let mut a = [0u8; 8];
        a[..s].copy_from_slice(c);
        u64::from_le_bytes(a)
    };
    match ty {
        ElemType::U8 | ElemType::U8C => b.sort_unstable(),
        ElemType::I8 => b.sort_unstable_by_key(|&c| c as i8),
        ElemType::F16 | ElemType::F32 | ElemType::F64 => run(
            b,
            s,
            |c| {
                let f = ty.read(c).as_f64().unwrap_or(0.0);
                if f.is_nan() { f64::NAN } else { f }
            },
            f64::total_cmp,
            |f| ty.write(&Value::float(f)),
        ),
        ElemType::I16 | ElemType::I32 | ElemType::I64 => {
            let shift = 64 - 8 * s as u32;
            run(b, s, |c| ((wide(c) << shift) as i64) >> shift, i64::cmp, i64::to_le_bytes);
        }
        _ => run(b, s, wide, u64::cmp, u64::to_le_bytes),
    }
}

/// Elements in sorted order, encoded.
fn sorted(ctx: &mut Context, t: &ViewData, len: usize, cmp: &Value) -> JsResult<Vec<u8>> {
    if cmp.is_undefined() {
        let mut b = t.bytes();
        sort_bytes(&mut b, t.ty);
        return Ok(b);
    }
    let mut v = (0..len).map(|i| elem(t, i)).collect::<Vec<_>>();
    merge_sort(ctx, &mut v, cmp)?;
    let s = t.ty.size();
    let mut b = Vec::with_capacity(len * s);
    v.iter().for_each(|x| b.extend_from_slice(&t.ty.write(x)[..s]));
    Ok(b)
}
fn sort(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    if !args.at(0).is_undefined() {
        callable(ctx, args.at(0))?;
    }
    let (t, len) = validate(ctx, this, true)?;
    let b = sorted(ctx, t, len, args.at(0))?;
    // The comparator may have resized the array.
    t.with_bytes_mut(|d| {
        let n = d.len().min(b.len());
        d[..n].copy_from_slice(&b[..n]);
    });
    Ok(this.clone())
}
fn to_sorted(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    if !args.at(0).is_undefined() {
        callable(ctx, args.at(0))?;
    }
    let (t, len) = validate(ctx, this, false)?;
    let b = sorted(ctx, t, len, args.at(0))?;
    Ok(ctx.new_typed_array(t.ty, b).into())
}

// ---------------------------------------------------------------- Uint8Array base64 and hex

/// ValidateUint8Array.
fn this_u8<'a>(ctx: &mut Context, this: &'a Value, write: bool) -> JsResult<&'a ViewData> {
    let t = this_typed(ctx, this)?;
    if t.ty != ElemType::U8 {
        return Err(ctx.type_error("this is not a Uint8Array"));
    }
    if write && t.buf().immutable {
        return Err(immutable_error(ctx));
    }
    Ok(t)
}
fn string_arg<'a>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a JsStr> {
    match v {
        Value::String(s) => Ok(s),
        _ => Err(ctx.type_error("expected a string")),
    }
}
/// GetOptionsObject; None for undefined.
fn options<'a>(ctx: &mut Context, v: &'a Value) -> JsResult<Option<&'a Object>> {
    match v {
        Value::Undefined => Ok(None),
        Value::Object(o) => Ok(Some(o)),
        _ => Err(ctx.type_error("options must be an object")),
    }
}
/// Reads an option that must be one of `names`, the first being the default.
fn choice(ctx: &mut Context, o: Option<&Object>, key: &str, names: &[&str]) -> JsResult<usize> {
    let Some(o) = o else { return Ok(0) };
    match ctx.get(o, key)? {
        Value::Undefined => return Ok(0),
        Value::String(s) => {
            if let Some(i) = names.iter().position(|n| s.eq_str(n)) {
                return Ok(i);
            }
        }
        _ => {}
    }
    Err(ctx.type_error(&format!("invalid value for option '{key}'")))
}
fn url_alphabet(ctx: &mut Context, o: Option<&Object>) -> JsResult<bool> {
    Ok(choice(ctx, o, "alphabet", &["base64", "base64url"])? == 1)
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn to_base64(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let t = this_u8(ctx, this, false)?;
    let o = options(ctx, args.at(0))?;
    let url = url_alphabet(ctx, o)?;
    let omit = match o {
        Some(o) => ctx.get(o, "omitPadding")?.truthy(),
        None => false,
    };
    validate(ctx, this, false)?;
    let mut abc = *BASE64;
    if url {
        abc[62] = b'-';
        abc[63] = b'_';
    }
    ctx.check_string_len(t.with_bytes(<[u8]>::len).div_ceil(3) * 4)?;
    let out = t.with_bytes(|b| {
        let mut out = Vec::with_capacity(b.len().div_ceil(3) * 4);
        for c in b.chunks(3) {
            let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            let digit = |i: u32| abc[(n >> (18 - 6 * i)) as usize & 63];
            for i in 0..4 {
                if i as usize <= c.len() {
                    out.push(digit(i));
                } else if !omit {
                    out.push(b'=');
                }
            }
        }
        out
    });
    Ok(JsStr::from_latin1(out).into())
}
fn to_hex(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let t = this_u8(ctx, this, false)?;
    validate(ctx, this, false)?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let out = t.with_bytes(|b| -> Vec<u8> {
        b.iter().flat_map(|x| [HEX[(x >> 4) as usize], HEX[(x & 15) as usize]]).collect()
    });
    Ok(JsStr::from_latin1(out).into())
}

#[derive(Clone, Copy, PartialEq)]
enum LastChunk {
    Loose,
    Strict,
    StopBeforePartial,
}
/// What was decoded before the end or an error.
struct Decoded {
    read: usize,
    bytes: Vec<u8>,
    error: Option<&'static str>,
}

/// FromBase64.
fn decode_base64(s: &JsStr, url: bool, last: LastChunk, max: usize) -> Decoded {
    let mut out = Decoded { read: 0, bytes: Vec::new(), error: None };
    if max == 0 {
        return out;
    }
    let units = s.units();
    let len = units.len();
    let skip = |mut i: usize| {
        while i < len && matches!(units[i], 9 | 10 | 12 | 13 | 32) {
            i += 1;
        }
        i
    };
    // The current chunk: accumulated bits and number of digits.
    let (mut bits, mut digits) = (0u32, 0);
    /// Decodes an incomplete last chunk; false if unused bits are set in strict mode.
    fn finish(bytes: &mut Vec<u8>, bits: u32, digits: u32, strict: bool) -> bool {
        let n = bits << (6 * (4 - digits));
        let keep = digits as usize - 1;
        if strict && n & (0xFF_FFFF >> (8 * keep)) != 0 {
            return false;
        }
        bytes.extend_from_slice(&n.to_be_bytes()[1..1 + keep]);
        true
    }
    let mut i = 0;
    loop {
        i = skip(i);
        if i == len {
            if digits > 0 {
                if last == LastChunk::StopBeforePartial {
                    return out;
                }
                if last == LastChunk::Strict || digits == 1 {
                    out.error = Some("incomplete base64 chunk");
                    return out;
                }
                finish(&mut out.bytes, bits, digits, false);
            }
            out.read = len;
            return out;
        }
        let c = units[i];
        i += 1;
        if c == b'=' as u16 {
            if digits < 2 {
                out.error = Some("unexpected padding in base64 string");
                return out;
            }
            i = skip(i);
            if digits == 2 {
                if i == len {
                    if last != LastChunk::StopBeforePartial {
                        out.error = Some("incomplete padding in base64 string");
                    }
                    return out;
                }
                if units[i] == b'=' as u16 {
                    i = skip(i + 1);
                }
            }
            if i < len {
                out.error = Some("unexpected character after base64 padding");
            } else if !finish(&mut out.bytes, bits, digits, last == LastChunk::Strict) {
                out.error = Some("extra bits in base64 string");
            } else {
                out.read = len;
            }
            return out;
        }
        let v = match u8::try_from(c).unwrap_or(0) {
            c @ b'A'..=b'Z' => c - b'A',
            c @ b'a'..=b'z' => c - b'a' + 26,
            c @ b'0'..=b'9' => c - b'0' + 52,
            b'+' if !url => 62,
            b'/' if !url => 63,
            b'-' if url => 62,
            b'_' if url => 63,
            _ => {
                out.error = Some("invalid character in base64 string");
                return out;
            }
        };
        let room = max - out.bytes.len();
        if (room == 1 && digits == 2) || (room == 2 && digits == 3) {
            return out;
        }
        bits = bits << 6 | v as u32;
        digits += 1;
        if digits == 4 {
            out.bytes.extend_from_slice(&bits.to_be_bytes()[1..]);
            (bits, digits) = (0, 0);
            out.read = i;
            if out.bytes.len() == max {
                return out;
            }
        }
    }
}
/// FromHex.
fn decode_hex(s: &JsStr, max: usize) -> Decoded {
    let mut out = Decoded { read: 0, bytes: Vec::new(), error: None };
    if s.len() % 2 != 0 {
        out.error = Some("hex string must have an even length");
        return out;
    }
    let digit = |c: u16| char::from_u32(c as u32).and_then(|c| c.to_digit(16));
    while out.read < s.len() && out.bytes.len() < max {
        let (Some(a), Some(b)) = (digit(s.at(out.read)), digit(s.at(out.read + 1))) else {
            out.error = Some("invalid character in hex string");
            return out;
        };
        out.bytes.push((a * 16 + b) as u8);
        out.read += 2;
    }
    out
}

fn base64_args(ctx: &mut Context, args: &[Value]) -> JsResult<(bool, LastChunk)> {
    let o = options(ctx, args.at(1))?;
    let url = url_alphabet(ctx, o)?;
    let names = ["loose", "strict", "stop-before-partial"];
    let last = match choice(ctx, o, "lastChunkHandling", &names)? {
        0 => LastChunk::Loose,
        1 => LastChunk::Strict,
        _ => LastChunk::StopBeforePartial,
    };
    Ok((url, last))
}
fn new_u8(ctx: &mut Context, d: Decoded) -> JsResult<Value> {
    match d.error {
        Some(e) => Err(ctx.syntax_error(e)),
        None => Ok(ctx.new_typed_array(ElemType::U8, d.bytes).into()),
    }
}
/// Writes what was decoded, even before an error.
fn write_u8(ctx: &mut Context, t: &ViewData, d: Decoded) -> JsResult<Value> {
    t.with_bytes_mut(|b| b[..d.bytes.len()].copy_from_slice(&d.bytes));
    if let Some(e) = d.error {
        return Err(ctx.syntax_error(e));
    }
    let r = ctx.new_object();
    ctx.def(&r, "read", d.read, ALL);
    ctx.def(&r, "written", d.bytes.len(), ALL);
    Ok(r.into())
}
fn from_base64(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let s = string_arg(ctx, args.at(0))?;
    let (url, last) = base64_args(ctx, args)?;
    new_u8(ctx, decode_base64(s, url, last, usize::MAX))
}
fn from_hex(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let s = string_arg(ctx, args.at(0))?;
    new_u8(ctx, decode_hex(s, usize::MAX))
}
fn set_from_base64(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let t = this_u8(ctx, this, true)?;
    let s = string_arg(ctx, args.at(0))?;
    let (url, last) = base64_args(ctx, args)?;
    let (_, len) = validate(ctx, this, true)?;
    write_u8(ctx, t, decode_base64(s, url, last, len))
}
fn set_from_hex(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let t = this_u8(ctx, this, true)?;
    let s = string_arg(ctx, args.at(0))?;
    let (_, len) = validate(ctx, this, true)?;
    write_u8(ctx, t, decode_hex(s, len))
}

// ---------------------------------------------------------------- DataView

fn data_view_ctor(ctx: &mut Context, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    if nt.is_none() {
        return Err(ctx.type_error("Constructor DataView requires 'new'"));
    }
    let (Value::Object(buffer), Some(b)) = (args.at(0), any_buffer(args.at(0))) else {
        return Err(ctx.type_error("First argument to DataView constructor must be an ArrayBuffer"));
    };
    let offset = ctx.to_index(args.at(1))?;
    if b.detached.get() {
        return Err(detached_error(ctx));
    }
    let offset_error = |ctx: &mut Context| {
        Err(ctx.range_error(&format!("Start offset {offset} is outside the bounds of the buffer")))
    };
    let length_error = |ctx: &mut Context, n: f64| Err(ctx.range_error(&format!("Invalid DataView length {n}")));
    let bytes = b.len() as f64;
    if offset > bytes {
        return offset_error(ctx);
    }
    let given = match args.at(2) {
        Value::Undefined => None,
        v => Some(ctx.to_index(v)?),
    };
    if let Some(n) = given
        && offset + n > bytes
    {
        return length_error(ctx, n);
    }
    let length = given.or_else(|| b.max.is_none().then_some(bytes - offset));
    let proto = ctx.proto_from_ctor(nt, I::DataViewP)?;
    // Getting the prototype may have changed the buffer.
    if b.detached.get() {
        return Err(detached_error(ctx));
    }
    let bytes = b.len() as f64;
    if offset > bytes {
        return offset_error(ctx);
    }
    if let Some(n) = given
        && offset + n > bytes
    {
        return length_error(ctx, n);
    }
    let v = ViewData {
        buffer: buffer.clone(),
        ty: ElemType::U8,
        offset: offset as usize,
        length: length.map(|n| n as usize),
    };
    Ok(Object::new(Kind::DataView(Box::new(v)), Some(proto)).into())
}

fn this_view<'a>(ctx: &mut Context, this: &'a Value) -> JsResult<&'a ViewData> {
    if let Value::Object(o) = this
        && let Kind::DataView(v) = o.kind()
    {
        return Ok(v);
    }
    Err(ctx.type_error(&format!("{this:?} is not a DataView")))
}
fn view_len(ctx: &mut Context, v: &ViewData) -> JsResult<usize> {
    match v.len() {
        Some(n) => Ok(n),
        None => Err(ctx.type_error("DataView is detached or out of bounds")),
    }
}
fn view_buffer(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    Ok(Value::Object(this_view(ctx, this)?.buffer.clone()))
}
fn view_byte_length(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let v = this_view(ctx, this)?;
    Ok(v.len().unwrap_or(0).into())
}
fn view_byte_offset(ctx: &mut Context, this: &Value, _: &[Value]) -> JsResult<Value> {
    let v = this_view(ctx, this)?;
    Ok(v.len().map_or(0, |_| v.offset).into())
}
/// Checks an access of `size` bytes and returns its start within the view.
fn view_access(ctx: &mut Context, v: &ViewData, at: f64, size: usize) -> JsResult<usize> {
    let len = view_len(ctx, v)?;
    if at + size as f64 > len as f64 {
        return Err(ctx.range_error("Offset is outside the bounds of the DataView"));
    }
    Ok(at as usize)
}
fn view_get<const T: usize>(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let ty = TYPES[T];
    let size = ty.size();
    let v = this_view(ctx, this)?;
    let at = ctx.to_index(args.at(0))?;
    let little = args.at(1).truthy();
    let at = view_access(ctx, v, at, size)?;
    let mut raw = [0u8; 8];
    v.with_bytes(|b| raw[..size].copy_from_slice(&b[at..at + size]));
    if !little {
        raw[..size].reverse();
    }
    Ok(ty.read(&raw))
}
fn view_set<const T: usize>(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let ty = TYPES[T];
    let size = ty.size();
    let v = this_view(ctx, this)?;
    if v.buf().immutable {
        return Err(immutable_error(ctx));
    }
    let at = ctx.to_index(args.at(0))?;
    let x = to_element(ctx, ty, args.at(1))?;
    let little = args.at(2).truthy();
    let at = view_access(ctx, v, at, size)?;
    let mut raw = ty.write(&x);
    if !little {
        raw[..size].reverse();
    }
    v.with_bytes_mut(|b| b[at..at + size].copy_from_slice(&raw[..size]));
    Ok(Value::Undefined)
}

// ---------------------------------------------------------------- setup

fn init_typed<const T: usize>(ctx: &mut Context, parent: &Object) {
    let ty = TYPES[T];
    let (ctor, p) = ctx.new_class(ty.name(), 3, typed_ctor::<T>, I::TypedArrayP, Some(PROTOS[T]));
    ctx.realm.set_intr(CTORS[T], &ctor);
    ctor.set_raw_proto(Some(parent.clone()));
    ctx.def(&ctor, "BYTES_PER_ELEMENT", ty.size(), 0);
    ctx.def(&p, "BYTES_PER_ELEMENT", ty.size(), 0);
    if ty == ElemType::U8 {
        ctx.methods(&ctor, &[("fromBase64", 1, from_base64), ("fromHex", 1, from_hex)]);
        ctx.methods(
            &p,
            &[
                ("toBase64", 0, to_base64),
                ("toHex", 0, to_hex),
                ("setFromBase64", 1, set_from_base64),
                ("setFromHex", 1, set_from_hex),
            ],
        );
    }
}

fn init_view<const T: usize>(ctx: &mut Context, p: &Object) {
    let name = TYPES[T].name().trim_end_matches("Array");
    ctx.method(p, format!("get{name}").as_str(), 1, view_get::<T>);
    ctx.method(p, format!("set{name}").as_str(), 2, view_set::<T>);
}

pub(crate) fn init(ctx: &mut Context) {
    let (ctor, p) = ctx.new_class("ArrayBuffer", 1, array_buffer_ctor, I::ObjectP, Some(I::ArrayBufferP));
    ctx.realm.set_intr(I::ArrayBuffer, &ctor);
    ctx.getter(&ctor, Sym::Species, species);
    ctx.method(&ctor, "isView", 1, is_view);
    ctx.getter(&p, "byteLength", buffer_byte_length::<false>);
    ctx.getter(&p, "maxByteLength", buffer_max_byte_length::<false>);
    ctx.getter(&p, "resizable", buffer_resizable::<false>);
    ctx.getter(&p, "detached", buffer_detached);
    ctx.getter(&p, "immutable", buffer_immutable);
    ctx.methods(
        &p,
        &[
            ("slice", 2, buffer_slice::<false>),
            ("sliceToImmutable", 2, buffer_slice_to_immutable),
            ("resize", 1, buffer_resize),
            ("transfer", 0, |ctx, this, args| transfer(ctx, this, args, true, false)),
            ("transferToFixedLength", 0, |ctx, this, args| transfer(ctx, this, args, false, false)),
            ("transferToImmutable", 0, |ctx, this, args| transfer(ctx, this, args, false, true)),
        ],
    );
    ctx.def(&p, Sym::ToStringTag, "ArrayBuffer", CONFIG);

    let (ctor, p) =
        ctx.new_class("SharedArrayBuffer", 1, shared_array_buffer_ctor, I::ObjectP, Some(I::SharedArrayBufferP));
    ctx.realm.set_intr(I::SharedArrayBuffer, &ctor);
    ctx.getter(&ctor, Sym::Species, species);
    ctx.getter(&p, "byteLength", buffer_byte_length::<true>);
    ctx.getter(&p, "maxByteLength", buffer_max_byte_length::<true>);
    ctx.getter(&p, "growable", buffer_resizable::<true>);
    ctx.methods(&p, &[("slice", 2, buffer_slice::<true>), ("grow", 1, shared_grow)]);
    ctx.def(&p, Sym::ToStringTag, "SharedArrayBuffer", CONFIG);

    let p = Object::new(Kind::Ordinary, Some(ctx.intr(I::ObjectP)));
    let ctor = ctx.new_ctor("TypedArray", 0, abstract_ctor);
    ctx.link_class(&ctor, &p);
    ctx.realm.set_intr(I::TypedArray, &ctor);
    ctx.realm.set_intr(I::TypedArrayP, &p);
    ctx.getter(&ctor, Sym::Species, species);
    ctx.methods(&ctor, &[("from", 1, typed_from), ("of", 0, typed_of)]);
    ctx.getter(&p, "buffer", typed_buffer);
    ctx.getter(&p, "byteLength", typed_byte_length);
    ctx.getter(&p, "byteOffset", typed_byte_offset);
    ctx.getter(&p, K::length, typed_length);
    ctx.getter(&p, Sym::ToStringTag, typed_tag);
    ctx.methods(
        &p,
        &[
            ("at", 1, at),
            ("copyWithin", 2, copy_within),
            ("entries", 0, entries),
            ("every", 1, every),
            ("fill", 1, fill),
            ("filter", 1, filter),
            ("find", 1, find::<false>),
            ("findIndex", 1, find_index::<false>),
            ("findLast", 1, find::<true>),
            ("findLastIndex", 1, find_index::<true>),
            ("forEach", 1, for_each),
            ("includes", 1, includes),
            ("indexOf", 1, index_of),
            ("join", 1, join),
            ("keys", 0, keys),
            ("lastIndexOf", 1, last_index_of),
            ("map", 1, map),
            ("reduce", 1, reduce::<false>),
            ("reduceRight", 1, reduce::<true>),
            ("reverse", 0, reverse),
            ("set", 1, set),
            ("slice", 2, slice),
            ("some", 1, some),
            ("sort", 1, sort),
            ("subarray", 2, subarray),
            ("toLocaleString", 0, to_locale_string),
            ("toReversed", 0, to_reversed),
            ("toSorted", 1, to_sorted),
            ("with", 2, with),
        ],
    );
    let f = ctx.method(&p, "values", 0, values);
    ctx.def(&p, Sym::Iterator, f, HIDDEN);
    // The same function object as Array.prototype.toString.
    let key = K::toString.to_key(ctx);
    if let Some(Prop { slot: Slot::Value(f), .. }) =
        ctx.realm.try_intr(I::ArrayP).and_then(|a| a.raw_get(&key))
    {
        ctx.def(&p, K::toString, f, HIDDEN);
    }

    init_typed::<0>(ctx, &ctor);
    init_typed::<1>(ctx, &ctor);
    init_typed::<2>(ctx, &ctor);
    init_typed::<3>(ctx, &ctor);
    init_typed::<4>(ctx, &ctor);
    init_typed::<5>(ctx, &ctor);
    init_typed::<6>(ctx, &ctor);
    init_typed::<7>(ctx, &ctor);
    init_typed::<8>(ctx, &ctor);
    init_typed::<9>(ctx, &ctor);
    init_typed::<10>(ctx, &ctor);
    init_typed::<11>(ctx, &ctor);

    let (_, p) = ctx.new_class("DataView", 1, data_view_ctor, I::ObjectP, Some(I::DataViewP));
    ctx.getter(&p, "buffer", view_buffer);
    ctx.getter(&p, "byteLength", view_byte_length);
    ctx.getter(&p, "byteOffset", view_byte_offset);
    ctx.def(&p, Sym::ToStringTag, "DataView", CONFIG);
    // All types but Uint8Clamped.
    init_view::<0>(ctx, &p);
    init_view::<1>(ctx, &p);
    init_view::<3>(ctx, &p);
    init_view::<4>(ctx, &p);
    init_view::<5>(ctx, &p);
    init_view::<6>(ctx, &p);
    init_view::<7>(ctx, &p);
    init_view::<8>(ctx, &p);
    init_view::<9>(ctx, &p);
    init_view::<10>(ctx, &p);
    init_view::<11>(ctx, &p);
}
