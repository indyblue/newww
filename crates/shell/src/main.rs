//! `newww`: runs desktop apps and scripts.

mod bus;
mod cli;
mod clipboard;
mod data;
mod global;
mod instance;
mod main_process;
mod package;
mod tray;
mod ui;

fn main() {
    std::process::exit(cli::main());
}
