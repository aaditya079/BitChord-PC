//! Bauer Stereophonic-to-Binaural (BS2B) headphone crossfeed DSP.
//!
//! Blends a 700 Hz low-passed, slightly attenuated opposite-channel signal into
//! each ear while applying mild high-shelf compensation on the direct path so
//! hard-panned stereo mixes sound natural on headphones and IEMs without fatigue.

/// Per-stream BS2B crossfeed processor (stereo, zero allocations).
pub struct Crossfeed {
    channels: u16,
    a0_lo: f32,
    b1_lo: f32,
    a0_hi: f32,
    a1_hi: f32,
    b1_hi: f32,
    lo_l: f32,
    lo_r: f32,
    hi_l: f32,
    hi_r: f32,
    prev_in_l: f32,
    prev_in_r: f32,
    left_sample: Option<f32>,
}

impl Crossfeed {
    /// Standard BS2B "Chu Moy / Jan Meier" musical profile: 700 Hz cutoff, 4.5 dB feed.
    pub fn new(sample_rate: u32, channels: u16) -> Self {
        let fs = sample_rate.max(8_000) as f32;
        let fcut = 700.0f32;
        // 4.5 dB feed level -> linear ratio ~0.596
        let feed_db = 4.5f32;
        let g = 10.0f32.powf(-feed_db / 20.0);
        let x = (-std::f32::consts::TAU * fcut / fs).exp();

        // Low-pass filter for crossfeed path: y[n] = a0_lo * x[n] + b1_lo * y[n-1]
        let b1_lo = x;
        let a0_lo = (1.0 - x) * g;

        // High-shelf boost on direct path to preserve tonal balance at low frequencies
        let g_hi = 1.0 / (1.0 + g);
        let a0_hi = 1.0 - g_hi * (1.0 - x);
        let a1_hi = -x;
        let b1_hi = x;

        Self {
            channels,
            a0_lo,
            b1_lo,
            a0_hi,
            a1_hi,
            b1_hi,
            lo_l: 0.0,
            lo_r: 0.0,
            hi_l: 0.0,
            hi_r: 0.0,
            prev_in_l: 0.0,
            prev_in_r: 0.0,
            left_sample: None,
        }
    }

    pub fn reset(&mut self) {
        self.lo_l = 0.0;
        self.lo_r = 0.0;
        self.hi_l = 0.0;
        self.hi_r = 0.0;
        self.prev_in_l = 0.0;
        self.prev_in_r = 0.0;
        self.left_sample = None;
    }

    /// Processes interleaved samples one at a time. Only active for 2-channel audio.
    /// When `enabled` is false, resets state on first bypass and passes through untouched.
    #[inline]
    pub fn process(&mut self, sample: f32, enabled: bool) -> f32 {
        if self.channels != 2 || !enabled {
            self.left_sample = None;
            return sample;
        }
        let s = if sample.is_finite() { sample } else { 0.0 };
        match self.left_sample.take() {
            None => {
                // Buffer left sample until right sample arrives so we process the stereo pair together.
                self.left_sample = Some(s);
                // Return previous delayed/processed? Wait: interleaved iterator expects 1 output per 1 input!
                // Process using previous right sample's crossfeed state for zero-latency sample-by-sample output.
                let direct_l = self.a0_hi * s + self.a1_hi * self.prev_in_l + self.b1_hi * self.hi_l;
                self.hi_l = direct_l;
                self.prev_in_l = s;
                self.lo_l = self.a0_lo * s + self.b1_lo * self.lo_l;
                (direct_l + self.lo_r).clamp(-1.0, 1.0)
            }
            Some(_l) => {
                let direct_r = self.a0_hi * s + self.a1_hi * self.prev_in_r + self.b1_hi * self.hi_r;
                self.hi_r = direct_r;
                self.prev_in_r = s;
                self.lo_r = self.a0_lo * s + self.b1_lo * self.lo_r;
                (direct_r + self.lo_l).clamp(-1.0, 1.0)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crossfeed_bleeds_left_into_right_and_bypasses_cleanly() {
        let mut cf = Crossfeed::new(48_000, 2);
        // Feed a pure left-channel 200 Hz tone (right = 0)
        let mut right_energy = 0.0f32;
        for i in 0..480 {
            let l = (i as f32 * std::f32::consts::TAU * 200.0 / 48_000.0).sin() * 0.5;
            let _ = cf.process(l, true);
            let r_out = cf.process(0.0, true);
            right_energy += r_out * r_out;
        }
        assert!(right_energy > 0.01, "expected low-frequency crossfeed into right channel");

        cf.reset();
        assert_eq!(cf.process(0.42, false), 0.42);
        assert_eq!(cf.process(-0.15, false), -0.15);
    }
}
