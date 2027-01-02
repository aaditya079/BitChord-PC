//! Songs saved to disk: the audio as YouTube serves it (AAC in an .m4a, at the best
//! quality the account gets), tagged with title, artists, album and cover, in the
//! downloads folder. A downloaded song plays from its file, so it works offline.
//!
//! `downloads.json` in the data dir maps video ids to their files; a file that was
//! moved or deleted just stops counting as downloaded.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, LazyLock, RwLock};

static DOWNLOAD_QUALITY: AtomicU8 = AtomicU8::new(0);

/// Preferred download quality chosen in Settings › Downloads (#35).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Quality {
    /// Best quality available from YouTube (tagged `.m4a` when AAC).
    #[default]
    Best = 0,
    /// Standard YouTube quality (smaller file size, skips high-quality solver wait).
    Standard = 1,
    /// Try configured Hi-Res / Lossless sources first, falling back to best YouTube.
    Lossless = 2,
}

impl Quality {
    pub const ALL: [Self; 3] = [Self::Best, Self::Standard, Self::Lossless];

    pub fn label(self) -> &'static str {
        match self {
            Self::Best => "Best (YouTube)",
            Self::Standard => "Standard (smaller)",
            Self::Lossless => "Lossless / Hi-Res",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Best => "best",
            Self::Standard => "standard",
            Self::Lossless => "lossless",
        }
    }

    pub fn from_key(s: &str) -> Self {
        match s {
            "standard" => Self::Standard,
            "lossless" => Self::Lossless,
            _ => Self::Best,
        }
    }
}

pub fn quality() -> Quality {
    match DOWNLOAD_QUALITY.load(Ordering::Relaxed) {
        1 => Quality::Standard,
        2 => Quality::Lossless,
        _ => Quality::Best,
    }
}

pub fn set_quality(q: Quality) {
    DOWNLOAD_QUALITY.store(q as u8, Ordering::Relaxed);
}

use serde::{Deserialize, Serialize};

use crate::model::Track;
use crate::stream::Shared;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FailedDownload {
    pub track: Track,
    pub error: String,
    pub at_secs: u64,
}

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    path: PathBuf,
    duration_ms: u64,
    loudness_db: Option<f32>,
    /// A song version: the music video it was downloaded for, and the song, so that
    /// video plays it from this file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stands_for: Option<String>,
    /// More music videos this file is the song version of.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    videos: Vec<String>,
    /// The song as it was downloaded, for the Downloads page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    song: Option<Track>,
    /// Where the download came from (e.g. "YouTube", "Hi-Res").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
}

struct State {
    index: HashMap<String, Entry>,
    /// Where the index is saved (the data dir's downloads.json).
    file: PathBuf,
    folder: PathBuf,
    /// Where covers are saved (the data dir's local-covers).
    covers: PathBuf,
    /// Songs whose file wasn't there when last looked for. They stay in the index: a
    /// folder on a drive that's away has them back when it's back.
    gone: HashSet<String>,
    /// The songs saved this session, in the order they were: the Downloads page takes
    /// on the new ones (`saved_since`) without looking at every file again.
    saved: Vec<String>,
    /// Failed downloads persisted in the data dir's `downloads_queue.json`.
    failed: Vec<FailedDownload>,
    /// Where failed downloads are saved (the data dir's `downloads_queue.json`).
    queue_file: PathBuf,
}

static STATE: LazyLock<RwLock<State>> = LazyLock::new(|| {
    RwLock::new(State {
        index: HashMap::new(),
        file: PathBuf::new(),
        folder: default_folder(),
        covers: PathBuf::new(),
        gone: HashSet::new(),
        saved: Vec::new(),
        failed: Vec::new(),
        queue_file: PathBuf::new(),
    })
});

/// Music\BitChord.
pub fn default_folder() -> PathBuf {
    let base = directories::UserDirs::new()
        .and_then(|u| u.audio_dir().map(Path::to_path_buf).or_else(|| Some(u.home_dir().join("Music"))))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("BitChord")
}

/// Load the index; `folder` is the saved setting (empty for the default).
pub fn init(data_dir: &Path, folder: &str) {
    let file = data_dir.join("downloads.json");
    let queue_file = data_dir.join("downloads_queue.json");
    let covers = data_dir.join("local-covers");
    let index = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let failed: Vec<FailedDownload> = std::fs::read(&queue_file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut st = STATE.write().unwrap_or_else(|e| e.into_inner());
    st.index = index;
    st.file = file;
    st.failed = failed;
    st.queue_file = queue_file;
    st.covers = covers;
    st.folder = if folder.is_empty() { default_folder() } else { PathBuf::from(folder) };
    drop(st);
    // Scan external files, remove gone files, and extract missing covers off the UI thread.
    let dir = data_dir.to_owned();
    std::thread::spawn(move || {
        let entries: Vec<(String, PathBuf)> = STATE.read().unwrap_or_else(|e| e.into_inner()).index.iter().map(|(id, e)| (id.clone(), e.path.clone())).collect();
        set_gone(entries.into_iter().filter(|(_, p)| !p.is_file()).collect());
        sync_external_files(&dir);
    });
}

/// Extract embedded or sibling album artwork for an audio file, saving it into `covers`.
fn extract_cover(path: &Path, covers: &Path) -> Option<crate::model::Thumb> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if ext == "m4a"
        && let Ok(tag) = mp4ameta::Tag::read_from_path(path)
            && let Some(data) = tag.artwork().map(|a| a.data)
                && let Some(name) = crate::local::save_cover(covers, data) {
                    return Some(crate::model::Thumb {
                        url: format!("{}{name}", crate::local::COVER),
                        width: 500,
                        height: 500,
                    });
                }
    // Sibling artwork files: "{stem}.jpg", "{stem}.png", "cover.jpg", "folder.jpg"
    if let Some(stem) = path.file_stem() {
        let parent = path.parent().unwrap_or(path);
        let stem_str = stem.to_string_lossy();
        for sibling_name in &[
            format!("{stem_str}.jpg"),
            format!("{stem_str}.jpeg"),
            format!("{stem_str}.png"),
            "cover.jpg".to_string(),
            "cover.png".to_string(),
            "folder.jpg".to_string(),
        ] {
            let sibling = parent.join(sibling_name);
            if sibling.is_file()
                && let Ok(bytes) = std::fs::read(&sibling)
                    && let Some(name) = crate::local::save_cover(covers, &bytes) {
                        return Some(crate::model::Thumb {
                            url: format!("{}{name}", crate::local::COVER),
                            width: 500,
                            height: 500,
                        });
                    }
        }
    }
    None
}

/// Scan the downloads directory for externally added audio files or existing files missing covers.
pub fn sync_external_files(data_dir: &Path) {
    let folder = folder();
    if !folder.is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(&folder) else {
        return;
    };
    let covers = data_dir.join("local-covers");
    let mut updated = false;
    let mut st = STATE.write().unwrap_or_else(|e| e.into_inner());

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || name.ends_with(".part") {
            continue;
        }
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if !matches!(ext.as_str(), "mp3" | "flac" | "m4a" | "opus" | "ogg" | "wav" | "aac" | "webm") {
            continue;
        }

        if let Some((_, existing)) = st.index.iter_mut().find(|(_, e)| e.path == path) {
            if existing.song.as_ref().is_none_or(|s| s.thumbs.is_empty())
                && let Some(thumb) = extract_cover(&path, &covers)
                    && let Some(song) = existing.song.as_mut() {
                        song.thumbs = vec![thumb];
                        updated = true;
                    }
            continue;
        }

        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Unknown");
        let (artist_name, title_name) = if let Some((artist, title)) = stem.split_once(" - ") {
            (artist.trim(), title.trim())
        } else {
            ("Local Music", stem.trim())
        };

        let mut final_title = title_name.to_owned();
        let mut final_artist = artist_name.to_owned();
        let mut final_album = None;
        let mut duration_ms = 0;

        if ext == "m4a"
            && let Ok(tag) = mp4ameta::Tag::read_from_path(&path) {
                if let Some(t) = tag.title() {
                    final_title = t.to_owned();
                }
                if let Some(a) = tag.artist() {
                    final_artist = a.to_owned();
                }
                if let Some(al) = tag.album() {
                    final_album = Some(crate::model::Link { name: al.to_owned(), id: None });
                }
                let d = tag.duration();
                if d.as_millis() > 0 {
                    duration_ms = d.as_millis() as u64;
                }
            }

        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        path.to_string_lossy().hash(&mut hasher);
        let id = format!("local:{:016x}", hasher.finish());

        let mut thumbs = Vec::new();
        if let Some(thumb) = extract_cover(&path, &covers) {
            thumbs.push(thumb);
        }

        let track = Track {
            id: id.clone(),
            title: final_title,
            artists: vec![crate::model::Link { name: final_artist, id: None }],
            album: final_album,
            duration: if duration_ms > 0 { Some((duration_ms / 1000) as u32) } else { None },
            thumbs,
            track_nr: None,
            plays: None,
            music_video: false,
            video: false,
            explicit: false,
        };

        st.index.insert(id.clone(), Entry {
            path,
            duration_ms,
            loudness_db: None,
            stands_for: None,
            videos: Vec::new(),
            song: Some(track),
            source: None,
        });
        st.saved.push(id);
        updated = true;
    }
    drop(st);
    if updated {
        write_index();
        LOOKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Remember these songs' files as gone (unless one's been saved again meanwhile).
fn set_gone(missing: Vec<(String, PathBuf)>) {
    let mut st = STATE.write().unwrap_or_else(|e| e.into_inner());
    let gone = missing.into_iter().filter(|(id, p)| st.index.get(id).is_some_and(|e| &e.path == p && !p.is_file())).map(|(id, _)| id).collect();
    st.gone = gone;
    LOOKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

static LOOKS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How many times the files have been looked for: what was worked out from an earlier look
/// is worked out again.
pub fn looks() -> u64 {
    LOOKS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Save the index whole or not at all: a crash mid-write doesn't lose it. Called after
/// a change, with `STATE` let go, so the file is written without holding anyone up. One
/// write at a time, each of the index as it is then: the last write has the last change.
fn write_index() {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let (json, file) = {
        let st = STATE.read().unwrap_or_else(|e| e.into_inner());
        (serde_json::to_vec(&st.index), st.file.clone())
    };
    let Ok(json) = json else { return };
    let tmp = file.with_extension("json.tmp");
    if let Err(e) = std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, &file)) {
        log::warn!("couldn't save the downloads index: {e}");
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn record_failure_in(list: &mut Vec<FailedDownload>, track: Track, error: String, at_secs: u64) {
    if let Some(existing) = list.iter_mut().find(|f| f.track.id == track.id) {
        existing.track = track;
        existing.error = error;
        existing.at_secs = at_secs;
    } else {
        list.push(FailedDownload { track, error, at_secs });
    }
}

fn remove_failure_in(list: &mut Vec<FailedDownload>, id: &str) -> bool {
    let before = list.len();
    list.retain(|f| f.track.id != id);
    list.len() != before
}

fn write_failures_to(file: &Path, list: &[FailedDownload]) {
    if file.as_os_str().is_empty() {
        return;
    }
    let Ok(json) = serde_json::to_vec(list) else { return };
    let tmp = file.with_extension("json.tmp");
    if let Err(e) = std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, file)) {
        log::warn!("couldn't save the downloads queue: {e}");
    }
}

fn write_failures() {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let (list, file) = {
        let st = STATE.read().unwrap_or_else(|e| e.into_inner());
        (st.failed.clone(), st.queue_file.clone())
    };
    write_failures_to(&file, &list);
}

/// Persisted failed downloads from `downloads_queue.json`.
pub fn failed() -> Vec<FailedDownload> {
    STATE.read().unwrap_or_else(|e| e.into_inner()).failed.clone()
}

/// Record a failed download, deduplicating by `track.id` (replaces older error & timestamp).
pub fn record_failure(track: Track, error: String) {
    {
        let mut st = STATE.write().unwrap_or_else(|e| e.into_inner());
        record_failure_in(&mut st.failed, track, error, now_secs());
    }
    write_failures();
}

/// Remove a failed download by `track.id`.
pub fn remove_failure(id: &str) {
    let changed = {
        let mut st = STATE.write().unwrap_or_else(|e| e.into_inner());
        remove_failure_in(&mut st.failed, id)
    };
    if changed {
        write_failures();
    }
}

/// Clear all persisted failed downloads.
pub fn clear_failures() {
    let changed = {
        let mut st = STATE.write().unwrap_or_else(|e| e.into_inner());
        let had = !st.failed.is_empty();
        st.failed.clear();
        had
    };
    if changed {
        write_failures();
    }
}

pub fn folder() -> PathBuf {
    STATE.read().unwrap_or_else(|e| e.into_inner()).folder.clone()
}

pub fn set_folder(folder: PathBuf) {
    STATE.write().unwrap_or_else(|e| e.into_inner()).folder = folder;
}

/// Ask for a new folder (the system picker, on its own thread).
pub fn pick_folder(ctx: &egui::Context) {
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        if let Some(dir) = rfd::FileDialog::new().set_title("Download folder").set_directory(folder()).pick_folder() {
            set_folder(dir);
            ctx.request_repaint();
        }
    });
}

pub fn open_folder() {
    let dir = folder();
    let _ = std::fs::create_dir_all(&dir);
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(dir).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(dir).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
}

/// Open the song's folder in Explorer with the file selected.
pub fn show_file(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", path.display())).spawn();
    }
    // macOS: Finder reveals it.
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg("-R").arg(path).spawn();
    // Linux: the file manager's ShowItems selects it (Nautilus, Dolphin, Nemo, …);
    // without one, just open the folder.
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let uri = url::Url::from_file_path(path).map(|u| u.to_string()).unwrap_or_default();
        let shown = std::process::Command::new("dbus-send")
            .args(["--session", "--print-reply", "--dest=org.freedesktop.FileManager1", "/org/freedesktop/FileManager1", "org.freedesktop.FileManager1.ShowItems"])
            .arg(format!("array:string:{uri}"))
            .arg("string:")
            .output()
            .is_ok_and(|o| o.status.success());
        if !shown && let Some(dir) = path.parent() {
            let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
        }
    }
}

/// The song's file, if it's downloaded and still there.
pub fn path(video_id: &str) -> Option<PathBuf> {
    STATE.read().unwrap_or_else(|e| e.into_inner()).index.get(video_id).map(|e| e.path.clone()).filter(|p| p.is_file())
}

fn norm_match_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = false;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            space = false;
        } else if !space && !out.is_empty() {
            out.push(' ');
            space = true;
        }
    }
    out.trim_end().to_owned()
}

fn matching_entry_in<'a>(st: &'a State, track: &Track) -> Option<(&'a String, &'a Entry)> {
    let title = norm_match_text(&track.title);
    let artist = track.artists.first().map(|a| norm_match_text(&a.name)).unwrap_or_default();
    if title.is_empty() || artist.is_empty() {
        return None;
    }
    st.index.iter().find(|(id, e)| {
        if st.gone.contains(*id) {
            return false;
        }
        let Some(s) = e.song.as_ref() else {
            return false;
        };
        if norm_match_text(&s.title) != title {
            return false;
        }
        let e_artist = s.artists.first().map(|a| norm_match_text(&a.name)).unwrap_or_default();
        if e_artist != artist {
            return false;
        }
        match (track.duration, s.duration) {
            (Some(a), Some(b)) => a.abs_diff(b) <= 3,
            _ => true,
        }
    })
}

/// Finds an already-downloaded file for `track` even if the playlist/album row
/// carries a different YouTube video ID for the same song.
pub fn matching_path(track: &Track) -> Option<PathBuf> {
    if let Some(p) = path(&track.id) {
        return Some(p);
    }
    let candidate = {
        let st = STATE.read().unwrap_or_else(|e| e.into_inner());
        matching_entry_in(&st, track).map(|(_, e)| e.path.clone())
    }?;
    candidate.is_file().then_some(candidate)
}

/// Opens an already-downloaded file matching `track` by metadata when `video_id`
/// itself isn't in the downloads index.
pub fn open_matching(track: &Track) -> Option<Arc<Shared>> {
    let id = {
        let st = STATE.read().unwrap_or_else(|e| e.into_inner());
        matching_entry_in(&st, track).map(|(id, _)| id.clone())
    }?;
    open(&id)
}

/// Whether all these songs are downloaded, as last looked (no look at the files now, so
/// it's quick enough for the UI thread; startup and the Downloads page look).
/// A music video counts when its song version is.
pub fn all_listed(tracks: &[Track]) -> bool {
    let st = STATE.read().unwrap_or_else(|e| e.into_inner());
    let videos: HashSet<&str> = match tracks.iter().any(|t| t.music_video) {
        true => st.index.iter().filter(|(id, _)| !st.gone.contains(*id)).flat_map(|(_, e)| e.stands_for.iter().chain(&e.videos)).map(String::as_str).collect(),
        false => Default::default(),
    };
    tracks.iter().all(|t| {
        (st.index.contains_key(&t.id) && !st.gone.contains(&t.id))
            || (t.music_video && videos.contains(t.id.as_str()))
            || matching_entry_in(&st, t).is_some()
    })
}

/// The downloaded songs still on disk, newest first: the Downloads page. A song
/// version is listed as the song (its file plays for the music video too).
pub fn list() -> Vec<Track> {
    let entries: Vec<(String, Entry)> = STATE.read().unwrap_or_else(|e| e.into_inner()).index.iter().map(|(id, e)| (id.clone(), e.clone())).collect();
    let mut missing = Vec::new();
    let mut found: Vec<(std::time::SystemTime, Track)> = entries
        .into_iter()
        .filter_map(|(id, e)| {
            let Some(meta) = std::fs::metadata(&e.path).ok().filter(|m| m.is_file()) else {
                missing.push((id, e.path));
                return None;
            };
            let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            Some((modified, listed(id, e)))
        })
        .collect();
    set_gone(missing);
    found.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    found.into_iter().map(|(_, t)| t).collect()
}

/// How many songs are downloaded, as last looked: no look at the files now, so it's
/// quick enough for Settings › Storage. `list` looks, and corrects this.
pub fn count() -> usize {
    let st = STATE.read().unwrap_or_else(|e| e.into_inner());
    st.index.len() - st.gone.len()
}

/// Delete every downloaded song's file and empty the index (Settings › Storage). The
/// songs stay in the library and stream again when played. A file that can't be
/// deleted — the song playing, on Windows — keeps its place until it can. Returns how
/// many went and the bytes they took.
pub fn remove_all_files() -> (usize, u64) {
    let mut st = STATE.write().unwrap_or_else(|e| e.into_inner());
    let mut keep = HashMap::new();
    let (mut songs, mut bytes) = (0, 0);
    for (id, e) in st.index.drain() {
        let len = std::fs::metadata(&e.path).map_or(0, |m| m.len());
        let gone = match std::fs::remove_file(&e.path) {
            Ok(()) => true,
            // Already deleted by hand: nothing to keep.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
            Err(err) => {
                log::warn!("couldn't remove {}: {err}", e.path.display());
                false
            }
        };
        if gone {
            songs += 1;
            bytes += len;
        } else {
            keep.insert(id, e);
        }
    }
    st.index = keep;
    st.gone.clear();
    st.saved.clear();
    drop(st);
    write_index();
    (songs, bytes)
}

/// How many songs have been saved this session. Read before `list`: `saved_since` from
/// it gives the ones saved after.
pub fn saves() -> usize {
    STATE.read().unwrap_or_else(|e| e.into_inner()).saved.len()
}

/// The songs saved this session after the first `from`, newest first (each once), and
/// where to ask from next time. From the index alone, no look at the disk: quick enough
/// for the UI thread as each song of a run lands.
pub fn saved_since(from: usize) -> (usize, Vec<Track>) {
    let st = STATE.read().unwrap_or_else(|e| e.into_inner());
    let mut seen = HashSet::new();
    let tracks = st
        .saved
        .get(from..)
        .unwrap_or_default()
        .iter()
        .rev()
        .filter(|id| seen.insert(id.as_str()))
        .filter_map(|id| Some(listed(id.clone(), st.index.get(id)?.clone())))
        .collect();
    (st.saved.len(), tracks)
}

/// A downloaded song as the Downloads page lists it: as the song (its file plays for the
/// music video too).
fn listed(id: String, e: Entry) -> Track {
    let mut t = e.song.unwrap_or_else(|| Track { id: id.clone(), ..Default::default() });
    t.id = id;
    (t.music_video, t.video) = (false, false);
    if e.duration_ms > 0 {
        t.duration = Some((e.duration_ms / 1000) as u32);
    }
    t
}

/// The downloaded song version of the music video `video_id`, if its file is still there.
pub fn song_for(video_id: &str) -> Option<Track> {
    let st = STATE.read().unwrap_or_else(|e| e.into_inner());
    st.index
        .values()
        .find(|e| (e.stands_for.as_deref() == Some(video_id) || e.videos.iter().any(|v| v == video_id)) && e.path.is_file())
        .and_then(|e| e.song.clone())
}

/// The downloaded song `song_id` is the song version of the music video `video_id` too.
/// Writes the index: disk work.
pub fn link_video(song_id: &str, video_id: &str) {
    {
        let mut st = STATE.write().unwrap_or_else(|e| e.into_inner());
        let Some(e) = st.index.get_mut(song_id) else { return };
        if !add_video(&mut e.stands_for, &mut e.videos, video_id) {
            return;
        }
    }
    write_index();
}

/// The song's file if it's downloaded and still there; then, given `for_video`, it's
/// that music video's song version too. Disk work.
pub fn reuse(song_id: &str, for_video: Option<&str>) -> Option<PathBuf> {
    let path = path(song_id)?;
    if let Some(v) = for_video {
        link_video(song_id, v);
    }
    Some(path)
}

/// Make a song version stand for the music video `video_id` too: the first one it's
/// for, else one more. False when it did already.
fn add_video(first: &mut Option<String>, videos: &mut Vec<String>, video_id: &str) -> bool {
    if first.as_deref() == Some(video_id) || videos.iter().any(|v| v == video_id) {
        return false;
    }
    match first {
        None => *first = Some(video_id.to_owned()),
        Some(_) => videos.push(video_id.to_owned()),
    }
    true
}

/// A downloaded song's audio, as a complete stream buffer for playback.
pub fn open(video_id: &str) -> Option<Arc<Shared>> {
    let entry = STATE.read().unwrap_or_else(|e| e.into_inner()).index.get(video_id).cloned()?;
    let data = std::fs::read(&entry.path).ok()?;
    log::info!("{video_id}: playing the downloaded file ({})", entry.path.display());
    let ext = entry.path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    let format = match ext.as_str() {
        "m4a" => crate::stream::Format::Aac,
        "opus" => crate::stream::Format::Opus,
        _ => crate::stream::Format::File { hint: crate::local::hint(&ext), mime: None },
    };
    let info = crate::local::probe_info(&entry.path, &ext, "Downloaded", data.len() as u64, entry.duration_ms);
    Some(Shared::from_bytes_with_format(data, entry.duration_ms, entry.loudness_db, format, Some(info)))
}

/// Display badge for a downloaded song's container format based on its file extension.
pub fn format_label(id: &str) -> Option<&'static str> {
    let st = STATE.read().unwrap_or_else(|e| e.into_inner());
    let ext = st.index.get(id)?.path.extension()?.to_str()?;
    if ext.eq_ignore_ascii_case("flac") {
        Some("FLAC")
    } else if ext.eq_ignore_ascii_case("m4a") {
        Some("M4A")
    } else if ext.eq_ignore_ascii_case("mp3") {
        Some("MP3")
    } else if ext.eq_ignore_ascii_case("webm") {
        Some("WebM")
    } else {
        None
    }
}

/// The recorded source label (e.g. "YouTube", "Hi-Res") for a downloaded song, if known.
pub fn source_of(id: &str) -> Option<String> {
    STATE.read().unwrap_or_else(|e| e.into_inner()).index.get(id)?.source.clone()
}

/// Write a downloaded song into the folder and remember it. Returns the file.
/// `stands_for`: the music video `t` is the song version of.
#[allow(dead_code)]
pub fn save(t: &Track, audio: &[u8], duration_ms: u64, loudness_db: Option<f32>, cover: Option<Vec<u8>>, stands_for: Option<String>) -> anyhow::Result<PathBuf> {
    save_with_source(t, audio, duration_ms, loudness_db, cover, stands_for, None)
}

/// Write a downloaded song into the folder, recording its `source` label, and remember it.
pub fn save_with_source(t: &Track, audio: &[u8], duration_ms: u64, loudness_db: Option<f32>, cover: Option<Vec<u8>>, stands_for: Option<String>, source: Option<String>) -> anyhow::Result<PathBuf> {
    let folder = folder();
    std::fs::create_dir_all(&folder)?;
    let ext = if audio.get(4..8) == Some(b"ftyp") {
        "m4a"
    } else if audio.starts_with(b"fLaC") {
        "flac"
    } else if audio.starts_with(b"ID3") || audio.starts_with(&[0xFF, 0xFB]) || audio.starts_with(&[0xFF, 0xF3]) {
        "mp3"
    } else {
        "webm"
    };
    // A file already there for this song is replaced; another song's isn't.
    let mine = STATE.read().unwrap_or_else(|e| e.into_inner()).index.get(&t.id).map(|e| e.path.clone());
    let stem = file_stem(t);
    let mut path = folder.join(format!("{stem}.{ext}"));
    let mut n = 2;
    while path.exists() && Some(&path) != mine.as_ref() {
        path = folder.join(format!("{stem} ({n}).{ext}"));
        n += 1;
    }
    let part = path.with_extension(format!("{ext}.part"));
    // YouTube's files say they're DASH segments ("dash" brand); as a file of its own,
    // call it audio, which some players and Explorer go by.
    let mut audio = audio.to_vec();
    if audio.get(8..12) == Some(b"dash") {
        audio[8..12].copy_from_slice(b"M4A ");
    }
    std::fs::write(&part, &audio)?;
    let mut saved_cover_name = None;
    if ext == "m4a"
        && let Err(e) = tag(&part, t, cover.clone())
    {
        // Untagged audio still plays; keep it.
        log::warn!("couldn't tag {}: {e:#}", path.display());
    }
    std::fs::rename(&part, &path)?;
    {
        let mut st = STATE.write().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = &cover {
            saved_cover_name = crate::local::save_cover(&st.covers, c);
        }
        // Saved again, it stays the song version of the videos it was already.
        let (mut first, mut videos) = st.index.get(&t.id).map(|e| (e.stands_for.clone(), e.videos.clone())).unwrap_or_default();
        if let Some(v) = &stands_for {
            add_video(&mut first, &mut videos, v);
        }
        // Every entry keeps its song, so the Downloads page can list it later.
        let mut song = t.clone();
        if let Some(name) = saved_cover_name {
            song.thumbs.insert(0, crate::model::Thumb {
                url: format!("{}{name}", crate::local::COVER),
                width: 1200,
                height: 1200,
            });
        }
        st.gone.remove(&t.id);
        st.index.insert(t.id.clone(), Entry { path: path.clone(), duration_ms, loudness_db, stands_for: first, videos, song: Some(song), source });
        st.saved.push(t.id.clone());
    }
    write_index();
    Ok(path)
}

fn sanitize_filename_part(s: &str) -> String {
    let clean: String = s
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .collect();
    let mut clean = clean.trim().trim_end_matches('.').trim().to_owned();
    while clean.contains("..") {
        clean = clean.replace("..", "_");
    }
    clean.chars().take(150).collect()
}

fn is_windows_reserved(s: &str) -> bool {
    let base = s.split('.').next().unwrap_or("").trim();
    matches!(
        base.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// "Artists - Title", safe as a Windows file name.
fn file_stem(t: &Track) -> String {
    let artists = t.artist_line();
    let name = if artists.is_empty() { t.title.clone() } else { format!("{artists} - {}", t.title) };
    let clean = sanitize_filename_part(&name);
    let stem = if clean.is_empty() {
        let id = sanitize_filename_part(&t.id);
        if id.is_empty() { "track".to_owned() } else { id }
    } else {
        clean
    };
    if is_windows_reserved(&stem) { format!("_{stem}") } else { stem }
}

fn tag(path: &Path, t: &Track, cover: Option<Vec<u8>>) -> anyhow::Result<()> {
    let mut tag = mp4ameta::Tag::read_from_path(path)?;
    tag.set_title(&t.title);
    for (i, a) in t.artists.iter().enumerate() {
        if i == 0 {
            tag.set_artist(&a.name);
        } else {
            tag.add_artist(&a.name);
        }
    }
    if let Some(a) = t.artists.first() {
        tag.set_album_artist(&a.name);
    }
    if let Some(album) = &t.album {
        tag.set_album(&album.name);
    }
    if let Some(n) = t.track_nr {
        tag.set_track_number(n);
    }
    // The "E" other players show too.
    if t.explicit {
        tag.set_advisory_rating(mp4ameta::AdvisoryRating::Explicit);
    }
    let img = cover.and_then(|c| match c.get(..4) {
        Some([0xff, 0xd8, ..]) => Some(mp4ameta::Img::jpeg(c)),
        Some([0x89, b'P', b'N', b'G']) => Some(mp4ameta::Img::png(c)),
        _ => None,
    });
    if let Some(img) = img {
        tag.set_artwork(img);
    }
    tag.write_to_path(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Link;

    #[test]
    fn file_names_are_safe_on_windows() {
        let track = |title: &str, artists: Vec<Link>| Track {
            id: "abc".into(),
            title: title.into(),
            artists,
            ..Default::default()
        };
        let t = track("What? / Why: \"Now\"...", vec![Link { name: "AC/DC".into(), id: None }]);
        assert_eq!(file_stem(&t), "AC_DC - What_ _ Why_ _Now_");
        assert_eq!(file_stem(&track("...", Vec::new())), "abc");

        let traversal = Track {
            id: "../../etc/passwd".into(),
            title: "...".into(),
            ..Default::default()
        };
        let traversal_stem = file_stem(&traversal);
        assert!(!traversal_stem.contains(".."));
        assert!(!traversal_stem.contains('/'));
        assert!(!traversal_stem.contains('\\'));

        let dots_only = Track { id: "..".into(), title: "...".into(), ..Default::default() };
        assert_eq!(file_stem(&dots_only), "track");

        let reserved_id = Track { id: "CON".into(), title: "...".into(), ..Default::default() };
        assert_eq!(file_stem(&reserved_id), "_CON");

        let reserved_ext = Track { id: "nul.txt".into(), title: "...".into(), ..Default::default() };
        assert_eq!(file_stem(&reserved_ext), "_nul.txt");

        assert_eq!(file_stem(&track("com1", Vec::new())), "_com1");
        assert_eq!(file_stem(&track("LPT9.m4a", Vec::new())), "_LPT9.m4a");
    }

    #[test]
    fn a_song_version_stands_for_each_video_once() {
        let (mut first, mut videos) = (None, Vec::new());
        assert!(add_video(&mut first, &mut videos, "v1"));
        assert!(add_video(&mut first, &mut videos, "v2"));
        assert!(!add_video(&mut first, &mut videos, "v1"));
        assert!(!add_video(&mut first, &mut videos, "v2"));
        assert_eq!((first.as_deref(), videos), (Some("v1"), vec!["v2".to_owned()]));
    }

    /// The only test that sets up `STATE`: saving, linking videos and what the Downloads
    /// page takes on, in a folder of its own.
    #[test]
    fn saves_link_videos_and_are_taken_on() {
        let dir = std::env::temp_dir().join(format!("bitchord-downloads-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        init(&dir, &dir.join("music").display().to_string());
        let song = |id: &str, title: &str| Track { id: id.into(), title: title.into(), ..Default::default() };
        let from = saves();

        let a = save(&song("a", "Same"), b"not mp4", 61_000, None, None, Some("va".into())).unwrap();
        let b = save(&song("b", "Same"), b"not mp4", 0, None, None, None).unwrap();
        assert_ne!(a, b, "two songs of one name get a file each");
        assert!(a.is_file() && b.is_file());

        // Saved again, a song keeps its file and the videos it stood for.
        assert_eq!(save(&song("a", "Same"), b"not mp4", 61_000, None, None, Some("vb".into())).unwrap(), a);
        link_video("a", "vc");
        link_video("a", "va");
        assert_eq!(reuse("a", Some("vd")), Some(a.clone()));
        assert_eq!(reuse("missing", Some("ve")), None);
        {
            let st = STATE.read().unwrap_or_else(|e| e.into_inner());
            let e = &st.index["a"];
            assert_eq!(e.stands_for.as_deref(), Some("va"));
            assert_eq!(e.videos, ["vb", "vc", "vd"]);
            assert!(e.song.is_some());
        }
        assert_eq!(song_for("vc").map(|t| t.id), Some("a".to_owned()));

        // Written to disk with every change, read back whole.
        let written: HashMap<String, Entry> = serde_json::from_slice(&std::fs::read(dir.join("downloads.json")).unwrap()).unwrap();
        assert_eq!(written["a"].videos, ["vb", "vc", "vd"]);
        assert!(written.contains_key("b"));

        // Newest first, each once, without the music video flags; then nothing new.
        // Filter to this test's own IDs so parallel `local::tests` sharing global `STATE` can't race.
        let (seen, new) = saved_since(from);
        let mine: Vec<&Track> = new.iter().filter(|t| t.id == "a" || t.id == "b").collect();
        assert_eq!(mine.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(mine[0].duration, Some(61));
        assert!(saved_since(seen).1.iter().all(|t| t.id != "a" && t.id != "b"));

        // Removal takes the files and the index with it, and says what went.
        let were = (a.metadata().unwrap().len(), b.metadata().unwrap().len());
        let (songs, bytes) = remove_all_files();
        assert!(songs >= 2 && bytes >= were.0 + were.1);
        assert!(!a.is_file() && !b.is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn matching_entry_matches_same_song_across_video_ids() {
        let mut st = State {
            index: HashMap::new(),
            file: PathBuf::new(),
            folder: PathBuf::new(),
            covers: PathBuf::new(),
            gone: HashSet::new(),
            saved: Vec::new(),
            failed: Vec::new(),
            queue_file: PathBuf::new(),
        };
        let track_a = Track {
            id: "vid_a".into(),
            title: "Stress Relief".into(),
            artists: vec![crate::model::Link { id: None, name: "late night drive home".into() }],
            duration: Some(205),
            ..Default::default()
        };
        st.index.insert("vid_a".into(), Entry {
            song: Some(track_a),
            path: PathBuf::from("stress.flac"),
            duration_ms: 205_000,
            loudness_db: None,
            stands_for: None,
            videos: Vec::new(),
            source: None,
        });

        let playlist_dup = Track {
            id: "vid_b".into(),
            title: "Stress Relief".into(),
            artists: vec![crate::model::Link { id: None, name: "Late Night Drive Home".into() }],
            duration: Some(206),
            ..Default::default()
        };
        assert_eq!(matching_entry_in(&st, &playlist_dup).map(|(id, _)| id.as_str()), Some("vid_a"));

        let different_cut = Track {
            id: "vid_c".into(),
            title: "Stress Relief (Slowed)".into(),
            artists: vec![crate::model::Link { id: None, name: "late night drive home".into() }],
            duration: Some(250),
            ..Default::default()
        };
        assert!(matching_entry_in(&st, &different_cut).is_none());
    }

    #[test]
    fn failed_queue_record_dedup_remove_clear_roundtrip() {
        let dir = std::env::temp_dir().join(format!("bitchord-dl-queue-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("downloads_queue.json");
        let track = |id: &str, title: &str| Track { id: id.into(), title: title.into(), ..Default::default() };

        let mut list = Vec::new();
        record_failure_in(&mut list, track("t1", "One"), "timeout".into(), 100);
        record_failure_in(&mut list, track("t2", "Two"), "403".into(), 101);
        assert_eq!(list.len(), 2);

        // Deduplicate by track.id: updates error and timestamp in place.
        record_failure_in(&mut list, track("t1", "One"), "network down".into(), 200);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].error, "network down");
        assert_eq!(list[0].at_secs, 200);

        // Atomic write & JSON round-trip.
        write_failures_to(&file, &list);
        let loaded: Vec<FailedDownload> = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].track.id, "t1");
        assert_eq!(loaded[0].error, "network down");
        assert_eq!(loaded[0].at_secs, 200);
        assert_eq!(loaded[1].track.id, "t2");

        // Remove single entry.
        assert!(remove_failure_in(&mut list, "t1"));
        assert!(!remove_failure_in(&mut list, "missing"));
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].track.id, "t2");

        // Clear remaining.
        list.clear();
        write_failures_to(&file, &list);
        let cleared: Vec<FailedDownload> = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert!(cleared.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
