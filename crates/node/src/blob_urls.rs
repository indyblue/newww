//! What `blob:` URLs stand for, for every thread of the process.

use crate::util::{functions, string_arg, uint8_array, with_bytes};
use nw_js::{Args, Context, JsResult, Object, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

type Entry = (Arc<[u8]>, String);
static ALL: LazyLock<Mutex<HashMap<String, Entry>>> = LazyLock::new(Mutex::default);
fn all() -> MutexGuard<'static, HashMap<String, Entry>> {
    ALL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Content and type of a `blob:` URL.
pub fn get(url: &str) -> Option<Entry> {
    all().get(url.split('#').next().unwrap_or(url)).cloned()
}

/// The URLs a context made. They end with it.
#[derive(Default)]
struct Own(RefCell<Vec<String>>);
impl Drop for Own {
    fn drop(&mut self) {
        let mut all = all();
        for url in self.0.take() {
            all.remove(&url);
        }
    }
}

pub(crate) fn native(ctx: &mut Context) -> JsResult<Object> {
    if ctx.data::<Own>().is_none() {
        ctx.set_data(Rc::new(Own::default()));
    }
    Ok(functions(ctx, &[
        // (url, bytes, type)
        ("add", 3, |ctx, _, args| {
            let (url, ty) = (string_arg(ctx, args.at(0))?, string_arg(ctx, args.at(2))?);
            let bytes = with_bytes(args.at(1), |b| Arc::<[u8]>::from(b)).unwrap_or_default();
            if let Some(own) = ctx.data::<Own>() {
                own.0.borrow_mut().push(url.clone());
            }
            all().insert(url, (bytes, ty));
            Ok(Value::Undefined)
        }),
        ("remove", 1, |ctx, _, args| {
            let url = string_arg(ctx, args.at(0))?;
            if let Some(own) = ctx.data::<Own>() {
                own.0.borrow_mut().retain(|u| *u != url);
            }
            all().remove(&url);
            Ok(Value::Undefined)
        }),
        // (url) -> [bytes, type]
        ("get", 1, |ctx, _, args| {
            let url = string_arg(ctx, args.at(0))?;
            Ok(match get(&url) {
                Some((b, ty)) => {
                    let bytes = uint8_array(ctx, b.to_vec());
                    ctx.new_array(vec![bytes, ty.as_str().into()]).into()
                }
                None => Value::Undefined,
            })
        }),
    ]))
}
