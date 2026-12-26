//! Node-style runtime on top of `nw-js`: the event loop, web-platform APIs shared by all
//! contexts, and Node-compatible modules.

pub mod builtin;
pub mod clone;
mod crypto;
pub mod encoding;
pub mod event_loop;
pub mod events;
mod fetch;
pub mod http_client;
pub mod pool;
pub mod ports;
pub mod tls;
pub mod url;
pub mod util;
pub mod web_api;
mod websocket;

fn native_init(name: &str) -> Option<builtin::NativeInit> {
    Some(match name {
        "console" => web_api::console_native,
        "crypto" => crypto::native,
        "encoding" => encoding::native,
        "events" => web_api::events_native,
        "fetch" => fetch::native,
        "inspect" => web_api::inspect_native,
        "timers" => web_api::timers_native,
        "url" => url::native,
        "websocket" => websocket::native,
        _ => return None,
    })
}
