//! Node-style runtime on top of `nw-js`: the event loop, web-platform APIs shared by all
//! contexts, and Node-compatible modules.

mod agree;
pub mod builtin;
mod cli;
pub mod clone;
mod child;
pub mod cookies;
pub mod crypto;
mod dgram;
pub mod encoding;
pub mod event_loop;
pub mod events;
pub mod fetch;
mod fs;
mod http;
mod keys;
pub mod http_client;
pub mod modules;
mod net;
pub mod npm;
mod os;
mod pipe;
pub mod pool;
pub mod ports;
pub mod process;
pub mod repl;
mod runtime;
#[cfg(feature = "sqlite")]
mod sqlite;
pub mod tls;
pub mod blob_urls;
pub mod url;
pub mod util;
pub mod web_api;
mod vm;
#[cfg(feature = "wasm")]
mod wasm;
mod websocket;
pub mod worker;
mod zlib;

pub use cli::node;
pub use runtime::{eval, exit_code, install, install_node, require_from, run, run_main, run_preload, run_tests};

fn native_init(name: &str) -> Option<builtin::NativeInit> {
    Some(match name {
        "blob_urls" => blob_urls::native,
        "child" => child::native,
        "console" => web_api::console_native,
        "cookies" => cookies::native,
        "crypto" => crypto::native,
        "dgram" => dgram::native,
        "encoding" => encoding::native,
        "events" => web_api::events_native,
        "fetch" => fetch::native,
        "fs" => fs::native,
        "http" => http::native,
        "inspect" => web_api::inspect_native,
        "modules" => modules::native,
        "net" => net::native,
        "os" => os::native,
        "pipe" => pipe::native,
        "process" => process::native,
        #[cfg(feature = "sqlite")]
        "sqlite" => sqlite::native,
        "repl" => repl::native,
        "stdio" => process::stdio_native,
        "timers" => web_api::timers_native,
        "url" => url::native,
        "vm" => vm::native,
        #[cfg(feature = "wasm")]
        "wasm" => wasm::native,
        "websocket" => websocket::native,
        "worker" => worker::native,
        "zlib" => zlib::native,
        _ => return None,
    })
}
