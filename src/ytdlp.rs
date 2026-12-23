//! Last-resort stream resolution through yt-dlp: age-restricted songs on accounts
//! without Premium (whose signed-in web streams need a PO token), or when the native
//! signed-in path in `webmusic` breaks. yt-dlp solves the URL challenges with Node or
//! Deno; without either, with QuickJS, which it can't get the audio without.
//!
//! yt-dlp is downloaded into the app's data folder on first use and refreshed
//! weekly; QuickJS likewise, only where there's no Node or Deno, and monthly. The signed-in session is passed as a Netscape cookies file that exists
//! only for the duration of the call.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use serde_json::Value;
use sha2::{Digest, Sha256};

#[cfg(windows)]
const BIN: &str = "yt-dlp.exe";
#[cfg(not(windows))]
const BIN: &str = "yt-dlp";
#[cfg(all(windows, not(target_arch = "aarch64")))]
const URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
#[cfg(all(windows, target_arch = "aarch64"))]
const URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_arm64.exe";
#[cfg(target_os = "macos")]
const URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_macos";
#[cfg(all(unix, not(target_os = "macos")))]
const URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_linux";

const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

/// QuickJS-ng's interpreter, for yt-dlp to solve the challenges with when there's no Node
/// or Deno. No build for Windows on Arm: the x64 one runs there.
#[cfg(windows)]
const QJS: &str = "qjs.exe";
#[cfg(not(windows))]
const QJS: &str = "qjs";
#[cfg(all(windows, target_arch = "x86"))]
const QJS_URL: &str = "https://github.com/quickjs-ng/quickjs/releases/latest/download/qjs-windows-x86.exe";
#[cfg(all(windows, not(target_arch = "x86")))]
const QJS_URL: &str = "https://github.com/quickjs-ng/quickjs/releases/latest/download/qjs-windows-x86_64.exe";
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const QJS_URL: &str = "https://github.com/quickjs-ng/quickjs/releases/latest/download/qjs-darwin-arm64";
#[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
const QJS_URL: &str = "https://github.com/quickjs-ng/quickjs/releases/latest/download/qjs-darwin-x86_64";
#[cfg(all(unix, not(target_os = "macos"), target_arch = "aarch64"))]
const QJS_URL: &str = "https://github.com/quickjs-ng/quickjs/releases/latest/download/qjs-linux-aarch64";
#[cfg(all(unix, not(target_os = "macos"), not(target_arch = "aarch64")))]
const QJS_URL: &str = "https://github.com/quickjs-ng/quickjs/releases/latest/download/qjs-linux-x86_64";

const QJS_MAX_AGE: Duration = Duration::from_secs(30 * 24 * 3600);

/// How many newer yt-dlp (or QuickJS) binaries replaced an older one this session.
/// Ported from `grapedjuice/ytm-rs` PR #1242 (`9029758`, Aeri).
static SWAPPED: AtomicU64 = AtomicU64::new(0);

/// Goes up each time a newer yt-dlp (or companion JS runtime) takes an older one's
/// place: cached lookups from the older version should not be reused after that.
#[allow(dead_code)]
pub fn swapped() -> u64 {
    SWAPPED.load(Ordering::Relaxed)
}

/// When a googlevideo `url` stops working (Unix time, s): its `expire` query parameter.
/// Ported from `grapedjuice/ytm-rs` PR #1242 (`9029758`, Aeri).
#[allow(dead_code)]
pub fn expires(url: &str) -> Option<u64> {
    let url = url::Url::parse(url).ok()?;
    url.query_pairs().find(|(k, _)| k == "expire")?.1.parse().ok()
}

pub struct Stream {
    pub url: String,
    pub size: u64,
    pub duration_ms: u64,
    pub user_agent: String,
    /// youtube.com cookies yt-dlp saved changed, as `Set-Cookie` lines.
    pub replaced: Vec<String>,
}

/// Path to an up-to-date `name` in the data folder, downloading it from GitHub
/// releases and verifying its SHA-256 digest before saving.
async fn ensure(http: &reqwest::Client, data_dir: &Path, name: &str, url: &str, repo: &str, max_age: Duration) -> anyhow::Result<PathBuf> {
    let bin = data_dir.join(name);
    let fresh = std::fs::metadata(&bin)
        .and_then(|m| m.modified())
        .is_ok_and(|t| SystemTime::now().duration_since(t).unwrap_or_default() < max_age);
    if fresh {
        return Ok(bin);
    }
    let asset_name = url.rsplit('/').next().unwrap_or(name);
    let expected_sha256 = fetch_github_sha256(http, repo, asset_name).await?;
    log::info!("downloading {name}");
    let bytes = http.get(url).timeout(Duration::from_secs(120)).send().await?.error_for_status()?.bytes().await?;
    anyhow::ensure!(bytes.len() > 1_000_000, "{name} download looks truncated ({} bytes)", bytes.len());
    let actual_sha256: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    anyhow::ensure!(
        actual_sha256 == expected_sha256,
        "{name} SHA-256 mismatch: expected {expected_sha256}, got {actual_sha256}"
    );
    let tmp = bin.with_extension("part");
    std::fs::write(&tmp, &bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::rename(&tmp, &bin)?;
    SWAPPED.fetch_add(1, Ordering::Relaxed);
    Ok(bin)
}

async fn fetch_github_sha256(http: &reqwest::Client, repo: &str, asset_name: &str) -> anyhow::Result<String> {
    let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let resp = http
        .get(&api_url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", concat!("BitChord/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(20))
        .send()
        .await?;
    if matches!(resp.status(), reqwest::StatusCode::FORBIDDEN | reqwest::StatusCode::TOO_MANY_REQUESTS) {
        return fetch_web_sha256(http, repo, asset_name).await;
    }
    let release: Value = resp.error_for_status()?.json().await?;
    let assets = release["assets"].as_array().ok_or_else(|| anyhow::anyhow!("missing assets in {repo} release"))?;
    if let Some(hex) = assets
        .iter()
        .find(|a| a["name"].as_str() == Some(asset_name))
        .and_then(|a| a["digest"].as_str())
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Ok(hex.to_ascii_lowercase());
    }
    if let Some(sum_url) = assets
        .iter()
        .find(|a| {
            let n = a["name"].as_str().unwrap_or_default();
            n == "SHA2-256SUMS" || n == "SHA256SUMS" || n == "SHA256SUMS.txt" || n == format!("{asset_name}.sha256")
        })
        .and_then(|a| a["browser_download_url"].as_str())
        .filter(|u| u.starts_with("https://"))
    {
        let text = http.get(sum_url).timeout(Duration::from_secs(20)).send().await?.error_for_status()?.text().await?;
        for line in text.lines() {
            if line.contains(asset_name)
                && let Some(hex) = line.split_whitespace().next().filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                return Ok(hex.to_ascii_lowercase());
            }
        }
    }
    anyhow::bail!("no SHA-256 checksum published for {asset_name} in {repo}")
}

async fn fetch_web_sha256(http: &reqwest::Client, repo: &str, asset_name: &str) -> anyhow::Result<String> {
    let resp = http
        .get(format!("https://github.com/{repo}/releases/latest"))
        .header("User-Agent", concat!("BitChord/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(20))
        .send()
        .await?
        .error_for_status()?;
    let tag = resp
        .url()
        .as_str()
        .rsplit('/')
        .next()
        .filter(|t| !t.is_empty() && *t != "latest")
        .ok_or_else(|| anyhow::anyhow!("could not determine latest release tag for {repo}"))?
        .to_owned();
    let expanded = http
        .get(format!("https://github.com/{repo}/releases/expanded_assets/{tag}"))
        .header("X-Requested-With", "XMLHttpRequest")
        .header("User-Agent", concat!("BitChord/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(20))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let needle = format!("Copy to clipboard digest for {asset_name}\"");
    if let Some(pos) = expanded.find(&needle) {
        let slice = &expanded[pos.saturating_sub(240)..(pos + 240).min(expanded.len())];
        if let Some(i) = slice.find("sha256:")
            && let Some(hex) = slice.get(i + 7..i + 71)
            && hex.len() == 64
            && hex.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Ok(hex.to_ascii_lowercase());
        }
    }
    for sum_name in ["SHA2-256SUMS", "SHA256SUMS", "SHA256SUMS.txt", &format!("{asset_name}.sha256")] {
        if expanded.contains(&format!("/{sum_name}\"")) {
            let sum_url = format!("https://github.com/{repo}/releases/download/{tag}/{sum_name}");
            if let Ok(r) = http.get(&sum_url).timeout(Duration::from_secs(20)).send().await
                && let Ok(r) = r.error_for_status()
                && let Ok(text) = r.text().await
            {
                for line in text.lines() {
                    if line.contains(asset_name)
                        && let Some(hex) = line.split_whitespace().next().filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
                    {
                        return Ok(hex.to_ascii_lowercase());
                    }
                }
            }
        }
    }
    anyhow::bail!("no SHA-256 checksum published for {asset_name} in {repo}")
}

/// Whether yt-dlp will find a JavaScript runtime of its own: Node or Deno on the `PATH`.
fn has_runtime() -> bool {
    let exe = |name: &str| if cfg!(windows) { format!("{name}.exe") } else { name.to_owned() };
    let Some(path) = std::env::var_os("PATH") else { return false };
    std::env::split_paths(&path).any(|dir| ["node", "deno"].iter().any(|n| dir.join(exe(n)).is_file()))
}

pub async fn resolve(http: &reqwest::Client, data_dir: &Path, cookie: &str, video_id: &str) -> anyhow::Result<Stream> {
    let bin = ensure(http, data_dir, BIN, URL, "yt-dlp/yt-dlp", MAX_AGE).await?;
    // Signed in, yt-dlp can't get at the audio without solving YouTube's challenges.
    let qjs = if has_runtime() {
        None
    } else {
        match ensure(http, data_dir, QJS, QJS_URL, "quickjs-ng/quickjs", QJS_MAX_AGE).await {
            Ok(p) => Some(p),
            Err(e) => {
                log::warn!("no Node or Deno, and QuickJS couldn't be fetched: {e:#}");
                None
            }
        }
    };
    let data_dir_owned = data_dir.to_owned();
    let (cookie, video_id) = (cookie.to_owned(), video_id.to_owned());
    let run_res = {
        let bin = bin.clone();
        let qjs = qjs.clone();
        let data_dir_owned = data_dir_owned.clone();
        let video_id = video_id.clone();
        let cookie = cookie.clone();
        tokio::task::spawn_blocking(move || run(&bin, qjs.as_deref(), None, &data_dir_owned, &video_id, &cookie)).await?
    };
    let mut s = match run_res {
        Ok(s) => s,
        Err(err) if !has_runtime() => {
            log::info!("yt-dlp with QuickJS failed ({err:#}); trying managed Node.js LTS fallback");
            match crate::node::ensure(http, data_dir).await {
                Ok(node_bin) => {
                    tokio::task::spawn_blocking(move || run(&bin, qjs.as_deref(), Some(&node_bin), &data_dir_owned, &video_id, &cookie)).await??
                }
                Err(ne) => {
                    log::warn!("Node.js fallback failed: {ne:#}");
                    return Err(err);
                }
            }
        }
        Err(err) => return Err(err),
    };
    // The range downloader needs the exact size; yt-dlp sometimes only estimates it.
    if s.size == 0 {
        // Errors leave the URL out: it carries the client's IP address and signatures (logs).
        let head = http.head(&s.url).header("User-Agent", &s.user_agent).send().await.and_then(reqwest::Response::error_for_status).map_err(reqwest::Error::without_url)?;
        // Not `content_length()`: for a HEAD response that reports the empty body.
        let len = head.headers().get(reqwest::header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
        s.size = len.filter(|&n| n > 0).ok_or_else(|| anyhow::anyhow!("unknown stream size"))?;
    }
    Ok(s)
}

fn sweep_stale_cookies(data_dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(data_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if let Some(s) = name.to_str()
                && s.starts_with("cookies-")
                && s.ends_with(".txt")
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

fn run(bin: &Path, qjs: Option<&Path>, node_bin: Option<&Path>, data_dir: &Path, video_id: &str, cookie: &str) -> anyhow::Result<Stream> {
    sweep_stale_cookies(data_dir);
    // Unique name per call; removed on every exit path by the guard below.
    let mut rnd = [0u8; 8];
    crate::connect::csprng_bytes(&mut rnd);
    let nonce = u64::from_le_bytes(rnd);
    let jar = data_dir.join(format!("cookies-{nonce:016x}.txt"));
    struct Remove<'a>(&'a Path);
    impl Drop for Remove<'_> {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(self.0);
        }
    }
    let _guard = Remove(&jar);
    let mut txt = String::from("# Netscape HTTP Cookie File\n");
    let clean = |s: &str| s.chars().filter(|c| !matches!(c, '\r' | '\n' | '\t' | '\0')).collect::<String>();
    for kv in cookie.split(';') {
        if let Some((k, v)) = kv.trim().split_once('=') {
            let (k, v) = (clean(k.trim()), clean(v.trim()));
            if !k.is_empty() {
                txt.push_str(&format!(".youtube.com\tTRUE\t/\tTRUE\t2147483647\t{k}\t{v}\n"));
            }
        }
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(&jar)?;
        f.write_all(txt.as_bytes())?;
    }
    #[cfg(not(unix))]
    std::fs::write(&jar, txt)?;

    let mut cmd = Command::new(bin);
    let node_arg = node_bin.map_or_else(|| "node".to_owned(), |p| format!("node:{}", p.display()));
    cmd.args(["--js-runtimes", &node_arg, "--no-warnings", "--no-playlist", "--no-cache-dir", "-f", "140/bestaudio[ext=m4a]", "-j", "--cookies"])
        .arg(&jar)
        .args(qjs.map(|p| format!("quickjs:{}", p.display())).into_iter().flat_map(|q| ["--js-runtimes".to_owned(), q]))
        .args(crate::proxy::ytdlp_args())
        .arg(format!("https://music.youtube.com/watch?v={video_id}"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    // Its own process group, so the whole tree (the onefile binary unpacks into a child,
    // plus Node) can be ended together.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    // A stuck run (yt-dlp or its Node child hung on the network) would leave the song
    // buffering for good: give it a minute and a half, then end its process tree.
    let child = cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn()?;
    let (pid, done) = (child.id(), std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
    let watch = done.clone();
    std::thread::spawn(move || {
        for _ in 0..90 {
            std::thread::sleep(Duration::from_secs(1));
            if watch.load(std::sync::atomic::Ordering::Acquire) {
                return;
            }
        }
        if watch.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        log::warn!("yt-dlp took too long; stopping it");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let tk = std::env::var_os("SystemRoot")
                .map(|r| PathBuf::from(r).join("System32").join("taskkill.exe"))
                .filter(|p| p.is_file())
                .unwrap_or_else(|| PathBuf::from("taskkill.exe"));
            let mut kill = Command::new(tk);
            kill.args(["/PID", &pid.to_string(), "/T", "/F"]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            kill.creation_flags(0x0800_0000);
            let _ = kill.status();
        }
        // The process group it leads (see `process_group` above).
        #[cfg(unix)]
        unsafe {
            libc::killpg(pid as libc::pid_t, libc::SIGKILL);
        }
    });
    let out = child.wait_with_output();
    done.store(true, std::sync::atomic::Ordering::Release);
    let out = out?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err.lines().rfind(|l| l.contains("ERROR")).unwrap_or("yt-dlp failed");
        // No runtime to solve the challenges with: only the video's preview images were left.
        if line.contains("Requested format is not available") && qjs.is_none() && node_bin.is_none() && !has_runtime() {
            anyhow::bail!("this song needs Node.js (nodejs.org) installed to play");
        }
        anyhow::bail!("{}", line.trim_start_matches("ERROR: ").trim());
    }
    let v: Value = serde_json::from_slice(&out.stdout)?;
    // yt-dlp writes the cookies back, with any Google replaced while it ran.
    let replaced = std::fs::read_to_string(&jar)
        .unwrap_or_default()
        .lines()
        // HttpOnly cookies (the session ones) may be written as `#HttpOnly_.youtube.com…`.
        .map(|l| l.strip_prefix("#HttpOnly_").unwrap_or(l))
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            (f.len() >= 7 && f[0].trim_start_matches('.').eq_ignore_ascii_case("youtube.com")).then(|| format!("{}={}; Domain=.youtube.com", f[5], f[6]))
        })
        .collect();
    Ok(Stream {
        replaced,
        url: v["url"].as_str().ok_or_else(|| anyhow::anyhow!("yt-dlp returned no URL"))?.to_owned(),
        size: v["filesize"].as_u64().unwrap_or(0),
        duration_ms: v["duration"].as_f64().map_or(0, |d| (d * 1000.0) as u64),
        user_agent: v["http_headers"]["User-Agent"].as_str().unwrap_or_default().to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expires_parses_googlevideo_query_param() {
        assert_eq!(expires("https://rr1.googlevideo.com/videoplayback?expire=1760000000&itag=140"), Some(1760000000));
        assert_eq!(expires("https://rr1.googlevideo.com/videoplayback?itag=140"), None);
        assert_eq!(expires("not a url"), None);
    }
}
