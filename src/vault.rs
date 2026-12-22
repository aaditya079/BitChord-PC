//! Secrets (the Google and Spotify sign-ins) in the OS credential store: Windows
//! Credential Manager, encrypted to the signed-in Windows user, on macOS the login
//! Keychain, or on Linux the Secret Service (GNOME Keyring, KWallet).
//!
//! A credential holds at most 2,560 bytes and a Google cookie is close to that, so a
//! secret is split over numbered entries: `name`, `name #2`, `name #3`, …
//! Linux without a Secret Service running, a Keychain that refuses, and other
//! systems keep the secret in a file only this user can read, in the data folder.

use std::path::Path;

#[cfg(any(not(windows), test))]
use aes_gcm::aead::{Aead, KeyInit, Payload};
#[cfg(any(not(windows), test))]
use aes_gcm::{Aes256Gcm, Key, Nonce};
#[cfg(any(not(windows), test))]
use hkdf::Hkdf;
#[cfg(any(not(windows), test))]
use sha2::{Digest, Sha256};

const SERVICE: &str = "ytm-rs";

#[cfg(any(not(windows), test))]
const FALLBACK_MAGIC: &[u8; 4] = b"BCV1";
#[cfg(any(not(windows), test))]
const FALLBACK_NONCE_LEN: usize = 12;
#[cfg(any(not(windows), test))]
const FALLBACK_TAG_LEN: usize = 16;
#[cfg(any(not(windows), test))]
const FALLBACK_HEADER_LEN: usize = FALLBACK_MAGIC.len() + FALLBACK_NONCE_LEN;
#[cfg(any(not(windows), test))]
const FALLBACK_HKDF_SALT: &[u8] = b"bitchord-vault-fallback/v1/salt";
#[cfg(any(not(windows), test))]
const FALLBACK_HKDF_INFO: &[u8] = b"bitchord-vault-fallback/v1/key";

/// Fill a 12-byte GCM nonce from the OS CSPRNG. Fails closed (`None`) if unavailable.
#[cfg(any(not(windows), test))]
fn fill_fallback_nonce() -> Option<[u8; FALLBACK_NONCE_LEN]> {
    let mut nonce = [0u8; FALLBACK_NONCE_LEN];
    #[cfg(windows)]
    {
        use windows::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
        if unsafe { BCryptGenRandom(None, &mut nonce, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.is_ok() {
            return Some(nonce);
        }
        None
    }
    #[cfg(unix)]
    {
        use std::io::Read;
        let mut f = std::fs::File::open("/dev/urandom").ok()?;
        f.read_exact(&mut nonce).ok()?;
        Some(nonce)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = &mut nonce;
        None
    }
}

/// Derive a 256-bit at-rest fallback key from machine identity and user ID via SHA-256 + HKDF.
#[cfg(any(not(windows), test))]
pub fn derive_fallback_key(machine_id: &str, uid: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update((machine_id.len() as u64).to_be_bytes());
    hasher.update(machine_id.as_bytes());
    hasher.update((uid.len() as u64).to_be_bytes());
    hasher.update(uid.as_bytes());
    let ikm = hasher.finalize();

    let hk = Hkdf::<Sha256>::new(Some(FALLBACK_HKDF_SALT), &ikm);
    let mut out = [0u8; 32];
    if hk.expand(FALLBACK_HKDF_INFO, &mut out).is_err() {
        return [0u8; 32];
    }
    out
}

/// Encrypt a fallback secret with AES-256-GCM: `b"BCV1"` + 12-byte random nonce + ciphertext.
#[cfg(any(not(windows), test))]
pub fn seal_fallback(key: &[u8; 32], plaintext: &[u8]) -> Option<Vec<u8>> {
    let nonce_bytes = fill_fallback_nonce()?;
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let payload = Payload {
        msg: plaintext,
        aad: FALLBACK_MAGIC,
    };
    let ciphertext = cipher.encrypt(Nonce::from_slice(&nonce_bytes), payload).ok()?;
    let mut out = Vec::with_capacity(FALLBACK_HEADER_LEN + ciphertext.len());
    out.extend_from_slice(FALLBACK_MAGIC);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Some(out)
}

/// Decrypt a `b"BCV1"`-framed AES-256-GCM fallback secret.
#[cfg(any(not(windows), test))]
pub fn open_fallback(key: &[u8; 32], data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < FALLBACK_HEADER_LEN + FALLBACK_TAG_LEN {
        return None;
    }
    if !data.starts_with(FALLBACK_MAGIC) {
        return None;
    }
    let nonce_bytes = &data[FALLBACK_MAGIC.len()..FALLBACK_HEADER_LEN];
    let ciphertext = &data[FALLBACK_HEADER_LEN..];
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let payload = Payload {
        msg: ciphertext,
        aad: FALLBACK_MAGIC,
    };
    cipher.decrypt(Nonce::from_slice(nonce_bytes), payload).ok()
}

/// The credential names for `name`, scoped to the data folder when it isn't the
/// default one (`YTM_DATA_DIR` dev profiles, tests), so those never share or touch
/// the real sign-ins.
fn key(name: &str, data_dir: &Path) -> String {
    let default = directories::ProjectDirs::from("", "", "ytm-rs").map(|d| d.data_dir().to_path_buf());
    if default.as_deref() == Some(data_dir) {
        name.to_owned()
    } else {
        format!("{name} ({})", data_dir.display())
    }
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
mod store {
    /// Credential Manager's limit on one secret. Secrets written in parts are read back
    /// by this size everywhere, so those saved in parts by earlier versions still load.
    const CHUNK: usize = 2560;
    /// How much of a secret one entry holds when written. The Keychain and the Secret
    /// Service have no such limit, and on macOS every entry asks for access on its own
    /// (after each update, since the app is signed ad hoc), so there the whole secret
    /// goes in one entry: one prompt instead of one per part.
    #[cfg(windows)]
    const WRITE_CHUNK: usize = CHUNK;
    #[cfg(not(windows))]
    const WRITE_CHUNK: usize = usize::MAX;
    /// One store operation at a time: writes and deletes from several threads at once
    /// can be lost (stale parts were left behind in testing).
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[cfg(test)]
    pub fn tests_entry(key: &str, part: usize) -> keyring::Entry {
        entry(key, part).unwrap()
    }

    fn entry(key: &str, part: usize) -> keyring::Result<keyring::Entry> {
        let user = if part == 0 { key.to_owned() } else { format!("{key} #{}", part + 1) };
        keyring::Entry::new(super::SERVICE, &user)
    }

    pub fn get(key: &str) -> anyhow::Result<Option<Vec<u8>>> {
        let _one = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for part in 0.. {
            match entry(key, part)?.get_secret() {
                Ok(bytes) => {
                    let full = bytes.len() == CHUNK;
                    out.extend(bytes);
                    if !full {
                        break;
                    }
                }
                Err(keyring::Error::NoEntry) if part == 0 => return Ok(None),
                Err(keyring::Error::NoEntry) => break,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(Some(out))
    }

    pub fn set(key: &str, secret: &[u8]) -> anyhow::Result<()> {
        let _one = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // A secret of an exact multiple of CHUNK ends with an empty part, so reading knows
        // where it stops. Written whole (WRITE_CHUNK), one of exactly CHUNK bytes makes the
        // reader look for a second part, which isn't there: `delete_from` below removes
        // any an earlier version left.
        let mut parts: Vec<&[u8]> = secret.chunks(WRITE_CHUNK).collect();
        if (WRITE_CHUNK == CHUNK && secret.len().is_multiple_of(CHUNK)) || secret.is_empty() {
            parts.push(&[]);
        }
        // Snapshot existing chunks so a mid-write failure never leaves mixed old+new chunks.
        let mut backup = Vec::new();
        for p in 0.. {
            match entry(key, p)?.get_secret() {
                Ok(b) => {
                    let full = b.len() == CHUNK;
                    backup.push(b);
                    if !full {
                        break;
                    }
                }
                Err(keyring::Error::NoEntry) => break,
                Err(_) => break,
            }
        }
        for (i, part) in parts.iter().enumerate() {
            if let Err(e) = entry(key, i)?.set_secret(part) {
                for (bi, prev) in backup.iter().enumerate() {
                    let _ = entry(key, bi).and_then(|ent| ent.set_secret(prev));
                }
                let _ = delete_from(key, backup.len());
                return Err(e.into());
            }
        }
        delete_from(key, parts.len())
    }

    pub fn delete(key: &str) -> anyhow::Result<()> {
        let _one = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        delete_from(key, 0)
    }

    /// Delete parts `first..` (left over from a longer secret).
    fn delete_from(key: &str, first: usize) -> anyhow::Result<()> {
        for part in first.. {
            match entry(key, part)?.delete_credential() {
                Ok(()) => {}
                Err(keyring::Error::NoEntry) => break,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod file {
    use std::path::{Path, PathBuf};

    /// No store here: the secret is an AES-256-GCM encrypted file named after its key,
    /// in the data folder. Legacy plaintext files are still read transparently.
    fn path(key: &str, dir: &Path) -> PathBuf {
        let safe: String = key.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        dir.join(format!("{safe}.secret"))
    }

    #[cfg(target_os = "macos")]
    fn macos_platform_uuid() -> Option<String> {
        let out = std::process::Command::new("/usr/sbin/ioreg")
            .args(["-rd1", "-c", "IOPlatformExpertDevice"])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        text.lines().find_map(|line| {
            let (_, rest) = line.split_once("\"IOPlatformUUID\"")?;
            let (_, val) = rest.split_once('=')?;
            let uuid = val.trim().trim_matches('"').trim();
            (!uuid.is_empty()).then(|| uuid.to_owned())
        })
    }

    fn machine_fallback_key() -> [u8; 32] {
        #[cfg(target_os = "macos")]
        let platform_id = macos_platform_uuid();
        #[cfg(not(target_os = "macos"))]
        let platform_id: Option<String> = None;

        let machine_id = platform_id
            .or_else(|| {
                std::fs::read_to_string("/etc/machine-id")
                    .or_else(|_| std::fs::read_to_string("/var/lib/dbus/machine-id"))
                    .ok()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| {
                std::env::var("HOSTNAME")
                    .or_else(|_| std::env::var("USER"))
                    .unwrap_or_default()
            });
        #[cfg(unix)]
        let uid = unsafe { libc::geteuid() }.to_string();
        #[cfg(not(unix))]
        let uid = String::new();
        super::derive_fallback_key(&machine_id, &uid)
    }

    pub fn get(key: &str, dir: &Path) -> anyhow::Result<Option<Vec<u8>>> {
        match std::fs::read(path(key, dir)) {
            Ok(b) if b.starts_with(super::FALLBACK_MAGIC) => {
                let k = machine_fallback_key();
                super::open_fallback(&k, &b)
                    .map(Some)
                    .ok_or_else(|| anyhow::anyhow!("failed to decrypt fallback secret"))
            }
            // Transparently read legacy plaintext files so existing sessions migrate on next write.
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn set(key: &str, dir: &Path, secret: &[u8]) -> anyhow::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let k = machine_fallback_key();
        let sealed = super::seal_fallback(&k, secret)
            .ok_or_else(|| anyhow::anyhow!("failed to encrypt fallback secret"))?;
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path(key, dir))?;
        Ok(f.write_all(&sealed)?)
    }

    pub fn delete(key: &str, dir: &Path) -> anyhow::Result<()> {
        match std::fs::remove_file(path(key, dir)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

/// The store everywhere but Windows: the Keychain on macOS or the Secret Service on
/// Linux when one answers, otherwise the file in `dir`.
#[cfg(not(windows))]
mod either {
    use std::path::Path;

    pub fn get(key: &str, dir: &Path) -> anyhow::Result<Option<Vec<u8>>> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        match super::store::get(key) {
            Ok(Some(s)) => return Ok(Some(s)),
            Ok(None) => {}
            Err(e) => log::debug!("credential store unavailable: {e:#}"),
        }
        super::file::get(key, dir)
    }

    pub fn set(key: &str, dir: &Path, secret: &[u8]) -> anyhow::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        match super::store::set(key, secret) {
            // Saved in the keyring: drop any copy an earlier run left in a file.
            Ok(()) => return super::file::delete(key, dir),
            Err(e) => log::info!("no credential store, keeping {key:?} in a file: {e:#}"),
        }
        super::file::set(key, dir, secret)
    }

    pub fn delete(key: &str, dir: &Path) -> anyhow::Result<()> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Err(e) = super::store::delete(key) {
            log::debug!("credential store unavailable: {e:#}");
        }
        super::file::delete(key, dir)
    }
}

#[cfg(not(windows))]
use either as backend;

/// Windows has only the Credential Manager; the data folder is just part of the key.
#[cfg(windows)]
mod backend {
    use std::path::Path;

    pub fn get(key: &str, _dir: &Path) -> anyhow::Result<Option<Vec<u8>>> {
        super::store::get(key)
    }
    pub fn set(key: &str, _dir: &Path, secret: &[u8]) -> anyhow::Result<()> {
        super::store::set(key, secret)
    }
    pub fn delete(key: &str, _dir: &Path) -> anyhow::Result<()> {
        super::store::delete(key)
    }
}

/// The secret saved under `name`, if any.
pub fn get(name: &str, data_dir: &Path) -> Option<Vec<u8>> {
    backend::get(&key(name, data_dir), data_dir).unwrap_or_else(|e| {
        log::warn!("couldn't read {name} from the credential store: {e:#}");
        None
    })
}

pub fn set(name: &str, data_dir: &Path, secret: &[u8]) -> anyhow::Result<()> {
    backend::set(&key(name, data_dir), data_dir, secret)
}

pub fn delete(name: &str, data_dir: &Path) {
    if let Err(e) = backend::delete(&key(name, data_dir), data_dir) {
        log::warn!("couldn't delete {name} from the credential store: {e:#}");
    }
}

#[cfg(test)]
mod fallback_tests {
    use super::*;

    #[test]
    fn derive_key_is_deterministic_and_domain_separated() {
        let k1 = derive_fallback_key("machine-a", "1000");
        let k2 = derive_fallback_key("machine-a", "1000");
        assert_eq!(k1, k2);
        assert_ne!(k1, derive_fallback_key("machine-b", "1000"));
        assert_ne!(k1, derive_fallback_key("machine-a", "1001"));
        assert_ne!(derive_fallback_key("ab", "c"), derive_fallback_key("a", "bc"));
    }

    #[test]
    fn seal_open_round_trip_and_unique_nonces() {
        let key = derive_fallback_key("test-machine", "42");
        for len in [0, 1, 16, 256, 4096] {
            let plain: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let s1 = seal_fallback(&key, &plain).unwrap();
            let s2 = seal_fallback(&key, &plain).unwrap();
            assert!(s1.starts_with(b"BCV1"));
            assert_ne!(s1, s2, "random nonces must produce distinct ciphertexts");
            assert_eq!(open_fallback(&key, &s1).unwrap(), plain);
            assert_eq!(open_fallback(&key, &s2).unwrap(), plain);
        }
    }

    #[test]
    fn open_rejects_tamper_wrong_key_and_truncation() {
        let key = derive_fallback_key("test-machine", "42");
        let wrong = derive_fallback_key("other-machine", "42");
        let sealed = seal_fallback(&key, b"super-secret-cookie").unwrap();

        assert!(open_fallback(&wrong, &sealed).is_none());
        assert!(open_fallback(&key, &[]).is_none());
        assert!(open_fallback(&key, b"BCV1").is_none());
        assert!(open_fallback(&key, &sealed[..sealed.len() - 1]).is_none());

        // Flip header byte.
        let mut bad_hdr = sealed.clone();
        bad_hdr[3] ^= 1;
        assert!(open_fallback(&key, &bad_hdr).is_none());

        // Flip nonce byte.
        let mut bad_nonce = sealed.clone();
        bad_nonce[6] ^= 0x80;
        assert!(open_fallback(&key, &bad_nonce).is_none());

        // Flip ciphertext/tag byte.
        let mut bad_ct = sealed.clone();
        let last = bad_ct.len() - 1;
        bad_ct[last] ^= 0x01;
        assert!(open_fallback(&key, &bad_ct).is_none());
    }
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn round_trip_across_chunks() {
        let key = &format!("ytm-rs vault test {}", std::process::id());
        for len in [0, 10, 2560, 2561, 6000, 100] {
            let secret: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            super::store::set(key, &secret).unwrap();
            assert_eq!(super::store::get(key).unwrap().unwrap(), secret, "{len} bytes");
        }
        super::store::delete(key).unwrap();
        assert!(super::store::get(key).unwrap().is_none());
    }
}

#[cfg(all(test, windows))]
mod stress {
    #[test]
    #[ignore]
    fn parallel_stress() {
        let pid = std::process::id();
        let handles: Vec<_> = (0..4)
            .map(|t| {
                std::thread::spawn(move || {
                    for round in 0..15 {
                        let key = format!("ytm-rs stress {pid} {t}");
                        super::store::set(&key, &vec![7u8; 6000]).unwrap();
                        super::store::set(&key, &[7u8; 100]).unwrap();
                        assert_eq!(super::store::get(&key).unwrap().unwrap().len(), 100, "round {round}");
                        super::store::delete(&key).unwrap();
                        for part in 0..3 {
                            assert!(matches!(super::store::tests_entry(&key, part).get_secret(), Err(keyring::Error::NoEntry)), "thread {t} round {round} part {part} left");
                        }
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod unix_tests {
    #[test]
    fn round_trip_in_keyring_or_file() {
        let dir = std::env::temp_dir().join(format!("ytm-rs-vault-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for len in [0, 10, 2560, 2561, 6000, 100] {
            let secret: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            super::set("test", &dir, &secret).unwrap();
            assert_eq!(super::get("test", &dir).unwrap(), secret, "{len} bytes");
        }
        let in_keyring = super::store::get(&super::key("test", &dir)).ok().flatten().is_some();
        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).collect();
        // Exactly one copy: in the keyring, or in an owner-only file.
        if in_keyring {
            assert!(files.is_empty(), "keyring secret also left in a file");
        } else {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(files.len(), 1);
            assert_eq!(files[0].metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        eprintln!("stored in {}", if in_keyring { "the credential store" } else { "a file" });
        super::delete("test", &dir);
        assert!(super::get("test", &dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A secret an earlier version saved in parts still loads, and the next save puts it
    /// in one entry and removes the old parts.
    #[test]
    fn parts_from_earlier_versions() {
        let key = &format!("ytm-rs vault parts test {}", std::process::id());
        let old: Vec<u8> = (0..2660).map(|i| (i % 251) as u8).collect();
        let (first, second) = old.split_at(2560);
        let part = |i| super::store::tests_entry(key, i);
        if part(0).set_secret(first).is_err() {
            eprintln!("no credential store here, skipped");
            return;
        }
        part(1).set_secret(second).unwrap();
        assert_eq!(super::store::get(key).unwrap().unwrap(), old);
        let new = vec![7u8; 3000];
        super::store::set(key, &new).unwrap();
        assert_eq!(super::store::get(key).unwrap().unwrap(), new);
        assert!(matches!(part(1).get_secret(), Err(keyring::Error::NoEntry)), "old second part left");
        super::store::delete(key).unwrap();
        assert!(super::store::get(key).unwrap().is_none());
    }
}
