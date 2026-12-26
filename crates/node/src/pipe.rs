//! Byte streams that block, such as pipes and the terminal, driven from the thread pool. Bytes
//! are read one chunk per request, so a stream nobody reads fills up and stops its writer.

use crate::event_loop::{EventLoop, Pending, enter};
use crate::util::{functions, io_error, string_arg, uint8_array, with_bytes};
use nw_js::{Args, Context, Host, I, JsResult, Object, Value};
use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;

/// One end of a pipe, or of anything else with a descriptor.
pub struct Pipe {
    file: RefCell<Option<Arc<File>>>,
    refed: Cell<bool>,
    reading: RefCell<Option<Pending>>,
}
impl Host for Pipe {}

impl Pipe {
    pub fn from_file(f: Arc<File>) -> Pipe {
        Pipe { file: RefCell::new(Some(f)), refed: Cell::new(true), reading: RefCell::default() }
    }
    /// Another descriptor for the same end, such as for a child process.
    pub fn try_clone(&self) -> std::io::Result<OwnedFd> {
        let f = self.file.borrow().clone().ok_or(std::io::ErrorKind::NotConnected)?;
        Ok(f.try_clone()?.into())
    }
}
pub fn wrap(ctx: &mut Context, p: Pipe) -> Value {
    ctx.new_host(p, ctx.intr(I::ObjectP)).into()
}

fn read(ctx: &mut Context, p: &Pipe, cb: Value) {
    let Some(f) = p.file.borrow().clone() else { return };
    let l = EventLoop::of(ctx);
    let work = move || {
        let mut buf = vec![0; 65536];
        loop {
            match (&*f).read(&mut buf) {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                // The other end of a pseudo terminal went away.
                Err(e) if e.raw_os_error() == Some(nix::libc::EIO) => return Ok(Vec::new()),
                r => {
                    return r.map(|n| {
                        buf.truncate(n);
                        buf
                    });
                }
            }
        }
    };
    let pending = l.spawn_blocking_ref(p.refed.get(), work, move |ctx: &mut Context, r| {
        let args = match r {
            Ok(b) if b.is_empty() => [Value::Null, Value::Null],
            Ok(b) => [Value::Null, uint8_array(ctx, b)],
            Err(e) => [io_error(ctx, &e, "read", None), Value::Null],
        };
        enter(ctx, |ctx| ctx.call(&cb, &Value::Undefined, &args));
    });
    *p.reading.borrow_mut() = Some(pending);
}
fn shutdown(p: &Pipe, how: Shutdown) {
    if let Ok(fd) = p.try_clone() {
        // Fails when the other side is gone, which is as good.
        let _ = UnixStream::from(fd).shutdown(how);
    }
}
fn with(v: &Value, f: impl FnOnce(&Pipe)) -> Value {
    if let Some(p) = v.as_object().and_then(|o| o.host::<Pipe>()) {
        f(p);
    }
    Value::Undefined
}

pub(crate) fn native(ctx: &mut Context) -> JsResult<Object> {
    Ok(functions(ctx, &[
        // (pipe, callback(error, bytes)); null means the end
        ("read", 2, |ctx, _, args| Ok(with(args.at(0), |p| read(ctx, p, args.at(1).clone())))),
        // (pipe, bytes, callback(error)); one at a time
        ("write", 3, |ctx, _, args| {
            let bytes = with_bytes(args.at(1), <[u8]>::to_vec).unwrap_or_default();
            let cb = args.at(2).clone();
            Ok(with(args.at(0), |p| {
                let Some(f) = p.file.borrow().clone() else { return };
                EventLoop::of(ctx).spawn_blocking(move || (&*f).write_all(&bytes), move |ctx: &mut Context, r| {
                    let e = r.map_or_else(|e| io_error(ctx, &e, "write", None), |()| Value::Null);
                    enter(ctx, |ctx| ctx.call(&cb, &Value::Undefined, &[e]));
                });
            }))
        }),
        // Waits until everything is written, even when the process ends right after.
        ("writeSync", 2, |ctx, _, args| {
            let file = args.at(0).as_object().and_then(|o| o.host::<Pipe>()).and_then(|p| p.file.borrow().clone());
            let Some(f) = file else { return Ok(Value::Undefined) };
            let r = with_bytes(args.at(1), |b| (&*f).write_all(b));
            r.unwrap_or(Ok(())).map_err(|e| io_error(ctx, &e, "write", None))?;
            Ok(Value::Undefined)
        }),
        // Connects to a Unix socket.
        ("connect", 1, |ctx, _, args| {
            let path = string_arg(ctx, args.at(0))?;
            let s = UnixStream::connect(&path).map_err(|e| io_error(ctx, &e, "connect", Some(&path)))?;
            Ok(wrap(ctx, Pipe::from_file(Arc::new(File::from(OwnedFd::from(s))))))
        }),
        // Ends a socket for both sides. A read in progress sees the end.
        ("hangUp", 1, |_, _, args| Ok(with(args.at(0), |p| shutdown(p, Shutdown::Both)))),
        // Ends what we write to a socket.
        ("endWrite", 1, |_, _, args| Ok(with(args.at(0), |p| shutdown(p, Shutdown::Write)))),
        ("close", 1, |_, _, args| Ok(with(args.at(0), |p| drop(p.file.take())))),
        ("setRef", 2, |ctx, _, args| {
            let on = args.at(1).truthy();
            Ok(with(args.at(0), |p| {
                p.refed.set(on);
                if let Some(r) = &*p.reading.borrow() {
                    r.set_ref(&EventLoop::of(ctx), on);
                }
            }))
        }),
    ]))
}
