use nw_js::{Args, Context, HIDDEN, Object, Value};
use nw_node::event_loop::{self, EventLoop};
use nw_node::events::{self, EventHooks, EventInit};
use nw_node::web_api;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

type Log = Rc<RefCell<Vec<String>>>;

/// Runs `f` on a thread with a stack big enough for debug builds of the engine.
fn with_context(f: impl FnOnce(&mut Context, Log) + Send + 'static) {
    let t = std::thread::Builder::new().stack_size(32 << 20).spawn(move || {
        let mut ctx = Context::new();
        web_api::install(&mut ctx);
        let log = Log::default();
        let l = log.clone();
        web_api::set_console_hook(&mut ctx, move |_, _, s| l.borrow_mut().push(s.into()));
        f(&mut ctx, log);
    });
    t.expect("thread").join().expect("test thread");
}
fn eval(ctx: &mut Context, src: &str) -> Value {
    event_loop::enter(ctx, |ctx| ctx.eval(src.as_bytes(), "test.js"))
}

#[test]
fn order_of_callbacks() {
    with_context(|ctx, log| {
        eval(ctx, "
            setTimeout(() => { console.log('t1'); Promise.resolve().then(() => console.log('m1')) }, 1);
            setTimeout(() => console.log('t2'), 1);
            Promise.resolve().then(() => console.log('m0'));
            const i = setInterval(() => { console.log('i'); clearInterval(i) }, 3);
            console.log('sync');
        ");
        EventLoop::of(ctx).next_tick(|ctx| {
            web_api::console_write(ctx, web_api::ConsoleLevel::Log, "tick");
            Ok(())
        });
        event_loop::run(ctx);
        assert_eq!(log.borrow().join(" "), "sync m0 tick t1 m1 t2 i");
    });
}

#[test]
fn threads_and_waker() {
    with_context(|ctx, _| {
        let l = EventLoop::of(ctx);
        assert!(event_loop::turn(ctx).is_none());
        let woken = Arc::new(AtomicU32::new(0));
        let w = woken.clone();
        l.set_waker(move || {
            w.fetch_add(1, Ordering::SeqCst);
        });
        let (tx, rx) = mpsc::channel();
        let h = l.handle();
        let t = std::thread::spawn(move || h.post(move |_| tx.send(1).expect("receiver")));
        t.join().expect("thread");
        assert_eq!(woken.load(Ordering::SeqCst), 1);
        assert!(rx.try_recv().is_err());
        event_loop::turn(ctx);
        assert_eq!(rx.try_recv(), Ok(1));

        eval(ctx, "setTimeout(() => {}, 50)");
        let next = event_loop::turn(ctx).expect("a deadline");
        assert!(next > Instant::now() + Duration::from_millis(20));

        let got = Rc::new(RefCell::new(0));
        let g = got.clone();
        l.spawn_blocking(|| 42, move |_, v| *g.borrow_mut() = v);
        assert!(l.is_alive());
        event_loop::run(ctx);
        assert_eq!(*got.borrow(), 42);
    });
}

#[test]
fn uncaught_errors() {
    with_context(|ctx, log| {
        events::install_global(ctx);
        eval(ctx, "
            addEventListener('error', (e) => { console.log(e.message, e.lineno); e.preventDefault() });
            addEventListener('unhandledrejection', (e) => { console.log(e.reason); e.preventDefault() });
            Promise.reject(5);
            Promise.reject(6).catch(() => {});
            setTimeout(() => {\nthrow new TypeError('bad') }, 1);
        ");
        event_loop::run(ctx);
        assert_eq!(*log.borrow(), ["5", "Uncaught TypeError: bad 7"]);
    });
}

/// Objects whose `parent` property gives the event path, like DOM nodes.
struct Tree;
impl EventHooks for Tree {
    fn parent(&self, ctx: &mut Context, target: &Object, _: &Object) -> Option<Object> {
        ctx.get(target, "parent").ok()?.as_object().cloned()
    }
    fn after_dispatch(&self, ctx: &mut Context, path: &[Object], _: &Object, canceled: bool) {
        web_api::console_write(ctx, web_api::ConsoleLevel::Log, &format!("done {} {canceled}", path.len()));
    }
}

#[test]
fn event_paths_and_handlers() {
    with_context(|ctx, log| {
        events::set_event_hooks(ctx, Rc::new(Tree));
        let proto = events::event_target_proto(ctx);
        let node = ctx.new_object_with_proto(Some(proto));
        events::define_handlers(ctx, &node, &["ping"]);
        events::define_event_class(ctx, "PingEvent", "Event", &[("n", events::Field::Num(1.0))]);
        let g = ctx.global();
        ctx.def(&g, "NodeP", &node, HIDDEN);
        let child = eval(ctx, "
            const make = (name, parent) => Object.assign(Object.create(NodeP), { name, parent });
            const root = make('root'), mid = make('mid', root), leaf = make('leaf', mid);
            const log = function (e) { console.log(`${this.name}${e.eventPhase}`) };
            for (const o of [root, mid, leaf]) { o.addEventListener('ping', log, true); o.addEventListener('ping', log); }
            mid.onping = (e) => { console.log('on ' + e.n + (e instanceof PingEvent) + e.isTrusted); return false };
            leaf.addEventListener('ping', { handleEvent(e) { console.log(e.composedPath().length) } }, { once: true });
            leaf;
        ");
        let leaf = child.as_object().expect("object").clone();
        let init = EventInit { bubbles: true, cancelable: true, composed: false };
        assert!(!events::fire(ctx, &leaf, "PingEvent", "ping", init, &[("n", 7.into())]));
        assert_eq!(log.borrow().join(" "), "root1 mid1 leaf2 leaf2 3 mid3 on 7truetrue root3 done 3 true");
        log.borrow_mut().clear();
        eval(ctx, "
            mid.addEventListener('ping', (e) => e.stopPropagation(), true);
            mid.onping = null;
            leaf.dispatchEvent(new PingEvent('ping', { bubbles: true, n: '3' }));
        ");
        assert_eq!(log.borrow().join(" "), "root1 mid1 done 3 false");
        let f = ctx.new_closure("f", 1, |ctx, this, args| {
            assert!(args.at(0).is_object() && this.is_object());
            web_api::console_write(ctx, web_api::ConsoleLevel::Log, "native");
            Ok(Value::Undefined)
        });
        events::add_listener(ctx, &leaf, "x", &f, Default::default());
        assert!(events::has_listeners(ctx, &leaf, "x"));
        events::fire(ctx, &leaf, "Event", "x", EventInit::default(), &[]);
        events::remove_listener(ctx, &leaf, "x", &f, false);
        assert!(!events::has_listeners(ctx, &leaf, "x"));
        assert_eq!(log.borrow().iter().filter(|s| *s == "native").count(), 1);
    });
}

#[test]
fn clones_move_between_threads() {
    with_context(|ctx, _| {
        let v = eval(ctx, "const o = { list: [1, , 'x'], m: new Map([['k', new Date(9)]]) }; o.self = o; o");
        let m = nw_node::clone::serialize(ctx, &v, &[]).expect("clonable");
        let (tx, rx) = mpsc::channel();
        with_context(move |ctx, _| {
            let v = m.deserialize(ctx).expect("valid").0;
            let g = ctx.global();
            ctx.def(&g, "o", v, HIDDEN);
            let r = eval(ctx, "`${o.self === o} ${1 in o.list} ${o.list.length} ${o.m.get('k').getTime()}`");
            tx.send(r.as_str().expect("string").to_string()).expect("receiver");
        });
        assert_eq!(rx.recv().expect("result"), "true false 3 9");
    });
}
