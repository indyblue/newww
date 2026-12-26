//! Contexts of one thread that call each other.

use nw_js::heap::{collect, live_objects};
use nw_js::{Context, HIDDEN, Value};
use std::rc::Rc;

struct Name(&'static str);

#[test]
fn siblings() {
    let mut a = Context::new();
    let mut b = a.sibling();
    a.set_data(Rc::new(Name("a")));
    b.set_data(Rc::new(Name("b")));
    let g = b.global();
    b.methods(&g, &[("name", 0, |ctx, _, _| {
        let n = ctx.data::<Name>().unwrap().0;
        ctx.enqueue_job(move |ctx| {
            assert_eq!(ctx.data::<Name>().unwrap().0, n);
            let g = ctx.global();
            ctx.def(&g, "ran", n, HIDDEN);
            Ok(())
        });
        Ok(n.into())
    })]);
    b.eval(b"globalThis.list = [1, 2, 3]; globalThis.key = Symbol.for('k'); var ran;", "b").unwrap();
    let g = a.global();
    a.def(&g, "other", b.global(), HIDDEN);
    let mut check = |code: &str| {
        let v = a.eval(code.as_bytes(), "a").unwrap_or_else(|e| panic!("{code}: {}", a.describe_error(&e)));
        assert!(v.truthy(), "{code}");
        a.run_jobs().unwrap();
    };
    check("other.name() === 'b'");
    // The job ran here, but with the realm that made it.
    check("other.ran === 'b' && typeof ran === 'undefined'");
    check("[...other.list].join() === '1,2,3' && other.key === Symbol.for('k')");
    check("!(other.list instanceof Array) && Array.isArray(other.list)");
    check("other.Intl !== Intl && other.Intl instanceof other.Object");
    // Data is shared by the realms made inside one context.
    let realm = a.new_realm();
    assert_eq!(a.with_realm(&realm, |ctx| ctx.data::<Name>().unwrap().0), "a");
    drop(b);
    assert!(a.eval(b"other.list.length", "a").is_ok());
}

#[test]
fn lazy_globals_of_other_realms() {
    let mut a = Context::new();
    let realm = a.new_realm();
    let other = realm.global();
    let g = a.global();
    a.def(&g, "other", other, HIDDEN);
    let mut check = |code: &str| {
        let v = a.eval(code.as_bytes(), "a").unwrap_or_else(|e| panic!("{code}: {}", a.describe_error(&e)));
        assert!(v.truthy(), "{code}");
    };
    // The class asks the other realm for its prototype before anyone read `Intl` there.
    check("var made = Reflect.construct(Intl.Collator, [], Object.assign(other.Function(), { prototype: null })); true");
    check("Object.getPrototypeOf(made) === other.Intl.Collator.prototype && other.Intl !== Intl");
    check("Object.getOwnPropertyDescriptor(other, 'Intl').value === other.Intl");
    check("Intl = 1; Intl === 1 && delete globalThis.Intl && typeof Intl === 'undefined'");
}

#[test]
fn realms_go_when_unused() {
    let mut ctx = Context::new();
    let code = b"var self = this; let x = { self }; class A { m() { return x; } } globalThis.a = new A; /x/.exec('x'); () => x";
    collect();
    let before = live_objects();
    for _ in 0..3 {
        let realm = ctx.new_realm();
        ctx.with_realm(&realm, |ctx| ctx.eval(code, "a")).unwrap();
    }
    let realm = ctx.new_realm();
    let f = ctx.with_realm(&realm, |ctx| ctx.eval(code, "a")).unwrap();
    drop(realm);
    collect();
    let with_one = live_objects() - before;
    // One function keeps its realm.
    let x = ctx.call(&f, &Value::Undefined, &[]).unwrap();
    let a = ctx.get(x.as_object().unwrap(), "self").and_then(|g| ctx.get(g.as_object().unwrap(), "a")).unwrap();
    assert!(a.as_object().is_some());
    drop((f, x, a));
    collect();
    let left = live_objects() - before;
    assert!(with_one > 500 && left < 10, "{with_one} objects with one realm, {left} without");
}

#[test]
fn positions_in_long_lines() {
    let mut ctx = Context::new();
    // A pad of 2 units and 4 bytes per character
    let code = format!("\n/*{}*/ new Error('x').stack", "\u{1F600}".repeat(5000));
    let v = ctx.eval(code.as_bytes(), "a.js").unwrap();
    let s = ctx.to_string(&v).unwrap().to_string();
    assert!(s.contains("a.js:2:10006"), "{s}");
}
