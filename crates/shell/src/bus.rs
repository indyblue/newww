//! The native half of `js/bus_sync.js` and `js/power.js`.

use nw_js::{ALL, Context, JsResult, Object, Value};

/// Code of the worker that makes the calls.
const WORKER: &str = concat!(
    "const { Bus, Variant } = (() => { const module = {};\n",
    include_str!("../js/dbus.js"),
    "\nreturn module.exports; })();\n",
    include_str!("../js/bus_worker.js")
);

pub fn native(ctx: &mut Context) -> JsResult<Object> {
    let o = ctx.new_object();
    ctx.def(&o, "worker", WORKER, ALL);
    // Milliseconds without input, where the window system tells without a bus.
    ctx.method(&o, "idle", 0, |ctx, _, _| {
        let headless = crate::main_process::is_headless(ctx)?;
        let ms = if headless { None } else { crate::global::idle() };
        Ok(ms.map_or(Value::Null, |ms| Value::num(ms.into())))
    });
    Ok(o)
}
