//! Function objects.

use crate::bytecode::FunctionCode;
use crate::context::{Context, Realm};
use crate::heap::{CellRef, Tracer};
use crate::object::Object;
use crate::value::{JsResult, Value};
use std::cell::RefCell;
use std::rc::Rc;

/// `(ctx, this, args)`.
pub type NativeFn = fn(&mut Context, &Value, &[Value]) -> JsResult<Value>;
/// `(ctx, args, new_target)`; `new_target` is None when called without `new`.
pub type NativeCtor = fn(&mut Context, &[Value], Option<&Object>) -> JsResult<Value>;
/// `(ctx, this, args, data)`; `data` is traced by the collector.
pub type NativeDataFn = fn(&mut Context, &Value, &[Value], &[Value]) -> JsResult<Value>;
/// Rust closure. Captured JS values are not traced, so they must not form cycles.
pub type NativeClosure = Rc<dyn Fn(&mut Context, &Value, &[Value]) -> JsResult<Value>>;
pub type NativeCtorClosure = Rc<dyn Fn(&mut Context, &[Value], Option<&Object>) -> JsResult<Value>>;

#[derive(Clone)]
pub enum NativeKind {
    Fn(NativeFn),
    Ctor(NativeCtor),
    Data(NativeDataFn),
    Closure(NativeClosure),
    CtorClosure(NativeCtorClosure),
}

pub struct NativeFunc {
    pub f: NativeKind,
    pub data: Box<[Value]>,
    pub(crate) realm: Rc<Realm>,
}

impl NativeFunc {
    /// Whether this is a plain wrapper of `f`.
    pub(crate) fn is(&self, f: NativeFn) -> bool {
        matches!(self.f, NativeKind::Fn(g) if std::ptr::fn_addr_eq(g, f))
    }
    pub(crate) fn trace(&self, t: &mut Tracer) {
        t.values(&self.data);
    }
}

pub struct BoundFunc {
    pub target: Object,
    pub this: Value,
    pub args: Box<[Value]>,
}

/// A bytecode function with its captured variables.
pub struct Closure {
    pub(crate) code: Rc<FunctionCode>,
    pub(crate) cells: Box<[CellRef]>,
    pub(crate) realm: Rc<Realm>,
    /// `[[HomeObject]]`, for `super`.
    pub(crate) home: RefCell<Option<Object>>,
    /// Class constructors: function that defines instance fields and private methods.
    pub(crate) fields: RefCell<Option<Object>>,
}

impl Closure {
    pub(crate) fn trace(&self, t: &mut Tracer) {
        self.cells.iter().for_each(|c| t.cell(c));
        self.home.borrow().iter().for_each(|o| t.object(o));
        self.fields.borrow().iter().for_each(|o| t.object(o));
    }
    pub(crate) fn clear(&self) {
        let a = self.home.take();
        let b = self.fields.take();
        drop((a, b));
    }
}
