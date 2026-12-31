//! Real-time audio spectrum & 3-band perceptual DSP analyzer.
//!
//! Provides two lock-free outputs driven off the audio thread via an `rtrb` ring buffer:
//! - Legacy 16-band biquad filterbank (`SpectrumBank`) for the existing bar visualizer.
//! - 2048-point Hann-windowed 50%-overlap `realfft` analyzer (`BandAnalyzer`) with
//!   dual-timescale dBFS AGC, `-65 dBFS` noise-floor gate, soft-knee `tanh` compression,
//!   and spectral-flux onset detection exposed via [`bands()`].

use std::f32::consts::PI;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};

pub const BANDS: usize = 16;

/// FFT window size for the 3-band perceptual analyzer.
pub const FFT_SIZE: usize = 2048;
/// 50% overlap hop size (1024 frames per analysis update).
pub const FFT_HOP: usize = FFT_SIZE / 2;
/// Noise-floor gate in dBFS; energy at or below this threshold outputs `0.0`.
pub const NOISE_FLOOR_DBFS: f32 = -65.0;
/// Fast AGC attack time constant (seconds).
const AGC_ATTACK_SECS: f32 = 0.050;
/// Slow AGC program-loudness release time constant (seconds, 2–4 s range).
const AGC_RELEASE_SECS: f32 = 3.0;
/// Output smoothing attack time constant (seconds).
const SMOOTH_ATTACK_SECS: f32 = 0.040;
/// Output smoothing decay time constant (seconds).
const SMOOTH_RELEASE_SECS: f32 = 0.180;
/// Pulse onset decay time constant (seconds).
const PULSE_RELEASE_SECS: f32 = 0.140;

/// Perceptual 3-band + onset snapshot normalized to `0.0..=1.0`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bands {
    /// Sub-bass & kick energy (20–160 Hz).
    pub bass: f32,
    /// Vocal & melodic body energy (160–2000 Hz).
    pub mid: f32,
    /// Presence & air energy (2000 Hz–Nyquist).
    pub high: f32,
    /// Positive half-wave rectified spectral flux / onset energy.
    pub pulse: f32,
}

static GLOBAL_BASS: AtomicU32 = AtomicU32::new(0);
static GLOBAL_MID: AtomicU32 = AtomicU32::new(0);
static GLOBAL_HIGH: AtomicU32 = AtomicU32::new(0);
static GLOBAL_PULSE: AtomicU32 = AtomicU32::new(0);
static ACTIVE_SAMPLE_RATE: AtomicU32 = AtomicU32::new(44_100);
static BANDS_TTL: AtomicU8 = AtomicU8::new(0);
static TEST_BEAT_EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
/// Milliseconds since `TEST_BEAT_EPOCH` when the synthetic test beat fired (`0` = none).
static TEST_BEAT_START_MS: AtomicU32 = AtomicU32::new(0);

/// Triggers a synthetic decaying beat pulse (~650 ms) so users can preview
/// edge glow, cover reactivity, and shader response even while paused.
pub fn trigger_test_beat() {
    let epoch = TEST_BEAT_EPOCH.get_or_init(std::time::Instant::now);
    let now_ms = epoch.elapsed().as_millis().max(1) as u32;
    TEST_BEAT_START_MS.store(now_ms, Ordering::Relaxed);
}

#[inline]
fn test_beat_envelope() -> Bands {
    let start_ms = TEST_BEAT_START_MS.load(Ordering::Relaxed);
    if start_ms == 0 {
        return Bands::default();
    }
    let Some(epoch) = TEST_BEAT_EPOCH.get() else {
        return Bands::default();
    };
    let now_ms = epoch.elapsed().as_millis() as u32;
    let dt_s = now_ms.saturating_sub(start_ms) as f32 / 1000.0;
    if dt_s >= 0.75 {
        TEST_BEAT_START_MS.store(0, Ordering::Relaxed);
        return Bands::default();
    }
    let decay = (-dt_s / 0.17).exp();
    Bands {
        bass: decay.clamp(0.0, 1.0),
        mid: (decay * 0.70).clamp(0.0, 1.0),
        high: (decay * 0.45).clamp(0.0, 1.0),
        pulse: ((-dt_s / 0.12).exp()).clamp(0.0, 1.0),
    }
}

/// Returns the latest lock-free 3-band + pulse DSP snapshot (`0.0..=1.0`).
///
/// Calling this refreshes the activity TTL so the audio thread feeds the lock-free
/// `rtrb` tap only while at least one consumer (shader, edge overlay, cover style,
/// or beat-reactive lighting) is polling.
#[inline]
pub fn bands() -> Bands {
    BANDS_TTL.store(25, Ordering::Relaxed);
    let tb = test_beat_envelope();
    Bands {
        bass: f32::from_bits(GLOBAL_BASS.load(Ordering::Relaxed)).max(tb.bass),
        mid: f32::from_bits(GLOBAL_MID.load(Ordering::Relaxed)).max(tb.mid),
        high: f32::from_bits(GLOBAL_HIGH.load(Ordering::Relaxed)).max(tb.high),
        pulse: f32::from_bits(GLOBAL_PULSE.load(Ordering::Relaxed)).max(tb.pulse),
    }
}

/// Returns whether any consumer has polled [`bands()`] recently.
#[inline]
pub fn bands_active() -> bool {
    BANDS_TTL.load(Ordering::Relaxed) > 0
}

/// Decrements the [`bands()`] activity TTL once per audio metering window.
#[inline]
pub fn tick_bands_ttl() {
    let _ = BANDS_TTL.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| (v > 0).then(|| v - 1));
}

/// Records the active PCM stream's sample rate (Hz) atomically for FFT bin mapping.
#[inline]
pub fn set_sample_rate(sample_rate: u32) {
    ACTIVE_SAMPLE_RATE.store(sample_rate.max(8_000), Ordering::Relaxed);
}

/// Returns the currently tracked PCM stream sample rate (Hz).
#[allow(dead_code)]
#[inline]
pub fn sample_rate() -> u32 {
    ACTIVE_SAMPLE_RATE.load(Ordering::Relaxed)
}

/// Stores a normalized [`Bands`] snapshot atomically (values clamped to `0.0..=1.0`).
#[inline]
pub fn store_bands(b: Bands) {
    let clamp = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
    GLOBAL_BASS.store(clamp(b.bass).to_bits(), Ordering::Relaxed);
    GLOBAL_MID.store(clamp(b.mid).to_bits(), Ordering::Relaxed);
    GLOBAL_HIGH.store(clamp(b.high).to_bits(), Ordering::Relaxed);
    GLOBAL_PULSE.store(clamp(b.pulse).to_bits(), Ordering::Relaxed);
}

/// Resets the global [`Bands`] snapshot to silence.
#[allow(dead_code)]
#[inline]
pub fn reset_bands() {
    store_bands(Bands::default());
}

/// Computes non-overlapping `[start, end)` FFT bin ranges for a [`FFT_SIZE`]-point
/// real FFT at `sample_rate`:
/// - index `0`: `bass` (20–160 Hz)
/// - index `1`: `mid` (160–2000 Hz)
/// - index `2`: `high` (2000 Hz..Nyquist)
pub fn band_bin_ranges(sample_rate: u32) -> [(usize, usize); 3] {
    let sr = sample_rate.max(8_000) as f32;
    let max_bin_end = FFT_SIZE / 2 + 1;
    let hz_to_ceil = |hz: f32| ((hz * FFT_SIZE as f32) / sr).ceil() as usize;

    let bass_start = hz_to_ceil(20.0).clamp(1, max_bin_end.saturating_sub(3));
    let bass_end = hz_to_ceil(160.0).clamp(bass_start + 1, max_bin_end.saturating_sub(2));
    let mid_end = hz_to_ceil(2000.0).clamp(bass_end + 1, max_bin_end.saturating_sub(1));
    let high_end = max_bin_end;

    [(bass_start, bass_end), (bass_end, mid_end), (mid_end, high_end)]
}

/// Time-constant to one-pole smoothing coefficient for step interval `dt` seconds.
#[inline]
fn exp_alpha(dt: f32, tau: f32) -> f32 {
    if tau <= 0.0 {
        1.0
    } else {
        (1.0 - (-dt / tau).exp()).clamp(0.0, 1.0)
    }
}

/// 2048-point Hann-windowed 50%-overlap `realfft` analyzer with dual-timescale dBFS AGC.
pub struct BandAnalyzer {
    fft: Arc<dyn RealToComplex<f32>>,
    window: [f32; FFT_SIZE],
    /// `(2.0 / sum(window))^2` so a full-scale sine yields power ≈ 1.0 (`0 dBFS`).
    power_scale: f32,
    amp_scale: f32,
    fifo: [f32; FFT_SIZE],
    fifo_pos: usize,
    input_buf: Vec<f32>,
    spectrum: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    prev_mag: Vec<f32>,
    sample_rate: u32,
    channels: u16,
    ch_idx: u16,
    mono_acc: f32,
    ranges: [(usize, usize); 3],
    /// Dual-timescale AGC reference ceiling in dBFS.
    agc_ref_db: f32,
    /// Running average spectral flux for adaptive onset detection.
    flux_avg: f32,
    /// Smoothed output bands.
    smooth: Bands,
    /// Latest computed snapshot.
    last: Bands,
    hop_dt: f32,
    agc_attack_k: f32,
    agc_release_k: f32,
    smooth_attack_k: f32,
    smooth_release_k: f32,
    pulse_release_k: f32,
    flux_avg_k: f32,
    has_prev_frame: bool,
}

impl BandAnalyzer {
    pub fn new(sample_rate: u32, channels: u16) -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);
        let spectrum = fft.make_output_vec();
        let scratch = fft.make_scratch_vec();

        let denom = (FFT_SIZE - 1) as f32;
        let mut window = [0.0f32; FFT_SIZE];
        let mut hann_sum = 0.0f32;
        for (i, w) in window.iter_mut().enumerate() {
            let v = 0.5 * (1.0 - (2.0 * PI * i as f32 / denom).cos());
            *w = v;
            hann_sum += v;
        }
        let amp_scale = 2.0 / hann_sum.max(1.0);
        let power_scale = amp_scale * amp_scale;

        let sr = sample_rate.max(8_000);
        let hop_dt = FFT_HOP as f32 / sr as f32;
        Self {
            fft,
            window,
            power_scale,
            amp_scale,
            fifo: [0.0; FFT_SIZE],
            fifo_pos: 0,
            input_buf: vec![0.0; FFT_SIZE],
            spectrum,
            scratch,
            prev_mag: vec![0.0; FFT_SIZE / 2 + 1],
            sample_rate: sr,
            channels: channels.max(1),
            ch_idx: 0,
            mono_acc: 0.0,
            ranges: band_bin_ranges(sr),
            agc_ref_db: -18.0,
            flux_avg: 0.0,
            smooth: Bands::default(),
            last: Bands::default(),
            hop_dt,
            agc_attack_k: exp_alpha(hop_dt, AGC_ATTACK_SECS),
            agc_release_k: exp_alpha(hop_dt, AGC_RELEASE_SECS),
            smooth_attack_k: exp_alpha(hop_dt, SMOOTH_ATTACK_SECS),
            smooth_release_k: exp_alpha(hop_dt, SMOOTH_RELEASE_SECS),
            pulse_release_k: exp_alpha(hop_dt, PULSE_RELEASE_SECS),
            flux_avg_k: exp_alpha(hop_dt, 0.8),
            has_prev_frame: false,
        }
    }

    /// Updates the sample rate used for bin mapping and AGC time constants (zero allocations).
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        let sr = sample_rate.max(8_000);
        if sr == self.sample_rate {
            return;
        }
        self.sample_rate = sr;
        self.ranges = band_bin_ranges(sr);
        self.hop_dt = FFT_HOP as f32 / sr as f32;
        self.agc_attack_k = exp_alpha(self.hop_dt, AGC_ATTACK_SECS);
        self.agc_release_k = exp_alpha(self.hop_dt, AGC_RELEASE_SECS);
        self.smooth_attack_k = exp_alpha(self.hop_dt, SMOOTH_ATTACK_SECS);
        self.smooth_release_k = exp_alpha(self.hop_dt, SMOOTH_RELEASE_SECS);
        self.pulse_release_k = exp_alpha(self.hop_dt, PULSE_RELEASE_SECS);
        self.flux_avg_k = exp_alpha(self.hop_dt, 0.8);
    }

    /// Returns the current AGC reference ceiling in dBFS.
    #[allow(dead_code)]
    pub fn agc_ref_db(&self) -> f32 {
        self.agc_ref_db
    }

    /// Returns the most recently computed [`Bands`] snapshot.
    #[allow(dead_code)]
    pub fn last_bands(&self) -> Bands {
        self.last
    }

    /// Feeds one interleaved PCM sample; runs a 2048-point FFT every 1024 frames (50% overlap).
    /// Returns `Some(Bands)` when a hop finishes.
    #[inline]
    pub fn push(&mut self, sample: f32) -> Option<Bands> {
        let s = if sample.is_finite() { sample } else { 0.0 };
        self.mono_acc += s;
        self.ch_idx += 1;
        if self.ch_idx < self.channels {
            return None;
        }
        let mono = self.mono_acc / self.channels as f32;
        self.mono_acc = 0.0;
        self.ch_idx = 0;

        self.fifo[self.fifo_pos] = mono;
        self.fifo_pos += 1;
        if self.fifo_pos < FFT_SIZE {
            return None;
        }

        let b = self.process_frame();
        // 50% overlap: retain the second half of the frame as the first half of the next.
        self.fifo.copy_within(FFT_HOP..FFT_SIZE, 0);
        self.fifo_pos = FFT_HOP;
        Some(b)
    }

    /// Processes the current [`FFT_SIZE`] samples in `self.fifo` without allocating.
    fn process_frame(&mut self) -> Bands {
        for ((dst, &s), &w) in self.input_buf.iter_mut().zip(&self.fifo).zip(&self.window) {
            *dst = s * w;
        }
        if self
            .fft
            .process_with_scratch(&mut self.input_buf, &mut self.spectrum, &mut self.scratch)
            .is_err()
        {
            return self.last;
        }

        // Sum norm_sqr() per perceptual band and convert to dBFS.
        let mut band_db = [NOISE_FLOOR_DBFS - 20.0; 3];
        let mut frame_peak_db = -120.0f32;
        for (bi, &(lo, hi)) in self.ranges.iter().enumerate() {
            let mut sum_sq = 0.0f32;
            for c in &self.spectrum[lo..hi] {
                sum_sq += c.norm_sqr();
            }
            let power = sum_sq * self.power_scale;
            let db = if power > 1e-20 { 10.0 * power.log10() } else { -120.0 };
            band_db[bi] = db;
            if db > frame_peak_db {
                frame_peak_db = db;
            }
        }

        // Update dual-timescale dBFS AGC only when signal exceeds the -65 dBFS floor.
        if frame_peak_db > NOISE_FLOOR_DBFS {
            let target_ref = frame_peak_db.clamp(-45.0, 0.0);
            let k = if target_ref > self.agc_ref_db {
                self.agc_attack_k
            } else {
                self.agc_release_k
            };
            self.agc_ref_db = (self.agc_ref_db + (target_ref - self.agc_ref_db) * k).clamp(-45.0, 0.0);
        }

        // Normalize each band with the -65 dBFS gate and soft-knee tanh compression.
        let span = (self.agc_ref_db - NOISE_FLOOR_DBFS).max(12.0);
        let normalize = |db: f32| -> f32 {
            if db <= NOISE_FLOOR_DBFS {
                return 0.0;
            }
            let lin = ((db - NOISE_FLOOR_DBFS) / span).max(0.0);
            (lin * 1.15).tanh().clamp(0.0, 1.0)
        };

        let target_bass = normalize(band_db[0]);
        let target_mid = normalize(band_db[1]);
        let target_high = normalize(band_db[2]);

        // Positive half-wave rectified spectral flux across bass..high for onset `pulse`.
        let flux_lo = self.ranges[0].0;
        let flux_hi = self.ranges[2].1;
        let mut flux_sum = 0.0f32;
        if self.has_prev_frame {
            for k in flux_lo..flux_hi {
                let mag = self.spectrum[k].norm() * self.amp_scale;
                let diff = mag - self.prev_mag[k];
                if diff > 0.0 {
                    flux_sum += diff;
                }
                self.prev_mag[k] = mag;
            }
        } else {
            for k in flux_lo..flux_hi {
                self.prev_mag[k] = self.spectrum[k].norm() * self.amp_scale;
            }
            self.has_prev_frame = true;
        }

        let target_pulse = if frame_peak_db <= NOISE_FLOOR_DBFS {
            0.0
        } else {
            // Scale flux relative to current AGC program amplitude so quiet & loud tracks behave evenly.
            let ref_amp = 10.0f32.powf(self.agc_ref_db / 20.0).max(1e-4);
            let norm_flux = flux_sum / ref_amp;
            let excess = (norm_flux - self.flux_avg * 1.35).max(0.0);
            self.flux_avg += (norm_flux - self.flux_avg) * self.flux_avg_k;
            (excess * 1.2).tanh().clamp(0.0, 1.0)
        };

        // Envelope smoothing: snappy attack, musical decay.
        let smooth_step = |cur: f32, target: f32, atk: f32, rel: f32| -> f32 {
            let k = if target > cur { atk } else { rel };
            let next = cur + (target - cur) * k;
            if target == 0.0 && next < 1e-4 { 0.0 } else { next.clamp(0.0, 1.0) }
        };

        self.smooth.bass = smooth_step(self.smooth.bass, target_bass, self.smooth_attack_k, self.smooth_release_k);
        self.smooth.mid = smooth_step(self.smooth.mid, target_mid, self.smooth_attack_k, self.smooth_release_k);
        self.smooth.high = smooth_step(self.smooth.high, target_high, self.smooth_attack_k, self.smooth_release_k);
        self.smooth.pulse = smooth_step(self.smooth.pulse, target_pulse, 1.0, self.pulse_release_k);

        self.last = self.smooth;
        self.last
    }
}

/// Logarithmically spaced center frequencies (Hz) from sub-bass to air (legacy 16-band bar view).
const CENTERS: [f32; BANDS] = [
    60.0, 90.0, 135.0, 200.0, 300.0, 450.0, 675.0, 1000.0,
    1500.0, 2250.0, 3350.0, 5000.0, 7500.0, 10000.0, 12000.0, 14000.0,
];

#[derive(Clone, Copy)]
struct BandFilter {
    b0: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
    acc: f32,
    smooth: f32,
}

impl BandFilter {
    fn new(freq: f32, sample_rate: f32) -> Self {
        let f = freq.min(sample_rate * 0.45);
        let w0 = 2.0 * PI * f / sample_rate;
        let q = 3.0;
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: alpha / a0,
            b2: -alpha / a0,
            a1: (-2.0 * w0.cos()) / a0,
            a2: (1.0 - alpha) / a0,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
            acc: 0.0,
            smooth: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f32) {
        let y = self.b0 * x + self.b2 * self.x2 - self.a1 * self.y1 - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        self.acc += y * y;
    }

    fn finish_window(&mut self, n: f32) -> f32 {
        let rms = (self.acc / n.max(1.0)).sqrt();
        self.acc = 0.0;
        // Map -54 dB..0 dB perceptually into 0.0..1.0.
        let db = 20.0 * (rms + 1e-6).log10();
        let norm = ((db + 54.0) / 54.0).clamp(0.0, 1.0);
        let k = if norm > self.smooth { 0.65 } else { 0.14 };
        self.smooth += (norm - self.smooth) * k;
        self.smooth
    }
}

pub struct SpectrumBank {
    bands: [BandFilter; BANDS],
    channels: u16,
    ch_idx: u16,
    mono_acc: f32,
    frames: u32,
}

impl SpectrumBank {
    pub fn new(sample_rate: u32, channels: u16) -> Self {
        let sr = sample_rate.max(8000) as f32;
        let bands = std::array::from_fn(|i| BandFilter::new(CENTERS[i], sr));
        Self { bands, channels: channels.max(1), ch_idx: 0, mono_acc: 0.0, frames: 0 }
    }

    /// Feeds one interleaved sample; updates `out` every ~1024 frames (~23 ms at 44.1 kHz).
    #[inline]
    pub fn push(&mut self, sample: f32, out: Option<&[AtomicU32; BANDS]>) {
        let s = if sample.is_finite() { sample } else { 0.0 };
        self.mono_acc += s;
        self.ch_idx += 1;
        if self.ch_idx < self.channels {
            return;
        }
        let mono = self.mono_acc / self.channels as f32;
        self.mono_acc = 0.0;
        self.ch_idx = 0;

        for b in &mut self.bands {
            b.process(mono);
        }
        self.frames += 1;
        if self.frames >= 1024 {
            let n = self.frames as f32;
            for (i, b) in self.bands.iter_mut().enumerate() {
                let v = b.finish_window(n);
                if let Some(atomics) = out {
                    atomics[i].store(v.to_bits(), Ordering::Relaxed);
                }
            }
            self.frames = 0;
        }
    }
}

/// Lock-free SPSC tap that offloads both the 16-band `SpectrumBank` and the 2048-point
/// `BandAnalyzer` FFT DSP onto a parked background thread.
pub struct SpectrumTap {
    producer: rtrb::Producer<f32>,
    sample_rate: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
    pushed: u32,
}

impl SpectrumTap {
    pub fn new(sample_rate: u32, channels: u16, out: Arc<[AtomicU32; BANDS]>) -> Self {
        let sr = sample_rate.max(8_000);
        set_sample_rate(sr);
        let rate_atomic = Arc::new(AtomicU32::new(sr));
        let rate_bg = rate_atomic.clone();
        let (producer, mut consumer) = rtrb::RingBuffer::<f32>::new(16_384);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let worker = std::thread::Builder::new()
            .name("spectrum-analyzer".into())
            .spawn(move || {
                let mut bank = SpectrumBank::new(sr, channels);
                let mut analyzer = BandAnalyzer::new(sr, channels);
                while !stop_bg.load(Ordering::Relaxed) {
                    let current_sr = rate_bg.load(Ordering::Relaxed);
                    analyzer.set_sample_rate(current_sr);
                    let avail = consumer.slots();
                    if avail == 0 {
                        std::thread::park_timeout(std::time::Duration::from_millis(50));
                        continue;
                    }
                    if let Ok(chunk) = consumer.read_chunk(avail) {
                        let (first, second) = chunk.as_slices();
                        for &s in first.iter().chain(second.iter()) {
                            bank.push(s, Some(&out));
                            if let Some(b) = analyzer.push(s) {
                                store_bands(b);
                            }
                        }
                        chunk.commit_all();
                    }
                }
            })
            .ok();
        Self { producer, sample_rate: rate_atomic, stop, worker, pushed: 0 }
    }

    /// Updates the stream sample rate atomically (lock-free, no allocation).
    #[allow(dead_code)]
    #[inline]
    pub fn set_sample_rate(&self, sample_rate: u32) {
        let sr = sample_rate.max(8_000);
        self.sample_rate.store(sr, Ordering::Relaxed);
        set_sample_rate(sr);
    }

    /// Pushes one PCM sample into the lock-free `rtrb` ring buffer.
    ///
    /// Never allocates or locks on the audio thread.
    #[inline]
    pub fn push_sample(&mut self, sample: f32) {
        let _ = self.producer.push(sample);
        self.pushed = self.pushed.wrapping_add(1);
        if self.pushed.is_multiple_of(1024)
            && let Some(w) = &self.worker
        {
            w.thread().unpark();
        }
    }
}

impl Drop for SpectrumTap {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(w) = self.worker.take() {
            w.thread().unpark();
            let _ = w.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_sine(analyzer: &mut BandAnalyzer, freq: f32, sr: u32, amp: f32, samples: usize) -> Bands {
        let mut last = Bands::default();
        for i in 0..samples {
            let s = (2.0 * PI * freq * i as f32 / sr as f32).sin() * amp;
            if let Some(b) = analyzer.push(s) {
                last = b;
            }
        }
        last
    }

    #[test]
    fn sine_wave_peaks_in_matching_frequency_band() {
        let sr = 44100;
        let out: [AtomicU32; BANDS] = std::array::from_fn(|_| AtomicU32::new(0));

        let mut low_bank = SpectrumBank::new(sr, 1);
        for i in 0..4096 {
            let s = (2.0 * PI * 90.0 * i as f32 / sr as f32).sin() * 0.8;
            low_bank.push(s, Some(&out));
        }
        let low_vals: [f32; BANDS] = std::array::from_fn(|i| f32::from_bits(out[i].load(Ordering::Relaxed)));
        let low_peak = low_vals.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        assert!(low_peak <= 2, "expected 90 Hz sine to peak in bass bands, got band {low_peak}");

        let mut high_bank = SpectrumBank::new(sr, 1);
        for i in 0..4096 {
            let s = (2.0 * PI * 3350.0 * i as f32 / sr as f32).sin() * 0.8;
            high_bank.push(s, Some(&out));
        }
        let high_vals: [f32; BANDS] = std::array::from_fn(|i| f32::from_bits(out[i].load(Ordering::Relaxed)));
        let high_peak = high_vals.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        assert!((9..=12).contains(&high_peak), "expected 3350 Hz sine to peak in upper-mid bands, got band {high_peak}");
    }

    #[test]
    fn bin_mapping_44k_48k_96k() {
        for &sr in &[44_100u32, 48_000, 96_000] {
            let ranges = band_bin_ranges(sr);
            assert!(ranges[0].0 >= 1, "DC bin must be excluded at {sr} Hz");
            assert_eq!(ranges[0].1, ranges[1].0, "bass/mid must be contiguous at {sr} Hz");
            assert_eq!(ranges[1].1, ranges[2].0, "mid/high must be contiguous at {sr} Hz");
            assert_eq!(ranges[2].1, FFT_SIZE / 2 + 1, "high must end at Nyquist at {sr} Hz");

            // 80 Hz -> bass
            let mut bass_a = BandAnalyzer::new(sr, 1);
            let b = feed_sine(&mut bass_a, 80.0, sr, 0.5, FFT_SIZE * 4);
            assert!(b.bass > b.mid && b.bass > b.high, "80 Hz should dominate bass at {sr} Hz: {b:?}");

            // 600 Hz -> mid
            let mut mid_a = BandAnalyzer::new(sr, 1);
            let m = feed_sine(&mut mid_a, 600.0, sr, 0.5, FFT_SIZE * 4);
            assert!(m.mid > m.bass && m.mid > m.high, "600 Hz should dominate mid at {sr} Hz: {m:?}");

            // 6000 Hz -> high
            let mut high_a = BandAnalyzer::new(sr, 1);
            let h = feed_sine(&mut high_a, 6000.0, sr, 0.5, FFT_SIZE * 4);
            assert!(h.high > h.bass && h.high > h.mid, "6000 Hz should dominate high at {sr} Hz: {h:?}");
        }
    }

    #[test]
    fn silence_and_sub_floor_gated_below_minus_65_dbfs() {
        let sr = 48_000;
        let mut analyzer = BandAnalyzer::new(sr, 1);
        let silent = feed_sine(&mut analyzer, 100.0, sr, 0.0, FFT_SIZE * 4);
        assert_eq!(silent, Bands::default(), "pure silence must gate to 0.0");

        // -70 dBFS amplitude (~0.0003162) is strictly below the -65 dBFS gate.
        let sub_floor_amp = 10.0f32.powf(-70.0 / 20.0);
        let sub = feed_sine(&mut analyzer, 440.0, sr, sub_floor_amp, FFT_SIZE * 4);
        assert_eq!(sub.bass, 0.0);
        assert_eq!(sub.mid, 0.0);
        assert_eq!(sub.high, 0.0);
        assert_eq!(sub.pulse, 0.0);
    }

    #[test]
    fn agc_fast_attack_and_slow_release() {
        let sr = 48_000;
        let mut analyzer = BandAnalyzer::new(sr, 1);

        // Drive quiet acoustic passage (-35 dBFS) until AGC settles near it.
        let quiet_amp = 10.0f32.powf(-35.0 / 20.0);
        feed_sine(&mut analyzer, 440.0, sr, quiet_amp, sr as usize * 8);
        let ref_after_quiet = analyzer.agc_ref_db();
        assert!(ref_after_quiet < -25.0, "AGC should release down during quiet audio, got {ref_after_quiet}");

        // Sudden loud EDM hit (-3 dBFS): ~150 ms (~3x attack tau) should jump AGC ceiling dramatically.
        let loud_amp = 10.0f32.powf(-3.0 / 20.0);
        let b_loud = feed_sine(&mut analyzer, 100.0, sr, loud_amp, (sr as f32 * 0.25) as usize);
        let ref_after_loud = analyzer.agc_ref_db();
        assert!(ref_after_loud > -6.0, "AGC should fast-attack up to loud peak, got {ref_after_loud}");
        assert!(b_loud.bass > 0.5 && b_loud.bass <= 1.0, "loud bass must be strong and bounded: {b_loud:?}");

        // Step back down to quiet (-35 dBFS) for 250 ms: slow release (3 s tau) should drop only slightly.
        feed_sine(&mut analyzer, 440.0, sr, quiet_amp, (sr as f32 * 0.25) as usize);
        let ref_after_short_drop = analyzer.agc_ref_db();
        assert!(
            ref_after_loud - ref_after_short_drop < 5.0,
            "AGC release must be slow (dropped from {ref_after_loud} to {ref_after_short_drop} in 250 ms)"
        );
    }

    #[test]
    fn pulse_detects_onset_transient() {
        let sr = 48_000;
        let mut analyzer = BandAnalyzer::new(sr, 1);

        // Steady-state tone: spectral flux should settle near zero.
        let steady = feed_sine(&mut analyzer, 100.0, sr, 0.4, sr as usize * 2);
        assert!(steady.pulse < 0.15, "steady tone should not fire strong pulse: {steady:?}");

        // Sudden broadband/kick onset burst.
        let mut peak_pulse = 0.0f32;
        for i in 0..(FFT_SIZE * 2) {
            let t = i as f32 / sr as f32;
            let s = 0.85 * ((2.0 * PI * 75.0 * t).sin() + 0.5 * (2.0 * PI * 1200.0 * t).sin()).clamp(-1.0, 1.0);
            if let Some(b) = analyzer.push(s) {
                peak_pulse = peak_pulse.max(b.pulse);
            }
        }
        assert!(peak_pulse > 0.35, "onset burst must spike pulse significantly, got {peak_pulse}");
    }

    #[test]
    fn bands_atomic_roundtrip() {
        reset_bands();
        let z = bands();
        assert_eq!(z, Bands::default());

        store_bands(Bands { bass: 1.5, mid: 0.4, high: f32::NAN, pulse: -0.2 });
        let r = bands();
        assert_eq!(r.bass, 1.0);
        assert!((r.mid - 0.4).abs() < 1e-6);
        assert_eq!(r.high, 0.0);
        assert_eq!(r.pulse, 0.0);

        reset_bands();
        assert_eq!(bands(), Bands::default());
    }
}
