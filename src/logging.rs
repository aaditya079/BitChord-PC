//! File logging on every platform, for reports that come in after the fact.
//!
//! The app writes `bitchord.log` beside its settings (see `data_dir`), keeping the
//! previous run as `bitchord.prev.log` — the run that crashed is the interesting one,
//! and it must survive the relaunch. Warnings and errors land there from every part
//! of the app, panics included, so a silent "it just disappeared" report comes with
//! evidence. The sign-in webview children log to their own file, since they are
//! separate processes that outlive the user's patience for watching them.
//!
//! `RUST_LOG` (or `YTM_DEFAULT_LOG` for a test build) picks the filter as usual;
//! `YTM_LOG=<path>` sends the main log somewhere else instead.

use std::io::Write;
use std::path::{Path, PathBuf};

/// Where and how the logger writes.
enum Kind {
    /// The main app: rotate the last run's log aside and start a fresh one.
    Main,
    /// A webview child (`login` / `spotify` / `turnstile`): append to its own file.
    Child(&'static str),
    /// A dev run with `YTM_LOG=<path>`: exactly there, no rotation.
    Dev(PathBuf),
}

/// Replace occurrences of the user's home directory path in `msg` with `~`,
/// handling both `/` and `\` separators cleanly without partial username matches.
pub fn scrub_home(msg: &str, home: Option<&str>) -> String {
    let Some(home) = home else {
        return msg.to_string();
    };
    let trimmed = home.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return msg.to_string();
    }
    let slash = trimmed.replace('\\', "/");
    let backslash = trimmed.replace('/', "\\");
    let mut out = replace_path_prefix(msg, &backslash);
    if slash != backslash {
        out = replace_path_prefix(&out, &slash);
    }
    out
}

fn replace_path_prefix(msg: &str, pat: &str) -> String {
    let pat_len = pat.len();
    if pat_len == 0 || msg.len() < pat_len {
        return msg.to_string();
    }
    let mut out = String::with_capacity(msg.len());
    let mut rest = msg;
    while let Some(pos) = rest.find(pat) {
        let after = &rest[pos + pat_len..];
        let boundary_ok = match after.chars().next() {
            None => true,
            Some(c) => !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.'),
        };
        if boundary_ok {
            out.push_str(&rest[..pos]);
            out.push('~');
        } else {
            out.push_str(&rest[..pos + pat_len]);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Log to `dir/bitchord.log`, with the last run kept beside it as `.prev.log`.
pub fn init(dir: &Path) {
    // Dev hook: YTM_LOG=<path> logs there (test runs beside a running copy).
    if let Some(path) = std::env::var_os("YTM_LOG") {
        setup(dir, Kind::Dev(path.into()));
    } else {
        setup(dir, Kind::Main);
    }
}

/// Log to `dir/bitchord-<tag>.log` (appended across runs), for a child process.
pub fn init_child(dir: &Path, tag: &'static str) {
    setup(dir, Kind::Child(tag));
}

fn setup(dir: &Path, kind: Kind) {
    // Where this run's log goes, and what to say about it in the banner.
    let (file, path_note) = match &kind {
        Kind::Main => {
            let _ = std::fs::create_dir_all(dir);
            let path = dir.join("bitchord.log");
            // The last run's log too: reopening the app after a problem would otherwise
            // wipe it. Held open by nobody (single instance) — but a copy frozen from an
            // earlier crash may still have it, and then this run simply starts fresh.
            let _ = std::fs::rename(&path, dir.join("bitchord.prev.log"));
            match std::fs::File::create(&path) {
                Ok(f) => (Some(f), path.display().to_string()),
                Err(e) => (None, format!("nowhere (couldn't create {}: {e})", path.display())),
            }
        }
        Kind::Child(tag) => {
            let _ = std::fs::create_dir_all(dir);
            let path = dir.join(format!("bitchord-{tag}.log"));
            match std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                Ok(f) => (Some(f), path.display().to_string()),
                Err(e) => (None, format!("nowhere (couldn't open {}: {e})", path.display())),
            }
        }
        Kind::Dev(path) => match std::fs::File::create(path) {
            Ok(f) => (Some(f), path.display().to_string()),
            Err(e) => (None, format!("nowhere (couldn't create {}: {e})", path.display())),
        },
    };

    let mut builder = env_logger::Builder::from_env(
        // A test build can be made more talkative: YTM_DEFAULT_LOG=warn,bitchord=debug cargo build.
        // The Discord crate warns on every failed connect, and we retry while Discord is closed,
        // which would bury the rest of the log. Ported from `grapedjuice/ytm-rs` PR #1263 (`30c5290`, carlos).
        env_logger::Env::default().default_filter_or(option_env!("YTM_DEFAULT_LOG").unwrap_or("warn,bitchord=info,discord_rich_presence=error")),
    );
    match file {
        // Debug builds echo to the terminal as well (`cargo run` still talks); release
        // builds have no console on Windows, where writing to stderr just fails quietly.
        Some(f) => builder.target(env_logger::Target::Pipe(Box::new(Tee { file: f, stderr: cfg!(debug_assertions), complained: false }))),
        None => builder.target(env_logger::Target::Stderr),
    };
    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).ok();
    let home_for_fmt = home.clone();
    builder.format(move |buf, record| {
        let raw = format!("{}", record.args());
        let scrubbed = scrub_home(&raw, home_for_fmt.as_deref());
        writeln!(buf, "[{} {} {}] {}", buf.timestamp(), record.level(), record.target(), scrubbed)
    });
    // try_init, not init: a second setup in one process (a test, say) must not
    // take the app down over a logger that is already there.
    let _ = builder.try_init();

    // A panic while the window is up, or while hidden in the tray, used to vanish with
    // the window (release builds have no console): put it in the log before dying.
    let next = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("<unnamed>");
        log::error!("panic on thread {name}: {info}");
        next(info);
    }));

    let args: Vec<String> = std::env::args().map(|a| scrub_home(&a, home.as_deref())).collect();
    log::info!(
        "=== BitChord {} ({}/{}) ===",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    log::info!("log: {path_note}; data: {}", dir.display());
    log::info!("args: {args:?}");
}

/// A log writer that goes to the file, and to stderr as well where that can be seen.
struct Tee {
    file: std::fs::File,
    stderr: bool,
    /// Set after the first failed write, so a full disk is complained about once
    /// instead of once per line.
    complained: bool,
}

impl Write for Tee {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.stderr {
            let _ = std::io::stderr().write_all(buf);
            let _ = std::io::stderr().flush();
        }
        match self.file.write_all(buf).and_then(|_| self.file.flush()) {
            Ok(()) => self.complained = false,
            Err(e) => {
                // Never take the logger down with the file: say it once on stderr.
                if !self.complained {
                    self.complained = true;
                    let _ = std::io::stderr().write_all(format!("bitchord: log file write failed: {e}\n").as_bytes());
                }
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let _ = self.file.flush();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::scrub_home;

    #[test]
    fn scrub_home_replaces_windows_and_posix_paths() {
        let win = Some(r"C:\Users\alice\");
        assert_eq!(
            scrub_home(r"log: C:\Users\alice\AppData\bitchord.log", win),
            r"log: ~\AppData\bitchord.log"
        );
        assert_eq!(
            scrub_home("url: C:/Users/alice/Music/track.flac", win),
            "url: ~/Music/track.flac"
        );
        // Must not match a different user whose name shares the prefix.
        assert_eq!(
            scrub_home(r"other: C:\Users\alice2\file.txt", win),
            r"other: C:\Users\alice2\file.txt"
        );

        let linux = Some("/home/bob");
        assert_eq!(scrub_home("data: /home/bob/.config/bitchord", linux), "data: ~/.config/bitchord");
        assert_eq!(scrub_home("exact: /home/bob", linux), "exact: ~");
        assert_eq!(scrub_home("other: /home/bobby/x", linux), "other: /home/bobby/x");

        let mac = Some("/Users/carol/");
        assert_eq!(scrub_home("path=/Users/carol/Library/Logs", mac), "path=~/Library/Logs");
    }

    #[test]
    fn scrub_home_handles_none_and_root() {
        assert_eq!(scrub_home("/home/bob/x", None), "/home/bob/x");
        assert_eq!(scrub_home("/home/bob/x", Some("")), "/home/bob/x");
        assert_eq!(scrub_home("/home/bob/x", Some("/")), "/home/bob/x");
    }
}
