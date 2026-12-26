//! What the Application panel shows of `localStorage` and `sessionStorage`.

use super::{Answer, Devtools, text};
use crate::shared::*;
use crate::storage::Store;
use nw_inspect::{Client, Json, json};
use nw_js::Context;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

/// Local and session storage as the client knows them
pub type Known = [BTreeMap<String, String>; 2];

fn key(s: &Shared) -> String {
    format!("{}/", s.origin)
}
fn store(s: &Shared, local: bool) -> &Arc<Store> {
    if local { &s.local_storage } else { &s.session_storage }
}
fn known(s: &Shared) -> Known {
    [true, false].map(|local| store(s, local).entries())
}

impl Devtools {
    pub fn storage(&self, ctx: &mut Context, s: &Rc<Shared>, name: &str, p: &Json) -> Option<Answer> {
        let store = store(s, p["storageId"]["isLocalStorage"] == true);
        Some((|| {
            match name {
                "enable" => *self.stored.borrow_mut() = Some(known(s)),
                "disable" => drop(self.stored.take()),
                "getDOMStorageItems" => return Ok(json!({ "entries": store.entries().into_iter().collect::<Vec<_>>() })),
                "setDOMStorageItem" => store.set(ctx, text(p, "key")?.into(), text(p, "value")?.into()),
                "removeDOMStorageItem" => drop(store.remove(ctx, text(p, "key")?)),
                "clear" => store.clear(ctx),
                _ => return Err(format!("'DOMStorage.{name}' wasn't found")),
            }
            Ok(json!({}))
        })())
    }
    pub fn storage_key(&self, s: &Shared) -> Json {
        json!({ "storageKey": key(s) })
    }
    /// Tells the client what changed.
    pub fn flush_storage(&self, s: &Shared, c: &Client) {
        let mut stored = self.stored.borrow_mut();
        let known = stored.get_or_insert_with(|| known(s));
        for (known, local) in known.iter_mut().zip([true, false]) {
            let store = store(s, local);
            if store.is(known) {
                continue;
            }
            let now = store.entries();
            let id = json!({ "storageKey": key(s), "securityOrigin": s.origin, "isLocalStorage": local });
            for k in known.keys().filter(|k| !now.contains_key(*k)) {
                c.event("DOMStorage.domStorageItemRemoved", json!({ "storageId": id, "key": k }));
            }
            for (k, v) in &now {
                match known.get(k) {
                    Some(old) if old == v => {}
                    Some(old) => c.event("DOMStorage.domStorageItemUpdated", json!({ "storageId": id, "key": k, "oldValue": old, "newValue": v })),
                    None => c.event("DOMStorage.domStorageItemAdded", json!({ "storageId": id, "key": k, "newValue": v })),
                }
            }
            *known = now;
        }
    }
}
