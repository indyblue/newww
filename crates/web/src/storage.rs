//! `localStorage` and `sessionStorage`.

use crate::bind::*;
use crate::shared::*;
use nw_js::{ALL, Context, Exotic, Host, JsResult, Object, Prop, PropKey, Value};
use nw_node::event_loop::{EventLoop, LoopHandle};
use nw_node::events::{EventInit, fire};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

/// Text by key, saved as a JSON object when there is a path. All pages of the process share the
/// store of a path.
#[derive(Default)]
pub struct Store {
    path: Option<PathBuf>,
    map: Mutex<BTreeMap<String, String>>,
    dirty: AtomicBool,
    pages: Mutex<Vec<LoopHandle>>,
}
static STORES: Mutex<Vec<Weak<Store>>> = Mutex::new(Vec::new());

// A private partition lasts for the session, including gaps between windows.
static MEMORY: Mutex<BTreeMap<(u32, String), Arc<Store>>> = Mutex::new(BTreeMap::new());

pub fn origin_name(origin: &str) -> String {
    if origin == "null" { "file".into() } else { origin.replace("://", "-").replace(':', "-") }
}
pub fn local_path(base: &Path, origin: &str) -> PathBuf {
    if origin == "null" { base.to_owned() } else { base.with_file_name(format!("localStorage-{}.json", origin_name(origin))) }
}
pub fn database_root(folder: Option<&Path>, partition: u32) -> PathBuf {
    folder.map_or_else(|| PathBuf::from(format!("session-{partition}")), |p| p.join("IndexedDB"))
}

/// Clear live stores (including frames), pending saves and the files of closed pages.
pub fn clear_storage(folder: Option<&Path>, partition: u32, origin: Option<&str>, local: bool, databases: bool) -> std::io::Result<()> {
    // Only an origin can select a subdirectory, never an arbitrary path.
    if let Some(o) = origin
        && o != "null"
        && !nw_node::url::Url::parse(o, None).is_some_and(|url| url.origin() == o)
    {
        return Err(std::io::Error::other("invalid storage origin"));
    }
    if databases {
        crate::indexeddb::clear(&database_root(folder, partition), origin.map(origin_name))?;
    }
    if !local {
        return Ok(());
    }
    let Some(folder) = folder else {
        for ((id, site), store) in lock(&MEMORY).iter() {
            if *id == partition && origin.is_none_or(|o| o == site) {
                lock(&store.map).clear();
            }
        }
        return Ok(());
    };
    let target = origin.map(|o| local_path(&folder.join("localStorage.json"), o));
    let matches = |p: &Path| p.parent() == Some(folder) && target.as_ref().is_none_or(|t| p == t);
    let stores = lock(&STORES);
    for store in stores.iter().filter_map(Weak::upgrade) {
        if store.path.as_deref().is_some_and(matches) {
            let mut map = lock(&store.map);
            map.clear();
            store.dirty.store(false, Relaxed);
        }
    }
    let files = match std::fs::read_dir(folder) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        r => r?,
    };
    for entry in files {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if (name == "localStorage.json" || (name.starts_with("localStorage-") && name.ends_with(".json"))) && matches(&entry.path()) {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Store {
    /// Tells a page about changes that others make.
    pub fn join(&self, ctx: &mut Context) {
        lock(&self.pages).push(EventLoop::of(ctx).handle());
    }
    pub fn memory(partition: u32, origin: &str) -> Arc<Store> {
        lock(&MEMORY).entry((partition, origin.into())).or_default().clone()
    }
    pub fn open(ctx: &mut Context, path: PathBuf) -> Arc<Store> {
        let mut stores = lock(&STORES);
        stores.retain(|s| s.strong_count() > 0);
        if let Some(s) = stores.iter().filter_map(Weak::upgrade).find(|s| s.path.as_ref() == Some(&path)) {
            return s;
        }
        let mut map = BTreeMap::new();
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(Value::Object(o)) = json(ctx, "parse", &js_str(&text))
            && let Ok(keys) = ctx.enumerable_keys(&o)
        {
            for k in keys {
                if let Ok(v) = ctx.get(&o, k.clone())
                    && let (Ok(k), Ok(v)) = (string(ctx, &k.to_value()), string(ctx, &v))
                {
                    map.insert(k, v);
                }
            }
        }
        let store = Arc::new(Store { path: Some(path), map: map.into(), ..Default::default() });
        stores.push(Arc::downgrade(&store));
        store
    }
    fn get(&self, key: &str) -> Option<String> {
        lock(&self.map).get(key).cloned()
    }
    pub fn entries(&self) -> BTreeMap<String, String> {
        lock(&self.map).clone()
    }
    /// Whether these are the entries.
    pub fn is(&self, entries: &BTreeMap<String, String>) -> bool {
        *lock(&self.map) == *entries
    }
    pub fn set(self: &Arc<Self>, ctx: &mut Context, key: String, value: String) {
        let old = lock(&self.map).insert(key.clone(), value.clone());
        if old.as_ref() != Some(&value) {
            self.changed(ctx, Some(key), old, Some(value));
        }
    }
    /// Returns whether the key was there.
    pub fn remove(self: &Arc<Self>, ctx: &mut Context, key: &str) -> bool {
        let old = lock(&self.map).remove(key);
        let found = old.is_some();
        if found {
            self.changed(ctx, Some(key.to_owned()), old, None);
        }
        found
    }
    pub fn clear(self: &Arc<Self>, ctx: &mut Context) {
        if !std::mem::take(&mut *lock(&self.map)).is_empty() {
            self.changed(ctx, None, None, None);
        }
    }
    /// Writes changes to disk.
    pub fn save(&self, ctx: &mut Context) {
        let Some(path) = &self.path else { return };
        if !self.dirty.load(Relaxed) {
            return;
        }
        let o = ctx.new_object();
        let snapshot = self.entries();
        for (k, v) in &snapshot {
            ctx.def(&o, k.as_str(), js_str(v), ALL);
        }
        let Ok(text) = json(ctx, "stringify", &o.into()).and_then(|t| string(ctx, &t)) else { return };
        // A session clear may have cancelled this save during serialization.
        let stores = lock(&STORES);
        if !self.is(&snapshot) || !self.dirty.swap(false, Relaxed) {
            return;
        }
        // Replaced in one step, so that a crash cannot leave half a file.
        let temporary = path.with_extension("tmp");
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let written = std::fs::write(&temporary, text).and_then(|_| std::fs::rename(&temporary, path));
        if let Err(e) = written {
            drop(stores);
            nw_node::web_api::console_write(ctx, nw_node::web_api::ConsoleLevel::Error, &format!("localStorage was not saved: {e}"));
        }
    }
    fn changed(self: &Arc<Self>, ctx: &mut Context, key: Option<String>, old: Option<String>, new: Option<String>) {
        let me = EventLoop::of(ctx).handle();
        let url = ctx.data::<Shared>().map(|s| s.location.href()).unwrap_or_default();
        let mut pages = lock(&self.pages);
        pages.retain(|p| !p.is_closed());
        for p in pages.iter().filter(|p| !p.is_same(&me)) {
            let (key, old, new, url, store) = (key.clone(), old.clone(), new.clone(), url.clone(), Arc::downgrade(self));
            p.post(move |ctx| {
                let g = ctx.global();
                let session = ctx.data::<Shared>().is_some_and(|s| Arc::downgrade(&s.session_storage).ptr_eq(&store));
                let area = ctx.get(&g, if session { "sessionStorage" } else { "localStorage" }).unwrap_or(Value::Null);
                let text = |v: &Option<String>| v.as_deref().map_or(Value::Null, js_str);
                let fields = [("key", text(&key)), ("oldValue", text(&old)), ("newValue", text(&new)), ("url", js_str(&url)), ("storageArea", area)];
                fire(ctx, &g, "StorageEvent", "storage", EventInit::default(), &fields);
            });
        }
        drop(pages);
        if self.path.is_some() && !self.dirty.swap(true, Relaxed) {
            let store = self.clone();
            EventLoop::of(ctx).add_timer(Duration::from_millis(100), false, move |ctx| {
                store.save(ctx);
                Ok(())
            });
        }
    }
}
fn json(ctx: &mut Context, method: &str, v: &Value) -> R {
    let g = ctx.global();
    let json = ctx.get(&g, "JSON")?;
    ctx.invoke(&json, method, std::slice::from_ref(v))
}

struct Storage(Arc<Store>);
impl Host for Storage {
    fn exotic(&self) -> Option<&dyn Exotic> {
        Some(self)
    }
}
fn name(key: &PropKey) -> Option<String> {
    match key {
        PropKey::Index(i) => Some(i.to_string()),
        PropKey::Atom(a) if a.is_string() => Some(a.as_str().to_string()),
        _ => None,
    }
}
fn is_member(name: &str) -> bool {
    matches!(name, "length" | "key" | "getItem" | "setItem" | "removeItem" | "clear" | "constructor")
}
impl Exotic for Storage {
    fn get_own(&self, _: &mut Context, _: &Object, key: &PropKey) -> JsResult<Option<Prop>> {
        let found = name(key).filter(|n| !is_member(n)).and_then(|n| self.0.get(&n));
        Ok(found.map(|v| Prop::data(js_str(&v), ALL)))
    }
    fn set(&self, ctx: &mut Context, _: &Object, key: &PropKey, v: &Value) -> JsResult<Option<bool>> {
        let Some(n) = name(key) else { return Ok(None) };
        let v = string(ctx, v)?;
        self.0.set(ctx, n, v);
        Ok(Some(true))
    }
    fn delete(&self, ctx: &mut Context, _: &Object, key: &PropKey) -> JsResult<Option<bool>> {
        let Some(n) = name(key) else { return Ok(None) };
        Ok(self.0.remove(ctx, &n).then_some(true))
    }
    fn keys(&self, _: &mut Context, _: &Object) -> JsResult<Vec<PropKey>> {
        Ok(lock(&self.0.map).keys().map(|k| PropKey::from(k.as_str())).collect())
    }
}

pub fn setup(ctx: &mut Context, s: &Rc<Shared>) {
    fn this<'a>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a Arc<Store>> {
        v.as_object().and_then(|o| o.host::<Storage>()).map(|s| &s.0).ok_or_else(|| ctx.type_error("Illegal invocation"))
    }
    let c = class(ctx, "Storage", None, 0, illegal);
    getters(ctx, &c.1, &[("length", |ctx, v, _| Ok(lock(&this(ctx, v)?.map).len().into()))]);
    methods(
        ctx,
        &c.1,
        &[
            ("key", 1, |ctx, v, args| {
                let i = u32_arg(ctx, args, 0)?;
                Ok(lock(&this(ctx, v)?.map).keys().nth(i as usize).map_or(Value::Null, |k| js_str(k)))
            }),
            ("getItem", 1, |ctx, v, args| {
                let k = str_arg(ctx, args, 0)?;
                Ok(this(ctx, v)?.get(&k).map_or(Value::Null, |v| js_str(&v)))
            }),
            ("setItem", 2, |ctx, v, args| {
                let (k, value) = (str_arg(ctx, args, 0)?, str_arg(ctx, args, 1)?);
                this(ctx, v)?.clone().set(ctx, k, value);
                Ok(U)
            }),
            ("removeItem", 1, |ctx, v, args| {
                let k = str_arg(ctx, args, 0)?;
                this(ctx, v)?.clone().remove(ctx, &k);
                Ok(U)
            }),
            ("clear", 0, |ctx, v, _| {
                this(ctx, v)?.clone().clear(ctx);
                Ok(U)
            }),
        ],
    );
    for (name, store) in [("localStorage", s.local_storage.clone()), ("sessionStorage", s.session_storage.clone())] {
        let o = ctx.new_host(Storage(store), c.1.clone());
        ctx.def(&ctx.global(), name, o, ALL);
    }
}
