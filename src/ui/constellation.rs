//! Bezel Constellation Lyrics renderer.
//!
//! Draws synced lyrics purely with `egui::Painter` as an interactive starfield:
//! - Persistent 2–3 line view: the previous line remains dimmed (~18% opacity) in its
//!   own region while the active line illuminates word-by-word, with a subtle hint of
//!   the upcoming line when vertical room permits.
//! - Deterministic seeded layout from `(line.start, line_index)` so seeking never jumps,
//!   followed by iterative AABB collision repulsion so long lines never overlap.
//! - Discrete typographic hierarchy: stop-words scale down (~0.65×) and stressed/longer
//!   words scale up (1.4×–1.75×) using **discrete integer-pixel font tiers** so the
//!   `skrifa` font atlas is never thrashed by per-frame size animation.
//! - Only alpha, glow radius/alpha, subtle float position, and connecting constellation
//!   line progress animate per frame.
//! - Clicking any word/star node returns `Some(start_ms)` to seek directly to it.

use std::collections::HashMap;

use egui::{Align2, Color32, CursorIcon, Pos2, Rect, Sense, Stroke, Ui, Vec2, pos2, vec2};

use crate::lyrics::Line;
use crate::preset::Weight;
use crate::theme;

/// Discrete typographic scale tiers. Font size is ONLY ever chosen from these 4 tiers
/// (rounded to whole pixels) to keep glyph rasterization cached in the font atlas.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WordTier {
    /// Short stop-words (`the`, `a`, `an`, `I`, `to`, `of`, `in`, `and`, `is`, `it`, …).
    Minor,
    /// Regular content words.
    Normal,
    /// Longer or punctuated/stressed words.
    Emphasis,
    /// Very long or all-caps shouted hero words.
    Hero,
}

impl WordTier {
    /// Scale multiplier relative to the base font size.
    pub fn scale(self) -> f32 {
        match self {
            Self::Minor => 0.68,
            Self::Normal => 1.05,
            Self::Emphasis => 1.50,
            Self::Hero => 1.88,
        }
    }

    pub fn weight(self) -> Weight {
        match self {
            Self::Minor => Weight::Regular,
            Self::Normal => Weight::Semibold,
            Self::Emphasis | Self::Hero => Weight::Bold,
        }
    }

    /// Quantized integer-pixel font size (never animated continuously).
    pub fn font_size(self, base_size: f32) -> f32 {
        (base_size * self.scale()).round().max(10.0)
    }

    /// Radius of the 4-point star glyph anchored beside the word.
    fn star_radius(self) -> f32 {
        match self {
            Self::Minor => 3.5,
            Self::Normal => 5.0,
            Self::Emphasis => 6.8,
            Self::Hero => 8.5,
        }
    }
}

const STOP_WORDS: &[&str] = &[
    "the", "a", "an", "i", "to", "of", "in", "and", "is", "it",
    "on", "at", "or", "by", "as", "be", "me", "my", "we", "no",
    "so", "up", "do", "if", "am", "im", "i'm", "us", "he", "she",
];

/// Classifies a lyric word into a discrete typographic tier.
pub fn classify_word_tier(raw: &str) -> WordTier {
    let trimmed = raw.trim();
    let alpha_only: String = trimmed
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '\'')
        .collect();
    let lower = alpha_only.to_lowercase();
    if lower.is_empty() || STOP_WORDS.contains(&lower.as_str()) {
        return WordTier::Minor;
    }
    let char_count = alpha_only.chars().count();
    let has_punch = trimmed.ends_with('!') || trimmed.ends_with('?');
    let all_caps = char_count >= 4
        && alpha_only.chars().any(|c| c.is_alphabetic())
        && alpha_only
            .chars()
            .filter(|c| c.is_alphabetic())
            .all(|c| c.is_uppercase());
    if all_caps || char_count >= 10 {
        WordTier::Hero
    } else if has_punch || char_count >= 7 {
        WordTier::Emphasis
    } else {
        WordTier::Normal
    }
}

/// A single word extracted from a lyric line with its timing and tier.
#[derive(Clone, Debug, PartialEq)]
pub struct ConstellationWord {
    pub text: String,
    pub start_ms: i32,
    pub dur_ms: i32,
    pub tier: WordTier,
}

/// A positioned node inside a constellation region (coordinates in region-local space).
#[derive(Clone, Debug)]
pub struct LayoutNode {
    pub word: ConstellationWord,
    /// Center position inside the region.
    pub center: Pos2,
    /// Bounding box around the word + star glyph, used for collision repulsion and hits.
    pub size: Vec2,
    /// Deterministic phase offset for gentle ambient floating.
    pub float_phase: f32,
}

/// Per-view persistent state for the constellation lyrics renderer.
pub struct ConstellationState {
    /// Cached layouts keyed by `(line_start_ms, line_index, quantized_w, quantized_h, quantized_scale)`.
    layout_cache: HashMap<(i32, usize, u32, u32, u32), Vec<LayoutNode>>,
    /// Font choice the cached layouts were measured with (clears cache on change).
    last_font: String,
    /// Smoothed active line transition value (`0.0..=1.0`).
    active_line_idx: Option<usize>,
    transition_t: f32,
    last_time_s: Option<f64>,
    /// Subtle persistent glow intensity following audio pulse.
    smoothed_pulse: f32,
    /// Smoothed pointer parallax (`-1.0..=1.0`) for Bezel v0.4.0 3D depth.
    parallax: Vec2,
    /// Smoothed camera offset tracking the active constellation zone.
    cam_offset: Vec2,
    /// Whether 3D pointer parallax & auto-focus camera drift are enabled.
    pub depth_3d: bool,
}

impl Default for ConstellationState {
    fn default() -> Self {
        Self {
            layout_cache: HashMap::new(),
            last_font: String::new(),
            active_line_idx: None,
            transition_t: 0.0,
            last_time_s: None,
            smoothed_pulse: 0.0,
            parallax: Vec2::ZERO,
            cam_offset: Vec2::ZERO,
            depth_3d: true,
        }
    }
}

impl ConstellationState {
    /// Clears cached layouts (e.g. when switching tracks or fonts).
    #[allow(dead_code)]
    pub fn clear(&mut self) {
        self.layout_cache.clear();
        self.active_line_idx = None;
        self.transition_t = 1.0;
    }
}

// ------------------------------------------------------------------ deterministic PRNG

/// SplitMix64 hash — deterministic across runs, platforms, and seek history.
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e3779b97f4a7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^ (x >> 31)
}

fn hash_unit(seed: u64) -> f32 {
    let bits = splitmix64(seed) >> 40;
    (bits as f32) / ((1u32 << 24) as f32)
}

fn line_seed(line_start_ms: i32, line_index: usize) -> u64 {
    let a = (line_start_ms as i64 as u64).wrapping_mul(0x517cc1b727220a95);
    let b = (line_index as u64).wrapping_mul(0x9e3779b97f4a7c15);
    splitmix64(a ^ b)
}

// ------------------------------------------------------------------ word extraction

/// Extracts timed word tokens from a [`Line`], using `parts` when word-synced or
/// evenly interpolating timings across `line.text` for line-synced lyrics.
pub fn extract_words(line: &Line) -> Vec<ConstellationWord> {
    if line.instrumental {
        return Vec::new();
    }
    let mut words: Vec<ConstellationWord> = Vec::new();
    if !line.parts.is_empty() {
        let mut cur_text = String::new();
        let mut cur_start = 0i32;
        let mut cur_end = 0i32;
        let flush = |out: &mut Vec<ConstellationWord>, text: &mut String, start: i32, end: i32| {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                out.push(ConstellationWord {
                    text: trimmed.to_owned(),
                    start_ms: start,
                    dur_ms: end.saturating_sub(start).max(120),
                    tier: classify_word_tier(trimmed),
                });
            }
            text.clear();
        };
        for p in &line.parts {
            if p.bg {
                continue;
            }
            let raw = p.text.as_str();
            if raw.trim().is_empty() {
                if !cur_text.is_empty() {
                    flush(&mut words, &mut cur_text, cur_start, cur_end);
                }
                continue;
            }
            if raw.starts_with(char::is_whitespace) && !cur_text.is_empty() {
                flush(&mut words, &mut cur_text, cur_start, cur_end);
            }
            let segs: Vec<&str> = raw.split_whitespace().collect();
            let seg_count = segs.len().max(1) as i32;
            let p_dur = p.dur.max(0);
            for (i, seg) in segs.iter().enumerate() {
                let s_start = p.start.saturating_add(p_dur.saturating_mul(i as i32) / seg_count);
                let s_end = p
                    .start
                    .saturating_add(p_dur.saturating_mul((i + 1) as i32) / seg_count);
                if cur_text.is_empty() {
                    cur_start = s_start;
                    cur_end = s_end;
                } else {
                    cur_end = cur_end.max(s_end);
                }
                cur_text.push_str(seg);
                if i + 1 < segs.len() {
                    flush(&mut words, &mut cur_text, cur_start, cur_end);
                }
            }
            if raw.ends_with(char::is_whitespace) && !cur_text.is_empty() {
                flush(&mut words, &mut cur_text, cur_start, cur_end);
            }
        }
        if !cur_text.is_empty() {
            flush(&mut words, &mut cur_text, cur_start, cur_end);
        }
    }

    if words.is_empty() {
        let raw_words: Vec<&str> = line.text.split_whitespace().collect();
        let n = raw_words.len();
        if n == 0 {
            return Vec::new();
        }
        let total_dur = line.dur.max((n as i32).saturating_mul(280));
        let per_word = (total_dur / n as i32).max(160);
        for (i, w) in raw_words.iter().enumerate() {
            words.push(ConstellationWord {
                text: (*w).to_owned(),
                start_ms: line.start.saturating_add(per_word.saturating_mul(i as i32)),
                dur_ms: per_word,
                tier: classify_word_tier(w),
            });
        }
    }
    words
}

// ------------------------------------------------------------------ layout & repulsion

/// Computes deterministic constellation node positions inside `region_size` using
/// `(line_start_ms, line_index)` as the seed, followed by iterative AABB repulsion
/// so words never overlap.
pub fn layout_constellation(
    line_start_ms: i32,
    line_index: usize,
    words: &[ConstellationWord],
    sizes: &[Vec2],
    region_size: Vec2,
) -> Vec<LayoutNode> {
    let n = words.len().min(sizes.len());
    if n == 0 {
        return Vec::new();
    }
    let seed = line_seed(line_start_ms, line_index);
    let w = region_size.x.max(120.0);
    let h = region_size.y.max(60.0);
    let margin_x = 18.0f32;
    let margin_y = 18.0f32;
    let usable_w = (w - margin_x * 2.0).max(60.0);
    let usable_h = (h - margin_y * 2.0).max(32.0);

    // Seed positions roughly left-to-right with organic vertical wave + jitter so the
    // constellation reads naturally while looking like stars across the canvas.
    let wave_dir = if (seed & 1) == 0 { 1.0f32 } else { -1.0f32 };
    let mut nodes: Vec<LayoutNode> = (0..n)
        .map(|i| {
            let t = if n == 1 { 0.5 } else { i as f32 / (n - 1) as f32 };
            let s_x = hash_unit(seed.wrapping_add((i as u64).wrapping_mul(17).wrapping_add(1)));
            let s_y = hash_unit(seed.wrapping_add((i as u64).wrapping_mul(31).wrapping_add(7)));
            let s_p = hash_unit(seed.wrapping_add((i as u64).wrapping_mul(53).wrapping_add(13)));
            let x = margin_x + t * usable_w + (s_x - 0.5) * (usable_w / n as f32) * 0.45;
            let wave = (t * std::f32::consts::TAU * 0.75 + s_y * 0.35).sin() * wave_dir;
            let y = h * 0.5 + wave * usable_h * 0.24 + (s_y - 0.5) * usable_h * 0.28;
            let sz = sizes[i];
            LayoutNode {
                word: words[i].clone(),
                center: clamp_center(pos2(x, y), sz, w, h, margin_x, margin_y),
                size: sz,
                float_phase: s_p * std::f32::consts::TAU,
            }
        })
        .collect();

    resolve_aabb_collisions(&mut nodes, w, h, margin_x, margin_y, 28);
    nodes
}

fn clamp_center(p: Pos2, size: Vec2, w: f32, h: f32, mx: f32, my: f32) -> Pos2 {
    let half_w = size.x * 0.5;
    let half_h = size.y * 0.5;
    let min_x = (mx + half_w).min(w * 0.5);
    let max_x = (w - mx - half_w).max(w * 0.5);
    let min_y = (my + half_h).min(h * 0.5);
    let max_y = (h - my - half_h).max(h * 0.5);
    pos2(p.x.clamp(min_x, max_x), p.y.clamp(min_y, max_y))
}

/// Iterative AABB collision repulsion: pushes overlapping node pairs apart along the
/// minimum-penetration axis while clamping back into region bounds.
pub fn resolve_aabb_collisions(
    nodes: &mut [LayoutNode],
    region_w: f32,
    region_h: f32,
    margin_x: f32,
    margin_y: f32,
    iterations: usize,
) {
    let pad_x = 12.0f32;
    let pad_y = 12.0f32;
    let n = nodes.len();
    for _ in 0..iterations {
        let mut any_moved = false;
        for i in 0..n {
            for j in (i + 1)..n {
                let dx = nodes[j].center.x - nodes[i].center.x;
                let dy = nodes[j].center.y - nodes[i].center.y;
                let min_dx = (nodes[i].size.x + nodes[j].size.x) * 0.5 + pad_x;
                let min_dy = (nodes[i].size.y + nodes[j].size.y) * 0.5 + pad_y;
                let overlap_x = min_dx - dx.abs();
                let overlap_y = min_dy - dy.abs();
                if overlap_x > 0.0 && overlap_y > 0.0 {
                    any_moved = true;
                    // Prefer vertical separation when boxes are very wide relative to region.
                    if overlap_y <= overlap_x * 1.15 {
                        let sign = if dy >= 0.0 { 1.0 } else { -1.0 };
                        let shift = overlap_y * 0.52;
                        nodes[i].center.y -= sign * shift;
                        nodes[j].center.y += sign * shift;
                    } else {
                        let sign = if dx >= 0.0 { 1.0 } else { -1.0 };
                        let shift = overlap_x * 0.52;
                        nodes[i].center.x -= sign * shift;
                        nodes[j].center.x += sign * shift;
                    }
                    let si = nodes[i].size;
                    let sj = nodes[j].size;
                    nodes[i].center = clamp_center(nodes[i].center, si, region_w, region_h, margin_x, margin_y);
                    nodes[j].center = clamp_center(nodes[j].center, sj, region_w, region_h, margin_x, margin_y);
                }
            }
        }
        if !any_moved {
            break;
        }
    }
}

/// Finds the currently active sung line index (ignoring instrumental gaps).
fn active_sung_index(lines: &[Line], pos_ms: i32) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (i, l) in lines.iter().enumerate() {
        if l.instrumental || l.text.trim().is_empty() {
            continue;
        }
        if l.start <= pos_ms {
            best = Some(i);
        } else {
            break;
        }
    }
    best.or_else(|| lines.iter().position(|l| !l.instrumental && !l.text.trim().is_empty()))
}

fn prev_sung_index(lines: &[Line], current: usize) -> Option<usize> {
    (0..current)
        .rev()
        .find(|&i| !lines[i].instrumental && !lines[i].text.trim().is_empty())
}

fn next_sung_index(lines: &[Line], current: usize) -> Option<usize> {
    ((current + 1)..lines.len())
        .find(|&i| !lines[i].instrumental && !lines[i].text.trim().is_empty())
}

// ------------------------------------------------------------------ rendering

/// Draws a 4-point star glyph (`✦`) centered at `c` using `egui::Painter` triangle fan
/// geometry (exact for the concave star silhouette on all GPU backends).
fn paint_four_point_star(
    painter: &egui::Painter,
    center: Pos2,
    outer_r: f32,
    color: Color32,
) {
    let inner_r = outer_r * 0.28;
    let pts = [
        pos2(center.x, center.y - outer_r),
        pos2(center.x + inner_r, center.y - inner_r),
        pos2(center.x + outer_r, center.y),
        pos2(center.x + inner_r, center.y + inner_r),
        pos2(center.x, center.y + outer_r),
        pos2(center.x - inner_r, center.y + inner_r),
        pos2(center.x - outer_r, center.y),
        pos2(center.x - inner_r, center.y - inner_r),
    ];
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(center, color);
    for p in pts {
        mesh.colored_vertex(p, color);
    }
    for i in 0..8u32 {
        mesh.add_triangle(0, 1 + i, 1 + ((i + 1) % 8));
    }
    painter.add(egui::Shape::mesh(mesh));
}

fn with_alpha(c: Color32, alpha_01: f32) -> Color32 {
    let a = (alpha_01.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

/// Public entry point for rendering Bezel constellation lyrics inside `rect`.
///
/// Returns `Some(target_ms)` when the listener clicks a word/star node to seek.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    ui: &mut Ui,
    rect: Rect,
    state: &mut ConstellationState,
    lines: &[Line],
    pos_ms: i32,
    accent: Color32,
    text_scale: f32,
    font_choice: &str,
    pulse: f32,
) -> Option<i32> {
    if rect.width() < 40.0 || rect.height() < 40.0 {
        return None;
    }
    let response = ui.interact(
        rect,
        ui.scope_id().with("constellation-lyrics"),
        Sense::click(),
    );
    if state.last_font != font_choice {
        state.layout_cache.clear();
        state.last_font.clear();
        state.last_font.push_str(font_choice);
    }
    let painter = ui.painter_at(rect);

    let now_s = ui.ctx().input(|i| i.time);
    let dt = state
        .last_time_s
        .map(|prev| (now_s - prev).clamp(0.0, 0.1) as f32)
        .unwrap_or(0.016);
    state.last_time_s = Some(now_s);
    state.smoothed_pulse += (pulse.clamp(0.0, 1.0) - state.smoothed_pulse) * (dt * 10.0).min(1.0);

    let Some(active_idx) = active_sung_index(lines, pos_ms) else {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "✦",
            theme::lyric_font(font_choice, Weight::Regular, 24.0),
            with_alpha(accent, 0.45),
        );
        return None;
    };

    if state.active_line_idx != Some(active_idx) {
        state.active_line_idx = Some(active_idx);
        state.transition_t = 0.0;
    } else if state.transition_t < 1.0 {
        state.transition_t = (state.transition_t + dt * 2.6).min(1.0);
    }
    let line_ease = 1.0 - (1.0 - state.transition_t).powi(3);

    // Bezel v0.4.0 pointer parallax + smooth active-zone camera drift (toggleable).
    let pointer_pos = response.hover_pos();
    let (starfield_shift, lingering_shift, active_shift) = if state.depth_3d {
        let target_px = if let Some(p) = pointer_pos
            && rect.width() > 0.0
            && rect.height() > 0.0
        {
            vec2(
                (((p.x - rect.left()) / rect.width() - 0.5) * 2.0).clamp(-1.0, 1.0),
                (((p.y - rect.top()) / rect.height() - 0.5) * 2.0).clamp(-1.0, 1.0),
            )
        } else {
            Vec2::ZERO
        };
        let lerp_k = (dt * 6.0).min(1.0);
        state.parallax += (target_px - state.parallax) * lerp_k;
        let active_zone_raw = sky_zone_rect(rect, active_idx);
        let target_cam = vec2(
            ((active_zone_raw.center().x - rect.center().x) / rect.width().max(1.0) * 2.0).clamp(-1.0, 1.0),
            ((active_zone_raw.center().y - rect.center().y) / rect.height().max(1.0) * 2.0).clamp(-1.0, 1.0),
        );
        state.cam_offset += (target_cam - state.cam_offset) * (dt * 3.2).min(1.0);
        (
            state.parallax * -8.0 + state.cam_offset * 10.0,
            state.parallax * -5.0 + state.cam_offset * -3.5,
            state.parallax * 7.5 + state.cam_offset * -5.0 + vec2(0.0, -state.smoothed_pulse * 4.0),
        )
    } else {
        state.parallax = Vec2::ZERO;
        state.cam_offset = Vec2::ZERO;
        (Vec2::ZERO, Vec2::ZERO, Vec2::ZERO)
    };

    // Subtle ambient starfield seeded from the active line with 3D parallax drift.
    paint_ambient_stars(&painter, rect.translate(starfield_shift), lines[active_idx].start, active_idx, now_s, accent, state.smoothed_pulse);

    let prev_idx = prev_sung_index(lines, active_idx);
    let next_idx = next_sung_index(lines, active_idx);

    let show_upcoming = rect.height() >= 280.0 && next_idx.is_some();
    let (prev_rect, active_rect, next_rect) = if show_upcoming {
        let prev_h = rect.height() * 0.23;
        let next_h = rect.height() * 0.19;
        let active_y = rect.top() + prev_h;
        let active_h = rect.height() - prev_h - next_h;
        (
            Rect::from_min_size(rect.min, vec2(rect.width(), prev_h)),
            Rect::from_min_size(pos2(rect.left(), active_y), vec2(rect.width(), active_h)),
            Some(Rect::from_min_size(
                pos2(rect.left(), active_y + active_h),
                vec2(rect.width(), next_h),
            )),
        )
    } else {
        let prev_h = rect.height() * 0.26;
        (
            Rect::from_min_size(rect.min, vec2(rect.width(), prev_h)),
            Rect::from_min_size(
                pos2(rect.left(), rect.top() + prev_h),
                vec2(rect.width(), rect.height() - prev_h),
            ),
            None,
        )
    };

    let _ = (prev_rect, active_rect);
    let base_size = ((if rect.width() >= 900.0 { 26.0 } else { 24.0 }) * text_scale.clamp(0.6, 1.8)).round();
    let secondary_base = (base_size * 0.72).round().max(12.0);
    let clicked = response.clicked();
    let mut seek_target: Option<i32> = None;
    let mut hovered_any = false;

    // 1) Previous line — recessed lingering plane (~24% opacity) in its Bezel v0.4.0 SKY_ZONE.
    if let Some(pi) = prev_idx {
        let prev_zone = sky_zone_rect(rect, pi).translate(lingering_shift);
        let (target, hov) = draw_constellation_line(
            &painter,
            state,
            &lines[pi],
            pi,
            prev_zone,
            pos_ms,
            accent,
            secondary_base,
            font_choice,
            now_s,
            state.smoothed_pulse,
            0.24,
            false,
            pointer_pos,
            clicked,
        );
        hovered_any |= hov;
        seek_target = seek_target.or(target);
    }

    // 2) Active line — foreground plane with 3D parallax, glowing stars, 2D web & comet head.
    {
        let active_zone = sky_zone_rect(rect, active_idx).translate(active_shift);
        let (target, hov) = draw_constellation_line(
            &painter,
            state,
            &lines[active_idx],
            active_idx,
            active_zone,
            pos_ms,
            accent,
            base_size,
            font_choice,
            now_s,
            state.smoothed_pulse,
            0.35 + 0.65 * line_ease,
            true,
            pointer_pos,
            clicked,
        );
        hovered_any |= hov;
        seek_target = seek_target.or(target);
    }

    // 3) Upcoming line — recessed hint plane in its own SKY_ZONE when room permits.
    if let (Some(ni), Some(_nr)) = (next_idx, next_rect) {
        let next_zone = sky_zone_rect(rect, ni).translate(lingering_shift);
        let (target, hov) = draw_constellation_line(
            &painter,
            state,
            &lines[ni],
            ni,
            next_zone,
            pos_ms,
            accent,
            secondary_base,
            font_choice,
            now_s,
            state.smoothed_pulse,
            0.12,
            false,
            pointer_pos,
            clicked,
        );
        hovered_any |= hov;
        seek_target = seek_target.or(target);
    }

    if hovered_any {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    // Only request an immediate frame while transitioning between lines; steady
    // playback pacing is owned by the caller so paused views stop repainting.
    if state.transition_t < 1.0 {
        ui.ctx().request_repaint();
    }
    seek_target
}

fn paint_ambient_stars(
    painter: &egui::Painter,
    rect: Rect,
    line_start_ms: i32,
    line_idx: usize,
    now_s: f64,
    accent: Color32,
    pulse: f32,
) {
    let seed = line_seed(line_start_ms, line_idx).wrapping_add(0xfeedface);
    let count = 22u64;
    for i in 0..count {
        let sx = hash_unit(seed.wrapping_add(i.wrapping_mul(19).wrapping_add(3)));
        let sy = hash_unit(seed.wrapping_add(i.wrapping_mul(37).wrapping_add(11)));
        let sr = hash_unit(seed.wrapping_add(i.wrapping_mul(61).wrapping_add(23)));
        let twinkle = 0.55 + 0.45 * ((now_s as f32) * (0.8 + sr * 1.4) + i as f32 * 1.7).sin();
        let pos = pos2(rect.left() + sx * rect.width(), rect.top() + sy * rect.height());
        let alpha = (0.06 + sr * 0.14) * twinkle * (0.9 + pulse * 0.25);
        let radius = 0.9 + sr * 1.4;
        let col = if i % 4 == 0 { accent } else { Color32::WHITE };
        painter.circle_filled(pos, radius, with_alpha(col, alpha));
    }
    // Gentle drifting dust motes for Bezel v0.3.0 sky depth.
    for i in 0..14u64 {
        let base_x = hash_unit(0x4099u64.wrapping_add(i.wrapping_mul(131)));
        let base_y = hash_unit(0x4099u64.wrapping_add(i.wrapping_mul(257)));
        let drift_s = 0.04 + hash_unit(i.wrapping_mul(73)) * 0.06;
        let px = ((base_x + (now_s as f32 * drift_s * 0.35).sin() * 0.03) * rect.width()) + rect.left();
        let py = ((base_y - (now_s as f32 * drift_s * 0.22)).rem_euclid(1.0) * rect.height()) + rect.top();
        let a = (0.04 + 0.07 * ((now_s as f32) * 0.7 + i as f32 * 1.3).sin().abs()) * (0.85 + pulse * 0.2);
        let r = 1.1 + hash_unit(i.wrapping_mul(41)) * 1.4;
        painter.circle_filled(pos2(px, py), r, with_alpha(Color32::WHITE, a));
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_constellation_line(
    painter: &egui::Painter,
    state: &mut ConstellationState,
    line: &Line,
    line_idx: usize,
    region: Rect,
    pos_ms: i32,
    accent: Color32,
    base_size: f32,
    font_choice: &str,
    now_s: f64,
    pulse: f32,
    group_alpha: f32,
    is_active: bool,
    pointer_pos: Option<Pos2>,
    clicked: bool,
) -> (Option<i32>, bool) {
    let key = (
        line.start,
        line_idx,
        region.width().round() as u32,
        region.height().round() as u32,
        base_size.round() as u32,
    );

    if !state.layout_cache.contains_key(&key) {
        let words = extract_words(line);
        let sizes: Vec<Vec2> = words
            .iter()
            .map(|w| {
                let fsz = w.tier.font_size(base_size);
                let font_id = theme::lyric_font_for(
                    font_choice,
                    w.tier.weight(),
                    fsz,
                    &w.text,
                );
                let galley = painter.layout_no_wrap(w.text.clone(), font_id, Color32::WHITE);
                // Generous vertical padding so Indic syllables (Tamil, Devanagari) and tall
                // accented uppercase never clip against region bounds or neighboring stars.
                let v_pad = (fsz * if super::karaoke::has_tall_script(&w.text) { 0.55 } else { 0.35 }).max(14.0);
                vec2(galley.size().x + w.tier.star_radius() * 2.8 + 10.0, galley.size().y + v_pad)
            })
            .collect();
        let layout = layout_constellation(line.start, line_idx, &words, &sizes, region.size());
        if state.layout_cache.len() > 96 {
            state.layout_cache.clear();
        }
        state.layout_cache.insert(key, layout);
    }

    let Some(nodes) = state.layout_cache.get(&key) else {
        return (None, false);
    };
    if nodes.is_empty() {
        return (None, false);
    }

    // Exact Bezel warm cream-accent celestial tint (`color-mix(accent 28%, #f5e6c8)`).
    let cream = Color32::from_rgb(0xF5, 0xE6, 0xC8);
    let star_tint = Color32::from_rgb(
        ((accent.r() as f32) * 0.28 + (cream.r() as f32) * 0.72).round() as u8,
        ((accent.g() as f32) * 0.28 + (cream.g() as f32) * 0.72).round() as u8,
        ((accent.b() as f32) * 0.28 + (cream.b() as f32) * 0.72).round() as u8,
    );

    // Compute world-space anchors: star sits directly ABOVE the centered word (Bezel 1:1).
    let float_amp = if is_active { 2.4 } else { 1.0 };
    let anchors: Vec<(Pos2, Pos2)> = nodes
        .iter()
        .map(|node| {
            let drift = vec2(
                ((now_s as f32) * 0.65 + node.float_phase).cos() * float_amp * 0.6,
                ((now_s as f32) * 0.85 + node.float_phase).sin() * float_amp,
            );
            let center = region.min + node.center.to_vec2() + drift;
            let star_r = node.word.tier.star_radius();
            let star_pos = pos2(center.x, center.y - (node.size.y * 0.36).max(star_r + 8.0));
            (center, star_pos)
        })
        .collect();

    // True 2D constellation web: subtle cross-links between non-adjacent stars.
    if nodes.len() >= 4 {
        for i in 0..nodes.len().saturating_sub(2) {
            if i % 2 == 0 {
                let (_, p0) = anchors[i];
                let (_, p2) = anchors[(i + 2).min(nodes.len() - 1)];
                let web_alpha = if is_active { 0.14 * group_alpha } else { 0.08 * group_alpha };
                painter.line_segment([p0, p2], Stroke::new(0.8, with_alpha(star_tint, web_alpha)));
            }
        }
        // Subtle closing chord for a real celestial polygon silhouette.
        let (_, p_first) = anchors[1];
        let (_, p_last) = anchors[nodes.len() - 1];
        let chord_alpha = if is_active { 0.12 * group_alpha } else { 0.06 * group_alpha };
        painter.line_segment([p_first, p_last], Stroke::new(0.75, with_alpha(star_tint, chord_alpha)));
    }

    // Progressive connecting constellation lines + 4-point star comet head (Bezel 1:1).
    let mut comet_tip: Option<Pos2> = None;
    for i in 0..nodes.len().saturating_sub(1) {
        let (_, p0) = anchors[i];
        let (_, p1) = anchors[i + 1];
        if is_active {
            let w0 = &nodes[i].word;
            let w1 = &nodes[i + 1].word;
            let seg_dur = w1.start_ms.saturating_sub(w0.start_ms).max(120) as f32;
            let prog = ((pos_ms.saturating_sub(w0.start_ms)) as f32 / seg_dur).clamp(0.0, 1.0);
            if prog > 0.0 {
                let tip = p0 + (p1 - p0) * prog;
                painter.line_segment([p0, tip], Stroke::new(1.2, with_alpha(star_tint, (0.58 + pulse * 0.24) * group_alpha)));
                painter.line_segment([p0, tip], Stroke::new(3.2, with_alpha(star_tint, (0.14 + pulse * 0.10) * group_alpha)));
                if prog < 0.995 {
                    comet_tip = Some(tip);
                }
            }
        } else {
            painter.line_segment([p0, p1], Stroke::new(0.8, with_alpha(Color32::WHITE, 0.12 * group_alpha)));
        }
    }
    if let Some(tip) = comet_tip {
        painter.circle_filled(tip, 10.0 + pulse * 3.0, with_alpha(star_tint, 0.22 * group_alpha));
        paint_four_point_star(painter, tip, 7.0 + pulse * 1.4, with_alpha(star_tint, 0.96 * group_alpha));
    }

    let mut hovered_any = false;
    let mut seek_target: Option<i32> = None;

    for (i, node) in nodes.iter().enumerate() {
        let (center, star_pos) = anchors[i];
        let hit_rect = Rect::from_center_size(center, node.size + vec2(8.0, 6.0));
        let hovered = pointer_pos.is_some_and(|p| hit_rect.contains(p));
        if hovered {
            hovered_any = true;
            if clicked {
                seek_target = Some(node.word.start_ms);
            }
        }

        // Progressive reveal: Bezel fades & lifts each word gently as the comet arrives (`0.42s` cubic ease-out).
        let (lit, currently_singing, reveal_ease) = if is_active {
            let elapsed = pos_ms.saturating_sub(node.word.start_ms);
            if elapsed < -80 {
                continue;
            }
            let reveal_t = ((elapsed + 80) as f32 / 420.0).clamp(0.0, 1.0);
            let ease = 1.0 - (1.0 - reveal_t).powi(3);
            let dur = node.word.dur_ms.max(140) as f32;
            let lit = (elapsed as f32 / dur).clamp(0.0, 1.0);
            let active_now = elapsed >= 0 && elapsed <= node.word.dur_ms.saturating_add(160);
            (lit, active_now, ease)
        } else {
            (1.0, false, 1.0)
        };

        let rise = (1.0 - reveal_ease) * 10.0;
        let star_pos = star_pos + vec2(0.0, rise);
        let text_center = pos2(center.x, center.y + rise + node.word.tier.star_radius() * 0.45);
        let hover_boost = if hovered { 0.22 } else { 0.0 };
        let star_r = node.word.tier.star_radius() * (1.0 + if currently_singing { pulse * 0.28 } else { 0.0 });

        // Soft glowing celestial halo around lit / active star & word.
        if is_active && (lit > 0.0 || hovered) {
            let glow_strength = (lit * 0.34 + if currently_singing { 0.28 + pulse * 0.24 } else { 0.0 } + hover_boost) * group_alpha * reveal_ease;
            painter.circle_filled(star_pos, star_r * 3.0, with_alpha(star_tint, glow_strength * 0.28));
            painter.circle_filled(star_pos, star_r * 1.8, with_alpha(star_tint, glow_strength * 0.56));
            painter.circle_filled(text_center, node.size.x * 0.34, with_alpha(star_tint, glow_strength * 0.14));
        }

        let star_alpha = if is_active {
            (0.35 + 0.65 * lit + hover_boost) * group_alpha * reveal_ease
        } else {
            (0.75 + hover_boost) * group_alpha
        };
        let star_color = with_alpha(star_tint, star_alpha);
        paint_four_point_star(painter, star_pos, star_r, star_color);

        let text_alpha = if is_active {
            (0.38 + 0.62 * lit + hover_boost) * group_alpha * reveal_ease
        } else {
            (0.95 + hover_boost) * group_alpha
        };
        let text_color = if is_active && (lit > 0.12 || currently_singing) {
            with_alpha(star_tint, text_alpha)
        } else if hovered {
            with_alpha(accent, text_alpha.max(0.85))
        } else {
            with_alpha(Color32::WHITE, text_alpha)
        };

        // Discrete font tier size — strictly quantized to whole pixels.
        let font_id = theme::lyric_font_for(
            font_choice,
            node.word.tier.weight(),
            node.word.tier.font_size(base_size),
            &node.word.text,
        );
        painter.text(text_center, Align2::CENTER_CENTER, &node.word.text, font_id, text_color);
    }

    (seek_target, hovered_any)
}

/// Exact Bezel v0.4.0 `SKY_ZONES`: wider celestial regions spanning the full stage.
fn sky_zone_rect(full: Rect, line_idx: usize) -> Rect {
    const ZONES: [(f32, f32, f32, f32); 4] = [
        (0.08, 0.88, 0.14, 0.72),
        (0.12, 0.92, 0.18, 0.80),
        (0.09, 0.91, 0.15, 0.82),
        (0.10, 0.90, 0.16, 0.78),
    ];
    let (x0, x1, y0, y1) = ZONES[line_idx % ZONES.len()];
    Rect::from_min_max(
        pos2(full.left() + full.width() * x0, full.top() + full.height() * y0),
        pos2(full.left() + full.width() * x1, full.top() + full.height() * y1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lyrics::Part;

    #[test]
    fn stop_word_tier_classification() {
        for sw in ["the", "a", "an", "I", "to", "of", "in", "and", "is", "it"] {
            assert_eq!(
                classify_word_tier(sw),
                WordTier::Minor,
                "expected Minor tier for stop-word {sw:?}"
            );
        }
        assert_eq!(classify_word_tier("star"), WordTier::Normal);
        assert_eq!(classify_word_tier("night"), WordTier::Normal);
        assert_eq!(classify_word_tier("shimmering"), WordTier::Hero);
        assert_eq!(classify_word_tier("FIRE"), WordTier::Hero);
        assert_eq!(classify_word_tier("horizon"), WordTier::Emphasis);
        assert_eq!(classify_word_tier("glow!"), WordTier::Emphasis);

        // Discrete multipliers match Bezel v0.2/v0.3 hero typography (~0.68x minor, 1.05x normal, 1.50x-1.88x stressed).
        assert!((WordTier::Minor.scale() - 0.68).abs() < 0.01);
        assert!((WordTier::Normal.scale() - 1.05).abs() < 0.01);
        assert!(WordTier::Emphasis.scale() >= 1.4 && WordTier::Emphasis.scale() <= 1.9);
        assert!(WordTier::Hero.scale() >= 1.4 && WordTier::Hero.scale() <= 2.0);
    }

    #[test]
    fn deterministic_layout_seeding() {
        let words = vec![
            ConstellationWord {
                text: "We".into(),
                start_ms: 1000,
                dur_ms: 300,
                tier: WordTier::Minor,
            },
            ConstellationWord {
                text: "constellate".into(),
                start_ms: 1300,
                dur_ms: 600,
                tier: WordTier::Hero,
            },
            ConstellationWord {
                text: "tonight".into(),
                start_ms: 1900,
                dur_ms: 500,
                tier: WordTier::Emphasis,
            },
        ];
        let sizes = vec![vec2(48.0, 24.0), vec2(140.0, 42.0), vec2(96.0, 34.0)];
        let region = vec2(600.0, 240.0);

        let a = layout_constellation(1000, 3, &words, &sizes, region);
        let b = layout_constellation(1000, 3, &words, &sizes, region);
        assert_eq!(a.len(), b.len());
        for (na, nb) in a.iter().zip(b.iter()) {
            assert_eq!(na.center, nb.center);
            assert_eq!(na.float_phase, nb.float_phase);
        }

        // Different line seed produces a distinct layout.
        let c = layout_constellation(5000, 4, &words, &sizes, region);
        assert!(
            a.iter().zip(c.iter()).any(|(na, nc)| na.center != nc.center),
            "different line seeds should yield different node positions"
        );
    }

    #[test]
    fn aabb_collision_repulsion_prevents_overlaps() {
        let words: Vec<ConstellationWord> = (0..10)
            .map(|i| ConstellationWord {
                text: format!("word{i}"),
                start_ms: i * 400,
                dur_ms: 400,
                tier: if i % 3 == 0 {
                    WordTier::Emphasis
                } else {
                    WordTier::Normal
                },
            })
            .collect();
        let sizes: Vec<Vec2> = vec![vec2(72.0, 28.0); words.len()];
        let region = vec2(640.0, 360.0);
        let nodes = layout_constellation(12_000, 5, &words, &sizes, region);

        for i in 0..nodes.len() {
            for j in (i + 1)..nodes.len() {
                let dx = (nodes[j].center.x - nodes[i].center.x).abs();
                let dy = (nodes[j].center.y - nodes[i].center.y).abs();
                let half_w = (nodes[i].size.x + nodes[j].size.x) * 0.5;
                let half_h = (nodes[i].size.y + nodes[j].size.y) * 0.5;
                assert!(
                    dx >= half_w - 0.5 || dy >= half_h - 0.5,
                    "nodes {i} and {j} overlap: center {:?} vs {:?}, dx={dx}, dy={dy}",
                    nodes[i].center,
                    nodes[j].center
                );
            }
        }
    }

    #[test]
    fn extract_words_supports_word_synced_and_line_synced() {
        let line_synced = Line {
            start: 1000,
            dur: 2000,
            text: "Into the starlight".into(),
            ..Default::default()
        };
        let words = extract_words(&line_synced);
        assert_eq!(words.len(), 3);
        assert_eq!(words[0].text, "Into");
        assert_eq!(words[1].tier, WordTier::Minor);
        assert_eq!(words[2].tier, WordTier::Emphasis);

        let word_synced = Line {
            start: 1000,
            dur: 1500,
            text: "Hello world".into(),
            parts: vec![
                Part { start: 1000, dur: 500, text: "Hello ".into(), bg: false },
                Part { start: 1500, dur: 700, text: "world".into(), bg: false },
            ],
            ..Default::default()
        };
        let ws = extract_words(&word_synced);
        assert_eq!(ws.len(), 2);
        assert_eq!(ws[0].start_ms, 1000);
        assert_eq!(ws[1].start_ms, 1500);
    }
}
