//! What the shell relies on.

use nw_js::{Context, Value};
use nw_node::{builtin, event_loop, web_api};
use std::path::Path;

fn scratch(name: &str, files: &[(&str, &str)]) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("nw-embed-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (f, s) in files {
        std::fs::write(dir.join(f), s).unwrap();
    }
    dir
}
fn eval(ctx: &mut Context, code: &str) -> String {
    let r = event_loop::enter(ctx, |ctx| ctx.eval(code.as_bytes(), "test.js"));
    ctx.to_string(&r).unwrap().to_string()
}

#[test]
fn registered_modules_and_exit() {
    let dir = scratch("main", &[
        ("main.mjs", "import { app } from 'newww'; import d from 'node:newww/dialog'; import own from 'newww';
            globalThis.got = [app.name, d.ok, own.app === app, process.getBuiltinModule('newww').app === app].join();
            process.exit(3);"),
        ("fails.js", "setTimeout(() => { throw new Error('late') }, 1)"),
    ]);
    let install = |argv: &str| {
        let mut ctx = Context::new();
        nw_node::install(&mut ctx, vec!["app".into(), argv.into()]);
        *nw_node::process::process(&mut ctx).on_exit.borrow_mut() =
            Some(std::rc::Rc::new(|ctx, _| event_loop::EventLoop::of(ctx).stop()));
        builtin::register_module(&mut ctx, "newww", "exports.app = { name: 'demo' };");
        builtin::register_module(&mut ctx, "newww/dialog", "module.exports = { ok: require('newww').app.name + '!' };");
        ctx
    };
    let mut ctx = install("main.mjs");
    nw_node::run_main(&mut ctx, &dir.join("main.mjs"));
    assert_eq!(nw_node::run(&mut ctx), 3);
    assert_eq!(eval(&mut ctx, "got"), "demo,demo!,true,true");

    let mut ctx = install("fails.js");
    nw_node::run_main(&mut ctx, &dir.join("fails.js"));
    assert_eq!(nw_node::exit_code(&mut ctx), 0);
    assert_eq!(nw_node::run(&mut ctx), 1);

    let mut ctx = install("nope.js");
    nw_node::run_main(&mut ctx, Path::new("nope.js"));
    assert_eq!(nw_node::exit_code(&mut ctx), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn window_keeps_its_globals() {
    let dir = scratch("window", &[("preload.js", "window.api = require('path').join('a', 'b'); exports.file = __filename;")]);
    let mut ctx = Context::new();
    web_api::install(&mut ctx);
    let g = ctx.global();
    ctx.def(&g, "window", &g, nw_js::ALL);
    nw_node::install_node(&mut ctx, vec!["app".into()], &dir.join("page.html"));
    let r = nw_node::require_from(&mut ctx, &dir.join("preload.js")).unwrap();
    let Value::Object(o) = r else { panic!() };
    let f = ctx.get(&o, "file").unwrap();
    assert!(ctx.to_string(&f).unwrap().to_string().ends_with("preload.js"));
    assert_eq!(eval(&mut ctx, "api + typeof setTimeout(() => {}) + typeof require('fs').readFile + process.argv[0]"), "a/bnumberfunctionapp");
    let _ = std::fs::remove_dir_all(dir);
}

/// Runs a preload script in a window of its own.
fn preload(file: &Path) -> Context {
    let mut ctx = Context::new();
    web_api::install(&mut ctx);
    let g = ctx.global();
    ctx.def(&g, "window", &g, nw_js::ALL);
    ctx.loader = Some(std::rc::Rc::new(nw_node::modules::Loader { preload: true }));
    nw_node::run_preload(&mut ctx, vec!["app".into()], &[file.to_owned()]);
    ctx
}
#[test]
fn preload_scripts_keep_node_from_the_page() {
    let dir = scratch("preload", &[
        ("a.cjs", "exports.late = () => [process.argv[0], Buffer.from('hi').toString('hex'), global === globalThis].join();
            window.late = exports.late; window.process = 'own';"),
        ("a.mjs", "import path, { join } from 'path'; import { late } from './b.mjs'; import cjs from './a.cjs';
            const Buffer = 'shadowed';
            window.late = () => [late(), cjs.late(), join('a', 'b'), Buffer, import.meta.filename.slice(-5)].join();"),
        ("b.mjs", "import process from 'node:process'; export const late = () => typeof process.cwd() + typeof Buffer.from;"),
    ]);
    let node = "typeof require + typeof Buffer + typeof global + process";
    let mut ctx = preload(&dir.join("a.cjs"));
    assert_eq!(eval(&mut ctx, "late()"), "app,6869,true");
    assert_eq!(eval(&mut ctx, node), "undefinedundefinedundefinedown");
    let mut ctx = preload(&dir.join("a.mjs"));
    assert_eq!(eval(&mut ctx, "late()"), "stringfunction,app,6869,true,a/b,shadowed,a.mjs");
    assert_eq!(eval(&mut ctx, node), "undefinedundefinedundefinedown");
    let _ = std::fs::remove_dir_all(dir);
}
#[test]
fn every_builtin_loads_without_globals_of_node() {
    let dir = scratch("builtins", &[("list.js", "window.list = require('module').builtinModules.join();"), ("one.js", "")]);
    let mut ctx = preload(&dir.join("list.js"));
    for name in eval(&mut ctx, "list").split(',') {
        let one = dir.join("one.js");
        std::fs::write(&one, format!("window.loaded = typeof require('{name}');")).unwrap();
        let mut ctx = preload(&one);
        assert!(matches!(&*eval(&mut ctx, "window.loaded"), "object" | "function"), "{name}");
    }
    let _ = std::fs::remove_dir_all(dir);
}
