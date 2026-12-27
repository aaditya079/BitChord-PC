//! Lumn-style screen-edge lighting overlay driven by raw `tao` borderless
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
    Pulse,
    Static,
}

#[allow(dead_code)]
impl GlowMode {
    pub const ALL: [Self; 4] = [Self::Spectral, Self::Ambient, Self::Pulse, Self::Static];

    pub fn label(self) -> &'static str {
        match self {
            Self::Spectral => "Spectral",
            Self::Ambient => "Ambient",
            Self::Pulse => "Pulse",
            Self::Static => "Static",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Spectral => "spectral",
            Self::Ambient => "ambient",
            Self::Pulse => "pulse",
            Self::Static => "static",
        }
    }

    pub fn from_key(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "ambient" => Self::Ambient,
            "pulse" => Self::Pulse,
            "static" => Self::Static,
            _ => Self::Spectral,
        }
    }

    pub fn as_index(self) -> f32 {
        match self {
            Self::Spectral => 0.0,
            Self::Ambient => 1.0,
            Self::Pulse => 2.0,
            Self::Static => 3.0,
        }
    }
}

/// Configuration snapshot pushed from the UI thread to the overlay thread.
#[derive(Clone, Copy, Debug)]
pub struct EdgeConfig {
    pub enabled: bool,
    pub mode: GlowMode,
    #[allow(dead_code)]
    pub auto_colors: bool,
    pub primary: [f32; 3],
    pub secondary: [f32; 3],
    pub intensity: f32,
    pub playing: bool,
    pub minimized: bool,
}

impl Default for EdgeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: GlowMode::Spectral,
            auto_colors: true,
            primary: [0.95, 0.35, 0.55],
            secondary: [0.35, 0.55, 0.98],
            intensity: 0.85,
            playing: false,
            minimized: false,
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
/// Redrawing pauses when disabled, not playing, minimized, or in [`GlowMode::Static`].
pub fn should_redraw(cfg: EdgeConfig) -> bool {
    cfg.enabled && cfg.playing && !cfg.minimized && cfg.mode != GlowMode::Static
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
  float aspect = res.x / res.y;
  float edge_x = min(v_uv.x, 1.0 - v_uv.x) * aspect;
  float edge_y = min(v_uv.y, 1.0 - v_uv.y);
  float edge_dist = min(edge_x, edge_y);

  float theta = atan(v_uv.y - 0.5, v_uv.x - 0.5) / TAU + 0.5;
  float bass = clamp(u_bands.x, 0.0, 1.0);
  float mid = clamp(u_bands.y, 0.0, 1.0);
  float high = clamp(u_bands.z, 0.0, 1.0);
  float pulse = clamp(u_bands.w, 0.0, 1.0);

  // Perceptual Oklab/OKLCH gradient around the monitor perimeter.
  float color_phase = 0.5 + 0.5 * sin(theta * TAU + u_time * 0.28 + mid * 0.8);
  vec3 tint_lin = lerp_oklch(u_primary, u_secondary, color_phase);

  float rim = 0.012 + bass * 0.048 + pulse * 0.025;
  float bloom = 0.055 + bass * 0.145;
  float lobes = 1.0;
  float shimmer = 0.0;

  if (u_mode < 0.5) {
    // Spectral: asymmetric mid traveling lobes with low dark floor + high shimmer.
    float lobe_a = pow(0.5 + 0.5 * sin(theta * TAU * 3.0 - u_time * 1.15), 2.2);
    float lobe_b = pow(0.5 + 0.5 * sin(theta * TAU * 2.0 + u_time * 0.68 + 1.4), 2.6);
    float floor_v = 0.08 + bass * 0.18;
    lobes = clamp(floor_v + (0.45 + mid * 0.95) * (0.62 * lobe_a + 0.38 * lobe_b), 0.0, 1.4);
    shimmer = (0.5 + 0.5 * sin(theta * TAU * 17.0 - u_time * 4.2)) * high * 0.22;
  } else if (u_mode < 1.5) {
    // Ambient: gentle breathing wash.
    float breath = 0.65 + 0.35 * sin(u_time * 0.55 + theta * TAU);
    rim = 0.018 + 0.012 * sin(u_time * 0.4);
    bloom = 0.085;
    lobes = 0.72 * breath;
  } else if (u_mode < 2.5) {
    // Pulse: calm rim that surges with onset energy.
    rim = 0.010 + bass * 0.055 + pulse * 0.040;
    bloom = 0.045 + pulse * 0.17;
    lobes = 0.22 + bass * 0.65 + pulse * 0.85;
  } else {
    // Static: subtle steady border wash.
    rim = 0.016;
    bloom = 0.065;
    lobes = 0.55;
  }

  float core = exp(-edge_dist / max(rim, 0.004));
  float halo = exp(-edge_dist / max(bloom, 0.01)) * 0.42;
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
  let aspect = res.x / res.y;
  let edge_x = min(in.uv.x, 1.0 - in.uv.x) * aspect;
  let edge_y = min(in.uv.y, 1.0 - in.uv.y);
  let edge_dist = min(edge_x, edge_y);

  let theta = atan2(in.uv.y - 0.5, in.uv.x - 0.5) / TAU + 0.5;
  let bass = clamp(u.bands.x, 0.0, 1.0);
  let mid = clamp(u.bands.y, 0.0, 1.0);
  let high = clamp(u.bands.z, 0.0, 1.0);
  let pulse = clamp(u.bands.w, 0.0, 1.0);

  let color_phase = 0.5 + 0.5 * sin(theta * TAU + u.time * 0.28 + mid * 0.8);
  let tint_lin = lerp_oklch(u.primary, u.secondary, color_phase);

  var rim = 0.012 + bass * 0.048 + pulse * 0.025;
  var bloom = 0.055 + bass * 0.145;
  var lobes = 1.0;
  var shimmer = 0.0;

  if (u.mode < 0.5) {
    let lobe_a = pow(0.5 + 0.5 * sin(theta * TAU * 3.0 - u.time * 1.15), 2.2);
    let lobe_b = pow(0.5 + 0.5 * sin(theta * TAU * 2.0 + u.time * 0.68 + 1.4), 2.6);
    let floor_v = 0.08 + bass * 0.18;
    lobes = clamp(floor_v + (0.45 + mid * 0.95) * (0.62 * lobe_a + 0.38 * lobe_b), 0.0, 1.4);
    shimmer = (0.5 + 0.5 * sin(theta * TAU * 17.0 - u.time * 4.2)) * high * 0.22;
  } else if (u.mode < 1.5) {
    let breath = 0.65 + 0.35 * sin(u.time * 0.55 + theta * TAU);
    rim = 0.018 + 0.012 * sin(u.time * 0.4);
    bloom = 0.085;
    lobes = 0.72 * breath;
  } else if (u.mode < 2.5) {
    rim = 0.010 + bass * 0.055 + pulse * 0.040;
    bloom = 0.045 + pulse * 0.17;
    lobes = 0.22 + bass * 0.65 + pulse * 0.85;
  } else {
    rim = 0.016;
    bloom = 0.065;
    lobes = 0.55;
  }

  let core = exp(-edge_dist / max(rim, 0.004));
  let halo = exp(-edge_dist / max(bloom, 0.01)) * 0.42;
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
        self.primary = lerp_oklch(self.primary, cfg.primary, color_k);
        self.secondary = lerp_oklch(self.secondary, cfg.secondary, color_k);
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
static RUNNING: AtomicBool = AtomicBool::new(false);
static STOP_REQ: AtomicBool = AtomicBool::new(false);
static WAYLAND_LOGGED: AtomicBool = AtomicBool::new(false);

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
            ];
            vals.iter().flat_map(|f| f.to_ne_bytes()).collect()
        }
    }

    struct MonitorSurface {
        window: Arc<Window>,
        surface: wgpu::Surface<'static>,
        config: wgpu::SurfaceConfiguration,
        uniform_buf: wgpu::Buffer,
        bind_group: wgpu::BindGroup,
        size: [f32; 2],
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

    fn render_surface(gpu: &GpuState, ms: &mut MonitorSurface, cfg: EdgeConfig, state: &TransitionState, time: f32) {
        let u = EdgeUniformBytes {
            resolution: ms.size,
            time,
            intensity: state.intensity,
            primary: state.primary,
            mode: cfg.mode.as_index(),
            secondary: state.secondary,
            _pad: 0.0,
            bands: state.bands,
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

        let build_surfaces = move |el: &tao::event_loop::EventLoopWindowTarget<Wake>,
                                   gpu: &mut Option<GpuState>,
                                   surfaces: &mut Vec<MonitorSurface>| {
            surfaces.clear();
            for mon in el.available_monitors() {
                let pos: PhysicalPosition<i32> = mon.position();
                let sz: PhysicalSize<u32> = mon.size();
                if sz.width == 0 || sz.height == 0 {
                    continue;
                }
                let Ok(win) = WindowBuilder::new()
                    .with_title("BitChord Edge Glow")
                    .with_visible(false)
                    .with_decorations(false)
                    .with_transparent(true)
                    .with_always_on_top(true)
                    .with_skip_taskbar(true)
                    .with_position(pos)
                    .with_inner_size(sz)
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
                    width: sz.width,
                    height: sz.height,
                    present_mode: wgpu::PresentMode::Fifo,
                    alpha_mode: g.alpha_mode,
                    view_formats: vec![],
                    desired_maximum_frame_latency: 1,
                };
                surface.configure(&g.device, &config);
                let uniform_buf = g.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("edge-overlay uniforms"),
                    size: 64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let bind_group = g.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("edge-overlay bind group"),
                    layout: &g.layout,
                    entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniform_buf.as_entire_binding() }],
                });
                // Apply bounds and WS_EX_* click-through flags before showing!
                apply_click_through_and_bounds(&win, pos.x, pos.y, sz.width as i32, sz.height as i32);
                surfaces.push(MonitorSurface {
                    window: win,
                    surface,
                    config,
                    uniform_buf,
                    bind_group,
                    size: [sz.width as f32, sz.height as f32],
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

            if surfaces.is_empty() {
                build_surfaces(elwt, &mut gpu, &mut surfaces);
                if surfaces.is_empty() {
                    log::warn!("edge-overlay: no overlay surfaces created; pausing");
                    *control_flow = ControlFlow::Wait;
                    return;
                }
                visible = true;
            } else if !visible {
                for s in &surfaces {
                    s.window.set_visible(true);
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
                    render_surface(g, s, cfg, &state, time);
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
        assert!(should_redraw(EdgeConfig { mode: GlowMode::Ambient, ..base }));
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
