//! M3U and M3U8 playlist export and import with standard UTF-8 metadata.

use std::path::Path;
use anyhow::Context;
use sha1::Digest;

use crate::model::Track;

#[derive(Clone, Debug)]
pub struct M3uEntry {
    pub title: String,
    pub artist: String,
    pub duration: Option<u32>,
    pub uri: String,
}

#[derive(Clone, Debug)]
pub struct M3uPlaylist {
    pub name: String,
    pub entries: Vec<M3uEntry>,
}

/// Export a track list to an Extended M3U8 playlist file.
pub fn export<P: AsRef<Path>>(path: P, name: &str, tracks: &[Track]) -> anyhow::Result<()> {
    let mut out = String::from("#EXTM3U\n");
    if !name.trim().is_empty() {
        out.push_str(&format!("#PLAYLIST:{}\n", name.trim()));
    }
    for t in tracks {
        let sec = t.duration.unwrap_or(0);
        let artist = t.artist_line();
        let artist = if artist.is_empty() { "Unknown Artist" } else { &artist };
        out.push_str(&format!("#EXTINF:{sec},{artist} - {}\n", t.title));
        if crate::local::is_local(&t.id) {
            if let Some(p) = crate::local::path(&t.id) {
                out.push_str(&format!("{}\n", p.display()));
            } else {
                out.push_str(&format!("{}\n", t.id));
            }
            continue;
        }
        if t.id.starts_with("http://") || t.id.starts_with("https://") {
            out.push_str(&format!("{}\n", t.id));
            continue;
        }
        out.push_str(&format!("https://music.youtube.com/watch?v={}\n", t.id));
    }
    std::fs::write(path.as_ref(), out.as_bytes()).with_context(|| format!("couldn't write M3U8 to {}", path.as_ref().display()))?;
    Ok(())
}

/// Parse an M3U / M3U8 playlist file.
pub fn parse<P: AsRef<Path>>(path: P) -> anyhow::Result<M3uPlaylist> {
    let content = std::fs::read_to_string(path.as_ref()).with_context(|| format!("couldn't read {}", path.as_ref().display()))?;
    let default_name = path.as_ref().file_stem().and_then(|s| s.to_str()).unwrap_or("Imported Playlist").to_owned();
    let mut name = default_name;
    let mut entries = Vec::new();

    let mut pending_duration = None;
    let mut pending_artist = None;
    let mut pending_title = None;

    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(pname) = line.strip_prefix("#PLAYLIST:") {
            if !pname.trim().is_empty() {
                name = pname.trim().to_owned();
            }
            continue;
        }
        if let Some(info) = line.strip_prefix("#EXTINF:") {
            if let Some((sec_str, meta)) = info.split_once(',') {
                pending_duration = sec_str.trim().parse::<i64>().ok().filter(|s| *s > 0).map(|s| s as u32);
                let meta = meta.trim();
                if let Some((art, tit)) = meta.split_once(" - ") {
                    pending_artist = Some(art.trim().to_owned());
                    pending_title = Some(tit.trim().to_owned());
                } else {
                    pending_title = Some(meta.to_owned());
                }
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }

        let parent = path.as_ref().parent();
        let uri = if line.starts_with("http://") || line.starts_with("https://") || line.starts_with("local:") {
            line.to_owned()
        } else if let Some(p) = parent {
            let resolved = p.join(line);
            if resolved.exists() {
                resolved.to_string_lossy().into_owned()
            } else {
                line.to_owned()
            }
        } else {
            line.to_owned()
        };
        let (art, tit) = match (pending_artist.take(), pending_title.take()) {
            (Some(a), Some(t)) => (a, t),
            (None, Some(t)) => ("Unknown Artist".to_owned(), t),
            _ => {
                let stem = Path::new(&uri).file_stem().and_then(|s| s.to_str()).unwrap_or("Unknown Track");
                if let Some((a, t)) = stem.split_once(" - ") {
                    (a.trim().to_owned(), t.trim().to_owned())
                } else {
                    ("Unknown Artist".to_owned(), stem.to_owned())
                }
            }
        };

        entries.push(M3uEntry {
            title: tit,
            artist: art,
            duration: pending_duration.take(),
            uri,
        });
    }

    Ok(M3uPlaylist { name, entries })
}

/// Split a single RFC-4180 CSV line, handling quoted fields and escaped `""`.
fn parse_csv_row(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
        } else if c == '"' {
            in_quotes = true;
        } else if c == ',' {
            fields.push(cur.trim().to_owned());
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    fields.push(cur.trim().to_owned());
    fields
}

/// Parse a CSV playlist export (e.g. Spotify / Exportify / Apple Music CSV).
/// Supports standard header names: `Track Name`/`Title`/`Name`, `Artist Name(s)`/`Artist`/`Artists`,
/// `Duration (ms)`/`Duration`, and optional `Track URI`/`URL`/`ID`.
pub fn parse_csv(content: &str, default_name: &str) -> M3uPlaylist {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut lines = content.lines().filter(|l| !l.trim().is_empty());
    let Some(header_line) = lines.next() else {
        return M3uPlaylist { name: default_name.to_owned(), entries: Vec::new() };
    };
    let headers: Vec<String> = parse_csv_row(header_line).into_iter().map(|h| h.to_ascii_lowercase()).collect();
    let find = |names: &[&str]| headers.iter().position(|h| names.iter().any(|n| h == n || h.contains(n)));
    let title_col = find(&["track name", "title", "song", "name"]).unwrap_or(0);
    let artist_col = find(&["artist name", "artists", "artist"]);
    let dur_ms_col = find(&["duration (ms)", "duration_ms", "length (ms)"]);
    let dur_col = find(&["duration", "length"]);
    let uri_col = find(&["track uri", "url", "uri", "video id", "youtube"]);

    let mut entries = Vec::new();
    for line in lines {
        let cols = parse_csv_row(line);
        let Some(title) = cols.get(title_col).map(|s| s.trim()).filter(|s| !s.is_empty()) else {
            continue;
        };
        let artist = artist_col
            .and_then(|i| cols.get(i))
            .map(|s| s.trim().replace(';', ", "))
            .unwrap_or_default();
        let duration = dur_ms_col
            .and_then(|i| cols.get(i))
            .and_then(|s| s.parse::<u64>().ok())
            .map(|ms| (ms / 1000) as u32)
            .or_else(|| dur_col.and_then(|i| cols.get(i)).and_then(|s| s.parse::<u32>().ok()));
        let uri = uri_col
            .and_then(|i| cols.get(i))
            .map(|s| s.trim().to_owned())
            .unwrap_or_default();
        entries.push(M3uEntry {
            title: title.to_owned(),
            artist,
            duration,
            uri,
        });
    }
    M3uPlaylist { name: default_name.to_owned(), entries }
}

/// Convert an M3U entry into a BitChord `Track`.
pub fn entry_to_track(entry: &M3uEntry) -> Track {
    let id = if let Ok(parsed) = url::Url::parse(&entry.uri)
        && parsed
            .host_str()
            .is_some_and(|h| h == "youtube.com" || h.ends_with(".youtube.com"))
        && let Some((_, v)) = parsed.query_pairs().find(|(k, _)| k == "v")
        && !v.is_empty()
    {
        v.into_owned()
    } else if let Some(last) = entry.uri.strip_prefix("https://youtu.be/") {
        last.split('?').next().unwrap_or(last).to_owned()
    } else if entry.uri.starts_with("local:") {
        entry.uri.clone()
    } else if Path::new(&entry.uri).exists() {
        format!("local:{:x}", sha1::Sha1::digest(entry.uri.as_bytes()))
    } else {
        entry.uri.clone()
    };

    Track {
        id,
        title: entry.title.clone(),
        artists: vec![crate::model::Link { name: entry.artist.clone(), id: None }],
        album: None,
        duration: entry.duration,
        thumbs: Vec::new(),
        track_nr: None,
        plays: None,
        music_video: false,
        video: false,
        explicit: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_export_roundtrip() {
        let sample = "#EXTM3U\n#PLAYLIST:Favorites\n#EXTINF:180,Reze - Bomb Girl\nhttps://music.youtube.com/watch?v=abc123xyz\n";
        let dir = std::env::temp_dir();
        let file = dir.join("test_playlist.m3u8");
        std::fs::write(&file, sample).unwrap();

        let parsed = parse(&file).unwrap();
        assert_eq!(parsed.name, "Favorites");
        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].title, "Bomb Girl");
        assert_eq!(parsed.entries[0].artist, "Reze");
        assert_eq!(parsed.entries[0].duration, Some(180));

        let trk = entry_to_track(&parsed.entries[0]);
        assert_eq!(trk.id, "abc123xyz");
        assert_eq!(trk.title, "Bomb Girl");

        let out_file = dir.join("test_export.m3u8");
        export(&out_file, &parsed.name, &[trk]).unwrap();
        let re_parsed = parse(&out_file).unwrap();
        assert_eq!(re_parsed.name, "Favorites");
        assert_eq!(re_parsed.entries.len(), 1);
        assert_eq!(re_parsed.entries[0].title, "Bomb Girl");

        std::fs::remove_file(file).ok();
        std::fs::remove_file(out_file).ok();
    }

    #[test]
    fn parse_csv_handles_quoted_fields_and_headers() {
        let csv = "\u{feff}Track Name,Artist Name(s),Album Name,Duration (ms)\n\"Hello, World\",\"Artist A;Artist B\",\"My Album\",215000\nSong Two,Solo Artist,Album 2,180000\n";
        let pl = parse_csv(csv, "Imported");
        assert_eq!(pl.name, "Imported");
        assert_eq!(pl.entries.len(), 2);
        assert_eq!(pl.entries[0].title, "Hello, World");
        assert_eq!(pl.entries[0].artist, "Artist A, Artist B");
        assert_eq!(pl.entries[0].duration, Some(215));
        assert_eq!(pl.entries[1].title, "Song Two");
        assert_eq!(pl.entries[1].artist, "Solo Artist");
    }

    #[test]
    fn entry_to_track_parses_v_query_param_strictly() {
        let false_match = M3uEntry {
            title: "Other".to_owned(),
            artist: "Artist".to_owned(),
            duration: None,
            uri: "https://music.youtube.com/watch?prev=1".to_owned(),
        };
        assert_eq!(entry_to_track(&false_match).id, "https://music.youtube.com/watch?prev=1");

        let exact_match = M3uEntry {
            title: "Never Gonna Give You Up".to_owned(),
            artist: "Rick Astley".to_owned(),
            duration: Some(213),
            uri: "https://www.youtube.com/watch?prev=1&v=dQw4w9WgXcQ".to_owned(),
        };
        assert_eq!(entry_to_track(&exact_match).id, "dQw4w9WgXcQ");
    }

    #[test]
    fn export_handles_mixed_local_and_youtube_tracks() {
        let mk = |id: &str, title: &str| Track {
            id: id.to_owned(),
            title: title.to_owned(),
            artists: vec![crate::model::Link { name: "Artist".to_owned(), id: None }],
            album: None,
            duration: Some(120),
            thumbs: Vec::new(),
            track_nr: None,
            plays: None,
            music_video: false,
            video: false,
            explicit: false,
        };
        let tracks = vec![
            mk("dQw4w9WgXcQ", "YT Track"),
            mk("local:deadbeef", "Unindexed Local"),
            mk("https://example.com/stream.mp3", "Direct URL"),
        ];
        let out_file = std::env::temp_dir().join("test_mixed_export.m3u8");
        export(&out_file, "Mixed", &tracks).unwrap();
        let written = std::fs::read_to_string(&out_file).unwrap();
        assert!(written.contains("https://music.youtube.com/watch?v=dQw4w9WgXcQ\n"));
        assert!(written.contains("local:deadbeef\n"));
        assert!(!written.contains("watch?v=local:deadbeef"));
        assert!(written.contains("https://example.com/stream.mp3\n"));
        let reparsed = parse(&out_file).unwrap();
        assert_eq!(reparsed.entries.len(), 3);
        assert_eq!(entry_to_track(&reparsed.entries[0]).id, "dQw4w9WgXcQ");
        assert_eq!(entry_to_track(&reparsed.entries[1]).id, "local:deadbeef");
        assert_eq!(entry_to_track(&reparsed.entries[2]).id, "https://example.com/stream.mp3");
        std::fs::remove_file(out_file).ok();
    }
}
