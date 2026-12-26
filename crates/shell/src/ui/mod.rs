//! The UI thread: windows and their pages. It is the process's first thread, as window systems
//! want, and sleeps until the main process first uses the UI.

mod desktop;
mod headless;
mod keys;
mod menu;
mod page;
mod views;
mod window;

pub use keys::{Accelerator, parse_accelerator};

use crate::data::Data;
use crate::main_process::{AppInfo, MainHandle};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

type Respond = Box<dyn FnOnce(Result<Data, String>) + Send>;
/// Where the result of an [`Op`] goes.
pub struct Answer(Option<Respond>);

impl Answer {
    pub fn new(f: impl FnOnce(Result<Data, String>) + Send + 'static) -> Answer {
        Answer(Some(Box::new(f)))
    }
    pub fn send(mut self, r: Result<Data, String>) {
        if let Some(f) = self.0.take() {
            f(r);
        }
    }
}
impl Drop for Answer {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            f(Err("The window was closed".into()));
        }
    }
}

/// A request from the main process to window `id`, or to the UI as a whole with id 0.
pub struct Op {
    pub id: u32,
    pub name: String,
    pub args: Data,
    pub answer: Option<Answer>,
}

/// What wakes the UI thread.
pub enum Event {
    Op(Op),
    /// Some page has work posted from another thread.
    Wake,
    Quit,
}

enum Boot {
    Ui(MainHandle, AppInfo),
    Exit,
}

type Send1 = Arc<dyn Fn(Event) + Send + Sync>;

enum Route {
    /// Events sent before the UI runs.
    Waiting(Vec<Event>),
    Running(Send1),
}

/// Talks to the UI thread from anywhere.
#[derive(Clone)]
pub struct UiHandle {
    boot: Sender<Boot>,
    route: Arc<Mutex<Route>>,
}

/// The receiving end, for [`run`].
pub struct UiThread {
    boot: Receiver<Boot>,
    handle: UiHandle,
}

impl UiHandle {
    fn route(&self) -> MutexGuard<'_, Route> {
        self.route.lock().unwrap_or_else(PoisonError::into_inner)
    }
    pub fn event(&self, e: Event) {
        let send = match &mut *self.route() {
            Route::Waiting(v) => return v.push(e),
            Route::Running(f) => f.clone(),
        };
        send(e);
    }
    pub fn send(&self, op: Op) {
        self.event(Event::Op(op));
    }
    pub fn start(&self, main: MainHandle, info: AppInfo) {
        // Fails only when the process is ending.
        let _ = self.boot.send(Boot::Ui(main, info));
    }
    /// Ends the UI, started or not.
    pub fn quit(&self) {
        let _ = self.boot.send(Boot::Exit);
        self.event(Event::Quit);
    }
    /// Called by a backend once it can receive.
    fn connect(&self, f: impl Fn(Event) + Send + Sync + 'static) {
        let f: Send1 = Arc::new(f);
        let waiting = match std::mem::replace(&mut *self.route(), Route::Running(f.clone())) {
            Route::Waiting(v) => v,
            Route::Running(_) => Vec::new(),
        };
        waiting.into_iter().for_each(|e| f(e));
    }
}

pub fn channel_pair() -> (UiHandle, UiThread) {
    let (tx, rx) = channel();
    let handle = UiHandle { boot: tx, route: Arc::new(Mutex::new(Route::Waiting(Vec::new()))) };
    (handle.clone(), UiThread { boot: rx, handle })
}

impl UiThread {
    /// Runs the UI if the main process asks for one; returns when the program should end.
    pub fn run(self) {
        if let Ok(Boot::Ui(main, info)) = self.boot.recv() {
            let headless = info.headless;
            let ui = window::Windows::new(self.handle.clone(), main, info.packaged, info.inspector);
            if headless {
                headless::run(&self.handle, ui);
            } else if let Err(e) = desktop::run(&self.handle, ui) {
                eprintln!("newww: cannot open windows: {e}\nUse --headless to run without a display.");
                std::process::exit(1);
            }
        }
    }
}
