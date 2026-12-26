//! System clipboard, or a private one in headless runs. Contents are bytes by MIME type.

use crate::data::Data;
use nw_js::{Args, Context, Object, Value};
use std::sync::{Mutex, PoisonError};

pub type Contents = Vec<(String, Vec<u8>)>;

enum Board {
    Unopened,
    System(system::Clipboard),
    Private(Contents),
}
static BOARD: Mutex<Board> = Mutex::new(Board::Unopened);

fn with<R>(f: impl FnOnce(&mut Board) -> R) -> R {
    let mut b = BOARD.lock().unwrap_or_else(PoisonError::into_inner);
    if let Board::Unopened = *b {
        *b = system::Clipboard::open().map_or_else(|| Board::Private(vec![]), Board::System);
    }
    f(&mut b)
}

pub fn use_private() {
    *BOARD.lock().unwrap_or_else(PoisonError::into_inner) = Board::Private(vec![]);
}
pub fn formats() -> Vec<String> {
    with(|b| match b {
        Board::System(c) => c.formats(),
        Board::Private(c) => c.iter().map(|x| x.0.clone()).collect(),
        Board::Unopened => vec![],
    })
}
pub fn get(mime: &str) -> Option<Vec<u8>> {
    with(|b| match b {
        Board::System(c) => c.get(mime),
        Board::Private(c) => c.iter().find(|x| x.0 == mime).map(|x| x.1.clone()),
        Board::Unopened => None,
    })
}
/// Replaces everything. Nothing happens if another program holds on to the clipboard.
pub fn set(contents: Contents) {
    with(|b| match b {
        Board::System(c) => c.set(contents),
        b => *b = Board::Private(contents),
    });
}
/// Lets go of the system clipboard, so that its contents are handed over before exit.
pub fn close() {
    if let Board::System(c) = std::mem::replace(&mut *BOARD.lock().unwrap_or_else(PoisonError::into_inner), Board::Private(vec![])) {
        c.close();
    }
}

/// What `js/clipboard.js` needs.
pub fn install(ctx: &mut Context, o: &Object) {
    nw_node::builtin::register_module(ctx, "newww/clipboard", include_str!("../js/clipboard.js"));
    ctx.methods(
        o,
        &[
            ("clipboardFormats", 0, |ctx, _, _| Data::List(formats().into_iter().map(Data::Str).collect()).into_js(ctx)),
            ("clipboardGet", 1, |ctx, _, args| get(&ctx.to_string(args.at(0))?.to_string()).map_or(Data::Null, Data::Bytes).into_js(ctx)),
            ("clipboardSet", 1, |ctx, _, args| {
                let mut out = Vec::new();
                for mut pair in match Data::from_js(ctx, args.at(0))? { Data::List(l) => l, _ => vec![] } {
                    if let (Data::Str(mime), Data::Bytes(b)) = (pair.take(0), pair.take(1)) {
                        out.push((mime, b));
                    }
                }
                set(out);
                Ok(Value::Undefined)
            }),
        ],
    );
}

#[cfg(not(target_os = "linux"))]
mod system {
    use super::Contents;

    /// Text and HTML only.
    pub struct Clipboard(arboard::Clipboard);
    impl Clipboard {
        pub fn open() -> Option<Clipboard> {
            arboard::Clipboard::new().ok().map(Clipboard)
        }
        pub fn formats(&mut self) -> Vec<String> {
            ["text/plain", "text/html"].into_iter().filter(|f| self.get(f).is_some()).map(Into::into).collect()
        }
        pub fn get(&mut self, mime: &str) -> Option<Vec<u8>> {
            match mime {
                "text/plain" => self.0.get_text().ok(),
                "text/html" => self.0.get().html().ok(),
                _ => None,
            }
            .map(String::into_bytes)
        }
        pub fn set(&mut self, contents: Contents) {
            let text = |mime| contents.iter().find(|c| c.0 == mime).map(|c| String::from_utf8_lossy(&c.1).into_owned());
            let _ = match (text("text/html"), text("text/plain")) {
                (Some(html), plain) => self.0.set_html(html, plain),
                (None, Some(plain)) => self.0.set_text(plain),
                _ => self.0.clear(),
            };
        }
        pub fn close(self) {}
    }
}

#[cfg(target_os = "linux")]
mod system {
    use super::*;
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, channel};
    use std::time::{Duration, Instant};
    use wl_clipboard_rs::{copy, paste};
    use x11rb::connection::{Connection, RequestConnection};
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{
        Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, Property, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent,
        SelectionRequestEvent, Window, WindowClass,
    };
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;
    use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE};

    const TEXT: &str = "text/plain";
    /// Other names for text, best first.
    const TEXTS: [&str; 5] = ["text/plain;charset=utf-8", "UTF8_STRING", TEXT, "STRING", "TEXT"];
    /// How long to wait for a program that does not answer.
    const PATIENCE: Duration = Duration::from_secs(2);

    pub enum Clipboard {
        /// Compositors that let programs without focus use the clipboard.
        Wayland,
        X11(Owner),
    }

    impl Clipboard {
        pub fn open() -> Option<Clipboard> {
            if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                use paste::Error::*;
                let r = paste::get_mime_types(paste::ClipboardType::Regular, paste::Seat::Unspecified);
                if matches!(r, Ok(_) | Err(NoSeats | ClipboardEmpty | NoMimeType)) {
                    return Some(Clipboard::Wayland);
                }
            }
            Owner::new().map(Clipboard::X11)
        }
        fn targets(&mut self) -> Vec<String> {
            match self {
                Clipboard::Wayland => paste::get_mime_types_ordered(paste::ClipboardType::Regular, paste::Seat::Unspecified).unwrap_or_default(),
                Clipboard::X11(o) => {
                    if let Some(c) = &*o.contents.lock().unwrap_or_else(PoisonError::into_inner) {
                        return c.iter().map(|x| x.0.clone()).collect();
                    }
                    read("TARGETS").map(|d| d.0).unwrap_or_default()
                }
            }
        }
        /// MIME types, and what else has a name with a slash.
        pub fn formats(&mut self) -> Vec<String> {
            let mut out: Vec<String> = Vec::new();
            for t in self.targets() {
                let t = if TEXTS.contains(&&*t) { TEXT.to_owned() } else { t };
                if t.contains('/') && !out.contains(&t) {
                    out.push(t);
                }
            }
            out
        }
        pub fn get(&mut self, mime: &str) -> Option<Vec<u8>> {
            let mut name = mime.to_owned();
            if mime == TEXT {
                let there = self.targets();
                name = TEXTS.iter().find(|t| there.iter().any(|x| x == *t))?.to_string();
            }
            match self {
                Clipboard::Wayland => {
                    let (mut from, _) = paste::get_contents(paste::ClipboardType::Regular, paste::Seat::Unspecified, paste::MimeType::Specific(&name)).ok()?;
                    let mut out = Vec::new();
                    std::io::Read::read_to_end(&mut from, &mut out).ok()?;
                    Some(out)
                }
                Clipboard::X11(o) => {
                    if let Some(c) = &*o.contents.lock().unwrap_or_else(PoisonError::into_inner) {
                        return c.iter().find(|x| x.0 == mime).map(|x| x.1.clone());
                    }
                    read(&name).map(|d| d.1)
                }
            }
        }
        pub fn set(&mut self, contents: Contents) {
            match self {
                Clipboard::Wayland if contents.is_empty() => drop(copy::clear(copy::ClipboardType::Regular, copy::Seat::All)),
                Clipboard::Wayland => {
                    let sources = contents.into_iter().map(|(mime, data)| copy::MimeSource {
                        source: copy::Source::Bytes(data.into()),
                        mime_type: if mime == TEXT { copy::MimeType::Text } else { copy::MimeType::Specific(mime) },
                    });
                    let _ = copy::Options::new().copy_multi(sources.collect());
                }
                Clipboard::X11(o) => o.set(contents),
            }
        }
        pub fn close(self) {
            if let Clipboard::X11(o) = self {
                o.hand_over();
            }
        }
    }

    fn atom(x: &RustConnection, name: &str) -> Option<Atom> {
        Some(x.intern_atom(false, name.as_bytes()).ok()?.reply().ok()?.atom)
    }
    /// A connection with a window nobody sees.
    fn connect() -> Option<(RustConnection, Window)> {
        let (x, screen) = x11rb::connect(None).ok()?;
        let (id, root) = (x.generate_id().ok()?, x.setup().roots.get(screen)?.root);
        let aux = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
        x.create_window(COPY_DEPTH_FROM_PARENT, id, root, 0, 0, 1, 1, 0, WindowClass::INPUT_OUTPUT, 0, &aux).ok()?;
        Some((x, id))
    }

    /// Asks the program that owns the clipboard. Returns atoms by name, or the bytes.
    fn read(target: &str) -> Option<(Vec<String>, Vec<u8>)> {
        let (x, window) = connect()?;
        let (clipboard, target, property, incr) = (atom(&x, "CLIPBOARD")?, atom(&x, target)?, atom(&x, "NEWWW_CLIPBOARD")?, atom(&x, "INCR")?);
        x.convert_selection(window, clipboard, target, property, CURRENT_TIME).ok()?;
        x.flush().ok()?;
        let wait = |want: &dyn Fn(&Event) -> bool| {
            let end = Instant::now() + PATIENCE;
            while Instant::now() < end {
                match x.poll_for_event().ok()? {
                    Some(e) if want(&e) => return Some(e),
                    Some(_) => {}
                    None => std::thread::sleep(Duration::from_millis(1)),
                }
            }
            None
        };
        let Event::SelectionNotify(n) = wait(&|e| matches!(e, Event::SelectionNotify(_)))? else { return None };
        if n.property == NONE {
            return None;
        }
        let take = || x.get_property(true, window, property, AtomEnum::ANY, 0, u32::MAX / 4).ok()?.reply().ok();
        let first = take()?;
        if first.type_ == incr {
            // In parts, until an empty one. Taking a part asks for the next.
            let mut all = Vec::new();
            loop {
                x.flush().ok()?;
                wait(&|e| matches!(e, Event::PropertyNotify(p) if p.atom == property && p.state == Property::NEW_VALUE))?;
                let part = take()?.value;
                if part.is_empty() {
                    return Some((vec![], all));
                }
                all.extend(part);
            }
        }
        let mut names = Vec::new();
        if first.type_ == u32::from(AtomEnum::ATOM) {
            for a in first.value32()? {
                names.push(String::from_utf8_lossy(&x.get_atom_name(a).ok()?.reply().ok()?.name).into_owned());
            }
        }
        Some((names, first.value))
    }

    /// Our side of the X11 clipboard: whoever sets it has to answer for it.
    pub struct Owner {
        x: Arc<RustConnection>,
        window: Window,
        clipboard: Atom,
        /// `None` when another program has the clipboard.
        contents: Arc<Mutex<Option<Contents>>>,
        handed_over: Receiver<()>,
    }

    impl Owner {
        fn new() -> Option<Owner> {
            let (x, window) = connect()?;
            let (x, contents) = (Arc::new(x), Arc::new(Mutex::new(None)));
            let clipboard = atom(&x, "CLIPBOARD")?;
            let (done, handed_over) = channel();
            let (server, shared) = (x.clone(), contents.clone());
            std::thread::Builder::new()
                .name("clipboard".into())
                .spawn(move || {
                    while let Ok(e) = server.wait_for_event() {
                        match e {
                            Event::SelectionRequest(r) => {
                                let ok = answer(&server, &r, &shared).is_some();
                                let property = if ok { r.property } else { NONE };
                                let n = SelectionNotifyEvent {
                                    response_type: SELECTION_NOTIFY_EVENT,
                                    sequence: 0,
                                    time: r.time,
                                    requestor: r.requestor,
                                    selection: r.selection,
                                    target: r.target,
                                    property,
                                };
                                let _ = server.send_event(false, r.requestor, EventMask::NO_EVENT, n);
                                let _ = server.flush();
                            }
                            Event::SelectionClear(_) => *shared.lock().unwrap_or_else(PoisonError::into_inner) = None,
                            Event::SelectionNotify(_) => drop(done.send(())),
                            _ => {}
                        }
                    }
                })
                .ok()?;
            Some(Owner { x, window, clipboard, contents, handed_over })
        }
        fn set(&self, contents: Contents) {
            *self.contents.lock().unwrap_or_else(PoisonError::into_inner) = Some(contents);
            let _ = self.x.set_selection_owner(self.window, self.clipboard, CURRENT_TIME);
            let _ = self.x.flush();
        }
        /// Asks a clipboard manager, if there is one, to keep the contents after we are gone.
        fn hand_over(&self) -> Option<()> {
            if self.contents.lock().unwrap_or_else(PoisonError::into_inner).as_ref().is_none_or(|c| c.is_empty()) {
                return None;
            }
            let manager = atom(&self.x, "CLIPBOARD_MANAGER")?;
            if self.x.get_selection_owner(manager).ok()?.reply().ok()?.owner == NONE {
                return None;
            }
            self.x.convert_selection(self.window, manager, atom(&self.x, "SAVE_TARGETS")?, atom(&self.x, "NEWWW_CLIPBOARD")?, CURRENT_TIME).ok()?;
            self.x.flush().ok()?;
            self.handed_over.recv_timeout(Duration::from_millis(500)).ok()
        }
    }

    /// Gives a program what it asks for.
    fn answer(x: &RustConnection, r: &SelectionRequestEvent, contents: &Mutex<Option<Contents>>) -> Option<()> {
        let contents = contents.lock().unwrap_or_else(PoisonError::into_inner);
        let contents = contents.as_ref()?;
        let name = String::from_utf8(x.get_atom_name(r.target).ok()?.reply().ok()?.name).ok()?;
        if name == "TARGETS" {
            let mut list = vec![r.target];
            for (mime, _) in contents {
                let names: &[&str] = if mime == TEXT { &TEXTS } else { &[mime] };
                for n in names {
                    list.push(atom(x, n)?);
                }
            }
            x.change_property32(PropMode::REPLACE, r.requestor, r.property, AtomEnum::ATOM, &list).ok()?.check().ok()?;
            return Some(());
        }
        let mime = if TEXTS.contains(&&*name) { TEXT } else { &name };
        let data = &contents.iter().find(|c| c.0 == mime)?.1;
        // With the big requests that every server has this is 16 MB. More would have to go in parts.
        if data.len() + 64 > x.maximum_request_bytes() {
            return None;
        }
        x.change_property8(PropMode::REPLACE, r.requestor, r.property, r.target, data).ok()?.check().ok()
    }
}
