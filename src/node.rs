//! Managed Node.js LTS fallback for `yt-dlp` JS challenge solving.
//!
//! Used only when neither `node`/`deno` is on `PATH` nor QuickJS suffices.
//! Downloads from `https://nodejs.org/dist/latest-v22.x/` and verifies the
//! archive against `SHASUMS256.txt` before extracting.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

const BASE_URL: &str = "https://nodejs.org/dist/latest-v22.x";
const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 3600);

fn archive_suffix() -> Option<&'static str> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    return Some("-win-x64.zip");
    #[cfg(all(windows, target_arch = "aarch64"))]
    return Some("-win-arm64.zip");
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return Some("-darwin-arm64.tar.gz");
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    return Some("-darwin-x64.tar.gz");
    #[cfg(all(unix, not(target_os = "macos"), target_arch = "aarch64"))]
    return Some("-linux-arm64.tar.gz");
    #[cfg(all(unix, not(target_os = "macos"), target_arch = "x86_64"))]
    return Some("-linux-x64.tar.gz");
    #[allow(unreachable_code)]
    None
}

fn binary_relpath(stem: &str) -> PathBuf {
    if cfg!(windows) {
        Path::new(stem).join("node.exe")
    } else {
        Path::new(stem).join("bin").join("node")
    }
}

/// Parses `SHASUMS256.txt` and returns `(filename, expected_sha256_hex)` for the current OS/arch.
pub(crate) fn pick_from_shasums(shasums: &str, suffix: &str) -> Option<(String, String)> {
    for line in shasums.lines() {
        let mut parts = line.split_whitespace();
        let (Some(hash), Some(name)) = (parts.next(), parts.next()) else {
            continue;
        };
        if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) && name.ends_with(suffix) {
            return Some((name.to_owned(), hash.to_ascii_lowercase()));
        }
    }
    None
}

/// Returns the cached managed `node` binary if fresh, otherwise downloads & SHA-256 verifies it.
pub async fn ensure(http: &reqwest::Client, data_dir: &Path) -> anyhow::Result<PathBuf> {
    let suffix = archive_suffix().ok_or_else(|| anyhow::anyhow!("unsupported platform for Node.js fallback"))?;
    let node_dir = data_dir.join("node");
    let cached = find_cached_bin(&node_dir);
    if let Some(ref bin) = cached {
        let fresh = std::fs::metadata(bin)
            .and_then(|m| m.modified())
            .is_ok_and(|t| SystemTime::now().duration_since(t).unwrap_or_default() < MAX_AGE);
        if fresh {
            return Ok(bin.clone());
        }
    }

    let shasums = http
        .get(format!("{BASE_URL}/SHASUMS256.txt"))
        .timeout(Duration::from_secs(20))
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let (filename, expected_sha256) =
        pick_from_shasums(&shasums, suffix).ok_or_else(|| anyhow::anyhow!("no Node.js archive matching {suffix} in SHASUMS256.txt"))?;

    log::info!("downloading Node.js fallback ({filename})");
    let bytes = http
        .get(format!("{BASE_URL}/{filename}"))
        .timeout(Duration::from_secs(180))
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    anyhow::ensure!(bytes.len() > 5_000_000, "{filename} download looks truncated ({} bytes)", bytes.len());

    let actual_sha256: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    anyhow::ensure!(
        actual_sha256 == expected_sha256,
        "{filename} SHA-256 mismatch: expected {expected_sha256}, got {actual_sha256}"
    );

    let stem = filename
        .strip_suffix(".tar.gz")
        .or_else(|| filename.strip_suffix(".zip"))
        .unwrap_or(&filename)
        .to_owned();
    let dest_dir = node_dir.clone();
    tokio::task::spawn_blocking(move || -> anyhow::Result<PathBuf> {
        let _ = std::fs::remove_dir_all(&dest_dir);
        std::fs::create_dir_all(&dest_dir)?;
        let archive = dest_dir.join(&filename);
        std::fs::write(&archive, &bytes)?;
        let tar_bin = if cfg!(windows) {
            std::env::var_os("SystemRoot")
                .map(|r| PathBuf::from(r).join("System32").join("tar.exe"))
                .filter(|p| p.is_file())
                .unwrap_or_else(|| PathBuf::from("tar.exe"))
        } else {
            PathBuf::from("tar")
        };
        let mut cmd = Command::new(tar_bin);
        cmd.arg("-xf").arg(&archive).arg("-C").arg(&dest_dir);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let status = cmd.status()?;
        let _ = std::fs::remove_file(&archive);
        anyhow::ensure!(status.success(), "failed to extract {filename}");
        let bin = dest_dir.join(binary_relpath(&stem));
        anyhow::ensure!(bin.is_file(), "extracted Node.js binary missing at {}", bin.display());
        Ok(bin)
    })
    .await?
}

fn find_cached_bin(node_dir: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(node_dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let bin = if cfg!(windows) {
            path.join("node.exe")
        } else {
            path.join("bin").join("node")
        };
        if bin.is_file() {
            return Some(bin);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_matching_shasum_entry() {
        let sample = "\
e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  node-v22.14.0-linux-x64.tar.gz
0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  node-v22.14.0-win-x64.zip
";
        let picked = pick_from_shasums(sample, "-win-x64.zip").unwrap();
        assert_eq!(picked.0, "node-v22.14.0-win-x64.zip");
        assert_eq!(
            picked.1,
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        );
        assert!(pick_from_shasums(sample, "-darwin-arm64.tar.gz").is_none());
    }
}
