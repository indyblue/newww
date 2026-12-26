//! Node-style runtime on top of `nw-js`: the event loop, web-platform APIs shared by all
//! contexts, and Node-compatible modules.

pub mod builtin;
pub mod clone;
pub mod encoding;
pub mod event_loop;
pub mod events;
pub mod pool;
pub mod ports;
pub mod url;
pub mod util;
pub mod web_api;

fn native_init(name: &str) -> Option<builtin::NativeInit> {
    Some(match name {
        "console" => web_api::console_native,
        "encoding" => encoding::native,
        "events" => web_api::events_native,
        "inspect" => web_api::inspect_native,
        "timers" => web_api::timers_native,
        "url" => url::native,
        _ => return None,
    })
}
