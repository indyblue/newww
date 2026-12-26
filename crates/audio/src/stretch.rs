//! Changing the speed of sound without its pitch: pieces are laid over each other at other
//! distances, each moved a little to where it goes on from the last one best (WSOLA).

use crate::Frame;

/// Frames that go out at a time, and how far pieces reach over the next one.
const HOP: usize = 512;
/// How far a piece may move, and in which steps places are compared.
const REACH: usize = 384;
const STEP: usize = 4;

pub struct Stretch {
    pub input: Vec<Frame>,
    /// Where the next piece would be without moving.
    at: f64,
    /// What follows the last piece in the input: the next one fades in over it.
    tail: Vec<Frame>,
}

impl Stretch {
    pub fn new() -> Stretch {
        Stretch { input: Vec::new(), at: 0.0, tail: Vec::new() }
    }
    pub fn clear(&mut self) {
        *self = Stretch::new();
    }
    /// Appends the next piece, or false if that needs more input.
    pub fn next(&mut self, speed: f64, out: &mut Vec<Frame>) -> bool {
        let middle = self.at as usize;
        if self.input.len() < middle + REACH + 2 * HOP {
            return false;
        }
        let from = if self.tail.is_empty() { middle } else { self.best(middle) };
        let piece = &self.input[from..from + 2 * HOP];
        for (i, f) in piece[..HOP].iter().enumerate() {
            let new = i as f32 / HOP as f32;
            let old = self.tail.get(i).unwrap_or(f);
            out.push([old[0] + (f[0] - old[0]) * new, old[1] + (f[1] - old[1]) * new]);
        }
        self.tail = piece[HOP..].to_vec();
        self.at += HOP as f64 * speed;
        // The next piece may start up to `REACH` earlier.
        let done = (self.at as usize).saturating_sub(REACH).min(self.input.len());
        self.input.drain(..done);
        self.at -= done as f64;
        true
    }
    /// The start of the piece near `middle` that is most like the tail.
    fn best(&self, middle: usize) -> usize {
        let mono = |f: &Frame| f[0] + f[1];
        let likeness = |start: usize| {
            let (mut both, mut own) = (0.0, 1e-9);
            for (a, b) in self.tail.iter().zip(&self.input[start..]).step_by(STEP) {
                both += mono(a) * mono(b);
                own += mono(b) * mono(b);
            }
            both / f32::sqrt(own)
        };
        let places = (middle.saturating_sub(REACH)..=middle + REACH).step_by(STEP);
        places.map(|p| (p, likeness(p))).max_by(|a, b| a.1.total_cmp(&b.1)).map_or(middle, |p| p.0)
    }
}
