//! The command line of `node`, for scripts and child processes that expect it.

use crate::runtime::{eval, install, require_here, run, run_main};
use crate::{builtin, event_loop, process};
use nw_js::{Context, Value};

/// Options whose value may be the next argument.
const WITH_VALUE: &[&str] = &["--conditions", "-C", "--env-file", "--import", "--input-type", "--require", "-r", "--stack-trace-limit", "--title", "--unhandled-rejections"];

#[derive(Default)]
pub(crate) struct Options {
    /// `process.execArgv`
    all: Vec<String>,
    preload: Vec<String>,
    eval: Option<String>,
    print: bool,
    gc: bool,
}

/// Takes the options off `args`. Those that mean nothing here are only kept for `process.execArgv`.
pub(crate) fn options(args: &mut Vec<String>) -> Result<Options, String> {
    let mut o = Options::default();
    let mut args_left = args.drain(..).peekable();
    while let Some(a) = args_left.next_if(|a| a.starts_with('-') && a != "-") {
        o.all.push(a.clone());
        if a == "--" {
            break;
        }
        let (name, inline) = a.split_once('=').map_or((&*a, None), |(n, v)| (n, Some(v.to_owned())));
        let evaluates = matches!(name, "-e" | "--eval" | "-p" | "--print" | "-pe");
        let value = inline.or_else(|| {
            let v = args_left.next_if(|_| evaluates || WITH_VALUE.contains(&name))?;
            o.all.push(v.clone());
            Some(v)
        });
        match name {
            _ if evaluates => {
                o.eval = Some(value.ok_or_else(|| format!("{name} requires an argument"))?);
                o.print |= name.contains('p');
            }
            "-r" | "--require" | "--import" => o.preload.extend(value),
            "--expose-gc" | "--expose_gc" => o.gc = true,
            "--use-system-ca" => crate::tls::use_system_roots(),
            "--unhandled-rejections" => {
                let v = value.unwrap_or_default();
                if !["throw", "strict", "warn", "none", "warn-with-error-codes"].contains(&&*v) {
                    return Err(format!("invalid value for {name}"));
                }
            }
            _ => {}
        }
    }
    let rest = args_left.collect();
    *args = rest;
    Ok(o)
}

impl Options {
    /// To come before any module is loaded.
    pub fn apply(&self, ctx: &mut Context) {
        *process::process(ctx).exec_argv.borrow_mut() = self.all.clone();
        if self.gc {
            let g = ctx.global();
            ctx.method(&g, "gc", 0, |_, _, _| {
                nw_js::heap::collect();
                Ok(Value::Undefined)
            });
        }
    }
    /// Loads the modules of `--require` and `--import`.
    pub fn preload(&self, ctx: &mut Context) {
        for file in &self.preload {
            event_loop::enter(ctx, |ctx| {
                let require = require_here(ctx)?;
                ctx.call(&require, &Value::Undefined, &[file.as_str().into()])
            });
        }
    }
}

/// Runs `node args`: `[options] [script | -] [arguments]`, with `-e code` or `-p code` in place of
/// a script. `setup` can add to the context first. Returns the exit code.
pub fn node(args: Vec<String>, setup: impl FnOnce(&mut Context) + Send + 'static) -> i32 {
    // Deep recursion in scripts needs more stack than the main thread has.
    let run = std::thread::Builder::new().stack_size(64 << 20).spawn(move || run_node(args, setup));
    run.ok().and_then(|t| t.join().ok()).unwrap_or(134)
}

fn run_node(mut args: Vec<String>, setup: impl FnOnce(&mut Context)) -> i32 {
    let program = std::env::current_exe().unwrap_or_default().to_string_lossy().into_owned();
    let o = match options(&mut args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{program}: {e}");
            return 9;
        }
    };
    let cwd = std::env::current_dir().unwrap_or_default();
    let script = args.first().filter(|a| o.eval.is_none() && *a != "-").map(|a| cwd.join(a));
    if let Some(s) = &script {
        args[0] = s.to_string_lossy().into_owned();
    }
    args.insert(0, program);

    let mut ctx = Context::new();

    ctx.set_stack_size(56 << 20);
    install(&mut ctx, args);
    o.apply(&mut ctx);
    setup(&mut ctx);
    o.preload(&mut ctx);
    if let Some(code) = o.eval {
        eval(&mut ctx, &if o.print { format!("console.log((0, eval)({code:?}))") } else { code });
    } else if let Some(script) = script {
        run_main(&mut ctx, &script);
    } else {
        event_loop::enter(&mut ctx, |ctx| {
            let start = builtin::require_member(ctx, "repl", "_start")?;
            ctx.call(&start, &Value::Undefined, &[])
        });
    }
    run(&mut ctx)
}
