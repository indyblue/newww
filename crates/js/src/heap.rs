//! Memory management: reference counting plus a cycle collector, as in QuickJS.
//!
//! Every object is an `Rc`. The collector finds garbage cycles by trial deletion: for each live
//! object it counts the references coming from other traced heap nodes. A node whose reference
//! count exceeds that number is held from outside (the Rust stack, a frame, the embedder) and is
//! a root. Whatever is unreachable from roots is only kept alive by cycles, and is cleared.
//!
//! This needs no `unsafe` and no root registration: an untraced reference can only make the
//! collector keep something too long, never free it too early.

use crate::object::{Elems, Kind, ObjInner, Object, Slot};
use crate::value::Value;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

/// A heap-allocated variable captured by closures.
pub struct VarCell {
    pub(crate) v: RefCell<Value>,
    refs: Cell<u32>,
    epoch: Cell<u32>,
}

pub type CellRef = Rc<VarCell>;

impl VarCell {
    pub fn new(v: Value) -> CellRef {
        Rc::new(VarCell { v: RefCell::new(v), refs: Cell::new(0), epoch: Cell::new(0) })
    }
    #[inline]
    pub fn get(&self) -> Value {
        self.v.borrow().clone()
    }
    #[inline]
    pub fn set(&self, v: Value) {
        let old = self.v.replace(v);
        drop(old);
    }
}

/// GC bookkeeping in every object header.
#[derive(Default)]
pub(crate) struct Header {
    slot: Cell<u32>,
    pub(crate) flags: Cell<u8>,
    /// Entry in `Heap::weak` (weak collection values or finalizers).
    has_weak: Cell<bool>,
}

/// Values keyed weakly by an object, stored with the key so that ephemeron semantics follow
/// from ordinary tracing.
#[derive(Default)]
struct WeakInfo {
    /// Weak map or set id -> value.
    values: HashMap<u64, Value>,
    /// (registry, held value, unregister token).
    finalizers: Vec<(Weak<ObjInner>, Value, Option<WeakKey>)>,
}

/// Weak reference to an object.
#[derive(Clone)]
pub struct WeakObject(Weak<ObjInner>);

impl WeakObject {
    pub fn upgrade(&self) -> Option<Object> {
        self.0.upgrade().map(Object)
    }
    pub fn is(&self, o: &Object) -> bool {
        std::ptr::eq(self.0.as_ptr(), Rc::as_ptr(&o.0))
    }
}

/// Something `WeakRef` and `FinalizationRegistry` can refer to. Symbols are held strongly.
#[derive(Clone)]
pub enum WeakKey {
    Object(WeakObject),
    Symbol(crate::Atom),
}

impl WeakKey {
    pub fn new(v: &Value) -> Option<WeakKey> {
        match v {
            Value::Object(o) => Some(WeakKey::Object(o.downgrade())),
            Value::Symbol(a) => Some(WeakKey::Symbol(a.clone())),
            _ => None,
        }
    }
    pub fn upgrade(&self) -> Option<Value> {
        match self {
            WeakKey::Object(o) => o.upgrade().map(Value::Object),
            WeakKey::Symbol(a) => Some(Value::Symbol(a.clone())),
        }
    }
}
impl PartialEq for WeakKey {
    fn eq(&self, o: &WeakKey) -> bool {
        match (self, o) {
            (WeakKey::Object(a), WeakKey::Object(b)) => a.0.ptr_eq(&b.0),
            (WeakKey::Symbol(a), WeakKey::Symbol(b)) => a == b,
            _ => false,
        }
    }
}

type Garbage = (Vec<Slot>, Elems, Option<Object>, Kind);
/// How deeply objects free each other.
const MAX_DROP_DEPTH: u32 = 32;
type HostHook = Rc<dyn HostRoots>;

/// Lets an embedder with its own object graph (a DOM tree) take part in cycle collection. The
/// embedder holds strong `Object` references that are only as alive as something else is.
pub trait HostRoots {
    /// Report every strong reference held by the graph, so that it does not count as a root.
    fn count(&self, t: &mut Tracer);
    /// Mark objects that are alive given `Tracer::is_marked`. Return true if anything was
    /// newly marked; called until it returns false.
    fn mark(&self, t: &mut Tracer) -> bool;
    /// Drop references to objects that are not marked.
    fn sweep(&self, t: &Tracer);
}

/// All objects, and the unused entries.
struct Registry {
    all: Vec<Weak<ObjInner>>,
    free: Vec<u32>,
}

struct Heap {
    objects: RefCell<Registry>,
    live: Cell<usize>,
    threshold: Cell<usize>,
    epoch: Cell<u32>,
    weak: RefCell<HashMap<usize, WeakInfo>>,
    /// Nesting of objects being freed.
    dropping: Cell<u32>,
    queue: RefCell<Vec<Garbage>>,
    /// (registry, held value) pairs whose target died.
    finalized: RefCell<Vec<(Object, Value)>>,
    hosts: RefCell<Vec<Weak<dyn HostRoots>>>,
    next_weak_id: Cell<u64>,
    /// Weak collections that died but still have values in `weak`.
    dead_weak_ids: RefCell<Vec<u64>>,
    collecting: Cell<bool>,
}

thread_local! {
    static HEAP: Heap = Heap {
        objects: RefCell::new(Registry { all: Vec::new(), free: Vec::new() }),
        live: Cell::new(0),
        threshold: Cell::new(20_000),
        epoch: Cell::new(0),
        weak: RefCell::new(HashMap::new()),
        dropping: Cell::new(0),
        queue: RefCell::new(Vec::new()),
        finalized: RefCell::new(Vec::new()),
        hosts: RefCell::new(Vec::new()),
        next_weak_id: Cell::new(1),
        dead_weak_ids: RefCell::new(Vec::new()),
        collecting: Cell::new(false),
    };
}

/// Registers a new object with the collector.
#[inline]
pub(crate) fn register(o: &Object) {
    HEAP.with(|h| {
        let w = Rc::downgrade(&o.0);
        let r = &mut *h.objects.borrow_mut();
        let slot = match r.free.pop() {
            Some(i) => {
                r.all[i as usize] = w;
                i
            }
            None => {
                r.all.push(w);
                (r.all.len() - 1) as u32
            }
        };
        o.0.header.slot.set(slot);
        h.live.set(h.live.get() + 1);
    });
}

impl Drop for ObjInner {
    fn drop(&mut self) {
        let _ = HEAP.try_with(|h| {
            let slot = self.header.slot.get();
            {
                let r = &mut *h.objects.borrow_mut();
                if let Some(w) = r.all.get_mut(slot as usize) {
                    *w = Weak::new();
                }
                r.free.push(slot);
            }
            h.live.set(h.live.get().saturating_sub(1));
            if self.header.has_weak.get() {
                let info = h.weak.borrow_mut().remove(&(self as *const ObjInner as usize));
                if let Some(info) = info {
                    let mut out = h.finalized.borrow_mut();
                    for (reg, held, _) in info.finalizers {
                        if let Some(reg) = reg.upgrade() {
                            out.push((Object(reg), held));
                        }
                    }
                    drop(out);
                    drop(info.values);
                }
            }
            // Children are freed right away up to some depth, and further down through a queue, so
            // that long chains do not exhaust the stack.
            let d = self.d.get_mut();
            let depth = h.dropping.get();
            if depth == MAX_DROP_DEPTH {
                h.queue.borrow_mut().push((
                std::mem::take(&mut d.slots),
                std::mem::replace(&mut d.elems, Elems::Dense(Vec::new())),
                d.proto.take(),
                std::mem::replace(&mut self.kind, Kind::Ordinary),
                ));
                return;
            }
            h.dropping.set(depth + 1);
            for s in std::mem::take(&mut d.slots) {
                match s {
                    Slot::Value(v) => v.discard(),
                    s => drop(s),
                }
            }
            match &mut d.elems {
                Elems::Dense(v) => std::mem::take(v).into_iter().for_each(Value::discard),
                sparse => *sparse = Elems::Dense(Vec::new()),
            }
            d.proto = None;
            if !matches!(self.kind, Kind::Ordinary | Kind::Array(_)) {
                self.kind = Kind::Ordinary;
            }
            if depth == 0 {
                let next = || h.queue.borrow_mut().pop();
                while let Some(garbage) = next() {
                    drop(garbage);
                }
            }
            h.dropping.set(depth);
        });
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Mode {
    Count,
    Mark,
}

/// Visits references held by a heap node. Implementors of `trace` must report each strong
/// reference they own exactly once.
pub struct Tracer {
    mode: Mode,
    /// Tells apart the cells seen in each phase.
    epoch: u32,
    /// By registry slot: references found while counting, then `MARKED` or something else.
    objects: Vec<u32>,
    work: Vec<Object>,
    cells: Vec<CellRef>,
    marked_any: bool,
}

const MARKED: u32 = u32::MAX;

impl Tracer {
    pub fn value(&mut self, v: &Value) {
        if let Value::Object(o) = v {
            self.object(o);
        }
    }
    pub fn values(&mut self, vs: &[Value]) {
        vs.iter().for_each(|v| self.value(v));
    }
    pub fn object(&mut self, o: &Object) {
        let Some(entry) = self.objects.get_mut(o.0.header.slot.get() as usize) else { return };
        match self.mode {
            Mode::Count => *entry += 1,
            Mode::Mark => {
                if *entry != MARKED {
                    *entry = MARKED;
                    self.marked_any = true;
                    self.work.push(o.clone());
                }
            }
        }
    }
    pub fn cell(&mut self, c: &CellRef) {
        match self.mode {
            Mode::Count => {
                // Cells are not registered; they are discovered here.
                if c.epoch.get() != self.epoch {
                    c.epoch.set(self.epoch);
                    c.refs.set(0);
                    self.cells.push(c.clone());
                    self.value(&c.v.borrow());
                }
                c.refs.set(c.refs.get() + 1);
            }
            Mode::Mark => {
                if c.epoch.get() != self.epoch {
                    c.epoch.set(self.epoch);
                    self.value(&c.v.borrow());
                }
            }
        }
    }
    /// During `HostRoots::mark` and `sweep`: whether the object is known to be alive.
    pub fn is_marked(&self, o: &Object) -> bool {
        self.objects.get(o.0.header.slot.get() as usize) == Some(&MARKED)
    }
    fn drain(&mut self) {
        while let Some(o) = self.work.pop() {
            o.trace(self);
            trace_weak(&o, self);
        }
    }
}

fn trace_weak(o: &Object, t: &mut Tracer) {
    if o.0.header.has_weak.get() {
        HEAP.with(|h| {
            if let Some(info) = h.weak.borrow().get(&o.addr()) {
                info.values.values().for_each(|v| t.value(v));
                info.finalizers.iter().for_each(|(_, held, _)| t.value(held));
            }
        });
    }
}

/// True when enough objects were allocated to make a collection worthwhile.
#[inline]
pub fn gc_due() -> bool {
    HEAP.with(|h| h.live.get() > h.threshold.get())
}

/// Number of live objects on this thread.
pub fn live_objects() -> usize {
    HEAP.with(|h| h.live.get())
}

/// Registers an embedder graph. Dropped automatically with the `Rc`.
pub fn add_host_roots(h: &HostHook) {
    HEAP.with(|heap| heap.hosts.borrow_mut().push(Rc::downgrade(h)));
}

/// Collects garbage cycles now. Must not run while an object is mutably borrowed.
pub fn collect() {
    if HEAP.with(|h| h.collecting.replace(true) || h.dropping.get() > 0) {
        HEAP.with(|h| h.collecting.set(false));
        return;
    }
    sweep_weak_ids();
    let objs: Vec<Object> = HEAP.with(|h| {
        h.objects.borrow().all.iter().filter_map(|w| w.upgrade().map(Object)).collect()
    });
    let hosts: Vec<HostHook> = HEAP.with(|h| {
        h.hosts.borrow_mut().retain(|w| w.strong_count() > 0);
        h.hosts.borrow().iter().filter_map(|w| w.upgrade()).collect()
    });
    let next_epoch = || {
        HEAP.with(|h| {
            h.epoch.set(h.epoch.get().wrapping_add(1).max(1));
            h.epoch.get()
        })
    };
    let mut t = Tracer {
        mode: Mode::Count,
        epoch: next_epoch(),
        objects: vec![0; HEAP.with(|h| h.objects.borrow().all.len())],
        work: Vec::new(),
        cells: Vec::new(),
        marked_any: false,
    };
    for o in &objs {
        o.trace(&mut t);
        trace_weak(o, &mut t);
    }
    hosts.iter().for_each(|h| h.count(&mut t));

    t.mode = Mode::Mark;
    t.epoch = next_epoch();
    let cells = std::mem::take(&mut t.cells);
    for o in &objs {
        // One reference is ours.
        if Rc::strong_count(&o.0) - 1 > t.objects[o.0.header.slot.get() as usize] as usize {
            t.object(o);
        }
    }
    for c in &cells {
        if Rc::strong_count(c) - 1 > c.refs.get() as usize {
            t.cell(c);
        }
    }
    t.drain();
    loop {
        let mut again = false;
        for h in &hosts {
            t.marked_any = false;
            again |= h.mark(&mut t) && t.marked_any;
            t.drain();
        }
        if !again {
            break;
        }
    }
    hosts.iter().for_each(|h| h.sweep(&t));
    for c in &cells {
        if c.epoch.get() != t.epoch {
            c.set(Value::Undefined);
        }
    }
    // Hold everything until all garbage is cleared, then let reference counts do the rest.
    let (alive, dead): (Vec<_>, Vec<_>) =
        objs.into_iter().partition(|o| t.is_marked(o));
    let live = alive.len();
    // Reference counts free the rest, so look less often when there are few cycles.
    let growth = if dead.len() < live / 8 { 4 } else { 2 };
    drop(alive);
    for o in &dead {
        o.clear();
    }
    drop(cells);
    drop(dead);
    crate::shape::sweep_shapes();
    crate::atom::sweep_atoms();
    HEAP.with(|h| {
        h.threshold.set((live * growth).max(20_000));
        h.collecting.set(false);
    });
}

// ------------------------------------------------- weak collections, refs and finalizers

impl Object {
    pub fn downgrade(&self) -> WeakObject {
        WeakObject(Rc::downgrade(&self.0))
    }

    /// Stores `v` under this object for the weak collection `id` (see [`new_weak_id`]).
    pub fn weak_set(&self, id: u64, v: Value) {
        self.0.header.has_weak.set(true);
        let old = HEAP
            .with(|h| h.weak.borrow_mut().entry(self.addr()).or_default().values.insert(id, v));
        drop(old);
    }
    pub fn weak_get(&self, id: u64) -> Option<Value> {
        if !self.0.header.has_weak.get() {
            return None;
        }
        HEAP.with(|h| h.weak.borrow().get(&self.addr())?.values.get(&id).cloned())
    }
    pub fn weak_remove(&self, id: u64) -> bool {
        if !self.0.header.has_weak.get() {
            return false;
        }
        let old = HEAP.with(|h| h.weak.borrow_mut().get_mut(&self.addr())?.values.remove(&id));
        old.is_some()
    }

    /// When this object dies, `(registry, held)` shows up in [`take_finalized`].
    pub fn add_finalizer(&self, registry: &Object, held: Value, token: Option<WeakKey>) {
        self.0.header.has_weak.set(true);
        HEAP.with(|h| {
            h.weak.borrow_mut().entry(self.addr()).or_default().finalizers.push((
                Rc::downgrade(&registry.0),
                held,
                token,
            ))
        });
    }
}

/// Fresh id for a weak map or set.
pub fn new_weak_id() -> u64 {
    HEAP.with(|h| h.next_weak_id.replace(h.next_weak_id.get() + 1))
}

/// Notes that a weak collection died. Its values are removed from the keys in batches, because
/// that visits every key: at the next collection, or once enough collections have died to pay
/// for the visit.
pub fn drop_weak_id(id: u64) {
    let due = HEAP.try_with(|h| {
        let mut dead = h.dead_weak_ids.borrow_mut();
        dead.push(id);
        h.weak.try_borrow().is_ok_and(|w| dead.len() * 8 >= w.len())
    });
    if due == Ok(true) {
        sweep_weak_ids();
    }
}
fn sweep_weak_ids() {
    let mut values = Vec::new();
    HEAP.with(|h| {
        let ids = std::mem::take(&mut *h.dead_weak_ids.borrow_mut());
        if ids.is_empty() {
            return;
        }
        let ids: std::collections::HashSet<u64> = ids.into_iter().collect();
        for info in h.weak.borrow_mut().values_mut() {
            values.extend(info.values.extract_if(|id, _| ids.contains(id)).map(|e| e.1));
        }
    });
    // Outside the borrow: this may free other keys and collections.
    drop(values);
}

/// `FinalizationRegistry.prototype.unregister`.
pub fn remove_finalizers(registry: &Object, token: &WeakKey) -> bool {
    let mut dead = Vec::new();
    HEAP.with(|h| {
        for info in h.weak.borrow_mut().values_mut() {
            let (gone, keep) = std::mem::take(&mut info.finalizers).into_iter().partition(
                |(r, _, t)| {
                    std::ptr::eq(r.as_ptr(), Rc::as_ptr(&registry.0))
                        && t.as_ref() == Some(token)
                },
            );
            info.finalizers = keep;
            dead.push(gone);
        }
    });
    dead.iter().any(|d: &Vec<_>| !d.is_empty())
}

/// Finalization callbacks that are due, of the registries that `wanted` accepts.
pub(crate) fn take_finalized(mut wanted: impl FnMut(&Object) -> bool) -> Vec<(Object, Value)> {
    HEAP.with(|h| h.finalized.borrow_mut().extract_if(.., |(registry, _)| wanted(registry)).collect())
}
