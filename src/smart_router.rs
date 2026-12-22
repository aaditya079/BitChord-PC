//! Pure, ranked Unified Smart Source Router for selecting the best playback source
//! across local files, Subsonic/Navidrome servers, Hi-Res addons, and YouTube streams.
//!
//! All functions in this module are pure and side-effect free so routing decisions can
//! be unit-tested independently of network or filesystem state.

#![allow(dead_code)]

/// Maximum tolerated difference between a candidate's duration and the expected track
/// duration before the candidate is rejected as a mismatch (e.g. radio edit vs album cut).
pub const DEFAULT_MAX_DURATION_DELTA_SECS: u32 = 5;

/// Playback source family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceKind {
    Local,
    Subsonic,
    HiRes,
    YouTube,
}

/// Candidate playback source with quality and duration metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceCandidate {
    pub kind: SourceKind,
    pub id: String,
    pub lossless: bool,
    pub bitrate_kbps: Option<u32>,
    pub sample_rate_hz: Option<u32>,
    pub bit_depth: Option<u8>,
    pub duration_secs: Option<u32>,
}

impl SourceCandidate {
    /// Returns whether this candidate's duration is compatible with `expected_duration_secs`.
    ///
    /// Missing durations (or `Some(0)`) are treated as unknown and allowed through;
    /// known durations must fall within `max_delta_secs`.
    pub fn matches_duration(&self, expected_duration_secs: Option<u32>, max_delta_secs: u32) -> bool {
        match (expected_duration_secs, self.duration_secs) {
            (Some(expected), Some(actual)) if expected > 0 && actual > 0 => actual.abs_diff(expected) <= max_delta_secs,
            _ => true,
        }
    }

    /// Higher tier wins:
    /// Local FLAC (5) > Subsonic lossless (4) > Hi-Res addon (3)
    /// > Local lossy (2) > Subsonic lossy (1) > YouTube stream (0).
    fn tier(&self) -> u8 {
        match (self.kind, self.lossless) {
            (SourceKind::Local, true) => 5,
            (SourceKind::Subsonic, true) => 4,
            (SourceKind::HiRes, _) => 3,
            (SourceKind::Local, false) => 2,
            (SourceKind::Subsonic, false) => 1,
            (SourceKind::YouTube, _) => 0,
        }
    }

    fn sort_key(&self, expected_duration_secs: Option<u32>) -> (u8, bool, u32, u8, u32, std::cmp::Reverse<u32>) {
        let delta = match (expected_duration_secs, self.duration_secs) {
            (Some(expected), Some(actual)) if expected > 0 && actual > 0 => actual.abs_diff(expected),
            _ => u32::MAX,
        };
        (
            self.tier(),
            self.lossless,
            self.sample_rate_hz.unwrap_or(0),
            self.bit_depth.unwrap_or(0),
            self.bitrate_kbps.unwrap_or(0),
            std::cmp::Reverse(delta),
        )
    }
}

/// Returns all duration-compatible candidates ordered from best to worst fallback.
pub fn fallback_order(candidates: &[SourceCandidate], expected_duration_secs: Option<u32>) -> Vec<&SourceCandidate> {
    let mut eligible: Vec<&SourceCandidate> = candidates
        .iter()
        .filter(|c| c.matches_duration(expected_duration_secs, DEFAULT_MAX_DURATION_DELTA_SECS))
        .collect();
    eligible.sort_by_key(|a| std::cmp::Reverse(a.sort_key(expected_duration_secs)));
    eligible
}

/// Selects the single highest-ranked duration-compatible source candidate, if any.
pub fn select_best_source(candidates: &[SourceCandidate], expected_duration_secs: Option<u32>) -> Option<&SourceCandidate> {
    fallback_order(candidates, expected_duration_secs).into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(kind: SourceKind, id: &str, lossless: bool, bitrate: Option<u32>, sr: Option<u32>, depth: Option<u8>, dur: Option<u32>) -> SourceCandidate {
        SourceCandidate {
            kind,
            id: id.into(),
            lossless,
            bitrate_kbps: bitrate,
            sample_rate_hz: sr,
            bit_depth: depth,
            duration_secs: dur,
        }
    }

    #[test]
    fn ranks_local_flac_above_subsonic_hires_and_youtube() {
        let candidates = vec![
            candidate(SourceKind::YouTube, "yt", false, Some(160), Some(48_000), None, Some(200)),
            candidate(SourceKind::HiRes, "hires", true, None, Some(96_000), Some(24), Some(200)),
            candidate(SourceKind::Subsonic, "sub-flac", true, None, Some(44_100), Some(16), Some(200)),
            candidate(SourceKind::Local, "local-flac", true, None, Some(44_100), Some(16), Some(200)),
        ];

        let order: Vec<&str> = fallback_order(&candidates, Some(200)).into_iter().map(|c| c.id.as_str()).collect();
        assert_eq!(order, vec!["local-flac", "sub-flac", "hires", "yt"]);
        assert_eq!(select_best_source(&candidates, Some(200)).map(|c| c.id.as_str()), Some("local-flac"));
    }

    #[test]
    fn rejects_duration_mismatches_and_falls_back() {
        let candidates = vec![
            candidate(SourceKind::Local, "local-wrong-cut", true, None, Some(44_100), Some(16), Some(180)),
            candidate(SourceKind::Subsonic, "sub-extended", true, None, Some(44_100), Some(16), Some(260)),
            candidate(SourceKind::HiRes, "hires-exact", true, None, Some(96_000), Some(24), Some(212)),
            candidate(SourceKind::YouTube, "yt-close", false, Some(160), Some(48_000), None, Some(214)),
        ];

        let order: Vec<&str> = fallback_order(&candidates, Some(210)).into_iter().map(|c| c.id.as_str()).collect();
        assert_eq!(order, vec!["hires-exact", "yt-close"]);
        assert_eq!(select_best_source(&candidates, Some(210)).map(|c| c.id.as_str()), Some("hires-exact"));
    }

    #[test]
    fn breaks_ties_within_tier_by_quality_then_duration_accuracy() {
        let candidates = vec![
            candidate(SourceKind::HiRes, "hires-44", true, None, Some(44_100), Some(16), Some(200)),
            candidate(SourceKind::HiRes, "hires-96-off3", true, None, Some(96_000), Some(24), Some(203)),
            candidate(SourceKind::HiRes, "hires-96-exact", true, None, Some(96_000), Some(24), Some(200)),
        ];

        let order: Vec<&str> = fallback_order(&candidates, Some(200)).into_iter().map(|c| c.id.as_str()).collect();
        assert_eq!(order, vec!["hires-96-exact", "hires-96-off3", "hires-44"]);
    }

    #[test]
    fn allows_unknown_duration_and_handles_empty_input() {
        assert!(select_best_source(&[], Some(200)).is_none());

        let candidates = vec![
            candidate(SourceKind::YouTube, "yt-unknown", false, Some(160), None, None, None),
            candidate(SourceKind::Local, "local-lossy", false, Some(320), Some(44_100), None, Some(201)),
        ];
        let order: Vec<&str> = fallback_order(&candidates, Some(200)).into_iter().map(|c| c.id.as_str()).collect();
        assert_eq!(order, vec!["local-lossy", "yt-unknown"]);
    }

    #[test]
    fn returns_none_when_all_candidates_mismatch_duration() {
        let candidates = vec![
            candidate(SourceKind::Local, "local-short", true, None, Some(44_100), Some(16), Some(60)),
            candidate(SourceKind::YouTube, "yt-long", false, Some(160), None, None, Some(400)),
        ];
        assert!(select_best_source(&candidates, Some(200)).is_none());
        assert!(fallback_order(&candidates, Some(200)).is_empty());
    }
}
