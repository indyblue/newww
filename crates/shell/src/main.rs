//! `newww`: runs desktop apps and scripts.

mod cli;
mod clipboard;
mod data;
mod instance;
mod main_process;
mod package;
mod tray;
mod ui;

fn main() {
    std::process::exit(cli::main());
}
