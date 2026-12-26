//! Iteration protocol helpers.

use crate::context::*;
use crate::object::*;
use crate::value::{JsResult, Value};
use std::cell::{Cell, RefCell};

/// Iterator Record.
#[derive(Clone)]
pub struct IterRecord {
    pub iter: Object,
    pub next: Value,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum IterKind {
    Keys,
    Values,
    Entries,
}

/// State of `%ArrayIteratorPrototype%` objects.
pub struct ArrayIter {
    pub target: RefCell<Option<Object>>,
    pub index: Cell<usize>,
    pub kind: IterKind,
}
impl Host for ArrayIter {
    fn trace(&self, t: &mut crate::heap::Tracer) {
        self.target.borrow().iter().for_each(|o| t.object(o));
    }
    fn clear(&self) {
        drop(self.target.take());
    }
    fn class_name(&self) -> &'static str {
        "Array Iterator"
    }
}

impl Context {
    pub fn new_array_iter(&self, target: &Object, kind: IterKind) -> Object {
        let it = ArrayIter { target: RefCell::new(Some(target.clone())), index: Cell::new(0), kind };
        self.new_host(it, self.intr(I::ArrayIteratorP))
    }

    /// One step of an array iterator; None when finished.
    pub fn array_iter_step(&mut self, it: &ArrayIter) -> JsResult<Option<Value>> {
        let Some(o) = it.target.borrow().clone() else { return Ok(None) };
        let i = it.index.get();
        if it.kind == IterKind::Values
            && let Kind::Array(_) = o.kind()
            && let Elems::Dense(v) = &o.0.d.borrow().elems
            && let Some(v) = v.get(i)
            && !v.is_uninit()
        {
            it.index.set(i + 1);
            return Ok(Some(v.clone()));
        }
        let len = match o.kind() {
            Kind::TypedArray(t) => match t.len() {
                Some(n) => n as f64,
                None => return Err(self.type_error("typed array is detached or out of bounds")),
            },
            _ => self.length_of(&o)?,
        };
        if i as f64 >= len {
            drop(it.target.take());
            return Ok(None);
        }
        it.index.set(i + 1);
        Ok(Some(match it.kind {
            IterKind::Keys => Value::from(i),
            IterKind::Values => self.get(&o, i)?,
            IterKind::Entries => {
                let v = self.get(&o, i)?;
                self.new_array(vec![Value::from(i), v]).into()
            }
        }))
    }

    /// GetIterator(v, sync).
    pub fn get_iterator(&mut self, v: &Value) -> JsResult<IterRecord> {
        let f = if v.is_nullish() { Value::Undefined } else { self.get_v(v, Sym::Iterator)? };
        if !f.is_callable() {
            let s = match v {
                Value::Object(_) => "object is".to_string(),
                _ => format!("{v:?} is"),
            };
            return Err(self.type_error(&format!("{s} not iterable")));
        }
        self.iterator_from_method(v, &f)
    }
    /// GetIteratorFromMethod.
    pub fn iterator_from_method(&mut self, v: &Value, f: &Value) -> JsResult<IterRecord> {
        let it = self.call(f, v, &[])?;
        let Value::Object(iter) = it else {
            return Err(self.type_error("Result of the Symbol.iterator method is not an object"));
        };
        self.iterator_direct(iter)
    }
    /// GetIteratorDirect.
    pub fn iterator_direct(&mut self, iter: Object) -> JsResult<IterRecord> {
        let next = self.get(&iter, K::next)?;
        Ok(IterRecord { iter, next })
    }
    /// IteratorStepValue; None when done.
    pub fn iter_step(&mut self, it: &IterRecord) -> JsResult<Option<Value>> {
        // Built-in array iteration without allocating result objects.
        if let Some(a) = it.iter.host::<ArrayIter>()
            && Context::is_native_fn(&it.next, crate::builtins::array_iterator_next)
        {
            return self.array_iter_step(a);
        }
        if let Some(v) = crate::builtins::fast_step(self, it) {
            return Ok(v);
        }
        let r = self.call(&it.next, &Value::Object(it.iter.clone()), &[])?;
        let Value::Object(r) = r else {
            return Err(self.type_error(&format!("Iterator result {r:?} is not an object")));
        };
        if self.get(&r, K::done)?.truthy() {
            return Ok(None);
        }
        Ok(Some(self.get(&r, K::value)?))
    }
    /// IteratorClose with a normal completion.
    pub fn iter_close(&mut self, iter: &Object) -> JsResult<()> {
        let it = Value::Object(iter.clone());
        if let Some(f) = self.get_method(&it, K::r#return)? {
            let r = self.call(&f.into(), &it, &[])?;
            if !r.is_object() {
                return Err(self.type_error("Iterator return method returned a non-object"));
            }
        }
        Ok(())
    }
    /// IteratorClose with a throw completion: calls `return`, keeps the original error.
    pub fn iter_close_silent(&mut self, iter: &Object) {
        if self.is_terminated() {
            return;
        }
        let it = Value::Object(iter.clone());
        if let Ok(Some(f)) = self.get_method(&it, K::r#return) {
            let _ = self.call(&f.into(), &it, &[]);
        }
    }
    /// `for (const x of v) f(x)`, closing the iterator when `f` fails.
    pub fn for_each_of(&mut self, v: &Value, mut f: impl FnMut(&mut Context, Value) -> JsResult<()>) -> JsResult<()> {
        let it = self.get_iterator(v)?;
        while let Some(x) = self.iter_step(&it)? {
            if let Err(e) = f(self, x) {
                self.iter_close_silent(&it.iter);
                return Err(e);
            }
        }
        Ok(())
    }
    /// Collects an iterable, as in `[...v]`.
    pub fn iterate_to_vec(&mut self, v: &Value) -> JsResult<Vec<Value>> {
        let mut out = Vec::new();
        self.for_each_of(v, |_, x| {
            out.push(x);
            Ok(())
        })?;
        Ok(out)
    }
}
