use nw_js::Context;
use nw_node::{event_loop, web_api};

fn main() {
    let file = std::env::args().nth(1).unwrap_or_default();
    let t = std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
        let mut ctx = Context::new();
        ctx.set_stack_size(48 << 20);
        web_api::install(&mut ctx);
        let src = std::fs::read(&file).unwrap_or_default();
        event_loop::enter(&mut ctx, |ctx| ctx.eval(&src, &file));
        event_loop::run(&mut ctx);
    });
    let _ = t.map(|t| t.join());
}
