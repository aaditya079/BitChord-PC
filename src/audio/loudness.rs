//! EBU R128 / ITU-R BS.1770-4 K-weighted loudness measurement and ReplayGain parser.
//!
//! Used to normalize Hi-Res addon streams and local files that lack YouTube's
//! `loudnessDb` metadata so volume stays consistent across sources.

#![allow(dead_code)]

/// Parses a ReplayGain gain string (e.g. `"-7.24 dB"`, `"+1.50 dB"`, `"-6.0"`) into dB.
pub fn parse_replaygain_db(raw: &str) -> Option<f32> {
    let trimmed = raw.trim().trim_end_matches(|c: char| c.is_ascii_alphabetic() || c.is_whitespace());
    let db: f32 = trimmed.parse().ok()?;
    (db.is_finite() && (-30.0..=30.0).contains(&db)).then_some(db)
}

/// Converts a target LUFS (e.g. `-14.0` for streaming) and measured LUFS into gain dB,
/// clamped to a safe `-15.0..=12.0` dB range.
pub fn lufs_to_gain_db(measured_lufs: f32, target_lufs: f32) -> Option<f32> {
    if !measured_lufs.is_finite() || measured_lufs < -60.0 || measured_lufs > 0.0 {
        return None;
    }
    Some((target_lufs - measured_lufs).clamp(-15.0, 12.0))
}

/// Computes the sample peak level in dBFS over finite values in `samples`.
/// Returns `None` if `samples` is empty, all non-finite, or silent.
pub fn true_peak_db(samples: &[f32]) -> Option<f32> {
    let peak = samples
        .iter()
        .copied()
        .filter(|s| s.is_finite())
        .map(f32::abs)
        .fold(0.0f32, f32::max);
    (peak > 1e-12).then_some(20.0 * peak.log10())
}

/// Computes a loudness-normalization gain in dB that targets `target_lufs` without
/// allowing `peak_db + gain` to exceed `ceiling_db` (e.g. `-1.0` dBTP).
pub fn normalized_gain_db(
    measured_lufs: f32,
    target_lufs: f32,
    peak_db: f32,
    ceiling_db: f32,
) -> Option<f32> {
    if !target_lufs.is_finite() || !peak_db.is_finite() || !ceiling_db.is_finite() {
        return None;
    }
    let target_gain = lufs_to_gain_db(measured_lufs, target_lufs)?;
    let headroom = ceiling_db - peak_db;
    Some(target_gain.min(headroom))
}

#[derive(Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// ITU-R BS.1770-4 Stage 1 (pre-filter high-shelf) for arbitrary sample rate.
fn stage1_shelf(fs: f64) -> Biquad {
    let db = 3.999843853973347f64;
    let f0 = 1681.974450955533f64;
    let q = 0.7071752369554196f64;
    let k = (std::f64::consts::PI * f0 / fs).tan();
    let vh = 10.0f64.powf(db / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    Biquad {
        b0: (vh + vb * k / q + k * k) / a0,
        b1: 2.0 * (k * k - vh) / a0,
        b2: (vh - vb * k / q + k * k) / a0,
        a1: 2.0 * (k * k - 1.0) / a0,
        a2: (1.0 - k / q + k * k) / a0,
        z1: 0.0,
        z2: 0.0,
    }
}

/// ITU-R BS.1770-4 Stage 2 (RLB high-pass) for arbitrary sample rate.
fn stage2_hp(fs: f64) -> Biquad {
    let f0 = 38.13547087602444f64;
    let q = 0.5003270373238773f64;
    let k = (std::f64::consts::PI * f0 / fs).tan();
    let a0 = 1.0 + k / q + k * k;
    Biquad {
        b0: 1.0 / a0,
        b1: -2.0 / a0,
        b2: 1.0 / a0,
        a1: 2.0 * (k * k - 1.0) / a0,
        a2: (1.0 - k / q + k * k) / a0,
        z1: 0.0,
        z2: 0.0,
    }
}

/// Measures K-weighted integrated loudness (LUFS) of interleaved `samples` (1 or 2 channels)
/// using ITU-R BS.1770-4 K-weighting and `-70 LKFS` absolute gating.
pub fn measure_lufs(samples: &[f32], sample_rate: u32, channels: u16) -> Option<f32> {
    let ch = channels as usize;
    if !(1..=2).contains(&ch) || sample_rate < 8_000 || samples.len() < ch * 64 {
        return None;
    }
    let fs = sample_rate as f64;
    let mut s1 = [stage1_shelf(fs), stage1_shelf(fs)];
    let mut s2 = [stage2_hp(fs), stage2_hp(fs)];

    let block_frames = ((sample_rate as usize) * 4) / 10; // 400 ms BS.1770 block
    let step_frames = (block_frames / 4).max(1); // 100 ms hop
    let frames = samples.len() / ch;
    let mut energies = Vec::with_capacity(frames);

    for f in 0..frames {
        let mut frame_sq = 0.0f64;
        for c in 0..ch {
            let x = samples[f * ch + c] as f64;
            let y = s2[c].process(s1[c].process(if x.is_finite() { x } else { 0.0 }));
            frame_sq += y * y;
        }
        energies.push(frame_sq);
    }

    if energies.len() < block_frames {
        let mean = energies.iter().sum::<f64>() / energies.len() as f64;
        return (mean > 1e-12).then_some((-0.691 + 10.0 * mean.log10()) as f32);
    }

    let mut block_powers = Vec::new();
    let mut start = 0;
    while start + block_frames <= energies.len() {
        let sum: f64 = energies[start..start + block_frames].iter().sum();
        let mean = sum / block_frames as f64;
        let lufs = -0.691 + 10.0 * mean.max(1e-12).log10();
        if lufs > -70.0 {
            block_powers.push(mean);
        }
        start += step_frames;
    }
    if block_powers.is_empty() {
        return None;
    }
    let ungated = block_powers.iter().sum::<f64>() / block_powers.len() as f64;
    let rel_gate = (-0.691 + 10.0 * ungated.log10()) - 10.0;
    let gated: Vec<f64> = block_powers
        .into_iter()
        .filter(|&p| (-0.691 + 10.0 * p.log10()) >= rel_gate)
        .collect();
    if gated.is_empty() {
        return None;
    }
    let final_mean = gated.iter().sum::<f64>() / gated.len() as f64;
    Some((-0.691 + 10.0 * final_mean.max(1e-12).log10()) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_replaygain_strings() {
        assert_eq!(parse_replaygain_db("-7.24 dB"), Some(-7.24));
        assert_eq!(parse_replaygain_db("+2.5 dB"), Some(2.5));
        assert_eq!(parse_replaygain_db("-4.0"), Some(-4.0));
        assert_eq!(parse_replaygain_db("invalid"), None);
    }

    #[test]
    fn measures_sine_wave_lufs() {
        let sr = 48_000;
        let amp = 0.25f32;
        let samples: Vec<f32> = (0..sr)
            .flat_map(|i| {
                let s = (i as f32 * std::f32::consts::TAU * 1000.0 / sr as f32).sin() * amp;
                [s, s]
            })
            .collect();
        let lufs = measure_lufs(&samples, sr as u32, 2).unwrap();
        // Stereo 1 kHz sine at 0.25 amp is ~ -12.0 dBFS + K-weight (~ +0.6 dB) -> ~ -11.5 LUFS
        assert!((-16.0..=-8.0).contains(&lufs), "unexpected LUFS: {lufs}");
    }

    #[test]
    fn computes_true_peak_db_and_handles_edge_cases() {
        assert_eq!(true_peak_db(&[]), None);
        assert_eq!(true_peak_db(&[0.0, -0.0]), None);
        assert_eq!(true_peak_db(&[f32::NAN, f32::INFINITY]), None);
        assert!((true_peak_db(&[0.0, -1.0, 0.25]).unwrap() - 0.0).abs() < 1e-4);
        assert!((true_peak_db(&[0.5, f32::NAN, -0.2]).unwrap() - (-6.0206)).abs() < 0.01);
    }

    #[test]
    fn normalized_gain_respects_ceiling() {
        // Plenty of headroom: uses target LUFS gain (+6 dB).
        assert!((normalized_gain_db(-20.0, -14.0, -10.0, -1.0).unwrap() - 6.0).abs() < 1e-4);
        // Tight headroom: capped at ceiling - peak = -1.0 - (-3.0) = +2.0 dB.
        assert!((normalized_gain_db(-20.0, -14.0, -3.0, -1.0).unwrap() - 2.0).abs() < 1e-4);
        // Peak already above ceiling: pulls gain down to prevent clipping.
        assert!((normalized_gain_db(-14.0, -14.0, 0.5, -1.0).unwrap() - (-1.5)).abs() < 1e-4);
        // Invalid inputs return None.
        assert_eq!(normalized_gain_db(f32::NAN, -14.0, -3.0, -1.0), None);
        assert_eq!(normalized_gain_db(-14.0, -14.0, f32::INFINITY, -1.0), None);
    }
}
