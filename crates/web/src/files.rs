//! Files and folders a user gave to a page, for `js/files.js`. The script never sees a path or
//! hands one in: it holds [`Entry`] objects, and names of children are checked here.

use crate::bind::*;
use crate::shared::{Shared, exception};
use nw_js::{Args, Context, Host, I, JsResult, Object, Value};
use nw_node::event_loop::EventLoop;
use nw_node::util::{uint8_array, with_bytes, with_bytes_mut};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::UNIX_EPOCH;

#[derive(Clone)]
struct Entry {
    path: PathBuf,
    grant: Arc<Grant>,
}
/// Whether what the user chose in one go, and all in it, may be changed.
#[derive(Default)]
struct Grant {
    write: AtomicBool,
    name: String,
}
impl Entry {
    fn chosen(path: PathBuf, write: bool) -> Self {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        Entry { path, grant: Arc::new(Grant { write: write.into(), name }) }
    }
}
impl Host for Entry {}

/// Entries on their way to another context or into a database, by random names.
static SENT: Mutex<Option<HashMap<String, Entry>>> = Mutex::new(None);
/// Files that a sync access handle has for itself.
static TAKEN: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Handles in a database have to work when the program runs again. So each origin has a list of
/// the names it was given, with their paths.
fn list(ctx: &mut Context) -> Option<PathBuf> {
    Some(crate::indexeddb::folder(ctx)?.join("handles"))
}
/// The name of a path in the list, which becomes `new` if there is none.
fn keep(list: &Path, path: &str, new: &str) -> io::Result<String> {
    let old = fs::read_to_string(list).unwrap_or_default();
    if let Some((name, _)) = old.lines().filter_map(|l| l.split_once(' ')).find(|l| l.1 == path) {
        return Ok(name.to_owned());
    }
    fs::create_dir_all(list.parent().unwrap_or(list))?;
    fs::OpenOptions::new().create(true).append(true).open(list)?.write_all(format!("{new} {path}\n").as_bytes())?;
    Ok(new.to_owned())
}
fn kept(list: &Path, name: &str) -> Option<PathBuf> {
    let all = fs::read_to_string(list).ok()?;
    all.lines().filter_map(|l| l.split_once(' ')).find(|l| l.0 == name).map(|l| l.1.into())
}
/// The folder that an origin has for itself.
fn root(ctx: &mut Context) -> Option<PathBuf> {
    let place = crate::indexeddb::folder(ctx)?;
    Some(place.parent()?.with_file_name("FileSystem").join(place.file_name()?))
}

/// An open file. What a writable stream gets goes to a second file, which takes the place of the
/// first in the end.
struct Open {
    file: RefCell<Option<fs::File>>,
    path: PathBuf,
    swap: Option<PathBuf>,
}
impl Host for Open {}
impl Drop for Open {
    fn drop(&mut self) {
        match &self.swap {
            Some(p) => drop(fs::remove_file(p)),
            None => lock(&TAKEN).retain(|p| *p != self.path),
        }
    }
}

fn failed(ctx: &mut Context, e: &io::Error) -> Value {
    let name = match e.kind() {
        ErrorKind::NotFound => "NotFoundError",
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => "NotAllowedError",
        ErrorKind::IsADirectory | ErrorKind::NotADirectory => "TypeMismatchError",
        ErrorKind::DirectoryNotEmpty | ErrorKind::AlreadyExists => "InvalidModificationError",
        ErrorKind::ResourceBusy => "NoModificationAllowedError",
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => "QuotaExceededError",
        _ => "InvalidStateError",
    };
    exception(ctx, name, &e.to_string())
}
fn entry(ctx: &mut Context, args: &[Value], i: usize) -> JsResult<Entry> {
    args.at(i).as_object().and_then(|o| o.host::<Entry>()).cloned().ok_or_else(|| ctx.type_error("Illegal invocation"))
}
/// An entry that may be changed.
fn writable(ctx: &mut Context, args: &[Value], i: usize) -> JsResult<Entry> {
    let e = entry(ctx, args, i)?;
    if e.grant.write.load(Relaxed) { Ok(e) } else { Err(exception(ctx, "NotAllowedError", "The page may not write there.")) }
}
fn open_file(ctx: &mut Context, args: &[Value]) -> JsResult<Object> {
    args.at(0).as_object().filter(|o| o.host::<Open>().is_some()).cloned().ok_or_else(|| ctx.type_error("Illegal invocation"))
}
fn on_file<T>(ctx: &mut Context, args: &[Value], f: impl FnOnce(&mut fs::File) -> io::Result<T>) -> JsResult<T> {
    let o = open_file(ctx, args)?;
    let r = match o.host::<Open>().and_then(|h| h.file.borrow_mut().as_mut().map(f)) {
        Some(r) => r,
        None => return Err(exception(ctx, "InvalidStateError", "The file is closed.")),
    };
    r.map_err(|e| failed(ctx, &e))
}
fn new_entry(ctx: &mut Context, e: Entry) -> Value {
    let p = ctx.intr(I::ObjectP);
    ctx.new_host(e, p).into()
}
/// [entry, name, whether it is a folder], what the script makes a handle of.
fn described(ctx: &mut Context, e: Entry) -> Value {
    let (name, folder) = (js_str(&e.grant.name), e.path.is_dir());
    let e = new_entry(ctx, e);
    ctx.new_array(vec![e, name, folder.into()]).into()
}
/// For something that was dropped on the page.
pub fn dropped(ctx: &mut Context, path: &Path) -> Value {
    described(ctx, Entry::chosen(path.to_owned(), false))
}
/// Links could lead out of the folder, so they count as missing.
fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_symlink() => Ok(None),
        Ok(m) => Ok(Some(m)),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(e),
    }
}

/// (what: open | save | directory, accepted types, several, suggested name) -> entries, or null
fn pick(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let (what, name) = (str_arg(ctx, args, 0)?, str_arg(ctx, args, 3)?);
    let accept = ctx.iterate_to_vec(args.at(1))?.iter().map(|v| string(ctx, v)).collect::<JsResult<_>>()?;
    let request = crate::FileRequest { accept, multiple: args.at(2).truthy(), directory: what == "directory", save: (what == "save").then_some(name) };
    let Some(paths) = ctx.data::<Shared>().and_then(|s| s.hooks.shell.choose_files(&request)) else { return Ok(Value::Null) };
    let mut out = Vec::new();
    for p in paths {
        let save = request.save.is_some();
        if save && let Err(e) = fs::OpenOptions::new().append(true).create(true).open(&p) {
            return Err(failed(ctx, &e));
        }
        out.push(described(ctx, Entry::chosen(p, save)));
    }
    Ok(ctx.new_array(out).into())
}
/// (entry, whether to work on a copy, whether that starts with the content)
fn open(ctx: &mut Context, _: &Value, args: &[Value]) -> R {
    let (e, copy, keep) = (writable(ctx, args, 0)?, args.at(1).truthy(), args.at(2).truthy());
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true);
    let r = (|| {
        if metadata(&e.path)?.is_none() {
            return Err(ErrorKind::NotFound.into());
        }
        let mut taken = lock(&TAKEN);
        if taken.contains(&e.path) {
            return Err(io::Error::new(ErrorKind::ResourceBusy, "The file is in use by an access handle"));
        }
        if !copy {
            let file = options.open(&e.path)?;
            taken.push(e.path.clone());
            return Ok(Open { file: Some(file).into(), path: e.path.clone(), swap: None });
        }
        let swap = |i: usize| e.path.with_file_name(format!("{}.{i}.swap", e.path.file_name().unwrap_or_default().to_string_lossy()));
        let (file, swap) = (1..1000)
            .find_map(|i| match options.create_new(true).open(swap(i)) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => None,
                r => Some(r.map(|f| (f, swap(i)))),
            })
            .ok_or(ErrorKind::ResourceBusy)??;
        let open = Open { file: Some(file).into(), path: e.path.clone(), swap: Some(swap) };
        if let Some(f) = open.file.borrow_mut().as_mut() {
            f.set_permissions(fs::metadata(&e.path)?.permissions())?;
            if keep {
                io::copy(&mut fs::File::open(&e.path)?, f)?;
            }
        }
        Ok(open)
    })();
    match r {
        Ok(o) => Ok(ctx.new_host(o, ctx.intr(I::ObjectP)).into()),
        Err(e) => Err(failed(ctx, &e)),
    }
}

pub const NATIVE: Methods = &[
    ("pick", 4, pick),
    // The folder that belongs to the origin alone.
    ("root", 0, |ctx, _, _| {
        let Some(path) = root(ctx) else {
            return Err(exception(ctx, "SecurityError", "There is no storage in this context."));
        };
        if let Err(e) = fs::create_dir_all(&path) {
            return Err(failed(ctx, &e));
        }
        Ok(new_entry(ctx, Entry::chosen(path, true)))
    }),
    ("child", 2, |ctx, _, args| {
        let (e, name) = (entry(ctx, args, 0)?, str_arg(ctx, args, 1)?);
        if matches!(name.as_str(), "" | "." | "..") || name.contains(['/', '\\', '\0']) || cfg!(windows) && name.contains(':') {
            return Err(ctx.type_error("Name is not allowed."));
        }
        Ok(new_entry(ctx, Entry { path: e.path.join(name), ..e }))
    }),
    // -> [is a folder, size, time of the last change], or undefined
    ("stat", 1, |ctx, _, args| {
        let e = entry(ctx, args, 0)?;
        match metadata(&e.path) {
            Ok(None) => Ok(U),
            Ok(Some(m)) => {
                let time = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0.0, |d| d.as_millis() as f64);
                Ok(ctx.new_array(vec![m.is_dir().into(), (m.len() as f64).into(), time.into()]).into())
            }
            Err(e) => Err(failed(ctx, &e)),
        }
    }),
    // -> [name, is a folder, …]
    ("list", 1, |ctx, _, args| {
        let e = entry(ctx, args, 0)?;
        let mut l: Vec<(String, bool)> = match fs::read_dir(&e.path) {
            Ok(d) => d.flatten().filter_map(|f| Some((f.file_name().into_string().ok()?, f.file_type().ok().filter(|t| !t.is_symlink())?.is_dir()))).collect(),
            Err(e) => return Err(failed(ctx, &e)),
        };
        l.sort();
        let l = l.into_iter().flat_map(|(n, d)| [js_str(&n), d.into()]).collect();
        Ok(ctx.new_array(l).into())
    }),
    ("create", 2, |ctx, _, args| {
        let e = writable(ctx, args, 0)?;
        let r = if args.at(1).truthy() { fs::create_dir(&e.path) } else { fs::OpenOptions::new().write(true).create_new(true).open(&e.path).map(drop) };
        r.map_or_else(|e| Err(failed(ctx, &e)), |_| Ok(U))
    }),
    ("remove", 2, |ctx, _, args| {
        let e = writable(ctx, args, 0)?;
        let r = metadata(&e.path).and_then(|m| match m {
            None => Err(ErrorKind::NotFound.into()),
            Some(m) if !m.is_dir() => fs::remove_file(&e.path),
            Some(_) if args.at(1).truthy() => fs::remove_dir_all(&e.path),
            Some(_) => fs::remove_dir(&e.path),
        });
        r.map_or_else(|e| Err(failed(ctx, &e)), |_| Ok(U))
    }),
    // (entry, entry it becomes)
    ("rename", 2, |ctx, _, args| {
        let (from, to) = (writable(ctx, args, 0)?, writable(ctx, args, 1)?);
        fs::rename(&from.path, &to.path).map_or_else(|e| Err(failed(ctx, &e)), |_| Ok(U))
    }),
    ("read", 1, |ctx, _, args| {
        let e = entry(ctx, args, 0)?;
        let promise = ctx.new_promise();
        let p = promise.clone();
        EventLoop::of(ctx).spawn_blocking(
            move || if metadata(&e.path)?.is_some() { fs::read(&e.path) } else { Err(ErrorKind::NotFound.into()) },
            move |ctx, r| match r {
                Ok(b) => {
                    let b = uint8_array(ctx, b);
                    ctx.resolve_promise(&p, b);
                }
                Err(e) => {
                    let e = failed(ctx, &e);
                    ctx.reject_promise(&p, e);
                }
            },
        );
        Ok(promise.into())
    }),
    // (entry, whether to ask the user): whether it may be changed
    ("allow", 2, |ctx, _, args| {
        let e = entry(ctx, args, 0)?;
        if !e.grant.write.load(Relaxed) && args.at(1).truthy() && let Some(s) = ctx.data::<Shared>() {
            // What the user chose for a page of the app may be written; others have to ask.
            let yes = !s.origin.starts_with("http") || s.hooks.shell.confirm(&format!("Let {} save changes to “{}”?", s.origin, e.grant.name));
            e.grant.write.store(yes, Relaxed);
        }
        Ok(e.grant.write.load(Relaxed).into())
    }),
    ("same", 2, |ctx, _, args| Ok((entry(ctx, args, 0)?.path == entry(ctx, args, 1)?.path).into())),
    // Names that lead from a folder to something in it, or null
    ("resolve", 2, |ctx, _, args| {
        let (e, to) = (entry(ctx, args, 0)?, entry(ctx, args, 1)?);
        let Ok(rest) = to.path.strip_prefix(&e.path) else { return Ok(Value::Null) };
        let l = rest.components().map(|c| js_str(&c.as_os_str().to_string_lossy())).collect();
        Ok(ctx.new_array(l).into())
    }),
    ("type", 1, |ctx, _, args| Ok(js_str(crate::desktop::mime(str_arg(ctx, args, 0)?.as_ref())))),
    // A name for another context, and back.
    ("send", 1, |ctx, _, args| {
        let e = entry(ctx, args, 0)?;
        let mut name = [0; 16];
        nw_node::crypto::random_fill(&mut name);
        let mut name = name.map(|b| format!("{b:02x}")).concat();
        // Without a line in the list it is good until the program ends.
        if let Some(path) = e.path.to_str().filter(|p| !p.contains(['\n', '\r']))
            && let Some(list) = list(ctx)
        {
            name = keep(&list, path, &name).unwrap_or(name);
        }
        lock(&SENT).get_or_insert_default().insert(name.clone(), e);
        Ok(js_str(&name))
    }),
    ("receive", 1, |ctx, _, args| {
        let name = str_arg(ctx, args, 0)?;
        let sent = lock(&SENT).as_ref().and_then(|s| s.get(&name).cloned());
        let e = sent.unwrap_or_else(|| {
            // There is nothing at this place, ever.
            let path = list(ctx).and_then(|l| kept(&l, &name)).unwrap_or_else(|| "/dev/null/gone".into());
            let own = root(ctx).is_some_and(|r| path.starts_with(r));
            Entry::chosen(path, own)
        });
        Ok(new_entry(ctx, e))
    }),
    ("open", 3, open),
    // (file, bytes, position) -> how many
    ("readAt", 3, |ctx, _, args| {
        let at = args.at(2).as_f64().unwrap_or(0.0) as u64;
        let n = on_file(ctx, args, |f| {
            f.seek(SeekFrom::Start(at))?;
            with_bytes_mut(args.at(1), |mut b| {
                let all = b.len();
                while !b.is_empty() {
                    let n = f.read(b)?;
                    if n == 0 {
                        break;
                    }
                    b = &mut b[n..];
                }
                Ok(all - b.len())
            })
            .unwrap_or(Ok(0))
        })?;
        Ok((n as f64).into())
    }),
    ("writeAt", 3, |ctx, _, args| {
        let at = args.at(2).as_f64().unwrap_or(0.0) as u64;
        let n = on_file(ctx, args, |f| {
            f.seek(SeekFrom::Start(at))?;
            with_bytes(args.at(1), |b| f.write_all(b).map(|_| b.len())).unwrap_or(Ok(0))
        })?;
        Ok((n as f64).into())
    }),
    ("truncate", 2, |ctx, _, args| {
        let n = args.at(1).as_f64().unwrap_or(0.0) as u64;
        on_file(ctx, args, |f| f.set_len(n))?;
        Ok(U)
    }),
    ("size", 1, |ctx, _, args| Ok((on_file(ctx, args, |f| f.metadata())?.len() as f64).into())),
    ("flush", 1, |ctx, _, args| on_file(ctx, args, |f| f.sync_data()).map(|_| U)),
    // (file, whether to keep what was written)
    ("finish", 2, |ctx, _, args| {
        let o = open_file(ctx, args)?;
        let Some(h) = o.host::<Open>() else { return Ok(U) };
        if h.file.take().is_none() {
            return Ok(U);
        }
        let r = match &h.swap {
            Some(s) if args.at(1).truthy() => fs::rename(s, &h.path),
            Some(s) => fs::remove_file(s),
            None => {
                lock(&TAKEN).retain(|p| *p != h.path);
                Ok(())
            }
        };
        r.map_or_else(|e| Err(failed(ctx, &e)), |_| Ok(U))
    }),
];
