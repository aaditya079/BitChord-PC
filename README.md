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
    <td width="50%"><img src="docs/readme/screenshot-1.jpg" alt="Full player with artwork, lyrics and controls"></td>
    <td width="50%"><img src="docs/readme/screenshot-2.jpg" alt="Browse view with shelves and playback controls"></td>
  </tr>
  <tr>
    <td align="center"><b>Player</b> — artwork, lyrics, queue and playback in one view</td>
    <td align="center"><b>Browse</b> — your music, shelves and navigation</td>
  </tr>
  <tr>
    <td colspan="2"><img src="docs/readme/screenshot-3.jpg" alt="BitChord interface and playback" width="100%"></td>
  </tr>
  <tr>
    <td colspan="2" align="center"><b>Desktop experience</b> — native UI, fast playback, and quality controls</td>
  </tr>
</table>

---

## Features

### Native Audio Engine & DSP
- **Lock-Free Audio Output (`cpal` + `rtrb`) & WASAPI Exclusive Mode** — zero-allocation SPSC ring-buffer output on the OS real-time audio callback, with true Windows `IAudioClient` exclusive-mode playback (`AUDCLNT_SHAREMODE_EXCLUSIVE`), high-resolution waitable timer pacing, and automatic idle parking when paused.
- **Sample-Accurate Gapless Playback & SweetFades Automix** — pre-armed `QueueNext` handoff, RMS-tail early Automix triggers, and smooth crossfades.
- **10-Band Parametric EQ, Limiter & Per-Device Auto-EQ** — peaking biquad equalizer (`31 Hz – 16 kHz`), soft peak limiter, Sing Mode vocal attenuation, and automatic EQ profile recall per audio output device.
- **BS2B Headphone Crossfeed & EBU R128 Loudness** — 700 Hz / 4.5 dB Bauer stereophonic-to-binaural filter plus ITU-R BS.1770-4 K-weighted LUFS analysis and `REPLAYGAIN_TRACK_GAIN` normalization.
- **16-Band Live Spectrum Visualizer** — real-time off-thread FFT spectrum in Now Playing (`0%` CPU when hidden).

### Streaming, Hi-Res & Self-Hosted Sources
- **YouTube Music, Natively** — search, browse, albums, playlists, artist pages, radio, mixes, charts, Library, drag-and-drop playlist track reordering, and an **Add songs** search modal.
- **Lossless / Hi-Res Lossless / Dolby Atmos** — concurrent resolution across configured hi-res addons, Monochrome mirrors, and JioSaavn, with `X-BitChord-Token` / `X-BitChord-Proof` HMAC-SHA256 attestation support and instant YouTube fallback.
- **Subsonic / Navidrome Client** — native salted-MD5 v1.16.1 REST integration (`ping`, `search3`, `stream`, `getCoverArt`) in **Settings › General › Connections**.
- **Resilient Playback & Extraction** — WebMusic QuickJS challenge solver for restricted tracks, two-pass `try_seek` sync for mid-song lossless upgrades, `8 MiB` / `96 MiB` DASH caps, and anti-403 stream renewal.
- **Offline Downloads, `.lrc` Export & Local Music** — batch download albums/playlists with embedded artwork/tags, automatic `.lrc` lyrics sidecar export, and local file sync (`.flac`, `.mp3` with pure-Rust ID3v2 tag/cover reader, `.m4a`, `.opus`, `.wav`, etc.) from `Music/BitChord`.

### Phone Linking, Casting & Remote Control
- **BitChord Mobile Connect (v1)** — encrypted P-256 ECDH + HKDF-SHA256 + AES-256-GCM pairing and Spotify-style two-way playback/queue handoff (**Send to Phone** / **Take Back to PC**) with BitChord Android over mDNS (`_bitchord._tcp.local.`), manual `IP:port`, automatic OS default-gateway probing for mobile hotspots/USB tethering, and wake-from-sleep rescan.
- **Cross Control Web Remote** — bearer-token-hardened LAN web remote (`http://<ip>:7474`) with QR code pairing, play/pause/seek/volume/mute sync, and **Up Next** queue management.
- **LAN Cast Discovery & Listen Together** — pure-`std` mDNS discovery for Chromecast and AirPlay targets, plus synced Jam / Party rooms.

### Windows & Desktop Integration
- **Windows Taskbar Thumbnail Toolbar** — live `ITaskbarList3` **Shuffle / Previous / Play-Pause / Next / Repeat** buttons in the taskbar hover preview with light/dark theme-aware vector glyphs.
- **Rich Mini-Player Tray Popup** — left-click the tray icon while hidden to toggle a frameless bottom-right mini-player popover with cover art, seek bar, Like, and transport controls (double-click restores the main window).
- **Working-Set Trim on Minimize/Tray** — reclaims unused Windows UI/texture memory pages (`SetProcessWorkingSetSizeEx`) on hide/minimize while audio continues uninterrupted.
- **Desktop Lyrics, Global Hotkeys & Media Keys** — standalone always-on-top synced lyrics window, floating dock lyrics pill, global keyboard shortcuts, and OS media controls (SMTC / MPRIS / NowPlaying).
- **OS Keychain Vault (`vault.rs`)** — Google, Spotify, Discord, Mobile Connect peer keys, and addon sources are sealed in Windows Credential Manager / macOS Keychain / Linux Secret Service.

### Interface, Lighting & Updates
- **Damped Spring Physics & Win11 Glass Surface** — `Spring`-driven transitions (`0 FPS` idle when settled), Win11 DWM rounded corners / translucent backdrop (`DWMSBT_MAINWINDOW`), and Power Saver Mode (`< 0.2%` GPU).
- **Ambient & Beat-Reactive RGB** — album-art and audio-reactive lighting sync for **ASUS TUF / ROG** (`\\.\ATKACPI` with SMBIOS checks), **OpenRGB** (`localhost:6742`), and **SteelSeries Engine 3** via a persistent worker thread.
- **Synced Lyrics & Integrations** — Better Lyrics, Unison, LRCLib, Musixmatch, PaxSenix, Genius, and YouTube captions with romanization/translation, plus Discord Rich Presence (with animated covers), Last.fm, ListenBrainz, and Spotify/M3U8 playlist transfer.
- **Fail-Closed Self-Updater** — HTTPS-only, SHA-256 + executable magic-byte verified updates with staged installs and GitHub API rate-limit fallback.

---

## Performance Benchmarks

Measured under consistent desktop listening conditions:
- **Target Machine:** ASUS TUF Gaming A15 (`FA506NCR`, AMD Ryzen 7, 16 GB RAM, Windows 11)
- **Methodology:** 10-minute continuous playback of a 160 kbps Opus stream at 50% system volume, default audio output. Cold startup is the **median of 10 clean cold runs**.
- **Reproduce:** Run [`benchmarks/measure.ps1`](benchmarks/measure.ps1) locally.

| Metric | BitChord PC (v2.7.3) | Standard Web / Electron Client |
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

Official release packages are available from the [v2.7.3 Release](https://github.com/aaditya079/BitChord-PC/releases/tag/v2.7.3):

| Platform | Architecture / Format | Status | Download Link |
| :--- | :--- | :--- | :--- |
| **Windows** | x64 Setup Installer | Verified Release | [`bitchord-setup-2.7.3.exe`](https://github.com/aaditya079/BitChord-PC/releases/download/v2.7.3/bitchord-setup-2.7.3.exe) |
| **Windows** | ARM64 Setup Installer | Verified Release | [`bitchord-setup-2.7.3-arm64.exe`](https://github.com/aaditya079/BitChord-PC/releases/download/v2.7.3/bitchord-setup-2.7.3-arm64.exe) |
| **Windows** | x64 Portable Archive | Verified Release | [`bitchord-portable-2.7.3.zip`](https://github.com/aaditya079/BitChord-PC/releases/download/v2.7.3/bitchord-portable-2.7.3.zip) |
| **macOS** | Apple Silicon DMG | Community Pre-built (Experimental) | [`bitchord-setup-2.7.3-macos-aarch64.dmg`](https://github.com/aaditya079/BitChord-PC/releases/download/v2.7.3/bitchord-setup-2.7.3-macos-aarch64.dmg) |
| **macOS** | Intel x86_64 DMG | Community Pre-built (Experimental) | [`bitchord-setup-2.7.3-macos-x86_64.dmg`](https://github.com/aaditya079/BitChord-PC/releases/download/v2.7.3/bitchord-setup-2.7.3-macos-x86_64.dmg) |
| **Linux** | x86_64 Tarball Installer | Community Pre-built (Experimental) | [`bitchord-2.7.3-linux-x86_64.tar.gz`](https://github.com/aaditya079/BitChord-PC/releases/download/v2.7.3/bitchord-2.7.3-linux-x86_64.tar.gz) |
| **Linux** | x86_64 Portable Tarball | Community Pre-built (Experimental) | [`bitchord-portable-2.7.3-linux-x86_64.tar.gz`](https://github.com/aaditya079/BitChord-PC/releases/download/v2.7.3/bitchord-portable-2.7.3-linux-x86_64.tar.gz) |

> If Windows SmartScreen appears for an unsigned build, choose **More info → Run anyway**.

For Arch Linux, an experimental `PKGBUILD` is available at [`packaging/PKGBUILD`](packaging/PKGBUILD). Nightly builds are published to the [`nightly`](https://github.com/aaditya079/BitChord-PC/releases/tag/nightly) pre-release tag.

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

- **[TeamBitChord/BitChord-PC](https://github.com/TeamBitChord/BitChord-PC)** — Official BitChord for PC repository and upstream desktop protocol/feature reference.
- **[grapedjuice/ytm-rs](https://github.com/grapedjuice/ytm-rs)** — Original native Rust YouTube Music desktop client (`egui` + `rodio` engine) forming the core player architecture. Full credit to grapedjuice and all upstream `ytm-rs` contributors.
- **[LoserDenji/Bitchord-Desktop-Revived](https://github.com/LoserDenji/Bitchord-Desktop-Revived)** — Community desktop continuation, streaming fixes, and UI/feature enhancements.
- **[jackychan4891/BitChord-PC-Continued](https://github.com/jackychan4891/BitChord-PC-Continued)** — Desktop continuation and feature ports.
- **[kushagrasinghx/BitChord](https://github.com/kushagrasinghx/BitChord)** — Visual identity and UX inspiration.
- **[egui](https://github.com/emilk/egui)**, **[rodio](https://github.com/RustAudio/rodio)**, **[Symphonia](https://github.com/pdeljanov/Symphonia)**, and **[yt-dlp](https://github.com/yt-dlp/yt-dlp)**.

## Support

If you enjoy BitChord PC and want to support ongoing development:

[![ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/fw_aadi)

## Privacy Policy

BitChord PC collects zero telemetry or analytics. Network requests are strictly limited to user-initiated media playback, optional update checks against GitHub Releases, and user-enabled integrations (Discord Rich Presence, Last.fm, ListenBrainz, Mobile Connect, Subsonic, Jam, or configured audio/lyrics providers).

## License

BitChord is licensed under [GPL-3.0](LICENSE). Derived from [ytm-rs](https://github.com/grapedjuice/ytm-rs) (GPL-3.0), with upstream fixes and features from [Bitchord-Desktop-Revived](https://github.com/LoserDenji/Bitchord-Desktop-Revived) by [@LoserDenji](https://github.com/LoserDenji).
