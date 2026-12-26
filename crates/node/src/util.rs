//! Helpers for native functions.

use nw_js::typed::ElemType;
use nw_js::{Context, HIDDEN, JsResult, JsStr, Kind, Object, Value};

/// Runs `f` on the bytes of an ArrayBuffer or view; None for anything else.
pub fn with_bytes<R>(v: &Value, f: impl FnOnce(&[u8]) -> R) -> Option<R> {
    match v.as_object()?.kind() {
        Kind::TypedArray(t) | Kind::DataView(t) => Some(t.with_bytes(f)),
        Kind::ArrayBuffer(b) => Some(b.with(f)),
        _ => None,
    }
}
pub fn with_bytes_mut<R>(v: &Value, f: impl FnOnce(&mut [u8]) -> R) -> Option<R> {
    match v.as_object()?.kind() {
        Kind::TypedArray(t) | Kind::DataView(t) => Some(t.with_bytes_mut(f)),
        Kind::ArrayBuffer(b) => Some(b.with_mut(|b| f(b))),
        _ => None,
    }
}
/// Copies the bytes of a buffer, a view, or a string as UTF-8.
pub fn bytes_arg(ctx: &mut Context, v: &Value) -> JsResult<Vec<u8>> {
    if let Value::String(s) = v {
        return Ok(utf8(s));
    }
    match with_bytes(v, |b| b.to_vec()) {
        Some(b) => Ok(b),
        None => Err(ctx.type_error("expected a string, ArrayBuffer or view")),
    }
}
/// UTF-8 with lone surrogates replaced.
pub fn utf8(s: &JsStr) -> Vec<u8> {
    s.to_string().into_bytes()
}
pub fn string_arg(ctx: &mut Context, v: &Value) -> JsResult<String> {
    Ok(ctx.to_string(v)?.to_string())
}
pub fn uint8_array(ctx: &Context, bytes: Vec<u8>) -> Value {
    ctx.new_typed_array(ElemType::U8, bytes).into()
}

/// `DOMException` with the given name.
pub fn dom_exception(ctx: &mut Context, name: &str, msg: &str) -> Value {
    let global = ctx.global();
    if let Ok(Value::Object(c)) = ctx.get(&global, "DOMException")
        && let Ok(e) = ctx.construct(&c, &[msg.into(), name.into()], None)
    {
        return e;
    }
    ctx.error(&format!("{name}: {msg}"))
}
/// Error with a Node-style `code` property.
pub fn coded_error(ctx: &mut Context, code: &str, msg: &str) -> Value {
    let e = ctx.error(msg);
    with_code(ctx, e, code)
}
pub fn coded_type_error(ctx: &mut Context, code: &str, msg: &str) -> Value {
    let e = ctx.type_error(msg);
    with_code(ctx, e, code)
}
fn with_code(ctx: &mut Context, e: Value, code: &str) -> Value {
    if let Value::Object(o) = &e {
        ctx.def(o, "code", code, nw_js::ALL);
    }
    e
}

/// The `code` and text Node uses for an OS error.
pub fn errno_name(e: &std::io::Error) -> (&'static str, &'static str) {
    use std::io::ErrorKind::*;
    match e.kind() {
        NotFound => ("ENOENT", "no such file or directory"),
        PermissionDenied if e.raw_os_error() == Some(1) => ("EPERM", "operation not permitted"),
        PermissionDenied => ("EACCES", "permission denied"),
        ConnectionRefused => ("ECONNREFUSED", "connection refused"),
        ConnectionReset => ("ECONNRESET", "connection reset by peer"),
        ConnectionAborted => ("ECONNABORTED", "software caused connection abort"),
        HostUnreachable => ("EHOSTUNREACH", "host is unreachable"),
        NetworkUnreachable => ("ENETUNREACH", "network is unreachable"),
        NotConnected => ("ENOTCONN", "socket is not connected"),
        AddrInUse => ("EADDRINUSE", "address already in use"),
        AddrNotAvailable => ("EADDRNOTAVAIL", "address not available"),
        BrokenPipe => ("EPIPE", "broken pipe"),
        AlreadyExists => ("EEXIST", "file already exists"),
        WouldBlock => ("EAGAIN", "resource temporarily unavailable"),
        NotADirectory => ("ENOTDIR", "not a directory"),
        IsADirectory => ("EISDIR", "illegal operation on a directory"),
        DirectoryNotEmpty => ("ENOTEMPTY", "directory not empty"),
        ReadOnlyFilesystem => ("EROFS", "read-only file system"),
        StorageFull => ("ENOSPC", "no space left on device"),
        FileTooLarge => ("EFBIG", "file too large"),
        ExecutableFileBusy => ("ETXTBSY", "text file is busy"),
        CrossesDevices => ("EXDEV", "cross-device link not permitted"),
        TooManyLinks => ("EMLINK", "too many links"),
        InvalidFilename => ("ENAMETOOLONG", "name too long"),
        ArgumentListTooLong => ("E2BIG", "argument list too long"),
        Interrupted => ("EINTR", "interrupted system call"),
        InvalidInput => ("EINVAL", "invalid argument"),
        TimedOut => ("ETIMEDOUT", "connection timed out"),
        UnexpectedEof => ("EOF", "end of file"),
        _ => match e.raw_os_error() {
            Some(3) => ("ESRCH", "no such process"),
            Some(8) => ("ENOEXEC", "exec format error"),
            Some(9) => ("EBADF", "bad file descriptor"),
            Some(10) => ("ECHILD", "no child processes"),
            Some(12) => ("ENOMEM", "not enough memory"),
            Some(14) => ("EFAULT", "bad address in system call argument"),
            Some(16) => ("EBUSY", "resource busy or locked"),
            Some(24) => ("EMFILE", "too many open files"),
            Some(38) => ("ENOSYS", "function not implemented"),
            Some(40) => ("ELOOP", "too many symbolic links encountered"),
            Some(95) => ("ENOTSUP", "operation not supported on socket"),
            Some(106) => ("EISCONN", "socket is already connected"),
            Some(125) => ("ECANCELED", "operation canceled"),
            _ => ("EIO", "i/o error"),
        },
    }
}
/// Error like Node's `ENOENT: no such file or directory, open 'x'`.
pub fn io_error(ctx: &mut Context, e: &std::io::Error, syscall: &str, path: Option<&str>) -> Value {
    io_failure(ctx, e, syscall, path, None)
}
/// [`io_error`] with a second path, for `rename` and the like.
pub fn io_failure(ctx: &mut Context, e: &std::io::Error, syscall: &str, path: Option<&str>, dest: Option<&str>) -> Value {
    let (code, text) = errno_name(e);
    // Our own errors carry a message; OS errors get libuv's wording.
    let text = if e.raw_os_error().is_none() && e.get_ref().is_some() { e.to_string() } else { text.to_string() };
    let mut msg = format!("{code}: {text}, {syscall}");
    if let Some(p) = path {
        msg.push_str(&format!(" '{p}'"));
    }
    if let Some(d) = dest {
        msg.push_str(&format!(" -> '{d}'"));
    }
    let err = ctx.error(&msg);
    if let Value::Object(o) = &err {
        if let Some(n) = e.raw_os_error() {
            ctx.def(o, "errno", -n, nw_js::ALL);
        }
        ctx.def(o, "code", code, nw_js::ALL);
        ctx.def(o, "syscall", syscall, nw_js::ALL);
        if let Some(p) = path {
            ctx.def(o, "path", p, nw_js::ALL);
        }
        if let Some(d) = dest {
            ctx.def(o, "dest", d, nw_js::ALL);
        }
    }
    err
}

/// Defines plain functions on a native binding object.
pub fn functions(ctx: &Context, list: &[(&str, u32, nw_js::function::NativeFn)]) -> Object {
    let o = ctx.new_object();
    for (name, len, f) in list {
        ctx.def(&o, *name, ctx.new_function(name, *len, *f), HIDDEN);
    }
    o
}

pub fn parse_json(ctx: &mut Context, src: &[u8]) -> JsResult<Value> {
    let g = ctx.global();
    let json = ctx.get(&g, "JSON")?;
    let text = JsStr::from_wtf8(src.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(src));
    ctx.invoke(&json, "parse", &[text.into()])
}
