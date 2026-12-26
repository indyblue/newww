//! What an analyser shows: how loud each frequency is.

use std::f32::consts::{PI, TAU};

/// The strength of each frequency, smoothed over time.
#[derive(Default)]
pub struct Spectrum(Vec<f32>);

impl Spectrum {
    /// Takes the latest samples, a power of two of them, and returns half as many values in dB.
    pub fn update(&mut self, samples: &[f32], smoothing: f32) -> Vec<f32> {
        let n = samples.len();
        // Blackman's window.
        let window = |i: usize| 0.42 - 0.5 * (TAU * i as f32 / n as f32).cos() + 0.08 * (2.0 * TAU * i as f32 / n as f32).cos();
        let mut values: Vec<[f32; 2]> = samples.iter().enumerate().map(|(i, s)| [s * window(i), 0.0]).collect();
        fourier(&mut values);
        self.0.resize(n / 2, 0.0);
        for (old, [re, im]) in self.0.iter_mut().zip(values) {
            *old = *old * smoothing + re.hypot(im) / n as f32 * (1.0 - smoothing);
        }
        self.0.iter().map(|v| 20.0 * v.log10()).collect()
    }
}

/// The fast Fourier transform, in place.
fn fourier(v: &mut [[f32; 2]]) {
    let n = v.len();
    if n < 2 {
        return;
    }
    let bits = n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if i < j {
            v.swap(i, j);
        }
    }
    let mut half = 1;
    while half < n {
        let turns: Vec<(f32, f32)> = (0..half).map(|k| (-PI * k as f32 / half as f32).sin_cos()).collect();
        for part in v.chunks_exact_mut(2 * half) {
            let (low, high) = part.split_at_mut(half);
            for ((a, b), (sin, cos)) in low.iter_mut().zip(high).zip(&turns) {
                let turned = [b[0] * cos - b[1] * sin, b[0] * sin + b[1] * cos];
                *b = [a[0] - turned[0], a[1] - turned[1]];
                *a = [a[0] + turned[0], a[1] + turned[1]];
            }
        }
        half *= 2;
    }
}
