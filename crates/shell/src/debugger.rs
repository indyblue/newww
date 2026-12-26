//! `webContents.debugger`: connects the main process with the debugging targets of windows.

use crate::data::Data;
use crate::main_process::MainHandle;
use nw_inspect::{Connection, Target};
use nw_js::{Args, Context, JsResult, Value};
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// By window. The main process sends to them directly, as a page that is stopped at a breakpoint
/// holds up the UI thread.
static CLIENTS: Mutex<BTreeMap<u32, Connection>> = Mutex::new(BTreeMap::new());

fn clients() -> MutexGuard<'static, BTreeMap<u32, Connection>> {
    CLIENTS.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn attach(id: u32, session: f64, target: &Target, main: MainHandle) {
    let client = target.connect(move |m| main.emit(id, "debugger", vec![session.into(), m.map_or(Data::Null, Into::into)]));
    clients().insert(id, client);
}
/// (window, request as JSON)
pub fn send(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let (id, text) = (ctx.to_u32(args.at(0))?, ctx.to_string(args.at(1))?.to_string());
    if let Some(c) = clients().get(&id) {
        c.send(text);
    }
    Ok(Value::Undefined)
}
pub fn detach(ctx: &mut Context, _: &Value, args: &[Value]) -> JsResult<Value> {
    let id = ctx.to_u32(args.at(0))?;
    clients().remove(&id);
    Ok(Value::Undefined)
}
