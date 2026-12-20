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
        if crate::local::is_local(&t.id)
            && let Some(p) = crate::local::path(&t.id) {
                out.push_str(&format!("{}\n", p.display()));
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
}
