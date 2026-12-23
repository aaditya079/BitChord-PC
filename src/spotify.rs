//! Spotify URL / link resolution without API keys.
//!
//! Parses Spotify track, album, and playlist links and resolves them
//! via public oEmbed and embed metadata for seamless in-app import and playback.
//!
//! Note on `sonorahq/sonora-core` `84bbfa3` + `183563a` (Spotify sign-in renewal after
//! sleep/401 and `finish_renewals`): not applicable here. BitChord has no Spotify OAuth
//! session, bearer token, `dealer`, or `access_point`—only stateless public link transfer
//! through `/embed` and `/oembed`.

use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpotifyKind {
    Track,
    Playlist,
    Album,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpotifyLink {
    pub kind: SpotifyKind,
    pub id: String,
    pub clean_url: String,
}

#[derive(Clone, Debug)]
pub enum ResolvedSpotify {
    Track { title: String, artist: String },
    Collection { title: String, #[allow(dead_code)] kind: SpotifyKind, #[allow(dead_code)] tracks: Vec<(String, String)> },
}

fn is_valid_spotify_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric())
}

/// Detects and parses a Spotify URL or URI if valid.
pub fn parse_spotify_link(input: &str) -> Option<SpotifyLink> {
    let s = input.trim();
    if let Some(rest) = s.strip_prefix("spotify:") {
        let (kind_str, id) = rest.split_once(':')?;
        let id = id.split('?').next().unwrap_or(id).trim().to_owned();
        if !is_valid_spotify_id(&id) {
            return None;
        }
        let kind = match kind_str {
            "track" => SpotifyKind::Track,
            "playlist" => SpotifyKind::Playlist,
            "album" => SpotifyKind::Album,
            _ => return None,
        };
        let clean_url = format!("https://open.spotify.com/{kind_str}/{id}");
        return Some(SpotifyLink { kind, id, clean_url });
    }

    let url = url::Url::parse(s).ok()?;
    if url.scheme() != "https" || url.host_str() != Some("open.spotify.com") {
        return None;
    }
    let mut segments = url.path_segments()?.filter(|seg| !seg.is_empty());
    let mut kind_str = segments.next()?;
    if kind_str.starts_with("intl-") {
        kind_str = segments.next()?;
    }
    let id = segments.next()?.trim().to_owned();
    if !is_valid_spotify_id(&id) {
        return None;
    }
    let kind = match kind_str {
        "track" => SpotifyKind::Track,
        "playlist" => SpotifyKind::Playlist,
        "album" => SpotifyKind::Album,
        _ => return None,
    };
    let clean_url = format!("https://open.spotify.com/{kind_str}/{id}");
    Some(SpotifyLink { kind, id, clean_url })
}

/// Resolves a Spotify link to title, artists, and track list.
pub async fn resolve(http: &reqwest::Client, link: &SpotifyLink) -> anyhow::Result<ResolvedSpotify> {
    let embed_url = match link.kind {
        SpotifyKind::Track => format!("https://open.spotify.com/embed/track/{}", link.id),
        SpotifyKind::Playlist => format!("https://open.spotify.com/embed/playlist/{}", link.id),
        SpotifyKind::Album => format!("https://open.spotify.com/embed/album/{}", link.id),
    };

    let resp = http
        .get(&embed_url)
        .header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36")
        .send()
        .await?
        .text()
        .await?;

    // Try parsing Next.js __NEXT_DATA__
    if let Some(start) = resp.find("<script id=\"__NEXT_DATA__\" type=\"application/json\">") {
        let json_start = start + "<script id=\"__NEXT_DATA__\" type=\"application/json\">".len();
        if let Some(json_end) = resp[json_start..].find("</script>") {
            let json_str = &resp[json_start..json_start + json_end];
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(json_str)
                && let Some(entity) = val.pointer("/props/pageProps/state/data/entity") {
                    match link.kind {
                        SpotifyKind::Track => {
                            let title = entity["name"].as_str().or_else(|| entity["title"].as_str()).unwrap_or("Unknown Track").to_owned();
                            let mut artists = Vec::new();
                            if let Some(arr) = entity["artists"].as_array() {
                                for a in arr {
                                    if let Some(name) = a["name"].as_str() {
                                        artists.push(name);
                                    }
                                }
                            }
                            let artist = if artists.is_empty() {
                                entity["subtitle"].as_str().unwrap_or("Unknown Artist").to_owned()
                            } else {
                                artists.join(", ")
                            };
                            return Ok(ResolvedSpotify::Track { title, artist });
                        }
                        SpotifyKind::Playlist | SpotifyKind::Album => {
                            let title = entity["name"].as_str().or_else(|| entity["title"].as_str()).unwrap_or("Spotify Collection").to_owned();
                            let mut tracks = Vec::new();
                            if let Some(list) = entity["trackList"].as_array() {
                                for item in list {
                                    let t_title = item["title"].as_str().or_else(|| item["name"].as_str()).unwrap_or("").trim();
                                    let t_artist = item["subtitle"].as_str().unwrap_or("").trim();
                                    if !t_title.is_empty() {
                                        tracks.push((t_title.to_owned(), t_artist.to_owned()));
                                    }
                                }
                            }
                            return Ok(ResolvedSpotify::Collection { title, kind: link.kind, tracks });
                        }
                    }
                }
        }
    }

    // Fallback: oEmbed API
    #[derive(Deserialize)]
    struct OEmbed {
        title: Option<String>,
    }
    let oembed_url = format!("https://open.spotify.com/oembed?url={}", link.clean_url);
    if let Ok(oe) = http.get(&oembed_url).send().await
        && let Ok(data) = oe.json::<OEmbed>().await
            && let Some(title) = data.title {
                match link.kind {
                    SpotifyKind::Track => {
                        let (t, a) = title.split_once(" - ").unwrap_or((&title, ""));
                        return Ok(ResolvedSpotify::Track {
                            title: t.trim().to_owned(),
                            artist: a.trim().to_owned(),
                        });
                    }
                    _ => {
                        return Ok(ResolvedSpotify::Collection {
                            title,
                            kind: link.kind,
                            tracks: Vec::new(),
                        });
                    }
                }
            }

    anyhow::bail!("Could not resolve Spotify link")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_spotify_urls() {
        let track = parse_spotify_link("https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT?si=abc123").unwrap();
        assert_eq!(track.kind, SpotifyKind::Track);
        assert_eq!(track.id, "4cOdK2wGLETKBW3PvgPWqT");
        assert_eq!(track.clean_url, "https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT");

        let pl = parse_spotify_link("spotify:playlist:37i9dQZF1DXcBWIGoYBM5M").unwrap();
        assert_eq!(pl.kind, SpotifyKind::Playlist);
        assert_eq!(pl.id, "37i9dQZF1DXcBWIGoYBM5M");

        let album = parse_spotify_link("https://open.spotify.com/album/1DFixLWuPkv3KT3TnV35m3").unwrap();
        assert_eq!(album.kind, SpotifyKind::Album);
        assert_eq!(album.id, "1DFixLWuPkv3KT3TnV35m3");

        let pl_intl = parse_spotify_link("https://open.spotify.com/intl-de/playlist/37i9dQZF1DXcBWIGoYBM5M").unwrap();
        assert_eq!(pl_intl.kind, SpotifyKind::Playlist);
        assert_eq!(pl_intl.id, "37i9dQZF1DXcBWIGoYBM5M");

        assert!(parse_spotify_link("https://youtube.com/watch?v=123").is_none());
    }

    #[test]
    fn reject_spoofed_hosts_and_invalid_ids() {
        for bad in [
            "https://evil.com/open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT",
            "https://open.spotify.com.evil.com/track/4cOdK2wGLETKBW3PvgPWqT",
            "https://open.spotify.com@evil.com/track/4cOdK2wGLETKBW3PvgPWqT",
            "https://evil.com/?next=open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT",
            "http://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT",
            "https://open.spotify.com/track/not-valid-id!",
            "https://open.spotify.com/track/",
            "spotify:track:bad_id",
            "spotify:track:",
        ] {
            assert!(parse_spotify_link(bad).is_none(), "should reject {bad}");
        }
    }
}
