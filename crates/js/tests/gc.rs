//! The cycle collector. Each test has a thread, and so a heap, of its own.

use nw_js::Context;
use nw_js::heap::{collect, collect_idle, live_objects};

fn run(ctx: &mut Context, src: &str) {
    if let Err(e) = ctx.eval(src.as_bytes(), "gc") {
        let e = ctx.to_string(&e).map(|s| s.to_string());
        panic!("{e:?}");
    }
    assert!(ctx.run_jobs().is_ok());
}

/// Pairs that refer to each other, also through a closure.
const PAIR: &str = "function pair() { let a = {}, b = { a, f: () => a }; a.b = b; return a } ";

#[test]
fn idle_collections_free_young_cycles() {
    let mut ctx = Context::new();
    run(&mut ctx, &format!("{PAIR} var kept = []; for (let i = 0; i < 1000; i++) kept.push(pair())"));
    collect();
    let before = live_objects();
    for _ in 0..20 {
        run(&mut ctx, "for (let i = 0; i < 4000; i++) pair()");
        collect_idle(None);
    }
    assert!(live_objects() < before + 100, "{before} {}", live_objects());
}

#[test]
fn young_objects_survive_through_old_ones() {
    let mut ctx = Context::new();
    run(&mut ctx, &format!("{PAIR} var old = {{}}, map = new Map(), weak = new WeakMap(), cell = (() => {{ let v; return n => n ? v = n : v }})()"));
    collect();
    let before = live_objects();
    let young = "old.x = pair(); map.set('x', pair()); weak.set(old, pair()); cell(pair()); var list = [pair()]; ref = new WeakRef(pair());";
    run(&mut ctx, &format!("var ref; {young} for (let i = 0; i < 6000; i++) pair()"));
    collect_idle(None);
    assert!(live_objects() < before + 100, "{before} {}", live_objects());
    let check = "for (const a of [old.x, map.get('x'), weak.get(old), cell(), list[0]]) if (a.b.a !== a || a.b.f() !== a) throw 'lost';";
    run(&mut ctx, &format!("{check} if (ref.deref()) throw 'kept'"));
}

#[test]
fn old_cycles_go_in_the_end() {
    let mut ctx = Context::new();
    run(&mut ctx, &format!("{PAIR} var list = []"));
    let mut most = 0;
    for _ in 0..12 {
        // Each list is old by the time it is dropped.
        run(&mut ctx, "list = []; for (let i = 0; i < 10000; i++) list.push(pair())");
        collect_idle(None);
        most = most.max(live_objects());
    }
    assert!(most < 130_000, "{most}");
    // The same without an embedder that calls `collect_idle`, during one long task.
    run(&mut ctx, "for (let k = 0; k < 12; k++) { list = []; for (let i = 0; i < 10000; i++) list.push(pair()) }");
    assert!(live_objects() < 260_000, "{}", live_objects());
}

#[test]
fn held_values_die_with_finalizers_of_their_own() {
    let mut ctx = Context::new();
    // The first registry is gone when `target` dies, so that the held object dies with it.
    run(
        &mut ctx,
        "var told = [], outer = new FinalizationRegistry(v => told.push(v));
        (() => {
            let target = {};
            let held = () => { let held = {}; outer.register(held, 'held'); return held };
            new FinalizationRegistry(() => told.push('never')).register(target, held());
        })()",
    );
    collect();
    run(&mut ctx, "");
    run(&mut ctx, "if (told.join() !== 'held') throw told.join()");
}
