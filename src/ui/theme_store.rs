//! Community Themes browser and manager inside Settings › Appearance.
//!
//! Powered by the Aeri theme marketplace (`themes.aerimusic.app`, API contract
//! ported from `grapedjuice/ytm-rs`). All built-in BitChord themes, the Win11
//! Glass Surface toggle, and the Desktop Lyrics colorkey overlay remain
//! completely untouched.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};

use egui::{RichText, Ui, vec2};

use super::App;
use super::settings_pages::{divider, setting_row_wide, settings_section};
use super::widgets::pill;
use crate::preset::{self, CommunityPreset};
use crate::theme;
use crate::themes_site::{self, Card, FetchError, Version};

const CREDIT_NOTE: &str = "Powered by Aeri themes (themes.aerimusic.app). Built-in themes stay available.";

/// Events returned by background marketplace tasks.
enum Event {
    Refreshed {
        cards: Result<Vec<Card>, FetchError>,
        versions: Result<Vec<Version>, FetchError>,
    },
    Downloaded {
        slug: String,
        is_update: bool,
        result: Result<String, FetchError>,
    },
}

/// Non-persisted runtime state for the Community Themes section.
pub struct StoreState {
    pub cards: Vec<Card>,
    pub installed: Vec<CommunityPreset>,
    pub updates: HashMap<String, Version>,
    pub loading: bool,
    pub busy_slug: Option<String>,
    pub status: Option<String>,
    pub loaded_once: bool,
    pub expanded: bool,
    tx: Sender<Event>,
    rx: Receiver<Event>,
}

impl Default for StoreState {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            cards: Vec::new(),
            installed: Vec::new(),
            updates: HashMap::new(),
            loading: false,
            busy_slug: None,
            status: None,
            loaded_once: false,
            expanded: false,
            tx,
            rx,
        }
    }
}

fn fetch_error_msg(err: FetchError) -> &'static str {
    match err {
        FetchError::Unreachable => "Couldn't reach the theme marketplace (offline or blocked).",
        FetchError::NotFound => "That theme wasn't found on the marketplace.",
        FetchError::TooLarge => "Theme file exceeded the safety size limit.",
        FetchError::NoSite => "Community theme marketplace is disabled.",
    }
}

fn sanitize_slug(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        let c = ch.to_ascii_lowercase();
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 64 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_owned();
    if preset::valid_id(&trimmed) {
        trimmed
    } else {
        "custom-theme".to_owned()
    }
}

fn compute_updates(installed: &[CommunityPreset], versions: &[Version]) -> HashMap<String, Version> {
    let mut map = HashMap::new();
    for p in installed {
        let Some(src) = p.source.as_deref() else {
            continue;
        };
        let Some(current_ver) = themes_site::version_of(src, &p.id) else {
            continue;
        };
        if let Some(latest) = versions.iter().find(|v| v.slug == p.id && v.version > current_ver) {
            map.insert(p.id.clone(), latest.clone());
        }
    }
    map
}

fn format_downloads(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn ensure_loaded(app: &mut App, ctx: &egui::Context) {
    if app.theme_store.loaded_once {
        return;
    }
    app.theme_store.loaded_once = true;
    let data_dir = app.backend.data_dir().to_owned();
    app.theme_store.cards = themes_site::load_cached_cards(&data_dir);
    app.theme_store.installed = preset::list_installed(&data_dir);
    start_refresh(app, ctx);
}

fn start_refresh(app: &mut App, ctx: &egui::Context) {
    if app.theme_store.loading {
        return;
    }
    app.theme_store.loading = true;
    app.theme_store.status = Some("Refreshing community themes…".to_owned());
    let tx = app.theme_store.tx.clone();
    let data_dir = app.backend.data_dir().to_owned();
    let ctx = ctx.clone();

    std::thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt,
            Err(e) => {
                log::warn!("theme_store: failed to build tokio runtime: {e}");
                let _ = tx.send(Event::Refreshed {
                    cards: Err(FetchError::Unreachable),
                    versions: Err(FetchError::Unreachable),
                });
                ctx.request_repaint();
                return;
            }
        };
        let (cards, versions) = rt.block_on(async {
            let cards = themes_site::top().await;
            let versions = themes_site::versions().await;
            (cards, versions)
        });
        if let Ok(ref list) = cards
            && let Err(e) = themes_site::save_cached_cards(&data_dir, list)
        {
            log::warn!("theme_store: couldn't save marketplace cache: {e}");
        }
        let _ = tx.send(Event::Refreshed { cards, versions });
        ctx.request_repaint();
    });
}

fn start_download(app: &mut App, ctx: &egui::Context, slug: String, is_update: bool) {
    if app.theme_store.busy_slug.is_some() {
        return;
    }
    if !preset::valid_id(&slug) {
        app.theme_store.status = Some(format!("Invalid theme id: {slug}"));
        return;
    }
    app.theme_store.busy_slug = Some(slug.clone());
    app.theme_store.status = Some(if is_update {
        format!("Updating {slug}…")
    } else {
        format!("Downloading {slug}…")
    });
    let tx = app.theme_store.tx.clone();
    let ctx = ctx.clone();

    std::thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt,
            Err(e) => {
                log::warn!("theme_store: failed to build tokio runtime: {e}");
                let _ = tx.send(Event::Downloaded {
                    slug,
                    is_update,
                    result: Err(FetchError::Unreachable),
                });
                ctx.request_repaint();
                return;
            }
        };
        let result = rt.block_on(themes_site::download(&slug, is_update));
        let _ = tx.send(Event::Downloaded { slug, is_update, result });
        ctx.request_repaint();
    });
}

/// Handle a `bitchord://theme/<slug>` or `aeri://theme/<slug>` deep link.
pub(super) fn open_link(app: &mut App, ctx: &egui::Context, slug: String) {
    if !preset::valid_id(&slug) {
        app.toast(format!("Invalid theme link: {slug}"));
        return;
    }
    let data_dir = app.backend.data_dir().to_owned();
    if let Some(p) = preset::load(&data_dir, &slug) {
        app.active_theme = Some(p.id.clone());
        app.apply_preset(&p, Some(ctx));
        app.toast(format!("Applied theme \"{}\"", p.name));
        return;
    }
    app.toast(format!("Downloading theme \"{slug}\"…"));
    start_download(app, ctx, slug, false);
}

/// Drain any completed background marketplace events.
pub(super) fn poll(app: &mut App, ctx: &egui::Context) {
    let mut events = Vec::new();
    while let Ok(ev) = app.theme_store.rx.try_recv() {
        events.push(ev);
    }
    if events.is_empty() {
        return;
    }
    let data_dir = app.backend.data_dir().to_owned();
    for ev in events {
        match ev {
            Event::Refreshed { cards, versions } => {
                app.theme_store.loading = false;
                app.theme_store.installed = preset::list_installed(&data_dir);
                match cards {
                    Ok(list) => {
                        let count = list.len();
                        app.theme_store.cards = list;
                        if let Ok(vers) = versions {
                            app.theme_store.updates = compute_updates(&app.theme_store.installed, &vers);
                        }
                        let upd_count = app.theme_store.updates.len();
                        app.theme_store.status = Some(if upd_count > 0 {
                            format!("Loaded {count} themes · {upd_count} update(s) available.")
                        } else {
                            format!("Loaded {count} community themes.")
                        });
                    }
                    Err(e) => {
                        if let Ok(vers) = versions {
                            app.theme_store.updates = compute_updates(&app.theme_store.installed, &vers);
                        }
                        let msg = fetch_error_msg(e);
                        app.theme_store.status = Some(if app.theme_store.cards.is_empty() {
                            msg.to_owned()
                        } else {
                            format!("{msg} Showing cached themes.")
                        });
                    }
                }
            }
            Event::Downloaded { slug, is_update, result } => {
                app.theme_store.busy_slug = None;
                match result {
                    Ok(raw) => match preset::install(&data_dir, &slug, &raw) {
                        Ok(p) => {
                            app.theme_store.installed = preset::list_installed(&data_dir);
                            app.theme_store.updates.remove(&p.id);
                            app.active_theme = Some(p.id.clone());
                            app.apply_preset(&p, Some(ctx));
                            let verb = if is_update { "Updated" } else { "Installed" };
                            let msg = format!("{verb} and applied \"{}\".", p.name);
                            app.theme_store.status = Some(msg.clone());
                            app.toast(msg);
                        }
                        Err(e) => {
                            let msg = format!("Couldn't install \"{slug}\": {e}");
                            app.theme_store.status = Some(msg.clone());
                            app.toast(msg);
                        }
                    },
                    Err(e) => {
                        let msg = fetch_error_msg(e).to_owned();
                        app.theme_store.status = Some(msg.clone());
                        app.toast(msg);
                    }
                }
            }
        }
    }
}

fn import_json(app: &mut App, ctx: &egui::Context) {
    let Some(path) = rfd::FileDialog::new()
        .set_title("Import Community Theme JSON")
        .add_filter("Theme JSON", &["json"])
        .pick_file()
    else {
        return;
    };
    let meta = match std::fs::metadata(&path) {
        Ok(m) => m,
        Err(e) => {
            app.theme_store.status = Some(format!("Couldn't read file: {e}"));
            return;
        }
    };
    if meta.len() > preset::MAX_THEME_BYTES as u64 {
        app.theme_store.status = Some("Theme file is too large (max 512 KB).".to_owned());
        return;
    }
    let raw = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            app.theme_store.status = Some(format!("Couldn't read theme JSON: {e}"));
            return;
        }
    };
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("custom-theme");
    let slug = sanitize_slug(stem);
    let data_dir = app.backend.data_dir().to_owned();
    match preset::install(&data_dir, &slug, &raw) {
        Ok(p) => {
            app.theme_store.installed = preset::list_installed(&data_dir);
            app.active_theme = Some(p.id.clone());
            app.apply_preset(&p, Some(ctx));
            let msg = format!("Imported and applied \"{}\".", p.name);
            app.theme_store.status = Some(msg.clone());
            app.toast(msg);
        }
        Err(e) => {
            app.theme_store.status = Some(format!("Invalid theme JSON: {e}"));
        }
    }
}

/// Render the Community Themes section inside Settings › Appearance.
pub(super) fn section(app: &mut App, ui: &mut Ui) {
    ensure_loaded(app, ui.ctx());
    poll(app, ui.ctx());

    let mut do_refresh = false;
    let mut do_import = false;
    let mut do_reset = false;
    let mut open_gallery = false;
    let mut apply_preset_opt: Option<CommunityPreset> = None;
    let mut remove_slug: Option<String> = None;
    let mut download_req: Option<(String, bool)> = None;

    let active_id = app.active_theme.clone();
    let busy_slug = app.theme_store.busy_slug.clone();
    let loading = app.theme_store.loading;
    let status = app.theme_store.status.clone();
    let installed = app.theme_store.installed.clone();
    let updates = app.theme_store.updates.clone();
    let cards = app.theme_store.cards.clone();

    settings_section(ui, "Community themes", None, Some(CREDIT_NOTE), |ui| {
        let count = cards.len();
        let expanded = app.theme_store.expanded;
        let toggle_label = if expanded {
            if count > 0 { format!("▴ Hide themes ({count})") } else { "▴ Hide themes".to_owned() }
        } else if !installed.is_empty() {
            format!("▾ Browse themes ({count}, {} installed)", installed.len())
        } else if count > 0 {
            format!("▾ Browse themes ({count})")
        } else {
            "▾ Browse themes".to_owned()
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            if pill(ui, &toggle_label, None, expanded).clicked() {
                app.theme_store.expanded = !expanded;
            }
            if ui.add_enabled_ui(!loading, |ui| pill(ui, if loading { "Refreshing…" } else { "Refresh" }, None, false)).inner.clicked() {
                do_refresh = true;
            }
            if pill(ui, "Import .json…", None, false).clicked() {
                do_import = true;
            }
            if themes_site::gallery_url().is_some() && pill(ui, "Open gallery", None, false).clicked() {
                open_gallery = true;
            }
            if active_id.is_some() && pill(ui, "Reset to built-in", None, true).clicked() {
                do_reset = true;
            }
        });

        if !app.theme_store.expanded {
            return;
        }

        if let Some(msg) = status {
            ui.add_space(10.0);
            egui::Frame::new()
                .fill(theme::surface_fill())
                .stroke(egui::Stroke::new(1.0, theme::glass(0.08)))
                .corner_radius(8.0)
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.label(RichText::new(msg).font(theme::regular(12.5)).color(theme::text_dim()));
                });
        }

        if !installed.is_empty() {
            ui.add_space(14.0);
            ui.label(RichText::new("Installed").font(theme::semibold(13.0)).color(theme::text()));
            ui.add_space(4.0);
            for (idx, p) in installed.iter().enumerate() {
                if idx > 0 {
                    divider(ui);
                }
                let is_active = active_id.as_deref() == Some(p.id.as_str());
                let upd = updates.get(&p.id);
                let is_busy = busy_slug.as_deref() == Some(p.id.as_str());
                let credit = if p.creators.is_empty() {
                    p.id.clone()
                } else {
                    format!("by {}", p.creators.join(", "))
                };
                setting_row_wide(ui, &p.name, Some(&credit), 320.0, |ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                    if let Some(v) = upd {
                        let lbl = if is_busy { "Updating…".to_owned() } else { format!("Update (v{})", v.version) };
                        if ui.add_enabled_ui(!is_busy, |ui| pill(ui, &lbl, None, false)).inner.clicked() {
                            download_req = Some((p.id.clone(), true));
                        }
                    }
                    if is_active {
                        let _ = pill(ui, "Active", None, true);
                    } else if pill(ui, "Apply", None, false).clicked() {
                        apply_preset_opt = Some(p.clone());
                    }
                    if pill(ui, "Remove", None, false).clicked() {
                        remove_slug = Some(p.id.clone());
                    }
                });
            }
        }

        ui.add_space(14.0);
        ui.label(RichText::new("Marketplace").font(theme::semibold(13.0)).color(theme::text()));
        ui.add_space(4.0);

        if cards.is_empty() {
            let msg = if loading {
                "Loading popular themes from themes.aerimusic.app…"
            } else {
                "No community themes cached yet. Click Refresh when online, or import a .json theme file."
            };
            ui.label(RichText::new(msg).font(theme::regular(12.5)).color(theme::text_dim()));
        } else {
            for (idx, c) in cards.iter().take(themes_site::TOP).enumerate() {
                if idx > 0 {
                    divider(ui);
                }
                let local = installed.iter().find(|p| p.id == c.slug);
                let is_active = active_id.as_deref() == Some(c.slug.as_str());
                let upd = updates.get(&c.slug);
                let is_busy = busy_slug.as_deref() == Some(c.slug.as_str());
                let desc = if c.owner.is_empty() {
                    format!("{} downloads", format_downloads(c.downloads))
                } else {
                    format!("by {} · {} downloads", c.owner, format_downloads(c.downloads))
                };
                setting_row_wide(ui, &c.name, Some(&desc), 300.0, |ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                    if is_active {
                        if let Some(v) = upd {
                            let lbl = if is_busy { "Updating…".to_owned() } else { format!("Update (v{})", v.version) };
                            if ui.add_enabled_ui(!is_busy, |ui| pill(ui, &lbl, None, false)).inner.clicked() {
                                download_req = Some((c.slug.clone(), true));
                            }
                        }
                        let _ = pill(ui, "Active", None, true);
                    } else if let Some(v) = upd {
                        let lbl = if is_busy { "Updating…".to_owned() } else { format!("Update (v{})", v.version) };
                        if ui.add_enabled_ui(!is_busy, |ui| pill(ui, &lbl, None, false)).inner.clicked() {
                            download_req = Some((c.slug.clone(), true));
                        }
                        if let Some(p) = local
                            && pill(ui, "Apply", None, false).clicked()
                        {
                            apply_preset_opt = Some(p.clone());
                        }
                    } else if let Some(p) = local {
                        if pill(ui, "Apply", None, false).clicked() {
                            apply_preset_opt = Some(p.clone());
                        }
                    } else {
                        let lbl = if is_busy { "Installing…" } else { "Install" };
                        if ui.add_enabled_ui(!is_busy, |ui| pill(ui, lbl, None, false)).inner.clicked() {
                            download_req = Some((c.slug.clone(), false));
                        }
                    }
                });
            }
        }
    });

    if do_refresh {
        start_refresh(app, ui.ctx());
    }
    if do_import {
        import_json(app, ui.ctx());
    }
    if open_gallery && let Some(url) = themes_site::gallery_url() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
    if do_reset {
        app.active_theme = None;
        app.theme_id = preset::DEFAULT_ID.to_owned();
        app.chrome_applied = None;
        app.theme_store.status = Some("Switched back to built-in theme.".to_owned());
        theme::install_style(ui.ctx());
    }
    if let Some(p) = apply_preset_opt {
        app.active_theme = Some(p.id.clone());
        app.apply_preset(&p, Some(ui.ctx()));
        app.theme_store.status = Some(format!("Applied \"{}\".", p.name));
    }
    if let Some(slug) = remove_slug {
        let data_dir = app.backend.data_dir().to_owned();
        match preset::remove(&data_dir, &slug) {
            Ok(()) => {
                app.theme_store.installed = preset::list_installed(&data_dir);
                app.theme_store.updates.remove(&slug);
                if app.active_theme.as_deref() == Some(slug.as_str()) {
                    app.active_theme = None;
                    app.theme_id = preset::DEFAULT_ID.to_owned();
                    app.chrome_applied = None;
                }
                app.theme_store.status = Some(format!("Removed \"{slug}\"."));
            }
            Err(e) => {
                app.theme_store.status = Some(format!("Couldn't remove \"{slug}\": {e}"));
            }
        }
    }
    if let Some((slug, is_update)) = download_req {
        start_download(app, ui.ctx(), slug, is_update);
    }
}
