//! Real-time vocal attenuation (Karaoke / Sing mode).
//!
//! Attenuates center-panned lead vocals in the 200 Hz – 4,500 Hz vocal formant
//! band while preserving stereo separation, wide instruments, and centered bass.

use std::f64::consts::PI;

/// Zero-allocation 2nd-order Direct Form II Transposed biquad filter.
#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    d1: f64,
    d2: f64,
}

impl Biquad {
    /// Design a bandpass filter with peak gain Q (Audio EQ Cookbook).
    fn bandpass(center_hz: f64, q: f64, sample_rate: f64) -> Self {
        let w0 = 2.0 * PI * center_hz / sample_rate;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: alpha / a0,
            b1: 0.0,
            b2: -alpha / a0,
            a1: (-2.0 * cos) / a0,
            a2: (1.0 - alpha) / a0,
            d1: 0.0,
            d2: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.d1;
        self.d1 = self.b1 * x - self.a1 * y + self.d2;
        self.d2 = self.b2 * x - self.a2 * y;
        y
    }

    #[allow(dead_code)]
    fn reset(&mut self) {
        self.d1 = 0.0;
        self.d2 = 0.0;
    }
}

pub struct VocalFilter {
    filter: Biquad,
}

impl VocalFilter {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            filter: Biquad::bandpass(1000.0, 0.6, (sample_rate as f64).max(8000.0)),
        }
    }

    /// Attenuates center vocals on stereo (L, R) samples.
    #[inline]
    pub fn process(&mut self, left: f32, right: f32) -> (f32, f32) {
        let l = left as f64;
        let r = right as f64;
        let mid = 0.5 * (l + r);
        let mid_vocal = self.filter.process(mid);

        // Attenuation factor: 85% cancellation of mid-frequency vocal formants,
        // clamped safely within audio headroom bounds.
        let out_l = (l - 0.85 * mid_vocal).clamp(-1.0, 1.0);
        let out_r = (r - 0.85 * mid_vocal).clamp(-1.0, 1.0);
        (out_l as f32, out_r as f32)
    }

    #[allow(dead_code)]
    pub fn reset(&mut self) {
        self.filter.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn center_vocal_attenuation() {
        let mut vf = VocalFilter::new(48000);
        // Feed center signal at 1 kHz
        let mut total_in = 0.0;
        let mut total_out = 0.0;
        for i in 0..4800 {
            let t = i as f64 / 48000.0;
            let sample = (2.0 * PI * 1000.0 * t).sin() as f32;
            let (l, _r) = vf.process(sample, sample);
            if i > 2400 {
                total_in += sample.abs();
                total_out += l.abs();
            }
        }
        // At 1 kHz center, output amplitude must be attenuated compared to input
        assert!(total_out < total_in * 0.7);
    }
}
