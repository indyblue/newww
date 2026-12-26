//! Web platform APIs for any context: Node-style ones and windows alike.

use crate::builtin::{lazy_property, require_member};
use crate::event_loop::{EventLoop, Uncaught};
use crate::events::{self, EventInit};
use crate::util::functions;
use crate::{clone, encoding, ports};
use nw_js::{Args, CONFIG, Context, HIDDEN, JsResult, Object, Sym, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ConsoleLevel {
    Debug,
    Log,
    Info,
    Warn,
    Error,
}

type ConsoleHook = Rc<dyn Fn(&mut Context, ConsoleLevel, &str)>;
#[derive(Default)]
struct ConsoleState(RefCell<Option<ConsoleHook>>);

fn console_state(ctx: &mut Context) -> Rc<ConsoleState> {
    if let Some(c) = ctx.data::<ConsoleState>() {
        return c;
    }
    let c = Rc::new(ConsoleState::default());
    ctx.set_data(c.clone());
    c
}
/// Redirects console output; by default it goes to stdout, and to stderr for warnings and
/// errors. The text has no trailing newline.
pub fn set_console_hook(ctx: &mut Context, f: impl Fn(&mut Context, ConsoleLevel, &str) + 'static) {
    *console_state(ctx).0.borrow_mut() = Some(Rc::new(f));
}
/// Prints like `console.log` and its variants, but takes finished text.
pub fn console_write(ctx: &mut Context, level: ConsoleLevel, text: &str) {
    let hook = console_state(ctx).0.borrow().clone();
    if let Some(h) = hook {
        return h(ctx, level, text);
    }
    use std::io::Write;
    let line = format!("{text}\n");
    // Nobody left to tell when the output is closed.
    let _ = match level {
        ConsoleLevel::Warn | ConsoleLevel::Error => std::io::stderr().write_all(line.as_bytes()),
        _ => std::io::stdout().write_all(line.as_bytes()),
    };
}

/// Text for an uncaught error, with `util.inspect` for the details.
pub fn describe(ctx: &mut Context, e: &Value) -> String {
    let r = require_member(ctx, "internal/inspect", "inspect").and_then(|f| ctx.call(&f, &Value::Undefined, std::slice::from_ref(e)));
    match r {
        Ok(Value::String(s)) => s.to_string(),
        _ => ctx.describe_error(e),
    }
}

/// Reports an error the way browsers do: an `error` or `unhandledrejection` event on the global
/// object, then the console unless the event was canceled.
/// Fires `error` or `unhandledrejection` at the global object. Returns whether that settled it.
pub fn fire_error(ctx: &mut Context, e: &Value, kind: Uncaught, promise: Option<&Object>) -> bool {
    let g = ctx.global();
    let init = EventInit { cancelable: true, ..Default::default() };
    let text = ctx.describe_error(e);
    match kind {
        Uncaught::Exception => {
            let first = text.lines().next().unwrap_or_default();
            let (file, line, col) = position(&text);
            events::has_listeners(ctx, &g, "error")
                && !events::fire(ctx, &g, "ErrorEvent", "error", init, &[
                    ("message", format!("Uncaught {first}").into()),
                    ("filename", file.into()),
                    ("lineno", line.into()),
                    ("colno", col.into()),
                    ("error", e.clone()),
                ])
        }
        Uncaught::Rejection => {
            events::has_listeners(ctx, &g, "unhandledrejection")
                && !events::fire(ctx, &g, "PromiseRejectionEvent", "unhandledrejection", init, &[
                    ("promise", promise.into()),
                    ("reason", e.clone()),
                ])
        }
    }
}
/// Tells the page's handlers about an uncaught error, or else the console.
pub fn report_error(ctx: &mut Context, e: &Value, kind: Uncaught, promise: Option<&Object>) {
    // Errors in the handlers for errors only go to the console.
    thread_local!(static REPORTING: Cell<bool> = const { Cell::new(false) });
    let settled = if kind == Uncaught::Rejection {
        fire_error(ctx, e, kind, promise)
    } else {
        !REPORTING.replace(true) && {
            let r = fire_error(ctx, e, kind, promise);
            REPORTING.set(false);
            r
        }
    };
    if !settled {
        let text = describe(ctx, e);
        let what = if kind == Uncaught::Rejection { "Uncaught (in promise)" } else { "Uncaught" };
        console_write(ctx, ConsoleLevel::Error, &format!("{what} {text}"));
    }
}
/// File, line and column of the innermost frame in a stack trace.
pub fn position(stack: &str) -> (String, u32, u32) {
    let frame = stack.lines().find_map(|l| l.trim().strip_prefix("at ")).unwrap_or_default();
    let place = frame.rsplit_once('(').map_or(frame, |(_, p)| p.trim_end_matches(')'));
    let mut it = place.rsplitn(3, ':');
    let (col, line) = (it.next(), it.next());
    let num = |s: Option<&str>| s.and_then(|s| s.parse().ok()).unwrap_or(0);
    (it.next().unwrap_or_default().into(), num(line), num(col))
}

// ---------------------------------------------------------------- timers

/// Delay in milliseconds as browsers and Node clamp it.
fn delay(ctx: &mut Context, v: &Value) -> JsResult<Duration> {
    let ms = if v.is_undefined() { 0.0 } else { ctx.to_number(v)? };
    let ms = if (1.0..=i32::MAX as f64).contains(&ms) { ms } else { 1.0 };
    Ok(Duration::from_micros((ms * 1000.0) as u64))
}
fn callback(ctx: &mut Context, args: &[Value], skip: usize) -> JsResult<impl Fn(&mut Context) -> JsResult<()> + 'static> {
    let f = args.at(0).clone();
    if !f.is_callable() {
        let e = ctx.type_error("The \"callback\" argument must be of type function.");
        if let Value::Object(o) = &e {
            ctx.def(o, "code", "ERR_INVALID_ARG_TYPE", nw_js::ALL);
        }
        return Err(e);
    }
    let rest: Vec<Value> = args.iter().skip(skip).cloned().collect();
    let context = ctx.async_context.clone();
    Ok(move |ctx: &mut Context| {
        let outer = std::mem::replace(&mut ctx.async_context, context.clone());
        let r = ctx.call(&f, &Value::Undefined, &rest);
        ctx.async_context = outer;
        r.map(drop)
    })
}
fn set_timer(ctx: &mut Context, args: &[Value], repeat: bool) -> JsResult<Value> {
    let f = callback(ctx, args, 2)?;
    let d = delay(ctx, args.at(1))?;
    Ok(EventLoop::of(ctx).add_timer(d, repeat, f).into())
}
/// Timer id from a number or a Node `Timeout`; None for anything else.
fn timer_id(ctx: &mut Context, v: &Value) -> JsResult<Option<u64>> {
    if v.is_nullish() {
        return Ok(None);
    }
    let n = ctx.to_number(v)?;
    Ok((n >= 1.0).then_some(n as u64))
}
fn clear_timer(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    if let Some(id) = timer_id(ctx, args.at(0))? {
        EventLoop::of(ctx).clear_timer(id);
    }
    Ok(Value::Undefined)
}
fn set_immediate(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let f = callback(ctx, args, 1)?;
    Ok(EventLoop::of(ctx).add_immediate(f).into())
}
fn clear_immediate(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    if let Some(id) = timer_id(ctx, args.at(0))? {
        EventLoop::of(ctx).clear_immediate(id);
    }
    Ok(Value::Undefined)
}

pub(crate) fn timers_native(ctx: &mut Context) -> JsResult<Object> {
    Ok(functions(ctx, &[
        ("setTimeout", 2, |ctx, _, args| set_timer(ctx, args, false)),
        ("setInterval", 2, |ctx, _, args| set_timer(ctx, args, true)),
        ("setImmediate", 1, set_immediate),
        ("clear", 1, clear_timer),
        ("clearImmediate", 1, clear_immediate),
        ("refresh", 1, |ctx, _, args| {
            let id = timer_id(ctx, args.at(0))?.unwrap_or(0);
            Ok(EventLoop::of(ctx).refresh_timer(id).into())
        }),
        ("setRef", 2, |ctx, _, args| {
            let id = timer_id(ctx, args.at(0))?.unwrap_or(0);
            EventLoop::of(ctx).set_timer_ref(id, args.at(1).truthy());
            Ok(Value::Undefined)
        }),
        ("active", 0, |ctx, _, _| {
            let counts = EventLoop::of(ctx).active().map(|n| (n as f64).into());
            Ok(ctx.new_array(counts.to_vec()).into())
        }),
        ("setImmediateRef", 2, |ctx, _, args| {
            let id = timer_id(ctx, args.at(0))?.unwrap_or(0);
            EventLoop::of(ctx).set_immediate_ref(id, args.at(1).truthy());
            Ok(Value::Undefined)
        }),
        ("nextTick", 1, |ctx, _, args| {
            let f = callback(ctx, args, 1)?;
            EventLoop::of(ctx).next_tick(f);
            Ok(Value::Undefined)
        }),
    ]))
}

// ---------------------------------------------------------------- small bindings

pub(crate) fn console_native(ctx: &mut Context) -> JsResult<Object> {
    Ok(functions(ctx, &[
        // (level, text)
        ("write", 2, |ctx, _, args| {
            use ConsoleLevel::*;
            let level = [Debug, Log, Info, Warn, Error][(ctx.to_index(args.at(0))? as usize).min(4)];
            let text = ctx.to_string(args.at(1))?.to_string();
            console_write(ctx, level, &text);
            Ok(Value::Undefined)
        }),
        ("now", 0, |ctx, _, _| Ok(events::now(ctx).into())),
        // `\n    at ...` lines of the caller.
        ("stack", 0, |ctx, _, _| {
            let mut s = String::new();
            ctx.write_stack(&mut s, 1);
            Ok(s.into())
        }),
    ]))
}

/// What `inspect` cannot find out from JS.
pub(crate) fn inspect_native(ctx: &mut Context) -> JsResult<Object> {
    use nw_js::Kind;
    Ok(functions(ctx, &[
        // [state, value] of a promise: 0 pending, 1 fulfilled, 2 rejected.
        ("promise", 1, |ctx, _, args| {
            let Some((state, v)) = args.at(0).as_object().and_then(|o| ctx.promise_state(o)) else {
                return Ok(Value::Undefined);
            };
            Ok(ctx.new_array(vec![(state as i32).into(), v]).into())
        }),
        ("asyncContext", 0, |ctx, _, _| Ok(ctx.async_context.clone())),
        ("setAsyncContext", 1, |ctx, _, args| {
            ctx.async_context = args.at(0).clone();
            Ok(Value::Undefined)
        }),
        // [target, handler] of a proxy, or null once revoked.
        ("proxy", 1, |ctx, _, args| {
            let Some(Kind::Proxy(p)) = args.at(0).as_object().map(|o| o.kind()) else { return Ok(Value::Undefined) };
            let pair = p.pair.borrow().clone();
            Ok(pair.map_or(Value::Null, |(t, h)| ctx.new_array(vec![t.into(), h.into()]).into()))
        }),
        // Enumerable names of a typed array or buffer, without its indexes, which can be millions.
        ("namedKeys", 1, |ctx, _, args| {
            let Some(o) = args.at(0).as_object().filter(|o| !matches!(o.kind(), Kind::Proxy(_))) else { return Ok(ctx.new_array(Vec::new()).into()) };
            let mut names = Vec::new();
            for k in o.raw_keys() {
                if k.is_string() && !matches!(k, nw_js::PropKey::Index(_)) && ctx.get_own(o, &k)?.is_some_and(|p| p.enumerable()) {
                    names.push(k.to_value());
                }
            }
            Ok(ctx.new_array(names).into())
        }),
        // (event target, type)
        ("listeners", 2, |ctx, _, args| {
            let Some(o) = args.at(0).as_object() else { return Ok(Value::Undefined) };
            let ty = ctx.to_string(args.at(1))?;
            let all = events::listeners(ctx, o).into_iter().filter(|l| l.ty == ty).map(|l| l.callback).collect();
            Ok(ctx.new_array(all).into())
        }),
        // The internal class, whatever prototypes and tags say.
        ("classOf", 1, |_, _, args| {
            Ok(match args.at(0) {
                Value::Object(o) => match o.kind() {
                    Kind::Symbol(_) => "Symbol",
                    Kind::BigInt(_) => "BigInt",
                    Kind::ArrayBuffer(b) if b.shared => "SharedArrayBuffer",
                    Kind::ArrayBuffer(_) => "ArrayBuffer",
                    Kind::TypedArray(t) => t.ty.name(),
                    Kind::DataView(_) => "DataView",
                    Kind::Namespace(_) => "Module",
                    Kind::Generator(_) => "Generator",
                    Kind::Proxy(_) => "Proxy",
                    _ => o.class_name(),
                }
                .into(),
                _ => Value::Undefined,
            })
        }),
    ]))
}

pub(crate) fn events_native(ctx: &mut Context) -> JsResult<Object> {
    Ok(functions(ctx, &[
        // (prototype, types)
        ("defineHandlers", 2, |ctx, _, args| {
            let mut types = Vec::new();
            for t in ctx.list_from_array_like(args.at(1))? {
                types.push(crate::util::string_arg(ctx, &t)?);
            }
            if let Value::Object(p) = args.at(0) {
                events::define_handlers(ctx, p, &types.iter().map(String::as_str).collect::<Vec<_>>());
            }
            Ok(Value::Undefined)
        }),
        // Dispatches a trusted event: (target, class, type, fields)
        ("fire", 4, |ctx, _, args| {
            let Value::Object(target) = args.at(0) else { return Ok(Value::Undefined) };
            let (class, ty) = (crate::util::string_arg(ctx, args.at(1))?, crate::util::string_arg(ctx, args.at(2))?);
            let e = events::new_event(ctx, &class, &ty, EventInit::default(), &[]);
            if let (Value::Object(o), Some(ev)) = (args.at(3), e.host::<events::Event>()) {
                for k in ctx.enumerable_keys(o)? {
                    let v = ctx.get(o, &k)?;
                    ev.set_field(&k.to_js_str().to_string(), v);
                }
            }
            Ok(events::dispatch(ctx, target, &e).into())
        }),
    ]))
}

fn structured_clone(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    if args.is_empty() {
        return Err(ctx.type_error("structuredClone requires 1 argument"));
    }
    let transfer = ports::transfer_arg(ctx, args.at(1))?;
    let m = clone::serialize(ctx, args.at(0), &transfer)?;
    Ok(m.deserialize(ctx)?.0)
}

/// Globals implemented in JS, loaded on first use.
const LAZY: &[(&str, &[&str])] = &[
    ("internal/abort", &["AbortController", "AbortSignal"]),
    ("internal/blob", &["Blob", "File", "FormData"]),
    ("internal/compression", &["CompressionStream", "DecompressionStream"]),
    ("internal/dom_exception", &["DOMException"]),
    ("internal/fetch", &["fetch", "Headers", "Request", "Response"]),
    ("internal/performance", &["PerformanceEntry", "PerformanceMark", "PerformanceMeasure", "PerformanceObserver"]),
    ("internal/url", &["URL", "URLSearchParams"]),
    ("internal/webcrypto", &["crypto", "Crypto", "CryptoKey", "SubtleCrypto"]),
    ("internal/websocket", &["WebSocket"]),
    ("internal/web_streams", &[
        "ReadableStream", "ReadableStreamDefaultReader", "ReadableStreamBYOBReader", "ReadableStreamBYOBRequest", "ReadableStreamDefaultController",
        "ReadableByteStreamController", "WritableStream", "WritableStreamDefaultWriter", "WritableStreamDefaultController",
        "TransformStream", "TransformStreamDefaultController", "CountQueuingStrategy", "ByteLengthQueuingStrategy",
        "TextEncoderStream", "TextDecoderStream",
    ]),
];

/// Installs the web APIs into the current realm's global object.
pub fn install(ctx: &mut Context) {
    let l = EventLoop::of(ctx);
    l.set_uncaught_hook(report_error);
    events::install(ctx);
    encoding::install(ctx);
    ports::install(ctx);
    let g = ctx.global();
    for (module, names) in LAZY {
        for name in *names {
            lazy_property(ctx, &g, name, module, false);
        }
    }
    lazy_property(ctx, &g, "console", "internal/console", true);
    if cfg!(feature = "wasm") {
        lazy_property(ctx, &g, "WebAssembly", "internal/wasm", true);
    }
    ctx.methods(&g, &[
        ("setTimeout", 2, |ctx, _, args| set_timer(ctx, args, false)),
        ("setInterval", 2, |ctx, _, args| set_timer(ctx, args, true)),
        ("setImmediate", 1, set_immediate),
        ("clearTimeout", 1, clear_timer),
        ("clearInterval", 1, clear_timer),
        ("clearImmediate", 1, clear_immediate),
        ("queueMicrotask", 1, |ctx, _, args| {
            let f = callback(ctx, args, args.len())?;
            ctx.enqueue_job(f);
            Ok(Value::Undefined)
        }),
        ("structuredClone", 1, structured_clone),
        ("reportError", 1, |ctx, _, args| {
            crate::event_loop::report_uncaught(ctx, args.at(0));
            Ok(Value::Undefined)
        }),
    ]);
    let proto = events::event_target_proto(ctx);
    let p = ctx.new_object_with_proto(Some(proto));
    let start = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64() * 1000.0;
    let origin = start - events::now(ctx);
    ctx.def(&p, "timeOrigin", origin, nw_js::ENUMERABLE);
    ctx.method(&p, "now", 0, |ctx, _, _| Ok(events::now(ctx).into()));
    ctx.def(&p, Sym::ToStringTag, "Performance", CONFIG);
    const TIMING: &[&str] = &[
        "mark", "measure", "clearMarks", "clearMeasures", "getEntries", "getEntriesByName", "getEntriesByType", "timerify",
        "eventLoopUtilization", "toJSON",
    ];
    for name in TIMING {
        lazy_property(ctx, &p, name, "internal/performance", false);
    }
    ctx.def(&g, "performance", &p, HIDDEN);
}

