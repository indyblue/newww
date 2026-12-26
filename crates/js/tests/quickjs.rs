//! QuickJS's own tests, run from `refs/` when it is there.
//!
//! Left out: `test_std`, `test_worker`, `test_rw_handler` and `test_bjson` are about its `std`,
//! `os` and `bjson` modules, and `test_intl` about locale data that we do not carry.

use nw_js::{Context, HIDDEN, RejectionEvent, Value};
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

/// (file, text, what replaces it, why). Where we differ on purpose.
const DIFFERENT: &[(&str, &str, &str, &str)] = &[
    ("test_builtin", "assert(Function.prototype.toString.call(g.proxy), native);", "", "native functions print on one line, as in V8"),
    ("test_builtin", "assert(Function.prototype.toString.call(g), native);", "", "as above"),
    ("test_builtin", "assert_json_error('\\n\"  \\\\@x\"');", "", "the message has the position, as in V8, not the stack"),
    ("test_builtin", "assert_json_error('\\n{ \"a\": @x }\"');", "", "as above"),
    ("test_builtin", "\ntest_weak_ref();", "", "the specification keeps the target alive until the job ends"),
    ("test_builtin", "assert(e.lineNumber, tab[1]);", "", "functions have no such property in other engines"),
    ("test_builtin", "assert(e.columnNumber, tab[2]);", "", "as above"),
    ("test_builtin", "e.stack.split(\"\\n\")", "e.stack.split(\"\\n\").slice(1)", "`stack` starts with the message, as in V8"),
    ("test_builtin", "null@[0]", "null[@0]", "errors about properties point at the name, as in V8"),
    ("test_builtin", "null @. abcd", "null . @abcd", "as above"),
    ("test_builtin", "obj @. a;", "obj . @a;", "as above"),
    ("test_builtin", "obj @. a = 1;", "obj . @a = 1;", "as above"),
    ("test_bigint", TOO_LONG, "", "BigInts can be longer than in QuickJS"),
];

const TOO_LONG: &str = r#"
    assertThrows(RangeError, () => s < 1n);
    assertThrows(RangeError, () => s <= 1n);
    assertThrows(RangeError, () => s > 1n);
    assertThrows(RangeError, () => s >= 1n);
    assertThrows(RangeError, () => 1n < s);
    assertThrows(RangeError, () => 1n >= s);
    assertThrows(RangeError, () => s == 1n);
    assertThrows(RangeError, () => 1n != s);
"#;

const HOST: &str = "
var timers = [];
var std = { gc };
var os = { setTimeout: f => { timers.push(f) } };
var console = { log() {} };
";

fn run(name: &'static str) {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../refs/quickjs/tests/{name}.js"));
    let Ok(mut src) = std::fs::read_to_string(&file) else {
        eprintln!("skipped: no {}", file.display());
        return;
    };
    for (_, text, new, _) in DIFFERENT.iter().filter(|d| d.0 == name) {
        assert!(src.contains(text), "{name} no longer has {text}");
        src = src.replace(text, new);
    }
    let test = move || {
        let mut ctx = Context::new();
        ctx.set_stack_size(12 << 20);
        let gc = ctx.new_function("gc", 0, |_, _, _| {
            nw_js::heap::collect();
            Ok(Value::Undefined)
        });
        let g = ctx.global();
        ctx.def(&g, "gc", &gc, HIDDEN);
        let unhandled = Rc::new(RefCell::new(Vec::new()));
        let list = unhandled.clone();
        ctx.on_rejection = Some(Rc::new(move |ctx, p, v, event| match event {
            RejectionEvent::Reject => list.borrow_mut().push((p.clone(), ctx.describe_error(v))),
            RejectionEvent::Handle => list.borrow_mut().retain(|(q, _)| q != p),
        }));
        for (src, file) in [(HOST, "host"), (&src, name), ("for (const f of timers) f();", "timers")] {
            let r = ctx.eval(src.as_bytes(), file).and_then(|_| ctx.run_jobs());
            if let Err(e) = r {
                panic!("{}", ctx.describe_error(&e));
            }
        }
        assert!(unhandled.borrow().is_empty(), "{}", unhandled.borrow()[0].1);
    };
    let thread = std::thread::Builder::new().stack_size(16 << 20).spawn(test).unwrap();
    assert!(thread.join().is_ok(), "{name} failed");
}

#[test]
fn builtin() {
    run("test_builtin");
}
#[test]
fn language() {
    run("test_language");
}
#[test]
fn loops() {
    run("test_loop");
}
#[test]
fn closure() {
    run("test_closure");
}
#[test]
fn bigint() {
    run("test_bigint");
}
