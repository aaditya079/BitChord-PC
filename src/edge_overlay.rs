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
    #[allow(dead_code)]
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
#[cfg_attr(not(windows), allow(dead_code))]
static EPOCH: OnceLock<Instant> = OnceLock::new();

/// Elapsed seconds since the shared overlay epoch.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn shared_time() -> f32 {
    EPOCH.get_or_init(Instant::now).elapsed().as_secs_f32()
}

/// Whether the overlay should continue actively redrawing frames.
///
/// Redrawing pauses when disabled, minimized, or in [`GlowMode::Static`] (unless a
/// synthetic test beat is playing). Ambient/Cyclic/Breathe modes animate gently even
/// when paused; music-reactive modes animate while playing or during a test beat.
#[cfg_attr(not(windows), allow(dead_code))]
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
    shimmer = (0.5 + 0.5 * sin(cos(theta * TAU) * 6.0 + sin(theta * TAU) * 6.0 - t * 4.2)) * high * 0.22;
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
#[allow(dead_code)]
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
    shimmer = (0.5 + 0.5 * sin(cos(theta * TAU) * 6.0 + sin(theta * TAU) * 6.0 - t * 4.2)) * high * 0.22;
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
#[cfg_attr(not(windows), allow(dead_code))]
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
    #[cfg_attr(not(windows), allow(unused_variables))]
    let changed = {
        let mut slot = overrides_slot().lock().unwrap_or_else(|e| e.into_inner());
        let diff = slot.disabled != disabled || slot.gains != gains;
        if diff {
            *slot = MonitorOverrides { disabled, gains };
        }
        diff
    };
    #[cfg(windows)]
    if changed && RUNNING.load(Ordering::Relaxed) {
        windows_impl::wake();
    }
    #[cfg(not(windows))]
    let _ = changed;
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

/// Enumerate connected displays for per-monitor Bezel edge-glow controls (cached for 2s).
pub fn list_monitors() -> Vec<MonitorInfo> {
    #[cfg(windows)]
    {
        static CACHE: OnceLock<Mutex<(Option<Instant>, Vec<MonitorInfo>)>> = OnceLock::new();
        let slot = CACHE.get_or_init(|| Mutex::new((None, Vec::new())));
        let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
        let stale = guard.0.is_none_or(|t| t.elapsed().as_secs() >= 2);
        if stale {
            let fresh = windows_impl::enumerate_monitors();
            guard.0 = Some(Instant::now());
            guard.1 = fresh;
        }
        guard.1.clone()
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
    #[cfg_attr(not(windows), allow(unused_variables))]
    let changed = {
        let mut slot = config_slot().lock().unwrap_or_else(|e| e.into_inner());
        let prev = *slot;
        *slot = cfg;
        prev.enabled != cfg.enabled
            || prev.mode != cfg.mode
            || prev.two_color != cfg.two_color
            || prev.taskbar_inset != cfg.taskbar_inset
            || prev.pause_on_fullscreen != cfg.pause_on_fullscreen
            || prev.playing != cfg.playing
            || prev.minimized != cfg.minimized
            || prev.test_beat_active != cfg.test_beat_active
            || prev.edges != cfg.edges
            || (prev.intensity - cfg.intensity).abs() > 1e-3
            || (prev.thickness - cfg.thickness).abs() > 1e-2
            || (prev.glow_spread - cfg.glow_spread).abs() > 1e-3
            || (prev.speed - cfg.speed).abs() > 1e-3
            || (prev.corner_radius - cfg.corner_radius).abs() > 1e-2
            || (prev.primary[0] - cfg.primary[0]).abs() > 1e-3
            || (prev.primary[1] - cfg.primary[1]).abs() > 1e-3
            || (prev.primary[2] - cfg.primary[2]).abs() > 1e-3
            || (prev.secondary[0] - cfg.secondary[0]).abs() > 1e-3
            || (prev.secondary[1] - cfg.secondary[1]).abs() > 1e-3
            || (prev.secondary[2] - cfg.secondary[2]).abs() > 1e-3
    };

    if wayland_blocked() {
        if cfg.enabled && !WAYLAND_LOGGED.swap(true, Ordering::Relaxed) {
            log::info!("edge-overlay: Wayland session detected; global overlay positioning is blocked (no-op)");
        }
        return;
    }

    if is_supported() {
        #[cfg(windows)]
        {
            if cfg.enabled {
                STOP_REQ.store(false, Ordering::Relaxed);
                windows_impl::ensure_started();
                if changed {
                    windows_impl::wake();
                }
            } else if changed && RUNNING.load(Ordering::Relaxed) {
                windows_impl::wake();
            }
        }

        #[cfg(target_os = "macos")]
        {
            let _ = macos_impl::set_ignores_mouse_events;
        }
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
// Windows crash-proof layered DIB overlay backend (`UpdateLayeredWindow`)
// ---------------------------------------------------------------------------
// Avoids creating a second Vulkan/DX12/GL swapchain inside a background thread
// (which conflicts with eframe's OpenGL context + `WS_EX_LAYERED` on Windows and
// triggers driver freezes / `0xc000041d` callbacks). Instead, we render only the
// thin screen-edge border pixels into a premultiplied 32-bit ARGB DIB section and
// composite with `UpdateLayeredWindow`.

#[cfg(windows)]
mod windows_impl {
    use std::ffi::c_void;
    use std::sync::atomic::Ordering;
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
        CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject,
        EnumDisplayMonitors, GetDC, GetMonitorInfoW, HDC, HGDIOBJ, HMONITOR, MONITOR_DEFAULTTONEAREST,
        MONITORINFO, MONITORINFOEXW, MonitorFromPoint, ReleaseDC, SelectObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetForegroundWindow,
        GetWindowRect, HWND_TOPMOST, MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SW_HIDE,
        SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowPos, ShowWindow,
        TranslateMessage, ULW_ALPHA, UpdateLayeredWindow, WNDCLASSW, WS_EX_LAYERED,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    };
    use windows::core::{BOOL, PCWSTR};

    use super::{
        EdgeConfig, GlowMode, RUNNING, STOP_REQ, TransitionState, current_config, ign,
        lerp_oklch, shared_time, should_redraw,
    };

    static THREAD: OnceLock<Mutex<Option<std::thread::Thread>>> = OnceLock::new();
    static CLASS_REG: OnceLock<()> = OnceLock::new();

    fn thread_slot() -> &'static Mutex<Option<std::thread::Thread>> {
        THREAD.get_or_init(|| Mutex::new(None))
    }

    pub fn wake() {
        if let Some(t) = thread_slot().lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            t.unpark();
        }
    }

    pub fn ensure_started() {
        if RUNNING.swap(true, Ordering::AcqRel) {
            return;
        }
        let res = std::thread::Builder::new().name("edge-overlay".into()).spawn(|| {
            let _ = std::panic::catch_unwind(run_thread);
            *thread_slot().lock().unwrap_or_else(|e| e.into_inner()) = None;
            RUNNING.store(false, Ordering::Release);
        });
        if let Err(e) = res {
            log::warn!("edge-overlay: failed to spawn thread: {e}");
            RUNNING.store(false, Ordering::Release);
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe extern "system" fn overlay_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    fn ensure_class_registered() {
        CLASS_REG.get_or_init(|| {
            let name = to_wide("BitChordBezelOverlay");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(overlay_wnd_proc),
                lpszClassName: PCWSTR(name.as_ptr()),
                ..Default::default()
            };
            unsafe {
                let _ = RegisterClassW(&wc);
            }
        });
    }

    struct RawMonitor {
        id: String,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        work_x: i32,
        work_y: i32,
        work_w: i32,
        work_h: i32,
        is_primary: bool,
    }

    fn enumerate_raw_monitors() -> Vec<RawMonitor> {
        unsafe extern "system" fn cb(hm: HMONITOR, _hdc: HDC, _rc: *mut RECT, data: LPARAM) -> BOOL {
            let out = unsafe { &mut *(data.0 as *mut Vec<RawMonitor>) };
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if unsafe { GetMonitorInfoW(hm, (&mut info as *mut MONITORINFOEXW).cast()).as_bool() } {
                let len = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
                let id = String::from_utf16_lossy(&info.szDevice[..len]);
                let rc = info.monitorInfo.rcMonitor;
                let wr = info.monitorInfo.rcWork;
                let primary = (info.monitorInfo.dwFlags & 1) != 0;
                out.push(RawMonitor {
                    id,
                    x: rc.left,
                    y: rc.top,
                    w: (rc.right - rc.left).max(1),
                    h: (rc.bottom - rc.top).max(1),
                    work_x: wr.left,
                    work_y: wr.top,
                    work_w: (wr.right - wr.left).max(1),
                    work_h: (wr.bottom - wr.top).max(1),
                    is_primary: primary,
                });
            }
            BOOL(1)
        }
        let mut out: Vec<RawMonitor> = Vec::new();
        unsafe {
            let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut out as *mut _ as isize));
        }
        out
    }

    pub fn enumerate_monitors() -> Vec<super::MonitorInfo> {
        enumerate_raw_monitors()
            .into_iter()
            .enumerate()
            .map(|(idx, m)| super::MonitorInfo {
                id: m.id,
                name: if m.is_primary {
                    format!("Display {} (Primary)", idx + 1)
                } else {
                    format!("Display {}", idx + 1)
                },
                width: m.w as u32,
                height: m.h as u32,
                is_primary: m.is_primary,
            })
            .collect()
    }

    fn is_monitor_fullscreen(bounds: (i32, i32, i32, i32)) -> bool {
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

    struct StripSurface {
        id: String,
        hwnd: HWND,
        mem_dc: HDC,
        bmp: HGDIOBJ,
        bits: *mut u32,
        w: i32,
        h: i32,
        x: i32,
        y: i32,
        bounds: (i32, i32, i32, i32),
        visible: bool,
    }

    impl Drop for StripSurface {
        fn drop(&mut self) {
            unsafe {
                if !self.hwnd.0.is_null() {
                    let _ = DestroyWindow(self.hwnd);
                }
                if !self.bmp.0.is_null() {
                    let _ = DeleteObject(self.bmp);
                }
                if !self.mem_dc.0.is_null() {
                    let _ = DeleteDC(self.mem_dc);
                }
            }
        }
    }

    impl StripSurface {
        fn create(mon: &RawMonitor, taskbar_inset: bool) -> Option<Self> {
            let (x, y, w, h) = if taskbar_inset {
                (mon.work_x, mon.work_y, mon.work_w, mon.work_h)
            } else {
                (mon.x, mon.y, mon.w, mon.h)
            };
            if w <= 0 || h <= 0 {
                return None;
            }
            ensure_class_registered();
            let class_name = to_wide("BitChordBezelOverlay");
            let title = to_wide("BitChord Bezel");
            let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let hwnd = unsafe {
                CreateWindowExW(
                    ex,
                    PCWSTR(class_name.as_ptr()),
                    PCWSTR(title.as_ptr()),
                    WS_POPUP,
                    x,
                    y,
                    w,
                    h,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .ok()?;

            let screen_dc = unsafe { GetDC(None) };
            let mem_dc = unsafe { CreateCompatibleDC(Some(screen_dc)) };
            unsafe {
                let _ = ReleaseDC(None, screen_dc);
            }
            if mem_dc.0.is_null() {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                return None;
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits_ptr: *mut c_void = std::ptr::null_mut();
            let bmp = unsafe {
                CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
            };
            let Ok(hbm) = bmp else {
                unsafe {
                    let _ = DeleteDC(mem_dc);
                    let _ = DestroyWindow(hwnd);
                }
                return None;
            };
            if bits_ptr.is_null() {
                unsafe {
                    let _ = DeleteObject(hbm.into());
                    let _ = DeleteDC(mem_dc);
                    let _ = DestroyWindow(hwnd);
                }
                return None;
            }
            unsafe {
                let _ = SelectObject(mem_dc, hbm.into());
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    x,
                    y,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }

            Some(Self {
                id: mon.id.clone(),
                hwnd,
                mem_dc,
                bmp: hbm.into(),
                bits: bits_ptr.cast::<u32>(),
                w,
                h,
                x,
                y,
                bounds: (mon.x, mon.y, mon.w, mon.h),
                visible: true,
            })
        }

        fn set_visible(&mut self, vis: bool) {
            if self.visible == vis {
                return;
            }
            self.visible = vis;
            unsafe {
                let _ = ShowWindow(self.hwnd, if vis { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
        }

        fn render(&mut self, cfg: EdgeConfig, state: &TransitionState, time: f32, gain: f32) {
            let w = self.w as usize;
            let h = self.h as usize;
            let total = w * h;
            // SAFETY: DIB section is allocated for `w * h` u32 BGRA pixels.
            let pixels = unsafe { std::slice::from_raw_parts_mut(self.bits, total) };
            pixels.fill(0);

            let min_dim = (self.w.min(self.h) as f32).max(1.0);
            let thick = cfg.thickness.clamp(2.0, 48.0) / min_dim;
            let spread = cfg.glow_spread.clamp(0.1, 1.0);
            let speed = cfg.speed.clamp(0.2, 2.5);
            let t = time * speed;
            let bass = state.bands[0].clamp(0.0, 1.0);
            let mid = state.bands[1].clamp(0.0, 1.0);
            let high = state.bands[2].clamp(0.0, 1.0);
            let pulse = state.bands[3].clamp(0.0, 1.0);
            let eff_intensity = (state.intensity * gain).clamp(0.0, 1.0);
            if eff_intensity < 0.005 {
                self.present();
                return;
            }

            let mut rim = thick * (0.75 + bass * 1.45 + pulse * 0.85);
            let mut bloom = thick * (2.6 + spread * 4.2 + bass * 3.5);
            match cfg.mode {
                GlowMode::Ambient => {
                    rim = thick * (0.9 + 0.35 * (t * 0.4).sin());
                    bloom = thick * (3.2 + spread * 4.0);
                }
                GlowMode::Pulse => {
                    rim = thick * (0.6 + bass * 1.8 + pulse * 1.3);
                    bloom = thick * (2.4 + spread * 4.0 + pulse * 4.2);
                }
                GlowMode::Static => {
                    rim = thick * 0.85;
                    bloom = thick * (2.6 + spread * 3.6);
                }
                GlowMode::Breathe => {
                    let b = 0.5 + 0.5 * (t * 0.85).sin();
                    let eased = b * b * (3.0 - 2.0 * b);
                    rim = thick * (0.6 + eased * 1.15);
                    bloom = thick * (2.0 + spread * (2.2 + eased * 3.6));
                }
                GlowMode::Spectral | GlowMode::Cyclic => {}
            }

            // Maximum distance where glow contributes > 1/255 alpha; skip the empty interior!
            let max_d_px = ((bloom * 4.2 * min_dim).ceil() as usize).clamp(8, (w.min(h) / 2).max(8));
            let top_on = cfg.edges.top;
            let right_on = cfg.edges.right;
            let bottom_on = cfg.edges.bottom;
            let left_on = cfg.edges.left;
            if !top_on && !right_on && !bottom_on && !left_on {
                self.present();
                return;
            }

            let aspect = w as f32 / h as f32;
            let cr = (cfg.corner_radius.clamp(0.0, 40.0) / min_dim).clamp(0.0, 0.12);
            let tau = std::f32::consts::TAU;
            let inv_rim = 1.0 / rim.max(0.003);
            let inv_bloom = 1.0 / bloom.max(0.008);
            let halo_w = 0.28 + spread * 0.28;
            let inv_w = 1.0 / w as f32;
            let inv_h = 1.0 / h as f32;

            // Precompute 64-entry OKLCH perimeter palette (already sRGB — do NOT gamma-encode twice!).
            let mut lut = [[0.0f32; 3]; 64];
            for (i, entry) in lut.iter_mut().enumerate() {
                let phase = 0.5 + 0.5 * ((i as f32 / 64.0) * tau + t * 0.28 + mid * 0.8).sin();
                *entry = lerp_oklch(state.primary, state.secondary, phase);
            }

            for y in 0..h {
                let in_tb = (top_on && y < max_d_px) || (bottom_on && y >= h.saturating_sub(max_d_px));
                let v = (y as f32 + 0.5) * inv_h;
                let dy_top = if top_on { v } else { 1e4 };
                let dy_bot = if bottom_on { 1.0 - v } else { 1e4 };
                let d_y = dy_top.min(dy_bot);
                let row_off = y * w;

                let draw_x = |x: usize, row: &mut [u32]| {
                    let u = (x as f32 + 0.5) * inv_w;
                    let dx_l = if left_on { u } else { 1e4 };
                    let dx_r = if right_on { 1.0 - u } else { 1e4 };
                    let mut edge_dist = d_y.min(dx_l.min(dx_r) * aspect);
                    if cr > 0.001 {
                        let qx = (u - 0.5).abs() - (0.5 - cr / aspect);
                        let qy = (v - 0.5).abs() - (0.5 - cr);
                        if qx > 0.0 && qy > 0.0 {
                            let corner_d = (qx * qx + qy * qy).sqrt() - cr;
                            edge_dist = edge_dist.max(-corner_d);
                        }
                    }
                    if edge_dist > bloom * 4.2 {
                        return;
                    }
                    let theta = (v - 0.5).atan2(u - 0.5) / tau + 0.5;
                    let mut shimmer = 0.0f32;
                    let lobes = match cfg.mode {
                        GlowMode::Spectral => {
                            let la = (0.5 + 0.5 * (theta * tau * 3.0 - t * 1.15).sin()).powf(2.2);
                            let lb = (0.5 + 0.5 * (theta * tau * 2.0 + t * 0.68 + 1.4).sin()).powf(2.6);
                            let floor_v = 0.08 + bass * 0.18;
                            shimmer = (0.5 + 0.5 * ((theta * tau).cos() * 6.0 + (theta * tau).sin() * 6.0 - t * 4.2).sin()) * high * 0.22;
                            (floor_v + (0.45 + mid * 0.95) * (0.62 * la + 0.38 * lb)).clamp(0.0, 1.4)
                        }
                        GlowMode::Ambient => 0.72 * (0.65 + 0.35 * (t * 0.55 + theta * tau).sin()),
                        GlowMode::Pulse => 0.22 + bass * 0.65 + pulse * 0.85,
                        GlowMode::Static => 0.55,
                        GlowMode::Cyclic => {
                            let a1 = (0.5 + 0.5 * (theta * tau - t * 1.05).sin()).powf(3.0);
                            let a2 = (0.5 + 0.5 * (theta * tau - t * 1.05 + std::f32::consts::PI).sin()).powf(3.0);
                            shimmer = 0.08 * (0.5 + 0.5 * (theta * tau * 9.0 - t * 2.5).sin());
                            (0.14 + 0.92 * a1.max(a2 * 0.8)).clamp(0.0, 1.2)
                        }
                        GlowMode::Breathe => {
                            let b = 0.5 + 0.5 * (t * 0.85).sin();
                            let eased = b * b * (3.0 - 2.0 * b);
                            0.28 + eased * 0.72
                        }
                    };
                    let core = (-edge_dist * inv_rim).exp();
                    let halo = (-edge_dist * inv_bloom).exp() * halo_w;
                    // Smooth ambient curve so the rim stays rich & silky instead of clipping hard.
                    let raw_mask = (core * 0.68 + halo * 0.58) * lobes + core * shimmer;
                    let mask = raw_mask.clamp(0.0, 1.0);
                    let alpha = (mask * eff_intensity * 0.66).clamp(0.0, 0.68);
                    if alpha < 0.004 {
                        return;
                    }
                    let lut_i = ((theta * 64.0) as usize) & 63;
                    let base = lut[lut_i];
                    let gain_c = 0.88 + 0.16 * core + 0.12 * pulse;
                    let dither = (ign(x as f32, y as f32) - 0.5) / 255.0;
                    // `lut` is already sRGB (output of `lerp_oklch`); do not call `linear_to_srgb` again.
                    let r = (base[0] * gain_c + dither).clamp(0.0, 1.0);
                    let g = (base[1] * gain_c + dither).clamp(0.0, 1.0);
                    let b = (base[2] * gain_c + dither).clamp(0.0, 1.0);
                    let a_u8 = (alpha * 255.0).round() as u32;
                    let r_u8 = (r * alpha * 255.0).round() as u32;
                    let g_u8 = (g * alpha * 255.0).round() as u32;
                    let b_u8 = (b * alpha * 255.0).round() as u32;
                    row[x] = (a_u8 << 24) | (r_u8 << 16) | (g_u8 << 8) | b_u8;
                };

                let row = &mut pixels[row_off..row_off + w];
                if in_tb {
                    for x in 0..w {
                        draw_x(x, row);
                    }
                } else {
                    if left_on {
                        for x in 0..max_d_px.min(w) {
                            draw_x(x, row);
                        }
                    }
                    if right_on {
                        let start = w.saturating_sub(max_d_px);
                        for x in start..w {
                            draw_x(x, row);
                        }
                    }
                }
            }
            self.present();
        }

        fn present(&self) {
            let pt_dst = POINT { x: self.x, y: self.y };
            let sz = SIZE { cx: self.w, cy: self.h };
            let pt_src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            unsafe {
                let screen_dc = GetDC(None);
                let _ = UpdateLayeredWindow(
                    self.hwnd,
                    Some(screen_dc),
                    Some(&pt_dst),
                    Some(&sz),
                    Some(self.mem_dc),
                    Some(&pt_src),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
                let _ = ReleaseDC(None, screen_dc);
            }
        }
    }

    fn drain_messages() {
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    fn run_thread() {
        *thread_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(std::thread::current());
        let mut surfaces: Vec<StripSurface> = Vec::new();
        let mut state = TransitionState::default();
        let mut last_tick = Instant::now();
        let mut last_taskbar_inset = false;
        let mut settled_static = false;

        loop {
            drain_messages();
            if STOP_REQ.load(Ordering::Relaxed) {
                surfaces.clear();
                break;
            }

            let cfg = current_config();
            let now = Instant::now();
            let dt = now.duration_since(last_tick).as_secs_f32();
            last_tick = now;

            if !cfg.enabled || cfg.minimized {
                for s in &mut surfaces {
                    s.set_visible(false);
                }
                settled_static = false;
                std::thread::park_timeout(Duration::from_millis(200));
                continue;
            }

            if surfaces.is_empty() || last_taskbar_inset != cfg.taskbar_inset {
                last_taskbar_inset = cfg.taskbar_inset;
                surfaces.clear();
                for mon in enumerate_raw_monitors() {
                    if let Some(s) = StripSurface::create(&mon, cfg.taskbar_inset) {
                        surfaces.push(s);
                    }
                }
                if surfaces.is_empty() {
                    std::thread::park_timeout(Duration::from_millis(500));
                    continue;
                }
                settled_static = false;
            }

            let redraw = should_redraw(cfg);
            if !redraw && settled_static {
                for s in &mut surfaces {
                    let hidden = super::monitor_disabled(&s.id)
                        || (cfg.pause_on_fullscreen && is_monitor_fullscreen(s.bounds));
                    s.set_visible(!hidden);
                }
                std::thread::park_timeout(Duration::from_millis(120));
                continue;
            }

            let raw_bands = if redraw {
                let b = crate::audio::spectrum::bands();
                [b.bass, b.mid, b.high, b.pulse]
            } else {
                [0.0; 4]
            };
            if redraw {
                state.step(cfg, raw_bands, dt);
            } else {
                // Static / paused frame: snap directly to target color & intensity so it
                // never freezes dim on the first transition frame.
                state.primary = cfg.primary;
                state.secondary = if cfg.two_color { cfg.secondary } else { cfg.primary };
                state.intensity = if cfg.enabled && !cfg.minimized { cfg.intensity.clamp(0.0, 1.0) } else { 0.0 };
                state.bands = [0.0; 4];
            }
            let time = shared_time();

            for s in &mut surfaces {
                let hidden = super::monitor_disabled(&s.id)
                    || (cfg.pause_on_fullscreen && is_monitor_fullscreen(s.bounds));
                if hidden {
                    s.set_visible(false);
                    continue;
                }
                s.set_visible(true);
                let gain = super::monitor_gain(&s.id);
                s.render(cfg, &state, time, gain);
            }

            if redraw {
                settled_static = false;
                // ~30 fps is silky smooth for soft ambient glow and super light on CPU.
                let elapsed = now.elapsed();
                let target = Duration::from_millis(33);
                if elapsed < target {
                    std::thread::park_timeout(target - elapsed);
                }
            } else {
                settled_static = true;
                std::thread::park_timeout(Duration::from_millis(120));
            }
        }
    }

    // Keep MonitorFromPoint import used only when needed.
    #[allow(dead_code)]
    fn _unused_monitor_check() {
        let _ = (MONITOR_DEFAULTTONEAREST, std::mem::size_of::<MONITORINFO>());
        unsafe {
            let _ = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTONEAREST);
        }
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
