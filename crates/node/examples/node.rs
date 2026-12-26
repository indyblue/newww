//! Runs a script like `node file.js` does.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = if args.first().is_some_and(|a| a == "--test") {
        let mut ctx = nw_js::Context::new();
        nw_node::install(&mut ctx, std::env::args().take(1).collect());
        nw_node::run_tests(&mut ctx, &args[1..], &[]);
        nw_node::run(&mut ctx)
    } else {
        nw_node::node(args, |_| {})
    };
    std::process::exit(code);
}
