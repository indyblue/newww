//! Debugging with Chrome DevTools, VS Code and others: a server for the Chrome DevTools Protocol
//! on top of [`nw_js::debug`].
//!
//! An [`Inspector`] is the server. Each program that can be debugged on its own, such as a
//! window, is a [`Target`], which outlives the contexts attached to it when a page reloads. All
//! work happens on the context's thread; the server's threads only pass messages on.

mod agent;
mod console;
mod debugger;
mod domains;
mod remote;
mod server;

use agent::Agent;
pub use agent::leave;
pub use domains::{Client, Domains, Frame, Handler};
use nw_js::Context;
use nw_node::event_loop::{EventLoop, LoopHandle};
use ring::rand::{SecureRandom, SystemRandom};
pub use serde_json::{Value as Json, json};
use server::{In, Out};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::net::{Ipv4Addr, TcpListener};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

pub const DEFAULT_PORT: u16 = 9229;

/// The debugging server of a process.
#[derive(Clone)]
pub struct Inspector(Arc<Registry>);

#[derive(Default)]
pub(crate) struct Registry {
    port: u16,
    targets: Mutex<Vec<Arc<Shared>>>,
    clients: AtomicU64,
}

/// What a target is, which decides the panels a front end shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TargetKind {
    Node,
    Page,
}

/// The part of a target that the server's threads use.
pub(crate) struct Shared {
    id: String,
    kind: TargetKind,
    /// Title and URL
    about: Mutex<(String, String)>,
    inbox: Mutex<VecDeque<In>>,
    arrived: Condvar,
    /// Asks running code to look into the inbox.
    attention: Arc<AtomicBool>,
    /// Loop of the current context, for when no code runs
    wake: Mutex<Option<LoopHandle>>,
}

/// Something to debug. Belongs to the thread of its contexts.
pub struct Target(Rc<TargetState>);

pub(crate) struct TargetState {
    pub shared: Arc<Shared>,
    pub session: RefCell<Session>,
    /// The one of the current program or page
    pub agent: RefCell<Weak<Agent>>,
    pub next_id: Cell<u64>,
    registry: Arc<Registry>,
}

/// What a client asked for. Applies to every context of the target.
#[derive(Default)]
pub(crate) struct Session {
    pub client: Option<(u64, server::Send)>,
    /// Those that got `enable`
    pub domains: BTreeSet<String>,
    pub runtime: bool,
    pub debugger: bool,
    pub breakpoints: BTreeMap<String, debugger::Breakpoint>,
    pub inactive: bool,
    pub skip_pauses: bool,
    pub exceptions: nw_js::debug::PauseOn,
    /// Stop before a script runs, or only if it has a source map.
    pub before_scripts: Option<debugger::BeforeScript>,
    /// Patterns of URLs not to step into
    pub ignored: Vec<String>,
    /// Received `Runtime.runIfWaitingForDebugger`.
    pub run: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A connection to a target from within the process. Dropping it ends the session.
pub struct Connection {
    id: u64,
    target: Arc<Shared>,
}

impl Connection {
    /// Sends a request, as JSON.
    pub fn send(&self, message: String) {
        self.target.push(In::Message(self.id, message));
    }
}
impl Drop for Connection {
    fn drop(&mut self) {
        self.target.push(In::Disconnect(self.id));
    }
}

impl Inspector {
    /// Without a server: only [`Target::connect`] leads to its targets.
    pub fn private() -> Inspector {
        Inspector(Arc::default())
    }
    /// Listens on this machine only. Port 0 picks a free one.
    pub fn listen(port: u16) -> io::Result<Inspector> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
        let port = listener.local_addr()?.port();
        let registry = Arc::new(Registry { port, ..Registry::default() });
        let r = registry.clone();
        std::thread::Builder::new().name("inspector".into()).spawn(move || server::run(&listener, &r))?;
        Ok(Inspector(registry))
    }
    pub fn target(&self, kind: TargetKind) -> Target {
        let shared = Arc::new(Shared {
            id: random_id(),
            kind,
            about: Mutex::default(),
            inbox: Mutex::default(),
            arrived: Condvar::new(),
            attention: Arc::default(),
            wake: Mutex::default(),
        });
        lock(&self.0.targets).push(shared.clone());
        let state = TargetState { shared, session: RefCell::default(), agent: RefCell::default(), next_id: Cell::new(1), registry: self.0.clone() };
        Target(Rc::new(state))
    }
}

/// Unguessable, as it is all that protects a target from other users of this machine.
fn random_id() -> String {
    let mut b = [0u8; 16];
    // Fails only where the system has no random source at all.
    let _ = SystemRandom::new().fill(&mut b);
    let hex: String = b.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

impl Registry {
    pub fn find(&self, id: &str) -> Option<Arc<Shared>> {
        lock(&self.targets).iter().find(|t| t.id == id).cloned()
    }
    pub fn next_client(&self) -> u64 {
        self.clients.fetch_add(1, Ordering::Relaxed)
    }
    /// The answer to `/json`, for a client that knows this server as `host`.
    pub fn list(&self, host: &str) -> Vec<Json> {
        let one = |t: &Arc<Shared>| {
            let (title, url) = lock(&t.about).clone();
            let (kind, page) = match t.kind {
                TargetKind::Node => ("node", "js_app.html?experiments=true&v8only=true&"),
                TargetKind::Page => ("page", "inspector.html?"),
            };
            json!({
                "id": t.id,
                "type": kind,
                "title": title,
                "description": "newww",
                "url": url,
                "devtoolsFrontendUrl": format!("devtools://devtools/bundled/{page}ws={host}/{}", t.id),
                "webSocketDebuggerUrl": format!("ws://{host}/{}", t.id),
            })
        };
        lock(&self.targets).iter().map(one).collect()
    }
}

impl Shared {
    pub fn push(&self, m: In) {
        lock(&self.inbox).push_back(m);
        self.arrived.notify_all();
        self.attention.store(true, Ordering::Relaxed);
        if let Some(l) = &*lock(&self.wake) {
            l.post(agent::handle_messages);
        }
    }
    pub fn pop(&self) -> Option<In> {
        lock(&self.inbox).pop_front()
    }
    pub fn wait(&self) -> In {
        let mut q = lock(&self.inbox);
        loop {
            match q.pop_front() {
                Some(m) => return m,
                None => q = self.arrived.wait(q).unwrap_or_else(PoisonError::into_inner),
            }
        }
    }
}

impl TargetState {
    pub fn fresh_id(&self) -> u64 {
        self.next_id.replace(self.next_id.get() + 1)
    }
}

impl Drop for TargetState {
    fn drop(&mut self) {
        lock(&self.registry.targets).retain(|t| t.id != self.shared.id);
        if let Some((_, out)) = &self.session.get_mut().client {
            out(Out::Close);
        }
    }
}

impl Target {
    /// Where to connect
    pub fn address(&self) -> String {
        format!("ws://127.0.0.1:{}/{}", self.0.registry.port, self.0.shared.id)
    }
    /// Debugs from within the process, in place of any other client. `receive` gets the answers
    /// and events as JSON, and None when another client takes over or the target is gone.
    pub fn connect(&self, receive: impl Fn(Option<String>) + Send + Sync + 'static) -> Connection {
        let client = Connection { id: self.0.registry.next_client(), target: self.0.shared.clone() };
        let out = move |o| match o {
            Out::Text(t) => receive(Some(t)),
            Out::Close => receive(None),
            Out::Pong(_) => {}
        };
        client.target.push(In::Connect(client.id, Arc::new(out)));
        client
    }
    /// Shown in lists of targets
    pub fn describe(&self, title: &str, url: &str) {
        *lock(&self.0.shared.about) = (title.into(), url.into());
    }
    /// Debugs `ctx` from now on, in place of the context before it, or as well if it is the one
    /// of a frame. Scripts compiled earlier cannot be debugged.
    pub fn attach(&self, ctx: &mut Context) {
        let page = self.0.agent.borrow().upgrade().map(Client);
        let frame = page.as_ref().and_then(|p| Domains::of(ctx)?.frame(p));
        if let (Some(p), Some(f)) = (page, frame) {
            return p.0.join(ctx, f);
        }
        Agent::start(ctx, &self.0);
        *lock(&self.0.shared.wake) = Some(EventLoop::of(ctx).handle());
        // For what arrived when there was nobody to wake.
        EventLoop::of(ctx).handle().post(agent::handle_messages);
    }
    /// Waits until a client has set everything up and says to go on, then stops at the first
    /// statement.
    pub fn wait_for_client(&self, ctx: &mut Context) {
        if let Some(a) = agent::agent(ctx) {
            a.wait_for_client(ctx);
        }
    }
}
