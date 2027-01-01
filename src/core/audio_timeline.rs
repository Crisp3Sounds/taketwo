use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use super::mkv_writer::SAMPLE_RATE;

const RATE: i64 = SAMPLE_RATE as i64;
const TOLERANCE: i64 = RATE * 80 / 1000;
// Four seconds is plenty to cover the 300 ms audio lead plus scheduling jitter while
// keeping the ring buffer small (about 1.5 MB instead of 7.7 MB).
const CAPACITY: usize = (SAMPLE_RATE as usize) * 4;

/// Represents a single audio input stream feeding into an [`AudioTimeline`].
pub struct AudioSource {
    next: Mutex<i64>,
    peak: AtomicU32,
    gain_bits: AtomicU32,
}

impl Default for AudioSource {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioSource {
    pub fn new() -> Self {
        Self {
            next: Mutex::new(i64::MIN),
            peak: AtomicU32::new(0.0f32.to_bits()),
            gain_bits: AtomicU32::new(1.0f32.to_bits()),
        }
    }

    pub fn set_gain(&self, gain: f32) {
        self.gain_bits
            .store(gain.clamp(0.0, 4.0).to_bits(), Ordering::Relaxed);
    }

    pub fn gain(&self) -> f32 {
        f32::from_bits(self.gain_bits.load(Ordering::Relaxed))
    }

    pub fn peak(&self) -> f32 {
        f32::from_bits(self.peak.load(Ordering::Relaxed))
    }

    /// Reads the latest peak amplitude and resets it to zero.
    pub fn take_peak(&self) -> f32 {
        f32::from_bits(self.peak.swap(0.0f32.to_bits(), Ordering::Relaxed))
    }
}

struct Inner {
    ring: Vec<f32>,
    read: i64,
}

/// Mixes several live sources onto the recording clock.
/// Each source appends contiguously; when it goes quiet (Windows sends nothing while no sound plays)
/// or drifts, it is re-placed at the time its data arrived.
pub struct AudioTimeline {
    gate: Mutex<Inner>,
}

impl Default for AudioTimeline {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioTimeline {
    pub fn new() -> Self {
        Self {
            gate: Mutex::new(Inner {
                ring: vec![0.0f32; CAPACITY * 2],
                read: 0,
            }),
        }
    }

    pub fn position(&self) -> i64 {
        self.gate.lock().unwrap().read
    }

    /// `end`: Clock position, in samples, at which the last of these samples was heard.
    pub fn add(&self, source: &AudioSource, end: i64, stereo: &[f32]) {
        let count = (stereo.len() / 2) as i64;
        let mut peak = 0.0f32;

        let mut inner = self.gate.lock().unwrap();
        let mut src_next = source.next.lock().unwrap();

        let start = end - count;
        if *src_next == i64::MIN || (start - *src_next).abs() > TOLERANCE {
            *src_next = start.max(*src_next);
        }

        // A source running ahead of the clock is trimmed instead of being pushed ever later.
        let mut at = *src_next;
        let read = inner.read;
        let cap = CAPACITY as i64;

        let gain = source.gain();
        for i in 0..(count as usize) {
            let l = stereo[i * 2] * gain;
            let r = stereo[i * 2 + 1] * gain;
            peak = peak.max(l.abs().max(r.abs()));
            if at < read {
                at += 1;
                continue;
            }
            if at >= read + cap || at > end + TOLERANCE {
                break;
            }
            let k = (at.rem_euclid(cap) as usize) * 2;
            inner.ring[k] += l;
            inner.ring[k + 1] += r;
            at += 1;
        }

        *src_next = at;
        source.peak.store(peak.to_bits(), Ordering::Relaxed);
    }

    /// Takes the next samples as interleaved stereo, silence included.
    pub fn read(&self, stereo: &mut [f32]) {
        let mut inner = self.gate.lock().unwrap();
        let cap = CAPACITY as i64;
        let mut i = 0;
        while i + 1 < stereo.len() {
            let k = (inner.read.rem_euclid(cap) as usize) * 2;
            stereo[i] = inner.ring[k].clamp(-1.0, 1.0);
            stereo[i + 1] = inner.ring[k + 1].clamp(-1.0, 1.0);
            inner.ring[k] = 0.0;
            inner.ring[k + 1] = 0.0;
            inner.read += 1;
            i += 2;
        }
    }
}
