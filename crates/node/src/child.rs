//! Binding for `child_process`.

use crate::event_loop::{EventLoop, enter};
use crate::pipe::{self, Pipe};
use crate::util::{functions, io_error, string_arg, with_bytes};
use command_fds::{CommandFdExt, FdMapping};
use nw_js::{ALL, Args, Context, JsResult, Object, Value};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Builds the command from `{file, args, argv0, cwd, env, uid, gid, detached, stdio}`. `stdio`
/// has at least three entries: "pipe", "ignore", a descriptor number or the handle of a pipe. Also
/// returns our ends of pipes beyond the first three; those go both ways.
fn command(ctx: &mut Context, o: &Object) -> JsResult<(Command, Vec<Option<UnixStream>>)> {
    let file = ctx.get(o, "file")?;
    let file = string_arg(ctx, &file)?;
    let mut c = Command::new(&file);
    let args = ctx.get(o, "args")?;
    for a in ctx.list_from_array_like(&args)? {
        c.arg(string_arg(ctx, &a)?);
    }
    let argv0 = ctx.get(o, "argv0")?;
    if !argv0.is_nullish() {
        c.arg0(string_arg(ctx, &argv0)?);
    }
    let cwd = ctx.get(o, "cwd")?;
    if !cwd.is_nullish() {
        c.current_dir(string_arg(ctx, &cwd)?);
    }
    if let Value::Object(env) = ctx.get(o, "env")? {
        c.env_clear();
        for k in ctx.enumerable_keys(&env)? {
            let v = ctx.get(&env, &k)?;
            if !v.is_undefined() {
                c.env(k.to_js_str().to_string(), string_arg(ctx, &v)?);
            }
        }
    }
    for (name, set) in [("uid", Command::uid as fn(&mut Command, u32) -> &mut Command), ("gid", Command::gid)] {
        let v = ctx.get(o, name)?;
        if !v.is_nullish() {
            set(&mut c, ctx.to_u32(&v)?);
        }
    }
    if ctx.get(o, "detached")?.truthy() {
        // A group of its own; a new session would take `setsid`, which has no safe wrapper here.
        c.process_group(0);
    }
    let stdio = ctx.get(o, "stdio")?;
    let (mut ours, mut more) = (Vec::new(), Vec::new());
    for (i, v) in ctx.list_from_array_like(&stdio)?.iter().enumerate() {
        let r = match v {
            Value::String(s) if s.eq_str("pipe") && i < 3 => Ok(None),
            Value::String(s) if s.eq_str("pipe") => UnixStream::pair().map(|(a, b)| {
                ours.resize_with(i - 3, || None);
                ours.push(Some(a));
                Some(OwnedFd::from(b))
            }),
            Value::String(_) => File::options().read(true).write(true).open("/dev/null").map(|f| Some(f.into())),
            Value::Object(p) => p.host::<Pipe>().ok_or(io::ErrorKind::InvalidInput.into()).and_then(|p| p.try_clone()).map(Some),
            v => crate::fs::file(ctx.to_number(v)? as i32).and_then(|f| f.try_clone()).map(|f| Some(f.into())),
        };
        let fd = r.map_err(|e| io_error(ctx, &e, "spawn", None))?;
        match i {
            0 => drop(c.stdin(fd.map_or_else(Stdio::piped, Into::into))),
            1 => drop(c.stdout(fd.map_or_else(Stdio::piped, Into::into))),
            2 => drop(c.stderr(fd.map_or_else(Stdio::piped, Into::into))),
            _ => more.extend(fd.map(|parent_fd| FdMapping { parent_fd, child_fd: i as i32 })),
        }
    }
    if !more.is_empty() {
        c.fd_mappings(more).map_err(|e| ctx.type_error(&e.to_string()))?;
    }
    Ok((c, ours))
}
fn spawn_error(ctx: &mut Context, o: &Object, e: &io::Error) -> JsResult<Value> {
    let file = ctx.get(o, "file")?;
    let file = string_arg(ctx, &file)?;
    let err = io_error(ctx, e, &format!("spawn {file}"), None);
    if let Value::Object(x) = &err {
        // Node leaves the description out here.
        let code = crate::util::errno_name(e).0;
        ctx.def(x, "message", format!("spawn {file} {code}"), nw_js::HIDDEN);
        ctx.def(x, "path", file, ALL);
        let args = ctx.get(o, "args")?;
        ctx.def(x, "spawnargs", args, ALL);
    }
    Ok(err)
}
/// Exit code and signal; one of them is null.
fn status(s: ExitStatus) -> [Value; 2] {
    [s.code().map_or(Value::Null, Into::into), s.signal().map_or(Value::Null, Into::into)]
}
fn pipe<T: Into<OwnedFd>>(ctx: &mut Context, p: Option<T>) -> Value {
    match p {
        Some(p) => pipe::wrap(ctx, Pipe::from_file(Arc::new(File::from(p.into())))),
        None => Value::Null,
    }
}

/// (options, onExit(code, signal)) -> {pid, stdio: [pipe or null], setRef(bool)}
fn spawn(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let Value::Object(o) = args.at(0) else { return Err(ctx.type_error("options expected")) };
    let (mut c, more) = command(ctx, o)?;
    let mut child = match c.spawn() {
        Ok(c) => c,
        Err(e) => return Err(spawn_error(ctx, o, &e)?),
    };
    // Closes the child's ends here.
    drop(c);
    let r = ctx.new_object();
    ctx.def(&r, "pid", child.id(), ALL);
    let mut ends = vec![pipe(ctx, child.stdin.take()), pipe(ctx, child.stdout.take()), pipe(ctx, child.stderr.take())];
    ends.extend(more.into_iter().map(|s| pipe(ctx, s)));
    let ends = ctx.new_array(ends);
    ctx.def(&r, "stdio", ends, ALL);
    let cb = args.at(1).clone();
    let pending = EventLoop::of(ctx).spawn_blocking_ref(true, move || child.wait(), move |ctx: &mut Context, r| {
        let args = r.map_or([Value::Null, Value::Null], status);
        enter(ctx, |ctx| ctx.call(&cb, &Value::Undefined, &args));
    });
    let set_ref = ctx.new_closure("setRef", 1, move |ctx, _, args| {
        pending.set_ref(&EventLoop::of(ctx), args.at(0).truthy());
        Ok(Value::Undefined)
    });
    ctx.def(&r, "setRef", set_ref, ALL);
    Ok(r.into())
}

/// What a thread that empties an output pipe found: which one, its bytes, and whether it is done.
type Chunk = (usize, Vec<u8>, bool);
fn drain(i: usize, mut from: impl Read + Send + 'static, tx: mpsc::Sender<Chunk>) {
    crate::pool::submit(move || {
        let mut buf = vec![0; 65536];
        loop {
            match from.read(&mut buf) {
                Ok(n) if n > 0 => {
                    if tx.send((i, buf[..n].to_vec(), false)).is_err() {
                        return;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                _ => {
                    let _ = tx.send((i, Vec::new(), true));
                    return;
                }
            }
        }
    });
}
struct Finished {
    status: Option<ExitStatus>,
    output: [Vec<u8>; 2],
    /// Why it was killed, as an error code.
    error: Option<&'static str>,
}
/// Waits for a child, collecting its output, within a time and an output size.
fn wait_with_limits(child: &mut Child, input: Vec<u8>, timeout: Option<Duration>, max: usize, signal: i32) -> Finished {
    let (tx, rx) = mpsc::channel();
    if let Some(mut stdin) = child.stdin.take() {
        // Dropping the pipe afterwards is what tells the child that the input is over.
        crate::pool::submit(move || drop(stdin.write_all(&input)));
    }
    let mut open = 0;
    if let Some(p) = child.stdout.take() {
        drain(0, p, tx.clone());
        open += 1;
    }
    if let Some(p) = child.stderr.take() {
        drain(1, p, tx.clone());
        open += 1;
    }
    drop(tx);
    let deadline = timeout.map(|t| Instant::now() + t);
    let mut out = Finished { status: None, output: Default::default(), error: None };
    let mut stop = |child: &Child, why| {
        out.error.get_or_insert(why);
        let _ = crate::process::kill(child.id() as i32, signal);
    };
    loop {
        let late = deadline.is_some_and(|d| Instant::now() >= d);
        if late {
            stop(child, "ETIMEDOUT");
        }
        if open == 0 || late {
            // Output may stay open in a grandchild, so the exit counts, not the end of output.
            if deadline.is_none() || late {
                out.status = child.wait().ok();
                break;
            }
            match child.try_wait() {
                Ok(None) => std::thread::sleep(Duration::from_millis(2)),
                r => {
                    out.status = r.ok().flatten();
                    break;
                }
            }
            continue;
        }
        let left = deadline.map_or(Duration::from_secs(3600), |d| d.saturating_duration_since(Instant::now()));
        match rx.recv_timeout(left) {
            Ok((_, _, true)) => open -= 1,
            Ok((i, bytes, _)) => {
                out.output[i].extend_from_slice(&bytes);
                if out.output[i].len() > max {
                    stop(child, "ENOBUFS");
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => open = 0,
        }
    }
    out
}
/// (options, input, timeout ms, max output, kill signal) -> [pid, code, signal, stdout, stderr, error code]
fn spawn_sync(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let Value::Object(o) = args.at(0) else { return Err(ctx.type_error("options expected")) };
    let (mut c, _) = command(ctx, o)?;
    let input = with_bytes(args.at(1), <[u8]>::to_vec).unwrap_or_default();
    let timeout = ctx.to_number(args.at(2))?;
    let max = ctx.to_number(args.at(3))?;
    let signal = ctx.to_number(args.at(4))? as i32;
    let mut child = match c.spawn() {
        Ok(c) => c,
        Err(e) => return Err(spawn_error(ctx, o, &e)?),
    };
    let timeout = (timeout > 0.0).then(|| Duration::from_secs_f64(timeout / 1000.0));
    let r = wait_with_limits(&mut child, input, timeout, max as usize, signal);
    let [code, signal] = r.status.map_or([Value::Null, Value::Null], status);
    let [out, err] = r.output.map(|b| crate::util::uint8_array(ctx, b));
    Ok(ctx.new_array(vec![child.id().into(), code, signal, out, err, r.error.map_or(Value::Null, Into::into)]).into())
}

pub(crate) fn native(ctx: &mut Context) -> JsResult<Object> {
    Ok(functions(ctx, &[("spawn", 2, spawn), ("spawnSync", 5, spawn_sync)]))
}
