//! Brings any device's sample rate to the one recordings use, a few milliseconds of sound at a time.

use super::SAMPLE_RATE;
use std::f64::consts::PI;

const HALF: usize = 16;
const PHASES: usize = 512;

pub struct Resampler {
    /// Input frames per output frame; None when the rates already match.
    step: Option<f64>,
    table: Vec<[f32; HALF * 2]>,
    input: Vec<[f32; 2]>,
    at: f64,
}

impl Resampler {
    pub fn new(rate: usize) -> Self {
        if rate == SAMPLE_RATE {
            return Self { step: None, table: Vec::new(), input: Vec::new(), at: 0.0 };
        }
        let step = rate as f64 / SAMPLE_RATE as f64;
        let cut = (1.0 / step).min(1.0) * 0.95; // keeps out what the new rate can't hold
        let table = (0..=PHASES)
            .map(|p| {
                let shift = p as f64 / PHASES as f64;
                let raw: [f64; HALF * 2] = std::array::from_fn(|i| {
                    let x = i as f64 - (HALF as f64 - 1.0) - shift;
                    let sinc = if x.abs() < 1e-9 { cut } else { (PI * x * cut).sin() / (PI * x) };
                    let w = (x / HALF as f64).clamp(-1.0, 1.0);
                    sinc * (0.42 + 0.5 * (PI * w).cos() + 0.08 * (2.0 * PI * w).cos())
                });
                let sum: f64 = raw.iter().sum();
                raw.map(|v| (v / sum) as f32)
            })
            .collect();
        Self { step: Some(step), table, input: vec![[0.0; 2]; HALF - 1], at: 0.0 }
    }

    pub fn push(&mut self, frames: &[[f32; 2]], out: &mut Vec<[f32; 2]>) {
        let Some(step) = self.step else {
            out.extend(frames);
            return;
        };
        self.input.extend(frames);
        loop {
            let first = self.at as usize;
            let Some(window) = self.input.get(first..first + HALF * 2) else { break };
            let phase = (self.at.fract() * PHASES as f64).round() as usize;
            let mut sum = [0.0f32; 2];
            for (v, k) in window.iter().zip(&self.table[phase]) {
                sum[0] += v[0] * k;
                sum[1] += v[1] * k;
            }
            out.push(sum);
            self.at += step;
        }
        let used = (self.at as usize).min(self.input.len());
        self.input.drain(..used);
        self.at -= used as f64;
    }
}
