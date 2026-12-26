//! Built-in modules written in JS, compiled on first use.
//!
//! Each is a CommonJS-style function body with `exports`, `require` (other built-ins), `module`
//! and `native` (Rust bindings by name). With `NEWWW_JS_DIR` set, sources are read from that
//! directory first, so that editing them needs no rebuild.

use nw_js::{Args, CONFIG, Context, Desc, HIDDEN, JsResult, Object, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Creates a Rust binding object.
pub type NativeInit = fn(&mut Context) -> JsResult<Object>;

macro_rules! sources {
    ($($name:literal),* $(,)?) => { &[$(($name, include_str!(concat!("../js/", $name, ".js")))),*] };
}
/// Public modules come first; names starting with `internal/` cannot be required by users.
static SOURCES: &[(&str, &str)] = sources![
    "assert",
    "assert/strict",
    "async_hooks",
    "buffer",
    "child_process",
    "cluster",
    "console",
    "constants",
    "crypto",
    "dgram",
    "diagnostics_channel",
    "dns",
    "dns/promises",
    "events",
    "fs",
    "fs/promises",
    "http",
    "http2",
    "https",
    "inspector",
    "inspector/promises",
    "internal/abort",
    "internal/addons",
    "internal/blob",
    "internal/blocklist",
    "internal/compression",
    "internal/console",
    "internal/deep_equal",
    "internal/dom_exception",
    "internal/errors",
    "internal/fetch",
    "internal/fs_streams",
    "internal/glob",
    "internal/inspect",
    "internal/ipc",
    "internal/keys",
    "internal/lazy",
    "internal/mime",
    "internal/mock",
    "internal/npm",
    "internal/performance",
    "internal/pipe",
    "internal/semver",
    "internal/serialize",
    "internal/stack",
    "internal/status_codes",
    "internal/stdio",
    "internal/test_files",
    "internal/test_reporters",
    "internal/test_runner",
    "internal/url",
    "internal/wasm",
    "internal/web_streams",
    "internal/webcrypto",
    "internal/websocket",
    "internal/x509",
    "module",
    "net",
    "net/promises",
    "os",
    "path",
    "path/posix",
    "path/win32",
    "perf_hooks",
    "process",
    "punycode",
    "querystring",
    "readline",
    "readline/promises",
    "repl",
    "sea",
    "sqlite",
    "stream",
    "stream/consumers",
    "stream/promises",
    "stream/web",
    "string_decoder",
    "sys",
    "test",
    "test/reporters",
    "timers",
    "timers/promises",
    "tls",
    "trace_events",
    "tty",
    "url",
    "util",
    "util/types",
    "v8",
    "vm",
    "worker_threads",
    "zlib",
];

pub(crate) struct Builtins {
    modules: RefCell<HashMap<String, Object>>,
    natives: RefCell<HashMap<String, Object>>,
    sources: RefCell<HashMap<&'static str, &'static str>>,
    native_inits: RefCell<HashMap<&'static str, NativeInit>>,
    dir: Option<String>,
}

pub(crate) fn builtins(ctx: &mut Context) -> Rc<Builtins> {
    if let Some(b) = ctx.data::<Builtins>() {
        return b;
    }
    let b = Rc::new(Builtins {
        modules: RefCell::default(),
        natives: RefCell::default(),
        sources: RefCell::default(),
        native_inits: RefCell::default(),
        dir: std::env::var("NEWWW_JS_DIR").ok(),
    });
    ctx.set_data(b.clone());
    b
}

/// Adds a built-in module, for embedders: `require(name)` then finds it.
pub fn register_module(ctx: &mut Context, name: &'static str, source: &'static str) {
    builtins(ctx).sources.borrow_mut().insert(name, source);
}
/// Adds a binding that built-in modules get with `native(name)`.
pub fn register_native(ctx: &mut Context, name: &'static str, init: NativeInit) {
    builtins(ctx).native_inits.borrow_mut().insert(name, init);
}

/// Only in builds with the feature.
const SQLITE: &str = "sqlite";
/// Load only with `node:` in front, as there are packages with these names.
const PREFIXED: [&str; 4] = [SQLITE, "sea", "test", "test/reporters"];

/// Whether `name` is a module users may load, with or without `node:`.
pub fn is_builtin(ctx: &mut Context, name: &str) -> bool {
    let plain = name.strip_prefix("node:");
    let name = match plain.unwrap_or(name) {
        SQLITE if !cfg!(feature = "sqlite") => return false,
        name if plain.is_none() && PREFIXED.contains(&name) => return false,
        name => name,
    };
    !name.starts_with("internal/")
        && (SOURCES.iter().any(|s| s.0 == name) || builtins(ctx).sources.borrow().contains_key(name))
}

fn source(b: &Builtins, name: &str) -> Option<Vec<u8>> {
    if let Some(d) = &b.dir
        && let Ok(s) = std::fs::read(format!("{d}/{name}.js"))
    {
        return Some(s);
    }
    let own = b.sources.borrow().get(name).copied();
    own.or_else(|| SOURCES.iter().find(|s| s.0 == name).map(|s| s.1)).map(|s| s.as_bytes().to_vec())
}

pub fn unknown(ctx: &mut Context, name: &str) -> Value {
    let hint = if name == SQLITE { " (built without the cargo feature `sqlite`)" } else { "" };
    crate::util::coded_error(ctx, "ERR_UNKNOWN_BUILTIN_MODULE", &format!("No such built-in module: node:{name}{hint}"))
}

/// `module.exports` of a built-in, running it on first use.
pub fn require(ctx: &mut Context, name: &str) -> JsResult<Value> {
    let b = builtins(ctx);
    let known = b.modules.borrow().get(name).cloned();
    if let Some(m) = known {
        return ctx.get(&m, "exports");
    }
    let Some(src) = source(&b, name) else {
        return Err(unknown(ctx, name));
    };
    let f = ctx.compile_function(&["exports", "require", "module", "native"], &src, &format!("node:{name}"))?;
    let module = ctx.new_object();
    let exports: Value = ctx.new_object().into();
    ctx.def(&module, "exports", exports.clone(), nw_js::ALL);
    b.modules.borrow_mut().insert(name.into(), module.clone());
    let require = shared_fn(ctx, &b, "require", |ctx, _, args| {
        let name = crate::util::string_arg(ctx, args.at(0))?;
        require(ctx, &name)
    });
    let native = shared_fn(ctx, &b, "native", |ctx, _, args| {
        let name = crate::util::string_arg(ctx, args.at(0))?;
        native(ctx, &name).map(Into::into)
    });
    let r = ctx.call(&f.into(), &exports, &[exports.clone(), require.into(), (&module).into(), native.into()]);
    if let Err(e) = r {
        b.modules.borrow_mut().remove(name);
        return Err(e);
    }
    ctx.get(&module, "exports")
}
/// One function object for all modules, kept among the natives.
fn shared_fn(ctx: &mut Context, b: &Builtins, name: &str, f: nw_js::function::NativeFn) -> Object {
    b.natives.borrow_mut().entry(format!("fn {name}")).or_insert_with(|| ctx.new_function(name, 1, f)).clone()
}

/// Property of a built-in module's exports.
pub fn require_member(ctx: &mut Context, module: &str, member: &str) -> JsResult<Value> {
    match require(ctx, module)? {
        Value::Object(o) => ctx.get(&o, member),
        _ => Ok(Value::Undefined),
    }
}

/// A Rust binding object.
pub fn native(ctx: &mut Context, name: &str) -> JsResult<Object> {
    let b = builtins(ctx);
    if let Some(o) = b.natives.borrow().get(name) {
        return Ok(o.clone());
    }
    let own = b.native_inits.borrow().get(name).copied();
    let Some(init) = own.or_else(|| crate::native_init(name)) else {
        return Err(ctx.error(&format!("No native binding '{name}'")));
    };
    let o = init(ctx)?;
    b.natives.borrow_mut().insert(name.into(), o.clone());
    Ok(o)
}

/// Defines a property that loads `module` when first read, then becomes a plain value:
/// the export called like the property, or the whole module with `whole`.
pub fn lazy_property(ctx: &mut Context, o: &Object, name: &str, module: &str, whole: bool) {
    let get = ctx.new_data_function(name, 0, |ctx, this, _, d| {
        let (name, module) = (crate::util::string_arg(ctx, d.at(0))?, crate::util::string_arg(ctx, d.at(1))?);
        let v = if d.at(2).truthy() { require(ctx, &module)? } else { require_member(ctx, &module, &name)? };
        let o = this.as_object().cloned().unwrap_or_else(|| ctx.global());
        ctx.define_or_throw(&o, name.as_str(), Desc::data(v.clone(), HIDDEN))?;
        Ok(v)
    }, vec![name.into(), module.into(), whole.into()]);
    let set = ctx.new_data_function(name, 1, |ctx, this, args, d| {
        let name = crate::util::string_arg(ctx, d.at(0))?;
        let o = this.as_object().cloned().unwrap_or_else(|| ctx.global());
        ctx.define_or_throw(&o, name.as_str(), Desc::data(args.at(0).clone(), HIDDEN))?;
        Ok(Value::Undefined)
    }, vec![name.into()]);
    let _ = ctx.define_or_throw(o, name, Desc::accessor(Some(get), Some(set), CONFIG));
}

/// Names of all public modules.
pub fn names(ctx: &mut Context) -> Vec<&'static str> {
    let own: Vec<_> = builtins(ctx).sources.borrow().keys().copied().collect();
    let all = SOURCES.iter().map(|s| s.0).chain(own).filter(|n| !n.starts_with("internal/") && !PREFIXED.contains(n));
    let sqlite = cfg!(feature = "sqlite").then_some("node:sqlite");
    let mut all: Vec<_> = all.chain(sqlite).chain(["node:sea", "node:test", "node:test/reporters"]).collect();
    all.sort_unstable();
    all
}
