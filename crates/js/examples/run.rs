//! Runs a JS file, for quick experiments: `cargo run -p nw-js --example run -- [-m] file.js`.

use nw_js::module::{ModuleLoader, ModuleSource};
use nw_js::{Context, JsResult, JsStr, Value};
use std::path::Path;
use std::rc::Rc;

struct Files;
impl ModuleLoader for Files {
    fn resolve(&self, _: &mut Context, specifier: &JsStr, referrer: &str) -> JsResult<String> {
        let dir = Path::new(referrer).parent().unwrap_or(Path::new("."));
        Ok(dir.join(specifier.to_string()).to_string_lossy().into_owned())
    }
    fn load(&self, ctx: &mut Context, name: &str, attrs: &[(JsStr, JsStr)]) -> JsResult<ModuleSource> {
        let src = std::fs::read(name).map_err(|e| ctx.error(&format!("{name}: {e}")))?;
        Ok(if attrs.is_empty() { ModuleSource::Js(src) } else { ModuleSource::Json(src) })
    }
}

fn run(ctx: &mut Context, file: &str, is_module: bool) -> JsResult<()> {
    let src = std::fs::read(file).map_err(|e| ctx.error(&format!("{file}: {e}")))?;
    if is_module {
        ctx.eval_module(&src, file)?;
    } else {
        ctx.eval(&src, file)?;
    }
    ctx.run_jobs()
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let is_module = args.first().is_some_and(|a| a == "-m") || args.iter().any(|a| a.ends_with(".mjs"));
    args.retain(|a| a != "-m");
    let worker = std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
        let mut ctx = Context::new();
        ctx.set_stack_size(48 << 20);
        ctx.loader = Some(Rc::new(Files));
        ctx.on_rejection = Some(Rc::new(|ctx, _, v, _| eprintln!("Unhandled rejection: {}", ctx.describe_error(v))));
        let print = ctx.new_function("print", 1, |ctx, _, args| {
            let mut out = Vec::new();
            for a in args {
                out.push(match a {
                    Value::Symbol(_) => format!("{a:?}"),
                    a => ctx.to_string(a)?.to_string(),
                });
            }
            println!("{}", out.join(" "));
            Ok(Value::Undefined)
        });
        let g = ctx.global();
        ctx.def(&g, "print", &print, nw_js::HIDDEN);
        let console = ctx.new_object();
        ctx.def(&console, "log", &print, nw_js::HIDDEN);
        ctx.def(&g, "console", &console, nw_js::HIDDEN);
        for file in &args {
            if let Err(e) = run(&mut ctx, file, is_module) {
                eprintln!("{}", ctx.describe_error(&e));
                return 1;
            }
        }
        0
    });
    std::process::exit(worker.ok().and_then(|w| w.join().ok()).unwrap_or(2));
}
