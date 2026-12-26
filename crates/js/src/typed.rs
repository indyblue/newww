//! Array buffers and typed element access.

use crate::object::{Kind, Object};
use crate::value::Value;
use std::cell::{Cell, RefCell};

pub struct BufferData {
    pub data: RefCell<Vec<u8>>,
    /// `maxByteLength` of a resizable (or growable shared) buffer.
    pub max: Option<usize>,
    pub detached: Cell<bool>,
    pub shared: bool,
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
            ElemType::I8 => Value::Int(b[0] as i8 as i32),
            ElemType::U8 | ElemType::U8C => Value::Int(b[0] as i32),
            ElemType::I16 => Value::Int(n!(i16, 2) as i32),
            ElemType::U16 => Value::Int(n!(u16, 2) as i32),
            ElemType::I32 => Value::Int(n!(i32, 4)),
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
            Value::Int(i) => *i,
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
    /// Current length in elements, or None when out of bounds or detached.
    #[inline]
    pub fn len(&self) -> Option<usize> {
        let b = self.buf();
        let bytes = b.data.borrow().len();
        if b.detached.get() || self.offset > bytes {
            return None;
        }
        match self.length {
            Some(n) if self.offset + n * self.ty.size() <= bytes => Some(n),
            Some(_) => None,
            None => Some((bytes - self.offset) / self.ty.size()),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len().unwrap_or(0) == 0
    }
    /// Element `i`, None when out of bounds.
    #[inline]
    pub fn get(&self, i: usize) -> Option<Value> {
        if i >= self.len()? {
            return None;
        }
        let at = self.offset + i * self.ty.size();
        Some(self.ty.read(&self.buf().data.borrow()[at..]))
    }
    /// Stores a converted value; ignored when out of bounds.
    #[inline]
    pub fn set(&self, i: usize, v: &Value) {
        if self.len().is_some_and(|n| i < n) {
            let n = self.ty.size();
            let at = self.offset + i * n;
            self.buf().data.borrow_mut()[at..at + n].copy_from_slice(&self.ty.write(v)[..n]);
        }
    }
    /// Copies out the viewed bytes; empty when out of bounds.
    pub fn bytes(&self) -> Vec<u8> {
        match self.len() {
            Some(n) => {
                self.buf().data.borrow()[self.offset..self.offset + n * self.ty.size()].to_vec()
            }
            None => Vec::new(),
        }
    }
}
