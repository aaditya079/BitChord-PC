//! Bezel screen-edge lighting overlay driven by raw `tao` borderless
//! click-through windows and a `wgpu` surface (never `eframe` secondary viewports).
//!
//! Includes dual GLSL ([`EDGE_FRAG_GLSL`]) and WGSL ([`EDGE_FRAG_WGSL`]) shaders with:
//! - Oklab / OKLCH perceptual color interpolation (shortest-arc hue blend)
//! - Interleaved Gradient Noise (IGN) dithering (`±0.5 / 255.0`) to eliminate 8-bit banding
//! - 3-band spectral traveling lobes (`bass` rim/bloom, `mid` asymmetric lobes, `high` shimmer)
//!
//! On Windows, overlay windows are created with `.with_visible(false)` until monitor
//! bounds and `WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT` flags are set.
//! On macOS, click-through is configured via `ignoresMouseEvents`.
//! On Wayland, global overlay positioning is blocked, so updates are a logged no-op.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// Visual behavior of the screen-edge lighting overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum GlowMode {
    #[default]
    Spectral,
    Ambient,
    Cyclic,
    Breathe,
    Pulse,
    Static,
}

#[allow(dead_code)]
impl GlowMode {
    pub const ALL: [Self; 6] = [
        Self::Spectral,
        Self::Ambient,
        Self::Cyclic,
        Self::Breathe,
        Self::Pulse,
        Self::Static,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Spectral => "Music Sync",
            Self::Ambient => "Ambient",
            Self::Cyclic => "Cyclic",
            Self::Breathe => "Breathe",
            Self::Pulse => "Pulse",
            Self::Static => "Static",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Spectral => "spectral",
            Self::Ambient => "ambient",
            Self::Cyclic => "cyclic",
            Self::Breathe => "breathe",
            Self::Pulse => "pulse",
            Self::Static => "static",
        }
    }

    pub fn from_key(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "ambient" => Self::Ambient,
            "cyclic" => Self::Cyclic,
            "breathe" => Self::Breathe,
            "pulse" => Self::Pulse,
            "static" => Self::Static,
            "musicsync" | "music_sync" | "spectral" => Self::Spectral,
            _ => Self::Spectral,
        }
    }

    pub fn as_index(self) -> f32 {
        match self {
            Self::Spectral => 0.0,
            Self::Ambient => 1.0,
            Self::Pulse => 2.0,
            Self::Static => 3.0,
            Self::Cyclic => 4.0,
            Self::Breathe => 5.0,
        }
    }
}

/// Which monitor edges emit glow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EdgeFlags {
    pub top: bool,
    pub right: bool,
    pub bottom: bool,
    pub left: bool,
}

impl Default for EdgeFlags {
    fn default() -> Self {
        Self { top: true, right: true, bottom: true, left: true }
    }
}

impl EdgeFlags {
    pub fn as_vec4(self) -> [f32; 4] {
        [
            if self.top { 1.0 } else { 0.0 },
            if self.right { 1.0 } else { 0.0 },
            if self.bottom { 1.0 } else { 0.0 },
            if self.left { 1.0 } else { 0.0 },
        ]
    }
}

/// Built-in Bezel mood preset.
#[derive(Clone, Copy, Debug)]
pub struct MoodPreset {
    #[allow(dead_code)]
    pub id: &'static str,
    pub name: &'static str,
    pub primary_hex: &'static str,
    pub secondary_hex: &'static str,
    pub two_color: bool,
}

pub const MOOD_PRESETS: [MoodPreset; 6] = [
    MoodPreset { id: "warm-vinyl", name: "Warm Vinyl", primary_hex: "#f5e1b8", secondary_hex: "#d98254", two_color: true },
    MoodPreset { id: "rose-pulse", name: "Rose Pulse", primary_hex: "#f45b7a", secondary_hex: "#7c3aed", two_color: true },
    MoodPreset { id: "aurora", name: "Aurora", primary_hex: "#38bdf8", secondary_hex: "#34d399", two_color: true },
    MoodPreset { id: "cyber-neon", name: "Cyber Neon", primary_hex: "#00f0ff", secondary_hex: "#ff2a85", two_color: true },
    MoodPreset { id: "velvet-crimson", name: "Velvet Crimson", primary_hex: "#e11d48", secondary_hex: "#9333ea", two_color: true },
    MoodPreset { id: "pure-halo", name: "Pure Halo", primary_hex: "#ffffff", secondary_hex: "#cbd5e1", two_color: false },
];

/// User-saved custom mood preset persisted in `app.ron`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CustomMoodPreset {
    pub id: String,
    pub name: String,
    pub primary_hex: String,
    pub secondary_hex: String,
    pub two_color: bool,
}

/// Parse `#RRGGBB` into normalized `[r, g, b]` in `0.0..=1.0`.
pub fn hex_to_rgb(hex: &str) -> Option<[f32; 3]> {
    let s = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
    if s.len() != 6 || !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()? as f32 / 255.0;
    let g = u8::from_str_radix(&s[2..4], 16).ok()? as f32 / 255.0;
    let b = u8::from_str_radix(&s[4..6], 16).ok()? as f32 / 255.0;
    Some([r, g, b])
}

/// Format normalized `[r, g, b]` as `#RRGGBB`.
pub fn rgb_to_hex(rgb: [f32; 3]) -> String {
    let to_u8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", to_u8(rgb[0]), to_u8(rgb[1]), to_u8(rgb[2]))
}

/// Display metadata surfaced in `Settings › Appearance › Displays`.
#[derive(Clone, Debug)]
pub struct MonitorInfo {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    #[allow(dead_code)]
    pub is_primary: bool,
}

/// Configuration snapshot pushed from the UI thread to the overlay thread.
#[derive(Clone, Copy, Debug)]
pub struct EdgeConfig {
    pub enabled: bool,
    pub mode: GlowMode,
    #[allow(dead_code)]
    pub auto_colors: bool,
    pub two_color: bool,
    pub primary: [f32; 3],
    pub secondary: [f32; 3],
    pub intensity: f32,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub thickness: f32,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub glow_spread: f32,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub speed: f32,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub corner_radius: f32,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub edges: EdgeFlags,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub taskbar_inset: bool,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub pause_on_fullscreen: bool,
    pub playing: bool,
    pub minimized: bool,
    pub test_beat_active: bool,
}

impl Default for EdgeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: GlowMode::Spectral,
            auto_colors: true,
            two_color: true,
            primary: [0.96, 0.88, 0.72],
            secondary: [0.85, 0.51, 0.33],
            intensity: 0.92,
            thickness: 16.0,
            glow_spread: 0.72,
            speed: 1.0,
            corner_radius: 16.0,
            edges: EdgeFlags::default(),
            taskbar_inset: false,
            pause_on_fullscreen: false,
            playing: false,
            minimized: false,
            test_beat_active: false,
        }
    }
}

/// Shared monotonic epoch so every monitor samples the exact same `u_time`.
static EPOCH: OnceLock<Instant> = OnceLock::new();

/// Elapsed seconds since the shared overlay epoch.
pub fn shared_time() -> f32 {
    EPOCH.get_or_init(Instant::now).elapsed().as_secs_f32()
}

/// Whether the overlay should continue actively redrawing frames.
///
/// Redrawing pauses when disabled, minimized, or in [`GlowMode::Static`] (unless a
/// synthetic test beat is playing). Ambient/Cyclic/Breathe modes animate gently even
/// when paused; music-reactive modes animate while playing or during a test beat.
pub fn should_redraw(cfg: EdgeConfig) -> bool {
    if !cfg.enabled || cfg.minimized {
        return false;
    }
    if cfg.test_beat_active {
        return true;
    }
    match cfg.mode {
        GlowMode::Static => false,
        GlowMode::Ambient | GlowMode::Cyclic | GlowMode::Breathe => true,
        GlowMode::Spectral | GlowMode::Pulse => cfg.playing,
    }
}

/// Whether global screen-edge overlay positioning is blocked by a Wayland session.
pub fn wayland_blocked() -> bool {
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            return true;
        }
        std::env::var("XDG_SESSION_TYPE").is_ok_and(|v| v.eq_ignore_ascii_case("wayland"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Whether the native background overlay backend is supported on this platform.
pub fn is_supported() -> bool {
    #[cfg(windows)]
    {
        true
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// GLSL fragment shader for the screen-edge lighting overlay.
///
/// Mirrors [`EDGE_FRAG_WGSL`] with Oklab/OKLCH perceptual color blending,
/// 3-band spectral traveling lobes, and Interleaved Gradient Noise dithering.
#[allow(dead_code)]
pub const EDGE_FRAG_GLSL: &str = r#"
precision highp float;
uniform vec2 u_resolution;
uniform float u_time;
uniform float u_intensity;
uniform float u_mode;
uniform vec3 u_primary;
uniform vec3 u_secondary;
uniform vec4 u_bands; // x=bass, y=mid, z=high, w=pulse
uniform vec4 u_edges; // x=top, y=right, z=bottom, w=left
uniform vec4 u_params; // x=thickness_px, y=glow_spread, z=speed, w=corner_radius_px
IN vec2 v_uv;
#if NEW_SHADER_INTERFACE
out vec4 frag_color;
#define FRAG frag_color
#else
#define FRAG gl_FragColor
#endif

const float TAU = 6.28318530718;

vec3 srgb_to_linear(vec3 c) {
  vec3 lo = c / 12.92;
  vec3 hi = pow((c + 0.055) / 1.055, vec3(2.4));
  return mix(hi, lo, step(c, vec3(0.04045)));
}

vec3 linear_to_srgb(vec3 c) {
  c = clamp(c, 0.0, 1.0);
  vec3 lo = c * 12.92;
  vec3 hi = 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055;
  return mix(hi, lo, step(c, vec3(0.0031308)));
}

vec3 linear_to_oklab(vec3 c) {
  float l = 0.4122214708 * c.r + 0.5363325363 * c.g + 0.0514459929 * c.b;
  float m = 0.2119034982 * c.r + 0.6806995451 * c.g + 0.1073969566 * c.b;
  float s = 0.0883024619 * c.r + 0.2817188376 * c.g + 0.6299787005 * c.b;
  float l_ = pow(max(l, 0.0), 1.0 / 3.0);
  float m_ = pow(max(m, 0.0), 1.0 / 3.0);
  float s_ = pow(max(s, 0.0), 1.0 / 3.0);
  return vec3(
    0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_,
    1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_,
    0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_
  );
}

vec3 oklab_to_linear(vec3 lab) {
  float l_ = lab.x + 0.3963377774 * lab.y + 0.2158037573 * lab.z;
  float m_ = lab.x - 0.1055613458 * lab.y - 0.0638541728 * lab.z;
  float s_ = lab.x - 0.0894841775 * lab.y - 1.2914855480 * lab.z;
  float l = l_ * l_ * l_;
  float m = m_ * m_ * m_;
  float s = s_ * s_ * s_;
  return max(vec3(
    4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s
  ), vec3(0.0));
}

vec3 lerp_oklch(vec3 srgb_a, vec3 srgb_b, float t) {
  vec3 la = linear_to_oklab(srgb_to_linear(srgb_a));
  vec3 lb = linear_to_oklab(srgb_to_linear(srgb_b));
  float ca = length(la.yz);
  float cb = length(lb.yz);
  float ha = atan(la.z, la.y);
  float hb = atan(lb.z, lb.y);
  float dh = hb - ha;
  if (dh > 3.14159265) dh -= TAU;
  if (dh < -3.14159265) dh += TAU;
  float h = ha + dh * t;
  float c = mix(ca, cb, t);
  float l = mix(la.x, lb.x, t);
  return oklab_to_linear(vec3(l, c * cos(h), c * sin(h)));
}

float ign(vec2 px) {
  return fract(52.9829189 * fract(dot(px, vec2(0.06711056, 0.00583715))));
}

void main() {
  vec2 res = max(u_resolution, vec2(1.0));
  float min_dim = max(min(res.x, res.y), 1.0);
  float thick = max(u_params.x, 2.0) / min_dim;
  float spread = clamp(u_params.y, 0.1, 1.0);
  float speed = clamp(u_params.z, 0.2, 2.5);
  float t = u_time * speed;

  // Per-edge distance masking so disabled edges smoothly fade out.
  float d_top = mix(1e4, v_uv.y, u_edges.x);
  float d_right = mix(1e4, 1.0 - v_uv.x, u_edges.y);
  float d_bottom = mix(1e4, 1.0 - v_uv.y, u_edges.z);
  float d_left = mix(1e4, v_uv.x, u_edges.w);
  float aspect = res.x / res.y;
  float edge_dist = min(min(d_top, d_bottom), min(d_left, d_right) * aspect);
  if (edge_dist > 100.0) {
    FRAG = vec4(0.0);
    return;
  }

  float theta = atan(v_uv.y - 0.5, v_uv.x - 0.5) / TAU + 0.5;
  float bass = clamp(u_bands.x, 0.0, 1.0);
  float mid = clamp(u_bands.y, 0.0, 1.0);
  float high = clamp(u_bands.z, 0.0, 1.0);
  float pulse = clamp(u_bands.w, 0.0, 1.0);

  // Perceptual Oklab/OKLCH gradient around the monitor perimeter.
  float color_phase = 0.5 + 0.5 * sin(theta * TAU + t * 0.28 + mid * 0.8);
  vec3 tint_lin = lerp_oklch(u_primary, u_secondary, color_phase);

  float rim = thick * (0.75 + bass * 1.45 + pulse * 0.85);
  float bloom = thick * (2.6 + spread * 4.2 + bass * 3.5);
  float lobes = 1.0;
  float shimmer = 0.0;

  if (u_mode < 0.5) {
    // Music Sync (Spectral): asymmetric mid traveling lobes with low dark floor + high shimmer.
    float lobe_a = pow(0.5 + 0.5 * sin(theta * TAU * 3.0 - t * 1.15), 2.2);
    float lobe_b = pow(0.5 + 0.5 * sin(theta * TAU * 2.0 + t * 0.68 + 1.4), 2.6);
    float floor_v = 0.08 + bass * 0.18;
    lobes = clamp(floor_v + (0.45 + mid * 0.95) * (0.62 * lobe_a + 0.38 * lobe_b), 0.0, 1.4);
    shimmer = (0.5 + 0.5 * sin(theta * TAU * 17.0 - t * 4.2)) * high * 0.22;
  } else if (u_mode < 1.5) {
    // Ambient: gentle breathing wash.
    float breath = 0.65 + 0.35 * sin(t * 0.55 + theta * TAU);
    rim = thick * (0.9 + 0.35 * sin(t * 0.4));
    bloom = thick * (3.2 + spread * 4.0);
    lobes = 0.72 * breath;
  } else if (u_mode < 2.5) {
    // Pulse: calm rim that surges with onset energy.
    rim = thick * (0.6 + bass * 1.8 + pulse * 1.3);
    bloom = thick * (2.4 + spread * 4.0 + pulse * 4.2);
    lobes = 0.22 + bass * 0.65 + pulse * 0.85;
  } else if (u_mode < 3.5) {
    // Static: subtle steady border wash.
    rim = thick * 0.85;
    bloom = thick * (2.6 + spread * 3.6);
    lobes = 0.55;
  } else if (u_mode < 4.5) {
    // Cyclic: rotating dual-arc chasing comet around the perimeter.
    float arc1 = pow(0.5 + 0.5 * sin(theta * TAU - t * 1.05), 3.0);
    float arc2 = pow(0.5 + 0.5 * sin(theta * TAU - t * 1.05 + 3.14159265), 3.0);
    lobes = clamp(0.14 + 0.92 * max(arc1, arc2 * 0.8), 0.0, 1.2);
    shimmer = 0.08 * (0.5 + 0.5 * sin(theta * TAU * 9.0 - t * 2.5));
  } else {
    // Breathe: slow calm sinusoidal expansion and dimming.
    float b = 0.5 + 0.5 * sin(t * 0.85);
    float eased = b * b * (3.0 - 2.0 * b);
    rim = thick * (0.6 + eased * 1.15);
    bloom = thick * (2.0 + spread * (2.2 + eased * 3.6));
    lobes = 0.28 + eased * 0.72;
  }

  // Subtle corner radius softening.
  float cr = clamp(u_params.w / min_dim, 0.0, 0.12);
  if (cr > 0.001) {
    vec2 q = abs(v_uv - 0.5) - (0.5 - vec2(cr / aspect, cr));
    float corner_d = length(max(q, 0.0)) - cr;
    if (q.x > 0.0 && q.y > 0.0) {
      edge_dist = max(edge_dist, -corner_d);
    }
  }

  float core = exp(-edge_dist / max(rim, 0.003));
  float halo = exp(-edge_dist / max(bloom, 0.008)) * (0.28 + spread * 0.28);
  float mask = clamp((core + halo) * lobes + core * shimmer, 0.0, 1.0);
  float alpha = clamp(mask * u_intensity, 0.0, 0.92);

  vec3 col = linear_to_srgb(tint_lin * (0.9 + 0.35 * core + 0.2 * pulse));
  // Interleaved Gradient Noise (IGN) dithering within ±0.5 / 255.0.
  float dither = (ign(gl_FragCoord.xy) - 0.5) / 255.0;
  col = clamp(col + vec3(dither), 0.0, 1.0);
  // Premultiplied alpha for clean transparent window compositing.
  FRAG = vec4(col * alpha, alpha);
}
"#;

/// WGSL vertex + fragment shader for the `wgpu` screen-edge lighting overlay.
///
/// Kept mathematically aligned with [`EDGE_FRAG_GLSL`].
pub const EDGE_FRAG_WGSL: &str = r#"
struct EdgeUniforms {
  resolution: vec2<f32>,
  time: f32,
  intensity: f32,
  primary: vec3<f32>,
  mode: f32,
  secondary: vec3<f32>,
  _pad: f32,
  bands: vec4<f32>, // x=bass, y=mid, z=high, w=pulse
  edges: vec4<f32>, // x=top, y=right, z=bottom, w=left
  params: vec4<f32>, // x=thickness_px, y=glow_spread, z=speed, w=corner_radius_px
};

@group(0) @binding(0) var<uniform> u: EdgeUniforms;

struct VOut {
  @builtin(position) pos: vec4<f32>,
  @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VOut {
  let p = vec2<f32>(f32((vi << 1u) & 2u), f32(vi & 2u));
  var o: VOut;
  o.uv = vec2<f32>(p.x, 1.0 - p.y);
  o.pos = vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
  return o;
}

const TAU: f32 = 6.28318530718;

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
  let lo = c / 12.92;
  let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
  return mix(hi, lo, step(c, vec3<f32>(0.04045)));
}

fn linear_to_srgb(c_in: vec3<f32>) -> vec3<f32> {
  let c = clamp(c_in, vec3<f32>(0.0), vec3<f32>(1.0));
  let lo = c * 12.92;
  let hi = 1.055 * pow(c, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
  return mix(hi, lo, step(c, vec3<f32>(0.0031308)));
}

fn linear_to_oklab(c: vec3<f32>) -> vec3<f32> {
  let l = 0.4122214708 * c.r + 0.5363325363 * c.g + 0.0514459929 * c.b;
  let m = 0.2119034982 * c.r + 0.6806995451 * c.g + 0.1073969566 * c.b;
  let s = 0.0883024619 * c.r + 0.2817188376 * c.g + 0.6299787005 * c.b;
  let l_ = pow(max(l, 0.0), 1.0 / 3.0);
  let m_ = pow(max(m, 0.0), 1.0 / 3.0);
  let s_ = pow(max(s, 0.0), 1.0 / 3.0);
  return vec3<f32>(
    0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_,
    1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_,
    0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_,
  );
}

fn oklab_to_linear(lab: vec3<f32>) -> vec3<f32> {
  let l_ = lab.x + 0.3963377774 * lab.y + 0.2158037573 * lab.z;
  let m_ = lab.x - 0.1055613458 * lab.y - 0.0638541728 * lab.z;
  let s_ = lab.x - 0.0894841775 * lab.y - 1.2914855480 * lab.z;
  let l = l_ * l_ * l_;
  let m = m_ * m_ * m_;
  let s = s_ * s_ * s_;
  return max(vec3<f32>(
    4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
  ), vec3<f32>(0.0));
}

fn lerp_oklch(srgb_a: vec3<f32>, srgb_b: vec3<f32>, t: f32) -> vec3<f32> {
  let la = linear_to_oklab(srgb_to_linear(srgb_a));
  let lb = linear_to_oklab(srgb_to_linear(srgb_b));
  let ca = length(la.yz);
  let cb = length(lb.yz);
  let ha = atan2(la.z, la.y);
  let hb = atan2(lb.z, lb.y);
  var dh = hb - ha;
  if (dh > 3.14159265) { dh = dh - TAU; }
  if (dh < -3.14159265) { dh = dh + TAU; }
  let h = ha + dh * t;
  let c = mix(ca, cb, t);
  let l = mix(la.x, lb.x, t);
  return oklab_to_linear(vec3<f32>(l, c * cos(h), c * sin(h)));
}

fn ign(px: vec2<f32>) -> f32 {
  return fract(52.9829189 * fract(dot(px, vec2<f32>(0.06711056, 0.00583715))));
}

@fragment
fn fs_main(in: VOut) -> @location(0) vec4<f32> {
  let res = max(u.resolution, vec2<f32>(1.0));
  let min_dim = max(min(res.x, res.y), 1.0);
  let thick = max(u.params.x, 2.0) / min_dim;
  let spread = clamp(u.params.y, 0.1, 1.0);
  let speed = clamp(u.params.z, 0.2, 2.5);
  let t = u.time * speed;

  let aspect = res.x / res.y;
  let d_top = select(10000.0, in.uv.y, u.edges.x > 0.5);
  let d_right = select(10000.0, 1.0 - in.uv.x, u.edges.y > 0.5);
  let d_bottom = select(10000.0, 1.0 - in.uv.y, u.edges.z > 0.5);
  let d_left = select(10000.0, in.uv.x, u.edges.w > 0.5);
  var edge_dist = min(min(d_top, d_bottom), min(d_left, d_right) * aspect);
  if (edge_dist > 100.0) {
    return vec4<f32>(0.0);
  }

  let theta = atan2(in.uv.y - 0.5, in.uv.x - 0.5) / TAU + 0.5;
  let bass = clamp(u.bands.x, 0.0, 1.0);
  let mid = clamp(u.bands.y, 0.0, 1.0);
  let high = clamp(u.bands.z, 0.0, 1.0);
  let pulse = clamp(u.bands.w, 0.0, 1.0);

  let color_phase = 0.5 + 0.5 * sin(theta * TAU + t * 0.28 + mid * 0.8);
  let tint_lin = lerp_oklch(u.primary, u.secondary, color_phase);

  var rim = thick * (0.75 + bass * 1.45 + pulse * 0.85);
  var bloom = thick * (2.6 + spread * 4.2 + bass * 3.5);
  var lobes = 1.0;
  var shimmer = 0.0;

  if (u.mode < 0.5) {
    let lobe_a = pow(0.5 + 0.5 * sin(theta * TAU * 3.0 - t * 1.15), 2.2);
    let lobe_b = pow(0.5 + 0.5 * sin(theta * TAU * 2.0 + t * 0.68 + 1.4), 2.6);
    let floor_v = 0.08 + bass * 0.18;
    lobes = clamp(floor_v + (0.45 + mid * 0.95) * (0.62 * lobe_a + 0.38 * lobe_b), 0.0, 1.4);
    shimmer = (0.5 + 0.5 * sin(theta * TAU * 17.0 - t * 4.2)) * high * 0.22;
  } else if (u.mode < 1.5) {
    let breath = 0.65 + 0.35 * sin(t * 0.55 + theta * TAU);
    rim = thick * (0.9 + 0.35 * sin(t * 0.4));
    bloom = thick * (3.2 + spread * 4.0);
    lobes = 0.72 * breath;
  } else if (u.mode < 2.5) {
    rim = thick * (0.6 + bass * 1.8 + pulse * 1.3);
    bloom = thick * (2.4 + spread * 4.0 + pulse * 4.2);
    lobes = 0.22 + bass * 0.65 + pulse * 0.85;
  } else if (u.mode < 3.5) {
    rim = thick * 0.85;
    bloom = thick * (2.6 + spread * 3.6);
    lobes = 0.55;
  } else if (u.mode < 4.5) {
    let arc1 = pow(0.5 + 0.5 * sin(theta * TAU - t * 1.05), 3.0);
    let arc2 = pow(0.5 + 0.5 * sin(theta * TAU - t * 1.05 + 3.14159265), 3.0);
    lobes = clamp(0.14 + 0.92 * max(arc1, arc2 * 0.8), 0.0, 1.2);
    shimmer = 0.08 * (0.5 + 0.5 * sin(theta * TAU * 9.0 - t * 2.5));
  } else {
    let b = 0.5 + 0.5 * sin(t * 0.85);
    let eased = b * b * (3.0 - 2.0 * b);
    rim = thick * (0.6 + eased * 1.15);
    bloom = thick * (2.0 + spread * (2.2 + eased * 3.6));
    lobes = 0.28 + eased * 0.72;
  }

  let cr = clamp(u.params.w / min_dim, 0.0, 0.12);
  if (cr > 0.001) {
    let q = abs(in.uv - vec2<f32>(0.5)) - (vec2<f32>(0.5) - vec2<f32>(cr / aspect, cr));
    let corner_d = length(max(q, vec2<f32>(0.0))) - cr;
    if (q.x > 0.0 && q.y > 0.0) {
      edge_dist = max(edge_dist, -corner_d);
    }
  }

  let core = exp(-edge_dist / max(rim, 0.003));
  let halo = exp(-edge_dist / max(bloom, 0.008)) * (0.28 + spread * 0.28);
  let mask = clamp((core + halo) * lobes + core * shimmer, 0.0, 1.0);
  let alpha = clamp(mask * u.intensity, 0.0, 0.92);

  var col = linear_to_srgb(tint_lin * (0.9 + 0.35 * core + 0.2 * pulse));
  let dither = (ign(in.pos.xy) - 0.5) / 255.0;
  col = clamp(col + vec3<f32>(dither), vec3<f32>(0.0), vec3<f32>(1.0));
  return vec4<f32>(col * alpha, alpha);
}
"#;

// ---------------------------------------------------------------------------
// Oklab / OKLCH & IGN CPU helpers (used for dt-normalized smoothing & tests)
// ---------------------------------------------------------------------------

pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

pub fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

#[allow(clippy::excessive_precision)]
pub fn linear_to_oklab(rgb: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = rgb;
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).max(0.0).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).max(0.0).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).max(0.0).cbrt();
    [
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    ]
}

#[allow(clippy::excessive_precision)]
pub fn oklab_to_linear(lab: [f32; 3]) -> [f32; 3] {
    let [ll, a, b] = lab;
    let l_ = ll + 0.3963377774 * a + 0.2158037573 * b;
    let m_ = ll - 0.1055613458 * a - 0.0638541728 * b;
    let s_ = ll - 0.0894841775 * a - 1.2914855480 * b;
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    [
        (4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s).max(0.0),
        (-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s).max(0.0),
        (-0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s).max(0.0),
    ]
}

pub fn oklab_to_oklch(lab: [f32; 3]) -> [f32; 3] {
    let c = (lab[1] * lab[1] + lab[2] * lab[2]).sqrt();
    let h = lab[2].atan2(lab[1]);
    [lab[0], c, h]
}

pub fn oklch_to_oklab(lch: [f32; 3]) -> [f32; 3] {
    [lch[0], lch[1] * lch[2].cos(), lch[1] * lch[2].sin()]
}

/// Shortest-arc perceptual color interpolation in OKLCH between two sRGB colors.
pub fn lerp_oklch(srgb_a: [f32; 3], srgb_b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    let la = oklab_to_oklch(linear_to_oklab(srgb_a.map(srgb_to_linear)));
    let lb = oklab_to_oklch(linear_to_oklab(srgb_b.map(srgb_to_linear)));
    let mut dh = lb[2] - la[2];
    if dh > std::f32::consts::PI {
        dh -= std::f32::consts::TAU;
    } else if dh < -std::f32::consts::PI {
        dh += std::f32::consts::TAU;
    }
    let lch = [la[0] + (lb[0] - la[0]) * t, la[1] + (lb[1] - la[1]) * t, la[2] + dh * t];
    oklab_to_linear(oklch_to_oklab(lch)).map(linear_to_srgb)
}

/// Interleaved Gradient Noise in `[0.0, 1.0)`.
#[allow(dead_code, clippy::excessive_precision)]
pub fn ign(px: f32, py: f32) -> f32 {
    (52.9829189 * (0.06711056 * px + 0.00583715 * py).fract()).fract()
}

/// Centered IGN dither delta strictly within `[-0.5 / 255.0, +0.5 / 255.0]`.
#[allow(dead_code)]
pub fn ign_dither(px: f32, py: f32) -> f32 {
    (ign(px, py) - 0.5) / 255.0
}

/// Frame-rate-independent smoothing state for overlay transitions.
#[derive(Clone, Copy, Debug)]
struct TransitionState {
    primary: [f32; 3],
    secondary: [f32; 3],
    intensity: f32,
    bands: [f32; 4],
}

impl Default for TransitionState {
    fn default() -> Self {
        let d = EdgeConfig::default();
        Self { primary: d.primary, secondary: d.secondary, intensity: 0.0, bands: [0.0; 4] }
    }
}

impl TransitionState {
    #[allow(dead_code)]
    fn step(&mut self, cfg: EdgeConfig, raw_bands: [f32; 4], dt: f32) {
        let dt = dt.clamp(0.0, 0.25);
        let color_k = exp_smooth(dt, 4.0);
        let target_i = if cfg.enabled && !cfg.minimized { cfg.intensity.clamp(0.0, 1.0) } else { 0.0 };
        let inten_k = exp_smooth(dt, 8.0);
        let target_sec = if cfg.two_color { cfg.secondary } else { cfg.primary };
        self.primary = lerp_oklch(self.primary, cfg.primary, color_k);
        self.secondary = lerp_oklch(self.secondary, target_sec, color_k);
        self.intensity += (target_i - self.intensity) * inten_k;
        for (cur, &tgt) in self.bands.iter_mut().zip(raw_bands.iter()) {
            let rate = if tgt > *cur { 22.0 } else { 7.5 };
            *cur += (tgt.clamp(0.0, 1.0) - *cur) * exp_smooth(dt, rate);
        }
    }
}

fn exp_smooth(dt: f32, rate: f32) -> f32 {
    1.0 - (-dt * rate).exp()
}

// ---------------------------------------------------------------------------
// Global state & public lifecycle API
// ---------------------------------------------------------------------------

static CONFIG: OnceLock<Mutex<EdgeConfig>> = OnceLock::new();
#[cfg_attr(not(windows), allow(dead_code))]
static RUNNING: AtomicBool = AtomicBool::new(false);
static STOP_REQ: AtomicBool = AtomicBool::new(false);
static WAYLAND_LOGGED: AtomicBool = AtomicBool::new(false);
static MONITOR_OVERRIDES: OnceLock<Mutex<MonitorOverrides>> = OnceLock::new();

#[derive(Default, Clone)]
struct MonitorOverrides {
    #[cfg_attr(not(windows), allow(dead_code))]
    disabled: Vec<String>,
    #[cfg_attr(not(windows), allow(dead_code))]
    gains: std::collections::HashMap<String, f32>,
}

fn overrides_slot() -> &'static Mutex<MonitorOverrides> {
    MONITOR_OVERRIDES.get_or_init(|| Mutex::new(MonitorOverrides::default()))
}

/// Update per-monitor enable/disable list and brightness gain multipliers.
pub fn set_monitor_overrides(disabled: Vec<String>, gains: std::collections::HashMap<String, f32>) {
    *overrides_slot().lock().unwrap_or_else(|e| e.into_inner()) = MonitorOverrides { disabled, gains };
}

#[cfg_attr(not(windows), allow(dead_code))]
fn monitor_disabled(id: &str) -> bool {
    overrides_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .disabled
        .iter()
        .any(|d| d == id)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn monitor_gain(id: &str) -> f32 {
    overrides_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .gains
        .get(id)
        .copied()
        .unwrap_or(1.0)
        .clamp(0.3, 1.5)
}

/// Enumerate connected displays for per-monitor Bezel edge-glow controls.
pub fn list_monitors() -> Vec<MonitorInfo> {
    #[cfg(windows)]
    {
        windows_impl::enumerate_monitors()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

fn config_slot() -> &'static Mutex<EdgeConfig> {
    CONFIG.get_or_init(|| Mutex::new(EdgeConfig::default()))
}

fn current_config() -> EdgeConfig {
    *config_slot().lock().unwrap_or_else(|e| e.into_inner())
}

/// Update the overlay configuration and start/wake the overlay thread as needed.
pub fn update(cfg: EdgeConfig) {
    *config_slot().lock().unwrap_or_else(|e| e.into_inner()) = cfg;

    if wayland_blocked() {
        if cfg.enabled && !WAYLAND_LOGGED.swap(true, Ordering::Relaxed) {
            log::info!("edge-overlay: Wayland session detected; global overlay positioning is blocked (no-op)");
        }
        return;
    }

    if !is_supported() {
        return;
    }

    #[cfg(windows)]
    {
        if cfg.enabled {
            STOP_REQ.store(false, Ordering::Relaxed);
            windows_impl::ensure_started();
            windows_impl::wake();
        } else if RUNNING.load(Ordering::Relaxed) {
            windows_impl::wake();
        }
    }

    #[cfg(target_os = "macos")]
    {
        let _ = macos_impl::set_ignores_mouse_events;
    }
}

/// Hide all overlay windows and ask the overlay thread to stop cleanly.
#[allow(dead_code)]
pub fn stop() {
    let mut cfg = current_config();
    cfg.enabled = false;
    *config_slot().lock().unwrap_or_else(|e| e.into_inner()) = cfg;
    STOP_REQ.store(true, Ordering::Relaxed);
    #[cfg(windows)]
    windows_impl::wake();
}

// ---------------------------------------------------------------------------
// macOS click-through helper
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
mod macos_impl {
    use std::ffi::c_void;

    /// Configures an `NSWindow*` to ignore mouse events for click-through overlays.
    #[allow(dead_code)]
    pub unsafe fn set_ignores_mouse_events(ns_window: *mut c_void) {
        if ns_window.is_null() {
            return;
        }
        // SAFETY: caller passes a valid NSWindow pointer on macOS.
        unsafe {
            let win = ns_window.cast::<objc2::runtime::AnyObject>();
            let _: () = objc2::msg_send![win, setIgnoresMouseEvents: true];
        }
    }
}

// ---------------------------------------------------------------------------
// Windows raw `tao` + `wgpu` overlay backend
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod windows_impl {
    use std::sync::atomic::Ordering;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use tao::dpi::{PhysicalPosition, PhysicalSize};
    use tao::event::{Event, StartCause};
    use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
    use tao::platform::windows::{EventLoopBuilderExtWindows, WindowBuilderExtWindows, WindowExtWindows};
    use tao::window::{Window, WindowBuilder};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowLongPtrW, SetWindowPos,
        WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
    };

    use super::{
        EDGE_FRAG_WGSL, EdgeConfig, RUNNING, STOP_REQ, TransitionState, current_config, shared_time, should_redraw,
    };

    #[derive(Clone, Copy, Debug)]
    struct Wake;

    static PROXY: OnceLock<Mutex<Option<EventLoopProxy<Wake>>>> = OnceLock::new();

    fn proxy_slot() -> &'static Mutex<Option<EventLoopProxy<Wake>>> {
        PROXY.get_or_init(|| Mutex::new(None))
    }

    pub fn wake() {
        if let Some(p) = proxy_slot().lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let _ = p.send_event(Wake);
        }
    }

    pub fn ensure_started() {
        if RUNNING.swap(true, Ordering::AcqRel) {
            return;
        }
        let res = std::thread::Builder::new().name("edge-overlay".into()).spawn(run_thread);
        if let Err(e) = res {
            log::warn!("edge-overlay: failed to spawn thread: {e}");
            RUNNING.store(false, Ordering::Release);
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct EdgeUniformBytes {
        resolution: [f32; 2],
        time: f32,
        intensity: f32,
        primary: [f32; 3],
        mode: f32,
        secondary: [f32; 3],
        _pad: f32,
        bands: [f32; 4],
        edges: [f32; 4],
        params: [f32; 4],
    }

    impl EdgeUniformBytes {
        fn as_bytes(&self) -> Vec<u8> {
            let vals = [
                self.resolution[0],
                self.resolution[1],
                self.time,
                self.intensity,
                self.primary[0],
                self.primary[1],
                self.primary[2],
                self.mode,
                self.secondary[0],
                self.secondary[1],
                self.secondary[2],
                self._pad,
                self.bands[0],
                self.bands[1],
                self.bands[2],
                self.bands[3],
                self.edges[0],
                self.edges[1],
                self.edges[2],
                self.edges[3],
                self.params[0],
                self.params[1],
                self.params[2],
                self.params[3],
            ];
            vals.iter().flat_map(|f| f.to_ne_bytes()).collect()
        }
    }

    struct MonitorSurface {
        id: String,
        window: Arc<Window>,
        surface: wgpu::Surface<'static>,
        config: wgpu::SurfaceConfiguration,
        uniform_buf: wgpu::Buffer,
        bind_group: wgpu::BindGroup,
        size: [f32; 2],
        bounds: (i32, i32, i32, i32),
    }

    pub fn enumerate_monitors() -> Vec<super::MonitorInfo> {
        use windows::core::BOOL;
        use windows::Win32::Foundation::{LPARAM, RECT};
        use windows::Win32::Graphics::Gdi::{
            EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
        };
        unsafe extern "system" fn cb(hm: HMONITOR, _hdc: HDC, _rc: *mut RECT, data: LPARAM) -> BOOL {
            let out = unsafe { &mut *(data.0 as *mut Vec<super::MonitorInfo>) };
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if unsafe { GetMonitorInfoW(hm, (&mut info as *mut MONITORINFOEXW).cast()).as_bool() } {
                let len = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
                let id = String::from_utf16_lossy(&info.szDevice[..len]);
                let rc = info.monitorInfo.rcMonitor;
                let primary = (info.monitorInfo.dwFlags & 1) != 0;
                let idx = out.len() + 1;
                let name = if primary {
                    format!("Display {idx} (Primary)")
                } else {
                    format!("Display {idx}")
                };
                out.push(super::MonitorInfo {
                    id,
                    name,
                    width: (rc.right - rc.left).max(0) as u32,
                    height: (rc.bottom - rc.top).max(0) as u32,
                    is_primary: primary,
                });
            }
            BOOL(1)
        }
        let mut out: Vec<super::MonitorInfo> = Vec::new();
        unsafe {
            let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut out as *mut _ as isize));
        }
        out
    }

    fn monitor_work_rect(x: i32, y: i32, w: i32, h: i32) -> (i32, i32, i32, i32) {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
        };
        let pt = POINT { x: x + w / 2, y: y + h / 2 };
        unsafe {
            let hm = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hm, &mut mi).as_bool() {
                let wr = mi.rcWork;
                return (wr.left, wr.top, (wr.right - wr.left).max(1), (wr.bottom - wr.top).max(1));
            }
        }
        (x, y, w, h)
    }

    fn is_monitor_fullscreen(bounds: (i32, i32, i32, i32)) -> bool {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect};
        unsafe {
            let fg = GetForegroundWindow();
            if fg.0.is_null() {
                return false;
            }
            let mut rc = RECT::default();
            if GetWindowRect(fg, &mut rc).is_err() {
                return false;
            }
            let (mx, my, mw, mh) = bounds;
            rc.left <= mx + 2 && rc.top <= my + 2 && rc.right >= mx + mw - 2 && rc.bottom >= my + mh - 2
        }
    }

    struct GpuState {
        device: wgpu::Device,
        queue: wgpu::Queue,
        pipeline: wgpu::RenderPipeline,
        layout: wgpu::BindGroupLayout,
        format: wgpu::TextureFormat,
        alpha_mode: wgpu::CompositeAlphaMode,
    }

    fn init_gpu(instance: &wgpu::Instance, surface: &wgpu::Surface<'_>) -> Option<GpuState> {
        let rt = tokio::runtime::Builder::new_current_thread().build().ok()?;
        let adapter = rt
            .block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: Some(surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            }))
            .ok()?;
        let (device, queue) = rt
            .block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("edge-overlay"),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                ..Default::default()
            }))
            .ok()?;

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm))
            .or_else(|| caps.formats.first().copied())?;
        let alpha_mode = [
            wgpu::CompositeAlphaMode::PreMultiplied,
            wgpu::CompositeAlphaMode::PostMultiplied,
            wgpu::CompositeAlphaMode::Auto,
            wgpu::CompositeAlphaMode::Opaque,
        ]
        .into_iter()
        .find(|m| caps.alpha_modes.contains(m))
        .unwrap_or(wgpu::CompositeAlphaMode::Opaque);

        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("edge-overlay shader"),
            source: wgpu::ShaderSource::Wgsl(EDGE_FRAG_WGSL.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("edge-overlay layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("edge-overlay pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("edge-overlay pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            multiview_mask: None,
            cache: None,
        });
        Some(GpuState { device, queue, pipeline, layout, format, alpha_mode })
    }

    fn apply_click_through_and_bounds(window: &Window, x: i32, y: i32, w: i32, h: i32) {
        let hwnd = HWND(window.hwnd() as *mut std::ffi::c_void);
        // SAFETY: valid top-level HWND created on this thread; applies toolwindow,
        // no-activate, layered, and click-through flags before showing at exact bounds.
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let flags = WS_EX_TOOLWINDOW.0 as isize
                | WS_EX_NOACTIVATE.0 as isize
                | WS_EX_TRANSPARENT.0 as isize
                | WS_EX_LAYERED.0 as isize;
            let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | flags);
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
            );
        }
    }

    fn render_surface(gpu: &GpuState, ms: &mut MonitorSurface, cfg: EdgeConfig, state: &TransitionState, time: f32, gain: f32) {
        let u = EdgeUniformBytes {
            resolution: ms.size,
            time,
            intensity: (state.intensity * gain).clamp(0.0, 1.0),
            primary: state.primary,
            mode: cfg.mode.as_index(),
            secondary: state.secondary,
            _pad: 0.0,
            bands: state.bands,
            edges: cfg.edges.as_vec4(),
            params: [cfg.thickness, cfg.glow_spread, cfg.speed, cfg.corner_radius],
        };
        gpu.queue.write_buffer(&ms.uniform_buf, 0, &u.as_bytes());

        let frame = match ms.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(tex) | wgpu::CurrentSurfaceTexture::Suboptimal(tex) => tex,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                ms.surface.configure(&gpu.device, &ms.config);
                return;
            }
            wgpu::CurrentSurfaceTexture::Timeout
            | wgpu::CurrentSurfaceTexture::Occluded
            | wgpu::CurrentSurfaceTexture::Validation => return,
        };

        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("edge-overlay") });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("edge-overlay pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&gpu.pipeline);
            pass.set_bind_group(0, &ms.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        gpu.queue.submit(std::iter::once(encoder.finish()));
        gpu.queue.present(frame);
    }

    fn run_thread() {
        let event_loop = EventLoopBuilder::<Wake>::with_user_event().with_any_thread(true).build();
        *proxy_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(event_loop.create_proxy());

        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = crate::renderer::overlay_backends();
        let instance = wgpu::Instance::new(desc);

        let mut gpu: Option<GpuState> = None;
        let mut surfaces: Vec<MonitorSurface> = Vec::new();
        let mut visible = false;
        let mut state = TransitionState::default();
        let mut last_tick = Instant::now();
        let mut settled_static = false;
        let mut last_taskbar_inset = false;

        let build_surfaces = move |el: &tao::event_loop::EventLoopWindowTarget<Wake>,
                                   gpu: &mut Option<GpuState>,
                                   surfaces: &mut Vec<MonitorSurface>,
                                   taskbar_inset: bool| {
            surfaces.clear();
            let mon_infos = enumerate_monitors();
            for (idx, mon) in el.available_monitors().enumerate() {
                let pos: PhysicalPosition<i32> = mon.position();
                let sz: PhysicalSize<u32> = mon.size();
                if sz.width == 0 || sz.height == 0 {
                    continue;
                }
                let id = mon_infos
                    .get(idx)
                    .map(|m| m.id.clone())
                    .or_else(|| mon.name())
                    .unwrap_or_else(|| format!("display-{}", idx + 1));
                let (bx, by, bw, bh) = if taskbar_inset {
                    monitor_work_rect(pos.x, pos.y, sz.width as i32, sz.height as i32)
                } else {
                    (pos.x, pos.y, sz.width as i32, sz.height as i32)
                };
                let Ok(win) = WindowBuilder::new()
                    .with_title("BitChord Edge Glow")
                    .with_visible(false)
                    .with_decorations(false)
                    .with_transparent(true)
                    .with_always_on_top(true)
                    .with_skip_taskbar(true)
                    .with_position(PhysicalPosition::new(bx, by))
                    .with_inner_size(PhysicalSize::new(bw as u32, bh as u32))
                    .build(el)
                else {
                    continue;
                };
                let win = Arc::new(win);
                let Ok(surface) = instance.create_surface(win.clone()) else {
                    continue;
                };
                if gpu.is_none() {
                    *gpu = init_gpu(&instance, &surface);
                }
                let Some(g) = gpu.as_ref() else {
                    break;
                };
                let config = wgpu::SurfaceConfiguration {
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    format: g.format,
                    color_space: wgpu::SurfaceColorSpace::default(),
                    width: bw as u32,
                    height: bh as u32,
                    present_mode: wgpu::PresentMode::Fifo,
                    alpha_mode: g.alpha_mode,
                    view_formats: vec![],
                    desired_maximum_frame_latency: 1,
                };
                surface.configure(&g.device, &config);
                let uniform_buf = g.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("edge-overlay uniforms"),
                    size: 96,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let bind_group = g.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("edge-overlay bind group"),
                    layout: &g.layout,
                    entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniform_buf.as_entire_binding() }],
                });
                // Apply bounds and WS_EX_* click-through flags before showing!
                apply_click_through_and_bounds(&win, bx, by, bw, bh);
                surfaces.push(MonitorSurface {
                    id,
                    window: win,
                    surface,
                    config,
                    uniform_buf,
                    bind_group,
                    size: [bw as f32, bh as f32],
                    bounds: (pos.x, pos.y, sz.width as i32, sz.height as i32),
                });
            }
        };

        event_loop.run(move |event, elwt, control_flow| {
            if STOP_REQ.load(Ordering::Relaxed) {
                for s in &surfaces {
                    s.window.set_visible(false);
                }
                surfaces.clear();
                *proxy_slot().lock().unwrap_or_else(|e| e.into_inner()) = None;
                RUNNING.store(false, Ordering::Release);
                *control_flow = ControlFlow::Exit;
                return;
            }

            let wake_now = matches!(
                event,
                Event::NewEvents(StartCause::Init)
                    | Event::NewEvents(StartCause::ResumeTimeReached { .. })
                    | Event::UserEvent(Wake)
            );
            if !wake_now {
                return;
            }

            let cfg = current_config();
            let now = Instant::now();
            let dt = now.duration_since(last_tick).as_secs_f32();
            last_tick = now;

            if !cfg.enabled || cfg.minimized {
                if visible {
                    for s in &surfaces {
                        s.window.set_visible(false);
                    }
                    visible = false;
                }
                settled_static = false;
                *control_flow = ControlFlow::Wait;
                return;
            }

            if surfaces.is_empty() || last_taskbar_inset != cfg.taskbar_inset {
                last_taskbar_inset = cfg.taskbar_inset;
                build_surfaces(elwt, &mut gpu, &mut surfaces, cfg.taskbar_inset);
                if surfaces.is_empty() {
                    log::warn!("edge-overlay: no overlay surfaces created; pausing");
                    *control_flow = ControlFlow::Wait;
                    return;
                }
                visible = true;
            } else if !visible {
                for s in &surfaces {
                    if !super::monitor_disabled(&s.id) {
                        s.window.set_visible(true);
                    }
                }
                visible = true;
            }

            let redraw = should_redraw(cfg);
            if !redraw && settled_static {
                *control_flow = ControlFlow::Wait;
                return;
            }

            let b = crate::audio::spectrum::bands();
            let raw_bands = if redraw { [b.bass, b.mid, b.high, b.pulse] } else { [0.0; 4] };
            state.step(cfg, raw_bands, dt);
            let time = shared_time();

            if let Some(g) = gpu.as_ref() {
                for s in &mut surfaces {
                    let hidden = super::monitor_disabled(&s.id)
                        || (cfg.pause_on_fullscreen && is_monitor_fullscreen(s.bounds));
                    if hidden {
                        s.window.set_visible(false);
                        continue;
                    }
                    s.window.set_visible(true);
                    let gain = super::monitor_gain(&s.id);
                    render_surface(g, s, cfg, &state, time, gain);
                }
            }

            if redraw {
                settled_static = false;
                *control_flow = ControlFlow::WaitUntil(now + Duration::from_millis(16));
            } else {
                settled_static = true;
                *control_flow = ControlFlow::Wait;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oklab_round_trip_and_midpoint() {
        let samples = [[0.0, 0.0, 0.0], [1.0, 1.0, 1.0], [0.92, 0.28, 0.44], [0.18, 0.55, 0.96]];
        for srgb in samples {
            let lin = srgb.map(srgb_to_linear);
            let back = oklab_to_linear(linear_to_oklab(lin)).map(linear_to_srgb);
            for i in 0..3 {
                assert!((srgb[i] - back[i]).abs() < 1e-4, "mismatch for {srgb:?}: {back:?}");
            }
        }
        let mid = lerp_oklch([1.0, 0.0, 0.0], [0.0, 0.0, 1.0], 0.5);
        assert!(mid.iter().all(|&c| (0.0..=1.0).contains(&c)));
        assert!((lerp_oklch([0.2, 0.4, 0.8], [0.9, 0.1, 0.3], 0.0)[0] - 0.2).abs() < 1e-4);
        assert!((lerp_oklch([0.2, 0.4, 0.8], [0.9, 0.1, 0.3], 1.0)[0] - 0.9).abs() < 1e-4);
    }

    #[test]
    fn ign_dither_stays_within_half_lsb() {
        let limit = 0.5 / 255.0 + 1e-7;
        for y in 0..32 {
            for x in 0..32 {
                let d = ign_dither(x as f32, y as f32);
                assert!((-limit..=limit).contains(&d), "dither out of range: {d}");
            }
        }
    }

    #[test]
    fn glow_mode_round_trip_and_pause_gating() {
        for mode in GlowMode::ALL {
            assert_eq!(GlowMode::from_key(mode.key()), mode);
        }
        let base = EdgeConfig { enabled: true, playing: true, minimized: false, mode: GlowMode::Spectral, ..Default::default() };
        assert!(should_redraw(base));
        assert!(!should_redraw(EdgeConfig { enabled: false, ..base }));
        assert!(!should_redraw(EdgeConfig { playing: false, ..base }));
        assert!(!should_redraw(EdgeConfig { minimized: true, ..base }));
        assert!(!should_redraw(EdgeConfig { mode: GlowMode::Static, ..base }));
        assert!(should_redraw(EdgeConfig { mode: GlowMode::Static, test_beat_active: true, ..base }));
        assert!(should_redraw(EdgeConfig { mode: GlowMode::Ambient, playing: false, ..base }));
        assert!(should_redraw(EdgeConfig { mode: GlowMode::Cyclic, playing: false, ..base }));
        assert!(should_redraw(EdgeConfig { mode: GlowMode::Breathe, playing: false, ..base }));
        assert!(should_redraw(EdgeConfig { mode: GlowMode::Pulse, ..base }));
    }

    #[test]
    fn transitions_are_dt_normalized() {
        let cfg = EdgeConfig {
            enabled: true,
            playing: true,
            intensity: 1.0,
            primary: [1.0, 0.2, 0.4],
            secondary: [0.1, 0.7, 1.0],
            ..Default::default()
        };
        let mut s_big = TransitionState::default();
        s_big.step(cfg, [1.0, 0.5, 0.2, 0.8], 0.1);

        let mut s_small = TransitionState::default();
        for _ in 0..10 {
            s_small.step(cfg, [1.0, 0.5, 0.2, 0.8], 0.01);
        }
        assert!((s_big.intensity - s_small.intensity).abs() < 1e-3);
        assert!((s_big.bands[0] - s_small.bands[0]).abs() < 1e-3);
    }
}
