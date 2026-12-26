//! Binding for `process` and the standard streams.

use crate::event_loop::{EventLoop, Uncaught, enter};
use crate::util::{functions, io_error, string_arg, with_bytes};
use crate::web_api::ConsoleLevel;
use nix::sys::termios;
use nix::unistd;
use nw_js::{Args, Context, JsResult, Object, Value};
use std::cell::{Cell, RefCell};
use std::io::Write;
use std::rc::Rc;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Instant;

type ExitHook = Rc<dyn Fn(&mut Context, i32)>;

/// Process state of a context.
#[derive(Default)]
pub struct Process {
    pub argv: RefCell<Vec<String>>,
    pub exec_argv: RefCell<Vec<String>>,
    /// Environment of its own, for workers and embedders; the real one otherwise.
    pub env: RefCell<Option<Vec<(String, String)>>>,
    /// `process.type` of a window.
    pub kind: Cell<Option<&'static str>>,
    pub exit_code: Cell<i32>,
    /// What `process.exit` does. By default it ends the operating system process.
    pub on_exit: RefCell<Option<ExitHook>>,
    /// `process.stdout` and `process.stderr`, once used.
    stdio: RefCell<[Option<Value>; 2]>,
    on_error: RefCell<Option<Value>>,
    on_event: RefCell<Option<Value>>,
}

pub fn process(ctx: &mut Context) -> Rc<Process> {
    if let Some(p) = ctx.data::<Process>() {
        return p;
    }
    let p = Rc::new(Process::default());
    ctx.set_data(p.clone());
    p
}

/// Uncaught errors go through `process.on('uncaughtException')` and the like.
pub fn report_error(ctx: &mut Context, e: &Value, kind: Uncaught, promise: Option<&Object>) {
    let hook = process(ctx).on_error.borrow().clone();
    let r = match hook {
        Some(h) => ctx.call(&h, &Value::Undefined, &[e.clone(), (kind == Uncaught::Rejection).into(), promise.into()]),
        // The error came before `process` was ever used.
        None => crate::builtin::require(ctx, "process").and_then(|_| match process(ctx).on_error.borrow().clone() {
            Some(h) => ctx.call(&h, &Value::Undefined, &[e.clone(), (kind == Uncaught::Rejection).into(), promise.into()]),
            None => Ok(Value::Undefined),
        }),
    };
    if let Err(second) = r
        && !ctx.is_terminated()
    {
        // The handler failed too.
        let text = crate::web_api::describe(ctx, &second);
        eprintln!("{text}");
        process(ctx).exit_code.set(7);
        exit(ctx, 7);
    }
}
/// Console output goes through `process.stdout` and `stderr` once the script has touched them,
/// so that replacing their `write` works. Until then it skips loading streams.
pub fn console_write(ctx: &mut Context, level: ConsoleLevel, text: &str) {
    let fd = if matches!(level, ConsoleLevel::Warn | ConsoleLevel::Error) { 2 } else { 1 };
    let line = format!("{text}\n");
    let stream = process(ctx).stdio.borrow()[fd - 1].clone();
    match stream {
        Some(s) => {
            enter(ctx, |ctx| ctx.invoke(&s, "write", &[line.into()]));
        }
        // Nobody left to tell when the output is closed.
        None if fd == 2 => drop(std::io::stderr().write_all(line.as_bytes())),
        None => drop(std::io::stdout().write_all(line.as_bytes())),
    }
}
/// Emits `beforeExit` or `exit`.
pub fn emit(ctx: &mut Context, event: &str) {
    let hook = process(ctx).on_event.borrow().clone();
    if let Some(h) = hook {
        enter(ctx, |ctx| ctx.call(&h, &Value::Undefined, &[event.into()]));
    }
}
pub fn exit(ctx: &mut Context, code: i32) {
    let p = process(ctx);
    p.exit_code.set(code);
    let hook = p.on_exit.borrow().clone();
    match hook {
        Some(h) => h(ctx, code),
        None => {
            restore_terminal();
            crate::cookies::flush();
            let _ = std::io::stdout().flush();
            std::process::exit(code)
        }
    }
}

// ---------------------------------------------------------------- signals

type SignalSender = crate::event_loop::Sender<()>;
struct Signals {
    handle: Option<signal_hook::iterator::Handle>,
    watchers: Vec<(i32, SignalSender)>,
    known: Vec<i32>,
}
static SIGNALS: Mutex<Signals> = Mutex::new(Signals { handle: None, watchers: Vec::new(), known: Vec::new() });

fn watch_signal(n: i32, tx: SignalSender) -> std::io::Result<()> {
    let mut s = SIGNALS.lock().unwrap_or_else(PoisonError::into_inner);
    if !s.known.contains(&n) {
        match &s.handle {
            Some(h) => h.add_signal(n)?,
            None => {
                let mut it = signal_hook::iterator::Signals::new([n])?;
                s.handle = Some(it.handle());
                std::thread::Builder::new().name("nw-signals".into()).spawn(move || {
                    for n in it.forever() {
                        let s = SIGNALS.lock().unwrap_or_else(PoisonError::into_inner);
                        let mut any = false;
                        for (_, tx) in s.watchers.iter().filter(|w| w.0 == n) {
                            tx.send(());
                            any = true;
                        }
                        drop(s);
                        if !any {
                            // Nobody listens any more: do what would have happened without us.
                            let _ = signal_hook::low_level::emulate_default_handler(n);
                        }
                    }
                })?;
            }
        }
        s.known.push(n);
    }
    s.watchers.push((n, tx));
    Ok(())
}

// ---------------------------------------------------------------- terminal

/// Settings to go back to when the process ends.
static SAVED: LazyLock<Mutex<Option<nix::libc::termios>>> = LazyLock::new(Mutex::default);
fn set_raw(on: bool) -> nix::Result<()> {
    let stdin = std::io::stdin();
    if !on {
        restore_terminal();
        return Ok(());
    }
    let mut t = termios::tcgetattr(&stdin)?;
    SAVED.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_with(|| t.clone().into());
    termios::cfmakeraw(&mut t);
    // Output keeps turning \n into \r\n, as in libuv.
    t.output_flags |= termios::OutputFlags::OPOST | termios::OutputFlags::ONLCR;
    termios::tcsetattr(&stdin, termios::SetArg::TCSADRAIN, &t)
}
pub fn restore_terminal() {
    if let Some(t) = SAVED.lock().unwrap_or_else(PoisonError::into_inner).take() {
        let _ = termios::tcsetattr(std::io::stdin(), termios::SetArg::TCSANOW, &t.into());
    }
}
/// Columns and rows. Asking the terminal directly takes an `ioctl`, which has no safe wrapper;
/// `stty` does it for us.
fn window_size() -> (u32, u32) {
    let out = std::process::Command::new("stty").arg("size").stdin(std::process::Stdio::inherit()).stderr(std::process::Stdio::null()).output();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let mut it = text.split_whitespace().filter_map(|n| n.parse().ok());
    match (it.next(), it.next()) {
        (Some(rows), Some(cols)) if rows > 0 && cols > 0 => (cols, rows),
        _ => (80, 24),
    }
}

// ---------------------------------------------------------------- bindings

/// CPU time in microseconds (user, system) and the peak resident size in kilobytes.
fn usage(of_thread: bool) -> (f64, f64, f64) {
    use nix::sys::resource::{UsageWho, getrusage};
    use nix::sys::time::TimeValLike;
    #[cfg(target_os = "linux")]
    let who = if of_thread { UsageWho::RUSAGE_THREAD } else { UsageWho::RUSAGE_SELF };
    #[cfg(not(target_os = "linux"))]
    let (who, _) = (UsageWho::RUSAGE_SELF, of_thread);
    getrusage(who).map_or((0.0, 0.0, 0.0), |u| {
        (u.user_time().num_microseconds() as f64, u.system_time().num_microseconds() as f64, u.max_rss() as f64)
    })
}
/// Changes whose rights the process has.
fn set_ids(which: &str, ids: &[u32], user: &str) -> nix::Result<()> {
    use nix::unistd::{Gid, Uid};
    let id = ids.first().copied().unwrap_or(0);
    match which {
        "setuid" => unistd::setuid(Uid::from_raw(id)),
        "seteuid" => unistd::seteuid(Uid::from_raw(id)),
        "setgid" => unistd::setgid(Gid::from_raw(id)),
        "setegid" => unistd::setegid(Gid::from_raw(id)),
        #[cfg(target_os = "linux")]
        "setgroups" => unistd::setgroups(&ids.iter().map(|id| Gid::from_raw(*id)).collect::<Vec<_>>()),
        #[cfg(target_os = "linux")]
        _ => unistd::initgroups(&std::ffi::CString::new(user).unwrap_or_default(), Gid::from_raw(id)),
        #[cfg(not(target_os = "linux"))]
        _ => Err(nix::errno::Errno::ENOSYS),
    }
}
/// The number of a user or group with a name.
fn named_id(name: &str, group: bool) -> Option<u32> {
    if group {
        unistd::Group::from_name(name).ok()?.map(|g| g.gid.as_raw())
    } else {
        unistd::User::from_name(name).ok()?.map(|u| u.uid.as_raw())
    }
}
static START: LazyLock<Instant> = LazyLock::new(Instant::now);

pub(crate) fn native(ctx: &mut Context) -> JsResult<Object> {
    LazyLock::force(&START);
    Ok(functions(ctx, &[
        ("env", 0, |ctx, _, _| {
            let o = ctx.new_object();
            let own = process(ctx).env.borrow().clone();
            let all = own.unwrap_or_else(|| {
                std::env::vars_os().map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned())).collect()
            });
            for (k, v) in all {
                ctx.def(&o, k.as_str(), v, nw_js::ALL);
            }
            Ok(o.into())
        }),
        ("argv", 0, |ctx, _, _| {
            let l = process(ctx).argv.borrow().iter().map(|s| s.as_str().into()).collect();
            Ok(ctx.new_array(l).into())
        }),
        ("execArgv", 0, |ctx, _, _| {
            let l = process(ctx).exec_argv.borrow().iter().map(|s| s.as_str().into()).collect();
            Ok(ctx.new_array(l).into())
        }),
        ("kind", 0, |ctx, _, _| Ok(process(ctx).kind.get().map_or(Value::Undefined, Into::into))),
        ("execPath", 0, |_, _, _| Ok(std::env::current_exe().unwrap_or_default().to_string_lossy().into_owned().into())),
        ("pid", 0, |_, _, _| Ok(std::process::id().into())),
        ("ppid", 0, |_, _, _| Ok(unistd::getppid().as_raw().into())),
        ("cwd", 0, |ctx, _, _| match std::env::current_dir() {
            Ok(d) => Ok(d.to_string_lossy().into_owned().into()),
            Err(e) => Err(io_error(ctx, &e, "uv_cwd", None)),
        }),
        ("chdir", 1, |ctx, _, args| {
            let d = string_arg(ctx, args.at(0))?;
            std::env::set_current_dir(&d).map_err(|e| io_error(ctx, &e, "chdir", Some(&d)))?;
            Ok(Value::Undefined)
        }),
        ("setTimeZone", 1, |ctx, _, args| {
            let tz = if args.at(0).is_undefined() { None } else { Some(string_arg(ctx, args.at(0))?) };
            nw_js::set_time_zone(tz);
            Ok(Value::Undefined)
        }),
        ("argv0", 0, |_, _, _| Ok(std::env::args_os().next().unwrap_or_default().to_string_lossy().into_owned().into())),
        ("umask", 1, |ctx, _, args| {
            let m = if args.at(0).is_undefined() { None } else { Some(ctx.to_u32(args.at(0))?) };
            Ok(crate::fs::umask(m).into())
        }),
        ("uptime", 0, |_, _, _| Ok(START.elapsed().as_secs_f64().into())),
        // [seconds, nanoseconds] on a clock with an arbitrary origin
        ("hrtime", 0, |ctx, _, _| {
            let t = nix::time::clock_gettime(nix::time::ClockId::CLOCK_MONOTONIC).map_or((0, 0), |t| (t.tv_sec(), t.tv_nsec()));
            Ok(ctx.new_array(vec![(t.0 as f64).into(), (t.1 as f64).into()]).into())
        }),
        // Resident bytes, or 0 where unknown
        ("rss", 0, |_, _, _| Ok((rss() as f64).into())),
        // (of this thread only)
        ("usage", 1, |ctx, _, args| {
            let (user, system, rss) = usage(args.at(0).truthy());
            Ok(ctx.new_array(vec![user.into(), system.into(), rss.into()]).into())
        }),
        ("exit", 1, |ctx, _, args| {
            let code = ctx.to_number(args.at(0))? as i32;
            exit(ctx, code);
            // Only reached with a hook. Nothing after `process.exit()` may run.
            Err(ctx.terminate())
        }),
        ("setExitCode", 1, |ctx, _, args| {
            let code = ctx.to_number(args.at(0))? as i32;
            process(ctx).exit_code.set(code);
            Ok(Value::Undefined)
        }),
        ("kill", 2, |ctx, _, args| {
            let (pid, n) = (ctx.to_number(args.at(0))? as i32, ctx.to_number(args.at(1))? as i32);
            Ok(kill(pid, n).err().map_or(0, |e| -e.raw_os_error().unwrap_or(0)).into())
        }),
        ("ids", 0, |ctx, _, _| {
            let ids = [unistd::getuid().as_raw(), unistd::geteuid().as_raw(), unistd::getgid().as_raw(), unistd::getegid().as_raw()];
            Ok(ctx.new_array(ids.map(Into::into).to_vec()).into())
        }),
        ("groups", 0, |ctx, _, _| {
            #[cfg(target_os = "linux")]
            let l = unistd::getgroups().unwrap_or_default().iter().map(|g| g.as_raw().into()).collect();
            #[cfg(not(target_os = "linux"))]
            let l = vec![unistd::getgid().as_raw().into()];
            Ok(ctx.new_array(l).into())
        }),
        // (name, whether it is a group's) -> number or undefined
        ("namedId", 2, |ctx, _, args| {
            let name = string_arg(ctx, args.at(0))?;
            Ok(named_id(&name, args.at(1).truthy()).map_or(Value::Undefined, Into::into))
        }),
        // (function of Node, numbers, name of the user) -> error number
        ("setIds", 3, |ctx, _, args| {
            let which = string_arg(ctx, args.at(0))?;
            let ids = ctx.list_from_array_like(args.at(1))?.iter().map(|v| ctx.to_u32(v)).collect::<JsResult<Vec<_>>>()?;
            let user = string_arg(ctx, args.at(2))?;
            Ok(set_ids(&which, &ids, &user).err().map_or(0, |e| -(e as i32)).into())
        }),
        // (file, arguments, environment as `name=value`): only returns when it fails, with the error number
        ("execve", 3, |ctx, _, args| {
            let mut texts = |i: usize| -> JsResult<Vec<std::ffi::CString>> {
                let l = ctx.list_from_array_like(args.at(i))?;
                l.iter().map(|v| Ok(std::ffi::CString::new(string_arg(ctx, v)?).unwrap_or_default())).collect()
            };
            let (argv, env) = (texts(1)?, texts(2)?);
            let file = std::ffi::CString::new(string_arg(ctx, args.at(0))?).unwrap_or_default();
            Ok(unistd::execve(&file, &argv, &env).err().map_or(0, |e| -(e as i32)).into())
        }),
        // (number, callback) -> id
        ("watchSignal", 2, |ctx, _, args| {
            let (n, cb) = (ctx.to_number(args.at(0))? as i32, args.at(1).clone());
            let tx = EventLoop::of(ctx).channel(move |ctx, ()| {
                enter(ctx, |ctx| ctx.call(&cb, &Value::Undefined, &[]));
            });
            let id = tx.id();
            // SIGKILL and SIGSTOP cannot be caught; others are fatal errors of the process itself.
            let _ = if signal_hook::consts::FORBIDDEN.contains(&n) { Ok(()) } else { watch_signal(n, tx) };
            Ok(id.into())
        }),
        ("unwatchSignal", 1, |ctx, _, args| {
            let id = ctx.to_number(args.at(0))? as u64;
            let own = EventLoop::of(ctx).handle();
            SIGNALS.lock().unwrap_or_else(PoisonError::into_inner).watchers.retain(|(_, tx)| tx.id() != id || !tx.is_for(&own));
            EventLoop::of(ctx).close(id);
            Ok(Value::Undefined)
        }),
        // (1 or 2, stream)
        ("setStdio", 2, |ctx, _, args| {
            let i = if ctx.to_number(args.at(0))? == 2.0 { 1 } else { 0 };
            process(ctx).stdio.borrow_mut()[i] = Some(args.at(1).clone());
            Ok(Value::Undefined)
        }),
        // (onError(error, isRejection, promise), onEvent(name))
        ("setHooks", 2, |ctx, _, args| {
            let p = process(ctx);
            *p.on_error.borrow_mut() = Some(args.at(0).clone());
            *p.on_event.borrow_mut() = Some(args.at(1).clone());
            Ok(Value::Undefined)
        }),
    ]))
}
/// Sends a signal; 0 only checks that the process exists.
pub fn kill(pid: i32, n: i32) -> std::io::Result<()> {
    let signal = if n == 0 { None } else { Some(nix::sys::signal::Signal::try_from(n)?) };
    Ok(nix::sys::signal::kill(unistd::Pid::from_raw(pid), signal)?)
}

pub(crate) fn stdio_native(ctx: &mut Context) -> JsResult<Object> {
    Ok(functions(ctx, &[
        ("isTTY", 1, |ctx, _, args| {
            use std::io::IsTerminal;
            let fd = ctx.to_number(args.at(0))? as i32;
            Ok(crate::fs::file(fd).is_ok_and(|f| f.is_terminal()).into())
        }),
        ("write", 2, |ctx, _, args| {
            let fd = ctx.to_number(args.at(0))? as i32;
            let r = with_bytes(args.at(1), |b| match fd {
                1 => {
                    let mut out = std::io::stdout().lock();
                    out.write_all(b).and_then(|()| out.flush())
                }
                2 => std::io::stderr().write_all(b),
                _ => crate::fs::file(fd).and_then(|f| (&*f).write_all(b)),
            });
            match r {
                Some(Err(e)) => Err(io_error(ctx, &e, "write", None)),
                _ => Ok(Value::Undefined),
            }
        }),
        ("stdin", 0, |ctx, _, _| match crate::fs::file(0) {
            Ok(f) => Ok(crate::pipe::wrap(ctx, crate::pipe::Pipe::from_file(f))),
            Err(e) => Err(io_error(ctx, &e, "read", None)),
        }),
        ("windowSize", 1, |ctx, _, _| {
            let (cols, rows) = window_size();
            Ok(ctx.new_array(vec![cols.into(), rows.into()]).into())
        }),
        ("setRawMode", 1, |ctx, _, args| {
            set_raw(args.at(0).truthy()).map_err(|e| io_error(ctx, &e.into(), "setRawMode", None))?;
            Ok(Value::Undefined)
        }),
    ]))
}

/// Resident bytes, or 0 where that is unknown.
pub fn rss() -> usize {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    statm.split_whitespace().nth(1).and_then(|n| n.parse::<usize>().ok()).unwrap_or(0) * 4096
}
