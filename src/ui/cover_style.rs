//! Styled cover art renderers for Now Playing.
//!
//! Purely backend-agnostic via `egui::Painter`, so every style renders identically on
//! both `glow` (OpenGL) and `wgpu` (Vulkan/DX12/Metal) with zero shader duplication.
//!
//! Sampled cover pixels are decoded once per URL on a background thread into a small
//! cached [`GRID_SIZE`]×[`GRID_SIZE`] RGB grid so rendering stays fast at 60+ fps with
//! zero per-frame image decoding.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Stroke, Ui, pos2, vec2};

/// Edge length of the cached RGB sample grid (matches Bezel's crisp sampling resolution).
pub const GRID_SIZE: usize = 48;

/// Maximum number of decoded grids kept in memory (48×48×3 ≈ 6.9 KB each).
const MAX_CACHE_ENTRIES: usize = 24;

/// How long to wait before retrying a failed cover download/decode.
const RETRY_AFTER: Duration = Duration::from_secs(30);

/// ASCII luminance ramp from darkest (`' '`) to brightest (`'@'`).
pub(crate) const ASCII_RAMP: &[u8; 10] = b" .:-=+*#%@";

/// Stylised cover art treatments selectable in Now Playing and Settings › Appearance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum CoverStyle {
    #[default]
    Original,
    Microdots,
    Headliner,
    Codestyle,
    Stitch,
}

impl CoverStyle {
    pub const ALL: [Self; 5] = [
        Self::Original,
        Self::Microdots,
        Self::Headliner,
        Self::Codestyle,
        Self::Stitch,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Original => "Original",
            Self::Microdots => "Microdots",
            Self::Headliner => "Headliner",
            Self::Codestyle => "Codestyle",
            Self::Stitch => "Stitch",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Original => "original",
            Self::Microdots => "microdots",
            Self::Headliner => "headliner",
            Self::Codestyle => "codestyle",
            Self::Stitch => "stitch",
        }
    }

    pub fn from_key(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "microdots" => Self::Microdots,
            "headliner" => Self::Headliner,
            "codestyle" => Self::Codestyle,
            "stitch" => Self::Stitch,
            _ => Self::Original,
        }
    }

    #[allow(dead_code)]
    pub fn next(self) -> Self {
        match self {
            Self::Original => Self::Microdots,
            Self::Microdots => Self::Headliner,
            Self::Headliner => Self::Codestyle,
            Self::Codestyle => Self::Stitch,
            Self::Stitch => Self::Original,
        }
    }
}

/// Relative perceptual luminance in `0.0..=1.0`.
#[inline]
pub(crate) fn luminance(c: Color32) -> f32 {
    (0.2126 * c.r() as f32 + 0.7152 * c.g() as f32 + 0.0722 * c.b() as f32) / 255.0
}

/// Dark-pixel luminance lift for halftone dots so shadowed artwork keeps legible
/// dot structure instead of collapsing to empty black space.
#[inline]
pub(crate) fn lift_luminance(luma: f32) -> f32 {
    let l = luma.clamp(0.0, 1.0);
    (0.14 + 0.86 * l.powf(0.72)).clamp(0.0, 1.0)
}

/// Maps a normalised luminance `0.0..=1.0` to the [`ASCII_RAMP`] character.
#[inline]
pub(crate) fn ascii_char(luma: f32) -> char {
    let l = luma.clamp(0.0, 1.0);
    let max_idx = ASCII_RAMP.len() - 1;
    let idx = (l * max_idx as f32).round() as usize;
    ASCII_RAMP[idx.min(max_idx)] as char
}

/// Boost saturation/value slightly so stylised dots, bulbs, and threads pop against dark grounds.
fn boost_color(c: Color32, min_val: f32) -> Color32 {
    let r = c.r() as f32 / 255.0;
    let g = c.g() as f32 / 255.0;
    let b = c.b() as f32 / 255.0;
    let max = r.max(g).max(b);
    if max <= 0.001 {
        let v = (min_val * 255.0).round() as u8;
        return Color32::from_rgb(v, v, v);
    }
    let scale = if max < min_val { min_val / max } else { 1.0 };
    Color32::from_rgb(
        (r * scale * 255.0).clamp(0.0, 255.0).round() as u8,
        (g * scale * 255.0).clamp(0.0, 255.0).round() as u8,
        (b * scale * 255.0).clamp(0.0, 255.0).round() as u8,
    )
}

/// Downsampled RGB grid for a single cover URL.
#[derive(Clone)]
pub(crate) struct CoverGrid {
    size: usize,
    pixels: Vec<Color32>,
}

impl CoverGrid {
    fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .ok()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(4096);
        limits.max_image_height = Some(4096);
        limits.max_alloc = Some(64 * 1024 * 1024);
        reader.limits(limits);
        let img = reader.decode().ok()?.to_rgb8();
        let cropped = match crate::model::square_crop_px(img.width(), img.height()) {
            Some((x, y, side)) => image::imageops::crop_imm(&img, x, y, side, side).to_image(),
            None => img,
        };
        let n = GRID_SIZE as u32;
        let small = image::imageops::resize(&cropped, n, n, image::imageops::FilterType::Triangle);
        let pixels = small
            .pixels()
            .map(|p| Color32::from_rgb(p[0], p[1], p[2]))
            .collect();
        Some(Self { size: GRID_SIZE, pixels })
    }

    #[inline]
    fn get(&self, x: usize, y: usize) -> Color32 {
        self.pixels[y * self.size + x]
    }
}

enum CacheEntry {
    Loading,
    Ready(Arc<CoverGrid>),
    Failed(Instant),
}

struct CoverGridCache {
    entries: HashMap<String, CacheEntry>,
    order: VecDeque<String>,
}

impl CoverGridCache {
    fn new() -> Self {
        Self { entries: HashMap::new(), order: VecDeque::new() }
    }

    fn insert(&mut self, key: String, entry: CacheEntry) {
        if !self.entries.contains_key(&key) {
            self.order.push_back(key.clone());
        }
        self.entries.insert(key, entry);
        while self.order.len() > MAX_CACHE_ENTRIES {
            if let Some(old) = self.order.pop_front() {
                self.entries.remove(&old);
            }
        }
    }
}

fn cache() -> &'static Mutex<CoverGridCache> {
    static CACHE: OnceLock<Mutex<CoverGridCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(CoverGridCache::new()))
}

fn disk_thumb_path(data_dir: &std::path::Path, uri: &str) -> std::path::PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    uri.hash(&mut h);
    data_dir.join("thumbs").join(format!("{:016x}", h.finish()))
}

fn lookup_or_fetch(url: &str, backend: &crate::backend::Backend) -> Option<Arc<CoverGrid>> {
    if url.is_empty() {
        return None;
    }
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    match guard.entries.get(url) {
        Some(CacheEntry::Ready(grid)) => return Some(Arc::clone(grid)),
        Some(CacheEntry::Loading) => return None,
        Some(CacheEntry::Failed(at)) if at.elapsed() < RETRY_AFTER => return None,
        Some(CacheEntry::Failed(_)) | None => {}
    }
    guard.insert(url.to_owned(), CacheEntry::Loading);
    drop(guard);

    let key = url.to_owned();
    let http = backend.http();
    let data_dir = backend.data_dir().to_owned();
    let wake_backend = backend.clone();
    backend.spawn(async move {
        let grid = load_grid(&key, &http, &data_dir).await;
        let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
        match grid {
            Some(g) => guard.insert(key, CacheEntry::Ready(Arc::new(g))),
            None => guard.insert(key, CacheEntry::Failed(Instant::now())),
        }
        drop(guard);
        wake_backend.wake();
    });
    None
}

async fn load_grid(url: &str, http: &reqwest::Client, data_dir: &std::path::Path) -> Option<CoverGrid> {
    if let Some(name) = url.strip_prefix(crate::local::COVER) {
        let path = crate::local::cover_in(&data_dir.join("local-covers"), name)?;
        let bytes = tokio::task::spawn_blocking(move || std::fs::read(path).ok()).await.ok()??;
        return tokio::task::spawn_blocking(move || CoverGrid::from_bytes(&bytes)).await.ok()?;
    }
    let thumb_path = disk_thumb_path(data_dir, url);
    if let Ok(bytes) = tokio::task::spawn_blocking(move || std::fs::read(thumb_path)).await.unwrap_or_else(|_| Err(std::io::Error::other("join")))
        && let Some(grid) = tokio::task::spawn_blocking(move || CoverGrid::from_bytes(&bytes)).await.ok().flatten()
    {
        return Some(grid);
    }
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return None;
    }
    let resp = http.get(url).send().await.ok()?.error_for_status().ok()?;
    let bytes = crate::images::read_limited(resp, crate::images::MAX_IMAGE_BYTES).await.ok()?;
    tokio::task::spawn_blocking(move || CoverGrid::from_bytes(&bytes)).await.ok().flatten()
}

/// Checks whether a point lies inside a rounded rectangle so grid cells respect cover rounding.
#[inline]
fn inside_rounded_rect(p: Pos2, rect: Rect, radius: f32) -> bool {
    let r = radius.clamp(0.0, rect.width().min(rect.height()) * 0.5);
    if r <= 0.5 {
        return rect.contains(p);
    }
    let inner = rect.shrink(r);
    if p.x >= inner.left() && p.x <= inner.right() {
        return p.y >= rect.top() && p.y <= rect.bottom();
    }
    if p.y >= inner.top() && p.y <= inner.bottom() {
        return p.x >= rect.left() && p.x <= rect.right();
    }
    let cx = if p.x < inner.left() { inner.left() } else { inner.right() };
    let cy = if p.y < inner.top() { inner.top() } else { inner.bottom() };
    let dx = p.x - cx;
    let dy = p.y - cy;
    dx * dx + dy * dy <= r * r
}

/// Renders the styled cover art inside `rect` using a cached downsampled pixel grid.
///
/// Returns `true` when the styled cover was drawn, or `false` when `style == Original`
/// or the cover grid is still loading (caller should show the standard cover image).
#[allow(clippy::too_many_arguments)]
pub(super) fn draw(
    ui: &Ui,
    rect: Rect,
    radius: f32,
    style: CoverStyle,
    url: &str,
    backend: &crate::backend::Backend,
    pulse: f32,
    hover_pos: Option<Pos2>,
) -> bool {
    if style == CoverStyle::Original || !rect.is_positive() {
        return false;
    }
    let Some(grid) = lookup_or_fetch(url, backend) else {
        return false;
    };
    let pulse = pulse.clamp(0.0, 1.0);
    let cr = CornerRadius::same(radius.clamp(0.0, 255.0) as u8);
    let painter = ui.painter_at(rect);

    match style {
        CoverStyle::Original => false,
        CoverStyle::Microdots => {
            draw_microdots(&painter, rect, radius, cr, &grid, pulse, hover_pos);
            true
        }
        CoverStyle::Headliner => {
            draw_headliner(&painter, rect, radius, cr, &grid, pulse, hover_pos);
            true
        }
        CoverStyle::Codestyle => {
            draw_codestyle(&painter, rect, radius, cr, &grid, pulse, hover_pos);
            true
        }
        CoverStyle::Stitch => {
            draw_stitch(&painter, rect, radius, cr, &grid, pulse, hover_pos);
            true
        }
    }
}

/// Computes gentle cursor proximity influence (`0.0..=1.0`) for interactive cover polish.
#[inline]
fn hover_boost(center: Pos2, hover_pos: Option<Pos2>, reach: f32) -> f32 {
    let Some(hp) = hover_pos else { return 0.0 };
    let dist = center.distance(hp);
    if dist >= reach || reach <= 0.0 {
        0.0
    } else {
        let t = 1.0 - dist / reach;
        t * t
    }
}

/// Halftone dot grid sampled from cover pixels with dark-pixel luminance lift and
/// subtle beat/cursor reactivity.
fn draw_microdots(
    painter: &egui::Painter,
    rect: Rect,
    radius: f32,
    cr: CornerRadius,
    grid: &CoverGrid,
    pulse: f32,
    hover_pos: Option<Pos2>,
) {
    painter.rect_filled(rect, cr, Color32::from_rgb(10, 10, 13));
    let n = grid.size;
    let cw = rect.width() / n as f32;
    let ch = rect.height() / n as f32;
    let max_r = cw.min(ch) * 0.48;
    let reach = rect.width() * 0.32;

    for y in 0..n {
        let cy = rect.top() + (y as f32 + 0.5) * ch;
        for x in 0..n {
            let cx = rect.left() + (x as f32 + 0.5) * cw;
            let c = pos2(cx, cy);
            if !inside_rounded_rect(c, rect, radius) {
                continue;
            }
            let raw = grid.get(x, y);
            let luma = lift_luminance(luminance(raw));
            let hb = hover_boost(c, hover_pos, reach);
            let r = (max_r * luma * (1.0 + 0.14 * pulse + 0.22 * hb)).min(cw.min(ch) * 0.52);
            if r < 0.45 {
                continue;
            }
            let col = boost_color(raw, 0.22 + 0.12 * pulse + 0.18 * hb);
            painter.circle_filled(c, r, col);
        }
    }
}

/// LED bulb matrix with soft halo and glowing dot cores.
fn draw_headliner(
    painter: &egui::Painter,
    rect: Rect,
    radius: f32,
    cr: CornerRadius,
    grid: &CoverGrid,
    pulse: f32,
    hover_pos: Option<Pos2>,
) {
    painter.rect_filled(rect, cr, Color32::from_rgb(8, 9, 12));
    let n = grid.size;
    let cw = rect.width() / n as f32;
    let ch = rect.height() / n as f32;
    let base_r = cw.min(ch) * 0.34;
    let reach = rect.width() * 0.28;

    for y in 0..n {
        let cy = rect.top() + (y as f32 + 0.5) * ch;
        for x in 0..n {
            let cx = rect.left() + (x as f32 + 0.5) * cw;
            let c = pos2(cx, cy);
            if !inside_rounded_rect(c, rect, radius) {
                continue;
            }
            let raw = grid.get(x, y);
            let luma = luminance(raw);
            let hb = hover_boost(c, hover_pos, reach);
            let energy = (0.18 + 0.82 * luma + 0.2 * pulse + 0.28 * hb).clamp(0.0, 1.25);
            let bulb_col = boost_color(raw, 0.28 + 0.2 * pulse);

            // Soft LED bezel / halo.
            let halo_alpha = ((0.06 + 0.26 * energy) * 255.0).clamp(0.0, 120.0) as u8;
            let halo = Color32::from_rgba_unmultiplied(bulb_col.r(), bulb_col.g(), bulb_col.b(), halo_alpha);
            painter.circle_filled(c, base_r * 1.45, halo);

            // Crisp LED lens core.
            let core_r = (base_r * (0.62 + 0.32 * luma)).max(0.8);
            let core_alpha = ((0.22 + 0.78 * energy) * 255.0).clamp(0.0, 255.0) as u8;
            let core = Color32::from_rgba_unmultiplied(bulb_col.r(), bulb_col.g(), bulb_col.b(), core_alpha);
            painter.circle_filled(c, core_r, core);

            // Subtle specular hotspot on brighter bulbs.
            if luma > 0.35 || hb > 0.2 {
                let hot_a = ((0.18 + 0.42 * luma + 0.22 * hb + 0.15 * pulse) * 255.0).clamp(0.0, 200.0) as u8;
                painter.circle_filled(c + vec2(-core_r * 0.2, -core_r * 0.2), (core_r * 0.36).max(0.5), Color32::from_white_alpha(hot_a));
            }
        }
    }
}

/// ASCII luminance ramp rendered with a fixed crisp monospace font size.
/// Font size depends ONLY on cell geometry (rounded), never on beat pulse or time,
/// so the font atlas stays completely warm and thrash-free.
fn draw_codestyle(
    painter: &egui::Painter,
    rect: Rect,
    radius: f32,
    cr: CornerRadius,
    grid: &CoverGrid,
    pulse: f32,
    hover_pos: Option<Pos2>,
) {
    painter.rect_filled(rect, cr, Color32::from_rgb(10, 12, 14));
    let n = grid.size;
    let cw_raw = rect.width() / n as f32;
    let step = if cw_raw < 8.5 { 2 } else { 1 };
    let vis = n.div_ceil(step);
    let cw = rect.width() / vis as f32;
    let ch = rect.height() / vis as f32;
    // Fixed discrete font size derived strictly from geometry (never animated).
    let font_size = (cw.min(ch) * 1.12).round().clamp(7.0, 20.0);
    let font = FontId::monospace(font_size);
    let reach = rect.width() * 0.30;
    let mut buf = [0u8; 4];

    for (vy, y) in (0..n).step_by(step).enumerate() {
        let cy = rect.top() + (vy as f32 + 0.5) * ch;
        for (vx, x) in (0..n).step_by(step).enumerate() {
            let cx = rect.left() + (vx as f32 + 0.5) * cw;
            let c = pos2(cx, cy);
            if !inside_rounded_rect(c, rect, radius) {
                continue;
            }
            let raw = grid.get(x, y);
            let luma = lift_luminance(luminance(raw));
            let glyph = ascii_char(luma);
            if glyph == ' ' {
                continue;
            }
            let hb = hover_boost(c, hover_pos, reach);
            let col = boost_color(raw, 0.32 + 0.14 * pulse + 0.25 * hb);
            let alpha = ((0.55 + 0.45 * luma + 0.12 * pulse + 0.22 * hb) * 255.0).clamp(0.0, 255.0) as u8;
            let ink = Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), alpha);
            let s = glyph.encode_utf8(&mut buf);
            painter.text(c, Align2::CENTER_CENTER, s, font.clone(), ink);
        }
    }
}

/// Crossweave X-thread embroidery grid colored by sampled cover cells.
fn draw_stitch(
    painter: &egui::Painter,
    rect: Rect,
    radius: f32,
    cr: CornerRadius,
    grid: &CoverGrid,
    pulse: f32,
    hover_pos: Option<Pos2>,
) {
    painter.rect_filled(rect, cr, Color32::from_rgb(18, 17, 20));
    let n = grid.size;
    let cw = rect.width() / n as f32;
    let ch = rect.height() / n as f32;
    let pad_x = cw * 0.16;
    let pad_y = ch * 0.16;
    let base_w = (cw.min(ch) * 0.20).clamp(1.0, 4.0);
    let reach = rect.width() * 0.28;

    for y in 0..n {
        let y0 = rect.top() + y as f32 * ch + pad_y;
        let y1 = rect.top() + (y + 1) as f32 * ch - pad_y;
        let cy = (y0 + y1) * 0.5;
        for x in 0..n {
            let x0 = rect.left() + x as f32 * cw + pad_x;
            let x1 = rect.left() + (x + 1) as f32 * cw - pad_x;
            let cx = (x0 + x1) * 0.5;
            let c = pos2(cx, cy);
            if !inside_rounded_rect(c, rect, radius) {
                continue;
            }
            let raw = grid.get(x, y);
            let hb = hover_boost(c, hover_pos, reach);
            let col = boost_color(raw, 0.24 + 0.10 * pulse + 0.18 * hb);
            let w = base_w * (1.0 + 0.12 * pulse + 0.20 * hb);
            // Under-thread slightly darker for authentic cross-stitch depth.
            let under = Color32::from_rgb(
                (col.r() as f32 * 0.78) as u8,
                (col.g() as f32 * 0.78) as u8,
                (col.b() as f32 * 0.78) as u8,
            );
            painter.line_segment([pos2(x0, y0), pos2(x1, y1)], Stroke::new(w, under));
            painter.line_segment([pos2(x1, y0), pos2(x0, y1)], Stroke::new(w, col));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_style_serde_and_keys_roundtrip() {
        for style in CoverStyle::ALL {
            assert_eq!(CoverStyle::from_key(style.key()), style);
            let json = serde_json::to_string(&style).expect("serialize CoverStyle");
            let back: CoverStyle = serde_json::from_str(&json).expect("deserialize CoverStyle");
            assert_eq!(back, style);
            assert!(!style.label().is_empty());
        }
        assert_eq!(CoverStyle::from_key("unknown"), CoverStyle::Original);
    }

    #[test]
    fn cover_style_cycles_full_ring() {
        let mut s = CoverStyle::Original;
        let mut seen = Vec::new();
        for _ in 0..CoverStyle::ALL.len() {
            seen.push(s);
            s = s.next();
        }
        assert_eq!(seen.as_slice(), &CoverStyle::ALL);
        assert_eq!(s, CoverStyle::Original);
    }

    #[test]
    fn lift_luminance_lifts_darks_and_clamps() {
        let black = lift_luminance(0.0);
        let dark = lift_luminance(0.1);
        let mid = lift_luminance(0.5);
        let white = lift_luminance(1.0);
        assert!((0.13..=0.15).contains(&black), "black lifted={black}");
        assert!(dark > 0.1 && dark < mid);
        assert!(mid > 0.5 && mid < white);
        assert!((white - 1.0).abs() < 1e-5);
        assert!((lift_luminance(-0.5) - black).abs() < 1e-5);
        assert!((lift_luminance(2.0) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn ascii_ramp_maps_endpoints_and_monotonic() {
        assert_eq!(ascii_char(0.0), ' ');
        assert_eq!(ascii_char(-1.0), ' ');
        assert_eq!(ascii_char(1.0), '@');
        assert_eq!(ascii_char(2.0), '@');
        let idx = |c: char| ASCII_RAMP.iter().position(|&b| b as char == c).unwrap();
        let mut prev = 0;
        for step in 0..=20 {
            let l = step as f32 / 20.0;
            let cur = idx(ascii_char(l));
            assert!(cur >= prev, "non-monotonic at {l}: {cur} < {prev}");
            prev = cur;
        }
    }
}
