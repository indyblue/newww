//! The DOM and other browser APIs for JavaScript. This is where the DOM tree, the JS engine and
//! layout meet. A shell creates one [`Page`] per window.

mod animate;
#[cfg(feature = "audio")]
mod audio;
mod bind;
mod canvas;
mod collection;
mod cssom;
mod custom;
mod desktop;
mod devtools;
mod document;
mod drag;
mod editing;
mod element;
mod events;
mod files;
mod fields;
mod find;
mod fonts;
mod forms;
mod frame;
mod html;
mod images;
mod client;
mod indexeddb;
mod input;
mod landing;
mod layout;
mod loader;
mod location;
mod node;
mod observe;
mod page;
mod popover;
mod range;
mod reflect;
mod rendered;
mod rich;
mod script;
mod scroll;
mod shadow;
mod shared;
mod storage;
mod style;
mod transition;
mod url;
mod view;
mod window;
mod worker;
mod xml;

#[cfg(feature = "audio")]
pub use nw_audio;
pub use desktop::{DragKind, FileRequest, Notification};
pub use find::Found;
pub use storage::clear_storage;
pub use location::Position as HistoryPosition;
pub use input::{Composition, Key, Modifiers, MouseButton, MouseKind};
pub use page::{ConsoleLevel, Event, MenuTarget, Navigation, Options, Page, Post, SelectOption, Shell};

use shared::Shared;
use std::rc::Rc;

/// Turns the global object of `ctx` into a window for `s`.
fn install(ctx: &mut nw_js::Context, s: &Rc<Shared>, user_agent: &str) {
    ctx.set_data(s.clone());
    *s.realm.borrow_mut() = Rc::downgrade(&ctx.realm);
    let roots: Rc<dyn nw_js::heap::HostRoots> = s.clone();
    nw_js::heap::add_host_roots(&roots);
    events::define(ctx);
    let target = bind::event_target(ctx);
    collection::setup(ctx, s);
    editing::setup(ctx, s);
    style::setup(ctx, s);
    cssom::setup(ctx, s);
    let node = node::setup(ctx, s, (&target.0, &target.1));
    let element = element::setup(ctx, s, (&node.0, &node.1));
    html::setup(ctx, s, (&element.0, &element.1));
    shadow::setup(ctx, s, &element.1);
    document::setup(ctx, s, (&node.0, &node.1));
    let proto = |name| s.proto(name);
    let protos = shared::Protos {
        text: proto("Text"),
        comment: proto("Comment"),
        instruction: proto("ProcessingInstruction"),
        fragment: proto("DocumentFragment"),
        shadow: proto("ShadowRoot"),
        doctype: proto("DocumentType"),
        document: proto("Document"),
        element: element.1.clone(),
        html: proto("HTMLElement"),
        unknown: proto("HTMLUnknownElement"),
        svg: proto("SVGElement"),
        math: proto("MathMLElement"),
    };
    let _ = s.protos.set(protos);
    forms::setup(ctx, s);
    view::setup(ctx, s);
    observe::setup(ctx, s);
    range::setup(ctx, s);
    storage::setup(ctx, s);
    location::setup(ctx);
    let _ = custom::setup(ctx);
    window::setup(ctx, s, user_agent);
    loader::setup(ctx, s);
    images::setup(ctx, s);
    desktop::setup(ctx, s);
    canvas::setup(ctx, s);
    script::setup(ctx, s);
    nw_node::events::set_event_hooks(ctx, events::Hooks::new(s));
}
