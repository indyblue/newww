//! `npm_add DIR [--prod] [-D] [package...]`

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args.next().expect("a directory");
    let args: Vec<_> = args.collect();
    let run = move || nw_node::npm::add(std::path::Path::new(&dir), &args);
    let r = std::thread::Builder::new().stack_size(16 << 20).spawn(run).expect("thread").join();
    if let Err(e) = r.expect("no panic") {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
