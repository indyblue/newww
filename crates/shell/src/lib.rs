//! The `newww` program. A library, so that it compiles while the crates it uses still do.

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

/// The program; returns its exit code.
pub fn main() -> i32 {
    let code = cli::main();
    nw_node::cookies::flush();
    code
}
