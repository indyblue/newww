//! The event loop: one per [`Context`], shared by Node-style and window contexts.
//!
//! [`run`] blocks until nothing is left to do; [`turn`] never blocks and suits a UI loop. Other
//! threads talk to a loop through its [`LoopHandle`].

use nw_js::{Context, JsResult, Object, RejectionEvent, Value};
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

type Task = Box<dyn FnOnce(&mut Context) + Send>;
type Waker = Arc<dyn Fn() + Send + Sync>;
type TimerFn = Rc<dyn Fn(&mut Context) -> JsResult<()>>;

#[derive(Default)]
struct Queue {
    tasks: VecDeque<Task>,
    waker: Option<Waker>,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Posts work to a loop from any thread.
#[derive(Clone)]
pub struct LoopHandle(Arc<Shared>);

impl LoopHandle {
    /// Runs `task` on the loop's thread. Dropped silently once the loop is gone. A posted task
    /// does not keep [`run`] going by itself; see [`EventLoop::add_ref`].
    pub fn post(&self, task: impl FnOnce(&mut Context) + Send + 'static) {
        let mut q = self.0.lock();
        if q.closed {
            return;
        }
        q.tasks.push_back(Box::new(task));
        let waker = q.waker.clone();
        drop(q);
        self.0.wake.notify_one();
        if let Some(w) = waker {
            w();
        }
    }
    /// Whether both belong to the same loop.
    pub fn is_same(&self, other: &LoopHandle) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    /// Whether the loop no longer exists.
    pub fn is_closed(&self) -> bool {
        self.0.lock().closed
    }
}

/// Sends values from any thread to a handler on the loop's thread; see [`EventLoop::channel`].
pub struct Sender<T> {
    handle: LoopHandle,
    id: u64,
    _t: std::marker::PhantomData<fn(T)>,
}
impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        Sender { handle: self.handle.clone(), id: self.id, _t: self._t }
    }
}
impl<T: Send + 'static> Sender<T> {
    pub fn send(&self, v: T) {
        let id = self.id;
        self.handle.post(move |ctx| {
            let h = EventLoop::of(ctx).handlers.borrow().get(&id).cloned();
            if let Some(h) = h
                && let Some(f) = h.downcast_ref::<Handler<T>>()
            {
                let outer = std::mem::replace(&mut ctx.async_context, f.1.clone());
                f.0(ctx, v);
                ctx.async_context = outer;
            }
        });
    }
    pub fn id(&self) -> u64 {
        self.id
    }
    /// Whether this sends to the loop of `h`.
    pub fn is_for(&self, h: &LoopHandle) -> bool {
        Arc::ptr_eq(&self.handle.0, &h.0)
    }
}

type ReceiveFn<T> = Box<dyn Fn(&mut Context, T)>;
/// With the async context it was made in.
struct Handler<T>(ReceiveFn<T>, Value);

struct Timer {
    key: (Instant, u64),
    f: TimerFn,
    delay: Duration,
    repeat: bool,
    refed: bool,
}

/// Whether some work in progress keeps the loop alive.
#[derive(Clone, Default)]
pub struct Pending(Rc<Cell<PendingState>>);
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum PendingState {
    #[default]
    Unrefed,
    Refed,
    Finished,
}
impl Pending {
    /// Has no effect once the work is done.
    pub fn set_ref(&self, l: &EventLoop, refed: bool) {
        let new = if refed { PendingState::Refed } else { PendingState::Unrefed };
        if self.0.get() == new || self.0.get() == PendingState::Finished {
            return;
        }
        self.0.set(new);
        if refed { l.add_ref() } else { l.drop_ref() }
    }
    pub(crate) fn finish(&self, l: &EventLoop) {
        if self.0.replace(PendingState::Finished) == PendingState::Refed {
            l.drop_ref();
        }
    }
}

/// What an error passed to the uncaught hook was.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Uncaught {
    /// Thrown out of a callback.
    Exception,
    /// A promise rejected without a handler.
    Rejection,
}

/// `(ctx, error, kind, promise)`; the promise is set for rejections.
type UncaughtHook = Rc<dyn Fn(&mut Context, &Value, Uncaught, Option<&Object>)>;
type UncaughtObserver = Rc<dyn Fn(&mut Context, &Value, Uncaught)>;

pub struct EventLoop {
    shared: Arc<Shared>,
    timers: RefCell<HashMap<u64, Timer>>,
    timer_order: RefCell<BTreeMap<(Instant, u64), u64>>,
    /// (id, whether it keeps the loop going, callback)
    immediates: RefCell<VecDeque<(u64, bool, TimerFn)>>,
    ticks: RefCell<VecDeque<TimerFn>>,
    after: RefCell<Vec<Box<dyn FnOnce(&mut Context)>>>,
    handlers: RefCell<HashMap<u64, Rc<dyn Any>>>,
    rejections: RefCell<Vec<(Object, Value)>>,
    /// Whether rejections are reported in a task, as in browsers, and if so, whether it is on its way.
    rejection_task: Cell<Option<bool>>,
    refs: Cell<usize>,
    /// Work on other threads that has not come back.
    jobs: Cell<usize>,
    next_id: Cell<u64>,
    checking: Cell<bool>,
    stopped: Cell<bool>,
    /// Async context as of the last [`EventLoop::of`], for new channels to remember.
    context: RefCell<Value>,
    on_uncaught: RefCell<Option<UncaughtHook>>,
    observer: RefCell<Option<UncaughtObserver>>,
}

/// Ends the loop together with its context. What waits in the loop may lead back to it, so it
/// would not go away by itself.
struct Owner(Rc<EventLoop>);
impl Drop for Owner {
    fn drop(&mut self) {
        let l = &self.0;
        let mut q = l.shared.lock();
        q.closed = true;
        q.waker = None;
        let tasks = std::mem::take(&mut q.tasks);
        drop(q);
        drop((tasks, l.timers.take(), l.immediates.take(), l.ticks.take()));
        drop((l.handlers.take(), l.rejections.take(), l.context.take(), l.on_uncaught.take()));
    }
}

impl EventLoop {
    /// The context's loop, created on first use.
    pub fn of(ctx: &mut Context) -> Rc<EventLoop> {
        if let Some(l) = ctx.data::<EventLoop>() {
            if !(ctx.async_context.is_undefined() && l.context.borrow().is_undefined()) {
                drop(l.context.replace(ctx.async_context.clone()));
            }
            return l;
        }
        let l = Rc::new(EventLoop {
            shared: Arc::default(),
            timers: RefCell::default(),
            timer_order: RefCell::default(),
            immediates: RefCell::default(),
            ticks: RefCell::default(),
            after: RefCell::default(),
            handlers: RefCell::default(),
            rejections: RefCell::default(),
            rejection_task: Cell::new(None),
            refs: Cell::new(0),
            jobs: Cell::new(0),
            next_id: Cell::new(1),
            checking: Cell::new(false),
            stopped: Cell::new(false),
            on_uncaught: RefCell::default(),
            observer: RefCell::default(),
            context: RefCell::new(ctx.async_context.clone()),
        });
        ctx.set_data(l.clone());
        ctx.set_data(Rc::new(Owner(l.clone())));
        ctx.on_rejection = Some(Rc::new(|ctx, p, v, ev| {
            let l = EventLoop::of(ctx);
            let mut list = l.rejections.borrow_mut();
            match ev {
                RejectionEvent::Reject => list.push((p.clone(), v.clone())),
                RejectionEvent::Handle => list.retain(|(q, _)| q != p),
            }
        }));
        l
    }

    pub fn handle(&self) -> LoopHandle {
        LoopHandle(self.shared.clone())
    }
    /// Called, from any thread, whenever a task is posted. A UI loop uses it to wake up and
    /// call [`turn`].
    pub fn set_waker(&self, f: impl Fn() + Send + Sync + 'static) {
        self.shared.lock().waker = Some(Arc::new(f));
    }
    /// Wakes up whoever waits for another loop too, for loops that it takes turns with.
    pub fn wake_with(&self, outer: LoopHandle) {
        self.set_waker(move || {
            let waker = outer.0.lock().waker.clone();
            outer.0.wake.notify_one();
            if let Some(w) = waker {
                w();
            }
        });
    }
    /// Reports unhandled rejections in a task of their own instead of right after the microtasks.
    pub fn report_rejections_later(&self) {
        self.rejection_task.set(Some(false));
    }
    /// Receives uncaught exceptions and unhandled rejections. Without a hook they go to stderr.
    pub fn set_uncaught_hook(&self, f: impl Fn(&mut Context, &Value, Uncaught, Option<&Object>) + 'static) {
        *self.on_uncaught.borrow_mut() = Some(Rc::new(f));
    }

    /// Is told about errors before the hook gets them. For a debugger.
    pub fn set_uncaught_observer(&self, f: impl Fn(&mut Context, &Value, Uncaught) + 'static) {
        *self.observer.borrow_mut() = Some(Rc::new(f));
    }

    fn fresh_id(&self) -> u64 {
        self.next_id.replace(self.next_id.get() + 1)
    }

    // ------------------------------------------------------------ keeping the loop alive

    /// Counts one pending operation, which keeps [`run`] going until [`EventLoop::drop_ref`].
    pub fn add_ref(&self) {
        self.refs.set(self.refs.get() + 1);
    }
    pub fn drop_ref(&self) {
        self.refs.set(self.refs.get().saturating_sub(1));
    }
    /// Whether [`run`] still has something to wait for.
    pub fn is_alive(&self) -> bool {
        self.refs.get() > 0
            || self.immediates.borrow().iter().any(|i| i.1)
            || !self.ticks.borrow().is_empty()
            || self.timers.borrow().values().any(|t| t.refed)
    }
    /// How many timers and immediates keep [`run`] going, and how much work other threads have.
    pub fn active(&self) -> [usize; 3] {
        let timers = self.timers.borrow().values().filter(|t| t.refed).count();
        [timers, self.immediates.borrow().iter().filter(|i| i.1).count(), self.jobs.get()]
    }
    /// Makes [`run`] return after the current callback.
    pub fn stop(&self) {
        self.stopped.set(true);
        self.shared.wake.notify_one();
    }
    pub fn is_stopped(&self) -> bool {
        self.stopped.get()
    }

    // ------------------------------------------------------------ work from other threads

    /// Registers `f` to receive values sent from other threads, until [`EventLoop::close`].
    /// Does not keep the loop alive.
    pub fn channel<T: Send + 'static>(&self, f: impl Fn(&mut Context, T) + 'static) -> Sender<T> {
        let id = self.fresh_id();
        self.handlers.borrow_mut().insert(id, Rc::new(Handler(Box::new(f), self.context.borrow().clone())));
        Sender { handle: self.handle(), id, _t: std::marker::PhantomData }
    }
    /// Drops a channel's handler; later values are ignored.
    pub fn close(&self, id: u64) {
        let old = self.handlers.borrow_mut().remove(&id);
        drop(old);
    }
    /// Runs `work` on the thread pool, then `done` with its result on this loop. Keeps the loop
    /// alive meanwhile.
    pub fn spawn_blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(&mut Context, T) + 'static,
    ) {
        self.spawn_blocking_ref(true, work, done);
    }
    /// Like [`EventLoop::spawn_blocking`], for work the loop need not wait for.
    pub fn spawn_blocking_ref<T: Send + 'static>(
        &self,
        refed: bool,
        work: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(&mut Context, T) + 'static,
    ) -> Pending {
        let pending = Pending::default();
        pending.set_ref(self, refed);
        self.jobs.set(self.jobs.get() + 1);
        let own = pending.clone();
        let id = Rc::new(Cell::new(0));
        let id2 = id.clone();
        let done = Cell::new(Some(done));
        let tx = self.channel(move |ctx, v: T| {
            let l = EventLoop::of(ctx);
            own.finish(&l);
            l.jobs.set(l.jobs.get() - 1);
            l.close(id2.get());
            if let Some(d) = done.take() {
                enter(ctx, |ctx| {
                    d(ctx, v);
                    Ok(())
                });
            }
        });
        id.set(tx.id);
        crate::pool::submit(move || tx.send(work()));
        pending
    }

    // ------------------------------------------------------------ timers

    pub fn add_timer(&self, delay: Duration, repeat: bool, f: impl Fn(&mut Context) -> JsResult<()> + 'static) -> u64 {
        let id = self.fresh_id();
        let key = (Instant::now() + delay, id);
        self.timer_order.borrow_mut().insert(key, id);
        self.timers.borrow_mut().insert(id, Timer { key, f: Rc::new(f), delay, repeat, refed: true });
        id
    }
    pub fn clear_timer(&self, id: u64) {
        let old = self.timers.borrow_mut().remove(&id);
        if let Some(t) = &old {
            self.timer_order.borrow_mut().remove(&t.key);
        }
        drop(old);
    }
    /// Restarts a timer's countdown. False if it is gone.
    pub fn refresh_timer(&self, id: u64) -> bool {
        let mut timers = self.timers.borrow_mut();
        let Some(t) = timers.get_mut(&id) else { return false };
        let mut order = self.timer_order.borrow_mut();
        order.remove(&t.key);
        t.key = (Instant::now() + t.delay, self.fresh_id());
        order.insert(t.key, id);
        true
    }
    /// Whether the timer keeps [`run`] going.
    pub fn set_timer_ref(&self, id: u64, refed: bool) {
        if let Some(t) = self.timers.borrow_mut().get_mut(&id) {
            t.refed = refed;
        }
    }
    pub fn add_immediate(&self, f: impl Fn(&mut Context) -> JsResult<()> + 'static) -> u64 {
        let id = self.fresh_id();
        self.immediates.borrow_mut().push_back((id, true, Rc::new(f)));
        id
    }
    /// Whether the immediate keeps [`run`] going.
    pub fn set_immediate_ref(&self, id: u64, refed: bool) {
        if let Some(i) = self.immediates.borrow_mut().iter_mut().find(|i| i.0 == id) {
            i.1 = refed;
        }
    }
    pub fn clear_immediate(&self, id: u64) {
        let old = {
            let mut q = self.immediates.borrow_mut();
            q.iter().position(|i| i.0 == id).and_then(|i| q.remove(i))
        };
        drop(old);
    }
    /// `process.nextTick`: runs before promise reactions once the current callback returns.
    pub fn next_tick(&self, f: impl Fn(&mut Context) -> JsResult<()> + 'static) {
        self.ticks.borrow_mut().push_back(Rc::new(f));
    }

    /// Runs `f` when the current callback and all microtasks after it are over.
    pub fn after_task(&self, f: impl FnOnce(&mut Context) + 'static) {
        self.after.borrow_mut().push(Box::new(f));
    }

    // ------------------------------------------------------------ running

    fn run_timers(&self, ctx: &mut Context) {
        let now = Instant::now();
        while !self.stopped.get() {
            let Some((&key, &id)) = self.timer_order.borrow().iter().next() else { break };
            if key.0 > now {
                break;
            }
            self.timer_order.borrow_mut().remove(&key);
            let f = {
                let mut timers = self.timers.borrow_mut();
                let Some(t) = timers.get_mut(&id) else { continue };
                if t.repeat {
                    t.key = (Instant::now() + t.delay, self.fresh_id());
                    self.timer_order.borrow_mut().insert(t.key, id);
                    t.f.clone()
                } else {
                    let f = t.f.clone();
                    let old = timers.remove(&id);
                    drop(timers);
                    drop(old);
                    f
                }
            };
            enter(ctx, |ctx| f(ctx));
        }
    }
    fn run_tasks(&self, ctx: &mut Context) {
        // Only what is there now, so that busy threads cannot starve timers.
        let tasks = std::mem::take(&mut self.shared.lock().tasks);
        let mut tasks = tasks.into_iter();
        for t in tasks.by_ref() {
            enter(ctx, |ctx| {
                t(ctx);
                Ok(())
            });
            if self.stopped.get() {
                break;
            }
        }
        let rest: Vec<_> = tasks.collect();
        if !rest.is_empty() {
            let mut q = self.shared.lock();
            rest.into_iter().rev().for_each(|t| q.tasks.push_front(t));
        }
    }
    fn run_immediates(&self, ctx: &mut Context) {
        // Only those that are there now.
        let Some(last) = self.immediates.borrow().back().map(|i| i.0) else { return };
        loop {
            let next = self.immediates.borrow_mut().pop_front_if(|i| i.0 <= last);
            let Some((.., f)) = next else { break };
            enter(ctx, |ctx| f(ctx));
            if self.stopped.get() {
                break;
            }
        }
    }
    /// When [`turn`] has something to do again.
    pub fn next_deadline(&self, ctx: &Context) -> Option<Instant> {
        if !self.immediates.borrow().is_empty() || !self.shared.lock().tasks.is_empty() {
            return Some(Instant::now());
        }
        let timer = self.timer_order.borrow().keys().next().map(|k| k.0);
        // `Atomics.waitAsync` can only be polled.
        let poll = ctx.has_async_waits().then(|| Instant::now() + Duration::from_millis(2));
        timer.into_iter().chain(poll).min()
    }
    fn wait(&self, until: Option<Instant>) {
        let mut q = self.shared.lock();
        while q.tasks.is_empty() && !self.stopped.get() {
            let Some(t) = until else {
                q = self.shared.wake.wait(q).unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            let left = t.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            q = self.shared.wake.wait_timeout(q, left).unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

/// Runs JS or anything that may call JS as one task: errors are reported as uncaught, and when
/// no script waits for this call, ticks and microtasks run afterwards. Every call from Rust into a
/// context should go through here.
pub fn enter<R: Default>(ctx: &mut Context, f: impl FnOnce(&mut Context) -> JsResult<R>) -> R {
    let r = ctx.guard(f);
    let r = r.unwrap_or_else(|e| {
        report_uncaught(ctx, &e);
        R::default()
    });
    checkpoint(ctx);
    r
}

/// Runs `nextTick` callbacks, then microtasks, until none are left, and reports unhandled
/// rejections. Does nothing while a script or another checkpoint runs.
pub fn checkpoint(ctx: &mut Context) {
    let l = EventLoop::of(ctx);
    // In a function called from a sibling context, whoever called it goes first.
    if ctx.is_running() || l.checking.replace(true) {
        return;
    }
    loop {
        while !l.stopped.get() {
            let Some(f) = l.ticks.borrow_mut().pop_front() else { break };
            if let Err(e) = f(ctx) {
                report_uncaught(ctx, &e);
            }
        }
        if ctx.is_terminated() || l.stopped.get() {
            break;
        }
        if let Err(e) = ctx.run_jobs() {
            report_uncaught(ctx, &e);
        }
        if !l.ticks.borrow().is_empty() {
            continue;
        }
        if l.rejections.borrow().is_empty() {
            break;
        }
        match l.rejection_task.get() {
            None => report_rejections(ctx, &l),
            Some(true) => break,
            Some(false) => {
                l.rejection_task.set(Some(true));
                l.handle().post(|ctx| {
                    let l = EventLoop::of(ctx);
                    l.rejection_task.set(Some(false));
                    report_rejections(ctx, &l);
                });
                break;
            }
        }
    }
    l.checking.set(false);
    for f in l.after.take() {
        f(ctx);
    }
}

fn report_rejections(ctx: &mut Context, l: &EventLoop) {
    for (p, e) in l.rejections.take() {
        report(ctx, &e, Uncaught::Rejection, Some(&p));
    }
}

/// Hands an error nobody caught to the loop's hook.
pub fn report_uncaught(ctx: &mut Context, e: &Value) {
    report(ctx, e, Uncaught::Exception, None);
}
fn report(ctx: &mut Context, e: &Value, kind: Uncaught, promise: Option<&Object>) {
    if ctx.is_terminated() {
        EventLoop::of(ctx).stop();
        return;
    }
    let observer = EventLoop::of(ctx).observer.borrow().clone();
    if let Some(f) = observer {
        f(ctx, e, kind);
    }
    let hook = EventLoop::of(ctx).on_uncaught.borrow().clone();
    match hook {
        Some(h) => h(ctx, e, kind, promise),
        None => eprintln!("Uncaught {}", ctx.describe_error(e)),
    }
}

/// Runs everything that is due without blocking. Returns when to call again at the latest;
/// None means only a posted task (announced by the waker) can bring more work.
pub fn turn(ctx: &mut Context) -> Option<Instant> {
    let l = EventLoop::of(ctx);
    checkpoint(ctx);
    l.run_timers(ctx);
    l.run_tasks(ctx);
    l.run_immediates(ctx);
    l.next_deadline(ctx)
}

/// Runs until nothing is left to wait for, or [`EventLoop::stop`].
pub fn run(ctx: &mut Context) {
    let l = EventLoop::of(ctx);
    checkpoint(ctx);
    while !l.stopped.get() && !ctx.is_terminated() && (l.is_alive() || ctx.has_async_waits()) {
        let next = l.next_deadline(ctx);
        nw_js::heap::collect_idle(next);
        l.wait(next);
        turn(ctx);
    }
}

/// Runs until `done` returns true, as if blocking, for synchronous waits on async work.
pub fn run_until(ctx: &mut Context, mut done: impl FnMut(&mut Context) -> bool) {
    let l = EventLoop::of(ctx);
    checkpoint(ctx);
    while !done(ctx) && !l.stopped.get() && !ctx.is_terminated() && l.is_alive() {
        l.wait(l.next_deadline(ctx));
        turn(ctx);
    }
}
