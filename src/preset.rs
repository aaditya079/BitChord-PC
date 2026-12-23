//! Theme presets: native translations of the Better Lyrics community themes
//! (github.com/better-lyrics/themes). Those are CSS for the YouTube Music website,
//! which this app can't run, so each one is reduced to the knobs this renderer has:
//! the background shader, lyric styling, cover treatment and chrome. The data lives
//! in `assets/themes/presets.json`; covers in `assets/themes/covers/<id>.jpg`.

use std::sync::OnceLock;

use egui::Color32;
use serde::Deserialize;

/// Id of the built-in look (the app's own design, not a Better Lyrics theme).
pub const DEFAULT_ID: &str = "ytm-rs";

#[derive(Clone, Copy, PartialEq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BgMode {
    /// Animated warped, blurred cover.
    #[default]
    Kawarp,
    /// Blurred cover, no motion.
    CoverStatic,
    /// Flat dark with a soft gradient in the cover's colour.
    AccentGradient,
    /// One colour.
    Solid,
    /// Now playing: the cover itself fills the screen behind a scrim.
    CoverFullbleed,
}

impl BgMode {
    /// The mode's snake_case name, as a theme file writes it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Kawarp => "kawarp",
            Self::CoverStatic => "cover_static",
            Self::AccentGradient => "accent_gradient",
            Self::Solid => "solid",
            Self::CoverFullbleed => "cover_fullbleed",
        }
    }

    /// The mode a theme file names, or `None` for one this build doesn't know.
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "kawarp" => Self::Kawarp,
            "cover_static" => Self::CoverStatic,
            "accent_gradient" => Self::AccentGradient,
            "solid" => Self::Solid,
            "cover_fullbleed" => Self::CoverFullbleed,
            _ => return None,
        })
    }
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct Background {
    pub mode: BgMode,
    pub solid: String,
    /// The shader values are for now playing; pages use a calmer version.
    pub intensity: f32,
    pub saturation: f32,
    pub speed: f32,
    pub scale: f32,
    pub np_dim: f32,
    pub page_dim: f32,
    pub reactive: f32,
    pub scrim: f32,
}

impl Default for Background {
    fn default() -> Self {
        Self {
            mode: BgMode::Kawarp,
            solid: "#0c0a0e".into(),
            intensity: 1.0,
            saturation: 1.5,
            speed: 1.0,
            scale: 1.2,
            np_dim: 0.85,
            page_dim: 0.5,
            reactive: 1.0,
            scrim: 0.3,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    #[default]
    Left,
    Center,
}

#[derive(Clone, Copy, PartialEq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Weight {
    Regular,
    Semibold,
    #[default]
    Bold,
}

#[derive(Clone, Copy, PartialEq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fill {
    /// Soft per-character karaoke wipe.
    #[default]
    Sweep,
    /// Each word lights fully when it starts.
    Word,
    /// The whole active line is lit at once.
    Line,
}

#[derive(Clone, Copy, PartialEq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlurScope {
    #[default]
    All,
    /// Only lines already sung.
    Past,
    /// Only lines still to come.
    Upcoming,
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct LyricStyle {
    pub align: Align,
    pub weight: Weight,
    pub font: String,
    pub size: f32,
    pub line_gap: f32,
    pub anchor: f32,
    pub fill: Fill,
    pub active_alpha: f32,
    pub inactive_alpha: f32,
    pub falloff: f32,
    pub min_alpha: f32,
    /// Alpha for lines already sung (0 = they vanish); unset = same as upcoming.
    pub past_alpha: Option<f32>,
    pub sung_color: String,
    pub blur: f32,
    pub blur_scope: BlurScope,
    pub glow: f32,
    pub glow_color: String,
    pub active_scale: f32,
    pub lift: f32,
    /// Values ported straight from the theme's stylesheet; when present they replace
    /// the approximations above.
    pub css: Option<ThemeCss>,
}

/// A Better Lyrics theme's own CSS, for the parts of it the lyrics renderer reads.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct ThemeCss {
    /// `--blyrics-font-size` in rem by window width: `[[min_width_px, rem], ...]`.
    pub font_rem: Vec<[f32; 2]>,
    /// `--blyrics-font-weight` (400 / 600 / 700).
    pub font_weight: Option<u16>,
    /// Line opacity and blur (px) before the active line (`div:not(.blyrics--active):not(.blyrics--active ~ div)`).
    pub past: Option<[f32; 2]>,
    /// … and after it (`.blyrics--active ~ div`).
    pub upcoming: Option<[f32; 2]>,
    /// `transition: opacity calc(var(--blyrics-duration) / n) delay`: `[1/n, delay s]`.
    pub opacity_transition: Option<[f32; 2]>,
    /// `transition: filter …`: `[1/n, delay s]`.
    pub filter_transition: Option<[f32; 2]>,
    /// Alpha of `--blyrics-glow-color` on the container and on held words (`[data-long-word]`).
    pub glow_alpha: Option<f32>,
    pub long_word_glow_alpha: Option<f32>,
    /// Wobble transforms set to identity.
    pub no_wobble: bool,
    /// `--blyrics-letter-wave-*`: crest (em), settle (em), duration (s), emphasis scale.
    pub letter_wave: Option<[f32; 4]>,
    /// `.blyrics-background-lyric { font-size }` in em.
    pub background_em: Option<f32>,
    /// `--blyrics-hover-scale`.
    pub hover_scale: Option<f32>,
    /// `.blyrics-container { padding-inline: start end }` in px.
    pub padding_inline: Option<[f32; 2]>,
}

impl Default for LyricStyle {
    fn default() -> Self {
        Self {
            // The app's own look: the player's lyric sheet — lines already sung
            // let go, lines still to come wait out of focus.
            align: Align::Left,
            weight: Weight::Bold,
            font: "sfpro".into(),
            size: 1.42,
            line_gap: 0.6,
            anchor: 0.43,
            fill: Fill::Sweep,
            active_alpha: 0.3,
            inactive_alpha: 0.3,
            falloff: 0.01,
            min_alpha: 0.25,
            past_alpha: Some(0.0),
            sung_color: "white".into(),
            blur: 2.0,
            blur_scope: BlurScope::Upcoming,
            // The sung word glows (am-lyrics' intensive look): held words ride this up
            // to `long_word_glow_alpha`'s place, which the default look shares.
            glow: 0.45,
            glow_color: "white".into(),
            active_scale: 1.05,
            lift: 3.0,
            css: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    #[default]
    Split,
    LyricsOnly,
    CoverHero,
}

#[derive(Clone, Copy, PartialEq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    #[default]
    Left,
    Right,
}

#[derive(Clone, Copy, PartialEq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    #[default]
    Rounded,
    Circle,
    /// A disc that spins slowly while playing.
    Record,
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct CoverStyle {
    pub layout: Layout,
    pub side: Side,
    pub shape: Shape,
    pub radius: f32,
    pub spin_secs: f32,
    pub brightness: f32,
    pub size: f32,
    pub shadow: f32,
    pub glow: f32,
}

impl Default for CoverStyle {
    fn default() -> Self {
        Self { layout: Layout::Split, side: Side::Left, shape: Shape::Rounded, radius: 12.0, spin_secs: 60.0, brightness: 1.0, size: 1.0, shadow: 0.55, glow: 0.0 }
    }
}

#[derive(Clone, Copy, PartialEq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayerBar {
    #[default]
    Docked,
    Floating,
}

#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct Chrome {
    pub glass: f32,
    pub radius: f32,
    pub player_bar: PlayerBar,
}

impl Default for Chrome {
    fn default() -> Self {
        Self { glass: 1.0, radius: 18.0, player_bar: PlayerBar::Docked }
    }
}

#[derive(Clone, Copy, PartialEq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageBg {
    /// Whatever the background mode shows in now playing.
    #[default]
    Same,
    /// Blurred cover, no motion.
    Static,
    /// Dark with a soft gradient in the cover's colour.
    Accent,
    /// The preset's solid colour.
    Solid,
}

#[derive(Clone, Copy, PartialEq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidebarStyle {
    #[default]
    Glass,
    Transparent,
    Solid,
    /// A rounded glass card inset from the window edges.
    Floating,
}

#[derive(Clone, Copy, PartialEq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NavStyle {
    /// Light translucent pill.
    #[default]
    Pill,
    /// Pill tinted with the accent, accent icon.
    Accent,
    /// Accent bar at the left edge, no fill.
    Bar,
}

#[derive(Clone, Copy, PartialEq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChipStyle {
    #[default]
    Pill,
    Outline,
    Accent,
}

/// How the rest of the app (outside now playing) looks.
#[derive(Clone, Deserialize)]
#[serde(default)]
pub struct AppStyle {
    pub font: String,
    pub page_bg: PageBg,
    pub page_dim: Option<f32>,
    pub sidebar: SidebarStyle,
    pub sidebar_alpha: f32,
    pub bar_alpha: f32,
    pub bar_border: bool,
    pub nav: NavStyle,
    pub chip: ChipStyle,
    pub card_radius: f32,
    pub thumb_radius: f32,
    pub panel_radius: f32,
    pub hover: f32,
    pub text_dim: String,
}

impl Default for AppStyle {
    fn default() -> Self {
        Self {
            font: "inter".into(),
            page_bg: PageBg::Same,
            page_dim: None,
            sidebar: SidebarStyle::Glass,
            sidebar_alpha: 0.28,
            bar_alpha: 0.55,
            bar_border: false,
            nav: NavStyle::Pill,
            chip: ChipStyle::Pill,
            card_radius: 8.0,
            thumb_radius: 5.0,
            panel_radius: 14.0,
            hover: 1.0,
            text_dim: "#b2acba".into(),
        }
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub creators: Vec<String>,
    pub blurb: String,
    pub background: Background,
    /// "cover" (sampled from the art), "system" (the Windows accent colour, else the
    /// cover's), or a fixed "#rrggbb".
    pub accent: String,
    pub lyrics: LyricStyle,
    pub cover: CoverStyle,
    pub chrome: Chrome,
    pub app: AppStyle,
}

impl Preset {
    fn builtin() -> Self {
        Self {
            id: DEFAULT_ID.into(),
            name: "BitChord".into(),
            blurb: "The app's own look: animated album-art background, left-aligned karaoke lyrics.".into(),
            accent: "cover".into(),
            ..Default::default()
        }
    }

    /// The accent to use given the one sampled from the current cover.
    pub fn accent(&self, from_cover: Color32) -> Color32 {
        if self.accent == "system" {
            return crate::theme::system_accent().unwrap_or(from_cover);
        }
        hex(&self.accent).unwrap_or(from_cover)
    }

    pub fn solid(&self) -> Color32 {
        hex(&self.background.solid).unwrap_or(crate::theme::bg())
    }
}

/// Resolve a colour name from the presets: "white", "accent"/"cover", or "#rrggbb".
pub fn paint(name: &str, accent: Color32) -> Color32 {
    match name {
        "accent" | "cover" => accent,
        "white" | "" => Color32::WHITE,
        s => hex(s).unwrap_or(Color32::WHITE),
    }
}

/// "#rrggbb" as a colour.
pub fn hex(s: &str) -> Option<Color32> {
    let s = s.strip_prefix('#')?;
    if s.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some(Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

/// Every preset, the built-in look first.
pub fn all() -> &'static [Preset] {
    static ALL: OnceLock<Vec<Preset>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut v = vec![Preset::builtin()];
        match serde_json::from_str::<Vec<Preset>>(include_str!("../assets/themes/presets.json")) {
            Ok(list) => v.extend(list),
            Err(e) => log::error!("theme presets: {e}"),
        }
        v
    })
}

#[allow(dead_code)]
pub fn get(id: &str) -> &'static Preset {
    all().iter().find(|p| p.id == id).unwrap_or(&all()[0])
}

static ACTIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Make `id` the preset that widgets without access to the app read from.
pub fn set_active(id: &str) {
    let i = all().iter().position(|p| p.id == id).unwrap_or(0);
    ACTIVE.store(i, std::sync::atomic::Ordering::Relaxed);
}

pub fn active() -> &'static Preset {
    &all()[ACTIVE.load(std::sync::atomic::Ordering::Relaxed).min(all().len() - 1)]
}

/// The preset's cover thumbnail (JPEG), if it has one.
#[allow(dead_code)]
pub fn cover(id: &str) -> Option<&'static [u8]> {
    const COVERS: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/theme_covers.rs"));
    COVERS.iter().find(|(k, _)| *k == id).map(|(_, b)| *b)
}

// ---------------------------------------------------------------------------
// Community JSON theme presets (Aeri / `grapedjuice/ytm-rs` compatible)
// ---------------------------------------------------------------------------

/// Maximum accepted size of a single community theme JSON file (512 KiB).
pub const MAX_THEME_BYTES: usize = 512 * 1024;

/// A community JSON theme preset loaded from `<data_dir>/themes/<id>.json` or
/// downloaded from `themes.aerimusic.app`.
///
/// Compatible with `grapedjuice/ytm-rs` (Aeri) theme exports. Unknown keys are
/// ignored safely so schema drift never crashes the app.
///
/// Intentionally does **not** touch `win_glass_surface` or the Desktop Lyrics
/// `LWA_COLORKEY` overlay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommunityPreset {
    pub id: String,
    pub name: String,
    pub creators: Vec<String>,
    pub source: Option<String>,
    /// `"light"`, `"dark"`, or `"system"`.
    pub appearance: Option<String>,
    pub anim_bg: Option<bool>,
    pub reactive_bg: Option<bool>,
    pub disable_blur: Option<bool>,
    /// RGB accent parsed from `#RRGGBB` or `[r, g, b]` when present.
    pub accent: Option<[u8; 3]>,
    pub font: Option<String>,
}

/// Directory holding installed community themes and the marketplace cache.
pub fn themes_dir(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("themes")
}

/// Whether `id` is reserved for a built-in theme preset.
pub fn is_builtin(id: &str) -> bool {
    matches!(id, DEFAULT_ID | "bitchord" | "classic" | "system" | "default")
        || all().iter().any(|p| p.id == id)
}

/// Validate a community theme ID:
/// lowercase ASCII letters, digits, and hyphens; 1..=64 bytes; no traversal or
/// separators; no leading/trailing hyphen; not a Windows reserved device name
/// or a built-in theme name.
pub fn valid_id(id: &str) -> bool {
    if id.is_empty() || id.len() > 64 {
        return false;
    }
    if id.contains("..") || id.contains('/') || id.contains('\\') {
        return false;
    }
    if id.starts_with('-') || id.ends_with('-') {
        return false;
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return false;
    }
    if matches!(
        id,
        "con"
            | "prn"
            | "aux"
            | "nul"
            | "com1"
            | "com2"
            | "com3"
            | "com4"
            | "com5"
            | "com6"
            | "com7"
            | "com8"
            | "com9"
            | "lpt1"
            | "lpt2"
            | "lpt3"
            | "lpt4"
            | "lpt5"
            | "lpt6"
            | "lpt7"
            | "lpt8"
            | "lpt9"
    ) {
        return false;
    }
    !is_builtin(id)
}

fn clean_opt_str(v: &serde_json::Value, max_chars: usize) -> Option<String> {
    let s = v.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    let line: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return None;
    }
    if line.chars().count() <= max_chars {
        Some(line)
    } else {
        let mut cut: String = line.chars().take(max_chars.saturating_sub(1)).collect();
        cut.push('…');
        Some(cut)
    }
}

fn parse_accent(v: &serde_json::Value) -> Option<[u8; 3]> {
    if let Some(s) = v.as_str() {
        let c = hex(s.trim())?;
        return Some([c.r(), c.g(), c.b()]);
    }
    if let Some(arr) = v.as_array()
        && arr.len() == 3
    {
        let r = u8::try_from(arr[0].as_u64()?).ok()?;
        let g = u8::try_from(arr[1].as_u64()?).ok()?;
        let b = u8::try_from(arr[2].as_u64()?).ok()?;
        return Some([r, g, b]);
    }
    None
}

/// Safely parse an Aeri-compatible community theme JSON document.
/// Unknown keys and malformed optional fields are ignored rather than failing.
pub fn parse_community(id: &str, raw_json: &str) -> anyhow::Result<CommunityPreset> {
    anyhow::ensure!(valid_id(id), "invalid theme id: {id:?}");
    anyhow::ensure!(
        raw_json.len() <= MAX_THEME_BYTES,
        "theme exceeds {} byte limit",
        MAX_THEME_BYTES
    );
    let root: serde_json::Value =
        serde_json::from_str(raw_json).map_err(|e| anyhow::anyhow!("invalid theme JSON: {e}"))?;
    anyhow::ensure!(root.is_object(), "theme JSON root must be an object");

    let name = clean_opt_str(&root["name"], 60)
        .or_else(|| clean_opt_str(&root["__name"], 60))
        .unwrap_or_else(|| id.to_owned());

    let creators = root
        .get("creators")
        .or_else(|| root.get("__creators"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| clean_opt_str(item, 40))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let source = clean_opt_str(&root["source"], 240)
        .or_else(|| clean_opt_str(&root["__source"], 240));

    let appearance = root["appearance"]
        .as_str()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| matches!(s.as_str(), "light" | "dark" | "system"));

    let anim_bg = root["anim_bg"].as_bool();
    let reactive_bg = root["reactive_bg"].as_bool();
    let disable_blur = root["disable_blur"].as_bool();
    let accent = root.get("accent").and_then(parse_accent);
    let font = clean_opt_str(&root["font"], 40)
        .or_else(|| clean_opt_str(&root["app"]["font"], 40));

    Ok(CommunityPreset {
        id: id.to_owned(),
        name,
        creators,
        source,
        appearance,
        anim_bg,
        reactive_bg,
        disable_blur,
        accent,
        font,
    })
}

/// List all valid installed community presets from `<data_dir>/themes/*.json`.
pub fn list_installed(data_dir: &std::path::Path) -> Vec<CommunityPreset> {
    let dir = themes_dir(data_dir);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if path.file_name().and_then(|n| n.to_str()) == Some("marketplace-cache.json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !valid_id(stem) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.len() > MAX_THEME_BYTES as u64 {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(preset) = parse_community(stem, &raw) {
            out.push(preset);
        }
    }
    out.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

/// Load one installed community preset by id from `<data_dir>/themes/<id>.json`.
pub fn load(data_dir: &std::path::Path, id: &str) -> Option<CommunityPreset> {
    if !valid_id(id) {
        return None;
    }
    let path = themes_dir(data_dir).join(format!("{id}.json"));
    let meta = std::fs::metadata(&path).ok()?;
    if meta.len() > MAX_THEME_BYTES as u64 {
        return None;
    }
    let raw = std::fs::read_to_string(&path).ok()?;
    parse_community(id, &raw).ok()
}

/// Validate and atomically install a community preset JSON file into `<data_dir>/themes/<id>.json`.
pub fn install(
    data_dir: &std::path::Path,
    id: &str,
    raw_json: &str,
) -> anyhow::Result<CommunityPreset> {
    let parsed = parse_community(id, raw_json)?;
    let dir = themes_dir(data_dir);
    std::fs::create_dir_all(&dir)?;
    let target = dir.join(format!("{id}.json"));
    let tmp = dir.join(format!("{id}.json.tmp"));
    std::fs::write(&tmp, raw_json)?;
    std::fs::rename(&tmp, &target)?;
    Ok(parsed)
}

/// Remove an installed community preset file if it exists.
pub fn remove(data_dir: &std::path::Path, id: &str) -> anyhow::Result<()> {
    anyhow::ensure!(valid_id(id), "invalid theme id: {id:?}");
    let path = themes_dir(data_dir).join(format!("{id}.json"));
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Export a [`CommunityPreset`] as pretty-printed JSON.
#[allow(dead_code)]
pub fn export_json(preset: &CommunityPreset) -> String {
    let mut obj = serde_json::Map::new();
    obj.insert("id".into(), serde_json::Value::String(preset.id.clone()));
    obj.insert("name".into(), serde_json::Value::String(preset.name.clone()));
    if !preset.creators.is_empty() {
        obj.insert(
            "creators".into(),
            serde_json::Value::Array(
                preset
                    .creators
                    .iter()
                    .map(|c| serde_json::Value::String(c.clone()))
                    .collect(),
            ),
        );
    }
    if let Some(source) = &preset.source {
        obj.insert("source".into(), serde_json::Value::String(source.clone()));
    }
    if let Some(appearance) = &preset.appearance {
        obj.insert(
            "appearance".into(),
            serde_json::Value::String(appearance.clone()),
        );
    }
    if let Some(v) = preset.anim_bg {
        obj.insert("anim_bg".into(), serde_json::Value::Bool(v));
    }
    if let Some(v) = preset.reactive_bg {
        obj.insert("reactive_bg".into(), serde_json::Value::Bool(v));
    }
    if let Some(v) = preset.disable_blur {
        obj.insert("disable_blur".into(), serde_json::Value::Bool(v));
    }
    if let Some([r, g, b]) = preset.accent {
        obj.insert(
            "accent".into(),
            serde_json::Value::String(format!("#{r:02x}{g:02x}{b:02x}")),
        );
    }
    if let Some(font) = &preset.font {
        obj.insert("font".into(), serde_json::Value::String(font.clone()));
    }
    serde_json::to_string_pretty(&serde_json::Value::Object(obj)).unwrap_or_else(|_| "{}".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every bundled preset parses, has a cover thumbnail and a unique id.
    #[test]
    fn presets_are_complete() {
        let list: Vec<Preset> = serde_json::from_str(include_str!("../assets/themes/presets.json")).expect("presets.json parses");
        assert_eq!(list.len(), 27);
        let mut ids = std::collections::HashSet::new();
        for p in &list {
            assert!(ids.insert(p.id.clone()), "duplicate id {}", p.id);
            assert!(!p.name.is_empty() && !p.creators.is_empty() && !p.blurb.is_empty(), "{} lacks name/creators/blurb", p.id);
            assert!(cover(&p.id).is_some(), "{} has no cover", p.id);
            assert!(matches!(p.accent.as_str(), "cover" | "system" | "") || hex(&p.accent).is_some(), "{} accent {}", p.id, p.accent);
        }
        assert_eq!(all().len(), list.len() + 1);
        assert_eq!(get("nope").id, DEFAULT_ID);
    }

    #[test]
    fn valid_id_rules() {
        assert!(valid_id("a"));
        assert!(valid_id("midnight-drive"));
        assert!(valid_id("theme-2026"));
        assert!(valid_id(&"a".repeat(64)));

        for bad in [
            "",
            "-leading",
            "trailing-",
            "Upper",
            "has_underscore",
            "has.dot",
            "../evil",
            "a/b",
            "a\\b",
            "a..b",
            "con",
            "nul",
            "com1",
            "lpt9",
            "classic",
            "bitchord",
            "ytm-rs",
            "system",
            "default",
        ] {
            assert!(!valid_id(bad), "expected invalid id: {bad:?}");
        }
        assert!(!valid_id(&"a".repeat(65)));
    }

    #[test]
    fn parse_community_handles_unknown_keys_bad_hex_and_oversized() {
        let json = r##"{
            "name": "Midnight Drive",
            "creators": ["alice", "  bob  ", ""],
            "source": "Aeri themes: https://themes.aerimusic.app/theme/midnight-drive v3",
            "appearance": "DARK",
            "anim_bg": true,
            "reactive_bg": false,
            "disable_blur": true,
            "accent": "#ff8800",
            "font": "inter",
            "unknown_future_key": { "nested": [1, 2, 3] }
        }"##;
        let p = parse_community("midnight-drive", json).unwrap();
        assert_eq!(p.id, "midnight-drive");
        assert_eq!(p.name, "Midnight Drive");
        assert_eq!(p.creators, ["alice", "bob"]);
        assert_eq!(p.appearance.as_deref(), Some("dark"));
        assert_eq!(p.anim_bg, Some(true));
        assert_eq!(p.reactive_bg, Some(false));
        assert_eq!(p.disable_blur, Some(true));
        assert_eq!(p.accent, Some([0xff, 0x88, 0x00]));
        assert_eq!(p.font.as_deref(), Some("inter"));

        // Bad hex and unknown appearance are ignored safely rather than failing.
        let bad_fields = r##"{ "name": "Loose", "accent": "#zzzzzz", "appearance": "neon" }"##;
        let p2 = parse_community("loose-theme", bad_fields).unwrap();
        assert_eq!(p2.accent, None);
        assert_eq!(p2.appearance, None);

        // RGB array accent works.
        let rgb = r#"{ "accent": [12, 34, 56] }"#;
        assert_eq!(parse_community("rgb-theme", rgb).unwrap().accent, Some([12, 34, 56]));

        // Oversized payload is rejected.
        let huge = format!(r#"{{"name":"{}"}}"#, "x".repeat(MAX_THEME_BYTES + 16));
        assert!(parse_community("huge-theme", &huge).is_err());

        // Export round-trips cleanly.
        let exported = export_json(&p);
        assert_eq!(parse_community("midnight-drive", &exported).unwrap(), p);
    }

    #[test]
    fn install_load_list_and_remove_roundtrip() {
        let dir = std::env::temp_dir().join(format!("bitchord-preset-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let raw = r##"{ "name": "Neon Glass", "creators": ["tester"], "accent": "#00ccff" }"##;
        let installed = install(&dir, "neon-glass", raw).unwrap();
        assert_eq!(installed.name, "Neon Glass");
        assert_eq!(load(&dir, "neon-glass").unwrap(), installed);
        assert_eq!(list_installed(&dir), [installed]);
        remove(&dir, "neon-glass").unwrap();
        assert!(load(&dir, "neon-glass").is_none());
        assert!(list_installed(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
