//! Where sound goes.

use crate::{Frame, Pulse, RATE};
use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

pub trait Sink {
    /// Takes frames, and waits as long as the sound before them needs. That gives the pace.
    fn write(&mut self, frames: &[Frame]) -> io::Result<()>;
}

/// The sound server, or silence if there is none.
pub fn device() -> Box<dyn Sink> {
    match Pulse::connect("newww") {
        Ok(p) => Box::new(p),
        Err(_) => Box::new(Silent::default()),
    }
}

/// Nothing is heard, but time passes.
#[derive(Default)]
pub struct Silent {
    /// When everything so far would have been played.
    until: Option<Instant>,
}
impl Sink for Silent {
    fn write(&mut self, frames: &[Frame]) -> io::Result<()> {
        let now = Instant::now();
        let until = self.until.map_or(now, |u| u.max(now));
        std::thread::sleep(until - now);
        self.until = Some(until + Duration::from_secs_f64(frames.len() as f64 / RATE as f64));
        Ok(())
    }
}

/// Keeps what is played, for tests.
#[derive(Clone, Default)]
pub struct Recorder(pub Arc<Mutex<Vec<Frame>>>);
impl Recorder {
    pub fn frames(&self) -> Vec<Frame> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
    pub fn sink(&self) -> Box<dyn Sink> {
        Box::new(Recording { all: self.clone(), clock: Silent::default() })
    }
}
struct Recording {
    all: Recorder,
    clock: Silent,
}
impl Sink for Recording {
    fn write(&mut self, frames: &[Frame]) -> io::Result<()> {
        self.all.0.lock().unwrap_or_else(PoisonError::into_inner).extend(frames);
        self.clock.write(frames)
    }
}
