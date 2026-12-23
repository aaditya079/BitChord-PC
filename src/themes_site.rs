//! Client for the Aeri community theme marketplace (`https://themes.aerimusic.app`).
//!
//! API contract ported from `grapedjuice/ytm-rs` (Aeri). Nothing returned by the
//! server is trusted as-is: IDs are validated with [`crate::preset::valid_id`],
//! image paths are restricted to `/media/<32-hex>.(png|jpg|webp)`, display text
//! is sanitized and truncated, redirects are disabled, and response bodies are
//! read with a strict byte ceiling.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::preset;

/// Default marketplace origin. Override locally via `YTM_THEMES_URL`.
#[cfg(not(test))]
const SITE: Option<&str> = Some("https://themes.aerimusic.app");
/// Origin used by unit tests so tests are deterministic everywhere.
#[cfg(test)]
pub const TEST_SITE: &str = "https://themes.example";
/// Maximum response body size for theme list and version endpoints.
const MAX_LIST_BYTES: usize = 8 * 1024 * 1024;
/// Number of top popular themes kept from the marketplace response.
pub const TOP: usize = 30;
/// Maximum display lengths for untrusted marketplace metadata.
const MAX_NAME: usize = 60;
const MAX_OWNER: usize = 40;
const MAX_CHANGELOG: usize = 200;
/// Disk cache filename under `<data_dir>/themes/`.
const CACHE_FILE: &str = "marketplace-cache.json";

/// The marketplace base URL without a trailing `/`, if configured.
pub fn base() -> Option<&'static str> {
    #[cfg(test)]
    return Some(TEST_SITE);
    #[cfg(not(test))]
    {
        static URL: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        URL.get_or_init(|| base_from(std::env::var("YTM_THEMES_URL").ok().as_deref(), SITE))
            .as_deref()
    }
}

fn base_from(override_url: Option<&str>, site: Option<&str>) -> Option<String> {
    let url = override_url
        .map(|u| u.trim().trim_end_matches('/'))
        .filter(|u| u.starts_with("https://") || u.starts_with("http://"));
    url.or(site.map(|u| u.trim_end_matches('/'))).map(str::to_owned)
}

/// Browser URL for the theme gallery.
pub fn gallery_url() -> Option<String> {
    Some(format!("{}/", base()?))
}

/// Full URL for a validated marketplace media path (see [`valid_image`]).
#[allow(dead_code)]
pub fn image_url(path: &str) -> Option<String> {
    if !valid_image(path) {
        return None;
    }
    Some(format!("{}{path}", base()?))
}

/// Whether `path` matches the marketplace's media format: `/media/<32 lowercase hex>.(png|jpg|webp)`.
pub fn valid_image(path: &str) -> bool {
    let Some((name, kind)) = path.strip_prefix("/media/").and_then(|file| file.split_once('.')) else {
        return false;
    };
    name.len() == 32
        && name.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && matches!(kind, "png" | "jpg" | "webp")
}

/// A theme card from the marketplace listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub slug: String,
    pub name: String,
    pub owner: String,
    pub image: Option<String>,
    pub downloads: u64,
}

fn image_of(theme: &serde_json::Value) -> Option<String> {
    [&theme["image"], &theme["card"]]
        .into_iter()
        .filter_map(|p| p.as_str())
        .find(|p| valid_image(p))
        .map(str::to_owned)
}

/// Parse up to [`TOP`] valid, unique, non-builtin cards from the marketplace JSON response.
pub fn cards(json: &str) -> Vec<Card> {
    let Ok(page) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let mut out: Vec<Card> = Vec::new();
    for item in page["items"].as_array().map(Vec::as_slice).unwrap_or_default() {
        let Some(slug) = item["slug"]
            .as_str()
            .filter(|s| preset::valid_id(s) && !preset::is_builtin(s))
        else {
            continue;
        };
        if out.iter().any(|c| c.slug == slug) {
            continue;
        }
        let name = Some(shown(item["name"].as_str().unwrap_or(""), MAX_NAME))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| slug.to_owned());
        // Official themes are published by the platform; creators live in `body.__creators`.
        let makers = item["body"]["__creators"]
            .as_array()
            .filter(|_| item["official"] == true)
            .map(|m| {
                m.iter()
                    .filter_map(|entry| entry.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            });
        let owner = [
            makers.as_deref(),
            item["owner"]["name"].as_str(),
            item["owner"]["login"].as_str(),
        ]
        .into_iter()
        .flatten()
        .map(|n| shown(n, MAX_OWNER))
        .find(|n| !n.is_empty())
        .unwrap_or_default();
        out.push(Card {
            slug: slug.to_owned(),
            name,
            owner,
            image: image_of(item),
            downloads: item["downloads"].as_u64().unwrap_or(0),
        });
        if out.len() == TOP {
            break;
        }
    }
    out
}

/// Serialize cards in the exact shape accepted by [`cards`] for on-disk caching.
pub fn cards_json(cards: &[Card]) -> String {
    let items: Vec<_> = cards
        .iter()
        .map(|c| {
            serde_json::json!({
                "slug": c.slug,
                "name": c.name,
                "owner": { "name": c.owner },
                "image": c.image,
                "downloads": c.downloads,
            })
        })
        .collect();
    serde_json::json!({ "items": items }).to_string()
}

/// Path to `<data_dir>/themes/marketplace-cache.json`.
fn cache_path(data_dir: &Path) -> PathBuf {
    preset::themes_dir(data_dir).join(CACHE_FILE)
}

/// Load cached marketplace cards from disk. Returns an empty vec if missing, corrupt, or oversized.
pub fn load_cached_cards(data_dir: &Path) -> Vec<Card> {
    let path = cache_path(data_dir);
    let Ok(meta) = std::fs::metadata(&path) else {
        return Vec::new();
    };
    if meta.len() > MAX_LIST_BYTES as u64 {
        return Vec::new();
    }
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    cards(&raw)
}

/// Save marketplace cards to `<data_dir>/themes/marketplace-cache.json` atomically.
pub fn save_cached_cards(data_dir: &Path, list: &[Card]) -> anyhow::Result<()> {
    let dir = preset::themes_dir(data_dir);
    std::fs::create_dir_all(&dir)?;
    let path = cache_path(data_dir);
    let tmp = dir.join(format!("{CACHE_FILE}.tmp"));
    std::fs::write(&tmp, cards_json(list))?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// A published theme version from `/api/versions`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    pub slug: String,
    pub version: u64,
    pub by: String,
    pub changelog: String,
}

/// Parse versions from the `/api/versions` JSON payload; `None` if malformed.
pub fn versions_in(json: &str) -> Option<Vec<Version>> {
    let answer = serde_json::from_str::<serde_json::Value>(json).ok()?;
    let read = |item: &serde_json::Value| {
        Some(Version {
            slug: item["slug"].as_str().filter(|s| preset::valid_id(s))?.to_owned(),
            version: item["version"].as_u64()?,
            by: shown(item["by"].as_str()?, MAX_OWNER),
            changelog: shown(item["changelog"].as_str().unwrap_or(""), MAX_CHANGELOG),
        })
    };
    Some(answer["items"].as_array()?.iter().filter_map(read).collect())
}

/// Extract the numeric version embedded at the end of a theme's `source` field.
pub fn version_of(source: &str, id: &str) -> Option<u64> {
    let page = source.rsplit(" | ").next()?;
    let url = page
        .strip_prefix("Aeri themes: ")
        .or_else(|| page.strip_prefix("ytm-rs themes: "))?;
    let (host, path) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?
        .split_once('/')?;
    let number = path.strip_prefix("theme/")?.strip_prefix(id)?.strip_prefix(" v")?;
    let plain = !host.is_empty()
        && !host.contains(char::is_whitespace)
        && !number.starts_with('0')
        && number.bytes().all(|b| b.is_ascii_digit());
    number.parse().ok().filter(|_| plain)
}

/// Sanitize untrusted display text to a single line of at most `max` characters.
pub fn shown(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    let line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max {
        return line;
    }
    let mut cut: String = line.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// Why a marketplace request did not return data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchError {
    Unreachable,
    NotFound,
    TooLarge,
    NoSite,
}

/// Download a theme's raw JSON by slug. Pass `has = true` when updating an installed theme
/// so the marketplace does not count it as a new download.
pub async fn download(slug: &str, has: bool) -> Result<String, FetchError> {
    if !preset::valid_id(slug) {
        return Err(FetchError::NotFound);
    }
    let base = base().ok_or(FetchError::NoSite)?;
    let update = if has { "?update=1" } else { "" };
    get(
        &format!("{base}/api/themes/{slug}/download{update}"),
        Duration::from_secs(20),
        preset::MAX_THEME_BYTES,
    )
    .await
}

/// Fetch the top popular themes from the marketplace.
pub async fn top() -> Result<Vec<Card>, FetchError> {
    let base = base().ok_or(FetchError::NoSite)?;
    let limit = TOP + preset::all().len();
    let url = format!("{base}/api/themes?sort=popular&page=0&limit={limit}");
    let list = cards(&get(&url, Duration::from_secs(10), MAX_LIST_BYTES).await?);
    if list.is_empty() {
        Err(FetchError::Unreachable)
    } else {
        Ok(list)
    }
}

/// Fetch the latest version metadata for all published themes.
pub async fn versions() -> Result<Vec<Version>, FetchError> {
    let base = base().ok_or(FetchError::NoSite)?;
    let body = get(
        &format!("{base}/api/versions"),
        Duration::from_secs(10),
        MAX_LIST_BYTES,
    )
    .await?;
    versions_in(&body).ok_or(FetchError::Unreachable)
}

fn client(wait: Duration) -> reqwest::Result<reqwest::Client> {
    crate::proxy::apply(reqwest::Client::builder())
        .user_agent(concat!("BitChord/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(wait)
        .redirect(reqwest::redirect::Policy::none())
        .build()
}

/// Fetch text from `url`, refusing redirects and enforcing a strict `max` byte limit.
async fn get(url: &str, wait: Duration, max: usize) -> Result<String, FetchError> {
    let fetch = async {
        let client = client(wait)?;
        let mut resp = client.get(url).send().await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(Err(FetchError::NotFound));
        }
        if !resp.status().is_success() {
            log::warn!("themes: {url}: {}", resp.status());
            return Ok(Err(FetchError::Unreachable));
        }
        if resp.content_length().is_some_and(|len| len > max as u64) {
            return Ok(Err(FetchError::TooLarge));
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            if body.len() + chunk.len() > max {
                return Ok(Err(FetchError::TooLarge));
            }
            body.extend_from_slice(&chunk);
        }
        Ok::<_, reqwest::Error>(Ok(String::from_utf8_lossy(&body).into_owned()))
    };
    fetch.await.unwrap_or_else(|e| {
        log::warn!("themes: {url}: {e}");
        Err(FetchError::Unreachable)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_image_checks_strict_media_path() {
        assert!(valid_image("/media/0123456789abcdef0123456789abcdef.png"));
        assert!(valid_image("/media/0123456789abcdef0123456789abcdef.jpg"));
        assert!(valid_image("/media/0123456789abcdef0123456789abcdef.webp"));
        for bad in [
            "",
            "/media/",
            "/media/0123456789abcdef0123456789abcdef",
            "/media/0123456789abcdef0123456789abcdef.gif",
            "/media/0123456789abcdef0123456789abcdef.png.exe",
            "/media/0123456789abcdef0123456789abcdef.png?x=1",
            "/media/0123456789ABCDEF0123456789ABCDEF.png",
            "/media/0123456789abcdef0123456789abcde.png",
            "/media/0123456789abcdef0123456789abcdef0.png",
            "/media/../api/0123456789abcdef0123456789ab.png",
            "media/0123456789abcdef0123456789abcdef.png",
            "//evil.example/media/0123456789abcdef0123456789abcdef.png",
            "https://evil.example/media/0123456789abcdef0123456789abcdef.png",
        ] {
            assert!(!valid_image(bad), "{bad}");
        }
    }

    #[test]
    fn image_url_rejects_invalid_paths() {
        assert_eq!(
            image_url("/media/0123456789abcdef0123456789abcdef.webp").as_deref(),
            Some("https://themes.example/media/0123456789abcdef0123456789abcdef.webp")
        );
        assert_eq!(image_url("https://evil.example/x.png"), None);
    }

    #[test]
    fn cards_validates_dedupes_and_roundtrips() {
        let json = r##"{ "items": [
            { "slug": "midnight-drive", "name": "  Midnight\n Drive ", "image": "/media/0123456789abcdef0123456789abcdef.webp",
              "official": false, "owner": { "login": "someone", "name": "Some One" }, "downloads": 1234 },
            { "slug": "no-picture", "name": "", "image": null, "owner": { "login": "someone", "name": "" }, "downloads": -3 },
            { "slug": "elsewhere", "name": 7, "image": "https://evil.example/x.png", "owner": "nobody", "downloads": "many" },
            { "slug": "midnight-drive", "name": "Duplicate" },
            { "slug": "../../evil", "name": "Traversal" },
            { "slug": "Upper", "name": "Uppercase" },
            { "slug": "classic", "name": "Reserved builtin" },
            { "slug": "ytm-rs", "name": "App builtin" },
            { "name": "Missing slug" },
            { "slug": "official", "name": "Official", "image": null, "card": "/media/00000000000000000000000000000000.webp", "official": true,
              "body": { "__creators": ["one", "two"] }, "owner": { "login": "Aeri", "name": "Aeri" } },
            { "slug": "not-official", "image": "/media/11111111111111111111111111111111.png", "card": "/media/00000000000000000000000000000000.webp",
              "body": { "__creators": ["someone else"] }, "owner": { "login": "who" } },
            "not a card",
            null
        ] }"##;
        let got = cards(json);
        assert_eq!(
            got,
            [
                Card {
                    slug: "midnight-drive".into(),
                    name: "Midnight Drive".into(),
                    owner: "Some One".into(),
                    image: Some("/media/0123456789abcdef0123456789abcdef.webp".into()),
                    downloads: 1234,
                },
                Card {
                    slug: "no-picture".into(),
                    name: "no-picture".into(),
                    owner: "someone".into(),
                    image: None,
                    downloads: 0,
                },
                Card {
                    slug: "elsewhere".into(),
                    name: "elsewhere".into(),
                    owner: String::new(),
                    image: None,
                    downloads: 0,
                },
                Card {
                    slug: "official".into(),
                    name: "Official".into(),
                    owner: "one, two".into(),
                    image: Some("/media/00000000000000000000000000000000.webp".into()),
                    downloads: 0,
                },
                Card {
                    slug: "not-official".into(),
                    name: "not-official".into(),
                    owner: "who".into(),
                    image: Some("/media/11111111111111111111111111111111.png".into()),
                    downloads: 0,
                },
            ]
        );
        assert_eq!(cards(&cards_json(&got)), got);
    }

    #[test]
    fn cards_caps_to_top_and_truncates_text() {
        let items: Vec<String> = (0..50)
            .map(|i| {
                format!(
                    r#"{{ "slug": "theme-{i}", "name": "{}", "owner": {{ "login": "{}" }} }}"#,
                    "n".repeat(500),
                    "o".repeat(500)
                )
            })
            .collect();
        let got = cards(&format!(r#"{{ "items": [{}] }}"#, items.join(",")));
        assert_eq!(got.len(), TOP);
        assert_eq!(got[0].slug, "theme-0");
        assert!(got
            .iter()
            .all(|c| c.name.chars().count() == MAX_NAME && c.owner.chars().count() == MAX_OWNER));
        assert!(got[0].name.ends_with('…'));
    }

    #[test]
    fn cards_returns_empty_on_invalid_json() {
        for json in ["", "null", "[]", "{}", r#"{ "items": null }"#, "<html>502</html>"] {
            assert!(cards(json).is_empty(), "{json}");
        }
    }

    #[test]
    fn version_of_parses_source_suffix() {
        for (source, version) in [
            ("Aeri themes: https://themes.aerimusic.app/theme/midnight-drive v3", 3),
            ("ytm-rs themes: https://old.example/theme/midnight-drive v12", 12),
            ("Aeri themes: http://localhost:8787/theme/midnight-drive v1", 1),
            (
                "Better Lyrics: someone/midnight 1.4.2 | Aeri themes: https://themes.aerimusic.app/theme/midnight-drive v2",
                2,
            ),
        ] {
            assert_eq!(version_of(source, "midnight-drive"), Some(version), "{source}");
        }
        for source in [
            "",
            "Aeri",
            "Better Lyrics: someone/midnight-drive 1.4.2",
            "Aeri themes: https://themes.aerimusic.app/theme/midnight-drive",
            "Aeri themes: https://themes.aerimusic.app/theme/midnight-drive v",
            "Aeri themes: https://themes.aerimusic.app/theme/midnight-drive v0",
            "Aeri themes: https://themes.aerimusic.app/theme/midnight-drive v+3",
            "Aeri themes: https://themes.aerimusic.app/theme/midnight-drive v3.1",
            "Aeri themes: https://themes.aerimusic.app/theme/midnight-drive v3 ",
            "Aeri themes: https://themes.aerimusic.app/theme/midnight-drive v3 | mine now",
            "Aeri themes: https://themes.aerimusic.app/theme/midnight v3",
            "Aeri themes: https://themes.aerimusic.app/theme/midnight-drive-2 v3",
        ] {
            assert_eq!(version_of(source, "midnight-drive"), None, "{source}");
        }
    }

    #[test]
    fn versions_in_filters_bad_entries() {
        let long = "c".repeat(500);
        let json = format!(
            r#"{{ "items": [
                {{ "slug": "midnight-drive", "version": 3, "by": "someone", "changelog": "Softer\n glow " }},
                {{ "slug": "quiet", "version": 1, "by": "someone", "changelog": null }},
                {{ "slug": "long", "version": 2, "by": "someone", "changelog": "{long}" }},
                {{ "slug": "../evil", "version": 9, "by": "someone" }},
                {{ "slug": "no-number", "version": "9", "by": "someone" }},
                {{ "slug": "minus", "version": -1, "by": "someone" }},
                {{ "slug": "nobodys", "version": 9 }},
                null
            ] }}"#
        );
        let got = versions_in(&json).unwrap();
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].slug, "midnight-drive");
        assert_eq!(got[0].version, 3);
        assert_eq!(got[0].changelog, "Softer glow");
        assert_eq!(got[1].changelog, "");
        assert_eq!(got[2].changelog.chars().count(), MAX_CHANGELOG);
        assert_eq!(versions_in(r#"{ "items": [] }"#), Some(Vec::new()));
        for none in ["", "<html>404</html>", "null", "[]", r#"{ "error": "Not found" }"#] {
            assert_eq!(versions_in(none), None, "{none}");
        }
    }

    #[test]
    fn base_from_honors_override() {
        let site = Some(TEST_SITE);
        assert_eq!(base_from(None, site).as_deref(), site);
        assert_eq!(
            base_from(Some("http://localhost:8787/"), site).as_deref(),
            Some("http://localhost:8787")
        );
        assert_eq!(base_from(Some("invalid"), site).as_deref(), site);
    }

    #[test]
    fn cache_roundtrip_on_disk() {
        let dir = std::env::temp_dir().join(format!("bitchord-themes-site-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sample = vec![Card {
            slug: "cached-theme".into(),
            name: "Cached Theme".into(),
            owner: "tester".into(),
            image: None,
            downloads: 42,
        }];
        save_cached_cards(&dir, &sample).unwrap();
        assert_eq!(load_cached_cards(&dir), sample);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
