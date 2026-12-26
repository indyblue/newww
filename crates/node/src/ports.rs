//! `MessagePort`, `MessageChannel` and `BroadcastChannel`. A [`PortCore`] can move to another thread and be wrapped
//! there; messages are structured clones.

use crate::clone::{self, Message};
use crate::event_loop::{EventLoop, Sender};
use crate::events::{self, EventInit};
use nw_js::{Args, CONFIG, Context, HIDDEN, Host, JsResult, Object, Sym, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

#[derive(Default)]
struct Inbox {
    queue: VecDeque<Message>,
    /// Told once per message, and once on closing, while the owner is listening.
    wake: Option<Sender<()>>,
    closed: bool,
}
type Side = Arc<Mutex<Inbox>>;
fn lock(s: &Side) -> MutexGuard<'_, Inbox> {
    s.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One end of a channel, not tied to a context.
pub struct PortCore {
    mine: Side,
    peer: Side,
}

/// Two connected ports.
pub fn pair() -> (PortCore, PortCore) {
    let (a, b) = (Side::default(), Side::default());
    (PortCore { mine: a.clone(), peer: b.clone() }, PortCore { mine: b, peer: a })
}

impl PortCore {
    pub fn post(&self, m: Message) {
        let mut q = lock(&self.peer);
        if !q.closed {
            q.queue.push_back(m);
            if let Some(w) = &q.wake {
                w.send(());
            }
        }
    }
    pub fn close(&self) {
        for side in [&self.mine, &self.peer] {
            let mut q = lock(side);
            q.closed = true;
            if let Some(w) = &q.wake {
                w.send(());
            }
        }
    }
}

/// Also when a message that carries it gets lost.
impl Drop for PortCore {
    fn drop(&mut self) {
        self.close();
    }
}

/// Payload of a JS `MessagePort`. The core is None once transferred or closed.
struct Port {
    core: RefCell<Option<PortCore>>,
    /// The channel of the event loop that hears about messages and closing.
    started: Cell<Option<u64>>,
    /// Whether to hand out messages, or only to watch for the end.
    delivers: Cell<bool>,
    refed: Cell<bool>,
    /// Set for a `BroadcastChannel`.
    group: Option<String>,
}
impl Host for Port {
    fn class_name(&self) -> &'static str {
        "MessagePort"
    }
}

struct PortProto(Object);

pub fn is_port(o: &Object) -> bool {
    o.host::<Port>().is_some_and(|p| p.group.is_none() && p.core.borrow().is_some())
}
/// Takes the core out for a transfer.
pub(crate) fn take(o: &Object) -> Option<PortCore> {
    let core = o.host::<Port>()?.core.take()?;
    lock(&core.mine).wake = None;
    Some(core)
}
/// Takes a waiting message, for `receiveMessageOnPort`.
pub(crate) fn poll(v: &Value) -> Option<Message> {
    let p = v.as_object()?.host::<Port>()?;
    let core = p.core.borrow();
    lock(&core.as_ref()?.mine).queue.pop_front()
}
/// JS object for a port.
pub fn wrap(ctx: &mut Context, core: PortCore) -> Object {
    let proto = proto(ctx);
    ctx.new_host(Port { core: RefCell::new(Some(core)), started: Cell::new(None), delivers: Cell::new(false), refed: Cell::new(false), group: None }, proto)
}

fn set_ref(ctx: &mut Context, p: &Port, on: bool) {
    if p.refed.replace(on) != on {
        let l = EventLoop::of(ctx);
        if on { l.add_ref() } else { l.drop_ref() }
    }
}
fn this_port<'a>(ctx: &mut Context, this: &'a Value) -> JsResult<(&'a Object, &'a Port)> {
    match this.as_object().and_then(|o| Some((o, o.host::<Port>()?))) {
        Some(p) => Ok(p),
        None => Err(ctx.type_error("Illegal invocation: not a MessagePort")),
    }
}
fn start(ctx: &mut Context, o: &Object, p: &Port) {
    if p.delivers.get() || p.core.borrow().is_none() {
        return;
    }
    p.delivers.set(true);
    // Those that came while only the end was watched for have been announced in vain.
    stop(ctx, p);
    listen(ctx, o, p);
    set_ref(ctx, p, true);
}
/// Lets a port that hands out no messages yet have its `close` event.
pub(crate) fn watch(ctx: &mut Context, v: &Value) {
    if let Some((o, p)) = v.as_object().and_then(|o| Some((o, o.host::<Port>()?)))
        && p.started.get().is_none()
        && p.core.borrow().is_some()
    {
        listen(ctx, o, p);
    }
}
fn listen(ctx: &mut Context, o: &Object, p: &Port) {
    let l = EventLoop::of(ctx);
    let port = o.clone();
    // The handler keeps the port alive until it is closed or transferred.
    let tx = l.channel(move |ctx, ()| receive(ctx, &port));
    p.started.set(Some(tx.id()));
    if let Some(core) = &*p.core.borrow() {
        let mut q = lock(&core.mine);
        (0..q.queue.len() + q.closed as usize).for_each(|_| tx.send(()));
        q.wake = Some(tx);
    }
}
fn stop(ctx: &mut Context, p: &Port) {
    set_ref(ctx, p, false);
    if let Some(id) = p.started.take() {
        EventLoop::of(ctx).close(id);
    }
}
fn receive(ctx: &mut Context, o: &Object) {
    let Some(p) = o.host::<Port>() else { return };
    let next = p.core.borrow().as_ref().map(|c| {
        let mut q = lock(&c.mine);
        (if p.delivers.get() { q.queue.pop_front() } else { None }, q.closed)
    });
    let msg = match next {
        Some((Some(m), _)) => m,
        Some((None, false)) => return,
        // Closed by the other side, or transferred away.
        gone => {
            stop(ctx, p);
            drop(p.core.take());
            if gone.is_some() {
                events::fire(ctx, o, "Event", "close", EventInit::default(), &[]);
            }
            return;
        }
    };
    match msg.deserialize(ctx) {
        Ok((data, ports)) => {
            let ports = ctx.new_array(ports);
            events::fire(ctx, o, "MessageEvent", "message", EventInit::default(), &[("data", data), ("ports", ports.into())]);
        }
        Err(e) => {
            events::fire(ctx, o, "MessageEvent", "messageerror", EventInit::default(), &[("data", e)]);
        }
    }
}

/// The transfer list of `postMessage(v, [..])` or `postMessage(v, { transfer: [..] })`.
pub fn transfer_arg(ctx: &mut Context, v: &Value) -> JsResult<Vec<Value>> {
    let list = match v {
        Value::Object(o) if !o.is_array() => ctx.get(o, "transfer")?,
        v => v.clone(),
    };
    if list.is_nullish() { Ok(Vec::new()) } else { ctx.iterate_to_vec(&list) }
}

fn proto(ctx: &mut Context) -> Object {
    if let Some(p) = ctx.data::<PortProto>() {
        return p.0.clone();
    }
    let parent = events::event_target_proto(ctx);
    let proto = ctx.new_object_with_proto(Some(parent));
    ctx.set_data(std::rc::Rc::new(PortProto(proto.clone())));
    let ctor = ctx.new_ctor("MessagePort", 0, |ctx, _, _| Err(ctx.type_error("Illegal constructor")));
    ctx.link_class(&ctor, &proto);
    ctx.def(&proto, Sym::ToStringTag, "MessagePort", CONFIG);
    ctx.def(&ctx.global(), "MessagePort", &ctor, HIDDEN);
    ctx.methods(&proto, &[
        ("postMessage", 1, |ctx, this, args| {
            let (o, p) = this_port(ctx, this)?;
            let transfer = transfer_arg(ctx, args.at(1))?;
            if transfer.iter().any(|t| t.as_object() == Some(o)) {
                return Err(crate::util::dom_exception(ctx, "DataCloneError", "Transfer list contains source port"));
            }
            let m = clone::serialize(ctx, args.at(0), &transfer)?;
            if let Some(c) = &*p.core.borrow() {
                c.post(m);
            }
            Ok(Value::Undefined)
        }),
        ("start", 0, |ctx, this, _| {
            let (o, p) = this_port(ctx, this)?;
            start(ctx, o, p);
            Ok(Value::Undefined)
        }),
        ("close", 0, |ctx, this, _| {
            let (_, p) = this_port(ctx, this)?;
            if let Some(c) = &*p.core.borrow() {
                c.close();
            }
            // Without a listener there is no wake-up to clean up on.
            if p.started.get().is_none() {
                drop(p.core.take());
            }
            Ok(Value::Undefined)
        }),
        ("ref", 0, |ctx, this, _| {
            let (_, p) = this_port(ctx, this)?;
            set_ref(ctx, p, p.started.get().is_some());
            Ok(Value::Undefined)
        }),
        ("unref", 0, |ctx, this, _| {
            let (_, p) = this_port(ctx, this)?;
            set_ref(ctx, p, false);
            Ok(Value::Undefined)
        }),
    ]);
    events::define_handlers(ctx, &proto, &["messageerror", "close"]);
    ctx.accessor(&proto, "onmessage",
        Some(|ctx, this, _| {
            let (o, _) = this_port(ctx, this)?;
            Ok(events::handler(ctx, o, "message"))
        }),
        Some(|ctx, this, args| {
            let (o, p) = this_port(ctx, this)?;
            events::set_handler(ctx, o, "message", args.at(0));
            start(ctx, o, p);
            Ok(Value::Undefined)
        }),
        CONFIG | nw_js::ENUMERABLE);
    proto
}

pub(crate) fn install(ctx: &mut Context) {
    proto(ctx);
    let (_, p) = ctx.new_class("MessageChannel", 0, |ctx, _, nt| {
        let proto = ctx.proto_from_ctor(nt, nw_js::I::ObjectP)?;
        let o = ctx.new_object_with_proto(Some(proto));
        let (a, b) = pair();
        for (name, core) in [("port1", a), ("port2", b)] {
            let port = wrap(ctx, core);
            ctx.def(&o, name, port, nw_js::ALL);
        }
        Ok(o.into())
    }, nw_js::I::ObjectP, None);
    ctx.def(&p, Sym::ToStringTag, "MessageChannel", CONFIG);
    install_broadcast(ctx);
}

/// Open `BroadcastChannel`s of the process by group, which is the origin and the name.
static CHANNELS: Mutex<Vec<(String, Weak<Mutex<Inbox>>)>> = Mutex::new(Vec::new());

fn install_broadcast(ctx: &mut Context) {
    fn this_channel<'a>(ctx: &mut Context, this: &'a Value) -> JsResult<(&'a Port, &'a str)> {
        let (_, p) = this_port(ctx, this)?;
        match &p.group {
            Some(g) => Ok((p, g)),
            None => Err(ctx.type_error("Illegal invocation: not a BroadcastChannel")),
        }
    }
    let parent = events::event_target_proto(ctx);
    let proto = ctx.new_object_with_proto(Some(parent));
    let ctor = ctx.new_ctor("BroadcastChannel", 1, |ctx, args, nt| {
        if args.is_empty() {
            return Err(ctx.type_error("BroadcastChannel requires a name"));
        }
        let name = ctx.to_string(&args[0])?;
        let proto = ctx.proto_from_ctor(nt, nw_js::I::ObjectP)?;
        let g = ctx.global();
        let origin = ctx.get(&g, "origin")?;
        let origin = if origin.is_undefined() { String::new() } else { ctx.to_string(&origin)?.to_string() };
        let group = format!("{origin}\n{name}");
        let core = PortCore { mine: Side::default(), peer: Side::default() };
        let mut all = CHANNELS.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|(_, side)| side.strong_count() > 0);
        all.push((group.clone(), Arc::downgrade(&core.mine)));
        drop(all);
        let o = ctx.new_host(Port { core: RefCell::new(Some(core)), started: Cell::new(None), delivers: Cell::new(false), refed: Cell::new(false), group: Some(group) }, proto);
        if let Some(p) = o.host::<Port>() {
            start(ctx, &o, p);
        }
        Ok(o.into())
    });
    ctx.link_class(&ctor, &proto);
    ctx.def(&proto, Sym::ToStringTag, "BroadcastChannel", CONFIG);
    ctx.def(&ctx.global(), "BroadcastChannel", &ctor, HIDDEN);
    ctx.methods(&proto, &[
        ("postMessage", 1, |ctx, this, args| {
            let (p, group) = this_channel(ctx, this)?;
            let Some(mine) = p.core.borrow().as_ref().map(|c| c.mine.clone()).filter(|m| !lock(m).closed) else {
                return Err(crate::util::dom_exception(ctx, "InvalidStateError", "The channel is closed"));
            };
            let mut others: Vec<Side> = {
                let all = CHANNELS.lock().unwrap_or_else(PoisonError::into_inner);
                all.iter().filter(|(g, _)| g == group).filter_map(|(_, side)| side.upgrade()).collect()
            };
            others.retain(|o| !Arc::ptr_eq(o, &mine));
            if others.is_empty() {
                clone::serialize(ctx, args.at(0), &[])?;
            }
            for peer in others {
                let m = clone::serialize(ctx, args.at(0), &[])?;
                PortCore { mine: mine.clone(), peer }.post(m);
            }
            Ok(Value::Undefined)
        }),
        ("close", 0, |ctx, this, _| {
            let (p, _) = this_channel(ctx, this)?;
            stop(ctx, p);
            if let Some(c) = &*p.core.borrow() {
                let mut q = lock(&c.mine);
                (q.closed, q.wake) = (true, None);
            }
            Ok(Value::Undefined)
        }),
        ("ref", 0, |ctx, this, _| {
            let (p, _) = this_channel(ctx, this)?;
            set_ref(ctx, p, p.started.get().is_some());
            Ok(this.clone())
        }),
        ("unref", 0, |ctx, this, _| {
            let (p, _) = this_channel(ctx, this)?;
            set_ref(ctx, p, false);
            Ok(this.clone())
        }),
    ]);
    ctx.accessor(&proto, "name",
        Some(|ctx, this, _| {
            let (_, group) = this_channel(ctx, this)?;
            let name = group.split_once('\n').map_or("", |g| g.1).to_owned();
            Ok(nw_js::JsStr::from(&*name).into())
        }),
        None, CONFIG | nw_js::ENUMERABLE);
    events::define_handlers(ctx, &proto, &["message", "messageerror"]);
}
