//! Putting it together: what a main process, a window or a script runner calls.

use crate::builtin::{self, lazy_property};
use crate::event_loop::{self, EventLoop, enter};
use crate::{modules, os, process, web_api};
use nw_js::{Context, HIDDEN, JsResult, Value};
use std::path::{Path, PathBuf};

/// What scripts may use at most, in bytes. Less where half of the memory is less.
const MAX_MEMORY: f64 = 8e9;

/// Web APIs, `process` and the module system, for a Node-style context. `argv` is
/// `process.argv`: the program, the script, then its arguments.
pub fn install(ctx: &mut Context, argv: Vec<String>) {
    // Scripts get an exception before the system ends the process.
    let limit = (os::meminfo("MemTotal") / 2.0).min(MAX_MEMORY);
    if limit > 0.0 {
        nw_js::heap::limit_memory(process::rss, limit as usize);
    }
    web_api::install(ctx);
    add_node(ctx, argv);
    EventLoop::of(ctx).set_uncaught_hook(process::report_error);
    web_api::set_console_hook(ctx, process::console_write);
    let g = ctx.global();
    // Node's timers are objects.
    for name in ["setTimeout", "setInterval", "setImmediate", "clearTimeout", "clearInterval", "clearImmediate"] {
        lazy_property(ctx, &g, name, "timers", false);
    }
}

/// Adds `process`, `Buffer`, `global` and `require` to a window that has [`web_api::install`]
/// already. Its other globals, module loader and error reporting stay as they are.
pub fn install_node(ctx: &mut Context, argv: Vec<String>, file: &Path) {
    add_node(ctx, argv);
    let g = ctx.global();
    ctx.def(&g, "__filename", file.to_string_lossy().into_owned(), HIDDEN);
    ctx.def(&g, "__dirname", file.parent().unwrap_or(file).to_string_lossy().into_owned(), HIDDEN);
    ctx.accessor(&g, "require", Some(|ctx, _, _| {
        let create = builtin::require_member(ctx, "module", "createRequire")?;
        let g = ctx.global();
        let here = ctx.get(&g, "__filename")?;
        let r = ctx.call(&create, &Value::Undefined, &[here])?;
        let g = ctx.global();
        ctx.def(&g, "require", r.clone(), HIDDEN);
        Ok(r)
    }), None, HIDDEN);
}

fn add_node(ctx: &mut Context, argv: Vec<String>) {
    add_modules(ctx, argv);
    let g = ctx.global();
    lazy_property(ctx, &g, "process", "process", true);
    lazy_property(ctx, &g, "Buffer", "buffer", false);
    ctx.def(&g, "global", &g, HIDDEN);
}
/// What Node has besides its globals.
fn add_modules(ctx: &mut Context, argv: Vec<String>) {
    *process::process(ctx).argv.borrow_mut() = argv;
    if ctx.loader.is_none() {
        modules::install(ctx);
    }
    let g = ctx.global();
    if let Ok(Value::Object(error)) = ctx.get(&g, "Error") {
        ctx.accessor(&error, "prepareStackTrace", Some(|_, _, _| Ok(Value::Undefined)), Some(|ctx, _, args| {
            let install = builtin::require_member(ctx, "internal/stack", "install")?;
            ctx.call(&install, &Value::Undefined, &args[..1.min(args.len())])
        }), HIDDEN);
    }
}

/// Starts a script like `node file.js` does, as CommonJS or ES module. An error counts as
/// uncaught, which ends the process with code 1 unless the script handles it. Follow with
/// [`run`], or drive the event loop some other way.
pub fn run_main(ctx: &mut Context, path: &Path) {
    let file = path.to_string_lossy().into_owned();
    enter(ctx, |ctx| {
        // A child made by `fork` talks to its parent even if the script never mentions `process`.
        if std::env::var_os("NEWWW_IPC").is_some() {
            builtin::require(ctx, "process")?;
        }
        modules::run_main(ctx, &file)
    });
}
/// Runs the event loop until nothing is left to do, with `beforeExit` and `exit` events.
/// Returns the exit code.
pub fn run(ctx: &mut Context) -> i32 {
    let code = run_loop(ctx);
    process::restore_terminal();
    code
}
pub(crate) fn run_loop(ctx: &mut Context) -> i32 {
    loop {
        event_loop::run(ctx);
        let l = EventLoop::of(ctx);
        if l.is_stopped() || ctx.is_terminated() {
            break;
        }
        process::emit(ctx, "beforeExit");
        if !l.is_alive() {
            process::emit(ctx, "exit");
            break;
        }
    }
    exit_code(ctx)
}
/// `process.exitCode`, or what a fatal error made of it.
pub fn exit_code(ctx: &mut Context) -> i32 {
    process::process(ctx).exit_code.get()
}

/// Runs test files as `node --test args` does, each with this program and `options`.
pub fn run_tests(ctx: &mut Context, args: &[String], options: &[&str]) {
    enter(ctx, |ctx| {
        let main = builtin::require_member(ctx, "internal/test_files", "main")?;
        let args = args.iter().map(|a| a.as_str().into()).collect();
        let options = options.iter().map(|a| (*a).into()).collect();
        let args = [ctx.new_array(args).into(), ctx.new_array(options).into()];
        ctx.call(&main, &Value::Undefined, &args)
    });
}

/// `require(file)` from Rust: runs a file, such as a preload script, and returns its exports.
pub fn require_from(ctx: &mut Context, file: &Path) -> JsResult<Value> {
    let load = builtin::require_member(ctx, "module", "_loadFile")?;
    let full = std::env::current_dir().unwrap_or_default().join(file);
    ctx.call(&load, &Value::Undefined, &[full.to_string_lossy().into_owned().into()])
}

/// Runs the preload scripts of a window that has [`web_api::install`]. They can use Node's modules
/// and globals; the page cannot. An error is reported as uncaught.
pub fn run_preload(ctx: &mut Context, argv: Vec<String>, files: &[PathBuf]) {
    if files.is_empty() {
        return;
    }
    add_modules(ctx, argv);
    builtin::register_module(ctx, "newww/node-globals", include_str!("../js/node_globals.js"));
    for file in files {
        let run = builtin::require_member(ctx, "module", "_loadPrivate");
        let r = run.and_then(|f| ctx.call(&f, &Value::Undefined, &[file.to_string_lossy().into_owned().into()]));
        if let Err(e) = r {
            event_loop::report_uncaught(ctx, &e);
        }
    }
}

/// `require` for the current folder.
pub(crate) fn require_here(ctx: &mut Context) -> JsResult<Value> {
    let create = builtin::require_member(ctx, "module", "createRequire")?;
    let here = std::env::current_dir().unwrap_or_default().join("[eval]");
    ctx.call(&create, &Value::Undefined, &[here.to_string_lossy().into_owned().into()])
}

/// Evaluates code as `node -e` does: a script with `require`, or a module.
pub fn eval(ctx: &mut Context, code: &str) {
    enter(ctx, |ctx| {
        if crate::modules::only_esm(ctx, code.as_bytes(), "[eval]") {
            return ctx.eval_module(code.as_bytes(), "[eval]").map(Value::from);
        }
        let r = require_here(ctx)?;
        let g = ctx.global();
        ctx.def(&g, "require", r, HIDDEN);
        let define = builtin::require_member(ctx, "repl", "_defineModules")?;
        ctx.call(&define, &Value::Undefined, &[g.into()])?;
        ctx.eval(code.as_bytes(), "[eval]")
    });
}
