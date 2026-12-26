//! Memory management: reference counting plus a cycle collector, as in QuickJS.
//!
//! Every object is an `Rc`. The collector finds garbage cycles by trial deletion: for each live
//! object it counts the references coming from other traced heap nodes. A node whose reference
//! count exceeds that number is held from outside (the Rust stack, a frame, the embedder) and is
//! a root. Whatever is unreachable from roots is only kept alive by cycles, and is cleared.
//!
//! This needs no `unsafe` and no root registration: an untraced reference can only make the
//! collector keep something too long, never free it too early.

use crate::context::Realm;
use crate::object::{Elems, Kind, ObjInner, Object, Slot};
use crate::value::Value;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};
use thin_vec::ThinVec;

/// Place in the collector's graph of something that is not registered, but found while tracing.
#[derive(Default)]
pub(crate) struct Found {
    /// Collection that saw it last, and its node there.
    epoch: Cell<u32>,
    node: Cell<u32>,
}

/// A heap-allocated variable captured by closures.
pub struct VarCell {
    v: Cell<Value>,
    found: Found,
}

pub type CellRef = Rc<VarCell>;

impl VarCell {
    pub fn new(v: Value) -> CellRef {
        Rc::new(VarCell { v: Cell::new(v), found: Found::default() })
    }
    #[inline]
    pub fn get(&self) -> Value {
        let v = self.v.take();
        let copy = v.clone();
        self.v.set(v);
        copy
    }
    #[inline]
    pub fn set(&self, v: Value) {
        drop(self.v.replace(v));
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
    /// Targets that have this object as unregister token.
    token_of: Vec<Weak<ObjInner>>,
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

type Garbage = (ThinVec<Slot>, Elems, Option<Object>, Kind);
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

/// See [`limit_memory`].
#[derive(Clone, Copy)]
struct Memory {
    used: fn() -> usize,
    limit: usize,
    /// Bytes in use at which to collect.
    collect_at: usize,
}

/// All objects, and the unused entries.
struct Registry {
    all: Vec<Weak<ObjInner>>,
    /// Which entries survived a collection.
    old: Vec<bool>,
    free: Vec<u32>,
}

struct Heap {
    objects: RefCell<Registry>,
    live: Cell<usize>,
    /// Number of live objects at which to collect the young ones.
    young_at: Cell<usize>,
    /// Number of old objects at which to collect all.
    full_at: Cell<usize>,
    /// Objects left by the last collection.
    old: Cell<usize>,
    /// The embedder calls [`collect_idle`].
    idle: Cell<bool>,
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
    memory: Cell<Option<Memory>>,
}

thread_local! {
    static HEAP: Heap = Heap {
        objects: RefCell::new(Registry { all: Vec::new(), old: Vec::new(), free: Vec::new() }),
        live: Cell::new(0),
        young_at: Cell::new(YOUNG_MIN),
        full_at: Cell::new(YOUNG_MIN * 4),
        old: Cell::new(0),
        idle: Cell::new(false),
        epoch: Cell::new(0),
        weak: RefCell::new(HashMap::new()),
        dropping: Cell::new(0),
        queue: RefCell::new(Vec::new()),
        finalized: RefCell::new(Vec::new()),
        hosts: RefCell::new(Vec::new()),
        next_weak_id: Cell::new(1),
        dead_weak_ids: RefCell::new(Vec::new()),
        collecting: Cell::new(false),
        memory: Cell::new(None),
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
                r.old[i as usize] = false;
                i
            }
            None => {
                r.all.push(w);
                r.old.push(false);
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
                std::mem::replace(&mut d.elems, Elems::Dense(ThinVec::new())),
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
                sparse => *sparse = Elems::Dense(ThinVec::new()),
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

/// Visits references held by a heap node. Implementors of `trace` must report each strong
/// reference they own exactly once.
///
/// Objects are nodes by registry entry, and the cells and realms found on the way get the numbers
/// after those. Tracing all objects once collects the edges between nodes, so that marking does not
/// have to visit the objects again. Old objects are left out of a young collection: they count
/// as alive, and their references to young objects show up in the reference counts.
pub struct Tracer {
    /// Following the edges now.
    marking: bool,
    epoch: u32,
    nodes: Vec<Node>,
    edges: Vec<u32>,
    found: Vec<Unregistered>,
    work: Vec<u32>,
    marked_any: bool,
}

/// Heap nodes without an entry in the registry.
#[derive(Clone)]
enum Unregistered {
    Cell(CellRef),
    Realm(Rc<Realm>),
}
impl Unregistered {
    fn trace(&self, t: &mut Tracer) {
        match self {
            Unregistered::Cell(c) => t.value(&c.get()),
            Unregistered::Realm(r) => r.trace(t),
        }
    }
    /// Empties garbage.
    fn clear(&self) {
        match self {
            Unregistered::Cell(c) => c.set(Value::Undefined),
            Unregistered::Realm(r) => r.clear(),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Node {
    /// References that no traced object accounts for. Goes below zero when they are found
    /// before the object itself.
    outside: i32,
    /// Range of `Tracer::edges`.
    start: u32,
    end: u32,
    marked: bool,
}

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
        self.reference(o.0.header.slot.get());
    }
    pub fn cell(&mut self, c: &CellRef) {
        self.unregistered(&c.found, Rc::strong_count(c), || Unregistered::Cell(c.clone()));
    }
    pub fn realm(&mut self, r: &Rc<Realm>) {
        // The first realm of a context lives as long as that.
        if r.secondary.get() {
            self.unregistered(&r.found, Rc::strong_count(r), || Unregistered::Realm(r.clone()));
        }
    }
    #[inline]
    fn unregistered(&mut self, found: &Found, count: usize, node: impl FnOnce() -> Unregistered) {
        if found.epoch.get() != self.epoch {
            if self.marking {
                return node().trace(self);
            }
            found.epoch.set(self.epoch);
            found.node.set(self.nodes.len() as u32);
            self.nodes.push(Node { outside: count as i32, ..Node::default() });
            self.found.push(node());
        }
        self.reference(found.node.get());
    }
    fn reference(&mut self, to: u32) {
        // Objects made during the collection have no node.
        let Some(node) = self.nodes.get_mut(to as usize) else { return };
        if node.marked {
            return;
        }
        if self.marking {
            node.marked = true;
            self.marked_any = true;
            self.work.push(to);
        } else {
            node.outside -= 1;
            self.edges.push(to);
        }
    }
    /// Collects the edges reported by `f` for a node.
    fn node(&mut self, i: usize, count: usize, f: impl FnOnce(&mut Tracer)) {
        let start = self.edges.len() as u32;
        f(self);
        let node = &mut self.nodes[i];
        node.outside += count as i32;
        node.start = start;
        node.end = self.edges.len() as u32;
    }
    /// During `HostRoots::mark` and `sweep`: whether the object is known to be alive.
    pub fn is_marked(&self, o: &Object) -> bool {
        self.nodes.get(o.0.header.slot.get() as usize).is_none_or(|n| n.marked)
    }
    fn drain(&mut self) {
        while let Some(i) = self.work.pop() {
            let Node { start, end, .. } = self.nodes[i as usize];
            for e in start..end {
                self.reference(self.edges[e as usize]);
            }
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

/// Young objects worth a collection.
const YOUNG_MIN: usize = 20_000;

/// True when enough objects were allocated to make a collection worthwhile.
#[inline]
pub fn gc_due() -> bool {
    HEAP.with(|h| h.live.get() > h.young_at.get())
}

/// For embedders to call when they have nothing to do until `next`, if they know. Collects
/// earlier than while code runs, which in turn makes it rare that code has to wait for it.
pub fn collect_idle(next: Option<Instant>) {
    const ENOUGH: Duration = Duration::from_millis(30);
    if next.is_some_and(|t| t < Instant::now() + ENOUGH) {
        return;
    }
    let (young, all) = HEAP.with(|h| {
        h.idle.set(true);
        let new = h.live.get().saturating_sub(h.old.get());
        // Garbage among the old objects shows in the total.
        (new > YOUNG_MIN / 2, h.live.get() > h.full_at.get() / 4 * 3)
    });
    if young || all {
        collect_some(all);
    }
}

/// Growth in bytes that is worth a collection.
const MEMORY_STEP: usize = 128 << 20;

/// Lets this thread's contexts throw a `RangeError` when `used` returns more than `limit` bytes even
/// after a collection. It also makes them collect when few objects hold much memory.
pub fn limit_memory(used: fn() -> usize, limit: usize) {
    HEAP.with(|h| h.memory.set(Some(Memory { used, limit, collect_at: MEMORY_STEP.min(limit) })));
}

/// Collects when much memory came into use. True if that did not bring it below the limit.
pub(crate) fn out_of_memory() -> bool {
    let Some(mut m) = HEAP.with(|h| h.memory.get()) else { return false };
    let used = (m.used)();
    if used <= m.limit {
        m.collect_at = m.collect_at.min(m.limit);
    }
    let mut over = false;
    if used > m.collect_at {
        collect();
        let used = (m.used)();
        over = used > m.limit;
        // Beyond the limit there is some room for handling the error.
        m.collect_at = if over { used + MEMORY_STEP } else { (used * 2).max(used + MEMORY_STEP).min(m.limit) };
    }
    HEAP.with(|h| h.memory.set(Some(m)));
    over
}

/// Makes the next collection a full one, and due with the next pause.
pub(crate) fn collect_soon() {
    HEAP.with(|h| h.full_at.set(0));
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
    collect_some(true);
}

/// Collects when [`gc_due`]: the objects made since the last time, or all of them now and then.
pub(crate) fn collect_due() {
    collect_some(HEAP.with(|h| {
        let (old, limit) = (h.old.get().min(h.live.get()), h.full_at.get());
        old > if h.idle.get() { limit * 2 } else { limit }
    }));
}

fn collect_some(all: bool) {
    if HEAP.with(|h| h.collecting.replace(true) || h.dropping.get() > 0) {
        HEAP.with(|h| h.collecting.set(false));
        return;
    }
    sweep_weak_ids();
    let hosts: Vec<HostHook> = HEAP.with(|h| {
        h.hosts.borrow_mut().retain(|w| w.strong_count() > 0);
        h.hosts.borrow().iter().filter_map(|w| w.upgrade()).collect()
    });
    let mut objs: Vec<Object> = Vec::new();
    let mut t = HEAP.with(|h| {
        h.epoch.set(h.epoch.get().wrapping_add(1).max(1));
        let r = h.objects.borrow();
        let old = |i: usize| !all && r.old[i];
        let mut t = Tracer {
            marking: false,
            epoch: h.epoch.get(),
            nodes: (0..r.all.len()).map(|i| Node { marked: old(i), ..Node::default() }).collect(),
            edges: Vec::new(),
            found: Vec::new(),
            work: Vec::new(),
            marked_any: false,
        };
        for (i, w) in r.all.iter().enumerate().filter(|&(i, _)| !old(i)) {
            let Some(o) = w.upgrade().map(Object) else { continue };
            // One reference is ours.
            t.node(i, Rc::strong_count(&o.0) - 1, |t| {
                o.trace(t);
                trace_weak(&o, t);
            });
            objs.push(o);
        }
        t
    });
    hosts.iter().for_each(|h| h.count(&mut t));
    let first_found = t.nodes.len() - t.found.len();
    let mut i = 0;
    while let Some(n) = t.found.get(i).cloned() {
        t.node(first_found + i, 0, |t| n.trace(t));
        i += 1;
    }

    t.marking = true;
    let found = std::mem::take(&mut t.found);
    for i in 0..t.nodes.len() {
        if t.nodes[i].outside > 0 {
            t.reference(i as u32);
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
    // Hold everything until all garbage is cleared, then let reference counts do the rest.
    let seen = objs.len();
    let dead: Vec<Object> = objs.into_iter().filter(|o| !t.is_marked(o)).collect();
    for (n, node) in found.iter().zip(&t.nodes[first_found..]) {
        if !node.marked {
            n.clear();
        }
    }
    HEAP.with(|h| h.objects.borrow_mut().old.fill(true));
    for o in &dead {
        o.clear();
    }
    drop(found);
    let found = dead.len();
    drop(dead);
    crate::shape::sweep_shapes();
    crate::atom::sweep_atoms();
    HEAP.with(|h| {
        let live = h.live.get();
        h.old.set(live);
        // Reference counts free the rest, so look less often when there are few cycles.
        let few = found < seen / 8;
        h.young_at.set(live + if few || h.idle.get() { live.max(YOUNG_MIN * 2) } else { (live / 2).max(YOUNG_MIN) });
        if all {
            h.full_at.set((live * if few { 4 } else { 2 }).max(YOUNG_MIN * 2));
        }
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
            let mut weak = h.weak.borrow_mut();
            if let Some(WeakKey::Object(t)) = &token
                && let Some(t) = t.upgrade()
            {
                t.0.header.has_weak.set(true);
                let targets = &mut weak.entry(t.addr()).or_default().token_of;
                if targets.len() == targets.capacity() {
                    targets.retain(|t| t.strong_count() > 0);
                }
                targets.push(Rc::downgrade(&self.0));
            }
            weak.entry(self.addr()).or_default().finalizers.push((Rc::downgrade(&registry.0), held, token));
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
        let mut weak = h.weak.borrow_mut();
        // Removes them from one target. False if other registries use the token with it.
        let mut remove = |info: &mut WeakInfo| {
            dead.extend(info.finalizers.extract_if(.., |(r, _, t)| {
                std::ptr::eq(r.as_ptr(), Rc::as_ptr(&registry.0)) && t.as_ref() == Some(token)
            }));
            info.finalizers.iter().all(|(_, _, t)| t.as_ref() != Some(token))
        };
        match token {
            WeakKey::Object(t) => {
                let Some(t) = t.upgrade() else { return };
                let Some(info) = weak.get_mut(&t.addr()) else { return };
                let mut targets = std::mem::take(&mut info.token_of);
                targets.retain(|o| o.upgrade().and_then(|o| weak.get_mut(&Object(o).addr()).map(&mut remove)) == Some(false));
                weak.entry(t.addr()).or_default().token_of = targets;
            }
            // Rare enough to look at all.
            WeakKey::Symbol(_) => weak.values_mut().for_each(|info| {
                remove(info);
            }),
        }
    });
    !dead.is_empty()
}

/// Finalization callbacks that are due, of the registries that `wanted` accepts.
pub(crate) fn take_finalized(mut wanted: impl FnMut(&Object) -> bool) -> Vec<(Object, Value)> {
    HEAP.with(|h| h.finalized.borrow_mut().extract_if(.., |(registry, _)| wanted(registry)).collect())
}
