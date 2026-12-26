//! Function objects.

use crate::bytecode::FunctionCode;
use crate::context::{Context, Realm};
use crate::heap::{CellRef, Tracer};
use crate::object::Object;
use crate::string::JsStr;
use crate::value::{JsResult, Value};
use std::cell::{OnceCell, RefCell};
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
    pub(crate) name: JsStr,
    pub(crate) length: u32,
}

impl NativeFunc {
    /// Whether this is a plain wrapper of `f`.
    pub(crate) fn is(&self, f: NativeFn) -> bool {
        matches!(self.f, NativeKind::Fn(g) if std::ptr::fn_addr_eq(g, f))
    }
    pub(crate) fn trace(&self, t: &mut Tracer) {
        t.values(&self.data);
        t.realm(&self.realm);
    }
}

pub struct BoundFunc {
    pub target: Object,
    pub this: Value,
    pub args: Box<[Value]>,
    pub constructor: bool,
}

/// A bytecode function with its captured variables.
pub struct Closure {
    pub(crate) code: Rc<FunctionCode>,
    pub(crate) cells: Box<[CellRef]>,
    pub(crate) realm: Rc<Realm>,
    pub(crate) links: OnceCell<Box<Links>>,
}

/// What few functions have.
#[derive(Default)]
pub(crate) struct Links {
    /// `[[HomeObject]]`, for `super`.
    pub home: RefCell<Option<Object>>,
    /// Class constructors: function that defines instance fields and private methods.
    pub fields: RefCell<Option<Object>>,
}

impl Closure {
    pub(crate) fn links(&self) -> &Links {
        self.links.get_or_init(Box::default)
    }
    pub(crate) fn home(&self) -> Option<Object> {
        self.links.get()?.home.borrow().clone()
    }
    pub(crate) fn fields(&self) -> Option<Object> {
        self.links.get()?.fields.borrow().clone()
    }
    pub(crate) fn trace(&self, t: &mut Tracer) {
        self.cells.iter().for_each(|c| t.cell(c));
        t.realm(&self.realm);
        if let Some(l) = self.links.get() {
            l.home.borrow().iter().chain(l.fields.borrow().iter()).for_each(|o| t.object(o));
        }
    }
    pub(crate) fn clear(&self) {
        if let Some(l) = self.links.get() {
            let old = (l.home.take(), l.fields.take());
            drop(old);
        }
    }
}
