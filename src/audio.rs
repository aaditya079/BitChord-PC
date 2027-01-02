//! Audio engine: one thread owns the output device and a rodio `Player`.
//!
//! The UI talks to it through `AudioHandle`; status flows back through `AudioStatus`
//! (lock-free reads for the progress bar) plus a `Finished` event for auto-advance.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use rodio::cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rodio::mixer::{Mixer, MixerSource};
use rodio::Player;

use crate::stream::{self, Shared};

pub use crate::stream::TrackDecoder;

pub mod crossfeed;
pub mod eq;
pub mod limiter;
pub mod loudness;
pub mod spectrum;
pub mod tempo;
pub mod vocal;

pub enum AudioCmd {
    /// A decoder is ready for playback generation `generation`; stale generations are dropped.
    /// A decoder started mid-song (`at` > 0) is the seekable kind.
    Start { generation: u64, decoder: TrackDecoder, shared: Arc<Shared>, at: Duration },
    /// A decoder positioned at `at`, replacing the current one; only the latest seek's lands.
    Replace { generation: u64, seek: u64, decoder: TrackDecoder, at: Duration, seekable: bool },
    /// Seamlessly upgrade the current stream to hi-res in place: same generation, same
    /// song, a better copy of it. Sent by the backend once an addon answers after
    /// playback already started from YouTube.
    Upgrade { generation: u64, decoder: TrackDecoder, shared: Arc<Shared>, at: Duration, sent_at: Instant, seekable: bool },
    /// Pre-arm the next track's decoder on the current `Player` for 0 ms gapless
    /// album playback when crossfade is off.
    #[allow(dead_code)]
    QueueNext { generation: u64, decoder: TrackDecoder, shared: Arc<Shared> },
    Pause,
    Resume,
    Stop,
    /// Another song is on its way: with crossfade on, fade this one out instead of
    /// stopping it, and fade the next one in when it starts.
    Handoff,
    Seek(Duration),
    /// A song was asked for: open the device now, while its stream is still on the way.
    Warm,
    /// Seek to where `pos` will have moved on to by the time the seek lands (`pos` was
    /// current at `at`): following someone else's playback (listen together).
    SeekLive { pos: Duration, at: std::time::Instant },
    Volume(f32),
    /// The output device failed (unplugged, headphones disconnected): sent by the
    /// device's error callback so the audio thread reopens one.
    DeviceLost,
    /// Play through this device (cpal's id) whenever it's connected; None follows the
    /// system default.
    SetDevice(Option<String>),
    /// Enable or disable WASAPI exclusive bit-perfect mode on Windows.
    SetExclusive(bool),
    /// Play a song's hook over the paused song, `decoder` placed at it, for
    /// `crate::hook::PREVIEW_SECS` at most; the song plays on afterwards.
    /// Dropped unless `seq` matches `AudioStatus::preview_seq`.
    Preview { seq: u64, decoder: TrackDecoder, shared: Arc<Shared> },
    /// Stop the hook preview, and resume the song it paused.
    EndPreview,
}

pub enum AudioEvent {
    Finished { generation: u64 },
    /// Close enough to the end that the next song should start, to crossfade into it.
    Ending { generation: u64 },
    /// Fired when a gapless pre-armed track begins playing on the audio thread.
    #[allow(dead_code)]
    GaplessAdvanced { generation: u64 },
    /// The song's download failed, so playback stopped at `at` (or a seek to `at`
    /// couldn't be served). Reopening the song there resolves a fresh stream.
    Interrupted { generation: u64, at: Duration, reason: String },
    Error(String),
}

static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);

fn now_ms() -> u64 {
    EPOCH.elapsed().as_millis() as u64
}

#[derive(Default)]
pub struct AudioStatus {
    pub position_ms: AtomicU64,
    /// When `position_ms` was sampled (ms since EPOCH), for smooth extrapolation.
    sampled_at: AtomicU64,
    pub duration_ms: AtomicU64,
    /// Updates after a seek lands, including jumps too small to distinguish from clock drift.
    pub seek_revision: AtomicU64,
    pub playing: AtomicBool,
    /// Generation the UI most recently asked for; the engine ignores older decoders.
    pub wanted_gen: AtomicU64,
    /// The hook preview the UI wants (`AudioCmd::Preview`): a later number calls off one
    /// still on its way.
    pub preview_seq: AtomicU64,
    /// A hook preview is playing.
    pub previewing: AtomicBool,
    /// Generation the engine last started, set once its length is in.
    started_gen: AtomicU64,
    /// The length its stream gave, 0 when it gave none (`duration_ms` then keeps the UI's).
    stream_ms: AtomicU64,
    /// f32 bits
    volume: AtomicU32,
    /// The `Normalize` level songs are brought to.
    normalize: AtomicU8,
    /// Pre-amp gain in dB (f32 bits, clamped -6.0..=6.0 dB, 0.0 default).
    preamp_db: AtomicU32,
    /// The limiter's on, for songs normalization turns up or pre-amp boost.
    limit: Arc<AtomicBool>,
    /// What normalization does to the playing song, in dB (f32 bits); NaN when it does
    /// nothing (off, or YouTube gave no loudness for it).
    norm_db: AtomicU32,
    /// The volume slider follows loudness (cubic) rather than amplitude.
    log_volume: AtomicBool,
    /// Smoothed output loudness 0..1 (f32 bits), for audio-reactive visuals.
    level: AtomicU32,
    /// 16-band real-time spectrum magnitudes 0..1 (f32 bits) for visualizers and beat sync.
    spectrum: Arc<[AtomicU32; spectrum::BANDS]>,
    /// True while a UI visualizer has polled `spectrum()` within the last ~500 ms.
    spectrum_active: AtomicBool,
    spectrum_ttl: AtomicU8,
    /// How far the output device runs behind the position (its buffer), in ms.
    latency_ms: AtomicU32,
    /// Actual OS output sample rate in Hz once LockFreeSink opens; 0 before first open.
    pub output_rate_hz: AtomicU32,
    /// Crossfade length in ms; 0 = off.
    crossfade_ms: AtomicU32,
    /// The equalizer's settings, applied to everything on its way to the device.
    eq: Arc<eq::EqParams>,
    /// Playback speed, applied to each song as it plays.
    speed: Arc<tempo::Speed>,
    /// DJ-style handoff rather than a straight-line crossfade (see `Ramp`).
    automix: AtomicBool,
    /// Tempo estimate of the playing song in BPM (f32 bits); 0 until one is heard.
    bpm: AtomicU32,
    mix_generation: AtomicU64,
    mix_duration_ms: AtomicU32,
    mix_active: AtomicBool,
    outgoing_position_ms: AtomicU64,
    outgoing_sampled_at: AtomicU64,
    outgoing_playing: AtomicBool,
    pub exclusive: AtomicBool,
    pub karaoke: Arc<AtomicBool>,
    pub crossfeed: Arc<AtomicBool>,
}

impl AudioStatus {
    pub fn speed(&self) -> f32 {
        self.speed.get()
    }

    pub fn position(&self) -> Duration {
        Duration::from_millis(self.position_ms.load(Ordering::Relaxed))
    }

    pub fn output_rate_hz(&self) -> u32 {
        self.output_rate_hz.load(Ordering::Relaxed)
    }

    pub fn latency_ms(&self) -> u32 {
        self.latency_ms.load(Ordering::Relaxed)
    }

    pub fn norm_applied_db(&self) -> Option<f32> {
        let v = f32::from_bits(self.norm_db.load(Ordering::Relaxed));
        v.is_finite().then_some(v)
    }

    /// Position extrapolated to now while playing, so progress moves smoothly between
    /// the engine's 100 ms updates.
    pub fn position_smooth(&self) -> Duration {
        let pos = self.position_ms.load(Ordering::Relaxed);
        if !self.playing.load(Ordering::Relaxed) {
            return Duration::from_millis(pos);
        }
        let age = now_ms().saturating_sub(self.sampled_at.load(Ordering::Relaxed)).min(250);
        Duration::from_millis(pos + (age as f32 * self.speed()) as u64)
    }

    pub fn outgoing_position(&self) -> Duration {
        let pos = self.outgoing_position_ms.load(Ordering::Relaxed);
        let age = if self.outgoing_playing() { now_ms().saturating_sub(self.outgoing_sampled_at.load(Ordering::Relaxed)).min(250) } else { 0 };
        Duration::from_millis(pos + age)
    }

    pub fn outgoing_playing(&self) -> bool {
        self.outgoing_playing.load(Ordering::Relaxed)
    }

    fn sample_outgoing(&self, pos: Duration, playing: bool) {
        self.outgoing_position_ms.store(pos.as_millis() as u64, Ordering::Relaxed);
        self.outgoing_sampled_at.store(now_ms(), Ordering::Relaxed);
        self.outgoing_playing.store(playing, Ordering::Relaxed);
    }

    pub fn duration(&self) -> Option<Duration> {
        let d = self.duration_ms.load(Ordering::Relaxed);
        (d > 0).then(|| Duration::from_millis(d))
    }

    /// Whether the song asked for as `generation` is playing, not the one before it still
    /// going until the engine gets to the new one.
    pub fn started(&self, generation: u64) -> bool {
        self.started_gen.load(Ordering::Acquire) == generation && self.playing.load(Ordering::Relaxed)
    }

    /// The length the song asked for as `generation` has by its stream, once started.
    pub fn stream_duration(&self, generation: u64) -> Option<Duration> {
        // Read after `started`, so the length is that song's, not the one before.
        if !self.started(generation) {
            return None;
        }
        let d = self.stream_ms.load(Ordering::Relaxed);
        (d > 0).then(|| Duration::from_millis(d))
    }

    /// Automix's handoff window for a song of this length, in seconds: how much of the
    /// end is given to the next song coming in. 0 when Automix is off.
    pub fn mix_secs(&self, length: Option<Duration>) -> f32 {
        if !self.automix.load(Ordering::Relaxed) {
            return 0.0;
        }
        mix_ms(self, length) as f32 / 1000.0
    }

    pub fn mix_duration(&self, generation: u64) -> Option<f32> {
        (self.mix_generation.load(Ordering::Acquire) == generation)
            .then(|| self.mix_duration_ms.load(Ordering::Relaxed) as f32 / 1000.0)
    }

    pub fn mixing(&self) -> bool {
        self.mix_active.load(Ordering::Relaxed)
    }

    pub fn latency(&self) -> Duration {
        // On the song's clock: more of the song at a faster speed.
        Duration::from_millis(self.latency_ms.load(Ordering::Relaxed) as u64).mul_f32(self.speed())
    }

    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }

    pub fn spectrum(&self) -> [f32; spectrum::BANDS] {
        self.spectrum_ttl.store(25, Ordering::Relaxed);
        self.spectrum_active.store(true, Ordering::Relaxed);
        std::array::from_fn(|i| f32::from_bits(self.spectrum[i].load(Ordering::Relaxed)))
    }

    /// Average normalized energy in the sub-bass / kick bands (60–135 Hz).
    #[allow(dead_code)]
    pub fn bass_energy(&self) -> f32 {
        let sum: f32 = self.spectrum[..3].iter().map(|a| f32::from_bits(a.load(Ordering::Relaxed))).sum();
        sum / 3.0
    }

    fn set_position(&self, ms: u64) {
        self.position_ms.store(ms, Ordering::Relaxed);
        self.sampled_at.store(now_ms(), Ordering::Relaxed);
    }
}

/// Sample-counted envelopes; Automix exchanges the lead at 65% of the blend.
#[derive(Clone, Copy)]
enum Ramp {
    In { at: u32, len: u32 },
    /// Down from `from` (a fade-in may have been cut short) to silence, then the source ends.
    Out { from: f32, at: u32, len: u32 },
    MixIn { at: u32, len: u32 },
    /// Same `from` as `Out`: the song may still be easing in when it's mixed out.
    MixOut { from: f32, at: u32, len: u32 },
}

/// A smoothstep from 0 to 1, slow at both ends.
fn smoothstep(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

impl Ramp {
    fn gain(self) -> f32 {
        match self {
            Ramp::In { at, len } => at as f32 / len as f32,
            Ramp::Out { from, at, len } => from * (1.0 - at as f32 / len as f32),
            // The two Automix gains are the square roots of a mirrored pair, so their
            // powers sum to one: the level holds through the handoff instead of dipping.
            Ramp::MixIn { at, len } => mix_handoff(at as f32 / len as f32).sqrt(),
            Ramp::MixOut { from, at, len } => from * (1.0 - mix_handoff(at as f32 / len as f32)).sqrt(),
        }
    }
}

/// How far through an Automix handoff the songs are: nothing for its first 30% (the
/// outgoing song keeps the floor), then a smooth swap over the rest.
fn mix_handoff(x: f32) -> f32 {
    smoothstep((x - 0.3) / 0.7)
}

const AUTOMIX_FADE: u32 = 1 << 31;
const FX_MAX_FRAMES: usize = 48_000;

struct MixFx {
    ring: Vec<f32>,
    channels: usize,
    frame: usize,
    channel: usize,
    rate: f32,
    low: [f32; 8],
    body: [f32; 8],
    low_k: f32,
    body_k: f32,
    beat: f32,
    rhythmic: bool,
    bass: f32,
    treble: f32,
    wet: f32,
    flange: f32,
    tail: Option<(f32, bool)>,
    ticks: u64,
}

impl MixFx {
    fn new(rate: u32, channels: u16) -> Option<Self> {
        if channels == 0 || channels > 8 {
            return None;
        }
        let rate = rate.max(1);
        let frames = ((rate as usize * 3) / 4).clamp(2, FX_MAX_FRAMES);
        Some(Self {
            ring: vec![0.0; frames * channels as usize],
            channels: channels as usize,
            frame: 0,
            channel: 0,
            rate: rate as f32,
            low: [0.0; 8],
            body: [0.0; 8],
            low_k: 1.0 - (-std::f32::consts::TAU * 180.0 / rate as f32).exp(),
            body_k: 1.0 - (-std::f32::consts::TAU * 4000.0 / rate as f32).exp(),
            beat: 0.5 * rate as f32,
            rhythmic: false,
            bass: 1.0,
            treble: 1.0,
            wet: 0.0,
            flange: 0.0,
            tail: None,
            ticks: 0,
        })
    }

    fn begin(&mut self, bpm: f32) {
        self.rhythmic = (70.0..=180.0).contains(&bpm);
        self.beat = self.rate * if self.rhythmic { 60.0 / bpm } else { 0.5 };
        while self.beat > (self.ring.len() / self.channels - 1) as f32 {
            self.beat *= 0.5;
        }
        self.beat = self.beat.max(1.0);
        self.ticks = 0;
    }

    fn tap(&self, delay: f32) -> f32 {
        let frames = self.ring.len() / self.channels;
        let delay = delay.clamp(1.0, (frames - 1) as f32);
        let whole = delay as usize;
        let frac = delay - whole as f32;
        let a = (self.frame + frames - whole) % frames;
        let b = (a + frames - 1) % frames;
        self.ring[a * self.channels + self.channel] * (1.0 - frac) + self.ring[b * self.channels + self.channel] * frac
    }

    fn process(&mut self, input: f32, ramp: Option<Ramp>) -> f32 {
        let c = self.channel;
        self.low[c] += self.low_k * (input - self.low[c]);
        self.body[c] += self.body_k * (input - self.body[c]);
        let blend = match ramp {
            Some(Ramp::MixIn { at, len }) => Some((at as f32 / len as f32, false)),
            Some(Ramp::MixOut { at, len, .. }) => Some((at as f32 / len as f32, true)),
            Some(Ramp::Out { .. }) => self.tail,
            _ => None,
        };
        self.tail = blend;
        let mut result = input;
        let mut history = input;
        if let Some((x, outgoing)) = blend {
            if c == 0 && self.ticks.is_multiple_of(32) {
                let handoff = mix_handoff(x);
                self.bass = if outgoing { 1.0 - 0.85 * smoothstep((x - 0.35) / 0.3) } else { 0.15 + 0.85 * smoothstep((x - 0.58) / 0.25) };
                self.treble = if outgoing { 1.0 - 0.5 * handoff } else { 0.7 + 0.3 * handoff };
                self.wet = if outgoing { 0.4 * smoothstep((x - 0.3) / 0.35) } else { 0.0 };
                // The comb sweeps over two beats, fast enough to hear as a flanger.
                let phase = self.ticks as f32 / (self.beat * 2.0) * std::f32::consts::TAU;
                self.flange = self.rate * (0.0008 + 0.0037 * (0.5 + 0.5 * phase.sin()));
            }
            result = input + (self.bass - 1.0) * self.low[c] + (self.treble - 1.0) * (input - self.body[c]);
            if outgoing {
                // Dry plus two swept combs at an uneven ratio, so the notch family is
                // denser and no frequency sits dead. The right channel's combs sit a
                // quarter of the sweep farther back, which moves the image as they pass.
                let spread = (c as f32) * 0.25 * self.flange;
                let flanged = (input + self.tap(self.flange + spread) + self.tap(self.flange * 0.618 + spread * 0.5)) / 3.0;
                let tail = if self.rhythmic {
                    // A half-beat repeat stutters the last bar under the flanged comb.
                    0.45 * self.tap(self.beat * 0.5) + 0.55 * flanged
                } else {
                    let reverb = (self.tap(self.rate * 0.071) + self.tap(self.rate * 0.113) + self.tap(self.rate * 0.173)) / 3.0;
                    0.4 * reverb + 0.6 * flanged
                };
                history = input * 0.7 + tail * 0.3;
                result = result * (1.0 - self.wet) + tail * self.wet;
            }
        }
        self.ring[self.frame * self.channels + c] = history;
        self.channel += 1;
        if self.channel == self.channels {
            self.channel = 0;
            self.frame = (self.frame + 1) % (self.ring.len() / self.channels);
            self.ticks += 1;
        }
        result
    }

    fn reset(&mut self) {
        self.ring.fill(0.0);
        self.low.fill(0.0);
        self.body.fill(0.0);
        self.frame = 0;
        self.channel = 0;
        self.tail = None;
        self.ticks = 0;
    }
}

/// Pass-through source that tracks loudness (RMS over ~23 ms windows, smoothed) and
/// applies crossfade ramps. `fade_out` is set by the audio thread to the fade-out
/// length in ms (0 = keep playing); a new value restarts it from the current gain.
struct Meter<S> {
    inner: S,
    status: Arc<AudioStatus>,
    fade_out: Arc<AtomicU32>,
    seen_out: u32,
    ramp: Option<Ramp>,
    /// Automix's handoff curves rather than the straight-line fade.
    mix: bool,
    acc: f32,
    n: u32,
    smooth: f32,
    tempo: Tempo,
    analysis: Arc<OnceLock<Option<f32>>>,
    analysis_acc: f32,
    fx: Option<MixFx>,
    spectrum: spectrum::SpectrumTap,
    crossfeed: crossfeed::Crossfeed,
}

/// How many windows Automix reads for a beat before it settles for the plain length.
const TEMPO_PASSES: u8 = 4;

/// Rough tempo tracking for Automix's phrase length: the spacing that repeats most in
/// the music's loudness impulses over the last few seconds.
struct Tempo {
    prev: f32,
    hist: [f32; 300],
    count: usize,
    /// The song's tempo is settled; nothing more to analyse in it.
    done: bool,
    /// How many windows have been read without a beat in them.
    passes: u8,
    /// How many ms one loudness reading covers.
    hop_ms: f32,
}

impl Tempo {
    fn new(hop_ms: f32) -> Self {
        Self { prev: 0.0, hist: [0.0; 300], count: 0, done: false, passes: 0, hop_ms }
    }

    // Bounded: a few windows of roughly six seconds each, and it stops the moment one of
    // them answers, whether or not a reliable beat was found in it.
    fn push(&mut self, e: f32) -> Option<f32> {
        if self.done {
            return None;
        }
        let flux = (e - self.prev).max(0.0);
        self.prev = e;
        self.hist[self.count] = flux;
        self.count += 1;
        if self.count < self.hist.len() {
            return None;
        }
        if let Some(bpm) = self.estimate() {
            self.done = true;
            return Some(bpm);
        }
        // An intro that says nothing yet is not a song without a beat: try the next
        // window, and stop while the mix still has time to use the answer.
        self.passes += 1;
        if self.passes >= TEMPO_PASSES {
            self.done = true;
        } else {
            self.hist.fill(0.0);
            self.count = 0;
        }
        None
    }

    fn estimate(&self) -> Option<f32> {
        let n = self.hist.len();
        let mean = self.hist.iter().sum::<f32>() / n as f32;
        let power = self.hist.iter().map(|e| (e - mean).powi(2)).sum::<f32>() / n as f32;
        if power <= 1e-12 {
            return None;
        }
        // Beats of 0.30–1.20 s, with the middle of that range preferred so half- and
        // double-time patterns land on the tempo people would tap.
        let lo = ((0.30 * 1000.0 / self.hop_ms) as usize).max(4);
        let hi = ((1.20 * 1000.0 / self.hop_ms) as usize).min(n / 2);
        let mut best = (0.0f32, 0usize);
        for lag in lo..=hi {
            let c: f32 = (lag..n).map(|i| (self.hist[i] - mean) * (self.hist[i - lag] - mean)).sum::<f32>() / (n - lag) as f32;
            let secs = lag as f32 * self.hop_ms / 1000.0;
            let prior = (-(secs / 0.5).ln().powi(2) / (2.0 * 0.4 * 0.4)).exp();
            let score = c / power * prior;
            if score > best.0 {
                best = (score, lag);
            }
        }
        if best.0 < 0.08 {
            return None;
        }
        let mut bpm = 60_000.0 / (best.1 as f32 * self.hop_ms);
        while bpm < 70.0 {
            bpm *= 2.0;
        }
        while bpm > 180.0 {
            bpm /= 2.0;
        }
        Some(bpm)
    }
}

impl<S: rodio::Source> Meter<S> {
    fn new(inner: S, status: Arc<AudioStatus>, fade_in_ms: u32, fade_out: Arc<AtomicU32>, mix: bool, analysis: Arc<OnceLock<Option<f32>>>) -> Self {
        let hop_ms = 2048.0 / (inner.sample_rate().get() as f32 * inner.channels().get() as f32) * 1000.0;
        let mut tempo = Tempo::new(hop_ms);
        tempo.done = analysis.get().is_some();
        let mut fx = if status.automix.load(Ordering::Relaxed) { MixFx::new(inner.sample_rate().get(), inner.channels().get()) } else { None };
        if let Some(fx) = &mut fx {
            fx.begin(analysis.get().copied().flatten().unwrap_or(0.0));
        }
        let spectrum = spectrum::SpectrumTap::new(inner.sample_rate().get(), inner.channels().get(), status.spectrum.clone());
        let crossfeed = crossfeed::Crossfeed::new(inner.sample_rate().get(), inner.channels().get());
        let mut m = Self { inner, status, fade_out, seen_out: 0, ramp: None, mix, acc: 0.0, n: 0, smooth: 0.0, tempo, analysis, analysis_acc: 0.0, fx, spectrum, crossfeed };
        if fade_in_ms > 0 {
            m.ramp = Some(if mix { Ramp::MixIn { at: 0, len: m.samples(fade_in_ms) } } else { Ramp::In { at: 0, len: m.samples(fade_in_ms) } });
        }
        m
    }

    fn samples(&self, ms: u32) -> u32 {
        let per_sec = self.inner.sample_rate().get() as u64 * self.inner.channels().get() as u64;
        (per_sec * ms as u64 / 1000).max(1) as u32
    }
}

impl<S: rodio::Source> Iterator for Meter<S> {
    type Item = rodio::Sample;
    fn next(&mut self) -> Option<Self::Item> {
        let out = self.fade_out.load(Ordering::Relaxed);
        if out != self.seen_out {
            self.seen_out = out;
            let from = self.ramp.map_or(1.0, Ramp::gain);
            let len = self.samples(out & !AUTOMIX_FADE);
            self.mix = out & AUTOMIX_FADE != 0;
            if self.mix && let Some(fx) = &mut self.fx {
                fx.begin(self.analysis.get().copied().flatten().unwrap_or(0.0));
            }
            self.ramp = Some(if self.mix { Ramp::MixOut { from, at: 0, len } } else { Ramp::Out { from, at: 0, len } });
        }
        if let Some(Ramp::Out { at, len, .. } | Ramp::MixOut { at, len, .. }) = self.ramp
            && at >= len
        {
            return None;
        }
        let raw = self.inner.next()?;
        let mut s = if raw.is_finite() { raw } else { 0.0 };
        if !self.tempo.done {
            self.analysis_acc += s * s;
        }
        if let Some(fx) = &mut self.fx {
            s = fx.process(s, self.ramp);
        }
        if let Some(ramp) = &mut self.ramp {
            s *= ramp.gain();
            match ramp {
                Ramp::In { at, len } | Ramp::MixIn { at, len } => {
                    *at += 1;
                    if *at >= *len {
                        self.ramp = None;
                    }
                }
                Ramp::Out { at, .. } | Ramp::MixOut { at, .. } => *at += 1,
            }
        }
        s = self.crossfeed.process(s, self.status.crossfeed.load(Ordering::Relaxed));
        if self.seen_out == 0 && (self.status.spectrum_active.load(Ordering::Relaxed) || spectrum::bands_active()) {
            self.spectrum.push_sample(s);
        }
        self.acc += s * s;
        self.n += 1;
        if self.n == 2048 {
            if self.status.spectrum_active.load(Ordering::Relaxed) {
                let prev = self.status.spectrum_ttl.try_update(Ordering::Relaxed, Ordering::Relaxed, |v| Some(v.saturating_sub(1)));
                if matches!(prev, Ok(0 | 1)) {
                    self.status.spectrum_active.store(false, Ordering::Relaxed);
                }
            }
            spectrum::tick_bands_ttl();
            let rms = (self.acc / 2048.0).sqrt();
            // Fast attack, slow release, like a VU meter.
            let k = if rms > self.smooth { 0.6 } else { 0.08 };
            self.smooth += (rms - self.smooth) * k;
            // A song fading out is no longer the one the visuals follow.
            if self.seen_out == 0 {
                self.status.level.store(self.smooth.min(1.0).to_bits(), Ordering::Relaxed);
                if self.status.automix.load(Ordering::Relaxed) && !self.tempo.done {
                    let bpm = self.tempo.push((self.analysis_acc / 2048.0).sqrt());
                    if self.tempo.done {
                        let _ = self.analysis.set(bpm);
                        self.status.bpm.store(bpm.unwrap_or(0.0).to_bits(), Ordering::Relaxed);
                        log::debug!("audio: tempo analysis complete: {bpm:?}");
                    }
                }
            }
            self.acc = 0.0;
            self.analysis_acc = 0.0;
            self.n = 0;
        }
        Some(s)
    }
}

impl<S: rodio::Source> rodio::Source for Meter<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }
    fn channels(&self) -> rodio::ChannelCount {
        self.inner.channels()
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        self.inner.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), rodio::source::SeekError> {
        self.inner.try_seek(pos)?;
        self.ramp = None;
        self.acc = 0.0;
        self.analysis_acc = 0.0;
        self.n = 0;
        if let Some(fx) = &mut self.fx {
            fx.reset();
        }
        self.crossfeed.reset();
        Ok(())
    }
}

#[derive(Clone)]
pub struct AudioHandle {
    tx: Sender<AudioCmd>,
    pub status: Arc<AudioStatus>,
}

impl AudioHandle {
    pub fn send(&self, cmd: AudioCmd) {
        let _ = self.tx.send(cmd);
    }

    pub fn volume(&self) -> f32 {
        f32::from_bits(self.status.volume.load(Ordering::Relaxed))
    }

    pub fn set_normalize(&self, level: Normalize) {
        self.status.normalize.store(level as u8, Ordering::Relaxed);
        let preamp_db = f32::from_bits(self.status.preamp_db.load(Ordering::Relaxed));
        self.status.limit.store(level != Normalize::Off || preamp_db > 0.0, Ordering::Relaxed);
        self.send(AudioCmd::Volume(self.volume()));
    }

    pub fn set_preamp(&self, db: f32) {
        let clamped = if db.is_finite() { db.clamp(-6.0, 6.0) } else { 0.0 };
        self.status.preamp_db.store(clamped.to_bits(), Ordering::Relaxed);
        let level = Normalize::from_u8(self.status.normalize.load(Ordering::Relaxed));
        self.status.limit.store(level != Normalize::Off || clamped > 0.0, Ordering::Relaxed);
        self.send(AudioCmd::Volume(self.volume()));
    }

    #[allow(dead_code)]
    pub fn preamp_db(&self) -> f32 {
        f32::from_bits(self.status.preamp_db.load(Ordering::Relaxed))
    }

    /// How far normalization turns the playing song up (positive) or down, in dB; None
    /// when it leaves it as it is (off, or there's no loudness figure for it).
    pub fn normalization(&self) -> Option<f32> {
        Some(f32::from_bits(self.status.norm_db.load(Ordering::Relaxed))).filter(|d| !d.is_nan())
    }

    pub fn set_karaoke(&self, on: bool) {
        self.status.karaoke.store(on, Ordering::Relaxed);
    }

    pub fn karaoke(&self) -> bool {
        self.status.karaoke.load(Ordering::Relaxed)
    }

    /// Switches the slider's curve, moving it so the music stays as loud as it was.
    pub fn set_log_volume(&self, on: bool) {
        if self.status.log_volume.swap(on, Ordering::Relaxed) != on {
            let v = self.volume();
            self.status.volume.store(if on { v.cbrt() } else { v.powi(3) }.to_bits(), Ordering::Relaxed);
        }
        self.send(AudioCmd::Volume(self.volume()));
    }

    pub fn set_crossfade(&self, secs: u32) {
        self.status.crossfade_ms.store(secs * 1000, Ordering::Relaxed);
    }

    /// Takes effect at once, gliding there. `no_clip` turns everything down by the
    /// curve's highest boost, leaving room for it in loud songs.
    pub fn set_eq(&self, on: bool, gains: &eq::Gains, no_clip: bool) {
        self.status.eq.set(on, gains, no_clip);
    }

    /// Takes effect at once; the pitch goes with it.
    pub fn set_speed(&self, speed: f32) {
        self.status.speed.set(speed);
    }

    /// Automix's handoff shape for the crossfade (see `Ramp::MixIn`).
    pub fn set_automix(&self, on: bool) {
        self.status.automix.store(on, Ordering::Relaxed);
    }

    pub fn set_volume(&self, v: f32) {
        self.status.volume.store(v.to_bits(), Ordering::Relaxed);
        self.send(AudioCmd::Volume(v));
    }

    pub fn set_exclusive(&self, on: bool) {
        self.status.exclusive.store(on, Ordering::Relaxed);
        self.send(AudioCmd::SetExclusive(on));
    }

    pub fn set_crossfeed(&self, on: bool) {
        self.status.crossfeed.store(on, Ordering::Relaxed);
    }

    #[allow(dead_code)]
    pub fn queue_next(&self, generation: u64, decoder: TrackDecoder, shared: Arc<Shared>) {
        self.send(AudioCmd::QueueNext { generation, decoder, shared });
    }
}

/// A seek that needs a new decoder built over the stream buffer (off the audio thread).
struct SeekJob {
    shared: Arc<Shared>,
    pos: Duration,
    /// For a live seek (a jam): the host position and when it was, to catch up after the build.
    live: Option<(Duration, std::time::Instant)>,
    generation: u64,
    seek: u64,
}

/// Whether a seek in the playing decoder won't wait on the download, which would hold up the
/// device's callback (silence until it's there). Opus, HLS, a podcast feed's file and a
/// windowed file read at the new spot, so all of it has to be in memory. YouTube's AAC file
/// was read to its end to build its seekable decoder; a long (windowed) one, no longer all
/// in memory, may still wait.
/// Ported from `grapedjuice/ytm-rs` PR #1294 (`92722cc`, Bagas).
fn seeks_without_waiting(s: &Shared) -> bool {
    !(matches!(s.format, crate::stream::Format::Opus) || s.segments.is_some() || s.feed || s.windowed()) || s.is_complete()
}

/// Build a decoder for `j` (it may wait for the download) and hand it to the audio thread.
/// `pending`: the seek asked for since, if any.
fn build_seek(mut j: SeekJob, pending: &std::sync::Mutex<Option<SeekJob>>, tx: &Sender<AudioCmd>, events: &Sender<AudioEvent>) {
    let seekable = !j.pos.is_zero();
    let decoder = stream::decoder(j.shared.clone(), seekable);
    // That may have waited a long time (the download, the index). A seek in the same song
    // asked for meanwhile takes this decoder, which can go anywhere, rather than have it
    // dropped as stale and another built.
    if seekable && decoder.is_ok() {
        let mut next = pending.lock().unwrap_or_else(|e| e.into_inner());
        if next.as_ref().is_some_and(|n| n.generation == j.generation && !n.pos.is_zero()) {
            j = next.take().unwrap();
        }
    }
    let SeekJob { shared, pos, live, generation, seek } = j;
    let res = decoder.map_err(|e| e.to_string()).and_then(|mut d| {
        // Building it may have waited for the download: catch up.
        let pos = live.map_or(pos, |(p, at)| p + at.elapsed());
        if seekable {
            rodio::Source::try_seek(&mut d, pos).map_err(|e| e.to_string())?;
        }
        Ok((d, pos))
    });
    match res {
        Ok((decoder, pos)) => {
            let _ = tx.send(AudioCmd::Replace { generation, seek, decoder, at: pos, seekable });
        }
        Err(e) => match shared.error() {
            Some(reason) => {
                let _ = events.send(AudioEvent::Interrupted { generation, at: pos, reason });
            }
            None => {
                let _ = events.send(AudioEvent::Error(format!("Seek failed: {e}")));
            }
        },
    }
}

/// A hook preview's sound: fades in, and out after `crate::hook::PREVIEW_SECS` or once `stop` is set.
/// Ported from `grapedjuice/ytm-rs` (Aeri) PR `#1077` (commit `6a6d49b`).
struct PreviewSource {
    inner: TrackDecoder,
    stop: Arc<AtomicBool>,
    /// Its normalization, `f32` bits: the setting can change while it plays.
    gain: Arc<AtomicU32>,
    /// Samples played, and how many make the fade and the whole preview.
    at: u64,
    fade: u64,
    end: u64,
    /// Where the fade out started, once it has.
    out_at: Option<u64>,
}

const PREVIEW_FADE: Duration = Duration::from_millis(250);

impl PreviewSource {
    fn new(inner: TrackDecoder, stop: Arc<AtomicBool>, gain: Arc<AtomicU32>) -> Self {
        let per_sec = rodio::Source::sample_rate(&inner).get() as u64 * rodio::Source::channels(&inner).get() as u64;
        let fade = per_sec * PREVIEW_FADE.as_millis() as u64 / 1000;
        Self { inner, stop, gain, at: 0, fade, end: per_sec * crate::hook::PREVIEW_SECS as u64, out_at: None }
    }
}

impl Iterator for PreviewSource {
    type Item = rodio::Sample;

    fn next(&mut self) -> Option<rodio::Sample> {
        if self.out_at.is_none() && (self.at + self.fade >= self.end || self.stop.load(Ordering::Relaxed)) {
            self.out_at = Some(self.at);
        }
        let out = self.out_at.map_or(1.0, |from| 1.0 - (self.at - from) as f32 / self.fade.max(1) as f32);
        if out <= 0.0 {
            return None;
        }
        let into = (self.at as f32 / self.fade.max(1) as f32).min(1.0);
        self.at += 1;
        let gain = f32::from_bits(self.gain.load(Ordering::Relaxed));
        self.inner.next().map(|x| x * gain * into * out)
    }
}

impl rodio::Source for PreviewSource {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }
    fn channels(&self) -> rodio::ChannelCount {
        self.inner.channels()
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        self.inner.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

/// A hook preview playing, on a player of its own beside the song's.
struct Preview {
    player: Player,
    stop: Arc<AtomicBool>,
    gain: Arc<AtomicU32>,
    shared: Arc<Shared>,
    /// It paused the song, which plays again once it's over.
    paused_song: bool,
}

impl Preview {
    /// Fades it out (it goes once quiet: `leaving`).
    fn end(self, leaving: &mut Vec<(Player, Arc<Shared>)>) -> bool {
        self.stop.store(true, Ordering::Relaxed);
        leaving.push((self.player, self.shared));
        self.paused_song
    }
}

/// Stops the hook previews at once, the one playing and those fading out: their device is gone.
fn drop_previews(preview: &mut Option<Preview>, leaving: &mut Vec<(Player, Arc<Shared>)>, status: &AudioStatus) {
    for (p, s) in preview.take().map(|p| (p.player, p.shared)).into_iter().chain(leaving.drain(..)) {
        p.stop();
        s.cancel();
    }
    status.previewing.store(false, Ordering::Relaxed);
}

/// A song fading out under the next one, kept until it's silent.
struct Fading {
    player: Player,
    /// Where the fading song is up to, on its own clock (see `Tempo`).
    song_ms: Arc<AtomicU64>,
    shared: Option<Arc<Shared>>,
    out: Arc<AtomicU32>,
    /// Still at full volume, waiting for the next song to start (as Morphe does): when
    /// that was asked for, and how much of this song was left then.
    waiting: Option<(Instant, Option<Duration>)>,
    /// The song ended on its own rather than being skipped: this handoff gets the whole
    /// musical phrase.
    natural: bool,
}

impl Fading {
    /// Start the fade-out, over what's left of the song if that's shorter. Returns its length.
    fn start(&mut self, crossfade: u32, automix: bool) -> u32 {
        let left = self.waiting.take().and_then(|(at, left)| Some(left?.saturating_sub(at.elapsed())));
        let len = crossfade.min(left.map_or(u32::MAX, |l| l.as_millis() as u32)).max(QUICK_FADE_MS);
        self.out.store(len | if automix { AUTOMIX_FADE } else { 0 }, Ordering::Relaxed);
        len
    }
}

impl Drop for Fading {
    fn drop(&mut self) {
        if let Some(s) = &self.shared {
            s.cancel();
        }
    }
}

/// Fade-outs shorter than this would click: a crossfade cut short by another skip, or
/// one too close to the end of the song.
const QUICK_FADE_MS: u32 = 40;

/// How long a song keeps playing at full volume for the next one to load before it
/// fades out anyway.
const HANDOFF_WAIT: Duration = Duration::from_secs(3);

/// Automix counts its mix in bars of four beats: eight bars normally, sixteen on a song
/// long enough to hold them, and never more than 32 — nor longer than this, or than a
/// third of the song.
const AUTOMIX_BARS: f32 = 8.0;
const AUTOMIX_BARS_LONG: f32 = 16.0;
const AUTOMIX_MAX_BARS: f32 = 32.0;
const AUTOMIX_MAX_MS: u32 = 45_000;
const AUTOMIX_MIN_MS: u32 = 4_000;

/// How long the mix runs, in ms. Automix works it out from the bars and the tempo it
/// hears in the outgoing song; a plain crossfade uses its setting.
fn mix_ms(status: &AudioStatus, length: Option<Duration>) -> u32 {
    let crossfade = status.crossfade_ms.load(Ordering::Relaxed);
    if !status.automix.load(Ordering::Relaxed) {
        return crossfade;
    }
    let bpm = f32::from_bits(status.bpm.load(Ordering::Relaxed));
    if !(40.0..=240.0).contains(&bpm) {
        // Nothing to count bars with yet: the crossfade length stands in.
        return crossfade;
    }
    let bars = if length.is_some_and(|d| d >= Duration::from_secs(240)) { AUTOMIX_BARS_LONG } else { AUTOMIX_BARS };
    let ms = (bars.min(AUTOMIX_MAX_BARS) * 4.0 * 60_000.0 / bpm) as u32;
    let ms = ms.clamp(AUTOMIX_MIN_MS, AUTOMIX_MAX_MS);
    // A short song saves room for its own mix: a third of it at most.
    length.map_or(ms, |d| ms.min((d.as_millis() as u32 / 3).max(QUICK_FADE_MS)))
}

/// Gain for a volume slider position. Ears hear amplitude roughly logarithmically,
/// so on a linear slider nearly all the change is in its bottom few pixels; the cubic
/// curve (PulseAudio's) spreads it out: half way is -18 dB.
fn slider_gain(status: &AudioStatus, v: f32) -> f32 {
    if status.log_volume.load(Ordering::Relaxed) { v.powi(3) } else { v }
}

/// The level volume normalization brings songs to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Normalize {
    Off,
    /// YouTube's (and Spotify's) -14 LUFS.
    #[default]
    Normal,
    /// -19 LUFS, like Spotify's Quiet: more songs line up without being turned up.
    Quiet,
    /// -11 LUFS: louder target (+3 dB) for laptop speakers or noisy rooms.
    Loud,
}

impl Normalize {
    pub const ALL: [Self; 4] = [Self::Off, Self::Normal, Self::Quiet, Self::Loud];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Normal => "Normal (-14 LUFS)",
            Self::Quiet => "Quiet (-19 LUFS)",
            Self::Loud => "Loud (-11 LUFS)",
        }
    }

    /// As saved: "1" and "0" are what the on/off switch saved before.
    pub fn key(self) -> &'static str {
        match self {
            Self::Off => "0",
            Self::Normal => "1",
            Self::Quiet => "quiet",
            Self::Loud => "loud",
        }
    }

    pub fn from_key(key: &str) -> Self {
        Self::ALL.into_iter().find(|l| l.key() == key).unwrap_or_default()
    }

    fn from_u8(v: u8) -> Self {
        Self::ALL.get(v as usize).copied().unwrap_or(Self::Off)
    }

    /// The level, in dB from YouTube's -14 LUFS target.
    fn offset_db(self) -> f32 {
        match self {
            Self::Quiet => -5.0,
            Self::Loud => 3.0,
            _ => 0.0,
        }
    }
}

/// The most normalization turns a quiet song up. Past this the limiter would be holding
/// it down all the time, which flattens it.
const MAX_BOOST_DB: f32 = 6.0;

/// What volume normalization does to a song, in dB: brings it from the loudness YouTube
/// measured to the level picked, turning loud songs down and quiet ones up (up to
/// `MAX_BOOST_DB`; the limiter keeps their peaks from clipping). None when it leaves it
/// as it is: off, or no loudness figure (yt-dlp's streams, podcast feeds).
fn norm_db(status: &AudioStatus, shared: Option<&Shared>) -> Option<f32> {
    let level = Normalize::from_u8(status.normalize.load(Ordering::Relaxed));
    if level == Normalize::Off {
        return None;
    }
    Some((level.offset_db() - shared?.loudness_db?).min(MAX_BOOST_DB))
}

fn norm_gain(status: &AudioStatus, shared: Option<&Shared>) -> f32 {
    let base = norm_db(status, shared).map_or(1.0, |db| 10f32.powf(db / 20.0));
    let preamp_db = f32::from_bits(status.preamp_db.load(Ordering::Relaxed));
    let preamp = if preamp_db.is_finite() && preamp_db != 0.0 {
        10f32.powf(preamp_db / 20.0)
    } else {
        1.0
    };
    base * preamp
}

/// Keeps what normalization does to the playing song, for the UI to show.
fn show_norm(status: &AudioStatus, shared: Option<&Shared>) {
    let ndb = norm_db(status, shared);
    let preamp_db = f32::from_bits(status.preamp_db.load(Ordering::Relaxed));
    let total_db = match ndb {
        Some(db) => Some(db + if preamp_db.is_finite() { preamp_db } else { 0.0 }),
        None => if preamp_db.is_finite() && preamp_db.abs() > 0.01 { Some(preamp_db) } else { None },
    };
    status.norm_db.store(total_db.unwrap_or(f32::NAN).to_bits(), Ordering::Relaxed);
}

/// Lock-free real-time output sink backed by `cpal` (or WASAPI exclusive `IAudioClient`)
/// and an `rtrb` SPSC ring buffer. The OS audio callback/render thread performs zero
/// heap allocations and zero mutex locks.
struct LockFreeSink {
    _stream: Option<rodio::cpal::Stream>,
    stop: Arc<AtomicBool>,
    feeder: Option<std::thread::JoinHandle<()>>,
    render: Option<std::thread::JoinHandle<()>>,
}

#[cfg(target_os = "windows")]
type ExclusiveOpen = Result<(LockFreeSink, u32, u32), (String, Bridge)>;

impl LockFreeSink {
    fn open(
        device: &rodio::cpal::Device,
        bridge: Bridge,
        status: Arc<AudioStatus>,
        on_error: impl FnMut(rodio::cpal::StreamError) + Send + 'static,
        exclusive: bool,
    ) -> Result<(Self, u32, u32), String> {
        #[cfg(target_os = "windows")]
        let bridge = if exclusive {
            match Self::open_wasapi_exclusive(bridge, status.clone()) {
                Ok(Ok(res)) => {
                    status.exclusive.store(true, Ordering::Relaxed);
                    return Ok(res);
                }
                Ok(Err((e, returned_bridge))) => {
                    log::warn!("WASAPI exclusive mode unavailable ({e}); falling back to shared mode");
                    returned_bridge
                }
                Err(e) => return Err(e),
            }
        } else {
            bridge
        };
        #[cfg(not(target_os = "windows"))]
        let _ = exclusive;

        status.exclusive.store(false, Ordering::Relaxed);
        let chosen = device.default_output_config().map_err(|e| e.to_string())?;

        let dev_rate = chosen.sample_rate();
        let dev_channels = chosen.channels();
        let sample_format = chosen.sample_format();
        let config: rodio::cpal::StreamConfig = chosen.into();
        let buffer_ms = match config.buffer_size {
            rodio::cpal::BufferSize::Fixed(n) => n as u64 * 1000 / dev_rate.max(1) as u64,
            rodio::cpal::BufferSize::Default => 0,
        };

        // ~75 ms lock-free SPSC ring buffer capacity paired with high-res waitable timer
        // pacing on Windows for snappy seek/lyric/pause response without underruns.
        let cap = ((dev_rate as usize) * (dev_channels as usize) * 3 / 40).max(4096);
        let (mut producer, mut consumer) = rtrb::RingBuffer::<f32>::new(cap);

        let stream = match sample_format {
            rodio::cpal::SampleFormat::F32 => device
                .build_output_stream(
                    &config,
                    move |data: &mut [f32], _| fill_f32(data, &mut consumer),
                    on_error,
                    None,
                )
                .map_err(|e| e.to_string())?,
            rodio::cpal::SampleFormat::I16 => device
                .build_output_stream(
                    &config,
                    move |data: &mut [i16], _| fill_i16(data, &mut consumer),
                    on_error,
                    None,
                )
                .map_err(|e| e.to_string())?,
            rodio::cpal::SampleFormat::U16 => device
                .build_output_stream(
                    &config,
                    move |data: &mut [u16], _| fill_u16(data, &mut consumer),
                    on_error,
                    None,
                )
                .map_err(|e| e.to_string())?,
            other => return Err(format!("unsupported sample format: {other:?}")),
        };
        stream.play().map_err(|e| e.to_string())?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let bridge_channels = rodio::Source::channels(&bridge).get();
        let bridge_rate = rodio::Source::sample_rate(&bridge).get();
        let feeder = std::thread::Builder::new()
            .name("audio-feeder".into())
            .spawn(move || {
                if bridge_channels == dev_channels && bridge_rate == dev_rate {
                    pump_samples(bridge, &mut producer, &stop_flag, &status);
                } else {
                    let resampled = rodio::source::UniformSourceIterator::new(
                        bridge,
                        std::num::NonZero::new(dev_channels.max(1)).unwrap(),
                        std::num::NonZero::new(dev_rate.max(1)).unwrap(),
                    );
                    pump_samples(resampled, &mut producer, &stop_flag, &status);
                }
            })
            .map_err(|e| e.to_string())?;

        Ok((Self { _stream: Some(stream), stop, feeder: Some(feeder), render: None }, dev_rate, buffer_ms as u32))
    }

    /// Candidate DAC sample rates for WASAPI Exclusive negotiation, trying `preferred`
    /// first so playback avoids resampling whenever the device supports the source rate.
    #[cfg(any(target_os = "windows", test))]
    fn exclusive_rate_candidates(preferred: u32) -> Vec<u32> {
        let mut rates = Vec::with_capacity(7);
        if preferred >= 8_000 {
            rates.push(preferred);
        }
        for r in [48_000u32, 44_100, 96_000, 88_200, 192_000, 176_400] {
            if !rates.contains(&r) {
                rates.push(r);
            }
        }
        rates
    }

    #[cfg(target_os = "windows")]
    fn open_wasapi_exclusive(bridge: Bridge, status: Arc<AudioStatus>) -> Result<ExclusiveOpen, String> {
        use windows::Win32::Media::Audio::{
            AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, IAudioClient, IAudioRenderClient,
            IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, eConsole, eRender,
        };
        use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
        use windows::Win32::System::Threading::{
            CreateEventW, GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL, WaitForSingleObject,
        };

        const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
        const WAVE_FORMAT_PCM: u16 = 0x0001;
        const AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED: i32 = -2004287463; // 0x88890019

        let bridge_channels = rodio::Source::channels(&bridge).get().clamp(1, 2);
        let bridge_rate = rodio::Source::sample_rate(&bridge).get().max(44_100);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_render = stop.clone();

        let (ready_tx, ready_rx) = crossbeam_channel::bounded::<Result<(rtrb::Producer<f32>, u32, u32), String>>(1);

        let render_res = std::thread::Builder::new()
            .name("bitchord-wasapi-exclusive".into())
            .spawn(move || {
                struct ComGuard;
                impl Drop for ComGuard {
                    fn drop(&mut self) {
                        unsafe { CoUninitialize() };
                    }
                }
                if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_err() {
                    let _ = ready_tx.send(Err("CoInitializeEx failed".into()));
                    return;
                }
                let _com = ComGuard;
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
                }

                struct ExclusiveInit {
                    client: IAudioClient,
                    render_client: IAudioRenderClient,
                    event: windows::Win32::Foundation::HANDLE,
                    buf_frames: u32,
                    is_float: bool,
                    active_rate: u32,
                    buf_ms: u32,
                }
                let init_client = || -> Result<ExclusiveInit, String> {
                    let enumerator: IMMDeviceEnumerator =
                        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(|e| e.to_string())?;
                    let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }.map_err(|e| e.to_string())?;
                    let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(|e| e.to_string())?;

                    let make_fmt = |rate: u32, float: bool| -> WAVEFORMATEX {
                        let bits = if float { 32u16 } else { 16u16 };
                        let block_align = bridge_channels * (bits / 8);
                        WAVEFORMATEX {
                            wFormatTag: if float { WAVE_FORMAT_IEEE_FLOAT } else { WAVE_FORMAT_PCM },
                            nChannels: bridge_channels,
                            nSamplesPerSec: rate,
                            nAvgBytesPerSec: rate * block_align as u32,
                            nBlockAlign: block_align,
                            wBitsPerSample: bits,
                            cbSize: 0,
                        }
                    };

                    let mut negotiated = None;
                    for rate in Self::exclusive_rate_candidates(bridge_rate) {
                        let fmt_f32 = make_fmt(rate, true);
                        let fmt_i16 = make_fmt(rate, false);
                        if unsafe { client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &fmt_f32, None) }.is_ok() {
                            negotiated = Some((fmt_f32, true, rate));
                            break;
                        }
                        if unsafe { client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &fmt_i16, None) }.is_ok() {
                            negotiated = Some((fmt_i16, false, rate));
                            break;
                        }
                    }
                    let Some((fmt, is_float, active_rate)) = negotiated else {
                        return Err(format!("device rejected exclusive {bridge_rate}Hz/{bridge_channels}ch"));
                    };
                    if active_rate != bridge_rate {
                        log::info!("wasapi exclusive: preferred {bridge_rate}Hz unsupported, using {active_rate}Hz");
                    }

                    let mut default_period = 0i64;
                    let mut min_period = 0i64;
                    unsafe { client.GetDevicePeriod(Some(&mut default_period), Some(&mut min_period)) }.map_err(|e| e.to_string())?;
                    let period = min_period.max(100_000); // >= 10 ms

                    let hr = unsafe {
                        client.Initialize(
                            AUDCLNT_SHAREMODE_EXCLUSIVE,
                            AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                            period,
                            period,
                            &fmt,
                            None,
                        )
                    };
                    let (client, buf_frames) = if let Err(e) = hr {
                        if e.code().0 == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED {
                            let aligned_frames = unsafe { client.GetBufferSize() }.map_err(|e| e.to_string())?;
                            let aligned_period = ((aligned_frames as f64 * 10_000_000.0) / active_rate as f64).round() as i64;
                            let client2: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(|e| e.to_string())?;
                            unsafe {
                                client2.Initialize(
                                    AUDCLNT_SHAREMODE_EXCLUSIVE,
                                    AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                                    aligned_period,
                                    aligned_period,
                                    &fmt,
                                    None,
                                )
                            }
                            .map_err(|e| e.to_string())?;
                            let frames = unsafe { client2.GetBufferSize() }.map_err(|e| e.to_string())?;
                            (client2, frames)
                        } else {
                            return Err(e.to_string());
                        }
                    } else {
                        let frames = unsafe { client.GetBufferSize() }.map_err(|e| e.to_string())?;
                        (client, frames)
                    };

                    let event = unsafe { CreateEventW(None, false, false, None) }.map_err(|e| e.to_string())?;
                    if let Err(e) = unsafe { client.SetEventHandle(event) } {
                        unsafe { let _ = windows::Win32::Foundation::CloseHandle(event); }
                        return Err(e.to_string());
                    }
                    let render_client: IAudioRenderClient = match unsafe { client.GetService() } {
                        Ok(r) => r,
                        Err(e) => {
                            unsafe { let _ = windows::Win32::Foundation::CloseHandle(event); }
                            return Err(e.to_string());
                        }
                    };
                    if let Err(e) = unsafe { client.Start() } {
                        unsafe { let _ = windows::Win32::Foundation::CloseHandle(event); }
                        return Err(e.to_string());
                    }
                    let buf_ms = (buf_frames as u64 * 1000 / active_rate.max(1) as u64) as u32;
                    Ok(ExclusiveInit { client, render_client, event, buf_frames, is_float, active_rate, buf_ms })
                };

                let (ExclusiveInit { client, render_client, event, buf_frames, is_float, .. }, mut consumer) = match init_client() {
                    Ok(v) => {
                        let cap = ((v.active_rate as usize) * (bridge_channels as usize) * 3 / 40).max(4096);
                        let (producer, consumer) = rtrb::RingBuffer::<f32>::new(cap);
                        let _ = ready_tx.send(Ok((producer, v.active_rate, v.buf_ms)));
                        (v, consumer)
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };

                let ch = bridge_channels as usize;
                while !stop_render.load(Ordering::Acquire) {
                    let wait = unsafe { WaitForSingleObject(event, 100) };
                    if stop_render.load(Ordering::Acquire) {
                        break;
                    }
                    if wait != windows::Win32::Foundation::WAIT_OBJECT_0 {
                        continue;
                    }
                    let Ok(ptr) = (unsafe { render_client.GetBuffer(buf_frames) }) else {
                        break;
                    };
                    let total = buf_frames as usize * ch;
                    if ptr.is_null() || total == 0 {
                        let _ = unsafe { render_client.ReleaseBuffer(0, 0) };
                        continue;
                    }
                    if is_float {
                        let slice = unsafe { std::slice::from_raw_parts_mut(ptr as *mut f32, total) };
                        fill_f32(slice, &mut consumer);
                    } else {
                        let slice = unsafe { std::slice::from_raw_parts_mut(ptr as *mut i16, total) };
                        fill_i16(slice, &mut consumer);
                    }
                    if unsafe { render_client.ReleaseBuffer(buf_frames, 0) }.is_err() {
                        break;
                    }
                }
                unsafe {
                    let _ = client.Stop();
                    let _ = windows::Win32::Foundation::CloseHandle(event);
                }
            });
        let render = match render_res {
            Ok(h) => h,
            Err(e) => return Ok(Err((e.to_string(), bridge))),
        };

        let (mut producer, dev_rate, buffer_ms) = match ready_rx.recv() {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                stop.store(true, Ordering::Release);
                let _ = render.join();
                return Ok(Err((e, bridge)));
            }
            Err(e) => {
                stop.store(true, Ordering::Release);
                let _ = render.join();
                return Ok(Err((e.to_string(), bridge)));
            }
        };

        let stop_flag = stop.clone();
        let feeder_res = std::thread::Builder::new()
            .name("audio-feeder".into())
            .spawn(move || {
                if dev_rate != bridge_rate {
                    let resampled = rodio::source::UniformSourceIterator::new(
                        bridge,
                        rodio::ChannelCount::new(bridge_channels).unwrap_or(rodio::ChannelCount::new(2).unwrap()),
                        rodio::SampleRate::new(dev_rate).unwrap_or(rodio::SampleRate::new(48_000).unwrap()),
                    );
                    pump_samples(resampled, &mut producer, &stop_flag, &status);
                } else {
                    pump_samples(bridge, &mut producer, &stop_flag, &status);
                }
            });
        let feeder = match feeder_res {
            Ok(h) => h,
            Err(e) => {
                stop.store(true, Ordering::Release);
                let _ = render.join();
                return Err(e.to_string());
            }
        };

        Ok(Ok((Self { _stream: None, stop, feeder: Some(feeder), render: Some(render) }, dev_rate, buffer_ms)))
    }
}

impl Drop for LockFreeSink {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.render.take() {
            let _ = h.join();
        }
        if let Some(h) = self.feeder.take() {
            let _ = h.join();
        }
    }
}

#[cfg(windows)]
struct HiResTimer {
    handle: windows::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl HiResTimer {
    fn new() -> Option<Self> {
        use windows::Win32::System::Threading::{CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW};
        const TIMER_ALL_ACCESS: u32 = 0x001F_0003;
        let handle = unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            )
        }.ok()?;
        (!handle.is_invalid()).then_some(Self { handle })
    }

    fn sleep_2ms(&self) {
        use windows::Win32::System::Threading::{SetWaitableTimer, WaitForSingleObject};
        // Relative time in 100-ns intervals (negative = relative): -20_000 = 2 ms.
        let due: i64 = -20_000;
        let ok = unsafe { SetWaitableTimer(self.handle, &due, 0, None, None, false) }.is_ok();
        if ok {
            unsafe {
                let _ = WaitForSingleObject(self.handle, 20);
            }
        } else {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

#[cfg(windows)]
impl Drop for HiResTimer {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

fn pump_samples(mut source: impl Iterator<Item = f32>, producer: &mut rtrb::Producer<f32>, stop: &AtomicBool, status: &AudioStatus) {
    let mut scratch = [0.0f32; 2048];
    #[cfg(windows)]
    let timer = HiResTimer::new();
    let mut silent_chunks: u32 = 0;
    while !stop.load(Ordering::Acquire) {
        let playing = status.playing.load(Ordering::Relaxed);
        if !playing {
            silent_chunks = silent_chunks.saturating_add(1);
            if silent_chunks > 10 {
                // Park feeder while paused so it burns ~0% CPU instead of pumping silence.
                std::thread::sleep(Duration::from_millis(25));
                continue;
            }
        } else {
            silent_chunks = 0;
        }
        let avail = producer.slots().min(scratch.len());
        if avail < 256 {
            #[cfg(windows)]
            if let Some(t) = &timer {
                t.sleep_2ms();
                continue;
            }
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        for s in &mut scratch[..avail] {
            *s = source.next().unwrap_or(0.0);
        }
        if let Ok(mut chunk) = producer.write_chunk(avail) {
            let (first, second) = chunk.as_mut_slices();
            let n1 = first.len();
            first.copy_from_slice(&scratch[..n1]);
            if !second.is_empty() {
                second.copy_from_slice(&scratch[n1..avail]);
            }
            chunk.commit_all();
        }
    }
}

fn fill_f32(data: &mut [f32], consumer: &mut rtrb::Consumer<f32>) {
    let mut written = 0;
    let avail = consumer.slots().min(data.len());
    if avail > 0
        && let Ok(chunk) = consumer.read_chunk(avail) {
            let (first, second) = chunk.as_slices();
            let n1 = first.len();
            data[..n1].copy_from_slice(first);
            if !second.is_empty() {
                data[n1..n1 + second.len()].copy_from_slice(second);
            }
            written = n1 + second.len();
            chunk.commit_all();
        }
    if written < data.len() {
        data[written..].fill(0.0);
    }
}

fn fill_i16(data: &mut [i16], consumer: &mut rtrb::Consumer<f32>) {
    let mut written = 0;
    let avail = consumer.slots().min(data.len());
    if avail > 0
        && let Ok(chunk) = consumer.read_chunk(avail) {
            let (first, second) = chunk.as_slices();
            for (dst, &src) in data[..first.len()].iter_mut().zip(first) {
                let s = if src.is_finite() { src.clamp(-1.0, 1.0) } else { 0.0 };
                *dst = (s * i16::MAX as f32) as i16;
            }
            let n1 = first.len();
            for (dst, &src) in data[n1..n1 + second.len()].iter_mut().zip(second) {
                let s = if src.is_finite() { src.clamp(-1.0, 1.0) } else { 0.0 };
                *dst = (s * i16::MAX as f32) as i16;
            }
            written = n1 + second.len();
            chunk.commit_all();
        }
    if written < data.len() {
        data[written..].fill(0);
    }
}

fn fill_u16(data: &mut [u16], consumer: &mut rtrb::Consumer<f32>) {
    let mut written = 0;
    let avail = consumer.slots().min(data.len());
    if avail > 0
        && let Ok(chunk) = consumer.read_chunk(avail) {
            let (first, second) = chunk.as_slices();
            for (dst, &src) in data[..first.len()].iter_mut().zip(first) {
                let s = if src.is_finite() { src.clamp(-1.0, 1.0) } else { 0.0 };
                *dst = ((s * 0.5 + 0.5) * u16::MAX as f32) as u16;
            }
            let n1 = first.len();
            for (dst, &src) in data[n1..n1 + second.len()].iter_mut().zip(second) {
                let s = if src.is_finite() { src.clamp(-1.0, 1.0) } else { 0.0 };
                *dst = ((s * 0.5 + 0.5) * u16::MAX as f32) as u16;
            }
            written = n1 + second.len();
            chunk.commit_all();
        }
    if written < data.len() {
        data[written..].fill(u16::MAX / 2);
    }
}

/// The output device. Players play into a mixer of our own that the device pulls
/// from, so when the device goes away (Bluetooth headphones disconnecting) or the
/// default changes (them reconnecting), a new one carries on from the same samples
/// without touching the players or the songs in them.
struct Output {
    mixer: Mixer,
    /// Our mixer's output while no device has it; the device's `Bridge` holds it.
    slot: Arc<std::sync::Mutex<Option<MixerSource>>>,
    sink: Option<LockFreeSink>,
    /// The device in use (cpal's id), to notice the default changing.
    device: Option<String>,
    /// The device the user picked; the default stands in while it's not connected.
    preferred: Option<String>,
    /// Set by the device's error callback.
    lost: Arc<AtomicBool>,
    checked: Instant,
    exclusive: bool,
}

impl Output {
    /// Doesn't open the device: the first song does. Also whether there's one to open.
    fn new(preferred: Option<String>) -> (Self, bool) {
        // Mix at the device's own format, so the usual case needs no conversion.
        let device = target(preferred.as_deref());
        let found = device.is_some();
        let config = device.and_then(|d| d.default_output_config().ok());
        let channels = config.as_ref().and_then(|c| std::num::NonZero::new(c.channels())).unwrap_or(std::num::NonZero::new(2).unwrap());
        let rate = config.as_ref().and_then(|c| std::num::NonZero::new(c.sample_rate())).unwrap_or(std::num::NonZero::new(48_000).unwrap());
        let (mixer, source) = rodio::mixer::mixer(channels, rate);
        let lost = Arc::new(AtomicBool::new(false));
        (Self { mixer, slot: Arc::new(std::sync::Mutex::new(Some(source))), sink: None, device: None, preferred, lost, checked: Instant::now(), exclusive: false }, found)
    }

    /// Opens the picked device, or the default one. False if there's none to open.
    fn open(&mut self, tx: Sender<AudioCmd>, status: &Arc<AudioStatus>) -> bool {
        // The old device's stream gives our mixer back when it's dropped.
        self.sink = None;
        self.device = None;
        self.checked = Instant::now();
        let Some(device) = target(self.preferred.as_deref()) else {
            return false;
        };
        let id = device.id().map(|i| i.to_string()).ok();
        let lost = self.lost.clone();
        lost.store(false, Ordering::Relaxed);
        let on_error = move |e: rodio::cpal::StreamError| {
            log::warn!("audio: output device error: {e}");
            if !lost.swap(true, Ordering::Relaxed) {
                let _ = tx.send(AudioCmd::DeviceLost);
            }
        };
        // A stream that failed on its own hands the mixer back as its thread exits,
        // which can be just after it reported the error.
        let waited = Instant::now();
        let source = loop {
            if let Some(source) = self.slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                break source;
            }
            if waited.elapsed() > Duration::from_secs(1) {
                log::warn!("audio: mixer still held by the old device");
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let channels = rodio::Source::channels(&source).get();
        let rate = rodio::Source::sample_rate(&source).get();
        // Here, after the mixer, so one equalizer covers both songs in a crossfade and
        // a new song or a seek doesn't restart it.
        let eq = eq::Eq::new(status.eq.clone(), rate, channels);
        let limiter = limiter::Limiter::new(status.limit.clone(), rate, channels);
        let vocal = vocal::VocalFilter::new(rate);
        let bridge = Bridge {
            inner: Some(source),
            slot: self.slot.clone(),
            channels,
            n: 0,
            vocal,
            karaoke: status.karaoke.clone(),
            buf_r: 0.0,
            buf_valid: false,
            eq,
            limiter,
        };
        let (sink, dev_rate, buffer_ms) = match LockFreeSink::open(&device, bridge, status.clone(), on_error, self.exclusive) {
            Ok(ok) => ok,
            Err(e) => {
                log::warn!("audio: couldn't open the output device: {e}");
                return false;
            }
        };
        status.latency_ms.store(buffer_ms + 75 + limiter::LOOKAHEAD_MS, Ordering::Relaxed);
        status.output_rate_hz.store(dev_rate, Ordering::Relaxed);
        log::info!("audio: lock-free cpal+rtrb output device {:?} at {} Hz", id, dev_rate);
        self.sink = Some(sink);
        self.device = id;
        true
    }

    /// Whether the device to play through (the picked one if it's connected, else the
    /// default) differs from the one in use.
    fn default_changed(&mut self) -> bool {
        self.checked = Instant::now();
        let want = target(self.preferred.as_deref()).and_then(|d| d.id().ok()).map(|i| i.to_string());
        want.is_some() && want != self.device
    }
}

/// Empties the player without waiting on the device. rodio's `clear` waits for the device
/// to skip what's in it, which never happens while the device is let go (a song paused that
/// long), nor while a device that's gone still looks open (until `DeviceLost` arrives): a new
/// player instead, at the same volume and paused, as `clear` leaves it. The old one's song
/// ends the next time the mixer is pulled.
fn clear(player: &mut Player, output: &Output) {
    let fresh = Player::connect_new(&output.mixer);
    fresh.set_volume(player.volume());
    fresh.pause();
    *player = fresh;
}

/// The picked device if it's connected, else the system default.
fn target(preferred: Option<&str>) -> Option<rodio::cpal::Device> {
    let host = rodio::cpal::default_host();
    if let Some(want) = preferred
        && let Some(d) = host.output_devices().ok().and_then(|mut all| all.find(|d| d.id().is_ok_and(|i| i.to_string() == want)))
    {
        return Some(d);
    }
    host.default_output_device()
}

/// An output device to offer in settings.
#[derive(Clone, PartialEq)]
pub struct OutputDevice {
    /// cpal's id: stable across reconnects.
    pub id: String,
    pub name: String,
}

/// The connected output devices, by the names Windows' sound settings show.
pub fn output_devices() -> Vec<OutputDevice> {
    let Ok(all) = rodio::cpal::default_host().output_devices() else { return Vec::new() };
    let mut out: Vec<OutputDevice> = all
        .filter_map(|d| {
            let id = d.id().ok()?.to_string();
            let desc = d.description().ok()?;
            // "Speakers (Realtek(R) Audio)" rather than just "Speakers".
            let name = desc.extended().first().cloned().unwrap_or_else(|| desc.name().to_owned());
            Some(OutputDevice { id, name })
        })
        .collect();
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

/// Our mixer's output, as a source in the device's mixer. Never ends, so the device
/// keeps it; gives the mixer back when the device's stream drops it.
struct Bridge {
    inner: Option<MixerSource>,
    slot: Arc<std::sync::Mutex<Option<MixerSource>>>,
    channels: u16,
    /// Samples handed out, to give the mixer back on a frame boundary (else the next
    /// device would get the channels swapped).
    n: u64,
    vocal: vocal::VocalFilter,
    karaoke: Arc<AtomicBool>,
    buf_r: f32,
    buf_valid: bool,
    /// The equalizer, shaping every sample on its way to the device.
    eq: eq::Eq,
    /// Last, after the volume, so it only acts on what would really clip.
    limiter: limiter::Limiter,
}

impl Iterator for Bridge {
    type Item = rodio::Sample;
    fn next(&mut self) -> Option<Self::Item> {
        let channel = (self.n % self.channels.max(1) as u64) as usize;
        self.n += 1;
        if self.channels == 2 {
            if self.buf_valid {
                self.buf_valid = false;
                let s = self.buf_r;
                return Some(self.limiter.process(self.eq.process(s, 1), 1));
            }
            let mut l = self.inner.as_mut().and_then(Iterator::next).unwrap_or(0.0);
            let mut r = self.inner.as_mut().and_then(Iterator::next).unwrap_or(0.0);
            if self.karaoke.load(Ordering::Relaxed) {
                (l, r) = self.vocal.process(l, r);
            }
            self.buf_r = r;
            self.buf_valid = true;
            return Some(self.limiter.process(self.eq.process(l, 0), 0));
        }
        let s = self.inner.as_mut().and_then(Iterator::next).unwrap_or(0.0);
        Some(self.limiter.process(self.eq.process(s, channel), channel))
    }
}

impl rodio::Source for Bridge {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> rodio::ChannelCount {
        self.inner.as_ref().map_or(std::num::NonZero::new(self.channels.max(1)).unwrap(), |s| s.channels())
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        self.inner.as_ref().map_or(std::num::NonZero::new(48_000).unwrap(), |s| s.sample_rate())
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        if let Some(mut source) = self.inner.take() {
            while !self.buf_valid && !self.n.is_multiple_of(self.channels.max(1) as u64) {
                source.next();
                self.n += 1;
            }
            *self.slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(source);
        }
    }
}

/// How often to look for a new default device while playing.
const DEVICE_CHECK: Duration = Duration::from_secs(1);

pub fn spawn(volume: f32, log_volume: bool, device: Option<String>, events: Sender<AudioEvent>, wake: impl Fn() + Send + 'static) -> AudioHandle {
    let (tx, rx) = unbounded();
    let status = Arc::new(AudioStatus::default());
    status.volume.store(volume.to_bits(), Ordering::Relaxed);
    status.log_volume.store(log_volume, Ordering::Relaxed);
    let st = status.clone();
    std::thread::Builder::new()
        .name("audio".into())
        .spawn({
            let tx = tx.clone();
            move || run(rx, tx, st, volume, device, events, wake)
        })
        .expect("spawn audio thread");
    AudioHandle { tx, status }
}

fn run(
    rx: Receiver<AudioCmd>,
    tx: Sender<AudioCmd>,
    status: Arc<AudioStatus>,
    volume: f32,
    device: Option<String>,
    events: Sender<AudioEvent>,
    wake: impl Fn(),
) {
    // An open device costs CPU even while silent, and keeps Windows awake: it waits for
    // the first song.
    let (mut output, found) = Output::new(device);
    if !found {
        let _ = events.send(AudioEvent::Error("No audio output device".into()));
        wake();
    }
    let mut player = Player::connect_new(&output.mixer);
    player.set_volume(slider_gain(&status, volume));
    // The playing source's fade-out control (see `Meter`).
    let mut fade_out = Arc::new(AtomicU32::new(0));
    // Songs fading out under the current one (more than one only for a moment).
    let mut fading: Vec<Fading> = Vec::new();
    // The hook preview playing (if any), and ones fading out.
    let mut preview: Option<Preview> = None;
    let mut leaving: Vec<(Player, Arc<Shared>)> = Vec::new();
    // Whether `Ending` went out for this generation.
    let mut ending_sent = false;
    // The playing song's length. Not `status.duration()` at a handoff: the UI has
    // already put the next song's there.
    let mut length: Option<Duration> = None;

    // Generation of the source currently in the player (0 = nothing loaded).
    let mut current: u64 = 0;
    let mut shared: Option<Arc<Shared>> = None;
    // Where the playing song is up to, on its own clock (see `Tempo`).
    let mut song_ms = Arc::new(AtomicU64::new(0));
    let song_pos = |ms: &AtomicU64| Duration::from_millis(ms.load(Ordering::Relaxed));
    let tempo = |decoder, from, ms: &Arc<AtomicU64>| tempo::Tempo::new(decoder, status.speed.clone(), from, ms.clone());
    // Whether the playing decoder can seek in place (it indexed the whole file).
    let mut seekable = false;
    // Latest seek; a slower, older seek's decoder must not land after a newer one.
    let mut seek_seq: u64 = 0;
    let seek_job: Arc<std::sync::Mutex<Option<SeekJob>>> = Default::default();
    let seek_busy = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // Dev hook: YTM_DEVICE_LOST=<secs> acts as if the output device disconnected that
    // long into the first song (the error callback firing for a device that's gone).
    let mut dev_lost = std::env::var("YTM_DEVICE_LOST").ok().and_then(|v| v.parse::<f32>().ok()).map(Duration::from_secs_f32);
    loop {
        // Poll while playing so the position stays fresh and the end is noticed; idle otherwise.
        let timeout = if ((current != 0 || !fading.is_empty()) && !player.is_paused()) || preview.is_some() || !leaving.is_empty() {
            Duration::from_millis(100)
        } else {
            Duration::from_secs(3600)
        };
        match rx.recv_timeout(timeout) {
            Ok(AudioCmd::Start { generation, decoder, shared: s, at }) => {
                if generation != status.wanted_gen.load(Ordering::Relaxed) {
                    log::debug!("audio: dropping stale generation {generation}");
                    continue;
                }
                log::debug!("audio: start generation {generation}");
                // Playing something calls off a preview, also one still on its way.
                status.preview_seq.fetch_add(1, Ordering::Relaxed);
                if let Some(p) = preview.take() {
                    p.end(&mut leaving);
                    status.previewing.store(false, Ordering::Relaxed);
                }
                if (output.sink.is_none() || output.default_changed()) && !output.open(tx.clone(), &status) {
                    let _ = events.send(AudioEvent::Error("No audio output device".into()));
                    wake();
                }
                clear(&mut player, &output);
                let gain = norm_gain(&status, Some(&s));
                show_norm(&status, Some(&s));
                log::info!("audio: loudness {:?} dB, normalization gain {gain:.3}", s.loudness_db);
                player.set_volume(slider_gain(&status, f32::from_bits(status.volume.load(Ordering::Relaxed))) * gain);
                // Fade in only over a song still playing, both over the same length.
                fading.retain(|f| {
                    if f.player.empty() {
                        if let Some(s) = &f.shared {
                            s.cancel();
                        }
                        false
                    } else {
                        true
                    }
                });
                let skip_len = status.crossfade_ms.load(Ordering::Relaxed);
                let natural_len = mix_ms(&status, length);
                let mut fade_in = 0;
                for f in fading.iter_mut().filter(|f| f.waiting.is_some()) {
                    // A song that ended on its own gets the full phrase; a skip stays quick.
                    fade_in = f.start(if f.natural { natural_len } else { skip_len }, status.automix.load(Ordering::Relaxed));
                    log::debug!("audio: crossfade into generation {generation} over {fade_in} ms");
                }
                fade_out = Arc::new(AtomicU32::new(0));
                let mix = fade_in > 0 && status.automix.load(Ordering::Relaxed);
                status.bpm.store(s.tempo.get().copied().flatten().unwrap_or(0.0).to_bits(), Ordering::Relaxed);
                status.mix_duration_ms.store(fade_in, Ordering::Relaxed);
                status.mix_active.store(mix, Ordering::Relaxed);
                status.mix_generation.store(generation, Ordering::Release);
                song_ms = Arc::new(AtomicU64::new(0));
                player.append(Meter::new(tempo(decoder, at, &song_ms), status.clone(), fade_in, fade_out.clone(), mix, s.tempo.clone()));
                player.play();
                // 0 means the stream didn't say; keep the length the UI already knows.
                if s.duration_ms > 0 {
                    status.duration_ms.store(s.duration_ms, Ordering::Relaxed);
                }
                length = status.duration();
                if let Some(old) = shared.replace(s.clone())
                    && !Arc::ptr_eq(&old, &s)
                {
                    old.cancel();
                }
                current = generation;
                seekable = !at.is_zero();
                ending_sent = false;
                status.stream_ms.store(s.duration_ms, Ordering::Relaxed);
                status.started_gen.store(generation, Ordering::Release);
                // The new song's needle, claimed before `playing`: the first sample from a
                // fresh decoder is a moment away, and until then the reader — the progress
                // bar, the party's announce — would take the song that just ended for this one.
                status.set_position(at.as_millis() as u64);
                status.playing.store(true, Ordering::Relaxed);
            }
            Ok(AudioCmd::Replace { generation, seek, decoder, at, seekable: s }) => {
                if generation != current || seek != seek_seq {
                    continue;
                }
                log::debug!("audio: seek to {at:?} via new decoder (seekable: {s})");
                seekable = s;
                ending_sent = false;
                let paused = player.is_paused();
                clear(&mut player, &output);
                fade_out = Arc::new(AtomicU32::new(0));
                let analysis = shared.as_ref().expect("a current generation has a stream").tempo.clone();
                song_ms = Arc::new(AtomicU64::new(0));
                player.append(Meter::new(tempo(decoder, at, &song_ms), status.clone(), 0, fade_out.clone(), false, analysis));
                if !paused {
                    player.play();
                }
                // Paused, nothing else tells the UI (and the system media controls) where it is now.
                status.set_position(at.as_millis() as u64);
                status.seek_revision.fetch_add(1, Ordering::Release);
                wake();
            }
            Ok(AudioCmd::Upgrade { generation, mut decoder, shared: s, at, sent_at, seekable: s_seekable }) => {
                if generation != current || generation != status.wanted_gen.load(Ordering::Relaxed) {
                    s.cancel();
                    continue;
                }
                let paused = player.is_paused();
                let mut aligned_at = at;
                if !paused && s_seekable {
                    let drift = sent_at.elapsed();
                    if drift > Duration::from_millis(15) {
                        aligned_at = at + drift;
                        let _ = rodio::Source::try_seek(&mut decoder, aligned_at);
                    }
                }
                log::debug!("audio: upgrade generation {generation} to hi-res stream at {aligned_at:?}");
                if (output.sink.is_none() || output.default_changed()) && !output.open(tx.clone(), &status) {
                    let _ = events.send(AudioEvent::Error("No audio output device".into()));
                    wake();
                }
                if !paused && !player.empty() {
                    // The YouTube copy fades out under the hi-res one, like a short crossfade.
                    fade_out.store(QUICK_FADE_MS, Ordering::Relaxed);
                    let old = std::mem::replace(&mut player, Player::connect_new(&output.mixer));
                    fading.push(Fading { player: old, song_ms: song_ms.clone(), shared: shared.take(), out: fade_out.clone(), waiting: None, natural: false });
                } else {
                    clear(&mut player, &output);
                    if let Some(old) = shared.take() {
                        old.cancel();
                    }
                }
                let gain = norm_gain(&status, Some(&s));
                show_norm(&status, Some(&s));
                log::info!("audio: hi-res loudness {:?} dB, normalization gain {gain:.3}", s.loudness_db);
                player.set_volume(slider_gain(&status, f32::from_bits(status.volume.load(Ordering::Relaxed))) * gain);
                fade_out = Arc::new(AtomicU32::new(0));
                let fade_in = if !paused { QUICK_FADE_MS } else { 0 };
                let analysis = s.tempo.clone();
                status.bpm.store(s.tempo.get().copied().flatten().unwrap_or(0.0).to_bits(), Ordering::Relaxed);
                song_ms = Arc::new(AtomicU64::new(0));
                player.append(Meter::new(tempo(decoder, aligned_at, &song_ms), status.clone(), fade_in, fade_out.clone(), false, analysis));
                if !paused {
                    player.play();
                }
                if s.duration_ms > 0 {
                    status.duration_ms.store(s.duration_ms, Ordering::Relaxed);
                }
                length = status.duration();
                if let Some(old) = shared.replace(s.clone())
                    && !Arc::ptr_eq(&old, &s)
                {
                    old.cancel();
                }
                seekable = s_seekable;
                ending_sent = false;
                status.stream_ms.store(s.duration_ms, Ordering::Relaxed);
                // The upgraded stream picks up at the same needle, not at the old one's
                // last reading.
                status.set_position(aligned_at.as_millis() as u64);
            }
            Ok(AudioCmd::QueueNext { generation, decoder, shared: s }) => {
                if current != 0 && !player.empty() {
                    let analysis = s.tempo.clone();
                    let next_ms = Arc::new(AtomicU64::new(0));
                    let next_fade = Arc::new(AtomicU32::new(0));
                    player.append(Meter::new(tempo(decoder, Duration::ZERO, &next_ms), status.clone(), 0, next_fade, false, analysis));
                    let _ = events.send(AudioEvent::GaplessAdvanced { generation });
                }
            }
            Ok(AudioCmd::Preview { seq, decoder, shared: s }) => {
                if seq != status.preview_seq.load(Ordering::Relaxed) {
                    s.cancel();
                    continue;
                }
                if (output.sink.is_none() || output.default_changed()) && !output.open(tx.clone(), &status) {
                    s.cancel();
                    continue;
                }
                // Pause the current song under the preview; one paused already stays so afterwards.
                let paused_song = match preview.take() {
                    Some(p) => p.end(&mut leaving),
                    None => current != 0 && !player.is_paused(),
                };
                if paused_song && !player.is_paused() {
                    player.pause();
                    fading.iter().for_each(|f| f.player.pause());
                    status.playing.store(false, Ordering::Relaxed);
                }
                let stop = Arc::new(AtomicBool::new(false));
                let gain = Arc::new(AtomicU32::new(norm_gain(&status, Some(&s)).to_bits()));
                let p = Player::connect_new(&output.mixer);
                p.set_volume(slider_gain(&status, f32::from_bits(status.volume.load(Ordering::Relaxed))));
                p.append(PreviewSource::new(decoder, stop.clone(), gain.clone()));
                p.play();
                log::info!("audio: hook preview {seq}");
                preview = Some(Preview { player: p, stop, gain, shared: s, paused_song });
                status.previewing.store(true, Ordering::Relaxed);
                wake();
            }
            Ok(AudioCmd::EndPreview) => {
                if let Some(p) = preview.take() {
                    status.previewing.store(false, Ordering::Relaxed);
                    if p.end(&mut leaving) && !status.playing.load(Ordering::Relaxed) {
                        let _ = tx.send(AudioCmd::Resume);
                    }
                    wake();
                }
            }
            // Paused by the listener during a preview: it stays paused after.
            Ok(AudioCmd::Pause) if preview.as_ref().is_some_and(|p| p.paused_song) => {
                if let Some(p) = &mut preview {
                    p.paused_song = false;
                }
            }
            Ok(AudioCmd::Pause) => {
                log::debug!("audio: pause at {:?}", song_pos(&song_ms));
                player.pause();
                fading.iter().for_each(|f| f.player.pause());
                status.playing.store(false, Ordering::Relaxed);
                // So the UI (and the system media controls it syncs) see it even when idle.
                wake();
            }
            Ok(AudioCmd::Resume) => {
                log::debug!("audio: resume (generation {current})");
                status.preview_seq.fetch_add(1, Ordering::Relaxed);
                if let Some(p) = preview.take() {
                    p.end(&mut leaving);
                    status.previewing.store(false, Ordering::Relaxed);
                }
                if current != 0 {
                    // Headphones may have come back (or gone) while paused.
                    if output.sink.is_none() || output.default_changed() {
                        output.open(tx.clone(), &status);
                    }
                    player.play();
                    fading.iter().for_each(|f| f.player.play());
                    status.playing.store(true, Ordering::Relaxed);
                    wake();
                }
            }
            // One crossfade at a time: skipping again mid-fade cuts over (below) instead
            // of piling a third song on.
            Ok(AudioCmd::Handoff)
                if mix_ms(&status, length) > 0
                    && current != 0
                    && !player.is_paused()
                    && !player.empty()
                    && fading.iter().all(|f| f.player.empty()) =>
            {
                status.preview_seq.fetch_add(1, Ordering::Relaxed);
                if let Some(p) = preview.take() {
                    p.end(&mut leaving);
                    status.previewing.store(false, Ordering::Relaxed);
                }
                // Keeps playing at full volume until the next song starts (see `Start`).
                // In real time, at the speed it's playing.
                let left = length.map(|d| d.saturating_sub(song_pos(&song_ms)).div_f32(status.speed()));
                log::debug!("audio: handing off from generation {current}, {left:?} left");
                let old = std::mem::replace(&mut player, Player::connect_new(&output.mixer));
                fading.push(Fading { player: old, song_ms: song_ms.clone(), shared: shared.take(), out: fade_out.clone(), waiting: Some((Instant::now(), left)), natural: ending_sent });
                current = 0;
                status.playing.store(false, Ordering::Relaxed);
                status.set_position(0);
            }
            Ok(cmd @ (AudioCmd::Stop | AudioCmd::Handoff)) => {
                status.preview_seq.fetch_add(1, Ordering::Relaxed);
                if let Some(p) = preview.take() {
                    p.end(&mut leaving);
                    status.previewing.store(false, Ordering::Relaxed);
                }
                if matches!(cmd, AudioCmd::Handoff) {
                    // Skipping again mid-crossfade: everything playing goes, quickly enough
                    // to sound like a cut but without a click, and the next song comes in
                    // at full volume.
                    for f in fading.iter_mut() {
                        f.waiting = None;
                        f.out.store(QUICK_FADE_MS, Ordering::Relaxed);
                    }
                    log::debug!("audio: skipped mid-crossfade, cutting over");
                    if current != 0 && !player.is_paused() && !player.empty() {
                        fade_out.store(QUICK_FADE_MS, Ordering::Relaxed);
                        let old = std::mem::replace(&mut player, Player::connect_new(&output.mixer));
                        fading.push(Fading { player: old, song_ms: song_ms.clone(), shared: shared.take(), out: fade_out.clone(), waiting: None, natural: false });
                    } else {
                        clear(&mut player, &output);
                    }
                } else {
                    clear(&mut player, &output);
                    fading.clear();
                }
                current = 0;
                *seek_job.lock().unwrap_or_else(|e| e.into_inner()) = None;
                status.mix_active.store(false, Ordering::Relaxed);
                status.mix_generation.store(0, Ordering::Release);
                // Also stops a seek still waiting on this download.
                if let Some(old) = shared.take() {
                    old.cancel();
                }
                status.playing.store(false, Ordering::Relaxed);
                status.set_position(0);
            }
            Ok(cmd @ (AudioCmd::Seek(_) | AudioCmd::SeekLive { .. })) => {
                let (pos, live) = match cmd {
                    AudioCmd::SeekLive { pos, at } => (pos + at.elapsed(), Some((pos, at))),
                    AudioCmd::Seek(pos) => (pos, None),
                    _ => unreachable!(),
                };
                seek_seq += 1;
                if current == 0 {
                    continue;
                }
                // Seeking ends a crossfade: the new song alone from here.
                for f in &fading {
                    f.out.store(QUICK_FADE_MS, Ordering::Relaxed);
                }
                // A seekable decoder already indexed the (fully downloaded) file. Without a
                // device to take the seek, a new decoder (below) instead.
                let in_place = seekable && shared.as_ref().is_none_or(|s| seeks_without_waiting(s));
                if in_place && player.try_seek(pos).is_ok() {
                    log::debug!("audio: seek to {pos:?} in place");
                    ending_sent = false;
                    status.set_position(pos.as_millis() as u64);
                    status.seek_revision.fetch_add(1, Ordering::Release);
                    wake();
                    continue;
                }
                // The playing decoder was opened non-seekable for a fast start. Build a
                // seekable one over the same buffer off-thread (it needs every fragment
                // header, so it may wait for the download) and swap it in. Back to the
                // start, a fresh non-seekable decoder is enough and opens at once.
                if let Some(s) = shared.clone() {
                    // One builder at a time, always for the latest seek: a burst of seeks
                    // (a jam catching up) mustn't pile up threads waiting on the download.
                    *seek_job.lock().unwrap_or_else(|e| e.into_inner()) = Some(SeekJob { shared: s, pos, live, generation: current, seek: seek_seq });
                    if !seek_busy.swap(true, Ordering::AcqRel) {
                        let (job, busy, tx, events) = (seek_job.clone(), seek_busy.clone(), tx.clone(), events.clone());
                        std::thread::spawn(move || {
                            loop {
                                let next = job.lock().unwrap_or_else(|e| e.into_inner()).take();
                                match next {
                                    Some(j) => build_seek(j, &job, &tx, &events),
                                    None => {
                                        busy.store(false, Ordering::Release);
                                        // A seek that came in just now finds `busy` already false, or is taken here.
                                        if job.lock().unwrap_or_else(|e| e.into_inner()).is_none() || busy.swap(true, Ordering::AcqRel) {
                                            break;
                                        }
                                    }
                                }
                            }
                        });
                    }
                }
            }
            // Failing here is `Start`'s to report.
            Ok(AudioCmd::Warm) => {
                if output.sink.is_none() {
                    output.open(tx.clone(), &status);
                }
            }
            Ok(AudioCmd::DeviceLost) => {
                drop_previews(&mut preview, &mut leaving, &status);
                wake();
                let was = output.device.clone();
                output.open(tx.clone(), &status);
                // The device itself went away, not a hiccup on the same one: pause, as
                // unplugging headphones does, rather than carry on out of the speakers.
                if output.device != was && !player.is_paused() && (current != 0 || !fading.is_empty()) {
                    log::info!("audio: output device gone, pausing");
                    player.pause();
                    fading.iter().for_each(|f| f.player.pause());
                    status.playing.store(false, Ordering::Relaxed);
                    wake();
                }
            }
            Ok(AudioCmd::SetDevice(id)) => {
                log::info!("audio: output device set to {id:?}");
                output.preferred = id;
                if output.default_changed() || output.sink.is_none() {
                    output.open(tx.clone(), &status);
                }
            }
            Ok(AudioCmd::SetExclusive(on)) => {
                log::info!("audio: exclusive mode set to {on}");
                output.exclusive = on;
                if output.sink.is_some() {
                    output.open(tx.clone(), &status);
                }
            }
            Ok(AudioCmd::Volume(v)) => {
                let v = slider_gain(&status, v);
                player.set_volume(v * norm_gain(&status, shared.as_deref()));
                // The level may be what changed.
                if shared.is_some() {
                    show_norm(&status, shared.as_deref());
                }
                for f in &fading {
                    f.player.set_volume(v * norm_gain(&status, f.shared.as_deref()));
                }
                if let Some(p) = &preview {
                    p.player.set_volume(v);
                    p.gain.store(norm_gain(&status, Some(&p.shared)).to_bits(), Ordering::Relaxed);
                }
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
        }

        if preview.as_ref().is_some_and(|p| p.player.empty()) {
            let _ = tx.send(AudioCmd::EndPreview);
        }
        leaving.retain(|(p, s)| {
            let gone = p.empty();
            if gone {
                s.cancel();
            }
            !gone
        });
        if current != 0 && dev_lost.is_some_and(|lost| song_pos(&song_ms) >= lost) {
            dev_lost = None;
            log::info!("audio: dev hook: output device lost");
            output.sink = None;
            output.device = Some("dev-hook-gone".into());
            output.lost.store(true, Ordering::Relaxed);
            let _ = tx.send(AudioCmd::DeviceLost);
        }
        // Follow the default device while playing (headphones connecting take over).
        // A failed device is `DeviceLost`'s to handle (it decides whether to pause).
        if (current != 0 || !fading.is_empty())
            && !player.is_paused()
            && output.checked.elapsed() >= DEVICE_CHECK
            && !output.lost.load(Ordering::Relaxed)
            && (output.sink.is_none() || output.default_changed())
        {
            output.open(tx.clone(), &status);
        }
        if !fading.is_empty() {
            if let Some(f) = fading.iter().find(|f| f.natural) {
                status.sample_outgoing(song_pos(&f.song_ms), !f.player.is_paused() && !f.player.empty());
            }
            // The next song is taking too long: don't hold this one up any longer.
            for f in fading.iter_mut().filter(|f| !status.automix.load(Ordering::Relaxed) && f.waiting.is_some_and(|(at, _)| at.elapsed() > HANDOFF_WAIT)) {
                let len = if f.natural { mix_ms(&status, length) } else { status.crossfade_ms.load(Ordering::Relaxed) };
                log::debug!("audio: next song not ready, fading out over {} ms", f.start(len, status.automix.load(Ordering::Relaxed)));
            }
            fading.retain(|f| {
                if f.player.empty() {
                    if let Some(s) = &f.shared {
                        s.cancel();
                    }
                    false
                } else {
                    true
                }
            });
            if fading.is_empty() {
                status.mix_active.store(false, Ordering::Relaxed);
                wake();
                log::debug!("audio: crossfade done");
            }
        }
        if current != 0 {
            let pos = song_pos(&song_ms);
            status.set_position(pos.as_millis() as u64);
            // Start the next song early, to crossfade into it. Not for songs barely
            // longer than the fade. (The fade's in real time: more of the song when faster.)
            let crossfade = Duration::from_millis(mix_ms(&status, length) as u64).mul_f32(status.speed());
            let tail_quiet = status.automix.load(Ordering::Relaxed)
                && status.level() < 0.04
                && length.is_some_and(|d| pos + crossfade + Duration::from_secs(4) >= d);
            if !ending_sent
                && !crossfade.is_zero()
                && let Some(d) = length
                && d > crossfade * 2
                && (pos + crossfade >= d || tail_quiet)
                // Not a podcast feed's file: the ads its host puts in make it run longer
                // than YouTube Music's length, so it plays to its real end.
                && shared.as_ref().is_some_and(|s| s.error().is_none() && !s.feed)
            {
                ending_sent = true;
                status.sample_outgoing(pos, !player.is_paused());
                let _ = events.send(AudioEvent::Ending { generation: current });
                wake();
            }
            if player.empty() {
                // A failed download ends the decoder early: that's not the song ending.
                let event = match shared.as_ref().and_then(|s| s.error()) {
                    Some(reason) => AudioEvent::Interrupted { generation: current, at: song_pos(&song_ms), reason },
                    None => AudioEvent::Finished { generation: current },
                };
                let _ = events.send(event);
                current = 0;
                shared = None;
                status.playing.store(false, Ordering::Relaxed);
                wake();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emptying_the_player_doesnt_wait_on_a_device_let_go() {
        use std::num::NonZero;
        let (mixer, source) = rodio::mixer::mixer(NonZero::new(2).unwrap(), NonZero::new(48_000).unwrap());
        // Let go of while paused: nothing pulls the mixer.
        let output = Output { mixer, slot: Arc::new(std::sync::Mutex::new(Some(source))), sink: None, device: None, preferred: None, lost: Default::default(), exclusive: false, checked: Instant::now() };
        let mut player = Player::connect_new(&output.mixer);
        player.set_volume(0.5);
        player.append(rodio::buffer::SamplesBuffer::new(NonZero::new(2).unwrap(), NonZero::new(48_000).unwrap(), vec![0.0; 96_000]));
        player.pause();
        let (done, finished) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            clear(&mut player, &output);
            let _ = done.send((player.empty(), player.is_paused(), player.volume()));
        });
        assert_eq!(finished.recv_timeout(Duration::from_secs(2)).ok(), Some((true, true, 0.5)));
    }

    #[test]
    fn emptying_the_player_doesnt_wait_on_a_stalled_device() {
        use std::num::NonZero;
        let (mixer, source) = rodio::mixer::mixer(NonZero::new(2).unwrap(), NonZero::new(48_000).unwrap());
        // Playing, through a device that stopped pulling before it reported itself gone.
        let output = Output { mixer, slot: Arc::new(std::sync::Mutex::new(None)), sink: None, device: None, preferred: None, lost: Default::default(), exclusive: false, checked: Instant::now() };
        let mut player = Player::connect_new(&output.mixer);
        player.set_volume(0.25);
        player.append(rodio::buffer::SamplesBuffer::new(NonZero::new(2).unwrap(), NonZero::new(48_000).unwrap(), vec![0.5; 96_000]));
        player.play();
        let (done, finished) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            clear(&mut player, &output);
            let _ = done.send((player.empty(), player.is_paused(), player.volume()));
        });
        assert_eq!(finished.recv_timeout(Duration::from_secs(2)).ok(), Some((true, true, 0.25)));
        // Once the device pulls again, the old song is gone within rodio's 5 ms check.
        let mut source = source;
        let tail: Vec<f32> = source.by_ref().take(9_600).skip(4_800).collect();
        assert!(tail.iter().all(|s| *s == 0.0));
    }

    #[test]
    fn a_song_counts_as_started_only_once_the_engine_starts_it() {
        let status = AudioStatus::default();
        status.started_gen.store(1, Ordering::Release);
        status.playing.store(true, Ordering::Relaxed);
        // The UI asked for 2, but the engine hasn't stopped 1 yet.
        assert!(!status.started(2));
        status.started_gen.store(2, Ordering::Release);
        assert!(status.started(2));
        status.playing.store(false, Ordering::Relaxed);
        assert!(!status.started(2));
    }

    #[test]
    fn only_a_length_the_stream_gave_counts_as_its_own() {
        let status = AudioStatus::default();
        // A music video's 5:00 the UI put in, for a song whose stream gives no length.
        status.duration_ms.store(300_000, Ordering::Relaxed);
        status.started_gen.store(2, Ordering::Release);
        status.playing.store(true, Ordering::Relaxed);
        assert_eq!(status.stream_duration(2), None);
        status.stream_ms.store(181_000, Ordering::Relaxed);
        assert_eq!(status.stream_duration(2), Some(Duration::from_secs(181)));
        // Not for the next song, until the engine starts it, with its own (here none).
        assert_eq!(status.stream_duration(3), None);
        status.stream_ms.store(0, Ordering::Relaxed);
        status.started_gen.store(3, Ordering::Release);
        assert_eq!(status.stream_duration(3), None);
    }

    #[test]
    fn outgoing_clock_survives_incoming_position_reset() {
        let status = AudioStatus::default();
        status.sample_outgoing(Duration::from_secs(180), false);
        status.set_position(0);
        assert_eq!(status.outgoing_position(), Duration::from_secs(180));
        status.set_position(2500);
        assert_eq!(status.outgoing_position(), Duration::from_secs(180));
    }

    #[test]
    fn paused_outgoing_clock_does_not_extrapolate() {
        let status = AudioStatus::default();
        status.sample_outgoing(Duration::from_secs(42), false);
        status.outgoing_sampled_at.store(0, Ordering::Relaxed);
        assert!(!status.outgoing_playing());
        assert_eq!(status.outgoing_position(), Duration::from_secs(42));
    }

    #[test]
    fn crossfade_ramps_mirror_each_other_and_end_the_fading_song() {
        use std::num::NonZero;
        // 1 kHz mono of full-scale samples: 1 ms = 1 sample.
        let ones = || rodio::buffer::SamplesBuffer::new(NonZero::new(1).unwrap(), NonZero::new(1000).unwrap(), vec![1.0; 1000]);
        let status = Arc::new(AudioStatus::default());
        let out = Arc::new(AtomicU32::new(0));
        let mut incoming = Meter::new(ones(), status.clone(), 100, Arc::new(AtomicU32::new(0)), false, Default::default());
        let mut outgoing = Meter::new(ones(), status, 0, out.clone(), false, Default::default());
        assert_eq!(outgoing.next(), Some(1.0));
        out.store(100, Ordering::Relaxed);
        let (a, b): (Vec<f32>, Vec<f32>) = (0..100).map(|_| (incoming.next().unwrap(), outgoing.next().unwrap())).unzip();
        assert_eq!(a[0], 0.0);
        assert_eq!(b[0], 1.0);
        // One comes up exactly as the other goes down.
        for (x, y) in a.iter().zip(&b) {
            assert!((x + y - 1.0).abs() < 1e-4);
        }
        assert!((b[50] - 0.5).abs() < 1e-4);
        assert_eq!(incoming.next(), Some(1.0));
        assert_eq!(outgoing.next(), None);
    }

    #[test]
    fn automix_envelopes_hold_then_exchange_at_sixty_five_percent() {
        use std::num::NonZero;
        let ones = || rodio::buffer::SamplesBuffer::new(NonZero::new(1).unwrap(), NonZero::new(1000).unwrap(), vec![1.0; 1000]);
        let status = Arc::new(AudioStatus::default());
        let out = Arc::new(AtomicU32::new(0));
        let mut incoming = Meter::new(ones(), status.clone(), 100, Arc::new(AtomicU32::new(0)), true, Default::default());
        let mut outgoing = Meter::new(ones(), status, 0, out.clone(), false, Default::default());
        assert_eq!(outgoing.next(), Some(1.0));
        out.store(100 | AUTOMIX_FADE, Ordering::Relaxed);
        let (a, b): (Vec<f32>, Vec<f32>) = (0..100).map(|_| (incoming.next().unwrap(), outgoing.next().unwrap())).unzip();
        // The outgoing song keeps the floor through the first third of the overlap.
        assert_eq!(a[25], 0.0);
        assert_eq!(b[25], 1.0);
        // Then an equal-power swap: no gap and no step at either end, and the combined
        // loudness of the two songs holds through the whole handoff.
        for (x, y) in a.iter().zip(&b) {
            assert!((x * x + y * y - 1.0).abs() < 1e-4);
        }
        assert!((a[65] - 0.5_f32.sqrt()).abs() < 1e-4);
        assert!((b[65] - 0.5_f32.sqrt()).abs() < 1e-4);
        assert_eq!(incoming.next(), Some(1.0));
        assert_eq!(outgoing.next(), None);
    }

    #[test]
    fn transition_fx_are_dry_outside_the_blend_and_keep_channels_separate() {
        let mut fx = MixFx::new(48_000, 2).unwrap();
        for i in 0..48_000 {
            let input = (i as f32 * 0.03).sin() * 0.5;
            assert_eq!(fx.process(input, None), input);
            assert_eq!(fx.process(0.0, None), 0.0);
        }
        fx.begin(120.0);
        let mut difference = 0.0;
        for frame in 0..48_000 {
            let input = (frame as f32 * 0.03).sin() * 0.5;
            let ramp = Some(Ramp::MixOut { from: 1.0, at: frame * 2, len: 96_000 });
            let left = fx.process(input, ramp);
            let right = fx.process(0.0, ramp);
            assert!(left.is_finite() && left.abs() < 1.0);
            assert_eq!(right, 0.0);
            difference += (left - input).abs();
        }
        assert!(difference > 10.0);
        assert_eq!(fx.process(0.25, None), 0.25);
        assert_eq!(fx.process(-0.25, None), -0.25);
    }

    #[test]
    fn automix_repeat_and_flanger_are_audible() {
        let mut fx = MixFx::new(48_000, 1).unwrap();
        fx.begin(120.0);
        // Two thirds through the blend: the wet path is up.
        let ramp = Some(Ramp::MixOut { from: 1.0, at: 60_000, len: 100_000 });
        let out: Vec<f32> = (0..30_000).map(|i| fx.process(if i == 0 { 1.0 } else { 0.0 }, ramp)).collect();
        // The flanger's short comb copy sits a few dozen frames behind the impulse.
        let comb: f32 = out[20..200].iter().map(|x| x.abs()).sum();
        assert!(comb > 0.01, "no flanged comb after the impulse: {comb}");
        // The beat repeat brings the impulse back a half beat later (12,000 frames).
        let echo: f32 = out[11_950..12_060].iter().map(|x| x.abs()).sum();
        assert!(echo > 0.01, "no half-beat repeat: {echo}");
    }

    #[test]
    fn enabled_effects_finish_without_changing_the_incoming_position() {
        use std::num::NonZero;
        let rate = 48_000;
        let source = |step: f32| rodio::buffer::SamplesBuffer::new(
            NonZero::new(1).unwrap(),
            NonZero::new(rate).unwrap(),
            (0..rate * 2).map(|i| (i as f32 * step).sin() * 0.3).collect::<Vec<_>>(),
        );
        let status = Arc::new(AudioStatus::default());
        status.automix.store(true, Ordering::Relaxed);
        let out = Arc::new(AtomicU32::new(0));
        let mut incoming = Meter::new(source(0.04), status.clone(), 1000, Default::default(), true, Default::default());
        let mut outgoing = Meter::new(source(0.03), status, 0, out.clone(), false, Arc::new(OnceLock::from(Some(120.0))));
        assert!(incoming.fx.is_some() && outgoing.fx.is_some());
        assert_eq!(outgoing.by_ref().take(12_000).count(), 12_000);
        out.store(1000 | AUTOMIX_FADE, Ordering::Relaxed);
        for _ in 0..rate {
            let mixed = incoming.next().unwrap() + outgoing.next().unwrap();
            assert!(mixed.is_finite() && mixed.abs() < 1.0);
        }
        assert_eq!(outgoing.next(), None);
        assert_eq!(incoming.next(), Some((rate as f32 * 0.04).sin() * 0.3));
        assert!(incoming.ramp.is_none());
    }

    #[test]
    fn a_quick_fade_retains_the_effect_instead_of_jumping_to_dry() {
        let mut fx = MixFx::new(48_000, 1).unwrap();
        fx.begin(120.0);
        let mut before = 0.0;
        for at in 0..36_000 {
            before = fx.process(0.4, Some(Ramp::MixOut { from: 1.0, at, len: 48_000 }));
        }
        let after = fx.process(0.4, Some(Ramp::Out { from: 0.3, at: 0, len: 1920 }));
        assert!((after - before).abs() < 0.01);
        assert!((after - 0.4).abs() > 0.05);
    }

    #[test]
    fn transition_buffers_are_bounded_and_do_not_grow() {
        for rate in [8_000, 44_100, 48_000, 96_000, 192_000] {
            let mut fx = MixFx::new(rate, 2).unwrap();
            let bytes = fx.ring.capacity() * std::mem::size_of::<f32>();
            assert!(bytes <= FX_MAX_FRAMES * 2 * 4);
            let address = fx.ring.as_ptr();
            fx.begin(70.0);
            assert!(fx.beat <= (fx.ring.len() / fx.channels - 1) as f32);
            for at in 0..rate * 2 {
                fx.process(0.1, Some(Ramp::MixOut { from: 1.0, at, len: rate * 2 }));
            }
            assert_eq!(fx.ring.as_ptr(), address);
            assert_eq!(fx.ring.capacity() * 4, bytes);
        }
        assert!(MixFx::new(48_000, 9).is_none());
    }

    #[test]
    fn unknown_tempo_uses_a_finite_tail_and_seek_clears_history() {
        let mut fx = MixFx::new(48_000, 1).unwrap();
        fx.begin(0.0);
        assert!(!fx.rhythmic);
        let mut tail = 0.0;
        for at in 0..48_000 {
            let input = if at == 24_000 { 0.5 } else { 0.0 };
            let sample = fx.process(input, Some(Ramp::MixOut { from: 1.0, at, len: 48_000 }));
            assert!(sample.is_finite() && sample.abs() <= 0.5);
            if at > 24_001 {
                tail += sample.abs();
            }
        }
        assert!(tail > 0.001);
        fx.reset();
        assert!(fx.ring.iter().all(|v| *v == 0.0));
        assert_eq!(fx.process(0.0, None), 0.0);
    }

    #[test]
    fn tempo_analysis_stops_after_its_windows_quiet_or_not() {
        for silence in [false, true] {
            let mut tempo = Tempo::new(20.0);
            let mut result = None;
            let mut windows = 0;
            while !tempo.done {
                for i in 0..300 {
                    result = tempo.push(if !silence && (i + windows * 300) % 25 == 0 { 1.0 } else { 0.0 });
                }
                windows += 1;
                assert!(windows <= TEMPO_PASSES as usize, "the analysis never stops");
            }
            // A beat answers in the first window; nothing but silence takes all four.
            assert_eq!(windows, if silence { TEMPO_PASSES as usize } else { 1 });
            if silence {
                assert!(result.is_none());
            } else {
                assert!((result.unwrap() - 120.0).abs() < 1.0);
            }
            let history = tempo.hist;
            for _ in 0..1000 {
                assert!(tempo.push(0.8).is_none());
            }
            assert_eq!(tempo.hist, history);
            assert_eq!(tempo.count, 300);
        }
    }

    #[test]
    fn replacing_a_decoder_reuses_its_completed_analysis() {
        use std::num::NonZero;
        for result in [Some(120.0), None] {
            let analysis = Arc::new(OnceLock::from(result));
            let source = rodio::buffer::SamplesBuffer::new(NonZero::new(2).unwrap(), NonZero::new(48_000).unwrap(), vec![0.0; 4096]);
            let status = Arc::new(AudioStatus::default());
            status.automix.store(true, Ordering::Relaxed);
            let mut meter = Meter::new(source, status, 0, Default::default(), false, analysis.clone());
            assert!(meter.tempo.done);
            assert_eq!(meter.by_ref().count(), 4096);
            assert_eq!(meter.tempo.count, 0);
            assert_eq!(analysis.get(), Some(&result));
        }
    }

    #[test]
    fn mix_status_is_bound_to_the_started_generation() {
        let status = AudioStatus::default();
        status.mix_duration_ms.store(12_345, Ordering::Relaxed);
        status.mix_active.store(true, Ordering::Relaxed);
        status.mix_generation.store(7, Ordering::Release);
        assert_eq!(status.mix_duration(6), None);
        assert_eq!(status.mix_duration(7), Some(12.345));
        assert!(status.mixing());
        status.mix_active.store(false, Ordering::Relaxed);
        assert!(!status.mixing());
    }

    #[test]
    fn normalization_brings_loud_and_quiet_songs_to_the_level() {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let audio = AudioHandle { tx, status: Arc::new(AudioStatus::default()) };
        let status = &audio.status;
        let loud = Shared::new(1, 0, Some(7.29), crate::stream::Format::Aac, None, false);
        let quiet = Shared::new(1, 0, Some(-4.0), crate::stream::Format::Aac, None, false);
        let very_quiet = Shared::new(1, 0, Some(-15.0), crate::stream::Format::Aac, None, false);
        let unknown = Shared::new(1, 0, None, crate::stream::Format::Aac, None, false);
        audio.set_normalize(Normalize::Normal);
        assert!(status.limit.load(Ordering::Relaxed));
        assert!((norm_gain(status, Some(&loud)) - 0.432).abs() < 0.001);
        assert!((norm_gain(status, Some(&quiet)) - 1.585).abs() < 0.001);
        // Up by no more than 6 dB.
        assert_eq!(norm_db(status, Some(&very_quiet)), Some(MAX_BOOST_DB));
        assert_eq!(norm_gain(status, Some(&unknown)), 1.0);
        assert_eq!(norm_gain(status, None), 1.0);
        // Quiet: 5 dB lower, so a song 4 dB under the target comes down a little.
        audio.set_normalize(Normalize::Quiet);
        assert_eq!(norm_db(status, Some(&quiet)), Some(-1.0));
        assert!((norm_db(status, Some(&loud)).unwrap() + 12.29).abs() < 1e-4);
        audio.set_normalize(Normalize::Loud);
        assert_eq!(norm_db(status, Some(&quiet)), Some(MAX_BOOST_DB));
        audio.set_preamp(3.0);
        assert_eq!(audio.preamp_db(), 3.0);
        assert!(status.limit.load(Ordering::Relaxed));
        audio.set_preamp(0.0);
        audio.set_normalize(Normalize::Off);
        assert!(!status.limit.load(Ordering::Relaxed));
        assert_eq!(norm_gain(status, Some(&loud)), 1.0);
        assert_eq!(norm_gain(status, Some(&quiet)), 1.0);
        show_norm(status, Some(&loud));
        assert_eq!(audio.normalization(), None);
    }

    #[test]
    fn the_old_switch_keeps_its_meaning() {
        assert_eq!(Normalize::from_key("1"), Normalize::Normal);
        assert_eq!(Normalize::from_key("0"), Normalize::Off);
        assert_eq!(Normalize::from_key("quiet"), Normalize::Quiet);
        assert_eq!(Normalize::from_key("loud"), Normalize::Loud);
        assert_eq!(Normalize::from_key(""), Normalize::Normal);
        for l in Normalize::ALL {
            assert_eq!(Normalize::from_u8(l as u8), l);
        }
    }

    #[test]
    fn log_volume_keeps_loudness_when_switched() {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let audio = AudioHandle { tx, status: Arc::new(AudioStatus::default()) };
        audio.set_volume(0.125);
        audio.set_log_volume(true);
        assert!((audio.volume() - 0.5).abs() < 1e-6);
        assert!((slider_gain(&audio.status, audio.volume()) - 0.125).abs() < 1e-6);
        audio.set_log_volume(true);
        assert!((audio.volume() - 0.5).abs() < 1e-6);
        audio.set_log_volume(false);
        assert!((audio.volume() - 0.125).abs() < 1e-6);
    }

    #[test]
    fn exclusive_sample_rate_prefers_source_and_dedups() {
        let r96 = LockFreeSink::exclusive_rate_candidates(96_000);
        assert_eq!(r96[0], 96_000);
        assert_eq!(r96.iter().filter(|&&r| r == 96_000).count(), 1);
        assert!(r96.contains(&48_000) && r96.contains(&44_100));

        let r_low = LockFreeSink::exclusive_rate_candidates(0);
        assert_eq!(r_low[0], 48_000);
    }

    #[test]
    fn a_seek_waits_on_the_download_outside_the_devices_callback() {
        let hls = Shared::segmented(vec![0.0, 7.0], 14_000, None, false);
        assert!(!seeks_without_waiting(&hls));
        let opus = Shared::new(1, 0, None, crate::stream::Format::Opus, None, false);
        assert!(!seeks_without_waiting(&opus));
        let complete_opus = Shared::from_bytes_with_format(vec![0u8], 0, None, crate::stream::Format::Opus, None);
        assert!(seeks_without_waiting(&complete_opus));
        let feed = Shared::feed(1, 0, false);
        assert!(!seeks_without_waiting(&feed));
        // YouTube's AAC file: its decoder has read all of it already.
        assert!(seeks_without_waiting(&Shared::new(1, 0, None, crate::stream::Format::Aac, None, false)));
    }
}
