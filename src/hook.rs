//! Pure hook-range selection for previewing up to 15 s of a song's catchiest section.
//!
//! Ported from `grapedjuice/ytm-rs` (Aeri) PR `#1077` (commit `6a6d49b`, **Hear the hook**).
//! Priority order (best first):
//! 1. The first line labeled `songPart="Chorus"` in synced TTML lyrics.
//! 2. The best repeated block of 2+ synced lyric lines (preferring the song title, repetition
//!    count, proximity to a quarter of the way in, and proximity to the most-replayed peak).
//! 3. YouTube's most-replayed heatmap peak (when valid for the track duration).
//! 4. 80% of the way through the track (late in a song is more often the hook than early).
//!
//! Zero external dependencies; UI / audio wiring can call [`start`] or [`range`] directly.

// Foundation module awaiting `mod hook;` / UI hook-preview wiring.
#![allow(dead_code)]

use crate::lyrics::{Line, LyricsSet, Sync};

/// How long a hook preview plays, in seconds.
pub const PREVIEW_SECS: u32 = 15;
/// Started this long before the detected line so its first word isn't clipped.
const LEAD_MS: i32 = 800;

/// What source the hook start was chosen from (useful for logging and diagnostics).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    Chorus,
    Repeated,
    MostReplayed,
    Guess,
}

/// A clamped `[start_ms, end_ms]` preview window within a track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HookRange {
    pub start_ms: u32,
    pub end_ms: u32,
    pub found: Found,
}

impl HookRange {
    /// Length of the preview window in milliseconds.
    pub fn duration_ms(self) -> u32 {
        self.end_ms.saturating_sub(self.start_ms)
    }
}

/// Returns the clamped preview window (up to [`PREVIEW_SECS`] seconds) for a track `secs` long.
///
/// `most_replayed_sec` is the peak replay timestamp in seconds from YouTube's heatmap
/// (matching `Resp::MostReplayed { at_sec, .. }`).
pub fn range(lyrics: Option<&LyricsSet>, most_replayed_sec: Option<f32>, title: &str, secs: u32) -> HookRange {
    let (start_ms, found) = start(lyrics, most_replayed_sec, title, secs);
    let song_ms = secs.saturating_mul(1000);
    let preview_ms = PREVIEW_SECS.saturating_mul(1000);
    let end_ms = start_ms.saturating_add(preview_ms).min(song_ms);
    HookRange { start_ms, end_ms, found }
}

/// Where to start a preview of a song `secs` long titled `title`, in milliseconds.
///
/// Ported from `grapedjuice/ytm-rs` (Aeri PR `#1077`), adapted to BitChord's `at_sec: f32`
/// heatmap peak representation.
pub fn start(lyrics: Option<&LyricsSet>, most_replayed_sec: Option<f32>, title: &str, secs: u32) -> (u32, Found) {
    let song_ms = secs.saturating_mul(1000).min(i32::MAX as u32) as i32;
    let peak = valid_peak_ms(most_replayed_sec, secs);
    let timed = || lyrics.into_iter().flat_map(|l| &l.sources).filter(|l| l.sync != Sync::None);
    let (at, found) = if let Some(at) = timed().find_map(|l| chorus(&l.lines)) {
        (at, Found::Chorus)
    } else if let Some(at) = timed().find_map(|l| repeated(&l.lines, title, song_ms, peak)) {
        (at, Found::Repeated)
    } else if let Some(at) = peak {
        (at, Found::MostReplayed)
    } else {
        ((song_ms as i64 * 4 / 5) as i32, Found::Guess)
    };
    (fit(at.saturating_sub(LEAD_MS), secs), found)
}

/// Validates a heatmap peak timestamp (in seconds) against track length and converts it to ms.
fn valid_peak_ms(most_replayed_sec: Option<f32>, secs: u32) -> Option<i32> {
    let p = most_replayed_sec?;
    if !p.is_finite() || p < 0.0 || secs == 0 || p >= secs as f32 {
        return None;
    }
    let ms = (p as f64 * 1000.0).round();
    (ms.is_finite() && ms >= 0.0 && ms <= i32::MAX as f64).then_some(ms as i32)
}

/// Moves `at` (ms) into `[0, max(0, secs - PREVIEW_SECS) * 1000]` so a whole preview fits
/// before the song ends.
fn fit(at: i32, secs: u32) -> u32 {
    let last = secs.saturating_sub(PREVIEW_SECS).saturating_mul(1000).min(i32::MAX as u32) as i32;
    at.clamp(0, last) as u32
}

/// The first non-instrumental line labeled as the chorus. A file that labels nothing so
/// (some call every part a verse) returns `None`.
fn chorus(lines: &[Line]) -> Option<i32> {
    lines
        .iter()
        .find(|l| !l.instrumental && l.section.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("chorus")) && l.start > 0)
        .map(|l| l.start)
}

/// A line's alphanumeric words, lowercased and single-spaced, so lines sung alike match.
fn words(text: &str) -> String {
    let lower = text.to_lowercase();
    let kept: String = lower.chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The start of the repeated block of lines the song sings again (most likely the chorus).
/// Among several candidates, prefers the one containing the title, then the one sung most,
/// then the one nearest a quarter of the way in, then the one near the most-replayed peak.
fn repeated(lines: &[Line], title: &str, song_ms: i32, peak: Option<i32>) -> Option<i32> {
    let sung: Vec<(i32, String)> = lines
        .iter()
        .filter(|l| !l.instrumental && l.start > 0)
        .map(|l| (l.start, words(&l.text)))
        .collect();
    // Very short ad-libs like "oh" or "yeah" cannot reliably identify a chorus.
    let counts = |w: &str| if w.len() < 6 { 0 } else { sung.iter().filter(|(_, o)| o == w).count() };
    let reps: Vec<usize> = sung.iter().map(|(_, w)| counts(w)).collect();
    let title = words(title.split(['(', '[']).next().unwrap_or(title));
    let mut best: Option<(f32, i32)> = None;
    let mut i = 0;
    while i < sung.len() {
        if reps[i] < 2 {
            i += 1;
            continue;
        }
        let from = i;
        while i < sung.len() && reps[i] >= 2 {
            i += 1;
        }
        // One line repeated is a hook line; two or more consecutive repeated lines is a block.
        if i - from < 2 {
            continue;
        }
        let at = sung[from].0;
        let sung_most = reps[from..i].iter().map(|&n| n.min(4)).sum::<usize>() as f32 / (i - from) as f32;
        let has_title = title.len() >= 3 && sung[from..i].iter().any(|(_, w)| w.contains(&title));
        let quarter = (at as f32 / song_ms.max(1) as f32 - 0.25).abs();
        let near_peak = peak.is_some_and(|p| p >= at.saturating_sub(5_000) && p < at.saturating_add(20_000));
        let score = if has_title { 4.0 } else { 0.0 } + sung_most - 2.0 * quarter + if near_peak { 0.5 } else { 0.0 };
        if best.is_none_or(|(b, _)| score > b) {
            best = Some((score, at));
        }
    }
    best.map(|(_, at)| at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lyrics::{Lyrics, Provider};

    fn line(start: i32, text: &str) -> Line {
        Line { start, dur: 2000, text: text.into(), ..Default::default() }
    }

    fn song(lines: Vec<Line>) -> LyricsSet {
        let l = Lyrics {
            lines,
            sync: Sync::Line,
            provider: Provider::LrclibSynced,
            language: None,
            songwriters: vec![],
        };
        LyricsSet { sources: vec![l] }
    }

    #[test]
    fn labeled_chorus_takes_priority() {
        let mut lines = vec![
            line(10_000, "First verse line"),
            line(50_000, "Here comes the chorus"),
            line(90_000, "Here comes the chorus"),
        ];
        lines[0].section = Some("Verse".into());
        lines[1].section = Some("Chorus".into());
        assert_eq!(start(Some(&song(lines)), Some(120.0), "Song", 200), (49_200, Found::Chorus));
    }

    #[test]
    fn chorus_label_is_case_insensitive_and_skips_instrumentals() {
        let mut lines = vec![
            Line { start: 10_000, dur: 6000, instrumental: true, section: Some("chorus".into()), ..Default::default() },
            Line { start: 40_000, dur: 3000, text: "Main hook".into(), section: Some("CHORUS".into()), ..Default::default() },
        ];
        assert_eq!(chorus(&lines), Some(40_000));
        lines[1].start = 0;
        assert_eq!(chorus(&lines), None);
    }

    #[test]
    fn verses_alone_are_no_chorus() {
        let mut lines = vec![line(10_000, "One"), line(20_000, "Two")];
        lines.iter_mut().for_each(|l| l.section = Some("Verse".into()));
        assert_eq!(chorus(&lines), None);
    }

    #[test]
    fn repeated_block_with_title_wins_else_nearest_quarter() {
        let lines = vec![
            line(10_000, "Walking down the road"),
            line(30_000, "We sing it loud tonight"),
            line(33_000, "Every single night"),
            line(45_000, "Another verse is here"),
            line(60_000, "Take me to the river"),
            line(63_000, "Wash me in the water"),
            line(80_000, "The second verse goes on"),
            line(100_000, "We sing it loud tonight"),
            line(103_000, "Every single night"),
            line(115_000, "A bridge before the end"),
            line(130_000, "Take me to the river"),
            line(133_000, "Wash me in the water"),
        ];
        assert_eq!(start(Some(&song(lines.clone())), None, "Every Single Night (Live)", 200), (29_200, Found::Repeated));
        // No title in either block: the one nearer a quarter of the way in wins (50s vs 30s).
        assert_eq!(start(Some(&song(lines)), None, "Untitled", 200), (59_200, Found::Repeated));
    }

    #[test]
    fn single_or_short_repeated_line_is_not_a_block() {
        let lines = vec![line(10_000, "Oh"), line(12_000, "Oh"), line(40_000, "A line sung once")];
        assert_eq!(repeated(&lines, "x", 200_000, None), None);
    }

    #[test]
    fn unsynced_lyrics_fall_back_to_most_replayed_then_guess() {
        let mut unsynced = song(vec![line(10_000, "Repeated line here"), line(12_000, "Another repeated line")]);
        unsynced.sources[0].sync = Sync::None;
        assert_eq!(start(Some(&unsynced), Some(120.0), "x", 200), (119_200, Found::MostReplayed));
        // Out-of-range or non-finite heatmap peaks are ignored.
        assert_eq!(start(None, Some(250.0), "x", 200), (159_200, Found::Guess));
        assert_eq!(start(None, Some(-5.0), "x", 200), (159_200, Found::Guess));
        assert_eq!(start(None, Some(f32::NAN), "x", 200), (159_200, Found::Guess));
        assert_eq!(start(None, None, "x", 200), (159_200, Found::Guess));
    }

    #[test]
    fn preview_range_clamps_to_track_duration() {
        assert_eq!(fit(195_000, 200), 185_000);
        assert_eq!(fit(5_000, 10), 0);
        assert_eq!(fit(-300, 200), 0);

        let full = range(None, Some(180.0), "Song", 200);
        assert_eq!(full, HookRange { start_ms: 179_200, end_ms: 194_200, found: Found::MostReplayed });
        assert_eq!(full.duration_ms(), 15_000);

        let late = range(None, Some(198.0), "Song", 200);
        assert_eq!(late, HookRange { start_ms: 185_000, end_ms: 200_000, found: Found::MostReplayed });
        assert_eq!(late.duration_ms(), 15_000);

        let short = range(None, Some(4.0), "Short", 10);
        assert_eq!(short, HookRange { start_ms: 0, end_ms: 10_000, found: Found::MostReplayed });
        assert_eq!(short.duration_ms(), 10_000);

        let zero = range(None, None, "Empty", 0);
        assert_eq!(zero, HookRange { start_ms: 0, end_ms: 0, found: Found::Guess });
    }
}
