//! Lightweight microphone DSP: rumble-removing high-pass filter plus a soft noise gate.
//! Operates on interleaved stereo f32 samples at 48 kHz.

pub struct MicFilter {
    sample_rate: f32,
    // One-pole high-pass per channel
    hp_prev_in: [f32; 2],
    hp_prev_out: [f32; 2],
    hp_alpha: f32,
    // Gate envelope follower
    env: f32,
    gate_open: f32,
    threshold: f32,
    attack: f32,
    release: f32,
    gate_step: f32,
    // Compressor / limiter state
    comp_env: f32,
    comp_gain: f32,
    comp_attack: f32,
    comp_release: f32,
    comp_threshold: f32,
    comp_ratio: f32,
}

impl MicFilter {
    pub fn new(sample_rate: f32) -> Self {
        // ~80 Hz high-pass: alpha = R / (R + 1) with R = 1 / (2*pi*fc*dt)
        let rc = 1.0 / (2.0 * std::f32::consts::PI * 80.0);
        let dt = 1.0 / sample_rate;
        let alpha = rc / (rc + dt);
        // Gate threshold around -45 dBFS on the envelope; opens quickly, closes slowly.
        let threshold = 10f32.powf(-45.0 / 20.0);
        let attack = 1.0 - (-1.0 / (sample_rate * 0.005)).exp();
        let release = 1.0 - (-1.0 / (sample_rate * 0.120)).exp();
        Self {
            sample_rate,
            hp_prev_in: [0.0; 2],
            hp_prev_out: [0.0; 2],
            hp_alpha: alpha,
            env: 0.0,
            gate_open: 0.0,
            threshold,
            attack,
            release,
            gate_step: 1.0 - (-1.0 / (sample_rate * 0.004)).exp(),
            comp_env: 0.0,
            comp_gain: 1.0,
            comp_attack: 1.0 - (-1.0 / (sample_rate * 0.002)).exp(),
            comp_release: 1.0 - (-1.0 / (sample_rate * 0.080)).exp(),
            comp_threshold: 0.6,
            comp_ratio: 4.0,
        }
    }

    /// Processes interleaved stereo samples in place.
    pub fn process(&mut self, stereo: &mut [f32]) {
        let _ = self.sample_rate;
        for frame in stereo.chunks_exact_mut(2) {
            let mut peak = 0.0f32;
            for ch in 0..2 {
                let x = frame[ch];
                // High-pass (removes DC and low rumble)
                let y = self.hp_alpha * (self.hp_prev_out[ch] + x - self.hp_prev_in[ch]);
                self.hp_prev_in[ch] = x;
                self.hp_prev_out[ch] = y;
                peak = peak.max(y.abs());
                frame[ch] = y;
            }
            // Envelope follower
            let coeff = if peak > self.env { 0.35 } else { 0.01 };
            self.env += (peak - self.env) * coeff;
            let target = if self.env >= self.threshold { 1.0 } else { 0.0 };
            if target > self.gate_open {
                self.gate_open += (target - self.gate_open) * self.attack;
            } else {
                self.gate_open += (target - self.gate_open) * self.release;
            }
            let _ = self.gate_step;
            let gain = self.gate_open.max(0.0).min(1.0);
            for ch in 0..2 {
                frame[ch] *= gain;
            }
            // Peak compressor / limiter (4:1 above ~-4.4 dBFS) to stop clipping on loud speech.
            let level = frame[0].abs().max(frame[1].abs());
            self.comp_env +=
                (level - self.comp_env) * if level > self.comp_env { 0.3 } else { 0.02 };
            let target = if self.comp_env > self.comp_threshold {
                (self.comp_threshold + (self.comp_env - self.comp_threshold) / self.comp_ratio)
                    / self.comp_env
            } else {
                1.0
            };
            let c = if target < self.comp_gain {
                self.comp_attack
            } else {
                self.comp_release
            };
            self.comp_gain += (target - self.comp_gain) * c;
            frame[0] *= self.comp_gain;
            frame[1] *= self.comp_gain;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(buf: &[f32]) -> f32 {
        let n = buf.len().max(1) as f32;
        (buf.iter().map(|s| s * s).sum::<f32>() / n).sqrt()
    }

    #[test]
    fn removes_dc_offset() {
        let mut f = MicFilter::new(48_000.0);
        let mut buf = vec![0.2f32; 4800 * 2];
        f.process(&mut buf);
        let tail = &buf[buf.len() - 2000..];
        assert!(
            rms(tail) < 0.02,
            "DC should be filtered out, rms={}",
            rms(tail)
        );
    }

    #[test]
    fn gate_closes_on_quiet_noise_and_opens_on_speech() {
        let mut f = MicFilter::new(48_000.0);
        // Very quiet noise below -45 dBFS should be gated almost to zero.
        let mut quiet = vec![0.002f32; 48_000 * 2];
        f.process(&mut quiet);
        let tail = &quiet[quiet.len() - 20_000..];
        assert!(rms(tail) < 0.0005, "quiet noise rms {}", rms(tail));

        // Loud 1 kHz tone should pass through.
        let mut loud: Vec<f32> = (0..48_000)
            .flat_map(|i| {
                let s = (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 48_000.0).sin() * 0.5;
                [s, s]
            })
            .collect();
        f.process(&mut loud);
        let tail = &loud[loud.len() - 20_000..];
        assert!(rms(tail) > 0.25, "loud tone rms {}", rms(tail));
    }

    #[test]
    fn compressor_limits_loud_peaks() {
        let mut f = MicFilter::new(48_000.0);
        let mut loud: Vec<f32> = (0..24_000)
            .flat_map(|i| {
                let s = (2.0 * std::f32::consts::PI * 400.0 * i as f32 / 48_000.0).sin() * 0.98;
                [s, s]
            })
            .collect();
        f.process(&mut loud);
        let tail = &loud[loud.len() - 12_000..];
        let peak = tail.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak < 0.85, "peak should be compressed, got {peak}");
        assert!(peak > 0.55, "signal should not be crushed, got {peak}");
    }

    #[test]
    fn passes_silence_cleanly() {
        let mut f = MicFilter::new(48_000.0);
        let mut sil = vec![0.0f32; 2048];
        f.process(&mut sil);
        assert!(sil.iter().all(|&s| s == 0.0));
    }
}
