# BitChord PC — Privacy Policy

**Last updated:** January 1, 2027  
**Repository:** [aaditya079/BitChord-PC](https://github.com/aaditya079/BitChord-PC)  
**Contact:** Open an issue at [github.com/aaditya079/BitChord-PC/issues](https://github.com/aaditya079/BitChord-PC/issues)

BitChord PC is a free, open-source, native Rust desktop music client. **BitChord PC collects zero telemetry, analytics, crash reports, or usage tracking.** The developers of BitChord PC do not operate a central user-data server and do not sell, rent, or collect your personal information.

This policy explains what data is stored locally on your device, how credentials are protected, which third-party services BitChord PC communicates with, and how you can remove your data at any time.

---

## 1. Data Stored Locally on Your Device

BitChord PC keeps its application data strictly in your user profile directory:

- **Windows:** `%APPDATA%\BitChord` (or portable folder alongside `bitchord.exe`)
- **macOS:** `~/Library/Application Support/BitChord`
- **Linux:** `~/.local/share/bitchord` (or `$XDG_DATA_HOME/bitchord`)

Local data includes:
- **Preferences & UI state (`app.ron`):** appearance, theme selection, Bezel edge-glow settings, layout preferences, playback/EQ/crossfade settings, and hidden playlists/home sections.
- **Listening history & Replay stats:** local play counts and timestamps used to display Recently Played and Listening Replay summaries. This data stays on your device.
- **Per-device & per-song audio settings:** custom EQ curves, AutoEq profiles, and per-song speed/EQ overrides.
- **Caches:** bounded album artwork cache, synced lyrics LRU cache (`.lrc`/JSON), and temporary streaming/metadata caches.
- **Downloaded & local-library metadata:** audio files you explicitly download (`.m4a`/`.opus`/`.flac`/`.mp3`) with embedded tags/artwork and optional `.lrc` sidecars, plus indexed metadata for tracks in your local music folder (`Music/BitChord` or a folder you choose).
- **Optional saved configuration:** custom proxy address (without storing passwords in plain text), custom Bezel mood presets, and WLED target `host:port`.

---

## 2. Token & Credential Handling

When you sign in to an account or configure a private service, BitChord PC stores credentials securely using your operating system's native credential store:

- **Windows:** Windows Credential Manager
- **macOS:** macOS Keychain
- **Linux:** Secret Service (e.g., GNOME Keyring / KWallet)

What may be stored in the vault:
- Google / YouTube Music session cookies (used for authenticated playback, library access, likes, comments, and playlist management)
- Optional Last.fm / ListenBrainz session keys or user tokens
- Optional Subsonic / Navidrome server credentials
- Optional Spotify import tokens
- Optional proxy password
- Optional Mobile Connect peer pairing keys (P-256 ECDH / HKDF-SHA256 / AES-256-GCM)
- Configured hi-res addon URLs

**Fallback when no OS keyring daemon is available (Linux/macOS):** fallback `.secret` files are encrypted at rest with **AES-256-GCM** (`BCV1` envelope), using a key derived via HKDF from machine identifiers (`IOPlatformUUID` or `machine-id` + UID).

Credentials are never logged, never sent to the BitChord PC developers, and are only attached to requests directed to their intended origin (with HTTPS and host validation).

---

## 3. External Recipients / Processors & Purposes

BitChord PC only contacts external services to fulfill playback, search, updates, or optional integrations that you enable.

### Core Functionality
| Recipient / Service | Purpose | Data Sent |
| :--- | :--- | :--- |
| **YouTube / Google (`youtube.com`, `music.youtube.com`, `googlevideo.com`, `accounts.google.com`)** | Search, catalog browsing, audio/video streaming, OAuth sign-in, library, likes, comments, and playlists. | Search queries, video/playlist IDs, playback/watch requests, IP address, and (when signed in) session cookies / `SAPISIDHASH` authorization header. |
| **Synced Lyrics Providers** *(LRCLib, Better Lyrics, Unison, BiniLyrics, LyricsPlus, Musixmatch, PaxSenix, Genius)* | Fetch time-synced or plain lyrics for the currently playing track. | Track title, artist name, album name, duration (normalized for fallback queries), and IP address. |
| **GitHub (`api.github.com`, `github.com`)** | Optional update checks against GitHub Releases (HTTPS-only, SHA-256 verified) and downloading releases. | Standard HTTPS request and IP address. |

### Optional / User-Triggered Services
| Recipient / Service | Purpose | Data Sent |
| :--- | :--- | :--- |
| **Configured Hi-Res Addons / Monochrome / JioSaavn** | Optional alternate lossless/hi-res audio streams when configured by the user. | Track title, artist, album, duration, and (if configured) attestation headers. |
| **Subsonic / Navidrome Server** | Stream your own self-hosted music library when configured in *Settings › Account › Connections*. | Requests directly to the server URL you supply, with salted-MD5 authentication. |
| **SponsorBlock** *(when "Skip non-music parts" is enabled)* | Retrieve community-marked non-music segments for music videos. | Video ID (or prefix) and IP address. |
| **iTunes Search API (`itunes.apple.com`)** | Artwork lookup fallback for local `.flac`/`.mp3` files when Discord image hosting is disabled. | Track title and artist name (cached locally for 24 hours). |
| **Discord Rich Presence** *(opt-in)* | Display currently playing track, progress, and cover art on your Discord profile via local IPC. | Track title, artist, album, timestamps, and artwork URL. |
| **Last.fm / ListenBrainz** *(opt-in)* | Scrobble played tracks to your Last.fm or ListenBrainz account. | Track title, artist, album, timestamp, and your session key / user token. |
| **Spotify / M3U8 Transfer** *(user-initiated)* | Import playlists into YouTube Music. | Playlist metadata requested during import. |
| **Community Themes (`themes.aerimusic.app`)** *(user-initiated)* | Browse and install community appearance presets. | Standard HTTPS requests when you refresh or install themes. |
| **Listen Together / Jam** *(user-initiated)* | Sync playback queue and state with friends in a room. | Room code, display name, queue/playback state over the room relay. |

### Local Network & Hardware Only (Never Leaves Your LAN / PC)
- **Cross Control (Web Remote):** PIN-protected local HTTP/WebSocket server (`http://<your-ip>:7474`) on your Wi-Fi for phone playback control.
- **BitChord Mobile Connect:** mDNS discovery (`_bitchord._tcp.local.`) and encrypted AES-256-GCM pairing with BitChord Android.
- **LAN Cast Discovery:** pure-`std` mDNS scan for Chromecast and AirPlay receivers on your local network.
- **Hardware Lighting (Experimental):** local UDP DRGB frames to a **WLED** controller you configure, **OpenRGB** (`localhost:6742`), **SteelSeries GameSense** (localhost), and **ASUS TUF/ROG** kernel ACPI.

---

## 4. Retention & Deletion

BitChord PC retains data locally until you clear or delete it:
- **Downloads & cache:** delete downloaded tracks inside the app or remove files directly from your downloads/cache folders.
- **All app data & history:** close BitChord PC and delete the BitChord data directory listed in Section 1.
- **Uninstalling:** uninstalling via Windows Settings / WinGet / Scoop removes the application binaries. You can delete the `%APPDATA%\BitChord` folder afterward to remove all remaining local data and caches.

Third-party services (such as Google/YouTube, Last.fm, ListenBrainz, Discord, or a self-hosted Subsonic server) retain data according to their own respective privacy policies.

---

## 5. Account Removal & Sign-Out

- **Google / YouTube Music:** go to **Settings › Account** and click **Sign out**. BitChord PC immediately removes your session cookies and tokens from the OS credential store and clears active account state. You can also revoke sessions anytime in your [Google Account security settings](https://myaccount.google.com/security).
- **Last.fm / ListenBrainz:** go to **Settings › Account › Connections** and click **Disconnect** to remove stored tokens immediately.
- **Subsonic / Navidrome & Proxy:** clear the saved fields in Settings to remove stored server or proxy credentials.

---

## 6. User Controls

You have full control over external connections and optional features inside **Settings**:
- Use BitChord PC **without signing in** for local music playback or anonymous browsing.
- Toggle off **Discord Rich Presence**, **Last.fm**, **ListenBrainz**, **SponsorBlock**, **Cross Control**, **Hardware lighting**, and **Bezel edge glow** independently.
- Configure or disable any external **hi-res addon** or **lyrics provider**.
- Route all outbound requests through a **System**, **Custom (HTTP/SOCKS5)**, or **Off** proxy in Settings.

---

## 7. Children's Privacy

BitChord PC does not knowingly collect personal information from children. Optional content filtering (**Hide explicit songs** and **YouTube Restricted Mode**) is available in **Settings › Playback**.

---

## 8. Changes to This Policy

Updates to this privacy policy will be published at this URL in the repository with an updated **Last updated** date above.

---

*Note: BitChord PC is an independent open-source project and is not affiliated with, endorsed by, or connected to YouTube, Google, Spotify, Discord, or Apple.*
