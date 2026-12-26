//! `Event` and `EventTarget`, shared with the DOM.
//!
//! Any object can receive events: `new EventTarget()` instances, and any object the embedder
//! gives the `EventTarget` prototype methods (DOM wrappers, the global object). Event paths come
//! from [`EventHooks::parent`]. Event subclasses are declared with [`define_event_class`].

use crate::event_loop;
use nw_js::heap::{Tracer, new_weak_id};
use nw_js::{Args, CONFIG, Context, Desc, ENUMERABLE, HIDDEN, Host, I, JsResult, JsStr, K, Object, Sym, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

/// Default value and conversion of an event init member.
#[derive(Clone, Copy, Debug)]
pub enum Field {
    Num(f64),
    Str(&'static str),
    Bool(bool),
    /// Any value, null by default.
    Null,
    /// Any value, undefined by default.
    Undefined,
    /// The ports of a message.
    Ports,
}
impl Field {
    fn default(self, ctx: &Context) -> Value {
        match self {
            Field::Num(n) => Value::num(n),
            Field::Str(s) => Value::str(s),
            Field::Bool(b) => b.into(),
            Field::Null => Value::Null,
            Field::Undefined => Value::Undefined,
            Field::Ports => ctx.new_array(Vec::new()).into(),
        }
    }
    fn convert(self, ctx: &mut Context, v: Value) -> JsResult<Value> {
        Ok(match self {
            Field::Num(_) => Value::num(ctx.to_number(&v)?),
            Field::Str(_) => ctx.to_string(&v)?.into(),
            Field::Bool(_) => v.truthy().into(),
            Field::Null | Field::Undefined => v,
            Field::Ports => {
                let l = ctx.iterate_to_vec(&v)?;
                if !l.iter().all(|p| p.as_object().is_some_and(|o| o.class_name() == "MessagePort")) {
                    return Err(ctx.type_error("MessageEvent constructor: eventInitDict.ports must only have instances of MessagePort."));
                }
                ctx.new_array(l).into()
            }
        })
    }
}

/// A class of events: `Event` itself or a subclass with extra read-only attributes.
pub struct EventClass {
    pub name: &'static str,
    parent: Option<Rc<EventClass>>,
    /// All attributes, inherited ones first.
    fields: Vec<(&'static str, Field)>,
    pub proto: Object,
}
impl EventClass {
    /// Whether this is the class called `name` or inherits from it.
    pub fn is(&self, name: &str) -> bool {
        self.name == name || self.parent.as_ref().is_some_and(|p| p.is(name))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Phase {
    None = 0,
    Capturing = 1,
    AtTarget = 2,
    Bubbling = 3,
}

/// Payload of event objects: `object.host::<Event>()`.
pub struct Event {
    pub ty: RefCell<JsStr>,
    pub bubbles: Cell<bool>,
    pub cancelable: Cell<bool>,
    pub composed: Cell<bool>,
    /// Made by the embedder rather than by a script.
    pub trusted: Cell<bool>,
    pub canceled: Cell<bool>,
    /// A listener ended with an error.
    pub failed: Cell<bool>,
    pub stopped: Cell<bool>,
    pub stopped_now: Cell<bool>,
    pub phase: Cell<Phase>,
    pub target: RefCell<Option<Object>>,
    pub current_target: RefCell<Option<Object>>,
    pub class: Rc<EventClass>,
    time_stamp: f64,
    in_passive: Cell<bool>,
    dispatching: Cell<bool>,
    /// From `createEvent` and not usable before `initEvent`.
    pub blank: Cell<bool>,
    path: RefCell<Vec<Object>>,
    values: RefCell<Vec<Value>>,
}
impl Event {
    pub fn is_dispatching(&self) -> bool {
        self.dispatching.get()
    }
    /// Attribute of an event subclass, such as `clientX`.
    pub fn field(&self, name: &str) -> Option<Value> {
        let i = self.class.fields.iter().position(|f| f.0 == name)?;
        self.values.borrow().get(i).cloned()
    }
    pub fn set_field(&self, name: &str, v: impl Into<Value>) {
        if let Some(i) = self.class.fields.iter().position(|f| f.0 == name) {
            let old = std::mem::replace(&mut self.values.borrow_mut()[i], v.into());
            drop(old);
        }
    }
    pub fn prevent_default(&self) {
        if self.cancelable.get() && !self.in_passive.get() {
            self.canceled.set(true);
        }
    }
}
impl Host for Event {
    fn trace(&self, t: &mut Tracer) {
        self.target.borrow().iter().for_each(|o| t.object(o));
        self.current_target.borrow().iter().for_each(|o| t.object(o));
        self.path.borrow().iter().for_each(|o| t.object(o));
        t.values(&self.values.borrow());
    }
    fn clear(&self) {
        let old = (self.target.take(), self.current_target.take(), self.path.take(), self.values.take());
        drop(old);
    }
    fn class_name(&self) -> &'static str {
        self.class.name
    }
}

struct Listener {
    ty: JsStr,
    callback: Value,
    capture: bool,
    once: bool,
    passive: bool,
    /// Set through an `onfoo` property.
    handler: bool,
    removed: Cell<bool>,
}

/// Listener storage: the payload of `new EventTarget()`, or attached weakly to other objects.
#[derive(Default)]
pub struct EventTarget {
    listeners: RefCell<Vec<Rc<Listener>>>,
    /// Gets the events after this one, see [`set_parent`].
    parent: RefCell<Option<Object>>,
}
impl Host for EventTarget {
    fn trace(&self, t: &mut Tracer) {
        // Each Rc is shared only while a dispatch runs, and then counts once.
        self.listeners.borrow().iter().for_each(|l| t.value(&l.callback));
        if let Some(p) = &*self.parent.borrow() {
            t.object(p);
        }
    }
    fn clear(&self) {
        let old = (self.listeners.take(), self.parent.take());
        drop(old);
    }
    fn class_name(&self) -> &'static str {
        "EventTarget"
    }
}

/// Lets an embedder take part in dispatch.
/// What an object on the path of an event gets to see.
pub struct Seen {
    pub target: Object,
    pub related: Option<Value>,
}
pub trait EventHooks {
    /// The next object on the event's path: a node's parent, then the document, the window.
    fn parent(&self, _ctx: &mut Context, _target: &Object, _event: &Object) -> Option<Object> {
        None
    }
    /// `target` and `relatedTarget` as each object on the path sees them, if that differs.
    fn adjust(&self, _path: &[Object], _event: &Object) -> Option<Vec<Seen>> {
        None
    }
    /// Whether listeners for `ty` on `target` cannot prevent the default unless they ask for it.
    fn is_passive(&self, _target: &Object, _ty: &str) -> bool {
        false
    }
    /// Whether listeners on `from` find `item` in `composedPath()`.
    fn is_visible(&self, _item: &Object, _from: &Object) -> bool {
        true
    }
    /// Runs before any listener. `path` starts with the target.
    fn before_dispatch(&self, _ctx: &mut Context, _path: &[Object], _event: &Object) {}
    /// Runs after all listeners, for default actions. `canceled` tells whether one of them
    /// called `preventDefault`.
    fn after_dispatch(&self, _ctx: &mut Context, _path: &[Object], _event: &Object, _canceled: bool) {}
}

struct State {
    weak_id: u64,
    classes: RefCell<HashMap<&'static str, Rc<EventClass>>>,
    hooks: RefCell<Option<Rc<dyn EventHooks>>>,
    target_proto: Object,
    start: Instant,
    /// `window.event`
    current: RefCell<Option<Object>>,
}

fn state(ctx: &mut Context) -> Rc<State> {
    match ctx.data::<State>() {
        Some(s) => s,
        None => {
            install(ctx);
            ctx.data::<State>().unwrap_or_else(|| unreachable!("installed above"))
        }
    }
}

/// Replaces the dispatch hooks.
pub fn set_event_hooks(ctx: &mut Context, hooks: Rc<dyn EventHooks>) {
    *state(ctx).hooks.borrow_mut() = Some(hooks);
}
/// `EventTarget.prototype`, for the prototype chain of DOM objects.
pub fn event_target_proto(ctx: &mut Context) -> Object {
    state(ctx).target_proto.clone()
}
/// Milliseconds since the context's time origin, as in `performance.now()`.
pub fn now(ctx: &mut Context) -> f64 {
    state(ctx).start.elapsed().as_nanos() as f64 / 1e6
}
/// When [`now`] was zero.
pub fn time_origin(ctx: &mut Context) -> Instant {
    state(ctx).start
}

// ---------------------------------------------------------------- targets and listeners

/// Where the listeners of `o` live, if any were ever added.
fn storage(st: &State, o: &Object) -> Option<Object> {
    if o.host::<EventTarget>().is_some() {
        return Some(o.clone());
    }
    match o.weak_get(st.weak_id) {
        Some(Value::Object(s)) => Some(s),
        _ => None,
    }
}
fn storage_or_new(ctx: &mut Context, o: &Object) -> Object {
    let st = state(ctx);
    if let Some(s) = storage(&st, o) {
        return s;
    }
    let s = ctx.new_host(EventTarget::default(), st.target_proto.clone());
    o.weak_set(st.weak_id, Value::Object(s.clone()));
    s
}
fn with_listeners<R>(storage: &Object, f: impl FnOnce(&mut Vec<Rc<Listener>>) -> R) -> Option<R> {
    storage.host::<EventTarget>().map(|t| f(&mut t.listeners.borrow_mut()))
}

/// Whether `o` has a listener or handler for `ty`.
pub fn has_listeners(ctx: &mut Context, o: &Object, ty: &str) -> bool {
    storage(&state(ctx), o).is_some_and(|s| with_listeners(&s, |l| l.iter().any(|l| l.ty.eq_str(ty))) == Some(true))
}

/// A listener or handler, for debuggers.
pub struct ListenerInfo {
    pub ty: JsStr,
    pub callback: Value,
    pub options: ListenerOptions,
}
pub fn listeners(ctx: &mut Context, o: &Object) -> Vec<ListenerInfo> {
    let info = |l: &Rc<Listener>| {
        let options = ListenerOptions { capture: l.capture, once: l.once, passive: l.passive };
        ListenerInfo { ty: l.ty.clone(), callback: l.callback.clone(), options }
    };
    storage(&state(ctx), o).and_then(|s| with_listeners(&s, |l| l.iter().map(info).collect())).unwrap_or_default()
}

/// Options of [`add_listener`].
#[derive(Clone, Copy, Default, Debug)]
pub struct ListenerOptions {
    pub capture: bool,
    pub once: bool,
    pub passive: bool,
}

/// `target.addEventListener(ty, callback, options)`. The callback may be a function or an
/// object with `handleEvent`; use [`Context::new_closure`] for Rust listeners.
pub fn add_listener(ctx: &mut Context, target: &Object, ty: &str, callback: &Object, o: ListenerOptions) {
    add(ctx, target, JsStr::from(ty), callback.into(), o);
}
fn add(ctx: &mut Context, target: &Object, ty: JsStr, callback: Value, o: ListenerOptions) {
    let s = storage_or_new(ctx, target);
    with_listeners(&s, |list| {
        let known = |l: &Rc<Listener>| {
            !l.handler && l.ty == ty && l.capture == o.capture && l.callback.strict_eq(&callback)
        };
        if !list.iter().any(known) {
            let ListenerOptions { capture, once, passive } = o;
            list.push(Rc::new(Listener { ty, callback, capture, once, passive, handler: false, removed: Cell::new(false) }));
        }
    });
}
pub fn remove_listener(ctx: &mut Context, target: &Object, ty: &str, callback: &Object, capture: bool) {
    remove(ctx, target, &JsStr::from(ty), &callback.into(), capture);
}
fn remove(ctx: &mut Context, target: &Object, ty: &JsStr, callback: &Value, capture: bool) {
    let Some(s) = storage(&state(ctx), target) else { return };
    let old = with_listeners(&s, |list| {
        let i = list
            .iter()
            .position(|l| !l.handler && l.ty == *ty && l.capture == capture && l.callback.strict_eq(callback))?;
        Some(list.remove(i))
    });
    if let Some(Some(l)) = old {
        l.removed.set(true);
    }
}

/// The `onfoo` handler for event type `ty`, or null.
pub fn handler(ctx: &mut Context, target: &Object, ty: &str) -> Value {
    storage(&state(ctx), target)
        .and_then(|s| with_listeners(&s, |l| l.iter().find(|l| l.handler && l.ty.eq_str(ty)).map(|l| l.callback.clone())))
        .flatten()
        .unwrap_or(Value::Null)
}
/// Sets the `onfoo` handler; anything but an object removes it. A replaced handler keeps its
/// place among the listeners.
pub fn set_handler(ctx: &mut Context, target: &Object, ty: &str, v: &Value) {
    let callback = if v.is_object() { v.clone() } else { Value::Null };
    if callback.is_null() && storage(&state(ctx), target).is_none() {
        return;
    }
    let s = storage_or_new(ctx, target);
    let new = Rc::new(Listener {
        ty: JsStr::from(ty),
        callback,
        capture: false,
        once: false,
        passive: false,
        handler: true,
        removed: Cell::new(false),
    });
    let old = with_listeners(&s, |list| {
        let i = list.iter().position(|l| l.handler && l.ty == new.ty);
        match i {
            Some(i) if new.callback.is_null() => Some(list.remove(i)),
            Some(i) => Some(std::mem::replace(&mut list[i], new)),
            None => {
                if !new.callback.is_null() {
                    list.push(new);
                }
                None
            }
        }
    });
    if let Some(Some(l)) = old {
        l.removed.set(true);
    }
}
/// Events at `target`, a `new EventTarget()`, go on to `parent`.
pub fn set_parent(target: &Object, parent: Object) {
    if let Some(t) = target.host::<EventTarget>() {
        set(&t.parent, Some(parent));
    }
}
/// Defines `onfoo` accessors on `proto` for the given event types.
pub fn define_handlers(ctx: &mut Context, proto: &Object, types: &[&str]) {
    for ty in types {
        let name = format!("on{}", ty.to_ascii_lowercase());
        let get = ctx.new_data_function(&name, 0, |ctx, this, _, data| {
            let (o, ty) = (this_target(ctx, this)?, data.at(0).as_str().map(|s| s.to_string()).unwrap_or_default());
            Ok(handler(ctx, &o, &ty))
        }, vec![Value::str(ty)]);
        let set = ctx.new_data_function(&name, 1, |ctx, this, args, data| {
            let (o, ty) = (this_target(ctx, this)?, data.at(0).as_str().map(|s| s.to_string()).unwrap_or_default());
            set_handler(ctx, &o, &ty, args.at(0));
            Ok(Value::Undefined)
        }, vec![Value::str(ty)]);
        let d = Desc::accessor(Some(get), Some(set), CONFIG | ENUMERABLE);
        let _ = ctx.define_or_throw(proto, name.as_str(), d);
    }
}

// ---------------------------------------------------------------- dispatch

/// Sends `event` along its path. Returns false when a listener called `preventDefault`.
/// Listener errors are reported as uncaught.
pub fn dispatch(ctx: &mut Context, target: &Object, event: &Object) -> bool {
    let st = state(ctx);
    let Some(ev) = event.host::<Event>() else { return true };
    let hooks = st.hooks.borrow().clone();
    ev.dispatching.set(true);
    set(&ev.target, Some(target.clone()));
    let mut path = vec![target.clone()];
    while let Some(p) = path.last().and_then(|last| last.host::<EventTarget>()?.parent.borrow().clone()) {
        path.push(p);
    }
    if let Some(h) = &hooks {
        while let Some(p) = path.last().and_then(|last| h.parent(ctx, last, event)) {
            path.push(p);
        }
        h.before_dispatch(ctx, &path, event);
    }
    let old = ev.path.replace(path.clone());
    drop(old);
    let seen = hooks.as_ref().and_then(|h| h.adjust(&path, event));
    let is_target = |i: usize| seen.as_ref().map_or(i == 0, |s| s[i].target == path[i]);
    let show = |i: usize| {
        let Some(s) = &seen else { return };
        set(&ev.target, Some(s[i].target.clone()));
        if let Some(r) = &s[i].related {
            ev.set_field("relatedTarget", r.clone());
        }
    };
    for i in (0..path.len()).rev() {
        show(i);
        let phase = if is_target(i) { Phase::AtTarget } else { Phase::Capturing };
        invoke(ctx, ev, event, &path[i], storage(&st, &path[i]), phase, true);
    }
    for (i, target) in path.iter().enumerate() {
        if !is_target(i) && !ev.bubbles.get() {
            continue;
        }
        show(i);
        let phase = if is_target(i) { Phase::AtTarget } else { Phase::Bubbling };
        invoke(ctx, ev, event, target, storage(&st, target), phase, false);
    }
    show(path.len() - 1);
    // Nobody outside gets to see what is in a shadow tree.
    let global = ctx.global();
    let hidden = |o: &Object| hooks.as_ref().is_some_and(|h| !h.is_visible(o, &global));
    if ev.target.borrow().as_ref().is_some_and(hidden) {
        set(&ev.target, None);
        ev.set_field("relatedTarget", Value::Null);
    }
    ev.phase.set(Phase::None);
    set(&ev.current_target, None);
    let old = ev.path.take();
    drop(old);
    ev.dispatching.set(false);
    ev.stopped.set(false);
    ev.stopped_now.set(false);
    let canceled = ev.canceled.get();
    if let Some(h) = hooks {
        h.after_dispatch(ctx, &path, event, canceled);
    }
    !canceled
}
fn set(cell: &RefCell<Option<Object>>, v: Option<Object>) {
    let old = cell.replace(v);
    drop(old);
}

fn invoke(ctx: &mut Context, ev: &Event, event: &Object, target: &Object, store: Option<Object>, phase: Phase, capture: bool) {
    let Some(store) = store else { return };
    if ev.stopped.get() {
        return;
    }
    let mut ty = ev.ty.borrow().clone();
    let find = |ty: &JsStr| -> Vec<_> {
        with_listeners(&store, |l| l.iter().filter(|l| l.capture == capture && l.ty == *ty).cloned().collect()).unwrap_or_default()
    };
    let mut list = find(&ty);
    let old_name = ev.trusted.get().then(|| prefixed(&ty)).flatten().filter(|_| list.is_empty());
    let new_name = old_name.map(|name| {
        let new = std::mem::replace(&mut ty, JsStr::from(name));
        *ev.ty.borrow_mut() = ty.clone();
        list = find(&ty);
        new
    });
    ev.phase.set(phase);
    let st = state(ctx);
    if !list.is_empty() {
        set(&ev.current_target, Some(target.clone()));
    }
    let global = ctx.global();
    let hidden = st.hooks.borrow().as_ref().is_some_and(|h| !h.is_visible(target, &global));
    let around = st.current.replace((!hidden).then(|| event.clone()));
    for l in list {
        if l.removed.get() {
            continue;
        }
        if l.callback.as_object().is_some_and(Object::is_from_closed_realm) {
            continue;
        }
        if l.once {
            remove(ctx, target, &ty, &l.callback, capture);
        }
        ev.in_passive.set(l.passive);
        event_loop::enter(ctx, |ctx| call_listener(ctx, ev, event, target, &l).inspect_err(|_| ev.failed.set(true)));
        ev.in_passive.set(false);
        if ev.stopped_now.get() {
            break;
        }
    }
    set(&st.current, around);
    if let Some(name) = new_name {
        *ev.ty.borrow_mut() = name;
    }
}
/// What some events were called before they were standard. Listeners with such a name get them if
/// there is none with the new one.
fn prefixed(ty: &JsStr) -> Option<&'static str> {
    [
        ("animationend", "webkitAnimationEnd"),
        ("animationiteration", "webkitAnimationIteration"),
        ("animationstart", "webkitAnimationStart"),
        ("transitionend", "webkitTransitionEnd"),
    ]
    .into_iter()
    .find(|(new, _)| ty.eq_str(new))
    .map(|p| p.1)
}
fn call_listener(ctx: &mut Context, ev: &Event, event: &Object, target: &Object, l: &Listener) -> JsResult<()> {
    if !l.handler {
        return match &l.callback {
            f if f.is_callable() => ctx.call(f, &target.into(), &[event.into()]).map(drop),
            o => ctx.invoke(o, "handleEvent", &[event.into()]).map(drop),
        };
    }
    if !l.callback.is_callable() {
        return Ok(());
    }
    // `window.onerror` takes the parts of the event and cancels by returning true.
    if ev.class.name == "ErrorEvent" && *target == ctx.global() {
        let args = ["message", "filename", "lineno", "colno", "error"].map(|f| ev.field(f).unwrap_or_default());
        let r = ctx.call(&l.callback, &target.into(), &args)?;
        if r.strict_eq(&Value::TRUE) {
            ev.prevent_default();
        }
    } else {
        let r = ctx.call(&l.callback, &target.into(), &[event.into()])?;
        // Any answer of `onbeforeunload` is a wish to stay.
        if r.strict_eq(&Value::FALSE) || ev.class.name == "BeforeUnloadEvent" && !r.is_nullish() {
            ev.prevent_default();
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- creating events

#[derive(Clone, Copy, Default, Debug)]
pub struct EventInit {
    pub bubbles: bool,
    pub cancelable: bool,
    pub composed: bool,
}

/// Trusted event of a class made with [`define_event_class`] (or `"Event"`).
pub fn new_event(ctx: &mut Context, class: &str, ty: &str, init: EventInit, fields: &[(&str, Value)]) -> Object {
    let st = state(ctx);
    let class = st.classes.borrow().get(class).cloned();
    let class = class.unwrap_or_else(|| st.classes.borrow()["Event"].clone());
    let proto = class.proto.clone();
    let o = make(ctx, class, proto, JsStr::from(ty));
    if let Some(ev) = o.host::<Event>() {
        ev.trusted.set(true);
        ev.bubbles.set(init.bubbles);
        ev.cancelable.set(init.cancelable);
        ev.composed.set(init.composed);
        for (k, v) in fields {
            ev.set_field(k, v.clone());
        }
    }
    o
}
/// Creates an event and dispatches it; false when canceled.
pub fn fire(ctx: &mut Context, target: &Object, class: &str, ty: &str, init: EventInit, fields: &[(&str, Value)]) -> bool {
    let e = new_event(ctx, class, ty, init, fields);
    dispatch(ctx, target, &e)
}
fn make(ctx: &mut Context, class: Rc<EventClass>, proto: Object, ty: JsStr) -> Object {
    let values = class.fields.iter().map(|f| f.1.default(ctx)).collect();
    let ev = Event {
        ty: RefCell::new(ty),
        bubbles: Cell::default(),
        cancelable: Cell::default(),
        composed: Cell::default(),
        trusted: Cell::default(),
        canceled: Cell::default(),
        failed: Cell::default(),
        stopped: Cell::default(),
        stopped_now: Cell::default(),
        phase: Cell::new(Phase::None),
        target: RefCell::default(),
        current_target: RefCell::default(),
        class,
        time_stamp: now(ctx),
        in_passive: Cell::default(),
        dispatching: Cell::default(),
        blank: Cell::default(),
        path: RefCell::default(),
        values: RefCell::new(values),
    };
    ctx.new_host(ev, proto)
}

/// Defines a global event class such as `MouseEvent` with read-only attributes that the
/// constructor's init object may set. Returns its prototype. `parent` must exist.
pub fn define_event_class(ctx: &mut Context, name: &'static str, parent: &str, fields: &[(&'static str, Field)]) -> Object {
    let st = state(ctx);
    let parent = st.classes.borrow().get(parent).cloned();
    define_class(ctx, &st, name, parent, fields)
}
fn define_class(ctx: &mut Context, st: &State, name: &'static str, parent: Option<Rc<EventClass>>, own: &[(&'static str, Field)]) -> Object {
    let proto = ctx.new_object_with_proto(Some(match &parent {
        Some(p) => p.proto.clone(),
        None => ctx.intr(I::ObjectP),
    }));
    let mut fields = parent.as_ref().map(|p| p.fields.clone()).unwrap_or_default();
    for (name, f) in own {
        fields.push((name, *f));
        let get = ctx.new_data_function(name, 0, |ctx, this, _, data| {
            let name = data.at(0).as_str().map(|s| s.to_string()).unwrap_or_default();
            Ok(this_event(ctx, this, |ev| ev.field(&name))?.unwrap_or_default())
        }, vec![Value::str(name)]);
        let _ = ctx.define_or_throw(&proto, *name, Desc::accessor(Some(get), None, CONFIG | ENUMERABLE));
    }
    let class = Rc::new(EventClass { name, parent: parent.clone(), fields, proto: proto.clone() });
    st.classes.borrow_mut().insert(name, class.clone());
    // Weak, as the garbage collector does not see what closures hold.
    let class = Rc::downgrade(&class);
    let ctor = ctx.new_ctor_closure(name, 1, Rc::new(move |ctx, args, nt| match class.upgrade() {
        Some(class) => construct(ctx, &class, args, nt),
        None => Err(ctx.type_error("The context is gone")),
    }));
    ctx.link_class(&ctor, &proto);
    ctx.def(&proto, Sym::ToStringTag, name, CONFIG);
    let global = ctx.global();
    if let Some(p) = parent
        && let Ok(Value::Object(pc)) = ctx.get(&p.proto, K::constructor)
    {
        let _ = ctx.set_proto(&ctor, Some(pc));
    }
    ctx.def(&global, name, &ctor, HIDDEN);
    proto
}
fn construct(ctx: &mut Context, class: &Rc<EventClass>, args: &[Value], nt: Option<&Object>) -> JsResult<Value> {
    let Some(nt) = nt else {
        return Err(ctx.type_error(&format!("Class constructor {} cannot be invoked without 'new'", class.name)));
    };
    if args.is_empty() {
        return Err(ctx.type_error(&format!("Failed to construct '{}': 1 argument required", class.name)));
    }
    let ty = ctx.to_string(&args[0])?;
    let proto = match ctx.get(nt, K::prototype)? {
        Value::Object(p) => p,
        _ => class.proto.clone(),
    };
    let o = make(ctx, class.clone(), proto, ty);
    if let (Value::Object(init), Some(ev)) = (args.at(1), o.host::<Event>()) {
        for (name, cell) in [("bubbles", &ev.bubbles), ("cancelable", &ev.cancelable), ("composed", &ev.composed)] {
            cell.set(ctx.get(init, name)?.truthy());
        }
        for (i, (name, f)) in class.fields.iter().enumerate() {
            let v = ctx.get(init, *name)?;
            if !v.is_undefined() {
                let v = f.convert(ctx, v)?;
                let old = std::mem::replace(&mut ev.values.borrow_mut()[i], v);
                drop(old);
            }
        }
    }
    Ok(o.into())
}

// ---------------------------------------------------------------- JS interface

fn this_event<R>(ctx: &mut Context, this: &Value, f: impl FnOnce(&Event) -> R) -> JsResult<R> {
    match this.as_object().and_then(|o| o.host::<Event>()) {
        Some(ev) => Ok(f(ev)),
        None => Err(ctx.type_error("Illegal invocation: not an Event")),
    }
}
/// For methods returning undefined.
fn event_do(ctx: &mut Context, this: &Value, f: impl FnOnce(&Event)) -> JsResult<Value> {
    this_event(ctx, this, f)?;
    Ok(Value::Undefined)
}
fn this_target(ctx: &mut Context, this: &Value) -> JsResult<Object> {
    match this {
        Value::Object(o) => Ok(o.clone()),
        // Bare `addEventListener(...)`.
        Value::Undefined | Value::Null => Ok(ctx.global()),
        _ => Err(ctx.type_error("Illegal invocation: not an EventTarget")),
    }
}

fn js_options(ctx: &mut Context, v: &Value, passive: bool) -> JsResult<(ListenerOptions, Option<Object>)> {
    let Value::Object(o) = v else {
        return Ok((ListenerOptions { capture: v.truthy(), once: false, passive }, None));
    };
    let opts = ListenerOptions {
        capture: ctx.get(o, "capture")?.truthy(),
        once: ctx.get(o, "once")?.truthy(),
        passive: match ctx.get(o, "passive")? {
            Value::Undefined => passive,
            v => v.truthy(),
        },
    };
    let signal = match ctx.get(o, "signal")? {
        Value::Undefined => None,
        Value::Object(s) => Some(s),
        _ => return Err(ctx.type_error("Member signal is not of type AbortSignal")),
    };
    Ok((opts, signal))
}
fn add_event_listener(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let target = this_target(ctx, this)?;
    let ty = ctx.to_string(args.at(0))?;
    let passive = state(ctx).hooks.borrow().as_ref().is_some_and(|h| h.is_passive(&target, &ty.to_string()));
    let (opts, signal) = js_options(ctx, args.at(2), passive)?;
    if !args.at(1).is_object() {
        if args.at(1).is_nullish() {
            return Ok(Value::Undefined);
        }
        return Err(ctx.type_error("The listener must be a function or an object"));
    }
    if let Some(s) = signal {
        if ctx.get(&s, "aborted")?.truthy() {
            return Ok(Value::Undefined);
        }
        let data = vec![(&target).into(), ty.clone().into(), args.at(1).clone(), opts.capture.into()];
        let off = ctx.new_data_function("", 0, |ctx, _, _, d| {
            if let (Value::Object(t), Value::String(ty)) = (d.at(0), d.at(1)) {
                remove(ctx, t, ty, d.at(2), d.at(3).truthy());
            }
            Ok(Value::Undefined)
        }, data);
        add_listener(ctx, &s, "abort", &off, ListenerOptions { once: true, ..Default::default() });
    }
    add(ctx, &target, ty, args.at(1).clone(), opts);
    Ok(Value::Undefined)
}
fn remove_event_listener(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let target = this_target(ctx, this)?;
    let ty = ctx.to_string(args.at(0))?;
    let capture = match args.at(2) {
        Value::Object(o) => ctx.get(o, "capture")?.truthy(),
        v => v.truthy(),
    };
    remove(ctx, &target, &ty, args.at(1), capture);
    Ok(Value::Undefined)
}
fn dispatch_event(ctx: &mut Context, this: &Value, args: &[Value]) -> JsResult<Value> {
    let target = this_target(ctx, this)?;
    let ready = args.at(0).as_object().filter(|o| o.host::<Event>().is_some_and(|e| !e.dispatching.get() && !e.blank.get()));
    let Some(e) = ready else {
        if args.at(0).as_object().is_some_and(|o| o.host::<Event>().is_some()) {
            return Err(crate::util::dom_exception(ctx, "InvalidStateError", "The event is already being dispatched, or not initialized."));
        }
        return Err(ctx.type_error("Failed to execute 'dispatchEvent': parameter 1 is not of type 'Event'"));
    };
    if let Some(ev) = e.host::<Event>() {
        ev.trusted.set(false);
    }
    Ok(dispatch(ctx, &target, e).into())
}

/// Makes the global object an event target with `addEventListener` and the usual handlers, as in
/// windows and workers. Node-style contexts do without.
pub fn install_global(ctx: &mut Context) {
    let g = ctx.global();
    ctx.methods(&g, &[
        ("addEventListener", 2, add_event_listener),
        ("removeEventListener", 2, remove_event_listener),
        ("dispatchEvent", 1, dispatch_event),
    ]);
    ctx.accessor(&g, "event", Some(|ctx, _, _| Ok(state(ctx).current.borrow().as_ref().map_or(Value::Undefined, Value::from))), Some(|ctx, _, args| {
        // A script may have a variable of this name.
        ctx.def(&ctx.global(), "event", args.at(0).clone(), nw_js::ALL);
        Ok(Value::Undefined)
    }), CONFIG | ENUMERABLE);
    define_handlers(ctx, &g, &["error", "unhandledrejection", "message", "messageerror"]);
}

pub(crate) fn install(ctx: &mut Context) {
    if ctx.data::<State>().is_some() {
        return;
    }
    let target_proto = ctx.new_object();
    let st = Rc::new(State {
        weak_id: new_weak_id(),
        classes: RefCell::default(),
        hooks: RefCell::default(),
        target_proto: target_proto.clone(),
        start: Instant::now(),
        current: RefCell::default(),
    });
    ctx.set_data(st.clone());
    let ctor = ctx.new_ctor("EventTarget", 0, |ctx, _, nt| {
        let Some(nt) = nt else {
            return Err(ctx.type_error("Class constructor EventTarget cannot be invoked without 'new'"));
        };
        let proto = match ctx.get(nt, K::prototype)? {
            Value::Object(p) => p,
            _ => state(ctx).target_proto.clone(),
        };
        Ok(ctx.new_host(EventTarget::default(), proto).into())
    });
    ctx.link_class(&ctor, &target_proto);
    ctx.def(&target_proto, Sym::ToStringTag, "EventTarget", CONFIG);
    ctx.methods(&target_proto, &[
        ("addEventListener", 2, add_event_listener),
        ("removeEventListener", 2, remove_event_listener),
        ("dispatchEvent", 1, dispatch_event),
    ]);
    let global = ctx.global();
    ctx.def(&global, "EventTarget", &ctor, HIDDEN);

    let proto = define_class(ctx, &st, "Event", None, &[]);
    macro_rules! getters {
        ($($name:literal => |$ev:ident| $e:expr),* $(,)?) => {
            $(ctx.accessor(&proto, $name, Some(|ctx, this, _| this_event(ctx, this, |$ev| Value::from($e))), None, CONFIG | ENUMERABLE);)*
        };
    }
    getters! {
        "type" => |ev| ev.ty.borrow().clone(),
        "bubbles" => |ev| ev.bubbles.get(),
        "cancelable" => |ev| ev.cancelable.get(),
        "composed" => |ev| ev.composed.get(),
        "isTrusted" => |ev| ev.trusted.get(),
        "defaultPrevented" => |ev| ev.canceled.get(),
        "eventPhase" => |ev| ev.phase.get() as i32,
        "timeStamp" => |ev| ev.time_stamp,
        "target" => |ev| or_null(&ev.target),
        "srcElement" => |ev| or_null(&ev.target),
        "currentTarget" => |ev| or_null(&ev.current_target),
    }
    ctx.accessor(&proto, "returnValue",
        Some(|ctx, this, _| this_event(ctx, this, |ev| (!ev.canceled.get()).into())),
        Some(|ctx, this, args| event_do(ctx, this, |ev| if !args.at(0).truthy() { ev.prevent_default() })),
        CONFIG | ENUMERABLE);
    ctx.accessor(&proto, "cancelBubble",
        Some(|ctx, this, _| this_event(ctx, this, |ev| ev.stopped.get().into())),
        Some(|ctx, this, args| event_do(ctx, this, |ev| if args.at(0).truthy() { ev.stopped.set(true) })),
        CONFIG | ENUMERABLE);
    ctx.methods(&proto, &[
        ("preventDefault", 0, |ctx, this, _| event_do(ctx, this, Event::prevent_default)),
        ("stopPropagation", 0, |ctx, this, _| event_do(ctx, this, |ev| ev.stopped.set(true))),
        ("stopImmediatePropagation", 0, |ctx, this, _| {
            event_do(ctx, this, |ev| {
                ev.stopped.set(true);
                ev.stopped_now.set(true);
            })
        }),
        ("composedPath", 0, |ctx, this, _| {
            let hooks = state(ctx).hooks.borrow().clone();
            let path = this_event(ctx, this, |ev| {
                let from = ev.current_target.borrow();
                let visible = |o: &&Object| hooks.as_ref().zip(from.as_ref()).is_none_or(|(h, from)| h.is_visible(o, from));
                ev.path.borrow().iter().filter(visible).map(Value::from).collect()
            })?;
            Ok(ctx.new_array(path).into())
        }),
        ("initEvent", 1, |ctx, this, args| {
            if args.is_empty() {
                return Err(ctx.type_error("Failed to execute 'initEvent' on 'Event': 1 argument required"));
            }
            let ty = ctx.to_string(args.at(0))?;
            event_do(ctx, this, |ev| {
                if !ev.dispatching.get() {
                    *ev.ty.borrow_mut() = ty;
                    set(&ev.target, None);
                    for flag in [&ev.blank, &ev.trusted, &ev.stopped, &ev.stopped_now] {
                        flag.set(false);
                    }
                    ev.bubbles.set(args.at(1).truthy());
                    ev.cancelable.set(args.at(2).truthy());
                    ev.canceled.set(false);
                }
            })
        }),
    ]);
    if let Ok(Value::Object(ctor)) = ctx.get(&proto, K::constructor) {
        for (name, v) in [("NONE", 0), ("CAPTURING_PHASE", 1), ("AT_TARGET", 2), ("BUBBLING_PHASE", 3)] {
            ctx.def(&ctor, name, v, ENUMERABLE);
            ctx.def(&proto, name, v, ENUMERABLE);
        }
    }
    use Field::*;
    let p = define_event_class(ctx, "CustomEvent", "Event", &[("detail", Null)]);
    ctx.method(&p, "initCustomEvent", 1, |ctx, this, args| {
        ctx.invoke(this, "initEvent", args)?;
        event_do(ctx, this, |ev| if !ev.dispatching.get() {
            ev.set_field("detail", args.get(3).cloned().unwrap_or(Value::Null))
        })
    });
    define_event_class(ctx, "MessageEvent", "Event", &[
        ("data", Null), ("origin", Str("")), ("lastEventId", Str("")), ("source", Null), ("ports", Ports),
    ]);
    define_event_class(ctx, "ErrorEvent", "Event", &[
        ("message", Str("")), ("filename", Str("")), ("lineno", Num(0.0)), ("colno", Num(0.0)), ("error", Undefined),
    ]);
    define_event_class(ctx, "PromiseRejectionEvent", "Event", &[("promise", Undefined), ("reason", Undefined)]);
    define_event_class(ctx, "CloseEvent", "Event", &[("wasClean", Bool(false)), ("code", Num(0.0)), ("reason", Str(""))]);
    define_event_class(ctx, "ProgressEvent", "Event", &[
        ("lengthComputable", Bool(false)), ("loaded", Num(0.0)), ("total", Num(0.0)),
    ]);
}
fn or_null(o: &RefCell<Option<Object>>) -> Value {
    o.borrow().as_ref().map_or(Value::Null, Value::from)
}
