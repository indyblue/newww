//! Changing the sample rate, with a windowed sinc filter.

use crate::Frame;

/// Input frames that make one output frame.
const TAPS: usize = 32;
/// Places between two input frames for which the filter is known. Between those it is blended.
const PHASES: usize = 256;

pub struct Resampler {
    /// Input frames per output frame.
    ratio: f64,
    filter: Vec<[f32; TAPS]>,
    /// Input that is still needed.
    pub input: Vec<Frame>,
    /// Where the next output frame is, counted from the middle of the first `TAPS` frames.
    at: f64,
}

impl Resampler {
    pub fn new(ratio: f64) -> Resampler {
        // Going down, what the lower rate cannot carry has to go.
        let cut = (1.0 / ratio).min(1.0);
        let filter = (0..=PHASES).map(|p| {
            std::array::from_fn(|t| {
                let x = t as f64 - (TAPS / 2 - 1) as f64 - p as f64 / PHASES as f64;
                let angle = std::f64::consts::PI * x;
                let sinc = if x == 0.0 { cut } else { (angle * cut).sin() / angle };
                let window = 0.5 + 0.5 * (angle / (TAPS / 2) as f64).cos();
                (sinc * window) as f32
            })
        });
        Resampler { ratio, filter: filter.collect(), input: vec![[0.0; 2]; TAPS / 2 - 1], at: 0.0 }
    }
    /// Forgets the sound so far.
    pub fn clear(&mut self) {
        self.input = vec![[0.0; 2]; TAPS / 2 - 1];
        self.at = 0.0;
    }
    /// The next frame, or `None` if it needs more input.
    pub fn next(&mut self) -> Option<Frame> {
        let first = self.at as usize;
        let from = self.input.get(first..first + TAPS)?;
        let phase = self.at.fract() * PHASES as f64;
        let (a, b, blend) = (&self.filter[phase as usize], &self.filter[phase as usize + 1], phase.fract() as f32);
        let mut out = [0.0; 2];
        for ((f, a), b) in from.iter().zip(a).zip(b) {
            let k = a + (b - a) * blend;
            out[0] += f[0] * k;
            out[1] += f[1] * k;
        }
        self.at += self.ratio;
        if self.at >= 1024.0 {
            self.input.drain(..self.at as usize);
            self.at = self.at.fract();
        }
        Some(out)
    }
    /// A whole channel at once.
    pub fn convert(from: &[f32], rate: u32, to: u32) -> Vec<f32> {
        let mut r = Resampler::new(rate as f64 / to as f64);
        r.input.extend(from.iter().map(|&s| [s, 0.0]));
        r.input.extend([[0.0; 2]; TAPS / 2 + 1]);
        let length = (from.len() as f64 * to as f64 / rate as f64).round() as usize;
        std::iter::from_fn(|| r.next()).map(|f| f[0]).take(length).collect()
    }
}
