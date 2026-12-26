//! Array buffers and typed element access.

use crate::object::{Kind, Object};
use crate::value::Value;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

/// Memory of a SharedArrayBuffer, usable from other threads. Every access takes the lock, so
/// all of them are sequentially consistent.
pub struct SharedMem {
    data: Mutex<Vec<u8>>,
    max: Option<usize>,
}

impl SharedMem {
    pub fn new(data: Vec<u8>, max: Option<usize>) -> Arc<SharedMem> {
        Arc::new(SharedMem { data: Mutex::new(data), max })
    }
    pub fn with<R>(&self, f: impl FnOnce(&mut Vec<u8>) -> R) -> R {
        f(&mut self.data.lock().unwrap_or_else(PoisonError::into_inner))
    }
    /// `maxByteLength` of a growable buffer.
    pub fn max(&self) -> Option<usize> {
        self.max
    }
}

/// Memory that somebody else owns, such as a WebAssembly memory. Its length must not change
/// while a buffer shows it.
pub trait ExternalMem {
    fn with(&self, f: &mut dyn FnMut(&mut [u8]));
}

enum Mem {
    Local(RefCell<Vec<u8>>),
    Shared(Arc<SharedMem>),
    /// None once detached.
    External(RefCell<Option<Rc<dyn ExternalMem>>>),
}

pub struct BufferData {
    mem: Mem,
    /// `maxByteLength` of a resizable (or growable shared) buffer.
    pub max: Option<usize>,
    pub detached: Cell<bool>,
    /// Set once at creation by `transferToImmutable` and `sliceToImmutable`.
    pub immutable: bool,
    pub shared: bool,
}

impl BufferData {
    pub fn new(data: Vec<u8>, max: Option<usize>) -> BufferData {
        BufferData {
            mem: Mem::Local(RefCell::new(data)),
            max,
            detached: Cell::new(false),
            immutable: false,
            shared: false,
        }
    }
    pub fn new_shared(mem: Arc<SharedMem>) -> BufferData {
        let max = mem.max;
        BufferData {
            mem: Mem::Shared(mem),
            max,
            detached: Cell::new(false),
            immutable: false,
            shared: true,
        }
    }
    pub fn new_external(mem: Rc<dyn ExternalMem>) -> BufferData {
        BufferData { mem: Mem::External(RefCell::new(Some(mem))), ..BufferData::new(Vec::new(), None) }
    }
    pub fn shared_mem(&self) -> Option<&Arc<SharedMem>> {
        match &self.mem {
            Mem::Shared(m) => Some(m),
            _ => None,
        }
    }
    /// Only the owner may detach external memory.
    pub fn is_external(&self) -> bool {
        matches!(self.mem, Mem::External(_))
    }
    /// Runs `f` on the bytes, which are empty once detached. `f` must not touch other buffers.
    #[inline]
    pub fn with<R>(&self, f: impl FnOnce(&[u8]) -> R) -> R {
        match &self.mem {
            Mem::Local(d) => f(&d.borrow()),
            Mem::Shared(m) => m.with(|d| f(d)),
            Mem::External(m) => with_external(m, |d| f(d)),
        }
    }
    #[inline]
    pub fn with_mut<R>(&self, f: impl FnOnce(&mut [u8]) -> R) -> R {
        match &self.mem {
            Mem::Local(d) => f(&mut d.borrow_mut()),
            Mem::Shared(m) => m.with(|d| f(d)),
            Mem::External(m) => with_external(m, f),
        }
    }
    /// For changing the length. External memory looks empty here.
    pub(crate) fn with_vec<R>(&self, f: impl FnOnce(&mut Vec<u8>) -> R) -> R {
        match &self.mem {
            Mem::Local(d) => f(&mut d.borrow_mut()),
            Mem::Shared(m) => m.with(f),
            Mem::External(_) => f(&mut Vec::new()),
        }
    }
    #[inline]
    pub fn len(&self) -> usize {
        self.with(<[u8]>::len)
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Takes the contents out and marks the buffer detached.
    pub fn detach(&self) -> Vec<u8> {
        self.detached.set(true);
        if let Mem::External(m) = &self.mem {
            m.take();
        }
        self.with_vec(std::mem::take)
    }
}
#[cold]
fn with_external<R>(m: &RefCell<Option<Rc<dyn ExternalMem>>>, f: impl FnOnce(&mut [u8]) -> R) -> R {
    let (mut f, mut out) = (Some(f), None);
    let mut once = |d: &mut [u8]| out = f.take().map(|f| f(d));
    match &*m.borrow() {
        Some(m) => m.with(&mut once),
        None => once(&mut []),
    }
    out.expect("external memory calls back once")
}

/// Memory behind a SharedArrayBuffer object.
pub fn shared_mem(o: &Object) -> Option<Arc<SharedMem>> {
    match o.kind() {
        Kind::ArrayBuffer(b) => b.shared_mem().cloned(),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ElemType {
    I8,
    U8,
    U8C,
    I16,
    U16,
    I32,
    U32,
    F16,
    F32,
    F64,
    I64,
    U64,
}

impl ElemType {
    pub fn size(self) -> usize {
        match self {
            ElemType::I8 | ElemType::U8 | ElemType::U8C => 1,
            ElemType::I16 | ElemType::U16 | ElemType::F16 => 2,
            ElemType::I32 | ElemType::U32 | ElemType::F32 => 4,
            _ => 8,
        }
    }
    pub fn is_bigint(self) -> bool {
        matches!(self, ElemType::I64 | ElemType::U64)
    }
    pub const ALL: [ElemType; 12] = {
        use ElemType::*;
        [I8, U8, U8C, I16, U16, I32, U32, F16, F32, F64, I64, U64]
    };
    /// Constructor name.
    pub fn name(self) -> &'static str {
        match self {
            ElemType::I8 => "Int8Array",
            ElemType::U8 => "Uint8Array",
            ElemType::U8C => "Uint8ClampedArray",
            ElemType::I16 => "Int16Array",
            ElemType::U16 => "Uint16Array",
            ElemType::I32 => "Int32Array",
            ElemType::U32 => "Uint32Array",
            ElemType::F16 => "Float16Array",
            ElemType::F32 => "Float32Array",
            ElemType::F64 => "Float64Array",
            ElemType::I64 => "BigInt64Array",
            ElemType::U64 => "BigUint64Array",
        }
    }

    /// Decodes `size()` little-endian bytes.
    pub fn read(self, b: &[u8]) -> Value {
        macro_rules! n {
            ($t:ty, $n:literal) => {{
                let mut a = [0u8; $n];
                a.copy_from_slice(&b[..$n]);
                <$t>::from_le_bytes(a)
            }};
        }
        match self {
            ElemType::I8 => Value::int(b[0] as i8 as i32),
            ElemType::U8 | ElemType::U8C => Value::int(b[0] as i32),
            ElemType::I16 => Value::int(n!(i16, 2) as i32),
            ElemType::U16 => Value::int(n!(u16, 2) as i32),
            ElemType::I32 => Value::int(n!(i32, 4)),
            ElemType::U32 => Value::from(n!(u32, 4)),
            ElemType::F16 => Value::num(f16_to_f64(n!(u16, 2))),
            ElemType::F32 => Value::num(n!(f32, 4) as f64),
            ElemType::F64 => Value::num(n!(f64, 8)),
            ElemType::I64 => Value::bigint(n!(i64, 8).into()),
            ElemType::U64 => Value::bigint(n!(u64, 8).into()),
        }
    }

    /// Encodes an already converted value (a number, or a BigInt for 64-bit types) as
    /// little-endian into the first `size()` bytes.
    pub fn write(self, v: &Value) -> [u8; 8] {
        let mut out = [0u8; 8];
        let mut put = |b: &[u8]| out[..b.len()].copy_from_slice(b);
        if let Value::BigInt(b) = v {
            put(&crate::convert::bigint_to_u64(b).to_le_bytes());
            return out;
        }
        let f = v.as_f64().unwrap_or(0.0);
        let i = match v {
            Value::Int(i) => *i as i32,
            _ => crate::convert::f64_to_i32(f),
        };
        match self {
            ElemType::I8 | ElemType::U8 => put(&[i as u8]),
            ElemType::U8C => put(&[clamp_u8(f)]),
            ElemType::I16 | ElemType::U16 => put(&(i as u16).to_le_bytes()),
            ElemType::I32 | ElemType::U32 => put(&i.to_le_bytes()),
            ElemType::F16 => put(&f64_to_f16(f).to_le_bytes()),
            ElemType::F32 => put(&(f as f32).to_le_bytes()),
            _ => put(&f.to_le_bytes()),
        }
        out
    }
}

fn clamp_u8(f: f64) -> u8 {
    f.clamp(0.0, 255.0).round_ties_even() as u8
}

pub fn f16_to_f64(h: u16) -> f64 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = (h >> 10) & 31;
    let man = (h & 1023) as f64;
    sign * match exp {
        0 => man * 2f64.powi(-24),
        31 if man == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        _ => (1024.0 + man) * 2f64.powi(exp as i32 - 25),
    }
}

pub fn f64_to_f16(f: f64) -> u16 {
    let sign = if f.is_sign_negative() { 0x8000 } else { 0 };
    let a = f.abs();
    if f.is_nan() {
        return 0x7E00;
    }
    if a >= 65520.0 {
        return sign | 0x7C00;
    }
    if a < 2f64.powi(-14) {
        return sign | (a * 2f64.powi(24)).round_ties_even() as u16;
    }
    let exp = ((a.to_bits() >> 52) as i32) - 1023;
    // The mantissa may round up into the exponent, which is exactly what we want.
    let man = (a * 2f64.powi(10 - exp)).round_ties_even() as u32 - 1024;
    sign | ((((exp + 15) as u32) << 10) + man) as u16
}

/// Typed array or DataView onto a buffer.
pub struct ViewData {
    pub buffer: Object,
    pub ty: ElemType,
    /// Byte offset.
    pub offset: usize,
    /// Length in elements (bytes for DataView); None tracks a resizable buffer's length.
    pub length: Option<usize>,
}

impl ViewData {
    pub fn buf(&self) -> &BufferData {
        match self.buffer.kind() {
            Kind::ArrayBuffer(b) => b,
            _ => unreachable!("view without buffer"),
        }
    }
    /// Element count for a buffer of `bytes` bytes.
    #[inline]
    fn len_in(&self, bytes: usize) -> Option<usize> {
        if self.offset > bytes || self.buf().detached.get() {
            return None;
        }
        match self.length {
            Some(n) if self.offset + n * self.ty.size() <= bytes => Some(n),
            Some(_) => None,
            None => Some((bytes - self.offset) / self.ty.size()),
        }
    }
    /// Current length in elements, or None when out of bounds or detached.
    #[inline]
    pub fn len(&self) -> Option<usize> {
        self.len_in(self.buf().len())
    }
    pub fn is_empty(&self) -> bool {
        self.len().unwrap_or(0) == 0
    }
    /// Element `i`, None when out of bounds.
    #[inline]
    pub fn get(&self, i: usize) -> Option<Value> {
        self.buf().with(|b| {
            if i >= self.len_in(b.len())? {
                return None;
            }
            Some(self.ty.read(&b[self.offset + i * self.ty.size()..]))
        })
    }
    /// Stores a converted value; ignored when out of bounds. The caller checks for immutable
    /// buffers.
    #[inline]
    pub fn set(&self, i: usize, v: &Value) {
        let n = self.ty.size();
        let bytes = self.ty.write(v);
        self.buf().with_mut(|b| {
            if self.len_in(b.len()).is_some_and(|len| i < len) {
                let at = self.offset + i * n;
                b[at..at + n].copy_from_slice(&bytes[..n]);
            }
        });
    }
    /// Runs `f` on the viewed bytes; empty when out of bounds.
    pub fn with_bytes<R>(&self, f: impl FnOnce(&[u8]) -> R) -> R {
        self.buf().with(|b| match self.len_in(b.len()) {
            Some(n) => f(&b[self.offset..self.offset + n * self.ty.size()]),
            None => f(&[]),
        })
    }
    pub fn with_bytes_mut<R>(&self, f: impl FnOnce(&mut [u8]) -> R) -> R {
        self.buf().with_mut(|b| match self.len_in(b.len()) {
            Some(n) => f(&mut b[self.offset..self.offset + n * self.ty.size()]),
            None => f(&mut []),
        })
    }
    /// Copies out the viewed bytes; empty when out of bounds.
    pub fn bytes(&self) -> Vec<u8> {
        self.with_bytes(|b| b.to_vec())
    }
}
