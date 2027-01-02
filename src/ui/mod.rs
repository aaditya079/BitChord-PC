//! The application UI: state, playback logic and the per-frame layout.
//!
//! Layout: animated album-art background (shader.rs) → sidebar, top bar and page
//! content → player bar → now-playing overlay (slides up) → toasts.

mod account;
mod actions;
mod collections;
mod constellation;
mod cover_style;
mod desktop_lyrics;
mod comments;
mod dev;
mod dialogs;
mod glyphs;
mod hero;
mod integrations;
mod jam;
mod party;
mod karaoke;
mod keybinds;
mod lists;
mod lyric_prefs;
mod mini;
mod notes;
mod nowplaying;
mod pace;
mod pages;
mod palette;
mod playback;
mod presence;
mod queue;
mod responses;
mod row_drag;
mod settings_pages;
mod shell;
mod sorts;
mod storage;
mod theme_store;
mod titlebar;
pub use mini::set_hwnd as set_mini_hwnd;
pub use titlebar::{custom as custom_titlebar, init as init_titlebar, inset as titlebar_inset, set_hwnd as set_titlebar_hwnd};
#[cfg(target_os = "macos")]
pub use titlebar::set_view as set_titlebar_view;
mod transfer;
mod hook_preview;
mod undo;
mod wheel;
mod widgets;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crossbeam_channel::Receiver;
use egui::{Color32, Ui};
use souvlaki::MediaControlEvent;

use crate::audio::{AudioEvent, AudioHandle};
use crate::backend::{ArtistPage, Backend, Explore, Library, Req, Resp, SearchResults};
use crate::lyrics::LyricsSet;
use crate::media::Media;
use crate::model::{Card, Chip, Shelf, Target, Track};
use crate::shader::Background;
use crate::theme;
use lists::{LIKED_MUSIC, Lists};
use queue::Queue;
use dev::{dev_script, dev_screenshot, dev_var};
use dialogs::text_field;
/// Per-song speed and equalizer memory (ported from `grapedjuice/ytm-rs` Aeri `#1247`).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SongSound {
    pub eq_on: bool,
    pub eq_gains: crate::audio::eq::Gains,
    pub tempo_on: bool,
    pub speed: f32,
    /// Monotonic save order (unix ms) for true FIFO eviction at the 500-entry cap.
    #[serde(default)]
    pub saved_at: u64,
}

pub use playback::ShuffleMode;
pub use queue::Repeat;

/// Now-playing lyrics display mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LyricMode {
    #[default]
    Classic,
    Constellation,
    Typewriter,
    Subtitle,
    Plain,
}

impl LyricMode {
    pub const ALL: [Self; 5] = [Self::Classic, Self::Constellation, Self::Typewriter, Self::Subtitle, Self::Plain];

    pub fn key(self) -> &'static str {
        match self {
            Self::Classic => "classic",
            Self::Constellation => "constellation",
            Self::Typewriter => "typewriter",
            Self::Subtitle => "subtitle",
            Self::Plain => "plain",
        }
    }

    pub fn from_key(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "constellation" => Self::Constellation,
            "typewriter" => Self::Typewriter,
            "subtitle" => Self::Subtitle,
            "plain" => Self::Plain,
            _ => Self::Classic,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Classic => "Classic",
            Self::Constellation => "Constellation",
            Self::Typewriter => "Typewriter",
            Self::Subtitle => "Subtitle",
            Self::Plain => "Plain",
        }
    }
}

pub(super) fn glow_mode_label(m: crate::edge_overlay::GlowMode) -> &'static str {
    m.label()
}

pub(super) fn glow_mode_key(m: crate::edge_overlay::GlowMode) -> &'static str {
    m.key()
}

pub(super) fn glow_mode_from_key(s: &str) -> crate::edge_overlay::GlowMode {
    crate::edge_overlay::GlowMode::from_key(s)
}

pub(super) const SYNC_OFFSET_MIN_MS: i32 = -10_000;
pub(super) const SYNC_OFFSET_MAX_MS: i32 = 10_000;

#[derive(Clone, PartialEq, Hash, Debug)]
pub enum Page {
    Home,
    New,
    /// A Moods & genres category, by its browse params.
    Mood(String),
    Library(LibTab),
    Search(String),
    Downloads,
    Album(String),
    Playlist(String),
    Artist(String),
    /// One of an artist's shelves with all of it (a Show all): `artist` is the artist's
    /// id and `title` names the shelf (Albums / Singles / Songs).
    ArtistShelf { artist: String, title: String },
    Settings,
    /// Transfer from Spotify.
    Transfer,
    /// Listen together.
    Jam,
}

#[derive(Clone, Copy, PartialEq, Hash, Debug)]
pub enum LibTab {
    Playlists,
    Songs,
    Albums,
    /// Subscribed artists.
    Artists,
    /// Saved podcast shows (with Settings › Playback › Show podcasts on).
    Podcasts,
    History,
    Uploads,
}

#[derive(Clone, Copy, PartialEq)]
pub enum NpTab {
    Lyrics,
    UpNext,
    Comments,
    /// Neither panel: just the artwork.
    Art,
}

/// An artist shelf opened with Show all: everything the artist has for one kind of
/// release (or every song the page listed, when YouTube named no playlist for it).
pub struct ShelfPage {
    /// The artist's id and the shelf's name, what the page is keyed by.
    pub key: (String, String),
    /// The shelf as its header says it ("Singles & EPs" keeps its own name).
    pub title: String,
    /// The artist, as the page's strap.
    pub artist_name: String,
    /// The releases, when the shelf is one of releases.
    pub cards: Vec<Card>,
    /// The songs, when the shelf is the artist's songs.
    pub tracks: Option<Vec<Track>>,
    /// The discography request is out and nothing is here yet.
    pub loading: bool,
}

/// The shelf-page keys, as the artist page's Show-all buttons open them.
pub(super) const SONGS_SHELF: &str = "Songs";
pub(super) const SINGLES_SHELF: &str = "Singles";

/// What a shelf page is headed: the artist page's own name for the shelf when it has
/// one, else the key.
fn shelf_title(key: &str) -> String {
    match key {
        SONGS_SHELF => "Songs".to_owned(),
        SINGLES_SHELF => "Singles & EPs".to_owned(),
        other => other.to_owned(),
    }
}

/// User intents collected while drawing; applied after the frame's UI pass.
pub enum Action {
    Play(Vec<Track>, usize),
    PlayCollection(Target, bool),
    /// Click on a card: songs start a radio, everything else opens its page.
    Open(Target),
    PlayNext(Track),
    Enqueue(Track),
    Radio(Track),
    Go(Page),
    QueueJump(usize),
    QueueRemove(usize),
    /// Everything in the queue but the song playing goes.
    QueueClear,
    /// Take back what the toast up now says was done.
    Undo,
    /// A dragged row landed: move the song from one queue place to another, if the song
    /// `id` is still at `from` (see `Queue::move_track`).
    QueueMove { from: usize, gap: usize, id: String },
    /// A song dragged in from another list, let go at the gap between songs `gap` (see
    /// `Queue::insert_at`).
    QueueInsert { gap: usize, track: Track },
    /// Open up next (the player's) or the queue drawer (the bar's).
    ViewQueue,
    Seek(f32),
    /// Moving video or the picture, for music videos.
    ToggleVideo,
    /// The Song/Video switch on a song: its music video in its place (`true`), or the
    /// song again.
    SongVideo(bool),
    Like(Track, bool),
    /// Like (or unlike) a selection of songs.
    LikeMany(Vec<Track>, bool),
    Share(Target),
    /// Keep a playlist at the top of the sidebar and Library › Playlists (true), or not.
    Pin(String, bool),
    AddToPlaylist(Vec<Track>),
    /// Ctrl+click (Cmd+click on macOS) on Add to playlist: add directly to the playlist
    /// picked last (ported from grapedjuice/ytm-rs #1281).
    QuickAddToPlaylist(Track),
    AddSongsToPlaylist(String),
    PlaylistMove { playlist_id: String, from: usize, gap: usize, id: String },
    /// Rows (indices into the open playlist) to take out of it.
    RemoveFromPlaylist(Vec<usize>),
    Download(Track),
    /// Download an album or playlist (fetched whole when the songs are `None`), or a
    /// selection (no target), by its name.
    DownloadMany(Option<Target>, String, Option<Vec<Track>>),
    /// Stop a download of many songs, by its `DownloadRun::key`.
    CancelDownload(String),
    NewPlaylist(Vec<Track>),
    NewPlaylistNamed(String, Vec<Track>),
    EditPlaylist,
    /// Save one of your playlist's sort orders to it: (playlist id, what to send).
    SortPlaylist(String, serde_json::Value),
    /// The open playlist's collaboration settings.
    Collaborate,
    DeletePlaylist,
    DeletePlaylistById(String, String),
    SaveCollection(String, bool),
    /// Subscribe to the open artist (true), or unsubscribe.
    Subscribe(bool),
    OpenNowPlaying(bool),
    /// Into the mini player (true) or back to the full window.
    Mini(bool),
    /// Play/pause what's already loaded (a card's button on the playing item).
    TogglePlay,
    /// Drop the hi-res stream and replay the current song from YouTube at the same spot.
    RevertQuality,
    /// Clear a quality revert and replay, asking hi-res sources again.
    UpgradeQuality,
    /// A song chosen on the search page as the Spotify transfer's match.
    TransferPick(Track),
    /// Keep this song out of what Home grows from what you play (see `listening`).
    NotRecommended(Track),
    /// Song credits modal displaying metadata and codec info.
    SongCredits(Track),
    /// Export the currently open playlist/album to an M3U8 file.
    ExportM3u8,
}

enum Dialog {
    PickPlaylist(Vec<Track>),
    NewPlaylist { title: String, tracks: Vec<Track> },
    EditPlaylist { id: String, title: String, description: String, privacy: Option<String> },
    ConfirmDelete { id: String, title: String },
    /// Clearing the cache (Settings › Storage), asked about first.
    ConfirmClearCache,
    /// Removing every download (Settings › Storage), asked about first.
    ConfirmRemoveDownloads,
    /// A large download (`count` songs to go) asked about before it starts.
    ConfirmDownload { target: Option<Target>, title: String, tracks: Vec<Track>, count: usize },
    /// `info` until it loads; `busy` while a change is on its way; `confirm_off` asks
    /// before turning collaboration off (that removes the collaborators).
    Collaborate { id: String, info: Option<crate::ytm::Collaboration>, busy: bool, confirm_off: bool },
    /// Song metadata, contributors, and audio specs.
    SongCredits(Track),
    /// BitChord Connect wireless web remote pairing dialog.
    Connect,
    /// Search and add songs directly to an owned playlist.
    AddSongs {
        playlist_id: String,
        query: String,
        results: Vec<Track>,
        searching: bool,
        added: HashSet<String>,
    },
}

/// Songs picked in a list for a batch action: Ctrl-click toggles one, Shift-click a range,
/// or the Select button makes every click pick.
#[derive(Default)]
pub struct Selection {
    /// The page the picks belong to; on any other page there are none.
    pub page: Option<Page>,
    /// Row indices into that page's list.
    pub rows: std::collections::BTreeSet<usize>,
    pub anchor: Option<usize>,
    /// Select mode: a plain click picks instead of playing.
    pub active: bool,
}

impl Selection {
    pub fn on(&self, page: &Page) -> bool {
        self.page.as_ref() == Some(page) && (self.active || !self.rows.is_empty())
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Start select mode on `page` with nothing picked yet.
    pub fn start(&mut self, page: &Page) {
        *self = Self { page: Some(page.clone()), active: true, ..Self::default() };
    }

    /// Toggle row `i`, or with `range` pick every row from the last one toggled to it, as
    /// they're `shown` (a list sorted; `None` is the whole list in its order).
    pub fn pick(&mut self, page: &Page, i: usize, range: bool, shown: Option<&[usize]>) {
        if self.page.as_ref() != Some(page) {
            *self = Self { page: Some(page.clone()), ..Self::default() };
        }
        match self.anchor.filter(|_| range) {
            Some(a) => self.rows.extend(sorts::run(shown, a, i)),
            None => {
                if !self.rows.remove(&i) {
                    self.rows.insert(i);
                }
                self.anchor = Some(i);
            }
        }
    }
}

pub struct HomeState {
    pub chips: Vec<Chip>,
    pub shelves: Vec<Shelf>,
    pub continuation: Option<String>,
    /// When the next shelves were requested (app time, s), while they load.
    pub loading_more: Option<f64>,
    pub picks_loading: bool,
    pub picks_expanded: bool,
}

/// Home's recommendation rows, grown from the listening history (the
/// HomeRecommender port): what landed per kind, and the arranged order the page
/// draws. A fetch that answers with nothing keeps what's already on screen.
#[derive(Default)]
pub struct Reco {
    because: Vec<crate::recommend::Row>,
    more_like: Vec<crate::recommend::Row>,
    your_genres: Vec<crate::recommend::Row>,
    new_genres: Vec<crate::recommend::Row>,
    /// The rows as Home draws them: a song row, an artist row and a genre row in
    /// turn, new genres last (see `recommend::arrange`).
    pub rows: Vec<crate::recommend::Row>,
    /// "New from your artists", slotted in after the first round of rows.
    pub new_from: Vec<Card>,
}

impl Reco {
    /// Rows landed (one request's worth): into their kinds, then the whole lot
    /// arranged again.
    fn land(&mut self, rows: Vec<crate::recommend::Row>) {
        for r in rows {
            match r.kind {
                crate::recommend::Kind::BecauseYouLike => self.because.push(r),
                crate::recommend::Kind::MoreLike => self.more_like.push(r),
                crate::recommend::Kind::YourGenre => self.your_genres.push(r),
                crate::recommend::Kind::NewGenre => self.new_genres.push(r),
            }
        }
        self.arrange();
    }

    fn arrange(&mut self) {
        self.rows = crate::recommend::arrange(self.because.clone(), self.more_like.clone(), self.your_genres.clone(), self.new_genres.clone());
    }
}

const LOCAL_PLAYLISTS_FILE: &str = "local_playlists.json";

/// Load local playlists from `<data_dir>/local_playlists.json` if present; otherwise
/// migrate any legacy `local_playlists` JSON string from `app.ron`.
pub(super) fn load_local_playlists(dir: &std::path::Path, legacy_json: Option<&str>) -> Vec<LocalPlaylist> {
    let path = dir.join(LOCAL_PLAYLISTS_FILE);
    if path.exists() {
        match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Vec<LocalPlaylist>>(&bytes) {
                Ok(pls) => return pls,
                Err(e) => {
                    log::warn!("local_playlists: {LOCAL_PLAYLISTS_FILE} is unreadable ({e}); falling back to app.ron");
                }
            },
            Err(e) => {
                log::warn!("local_playlists: couldn't read {LOCAL_PLAYLISTS_FILE} ({e}); falling back to app.ron");
            }
        }
    }
    let migrated: Vec<LocalPlaylist> = legacy_json
        .and_then(|v| serde_json::from_str(v).ok())
        .unwrap_or_default();
    if !migrated.is_empty() {
        save_local_playlists(dir, &migrated);
    }
    migrated
}

/// Atomically persist local playlists to `<data_dir>/local_playlists.json` via `.tmp` + rename.
pub(super) fn save_local_playlists(dir: &std::path::Path, playlists: &[LocalPlaylist]) {
    let Ok(json) = serde_json::to_vec_pretty(playlists) else {
        log::warn!("local_playlists: failed to serialize playlists");
        return;
    };
    if let Err(e) = std::fs::create_dir_all(dir) {
        log::warn!("local_playlists: couldn't create data dir ({e})");
        return;
    }
    let tmp = dir.join("local_playlists.json.tmp");
    let dst = dir.join(LOCAL_PLAYLISTS_FILE);
    if let Err(e) = std::fs::write(&tmp, &json) {
        log::warn!("local_playlists: couldn't write temp file ({e})");
        return;
    }
    if let Err(e) = std::fs::rename(&tmp, &dst) {
        log::warn!("local_playlists: couldn't rename temp file ({e})");
        let _ = std::fs::remove_file(&tmp);
    }
}

/// A user-created local playlist (#36): supports local files, downloaded songs, and
/// streaming tracks without requiring a YouTube Music sign-in.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct LocalPlaylist {
    pub name: String,
    #[serde(default)]
    pub ids: Vec<String>,
    #[serde(default)]
    pub tracks: Vec<Track>,
    /// Optional custom cover URI (`local-cover:<filename>` stored under `<data_dir>/local-covers/`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
}

impl LocalPlaylist {
    /// Resolve all tracks in this playlist (stored track snapshots + legacy local IDs),
    /// deduplicated by track ID.
    pub fn resolve(&self, local: &[Track]) -> Vec<Track> {
        let mut out = Vec::with_capacity(self.tracks.len() + self.ids.len());
        let mut seen = std::collections::HashSet::new();
        for t in &self.tracks {
            if seen.insert(t.id.clone()) {
                out.push(t.clone());
            }
        }
        for id in &self.ids {
            if seen.insert(id.clone())
                && let Some(found) = local.iter().find(|t| &t.id == id)
            {
                out.push(found.clone());
            }
        }
        out
    }

    /// Add one or more tracks (streaming, downloaded, or local) without duplicates.
    /// Returns the number of newly added tracks.
    pub fn add_tracks(&mut self, incoming: &[Track]) -> usize {
        let mut added = 0;
        for t in incoming {
            if !self.tracks.iter().any(|x| x.id == t.id) && !self.ids.iter().any(|id| id == &t.id) {
                self.tracks.push(t.clone());
                if !self.ids.iter().any(|id| id == &t.id) {
                    self.ids.push(t.id.clone());
                }
                added += 1;
            }
        }
        added
    }
}

/// Home's local rows, straight off the listening history — Mochy's local half,
/// with its songs and albums (this fork keeps no playlists of its own to show
/// there, and artists' cards would come without covers).
#[derive(Default)]
pub struct HomeRows {
    /// The last songs played, as cards.
    pub recently_played: Vec<Card>,
    /// The most played of the last month, ranked.
    pub most_played: Vec<Track>,
    /// Old favourites drifted from.
    pub forgotten: Vec<Track>,
    /// What to pick back up: songs past the top of the fortnight and their albums.
    pub keep: Vec<Card>,
}

impl HomeRows {
    /// Whether anything of the local rows has anything to show.
    fn is_empty(&self) -> bool {
        self.recently_played.is_empty() && self.most_played.is_empty() && self.forgotten.is_empty() && self.keep.is_empty()
    }
}

pub struct Channels {
    pub resp_rx: Receiver<Resp>,
    pub audio_rx: Receiver<AudioEvent>,
    pub media_rx: Receiver<MediaControlEvent>,
}

/// Settings › Network's connection test: not run (`None`), running (`Some(None)`), or
/// its answer (works, message).
type ProxyTest = Option<Option<(bool, String)>>;

/// A hi-res source's Test: the same shape as a [`ProxyTest`], with the probe's verdict
/// (there and usable, or the reason it isn't) once it's in.
type SourceTest = Option<Option<(bool, String)>>;

/// What the one-button custom provider add learned about a link: each format's verdict
/// once its probe answers (`None` while it runs), so both show on their own lines.
#[derive(Clone, Debug, Default)]
pub(super) struct ProviderVerdicts {
    /// The Bitchord addon format (manifest + search + stream).
    pub bitchord: Option<(bool, String)>,
    /// The Monochrome protocol (search + track streamer or relay).
    pub mono: Option<(bool, String)>,
}

/// A thing opened from a search, shown on the search landing with its artwork.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct RecentSearch {
    /// The search it was clicked from.
    pub query: String,
    /// What was opened; `None` for entries saved by an earlier version, which only kept
    /// the query and open the search again.
    #[serde(default)]
    pub target: Option<Target>,
    pub title: String,
    pub subtitle: String,
    pub thumb: Option<String>,
    /// An artist, whose picture is round.
    pub round: bool,
}

/// A decoded animated cover, uploaded to a texture as frames arrive.
pub struct MotionView {
    motion: std::sync::Arc<crate::motion::Motion>,
    tex: Option<egui::TextureHandle>,
    seen: u64,
    /// The width this decoder was started at: a larger view replaces it once.
    width: u32,
    /// When this view was last asked for: the least recently used one makes way at
    /// the cap, and one nothing has asked for lately is dropped outright.
    last_used: std::time::Instant,
}

impl MotionView {
    fn new(motion: std::sync::Arc<crate::motion::Motion>, width: u32) -> Self {
        Self { motion, tex: None, seen: 0, width, last_used: std::time::Instant::now() }
    }

    /// Whether the clip's clock runs: paused, the sleeve holds its last frame.
    fn set_playing(&self, on: bool) {
        self.motion.set_playing(on);
    }

    /// The newest frame as a texture, once one has been decoded, and the colours of its
    /// first frame — taken unless the song's are kept already (`known`). `None`: no
    /// frame yet.
    fn texture(&mut self, ctx: &egui::Context, known: bool) -> Option<(&egui::TextureHandle, Option<crate::art::Art>)> {
        let mut colours = None;
        if let Some((version, frame)) = self.motion.latest()
            && version != self.seen
        {
            self.seen = version;
            let image = egui::ColorImage::from_rgba_unmultiplied([frame.w, frame.h], &frame.rgba);
            // The clip is what's on screen, and a song's single and album covers can
            // differ: its first frame sets the colours (kept for the song). They stay
            // put while it plays: each theme decides whether its background moves.
            if !known
                && self.tex.is_none()
                && let Some(art) = crate::art::from_cover_frame(&image)
            {
                colours = Some(art);
            }
            match &mut self.tex {
                Some(tex) => tex.set(image, egui::TextureOptions::LINEAR),
                None => self.tex = Some(ctx.load_texture("motion-cover", image, egui::TextureOptions::LINEAR)),
            }
        }
        self.tex.as_ref().map(|t| (t, colours))
    }
}

impl Drop for MotionView {
    fn drop(&mut self) {
        // Off screen: the decoder stops at its next frame instead of looping on.
        self.motion.stop();
    }
}

#[derive(PartialEq)]
struct MobileStateKey {
    playing: bool,
    buffering: bool,
    track_id: Option<String>,
    pos_sec: u64,
    shuffle: bool,
    repeat_code: u8,
    volume: f32,
}

pub struct App {
    backend: Backend,
    audio: AudioHandle,
    ch: Channels,
    media: Option<Media>,
    discord: Option<crate::discord::Discord>,
    discord_enabled: bool,
    /// Last card sent to Discord, to send only real changes.
    discord_sent: Option<crate::discord::Card>,
    discord_updates: crate::discord::Updates,
    discord_finished: Option<u64>,
    discord_edit: Option<(crate::discord::Prefs, std::time::Instant)>,
    discord_applied: Option<crate::discord::Prefs>,
    discord_artwork: crate::discord_artwork::Artwork,
    /// How the card reads: one wording for both paths, the plain IPC card and the
    /// linked account's gateway one.
    discord_prefs: crate::discord::Prefs,
    /// The linked Discord account ("Discord via link"): its gateway service, the
    /// token (kept in the vault), and who the account is, for the settings row.
    discord_link: Option<Arc<crate::discord_link::Service>>,
    discord_link_token: Option<String>,
    discord_link_user: Option<crate::discord_link::User>,
    /// A Discord sign-in window is up; its outcome lands in between.
    discord_link_busy: bool,
    /// The Last.fm account scrobbles go to; a sign-in in progress and its outcome.
    lastfm_user: Option<String>,
    lastfm_busy: Arc<AtomicBool>,
    lastfm_result: Arc<std::sync::Mutex<Option<Result<String, String>>>>,
    lastfm_api_key_draft: String,
    lastfm_secret_draft: String,
    lastfm_custom_open: bool,
    pano_busy: Arc<AtomicBool>,
    pano_result: Arc<std::sync::Mutex<Option<Result<String, String>>>>,
    /// The play generation Last.fm last heard about, and whether it was scrobbled.
    scrobble: Option<(u64, bool)>,
    /// ListenBrainz scrobbling.
    listenbrainz_user: Option<String>,
    listenbrainz_token_draft: String,
    listenbrainz_busy: Arc<AtomicBool>,
    listenbrainz_result: Arc<std::sync::Mutex<Option<Result<String, String>>>>,
    lb_scrobble: Option<(u64, bool)>,
    /// Last session's song, restored paused: Play starts it from here.
    resume_at: Option<Duration>,
    /// That song came from another device's queue, so playing it here is a new play.
    resume_counts: bool,
    /// Song picked on a music video's switch while it was paused: Play starts its song
    /// version, as the switch does while it plays.
    resume_as_song: bool,
    /// When something last played here (unix seconds), to tell whether another
    /// device has played since. When the cross-device queue was last asked for (`now`).
    listened_at: u64,
    queue_checked: Option<f64>,
    was_focused: bool,
    /// Album / playlist / artist the queue was started from, so its card shows pause.
    queue_source: Option<Target>,
    /// The name of a source played straight from its card, which isn't kept (see `playing_from`).
    played_title: Option<(Target, String)>,
    /// Asked to play (shuffled?) before its songs are here: a playlist's first page, or
    /// an album's or artist's songs (`Req::PlayCollection`).
    play_pending: Option<(Target, bool)>,
    bg: Option<Background>,

    // navigation
    page: Page,
    back: Vec<Page>,
    forward: Vec<Page>,
    page_changed: f64,
    loading: bool,
    /// The current page's request failed with nothing cached: show a retry, not a skeleton.
    load_failed: bool,
    search_text: String,
    /// The route query the box was last filled from, so clearing it isn't undone.
    search_synced: String,
    /// Past searches, newest first, for the search landing.
    recent_searches: Vec<RecentSearch>,
    /// A search whose results are on screen, waiting for the first result to be opened.
    search_pending: bool,
    suggestions: (String, Vec<crate::ytm::Suggestion>),
    /// Up to 32 query results, oldest first, scoped to the current suggestion round.
    suggest_cache: VecDeque<(String, Vec<crate::ytm::Suggestion>)>,
    /// The suggestion picked with the arrow keys, which Enter searches.
    suggest_sel: Option<usize>,
    /// Bumped when a past search is removed or the account changes: suggestions
    /// requested before that are dropped when they arrive, rather than bring it back.
    suggest_round: u64,
    /// Removals sent and not yet confirmed: the list is asked for again once they're done.
    forgets_pending: u32,
    suggest_due: Option<f64>,

    // page data
    home: Option<HomeState>,
    home_loading: bool,
    /// The Home last asked for is a mood's, not the plain feed (kept for the next launch).
    home_mood: bool,
    /// Home's recommendation rows, grown from the listening history.
    reco: Reco,
    /// When they were last asked for (app time, s), to pace the re-asks.
    reco_asked: Option<f64>,
    /// Home's local rows, off the same listening (rebuilt with the asks).
    home_rows: HomeRows,
    /// The hero pager: which card is showing, and when it was switched to.
    hero_page: usize,
    hero_at: f64,
    /// A gacha roll under way (see `hero::Gacha`).
    gacha: Option<hero::Gacha>,
    /// The songs a gacha rolls from, rebuilt with the local rows.
    gacha_pool: Vec<Track>,
    /// The hero's discoveries: what each grew from and what it found.
    discover: Vec<(Track, Track)>,
    /// "All time hits", the charts page's most played, as cards.
    all_time_hits: Vec<Card>,
    /// "From the community": playlists off the artists you play, not YouTube's own.
    community: Vec<Card>,
    /// "Live shows" and "Music videos for you", off the same artists' pages.
    live_shows: Vec<Card>,
    videos_for_you: Vec<Card>,
    explore: Option<Explore>,
    /// The Moods & genres category last opened.
    mood: Option<crate::ytm::MoodPage>,
    search: Option<SearchResults>,
    /// Where a search looks: all of YouTube Music, or just your library or your uploads.
    search_scope: crate::ytm::Scope,
    /// Albums and playlists opened lately, so going back to one shows it at once (and
    /// refreshes it quietly), and their loads under way.
    lists: Lists,
    /// Each list's chosen order, remembered.
    sorts: sorts::ListSorts,
    /// Playlists a sort was asked of, until they load in that order (or it fails).
    sorting: HashMap<String, lists::SortWait>,
    artist: Option<ArtistPage>,
    /// Subscribes and unsubscribes: the one under way, and what they settled.
    subscriptions: actions::Subscriptions,
    /// The artist shelf page that's open (a Show all): its key, title, artist's name,
    /// and either the cards or the songs it lists. One at a time — opening another
    /// artist's shelf replaces it, like `artist` does for artist pages.
    shelf: Option<ShelfPage>,
    /// A shelf page waiting for its artist page to come in (it wasn't kept), so the
    /// discography request can carry the shelf's More link.
    shelf_pending: Option<(String, String)>,
    library: Option<Library>,
    /// When the library was last requested; the sidebar spinner gives up after a while.
    library_requested: std::time::Instant,
    history: Option<Vec<Track>>,
    uploads: Option<Vec<Track>>,
    /// The Library's local music (see [`crate::local`]), read when the page opens or
    /// the index changes under it.
    local: Vec<Track>,
    /// The local index as this page last read it (`local::revision`).
    local_seen: u64,
    /// How many songs the last local add brought in, for a toast (set on the picker's thread).
    local_added: Arc<std::sync::Mutex<Option<usize>>>,
    /// The Downloads page, read from the download index when the page opens.
    downloads: Option<Vec<Track>>,
    /// How many of this session's saves `downloads` has (`downloads::saved_since`).
    downloads_seen: usize,
    /// Albums, playlists and selections downloading now.
    download_runs: Vec<crate::backend::DownloadRun>,
    /// Whether a collection's songs are all downloaded, by its id, as its page last
    /// found (with how many songs it had then); cleared when a download finishes.
    all_downloaded: HashMap<String, (u64, bool)>,
    /// Files chosen in the upload dialog, handed over from its thread.
    picked_uploads: Arc<std::sync::Mutex<Option<Vec<std::path::PathBuf>>>>,
    liked: HashSet<String>,
    selection: Selection,
    account_name: Option<String>,
    account_avatar: Option<String>,
    /// The signed-in account's channels and which one is used, once Settings asked.
    channels: Option<crate::backend::Channels>,
    /// When they were last asked for (`ui.input` time).
    channels_asked: Option<f64>,
    /// The channel being switched to, named for the toast once it's done.
    switching_to: Option<String>,
    /// Last launch's playlists, shown in the sidebar until the library arrives.
    sidebar_cache: Option<Vec<Card>>,

    // playback
    queue: Queue,
    generation: u64,
    buffering: bool,
    /// Unplayable songs skipped in a row; a run of them stops playback instead of
    /// racing through the queue.
    skip_streak: u32,
    /// Times the current song was reopened after its download failed.
    recoveries: u32,
    autoplay: bool,
    shuffle_mode: ShuffleMode,
    /// What was played, skipped, banned and liked, kept between launches — the
    /// signal Home's local rows and recommendation rows grow from.
    listening: crate::listening::Listening,
    listening_scope: Option<String>,
    /// The song being watched for its event, and how much of it has actually played
    /// (pauses and buffering don't count), for [`App::watch_listening`].
    watched: Option<Watched>,
    watched_frame: f64,
    /// The level volume normalization brings songs to.
    normalize: crate::audio::Normalize,
    /// Pre-amp gain in dB (-6.0..=6.0).
    preamp_db: f32,
    log_volume: bool,
    high_quality: bool,
    /// Play an official music video as its song version when one is found.
    play_songs: bool,
    /// Show music videos moving, playing their own audio to stay in time.
    show_video: bool,
    /// The Song/Video side picked by hand for this queue: songs after it start the same
    /// way (Video where a music video is available), until a new queue or the setting
    /// (ported from grapedjuice/ytm-rs #1222, co-authored by Suko).
    video_pref: Option<bool>,
    /// The tallest a music video plays at, one of [`VIDEO_QUALITIES`].
    video_quality: u32,
    /// The video on show or on its way, by id.
    video: Option<(String, Option<crate::video::Player>)>,
    video_frame: Option<egui::TextureHandle>,
    /// Full screen fills the screen with the video, past the black bars that came with it.
    video_fill: bool,
    /// The video's picture inside those bars, as a fraction of the frame, widened frame by
    /// frame, and when it was last looked at.
    video_content: Option<egui::Rect>,
    video_content_at: f64,

    /// The glow around a video, from its colours.
    ambient_light: bool,
    glow: Option<nowplaying::Glow>,
    hide_search_videos: bool,
    /// Leave explicit songs out of lists and the queue.
    hide_explicit: bool,
    /// Podcast shows and episodes on Home, in search and in the library.
    show_podcasts: bool,
    /// Now playing's Comments panel. Off by default.
    show_comments: bool,
    /// With them, ask YouTube for its Restricted Mode too.
    restricted_mode: bool,
    /// The song version playing in place of the current music video.
    playing_as: Option<PlayingAs>,
    /// Songs' music videos, for the Song/Video switch: looked up once each (`None`: it has
    /// none, or the answer hasn't come yet).
    music_videos: HashMap<String, Option<crate::ytm::MusicVideo>>,
    /// The output device picked in settings (cpal's id and its name, for when it's not
    /// connected), and the devices last listed there.
    output_device: Option<(String, String)>,
    output_devices: Vec<crate::audio::OutputDevice>,
    radio_pending: bool,
    /// Radio seeds this session's autoplay has already grown from, so the queue
    /// drifts forward rather than orbiting one station (not kept: a fresh session
    /// may want the same station back).
    used_radio_seeds: std::collections::VecDeque<String>,
    /// When autoplay may ask again after an answer that landed nothing — a dead
    /// station must not become a request a frame.
    radio_retry_at: Option<std::time::Instant>,
    seek_drag: Option<f32>,

    // visuals
    art_key: Option<String>,
    art_changed: f64,
    /// The animated cover found for each song asked this session, per song id. Filled
    /// by Apple's lookup (ytm-rs's `canvas`, which remembers its answers on disk) or
    /// Spotify's canvas fallback.
    canvas_covers: std::collections::HashMap<String, String>,
    /// Songs whose Apple lookup is done, found or not: a miss hands the song to
    /// Spotify's canvas.
    canvas_apple_done: std::collections::HashSet<String>,
    /// Apple animated-cover lookups already in flight.
    canvas_apple_waiting: std::collections::HashSet<String>,
    /// Songs Spotify had nothing for when last asked, and when: asked again after a
    /// while, since a lookup can fail on a network hiccup rather than for good.
    canvas_missed: std::collections::HashMap<String, std::time::Instant>,
    /// Spotify canvas lookups already in flight.
    canvas_waiting: std::collections::HashSet<String>,

    /// Decoders for the animated covers on screen.
    motion_views: std::collections::HashMap<String, MotionView>,
    /// Settings › Artist pages: the listener's own signature service, or empty.
    signature_api: String,
    /// Signatures already uploaded, by name key (`artist_signature::key`).
    signature_tex: std::collections::HashMap<String, egui::TextureHandle>,
    /// Signatures fetched but not yet uploaded, keyed the same way.
    signature_images: std::collections::HashMap<String, (usize, usize, Vec<u8>)>,
    /// Names the service had nothing for, and when: asked again after a minute.
    signature_missed: std::collections::HashMap<String, std::time::Instant>,
    /// Signature lookups already in flight.
    signature_waiting: std::collections::HashSet<String>,
    /// Settings › Music sources: the listener's Bitchord addon links, in the order given.
    hires_sources: Vec<String>,
    /// Each addon's on/off switch, parallel to [`Self::hires_sources`].
    hires_enabled: Vec<bool>,
    /// The "+ Add a source" row is open.
    hires_adding: bool,
    /// What's typed in that row, before it's added.
    hires_draft: String,
    /// Focus the draft row as soon as it opens.
    hires_focus: bool,
    /// Each source's Test (by the link as typed), the way the proxy test runs: a slot
    /// the check's thread fills while the page draws — `None` not run, `Some(None)`
    /// running, `Some(Some(..))` the verdict. Keyed by the link, so edits start fresh.
    hires_tests: HashMap<String, Arc<std::sync::Mutex<SourceTest>>>,
    /// Ask the addons for Dolby Atmos renditions.
    prefer_atmos: bool,
    /// Settings › Music sources: whether the whole Bitchord addons row is on, and the
    /// providers ported from Mochy-Music. Monochrome's built-in streamer and the servers
    /// the listener added are separate rows in the sources' priority list.
    addons_on: bool,
    mono_servers_on: bool,
    youtube_on: bool,
    /// The sources' priority: which is tried before which, as the rows list them.
    source_order: Vec<crate::backend::MusicSource>,
    /// Settings › Music sources: the providers ported from Mochy-Music are on, and the
    /// stream quality JioSaavn's row picked.
    jiosaavn: bool,
    jiosaavn_quality: crate::providers::SaavnQuality,
    monochrome: bool,
    /// The "+ Add a custom provider" row is open.
    provider_adding: bool,
    /// What's typed in that row, before it's added.
    provider_draft: String,
    /// Focus the draft row as soon as it opens.
    provider_focus: bool,
    /// Each link's add-probe (both formats at once), by the link as typed: a slot the
    /// check's threads fill while the page draws.
    provider_tests: HashMap<String, Arc<std::sync::Mutex<Option<Option<ProviderVerdicts>>>>>,
    /// What the last add found, so it stays on the page after the row closes.
    provider_last: Option<ProviderVerdicts>,
    /// Monochrome's added servers, one link per line (the built-in streamer isn't here).
    mono_servers: Vec<String>,
    /// Each Monochrome server's Test (by the link as typed), the way the hi-res sources'
    /// run: a slot the check's thread fills while the page draws. JioSaavn has one too.
    mono_tests: HashMap<String, Arc<std::sync::Mutex<SourceTest>>>,
    saavn_test: Arc<std::sync::Mutex<SourceTest>>,
    /// The built-in Monochrome streamer's Test, the same run JioSaavn's takes.
    monochrome_test: Arc<std::sync::Mutex<SourceTest>>,
    /// What the playing stream is (codec, rate, depth, size), when a hi-res source
    /// supplied it, with the generation it belongs to.
    audio_info: Option<(u64, crate::hires::Info)>,
    /// Stats for nerds: show the codec, sample rate and bitrate of what's playing at
    /// the foot of the cover in Now playing, whatever the source.
    show_nerd_stats: bool,
    /// What `generation`'s decoder is being fed, whatever the source.
    stream_stats: Option<(u64, crate::stream::Stats)>,
    /// A background upgrade from YouTube to a hi-res copy is under way.
    upgrading_quality: bool,
    /// The player's "Upgrade quality" was pressed and no hi-res stream has answered yet:
    /// the difference between a search that ran and found nothing and one never started.
    upgrade_asked: bool,
    /// Play YouTube first and upgrade to hi-res in the background, instead of waiting
    /// for the addons before the song starts.
    disable_direct_stream: bool,
    accent: Color32,
    /// The still cover of the song playing, as the accent and background were last set
    /// from it (`art_key` says whose it is).
    track_art: Option<crate::art::Art>,
    /// First-frame colours by song, kept when a decoder goes away.
    clip_art: std::collections::HashMap<String, crate::art::Art>,
    /// The frame just drawn had the playing song's animated cover up.
    clip_shown: bool,
    /// The song whose visible clip supplies the accent and background.
    clip_leads: Option<String>,
    /// Selected theme preset (see `preset.rs`).
    theme_id: String,
    /// Installed community theme currently active, if any (see `theme_store.rs`).
    active_theme: Option<String>,
    /// Runtime state for the Community Themes section in Settings › Appearance.
    theme_store: theme_store::StoreState,
    /// Alt over a song row or card: the preview of its hook it's playing.
    hook_preview: hook_preview::HookPreview,
    /// Preset whose chrome (glass, corner radius) is installed in the egui style.
    chrome_applied: Option<String>,
    /// Light or dark pages (the ytm-rs theme's; see `light_pages`).
    appearance: theme::Appearance,
    anim_bg: bool,
    reactive_bg: bool,
    pub disable_blur: bool,
    pub win_glass_surface: bool,
    /// Skip fetching/painting remote cover art background shaders where simple.
    pub hide_cover_art: bool,
    /// Volume change per mouse wheel notch (clamped `0.01..=0.15`).
    pub vol_wheel_step: f32,
    /// The play button and volume slider in the accent colour, like the progress line.
    accent_controls: bool,
    /// Skip the parts of music videos SponsorBlock marks as not music.
    sponsorblock: bool,
    /// Crossfade between songs, and over how many seconds.
    crossfade: bool,
    /// DJ-style handoff: the next song eases in under the last one (see `audio::Ramp`).
    automix: bool,
    crossfade_secs: u32,
    /// The equalizer: whether it's on, its bands (dB) and whether it keeps clear of clipping.
    eq_on: bool,
    eq_gains: crate::audio::eq::Gains,
    eq_no_clip: bool,
    /// Playback speed: whether it's on (saved, and it puts a button in the player bar),
    /// and the speed (not saved: 1× each launch).
    tempo_on: bool,
    speed: f32,
    /// The next song starts because this one is ending: crossfade into it.
    handoff: bool,
    /// The handoff just begun, for the play that starts the next song to pick up.
    pending_mix: Option<MixFrom>,
    /// The song an Automix handoff came from, shown until the next one is louder.
    mix_from: Option<MixFrom>,
    /// SponsorBlock segments for a video, and when one was last skipped.
    segments: Option<(String, Vec<crate::sponsorblock::Segment>)>,
    segment_skipped: f64,
    /// Background animation clock: advances only while music plays, so pausing
    /// freezes the motion instead of jumping when resumed.
    bg_time: f64,
    last_frame: f64,
    search_rect: Option<egui::Rect>,
    search_focused: bool,
    /// Give the search box its focus back (removing a past search takes it away).
    search_refocus: bool,
    /// A past search was removed during the current press: the rows below slide up
    /// under the held pointer, and must not go too.
    forget_held: bool,
    /// The past search being removed (its token) and when: it folds away first.
    forgetting: Option<(String, f64)>,
    /// Smooth scrolling: wheel distance still to be scrolled, or a touchpad coast.
    wheel: wheel::Glide,

    // now playing
    np_open: bool,
    np_tab: NpTab,
    /// Settings › Appearance: the backdrop now playing uses, when it isn't the theme's
    /// own (`None`), without editing a theme.
    np_bg: Option<crate::preset::BgMode>,
    /// A queue row being dragged to a new place (see `row_drag`).
    row_drag: Option<row_drag::RowDrag>,
    /// Settings › Appearance: the covers Apple Music moves (where it has a clip for the
    /// song or its album) move here too, in Now playing and on artist pages.
    animated_covers: bool,
    /// Settings › Appearance › Visual preset: which bundle set the visual settings, so
    /// the dropdown can say so until one of them is changed by hand.
    visual: theme::VisualPreset,
    /// Settings › Appearance: no UI transition takes time — panels, hovers and the
    /// now-playing slide land at once, and a record cover doesn't spin.
    reduce_motion: bool,
    /// Settings › Appearance: the shadow and glow under the cover in Now playing.
    cover_fx: bool,
    /// Settings › Appearance: the theme's blur and glow on the lyrics in Now playing.
    lyric_fx: bool,
    /// Settings › Appearance: the light lyrics renderer (Sonora's) — whole words, a
    /// clipped sweep, one eased scroll, no per-letter work. Barebones sets it.
    lyric_light: bool,
    /// The active preset's lyrics with the effects off (see `lyric_fx`): kept here so
    /// its address is stable — the karaoke view caches its layout by it.
    plain_style: Option<(String, crate::preset::LyricStyle)>,
    /// The keyboard shortcuts, and one being picked in Settings (see `keybinds`).
    keybinds: keybinds::State,
    pub global_hotkeys: bool,
    pub hotkeys: Option<crate::hotkeys::HotkeysManager>,
    pub local_music_dir: Option<std::path::PathBuf>,
    pub connect_enabled: bool,
    pub connect: Option<crate::connect::ConnectServer>,
    connect_last_state: Option<crate::connect::ConnectPlayerState>,
    connect_last_push: f64,
    connect_unmuted_volume: f32,
    pub mobile_connect: Option<std::sync::Arc<crate::mobile_connect::MobileConnect>>,
    pub mobile_manual_addr: String,
    mobile_last_state: Option<MobileStateKey>,
    mobile_last_push: f64,
    mobile_last_queue: Option<(Vec<String>, Option<usize>)>,
    pub tray_popup_open: bool,
    queue_open: bool,
    fullscreen: bool,
    /// Full screen is the video alone, its controls showing while the pointer moves.
    video_full: bool,
    /// The mini player: the window shrunk to a strip.
    mini: mini::Mini,
    /// Every source's lyrics for the current song (by video ID).
    lyrics: Option<(String, Arc<LyricsSet>)>,
    /// Romanization/translation for one source's lines: (video ID, source key, language, extras).
    lyrics_extras: Option<Arc<(String, String, String, crate::translate::Extras)>>,
    /// The lyrics' decoration key with the identity it was hashed at (see `synced`).
    decorations_key: Option<(u64, u64)>,
    /// The extras last asked for, so each is requested once.
    extras_asked: Option<(String, String, String)>,
    show_roman: bool,
    show_trans: bool,
    /// Synced lyrics animate at the screen's refresh rate rather than 60 fps.
    lyrics_full_rate: bool,
    /// Show the current synced lyric line as a floating pill above the player dock.
    dock_lyrics_pill: bool,
    /// Standalone always-on-top desktop lyrics window.
    desktop_lyrics: bool,
    /// Lock the desktop lyrics window for mouse click-through.
    desktop_lyrics_locked: bool,
    /// Optional WLED UDP target (`host:port`) for live DRGB room sync.
    wled_addr: String,
    /// Bezel screen-edge lighting overlay settings.
    edge_glow_on: bool,
    edge_glow_mode: crate::edge_overlay::GlowMode,
    edge_auto_colors: bool,
    edge_two_color: bool,
    edge_primary_hex: String,
    edge_secondary_hex: String,
    edge_thickness: f32,
    edge_glow_spread: f32,
    edge_opacity: f32,
    edge_speed: f32,
    edge_corner_radius: f32,
    edge_edges: crate::edge_overlay::EdgeFlags,
    edge_taskbar_inset: bool,
    edge_pause_fullscreen: bool,
    edge_disabled_monitors: Vec<String>,
    edge_monitor_gains: std::collections::HashMap<String, f32>,
    edge_custom_presets: Vec<crate::edge_overlay::CustomMoodPreset>,
    edge_new_preset_name: String,
    edge_test_beat_until: Option<std::time::Instant>,
    /// Now-playing lyrics display mode (Classic / Constellation / Subtitle / Plain).
    lyric_mode: LyricMode,
    /// Pure-black high-contrast background in lyrics/constellation view.
    high_contrast_lyrics: bool,
    /// Bezel v0.4.0 3D pointer parallax & auto-focus camera in Constellation lyrics.
    pub constellation_3d: bool,
    /// User-hidden Home feed shelf titles (issue #32).
    home_hidden: Vec<String>,
    /// User-preferred Home feed shelf order (issue #32).
    home_order: Vec<String>,
    /// User-created local-only playlists (#36), persisted in `local_playlists.json`.
    local_playlists: Vec<LocalPlaylist>,
    /// Merge local music into the unified Downloads list (PR #2391).
    pub sync_local_to_downloads: bool,
    home_customize_open: bool,
    /// Stylised cover art treatment in Now Playing.
    cover_style: cover_style::CoverStyle,
    /// Global Bluetooth/device lyric sync offset in milliseconds (`-10_000..=10_000`).
    lyric_sync_offset_ms: i32,
    /// Non-persisted layout/animation state for Constellation lyrics.
    constellation_state: constellation::ConstellationState,
    lyric_prefs: lyric_prefs::Prefs,
    lyric_view: karaoke::View,
    lyric_clock: lyric_prefs::Clock,
    /// Rotation of a "record" cover (radians); advances only while playing.
    record_angle: f64,

    // account / misc
    logged_in: bool,
    /// The Spotify transfer, running on the network runtime.
    transfer: Arc<crate::transfer::Transfer>,
    xfer: transfer::Setup,
    /// Listen together: the room we're in, if any.
    jam: jam::Session,
    /// Listen together: the relay to use; empty for the app's own.
    jam_server: String,
    /// This device's ids on the relay. They are derived from the data directory the first
    /// time and kept, so a reconnect joins as the same member rather than a stranger.
    jam_user: String,
    jam_device: String,
    /// Listen Together on the party server (ui/party.rs): the session and whether
    /// the jam page shows it instead of the relay jam.
    party: party::Session,
    party_view: bool,
    signing_in: Arc<AtomicBool>,
    toast: Option<(String, f64)>,
    /// What the toast up now can undo.
    undo: Option<undo::Undo>,

    // updates
    updater: Option<crate::update::Updater>,
    /// What Settings › Storage measures and clears.
    storage: crate::cache::Storage,
    /// Automatically check, download, and install updates on exit.
    pub auto_update: bool,
    pub sleep_until: Option<std::time::Instant>,
    pub sleep_after_track: bool,
    sleep_fade_start_volume: Option<f32>,
    /// Show total track duration instead of remaining time on Now Playing scrubber.
    pub show_total_duration: bool,
    /// Automatically download liked songs to offline storage.
    pub auto_download_liked: bool,
    /// Automatically download newly added tracks when opening downloaded playlists.
    pub auto_update_playlists: bool,
    pub auto_synced_playlists: std::collections::HashSet<String>,
    /// Filter search results to local tracks and downloaded music only.
    pub search_in_library: bool,
    /// Use Windows WASAPI exclusive bit-perfect audio mode.
    pub wasapi_exclusive: bool,
    /// BS2B headphone crossfeed DSP.
    pub crossfeed: bool,
    /// Automatically switch EQ curve per output device.
    pub auto_device_eq: bool,
    /// Saved EQ band gains per output device id (`"default"` for system default).
    pub device_eq: HashMap<String, crate::audio::eq::Gains>,
    /// Saved speed & EQ settings per track ID (Aeri `#1247`).
    pub song_sound: HashMap<String, SongSound>,
    /// Native Subsonic / Navidrome personal media server config.
    pub subsonic: crate::subsonic::SubsonicConfig,
    pub subsonic_status: Arc<std::sync::Mutex<Option<Result<String, String>>>>,
    /// Discovered LAN Chromecast / AirPlay receivers: `(scanning, devices)`.
    pub cast_devices: Arc<std::sync::Mutex<(bool, Vec<crate::cast::CastDevice>)>>,
    /// Peak replay timestamp (seconds) for current song heatmap.
    pub most_replayed: Option<f32>,
    /// Filter year for listening recap/replay stats.
    pub replay_year: Option<u32>,
    /// Updates from the nightly channel rather than stable.
    update_nightly: bool,
    /// When the last automatic update check ran (app time, s).
    update_checked: Option<f64>,
    update_announced: bool,
    /// The newest .deb version whose "update is out" dialog was shown, so it isn't
    /// re-announced on every check (the sidebar keeps saying so until it's installed).
    update_seen: Option<String>,
    /// Release notes dialog (update ready, or "See all notes").
    notes_dialog: Option<notes::NotesDialog>,
    /// Version whose "Updated to" card is showing, on the first launch after an update.
    whats_new: Option<String>,
    /// The user picked "Restart to update": install on exit, then relaunch.
    restart_for_update: bool,
    /// Settings › Network: the saved proxy setting (`proxy::active()` is this run's),
    /// the mode picked on the page, the custom address being typed, its error, and
    /// the last connection test (`Some(None)` while one runs).
    proxy_saved: crate::proxy::Setting,
    proxy_mode: crate::proxy::Setting,
    proxy_url: String,
    proxy_error: Option<String>,
    proxy_test: Arc<std::sync::Mutex<ProxyTest>>,
    /// Close and start again (the proxy changed).
    restart_app: bool,
    /// The media controls' cover as a local file (video id, `file://` path), fetched
    /// through the proxy: Windows would otherwise download the URL itself, directly.
    media_cover: Arc<std::sync::Mutex<Option<(String, String)>>>,

    // window
    /// Clicking × hides the window to the tray instead of quitting.
    close_to_tray: bool,
    /// Launch at login, read from the OS once at startup and written through
    /// `crate::autostart` (the OS keeps the truth; see `autostart.rs`).
    launch_at_login: bool,
    /// Settings › Window: draw with wgpu (Vulkan) from the next start (renderer.rs).
    pub(super) wgpu_renderer: bool,
    /// The app icon (`appicon::ALL` id) shown on the window and in the tray.
    app_icon: &'static str,
    /// The tray icon, up from the first frame (ForkChord's tray: Open, transport,
    /// Launch at login, Quit). None when it couldn't be had, or the session is --no-tray.
    tray: Option<crate::tray::Tray>,
    /// When the tray icon was last registered (Windows re-registers it now and then).
    #[cfg_attr(not(windows), allow(dead_code))]
    tray_registered_at: Option<std::time::Instant>,
    /// After a failed icon registration, don't try again until then (one attempt per
    /// re-register interval, not per frame).
    tray_retry_at: Option<std::time::Instant>,
    /// What the tray's Play/Pause label last said, so it only changes with the player.
    /// This session runs without any tray icon (--no-tray): × quits for real.
    tray_off: bool,
    /// Why the tray can't work on this system (`tray::Unsupported`), shown under the
    /// setting.
    tray_error: Option<String>,
    /// Frames left to keep re-asserting a show (some shells drop the first one).
    show_asserts: u8,
    /// When this copy started, so a close that arrives moments later can be told
    /// apart from a user's click on ×.
    started_at: std::time::Instant,
    /// Closing for real (Quit from the tray, restart to update): don't hide.
    exiting: bool,
    /// Minimized, or hidden in the tray: the window's geometry isn't worth saving.
    window_hidden: bool,
    /// Settings › Window: a notification for each new song while the window is in the background.
    song_notifications: bool,
    /// Made when first needed.
    notifier: Option<crate::notify::Notifier>,
    /// The playback generation last looked at for a notification, and its song.
    notified: Option<(u64, String)>,
    /// The window is behind the tray icon (a close with "Close to tray" on).
    hidden_to_tray: bool,
    /// eframe's saved window geometry ("window") from the last time it was visible.
    good_window: Option<String>,
    /// The sidebar is a narrow icon rail.
    sidebar_collapsed: bool,
    /// The sidebar playlists' order (by id), and the ones hidden from it.
    playlist_order: Vec<String>,
    hidden_playlists: HashSet<String>,
    /// Playlists kept at the top of the sidebar and Library › Playlists, last pinned first.
    pinned: Vec<String>,
    /// Playlist id picked last in Add to playlist, for Ctrl+click quick add (ytm-rs #1281).
    last_add_playlist: Option<String>,
    /// The collection page whose inline search is open, and what's typed in it.
    coll_search: Option<(String, String)>,
    /// What's typed into Settings' own search box, which hides the rows it doesn't
    /// match. Session-only: a new visit starts clean.
    settings_search: String,
    /// The category Settings shows, one at a time (a search shows them all).
    settings_tab: pages::SettingsTab,
    /// The command palette (Ctrl+K).
    palette: palette::Palette,
    actions: Vec<Action>,
    dialog: Option<Dialog>,
    share_pending: Option<String>,
    smoke: Option<String>,
    /// The one part of egui's memory that's saved (see `save`).
    zoom: f32,
}

/// Longest crossfade offered, in seconds.
pub(super) const CROSSFADE_MAX: u32 = 12;

/// The equalizer's bands as saved: ten comma-separated dB values.
fn parse_gains(s: &str) -> Option<crate::audio::eq::Gains> {
    let mut out = [0.0; 10];
    let mut parts = s.split(',');
    for g in &mut out {
        *g = parts.next()?.trim().parse::<f32>().ok().filter(|v| v.is_finite())?.clamp(-crate::audio::eq::MAX_DB, crate::audio::eq::MAX_DB);
    }
    parts.next().is_none().then_some(out)
}

/// The song an Automix handoff came from. Its last stretch is still what you hear
/// while the next one eases in, so the player keeps showing it (with its art and
/// lyrics) until the next song is the louder of the two rather than switching at
/// the first beat of the blend.
pub(super) struct MixFrom {
    pub(super) track: Track,
    /// Its length and the handoff's length, in seconds.
    pub(super) total: f32,
    pub(super) mix: f32,
    /// The audio thread has taken the handoff: the position reads the next song's again.
    pub(super) started: bool,
    /// The player has handed the screen to the next song. The mix keeps running after
    /// that, with this song's tail under it, so the "Mixing" caption stays until its end.
    pub(super) released: bool,
}

impl App {
    pub fn new(
        backend: Backend,
        audio: AudioHandle,
        ch: Channels,
        media: Option<Media>,
        bg: Option<Background>,
        no_tray: bool,
        storage: Option<&dyn eframe::Storage>,
    ) -> Self {
        let get = |k: &str| storage.and_then(|s| s.get_string(k));
        // Dev hook: YTM_FONT=<font name> tries a font without saving it.
        // The default font is JetBrains Mono Nerd — a developer-grade monospace that
        // carries the Nerd Font glyph set. The listener's saved choice (or "Theme's
        // font" if they cleared it) takes over once they pick one.
        theme::set_font_choice(&dev_var("YTM_FONT").map(str::to_owned).or_else(|| get("font")).unwrap_or_else(|| "JetBrains Mono Nerd".to_owned()));
        let discord_enabled = get("discord_enabled").is_none_or(|v| v == "1");
        let discord_prefs = get("discord")
            .and_then(|s| crate::discord::Prefs::from_saved(&s))
            .unwrap_or_else(|| crate::discord::Prefs::migrated(&get("discord_options").unwrap_or_default()));
        let (discord_dir, pictures) = (backend.data_dir().to_owned(), discord_prefs.images.clone());
        backend.spawn(async move {
            let _ = tokio::task::spawn_blocking(move || crate::discord_artwork::prune_custom(&discord_dir, &pictures)).await;
        });
        let app_icon = crate::appicon::load(backend.data_dir());
        let wgpu_renderer = crate::renderer::load(backend.data_dir()) == crate::renderer::Renderer::Wgpu;
        // Updates reinstall the shortcuts with the classic icon: always put ours back,
        // and keep the Start menu link pointing at this exe.
        crate::appicon::sync_shortcuts(app_icon, backend.data_dir());
        crate::downloads::init(backend.data_dir(), &get("download_dir").unwrap_or_default());
        crate::lastfm::init(backend.data_dir());
        crate::listenbrainz::init(backend.data_dir());
        crate::local::init(backend.data_dir());
        if let Some(q) = get("download_quality") {
            crate::downloads::set_quality(crate::downloads::Quality::from_key(&q));
        }
        if let Some(p) = get("prefer_local_audio") {
            crate::local::set_prefer_local_audio(p == "1");
        }
        let logged_in = backend.is_logged_in();
        // Before any request: a song started at launch (dev hooks) must see this setting.
        backend.set_high_quality(get("high_quality").is_none_or(|v| v == "1"));
        let hide_explicit = get("hide_explicit").is_some_and(|v| v == "1");
        let restricted_mode = get("restricted_mode").is_some_and(|v| v == "1");
        backend.set_hide_explicit(hide_explicit, restricted_mode);
        let show_podcasts = get("podcasts").is_some_and(|v| v == "1");
        let show_comments = get("comments").is_some_and(|v| v == "1");
        crate::ytm::set_podcasts(show_podcasts);
        // Before any request: a song started at launch must see the addon sources too.
        // They live in their own atomically-written file (see `sources`), which says
        // the last word whenever it exists — empty included, or removals would come
        // back from app.ron's older copy. app.ron is only the first run's, before
        // that file exists.
        let (hires_source, hires_disabled_saved) = match crate::sources::load(backend.data_dir()) {
            Some(s) => (s.hires_source, s.hires_disabled),
            None => (get("hires_source").unwrap_or_default(), get("hires_disabled").unwrap_or_default()),
        };
        let hires_sources: Vec<String> = dedupe_hires(hires_source.lines().map(str::trim).filter(|l| !l.is_empty()));
        // The switched-off ones, saved as their links, survive reordering and removals.
        let hires_disabled: std::collections::HashSet<String> = hires_disabled_saved.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect();
        let hires_enabled: Vec<bool> = hires_sources.iter().map(|s| !hires_disabled.contains(s.as_str())).collect();
        let hires_on: Vec<&str> = hires_sources.iter().enumerate().filter(|(i, _)| hires_enabled[*i]).map(|(_, s)| s.as_str()).collect();
        backend.set_hires_source(&hires_on.join("\n"));
        let prefer_atmos = get("prefer_atmos").is_some_and(|v| v == "1");
        backend.set_prefer_atmos(prefer_atmos);
        let show_nerd_stats = get("show_nerd_stats").is_some_and(|v| v == "1");
        // The fork's own default: start every song from YouTube at once and swap the
        // hi-res copy in when a source answers. A save that turned it off ("0") keeps it off.
        let disable_direct_stream = get("disable_direct_stream").is_none_or(|v| v == "1");
        backend.set_disable_direct_stream(disable_direct_stream);
        // Before any request: a song started at launch must see the music sources too.
        let jiosaavn = get("jiosaavn").is_some_and(|v| v == "1");
        let jiosaavn_quality = crate::providers::SaavnQuality::from_key(&get("jiosaavn_quality").unwrap_or_default());
        let monochrome = get("monochrome").is_some_and(|v| v == "1");
        let addons_on = get("addons_on").is_none_or(|v| v == "1");
        let mono_servers_on = get("mono_servers_on").is_some_and(|v| v == "1");
        let youtube_on = get("youtube_on").is_none_or(|v| v == "1");
        let mono_source = get("mono_servers").unwrap_or_default();
        let mono_servers: Vec<String> = mono_source.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect();
        // The sources' saved order, with any row a new version added at its default place.
        let source_order = {
            let mut order: Vec<crate::backend::MusicSource> = get("source_priority").unwrap_or_default().lines().filter_map(crate::backend::MusicSource::from_key).collect();
            for kind in crate::backend::MusicSource::ALL {
                if !order.contains(&kind) {
                    order.push(kind);
                }
            }
            order.truncate(crate::backend::MusicSource::ALL.len());
            order
        };
        let source_cfg: Vec<(crate::backend::MusicSource, bool)> = source_order
            .iter()
            .map(|kind| {
                let on = match kind {
                    crate::backend::MusicSource::Addons => addons_on,
                    crate::backend::MusicSource::MonoServers => mono_servers_on,
                    crate::backend::MusicSource::Monochrome => monochrome,
                    crate::backend::MusicSource::JioSaavn => jiosaavn,
                    crate::backend::MusicSource::Youtube => youtube_on,
                };
                (*kind, on)
            })
            .collect();
        backend.set_monochrome_servers(&mono_servers.join("\n"));
        backend.set_saavn_quality(jiosaavn_quality);
        backend.set_sources(&source_cfg);
        backend.request(Req::Home(None));
        if logged_in {
            backend.request(Req::Library);
            backend.request(Req::Account);
            backend.warm_signed_in();
        }
        let transfer_handle = {
            let b = backend.clone();
            crate::transfer::Transfer::new(backend.data_dir(), Arc::new(move || b.wake()))
        };
        let data_dir = backend.data_dir().to_owned();
        let mobile_connect = Some(std::sync::Arc::new(crate::mobile_connect::MobileConnect::start(data_dir.clone(), {
            let b = backend.clone();
            move || b.wake()
        })));
        let listening_scope = crate::webmusic::Session::load(&data_dir).and_then(|s| s.account_scope());
        let edge_monitor_gains: std::collections::HashMap<String, f32> = get("edge_monitor_gains").and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default();
        let mut app = Self {
            backend,
            audio,
            ch,
            media,
            discord: discord_enabled.then(crate::discord::Discord::spawn).flatten(),
            discord_link: None,
            discord_link_token: crate::vault::get("discord token", &data_dir).and_then(|b| String::from_utf8(b).ok()),
            discord_link_user: get("discord_user").and_then(|s| serde_json::from_str(&s).ok()),
            discord_link_busy: false,
            discord_prefs,
            discord_enabled,
            discord_sent: None,
            discord_updates: Default::default(),
            discord_finished: None,
            discord_edit: None,
            discord_applied: None,
            discord_artwork: Default::default(),
            lastfm_user: crate::lastfm::user(),
            lastfm_busy: Default::default(),
            lastfm_result: Default::default(),
            lastfm_api_key_draft: crate::lastfm::custom_credentials().as_ref().map(|(k, _)| k.clone()).unwrap_or_default(),
            lastfm_secret_draft: crate::lastfm::custom_credentials().as_ref().map(|(_, s)| s.clone()).unwrap_or_default(),
            lastfm_custom_open: crate::lastfm::custom_credentials().is_some(),
            pano_busy: Default::default(),
            pano_result: Default::default(),
            scrobble: None,
            listenbrainz_user: crate::listenbrainz::user(),
            listenbrainz_token_draft: String::new(),
            listenbrainz_busy: Default::default(),
            listenbrainz_result: Default::default(),
            lb_scrobble: None,
            resume_at: None,
            resume_counts: false,
            resume_as_song: false,
            listened_at: 0,
            queue_checked: None,
            was_focused: false,
            queue_source: None,
            played_title: None,
            play_pending: None,
            bg,
            page: Page::Home,
            back: Vec::new(),
            forward: Vec::new(),
            page_changed: 0.0,
            loading: false,
            load_failed: false,
            search_text: String::new(),
            search_synced: String::new(),
            recent_searches: get("recent_searches").and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default(),
            search_pending: false,
            suggestions: Default::default(),
            suggest_cache: VecDeque::new(),
            suggest_sel: None,
            suggest_round: 0,
            forgets_pending: 0,
            suggest_due: None,
            home: None,
            home_loading: true,
            home_mood: false,
            reco: Default::default(),
            reco_asked: None,
            home_rows: Default::default(),
            hero_page: 0,
            hero_at: 0.0,
            gacha: None,
            gacha_pool: Vec::new(),
            discover: Vec::new(),
            all_time_hits: Vec::new(),
            community: Vec::new(),
            live_shows: Vec::new(),
            videos_for_you: Vec::new(),
            zoom: 1.0,
            explore: None,
            mood: None,
            search: None,
            search_scope: Default::default(),
            lists: Lists::default(),
            sorts: sorts::ListSorts::default(),
            sorting: HashMap::new(),
            artist: None,
            subscriptions: actions::Subscriptions::default(),
            shelf: None,
            shelf_pending: None,
            library: None,
            library_requested: std::time::Instant::now(),
            history: None,
            uploads: None,
            local: crate::local::tracks(),
            local_seen: crate::local::revision(),
            local_added: Default::default(),
            downloads: None,
            downloads_seen: 0,
            download_runs: Vec::new(),
            all_downloaded: HashMap::new(),
            picked_uploads: Default::default(),
            liked: HashSet::new(),
            selection: Selection::default(),
            account_name: None,
            account_avatar: None,
            channels: None,
            channels_asked: None,
            switching_to: None,
            sidebar_cache: None,
            queue: Queue::new(match get("repeat").as_deref() {
                Some("all") => Repeat::All,
                Some("one") => Repeat::One,
                _ => Repeat::Off,
            }),
            generation: 0,
            buffering: false,
            skip_streak: 0,
            recoveries: 0,
            autoplay: get("autoplay").is_none_or(|v| v == "1"),
            shuffle_mode: get("shuffle_mode").map_or(ShuffleMode::Off, |v| ShuffleMode::from_key(&v)),
            listening: crate::listening::Listening::load(&data_dir, listening_scope.as_deref()),
            listening_scope,
            watched: None,
            watched_frame: 0.0,
            normalize: get("normalize").map_or_else(Default::default, |v| crate::audio::Normalize::from_key(&v)),
            preamp_db: get("preamp_db").and_then(|v| v.parse().ok()).unwrap_or(0.0),
            log_volume: get("log_volume").is_none_or(|v| v == "1"),
            high_quality: get("high_quality").is_none_or(|v| v == "1"),
            play_songs: get("play_songs").is_none_or(|v| v == "1"),
            show_video: dev_var("YTM_VIDEO").is_some() || get("show_video").is_some_and(|v| v == "1"),
            video_pref: None,
            video_quality: get("video_quality").and_then(|v| v.parse().ok()).filter(|h| VIDEO_QUALITIES.contains(h)).unwrap_or(720),
            video: None,
            video_frame: None,
            video_fill: get("video_fill").is_some_and(|v| v == "1"),
            video_content: None,
            video_content_at: 0.0,
            ambient_light: get("ambient_light").is_some_and(|v| v == "1"),
            glow: None,
            hide_search_videos: get("hide_search_videos").is_some_and(|v| v == "1"),
            hide_explicit,
            show_podcasts,
            show_comments,
            restricted_mode,
            playing_as: None,
            music_videos: HashMap::new(),
            output_device: get("output_device").filter(|d| !d.is_empty()).map(|id| (id, get("output_device_name").unwrap_or_default())),
            output_devices: Vec::new(),
            updater: None,
            storage: Default::default(),
            close_to_tray: !no_tray && get("close_to_tray").is_none_or(|v| v == "1"),
            launch_at_login: crate::autostart::enabled(),
            wgpu_renderer,
            app_icon,
            tray: None,
            tray_registered_at: None,
            tray_retry_at: None,
            tray_off: no_tray,
            tray_error: None,
            show_asserts: 0,
            started_at: std::time::Instant::now(),
            exiting: false,
            window_hidden: false,
            song_notifications: get("song_notifications").is_some_and(|v| v == "1"),
            notifier: None,
            notified: None,
            hidden_to_tray: false,
            good_window: get("window"),
            sidebar_collapsed: get("sidebar_collapsed").is_none_or(|v| v == "1"),
            playlist_order: get("playlist_order").map(|v| v.lines().filter(|l| !l.is_empty()).map(str::to_owned).collect()).unwrap_or_default(),
            hidden_playlists: get("hidden_playlists").map(|v| v.lines().filter(|l| !l.is_empty()).map(str::to_owned).collect()).unwrap_or_default(),
            pinned: get("pinned_playlists").and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default(),
            last_add_playlist: get("last_add_playlist").filter(|s| !s.is_empty()),
            coll_search: None,
            update_checked: None,
            auto_update: get("auto_update").is_none_or(|v| v == "1"),
            sleep_until: None,
            sleep_after_track: false,
            sleep_fade_start_volume: None,
            show_total_duration: get("show_total_duration").is_some_and(|v| v == "1"),
            auto_download_liked: get("auto_download_liked").is_some_and(|v| v == "1"),
            auto_update_playlists: get("auto_update_playlists").is_some_and(|v| v == "1"),
            auto_synced_playlists: Default::default(),
            search_in_library: false,
            wasapi_exclusive: get("wasapi_exclusive").is_some_and(|v| v == "1"),
            crossfeed: get("crossfeed").is_some_and(|v| v == "1"),
            auto_device_eq: get("auto_device_eq").is_some_and(|v| v == "1"),
            device_eq: get("device_eq").and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default(),
            song_sound: get("song_sound").and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default(),
            subsonic: crate::subsonic::SubsonicConfig {
                url: get("subsonic_url").unwrap_or_default(),
                username: get("subsonic_user").unwrap_or_default(),
                password: crate::vault::get("subsonic password", &data_dir)
                    .and_then(|b| String::from_utf8(b).ok())
                    .or_else(|| {
                        let legacy = get("subsonic_pass").filter(|s| !s.is_empty())?;
                        let _ = crate::vault::set("subsonic password", &data_dir, legacy.as_bytes());
                        Some(legacy)
                    })
                    .unwrap_or_default(),
            },
            subsonic_status: Arc::new(std::sync::Mutex::new(None)),
            cast_devices: Arc::new(std::sync::Mutex::new((false, Vec::new()))),
            most_replayed: None,
            replay_year: None,
            // A nightly build stays on nightlies until told otherwise.
            update_nightly: get("update_channel").map_or_else(|| crate::update::is_nightly(&crate::update::build_version()), |v| v == "nightly"),
            update_announced: false,
            update_seen: get("update_seen"),
            notes_dialog: None,
            // First launch of a newer version than last time: show what changed.
            // YTM_WHATS_NEW=1 shows the card for this version regardless.
            whats_new: {
                let current = crate::update::current_version();
                let last = get("last_version");
                (std::env::var_os("YTM_WHATS_NEW").is_some() || last.is_some_and(|v| crate::update::newer(&current, &v))).then_some(current)
            },
            restart_for_update: false,
            proxy_saved: crate::proxy::active().clone(),
            proxy_mode: crate::proxy::active().clone(),
            proxy_url: match crate::proxy::active() {
                crate::proxy::Setting::Custom(u) => u.clone(),
                _ => String::new(),
            },
            proxy_error: None,
            proxy_test: Default::default(),
            restart_app: false,
            media_cover: Default::default(),
            radio_pending: false,
            used_radio_seeds: Default::default(),
            radio_retry_at: None,
            seek_drag: None,
            art_key: None,
            track_art: None,
            clip_art: Default::default(),
            clip_shown: false,
            clip_leads: None,
            canvas_covers: Default::default(),
            canvas_apple_done: Default::default(),
            canvas_apple_waiting: Default::default(),
            canvas_missed: Default::default(),
            canvas_waiting: Default::default(),
            motion_views: Default::default(),
            signature_api: get("signature_api").unwrap_or_default(),
            signature_tex: Default::default(),
            signature_images: Default::default(),
            signature_missed: Default::default(),
            signature_waiting: Default::default(),
            hires_sources,
            hires_enabled,
            hires_adding: false,
            hires_draft: String::new(),
            hires_focus: false,
            hires_tests: Default::default(),
            prefer_atmos,
            addons_on,
            mono_servers_on,
            youtube_on,
            source_order,
            jiosaavn,
            jiosaavn_quality,
            monochrome,
            mono_servers,
            mono_tests: Default::default(),
            saavn_test: Default::default(),
            monochrome_test: Default::default(),
            provider_adding: false,
            provider_draft: String::new(),
            provider_focus: false,
            provider_tests: Default::default(),
            provider_last: None,
            audio_info: None,
            show_nerd_stats,
            stream_stats: None,
            upgrading_quality: false,
            upgrade_asked: false,
            disable_direct_stream,
            art_changed: -10.0,
            accent: theme::RED,
            theme_id: crate::preset::DEFAULT_ID.to_owned(),
            active_theme: get("active_theme").filter(|s| crate::preset::valid_id(s)),
            theme_store: theme_store::StoreState::default(),
            hook_preview: Default::default(),
            chrome_applied: None,
            // Dev hook: YTM_APPEARANCE=light|dark|system tries a mode without saving it.
            appearance: theme::Appearance::from_key(&dev_var("YTM_APPEARANCE").map(str::to_owned).or_else(|| get("appearance")).unwrap_or_default()),
            accent_controls: get("accent_controls").is_some_and(|v| v == "1"),
            anim_bg: get("anim_bg").is_none_or(|v| v == "1"),
            reactive_bg: get("reactive_bg").is_none_or(|v| v == "1"),
            disable_blur: get("disable_blur").is_some_and(|v| v == "1"),
            win_glass_surface: get("win_glass_surface").is_some_and(|v| v == "1"),
            hide_cover_art: get("hide_cover_art").is_some_and(|v| v == "1"),
            vol_wheel_step: get("vol_wheel_step").and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite()).unwrap_or(0.04).clamp(0.01, 0.15),
            sponsorblock: get("sponsorblock").is_some_and(|v| v == "1"),
            crossfade: get("crossfade").is_some_and(|v| v == "1"),
            automix: get("automix").is_some_and(|v| v == "1"),
            handoff: false,
            pending_mix: None,
            mix_from: None,
            crossfade_secs: get("crossfade_secs").and_then(|v| v.parse().ok()).unwrap_or(5).clamp(1, CROSSFADE_MAX),
            eq_on: get("eq").is_some_and(|v| v == "1"),
            eq_gains: get("eq_gains").and_then(|v| parse_gains(&v)).unwrap_or_default(),
            eq_no_clip: get("eq_no_clip").is_none_or(|v| v == "1"),
            tempo_on: get("tempo").is_some_and(|v| v == "1"),
            speed: 1.0,
            segments: None,
            segment_skipped: f64::NEG_INFINITY,
            bg_time: 0.0,
            last_frame: 0.0,
            search_rect: None,
            search_focused: false,
            search_refocus: false,
            forget_held: false,
            forgetting: None,
            wheel: wheel::Glide::default(),
            np_open: false,
            np_tab: if get("np_art").is_some_and(|v| v == "1") { NpTab::Art } else { NpTab::Lyrics },
            np_bg: get("np_bg").and_then(|v| crate::preset::BgMode::from_name(&v)),
            animated_covers: get("animated_covers").is_none_or(|v| v == "1"),
            visual: theme::VisualPreset::from_key(&get("visual_preset").unwrap_or_default()),
            reduce_motion: get("reduce_motion").is_some_and(|v| v == "1"),
            cover_fx: get("cover_fx").is_none_or(|v| v == "1"),
            lyric_fx: get("lyric_fx").is_none_or(|v| v == "1"),
            lyric_light: get("lyric_light").is_some_and(|v| v == "1"),
            plain_style: None,
            row_drag: None,
            keybinds: keybinds::State::load(&get),
            global_hotkeys: get("global_hotkeys").is_none_or(|v| v == "1"),
            hotkeys: None,
            local_music_dir: get("local_music_dir").map(std::path::PathBuf::from).filter(|p| p.is_dir()),
            connect_enabled: get("connect_enabled").is_some_and(|v| v == "1"),
            connect: None,
            connect_last_state: None,
            connect_last_push: 0.0,
            connect_unmuted_volume: 0.6,
            mobile_connect,
            mobile_manual_addr: String::new(),
            mobile_last_state: None,
            mobile_last_push: 0.0,
            mobile_last_queue: None,
            tray_popup_open: false,
            queue_open: false,
            fullscreen: false,
            video_full: false,
            mini: mini::Mini::load(get),
            lyrics: None,
            lyrics_extras: None,
            decorations_key: None,
            extras_asked: None,
            show_roman: get("show_roman").is_none_or(|v| v == "1"),
            show_trans: get("show_trans").is_none_or(|v| v == "1"),
            lyrics_full_rate: get("lyrics_full_rate").is_some_and(|v| v == "1"),
            dock_lyrics_pill: get("dock_lyrics_pill").is_none_or(|v| v == "1"),
            desktop_lyrics: get("desktop_lyrics").is_some_and(|v| v == "1"),
            desktop_lyrics_locked: get("desktop_lyrics_locked").is_some_and(|v| v == "1"),
            wled_addr: {
                let addr = get("wled_addr").unwrap_or_default();
                crate::lighting::set_wled_addr(&addr);
                addr
            },
            edge_glow_on: get("edge_glow_on").is_some_and(|v| v == "1"),
            edge_glow_mode: get("edge_glow_mode").map_or_else(Default::default, |v| glow_mode_from_key(&v)),
            edge_auto_colors: get("edge_auto_colors").is_none_or(|v| v == "1"),
            edge_two_color: get("edge_two_color").is_none_or(|v| v == "1"),
            edge_primary_hex: get("edge_primary_hex").filter(|s| crate::edge_overlay::hex_to_rgb(s).is_some()).unwrap_or_else(|| "#f5e1b8".to_owned()),
            edge_secondary_hex: get("edge_secondary_hex").filter(|s| crate::edge_overlay::hex_to_rgb(s).is_some()).unwrap_or_else(|| "#d98254".to_owned()),
            edge_thickness: get("edge_thickness").and_then(|v| v.parse::<f32>().ok()).unwrap_or(16.0).clamp(2.0, 48.0),
            edge_glow_spread: get("edge_glow_spread").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.72).clamp(0.1, 1.0),
            edge_opacity: get("edge_opacity").and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.92).clamp(0.1, 1.0),
            edge_speed: get("edge_speed").and_then(|v| v.parse::<f32>().ok()).unwrap_or(1.0).clamp(0.2, 2.5),
            edge_corner_radius: get("edge_corner_radius").and_then(|v| v.parse::<f32>().ok()).unwrap_or(16.0).clamp(0.0, 40.0),
            edge_edges: get("edge_edges").and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default(),
            edge_taskbar_inset: get("edge_taskbar_inset").is_some_and(|v| v == "1"),
            edge_pause_fullscreen: get("edge_pause_fullscreen").is_some_and(|v| v == "1"),
            edge_disabled_monitors: {
                let disabled: Vec<String> = get("edge_disabled_monitors").and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default();
                crate::edge_overlay::set_monitor_overrides(disabled.clone(), edge_monitor_gains.clone());
                disabled
            },
            edge_monitor_gains,
            edge_custom_presets: get("edge_custom_presets").and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default(),
            edge_new_preset_name: String::new(),
            edge_test_beat_until: None,
            lyric_mode: get("lyric_mode").map_or_else(Default::default, |v| LyricMode::from_key(&v)),
            high_contrast_lyrics: get("high_contrast_lyrics").is_some_and(|v| v == "1"),
            constellation_3d: get("constellation_3d").is_none_or(|v| v == "1"),
            home_hidden: get("home_hidden").and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default(),
            home_order: get("home_order").and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default(),
            local_playlists: load_local_playlists(&data_dir, get("local_playlists").as_deref()),
            sync_local_to_downloads: get("sync_local_to_downloads").is_some_and(|v| v == "1"),
            home_customize_open: false,
            cover_style: get("cover_style").map_or_else(Default::default, |v| cover_style::CoverStyle::from_key(&v)),
            lyric_sync_offset_ms: get("lyric_sync_offset_ms")
                .and_then(|v| v.parse::<i32>().ok())
                .unwrap_or(0)
                .clamp(SYNC_OFFSET_MIN_MS, SYNC_OFFSET_MAX_MS),
            constellation_state: constellation::ConstellationState::default(),
            lyric_prefs: lyric_prefs::Prefs::load(&get),
            lyric_view: Default::default(),
            lyric_clock: Default::default(),
            record_angle: 0.0,
            logged_in,
            signing_in: Default::default(),
            transfer: transfer_handle,
            xfer: Default::default(),
            jam: Default::default(),
            jam_server: String::new(),
            jam_user: String::new(),
            jam_device: String::new(),
            party: Default::default(),
            party_view: false,
            toast: None,
            undo: None,
            settings_search: String::new(),
            settings_tab: Default::default(),
            palette: Default::default(),
            actions: Vec::new(),
            dialog: None,
            share_pending: None,
            smoke: None,
        };
        app.request_liked(false);
        // The transitions multiplier, before the first frame styles its animation time.
        theme::set_motion(!app.reduce_motion);
        // A saved bundle re-asserts itself at launch, so a setting it came to own since
        // (the lyrics' intensive glow) is in force, not merely remembered. Dev hook:
        // YTM_VISUAL=barebones|high tries a preset without saving it as the listener's.
        if let Some(v) = dev_var("YTM_VISUAL") {
            app.visual = theme::VisualPreset::from_key(v);
            app.apply_visual(None);
        } else if app.visual != theme::VisualPreset::Custom {
            app.apply_visual(None);
        }
        app.queue.hide_explicit = hide_explicit;
        app.sorts.sorts = get("list_sorts").and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
        // Dev hooks: YTM_SMOKE="query" searches and plays the first song ("id:<videoId>[,<videoId>…]"
        // plays that video; with YTM_VIDEO, shown as a video); YTM_SEARCH
        // only searches; YTM_PAGE opens a page; YTM_NOWPLAYING opens the overlay.
        if let Some(s) = get(SESSION_KEY).filter(|_| std::env::var_os("YTM_SMOKE").is_none()) {
            app.restore_session(&s);
        }
        let smoke = std::env::var("YTM_SMOKE").ok().filter(|q| !q.is_empty());
        if let Some(ids) = smoke.as_deref().and_then(|q| q.strip_prefix("id:")) {
            // "id:a,b,c" queues several.
            let track = |id: &str| Track { id: id.to_owned(), title: id.to_owned(), music_video: dev_var("YTM_VIDEO").is_some(), ..Default::default() };
            app.play_list(ids.split(',').map(track).collect(), 0);
        } else if let Some(q) = smoke {
            app.go(Page::Search(q.clone()));
            app.smoke = Some(q);
        } else if let Some(q) = std::env::var("YTM_SEARCH").ok().filter(|q| !q.is_empty()) {
            app.go(Page::Search(q));
        }
        match std::env::var("YTM_PAGE").as_deref() {
            Ok("home") => app.go(Page::Home),
            Ok("new") | Ok("explore") => app.go(Page::New),
            Ok("library") => app.go(Page::Library(LibTab::Playlists)),
            Ok("uploads") => app.go(Page::Library(LibTab::Uploads)),
            Ok("liked") => app.go(Page::Library(LibTab::Songs)),
            Ok("history") => app.go(Page::Library(LibTab::History)),
            Ok("settings") => app.go(Page::Settings),
            Ok("transfer") => app.go(Page::Transfer),
            Ok("jam") => app.go(Page::Jam),
            Ok(p) if p.starts_with("album:") => app.go(Page::Album(p[6..].to_owned())),
            Ok(p) if p.starts_with("mood:") => app.go(Page::Mood(p[5..].to_owned())),
            Ok(p) if p.starts_with("artist:") => app.go(Page::Artist(p[7..].to_owned())),
            Ok(p) if p.starts_with("playlist:") => app.go(Page::Playlist(p[9..].to_owned())),
            Ok(p) if p.starts_with("search:") => app.go(Page::Search(p[7..].to_owned())),
            _ => {}
        }
        // YTM_UPLOAD=<file> uploads that file as if it had been picked.
        if let Some(f) = std::env::var_os("YTM_UPLOAD") {
            *app.picked_uploads.lock().unwrap_or_else(|e| e.into_inner()) = Some(vec![f.into()]);
        }
        // Dev hook: YTM_PROXY_INPUT=<address> opens Settings › Network on Custom with it typed in.
        if let Some(v) = dev_var("YTM_PROXY_INPUT") {
            app.proxy_mode = crate::proxy::Setting::Custom(String::new());
            app.proxy_url = v.to_owned();
        }
        if std::env::var("YTM_NOWPLAYING").is_ok() {
            app.np_open = true;
        }
        // Dev hook: YTM_NP_TAB=comments|upnext|art opens that panel.
        match std::env::var("YTM_NP_TAB").as_deref() {
            Ok("comments") => app.np_tab = NpTab::Comments,
            Ok("upnext") => app.np_tab = NpTab::UpNext,
            Ok("art") => app.np_tab = NpTab::Art,
            _ => {}
        }
        app.jam.name = get("jam_name").unwrap_or_default();
        app.jam_server = get("jam_server").unwrap_or_default();
        app.jam_user = get("jam_user").unwrap_or_default();
        app.jam_device = get("jam_device").unwrap_or_default();
        app.party.nickname = get("party_nickname").unwrap_or_default();
        app.party.server = get("party_server").unwrap_or_default();
        // Last launch's name, picture and playlists, so they show at once; the account
        // menu and the library replace them when they arrive.
        if app.logged_in
            && let Some(c) = get("account_cache").and_then(|j| serde_json::from_str::<AccountCache>(&j).ok())
        {
            app.account_name = c.name;
            app.account_avatar = c.avatar;
            app.sidebar_cache = Some(c.playlists).filter(|p| !p.is_empty());
        }
        // Last launch's Home, so it shows at once; the request above replaces it.
        // The bans apply to it too — a cache written before a ban isn't a loophole.
        if let Some(c) = std::fs::read(app.backend.data_dir().join(HOME_CACHE))
            .ok()
            .and_then(|b| serde_json::from_slice::<HomeCache>(&b).ok())
            .filter(|c| c.logged_in == app.logged_in && !c.shelves.is_empty())
        {
            let shelves = responses::drop_banned_shelves(c.shelves, &app.listening.banned);
            if !shelves.is_empty() {
                app.home = Some(HomeState { chips: c.chips, shelves, continuation: None, loading_more: None, picks_loading: false, picks_expanded: false });
            }
        }
        // Dev hook: YTM_QUEUE opens the queue drawer.
        if std::env::var_os("YTM_QUEUE").is_some() {
            app.queue_open = true;
        }
        jam::dev_hooks(&mut app);
        // First launch with an account: the taste starts from the account's history
        // and likes (see `Resp::SeedTaste`); what plays here takes over from there.
        if app.logged_in && !app.listening.seeded {
            app.backend.request(Req::SeedTaste);
        }
        app.rebuild_home_rows();
        app.audio.set_normalize(app.normalize);
        app.audio.set_preamp(app.preamp_db);
        if app.wasapi_exclusive {
            app.audio.set_exclusive(true);
        }
        if app.crossfeed {
            app.audio.set_crossfeed(true);
        }
        app.set_crossfade();
        app.set_eq();
        if app.global_hotkeys {
            app.hotkeys = crate::hotkeys::HotkeysManager::new();
        }
        if app.connect_enabled {
            app.connect = crate::connect::ConnectServer::start(crate::connect::DEFAULT_PORT);
        }
        if let Some(dir) = app.local_music_dir.clone() {
            std::thread::Builder::new().name("local-sync".into()).spawn(move || {
                crate::local::add_folder_recursive(&dir);
            }).ok();
        }
        app
    }

    pub fn clear_sleep_timer(&mut self) {
        self.sleep_until = None;
        self.sleep_after_track = false;
        if let Some(orig) = self.sleep_fade_start_volume.take() {
            self.audio.set_volume(orig);
        }
    }

    pub fn set_sleep_timer(&mut self, duration: std::time::Duration) {
        if let Some(orig) = self.sleep_fade_start_volume.take() {
            self.audio.set_volume(orig);
        }
        self.sleep_until = Some(std::time::Instant::now() + duration);
        self.sleep_after_track = false;
    }

    // ---------------------------------------------------------------- navigation

    fn go(&mut self, page: Page) {
        // An episode's show stands where a song's artist does; it opens as the playlist it is.
        let page = match page {
            Page::Artist(id) if crate::ytm::list_id(&id) != id => Page::Playlist(id),
            p => p,
        };
        self.np_open = false;
        if page == self.page {
            // Clicking the page you're on refreshes it.
            self.refresh();
            return;
        }
        // Leaving a page deloads its motion clips: no decoder keeps running unseen.
        self.motion_views.clear();
        // A settings search is for the session there: a new visit starts clean.
        if self.page == Page::Settings {
            self.settings_search.clear();
        }
        let prev = std::mem::replace(&mut self.page, page);
        self.back.push(prev);
        self.forward.clear();
        self.page_loaded();
    }

    fn nav_back(&mut self) {
        if self.np_open {
            self.np_open = false;
        } else if let Some(p) = self.back.pop() {
            self.motion_views.clear();
            self.forward.push(std::mem::replace(&mut self.page, p));
            self.page_loaded();
        }
    }

    fn nav_forward(&mut self) {
        if let Some(p) = self.forward.pop() {
            self.motion_views.clear();
            self.back.push(std::mem::replace(&mut self.page, p));
            self.page_loaded();
        }
    }

    /// Reload the current page's data in place: no page transition, the page stays as
    /// it is until the new data arrives.
    fn refresh(&mut self) {
        let changed = self.page_changed;
        self.page_loaded();
        self.page_changed = changed;
    }

    /// Start the page transition and (re)load the page's data. Every page refreshes on
    /// each visit (things change outside the app: likes, other devices, new releases),
    /// showing the cached copy meanwhile.
    fn page_loaded(&mut self) {
        self.page_changed = -1.0; // stamped with the frame time on the next pass
        // The search box holds the query of the search page you're on, and is empty elsewhere.
        self.search_synced = match &self.page {
            Page::Search(q) => q.clone(),
            _ => String::new(),
        };
        self.search_text = self.search_synced.clone();
        self.suggestions = Default::default();
        self.suggest_sel = None;
        // Choosing a transfer match lasts while searching; any other page ends it.
        if !matches!(self.page, Page::Search(_)) {
            self.xfer.picking = None;
        }
        if let Some(id) = self.page_list().map(str::to_owned) {
            self.lists.move_to_front(&id);
        }
        let req = match &self.page.clone() {
            Page::Home if !self.home_loading => {
                self.home_loading = true;
                self.home_mood = false;
                Some(Req::Home(None))
            }
            Page::New => Some(Req::Explore(self.preferred_artist_ids())),
            Page::Mood(p) if self.mood.as_ref().is_none_or(|m| &m.params != p) => Some(Req::Mood(p.clone())),
            // The empty search is the page's landing state: nothing to ask for.
            Page::Search(q) if !q.trim().is_empty() && self.search.as_ref().is_none_or(|s| &s.query != q || s.scope != self.search_scope) => match self.search_scope {
                crate::ytm::Scope::Everywhere => Some(Req::Search(q.clone())),
                scope => Some(Req::SearchIn { query: q.clone(), scope }),
            },
            Page::Album(id) | Page::Playlist(id) => {
                self.visit_list(id, matches!(self.page, Page::Album(_)));
                None
            }
            Page::Artist(id) => Some(Req::Artist(id.clone())),
            Page::ArtistShelf { artist, title } => self.open_shelf(artist, title),
            Page::Library(LibTab::History) if self.logged_in => Some(Req::History),
            // The tab's local half is on this computer: the files are read again on each
            // visit, and the uploads above them only ask when signed in.
            Page::Library(LibTab::Uploads) => {
                self.read_local();
                self.logged_in.then_some(Req::Uploads)
            }
            // On this computer: no request, and the files are read again on each visit.
            Page::Downloads => {
                self.read_downloads();
                self.all_downloaded.clear();
                None
            }
            Page::Library(LibTab::Songs) => {
                if self.logged_in {
                    self.visit_list(LIKED_MUSIC, false);
                }
                None
            }
            Page::Library(_) if self.logged_in => Some(Req::Library),
            _ => None,
        };
        // The spinner is only for a page with nothing to show yet.
        let cached = match &self.page {
            Page::Home => self.home.is_some(),
            Page::New => self.explore.is_some(),
            Page::Mood(p) => self.mood.as_ref().is_some_and(|m| &m.params == p),
            Page::Album(id) | Page::Playlist(id) => self.opened(id).is_some(),
            Page::Artist(id) => self.artist.as_ref().is_some_and(|a| &a.id == id),
            Page::ArtistShelf { artist, title } => self.shelf.as_ref().is_some_and(|s| s.key.0 == *artist && s.key.1 == *title && !s.loading),
            Page::Library(LibTab::History) => self.history.is_some(),
            Page::Library(LibTab::Uploads) => self.uploads.is_some() || !self.logged_in,
            Page::Downloads => true,
            Page::Library(LibTab::Songs) => self.opened(LIKED_MUSIC).is_some(),
            Page::Library(_) => self.library.is_some(),
            _ => false,
        };
        let coming = self.page_list().is_some_and(|id| self.lists.loading(id));
        self.loading = (req.is_some() || coming) && !cached;
        self.load_failed = false;
        match req {
            Some(Req::Library) => self.request_library(),
            Some(r) => self.backend.request(r),
            None => {}
        }
    }

    /// The album or playlist the page shows (the Library's liked songs are Liked Music).
    fn page_list(&self) -> Option<&str> {
        match &self.page {
            Page::Album(id) | Page::Playlist(id) => Some(id),
            Page::Library(LibTab::Songs) => Some(LIKED_MUSIC),
            _ => None,
        }
    }

    /// A shelf page (a Show all) is opening: keep the copy the artist page already
    /// holds, or ask for the shelf's full list from its More link. `None` when the
    /// kept copy stands.
    fn open_shelf(&mut self, artist: &str, title: &str) -> Option<Req> {
        if self.shelf.as_ref().is_some_and(|s| s.key == (artist.to_owned(), title.to_owned()) && !s.loading) {
            return None;
        }
        // The songs' Show all lists what the artist page holds when YouTube named no
        // playlist for them; with one, the shelf never opens (the playlist does).
        let Some(a) = self.artist.as_ref().filter(|a| a.id == artist) else {
            self.shelf = Some(ShelfPage { key: (artist.to_owned(), title.to_owned()), title: title.to_owned(), artist_name: String::new(), cards: Vec::new(), tracks: None, loading: true });
            self.shelf_pending = Some((artist.to_owned(), title.to_owned()));
            return Some(Req::Artist(artist.to_owned()));
        };
        let name = a.name.clone();
        let shelf_title = shelf_title(title);
        if title == SONGS_SHELF {
            self.shelf = Some(ShelfPage { key: (artist.to_owned(), title.to_owned()), title: shelf_title, artist_name: name, cards: Vec::new(), tracks: Some(a.top.clone()), loading: false });
            return None;
        }
        let more = if title == SINGLES_SHELF { a.singles_more.clone() } else { a.albums_more.clone() };
        match more {
            Some(link) => {
                self.shelf = Some(ShelfPage { key: (artist.to_owned(), title.to_owned()), title: shelf_title, artist_name: name, cards: Vec::new(), tracks: None, loading: true });
                Some(Req::ArtistShelf { browse_id: link.browse_id, params: link.params, artist: artist.to_owned(), title: title.to_owned() })
            }
            // No More button (YouTube offered none): the page's own cards are the shelf.
            None => {
                let cards = if title == SINGLES_SHELF { a.singles.clone() } else { a.albums.clone() };
                self.shelf = Some(ShelfPage { key: (artist.to_owned(), title.to_owned()), title: shelf_title, artist_name: name, cards, tracks: None, loading: false });
                None
            }
        }
    }

    /// The song's animated cover, the way ytm-rs draws it: Apple Music's clip for its
    /// release (looked up once per song, the answer remembered on disk), or Spotify's
    /// canvas for the song where Apple has none. The newest frame of it, started the
    /// first time it's seen; `None` until a source has answered (or if neither has one).
    fn animated_cover(&mut self, ctx: &egui::Context, track: &crate::model::Track, max_width: u32) -> Option<widgets::MotionSprite> {
        if !self.animated_covers || track.id.is_empty() {
            return None;
        }
        // Borrowed for the lookups: this runs every frame, and the id only needs
        // owning on the one frame a lookup is started.
        let id = track.id.as_str();
        if let Some(url) = self.canvas_covers.get(id).cloned() {
            let sprite = self.motion_sprite(ctx, id, &url, max_width)?;
            if self.current_id() == Some(id) {
                self.clip_shown = true;
                if self.clip_leads.as_deref() != Some(id) && self.clip_art.contains_key(id) {
                    self.clip_leads = Some(id.to_owned());
                    let now = ctx.input(|i| i.time);
                    self.show_cover_colours(now);
                }
            }
            return Some(sprite);
        }
        // Apple first, once per song. `canvas` remembers found clips and misses on
        // disk, so neither is asked again for days.
        if !self.canvas_apple_done.contains(id) {
            if !self.canvas_apple_waiting.contains(id) {
                self.canvas_apple_waiting.insert(id.to_owned());
                self.backend.request(Req::Canvas { track: track.clone() });
            }
            return None;
        }
        // Spotify's canvas for the song, for a listener signed in to Spotify.
        if self.canvas_missed.get(id).is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(600)) {
            return None;
        }
        if !self.canvas_waiting.contains(id) {
            self.canvas_waiting.insert(id.to_owned());
            let artist = track.artists.first().map(|a| a.name.clone()).unwrap_or_else(|| track.artist_line());
            self.backend.request(Req::SpotifyCanvas { key: track.id.clone(), title: track.title.clone(), artist, duration_ms: track.duration.map(|d| d as u64 * 1000) });
        }
        None
    }

    /// The artist's handwritten signature, from the service in Settings: asked for once
    /// per name, uploaded the frame it arrives. `None` while it's on its way or when
    /// the service has none for them.
    fn signature_texture(&mut self, ctx: &egui::Context, name: &str) -> Option<egui::TextureHandle> {
        let endpoint = crate::artist_signature::endpoints(&self.signature_api).join("\n");
        // The service keys by the artist: `Billie Eilish - Topic` must ask (and cache)
        // as `Billie Eilish`.
        let name = crate::artist_signature::canonical(name);
        let canon = crate::artist_signature::key(&name);
        if endpoint.is_empty() || canon.is_empty() {
            return None;
        }
        // The link is part of the key: an answer from a service the field no longer
        // holds is not this artist's signature.
        let key = format!("{endpoint}\u{1}{canon}");
        if let Some(tex) = self.signature_tex.get(&key) {
            return Some(tex.clone());
        }
        if let Some((w, h, rgba)) = self.signature_images.remove(&key) {
            let image = egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba);
            let tex = ctx.load_texture("artist-signature", image, egui::TextureOptions::LINEAR);
            // A few artists' marks at most: the header never shows two at once.
            if self.signature_tex.len() >= 8 {
                self.signature_tex.clear();
            }
            self.signature_tex.insert(key, tex.clone());
            return Some(tex);
        }
        if self.signature_missed.get(&key).is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(60)) {
            return None;
        }
        if self.signature_waiting.insert(key.clone()) {
            self.backend.request(Req::ArtistSignature { key, endpoint, name });
        }
        None
    }

    /// A new link is a different service: what was read from the old one is no longer
    /// evidence.
    pub(super) fn signature_reset(&mut self) {
        self.signature_tex.clear();
        self.signature_images.clear();
        self.signature_missed.clear();
        self.signature_waiting.clear();
    }

    /// The sources' priority as Settings has it now, handed to the backend: the rows'
    /// order with each one's switch.
    pub(super) fn apply_sources(&self) {
        let cfg = self
            .source_order
            .iter()
            .map(|kind| {
                let on = match kind {
                    crate::backend::MusicSource::Addons => self.addons_on,
                    crate::backend::MusicSource::MonoServers => self.mono_servers_on,
                    crate::backend::MusicSource::Monochrome => self.monochrome,
                    crate::backend::MusicSource::JioSaavn => self.jiosaavn,
                    crate::backend::MusicSource::Youtube => self.youtube_on,
                };
                (*kind, on)
            })
            .collect::<Vec<_>>();
        self.backend.set_sources(&cfg);
    }

    /// The newest frame of a motion clip, started the first time it's seen. The decoders
    /// on screen are capped so old pages don't leave threads behind.
    fn motion_sprite(&mut self, ctx: &egui::Context, id: &str, url: &str, max_width: u32) -> Option<widgets::MotionSprite> {
        // Never decode wider than the player's sleeve needs; frames and textures are
        // sized by this, so it bounds the whole feature's memory.
        let max_width = max_width.clamp(64, 640);
        // A view that scrolled away stops being asked for; its decoder goes soon after.
        self.motion_views.retain(|_, v| v.last_used.elapsed() < Duration::from_secs(6));
        // One decoder per cover. The strip and the player ask for different sizes, and
        // replacing it per caller would restart the clip every frame and never show a
        // frame: a bigger view takes over only when it needs a wider decode.
        let stale = self.motion_views.get(id).is_none_or(|v| v.width < max_width);
        if stale {
            // At the cap, the least recently used view makes way for the new one.
            if self.motion_views.len() >= MOTION_VIEWS
                && let Some(oldest) = self.motion_views.iter().min_by_key(|(_, v)| v.last_used).map(|(k, _)| k.clone())
            {
                self.motion_views.remove(&oldest);
            }
            // Apple's clips arrive as an HLS master playlist; Spotify's canvases are
            // one plain mp4, which decodes through its own download path.
            let is_mp4 = url.split(['?', '#']).next().is_some_and(|p| p.to_ascii_lowercase().ends_with(".mp4"));
            let motion = if is_mp4 { crate::motion::play_mp4(ctx, url, max_width) } else { crate::motion::play(ctx, url, max_width) };
            self.motion_views.insert(id.to_owned(), MotionView::new(motion, max_width));
        }
        // The clip's clock follows the music: paused, the cover holds still.
        // Read before the borrow of `motion_views`: `playing` wants all of `self`.
        let playing = self.playing() || self.buffering;
        // The song's clip colours are kept already: its first frame needn't be taken again.
        let known = self.clip_art.contains_key(id);
        let view = self.motion_views.get_mut(id)?;
        view.last_used = std::time::Instant::now();
        view.set_playing(playing);
        let (tex, colours) = view.texture(ctx, known)?;
        if let Some(art) = colours {
            self.clip_art.insert(id.to_owned(), art);
        }
        Some(widgets::MotionSprite { id: tex.id(), size: tex.size_vec2() })
    }

    /// The accent and background to [`Self::cover_colours`], crossfading there.
    fn show_cover_colours(&mut self, now: f64) {
        let Some(art) = self.cover_colours().cloned() else { return };
        self.accent = art.accent;
        crate::lighting::sync_ambient_rgb(self.accent);
        if let Some(bg) = &self.bg {
            bg.set_art(art);
        }
        self.art_changed = now;
    }

    /// The playing song's cover colours, preferring its visible animated cover.
    fn cover_colours(&self) -> Option<&crate::art::Art> {
        let id = self.current_id()?;
        (self.clip_leads.as_deref() == Some(id))
            .then(|| self.clip_art.get(id))
            .flatten()
            .or_else(|| self.track_art.as_ref().filter(|_| self.art_key.as_deref() == Some(id)))
    }

    /// The animated cover went off screen (Now playing closed, the window hidden): the
    /// colours go back to the still cover's if they were the clip's.
    fn drop_cover_clip(&mut self, now: f64) {
        if self.clip_leads.take().is_some() {
            self.show_cover_colours(now);
        }
    }

    fn accent_color(&self) -> Color32 {
        let c = self.look().accent(self.accent);
        if theme::light() {
            // A pale cover colour would barely show on light pages: deepen it.
            let luma = 0.299 * c.r() as f32 + 0.587 * c.g() as f32 + 0.114 * c.b() as f32;
            if luma > 150.0 {
                return theme::lerp_color(c, Color32::BLACK, ((luma - 150.0) / 105.0 * 0.45).min(0.45));
            }
        }
        c
    }

    /// Whether pages draw light: only the ytm-rs theme has a light mode, and it follows
    /// Settings › Appearance › Mode.
    fn light_pages(&self, ctx: &egui::Context) -> bool {
        self.look().id == crate::preset::DEFAULT_ID && self.appearance.is_light(ctx)
    }

    /// The active theme preset. Synced once per frame (`sync_look`), so this is a plain
    /// index, not a search.
    fn look(&self) -> &'static crate::preset::Preset {
        crate::preset::active()
    }

    fn sync_look(&self) {
        let id = self.theme_id.as_str();
        if crate::preset::active().id != id {
            crate::preset::set_active(id);
        }
    }

    /// Height of the bottom player area: the capsule's 56 points plus the margin it
    /// floats on.
    fn bar_height(&self) -> f32 {
        86.0
    }

    fn toast(&mut self, msg: impl Into<String>) {
        self.settle();
        self.toast = Some((msg.into(), -1.0));
    }

    /// How long the toast stays before it fades: long enough to reach its Undo, if it has one.
    fn toast_hold(&self) -> f32 {
        if self.undo.is_some() { 7.0 } else { 4.1 }
    }

    /// Settings › Storage's Clear cache, once asked. An update that's downloading or
    /// waiting to install keeps its files.
    fn clear_cache(&mut self, ctx: &egui::Context) {
        use crate::update::State;
        let keep_updates = self.updater.as_ref().is_some_and(|u| matches!(u.state(), State::Downloading { .. } | State::Ready { .. }));
        self.storage.clear(ctx, self.backend.data_dir(), &crate::downloads::folder(), keep_updates);
    }

    /// Settings › Storage's Remove all downloads, once asked.
    fn remove_downloads(&mut self, ctx: &egui::Context) {
        self.storage.remove_downloads(ctx, self.backend.data_dir(), &crate::downloads::folder());
    }

    /// Settings › Appearance › Visual preset: set every setting the bundle owns — the
    /// rest (Mode, Font, Zoom…) are the listener's own. The lyrics' intensive glow is
    /// one of them (it lives in Appearance now, not Lyrics). `ctx` re-styles the
    /// animation time; `None` at launch, where the first frame styles it anyway.
    pub(super) fn apply_visual(&mut self, ctx: Option<&egui::Context>) {
        use crate::preset::BgMode;
        use crate::theme::VisualPreset;
        match self.visual {
            VisualPreset::Custom => {}
            // Older computers: no animation, blur or glow anywhere, and Now playing's
            // backdrop a flat colour instead of the blurred-cover shader. Playback
            // itself is untouched.
            VisualPreset::Barebones => {
                self.anim_bg = false;
                self.reactive_bg = false;
                self.disable_blur = true;
                self.animated_covers = false;
                self.ambient_light = false;
                self.reduce_motion = true;
                self.cover_fx = false;
                self.lyric_fx = false;
                self.lyric_prefs.glow_boost = false;
                self.lyric_light = true;
                self.np_bg = Some(BgMode::AccentGradient);
                self.lyrics_full_rate = false;
            }
            VisualPreset::High => {
                self.anim_bg = true;
                self.reactive_bg = true;
                self.disable_blur = false;
                self.animated_covers = true;
                self.ambient_light = true;
                self.reduce_motion = false;
                self.cover_fx = true;
                self.lyric_fx = true;
                self.lyric_prefs.glow_boost = true;
                self.lyric_light = false;
                self.np_bg = None;
                self.lyrics_full_rate = true;
            }
        }
        theme::set_motion(!self.reduce_motion);
        if let Some(ctx) = ctx {
            theme::install_style(ctx);
        }
    }

    /// Push the current playback, accent colors, and Bezel overlay settings to `edge_overlay`.
    pub(super) fn sync_edge_overlay(&self) {
        let cover_accent = self.cover_colours().map(|a| a.accent).unwrap_or(self.accent);
        let primary = if self.edge_auto_colors {
            [
                cover_accent.r() as f32 / 255.0,
                cover_accent.g() as f32 / 255.0,
                cover_accent.b() as f32 / 255.0,
            ]
        } else {
            crate::edge_overlay::hex_to_rgb(&self.edge_primary_hex).unwrap_or([0.96, 0.88, 0.72])
        };
        let secondary = if !self.edge_two_color {
            primary
        } else if self.edge_auto_colors {
            // Derive a harmonious secondary color in OKLCH (+38 deg hue shift for vivid covers,
            // calm subtle darker tint for monochrome covers) instead of channel-swapping or washing to white.
            let lin = primary.map(crate::edge_overlay::srgb_to_linear);
            let mut lch = crate::edge_overlay::oklab_to_oklch(crate::edge_overlay::linear_to_oklab(lin));
            if lch[1] < 0.03 {
                lch[0] = (lch[0] * 0.72).clamp(0.18, 0.85);
            } else {
                lch[0] = (lch[0] * 0.90).clamp(0.25, 0.90);
                lch[1] = (lch[1] * 1.12).clamp(0.0, 0.34);
                lch[2] += 0.66; // ~38 degrees around OKLCH hue circle
            }
            crate::edge_overlay::oklab_to_linear(crate::edge_overlay::oklch_to_oklab(lch))
                .map(crate::edge_overlay::linear_to_srgb)
        } else {
            crate::edge_overlay::hex_to_rgb(&self.edge_secondary_hex).unwrap_or([0.85, 0.51, 0.33])
        };
        let test_beat_active = self.edge_test_beat_until.is_some_and(|t| std::time::Instant::now() < t);
        crate::edge_overlay::update(crate::edge_overlay::EdgeConfig {
            enabled: self.edge_glow_on,
            mode: self.edge_glow_mode,
            auto_colors: self.edge_auto_colors,
            two_color: self.edge_two_color,
            primary,
            secondary,
            intensity: self.edge_opacity.clamp(0.1, 1.0),
            thickness: self.edge_thickness.clamp(2.0, 48.0),
            glow_spread: self.edge_glow_spread.clamp(0.1, 1.0),
            speed: self.edge_speed.clamp(0.2, 2.5),
            corner_radius: self.edge_corner_radius.clamp(0.0, 40.0),
            edges: self.edge_edges,
            taskbar_inset: self.edge_taskbar_inset,
            pause_on_fullscreen: self.edge_pause_fullscreen,
            playing: self.playing(),
            minimized: self.window_hidden,
            test_beat_active,
        });
    }

    /// Apply a community theme preset safely without touching `win_glass_surface`
    /// or the Desktop Lyrics colorkey overlay.
    pub(super) fn apply_preset(&mut self, p: &crate::preset::CommunityPreset, ctx: Option<&egui::Context>) {
        if let Some(ref mode) = p.appearance {
            self.appearance = theme::Appearance::from_key(mode);
        }
        if let Some(v) = p.anim_bg {
            self.anim_bg = v;
        }
        if let Some(v) = p.reactive_bg {
            self.reactive_bg = v;
        }
        if let Some(v) = p.disable_blur {
            self.disable_blur = v;
        }
        if let Some(ref font) = p.font {
            theme::set_font_choice(font);
            self.chrome_applied = None;
        }
        self.visual = theme::VisualPreset::Custom;
        if let Some(ctx) = ctx {
            theme::install_style(ctx);
        }
    }

}



impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // The app paints every pixel of its own windows, so the root never sees this.
        [0.0, 0.0, 0.0, 0.0]
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        pace::frame(ctx);
        self.lyric_view.release_hidden(ctx.cumulative_pass_nr());
        let now = ctx.input(|i| i.time);
        // The clip's colours stand in only while it's on screen — the frame just drawn
        // said so (`animated_cover`); once one hasn't, back to the still cover's.
        if !self.clip_shown || self.clip_leads.as_deref() != self.current_id() {
            self.drop_cover_clip(now);
        }
        self.clip_shown = false;
        self.sync_look();
        self.pump(ctx, now);
        // A sorted playlist that loads again in a while, for its new order.
        if let Some(t) = self.sorting.values().filter_map(lists::SortWait::due).reduce(f64::min) {
            ctx.request_repaint_after(Duration::from_secs_f64((t - now).max(0.0)));
        }
        self.skip_segments(ctx, now);
        // System media controls and taskbar buttons follow the player however it changed.
        let playing = self.playing() || self.buffering;
        if let Some(m) = &mut self.media {
            // Play and pause from the OS skip the frame while they'd do what `toggle` does.
            m.set_direct(self.queue.index.is_some() && self.resume_at.is_none() && !self.jam.locked());
            // Not for a song shown without loading, while the last one may still be stopping.
            if self.resume_at.is_none() {
                m.sync_length(self.audio.status.stream_duration(self.generation));
            }
            // A song not loaded yet is at its start point; the player may still be stopping.
            m.sync(playing, self.buffering, self.resume_at.unwrap_or_else(|| self.audio.status.position()));
            if let Some(wait) = m.sync_volume(self.audio.volume()) {
                ctx.request_repaint_after(wait);
            }
        }
        self.request_lyric_extras();
        // Upload: files from the picker. Files dropped on the window are local music:
        // they play from where they are, which is what dropping them in asks for.
        let picked = self.picked_uploads.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
        let dropped: Vec<std::path::PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_owned()).filter(|p| !p.as_os_str().is_empty()).collect());
        if !picked.is_empty() {
            self.upload_files(picked);
        }
        if !dropped.is_empty() {
            self.add_local(ctx, dropped);
        }
        // Local music: files added or removed since the page last looked, and the last
        // add's count for its toast.
        if self.local_seen != crate::local::revision() {
            self.read_local();
        }
        if let Some(n) = self.take_local_added() {
            self.toast(if n == 0 {
                "No new songs in those files".to_owned()
            } else if n == 1 {
                "Added 1 song to Local music".to_owned()
            } else {
                format!("Added {n} songs to Local music")
            });
        }
        transfer::poll(self, ctx, now);
        let wayland = integrations::is_wayland(frame);
        if crate::deeplink::take_show() {
            self.bring_back(ctx, wayland);
        }
        for invite in crate::deeplink::take() {
            self.bring_back(ctx, wayland);
            match invite {
                crate::deeplink::Invite::Jam(code) => jam::open_link(self, code, None),
                crate::deeplink::Invite::Party(code, server) => party::open_link(self, code, server),
                crate::deeplink::Invite::Theme(slug) => theme_store::open_link(self, ctx, slug),
            }
        }
        theme_store::poll(self, ctx);
        for a in std::mem::take(&mut self.actions) {
            self.apply(a);
        }
        jam::tick(self, ctx);
        jam::dev_script(self, ctx, now);
        party::tick(self, ctx);
        hook_preview::tick(self, ctx);
        // The Discord sign-in window landed: file the account, bring the gateway up.
        if let Some(r) = self.take_discord_link_result() {
            match r {
                Ok((token, user)) => {
                    self.discord_link_token = Some(token);
                    if user.is_some() {
                        self.discord_link_user = user;
                    }
                    self.set_discord_enabled(self.discord_enabled);
                    self.toast(match &self.discord_link_user {
                        Some(u) => format!("Discord connected as {}", u.name),
                        None => "Discord connected".to_owned(),
                    });
                }
                Err(e) => self.toast(format!("Connecting Discord failed: {e}")),
            }
        }
        if self.page_changed < 0.0 {
            self.page_changed = now;
        }
        // Dev hook: YTM_NP_TOGGLE_AT=<secs>[,<secs>…] clicks the Lyrics chip at those times.
        if let Some(v) = dev_var("YTM_NP_TOGGLE_AT") {
            let times: Vec<f64> = v.split(',').filter_map(|t| t.parse().ok()).collect();
            let id = egui::Id::unique("dev-np-toggles");
            let done: usize = ctx.data(|d| d.get_temp(id)).unwrap_or(0);
            if let Some(&t) = times.get(done) {
                if now >= t {
                    ctx.data_mut(|d| d.insert_temp(id, done + 1));
                    self.np_tab = if self.np_tab == NpTab::Lyrics { NpTab::Art } else { NpTab::Lyrics };
                } else {
                    ctx.request_repaint_after(Duration::from_secs_f64(t - now));
                }
            }
        }
        fit_window_to_monitor(ctx);
        // Dev hook: YTM_MINI=<secs>[,<secs>…] switches between the mini player and the
        // full window at those times (YTM_MINI=1: the mini player after a second).
        if let Some(v) = dev_var("YTM_MINI") {
            let times: Vec<f64> = v.split(',').filter_map(|t| t.parse().ok()).collect();
            let id = egui::Id::unique("dev-mini");
            let done: usize = ctx.data(|d| d.get_temp(id)).unwrap_or(0);
            if let Some(&t) = times.get(done) {
                if now >= t {
                    ctx.data_mut(|d| d.insert_temp(id, done + 1));
                    self.mini.request(done.is_multiple_of(2));
                } else {
                    ctx.request_repaint_after(Duration::from_secs_f64((t - now).min(0.2)));
                }
            }
        }
        if let Some(on) = self.mini.take_request() {
            self.set_mini(ctx, on, now);
        }
        self.mini.tick(ctx, now);
        self.tray_window(ctx, frame);
        self.window_hidden = self.hidden_to_tray || ctx.input(|i| i.viewport().minimized == Some(true));
        self.sync_tempo();
        if let Some((slot, result)) = self.discord_artwork.take_import() {
            match result {
                Ok(file) => self.discord_prefs.images[slot].file = Some(file),
                Err(err) => self.toast(format!("Could not import Discord artwork: {err:#}")),
            }
        }
        self.sync_discord(ctx);
        self.sync_edge_overlay();
        self.sync_song_notification(ctx);
        self.sync_lastfm();
        self.sync_pano(ctx);
        self.sync_listenbrainz();
        self.sync_server_queue(ctx, now);
        self.tick_updates(ctx, now);
        let np = widgets::NowPlaying {
            song: self.current_id().map(str::to_owned),
            source: self.queue_source.clone(),
            playing: self.playing() || self.buffering,
        };
        ctx.data_mut(|d| d.insert_temp(widgets::NowPlaying::id(), np));
        let hold = f64::from(self.toast_hold()) + 0.4;
        if let Some((_, t)) = &mut self.toast {
            if *t < 0.0 {
                *t = now;
            } else if now - *t > hold {
                self.toast = None;
            }
        }
        if self.toast.is_none() {
            self.settle();
        } else if self.undo.is_some() {
            // Its time runs out even with the window hidden, when nothing else draws.
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        // Frame pacing: idle costs nothing. The background drifts slowly, so ~15 fps
        // reads as smooth on pages; the now-playing view runs at 30 fps (25 on a page
        // showing the playing row's bars), and the synced
        // lyrics ask for every frame while they animate (the karaoke sweep must be
        // smooth). Each egui frame re-lays-out the UI, so frame rate is the main CPU cost.
        let playing = self.playing();
        if self.window_hidden {
            // In the tray or minimized: nothing to draw, only the player bookkeeping.
            if playing || self.buffering {
                ctx.request_repaint_after(Duration::from_millis(250));
            } else {
                // Fully idle and hidden, nothing else schedules a repaint: keep a
                // slow heartbeat going anyway, so a show request (from the tray, or
                // a later launch) is always picked up within seconds, even if its
                // wake-up was lost.
                ctx.request_repaint_after(Duration::from_secs(2));
            }
        } else if self.np_open && playing && !self.mini.busy() {
            let wait = if self.disable_blur && !self.lyrics_full_rate {
                Duration::from_millis(66)
            } else {
                Duration::from_millis(33)
            };
            pace::repaint_after(ctx, wait);
        } else if playing && widgets::equalizer_shown(ctx) {
            // The playing row's bars need a steady, full rate to read as smooth.
            pace::repaint_after(ctx, Duration::from_millis(16));
        } else if playing && self.anim_bg && !self.disable_blur && !self.hide_cover_art && self.bg.is_some() && shell::pages_bg_moves(self.look()) {
            pace::repaint_after(ctx, Duration::from_millis(66));
        } else if playing || self.buffering {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        widgets::set_quick_add(&ctx, self.quick_add_target().map(|(_, title)| title));
        if let Some(until) = self.sleep_until {
            let now = std::time::Instant::now();
            if now >= until {
                self.sleep_until = None;
                self.sleep_after_track = false;
                if let Some(orig) = self.sleep_fade_start_volume.take() {
                    self.audio.set_volume(orig);
                }
                if self.playing() {
                    self.toggle();
                }
                self.toast("Sleep timer paused playback");
            } else {
                let remaining = until.duration_since(now).as_secs_f32();
                if remaining <= 30.0 {
                    if self.sleep_fade_start_volume.is_none() {
                        self.sleep_fade_start_volume = Some(self.audio.volume());
                    }
                    if let Some(orig) = self.sleep_fade_start_volume {
                        let factor = (remaining / 30.0).clamp(0.0, 1.0);
                        self.audio.set_volume(orig * factor);
                        ui.ctx().request_repaint();
                    }
                }
            }
        }
        if self.playing() {
            crate::lighting::sync_music_rgb(self.accent, self.audio.status.level());
        }
        if self.window_hidden {
            // Hidden to the tray or minimized: nothing decodes for.
            if self.video.take().is_some() {
                self.video_frame = None;
                self.glow = None;
            }
            // Keep standalone desktop lyrics alive even when the main window is minimized or in the tray.
            desktop_lyrics::draw(self, &ctx);
            // Nothing shows while the window is hidden (tray, minimized).
            return;
        }
        // Picture in picture goes on with the video, on the way there and back included;
        // the strip doesn't.
        if self.mini.busy() && !mini::video_active() && self.video.take().is_some() {
            self.video_frame = None;
            self.glow = None;
        }
        self.shortcuts(&ctx);
        // Ctrl+, (Cmd+, on macOS) toggles Settings from anywhere.
        if !self.mini.busy()
            && self.keybinds.capture.is_none()
            && ctx.input(|i| i.modifiers.command && !i.modifiers.shift && i.key_pressed(egui::Key::Comma))
        {
            if self.page == Page::Settings && !self.np_open {
                if !self.back.is_empty() {
                    self.nav_back();
                } else {
                    self.go(Page::Home);
                }
            } else {
                self.go(Page::Settings);
            }
        }
        let now = ctx.input(|i| i.time);
        let screen = ctx.content_rect();

        self.sync_look();
        let look = self.look();
        // Now playing is dark; once it's most of the way up, so is the player bar under it.
        let np = theme::spring_bool(&ctx, "np-open", self.np_open && self.current().is_some()).clamp(0.0, 1.0);
        let light = self.light_pages(&ctx) && np < 0.5 && !self.fullscreen;
        theme::set_mode(&ctx, light);
        if self.chrome_applied.as_deref() != Some(look.id.as_str()) {
            if self.chrome_applied.is_none() {
                ctx.add_texture_loader(Arc::new(crate::images::Textures::default()));
            }
            theme::apply_chrome(&ctx, look);
            self.chrome_applied = Some(look.id.clone());
        }
        let accent = self.accent_color();
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("accent"), accent));
        // How far each album or playlist being downloaded has got, for its cover's veil.
        let progress_id = egui::Id::unique("download-progress");
        if self.download_runs.is_empty() {
            ctx.data_mut(|d| d.remove_temp::<Arc<Vec<(String, f32)>>>(progress_id));
        } else {
            let progress: Arc<Vec<(String, f32)>> = Arc::new(self.download_runs.iter().filter(|r| !r.title.is_empty()).map(|r| (r.key.clone(), r.done as f32 / r.total.max(1) as f32)).collect());
            ctx.data_mut(|d| d.insert_temp(progress_id, progress));
        }
        let app_style = &look.app;
        // Once now playing has slid all the way up it hides everything but the player
        // bar, so the pages and the full-screen background under it aren't drawn.
        let covered = !self.fullscreen && np >= 1.0;
        let bar_strip = egui::Rect::from_min_max(egui::pos2(screen.left(), screen.bottom() - self.bar_height()), screen.max);
        titlebar::set_fullscreen(&ctx, self.fullscreen);
        // The mini player, or nothing but the background while the window changes size.
        dev::dev_memory(&ctx, now);
        // Decoded copies of thumbnails whose widgets went away before a texture existed
        // (fast scrolling): egui's loaders keep them until forgotten by name.
        crate::images::sweep(&ctx);
        dev::dev_probe(&ctx);
        let layout = self.mini.layout(&ctx);
        // Transient tiny rects during Windows minimize/restore animations would otherwise
        // crush the titlebar, avatar, and player bar into an overlapping box.
        if layout == mini::Layout::Full && (screen.width() < 360.0 || screen.height() < 200.0) {
            desktop_lyrics::draw(self, &ctx);
            return;
        }
        // Mid-switch to or from the mini player, the frame stays as it is.
        titlebar::sync(&ctx, (layout != mini::Layout::Blank).then_some(layout == mini::Layout::Full));
        titlebar::set_glass_surface(self.win_glass_surface && !self.fullscreen && layout == mini::Layout::Full, light);
        // Picture in picture comes before the rest: the video fills the window, and the
        // window keeps square corners.
        if layout == mini::Layout::Mini && mini::video_active() {
            crate::fullscreen::set_rounded(None);
            mini::video_pip(self, ui, now);
            // Any shape: by every edge and corner, unlike the strip.
            titlebar::resize_edges(&ctx);
            // "Sign in to like songs" and such: shown here too, not timed out unseen.
            shell::toast(self, &ctx, now);
            self.mini.fade_in(&ctx, now, Color32::BLACK);
            dev_screenshot(&ctx, now);
            return;
        }
        // The strip's window is cut to the same corner as the artwork it frames; the
        // full window keeps its corners.
        crate::fullscreen::set_rounded((layout == mini::Layout::Mini).then(|| (theme::thumb_radius() + 1.0) * ctx.pixels_per_point()));
        if layout != mini::Layout::Full {
            shell::background(self, ui, screen, now, None);
            if layout == mini::Layout::Mini {
                mini::strip(self, ui, now);
                titlebar::resize_sides(&ctx);
                // "Sign in to like songs" and such: shown here too, not timed out unseen.
                shell::toast(self, &ctx, now);
                self.mini.fade_in(&ctx, now, shell::base_color(self));
            }
            dev_screenshot(&ctx, now);
            return;
        }
        shell::background(self, ui, screen, now, covered.then_some(bar_strip));
        if !self.fullscreen && !covered {
            // The top of the window, down to the search box's row: what's on it comes after.
            titlebar::drag_area(ui, egui::Rect::from_min_size(screen.min, egui::vec2(screen.width(), titlebar::HEIGHT)), "main");
        }
        if !self.fullscreen && covered {
            // Now playing hides the pages: the player bar keeps its full-width place.
            egui::Panel::bottom("player").resizable(false)
                .exact_size(self.bar_height())
                .frame(egui::Frame::new())
                .show_separator_line(false)
                .show(ui, |ui| shell::player_bar(self, ui, now, false, screen));
        }
        if !self.fullscreen && !covered {
            use crate::preset::SidebarStyle;
            let side_alpha = app_style.sidebar_alpha.clamp(0.0, 1.0);
            // The logo's row is 32 points tall. On macOS it starts below the traffic
            // lights, which have the top row to themselves.
            let below = titlebar::below_lights(&ctx) as i8;
            let side_margin = egui::Margin { left: 14, right: 14, top: titlebar::top_margin(16, 32.0) + below, bottom: 16 };
            let side_frame = match app_style.sidebar {
                SidebarStyle::Glass => egui::Frame::new().fill(theme::panel(side_alpha)).inner_margin(side_margin),
                SidebarStyle::Transparent => egui::Frame::new().inner_margin(side_margin),
                SidebarStyle::Solid => egui::Frame::new().fill(look.solid()).inner_margin(side_margin),
                SidebarStyle::Floating => egui::Frame::new()
                    .fill(theme::panel(side_alpha.max(0.3)))
                    .stroke(egui::Stroke::new(1.0, theme::glass(0.08)))
                    .corner_radius(egui::CornerRadius::same(theme::panel_radius().max(12)))
                    .outer_margin(egui::Margin { left: 10, right: 4, top: 10 + below, bottom: 10 })
                    .inner_margin(egui::Margin::symmetric(12, 14)),
            };
            // The sidebar first, so it runs the window's full height: the player floats
            // over the main section only, and the page content scrolls under it.
            egui::Panel::left("nav").resizable(false)
                .exact_size(shell::SIDEBAR_W - (shell::SIDEBAR_W - shell::RAIL_W) * shell::sidebar_collapse(self, &ctx))
                .frame(side_frame)
                .show_separator_line(false)
                .show(ui, |ui| shell::sidebar(self, ui));
            let section = ui.available_rect_before_wrap();
            let q = theme::spring_bool(&ctx, "queue-drawer", self.queue_open && !self.np_open).clamp(0.0, 1.0);
            if q > 0.01 {
                egui::Panel::right("queue").resizable(false)
                    .exact_size(340.0 * q)
                    // Only the scroll bar's strip stays off the window's edge (and the
                    // resize border): the bar hugs the edge there, clear of the rows.
                    .frame(
                        egui::Frame::new()
                            .fill(theme::panel(0.42))
                            .stroke(theme::glass_stroke())
                            .corner_radius(egui::CornerRadius::same(12))
                            .inner_margin(egui::Margin { left: 14, right: titlebar::edge_inset() as i8, top: 16, bottom: 16 }),
                    )
                    .show_separator_line(false)
                    .show(ui, |ui| shell::queue_drawer(self, ui));
            }
            let main_right = ui.available_rect_before_wrap().right();
            egui::CentralPanel::default()
                // Nothing at the right: the pages' scroll bar hugs the window's edge (the
                // page keeps its own gutter inside), like the base this fork came from.
                .frame(egui::Frame::new().inner_margin(egui::Margin { left: 28, right: 0, top: titlebar::top_margin(14, 42.0), bottom: 0 }))
                .show(ui, |ui| {
                    shell::top_bar(self, ui);
                    ui.add_space(2.0);
                    pages::page(self, ui, now);
                });
            // The player: a frosted strip over the bottom of the main section, above the
            // pages, so their last rows fade under it instead of stopping at a seam.
            let strip = egui::Rect::from_min_max(egui::pos2(section.left(), screen.bottom() - self.bar_height()), egui::pos2(main_right, screen.bottom()));
            let page_bounds = egui::Rect::from_min_max(egui::pos2(section.left(), screen.top()), egui::pos2(main_right, screen.bottom()));
            egui::Area::new(egui::Id::unique("player-bar"))
                .fixed_pos(strip.min)
                .order(egui::Order::Middle)
                .show(&ctx, |ui| {
                    ui.scope_builder(egui::UiBuilder::new().max_rect(strip).layout(egui::Layout::top_down(egui::Align::Min)), |ui| {
                        shell::player_bar(self, ui, now, true, page_bounds);
                    });
                });
        }
        if np > 0.001 {
            let pages = theme::set_mode(&ctx, false);
            nowplaying::overlay(self, &ctx, now, np);
            theme::set_mode(&ctx, pages);
        }
        self.draw_dialog(&ctx);
        palette::show(self, &ctx);
        notes::card(self, &ctx);
        notes::dialog(self, &ctx);
        if let Some(url) = self.share_pending.take() { ctx.copy_text(url); }
        shell::suggestions(self, &ctx);
        shell::toast(self, &ctx, now);

        // The player keeps the window buttons too: the top right stays the window's.
        titlebar::window_buttons(&ctx);
        titlebar::resize_edges(&ctx);
        // Back from the mini player.
        self.mini.fade_in(&ctx, now, shell::base_color(self));

        if dev_var("YTM_THEME_TOUR").is_some() {
            self.theme_tour(&ctx, now);
        } else {
            dev_screenshot(&ctx, now);
        }
        desktop_lyrics::draw(self, &ctx);
        self.paint_tray_popup(&ctx);
    }

    /// Dev hook: `YTM_FAKE_POINTER=x,y` parks a synthetic pointer there, for testing
    /// hover behaviour without touching the real mouse.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.zoom = ctx.zoom_factor();
        dev_script(ctx, raw);
        // Dev hook: YTM_FAKE_WHEEL="secs,notches" injects one wheel event, for testing.
        if let Some((at, n)) = dev_var("YTM_FAKE_WHEEL").and_then(|v| {
            let (a, n) = v.split_once(',')?;
            Some((a.parse::<f64>().ok()?, n.parse::<f32>().ok()?))
        }) {
            let fired = egui::Id::unique("dev-wheel-fired");
            let t = raw.time.unwrap_or(0.0);
            if t >= at && !ctx.data(|d| d.get_temp::<bool>(fired).unwrap_or(false)) {
                ctx.data_mut(|d| d.insert_temp(fired, true));
                raw.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: egui::vec2(0.0, -n),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::NONE,
                    source: egui::MouseWheelSource::Wheel,
                });
            } else if t < at {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
        // Dev hook: YTM_LOG_WHEEL=1 logs the wheel events the window sends.
        if dev_var("YTM_LOG_WHEEL").is_some() {
            for e in raw.events.iter().filter(|e| matches!(e, egui::Event::MouseWheel { .. })) {
                log::info!("wheel t={:.3} {e:?}", raw.time.unwrap_or(0.0));
            }
        }
        let viewport_h = raw.screen_rect.map_or(800.0, |r| r.height());
        if self.wheel.filter(&mut raw.events, raw.time.unwrap_or(0.0), raw.predicted_dt, viewport_h) {
            ctx.request_repaint();
        }
        if let Some((x, y)) = dev_var("YTM_FAKE_POINTER").and_then(|v| {
            let (x, y) = v.split_once(',')?;
            Some((x.trim().parse::<f32>().ok()?, y.trim().parse::<f32>().ok()?))
        }) {
            raw.events.retain(|e| !matches!(e, egui::Event::PointerMoved(_) | egui::Event::PointerGone));
            raw.events.push(egui::Event::PointerMoved(egui::pos2(x, y)));
        }
    }

    /// egui's memory is a lot of scroll offsets and text cursors, written every 30 s
    /// and parsed at every launch. Nothing needs it back but the zoom, saved in `save`.
    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        // Where eframe reads it back from, before it sizes the window: the saved size is
        // in points at this zoom. Everything else in egui's memory starts fresh.
        storage.set_string("egui", format!("(options:(zoom_factor:{:?}))", self.zoom));
        if std::env::var_os("YTM_MUTE").is_none() {
            storage.set_string("volume", self.audio.volume().to_string());
        }
        let repeat = match self.queue.repeat {
            Repeat::Off => "off",
            Repeat::All => "all",
            Repeat::One => "one",
        };
        storage.set_string("repeat", repeat.into());
        let b = |v: bool| if v { "1" } else { "0" }.to_owned();
        storage.set_string("autoplay", b(self.autoplay));
        storage.set_string("shuffle_mode", self.shuffle_mode.key().to_owned());
        storage.set_string("recent_searches", serde_json::to_string(&self.recent_searches).unwrap_or_default());
        storage.set_string("jam_name", self.jam.name.clone());
        storage.set_string("jam_server", self.jam_server.clone());
        storage.set_string("jam_user", self.jam_user.clone());
        storage.set_string("jam_device", self.jam_device.clone());
        storage.set_string("party_nickname", self.party.nickname.clone());
        storage.set_string("party_server", self.party.server.clone());
        let cache = self.logged_in.then(|| AccountCache {
            name: self.account_name.clone(),
            avatar: self.account_avatar.clone(),
            playlists: self.library.as_ref().map(|l| l.playlists.clone()).or_else(|| self.sidebar_cache.clone()).unwrap_or_default(),
        });
        storage.set_string("account_cache", cache.and_then(|c| serde_json::to_string(&c).ok()).unwrap_or_default());
        storage.set_string("normalize", self.normalize.key().to_owned());
        storage.set_string("preamp_db", self.preamp_db.to_string());
        storage.set_string("log_volume", b(self.log_volume));
        storage.set_string("high_quality", b(self.high_quality));
        storage.set_string("play_songs", b(self.play_songs));
        storage.set_string("show_video", b(self.show_video));
        storage.set_string("video_quality", self.video_quality.to_string());
        storage.set_string("video_fill", b(self.video_fill));
        storage.set_string("ambient_light", b(self.ambient_light));
        storage.set_string("hide_search_videos", b(self.hide_search_videos));
        storage.set_string("hide_explicit", b(self.hide_explicit));
        storage.set_string("list_sorts", serde_json::to_string(&self.sorts.sorts).unwrap_or_default());
        storage.set_string("podcasts", b(self.show_podcasts));
        storage.set_string("comments", b(self.show_comments));
        storage.set_string("restricted_mode", b(self.restricted_mode));
        storage.set_string("show_total_duration", b(self.show_total_duration));
        storage.set_string("auto_download_liked", b(self.auto_download_liked));
        storage.set_string("auto_update_playlists", b(self.auto_update_playlists));
        storage.set_string("wasapi_exclusive", b(self.wasapi_exclusive));
        storage.set_string("crossfeed", b(self.crossfeed));
        storage.set_string("auto_device_eq", b(self.auto_device_eq));
        if let Ok(json) = serde_json::to_string(&self.device_eq) {
            storage.set_string("device_eq", json);
        }
        if let Ok(json) = serde_json::to_string(&self.song_sound) {
            storage.set_string("song_sound", json);
        }
        storage.set_string("subsonic_url", self.subsonic.url.clone());
        storage.set_string("subsonic_user", self.subsonic.username.clone());
        storage.set_string("subsonic_pass", String::new());
        if self.subsonic.password.is_empty() {
            crate::vault::delete("subsonic password", self.backend.data_dir());
        } else {
            let _ = crate::vault::set("subsonic password", self.backend.data_dir(), self.subsonic.password.as_bytes());
        }
        let folder = crate::downloads::folder();
        storage.set_string("download_dir", if folder == crate::downloads::default_folder() { String::new() } else { folder.display().to_string() });
        let (device, device_name) = self.output_device.clone().unzip();
        storage.set_string("output_device", device.unwrap_or_default());
        storage.set_string("output_device_name", device_name.unwrap_or_default());
        // eframe has just saved the window's geometry. Minimized or in the tray that's
        // 0×0 at -32000, which would reopen as a speck: keep the last real one instead.
        if self.window_hidden {
            if let Some(w) = &self.good_window {
                storage.set_string("window", w.clone());
            }
        } else {
            self.good_window = storage.get_string("window");
        }
        // In the mini player, the full window's place is the one to reopen at.
        self.mini.save(storage);
        if let Some(w) = self.mini.full_window() {
            storage.set_string("window", w.clone());
            self.good_window = Some(w);
        }
        storage.set_string("close_to_tray", b(self.close_to_tray));
        storage.set_string("song_notifications", b(self.song_notifications));
        storage.set_string("sidebar_collapsed", b(self.sidebar_collapsed));
        // The sidebar's playlist order, completed with any playlist that appeared since
        // it was last changed (so a drag can place them all).
        if let Some(l) = &self.library {
            for c in &l.playlists {
                if let Target::Playlist(id) = &c.target
                    && !self.playlist_order.contains(id)
                {
                    self.playlist_order.push(id.clone());
                }
            }
        }
        storage.set_string("playlist_order", self.playlist_order.join("\n"));
        storage.set_string("hidden_playlists", self.hidden_playlists.iter().cloned().collect::<Vec<_>>().join("\n"));
        storage.set_string("pinned_playlists", serde_json::to_string(&self.pinned).unwrap_or_default());
        storage.set_string("last_add_playlist", self.last_add_playlist.clone().unwrap_or_default());
        // Pretend versions (dev hook) mustn't decide the real "what's new".
        if std::env::var_os("YTM_UPDATE_AS").is_none() {
            storage.set_string("last_version", crate::update::current_version());
        }
        if let Some(v) = &self.update_seen {
            storage.set_string("update_seen", v.clone());
        }
        storage.set_string("auto_update", b(self.auto_update));
        storage.set_string("update_channel", if self.update_nightly { "nightly" } else { "stable" }.to_owned());
        storage.set_string("discord_enabled", b(self.discord_enabled));
        storage.set_string("discord", serde_json::to_string(&self.discord_prefs).unwrap_or_default());
        storage.set_string("discord_user", self.discord_link_user.as_ref().and_then(|u| serde_json::to_string(u).ok()).unwrap_or_default());
        if dev_var("YTM_APPEARANCE").is_none() {
            storage.set_string("appearance", self.appearance.key().to_owned());
        }
        if std::env::var_os("YTM_THEME").is_none() {
            storage.set_string("theme", self.theme_id.clone());
        }
        storage.set_string("active_theme", self.active_theme.clone().unwrap_or_default());
        if dev_var("YTM_FONT").is_none() {
            storage.set_string("font", theme::font_choice());
        }
        storage.set_string("accent_controls", b(self.accent_controls));
        storage.set_string("anim_bg", b(self.anim_bg));
        storage.set_string("reactive_bg", b(self.reactive_bg));
        if dev_var("YTM_VISUAL").is_none() {
            storage.set_string("disable_blur", b(self.disable_blur));
        }
        storage.set_string("win_glass_surface", b(self.win_glass_surface));
        storage.set_string("hide_cover_art", b(self.hide_cover_art));
        storage.set_string("vol_wheel_step", format!("{:.3}", self.vol_wheel_step.clamp(0.01, 0.15)));
        storage.set_string("animated_covers", b(self.animated_covers));
        storage.set_string("signature_api", self.signature_api.clone());
        let hires_source = dedupe_hires(self.hires_sources.iter().map(String::as_str)).join("\n");
        let hires_disabled: Vec<&str> = self.hires_sources.iter().enumerate().filter(|(i, _)| !self.hires_enabled.get(*i).copied().unwrap_or(true)).map(|(_, s)| s.trim()).filter(|s| !s.is_empty()).collect();
        let hires_disabled = hires_disabled.join("\n");
        // app.ron keeps its copy for a version that reads nothing else, but the
        // sources' own file is the one written to survive a kill mid-save.
        crate::sources::store(self.backend.data_dir(), &crate::sources::Sources { hires_source: hires_source.clone(), hires_disabled: hires_disabled.clone() });
        storage.set_string("hires_source", hires_source);
        storage.set_string("hires_disabled", hires_disabled);
        storage.set_string("prefer_atmos", b(self.prefer_atmos));
        storage.set_string("show_nerd_stats", b(self.show_nerd_stats));
        storage.set_string("disable_direct_stream", b(self.disable_direct_stream));
        storage.set_string("jiosaavn", b(self.jiosaavn));
        storage.set_string("jiosaavn_quality", self.jiosaavn_quality.key().to_owned());
        storage.set_string("monochrome", b(self.monochrome));
        storage.set_string("mono_servers", self.mono_servers.join("\n"));
        storage.set_string("addons_on", b(self.addons_on));
        storage.set_string("mono_servers_on", b(self.mono_servers_on));
        storage.set_string("youtube_on", b(self.youtube_on));
        storage.set_string("source_priority", self.source_order.iter().map(|k| k.key()).collect::<Vec<_>>().join("\n"));
        storage.set_string("sponsorblock", b(self.sponsorblock));
        storage.set_string("crossfade", b(self.crossfade));
        storage.set_string("automix", b(self.automix));
        storage.set_string("crossfade_secs", self.crossfade_secs.to_string());
        storage.set_string("eq", b(self.eq_on));
        storage.set_string("eq_gains", self.eq_gains.map(|g| g.to_string()).join(","));
        storage.set_string("eq_no_clip", b(self.eq_no_clip));
        storage.set_string("tempo", b(self.tempo_on));
        storage.set_string("show_roman", b(self.show_roman));
        storage.set_string("show_trans", b(self.show_trans));
        storage.set_string("lyrics_full_rate", b(self.lyrics_full_rate));
        storage.set_string("dock_lyrics_pill", b(self.dock_lyrics_pill));
        storage.set_string("desktop_lyrics", b(self.desktop_lyrics));
        storage.set_string("desktop_lyrics_locked", b(self.desktop_lyrics_locked));
        storage.set_string("wled_addr", self.wled_addr.clone());
        storage.set_string("edge_glow_on", b(self.edge_glow_on));
        storage.set_string("edge_glow_mode", glow_mode_key(self.edge_glow_mode).to_owned());
        storage.set_string("edge_auto_colors", b(self.edge_auto_colors));
        storage.set_string("edge_two_color", b(self.edge_two_color));
        storage.set_string("edge_primary_hex", self.edge_primary_hex.clone());
        storage.set_string("edge_secondary_hex", self.edge_secondary_hex.clone());
        storage.set_string("edge_thickness", format!("{:.1}", self.edge_thickness));
        storage.set_string("edge_glow_spread", format!("{:.2}", self.edge_glow_spread));
        storage.set_string("edge_opacity", format!("{:.2}", self.edge_opacity));
        storage.set_string("edge_speed", format!("{:.2}", self.edge_speed));
        storage.set_string("edge_corner_radius", format!("{:.1}", self.edge_corner_radius));
        if let Ok(s) = serde_json::to_string(&self.edge_edges) {
            storage.set_string("edge_edges", s);
        }
        storage.set_string("edge_taskbar_inset", b(self.edge_taskbar_inset));
        storage.set_string("edge_pause_fullscreen", b(self.edge_pause_fullscreen));
        if let Ok(s) = serde_json::to_string(&self.edge_disabled_monitors) {
            storage.set_string("edge_disabled_monitors", s);
        }
        if let Ok(s) = serde_json::to_string(&self.edge_monitor_gains) {
            storage.set_string("edge_monitor_gains", s);
        }
        if let Ok(s) = serde_json::to_string(&self.edge_custom_presets) {
            storage.set_string("edge_custom_presets", s);
        }
        storage.set_string("lyric_mode", self.lyric_mode.key().to_owned());
        storage.set_string("high_contrast_lyrics", b(self.high_contrast_lyrics));
        storage.set_string("constellation_3d", b(self.constellation_3d));
        if let Ok(s) = serde_json::to_string(&self.home_hidden) {
            storage.set_string("home_hidden", s);
        }
        if let Ok(s) = serde_json::to_string(&self.home_order) {
            storage.set_string("home_order", s);
        }
        save_local_playlists(self.backend.data_dir(), &self.local_playlists);
        storage.set_string("download_quality", crate::downloads::quality().key().to_owned());
        storage.set_string("sync_local_to_downloads", b(self.sync_local_to_downloads));
        storage.set_string("prefer_local_audio", b(crate::local::prefer_local_audio()));
        storage.set_string("cover_style", self.cover_style.key().to_owned());
        storage.set_string("lyric_sync_offset_ms", self.lyric_sync_offset_ms.clamp(SYNC_OFFSET_MIN_MS, SYNC_OFFSET_MAX_MS).to_string());
        // Background test runs mustn't change the listener's sources or per-song picks.
        if std::env::var_os("YTM_BACKGROUND").is_none() || std::env::var_os("YTM_SAVE_SESSION").is_some() {
            self.lyric_prefs.save(storage);
        }
        storage.set_string("np_art", b(self.np_tab == NpTab::Art));
        storage.set_string("np_bg", self.np_bg.map(|m| m.name().to_owned()).unwrap_or_default());
        // Dev hook: YTM_VISUAL tries a preset without saving it as the listener's.
        if dev_var("YTM_VISUAL").is_none() {
            storage.set_string("visual_preset", self.visual.key().to_owned());
        }
        storage.set_string("reduce_motion", b(self.reduce_motion));
        storage.set_string("cover_fx", b(self.cover_fx));
        storage.set_string("lyric_fx", b(self.lyric_fx));
        storage.set_string("lyric_light", b(self.lyric_light));
        storage.set_string("global_hotkeys", b(self.global_hotkeys));
        storage.set_string("connect_enabled", b(self.connect_enabled));
        if let Some(dir) = &self.local_music_dir {
            storage.set_string("local_music_dir", dir.to_string_lossy().to_string());
        }
        self.keybinds.bindings.save(storage);
        // Background test runs leave the user's real "last song" alone unless asked.
        let test_run = std::env::var_os("YTM_BACKGROUND").is_some() && std::env::var_os("YTM_SAVE_SESSION").is_none();
        if let Some(s) = self.session_json().filter(|_| !test_run) {
            storage.set_string(SESSION_KEY, s);
        }
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        crate::edge_overlay::stop();
        self.settle_now();
        if let (Some(bg), Some(gl)) = (&self.bg, gl) {
            bg.destroy(gl);
        }
        // Presence doesn't come down with the app on its own — Discord keeps showing
        // it for a while after the app behind it goes — so the card goes here, before
        // anything that relaunches or installs.
        if let Some(d) = self.discord.take() {
            d.quit();
        }
        if let Some(link) = self.discord_link.take() {
            // The linked card lives on the account's gateway session; the session
            // goes here too, which takes the card with it.
            if let Some(token) = self.discord_link_token.clone() {
                link.set_presence(token, None);
            }
            link.shutdown();
        }
        // A downloaded update installs automatically when the user restarted for it
        // or when automatic updates are enabled and the app is closed.
        let update_ready = self.updater.as_ref().is_some_and(|u| matches!(u.state(), crate::update::State::Ready { .. }));
        if update_ready {
            // eframe has saved and flushed app.ron by now (its save runs before
            // on_exit), so the backup goes into the update carrying this session's
            // every setting — the launch-time copy could be a whole session old,
            // and a restore from it read as "my addons are gone".
            crate::guard_settings(self.backend.data_dir());
        }
        if let Some(u) = &self.updater
            && update_ready
            && (self.restart_for_update || self.auto_update)
        {
            u.install(self.restart_for_update);
        }
        if self.restart_app && !update_ready {
            relaunch();
        }
    }
}

const SESSION_KEY: &str = "session";

/// How many animated covers may be decoding at once: the player's sleeve, the mini
/// player's, and a few pages' worth. The least recently used one makes way for a new
/// view, and a view nothing has asked for lately is dropped outright.
const MOTION_VIEWS: usize = 8;

/// One entry per distinct addon link. Only an exact repeat is dropped: a second link on
/// the same addon host (a refreshed token, or another addon served from there) is a
/// source the user asked for and stays. The backend still talks to each exact link
/// once, so a link pasted twice can't fire duplicate searches and streams at one
/// server, which is how a working source starts answering 502.
fn dedupe_hires<'a>(links: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for link in links {
        let link = link.trim();
        if !link.is_empty() && seen.insert(link.to_owned()) {
            out.push(link.to_owned());
        }
    }
    out
}

/// The heights offered for music videos. Decoding is on the CPU: 720p is easy, 1080p takes
/// about three times as much.
const VIDEO_QUALITIES: [u32; 4] = [1080, 720, 480, 360];

/// Start this exe again once this process has saved and exited.
fn relaunch() {
    let Ok(exe) = std::env::current_exe() else { return };
    log::info!("restarting");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        let _ = std::process::Command::new("cmd")
            .args(["/D", "/V:OFF", "/C", "ping -n 3 127.0.0.1 >NUL & start \"\" \"%BITCHORD_RELAUNCH_EXE%\""])
            .env("BITCHORD_RELAUNCH_EXE", &exe)
            .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new(exe).spawn();
    }
}

/// The last unfiltered Home feed, shown at launch until the new one arrives.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct HomeCache {
    pub logged_in: bool,
    pub chips: Vec<crate::model::Chip>,
    pub shelves: Vec<crate::model::Shelf>,
}

impl HomeCache {
    /// Writes it (`None` removes it) off the UI thread. A write started later always wins,
    /// and a half-written file is never left behind.
    pub(super) fn store(dir: &std::path::Path, cache: Option<Self>) {
        static STARTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        static WRITTEN: std::sync::Mutex<u64> = std::sync::Mutex::new(0);
        let n = STARTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let path = dir.join(HOME_CACHE);
        std::thread::spawn(move || {
            let mut written = WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
            if *written > n {
                return;
            }
            *written = n;
            match cache.and_then(|c| serde_json::to_vec(&c).ok()) {
                Some(json) => {
                    let tmp = path.with_extension("json.tmp");
                    let _ = std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, &path));
                }
                None => {
                    let _ = std::fs::remove_file(&path);
                }
            }
        });
    }
}

const HOME_CACHE: &str = "home.json";

/// What the sidebar and the account button show, kept for the next launch.
#[derive(serde::Serialize, serde::Deserialize)]
struct AccountCache {
    name: Option<String>,
    avatar: Option<String>,
    playlists: Vec<Card>,
}

/// What's saved between launches so the player picks up where it left off.
#[derive(serde::Serialize, serde::Deserialize)]
struct Session {
    queue: Vec<Track>,
    index: usize,
    position_ms: u64,
    duration_ms: u64,
    #[serde(default)]
    listened_at: u64,
    /// The song version that was playing for the current music video: the position is its.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    playing_as: Option<Track>,
}

/// The song playing now, for the event it's owed when it stops being current.
struct Watched {
    track: Track,
    /// Unix seconds once it actually began playing, which is the event's timestamp.
    started: Option<u64>,
    played: f32,
    generation: u64,
}

/// The song version playing in place of the music video `listed`, in play `generation`.
struct PlayingAs {
    generation: u64,
    listed: String,
    song: Track,
}


/// A restored window size can exceed the monitor (e.g. saved after maximizing),
/// leaving the player bar partly off-screen. Once at startup, maximize instead.
fn fit_window_to_monitor(ctx: &egui::Context) {
    let done = egui::Id::unique("fit-window-checked");
    if ctx.data(|d| d.get_temp::<bool>(done).unwrap_or(false)) {
        return;
    }
    if std::env::var_os("YTM_BACKGROUND").is_some() {
        // eframe re-applies the saved (often maximized) window state regardless of the
        // builder, so push the test window off-screen here, before it's ever shown.
        ctx.data_mut(|d| d.insert_temp(done, true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(-4000.0, 0.0)));
        // YTM_SIZE=WxH tests other window sizes (e.g. the narrow layout).
        let size = std::env::var("YTM_SIZE").ok().and_then(|v| {
            let (w, h) = v.split_once('x')?;
            Some(egui::vec2(w.parse().ok()?, h.parse().ok()?))
        });
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size.unwrap_or(egui::vec2(1920.0, 1057.0))));
        return;
    }
    let (outer, monitor, maximized) = ctx.input(|i| (i.viewport().outer_rect, i.viewport().monitor_size, i.viewport().maximized));
    let (Some(outer), Some(monitor)) = (outer, monitor) else { return };
    ctx.data_mut(|d| d.insert_temp(done, true));
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, monitor);
    // A saved size below the minimum (closed while minimized saves a tiny one, which
    // eframe restores as-is) would open a window too small to see: start over centred.
    let min = egui::Vec2::from(crate::MIN_SIZE);
    if maximized != Some(true) && (outer.width() < min.x || outer.height() < min.y) {
        let size = egui::Vec2::from(crate::DEFAULT_SIZE).min(monitor * 0.9).max(min);
        log::info!("window {outer:?} is below the minimum size; resetting to {size:?}");
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(((monitor - size) / 2.0).max(egui::Vec2::ZERO).to_pos2()));
        return;
    }
    // A little slack for the invisible resize borders Windows adds around the frame.
    if maximized != Some(true) && !screen.expand(12.0).contains_rect(outer) {
        log::info!("window {outer:?} exceeds monitor {monitor:?}; maximizing");
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
    }
}

/// Fisher-Yates with a clock-seeded xorshift; shuffling doesn't need a real RNG crate.
pub fn shuffle<T>(v: &mut [T]) {
    let mut x = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0x9e37_79b9_7f4a_7c15, |d| d.as_nanos() as u64)
        | 1;
    for i in (1..v.len()).rev() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        v.swap(i, (x % (i as u64 + 1)) as usize);
    }
}

/// The OS's encrypted credential store, where sign-ins are kept: the settings text
/// names the one the app is actually using.
pub fn secret_store() -> &'static str {
    if cfg!(target_os = "macos") {
        "the login Keychain"
    } else if cfg!(windows) {
        "Windows Credential Manager"
    } else {
        "the system keyring"
    }
}

/// The output device picker's entry for following the OS's own choice, named after it.
pub fn system_device_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "macOS default"
    } else if cfg!(windows) {
        "Windows default"
    } else {
        "System default"
    }
}

/// Whether this copy looks for updates at all: the installed or portable app (which
/// update themselves), or the .deb (which is only told when a new version is out). It
/// can't change while running, and the check touches the disk, so it runs once.
fn updatable() -> bool {
    static UPDATABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *UPDATABLE.get_or_init(|| crate::update::installed() || crate::update::portable_dir().is_some() || crate::update::packaged())
}

pub fn fmt_time(secs: u32) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

#[cfg(test)]
mod session_tests {
    use super::*;

    #[test]
    fn sessions_saved_before_song_versions_still_load() {
        let old = r#"{"queue":[{"id":"a","title":"A","artists":[],"album":null,"duration":null,"thumbs":[],"track_nr":null,"plays":null}],"index":0,"position_ms":5000,"duration_ms":0}"#;
        let s: Session = serde_json::from_str(old).unwrap();
        assert!(!s.queue[0].music_video && !s.queue[0].explicit && s.playing_as.is_none());
        // A song (or a session without a song version) saves as before, so an older
        // version, or a jam guest on one, reads it too.
        let saved = serde_json::to_string(&s).unwrap();
        assert!(!saved.contains("music_video") && !saved.contains("explicit") && !saved.contains("playing_as"), "{saved}");
        let video = Track { music_video: true, explicit: true, ..s.queue[0].clone() };
        let back: Track = serde_json::from_str(&serde_json::to_string(&video).unwrap()).unwrap();
        assert!(back.music_video && back.explicit);
    }
}
