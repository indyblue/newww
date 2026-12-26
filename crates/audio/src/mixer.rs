//! The thread that plays what is active.

use crate::sink::Sink;
use crate::{Frame, RATE};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

/// Something that makes sound.
pub trait Voice: Send {
    /// Whether it wants to be heard. Otherwise its time stands still.
    fn active(&self) -> bool;
    /// Adds its next frames.
    fn mix(&mut self, out: &mut [Frame]);
}

/// 10 ms at a time.
const BLOCK: usize = RATE as usize / 100;
/// The output stays open for a while, as sounds often come in a row.
const LINGER: Duration = Duration::from_secs(2);

#[derive(Default)]
struct State {
    voices: Vec<Weak<Mutex<dyn Voice>>>,
    closed: bool,
}
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}
impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Finds out where sound goes. It is asked on the thread, whenever there is something to play after
/// a time of silence.
pub type Open = Box<dyn Fn() -> Box<dyn Sink> + Send>;

pub struct Mixer(Arc<Shared>);

impl Mixer {
    pub fn new(open: Open) -> std::io::Result<Mixer> {
        let shared = Arc::new(Shared::default());
        let own = shared.clone();
        std::thread::Builder::new().name("audio".into()).spawn(move || run(&own, &open))?;
        Ok(Mixer(shared))
    }
    /// It is played as long as the handle exists.
    pub fn add<V: Voice + 'static>(&self, voice: V) -> Handle<V> {
        let voice = Arc::new(Mutex::new(voice));
        let any: Arc<Mutex<dyn Voice>> = voice.clone();
        self.0.lock().voices.push(Arc::downgrade(&any));
        Handle { voice, shared: self.0.clone() }
    }
    /// Falls silent for good.
    pub fn close(&self) {
        self.0.lock().closed = true;
        self.0.changed.notify_one();
    }
}
impl Drop for Mixer {
    fn drop(&mut self) {
        self.close();
    }
}

/// A voice in a mixer.
pub struct Handle<V> {
    voice: Arc<Mutex<V>>,
    shared: Arc<Shared>,
}
impl<V: Voice> Handle<V> {
    /// The voice for something else that plays it.
    pub fn voice(&self) -> Arc<Mutex<V>> {
        self.voice.clone()
    }
    /// Looks at the voice or changes it, between two blocks of sound.
    pub fn with<R>(&self, f: impl FnOnce(&mut V) -> R) -> R {
        let r = f(&mut lock(&self.voice));
        // Taken so that the thread is not just between looking and waiting.
        drop(self.shared.lock());
        self.shared.changed.notify_one();
        r
    }
}
fn lock<V: ?Sized>(v: &Mutex<V>) -> MutexGuard<'_, V> {
    v.lock().unwrap_or_else(PoisonError::into_inner)
}

fn run(shared: &Shared, open: &Open) {
    let mut sink: Option<Box<dyn Sink>> = None;
    let mut out = [[0.0; 2]; BLOCK];
    loop {
        let active = {
            let mut state = shared.lock();
            loop {
                if state.closed {
                    return;
                }
                state.voices.retain(|v| v.strong_count() > 0);
                let active: Vec<_> = state.voices.iter().filter_map(Weak::upgrade).filter(|v| lock(v).active()).collect();
                if !active.is_empty() {
                    break active;
                }
                state = if sink.is_some() {
                    let (state, wait) = shared.changed.wait_timeout(state, LINGER).unwrap_or_else(PoisonError::into_inner);
                    if wait.timed_out() {
                        sink = None;
                    }
                    state
                } else {
                    shared.changed.wait(state).unwrap_or_else(PoisonError::into_inner)
                };
            }
        };
        out.fill([0.0; 2]);
        for v in active {
            lock(&v).mix(&mut out);
        }
        out.as_flattened_mut().iter_mut().for_each(|s| *s = s.clamp(-1.0, 1.0));
        if sink.get_or_insert_with(open).write(&out).is_err() {
            // The server is gone: go on without sound until the next time.
            sink = Some(Box::new(crate::sink::Silent::default()));
        }
    }
}
