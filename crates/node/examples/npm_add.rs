//! `npm_add DIR [--prod] [package...]`

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args.next().expect("a directory");
    let (flags, packages): (Vec<String>, Vec<String>) = args.partition(|a| a == "--prod");
    let run = move || nw_node::npm::add(std::path::Path::new(&dir), &packages, !flags.is_empty());
    let r = std::thread::Builder::new().stack_size(16 << 20).spawn(run).expect("thread").join();
    if let Err(e) = r.expect("no panic") {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
