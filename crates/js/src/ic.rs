//! Inline caches for named property access.
//!
//! A cache has two parts. The first handles data properties of the object or its prototype and
//! is checked by the main loop. The second handles getters, properties further up, missing
//! properties, and assignments that add a property. Both work by comparing layouts, since equal
//! layouts have the same names in the same slots.

use crate::atom::{Atom, PropKey};
use crate::context::*;
use crate::object::*;
use crate::shape::*;
use crate::value::{JsResult, Value};
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

/// Inline cache for one property access site.
pub(crate) struct Ic {
    pub atom: Atom,
    /// Layout of the receiver the cache is valid for; 0 is empty.
    pub shape: Cell<u64>,
    /// Layout of the prototype holding the property; 0 when the receiver holds it.
    pub holder: Cell<u64>,
    pub slot: Cell<u32>,
    far: OnceCell<Box<Far>>,
}

/// Prototypes a cache may look through.
const FAR: usize = 8;
/// Slot number of a property that does not exist.
const ABSENT: u32 = u32::MAX;

#[derive(Default)]
struct Far {
    shape: Cell<u64>,
    /// Layouts of the `depth` prototypes up to the holder, or of all of them.
    protos: [Cell<u64>; FAR],
    depth: Cell<usize>,
    slot: Cell<u32>,
    /// For assignment: the layout after adding the property.
    next: RefCell<Option<Rc<Shape>>>,
}

impl Far {
    /// Runs `f` on the data of the holder if all layouts are as remembered.
    fn check<R>(&self, d: &ObjData, f: impl FnOnce(&ObjData) -> Option<R>) -> Option<R> {
        fn up<R>(d: &ObjData, ids: &[Cell<u64>], f: impl FnOnce(&ObjData) -> Option<R>) -> Option<R> {
            let Some((id, rest)) = ids.split_first() else { return f(d) };
            let p = d.proto.as_ref()?;
            let pd = p.0.d.borrow();
            if pd.shape.id.get() != id.get() || p.has_flag(NAMED_EXOTIC) { None } else { up(&pd, rest, f) }
        }
        if d.shape.id.get() != self.shape.get() {
            return None;
        }
        up(d, self.protos.get(..self.depth.get())?, f)
    }
    fn get(&self, o: &Object) -> Option<Slot> {
        let slot = self.slot.get();
        self.check(&o.0.d.borrow(), |d| {
            if slot == ABSENT {
                return d.proto.is_none().then_some(Slot::Value(Value::Undefined));
            }
            match d.slots.get(slot as usize)? {
                Slot::Value(Value::Uninit) => None,
                s => Some(s.clone()),
            }
        })
    }
}

/// Result of looking a name up in ordinary objects.
struct Found {
    /// 0 for the object itself
    depth: usize,
    protos: [u64; FAR],
    /// The property and its number. None when there is no such property.
    slot: Option<(u32, Slot)>,
}

/// None if caching is not possible. `o` itself is not checked.
fn find(o: &Object, a: &Atom) -> Option<Found> {
    let mut protos = [0; FAR];
    let mut cur = o.clone();
    let mut depth = 0;
    loop {
        let next = {
            let d = cur.0.d.borrow();
            if let Some(i) = d.shape.find(a) {
                let slot = d.slots.get(i).filter(|s| !matches!(s, Slot::Value(Value::Uninit)))?;
                return Some(Found { depth, protos, slot: Some((i as u32, slot.clone())) });
            }
            let Some(p) = &d.proto else { return Some(Found { depth, protos, slot: None }) };
            if depth == FAR || p.has_flag(NAMED_EXOTIC) {
                return None;
            }
            protos[depth] = p.0.d.borrow().shape.id.get();
            depth += 1;
            p.clone()
        };
        cur = next;
    }
}

impl Ic {
    pub fn new(atom: Atom) -> Ic {
        Ic { atom, shape: Cell::new(0), holder: Cell::new(0), slot: Cell::new(0), far: OnceCell::new() }
    }
    fn near(&self, shape: u64, holder: u64, slot: u32) {
        self.shape.set(shape);
        self.holder.set(holder);
        self.slot.set(slot);
    }
    fn set_far(&self, shape: u64, f: &Found, slot: u32) -> &Far {
        let far = self.far.get_or_init(Box::default);
        far.shape.set(shape);
        far.protos.iter().zip(f.protos).for_each(|(to, id)| to.set(id));
        far.depth.set(f.depth);
        far.slot.set(slot);
        far
    }
}

impl Context {
    #[inline]
    pub(crate) fn ic_get(v: &Value, ic: &Ic) -> Option<Value> {
        let Value::Object(o) = v else { return None };
        let d = o.0.d.borrow();
        if d.shape.id.get() != ic.shape.get() || o.has_flag(NAMED_EXOTIC) {
            return None;
        }
        let slot = ic.slot.get() as usize;
        let hit = |d: &ObjData| match d.slots.get(slot) {
            Some(Slot::Value(v)) if !v.is_uninit() => Some(v.clone()),
            _ => None,
        };
        if ic.holder.get() == 0 {
            return hit(&d);
        }
        let p = d.proto.as_ref()?.0.d.borrow();
        if p.shape.id.get() == ic.holder.get() { hit(&p) } else { None }
    }

    /// After `ic_get` failed.
    #[inline(never)]
    pub(crate) fn get_field(&mut self, v: &Value, ic: &Ic) -> JsResult<Value> {
        let proto;
        let o = match v {
            Value::Object(o) if o.has_flag(NAMED_EXOTIC) => return self.get_value(v, &PropKey::Atom(ic.atom.clone())),
            Value::Object(o) => o,
            // The prototype is itself an exotic string, but only for indexes and `length`.
            Value::String(_) => {
                proto = self.intr(I::StringP);
                &proto
            }
            Value::Int(_) | Value::Float(_) => {
                proto = self.intr(I::NumberP);
                &proto
            }
            _ => return self.get_value(v, &PropKey::Atom(ic.atom.clone())),
        };
        if let Some(far) = ic.far.get()
            && let Some(s) = far.get(o)
        {
            return if let Slot::Value(v) = s { Ok(v) } else { self.slot_value(&s, Some(v), o) };
        }
        // Objects of many kinds come by here: skip the detour for their own properties.
        if v.is_object() {
            let d = o.0.d.borrow();
            if let Some(i) = d.shape.find(&ic.atom)
                && let Some(Slot::Value(v)) = d.slots.get(i)
                && !v.is_uninit()
            {
                ic.near(d.shape.id.get(), 0, i as u32);
                return Ok(v.clone());
            }
        }
        // The length of arrays and strings is not in their layout.
        if !ic.atom.ptr_eq(self.atom(K::length))
            && let Some(f) = find(o, &ic.atom)
        {
            let shape = o.0.d.borrow().shape.id.get();
            match &f.slot {
                Some((i, Slot::Value(_))) if v.is_object() && f.depth < 2 => ic.near(shape, f.protos[0], *i),
                Some((i, _)) => drop(ic.set_far(shape, &f, *i)),
                None => drop(ic.set_far(shape, &f, ABSENT)),
            }
            return match f.slot {
                Some((_, s)) => self.slot_value(&s, Some(v), o),
                None => Ok(Value::Undefined),
            };
        }
        self.get_value(v, &PropKey::Atom(ic.atom.clone()))
    }

    /// Returns the value back when the cache does not apply.
    #[inline]
    pub(crate) fn ic_put(o: &Value, ic: &Ic, v: Value) -> Option<Value> {
        let Value::Object(o) = o else { return Some(v) };
        let mut d = o.0.d.borrow_mut();
        if d.shape.id.get() != ic.shape.get() || o.has_flag(NAMED_EXOTIC) {
            return Some(v);
        }
        match d.slots.get_mut(ic.slot.get() as usize) {
            Some(Slot::Value(old)) => {
                let old = std::mem::replace(old, v);
                drop(d);
                drop(old);
                None
            }
            _ => Some(v),
        }
    }

    /// After `ic_put` failed.
    #[inline(never)]
    pub(crate) fn put_field(&mut self, target: &Value, ic: &Ic, v: Value, strict: bool) -> JsResult<()> {
        if let Value::Object(o) = target
            && !o.has_flag(NAMED_EXOTIC | NOT_EXTENSIBLE)
            && !(o.is_array() && ic.atom.ptr_eq(self.atom(K::length)))
        {
            if let Some(far) = ic.far.get()
                && far.check(&o.0.d.borrow(), |d| d.proto.is_none().then_some(())).is_some()
                && let Some(next) = &*far.next.borrow()
            {
                o.fill();
                let d = &mut *o.0.d.borrow_mut();
                d.shape = next.clone();
                d.push_slot(Slot::Value(v));
                return Ok(());
            }
            if let Some(f) = find(o, &ic.atom) {
                let shape = o.0.d.borrow().shape.clone();
                match f.slot {
                    Some((i, Slot::Value(_))) if f.depth == 0 && shape.flags(i as usize) & WRITABLE != 0 => {
                        ic.near(shape.id.get(), 0, i);
                    }
                    None => {
                        o.raw_put(&PropKey::Atom(ic.atom.clone()), Slot::Value(v), ALL);
                        let next = o.0.d.borrow().shape.clone();
                        if !next.is_dict() {
                            *ic.set_far(shape.id.get(), &f, ABSENT).next.borrow_mut() = Some(next);
                        }
                        return Ok(());
                    }
                    _ => {}
                }
            }
        }
        self.put_value(target, &PropKey::Atom(ic.atom.clone()), v, strict)
    }
}
