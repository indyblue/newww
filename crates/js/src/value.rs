//! The JS value type.

use crate::atom::Atom;
use crate::object::Object;
use crate::string::JsStr;
use num_bigint::BigInt;
use std::rc::Rc;

/// A JS value. `Clone` bumps a reference count for heap types.
///
/// Every payload is 8 bytes wide, so that the compiler passes values in two registers. The
/// interpreter is about twice as slow without that.
#[derive(Default)]
pub enum Value {
    #[default]
    Undefined,
    Null,
    Bool(Bool),
    /// Always in the range of `i32`. `Int` and `Float` compare equal when numerically equal.
    /// Create with [`Value::int`].
    Int(i64),
    Float(F64),
    String(JsStr),
    Symbol(Atom),
    BigInt(Rc<BigInt>),
    Object(Object),
    /// Internal marker, never visible to JS: a binding in its temporal dead zone, an array
    /// hole, or a property not yet materialized.
    Uninit,
}

/// A double as 8 integer bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct F64(u64);
impl F64 {
    #[inline]
    pub fn get(self) -> f64 {
        f64::from_bits(self.0)
    }
}

/// A boolean 8 bytes wide.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum Bool {
    False = 0,
    True = 1,
}
impl Bool {
    #[inline]
    pub fn get(self) -> bool {
        self == Bool::True
    }
}

/// `Err` holds the thrown value.
pub type JsResult<T> = Result<T, Value>;

impl Clone for Value {
    /// The commonest types come first and inline; a jump table would be slower.
    #[inline(always)]
    fn clone(&self) -> Value {
        if let Value::Int(i) = self {
            Value::Int(*i)
        } else if let Value::Object(o) = self {
            Value::Object(o.clone())
        } else {
            self.clone_other()
        }
    }
}

/// A result of `typeof`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum JsType {
    Undefined,
    Object,
    Boolean,
    Number,
    String,
    Symbol,
    BigInt,
    Function,
}

impl JsType {
    const ALL: [JsType; 8] = [
        JsType::Undefined,
        JsType::Object,
        JsType::Boolean,
        JsType::Number,
        JsType::String,
        JsType::Symbol,
        JsType::BigInt,
        JsType::Function,
    ];
    pub(crate) fn name(self) -> &'static str {
        match self {
            JsType::Undefined => "undefined",
            JsType::Object => "object",
            JsType::Boolean => "boolean",
            JsType::Number => "number",
            JsType::String => "string",
            JsType::Symbol => "symbol",
            JsType::BigInt => "bigint",
            JsType::Function => "function",
        }
    }
    pub(crate) fn from_name(s: &[u16]) -> Option<JsType> {
        JsType::ALL.into_iter().find(|t| t.name().encode_utf16().eq(s.iter().copied()))
    }
}

impl Value {
    #[inline(never)]
    fn clone_other(&self) -> Value {
        match self {
            Value::Undefined => Value::Undefined,
            Value::Null => Value::Null,
            Value::Bool(b) => Value::Bool(*b),
            Value::Int(i) => Value::Int(*i),
            Value::Float(f) => Value::Float(*f),
            Value::String(s) => Value::String(s.clone()),
            Value::Symbol(s) => Value::Symbol(s.clone()),
            Value::BigInt(b) => Value::BigInt(b.clone()),
            Value::Object(o) => Value::Object(o.clone()),
            Value::Uninit => Value::Uninit,
        }
    }
    #[inline(always)]
    fn owns_heap(&self) -> bool {
        matches!(self, Value::String(_) | Value::Symbol(_) | Value::BigInt(_) | Value::Object(_))
    }
    /// Assignment, skipping the call when the old value owns nothing.
    #[inline(always)]
    pub(crate) fn store(&mut self, v: Value) {
        if self.owns_heap() {
            self.store_over_heap(v);
        } else {
            std::mem::forget(std::mem::replace(self, v));
        }
    }
    #[inline(never)]
    fn store_over_heap(&mut self, v: Value) {
        *self = v;
    }
    /// Same for an integer, which usually replaces one.
    #[inline(always)]
    pub(crate) fn store_int(&mut self, i: i32) {
        if let Value::Int(n) = self {
            *n = i as i64;
        } else {
            self.store(Value::int(i));
        }
    }
    /// Drops what a register holds.
    #[inline(always)]
    pub(crate) fn release(&mut self) {
        if self.owns_heap() {
            std::mem::take(self).discard();
        }
    }
    /// Like `drop`, but inline and without a jump table for the usual types.
    #[inline(always)]
    pub(crate) fn discard(self) {
        match self {
            Value::Object(o) => drop(o),
            Value::String(s) => drop(s),
            v if v.owns_heap() => drop(v),
            v => std::mem::forget(v),
        }
    }
    pub const TRUE: Value = Value::Bool(Bool::True);
    pub const FALSE: Value = Value::Bool(Bool::False);

    #[inline]
    pub const fn int(i: i32) -> Value {
        Value::Int(i as i64)
    }
    #[inline]
    pub const fn float(f: f64) -> Value {
        Value::Float(F64(f.to_bits()))
    }
    #[inline]
    pub const fn bool(b: bool) -> Value {
        if b { Value::TRUE } else { Value::FALSE }
    }

    /// Number from f64, normalized to `Int` when exact (but not for -0).
    #[inline]
    pub fn num(n: f64) -> Value {
        let i = n as i32;
        if i as f64 == n && (i != 0 || n.is_sign_positive()) {
            Value::int(i)
        } else {
            Value::float(n)
        }
    }
    pub fn str(s: &str) -> Value {
        Value::String(JsStr::from(s))
    }
    pub fn bigint(b: BigInt) -> Value {
        Value::BigInt(Rc::new(b))
    }
    #[inline]
    pub fn is_undefined(&self) -> bool {
        matches!(self, Value::Undefined)
    }
    #[inline]
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }
    #[inline]
    pub fn is_nullish(&self) -> bool {
        matches!(self, Value::Undefined | Value::Null)
    }
    #[inline]
    pub fn is_uninit(&self) -> bool {
        matches!(self, Value::Uninit)
    }
    #[inline]
    pub fn is_object(&self) -> bool {
        matches!(self, Value::Object(_))
    }
    #[inline]
    pub fn is_string(&self) -> bool {
        matches!(self, Value::String(_))
    }
    #[inline]
    pub fn is_number(&self) -> bool {
        matches!(self, Value::Int(_) | Value::Float(_))
    }
    #[inline]
    pub fn as_object(&self) -> Option<&Object> {
        match self {
            Value::Object(o) => Some(o),
            _ => None,
        }
    }
    #[inline]
    pub fn as_str(&self) -> Option<&JsStr> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }
    /// The number without conversion.
    #[inline]
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(i) => Some(*i as f64),
            Value::Float(f) => Some(f.get()),
            _ => None,
        }
    }
    #[inline]
    pub fn is_callable(&self) -> bool {
        matches!(self, Value::Object(o) if o.is_callable())
    }
    /// ToBoolean.
    #[inline]
    pub fn truthy(&self) -> bool {
        match self {
            Value::Bool(b) => b.get(),
            Value::Int(i) => *i != 0,
            Value::Undefined | Value::Null | Value::Uninit => false,
            Value::Float(f) => f.get() != 0.0 && !f.get().is_nan(),
            Value::String(s) => !s.is_empty(),
            Value::BigInt(b) => b.sign() != num_bigint::Sign::NoSign,
            Value::Symbol(_) => true,
            Value::Object(o) => !o.is_htmldda(),
        }
    }
    /// `typeof`.
    pub fn type_of(&self) -> &'static str {
        self.js_type().name()
    }
    pub(crate) fn js_type(&self) -> JsType {
        match self {
            Value::Undefined | Value::Uninit => JsType::Undefined,
            Value::Null => JsType::Object,
            Value::Bool(_) => JsType::Boolean,
            Value::Int(_) | Value::Float(_) => JsType::Number,
            Value::String(_) => JsType::String,
            Value::Symbol(_) => JsType::Symbol,
            Value::BigInt(_) => JsType::BigInt,
            Value::Object(o) if o.is_htmldda() => JsType::Undefined,
            Value::Object(o) if o.is_callable() => JsType::Function,
            Value::Object(_) => JsType::Object,
        }
    }
    /// `===`.
    pub fn strict_eq(&self, o: &Value) -> bool {
        match (self, o) {
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::String(a), Value::String(b)) => a == b,
            (Value::Object(a), Value::Object(b)) => a == b,
            (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Symbol(a), Value::Symbol(b)) => a == b,
            (Value::BigInt(a), Value::BigInt(b)) => a == b,
            _ => match (self.as_f64(), o.as_f64()) {
                (Some(a), Some(b)) => a == b,
                _ => false,
            },
        }
    }
    /// SameValueZero: like `===`, but NaN equals NaN.
    pub fn same_value_zero(&self, o: &Value) -> bool {
        match (self, o) {
            (Value::Float(a), Value::Float(b)) => a.get() == b.get() || (a.get().is_nan() && b.get().is_nan()),
            _ => self.strict_eq(o),
        }
    }
    /// SameValue, as in `Object.is`.
    pub fn same_value(&self, o: &Value) -> bool {
        match (self.as_f64(), o.as_f64()) {
            (Some(a), Some(b)) => {
                (a.is_nan() && b.is_nan()) || (a == b && a.is_sign_negative() == b.is_sign_negative())
            }
            _ => self.strict_eq(o),
        }
    }
}

macro_rules! from {
    ($($t:ty => |$v:ident| $e:expr),* $(,)?) => {
        $(impl From<$t> for Value { #[inline] fn from($v: $t) -> Value { $e } })*
    };
}
from! {
    bool => |v| Value::bool(v),
    i32 => |v| Value::int(v),
    u8 => |v| Value::int(v as i32),
    u16 => |v| Value::int(v as i32),
    u32 => |v| if v <= i32::MAX as u32 { Value::int(v as i32) } else { Value::float(v as f64) },
    i64 => |v| if v as i32 as i64 == v { Value::Int(v) } else { Value::float(v as f64) },
    u64 => |v| Value::num(v as f64),
    usize => |v| if v <= i32::MAX as usize { Value::int(v as i32) } else { Value::float(v as f64) },
    f64 => |v| Value::num(v),
    JsStr => |v| Value::String(v),
    &JsStr => |v| Value::String(v.clone()),
    &str => |v| Value::str(v),
    String => |v| Value::String(JsStr::from(v)),
    Object => |v| Value::Object(v),
    &Object => |v| Value::Object(v.clone()),
    () => |_v| Value::Undefined,
}
impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(v: Option<T>) -> Value {
        v.map_or(Value::Undefined, Into::into)
    }
}

impl std::fmt::Debug for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Undefined => f.write_str("undefined"),
            Value::Null => f.write_str("null"),
            Value::Bool(b) => write!(f, "{}", b.get()),
            Value::Int(i) => write!(f, "{i}"),
            Value::Float(n) => write!(f, "{}", n.get()),
            Value::String(s) => write!(f, "{s:?}"),
            Value::Symbol(s) => write!(f, "{s:?}"),
            Value::BigInt(b) => write!(f, "{b}n"),
            Value::Object(o) => write!(f, "[object {}]", o.class_name()),
            Value::Uninit => f.write_str("<uninit>"),
        }
    }
}

/// Argument access that yields `undefined` past the end.
pub trait Args {
    fn at(&self, i: usize) -> &Value;
}
impl Args for [Value] {
    #[inline]
    fn at(&self, i: usize) -> &Value {
        self.get(i).unwrap_or(&Value::Undefined)
    }
}
