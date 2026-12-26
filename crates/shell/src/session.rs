//! What windows and the main process share of `session`: the user agent, and which handlers of
//! `webRequest` there are.

use nw_js::{Args, Context, JsResult, Value};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};

static USER_AGENT: Mutex<Option<String>> = Mutex::new(None);
/// One bit for each of the events in `js/request.js`, so that windows need not ask without need.
static HANDLERS: AtomicU32 = AtomicU32::new(0);

/// Whether the app has a handler for `file:` URLs.
static FILES: AtomicBool = AtomicBool::new(false);

pub fn asks_for_files() -> bool {
    FILES.load(Ordering::Relaxed)
}
pub fn set_asks_for_files(_: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    FILES.store(args.at(0).truthy(), Ordering::Relaxed);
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
pub fn get_handlers(_: &mut Context, _: &Value, _: &[Value]) -> JsResult<Value> {
    Ok((HANDLERS.load(Ordering::Relaxed) as i32).into())
}
pub fn set_handlers(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    HANDLERS.store(ctx.to_u32(args.at(0))?, Ordering::Relaxed);
    Ok(Value::Undefined)
}
