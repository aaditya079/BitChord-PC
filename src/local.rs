//! Local music: songs from this computer, played straight from their files — nothing
//! is uploaded, and a FLAC plays as the FLAC it is (Library › Uploads › Local music).
//!
//! `local.json` in the data dir lists them in the order they were added. A file that
//! was moved or deleted keeps its place: like a download on a drive that's away, it
//! comes back when the file does, and until then playing it just fails.

use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, RwLock};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static PREFER_LOCAL_AUDIO: AtomicBool = AtomicBool::new(false);

/// Whether playlist/queue playback should automatically prefer clearer local
/// lossless/high-quality files matching the requested track (PR #2392).
pub fn prefer_local_audio() -> bool {
    PREFER_LOCAL_AUDIO.load(Ordering::Relaxed)
}

pub fn set_prefer_local_audio(on: bool) {
    PREFER_LOCAL_AUDIO.store(on, Ordering::Relaxed);
}

use serde::{Deserialize, Serialize};
use sha1::Digest;

use crate::model::Thumb;
use crate::model::Track;
use crate::stream::{Format, Shared};

/// The id every local song plays under, with the file's digest after it.
pub const PREFIX: &str = "local:";

/// The URI scheme a local song's cover loads by (the image loaders in `images.rs` read
/// it): the rest is a file name in the data dir's `local-covers`, written when the
/// cover was found.
pub const COVER: &str = "local-cover:";

/// What rodio opens with a hint (see `Format::File`): the extensions local music takes.
/// WMA is missing on purpose — YouTube Music takes it for upload, nothing here decodes it.
const EXTS: &[&str] = &["mp3", "m4a", "mp4", "m4b", "aac", "flac", "ogg", "oga", "wav", "webm", "mka", "mkv"];

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    path: PathBuf,
    /// The song as its tags told it, for lists and the player.
    track: Track,
    /// A look for a cover found none, so later launches don't look again. Removing the
    /// song and adding it back is the way to look once more.
    #[serde(default)]
    no_cover: bool,
    /// Optional genre tag read from the file's metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    genre: Option<String>,
}

struct State {
    /// The songs in the order they were added, the way the page lists them.
    index: Vec<Entry>,
    /// Where the index is saved (the data dir's local.json).
    file: PathBuf,
    /// Where the covers found are kept (the data dir's local-covers).
    covers: PathBuf,
}

static STATE: LazyLock<RwLock<State>> =
    LazyLock::new(|| RwLock::new(State { index: Vec::new(), file: PathBuf::new(), covers: PathBuf::new() }));

/// Bumped whenever the index changes, so the page can pick up files added on the
/// picker's thread without reading them every frame.
static REVISED: AtomicU64 = AtomicU64::new(0);

/// How many changes the index has had: a number the page hasn't seen means new files.
pub fn revision() -> u64 {
    REVISED.load(Ordering::Relaxed)
}

/// Load the index.
pub fn init(data_dir: &Path) {
    let file = data_dir.join("local.json");
    let index = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut st = STATE.write().unwrap();
    st.index = index;
    st.file = file;
    st.covers = data_dir.join("local-covers");
    // Songs added before the app read covers (an older version) get theirs now: one
    // header read each, off the UI thread, the page picking them up as they land.
    if st.index.iter().any(|e| e.track.thumbs.is_empty() && !e.no_cover) {
        std::thread::Builder::new().name("local-covers".into()).spawn(backfill).ok();
    }
}

/// The covers for songs already in the index whose look hadn't happened or found
/// nothing yet. One entry at a time, so a big add isn't kept waiting on the lock.
fn backfill() {
    let todo: Vec<(String, PathBuf)> = {
        let st = STATE.read().unwrap();
        st.index.iter().filter(|e| e.track.thumbs.is_empty() && !e.no_cover).map(|e| (e.track.id.clone(), e.path.clone())).collect()
    };
    let mut found = false;
    for (id, path) in todo {
        let ext = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
        let cover = read_tags(&path, &ext).2.and_then(|p| {
            let covers = STATE.read().unwrap().covers.clone();
            save_cover(&covers, &p.bytes).map(|name| Thumb { url: format!("{COVER}{name}"), width: p.width, height: p.height })
        });
        let mut st = STATE.write().unwrap();
        // Added again while this one was being read: its own cover stands.
        if let Some(e) = st.index.iter_mut().find(|e| e.track.id == id && e.track.thumbs.is_empty()) {
            match cover {
                Some(thumb) => {
                    e.track.thumbs.push(thumb);
                    found = true;
                }
                None => e.no_cover = true,
            }
        }
    }
    if found {
        REVISED.fetch_add(1, Ordering::Relaxed);
    }
    write_index();
}

/// Save the index whole or not at all: a crash mid-write doesn't lose it. Called after
/// a change, with `STATE` let go, so the file is written without holding anyone up.
fn write_index() {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let (json, file) = {
        let st = STATE.read().unwrap();
        (serde_json::to_vec(&st.index), st.file.clone())
    };
    let Ok(json) = json else { return };
    let tmp = file.with_extension("json.tmp");
    if let Err(e) = std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, &file)) {
        log::warn!("couldn't save the local music index: {e}");
    }
}

/// Whether `id` is one of this computer's songs (anything after the prefix is opaque).
pub fn is_local(id: &str) -> bool {
    id.starts_with(PREFIX)
}

/// The songs as the page lists them, in the order they were added.
pub fn tracks() -> Vec<Track> {
    STATE.read().unwrap().index.iter().map(|e| e.track.clone()).collect()
}

/// One song's file, for Show in folder.
pub fn path(id: &str) -> Option<PathBuf> {
    STATE.read().unwrap().index.iter().find(|e| e.track.id == id).map(|e| e.path.clone())
}

fn entry_genre(entries: &[Entry], id: &str) -> Option<String> {
    entries.iter().find(|e| e.track.id == id).and_then(|e| e.genre.clone())
}

/// One song's genre tag, if present in the local index.
pub fn genre_of(id: &str) -> Option<String> {
    let st = STATE.read().unwrap_or_else(|e| e.into_inner());
    entry_genre(&st.index, id)
}

fn unique_genres(entries: &[Entry]) -> Vec<String> {
    let mut out: Vec<String> = entries
        .iter()
        .filter_map(|e| e.genre.as_deref())
        .filter_map(clean_genre)
        .collect();
    out.sort_by_key(|g| g.to_ascii_lowercase());
    out.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    out
}

/// All distinct genres across the local index, sorted case-insensitively.
pub fn genres() -> Vec<String> {
    let st = STATE.read().unwrap_or_else(|e| e.into_inner());
    unique_genres(&st.index)
}

/// A song's audio, as a complete stream buffer for playback. Nothing is transcoded:
/// the bytes go in as they are on disk, and the decoder reads the format from them.
pub fn open(id: &str) -> Option<Arc<Shared>> {
    let entry = STATE.read().unwrap().index.iter().find(|e| e.track.id == id).cloned()?;
    let size = std::fs::metadata(&entry.path).ok()?.len();
    if size == 0 {
        return None;
    }
    let duration_ms = entry.track.duration.map(|s| s as u64 * 1000).unwrap_or(0);
    let ext = entry.path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    let info = probe_info(&entry.path, &ext, "Local file", size, duration_ms);
    log::info!("local {}: streaming {} ({} bytes)", entry.track.title, entry.path.display(), size);
    Some(Shared::from_file(entry.path, size, duration_ms, None, Format::File { hint: hint(&ext), mime: None }, Some(info)))
}

fn fold_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn quality_rank(path: &Path) -> u8 {
    match path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("flac" | "alac" | "wav" | "aiff") => 3,
        Some("m4a" | "mp4" | "aac" | "opus" | "ogg" | "oga") => 2,
        Some("mp3" | "webm" | "mka" | "mkv") => 1,
        _ => 0,
    }
}

/// Match `target` against `(track, path)` candidates by normalized title, artist,
/// and duration (±4s guard), preferring lossless files over lossy ones (PR #2392).
pub(crate) fn match_local_track(target: &Track, candidates: &[(Track, PathBuf)]) -> Option<String> {
    let raw_artist = target.artist_line();
    let (norm_t, norm_a) = crate::lyrics::normalized_lrclib_query(&target.title, &raw_artist);
    let t_key = fold_key(if norm_t.trim().is_empty() { &target.title } else { &norm_t });
    let a_key = fold_key(if norm_a.trim().is_empty() { &raw_artist } else { &norm_a });
    if t_key.is_empty() || a_key.is_empty() {
        return None;
    }
    let mut best: Option<(u8, String)> = None;
    for (cand, path) in candidates {
        let c_raw_artist = cand.artist_line();
        let (c_t, c_a) = crate::lyrics::normalized_lrclib_query(&cand.title, &c_raw_artist);
        let ct_key = fold_key(if c_t.trim().is_empty() { &cand.title } else { &c_t });
        let ca_key = fold_key(if c_a.trim().is_empty() { &c_raw_artist } else { &c_a });
        if ct_key != t_key || ca_key != a_key {
            continue;
        }
        if let (Some(td), Some(cd)) = (target.duration, cand.duration)
            && td.abs_diff(cd) > 4
        {
            continue;
        }
        let rank = quality_rank(path);
        // Only substitute automatically when the local file is clearly high-quality (lossless/high-tier).
        if rank < 2 {
            continue;
        }
        if best.as_ref().is_none_or(|(br, _)| rank > *br) {
            best = Some((rank, cand.id.clone()));
        }
    }
    best.map(|(_, id)| id)
}

/// Find and open a clearer local file matching `target` when `prefer_local_audio` is on.
pub fn open_matching_clearer(target: &Track) -> Option<Arc<Shared>> {
    if is_local(&target.id) {
        return None;
    }
    let candidates: Vec<(Track, PathBuf)> = {
        let st = STATE.read().unwrap_or_else(|e| e.into_inner());
        st.index
            .iter()
            .filter(|e| e.path.is_file())
            .map(|e| (e.track.clone(), e.path.clone()))
            .collect()
    };
    let id = match_local_track(target, &candidates)?;
    log::info!("prefer local audio: substituting {} for {} ({})", id, target.id, target.title);
    open(&id)
}

/// Probes an audio file's container header to populate `hires::Info` so Now Playing
/// shows whether a local or downloaded track is lossless or lossy.
pub(crate) fn probe_info(path: &std::path::Path, ext: &str, source: &str, size: u64, duration_ms: u64) -> crate::hires::Info {
    use symphonia::core::codecs::{
        CODEC_TYPE_AAC, CODEC_TYPE_ALAC, CODEC_TYPE_FLAC, CODEC_TYPE_MP3, CODEC_TYPE_OPUS,
        CODEC_TYPE_VORBIS,
    };
    let mut codec = String::new();
    let mut sample_rate = None;
    let mut bit_depth = None;
    let mut channels = None;
    let mut probed_duration_ms = 0_u64;

    if let Ok(file) = std::fs::File::open(path) {
        let mss = symphonia::core::io::MediaSourceStream::new(Box::new(file), Default::default());
        let mut h = symphonia::core::probe::Hint::new();
        h.with_extension(ext);
        if let Ok(probed) = symphonia::default::get_probe().format(&h, mss, &Default::default(), &Default::default())
            && let Some(p) = probed.format.tracks().iter().find(|t| t.codec_params.sample_rate.is_some()).map(|t| &t.codec_params)
        {
            sample_rate = p.sample_rate;
            bit_depth = p.bits_per_sample;
            channels = p.channels.map(|c| c.count() as u8);
            if let (Some(frames), Some(base)) = (p.n_frames, p.time_base) {
                let t = base.calc_time(frames);
                probed_duration_ms = t.seconds * 1000 + (t.frac * 1000.0).round() as u64;
            }
            codec = match p.codec {
                CODEC_TYPE_FLAC => "FLAC".to_owned(),
                CODEC_TYPE_ALAC => "ALAC".to_owned(),
                CODEC_TYPE_MP3 => "MP3".to_owned(),
                CODEC_TYPE_AAC => "AAC".to_owned(),
                CODEC_TYPE_OPUS => "Opus".to_owned(),
                CODEC_TYPE_VORBIS => "Vorbis".to_owned(),
                _ if matches!(ext, "wav" | "aiff" | "aif") => ext.to_ascii_uppercase(),
                _ => String::new(),
            };
        }
    }
    if codec.is_empty() {
        codec = match ext {
            "flac" | "alac" | "wav" | "aiff" | "mp3" | "aac" => ext.to_ascii_uppercase(),
            "aif" => "AIFF".to_owned(),
            "m4a" | "m4b" | "mp4" => "AAC".to_owned(),
            "opus" => "Opus".to_owned(),
            "ogg" | "oga" => "Vorbis".to_owned(),
            _ => hint(ext).to_ascii_uppercase(),
        };
    }
    let duration_ms = if duration_ms > 0 { duration_ms } else { probed_duration_ms };
    let is_lossless = matches!(codec.to_ascii_lowercase().as_str(), "flac" | "alac" | "wav" | "aiff");
    let bitrate_kbps = if is_lossless {
        match (sample_rate, bit_depth, channels) {
            (Some(r), Some(b), Some(ch)) if ch > 0 => Some(r * b * ch as u32 / 1000),
            _ => (duration_ms > 0 && size > 0).then(|| (size * 8 / duration_ms) as u32),
        }
    } else {
        (duration_ms > 0 && size > 0).then(|| (size * 8 / duration_ms) as u32)
    };
    let host = path.file_name().and_then(|n| n.to_str()).unwrap_or(source).to_owned();
    crate::hires::Info {
        source: source.to_owned(),
        host,
        codec,
        quality: if is_lossless { "LOSSLESS".to_owned() } else { String::new() },
        bitrate_kbps: bitrate_kbps.filter(|k| *k > 0),
        sample_rate,
        bit_depth,
        channels,
        atmos: false,
        size,
        duration_ms,
    }
}

/// Recursively scan a directory for supported audio files, skipping symbolic links.
pub fn scan_dir_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        log::warn!("local music: cannot read directory {}", dir.display());
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() {
            scan_dir_recursive(&path, out);
        } else if ft.is_file() {
            let ext = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
            if EXTS.contains(&ext.as_str()) {
                out.push(path);
            }
        }
    }
}

/// Recursively scan and add all audio files in `dir` and its subdirectories to local music.
pub fn add_folder_recursive(dir: &Path) -> usize {
    let mut files = Vec::new();
    scan_dir_recursive(dir, &mut files);
    add(files)
}

/// Take files in: each is read for its tags and duration (a header's worth of disk
/// work, so this runs off the UI thread), skipping what isn't audio. Returns the
/// number added; a file already in the list by the same path isn't added twice.
pub fn add(paths: Vec<PathBuf>) -> usize {
    let mut added = 0;
    {
        let mut st = STATE.write().unwrap();
        for path in paths {
            let ext = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
            if !EXTS.contains(&ext.as_str()) || !path.is_file() {
                continue;
            }
            if st.index.iter().any(|e| e.path == path) {
                continue;
            }
            let (mut track, duration, cover, genre) = read_tags_with_genre(&path, &ext);
            track.id = format!("{PREFIX}{:x}", sha1::Sha1::digest(path.to_string_lossy().as_bytes()));
            track.duration = duration;
            let no_cover = match cover.and_then(|p| save_cover(&st.covers, &p.bytes).map(|name| (name, p))) {
                Some((name, p)) => {
                    track.thumbs.push(Thumb { url: format!("{COVER}{name}"), width: p.width, height: p.height });
                    false
                }
                None => true,
            };
            st.index.push(Entry { path, track, no_cover, genre });
            added += 1;
        }
        if added > 0 {
            st.index.sort_by(|a, b| {
                let alb_a = a.track.album.as_ref().map(|l| l.name.as_str()).unwrap_or("");
                let alb_b = b.track.album.as_ref().map(|l| l.name.as_str()).unwrap_or("");
                if !alb_a.is_empty() && alb_a == alb_b {
                    match (a.track.track_nr, b.track.track_nr) {
                        (Some(na), Some(nb)) if na != nb => return na.cmp(&nb),
                        (Some(_), None) => return std::cmp::Ordering::Less,
                        (None, Some(_)) => return std::cmp::Ordering::Greater,
                        _ => {}
                    }
                }
                alb_a.cmp(alb_b).then_with(|| a.track.title.cmp(&b.track.title))
            });
        }
    }
    if added > 0 {
        REVISED.fetch_add(1, Ordering::Relaxed);
        write_index();
    }
    added
}

/// Take a song out of the list. Its file is left alone.
pub fn remove(id: &str) {
    let changed = {
        let mut st = STATE.write().unwrap();
        let before = st.index.len();
        st.index.retain(|e| e.track.id != id);
        before != st.index.len()
    };
    if changed {
        REVISED.fetch_add(1, Ordering::Relaxed);
        write_index();
    }
}

/// A cover picture found for a song: its bytes, and the size its header tells.
struct Picture {
    bytes: Vec<u8>,
    width: u32,
    height: u32,
}

/// Normalize a raw genre tag value: trim whitespace/NULs and strip leading
/// numeric ID3v1 parenthetical wrappers such as `(17)` or `(17)Rock`.
fn clean_genre(raw: &str) -> Option<String> {
    let mut s = raw.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    while let Some(rest) = s.strip_prefix('(') {
        let Some(end) = rest.find(')') else { break };
        let inside = &rest[..end];
        if !inside.is_empty() && inside.bytes().all(|b| b.is_ascii_digit()) {
            s = rest[end + 1..].trim_matches(|c: char| c.is_whitespace() || c == '\0');
        } else {
            break;
        }
    }
    (!s.is_empty()).then(|| s.to_owned())
}

/// One file's song: its tags where they say something, the file's name where they
/// don't, its length in seconds (unknown when the header doesn't tell), and its cover
/// picture — the one in its tags, else the folder's own.
fn read_tags(path: &Path, ext: &str) -> (Track, Option<u32>, Option<Picture>) {
    let (track, duration, picture, _genre) = read_tags_with_genre(path, ext);
    (track, duration, picture)
}

fn read_tags_with_genre(path: &Path, ext: &str) -> (Track, Option<u32>, Option<Picture>, Option<String>) {
    let mut track = Track { id: String::new(), title: String::new(), artists: Vec::new(), album: None, duration: None, thumbs: Vec::new(), track_nr: None, plays: None, music_video: false, video: false, explicit: false };
    let mut duration = None;
    let mut embedded = None;
    let mut genre = None;
    // The tags and the length both sit in the container's header: one open reads both.
    match std::fs::File::open(path) {
        Ok(file) => {
            let mss = symphonia::core::io::MediaSourceStream::new(Box::new(file), Default::default());
            let mut hint = symphonia::core::probe::Hint::new();
            hint.with_extension(ext);
            match symphonia::default::get_probe().format(&hint, mss, &Default::default(), &Default::default()) {
                Ok(mut probed) => {
                    let params = probed.format.tracks().iter().find(|t| t.codec_params.sample_rate.is_some()).map(|t| t.codec_params.clone());
                    // A timebase in ticks makes frames into seconds; without one (or a
                    // length), the header just doesn't say how long the song is.
                    if let Some(p) = params
                        && let (Some(frames), Some(base)) = (p.n_frames, p.time_base)
                    {
                        let t = base.calc_time(frames);
                        duration = Some(t.seconds.min(u32::MAX as u64) as u32);
                    }
                    // The container's own tags, or the ones the probe read ahead of it.
                    let tags = probed.format.metadata().current().map(|m| m.tags().to_vec());
                    let tags = tags.or_else(|| probed.metadata.get().and_then(|m| m.current().map(|r| r.tags().to_vec())));
                    // The pictures in the tags come from the same read: a cover first,
                    // and anything attached in its place when there isn't one.
                    let visuals = probed.format.metadata().current().map(|m| m.visuals().to_vec());
                    let visuals = visuals.or_else(|| probed.metadata.get().and_then(|m| m.current().map(|r| r.visuals().to_vec())));
                    embedded = visuals.as_deref().and_then(|v| {
                        v.iter().find(|i| i.usage == Some(symphonia::core::meta::StandardVisualKey::FrontCover)).or_else(|| v.first()).and_then(|i| picture(&i.data))
                    });
                    if let Some(tags) = tags {
                        let tag = |key: symphonia::core::meta::StandardTagKey| {
                            tags.iter().find_map(|t| match (t.std_key == Some(key), &t.value) {
                                // A WAV's INFO tags can carry their NUL terminator; trim it.
                                (true, symphonia::core::meta::Value::String(v)) => Some(v.trim_matches(|c: char| c.is_whitespace() || c == '\0')).filter(|v| !v.is_empty()).map(str::to_owned),
                                _ => None,
                            })
                        };
                        track.title = tag(symphonia::core::meta::StandardTagKey::TrackTitle).unwrap_or_default();
                        if let Some(artist) = tag(symphonia::core::meta::StandardTagKey::Artist) {
                            track.artists.push(crate::model::Link { id: None, name: artist });
                        }
                        track.album = tag(symphonia::core::meta::StandardTagKey::Album).map(|name| crate::model::Link { id: None, name });
                        let track_num = tags.iter().find_map(|t| {
                            if t.std_key == Some(symphonia::core::meta::StandardTagKey::TrackNumber) {
                                match &t.value {
                                    symphonia::core::meta::Value::String(s) => s.split('/').next().and_then(|v| v.trim().parse::<u16>().ok()),
                                    symphonia::core::meta::Value::UnsignedInt(u) => Some(*u as u16),
                                    symphonia::core::meta::Value::SignedInt(i) if *i > 0 => Some(*i as u16),
                                    _ => None,
                                }
                            } else {
                                None
                            }
                        });
                        track.track_nr = track_num;
                        genre = tag(symphonia::core::meta::StandardTagKey::Genre)
                            .or_else(|| {
                                tags.iter().find_map(|t| {
                                    let k = t.key.to_ascii_lowercase();
                                    if matches!(k.as_str(), "genre" | "tcon" | "©gen" | "gnre")
                                        && let symphonia::core::meta::Value::String(v) = &t.value
                                    {
                                        Some(v.clone())
                                    } else {
                                        None
                                    }
                                })
                            })
                            .and_then(|g| clean_genre(&g));
                    }
                }
                Err(e) => {
                    log::debug!("local {}: symphonia probe skipped/failed ({e}), trying ID3v2 fallback", path.display());
                    if let Some((title, artist, album, nr, g, pic)) = read_id3v2(path) {
                        if let Some(t) = title { track.title = t; }
                        if let Some(a) = artist { track.artists.push(crate::model::Link { id: None, name: a }); }
                        if let Some(al) = album { track.album = Some(crate::model::Link { id: None, name: al }); }
                        if track.track_nr.is_none() { track.track_nr = nr; }
                        if genre.is_none() { genre = g; }
                        if embedded.is_none() { embedded = pic; }
                    }
                }
            }
        }
        Err(e) => log::warn!("local {}: couldn't open: {e}", path.display()),
    }
    // A tagless file still has its name: "Artist - Title" splits, the rest is the title.
    if track.title.is_empty() {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default().trim();
        match stem.split_once(" - ") {
            Some((artist, title)) if !title.trim().is_empty() => {
                track.artists.push(crate::model::Link { id: None, name: artist.trim().to_owned() });
                track.title = title.trim().to_owned();
            }
            _ => track.title = stem.to_owned(),
        }
    }
    if track.title.is_empty() {
        track.title = path.file_name().and_then(|s| s.to_str()).unwrap_or("Local file").to_owned();
    }
    // Nothing in the tags: the folder's own picture stands in, the way music is
    // usually filed — one cover beside the songs it belongs to.
    let picture = embedded.or_else(|| sibling_picture(path));
    (track, duration, picture, genre)
}

/// The names a folder's cover goes by, best known first.
const FOLDER_COVERS: [&str; 6] = ["cover.jpg", "cover.jpeg", "cover.png", "folder.jpg", "folder.png", "front.jpg"];

fn sibling_picture(song: &Path) -> Option<Picture> {
    let dir = song.parent()?;
    FOLDER_COVERS.iter().find_map(|name| std::fs::read(dir.join(name)).ok().and_then(|b| picture(&b)))
}

/// Which of the image formats this app carries the bytes are ("jpg", "png", "webp"),
/// or `None` for anything else.
fn image_kind(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some("png")
    } else if bytes.len() > 12 && bytes[..4] == *b"RIFF" && bytes[8..12] == *b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// A picture this app can show, with the size its header tells. Anything the image
/// decoders don't carry isn't a cover it can use.
fn picture(bytes: &[u8]) -> Option<Picture> {
    image_kind(bytes)?;
    let (width, height) = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?.into_dimensions().ok()?;
    Some(Picture { bytes: bytes.to_vec(), width, height })
}

/// Write the picture under a digest of its bytes, so one image shared by an album's
/// files is stored once. The name is what a [`COVER`] URI carries.
pub fn save_cover(covers: &Path, bytes: &[u8]) -> Option<String> {
    let name = format!("{:x}.{}", sha1::Sha1::digest(bytes), image_kind(bytes)?);
    let file = covers.join(&name);
    if !file.is_file() && std::fs::create_dir_all(covers).and_then(|_| std::fs::write(&file, bytes)).is_err() {
        log::warn!("couldn't save a local cover to {}", file.display());
        return None;
    }
    Some(name)
}

/// The file a cover name names, inside `covers`. Names come from [`save_cover`] (a
/// digest); one that isn't a plain file name is refused, so a hand-edited index can't
/// point anywhere outside that directory.
pub fn cover_in(covers: &Path, name: &str) -> Option<PathBuf> {
    let plain = (1..=64).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    plain.then(|| covers.join(name))
}

/// A local song's cover file, for the places that read a file rather than load a
/// texture: the media controls and the OS notification.
pub fn cover_file(id: &str) -> Option<PathBuf> {
    let st = STATE.read().unwrap();
    let name = st.index.iter().find(|e| e.track.id == id)?.track.thumbs.iter().find_map(|t| t.url.strip_prefix(COVER))?;
    cover_in(&st.covers, name)
}

/// The extension as rodio's hint wants it (a file name's worth of format names).
pub fn hint(ext: &str) -> &'static str {
    match ext {
        "m4a" | "m4b" | "mp4" => "m4a",
        "oga" => "ogg",
        "mka" | "mkv" => "webm",
        other => EXTS.iter().find(|e| **e == other).copied().unwrap_or("mp3"),
    }
}

#[allow(clippy::type_complexity)]
fn read_id3v2(path: &Path) -> Option<(Option<String>, Option<String>, Option<String>, Option<u16>, Option<String>, Option<Picture>)> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut hdr = [0u8; 10];
    f.read_exact(&mut hdr).ok()?;
    if &hdr[0..3] != b"ID3" {
        return None;
    }
    let ver = hdr[3];
    if ver != 3 && ver != 4 {
        return None;
    }
    let tag_len = (((hdr[6] & 0x7F) as usize) << 21)
        | (((hdr[7] & 0x7F) as usize) << 14)
        | (((hdr[8] & 0x7F) as usize) << 7)
        | ((hdr[9] & 0x7F) as usize);
    let cap = tag_len.min(16 * 1024 * 1024);
    let mut buf = vec![0u8; cap];
    f.read_exact(&mut buf).ok()?;

    let mut pos = 0usize;
    if (hdr[5] & 0x40) != 0 && buf.len() >= 4 {
        let ext_len = if ver == 4 {
            syncsafe(&buf[0..4])
        } else {
            u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize + 4
        };
        pos = pos.saturating_add(ext_len).min(buf.len());
    }

    let (mut title, mut artist, mut album, mut track_nr, mut genre, mut pic) = (None, None, None, None, None, None);
    while pos + 10 <= buf.len() {
        let id = &buf[pos..pos + 4];
        if id == [0, 0, 0, 0] {
            break;
        }
        let size = if ver == 4 {
            syncsafe(&buf[pos + 4..pos + 8])
        } else {
            u32::from_be_bytes([buf[pos + 4], buf[pos + 5], buf[pos + 6], buf[pos + 7]]) as usize
        };
        pos += 10;
        if size == 0 || pos + size > buf.len() {
            break;
        }
        let frame = &buf[pos..pos + size];
        pos += size;
        match id {
            b"TIT2" if title.is_none() => title = decode_id3_text(frame),
            b"TPE1" if artist.is_none() => artist = decode_id3_text(frame),
            b"TALB" if album.is_none() => album = decode_id3_text(frame),
            b"TRCK" if track_nr.is_none() => {
                track_nr = decode_id3_text(frame).and_then(|s| s.split('/').next()?.trim().parse::<u16>().ok());
            }
            b"TCON" if genre.is_none() => {
                genre = decode_id3_text(frame).and_then(|s| clean_genre(&s));
            }
            b"APIC" if pic.is_none() => pic = decode_id3_apic(frame),
            _ => {}
        }
    }
    Some((title, artist, album, track_nr, genre, pic))
}

fn syncsafe(b: &[u8]) -> usize {
    (((b[0] & 0x7F) as usize) << 21)
        | (((b[1] & 0x7F) as usize) << 14)
        | (((b[2] & 0x7F) as usize) << 7)
        | ((b[3] & 0x7F) as usize)
}

fn decode_id3_text(frame: &[u8]) -> Option<String> {
    let (&enc, rest) = frame.split_first()?;
    let s = match enc {
        0 => rest.iter().take_while(|&&b| b != 0).map(|&b| b as char).collect::<String>(),
        1 | 2 => {
            let (le, body) = if rest.starts_with(&[0xFF, 0xFE]) {
                (true, &rest[2..])
            } else if rest.starts_with(&[0xFE, 0xFF]) {
                (false, &rest[2..])
            } else {
                (enc == 2, rest)
            };
            let u16s: Vec<u16> = body
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| if le { u16::from_le_bytes(*c) } else { u16::from_be_bytes(*c) })
                .take_while(|&u| u != 0)
                .collect();
            String::from_utf16_lossy(&u16s)
        }
        3 => String::from_utf8_lossy(rest).trim_end_matches('\0').to_owned(),
        _ => return None,
    };
    let trimmed = s.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn decode_id3_apic(frame: &[u8]) -> Option<Picture> {
    let (&enc, rest) = frame.split_first()?;
    let mime_end = rest.iter().position(|&b| b == 0)?;
    let after_mime = rest.get(mime_end + 1..)?;
    let (&_pic_type, desc) = after_mime.split_first()?;
    let img_start = match enc {
        0 | 3 => desc.iter().position(|&b| b == 0).map(|p| p + 1)?,
        1 | 2 => {
            let mut i = 0;
            while i + 1 < desc.len() {
                if desc[i] == 0 && desc[i + 1] == 0 {
                    break;
                }
                i += 2;
            }
            if i + 1 >= desc.len() { return None; }
            i + 2
        }
        _ => return None,
    };
    picture(desc.get(img_start..)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_ids_are_marked() {
        assert!(is_local("local:1234"));
        assert!(!is_local("dQw4w9WgXcQ"));
    }

    #[test]
    fn hints_match_the_extensions_taken() {
        for ext in EXTS {
            assert!(EXTS.contains(&hint(ext)), "{ext} has a hint");
        }
        assert_eq!(hint("m4b"), "m4a");
        assert_eq!(hint("oga"), "ogg");
    }

    #[test]
    fn cover_names_stay_inside_the_covers_dir() {
        let covers = Path::new("/data/local-covers");
        assert_eq!(cover_in(covers, "e5321c.jpg"), Some(covers.join("e5321c.jpg")));
        assert_eq!(cover_in(covers, ""), None);
        assert_eq!(cover_in(covers, "../local.json"), None);
        assert_eq!(cover_in(covers, "sub/dir.jpg"), None);
        assert_eq!(cover_in(covers, &"x".repeat(65)), None);
    }

    #[test]
    fn pictures_are_sniffed_and_sized_by_their_header() {
        let mut png = Vec::new();
        image::RgbImage::from_pixel(3, 2, image::Rgb([12, 34, 56])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let p = picture(&png).expect("a PNG decodes");
        assert_eq!((p.width, p.height), (3, 2));
        assert_eq!(image_kind(&png), Some("png"));
        assert!(picture(b"neither jpg nor png nor webp").is_none());
    }

    /// A tiny MP3: one MPEG-1 Layer III frame of nothing, with an ID3v2.3 tag in front
    /// carrying a front-cover picture when there is one. Enough for the header read
    /// that `add` does; nothing plays it.
    fn mp3(cover: Option<&[u8]>) -> Vec<u8> {
        let mut tag = b"ID3".to_vec();
        tag.extend_from_slice(&[3, 0, 0]);
        let mut frames = Vec::new();
        if let Some(png) = cover {
            let mut apic = vec![0x00];
            apic.extend_from_slice(b"image/png\0");
            apic.push(0x03);
            apic.push(0x00);
            apic.extend_from_slice(png);
            frames.extend_from_slice(b"APIC");
            frames.extend_from_slice(&(apic.len() as u32).to_be_bytes());
            frames.extend_from_slice(&[0, 0]);
            frames.extend_from_slice(&apic);
        }
        let len = frames.len();
        // The tag's size is syncsafe: seven bits a byte, most significant first.
        tag.extend_from_slice(&[(len >> 21) as u8 & 0x7f, (len >> 14) as u8 & 0x7f, (len >> 7) as u8 & 0x7f, len as u8 & 0x7f]);
        tag.extend_from_slice(&frames);
        // 128 kbps at 44100 Hz makes a 417-byte frame.
        tag.extend_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        tag.extend(std::iter::repeat_n(0, 413));
        tag
    }

    #[test]
    fn an_added_song_carries_its_cover() {
        let mut png = Vec::new();
        image::RgbImage::from_pixel(5, 4, image::Rgb([200, 40, 90])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let dir = std::env::temp_dir().join("bitchord-local-covers");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("song.mp3"), mp3(Some(&png))).unwrap();
        // The folder's own picture, for the song whose tags carry none.
        let mut jpg = Vec::new();
        image::RgbImage::from_pixel(6, 6, image::Rgb([90, 200, 40])).write_to(&mut std::io::Cursor::new(&mut jpg), image::ImageFormat::Jpeg).unwrap();
        std::fs::write(dir.join("cover.jpg"), &jpg).unwrap();
        std::fs::write(dir.join("plain.mp3"), mp3(None)).unwrap();
        init(&dir);
        assert_eq!(add(vec![dir.join("song.mp3"), dir.join("plain.mp3")]), 2);
        let added = tracks();
        let embedded = added.iter().find(|t| t.title == "song").expect("the titled one");
        assert_eq!(embedded.thumbs.len(), 1);
        assert_eq!((embedded.thumbs[0].width, embedded.thumbs[0].height), (5, 4));
        assert_eq!(std::fs::read(cover_file(&embedded.id).unwrap()).unwrap(), png, "the picture from the tags");
        let sibling = added.iter().find(|t| t.title == "plain").expect("the untitled one");
        assert_eq!(std::fs::read(cover_file(&sibling.id).unwrap()).unwrap(), jpg, "the folder's own picture");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn probe_info_marks_lossless_and_lossy_local_files() {
        let dir = std::env::temp_dir().join("bitchord-local-probe-info");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Minimal 16-bit, 44.1 kHz, stereo PCM WAV header + 4 bytes of silence.
        let mut wav = Vec::with_capacity(48);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&40u32.to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&2u16.to_le_bytes()); // stereo
        wav.extend_from_slice(&44_100u32.to_le_bytes());
        wav.extend_from_slice(&(44_100u32 * 4).to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&4u32.to_le_bytes());
        wav.extend_from_slice(&[0u8; 4]);
        let wav_path = dir.join("track.wav");
        std::fs::write(&wav_path, &wav).unwrap();

        let wav_info = probe_info(&wav_path, "wav", "Local file", wav.len() as u64, 1000);
        assert!(wav_info.lossless());
        assert_eq!(wav_info.badge(), "Lossless");
        assert_eq!(wav_info.codec, "WAV");
        assert_eq!(wav_info.sample_rate, Some(44_100));
        assert_eq!(wav_info.bit_depth, Some(16));
        assert_eq!(wav_info.channels, Some(2));

        let mp3_bytes = mp3(None);
        let mp3_path = dir.join("track.mp3");
        std::fs::write(&mp3_path, &mp3_bytes).unwrap();
        let mp3_info = probe_info(&mp3_path, "mp3", "Local file", mp3_bytes.len() as u64, 1000);
        assert!(!mp3_info.lossless());
        assert_eq!(mp3_info.codec, "MP3");
        assert_eq!(mp3_info.badge(), "High");

        let flac_fallback = probe_info(&dir.join("missing.flac"), "flac", "Local file", 10_000_000, 180_000);
        assert!(flac_fallback.lossless());
        assert_eq!(flac_fallback.badge(), "Lossless");

        let mut png = Vec::new();
        image::RgbImage::from_pixel(2, 2, image::Rgb([1, 2, 3])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let covered_mp3 = dir.join("covered.mp3");
        std::fs::write(&covered_mp3, mp3(Some(&png))).unwrap();
        let (_, _, pic) = read_tags(&covered_mp3, "mp3");
        assert!(pic.is_some(), "ID3v2 fallback reads embedded cover from MP3");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn genre_cleaning_lookup_dedup_and_serde_compat() {
        assert_eq!(clean_genre("(17)Rock"), Some("Rock".to_owned()));
        assert_eq!(clean_genre("(17)(32) Jazz "), Some("Jazz".to_owned()));
        assert_eq!(clean_genre("(17)"), None);
        assert_eq!(clean_genre("   \0 "), None);

        let make = |id: &str, genre: Option<&str>| Entry {
            path: PathBuf::from(format!("{id}.flac")),
            track: Track {
                id: id.to_owned(),
                title: id.to_owned(),
                artists: Vec::new(),
                album: None,
                duration: None,
                thumbs: Vec::new(),
                track_nr: None,
                plays: None,
                music_video: false,
                video: false,
                explicit: false,
            },
            no_cover: true,
            genre: genre.map(str::to_owned),
        };
        let entries = vec![
            make("local:1", Some("Rock")),
            make("local:2", Some("rock")),
            make("local:3", Some("(13)Pop")),
            make("local:4", None),
        ];
        assert_eq!(entry_genre(&entries, "local:1"), Some("Rock".to_owned()));
        assert_eq!(entry_genre(&entries, "local:4"), None);
        assert_eq!(entry_genre(&entries, "local:missing"), None);
        assert_eq!(unique_genres(&entries), vec!["Pop".to_owned(), "Rock".to_owned()]);

        let json_no_genre = serde_json::to_string(&entries[3]).unwrap();
        assert!(!json_no_genre.contains("\"genre\""));
        let decoded: Entry = serde_json::from_str(&json_no_genre).unwrap();
        assert_eq!(decoded.genre, None);
    }
}
