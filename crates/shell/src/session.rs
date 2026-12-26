//! What windows and the main process share of `session`: the user agent, and which handlers of
//! `webRequest` there are.

use nw_js::{Args, Context, JsResult, Value};
use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

static USER_AGENT: Mutex<Option<String>> = Mutex::new(None);
/// One bit for each of the events in `js/request.js`, so that windows need not ask without need.
static HANDLERS: Mutex<BTreeMap<u32, u32>> = Mutex::new(BTreeMap::new());
static FILES: Mutex<BTreeMap<u32, bool>> = Mutex::new(BTreeMap::new());

pub fn asks_for_files(id: u32) -> bool {
    FILES.lock().unwrap_or_else(PoisonError::into_inner).get(&id).copied().unwrap_or(false)
}
pub fn set_asks_for_files(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let id = ctx.to_u32(args.at(1))?;
    FILES.lock().unwrap_or_else(PoisonError::into_inner).insert(id, args.at(0).truthy());
    Ok(Value::Undefined)
}

/// For new windows and `net`.
pub fn user_agent() -> String {
    let own = USER_AGENT.lock().unwrap_or_else(PoisonError::into_inner).clone();
    own.unwrap_or_else(|| nw_web::Options::default().user_agent)
}

pub fn get_user_agent(_: &mut Context, _: &Value, _: &[Value]) -> JsResult<Value> {
    Ok(user_agent().into())
}
pub fn set_user_agent(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let s = ctx.to_string(args.at(0))?.to_string();
    *USER_AGENT.lock().unwrap_or_else(PoisonError::into_inner) = Some(s);
    Ok(Value::Undefined)
}
pub fn get_handlers(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let id = args.at(0).as_f64().map_or_else(|| nw_node::cookies::partition(ctx), |n| n as u32);
    let bits = HANDLERS.lock().unwrap_or_else(PoisonError::into_inner).get(&id).copied().unwrap_or(0);
    Ok((bits as i32).into())
}
pub fn set_handlers(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let bits = ctx.to_u32(args.at(0))?;
    let id = ctx.to_u32(args.at(1))?;
    HANDLERS.lock().unwrap_or_else(PoisonError::into_inner).insert(id, bits);
    Ok(Value::Undefined)
}

pub fn clear_storage(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let folder = args.at(0).as_str().map(|s| std::path::PathBuf::from(s.to_string()));
    let id = ctx.to_u32(args.at(1))?;
    let origin = args.at(2).as_str().map(|s| s.to_string());
    nw_web::clear_storage(folder.as_deref(), id, origin.as_deref(), args.at(3).truthy(), args.at(4).truthy())
        .map_err(|e| ctx.error(&e.to_string()))?;
    Ok(Value::Undefined)
}
