//! `newww`: runs desktop apps and scripts.

mod bus;
mod cli;
mod clipboard;
mod data;
mod debugger;
mod global;
mod instance;
mod main_process;
mod package;
mod session;
mod tray;
mod ui;

fn main() {
    let code = cli::main();
    nw_node::cookies::flush();
    std::process::exit(code);
}
