//! The user's own music sources — the addon links above all — in a file of their
//! own beside `app.ron`, written by temp-and-rename. `app.ron` is eframe's, and
//! eframe rewrites it whole every half-minute and at exit; a process caught mid-
//! write (the updater's installer closing the app among them) left it half-written,
//! which the next launch read as the sources wiped. A file that only ever appears
//! under its whole name can't be caught half-written.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// The settings that name the user's sources, as the strings `app.ron` kept them:
/// one link per line, so the file stays what a text editor can fix.
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Sources {
    /// The addon links, as Settings lists them.
    pub hires_source: String,
    /// The links switched off, that survive reordering and removals.
    pub hires_disabled: String,
}

const FILE: &str = "sources.json";
const VAULT_KEY: &str = "addon sources";

/// What's sealed in the OS keychain (or legacy `sources.json`, migrated once).
pub fn load(dir: &Path) -> Option<Sources> {
    if let Some(bytes) = crate::vault::get(VAULT_KEY, dir)
        && let Ok(s) = serde_json::from_slice::<Sources>(&bytes)
    {
        return Some(s);
    }
    let legacy_path = dir.join(FILE);
    let bytes = std::fs::read(&legacy_path).ok()?;
    match serde_json::from_slice::<Sources>(&bytes) {
        Ok(s) => {
            store(dir, &s);
            let _ = std::fs::remove_file(&legacy_path);
            Some(s)
        }
        Err(e) => {
            log::warn!("sources: {FILE} is unreadable ({e}); falling back to app.ron's copy");
            None
        }
    }
}

/// Seal the user's addon sources in the OS keychain (`vault.rs`).
pub fn store(dir: &Path, sources: &Sources) {
    let json = serde_json::to_vec(sources).unwrap_or_default();
    let _ = crate::vault::set(VAULT_KEY, dir, &json);
}
