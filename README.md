<div align="center">
  <h1>BitChord PC — Lightweight Native Rust Fork</h1>
  <p><strong>A blazing fast, native YouTube Music &amp; Hi-Res desktop client — built in Rust.</strong></p>
  <p>Immediate-mode GPU GUI (<code>egui</code>) + lock-free native audio pipeline (<code>rodio</code> / <code>cpal</code> / <code>WASAPI Exclusive</code>) at ~42 MB idle RAM. Embedded system WebView2/WebKit is isolated strictly for OAuth sign-ins.</p>

  <p>
    <a href="https://github.com/aaditya079/BitChord-PC/releases/latest"><img src="https://img.shields.io/github/v/release/aaditya079/BitChord-PC?style=flat-square&color=a855f7&labelColor=0d1117" alt="Latest release"></a>
    <img src="https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-333?style=flat-square&labelColor=0d1117" alt="Platforms">
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0-blue?style=flat-square&labelColor=0d1117" alt="License: GPL-3.0"></a>
    <a href="https://ko-fi.com/fw_aadi"><img src="https://img.shields.io/badge/Ko--fi-Support-FF5E5B?style=flat-square&logo=ko-fi&logoColor=white&labelColor=0d1117" alt="Support on Ko-fi"></a>
  </p>

  <p>
    <a href="https://github.com/aaditya079/BitChord-PC/releases/latest">Download (Rust Fork)</a> ·
    <a href="https://github.com/TeamBitChord/BitChord-PC/releases/latest">Official BitChord PC Release</a> ·
    <a href="https://app.bitchord-pc.workers.dev/">Website</a> ·
    <a href="#features">Features</a> ·
    <a href="#installation">Installation</a> ·
    <a href="#performance-benchmarks">Benchmarks</a> ·
    <a href="#security">Security</a> ·
    <a href="CHANGELOG.md">Changelog</a>
  </p>
</div>

> [!NOTE]
> **Looking for the official BitChord for PC app?**
> This repository (`aaditya079/BitChord-PC`) is the **lightweight native Rust fork** (`egui` + `rodio`).
> The official BitChord for PC repository and releases live at **[TeamBitChord/BitChord-PC](https://github.com/TeamBitChord/BitChord-PC)** ([Latest Official Release](https://github.com/TeamBitChord/BitChord-PC/releases/latest)).

> [!IMPORTANT]
> BitChord is an independent open-source project and is not affiliated with, endorsed by, or connected to YouTube, Google, Spotify, or Apple.
> Use it at your own discretion.

---

## Screenshots

<table>
  <tr>
    <td width="50%"><img src="docs/readme/screenshot-2.jpg" alt="Home view with Pick back up carousel, Recently played shelves, and floating player bar"></td>
    <td width="50%"><img src="docs/readme/screenshot-3.jpg" alt="New view with New releases, Charts, and live ambient background"></td>
  </tr>
  <tr>
    <td align="center"><b>Home</b> — Pick back up carousel, shelves, floating player bar &amp; live lyric pill</td>
    <td align="center"><b>New &amp; Charts</b> — new releases, charts &amp; dynamic ambient glow</td>
  </tr>
  <tr>
    <td colspan="2"><img src="docs/readme/screenshot-1.jpg" alt="Full Now Playing view with artwork, synced lyrics, spectrum visualizer and controls" width="100%"></td>
  </tr>
  <tr>
    <td colspan="2" align="center"><b>Now Playing</b> — full artwork backdrop, synced lyrics, live spectrum &amp; playback controls</td>
  </tr>
</table>

---

## Features

### Native Audio Engine & Audiophile DSP
- **Lock-Free Audio Output (`cpal` + `rtrb`) & WASAPI Exclusive Auto Sample-Rate Switching** — zero-allocation SPSC ring-buffer output on the OS real-time audio callback, true Windows `IAudioClient` exclusive mode (`AUDCLNT_SHAREMODE_EXCLUSIVE`), automatic DAC sample-rate negotiation matching the source first (`44.1 / 48 / 88.2 / 96 / 176.4 / 192 kHz`, zero Windows mixer resampling), high-resolution waitable timer pacing, and automatic idle parking when paused.
- **AutoEq `.txt` Parametric EQ Import & Per-Device Profiles** — import standard AutoEq `.txt` headphone correction profiles directly from **Settings › Equalizer → Import AutoEq** (`Preamp`, `PK`/`LSC`/`HSC` filters mapped cleanly to the 10-band biquad EQ), with automatic profile recall per audio output device and `NaN`-safe gain clamping.
- **Sample-Accurate Gapless Playback & SweetFades Automix** — pre-armed `QueueNext` handoff, RMS-tail early Automix triggers, soft peak limiter, and smooth crossfades.
- **BS2B Headphone Crossfeed & True-Peak EBU R128 Loudness** — 700 Hz / 4.5 dB Bauer stereophonic-to-binaural filter, ITU-R BS.1770-4 K-weighted LUFS measurement, `REPLAYGAIN_TRACK_GAIN` parsing, and ceiling-safe true-peak normalization (`normalized_gain_db`).
- **16-Band Live Spectrum Visualizer** — real-time off-thread FFT spectrum in Now Playing (`0%` CPU when hidden).

### Streaming, Hi-Res & Self-Hosted Sources
- **YouTube Music, Natively** — search, browse, albums, playlists, artist pages, radio, mixes, charts, Library, drag-and-drop playlist track reordering, and an **Add songs** search modal.
- **Lossless / Hi-Res Lossless / Dolby Atmos** — concurrent resolution across configured hi-res addons, Monochrome mirrors, and JioSaavn, with `X-BitChord-Token` / `X-BitChord-Proof` HMAC-SHA256 attestation support and instant YouTube fallback.
- **Subsonic / Navidrome Client** — native salted-MD5 v1.16.1 REST integration (`ping`, `search3`, `stream`, `getCoverArt`) in **Settings › General › Connections**, with HTTPS enforcement outside loopback/LAN.
- **Unified Smart Source Router** — pure source-ranking engine (`src/smart_router.rs`) ordering Local FLAC → Subsonic lossless → Hi-Res addon → Local lossy → Subsonic lossy → YouTube with duration-mismatch guards.
- **Resilient Playback & Sandboxed QuickJS** — embedded `rquickjs` challenge solver + capability-scoped `eval_sandboxed_transform` plugin API (1 MiB stack, 16 MiB heap limit, strict interrupt timeout, no fs/net globals), two-pass `try_seek` sync for mid-song lossless upgrades, bounded DASH MPD parsing, and anti-403 stream renewal.
- **Offline Downloads, `.lrc` Export & Local Music** — batch download albums/playlists with embedded artwork/tags, automatic `.lrc` lyrics sidecar export, and streamed local playback (`.flac`, `.mp3` with pure-Rust ID3v2 tag/cover reader, `.m4a`, `.opus`, `.wav`, etc.) from `Music/BitChord`.

### Phone Linking, Casting & Remote Control
- **BitChord Mobile Connect (v1)** — encrypted P-256 ECDH + HKDF-SHA256 + AES-256-GCM pairing and Spotify-style two-way playback/queue handoff (**Send to Phone** / **Take Back to PC**) with BitChord Android over mDNS (`_bitchord._tcp.local.`), manual `IP:port`, automatic OS default-gateway probing for mobile hotspots/USB tethering, wake-from-sleep rescan, 10s Ping/Pong keepalive with NTP-style `ClockSync` RTT/offset estimation, and windowed queue sync (`20` behind / `150` ahead).
- **Cross Control Web Remote** — hardened LAN web remote (`http://<ip>:7474`) with QR code pairing, exact `host:port` WebSocket `Origin` validation (CSWSH protection), JSON-body PIN exchange (`POST /connect/pair`), bearer-token auth, play/pause/seek/volume/mute sync, and **Up Next** queue management.
- **LAN Cast Discovery & Listen Together** — pure-`std` mDNS discovery for Chromecast and AirPlay targets, plus synced Jam / Party rooms.

### Windows & Desktop Integration
- **Transparent Always-On-Top Desktop Lyrics** — standalone resizable borderless lyrics window with click-through lock, working Close/Lock vector pills, smooth word/syllable karaoke sweep with soft white bloom glow, and true background transparency (`WS_EX_LAYERED` + `LWA_COLORKEY` on Windows 11 — no dark frosted box).
- **Windows Taskbar Thumbnail Toolbar** — live `ITaskbarList3` **Shuffle / Previous / Play-Pause / Next / Repeat** buttons in the taskbar hover preview with light/dark theme-aware vector glyphs.
- **Rich Mini-Player Tray Popup** — left-click the tray icon while hidden to toggle a frameless bottom-right mini-player popover with cover art, seek bar, Like, and transport controls (double-click restores the main window).
- **Working-Set Trim on Minimize/Tray** — reclaims unused Windows UI/texture memory pages (`SetProcessWorkingSetSizeEx`) on hide/minimize while audio continues uninterrupted.
- **Global Hotkeys & Media Keys** — global keyboard shortcuts and native OS media controls (SMTC / MPRIS / NowPlaying).

### Interface, Room Lighting & Integrations
- **Damped Spring Physics & Win11 Glass Surface** — `Spring`-driven transitions (`0 FPS` idle when settled), Win11 DWM rounded corners / translucent backdrop (`DWMSBT_MAINWINDOW`), and Power Saver Mode (`< 0.2%` GPU).
- **Ambient, Beat-Reactive & WLED Room Sync** — album-art and audio-reactive lighting sync for **WLED (UDP DRGB, persisted `host:port`, 490-LED cap)**, **ASUS TUF / ROG** (`\\.\ATKACPI` with SMBIOS checks), **OpenRGB** (`localhost:6742`), and **SteelSeries Engine 3** via a persistent worker thread.
- **Synced Lyrics & Integrations** — Better Lyrics, Unison, BiniLyrics, LyricsPlus, LRCLib, Musixmatch, PaxSenix, Genius, and YouTube captions with romanization/translation and a collapsible **Lyrics sources** dropdown in Settings, plus Discord Rich Presence (with animated covers), Last.fm, ListenBrainz, and Spotify/M3U8 playlist transfer.

---

## Security

- **OS Keychain Vault (`vault.rs`)** — Google, Spotify, Discord, Subsonic, Mobile Connect peer keys, and addon sources are stored in Windows Credential Manager / macOS Keychain / Linux Secret Service. When no keyring daemon is available on Linux/macOS, `.secret` fallback files are encrypted at rest with AES-256-GCM (`BCV1` envelope, HKDF-derived from `IOPlatformUUID` / `machine-id` + UID).
- **Hardened Parsers & Networking** — `roxmltree` TTML parser (no DTD/XXE), bounded MP4/fMP4/DASH MPD parsing (`$Number%0w$` cap, `d > 0` guards, segment cap), Netscape cookie injection filtering (`ytdlp.rs`), exact `host:port` WebSocket `Origin` checks (`connect.rs`), and loopback-only `:443` auth/API proxy relay (`proxy.rs`).
- **Strict GitHub Pages CSP & Supply Chain** — externalized scripts with `<meta http-equiv="Content-Security-Policy">` (`script-src 'self'`, `object-src 'none'`), SHA-pinned GitHub Actions workflows with scoped permissions, real SHA-256 release checksums in all package manifests, and a `cargo-audit` CI check.
- **Poison-Safe Concurrency** — mutex/rwlock poison recovery across core modules and `vendor/souvlaki` to prevent panic cascades.
- **Fail-Closed Self-Updater** — HTTPS-only, SHA-256 + executable magic-byte verified updates with staged installs and GitHub API rate-limit fallback.

---

## Performance Benchmarks

Measured under consistent desktop listening conditions:
- **Target Machine:** ASUS TUF Gaming A15 (`FA506NCR`, AMD Ryzen 7, 16 GB RAM, Windows 11)
- **Methodology:** 10-minute continuous playback of a 160 kbps Opus stream at 50% system volume, default audio output. Cold startup is the **median of 10 clean cold runs**.
- **Reproduce:** Run [`benchmarks/measure.ps1`](benchmarks/measure.ps1) locally.

| Metric | BitChord PC (v2.7.5) | Standard Web / Electron Client |
| :--- | :--- | :--- |
| **Cold Startup Time (Median)** | **182 ms** | ~2,500 – 4,000 ms |
| **Memory (Idle Working Set)** | **42 MB** *(Private: 26 MB)* | ~220 – 350 MB |
| **Memory (Active Playback Working Set)** | **68 MB** *(Private: 44 MB)* | ~450 – 700 MB |
| **GPU Shader Load (Default)** | **~1.2%** (multi-pass blur) | ~5% – 9% (Chromium compositor) |
| **GPU Shader Load (Power-Saver Mode)** | **< 0.2%** (blur disabled) | N/A |
| **Installer Size** | **~14 MB** | ~85 – 140 MB |
| **Installed Disk Footprint** | **~35 MB** | ~300 – 500 MB |

---

## Installation

### Package Managers (Windows)

```powershell
# Scoop (no browser SmartScreen prompt)
scoop install https://raw.githubusercontent.com/aaditya079/BitChord-PC/main/packaging/scoop/bitchord-pc.json
```

Official release packages are available from the [v2.7.5 Release](https://github.com/aaditya079/BitChord-PC/releases/tag/v2.7.5):

| Platform | Architecture / Format | Status | Download Link |
| :--- | :--- | :--- | :--- |
| **Windows** | x64 Setup Installer | Verified Release | [`bitchord-setup-2.7.5.exe`](https://github.com/aaditya079/BitChord-PC/releases/download/v2.7.5/bitchord-setup-2.7.5.exe) |
| **Windows** | ARM64 Setup Installer | Verified Release | [`bitchord-setup-2.7.5-arm64.exe`](https://github.com/aaditya079/BitChord-PC/releases/download/v2.7.5/bitchord-setup-2.7.5-arm64.exe) |
| **Windows** | x64 Portable Archive | Verified Release | [`bitchord-portable-2.7.5.zip`](https://github.com/aaditya079/BitChord-PC/releases/download/v2.7.5/bitchord-portable-2.7.5.zip) |
| **macOS** | Apple Silicon DMG | Community Pre-built (Experimental) | [`bitchord-setup-2.7.5-macos-aarch64.dmg`](https://github.com/aaditya079/BitChord-PC/releases/download/v2.7.5/bitchord-setup-2.7.5-macos-aarch64.dmg) |
| **macOS** | Intel x86_64 DMG | Community Pre-built (Experimental) | [`bitchord-setup-2.7.5-macos-x86_64.dmg`](https://github.com/aaditya079/BitChord-PC/releases/download/v2.7.5/bitchord-setup-2.7.5-macos-x86_64.dmg) |
| **Linux** | x86_64 Tarball Installer | Community Pre-built (Experimental) | [`bitchord-2.7.5-linux-x86_64.tar.gz`](https://github.com/aaditya079/BitChord-PC/releases/download/v2.7.5/bitchord-2.7.5-linux-x86_64.tar.gz) |
| **Linux** | x86_64 Portable Tarball | Community Pre-built (Experimental) | [`bitchord-portable-2.7.5-linux-x86_64.tar.gz`](https://github.com/aaditya079/BitChord-PC/releases/download/v2.7.5/bitchord-portable-2.7.5-linux-x86_64.tar.gz) |

> If Windows SmartScreen appears for an unsigned build, choose **More info → Run anyway**.

For Arch Linux, a `PKGBUILD` with real tarball checksums is available at [`packaging/PKGBUILD`](packaging/PKGBUILD). Homebrew cask and WinGet manifests live under [`packaging/homebrew`](packaging/homebrew) and [`packaging/winget`](packaging/winget). Nightly builds are published to the [`nightly`](https://github.com/aaditya079/BitChord-PC/releases/tag/nightly) pre-release tag.

---

## Building from Source

You need the [Rust toolchain](https://rustup.rs/).

```sh
git clone https://github.com/aaditya079/BitChord-PC.git
cd BitChord-PC
cargo build --release
```

The built binary will be in `target/release/`. See [CONTRIBUTING.md](CONTRIBUTING.md) for lint/test commands (`cargo clippy --locked --all-targets -- -D warnings` and `cargo test --locked`).

---

## Acknowledgements & Open-Source Credits

BitChord PC builds on open-source work from:

- **[TeamBitChord/BitChord-PC](https://github.com/TeamBitChord/BitChord-PC)** — Official BitChord for PC repository and upstream desktop protocol/feature reference, including Beautiful Lyrics style inspiration (`#78`, crediting **[sobrycen/beautiful-lyrics](https://github.com/sobrycen/beautiful-lyrics)** by SoCalifornian).
- **[grapedjuice/ytm-rs](https://github.com/grapedjuice/ytm-rs) (Aeri)** — Original native Rust YouTube Music desktop client (`egui` + `rodio` engine) forming the core player architecture, plus upstream feature and fix ports (`#1077`, `#1222`, `#1230`, `#1237`, `#1238`, `#1241`, `#1242`, `#1251`, `#1259`, `#1263`, `#1268`, `#1273`, `#1274`, `#1275`, `#1281`, `#1290`, `#1294`) and the additive **Community Themes** preset/marketplace integration (`themes.aerimusic.app`). Full credit to grapedjuice, upstream contributors (@pham-noah, @Suko, Bagas, carlos), and community theme creators.
- **[sonorahq/sonora](https://github.com/sonorahq/sonora) & [sonorahq/sonora-core](https://github.com/sonorahq/sonora-core)** — Smart Shuffle 3rd shuffle mode (`#2107`) and defensive broken-MP4 header hardening (`sonora-core#12`). Full credit to the Sonora contributors.
- **[LoserDenji/Bitchord-Desktop-Revived](https://github.com/LoserDenji/Bitchord-Desktop-Revived)** — Community desktop continuation, streaming fixes, and UI/feature enhancements.
- **[jackychan4891/BitChord-PC-Continued](https://github.com/jackychan4891/BitChord-PC-Continued)** — Desktop continuation and feature ports.
- **[kushagrasinghx/BitChord](https://github.com/kushagrasinghx/BitChord)** — Visual identity and UX inspiration.
- **[egui](https://github.com/emilk/egui)**, **[rodio](https://github.com/RustAudio/rodio)**, **[Symphonia](https://github.com/pdeljanov/Symphonia)**, **[rquickjs](https://github.com/DelSkayn/rquickjs)**, and **[yt-dlp](https://github.com/yt-dlp/yt-dlp)**.

## Support

If you enjoy BitChord PC and want to support ongoing development:

[![ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/fw_aadi)

## Privacy Policy

BitChord PC collects zero telemetry or analytics. Network requests are strictly limited to user-initiated media playback, optional update checks against GitHub Releases, and user-enabled integrations (Discord Rich Presence, Last.fm, ListenBrainz, Mobile Connect, Subsonic, WLED, Jam, or configured audio/lyrics providers).

Read the full privacy policy: **[PRIVACY.md](PRIVACY.md)** (also live at [app.bitchord-pc.workers.dev/privacy.html](https://app.bitchord-pc.workers.dev/privacy.html)).

## License

BitChord is licensed under [GPL-3.0](LICENSE). Derived from [ytm-rs](https://github.com/grapedjuice/ytm-rs) (GPL-3.0), with upstream fixes and features from [Bitchord-Desktop-Revived](https://github.com/LoserDenji/Bitchord-Desktop-Revived) by [@LoserDenji](https://github.com/LoserDenji).
