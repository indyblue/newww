//! Binding for `fs`. Every operation is a plain function on [`Arg`]s, so the same code serves
//! the synchronous calls and, on the thread pool, the asynchronous ones.

use crate::event_loop::EventLoop;
use crate::util::{functions, io_failure, string_arg, uint8_array, with_bytes};
use nix::fcntl::AT_FDCWD;
use nix::sys::stat::{Mode, UtimensatFlags, utimensat};
use nix::sys::time::TimeSpec;
use nix::unistd::AccessFlags;
use nw_js::{Args, Context, JsResult, Object, Value};
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File, Metadata, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::{self as ufs, DirBuilderExt, FileExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

// ---------------------------------------------------------------- open files

/// Files by descriptor number, shared by all contexts of the process.
static FILES: LazyLock<Mutex<HashMap<i32, Arc<File>>>> = LazyLock::new(Mutex::default);
fn files() -> MutexGuard<'static, HashMap<i32, Arc<File>>> {
    FILES.lock().unwrap_or_else(PoisonError::into_inner)
}
/// The open file `fd`; 0 to 2 are the standard streams.
pub fn file(fd: i32) -> io::Result<Arc<File>> {
    if let Some(f) = files().get(&fd) {
        return Ok(f.clone());
    }
    let own = match fd {
        0 => io::stdin().as_fd().try_clone_to_owned()?,
        1 => io::stdout().as_fd().try_clone_to_owned()?,
        2 => io::stderr().as_fd().try_clone_to_owned()?,
        _ => return Err(nix::errno::Errno::EBADF.into()),
    };
    Ok(Arc::new(own.into()))
}
pub fn add_file(f: File) -> i32 {
    let fd = f.as_raw_fd();
    files().insert(fd, Arc::new(f));
    fd
}

// ---------------------------------------------------------------- arguments and results

/// Argument that can move to another thread.
pub enum Arg {
    None,
    Num(f64),
    Str(String),
    Bytes(Vec<u8>),
}
struct List(Vec<Arg>);
impl List {
    fn str(&self, i: usize) -> &str {
        match self.0.get(i) {
            Some(Arg::Str(s)) => s,
            _ => "",
        }
    }
    fn path(&self, i: usize) -> &Path {
        Path::new(self.str(i))
    }
    fn opt(&self, i: usize) -> Option<f64> {
        match self.0.get(i) {
            Some(Arg::Num(n)) => Some(*n),
            _ => None,
        }
    }
    fn num(&self, i: usize) -> f64 {
        self.opt(i).unwrap_or(0.0)
    }
    fn flag(&self, i: usize) -> bool {
        self.num(i) != 0.0
    }
    fn bytes(&self, i: usize) -> &[u8] {
        match self.0.get(i) {
            Some(Arg::Bytes(b)) => b,
            _ => &[],
        }
    }
    fn file(&self, i: usize) -> io::Result<Arc<File>> {
        file(self.num(i) as i32)
    }
}
enum Out {
    Unit,
    Num(f64),
    Str(String),
    Bytes(Vec<u8>),
    Nums(Vec<f64>),
    Names(Vec<String>),
    /// Names, then as many type codes.
    Entries(Vec<(String, u8)>),
}
impl From<()> for Out {
    fn from((): ()) -> Out {
        Out::Unit
    }
}
impl Out {
    fn into_js(self, ctx: &mut Context) -> Value {
        match self {
            Out::Unit => Value::Undefined,
            Out::Num(n) => n.into(),
            Out::Str(s) => s.into(),
            Out::Bytes(b) => uint8_array(ctx, b),
            Out::Nums(l) => ctx.new_array(l.into_iter().map(Into::into).collect()).into(),
            Out::Names(l) => ctx.new_array(l.into_iter().map(Into::into).collect()).into(),
            Out::Entries(l) => {
                let (names, types): (Vec<Value>, Vec<Value>) = l.into_iter().map(|(n, t)| (n.into(), i32::from(t).into())).unzip();
                let pair = vec![ctx.new_array(names).into(), ctx.new_array(types).into()];
                ctx.new_array(pair).into()
            }
        }
    }
}

type Op = fn(&List) -> io::Result<Out>;

// ---------------------------------------------------------------- operations

fn text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}
fn open(path: &Path, flags: i32, mode: u32) -> io::Result<File> {
    let access = flags & nix::libc::O_ACCMODE;
    OpenOptions::new()
        .read(access != nix::libc::O_WRONLY)
        .write(access != nix::libc::O_RDONLY)
        .custom_flags(flags & !nix::libc::O_ACCMODE)
        .mode(mode)
        .open(path)
}
/// A file by path or, for a number, one that is open already.
fn target(a: &List, flags: i32, mode: u32) -> io::Result<Arc<File>> {
    match a.opt(0) {
        Some(fd) => file(fd as i32),
        None => open(a.path(0), flags, mode).map(Arc::new),
    }
}
fn stat(m: &Metadata) -> Out {
    let (born, born_ns) = m
        .created()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or((m.ctime(), m.ctime_nsec()), |d| (d.as_secs() as i64, d.subsec_nanos().into()));
    Out::Nums(vec![
        m.dev() as f64, m.mode().into(), m.nlink() as f64, m.uid().into(), m.gid().into(), m.rdev() as f64,
        m.blksize() as f64, m.ino() as f64, m.size() as f64, m.blocks() as f64,
        m.atime() as f64, m.atime_nsec() as f64, m.mtime() as f64, m.mtime_nsec() as f64,
        m.ctime() as f64, m.ctime_nsec() as f64, born as f64, born_ns as f64,
    ])
}
/// `UV_DIRENT_*` codes.
fn dirent_type(t: fs::FileType) -> u8 {
    match () {
        () if t.is_file() => 1,
        () if t.is_dir() => 2,
        () if t.is_symlink() => 3,
        () if t.is_fifo() => 4,
        () if t.is_socket() => 5,
        () if t.is_char_device() => 6,
        () if t.is_block_device() => 7,
        () => 0,
    }
}
/// Names and types, a directory at a time.
fn read_dir(dir: &Path, recursive: bool) -> io::Result<Vec<(String, u8)>> {
    let mut out = Vec::new();
    let mut queue = VecDeque::from([String::new()]);
    while let Some(prefix) = queue.pop_front() {
        let from = out.len();
        for e in fs::read_dir(dir.join(&prefix))? {
            let e = e?;
            out.push((format!("{prefix}{}", e.file_name().to_string_lossy()), e.file_type().map_or(0, dirent_type)));
        }
        out[from..].sort();
        if recursive {
            queue.extend(out[from..].iter().filter(|(_, ty)| *ty == 2).map(|(name, _)| format!("{name}/")));
        }
    }
    Ok(out)
}
fn mkdir(a: &List) -> io::Result<Out> {
    let p = a.path(0);
    let mut b = fs::DirBuilder::new();
    b.mode(a.num(1) as u32);
    if !a.flag(2) {
        return b.create(p).map(Into::into);
    }
    // The topmost directory that will be new is the result.
    let first = p.ancestors().take_while(|d| !d.as_os_str().is_empty() && !d.exists()).last().map(text);
    if first.is_none() && !p.is_dir() {
        return Err(nix::errno::Errno::EEXIST.into());
    }
    b.recursive(true).create(p)?;
    Ok(first.map_or(Out::Unit, Out::Str))
}
fn rm(a: &List) -> io::Result<Out> {
    let (p, recursive, force) = (a.path(0), a.flag(1), a.flag(2));
    let r = match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() && recursive => fs::remove_dir_all(p),
        Ok(m) if m.is_dir() => Err(nix::errno::Errno::EISDIR.into()),
        Ok(_) => fs::remove_file(p),
        Err(e) => Err(e),
    };
    match r {
        Err(e) if force && e.kind() == io::ErrorKind::NotFound => Ok(Out::Unit),
        r => r.map(Into::into),
    }
}
fn copy_file(a: &List) -> io::Result<Out> {
    if a.num(2) as i32 & 1 == 0 {
        return fs::copy(a.path(0), a.path(1)).map(|_| Out::Unit);
    }
    let mut from = File::open(a.path(0))?;
    let mode = from.metadata()?.permissions().mode();
    let mut to = OpenOptions::new().write(true).create_new(true).mode(mode).open(a.path(1))?;
    io::copy(&mut from, &mut to).map(|_| Out::Unit)
}
fn time(secs: f64) -> TimeSpec {
    let whole = secs.floor();
    TimeSpec::new(whole as _, (((secs - whole) * 1e6).round() * 1e3).min(999_999_999.0) as _)
}
fn mkdtemp(a: &List) -> io::Result<Out> {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    loop {
        let mut r = [0; 6];
        crate::crypto::random_fill(&mut r);
        let tail: String = r.iter().map(|b| CHARS[*b as usize % CHARS.len()] as char).collect();
        let p = format!("{}{tail}", a.str(0));
        match fs::DirBuilder::new().mode(0o700).create(&p) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            r => return r.map(|()| Out::Str(p)),
        }
    }
}
fn read(a: &List) -> io::Result<Out> {
    let f = a.file(0)?;
    let mut buf = vec![0; a.num(1) as usize];
    let n = match a.opt(2) {
        Some(pos) => f.read_at(&mut buf, pos as u64)?,
        None => (&*f).read(&mut buf)?,
    };
    buf.truncate(n);
    Ok(Out::Bytes(buf))
}
fn write(a: &List) -> io::Result<Out> {
    let (f, mut b) = (a.file(0)?, a.bytes(1));
    let mut pos = a.opt(2).map(|p| p as u64);
    let len = b.len();
    // Complete, so that callers need no loop.
    while !b.is_empty() {
        let n = match pos {
            Some(p) => f.write_at(b, p),
            None => (&*f).write(b),
        };
        let n = match n {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(1));
                continue;
            }
            n => n?,
        };
        b = &b[n..];
        pos = pos.map(|p| p + n as u64);
    }
    Ok(Out::Num(len as f64))
}
fn chown(a: &List, f: impl Fn(&Path, Option<u32>, Option<u32>) -> io::Result<()>) -> io::Result<Out> {
    let id = |i| a.opt(i).filter(|n| *n >= 0.0).map(|n| n as u32);
    f(a.path(0), id(1), id(2)).map(Into::into)
}
fn utimes(a: &List, flag: UtimensatFlags) -> io::Result<Out> {
    utimensat(AT_FDCWD, a.path(0), &time(a.num(1)), &time(a.num(2)), flag)?;
    Ok(Out::Unit)
}

/// Implementation and the system call that errors mention.
fn op(name: &str) -> Option<(&'static str, Op)> {
    Some(match name {
        "access" => ("access", |a| Ok(nix::unistd::access(a.path(0), AccessFlags::from_bits_truncate(a.num(1) as i32))?.into())),
        "exists" => ("access", |a| Ok(Out::Num(f64::from(u8::from(a.path(0).exists()))))),
        // (path, flags, mode)
        "open" => ("open", |a| Ok(Out::Num(add_file(open(a.path(0), a.num(1) as i32, a.num(2) as u32)?).into()))),
        "close" => ("close", |a| {
            let fd = a.num(0) as i32;
            match files().remove(&fd) {
                None if fd > 2 => Err(nix::errno::Errno::EBADF.into()),
                _ => Ok(Out::Unit),
            }
        }),
        // (fd, length, position?) and (fd, bytes, position?)
        "read" => ("read", read),
        "write" => ("write", write),
        // (path or fd, flags)
        "readFile" => ("open", |a| {
            let f = target(a, a.num(1) as i32, 0o666)?;
            let m = f.metadata()?;
            if m.is_dir() {
                return Err(nix::errno::Errno::EISDIR.into());
            }
            if m.len() > i32::MAX as u64 {
                return Err(nix::errno::Errno::EFBIG.into());
            }
            let mut out = Vec::new();
            (&*f).read_to_end(&mut out)?;
            Ok(Out::Bytes(out))
        }),
        // (path or fd, bytes, flags, mode, flush)
        "writeFile" => ("open", |a| {
            let f = target(a, a.num(2) as i32, a.num(3) as u32)?;
            (&*f).write_all(a.bytes(1))?;
            if a.flag(4) {
                f.sync_all()?;
            }
            Ok(Out::Unit)
        }),
        "stat" => ("stat", |a| Ok(stat(&fs::metadata(a.path(0))?))),
        "lstat" => ("lstat", |a| Ok(stat(&fs::symlink_metadata(a.path(0))?))),
        "fstat" => ("fstat", |a| Ok(stat(&a.file(0)?.metadata()?))),
        "statfs" => ("statfs", |a| {
            let s = nix::sys::statvfs::statvfs(a.path(0))?;
            Ok(Out::Nums(vec![0.0, s.block_size() as f64, s.fragment_size() as f64, s.blocks() as f64, s.blocks_free() as f64, s.blocks_available() as f64, s.files() as f64, s.files_free() as f64]))
        }),
        // (path, recursive)
        "readdir" => ("scandir", |a| Ok(Out::Names(read_dir(a.path(0), a.flag(1))?.into_iter().map(|e| e.0).collect()))),
        "readdirTypes" => ("scandir", |a| Ok(Out::Entries(read_dir(a.path(0), a.flag(1))?))),
        // (path, mode, recursive)
        "mkdir" => ("mkdir", mkdir),
        "mkdtemp" => ("mkdtemp", mkdtemp),
        "rmdir" => ("rmdir", |a| fs::remove_dir(a.path(0)).map(Into::into)),
        // (path, recursive, force)
        "rm" => ("rm", rm),
        "unlink" => ("unlink", |a| fs::remove_file(a.path(0)).map(Into::into)),
        "rename" => ("rename", |a| fs::rename(a.path(0), a.path(1)).map(Into::into)),
        // (from, to, flags)
        "copyFile" => ("copyfile", copy_file),
        "link" => ("link", |a| fs::hard_link(a.path(0), a.path(1)).map(Into::into)),
        "symlink" => ("symlink", |a| ufs::symlink(a.path(0), a.path(1)).map(Into::into)),
        "readlink" => ("readlink", |a| fs::read_link(a.path(0)).map(|p| Out::Str(text(&p)))),
        "realpath" => ("realpath", |a| fs::canonicalize(a.path(0)).map(|p| Out::Str(text(&p)))),
        "chmod" => ("chmod", |a| fs::set_permissions(a.path(0), Permissions::from_mode(a.num(1) as u32)).map(Into::into)),
        "fchmod" => ("fchmod", |a| a.file(0)?.set_permissions(Permissions::from_mode(a.num(1) as u32)).map(Into::into)),
        "chown" => ("chown", |a| chown(a, |p, u, g| ufs::chown(p, u, g))),
        "lchown" => ("lchown", |a| chown(a, |p, u, g| ufs::lchown(p, u, g))),
        "fchown" => ("fchown", |a| {
            let f = a.file(0)?;
            chown(a, |_, u, g| ufs::fchown(&f, u, g))
        }),
        // (path, atime, mtime) in seconds
        "utimes" => ("utime", |a| utimes(a, UtimensatFlags::FollowSymlink)),
        "lutimes" => ("lutime", |a| utimes(a, UtimensatFlags::NoFollowSymlink)),
        "futimes" => ("futime", |a| Ok(nix::sys::stat::futimens(a.file(0)?, &time(a.num(1)), &time(a.num(2)))?.into())),
        "truncate" => ("open", |a| OpenOptions::new().write(true).open(a.path(0))?.set_len(a.num(1) as u64).map(Into::into)),
        "ftruncate" => ("ftruncate", |a| a.file(0)?.set_len(a.num(1) as u64).map(Into::into)),
        "fsync" => ("fsync", |a| a.file(0)?.sync_all().map(Into::into)),
        "fdatasync" => ("fdatasync", |a| a.file(0)?.sync_data().map(Into::into)),
        _ => return None,
    })
}

/// Paths for the error message, where the operation has them.
fn paths(name: &str, a: &List) -> (Option<String>, Option<String>) {
    let path = |i| match a.0.get(i) {
        Some(Arg::Str(s)) => Some(s.clone()),
        _ => None,
    };
    let two = matches!(name, "rename" | "copyFile" | "link" | "symlink");
    (path(0), if two { path(1) } else { None })
}

struct Call {
    name: String,
    syscall: &'static str,
    run: Op,
    args: List,
}
fn call(ctx: &mut Context, name: &Value, args: &[Value]) -> JsResult<Call> {
    let name = string_arg(ctx, name)?;
    let Some((syscall, run)) = op(&name) else { return Err(ctx.type_error("unknown fs operation")) };
    let mut list = Vec::with_capacity(args.len());
    for v in args {
        list.push(match v {
            Value::Undefined | Value::Null => Arg::None,
            Value::Bool(_) => Arg::Num(f64::from(u8::from(v.truthy()))),
            Value::String(s) => Arg::Str(s.to_string()),
            Value::Object(_) => Arg::Bytes(with_bytes(v, <[u8]>::to_vec).unwrap_or_default()),
            v => Arg::Num(ctx.to_number(v)?),
        });
    }
    Ok(Call { name, syscall, run, args: List(list) })
}
/// Outcome with what the error message needs.
type Done = Result<Out, (io::Error, &'static str, Option<String>, Option<String>)>;
impl Call {
    fn run(self) -> Done {
        (self.run)(&self.args).map_err(|e| {
            let (path, dest) = paths(&self.name, &self.args);
            // Opening worked when it turns out to be a directory or the disk is full.
            let syscall = match (self.name.as_str(), e.kind()) {
                ("readFile", io::ErrorKind::IsADirectory) => "read",
                ("writeFile", io::ErrorKind::StorageFull) => "write",
                _ => self.syscall,
            };
            (e, syscall, path.filter(|_| !matches!(syscall, "read" | "write")), dest)
        })
    }
}
fn to_js(ctx: &mut Context, r: Done) -> JsResult<Value> {
    match r {
        Ok(v) => Ok(v.into_js(ctx)),
        Err((e, syscall, path, dest)) => Err(io_failure(ctx, &e, syscall, path.as_deref(), dest.as_deref())),
    }
}

pub(crate) fn native(ctx: &mut Context) -> JsResult<Object> {
    Ok(functions(ctx, &[
        // (operation, ...args)
        ("sync", 1, |ctx, _, args| {
            let c = call(ctx, args.at(0), args.get(1..).unwrap_or_default())?;
            to_js(ctx, c.run())
        }),
        // (operation, callback(error, result), ...args)
        ("async", 2, |ctx, _, args| {
            let c = call(ctx, args.at(0), args.get(2..).unwrap_or_default())?;
            let cb = args.at(1).clone();
            EventLoop::of(ctx).spawn_blocking(move || c.run(), move |ctx: &mut Context, r| {
                let args = match to_js(ctx, r) {
                    Ok(v) => [Value::Null, v],
                    Err(e) => [e, Value::Undefined],
                };
                crate::event_loop::enter(ctx, |ctx| ctx.call(&cb, &Value::Undefined, &args));
            });
            Ok(Value::Undefined)
        }),
        // (path, recursive, callback(event, name)) -> id, or undefined where unsupported
        ("watch", 3, |ctx, _, args| {
            let path = string_arg(ctx, args.at(0))?;
            let (recursive, cb) = (args.at(1).truthy(), args.at(2).clone());
            let tx = EventLoop::of(ctx).channel(move |ctx, (event, name): (&'static str, String)| {
                crate::event_loop::enter(ctx, |ctx| ctx.call(&cb, &Value::Undefined, &[event.into(), name.into()]));
            });
            let id = tx.id();
            match watch::add(Path::new(&path), recursive, tx) {
                Ok(true) => Ok(id.into()),
                r => {
                    EventLoop::of(ctx).close(id);
                    match r {
                        Err(e) => Err(io_failure(ctx, &e, "watch", Some(&path), None)),
                        Ok(_) => Ok(Value::Undefined),
                    }
                }
            }
        }),
        ("unwatch", 1, |ctx, _, args| {
            let id = ctx.to_number(args.at(0))? as u64;
            watch::remove(&EventLoop::of(ctx).handle(), id);
            EventLoop::of(ctx).close(id);
            Ok(Value::Undefined)
        }),
    ]))
}

/// Sets the file mode creation mask; returns the old one.
pub fn umask(mask: Option<u32>) -> u32 {
    let old = nix::sys::stat::umask(Mode::from_bits_truncate(mask.unwrap_or(0) as _));
    if mask.is_none() {
        nix::sys::stat::umask(old);
    }
    old.bits() as u32
}

type Notify = crate::event_loop::Sender<(&'static str, String)>;

#[cfg(target_os = "linux")]
mod watch {
    use super::{Arc, HashMap, LazyLock, Mutex, Notify, Path, PathBuf, PoisonError, io};
    use crate::event_loop::LoopHandle;
    use nix::sys::inotify::{AddWatchFlags, InitFlags, Inotify, InotifyEvent, WatchDescriptor};

    struct Watch {
        tx: Notify,
        /// What is watched, and its name relative to what the user asked for.
        path: PathBuf,
        prefix: String,
        recursive: bool,
        is_dir: bool,
    }
    struct Watcher {
        inotify: Inotify,
        /// The kernel hands out one descriptor per path, however often it is added.
        watches: Mutex<HashMap<WatchDescriptor, Vec<Watch>>>,
    }
    static WATCHER: LazyLock<Option<Arc<Watcher>>> = LazyLock::new(|| {
        let w = Arc::new(Watcher { inotify: Inotify::init(InitFlags::IN_CLOEXEC).ok()?, watches: Mutex::default() });
        let own = w.clone();
        std::thread::Builder::new().name("nw-watch".into()).spawn(move || own.run()).ok()?;
        Some(w)
    });

    impl Watcher {
        fn run(&self) {
            loop {
                match self.inotify.read_events() {
                    Ok(events) => events.into_iter().for_each(|e| self.event(&e)),
                    Err(nix::errno::Errno::EINTR) => {}
                    Err(_) => return,
                }
            }
        }
        fn event(&self, e: &InotifyEvent) {
            let mut new_dirs = Vec::new();
            {
                let mut all = self.watches.lock().unwrap_or_else(PoisonError::into_inner);
                if e.mask.contains(AddWatchFlags::IN_IGNORED) {
                    all.remove(&e.wd);
                    return;
                }
                let kind = if e.mask.intersects(AddWatchFlags::IN_MODIFY | AddWatchFlags::IN_ATTRIB) { "change" } else { "rename" };
                for w in all.get(&e.wd).into_iter().flatten() {
                    let name = match &e.name {
                        Some(n) => format!("{}{}", w.prefix, n.to_string_lossy()),
                        // The watched thing itself; for a subdirectory its parent reports it.
                        None if w.is_dir && !w.prefix.is_empty() => continue,
                        None => w.path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                    };
                    let created = e.mask.intersects(AddWatchFlags::IN_CREATE | AddWatchFlags::IN_MOVED_TO);
                    if w.recursive && created && e.mask.contains(AddWatchFlags::IN_ISDIR) {
                        new_dirs.push((e.name.as_ref().map_or_else(|| w.path.clone(), |n| w.path.join(n)), format!("{name}/"), w.tx.clone()));
                    }
                    w.tx.send((kind, name));
                }
            }
            for (path, prefix, tx) in new_dirs {
                // It may be gone again.
                let _ = self.add(&path, prefix, true, tx);
            }
        }
        fn add(&self, path: &Path, prefix: String, recursive: bool, tx: Notify) -> io::Result<()> {
            use AddWatchFlags as F;
            let is_dir = path.metadata()?.is_dir();
            let mask = F::IN_ATTRIB | F::IN_CREATE | F::IN_MODIFY | F::IN_DELETE | F::IN_DELETE_SELF | F::IN_MOVE_SELF | F::IN_MOVE;
            {
                // Locked first, so that no event can arrive before its watch is known.
                let mut all = self.watches.lock().unwrap_or_else(PoisonError::into_inner);
                let wd = self.inotify.add_watch(path, mask)?;
                let w = Watch { tx: tx.clone(), path: path.into(), prefix: prefix.clone(), recursive, is_dir };
                all.entry(wd).or_default().push(w);
            }
            if recursive && is_dir {
                for e in std::fs::read_dir(path)?.flatten() {
                    if e.file_type().is_ok_and(|t| t.is_dir()) {
                        let _ = self.add(&e.path(), format!("{prefix}{}/", e.file_name().to_string_lossy()), true, tx.clone());
                    }
                }
            }
            Ok(())
        }
    }

    pub fn add(path: &Path, recursive: bool, tx: Notify) -> io::Result<bool> {
        match &*WATCHER {
            Some(w) => w.add(path, String::new(), recursive, tx).map(|()| true),
            None => Ok(false),
        }
    }
    pub fn remove(on: &LoopHandle, id: u64) {
        let Some(w) = &*WATCHER else { return };
        let mut all = w.watches.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|wd, list| {
            list.retain(|x| x.tx.id() != id || !x.tx.is_for(on));
            if list.is_empty() {
                let _ = w.inotify.rm_watch(*wd);
            }
            !list.is_empty()
        });
    }
}
/// Elsewhere `fs.watch` polls.
#[cfg(not(target_os = "linux"))]
mod watch {
    use super::{Notify, Path, io};
    pub fn add(_: &Path, _: bool, _: Notify) -> io::Result<bool> {
        Ok(false)
    }
    pub fn remove(_: &crate::event_loop::LoopHandle, _: u64) {}
}
