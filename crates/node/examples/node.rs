//! Runs a script like `node file.js` does.

use nw_js::Context;
use std::path::Path;

fn main() {
    let mut argv: Vec<String> = std::env::args().collect();
    let run = move || {
        let mut ctx = Context::new();
        ctx.set_stack_size(56 << 20);
        let eval = if argv.get(1).is_some_and(|a| a == "-e") && argv.len() > 2 { Some(argv.drain(1..3).nth(1)) } else { None };
        nw_node::install(&mut ctx, argv.clone());
        match (eval.flatten(), argv.get(1)) {
            (None, Some(a)) if a == "--test" => nw_node::run_tests(&mut ctx, &argv[2..], &[]),
            (Some(code), _) => nw_node::eval(&mut ctx, &code),
            (None, Some(file)) => nw_node::run_main(&mut ctx, Path::new(file)),
            (None, None) => {
                eprintln!("usage: node file.js [args] | -e code");
                std::process::exit(9);
            }
        }
        std::process::exit(nw_node::run(&mut ctx));
    };
    // Deep recursion in scripts needs more stack than the main thread has.
    let _ = std::thread::Builder::new().stack_size(64 << 20).spawn(run).map(|t| t.join());
}
