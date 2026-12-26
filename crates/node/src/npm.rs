//! `add`: installs npm packages into `node_modules`. The work is done by `js/internal/npm.js`
//! in a context of its own.

use crate::event_loop::{self, enter};
use nw_js::promise::PromiseState;
use nw_js::{Args, Context, Value};
use std::path::Path;

/// Adds packages (`name` or `name@range`) to the project in `dir`: updates its `package.json`,
/// downloads what is missing and writes `newww-lock.json`. Without packages, installs what
/// `package.json` lists; `--prod` leaves out its `devDependencies`, and `-D` adds to them. Never
/// installs `electron`, and never runs install scripts. Prints a summary to stdout.
pub fn add(dir: &Path, args: &[String]) -> Result<(), String> {
    let (flags, packages): (Vec<&str>, Vec<&str>) = args.iter().map(String::as_str).partition(|a| a.starts_with('-'));
    if let Some(f) = flags.iter().find(|f| !["--prod", "-D"].contains(f)) {
        return Err(format!("unknown option {f}"));
    }
    let mut ctx = Context::new();
    let ctx = &mut ctx;
    crate::install(ctx, vec!["npm".into()]);
    let promise = enter(ctx, |ctx| {
        let add = crate::builtin::require_member(ctx, "internal/npm", "add")?;
        let list = packages.iter().map(|&p| p.into()).collect();
        let options = ctx.new_object();
        ctx.method(&options, "log", 1, |ctx, _, args| {
            println!("{}", ctx.to_string(args.at(0))?);
            Ok(Value::Undefined)
        });
        ctx.def(&options, "prod", flags.contains(&"--prod"), nw_js::ALL);
        ctx.def(&options, "dev", flags.contains(&"-D"), nw_js::ALL);
        let args = [dir.to_string_lossy().into_owned().into(), ctx.new_array(list).into(), options.into()];
        let p = ctx.call(&add, &Value::Undefined, &args)?;
        // The outcome is read below, so a rejection counts as handled.
        if let Value::Object(o) = &p {
            ctx.promise_then(o, None, None);
        }
        Ok(p)
    });
    event_loop::run(ctx);
    let outcome = promise.as_object().and_then(|p| ctx.promise_state(p));
    let (state, v) = outcome.ok_or("the installer did not start")?;
    match (state, v) {
        (PromiseState::Fulfilled, Value::Object(o)) => {
            let mut lines = summary(ctx, &o).unwrap_or_default();
            lines.sort();
            lines.iter().for_each(|l| println!("+ {l}"));
            if lines.is_empty() {
                println!("already up to date");
            }
            Ok(())
        }
        (PromiseState::Rejected, e) => {
            let message = e.as_object().and_then(|o| ctx.get(o, "message").ok()).unwrap_or(e);
            Err(ctx.to_string(&message).map(|s| s.to_string()).unwrap_or_default())
        }
        _ => Err("the installer stopped early".into()),
    }
}
fn summary(ctx: &mut Context, o: &nw_js::Object) -> nw_js::JsResult<Vec<String>> {
    let list = ctx.get(o, "installed")?;
    let mut out = Vec::new();
    for p in ctx.list_from_array_like(&list)? {
        let (name, version) = (ctx.get_v(&p, "name")?, ctx.get_v(&p, "version")?);
        out.push(format!("{}@{}", ctx.to_string(&name)?, ctx.to_string(&version)?));
    }
    Ok(out)
}
