//! Contexts of one thread that call each other.

use nw_js::{Context, HIDDEN};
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
    // Data is shared by the realms made inside one context.
    let realm = a.new_realm();
    assert_eq!(a.with_realm(&realm, |ctx| ctx.data::<Name>().unwrap().0), "a");
    drop(b);
    assert!(a.eval(b"other.list.length", "a").is_ok());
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
