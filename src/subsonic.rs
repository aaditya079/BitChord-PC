//! Native Subsonic / Navidrome / Airsonic REST API client.
//!
//! Uses Subsonic API v1.16.1 salted MD5 token authentication (`u`, `t`, `s`, `v`, `c`, `f=json`)
//! so users can stream their personal FLAC/MP3 collections without an external bridge.

use std::time::Duration;

use md5::{Digest, Md5};
use serde_json::Value;

const API_VERSION: &str = "1.16.1";
const CLIENT_NAME: &str = "BitChord-PC";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubsonicConfig {
    pub url: String,
    pub username: String,
    pub password: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubsonicTrack {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: u32,
    pub suffix: String,
    pub cover_id: Option<String>,
}

impl SubsonicConfig {
    pub fn configured(&self) -> bool {
        !self.url.trim().is_empty() && !self.username.trim().is_empty() && !self.password.is_empty()
    }

    fn base(&self) -> String {
        self.url.trim().trim_end_matches('/').to_owned()
    }

    /// Generates `(salt, md5(password + salt))` per Subsonic API v1.13+.
    pub fn auth_token(&self, salt: &str) -> String {
        let mut h = Md5::new();
        h.update(self.password.as_bytes());
        h.update(salt.as_bytes());
        format!("{:x}", h.finalize())
    }

    fn make_salt() -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        format!("{:08x}", (nanos as u32) ^ 0x5A17_BEEF)
    }

    fn auth_query(&self) -> String {
        let salt = Self::make_salt();
        let token = self.auth_token(&salt);
        format!(
            "u={}&t={}&s={}&v={API_VERSION}&c={CLIENT_NAME}&f=json",
            url::form_urlencoded::byte_serialize(self.username.trim().as_bytes()).collect::<String>(),
            token,
            salt,
        )
    }

    pub fn stream_url(&self, id: &str) -> String {
        let enc_id: String = url::form_urlencoded::byte_serialize(id.as_bytes()).collect();
        format!("{}/rest/stream.view?id={enc_id}&{}", self.base(), self.auth_query())
    }

    pub fn cover_art_url(&self, cover_id: &str, size: u32) -> String {
        let enc_id: String = url::form_urlencoded::byte_serialize(cover_id.as_bytes()).collect();
        format!(
            "{}/rest/getCoverArt.view?id={enc_id}&size={size}&{}",
            self.base(),
            self.auth_query()
        )
    }
}

/// Tests connectivity and credentials with `ping.view`.
pub async fn ping(http: &reqwest::Client, cfg: &SubsonicConfig) -> anyhow::Result<String> {
    anyhow::ensure!(cfg.configured(), "Subsonic server URL, username, and password are required");
    let url = format!("{}/rest/ping.view?{}", cfg.base(), cfg.auth_query());
    let v: Value = http
        .get(&url)
        .timeout(Duration::from_secs(10))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let resp = &v["subsonic-response"];
    if resp["status"].as_str() == Some("ok") {
        let ver = resp["serverVersion"].as_str().unwrap_or(API_VERSION);
        Ok(format!("Connected (Subsonic {ver})"))
    } else {
        let msg = resp["error"]["message"].as_str().unwrap_or("authentication failed");
        anyhow::bail!("{msg}");
    }
}

/// Searches personal library tracks via `search3.view`.
pub async fn search_tracks(http: &reqwest::Client, cfg: &SubsonicConfig, query: &str, limit: usize) -> anyhow::Result<Vec<SubsonicTrack>> {
    if !cfg.configured() || query.trim().is_empty() {
        return Ok(Vec::new());
    }
    let q: String = url::form_urlencoded::byte_serialize(query.trim().as_bytes()).collect();
    let url = format!(
        "{}/rest/search3.view?query={q}&songCount={limit}&albumCount=0&artistCount=0&{}",
        cfg.base(),
        cfg.auth_query()
    );
    let v: Value = http
        .get(&url)
        .timeout(Duration::from_secs(10))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let songs = v["subsonic-response"]["searchResult3"]["song"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    Ok(songs
        .into_iter()
        .filter_map(|s| {
            Some(SubsonicTrack {
                id: s["id"].as_str()?.to_owned(),
                title: s["title"].as_str().unwrap_or("Unknown").to_owned(),
                artist: s["artist"].as_str().unwrap_or("Unknown").to_owned(),
                album: s["album"].as_str().unwrap_or_default().to_owned(),
                duration_secs: s["duration"].as_u64().unwrap_or(0) as u32,
                suffix: s["suffix"].as_str().unwrap_or("flac").to_owned(),
                cover_id: s["coverArt"].as_str().map(str::to_owned),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subsonic_salted_md5_token_matches_spec() {
        let cfg = SubsonicConfig {
            url: "https://music.example.com/".into(),
            username: "aadi".into(),
            password: "sesame".into(),
        };
        // md5("sesamec19b2d") == "26719a1196d2a940705a59634eb18eab" (from Subsonic API docs)
        assert_eq!(cfg.auth_token("c19b2d"), "26719a1196d2a940705a59634eb18eab");
        assert!(cfg.stream_url("42").starts_with("https://music.example.com/rest/stream.view?id=42&"));
    }
}
