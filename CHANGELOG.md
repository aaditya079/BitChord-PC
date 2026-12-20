# Changelog

All notable changes to **BitChord PC** are documented in this file.

## [2.7.4] - 2026-12-20

### Added
- **Spotify-Style BitChord Mobile Connect Parity** (`src/mobile_connect.rs`, `src/ui/responses.rs`, `src/ui/shell.rs`): Immediate PC state/queue push on connect/reconnect (`MobileEvent::Connected`), bidirectional remote-playback tracking (`pc_playing` / `remote_id`), canonical control action normalization, a 1-click **Devices / Connect** button in the bottom player bar, a clickable **"Listening on `<Phone>`"** pill, and live phone track/art/progress + remote control routing directly from the player bar.
- **Collapsible Lyrics Sources Dropdown** (`src/ui/settings_pages.rs`): Collapsed **Lyrics sources** in **Settings › Lyrics** into a toggleable dropdown showing `"X / Y enabled"` (auto-expands on search).

### Fixed
- **Desktop Lyrics Overlay Overhaul** (`src/thumbar.rs`, `src/ui/desktop_lyrics.rs`): Stripped native Windows caption/DWM box (`WS_CAPTION`/`WS_SYSMENU`, `DWMSBT_NONE`, `DWMWCP_DONOTROUND`, `DWMWA_COLOR_NONE`), added `WM_NCCALCSIZE` + `WM_ERASEBKGND` + 8px DPI-scaled `WM_NCHITTEST` border resizing, replaced broken icon font glyphs with crisp vector padlock/`×` pills, separated resize/drag hitboxes, and added slide-up/fade-in transitions, drop shadow + accent glow, and breathing underline shimmer.
- **Cross Control QR Code & Device Row Layout** (`src/ui/dialogs.rs`): Cached `(url, egui::TextureHandle)` so the QR code renders instead of a blank white square, and stacked connected phone rows onto two clean lines to prevent overlapping text/buttons.

### Security
- **Site CSP Headers & Poison-Safe Locks** (`site/_headers`, `build.rs`, `src/ytmapi.rs`, `src/webmusic.rs`, `src/theme.rs`, `src/shader.rs`, `src/audio.rs`, `src/ui/`): Added `Content-Security-Policy` and security headers for the static site, warned on `WebView2Loader.dll` copy failure in `build.rs`, and replaced remaining lock `.unwrap()` calls with poison recovery.

## [2.7.3] - 2026-12-20

### Security
- **FFI, COM, macOS & MPRIS Hardening** (`vendor/souvlaki/src/platform/`, `src/thumbar.rs`, `src/autostart.rs`): Fixed FFI/COM lifetime and platform media-control issues across Windows, macOS, and Linux MPRIS/D-Bus.
- **XXE, Parser, OOM & SSRF Protections** (`src/apple.rs`, `src/cast.rs`, `src/backend.rs`, `src/stream.rs`, `src/images.rs`, `src/video.rs`, `src/spotify.rs`, `src/discord_link.rs`, `src/listenbrainz.rs`, `src/transfer/mod.rs`): Hardened XML/playlist/Cast parsers against XXE and malformed inputs, enforced bounded reads to prevent OOM, and mitigated SSRF vectors across network clients.
- **CI, Installer & Web Hardening** (`.github/workflows/`, `installer/bitchord.iss`, `macos/bundle.sh`, `site/jam/stats/index.html`): Addressed Critical/High/Medium security findings in CI workflows, packaging scripts, and static web pages.

### Fixed
- **DSP & Audio Pipeline** (`src/audio/eq.rs`, `src/audio/limiter.rs`, `src/audio/tempo.rs`): Guarded EQ pivot edge cases and fixed DSP limiter/tempo bugs.
- **Streaming, Providers & Local Playback** (`src/providers.rs`, `src/hires.rs`, `src/local.rs`, `src/stream.rs`): Preserved JioSaavn query tokens, guarded Hi-Res seconds overflow, and switched local file playback to streaming.

## [2.7.2] - 2026-12-20

### Fixed
- **Transparent, Resizable Desktop Lyrics & Minimize Persistence** (`src/ui/desktop_lyrics.rs`, `src/thumbar.rs`, `src/ui/integrations.rs`): Detached secondary viewports' Win32 `GWLP_HWNDPARENT` owner so **BitChord Lyrics** and **BitChord Mini** stay visible when the main window is minimized; made Desktop Lyrics transparent by default with hover glass, drop shadow + accent glow, line-change fade/lift, and bottom-right resize grip with dynamic font scaling.
- **Hotspot IPv4 Gateway Parsing** (`src/mobile_connect.rs`): Fixed Windows `ipconfig` parsing when an IPv6 link-local gateway precedes the IPv4 hotspot gateway on the next line.
- **Always-Visible Devices & Mobile Connect Button** (`src/ui/settings_pages.rs`): Kept **Devices & Mobile Connect** accessible in **Settings › Playback** even when Cross Control web remote is off.

## [2.7.1] - 2026-12-20

### Added
- **Native BitChord Mobile Connect (v1)** (`src/mobile_connect.rs`, `src/ui/dialogs.rs`, `src/ui/responses.rs`): Encrypted P-256 ECDH + HKDF-SHA256 + AES-256-GCM pairing and two-way Spotify-style playback/queue handoff (`Send to Phone`, `Take Back to PC`) with BitChord Android over mDNS (`_bitchord._tcp.local.`), manual `IP:port`, OS default-gateway auto-probe for mobile hotspots, and wake-from-sleep rescan.
- **Windows Taskbar Thumbnail Toolbar** (`src/thumbar.rs`): Native `ITaskbarList3` Shuffle / Previous / Play-Pause / Next / Repeat controls in the Windows taskbar hover preview.
- **Rich Mini-Player Tray Popup** (`src/tray.rs`, `src/ui/integrations.rs`): Frameless bottom-right tray mini-player popover with cover art, seek bar, Like, and transport controls.
- **Windows Working-Set Trim** (`src/memory.rs`): Trims unused UI/texture working-set pages when minimized or hidden to tray while audio keeps playing.
- **ID3v2 Tag & Cover Fallback + `.lrc` Sidecar Export** (`src/local.rs`, `src/lyrics.rs`, `src/backend.rs`): Pure-Rust ID3v2.3/v2.4 tag & `APIC` cover reader for local MP3s, plus automatic `.lrc` sidecar export beside downloaded songs.
- **OS Keychain Sealing for Connect & Addon Sources + Addon Proof Signing** (`src/sources.rs`, `src/hires.rs`): Sealed paired phone keys and addon source configs in `vault.rs`, and added `X-BitChord-Token` / `X-BitChord-Proof` HMAC-SHA256 signing support.

### Fixed
- **CI Test Stability** (`src/party.rs`): Tolerate 1 ms wall-clock ticks in `party::tests::playhead`.

## [2.7.0] - 2026-12-20

### Added
- **Playlist Track Reordering & "Add songs" Modal** (`src/ytm.rs`, `src/backend.rs`, `src/ui/pages.rs`, `src/ui/dialogs.rs`, `src/ui/actions.rs`): Drag-and-drop track reordering in owned playlists (`ACTION_MOVE_VIDEO_BEFORE`) and an **Add songs** search modal in playlist menus.
- **Cross Control Mute Sync** (`src/connect.rs`, `src/ui/mod.rs`, `src/ui/responses.rs`): Added `ToggleMute` and live `muted` state sync with remembered unmute volume.

### Fixed
- **Lossless/FLAC Upgrade Latency & Sync** (`src/backend.rs`, `src/audio.rs`): Added two-pass `try_seek` cost compensation and audio-thread `sent_at` drift alignment to eliminate double-phrase echo/stutter, plus a `2.5s` `HIRES_PRIORITY_GRACE` cap so stalled high-priority sources no longer delay upgrades.
- **Spotify Sign-In Cookie & TOTP Sync** (`src/login.rs`, `src/transfer/spotify.rs`): Capture `sp_dc` across all `spotify.com` redirects/domains and sync TOTP tokens with `/api/server-time`.
- **GitHub API 403/429 Rate-Limit Fallback** (`src/update.rs`, `src/ytdlp.rs`): Fall back to `github.com/.../releases/latest` and `expanded_assets` SHA-256 digests when `api.github.com` is rate-limited.
- **Signed-In InnerTube Transient Retries** (`src/ytmapi.rs`): Automatically retry transient `reqwest::Error::is_request()` / timeout / connect failures on signed-in requests.
- **DASH Manifest & Rendition Size Caps** (`src/dash.rs`): Enforced `8 MiB` manifest and `96 MiB` rendition streaming caps, plus an Automix transition guard on manual quality upgrades (`src/ui/actions.rs`).

*Fixes/features upstreamed from [Bitchord-Desktop-Revived](https://github.com/LoserDenji/Bitchord-Desktop-Revived) by [@LoserDenji](https://github.com/LoserDenji).*

## [2.6.0] - 2026-12-13

### Added
- **BS2B Headphone Crossfeed** (`src/audio/crossfeed.rs`, `src/audio.rs`, `src/ui/settings_pages.rs`): 700 Hz / 4.5 dB Bauer stereophonic-to-binaural filter in the DSP pipeline with a toggle under **Settings › Playback**.
- **EBU R128 + ReplayGain Loudness** (`src/audio/loudness.rs`): ITU-R BS.1770-4 K-weighted LUFS analyzer and `REPLAYGAIN_TRACK_GAIN` tag parser.
- **Per-Device Auto-EQ Profiles** (`src/ui/playback.rs`, `src/ui/settings_pages.rs`, `src/ui/nowplaying.rs`): Automatically saves and restores EQ curves per audio output device.
- **Subsonic / Navidrome Client** (`src/subsonic.rs`, `src/ui/settings_pages.rs`): Native salted-MD5 v1.16.1 REST client (`ping`, `search3`, `stream`, `getCoverArt`) under **Settings › General › Connections**.
- **LAN Cast Discovery** (`src/cast.rs`, `src/ui/settings_pages.rs`): Pure-`std` mDNS discovery for Chromecast (`_googlecast._tcp.local.`) and AirPlay (`_airplay._tcp.local.` / `_raop._tcp.local.`).
- **Sample-Accurate Gapless `QueueNext` & SweetFades RMS Tail** (`src/audio.rs`): Pre-armed `QueueNext` handoff and RMS-tail early Automix trigger.

### Changed
- **GPU Dual-Kawase Backdrop Blur** (`src/shader.rs`): Upgraded both GLSL and WGSL backdrop shaders with 9-tap Dual-Kawase filtering.

*Fixes/features upstreamed from [Bitchord-Desktop-Revived](https://github.com/LoserDenji/Bitchord-Desktop-Revived) by [@LoserDenji](https://github.com/LoserDenji).*

## [2.5.0] - 2026-12-13

### Added
- **True WASAPI Exclusive Mode** (`src/audio.rs`): `LockFreeSink::open_wasapi_exclusive` uses `IAudioClient` + `IAudioRenderClient` (`AUDCLNT_SHAREMODE_EXCLUSIVE`, event-driven callback) for bit-perfect playback with automatic fallback to shared mode if unsupported.
- **Cross Control mDNS & Bearer Auth Hardening** (`src/connect.rs`): Added pure-`std` `_bitchord-connect._tcp.local.` mDNS announcer/responder, 256-bit bearer token swap (`POST /connect/pair`), `16 KB` header cap, `10s` request deadline, per-IP PIN rate limiting, and OS CSPRNG (`BCryptGenRandom` / `/dev/urandom`) generation.
- **Managed Node.js LTS Fallback** (`src/node.rs`, `src/ytdlp.rs`): Automatic SHA-256-verified Node.js v22 LTS fallback when `yt-dlp` encounters JS challenges without a system `node`/`deno` runtime.
- **Linux AppImage & Flatpak Updater Support** (`src/update.rs`): Added `$APPIMAGE` self-replacement and `/.flatpak-info` package-manager detection.
- **HLS MPEG-TS Recovery** (`src/hls.rs`): Added `unwrap_mpeg_ts` to demux 188-byte MPEG-TS audio PES payloads into ADTS frames.

### Changed
- **Performance & DSP**: Replaced fixed `sleep(2ms)` with Windows high-resolution waitable timer + `75 ms` `rtrb` ring + pause auto-park (`src/audio.rs`), moved spectrum analysis off-thread behind `SpectrumTap` (`src/audio/spectrum.rs`), unified persistent lighting worker + OpenRGB handshake (`src/lighting.rs`), shared Tokio runtime, exact-line lyrics repaint scheduling (`src/ui/shell.rs`, `src/ui/desktop_lyrics.rs`), and extracted `src/ui/settings_pages.rs` from `src/ui/pages.rs`.
- **Security**: Fail-closed SHA-256 verification and magic-byte/env-var staged installer execution in `src/update.rs` and `src/ytdlp.rs`, plus `hires::Info::rung()` quality ladder and `BitChord-PC` `USER_AGENT`.

*Fixes/features upstreamed from [Bitchord-Desktop-Revived](https://github.com/LoserDenji/Bitchord-Desktop-Revived) by [@LoserDenji](https://github.com/LoserDenji).*

## [2.4.3] - 2026-12-07

### Added
- **Signal Path Popover & Quick Output Device Switcher** (`src/audio.rs`, `src/ui/nowplaying.rs`): Clicking the quality badge now shows the live DSP chain (Normalization dB, 10-band EQ, Peak Limiter, Shared/Exclusive output mode, live sample rate, and latency) plus an inline audio output device switcher.
- **Standalone Desktop Lyrics Window** (`src/ui/desktop_lyrics.rs`, `src/ui/pages.rs`, `src/ui/palette.rs`): Borderless, translucent, always-on-top desktop lyrics bar showing current and upcoming synced lines with click-through lock support.
- **Floating Lyrics Pill** (`src/ui/shell.rs`, `src/ui/pages.rs`): Compact frosted synced-lyrics pill above the Floating Glass Player Dock while browsing.
- **Source Health & "Test all" Diagnostics** (`src/hires.rs`, `src/ui/pages.rs`): Live per-addon HTTP status & latency badges (`200 OK`, `401 bitchordAuth`, `429 rate-limited`, `502/503 down`) and a **Test all** action under **Settings › Music sources**.
- **Custom Last.fm API Key & Pano Scrobbler Helper** (`src/lastfm.rs`, `src/ui/integrations.rs`, `src/ui/pages.rs`): Vault-backed custom Last.fm API key/secret support, clear `error 26` guidance, and a 1-click Pano Scrobbler SMTC install/releases helper.
- **New Global Hotkeys** (`src/hotkeys.rs`, `src/ui/responses.rs`): Added `Ctrl+Alt+D` (toggle desktop lyrics window) and `Ctrl+Alt+E` (cycle EQ presets).

*Fixes/features upstreamed from [Bitchord-Desktop-Revived](https://github.com/LoserDenji/Bitchord-Desktop-Revived) by [@LoserDenji](https://github.com/LoserDenji).*

## [2.4.2] - 2026-12-06

### Fixed
- **Audio Stuttering in `LockFreeSink`** (`src/audio.rs`): Expanded `rtrb` SPSC ring-buffer capacity from `80 ms` to `250 ms` with a `2048`-sample scratch buffer so Windows timer granularity and decode bursts never cause callback underruns.
- **Cold-Cache Lossless Upgrades** (`src/providers.rs`, `src/backend.rs`): Split Monochrome search (`8s`) and stream header (`18s`) timeouts and set background `HIRES_UPGRADE_WAIT` to `20s` so `tracks.monochrome.st` cold-cache FLAC streams (`x-cache: MISS`) complete cleanly instead of timing out mid-flight.

### Changed
- **Faster Parallel Release CI** (`Cargo.toml`, `.github/workflows/release.yml`): Switched release profile to `lto = "thin"` and parallelized Windows (`x64`/`arm64`) and macOS (`aarch64`/`x86_64`) builds across 5 concurrent runners.

## [2.4.1] - 2026-12-06

### Added
- **Cross Control (PIN-Paired Phone & Queue Remote)** (`src/connect.rs`, `src/ui/responses.rs`, `src/ui/dialogs.rs`, `src/ui/pages.rs`): Upgraded LAN remote control with 4-digit session PIN pairing (auto-embedded in QR codes) and live **Up Next** queue sync, tap-to-play track jumping, and queue item removal.
- **Floating Glass Player Dock** (`src/ui/shell.rs`, `src/ui/mod.rs`): Reworked bottom player capsule with hover-hold positioning (stays pinned under the cursor while sidebars/queue animate), smooth center glide, click guard, and clean hairline rim.
- **Live Discord Artwork Progress & Profile Preview** (`src/discord_artwork.rs`, `src/ui/presence.rs`): Added real-time rendering/upload status feedback, `catbox.moe` multi-host fallback, and linked Discord account name/avatar rendering in Settings preview.
- **Dedicated About Settings Category** (`src/ui/pages.rs`, `src/ui/palette.rs`): Moved Updates into a standalone **About** tab with explicit version, What's New, and repository/license details.

### Improved
- **Faster Monochrome Quality Upgrades** (`src/providers.rs`, `src/backend.rs`): Raced Monochrome mirrors concurrently via `FuturesUnordered` instead of sequential probing, tightened per-request timeout to `8s`, and capped background upgrade wait at `6.5s`.

*Fixes/features upstreamed from [Bitchord-Desktop-Revived](https://github.com/LoserDenji/Bitchord-Desktop-Revived) by [@LoserDenji](https://github.com/LoserDenji).*

## [2.4.0] - 2026-12-04

### Added
- **Lock-Free `cpal` + `rtrb` Audio Output Core** (`src/audio.rs`): Replaced `rodio::MixerDeviceSink` with a lock-free SPSC ring-buffer (`rtrb`) and direct `cpal` output stream (`LockFreeSink`), eliminating heap allocations and mutex locks on the OS real-time audio callback while preserving 10-band EQ, limiter, Sing Mode DSP, Automix crossfades, and exclusive mode.
- **Win11 Glass Surface** (`src/main.rs`, `src/ui/titlebar.rs`, `src/ui/shell.rs`, `src/ui/pages.rs`): Added native Windows 11 translucent backdrop support (`DWMSBT_MAINWINDOW`) with a toggle under **Settings › Appearance**.
- **CI Installer Smoke Test, Benchmark Gate & Package Manifests** (`.github/workflows/release.yml`, `benchmarks/measure.ps1`, `packaging/`): Added automated silent installer + in-place upgrade verification, automated startup/RAM benchmark reporting in release notes, and Winget, Scoop, and Homebrew Cask manifests.

### Improved
- **UX & Polish**: Action Rollback (`Ctrl+Z` + toast recovery), Live Queue Reordering & Drop-In, Quick-Access Pinned Playlists, and Direct Background Media Key Dispatch.

*Fixes/features upstreamed from [Bitchord-Desktop-Revived](https://github.com/LoserDenji/Bitchord-Desktop-Revived) by [@LoserDenji](https://github.com/LoserDenji).*

## [2.3.1] - 2026-11-30

### Fixed
- **Windows UI Thread Deadlock on Exit** (`src/hotkeys.rs`, `src/discord.rs`): Fixed Windows "bitchord is not responding" (Application Hang 1002, Cross-thread) hang during close. Replaced blocking synchronous thread `.join()` on the main UI thread with non-blocking background cleanup and robust `PostThreadMessageW` delivery retry loop.

## [2.3.0] - 2026-11-29

### Added
- **BitChord Connect Web Remote** (`src/connect.rs`, `src/ui/dialogs.rs`): Lightweight local HTTP and WebSocket server (`http://<lan-ip>:7474`) with QR code pairing. Control playback, seek, volume, like, shuffle, and repeat directly from mobile browsers on your local network without Alt-Tabbing.
- **Global Background Hotkeys** (`src/hotkeys.rs`, `src/ui/keybinds.rs`): Native Windows background hotkey worker (`RegisterHotKey`) for media control while gaming or minimized (Ctrl+Alt+Space, Ctrl+Alt+Arrows, Ctrl+Alt+L).
- **M3U8 Playlist Export & Import** (`src/m3u.rs`, `src/ui/actions.rs`): Full `.m3u8` and `.m3u` export and import for Liked Songs and playlists with relative file path resolution and YouTube URL extraction.
- **Recursive Local Music Folder Sync** (`src/local.rs`): Recursive local library scanner with symlink loop protection, tagging, and album art grouping.
- **Pre-Amp Gain & Custom Loudness Headroom** (`src/audio/eq.rs`, `src/ui/pages.rs`): Adjustable pre-amp gain (-6 dB to +6 dB) and peak limiter headroom protection for soft-mastered tracks.
- **Sing Mode DSP (Vocal Attenuation)** (`src/audio/vocal.rs`): Mid-side phase cancellation bandpass filter with ceiling clamping to eliminate limiter distortion during vocal removal.
- **Peak Replay "Best Part" Navigation** (`src/ui/nowplaying.rs`, `src/ui/shell.rs`): Floating chip and seek bar marker jumping directly to the crowd-replayed peak of any track.
- **Automatic Liked Songs Download** (`src/ui/pages.rs`, `src/ui/collections.rs`): Automatically detect and download newly liked tracks to offline storage with local file exclusion.
- **Spotify Link Resolver & Command Palette Integration** (`src/spotify.rs`, `src/ui/palette.rs`): Paste Spotify track, album, or playlist links directly into the command palette or transfer view.
- **ListenBrainz Scrobbling & Session Hygiene** (`src/listenbrainz.rs`, `src/ui/integrations.rs`): Multi-listen batch scrobbling with immediate disk queue persistence, 401 re-auth detection, and session generation tracking.
- **Audio Telemetry & Bitrate Accuracy** (`src/stream.rs`, `src/ui/nowplaying.rs`): Strict telemetry HUD preventing false bit-depth assumptions, with overflow-safe PCM estimation.

### Fixed
- **Updater dialog author branding**: Removed hardcoded author name from What's New and update notification modals in favor of community project metadata.
- **Lossless stream telemetry**: Eliminated incorrect 16-bit assumptions when stream bit-depth is undetermined by decoder info.
- **Hotkeys thread lifecycle**: Implemented message queue pre-initialization via `PeekMessageW` and clean thread join on drop.

## [2.2.2] - 2026-11-29

### Added
- **Song Credits dialog** (`src/ui/dialogs.rs`): View per-track artist, songwriter, and producer credits pulled from the YouTube Music API.
- **Sleep timer fade** (`src/ui/shell.rs`): Audio fades out gracefully over 5 seconds when the sleep timer expires instead of hard-cutting.
- **Auto-sync playlists** (`src/collections.rs`): Playlists refresh their track list in the background on open, keeping local caches up to date.
- **WASAPI exclusive mode toggle** (`src/audio.rs`, `src/ui/pages.rs`): Opt-in to low-latency exclusive WASAPI output from Settings › Audio.
- **Heatmap seek** (`src/ui/nowplaying.rs`): Click any region of the waveform heatmap bar to jump directly to that position.
- **Listening Recap per account** (`src/listening.rs`): Listening history is now isolated per account (keyed by SAPISID hash), so multi-account recap data never cross-pollutes.
- **In-library search filter** (`src/ui/pages.rs`): Filter your Library tracks and playlists by keyword without leaving the page.
- **Track number sort** (`src/ui/pages.rs`): Sort album/playlist views by track number in addition to title and artist.
- **Lossless/lossy quality badge** (`src/ui/pages.rs`): Downloaded and locally-cached tracks show a lossless or lossy badge in the track list.
- **Playlist download deduplication** (`src/collections.rs`, `src/backend.rs`): Opening a playlist with already-downloaded tracks plays the local version automatically; re-downloading a track that exists locally is skipped.

### Fixed
- **ATKACPI `DeviceIoControl` buffer** (`src/lighting.rs`): Provided a 16-byte output buffer required by the ASUS ATK ACPI driver, eliminating `0x8007007A` errors; repeated warnings are now logged only once.
- **429 backoff for concurrent range fetchers** (`src/stream.rs`): Raw `reqwest` 429 errors from HLS range requests now back off with a 10-second delay, not just responses carrying a `Retry-After` header.
- **Player de-obfuscation** (`src/jsc.rs`): Ported fixes for newer YouTube player revisions that were crashing EJS 0.8.0 with `not a function`.
- **QuickJS 60-second timeout guard** (`src/jsc.rs`): Player JavaScript execution is now interrupted after 60 seconds, preventing adversarial or looping scripts from hanging the worker thread.
- **Linux CJK glyph discovery** (`src/theme.rs`): Font selection now checks dynamic glyph coverage instead of fragile keyword matching, fixing broken CJK characters on Linux.
- **Android-parity addon transport** (`src/hires.rs`, `src/dash.rs`, `src/stream.rs`): Strict back-off, `Retry-After` adherence, 5-minute stream TTL caching, and sequential candidate probing replace burst-concurrent requests that triggered 429/503 on hi-res addon servers.

## [2.2.1] - 2026-11-27

### Performance
- **Parallel Lossless Source Upgrades** (`src/backend.rs`): Resolve and upgrade lossless sources concurrently across priority tiers via `JoinSet`, cutting lossless upgrade latency from ~25–30s down to the fastest tier.

### Fixed
- Removed the Discord server invite from **Settings** (`src/ui/pages.rs`), the **What's New** dialog (`src/ui/notes.rs`), and the command palette (`src/ui/palette.rs`).

## [2.2.0] - 2026-11-26

### Added
- **Damped Spring Physics & Liquid Glass UI** (`src/theme.rs`, `src/ui/`): Sub-stepped harmonic oscillator (`Spring`) driving Now Playing, Queue drawer, volume controls, and card hover bounce (`0 FPS` idle when settled, respects Reduce Motion), plus specular frosted borders (`glass_stroke`) and a cached `128x128` offscreen radial player glow.
- **16-Band Live Audio Spectrum Visualizer** (`src/audio/spectrum.rs`, `src/ui/nowplaying.rs`): Zero-allocation biquad bandpass filter bank (`60 Hz – 14 kHz`) rendered beneath the Now Playing transport.
- **Beat-Reactive Hardware RGB** (`src/lighting.rs`, `src/ui/pages.rs`): Optional audio-loudness brightness modulation for ASUS TUF/ROG, OpenRGB, and SteelSeries backlights while preserving the 250 ms hardware rate-limiter.
- **Sleep Timer** (`src/ui/shell.rs`, `src/ui/responses.rs`): `15m`, `30m`, `45m`, `60m`, and `End of current track` options in the Queue drawer header.
- **Listening Replay & Provider Health** (`src/listening.rs`, `src/providers.rs`, `src/ui/pages.rs`): Local Listening Replay summary card in **Library › History** and live latency/degradation status badges in **Settings › Music sources**.

### Fixed
- Top-left app logo now loads the full-resolution master icon (`512x512` / `256x256`) with hardware trilinear mipmapping (`src/ui/shell.rs`).
- Removed unsupported cross-target macOS check on Linux CI runners and aligned Clippy `-D warnings` checks.

## [2.1.1] - 2026-11-24

### Security
- Narrowed Windows `\\.\ATKACPI` hardware guard to verified ASUS TUF/ROG SMBIOS/Registry identifiers with RAII handle cleanup.
- Locked down the auto-updater with HTTPS-only URLs, SHA-256 checksum verification, and prerelease filtering.

### Added
- Automatic updates toggle and silent install on app exit (`Settings › Updates`).
- Power Saver blur toggle (`< 0.2%` GPU shader load) and nightly CI build workflow.

### Fixed
- Stream `403 Forbidden` auto-renewal with exponential backoff and WebMusic cipher fallback for restricted tracks.
- Increased provider search/probe/connect timeouts to prevent Monochrome timeouts.
