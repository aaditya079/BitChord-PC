//! The Google and Spotify sign-in windows, uploading songs to the account, and the
//! local music files picked (or dropped) for the Library's Uploads page.

use std::sync::atomic::Ordering;

use crate::backend::Req;

use super::App;

impl App {
    /// Open the system file picker for songs to upload; it runs on its own thread.
    pub(super) fn pick_uploads(&self, ctx: &egui::Context) {
        let (slot, ctx) = (self.picked_uploads.clone(), ctx.clone());
        std::thread::spawn(move || {
            let files = rfd::FileDialog::new().set_title("Upload music").add_filter("Audio", UPLOAD_EXTS).pick_files();
            if let Some(files) = files {
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(files);
                ctx.request_repaint();
            }
        });
    }

    pub(super) fn upload_files(&mut self, files: Vec<std::path::PathBuf>) {
        let (ok, skipped): (Vec<_>, Vec<_>) = files.into_iter().partition(|f| {
            f.extension().and_then(|e| e.to_str()).is_some_and(|e| UPLOAD_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        });
        if !self.logged_in {
            self.toast("Sign in to upload music");
        } else if ok.is_empty() {
            if !skipped.is_empty() {
                self.toast("YouTube Music only takes MP3, M4A, FLAC, OGG and WMA files");
            }
        } else {
            self.toast(if ok.len() == 1 { "Uploading 1 song…".to_owned() } else { format!("Uploading {} songs…", ok.len()) });
            self.backend.request(Req::Upload(ok));
        }
    }

    /// Open the system file picker for local music. The files are read in (their tags
    /// and lengths) on the picker's own thread, so a big pick never holds a frame.
    pub(super) fn pick_local(&self, ctx: &egui::Context) {
        let (ctx, added) = (ctx.clone(), self.local_added.clone());
        std::thread::spawn(move || {
            if let Some(files) = rfd::FileDialog::new().set_title("Add local music").add_filter("Audio", LOCAL_EXTS).pick_files() {
                *added.lock().unwrap_or_else(|e| e.into_inner()) = Some(crate::local::add(files));
                ctx.request_repaint();
            }
        });
    }

    /// The same for a whole folder: every audio file right in it (a folder a level deep
    /// says "this album"; walking a whole disk is what the file manager is for).
    pub(super) fn pick_local_folder(&self, ctx: &egui::Context) {
        let (ctx, added) = (ctx.clone(), self.local_added.clone());
        std::thread::spawn(move || {
            if let Some(dir) = rfd::FileDialog::new().set_title("Add a folder of music").pick_folder() {
                let count = crate::local::add_folder_recursive(&dir);
                *added.lock().unwrap_or_else(|e| e.into_inner()) = Some(count);
                ctx.request_repaint();
            }
        });
    }

    /// Files dropped on the window: local music, read in on their own thread. They play
    /// from where they are — which is what dropping them in asks for, and what keeps a
    /// FLAC a FLAC rather than a YouTube Music upload of one.
    pub(super) fn add_local(&self, ctx: &egui::Context, files: Vec<std::path::PathBuf>) {
        let (ctx, added) = (ctx.clone(), self.local_added.clone());
        std::thread::spawn(move || {
            let mut all_files = Vec::new();
            for f in files {
                if f.is_dir() {
                    crate::local::scan_dir_recursive(&f, &mut all_files);
                } else if f.is_file() {
                    all_files.push(f);
                }
            }
            *added.lock().unwrap_or_else(|e| e.into_inner()) = Some(crate::local::add(all_files));
            ctx.request_repaint();
        });
    }

    /// The local-add toast, set by whichever thread finished reading files in.
    pub(super) fn take_local_added(&self) -> Option<usize> {
        self.local_added.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    pub(super) fn start_spotify_sign_in(&self, ctx: &egui::Context) {
        let xfer = self.transfer.clone();
        if xfer.signing_in.swap(true, Ordering::Relaxed) {
            return;
        }
        let (backend, ctx) = (self.backend.clone(), ctx.clone());
        crate::login::spawn(crate::login::Site::Spotify, xfer.spotify_profile(), move |outcome| {
            match outcome {
                crate::login::Outcome::Cookie(c) => xfer.set_cookie(Some(c), &backend),
                // A token is the Discord window's outcome; this one never returns one.
                crate::login::Outcome::Token(_) => {}
                crate::login::Outcome::Cancelled => {}
                crate::login::Outcome::Failed(e) => backend.report_error(format!("Spotify sign-in window failed: {e}")),
            }
            xfer.signing_in.store(false, Ordering::Relaxed);
            ctx.request_repaint();
        });
    }

    pub(super) fn start_sign_in(&self, ctx: &egui::Context) {
        if self.signing_in.swap(true, Ordering::Relaxed) {
            return;
        }
        let (backend, busy, ctx) = (self.backend.clone(), self.signing_in.clone(), ctx.clone());
        crate::login::spawn(crate::login::Site::Google, self.backend.login_profile(), move |outcome| {
            match outcome {
                crate::login::Outcome::Cookie(c) => backend.request(Req::SetCookie(c)),
                // A token is the Discord window's outcome; this one never returns one.
                crate::login::Outcome::Token(_) => {}
                crate::login::Outcome::Cancelled => {}
                crate::login::Outcome::Failed(e) => backend.report_error(format!("Sign-in window failed: {e}")),
            }
            busy.store(false, Ordering::Relaxed);
            ctx.request_repaint();
        });
    }
}

/// Parse YouTube Music cookies imported from a user's default browser.
/// Accepts either a raw `Cookie:` header value or a Netscape `cookies.txt` file
/// (keeping `#HttpOnly_` entries for `youtube.com` domains). Strips control characters
/// from cookie names/values and requires `SAPISID` or `__Secure-3PAPISID`.
pub(super) fn parse_browser_cookies(raw: &str) -> anyhow::Result<String> {
    let clean = |s: &str| s.chars().filter(|c| !matches!(c, '\r' | '\n' | '\t' | '\0')).collect::<String>();
    let is_youtube_domain = |d: &str| {
        let d = d.trim_start_matches('.').to_ascii_lowercase();
        d == "youtube.com" || d.ends_with(".youtube.com")
    };
    let trimmed = raw.trim();
    anyhow::ensure!(!trimmed.is_empty(), "paste a Cookie header or import a cookies.txt file");

    let mut pairs: Vec<(String, String)> = Vec::new();
    let looks_netscape = trimmed.starts_with("# Netscape HTTP Cookie File")
        || trimmed.lines().any(|l| {
            let l = l.strip_prefix("#HttpOnly_").unwrap_or(l);
            !l.starts_with('#') && l.split('\t').count() >= 7
        });

    if looks_netscape {
        for line in trimmed.lines() {
            let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() < 7 || !is_youtube_domain(fields[0]) {
                continue;
            }
            let name = clean(fields[5].trim());
            let val = clean(fields[6].trim());
            if !name.is_empty() {
                pairs.push((name, val));
            }
        }
        anyhow::ensure!(!pairs.is_empty(), "no youtube.com cookies found in cookies.txt");
    } else {
        let header = trimmed
            .strip_prefix("Cookie:")
            .or_else(|| trimmed.strip_prefix("cookie:"))
            .unwrap_or(trimmed);
        for kv in header.split(';') {
            if let Some((k, v)) = kv.trim().split_once('=') {
                let k = clean(k.trim());
                let v = clean(v.trim());
                if !k.is_empty() {
                    pairs.push((k, v));
                }
            }
        }
        anyhow::ensure!(!pairs.is_empty(), "no name=value cookies found");
    }

    let has_auth = pairs.iter().any(|(k, v)| (k == "SAPISID" || k == "__Secure-3PAPISID") && !v.is_empty());
    anyhow::ensure!(
        has_auth,
        "missing SAPISID cookie — make sure you are signed in to music.youtube.com in your browser"
    );

    Ok(pairs.into_iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; "))
}

#[cfg(test)]
mod tests {
    use super::parse_browser_cookies;

    #[test]
    fn parses_raw_cookie_header_and_strips_controls() {
        let raw = "Cookie: SAPISID=abc\r\n123; HSID=xyz;\tSID=qwe";
        let got = parse_browser_cookies(raw).unwrap();
        assert_eq!(got, "SAPISID=abc123; HSID=xyz; SID=qwe");
    }

    #[test]
    fn parses_netscape_cookies_txt_including_httponly() {
        let txt = "# Netscape HTTP Cookie File\n\
                   .example.com\tTRUE\t/\tTRUE\t0\tOTHER\t1\n\
                   #HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t2147483647\t__Secure-3PSID\tsecret\n\
                   .youtube.com\tTRUE\t/\tTRUE\t2147483647\tSAPISID\ttok123\n";
        let got = parse_browser_cookies(txt).unwrap();
        assert_eq!(got, "__Secure-3PSID=secret; SAPISID=tok123");
    }

    #[test]
    fn rejects_missing_sapisid() {
        let err = parse_browser_cookies("HSID=abc; SID=def").unwrap_err();
        assert!(err.to_string().contains("SAPISID"));
    }
}

/// File types YouTube Music accepts for upload.
const UPLOAD_EXTS: &[&str] = &["mp3", "m4a", "flac", "ogg", "wma"];

/// What local music plays (see [`crate::local`]): the audio rodio opens, which is one
/// list shorter than YouTube Music's — nothing here decodes WMA.
const LOCAL_EXTS: &[&str] = &["mp3", "m4a", "mp4", "m4b", "aac", "flac", "ogg", "oga", "wav", "webm", "mka", "mkv"];
