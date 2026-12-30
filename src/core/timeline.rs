//! Mixes several live sources onto the recording clock. Each source appends contiguously; when it goes quiet
//! (Windows sends nothing while no sound plays) or drifts, it is placed again at the time its data arrived.

use super::SAMPLE_RATE;
use std::sync::Mutex;

const CAPACITY: i64 = (SAMPLE_RATE * 20) as i64;
const TOLERANCE: i64 = (SAMPLE_RATE * 80 / 1000) as i64;

#[derive(Default)]
pub struct Source {
    next: Option<i64>,
}

struct State {
    ring: Vec<[f32; 2]>,
    read: i64,
}

pub struct Timeline(Mutex<State>);

impl Default for Timeline {
    fn default() -> Self {
        Self(Mutex::new(State { ring: vec![[0.0; 2]; CAPACITY as usize], read: 0 }))
    }
}

impl Timeline {
    /// Adds sound whose last sample was heard at `end`, in samples on the recording clock. Returns its loudest value.
    pub fn add(&self, source: &mut Source, end: i64, stereo: &[[f32; 2]]) -> f32 {
        let mut s = self.0.lock().unwrap();
        let start = end - stereo.len() as i64;
        let mut at = match source.next {
            Some(next) if (start - next).abs() <= TOLERANCE => next,
            // A source running ahead of the clock is trimmed instead of being pushed ever later.
            Some(next) => start.max(next),
            None => start,
        };
        let peak = stereo.iter().flatten().fold(0.0f32, |p, v| p.max(v.abs()));
        for v in stereo {
            if at >= s.read + CAPACITY || at > end + TOLERANCE {
                break;
            }
            if at >= s.read {
                let slot = &mut s.ring[(at % CAPACITY) as usize];
                slot[0] += v[0];
                slot[1] += v[1];
            }
            at += 1;
        }
        source.next = Some(at);
        peak
    }

    /// Takes the next samples, silence included.
    pub fn read(&self, out: &mut [[f32; 2]]) {
        let mut s = self.0.lock().unwrap();
        for v in out {
            let k = (s.read % CAPACITY) as usize;
            let got = std::mem::take(&mut s.ring[k]);
            *v = got.map(|x| x.clamp(-1.0, 1.0));
            s.read += 1;
        }
    }
}
