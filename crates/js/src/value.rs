//! The JS value type.

use crate::atom::Atom;
use crate::object::Object;
use crate::string::JsStr;
use num_bigint::BigInt;
use std::rc::Rc;

/// A JS value. 16 bytes. `Clone` bumps a reference count for heap types.
#[derive(Clone, Default)]
pub enum Value {
    #[default]
    Undefined,
    Null,
    Bool(bool),
    /// Any number that fits; `Int` and `Float` compare equal when numerically equal.
    Int(i32),
    Float(f64),
    String(JsStr),
    Symbol(Atom),
    BigInt(Rc<BigInt>),
    Object(Object),
    /// Internal marker, never visible to JS: a binding in its temporal dead zone, an array
    /// hole, or a property not yet materialized.
    Uninit,
}

/// `Err` holds the thrown value.
pub type JsResult<T> = Result<T, Value>;

impl Value {
    pub const TRUE: Value = Value::Bool(true);
    pub const FALSE: Value = Value::Bool(false);

    /// Number from f64, normalized to `Int` when exact (but not for -0).
    #[inline]
    pub fn num(n: f64) -> Value {
        let i = n as i32;
        if i as f64 == n && (i != 0 || n.is_sign_positive()) {
            Value::Int(i)
        } else {
            Value::Float(n)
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
            Value::Float(f) => Some(*f),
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
            Value::Bool(b) => *b,
            Value::Int(i) => *i != 0,
            Value::Undefined | Value::Null | Value::Uninit => false,
            Value::Float(f) => *f != 0.0 && !f.is_nan(),
            Value::String(s) => !s.is_empty(),
            Value::BigInt(b) => b.sign() != num_bigint::Sign::NoSign,
            Value::Symbol(_) => true,
            Value::Object(o) => !o.is_htmldda(),
        }
    }
    /// `typeof`.
    pub fn type_of(&self) -> &'static str {
        match self {
            Value::Undefined | Value::Uninit => "undefined",
            Value::Null => "object",
            Value::Bool(_) => "boolean",
            Value::Int(_) | Value::Float(_) => "number",
            Value::String(_) => "string",
            Value::Symbol(_) => "symbol",
            Value::BigInt(_) => "bigint",
            Value::Object(o) if o.is_htmldda() => "undefined",
            Value::Object(o) if o.is_callable() => "function",
            Value::Object(_) => "object",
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
            (Value::Float(a), Value::Float(b)) => a == b || (a.is_nan() && b.is_nan()),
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
    bool => |v| Value::Bool(v),
    i32 => |v| Value::Int(v),
    u8 => |v| Value::Int(v as i32),
    u16 => |v| Value::Int(v as i32),
    u32 => |v| if v <= i32::MAX as u32 { Value::Int(v as i32) } else { Value::Float(v as f64) },
    i64 => |v| Value::num(v as f64),
    u64 => |v| Value::num(v as f64),
    usize => |v| if v <= i32::MAX as usize { Value::Int(v as i32) } else { Value::Float(v as f64) },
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
            Value::Bool(b) => write!(f, "{b}"),
            Value::Int(i) => write!(f, "{i}"),
            Value::Float(n) => write!(f, "{n}"),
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
