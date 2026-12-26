//! Playing a file, as `<audio>` does.

use crate::decode::Stream;
use crate::mixer::Voice;
use crate::resample::Resampler;
use crate::stretch::Stretch;
use crate::{Frame, RATE};

pub struct Player {
    stream: Stream,
    playing: bool,
    /// In seconds.
    position: f64,
    speed: f64,
    keep_pitch: bool,
    pub volume: f32,
    pub looping: bool,
    /// Heard through a graph instead of directly.
    pub routed: bool,
    resampler: Resampler,
    stretch: Stretch,
    /// Ready to play.
    ready: Vec<Frame>,
    exhausted: bool,
    on_end: Box<dyn Fn() + Send>,
}

impl Player {
    /// `on_end` is called on the thread of the mixer when the end is reached.
    pub fn new(stream: Stream, on_end: impl Fn() + Send + 'static) -> Player {
        Player {
            resampler: Resampler::new(stream.rate as f64 / RATE as f64),
            stream,
            playing: false,
            position: 0.0,
            speed: 1.0,
            keep_pitch: true,
            volume: 1.0,
            looping: false,
            routed: false,
            stretch: Stretch::new(),
            ready: Vec::new(),
            exhausted: false,
            on_end: Box::new(on_end),
        }
    }
    pub fn duration(&self) -> f64 {
        self.stream.duration
    }
    pub fn position(&self) -> f64 {
        self.position
    }
    pub fn is_playing(&self) -> bool {
        self.playing
    }
    /// Goes on playing. At the end, that starts over only after a [`Player::seek`].
    pub fn play(&mut self) {
        self.playing = true;
    }
    pub fn pause(&mut self) {
        self.playing = false;
    }
    pub fn seek(&mut self, seconds: f64) {
        self.position = seconds.clamp(0.0, self.duration());
        self.stream.seek(self.position);
        self.exhausted = self.position >= self.duration();
        self.forget();
    }
    pub fn set_speed(&mut self, speed: f64, keep_pitch: bool) {
        if (self.speed, self.keep_pitch) != (speed, keep_pitch) {
            (self.speed, self.keep_pitch) = (speed, keep_pitch);
            let tape = if keep_pitch { 1.0 } else { speed };
            self.resampler = Resampler::new(self.stream.rate as f64 / RATE as f64 * tape);
            self.seek(self.position);
        }
    }
    fn forget(&mut self) {
        self.ready.clear();
        self.resampler.clear();
        self.stretch.clear();
    }
    /// Prepares more sound. False at the end of the file.
    fn fill(&mut self) -> bool {
        let stretching = self.keep_pitch && self.speed != 1.0;
        if stretching && self.stretch.next(self.speed, &mut self.ready) {
            return true;
        }
        let to = if stretching { &mut self.stretch.input } else { &mut self.ready };
        let before = to.len();
        to.extend(std::iter::from_fn(|| self.resampler.next()));
        if to.len() > before || self.stream.read(&mut self.resampler.input) {
            return true;
        }
        if self.looping {
            self.stream.seek(0.0);
            return self.stream.read(&mut self.resampler.input);
        }
        // Silence pushes out what the filters still hold.
        if !std::mem::replace(&mut self.exhausted, true) {
            self.resampler.input.extend([[0.0; 2]; 2048]);
            return true;
        }
        false
    }
    /// Adds the next frames.
    pub fn render(&mut self, out: &mut [Frame]) {
        while self.ready.len() < out.len() && self.fill() {}
        let n = self.ready.len().min(out.len());
        for (o, f) in out.iter_mut().zip(self.ready.drain(..n)) {
            o[0] += f[0] * self.volume;
            o[1] += f[1] * self.volume;
        }
        self.position += out.len() as f64 / RATE as f64 * self.speed;
        if self.position < self.duration() && n == out.len() {
            return;
        }
        if self.looping && self.duration() > 0.0 {
            self.position %= self.duration();
            return;
        }
        self.position = self.duration();
        self.playing = false;
        (self.on_end)();
    }
}

impl Voice for Player {
    fn active(&self) -> bool {
        self.playing && !self.routed
    }
    fn mix(&mut self, out: &mut [Frame]) {
        self.render(out);
    }
}
