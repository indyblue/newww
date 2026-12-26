//! Binding under `fetch`: the JS side has the classes, this side does the transfer.

use crate::event_loop::EventLoop;
use crate::http_client::{self as http, Body, Cancel, Redirect, Request};
use crate::url::Url;
use crate::util::{bytes_arg, functions, string_arg, uint8_array};
use nw_js::{Args, Context, Host, JsResult, Object, Value};
use std::io::{self, Read};
use std::sync::{Arc, Mutex, PoisonError};

/// A running request, and later its body.
#[derive(Clone, Default)]
struct Transfer {
    cancel: Cancel,
    body: Arc<Mutex<Option<Body>>>,
}
impl Host for Transfer {
    fn class_name(&self) -> &'static str {
        "Transfer"
    }
}

/// Makes `fetch` in a context follow `exports` of this built-in module:
/// `cookies(request)` tells whether a request takes part in the app's cookies, `userAgent` is for
/// requests without one, and `hooks(request)` may return `{ before(sent), received(head), done(error) }`.
pub struct Policy(pub &'static str);

/// `TypeError: fetch failed` with the reason as its cause, as in Node.
fn network_error(ctx: &mut Context, e: &io::Error, host: &str) -> Value {
    let cause = match e.to_string() {
        m if m.starts_with("getaddrinfo") => {
            let c = crate::util::coded_error(ctx, "ENOTFOUND", &m);
            if let Value::Object(o) = &c {
                ctx.def(o, "hostname", host, nw_js::ALL);
            }
            c
        }
        m if e.raw_os_error().is_none() => match e.get_ref().and_then(|e| e.downcast_ref()) {
            Some(e) => crate::util::coded_error(ctx, crate::tls::code(e), &m),
            None => ctx.error(&m),
        },
        _ => crate::util::io_error(ctx, e, "connect", None),
    };
    let err = ctx.type_error("fetch failed");
    if let Value::Object(o) = &err {
        ctx.def(o, nw_js::K::cause, cause, nw_js::HIDDEN);
    }
    err
}

/// `(method, url, [name, value, ...], body, redirect, cookies, callback(err, status, reason, headers, url, redirected))`
fn start(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let (method, url) = (string_arg(ctx, args.at(0))?, string_arg(ctx, args.at(1))?);
    let Some(url) = Url::parse(&url, None) else { return Err(ctx.type_error("Invalid URL")) };
    let mut headers = Vec::new();
    for pair in ctx.list_from_array_like(args.at(2))?.chunks(2) {
        headers.push((string_arg(ctx, &pair[0])?, string_arg(ctx, pair.at(1))?));
    }
    let body = if args.at(3).is_nullish() { None } else { Some(bytes_arg(ctx, args.at(3))?) };
    let redirect = match string_arg(ctx, args.at(4))?.as_str() {
        "error" => Redirect::Error,
        "manual" => Redirect::Manual,
        _ => Redirect::Follow,
    };
    // A page uses its own session. The main process can select one explicitly, including zero.
    let cookies = args.at(5).as_f64().map(|n| n as u32).or_else(|| args.at(5).truthy().then(|| crate::cookies::partition(ctx)));
    let cb = args.at(6).clone();
    let t = Transfer::default();
    let (cancel, slot) = (t.cancel.clone(), t.body.clone());
    let host = url.host.clone().unwrap_or_default();
    EventLoop::of(ctx).spawn_blocking(
        move || {
            http::send(Request { method, url, headers, body, cookies }, redirect, &cancel).map(|r| {
                *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(r.body);
                (r.head, r.url.href(), r.redirected)
            })
        },
        move |ctx, r| {
            let args = match r {
                Err(e) => vec![network_error(ctx, &e, &host)],
                Ok((head, url, redirected)) => {
                    let h = head.headers.into_iter().flat_map(|(k, v)| [k.into(), v.into()]).collect();
                    let h = ctx.new_array(h);
                    vec![Value::Null, (head.status as i32).into(), head.reason.into(), h.into(), url.into(), redirected.into()]
                }
            };
            call(ctx, &cb, &args);
        },
    );
    let proto = ctx.intr(nw_js::I::ObjectP);
    Ok(ctx.new_host(t, proto).into())
}
fn call(ctx: &mut Context, f: &Value, args: &[Value]) {
    if let Err(e) = ctx.call(f, &Value::Undefined, args) {
        crate::event_loop::report_uncaught(ctx, &e);
    }
}
fn transfer(ctx: &mut Context, v: &Value) -> JsResult<Transfer> {
    match v.as_object().and_then(|o| o.host::<Transfer>()) {
        Some(t) => Ok(t.clone()),
        None => Err(ctx.type_error("not a transfer")),
    }
}

/// `(transfer, callback(err, chunk | null))`
fn read(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let t = transfer(ctx, args.at(0))?;
    let cb = args.at(1).clone();
    EventLoop::of(ctx).spawn_blocking(
        move || {
            let mut slot = t.body.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(body) = &mut *slot else { return Ok(Vec::new()) };
            let mut buf = vec![0; 1 << 16];
            let n = body.read(&mut buf);
            if !matches!(n, Ok(1..)) {
                *slot = None;
            }
            buf.truncate(n?);
            Ok::<_, io::Error>(buf)
        },
        move |ctx, r| {
            let args = match r {
                Err(e) => vec![{
                    let cause = ctx.error(&e.to_string());
                    let err = ctx.type_error("terminated");
                    if let Value::Object(o) = &err {
                        ctx.def(o, nw_js::K::cause, cause, nw_js::HIDDEN);
                    }
                    err
                }],
                Ok(b) if b.is_empty() => vec![Value::Null, Value::Null],
                Ok(b) => vec![Value::Null, uint8_array(ctx, b)],
            };
            call(ctx, &cb, &args);
        },
    );
    Ok(Value::Undefined)
}

pub(crate) fn native(ctx: &mut Context) -> JsResult<Object> {
    Ok(functions(ctx, &[
        ("start", 7, start),
        ("policy", 0, |ctx, _, _| Ok(ctx.data::<Policy>().map_or(Value::Null, |p| p.0.into()))),
        ("read", 2, read),
        ("cancel", 1, |ctx, _, args| {
            transfer(ctx, args.at(0))?.cancel.cancel();
            Ok(Value::Undefined)
        }),
        // For `fetch("file:///...")`: (url, callback(err, bytes))
        ("readFile", 2, |ctx, _, args| {
            let url = string_arg(ctx, args.at(0))?;
            let cb = args.at(1).clone();
            let Some(path) = crate::url::file_url_to_path(&url) else { return Err(ctx.type_error("Invalid file URL")) };
            EventLoop::of(ctx).spawn_blocking(move || std::fs::read(&path), move |ctx, r| {
                let args = match r {
                    Err(e) => vec![network_error(ctx, &e, "")],
                    Ok(b) => vec![Value::Null, uint8_array(ctx, b)],
                };
                call(ctx, &cb, &args);
            });
            Ok(Value::Undefined)
        }),
    ]))
}
