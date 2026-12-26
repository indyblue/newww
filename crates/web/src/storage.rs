//! `localStorage` and `sessionStorage`.

use crate::bind::*;
use crate::shared::*;
use nw_js::{ALL, Context, Exotic, Host, JsResult, Object, Prop, PropKey, Value};
use nw_node::event_loop::EventLoop;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

/// Text by key, saved as a JSON object when there is a path.
#[derive(Default)]
pub struct Store {
    path: Option<PathBuf>,
    map: RefCell<BTreeMap<String, String>>,
    dirty: Cell<bool>,
}
impl Store {
    pub fn open(ctx: &mut Context, path: Option<PathBuf>) -> Rc<Store> {
        let store = Store { path, ..Default::default() };
        let text = store.path.as_ref().and_then(|p| std::fs::read_to_string(p).ok());
        if let Some(text) = text
            && let Ok(Value::Object(o)) = json(ctx, "parse", &js_str(&text))
            && let Ok(keys) = ctx.enumerable_keys(&o)
        {
            for k in keys {
                if let Ok(v) = ctx.get(&o, k.clone())
                    && let (Ok(k), Ok(v)) = (string(ctx, &k.to_value()), string(ctx, &v))
                {
                    store.map.borrow_mut().insert(k, v);
                }
            }
        }
        Rc::new(store)
    }
    /// Writes changes to disk.
    pub fn save(&self, ctx: &mut Context) {
        let Some(path) = &self.path else { return };
        if !self.dirty.replace(false) {
            return;
        }
        let o = ctx.new_object();
        for (k, v) in self.map.borrow().iter() {
            ctx.def(&o, k.as_str(), js_str(v), ALL);
        }
        let text = json(ctx, "stringify", &o.into()).and_then(|t| string(ctx, &t)).unwrap_or_default();
        // Replaced in one step, so that a crash cannot leave half a file.
        let temporary = path.with_extension("tmp");
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let written = std::fs::write(&temporary, text).and_then(|_| std::fs::rename(&temporary, path));
        if let Err(e) = written {
            nw_node::web_api::console_write(ctx, nw_node::web_api::ConsoleLevel::Error, &format!("localStorage was not saved: {e}"));
        }
    }
    fn changed(self: &Rc<Self>, ctx: &mut Context) {
        if self.path.is_some() && !self.dirty.replace(true) {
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

struct Storage(Rc<Store>);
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
        let found = name(key).filter(|n| !is_member(n)).and_then(|n| self.0.map.borrow().get(&n).cloned());
        Ok(found.map(|v| Prop::data(js_str(&v), ALL)))
    }
    fn set(&self, ctx: &mut Context, _: &Object, key: &PropKey, v: &Value) -> JsResult<Option<bool>> {
        let Some(n) = name(key) else { return Ok(None) };
        let v = string(ctx, v)?;
        self.0.map.borrow_mut().insert(n, v);
        self.0.changed(ctx);
        Ok(Some(true))
    }
    fn delete(&self, ctx: &mut Context, _: &Object, key: &PropKey) -> JsResult<Option<bool>> {
        let Some(n) = name(key) else { return Ok(None) };
        if self.0.map.borrow_mut().remove(&n).is_some() {
            self.0.changed(ctx);
            return Ok(Some(true));
        }
        Ok(None)
    }
    fn keys(&self, _: &mut Context, _: &Object) -> JsResult<Vec<PropKey>> {
        Ok(self.0.map.borrow().keys().map(|k| PropKey::from(k.as_str())).collect())
    }
}

pub fn setup(ctx: &mut Context, s: &Rc<Shared>) {
    fn this<'a>(ctx: &mut Context, v: &'a Value) -> JsResult<&'a Rc<Store>> {
        v.as_object().and_then(|o| o.host::<Storage>()).map(|s| &s.0).ok_or_else(|| ctx.type_error("Illegal invocation"))
    }
    let c = class(ctx, "Storage", None, 0, illegal);
    getters(ctx, &c.1, &[("length", |ctx, v, _| Ok(this(ctx, v)?.map.borrow().len().into()))]);
    methods(
        ctx,
        &c.1,
        &[
            ("key", 1, |ctx, v, args| {
                let i = u32_arg(ctx, args, 0)?;
                Ok(this(ctx, v)?.map.borrow().keys().nth(i as usize).map_or(Value::Null, |k| js_str(k)))
            }),
            ("getItem", 1, |ctx, v, args| {
                let k = str_arg(ctx, args, 0)?;
                Ok(this(ctx, v)?.map.borrow().get(&k).map_or(Value::Null, |v| js_str(v)))
            }),
            ("setItem", 2, |ctx, v, args| {
                let (k, value) = (str_arg(ctx, args, 0)?, str_arg(ctx, args, 1)?);
                let store = this(ctx, v)?;
                store.map.borrow_mut().insert(k, value);
                store.changed(ctx);
                Ok(U)
            }),
            ("removeItem", 1, |ctx, v, args| {
                let k = str_arg(ctx, args, 0)?;
                let store = this(ctx, v)?;
                if store.map.borrow_mut().remove(&k).is_some() {
                    store.changed(ctx);
                }
                Ok(U)
            }),
            ("clear", 0, |ctx, v, _| {
                let store = this(ctx, v)?;
                store.map.borrow_mut().clear();
                store.changed(ctx);
                Ok(U)
            }),
        ],
    );
    let session = Rc::new(Store::default());
    for (name, store) in [("localStorage", s.local_storage.clone()), ("sessionStorage", session)] {
        let o = ctx.new_host(Storage(store), c.1.clone());
        ctx.def(&ctx.global(), name, o, ALL);
    }
}
