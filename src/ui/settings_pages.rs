//! Settings pages and reusable settings row/control widgets.

use std::sync::atomic::Ordering;

use egui::{Align2, Color32, Rect, RichText, Sense, Ui, Vec2, pos2, vec2};

use super::pages::page_title;
use super::widgets::{self, named, pill};
use super::{Action, App, Page, ProviderVerdicts};
use crate::theme::{self, icon};

#[path = "settings_diagnostics.rs"]
mod settings_diagnostics;

// ------------------------------------------------------------------ settings

// ── Settings ─────────────────────────────────────────────────────────────

/// The categories Settings splits into: most used first, which is how they're listed.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum SettingsTab {
    #[default]
    Account,
    Discord,
    Playback,
    Sources,
    Lyrics,
    Appearance,
    General,
    Shortcuts,
    About,
}

impl SettingsTab {
    const ALL: [Self; 9] = [Self::Account, Self::Discord, Self::Playback, Self::Sources, Self::Lyrics, Self::Appearance, Self::General, Self::Shortcuts, Self::About];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Account => "Account",
            Self::Discord => "Discord",
            Self::Playback => "Playback",
            Self::Sources => "Music sources",
            Self::Lyrics => "Lyrics",
            Self::Appearance => "Appearance",
            Self::General => "General",
            Self::Shortcuts => "Keyboard shortcuts",
            Self::About => "About",
        }
    }
}

/// What Settings' search box is looking for, for the frame being drawn. Only Settings
/// sets it, so the rows and cards other pages borrow stay as they are.
#[derive(Default)]
struct SettingsFilter {
    words: Vec<String>,
    /// The section and category being drawn, which count as part of each row's text.
    section: String,
    tab: &'static str,
    /// What's shown so far, in this section and on the whole page.
    in_section: usize,
    total: usize,
}

thread_local! {
    static FILTER: std::cell::RefCell<SettingsFilter> = std::cell::RefCell::default();
}

/// Every word is in `text` or the name of its section. `words` are lowercase.
fn words_match(words: &[String], section: &str, text: &str) -> bool {
    let (section, text) = (section.to_lowercase(), text.to_lowercase());
    words.iter().all(|w| section.contains(w.as_str()) || text.contains(w.as_str()))
}

pub(super) fn filtering() -> bool {
    FILTER.with_borrow(|f| !f.words.is_empty())
}

/// Whether what's looked for is in `text`, and it isn't counted as shown.
fn filter_hit(text: &str) -> bool {
    FILTER.with_borrow(|f| f.words.is_empty() || words_match(&f.words, &f.section, text))
}

/// Whether something described by `text` is shown. In a search it's counted, and set off
/// from what's above it, as the rows that would have gone between aren't there.
pub(super) fn filter_show(ui: &mut Ui, text: &str) -> bool {
    if !filtering() {
        return true;
    }
    if !filter_hit(text) {
        return false;
    }
    let first = FILTER.with_borrow_mut(|f| {
        f.in_section += 1;
        f.total += 1;
        f.in_section == 1
    });
    if !first {
        divider_line(ui);
    }
    true
}

/// A wide window has room for the categories beside what's in them; this is the page's
/// width below which they go above it.
const SETTINGS_SIDE_BY_SIDE: f32 = 680.0;
const SETTINGS_RAIL: f32 = 200.0;
const SETTINGS_GAP: f32 = 32.0;
const SETTINGS_COLUMN: f32 = 800.0;
const SETTINGS_SEARCH_H: f32 = 38.0;

pub(super) fn settings(app: &mut App, ui: &mut Ui) {
    let words: Vec<String> = app.settings_search.to_lowercase().split_whitespace().map(str::to_owned).collect();
    FILTER.set(SettingsFilter { words, ..Default::default() });
    let full = ui.available_rect_before_wrap();
    // Its rail and heading don't scroll: clear of the window buttons above and the
    // floating player below, which pages otherwise run under.
    let bar_top = super::titlebar::buttons_rect(ui.ctx()).map_or(0.0, |b| b.height());
    let full = full.with_min_y(full.top() + bar_top).with_max_y(full.bottom() - app.bar_height());
    let side_by_side = full.width() >= SETTINGS_SIDE_BY_SIDE;
    let used = SETTINGS_RAIL + SETTINGS_GAP + SETTINGS_COLUMN;
    let left = full.left() + ((full.width() - used) / 2.0).max(0.0);
    let top_down = egui::Layout::top_down(egui::Align::Min);
    let body = if side_by_side {
        let rail = Rect::from_min_max(pos2(left, full.top()), pos2(left + SETTINGS_RAIL, full.bottom()));
        settings_rail(app, &mut ui.new_child(egui::UiBuilder::new().max_rect(rail).layout(top_down)));
        Rect::from_min_max(pos2(rail.right() + SETTINGS_GAP, full.top()), full.max)
    } else {
        let mut head = ui.new_child(egui::UiBuilder::new().max_rect(full.shrink2(vec2(16.0, 0.0))).layout(top_down));
        settings_head(app, &mut head);
        head.horizontal_wrapped(|ui| {
            let mut pick = None;
            for t in SettingsTab::ALL {
                if widgets::chip(ui, t.label(), !filtering() && t == app.settings_tab).clicked() {
                    pick = Some(t);
                }
            }
            if let Some(t) = pick {
                settings_open(app, t);
            }
        });
        Rect::from_min_max(pos2(full.left() + 16.0, head.min_rect().bottom()), full.max)
    };
    let mut area = egui::ScrollArea::vertical().id_salt(("settings", if filtering() { None } else { Some(app.settings_tab.label()) })).auto_shrink(false);
    // Dev hook: YTM_SCROLL=<px> pins the page scroll, for screenshots of lower sections.
    if let Some(y) = super::dev_var("YTM_SCROLL").and_then(|v| v.parse::<f32>().ok()) {
        area = area.vertical_scroll_offset(y);
    }
    let mut column = ui.new_child(egui::UiBuilder::new().max_rect(body).layout(top_down));
    area.show(&mut column, |ui| {
        ui.set_max_width((ui.available_width() - 20.0).clamp(0.0, SETTINGS_COLUMN));
        if filtering() {
            // A search looks in every category, and what each one finds is drawn
            // without the rows that don't match.
            for tab in SettingsTab::ALL {
                FILTER.with_borrow_mut(|f| f.tab = tab.label());
                settings_tab(app, ui, tab);
            }
            if FILTER.with_borrow(|f| f.total == 0) {
                ui.add_space(40.0);
                ui.label(RichText::new(format!("No settings match \u{201c}{}\u{201d}.", app.settings_search.trim())).font(theme::regular(14.0)).color(theme::text_dim()));
            }
        } else {
            settings_tab(app, ui, app.settings_tab);
        }
        // Room to scroll the last rows clear of the player's frosted strip.
        ui.add_space(40.0);
    });
    ui.advance_cursor_after_rect(full);
    FILTER.take();
}

/// Picking a category ends a search: it's where you were looking to go.
fn settings_open(app: &mut App, tab: SettingsTab) {
    app.settings_tab = tab;
    app.settings_search.clear();
}

fn settings_tab(app: &mut App, ui: &mut Ui, tab: SettingsTab) {
    match tab {
        SettingsTab::Account => {
            settings_account(app, ui);
            settings_connections(app, ui);
            // Spotify, with the accounts it signs into: its transfer card and its
            // account row belong with the Google account above them.
            if filter_show(ui, "Import Spotify transfer Liked Songs playlists account") {
                super::transfer::settings_section(app, ui);
            }
        }
        SettingsTab::Discord => super::presence::settings(app, ui),
        SettingsTab::Playback => settings_playback(app, ui),
        SettingsTab::Sources => {
            settings_sources(app, ui);
        }
        SettingsTab::Lyrics => {
            settings_lyrics(app, ui);
        }
        SettingsTab::Appearance => {
            settings_appearance(app, ui);
            settings_artists(app, ui);
        }
        SettingsTab::General => {
            settings_window(app, ui);
            settings_downloads(app, ui);
            settings_section(ui, "Network", None, None, |ui| network(app, ui));
            // Last, as most apps keep it.
            super::storage::settings_section(app, ui);
        }
        SettingsTab::Shortcuts => {
            if filter_show(ui, "Keyboard shortcuts keys hotkeys shortcuts combo") {
                super::keybinds::settings_section(app, ui);
            }
        }
        SettingsTab::About => {
            settings_about(app, ui);
            settings_updates(app, ui);
        }
    }
}

/// The page's title and its search box.
fn settings_head(app: &mut App, ui: &mut Ui) {
    page_title(ui, "Settings");
    ui.add_space(12.0);
    settings_search(app, ui);
    ui.add_space(14.0);
}

/// The title, the search box and the categories, on a wide window.
fn settings_rail(app: &mut App, ui: &mut Ui) {
    settings_head(app, ui);
    let mut pick = None;
    for t in SettingsTab::ALL {
        if settings_rail_row(ui, t.label(), !filtering() && t == app.settings_tab).clicked() {
            pick = Some(t);
        }
    }
    if let Some(t) = pick {
        settings_open(app, t);
    }
}

fn settings_rail_row(ui: &mut Ui, label: &str, selected: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
    let resp = widgets::named(resp, label).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let s = theme::anim_bool(ui.ctx(), resp.id.with("s"), selected, 0.15);
    if h + s > 0.0 {
        ui.painter().rect_filled(rect, 10.0, theme::glass(0.05 * h + 0.10 * s));
    }
    let color = theme::lerp_color(theme::text_dim(), theme::text(), h.max(s));
    ui.painter().text(pos2(rect.left() + 14.0, rect.center().y), Align2::LEFT_CENTER, label, theme::semibold(14.0), color);
    resp
}

/// The search box under the page title: while it has words, only the rows they match
/// stay up.
fn settings_search(app: &mut App, ui: &mut Ui) {
    let (rect, field) = ui.allocate_exact_size(vec2(ui.available_width(), SETTINGS_SEARCH_H), Sense::click());
    let field = field.on_hover_cursor(egui::CursorIcon::Text);
    ui.painter().rect_filled(rect, SETTINGS_SEARCH_H / 2.0, theme::glass(0.09));
    widgets::icon_at(ui, pos2(rect.left() + 18.0, rect.center().y), icon::SEARCH, 15.0, theme::text_dim());
    let clearable = !app.settings_search.is_empty();
    let end = rect.right() - if clearable { 34.0 } else { 12.0 };
    let inner = Rect::from_min_max(pos2(rect.left() + 34.0, rect.top() + 3.0), pos2(end, rect.bottom() - 3.0));
    let edit = ui.put(
        inner,
        egui::TextEdit::singleline(&mut app.settings_search)
            .hint_text(RichText::new("Search settings").color(theme::text_faint()))
            .font(theme::regular(14.0))
            .frame(egui::Frame::NONE)
            .align(Align2::LEFT_CENTER)
            .desired_width(inner.width()),
    );
    if clearable {
        let x = Rect::from_center_size(pos2(rect.right() - 19.0, rect.center().y), Vec2::splat(26.0));
        let resp = widgets::named(ui.interact(x, ui.scope_id().with("settings-clear"), Sense::click()), "Clear").on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
        if h > 0.0 {
            ui.painter().circle_filled(x.center(), 13.0, theme::glass(0.10 * h));
        }
        widgets::icon_at(ui, x.center(), icon::X, 14.0, theme::lerp_color(theme::text_dim(), theme::text(), h));
        if resp.clicked() {
            app.settings_search.clear();
            edit.request_focus();
        }
    }
    if field.clicked() {
        edit.request_focus();
    }
    // Esc takes the focus from a text box: it clears this one too.
    if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.settings_search.clear();
    }
}

/// Settings › Account: signing in and out, and which channel to use.
fn settings_account(app: &mut App, ui: &mut Ui) {
    let busy = app.signing_in.load(Ordering::Relaxed);
    let (mut sign_in, mut sign_out) = (false, false);
    // Asked again now and then while Settings shows: a failed ask, or a channel made since.
    let now = ui.input(|i| i.time);
    if app.logged_in && app.channels_asked.is_none_or(|at| now - at > 60.0) {
        app.channels_asked = Some(now);
        app.backend.request(crate::backend::Req::Channels);
    }
    settings_section(ui, "Account", None, None, |ui| {
        if app.logged_in {
            let name = app.account_name.clone().unwrap_or_else(|| "YouTube Music".to_owned());
            setting_row(ui, &name, Some(&format!("Signed in with Google. Your home feed, library and likes come from this account. Saved encrypted in {}.", super::secret_store())), |ui| {
                sign_out = pill(ui, "Sign out", Some(icon::LOG_OUT), false).clicked();
            });
            // Also with one, when the one in use isn't it (a brand channel since deleted).
            if app.channels.as_ref().is_some_and(|c| c.list.len() > 1 || !c.list.iter().any(|l| l.page_id == c.current)) {
                divider(ui);
                setting_row(ui, "Channel", Some("Your Google account and each YouTube channel it manages have their own library, likes, history and recommendations."), |ui| {
                    channel_picker(app, ui);
                });
            }
        } else {
            setting_row(ui, "Not signed in", Some("Sign in to get your home feed, library and likes."), |ui| {
                if busy {
                    ui.spinner();
                } else {
                    sign_in = pill(ui, "Sign in with Google", Some(icon::CIRCLE_USER), true).clicked();
                }
            });
            divider(ui);
            let show_paste_id = egui::Id::unique("browser_signin_show_paste");
            let paste_buf_id = egui::Id::unique("browser_signin_cookie_buf");
            let paste_err_id = egui::Id::unique("browser_signin_err");
            let mut show_paste = ui.data(|d| d.get_temp::<bool>(show_paste_id).unwrap_or(false));
            let mut open_browser = false;
            let mut import_file = false;
            ui.add_space(10.0);
            ui.label(egui::RichText::new("Sign in via default browser").font(theme::semibold(14.5)).color(theme::text()));
            ui.add_space(2.0);
            ui.label(
                egui::RichText::new("Use Chrome, Edge, or Firefox if Google blocks the embedded sign-in window or if you use passkeys. Cookies are saved encrypted in your OS credential store.")
                    .font(theme::regular(12.5))
                    .color(theme::text_dim()),
            );
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                open_browser = pill(ui, "Open browser", None, false).clicked();
                import_file = pill(ui, "Import cookies.txt…", None, false).clicked();
                if pill(ui, if show_paste { "Hide paste" } else { "Paste cookies" }, None, false).clicked() {
                    show_paste = !show_paste;
                    ui.data_mut(|d| d.insert_temp(show_paste_id, show_paste));
                }
            });
            ui.add_space(10.0);
            if open_browser {
                ui.ctx().open_url(egui::OpenUrl::new_tab("https://music.youtube.com/"));
            }
            if import_file
                && let Some(path) = rfd::FileDialog::new().add_filter("Cookies", &["txt", "cookie"]).pick_file()
            {
                match std::fs::read_to_string(&path).map_err(anyhow::Error::from).and_then(|s| super::account::parse_browser_cookies(&s)) {
                    Ok(cookie) => {
                        ui.data_mut(|d| {
                            d.remove_temp::<String>(paste_err_id);
                            d.remove_temp::<String>(paste_buf_id);
                        });
                        app.backend.request(crate::backend::Req::SetCookie(cookie));
                    }
                    Err(e) => {
                        ui.data_mut(|d| d.insert_temp(paste_err_id, format!("{e:#}")));
                    }
                }
            }
            if show_paste {
                let mut buf = ui.data(|d| d.get_temp::<String>(paste_buf_id).unwrap_or_default());
                let mut submit = false;
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let edit = egui::TextEdit::singleline(&mut buf)
                        .password(true)
                        .desired_width((ui.available_width() - 110.0).max(180.0))
                        .hint_text("Paste Cookie header or Netscape cookies.txt");
                    ui.add(edit);
                    submit = pill(ui, "Sign in", None, true).clicked();
                });
                if submit {
                    match super::account::parse_browser_cookies(&buf) {
                        Ok(cookie) => {
                            buf.clear();
                            ui.data_mut(|d| {
                                d.remove_temp::<String>(paste_buf_id);
                                d.remove_temp::<String>(paste_err_id);
                                d.insert_temp(show_paste_id, false);
                            });
                            app.backend.request(crate::backend::Req::SetCookie(cookie));
                        }
                        Err(e) => {
                            ui.data_mut(|d| d.insert_temp(paste_err_id, format!("{e:#}")));
                        }
                    }
                } else {
                    ui.data_mut(|d| d.insert_temp(paste_buf_id, buf));
                }
            }
            if let Some(err) = ui.data(|d| d.get_temp::<String>(paste_err_id)) {
                ui.add_space(4.0);
                ui.label(RichText::new(err).font(theme::regular(12.0)).color(theme::RED));
            }
        }
        divider(ui);
        // Listen together, under the account it borrows its name from: the page holds
        // both room kinds, the relay jam and the web app's Listen Together.
        if open_row(ui, "Listen together", &format!("Play the same music at the same moment, on up to {} devices.", crate::jam::DEFAULT_MEMBERS)) {
            app.go(Page::Jam);
        }
    });
    if busy && filter_show(ui, "finish signing in in the window that opened") {
        ui.add_space(6.0);
        ui.label(RichText::new("Finish signing in in the window that opened.").font(theme::regular(12.5)).color(theme::text_dim()));
    }
    if sign_in {
        app.start_sign_in(ui.ctx());
    }
    if sign_out {
        app.settle_now();
        app.backend.request(crate::backend::Req::Logout);
    }
}

fn channel_picker(app: &mut App, ui: &mut Ui) {
    let Some(crate::backend::Channels { list, current, epoch }) = &app.channels else { return };
    // A brand channel often has the account's name: the handle, or "No channel" (as
    // YouTube's switcher says), tells them apart.
    let label = |c: &crate::ytm::Channel| match (&c.handle, c.has_channel) {
        (Some(h), _) => format!("{} ({h})", c.name),
        (None, false) => format!("{} (No channel)", c.name),
        (None, true) => c.name.clone(),
    };
    // The button is narrower: a handle alone is enough there.
    let shown = match list.iter().find(|c| c.page_id == *current) {
        Some(c) => c.handle.clone().unwrap_or_else(|| label(c)),
        None => "Another channel".to_owned(),
    };
    // A transfer would go on as the new channel.
    if app.transfer.running() {
        ui.label(RichText::new("Not while a transfer runs").font(theme::regular(13.0)).color(theme::text_dim()));
        return;
    }
    let switching = app.switching_to.is_some();
    let btn = dropdown_button(ui, if switching { "Switching…" } else { &shown }, 220.0, "Channel");
    let mut pick = None;
    egui::Popup::menu(&btn).show(|ui| {
        ui.set_width(300.0);
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            ui.add_space(4.0);
            for c in list {
                if option_row(ui, &label(c), c.page_id == *current).clicked() {
                    pick = Some(c.clone());
                    ui.close();
                }
            }
            ui.add_space(4.0);
        });
    });
    if let Some(c) = pick.filter(|c| c.page_id != *current && !switching) {
        app.switching_to = Some(label(&c));
        let epoch = *epoch;
        app.settle_now();
        app.backend.request(crate::backend::Req::SwitchChannel { page_id: c.page_id, epoch });
    }
}

/// Settings › Playback, split into clean scannable cards — zero features removed.
fn settings_playback(app: &mut App, ui: &mut Ui) {
    // 1. Core Playback — always open for everyday listening.
    settings_section(ui, "Playback", None, None, |ui| {
        setting_row(ui, "Autoplay", Some("Keep playing similar songs when the queue ends."), |ui| {
            toggle(ui, &mut app.autoplay, "Autoplay");
        });
        divider(ui);
        setting_row(ui, "Output device", Some("Where the music plays. A picked device that isn't connected leaves it to the system's default until it's back."), |ui| {
            output_device_picker(app, ui);
        });
        divider(ui);
        let desc = normalization_desc(app);
        setting_row(ui, "Volume normalization", Some(&desc), |ui| {
            use crate::audio::Normalize;
            let btn = dropdown_button(ui, app.normalize.label(), 140.0, "Volume normalization");
            egui::Popup::menu(&btn).show(|ui| {
                ui.set_width(140.0);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.add_space(4.0);
                for level in Normalize::ALL {
                    if option_row(ui, level.label(), level == app.normalize).clicked() {
                        app.normalize = level;
                        app.audio.set_normalize(level);
                        ui.close();
                    }
                }
                ui.add_space(4.0);
            });
        });
        divider(ui);
        let preamp_txt = format!("{:+.1} dB", app.preamp_db);
        setting_row_wide(ui, "Pre-amp gain", Some("Fine-tune global audio gain (-6.0 dB to +6.0 dB) for quiet headphones or softly mastered recordings. Peaks are protected by the lookahead limiter."), 250.0, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&preamp_txt).font(theme::semibold(12.5)).color(theme::text_dim()));
                let mut db = app.preamp_db;
                if ui.add(egui::Slider::new(&mut db, -6.0..=6.0).step_by(0.5).show_value(false)).changed() {
                    app.preamp_db = db;
                    app.audio.set_preamp(db);
                }
            });
        });
        divider(ui);
        setting_row(ui, "Play songs, not music videos", Some("An official music video plays as its song, the album recording, when YouTube Music has one: no intros, skits or video-only edits. Lists still show what they hold."), |ui| {
            toggle(ui, &mut app.play_songs, "Play songs, not music videos");
        });
        divider(ui);
        if filter_show(ui, "Transition presets Gapless Quick 2s Smooth 5s Long 8s DJ Automix crossfade") {
            ui.add_space(10.0);
            ui.label(RichText::new("Transition presets").font(theme::semibold(14.5)).color(theme::text()));
            ui.add_space(2.0);
            ui.label(RichText::new("Quickly switch between gapless playback, crossfade durations, or beat-matched DJ Automix.").font(theme::regular(12.5)).color(theme::text_dim()));
            ui.add_space(8.0);
            let presets: [(&str, bool, bool, Option<u32>); 5] = [
                ("Gapless", false, false, None),
                ("Quick 2s", false, true, Some(2)),
                ("Smooth 5s", false, true, Some(5)),
                ("Long 8s", false, true, Some(8)),
                ("DJ Automix", true, false, None),
            ];
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                for (label, automix, crossfade, secs) in presets {
                    let active = if automix {
                        app.automix
                    } else if crossfade {
                        !app.automix && app.crossfade && secs == Some(app.crossfade_secs)
                    } else {
                        !app.automix && !app.crossfade
                    };
                    if pill(ui, label, None, active).clicked() {
                        app.automix = automix;
                        app.crossfade = crossfade;
                        if let Some(s) = secs {
                            app.crossfade_secs = s.clamp(1, super::CROSSFADE_MAX);
                        }
                        app.set_crossfade();
                    }
                }
            });
            ui.add_space(10.0);
        }
        divider(ui);
        setting_row(ui, "Automix", Some("Slide from one song into the next the way a DJ would: both hold their level for a moment, then swap in one smooth move, instead of a straight fade. The mix picks its own length, in phrases of 8 or 16 bars (16 on long songs), following the beat it hears."), |ui| {
            if toggle(ui, &mut app.automix, "Automix").changed() {
                app.set_crossfade();
            }
        });
        if !app.automix {
            divider(ui);
            setting_row(ui, "Crossfade songs", Some("Blend the end of each song into the start of the next."), |ui| {
                if toggle(ui, &mut app.crossfade, "Crossfade songs").changed() {
                    app.set_crossfade();
                }
            });
            if app.crossfade {
                divider(ui);
                setting_row_wide(ui, "Crossfade length", None, 280.0, |ui| {
                    if seconds_slider(ui, &mut app.crossfade_secs, 1..=super::CROSSFADE_MAX, "Crossfade length").changed() {
                        app.set_crossfade();
                    }
                });
            }
        }
    });

    // 2. Audio engine & DSP — collapsible dropdown.
    let mut engine_parts: Vec<&str> = Vec::new();
    #[cfg(target_os = "windows")]
    if app.wasapi_exclusive {
        engine_parts.push("WASAPI Exclusive");
    }
    if app.crossfeed {
        engine_parts.push("BS2B");
    }
    if app.log_volume {
        engine_parts.push("Log vol");
    }
    let engine_summary = if engine_parts.is_empty() {
        "Standard".to_owned()
    } else {
        engine_parts.join(" · ")
    };
    collapsible_section(ui, "Audio engine & DSP", &engine_summary, false, |ui| {
        #[cfg(target_os = "windows")]
        {
            setting_row(ui, "Exclusive Mode (WASAPI)", Some("Bypass the Windows audio mixer for bit-perfect playback at the track's native sample rate (mutes other apps while playing; falls back to shared mode if unsupported)."), |ui| {
                if toggle(ui, &mut app.wasapi_exclusive, "Exclusive Mode (WASAPI)").changed() {
                    app.audio.set_exclusive(app.wasapi_exclusive);
                }
            });
            divider(ui);
        }
        setting_row(ui, "Headphone crossfeed (BS2B)", Some("Subtle low-frequency stereo blend (700 Hz) for natural speaker-like imaging on headphones and IEMs."), |ui| {
            if toggle(ui, &mut app.crossfeed, "Headphone crossfeed (BS2B)").changed() {
                app.audio.set_crossfeed(app.crossfeed);
            }
        });
        divider(ui);
        setting_row(ui, "Logarithmic volume", Some("Space the volume slider out the way ears hear loudness, so quiet levels aren't squeezed into its first few pixels."), |ui| {
            if toggle(ui, &mut app.log_volume, "Logarithmic volume").changed() {
                app.audio.set_log_volume(app.log_volume);
            }
        });
        divider(ui);
        let mut vol_step_pct = (app.vol_wheel_step * 100.0).round().clamp(1.0, 15.0);
        setting_row_wide(ui, "Volume wheel step", Some("How much scrolling the mouse wheel over the volume slider changes volume per notch (1%–15%)."), 290.0, |ui| {
            if step_slider(ui, &mut vol_step_pct, (1.0, 15.0, 1.0), None, |v| format!("{v:.0}%"), "Volume wheel step").changed() {
                app.vol_wheel_step = (vol_step_pct / 100.0).clamp(0.01, 0.15);
            }
        });
        divider(ui);
        let mut prefer_local = crate::local::prefer_local_audio();
        setting_row(ui, "Prefer clearer local audio in playlists", Some("Automatically match playlist tracks against your local music library (by normalized title, artist, and duration) and play the local lossless / higher-quality file when available."), |ui| {
            if toggle(ui, &mut prefer_local, "Prefer clearer local audio in playlists").changed() {
                crate::local::set_prefer_local_audio(prefer_local);
            }
        });
    });

    // 3. Video, comments & content filters — collapsible dropdown.
    let video_summary = if app.show_video {
        format!("{}p{}", app.video_quality, if app.hide_explicit { " · Explicit hidden" } else { "" })
    } else if app.hide_explicit {
        "Videos off · Explicit hidden".to_owned()
    } else {
        "Videos off".to_owned()
    };
    collapsible_section(ui, "Video, comments & content filters", &video_summary, false, |ui| {
        setting_row(ui, "Show music videos", Some("Music videos play as moving video, with their own sound and no lyrics. Turned off while songs play in their place, songs have no Song and Video switch in Now playing; music videos keep theirs."), |ui| {
            let mut on = app.show_video;
            if toggle(ui, &mut on, "Show music videos").changed() {
                app.actions.push(Action::ToggleVideo);
            }
        });
        divider(ui);
        setting_row(ui, "Video quality", Some("Music videos play this sharp, or as close below it as the video comes. 1080p takes about three times the work of 720p, which a slower computer may not keep up with."), |ui| {
            let label = |h: u32| format!("{h}p");
            let btn = dropdown_button(ui, &label(app.video_quality), 120.0, "Video quality");
            egui::Popup::menu(&btn).show(|ui| {
                ui.set_width(120.0);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.add_space(4.0);
                for h in super::VIDEO_QUALITIES {
                    if option_row(ui, &label(h), h == app.video_quality).clicked() {
                        super::nowplaying::set_video_quality(app, h);
                        ui.close();
                    }
                }
            });
        });
        divider(ui);
        setting_row(ui, "Hide videos in search", Some("Only songs, albums, artists and playlists in search results."), |ui| {
            toggle(ui, &mut app.hide_search_videos, "Hide videos in search");
        });
        divider(ui);
        setting_row(ui, "Show comments", Some("A Comments tab in now playing, beside Up next and Lyrics: what people say about the song, Top or Newest, with replies. Signed in, you can comment, reply and like too."), |ui| {
            if toggle(ui, &mut app.show_comments, "Show comments").changed() && !app.show_comments && app.np_tab == super::NpTab::Comments {
                app.np_tab = super::NpTab::Art;
            }
        });
        divider(ui);
        setting_row(ui, "Skip non-music parts", Some("Jump over talking, skits and sponsor breaks in music videos, as marked by the SponsorBlock community. Album songs don't have any."), |ui| {
            if toggle(ui, &mut app.sponsorblock, "Skip non-music parts").changed() {
                app.request_segments();
            }
        });
        divider(ui);
        setting_row(ui, "Hide explicit songs", Some("Leave songs marked E out of lists, search, the queue and autoplay. Ones already playing finish."), |ui| {
            if toggle(ui, &mut app.hide_explicit, "Hide explicit songs").changed() {
                app.set_hide_explicit();
            }
        });
        divider(ui);
        // Only with hiding on: it's off (and shown off) until then.
        ui.add_enabled_ui(app.hide_explicit, |ui| {
            setting_row(ui, "Use YouTube's Restricted Mode", Some("Stricter: YouTube also leaves out whatever else it finds mature, not just explicit songs. Applies to pages loaded from now on."), |ui| {
                let mut on = app.hide_explicit && app.restricted_mode;
                if toggle(ui, &mut on, "Use YouTube's Restricted Mode").changed() {
                    app.restricted_mode = on;
                    app.set_hide_explicit();
                }
            });
        });
        divider(ui);
        setting_row(ui, "Show podcasts", Some("Podcast shows and episodes: a Podcasts filter on Home, in search results, and the ones you've saved in your library."), |ui| {
            if toggle(ui, &mut app.show_podcasts, "Show podcasts").changed() {
                app.set_show_podcasts();
            }
        });
    });

    // 4. Cross Control (Phone & Queue Remote) — collapsible dropdown.
    let cc_summary = if app.connect_enabled {
        match &app.connect {
            Some(srv) => {
                let count = srv.client_count();
                if count > 0 {
                    format!("On · {count} connected")
                } else {
                    "Running".to_owned()
                }
            }
            None => "On".to_owned(),
        }
    } else {
        "Off".to_owned()
    };
    collapsible_section(ui, "Cross Control (Phone & Queue Remote)", &cc_summary, app.connect_enabled, |ui| {
        setting_row(ui, "Cross Control", Some("Start a PIN-protected local web server (http://<your-pc-ip>:7474) to control playback, volume, scrub tracks, and manage the live queue from your phone on the same Wi-Fi."), |ui| {
            if toggle(ui, &mut app.connect_enabled, "Cross Control").changed() {
                if app.connect_enabled {
                    app.connect = crate::connect::ConnectServer::start(crate::connect::DEFAULT_PORT);
                    app.toast("Cross Control started");
                } else {
                    app.connect = None;
                    app.toast("Cross Control stopped");
                }
            }
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if app.connect_enabled && let Some(srv) = &app.connect {
                let count = srv.client_count();
                let status = if count > 0 { format!("{count} device(s) connected") } else { "Running".to_owned() };
                ui.label(egui::RichText::new(format!("{} • {}", srv.url(), status)).font(theme::regular(12.5)).color(theme::text_dim()));
            }
            if ui.button(egui::RichText::new("Devices & Mobile Connect").font(theme::semibold(12.0))).clicked() {
                app.dialog = Some(super::Dialog::Connect);
            }
        });
    });

    settings_equalizer(app, ui);
    settings_tempo(app, ui);
}

fn settings_tempo(app: &mut App, ui: &mut Ui) {
    let jam = app.jam.active();
    let summary = if jam {
        "Normal in jam".to_owned()
    } else if app.tempo_on {
        format!("On · {}", times(app.speed))
    } else {
        "Off".to_owned()
    };
    collapsible_section(ui, "Playback speed", &summary, app.tempo_on, |ui| {
        if jam {
            ui.label(RichText::new(TEMPO_IN_JAM).font(theme::regular(12.5)).color(theme::text_dim()));
            ui.add_space(6.0);
        }
        setting_row(ui, "Playback speed", Some("Play songs faster or slower, also from a button in the player bar. Faster sounds higher and slower lower, like a record. Lyrics stay in time. Back to 1× each time BitChord starts."), |ui| {
            toggle(ui, &mut app.tempo_on, "Playback speed");
        });
        ui.add_enabled_ui(app.tempo_on && !jam, |ui| {
            use crate::audio::tempo::{MAX_SPEED, MIN_SPEED};
            divider(ui);
            setting_row_wide(ui, "Speed", None, 290.0, |ui| {
                step_slider(ui, &mut app.speed, (MIN_SPEED, MAX_SPEED, 0.05), Some(1.0), times, "Speed");
            });
        });
    });
}

pub(super) const TEMPO_IN_JAM: &str = "Back to normal while you're in a jam, so everyone hears the same song.";

/// A speed as it's shown: 1×, 1.5×, 1.25×.
pub(super) fn times(v: f32) -> String {
    format!("{}×", (v * 100.0).round() / 100.0)
}

/// Settings › Playback › Equalizer: ten bands, presets, and the curve they make drawn
/// behind the sliders. Shapes only what you hear: not downloads, or what others in a jam
/// hear.
fn settings_equalizer(app: &mut App, ui: &mut Ui) {
    use crate::audio::eq;
    let eq_summary = if app.eq_on {
        format!("On · {}", eq::preset_name(&app.eq_gains).unwrap_or("Custom"))
    } else {
        "Off".to_owned()
    };
    collapsible_section(ui, "Equalizer", &eq_summary, app.eq_on, |ui| {
        setting_row(ui, "Equalizer", Some("Shape the sound from deep bass to treble, on everything BitChord plays. Only what you hear changes: not downloads, or what others in a jam hear."), |ui| {
            if toggle(ui, &mut app.eq_on, "Equalizer").changed() {
                app.set_eq();
            }
        });
        ui.add_enabled_ui(app.eq_on, |ui| {
            divider(ui);
            setting_row_wide(ui, "Preset", None, 430.0, |ui| {
                let btn = dropdown_button(ui, eq::preset_name(&app.eq_gains).unwrap_or("Custom"), 180.0, "Equalizer preset");
                let mut pick = None;
                egui::Popup::menu(&btn).show(|ui| {
                    ui.set_width(200.0);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    ui.add_space(4.0);
                    for (name, gains) in &eq::PRESETS {
                        if option_row(ui, name, app.eq_gains == *gains).clicked() {
                            pick = Some(*gains);
                            ui.close();
                        }
                    }
                });
                if let Some(g) = pick {
                    app.eq_gains = g;
                    app.set_eq();
                    app.save_current_device_eq();
                }
                if app.eq_gains != [0.0; 10] && pill(ui, "Reset to Flat", None, false).clicked() {
                    app.eq_gains = [0.0; 10];
                    app.set_eq();
                    app.save_current_device_eq();
                }
                if pill(ui, "Import AutoEq", None, false).on_hover_text("Import an AutoEq Parametric EQ .txt profile").clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .set_title("Import AutoEq Parametric EQ (.txt)")
                        .add_filter("AutoEq profile", &["txt"])
                        .pick_file()
                {
                    match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|s| eq::parse_autoeq_txt(&s)) {
                        Ok(profile) => {
                            app.eq_gains = profile.to_graphic_gains();
                            app.eq_on = true;
                            app.set_eq();
                            app.save_current_device_eq();
                            let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("profile");
                            app.toast(format!("Imported AutoEq profile: {name}"));
                        }
                        Err(e) => {
                            app.toast(format!("AutoEq import failed: {e}"));
                        }
                    }
                }
            });
            if filter_show(ui, "Equalizer bands bass mids treble frequency slider") {
                divider(ui);
                if eq_bands(ui, &mut app.eq_gains) {
                    app.set_eq();
                    app.save_current_device_eq();
                }
            }
            divider(ui);
            setting_row(ui, "Auto-EQ per output device", Some("Remember and automatically restore your EQ curve when switching between headphones, DACs, and speakers."), |ui| {
                if toggle(ui, &mut app.auto_device_eq, "Auto-EQ per output device").changed() && app.auto_device_eq {
                    app.save_current_device_eq();
                }
            });
            divider(ui);
            let cur_id = app.playing_id().map(str::to_owned);
            let has_saved = cur_id.as_deref().is_some_and(|id| app.song_sound.contains_key(id));
            let song_desc = match app.playing_track().map(|t| t.title.as_str()) {
                Some(title) if has_saved => format!("Custom speed & EQ saved for “{title}” ({} saved total).", app.song_sound.len()),
                Some(title) => format!("Remember the current speed & EQ settings for “{title}” (Aeri #1247)."),
                None => "Play a song to remember custom speed & EQ settings for it (Aeri #1247).".to_owned(),
            };
            setting_row_wide(ui, "Per-song speed & EQ", Some(&song_desc), 240.0, |ui| {
                ui.add_enabled_ui(cur_id.is_some(), |ui| {
                    if has_saved && pill(ui, "Forget", None, false).clicked() {
                        app.forget_current_song_sound();
                    }
                    if pill(ui, if has_saved { "Update" } else { "Remember" }, None, !has_saved).clicked() {
                        app.save_current_song_sound();
                    }
                });
            });
            divider(ui);
            setting_row(ui, "Prevent clipping", Some("Turn everything down by as much as the bands boost, so loud songs are less likely to crackle."), |ui| {
                if toggle(ui, &mut app.eq_no_clip, "Prevent clipping").changed() {
                    app.set_eq();
                }
            });
        });
    });
}

/// The equalizer's bands as vertical sliders, over the curve they make together.
/// Drag or click to set one, or double-click for 0 dB. True if one changed.
fn eq_bands(ui: &mut Ui, gains: &mut crate::audio::eq::Gains) -> bool {
    use crate::audio::eq::{BANDS, MAX_DB, response};
    const LABELS: [&str; 10] = ["31", "62", "125", "250", "500", "1k", "2k", "4k", "8k", "16k"];
    const NAMES: [&str; 10] = ["31 Hz", "62 Hz", "125 Hz", "250 Hz", "500 Hz", "1 kHz", "2 kHz", "4 kHz", "8 kHz", "16 kHz"];
    const GUTTER: f32 = 34.0;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 210.0), Sense::hover());
    let fade = if ui.is_enabled() { 1.0 } else { 0.45 };
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    let p = ui.painter();
    let top = rect.top() + 26.0;
    let bottom = rect.bottom() - 30.0;
    let mid = (top + bottom) / 2.0;
    let y_of = |db: f32| mid - db / MAX_DB * (bottom - top) / 2.0;
    let col_w = (rect.width() - GUTTER) / BANDS.len() as f32;
    let x_of = |i: f32| rect.left() + GUTTER + col_w * (i + 0.5);
    for (db, text) in [(MAX_DB, "+12"), (0.0, "0"), (-MAX_DB, "\u{2212}12")] {
        p.text(pos2(rect.left(), y_of(db)), Align2::LEFT_CENTER, text, theme::regular(11.5), theme::with_alpha(theme::text_dim(), fade));
    }
    p.line_segment([pos2(x_of(-0.5), mid), pos2(x_of(9.5), mid)], egui::Stroke::new(1.0, theme::glass(0.10 * fade)));
    // Bands are an octave apart, so evenly spaced columns sit on a log frequency axis.
    // The curve can go a little past ±12 between bands; it runs off the top rather than
    // flattening there and hiding it. It's drawn from the first band to the last: past
    // them it only shows the filters' tails, which the sliders don't set.
    let db_at = response(gains);
    let curve: Vec<egui::Pos2> = (0..=180)
        .map(|k| {
            let i = 9.0 * k as f32 / 180.0;
            pos2(x_of(i), y_of(db_at(BANDS[0] * 2f32.powf(i))))
        })
        .collect();
    ui.painter_at(rect).add(egui::Shape::line(curve, egui::Stroke::new(2.0, theme::with_alpha(accent, 0.55 * fade))));
    let mut changed = false;
    for (i, g) in gains.iter_mut().enumerate() {
        let x = x_of(i as f32);
        // Just the track and a knob's reach past its ends, so clicking a label doesn't
        // send the band to the bottom.
        let col = Rect::from_min_max(pos2(x - col_w / 2.0, top - 8.0), pos2(x + col_w / 2.0, bottom + 8.0));
        let mut resp = ui.interact(col, ui.scope_id().with(("eq-band", i)), Sense::click_and_drag());
        let name = NAMES[i];
        let old = *g;
        if resp.double_clicked() {
            *g = 0.0;
        } else if let Some(pos) = resp.interact_pointer_pos()
            && (resp.dragged() || resp.clicked())
        {
            *g = (((mid - pos.y) / ((bottom - top) / 2.0) * MAX_DB * 2.0).round() / 2.0).clamp(-MAX_DB, MAX_DB);
        }
        if *g != old {
            changed = true;
            resp.mark_changed();
        }
        let value = *g;
        resp.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), value as f64, name));
        let resp = resp.on_hover_cursor(egui::CursorIcon::ResizeVertical);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || resp.dragged() || resp.has_focus(), 0.12);
        let track = Rect::from_center_size(pos2(x, mid), vec2(4.0, bottom - top));
        p.rect_filled(track, 2.0, theme::glass(0.15 * fade));
        let knob = pos2(x, y_of(value));
        p.rect_filled(Rect::from_two_pos(pos2(x - 2.0, mid), pos2(x + 2.0, knob.y)), 2.0, theme::with_alpha(accent, fade));
        p.circle_filled(knob + vec2(0.0, 1.0), 7.0 + h, theme::shade(0.25 * fade));
        p.circle_filled(knob, 7.0 + h, theme::with_alpha(Color32::WHITE, fade));
        if h > 0.0 {
            let text = match value {
                0.0 => "0 dB".to_owned(),
                v if v > 0.0 => format!("+{v} dB"),
                v => format!("\u{2212}{} dB", -v),
            };
            p.text(pos2(x, rect.top() + 9.0), Align2::CENTER_CENTER, text, theme::semibold(12.0), theme::with_alpha(theme::text(), h * fade));
        }
        p.text(pos2(x, rect.bottom() - 12.0), Align2::CENTER_CENTER, LABELS[i], theme::regular(12.0), theme::with_alpha(theme::text_dim(), fade));
    }
    changed
}

/// The addon list: one line per addon with its on/off switch and its Test, and
/// "+ Add a source" below it that opens a fresh line for the next one. Test
/// health-checks the link (BitChord's source editor's Test, [`crate::hires::Client::probe`]),
/// whether or not it's saved. A switched-off addon stays in the list, but no song
/// is looked up on it.
fn bitchord_addons_editor(app: &mut App, ui: &mut Ui) {
    let mut edited = false;
    let mut remove = None;
    // ↑/↓ through the list: the song asks the addons in this order, so an addon moved
    // up is asked first (the same priority the sources list above orders by).
    let mut swap = None;
    if !app.hires_sources.is_empty() && filter_show(ui, "Bitchord addon test all") {
        ui.horizontal(|ui| {
            let any_running = app.hires_sources.iter().any(|s| {
                let key = s.trim();
                !key.is_empty() && app.hires_tests.get(key).is_some_and(|slot| matches!(*slot.lock().unwrap_or_else(|e| e.into_inner()), Some(None)))
            });
            if any_running {
                ui.spinner();
                ui.label(RichText::new("Testing all addons…").font(theme::regular(12.0)).color(theme::text_faint()));
            } else if pill(ui, "Test all", None, false).clicked() {
                for raw in &app.hires_sources {
                    let link = raw.trim().to_owned();
                    if link.is_empty() {
                        continue;
                    }
                    let slot = app.hires_tests.entry(link.clone()).or_default().clone();
                    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(None);
                    let http = app.backend.http();
                    app.backend.spawn(async move {
                        let health = crate::hires::probe_link(&link, &http).await;
                        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Some((health.good(), health.message().to_owned())));
                    });
                }
            }
        });
        ui.add_space(6.0);
    }
    for i in 0..app.hires_sources.len() {
        let link = app.hires_sources[i].trim().to_owned();
        // One addon: switch, field, Test and × are one unit in a search.
        if !filter_show(ui, &format!("Bitchord addon {link} test")) {
            continue;
        }
        ui.horizontal(|ui| {
            let mut on = app.hires_enabled.get(i).copied().unwrap_or(true);
            if toggle(ui, &mut on, "Addon on").changed() {
                if let Some(slot) = app.hires_enabled.get_mut(i) {
                    *slot = on;
                }
                app.backend.set_hires_source(&live_sources(app));
            }
            ui.add_space(6.0);
            let field_w = (ui.available_width() - 200.0).max(120.0);
            ui.allocate_ui_with_layout(vec2(field_w, 42.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(field_w);
                if super::text_field(ui, "", &mut app.hires_sources[i], false, "https://your-addon.example").changed() {
                    edited = true;
                }
            });
            hires_test_button(app, ui, &link);
            // Priority: up and down through the addon list.
            if widgets::icon_button(ui, icon::CHEVRON_UP, 11.0, "Move this addon up", false).clicked()
                && i > 0
            {
                swap = Some((i - 1, i));
            }
            if widgets::icon_button(ui, icon::CHEVRON_DOWN, 11.0, "Move this addon down", false).clicked()
                && i + 1 < app.hires_sources.len()
            {
                swap = Some((i, i + 1));
            }
            if widgets::icon_button(ui, icon::X, 14.0, "Remove source", false).clicked() {
                remove = Some(i);
            }
        });
        hires_test_line(app, ui, &link);
        if !link.is_empty()
            && let Some((ok, status_label)) = crate::hires::host_status(&link)
        {
            let color = if ok { theme::GREEN } else { Color32::from_rgb(235, 130, 80) };
            ui.label(RichText::new(format!("Status: {status_label}")).font(theme::regular(11.5)).color(color));
        }
        ui.add_space(6.0);
    }
    if let Some((a, b)) = swap {
        // The tests' verdicts are keyed by the links themselves, so they follow their
        // link to its new place; only the list order and the switches move.
        app.hires_sources.swap(a, b);
        if a < app.hires_enabled.len() && b < app.hires_enabled.len() {
            app.hires_enabled.swap(a, b);
        }
        edited = true;
    }
    if let Some(i) = remove {
        let gone = app.hires_sources.remove(i);
        if i < app.hires_enabled.len() {
            app.hires_enabled.remove(i);
        }
        app.hires_tests.remove(gone.trim());
        edited = true;
    }
    if edited {
        // One row per distinct link: an exact repeat of one already listed is dropped
        // (it would fire duplicate searches and streams at one server, which is how a
        // working source starts answering 502). A different link on the same host is a
        // separate source the user asked for and stays.
        let mut seen = std::collections::HashSet::new();
        let mut i = 0;
        while i < app.hires_sources.len() {
            let key = app.hires_sources[i].trim().to_owned();
            if !key.is_empty() && !seen.insert(key) {
                app.hires_sources.remove(i);
                if i < app.hires_enabled.len() {
                    app.hires_enabled.remove(i);
                }
            } else {
                i += 1;
            }
        }
        app.backend.set_hires_source(&live_sources(app));
    }
    if app.hires_adding {
        if filter_show(ui, "Bitchord addon add a source link test") {
            let resp = super::text_field(ui, "", &mut app.hires_draft, false, "https://your-addon.example");
            if app.hires_focus {
                resp.request_focus();
                app.hires_focus = false;
            }
            // Test before the link is even saved: finding out here beats finding out the
            // first time a song would have used it (the editor's Test beside Save).
            let typed = app.hires_draft.trim().to_owned();
            ui.horizontal(|ui| {
                hires_test_button(app, ui, &typed);
                if typed.is_empty() {
                    ui.label(RichText::new("Enter a link, then Test it or press Enter to add it.").font(theme::regular(12.5)).color(theme::text_faint()));
                }
            });
            hires_test_line(app, ui, &typed);
            // Enter commits without needing to click away; clicking elsewhere does too.
            let enter = resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if resp.lost_focus() || enter {
                let link = app.hires_draft.trim().to_owned();
                if !link.is_empty() && !app.hires_sources.iter().any(|s| s.trim() == link) {
                    app.hires_sources.push(link);
                    app.hires_enabled.push(true);
                    app.backend.set_hires_source(&live_sources(app));
                }
                app.hires_draft.clear();
                app.hires_adding = false;
            }
            ui.add_space(6.0);
        }
    } else if filter_show(ui, "Bitchord addon add a source") && pill(ui, "+  Add a source", None, false).clicked() {
        app.hires_adding = true;
        app.hires_focus = true;
        app.hires_draft.clear();
    }
}

/// The Test pill for one source link (saved or still being typed): empty links can't be
/// probed, a running probe spins, and a re-Test asks again.
fn hires_test_button(app: &mut App, ui: &mut Ui, link: &str) {
    let empty = link.is_empty();
    if empty {
        ui.add_space(ui.available_width().min(76.0));
        return;
    }
    let slot = app.hires_tests.entry(link.to_owned()).or_default().clone();
    let state = slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if matches!(state, Some(None)) {
        ui.add_sized(vec2(52.0, 26.0), egui::Spinner::new());
        return;
    }
    if pill(ui, "Test", None, false).clicked() {
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(None);
        let (slot, http, link) = (slot, app.backend.http(), link.to_owned());
        app.backend.spawn(async move {
            let health = crate::hires::probe_link(&link, &http).await;
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Some((health.good(), health.message().to_owned())));
        });
    }
}

/// The verdict line under one source's row, colored like the sources list's status line:
/// green when the probe reached a working addon, red when the addon (or the link) is
/// wrong, dimmed gray while it asks.
fn hires_test_line(app: &App, ui: &mut Ui, link: &str) {
    let Some(state) = app.hires_tests.get(link).and_then(|s| s.lock().unwrap_or_else(|e| e.into_inner()).clone()) else { return };
    let Some((good, msg)) = state else { return };
    let color = if good { theme::GREEN } else { theme::RED };
    let label = if good { msg.to_string() } else { format!("Didn't work: {msg}") };
    ui.label(RichText::new(label).font(theme::regular(12.5)).color(color));
}

/// The non-empty, switched-on links as one newline-separated list, the way the backend
/// reads them. A row's link edits are saved whether its switch is on or not; only the
/// on ones reach the backend.
fn live_sources(app: &App) -> String {
    app.hires_sources.iter().enumerate().filter(|(i, s)| {
        let on = app.hires_enabled.get(*i).copied().unwrap_or(true);
        on && !s.trim().is_empty()
    }).map(|(_, s)| s.trim()).collect::<Vec<_>>().join("\n")
}

/// Settings › Music sources: the providers ported from Mochy-Music. When one has the
/// song, its copy plays instead of YouTube's, and its quality shows in the player.
/// The page reads one way: how a song plays, then the sources in the order they're
/// asked — each with its own settings under its row, like every other — then the
/// servers themselves.
fn settings_sources(app: &mut App, ui: &mut Ui) {
    settings_section(ui, "How songs play", None, Some("Every source on this page plays by these, whichever one a song comes from."), |ui| {
        setting_row(ui, "Prefer Dolby Atmos", Some("Ask the addons for a Dolby Atmos copy when they offer one. Falls back to the best stereo copy when the stream's codec can't be decoded."), |ui| {
            if toggle(ui, &mut app.prefer_atmos, "Prefer Dolby Atmos").changed() {
                app.backend.set_prefer_atmos(app.prefer_atmos);
            }
        });
        divider(ui);
        setting_row(ui, "Play YouTube first, upgrade after", Some("Start every song from YouTube at once and swap in the hi-res copy in place when an addon answers, instead of waiting for the addons before the song starts."), |ui| {
            if toggle(ui, &mut app.disable_direct_stream, "Play YouTube first, upgrade after").changed() {
                app.backend.set_disable_direct_stream(app.disable_direct_stream);
            }
        });
        divider(ui);
        setting_row(ui, "Stats for nerds", Some("Show the codec, sample rate and bitrate of what's playing at the foot of the cover in Now playing, whatever the source."), |ui| {
            toggle(ui, &mut app.show_nerd_stats, "Stats for nerds");
        });
    });
    settings_section(ui, "Source priority", None, Some("The first source in this list that has the song plays its own copy; when none does, YouTube Music plays as usual. The arrows beside a source's switch move it up and down."), |ui| {
        for i in 0..app.source_order.len() {
            let kind = app.source_order[i];
            if i > 0 {
                divider(ui);
            }
            setting_row_wide(ui, kind.label(), Some(source_blurb(kind)), 250.0, |ui| {
                let health_pid = match kind {
                    crate::backend::MusicSource::Monochrome => Some(crate::providers::ProviderId::Monochrome),
                    crate::backend::MusicSource::JioSaavn => Some(crate::providers::ProviderId::JioSaavn),
                    _ => None,
                };
                if let Some(pid) = health_pid {
                    match crate::providers::health(pid) {
                        crate::providers::HealthState::Healthy(ms) => {
                            ui.label(egui::RichText::new(format!("Healthy ({ms} ms)")).font(theme::regular(12.0)).color(Color32::from_rgb(80, 200, 120)));
                            ui.add_space(8.0);
                        }
                        crate::providers::HealthState::Degraded(_) => {
                            ui.label(egui::RichText::new("Degraded").font(theme::regular(12.0)).color(Color32::from_rgb(235, 130, 80)));
                            ui.add_space(8.0);
                        }
                        crate::providers::HealthState::Idle => {}
                    }
                }
                let mut on = match kind {
                    crate::backend::MusicSource::Addons => app.addons_on,
                    crate::backend::MusicSource::MonoServers => app.mono_servers_on,
                    crate::backend::MusicSource::Monochrome => app.monochrome,
                    crate::backend::MusicSource::JioSaavn => app.jiosaavn,
                    crate::backend::MusicSource::Youtube => app.youtube_on,
                };
                if toggle(ui, &mut on, kind.label()).changed() {
                    match kind {
                        crate::backend::MusicSource::Addons => app.addons_on = on,
                        crate::backend::MusicSource::MonoServers => app.mono_servers_on = on,
                        crate::backend::MusicSource::Monochrome => app.monochrome = on,
                        crate::backend::MusicSource::JioSaavn => app.jiosaavn = on,
                        crate::backend::MusicSource::Youtube => app.youtube_on = on,
                    }
                    app.apply_sources();
                }
                ui.add_space(8.0);
                // The arrows live beside the switch: up and down through the order.
                if widgets::icon_button(ui, icon::CHEVRON_UP, 11.0, "Move this source up", false).clicked()
                    && i > 0
                {
                    app.source_order.swap(i - 1, i);
                    app.apply_sources();
                }
                if widgets::icon_button(ui, icon::CHEVRON_DOWN, 11.0, "Move this source down", false).clicked()
                    && i + 1 < app.source_order.len()
                {
                    app.source_order.swap(i, i + 1);
                    app.apply_sources();
                }
            });
            // The built-in streamer's check, under its own row: its own unit in a search.
            if kind == crate::backend::MusicSource::Monochrome && filter_show(ui, "Monochrome test connection") {
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let slot = app.monochrome_test.clone();
                    let state = slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    if matches!(state, Some(None)) {
                        ui.add_space(ui.available_width().min(76.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spinner();
                        });
                    } else if pill(ui, "Test", None, false).clicked() {
                        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(None);
                        let (slot, http) = (slot, app.backend.http());
                        app.backend.spawn(async move {
                            let (good, msg) = crate::providers::probe_monochrome(&http, crate::providers::MONO_STREAMER).await;
                            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Some((good, msg)));
                        });
                    }
                });
                test_line(ui, &app.monochrome_test.lock().unwrap_or_else(|e| e.into_inner()).clone());
                ui.add_space(10.0);
            }
            // JioSaavn's own settings, under its row the same way: its stream quality and
            // its check, one unit in a search. Which quality plays is the row's say above.
            if kind == crate::backend::MusicSource::JioSaavn && filter_show(ui, "JioSaavn stream quality test connection") {
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let btn = dropdown_button(ui, app.jiosaavn_quality.label(), 200.0, "JioSaavn stream");
                    egui::Popup::menu(&btn).show(|ui| {
                        ui.set_width(200.0);
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        ui.add_space(4.0);
                        for quality in crate::providers::SaavnQuality::ALL {
                            if option_row(ui, quality.label(), app.jiosaavn_quality == quality).clicked() {
                                app.jiosaavn_quality = quality;
                                app.backend.set_saavn_quality(quality);
                                ui.close();
                            }
                        }
                        ui.add_space(4.0);
                    });
                    let slot = app.saavn_test.clone();
                    let state = slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    if matches!(state, Some(None)) {
                        ui.spinner();
                    } else if pill(ui, "Test", None, false).clicked() {
                        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(None);
                        let (slot, http) = (slot, app.backend.http());
                        app.backend.spawn(async move {
                            let (good, msg) = crate::providers::probe_saavn(&http).await;
                            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Some((good, msg)));
                        });
                    }
                });
                test_line(ui, &app.saavn_test.lock().unwrap_or_else(|e| e.into_inner()).clone());
                ui.add_space(10.0);
            }
        }
    });
    settings_provider_add(app, ui);
    settings_sources_lists(app, ui);
}

/// One source's row: what it is and what turning it off means.
fn source_blurb(kind: crate::backend::MusicSource) -> &'static str {
    match kind {
        crate::backend::MusicSource::Addons => "The Bitchord addon servers below: links that serve hi-res copies of songs, the same ones the BitChord Android app takes.",
        crate::backend::MusicSource::MonoServers => "Monochrome-format servers you've added below. A link's kind is found when its first search runs.",
        crate::backend::MusicSource::Monochrome => "Monochrome's own track streamer: lossless FLAC, no account needed, no setup.",
        crate::backend::MusicSource::JioSaavn => "JioSaavn's catalog in AAC up to 320 kbps, no account needed. Strongest on Indian music; it misses many big international labels.",
        crate::backend::MusicSource::Youtube => "YouTube Music itself, where every song ends up when the sources above it have no copy. Switching it off leaves only the sources above.",
    }
}

/// Adding a custom provider, one button for both formats: whatever is pasted is asked in
/// the Bitchord addon protocol and in the Monochrome protocol at the same time, and the
/// link is added wherever it answered — both, if both speak it — with each format's
/// verdict (its Test, which asks for real search results) on its own line. Which of them
/// wins for a song is the priority list's say.
fn settings_provider_add(app: &mut App, ui: &mut Ui) {
    settings_section(ui, "Add a custom provider", None, None, |ui| {
        let desc = "Paste an addon server's link and BitChord tries it as a Bitchord addon and as a Monochrome server at the same time, adding it to the formats that answer. Each verdict tells you whether search really works there.";
        let adding_text = format!("One link, both formats {desc}");
        setting_row(ui, "One link, both formats", Some(desc), |ui| {
            if !app.provider_adding && pill(ui, "+  Add a custom provider", None, false).clicked() {
                app.provider_adding = true;
                app.provider_focus = true;
                app.provider_draft.clear();
            }
        });
        // The field and its Add are that row's unit: they show exactly when it does.
        if app.provider_adding && filter_hit(&adding_text) {
            ui.add_space(6.0);
            let resp = super::text_field(ui, "", &mut app.provider_draft, false, "https://your-provider.example");
            if app.provider_focus {
                resp.request_focus();
                app.provider_focus = false;
            }
            let typed = app.provider_draft.trim().to_owned();
            let slot = app.provider_tests.entry(typed.clone()).or_default().clone();
            let state = slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
            ui.horizontal(|ui| {
                let running = matches!(state, Some(None));
                if !typed.is_empty() && !running && pill(ui, "Add", None, true).clicked() {
                    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(None);
                    let (slot, http, link) = (slot.clone(), app.backend.http(), typed.clone());
                    app.backend.spawn(async move {
                        let (bitchord, mono) = tokio::join!(crate::hires::probe_link(&link, &http), crate::providers::probe_monochrome(&http, &link));
                        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Some(ProviderVerdicts { bitchord: Some((bitchord.good(), bitchord.message().to_owned())), mono: Some(mono) }));
                    });
                }
                if typed.is_empty() {
                    ui.label(RichText::new("Paste a link, then Add. Enter works too.").font(theme::regular(12.5)).color(theme::text_faint()));
                } else if running {
                    ui.label(RichText::new("Asking both formats…").font(theme::regular(12.5)).color(theme::text_faint()));
                }
            });
            // Enter in the field adds, the same as the button.
            if resp.lost_focus() {
                let link = app.provider_draft.trim().to_owned();
                if !link.is_empty() && !matches!(slot.lock().unwrap_or_else(|e| e.into_inner()).as_ref(), Some(None)) {
                    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(None);
                    let (slot, http, link) = (slot, app.backend.http(), link);
                    app.backend.spawn(async move {
                        let (bitchord, mono) = tokio::join!(crate::hires::probe_link(&link, &http), crate::providers::probe_monochrome(&http, &link));
                        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Some(ProviderVerdicts { bitchord: Some((bitchord.good(), bitchord.message().to_owned())), mono: Some(mono) }));
                    });
                }
            }
            provider_verdicts(app, ui, &typed, &state);
            ui.add_space(6.0);
        }
        if !app.provider_adding && let Some(v) = &app.provider_last
            && filter_hit("Add a custom provider verdict")
            && FILTER.with_borrow(|f| f.in_section > 0)
        {
            ui.add_space(6.0);
            if let Some((good, msg)) = &v.bitchord {
                ui.label(RichText::new(verdict_line("Bitchord addon", *good, msg)).font(theme::regular(12.5)).color(if *good { theme::GREEN } else { theme::RED }));
            }
            if let Some((good, msg)) = &v.mono {
                ui.label(RichText::new(verdict_line("Monochrome", *good, msg)).font(theme::regular(12.5)).color(if *good { theme::GREEN } else { theme::RED }));
            }
        }
    });
}

/// A format's verdict, or how the ask went.
fn verdict_line(format: &str, good: bool, msg: &str) -> String {
    if good {
        format!("{format}: {msg}")
    } else {
        format!("{format}: didn't work ({msg})")
    }
}

/// The verdicts of the add-probe while the row is open — and the moment they're in, the
/// link joins every format that answered, the row closes and the verdicts stay below.
fn provider_verdicts(app: &mut App, ui: &mut Ui, typed: &str, state: &Option<Option<ProviderVerdicts>>) {
    let Some(Some(v)) = state else { return };
    let link = typed.to_owned();
    let mut added = false;
    if let Some((good, _)) = &v.bitchord
        && *good
        && !app.hires_sources.iter().any(|s| s.trim() == link)
    {
        app.hires_sources.push(link.clone());
        app.hires_enabled.push(true);
        added = true;
    }
    if let Some((good, _)) = &v.mono
        && *good
        && !app.mono_servers.iter().any(|s| s.trim() == link)
    {
        app.mono_servers.push(link.clone());
        added = true;
    }
    if added {
        app.backend.set_hires_source(&live_sources(app));
        app.backend.set_monochrome_servers(&live_mono_servers(app));
        app.apply_sources();
    }
    app.provider_last = Some(v.clone());
    app.provider_adding = false;
    app.provider_draft.clear();
    if let Some((good, msg)) = &v.bitchord {
        ui.label(RichText::new(verdict_line("Bitchord addon", *good, msg)).font(theme::regular(12.5)).color(if *good { theme::GREEN } else { theme::RED }));
    }
    if let Some((good, msg)) = &v.mono {
        ui.label(RichText::new(verdict_line("Monochrome", *good, msg)).font(theme::regular(12.5)).color(if *good { theme::GREEN } else { theme::RED }));
    }
}

/// The providers already added: the Bitchord addons, then the Monochrome servers, each
/// row with its Test and its switch; removing is the ×. New ones come from the one
/// button above, which asks both formats at once.
fn settings_sources_lists(app: &mut App, ui: &mut Ui) {
    let addon_total = app.hires_sources.iter().filter(|s| !s.trim().is_empty()).count();
    let addon_on = app.hires_sources.iter().enumerate().filter(|(i, s)| !s.trim().is_empty() && app.hires_enabled.get(*i).copied().unwrap_or(true)).count();
    let addon_summary = if addon_total == 0 {
        "None".to_owned()
    } else if addon_on == addon_total {
        format!("{addon_total} active")
    } else {
        format!("{addon_on} / {addon_total} active")
    };
    collapsible_section(ui, "Bitchord addons", &addon_summary, addon_total > 0, |ui| {
        ui.label(RichText::new("Addon servers that serve hi-res copies of songs. A switched-off addon keeps its place in the list, but no song is looked up on it.").font(theme::regular(12.5)).color(theme::text_dim()));
        ui.add_space(8.0);
        bitchord_addons_editor(app, ui);
    });
    let mono_total = app.mono_servers.iter().filter(|s| !s.trim().is_empty()).count();
    let mono_summary = if mono_total == 0 {
        "None".to_owned()
    } else {
        format!("{mono_total} configured")
    };
    collapsible_section(ui, "Monochrome servers", &mono_summary, mono_total > 0, |ui| {
        ui.label(RichText::new("Monochrome-format servers you've added, tried before Monochrome's own streamer — they were added for a reason. A site's link is read for the server it plays from. New servers come from \"Add a custom provider\" above, which asks both formats at once.").font(theme::regular(12.5)).color(theme::text_dim()));
        ui.add_space(8.0);
        mono_servers_editor(app, ui);
    });
}

/// The Monochrome server list: one line per server with its Test. The built-in track
/// streamer has its own row in the priority list and isn't listed here. Test asks the
/// link whether a server answers there — or, for a Monochrome site's link, reads the
/// site for the server it plays from ([`crate::providers::probe_monochrome`]). New
/// servers come from "Add a custom provider" above, which asks both formats at once.
fn mono_servers_editor(app: &mut App, ui: &mut Ui) {
    let mut edited = false;
    let mut remove = None;
    for i in 0..app.mono_servers.len() {
        let link = app.mono_servers[i].trim().to_owned();
        // One server: field, Test and × are one unit in a search.
        if !filter_show(ui, &format!("Monochrome server {link} test")) {
            continue;
        }
        ui.horizontal(|ui| {
            let field_w = (ui.available_width() - 124.0).max(120.0);
            ui.allocate_ui_with_layout(vec2(field_w, 42.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(field_w);
                if super::text_field(ui, "", &mut app.mono_servers[i], false, "https://monochrome.example").changed() {
                    edited = true;
                }
            });
            mono_test_button(app, ui, &link);
            if widgets::icon_button(ui, icon::X, 14.0, "Remove server", false).clicked() {
                remove = Some(i);
            }
        });
        let state = app.mono_tests.get(&link).and_then(|s| s.lock().unwrap_or_else(|e| e.into_inner()).clone());
        test_line(ui, &state);
        ui.add_space(6.0);
    }
    if let Some(i) = remove {
        let gone = app.mono_servers.remove(i);
        app.mono_tests.remove(gone.trim());
        edited = true;
    }
    if edited {
        app.backend.set_monochrome_servers(&live_mono_servers(app));
    }
}

/// The Test pill for one Monochrome server link (saved or still being typed).
fn mono_test_button(app: &mut App, ui: &mut Ui, link: &str) {
    if link.is_empty() {
        ui.add_space(ui.available_width().min(76.0));
        return;
    }
    let slot = app.mono_tests.entry(link.to_owned()).or_default().clone();
    let state = slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if matches!(state, Some(None)) {
        ui.add_sized(vec2(52.0, 26.0), egui::Spinner::new());
        return;
    }
    if pill(ui, "Test", None, false).clicked() {
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(None);
        let (slot, http, link) = (slot, app.backend.http(), link.to_owned());
        app.backend.spawn(async move {
            let (good, msg) = crate::providers::probe_monochrome(&http, &link).await;
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Some((good, msg)));
        });
    }
}

/// The verdict line under a Test: green when the probe reached a working server, red
/// when the link (or the server) is wrong, nothing while it asks.
fn test_line(ui: &mut Ui, state: &Option<Option<(bool, String)>>) {
    let Some(Some((good, msg))) = state else { return };
    let color = if *good { theme::GREEN } else { theme::RED };
    let label = if *good { msg.to_string() } else { format!("Didn't work: {msg}") };
    ui.label(RichText::new(label).font(theme::regular(12.5)).color(color));
}

/// The Monochrome servers as one newline-separated list, the way the backend reads them.
fn live_mono_servers(app: &App) -> String {
    app.mono_servers.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n")
}

/// Settings › General › Updates: the channel to take them from, and a check on demand.
/// A nightly build of the newest changes is published every night there are some; it can
/// Settings › Updates: check for new releases and pick between stable and nightly.
/// Settings › About: version, release notes, and repository links.
fn settings_about(app: &mut App, ui: &mut Ui) {
    let ver = crate::update::current_version();
    let ver_desc = format!("BitChord PC v{ver} (Native Rust client)");
    let mut open_notes = false;
    settings_section(ui, "About", None, None, |ui| {
        setting_row_wide(ui, "Version", Some(&ver_desc), 280.0, |ui| {
            if pill(ui, "What's new", Some(icon::SPARKLES), false).clicked() {
                open_notes = true;
            }
            ui.add_space(6.0);
            let ver_link = ui.add(
                egui::Label::new(
                    RichText::new(format!("v{ver}"))
                        .font(theme::semibold(13.0))
                        .color(app.accent)
                        .underline(),
                )
                .sense(Sense::click()),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Open release notes on GitHub");
            if ver_link.clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(crate::update::RELEASES));
            }
        });
        divider(ui);
        setting_row(ui, "Diagnostics", Some("Copy privacy-scrubbed system and audio status (OS, arch, version, renderer, audio device, Bezel edge-glow state, Cross Control LAN status, Discord artwork mode/phase, active Hi-Res addons, library counts). No account names, cookies, or home paths."), |ui| {
            if pill(ui, "Copy diagnostics", None, false).clicked() {
                let diag = settings_diagnostics::format_diagnostics(app);
                ui.ctx().copy_text(diag);
                app.toast("Diagnostics copied to clipboard");
            }
        });
        divider(ui);
        setting_row(ui, "Open-source project", Some("Licensed under GPL-3.0-only. Built with egui, rodio, Symphonia, and cpal + rtrb."), |ui| {
            if pill(ui, "GitHub", None, false).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(crate::discord::PROJECT_URL));
            }
        });
        divider(ui);
        setting_row(ui, "Support development", Some("Help keep BitChord PC maintained and ad-free."), |ui| {
            if pill(ui, "Ko-fi", None, false).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab("https://ko-fi.com/fw_aadi"));
            }
        });
    });
    if open_notes {
        app.notes_dialog = Some(super::notes::NotesDialog { version: ver, ready: false });
    }
}

fn settings_updates(app: &mut App, ui: &mut Ui) {
    use crate::update::State;
    let mut channel = None;
    settings_section(ui, "Updates", None, None, |ui| {
        setting_row(ui, "Automatic updates", Some("Periodically checks for updates in the background, downloads them silently, and installs when BitChord closes."), |ui| {
            toggle(ui, &mut app.auto_update, "Automatic updates");
        });
        divider(ui);
        let desc = "Stable: finished releases, ready for everyday listening.\nNightly: experimental. It can break at any time.";
        setting_row(ui, "Update channel", Some(desc), |ui| {
            let btn = dropdown_button(ui, if app.update_nightly { "Nightly" } else { "Stable" }, 140.0, "Update channel");
            egui::Popup::menu(&btn).show(|ui| {
                ui.set_width(140.0);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.add_space(4.0);
                for (label, nightly) in [("Stable", false), ("Nightly", true)] {
                    if option_row(ui, label, nightly == app.update_nightly).clicked() {
                        channel = Some(nightly);
                        ui.close();
                    }
                }
                ui.add_space(4.0);
            });
        });
        divider(ui);
        let status = match app.updater.as_ref().map(|u| u.state()) {
            Some(State::Checking) => "Checking for updates…".to_owned(),
            Some(State::Downloading { percent, .. }) => format!("Downloading… {percent}%"),
            Some(State::Ready { version, .. }) => format!("{version} is downloaded. It installs when you close the app"),
            Some(State::Available { version, .. }) => format!("{version} is out"),
            Some(State::Failed(e)) => format!("The check failed: {e}"),
            _ => format!("You're on {}. Checks run at launch and every six hours.", crate::update::current_version()),
        };
        let mut check = false;
        let mut view_notes = false;
        let update_ready = matches!(app.updater.as_ref().map(|u| u.state()), Some(State::Ready { .. }));
        let ctl_w = if update_ready { 430.0 } else { 290.0 };
        setting_row_wide(ui, "Check now", Some(&status), ctl_w, |ui| {
            ui.add_enabled_ui(super::updatable(), |ui| {
                check = pill(ui, "Check for updates", None, false).clicked();
            });
            if update_ready
                && pill(ui, "Restart to update", None, true).clicked() {
                    app.restart_to_update(ui.ctx());
                }
            if pill(ui, "What's new", Some(icon::SPARKLES), false).clicked() {
                view_notes = true;
            }
        });
        if view_notes {
            app.notes_dialog = Some(super::notes::NotesDialog {
                version: crate::update::current_version(),
                ready: false,
            });
        }
        if check
            && let Some(u) = &app.updater {
                u.set_nightly(app.update_nightly);
                u.check();
            }
    });
    if let Some(nightly) = channel {
        app.set_update_nightly(nightly);
    }
}

/// Settings › Downloads.
fn settings_downloads(app: &mut App, ui: &mut Ui) {
    settings_section(ui, "Downloads", None, Some("Download songs from their menu, or whole albums and playlists from their page. They're saved at the best quality your account gets, tagged with their cover art, and play from the file, even offline."), |ui| {
        let folder = crate::downloads::folder().display().to_string();
        setting_row(ui, "Download folder", Some(&folder), |ui| {
            if pill(ui, "Change", None, false).clicked() {
                crate::downloads::pick_folder(ui.ctx());
            }
            ui.add_space(6.0);
            if pill(ui, "Open", Some(icon::FOLDER_OPEN), false).clicked() {
                crate::downloads::open_folder();
            }
        });
        divider(ui);
        setting_row(ui, "Download quality", Some("Preselect the quality for new downloads. Lossless / Hi-Res tries your configured Music sources first and falls back to best YouTube audio."), |ui| {
            use crate::downloads::Quality;
            let current = crate::downloads::quality();
            let btn = dropdown_button(ui, current.label(), 180.0, "Download quality");
            egui::Popup::menu(&btn).show(|ui| {
                ui.set_width(180.0);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.add_space(4.0);
                for q in Quality::ALL {
                    if option_row(ui, q.label(), q == current).clicked() {
                        crate::downloads::set_quality(q);
                        ui.close();
                    }
                }
                ui.add_space(4.0);
            });
        });
        divider(ui);
        setting_row(ui, "Keep Liked Songs downloaded", Some("Automatically download newly liked tracks to offline storage."), |ui| {
            if toggle(ui, &mut app.auto_download_liked, "Keep Liked Songs downloaded").changed() && app.auto_download_liked {
                if let Some(opened) = app.opened(crate::ui::lists::LIKED_MUSIC) {
                    let missing: Vec<_> = opened.c.tracks.iter().filter(|t| !crate::local::is_local(&t.id) && crate::downloads::path(&t.id).is_none()).cloned().collect();
                    if !missing.is_empty() {
                        let count = missing.len();
                        app.actions.push(Action::DownloadMany(
                            Some(crate::model::Target::Playlist(crate::ui::lists::LIKED_MUSIC.into())),
                            "Liked Songs".into(),
                            Some(missing),
                        ));
                        app.toast(format!("Enqueued {count} liked songs for download"));
                    } else {
                        app.toast("All liked songs are already downloaded");
                    }
                } else {
                    app.toast("Syncing liked songs to downloads...");
                    app.request_liked(true);
                }
            }
        });
        divider(ui);
        setting_row(ui, "Keep playlists updated", Some("Automatically detect and download newly added songs when viewing downloaded playlists."), |ui| {
            toggle(ui, &mut app.auto_update_playlists, "Keep playlists updated");
        });
    });

    let local_summary = if app.local_music_dir.is_some() {
        "Configured"
    } else {
        "Not set"
    };
    collapsible_section(ui, "Local music library", local_summary, app.local_music_dir.is_some(), |ui| {
        let local_desc = app.local_music_dir.as_ref().map_or_else(
            || "No directory set. Choose a local folder to automatically scan recursively on startup.".to_owned(),
            |d| format!("{}\nDeep recursive scan on launch for .flac, .mp3, .wav, .m4a.", d.display())
        );
        setting_row_wide(ui, "Local music folder", Some(&local_desc), 220.0, |ui| {
            if pill(ui, if app.local_music_dir.is_some() { "Change" } else { "Choose" }, None, false).clicked()
                && let Some(dir) = rfd::FileDialog::new().set_title("Select Local Music Folder").pick_folder() {
                    let d = dir.clone();
                    app.local_music_dir = Some(dir);
                    let ctx = ui.ctx().clone();
                    std::thread::Builder::new().name("local-sync".into()).spawn(move || {
                        crate::local::add_folder_recursive(&d);
                        ctx.request_repaint();
                    }).ok();
                    app.toast("Scanning local music folder…");
                }
            if let Some(dir) = app.local_music_dir.clone() {
                ui.add_space(6.0);
                if pill(ui, "Sync now", Some(icon::SPARKLES), false).clicked() {
                    let ctx = ui.ctx().clone();
                    std::thread::Builder::new().name("local-sync".into()).spawn(move || {
                        crate::local::add_folder_recursive(&dir);
                        ctx.request_repaint();
                    }).ok();
                    app.toast("Rescanning local music folder…");
                }
            }
        });
        divider(ui);
        setting_row(ui, "Sync local music to Downloads", Some("Merge your local music library into the Downloads list (deduplicated by ID and title/artist) without modifying or deleting source files."), |ui| {
            toggle(ui, &mut app.sync_local_to_downloads, "Sync local music to Downloads");
        });
    });
}

/// Settings › Lyrics: the better-lyrics extension's options.
fn settings_lyrics(app: &mut App, ui: &mut Ui) {
    settings_section(ui, "Lyrics", None, None, |ui| {
        setting_row(ui, "Romanization", Some("Japanese, Korean, Chinese, Cyrillic and other scripts in Latin letters. Timed with the lyrics when the source has it."), |ui| {
            toggle(ui, &mut app.show_roman, "Romanization");
        });
        divider(ui);
        setting_row(ui, "Translation", Some("Translated by Unison, or Google when it can't. Lyrics that ship their own translation use it."), |ui| {
            toggle(ui, &mut app.show_trans, "Translation");
        });
        divider(ui);
        setting_row(ui, "Translate into", None, |ui| {
            let current = super::lyric_prefs::LANGUAGES.iter().find(|(c, _)| *c == app.lyric_prefs.target).map_or(app.lyric_prefs.target.as_str(), |(_, n)| n);
            let btn = dropdown_button(ui, current, 200.0, "Translate into");
            let just_opened = btn.clicked();
            egui::Popup::menu(&btn).show(|ui| {
                ui.set_width(200.0);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    ui.add_space(4.0);
                    for (code, name) in super::lyric_prefs::LANGUAGES {
                        let on = app.lyric_prefs.target == *code;
                        let row = option_row(ui, name, on);
                        if on && just_opened {
                            row.scroll_to_me(Some(egui::Align::Center));
                        }
                        if row.clicked() {
                            app.lyric_prefs.target = (*code).to_owned();
                            ui.close();
                        }
                    }
                    ui.add_space(4.0);
                });
            });
        });
        divider(ui);
        setting_row(ui, "Text size", Some("Make the lyrics larger or smaller. Works on top of the theme's own size."), |ui| {
            let (min, max, step) = super::lyric_prefs::TEXT_SCALE;
            let v = &mut app.lyric_prefs.text_scale;
            if ui.add_enabled(*v < max - 0.01, egui::Button::new("+").min_size(vec2(28.0, 26.0))).on_hover_text("Larger").clicked() {
                *v = ((*v + step) * 10.0).round() / 10.0;
            }
            ui.label(egui::RichText::new(format!("{:.0}%", *v * 100.0)).font(theme::semibold(13.0)));
            if ui.add_enabled(*v > min + 0.01, egui::Button::new("−").min_size(vec2(28.0, 26.0))).on_hover_text("Smaller").clicked() {
                *v = ((*v - step) * 10.0).round() / 10.0;
            }
        });
        divider(ui);
        setting_row(ui, "Lyrics at the screen's refresh rate", Some("Synced lyrics animate as fast as your screen refreshes, such as 144 fps on a 144 Hz monitor, instead of 60. Smoother on fast screens, for more CPU and graphics work."), |ui| {
            if toggle(ui, &mut app.lyrics_full_rate, "Lyrics at the screen's refresh rate").changed() {
                // A bundle (Settings › Appearance) set this too; a hand change isn't one.
                app.visual = theme::VisualPreset::Custom;
            }
        });
    });

    let mut lyrics_parts: Vec<&str> = Vec::new();
    if app.dock_lyrics_pill {
        lyrics_parts.push("Dock pill");
    }
    if app.desktop_lyrics {
        lyrics_parts.push("Desktop window");
    }
    if app.lyric_prefs.global_offset.abs() > 0.01 {
        lyrics_parts.push("Offset");
    }
    let lyrics_summary = if lyrics_parts.is_empty() {
        "Default".to_owned()
    } else {
        lyrics_parts.join(" · ")
    };
    collapsible_section(ui, "Display, timing & sources", &lyrics_summary, false, |ui| {
        setting_row(ui, "Floating lyrics pill", Some("Show the current synced lyric line as a compact frosted pill above the Floating Glass Player Dock while browsing."), |ui| {
            toggle(ui, &mut app.dock_lyrics_pill, "Floating lyrics pill");
        });
        divider(ui);
        setting_row(ui, "Desktop lyrics window", Some("Open a standalone, always-on-top translucent lyrics bar on your desktop that stays visible over other apps."), |ui| {
            toggle(ui, &mut app.desktop_lyrics, "Desktop lyrics window");
        });
        if app.desktop_lyrics {
            divider(ui);
            setting_row(ui, "Lock desktop lyrics click-through", Some("Let mouse clicks pass straight through the desktop lyrics window (useful while gaming or browsing)."), |ui| {
                toggle(ui, &mut app.desktop_lyrics_locked, "Lock desktop lyrics click-through");
            });
        }
        divider(ui);
        // Offsets: seconds taken off the lyrics clock, as the extension's dock sets them.
        for (title, desc, which) in [
            ("Timing offset", "Shift all lyrics later (+) or earlier (−).", 0),
            ("Word-synced trim", "Extra shift for syllable and word-synced lyrics.", 1),
            ("Line-synced trim", "Extra shift for line-synced lyrics.", 2),
        ] {
            setting_row(ui, title, Some(desc), |ui| {
                let v = match which {
                    0 => &mut app.lyric_prefs.global_offset,
                    1 => &mut app.lyric_prefs.word_trim,
                    _ => &mut app.lyric_prefs.line_trim,
                };
                if ui.add(egui::Button::new("+").min_size(vec2(28.0, 26.0))).on_hover_text("Later").clicked() {
                    *v = ((*v + 0.1) * 10.0).round() / 10.0;
                }
                ui.label(egui::RichText::new(format!("{:+.1} s", *v).replace("+0.0", "0.0")).font(theme::semibold(13.0)));
                if ui.add(egui::Button::new("−").min_size(vec2(28.0, 26.0))).on_hover_text("Earlier").clicked() {
                    *v = ((*v - 0.1) * 10.0).round() / 10.0;
                }
            });
            divider(ui);
        }
        // Source order: the first enabled source with lyrics for a song is shown; the
        // lyrics toolbar can pick another for that song. The row and the order rows
        // with their arrows are one unit in a search.
        let desc = "Tried in this order. Switch one off to skip it; the toolbar under the lyrics picks a different one for a single song.";
        let names = app.lyric_prefs.order.iter().map(|(p, _)| p.name()).collect::<Vec<_>>().join(" ");
        if filter_show(ui, &format!("Lyrics sources {desc} {names} order arrows")) {
            let open_id = egui::Id::unique("lyrics_sources_open");
            let query_id = egui::Id::unique("lyrics_sources_last_query");
            let query = app.settings_search.trim().to_lowercase();
            let mut open = ui.data_mut(|d| d.get_temp::<bool>(open_id).unwrap_or(false));
            let last_query = ui.data_mut(|d| d.get_temp::<String>(query_id).unwrap_or_default());
            if query != last_query {
                let matches_specific_source = !query.is_empty()
                    && app.lyric_prefs.order.iter().any(|(p, _)| {
                        let name = p.name().to_lowercase();
                        query
                            .split_whitespace()
                            .filter(|w| !matches!(*w, "lyric" | "lyrics" | "source" | "sources"))
                            .any(|w| name.contains(w))
                    });
                if matches_specific_source {
                    open = true;
                }
                ui.data_mut(|d| {
                    d.insert_temp(query_id, query.clone());
                    d.insert_temp(open_id, open);
                });
            }
            let show_list = open;
            let total = app.lyric_prefs.order.len();
            let enabled_count = app.lyric_prefs.order.iter().filter(|(_, on)| *on).count();
            let summary = format!("{enabled_count} / {total} enabled");

            setting_row_shown(ui, "Lyrics sources", Some(desc), 210.0, |ui| {
                let (rect, resp) = ui.allocate_exact_size(vec2(175.0, 36.0), Sense::click());
                let resp = widgets::named(resp, "Lyrics sources").on_hover_cursor(egui::CursorIcon::PointingHand);
                let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || show_list, 0.12);
                ui.painter().rect_filled(rect, 10.0, theme::glass(0.08 + 0.05 * h));
                widgets::text_at(ui, pos2(rect.left() + 14.0, rect.center().y - 9.0), &summary, theme::regular(14.0), theme::text(), rect.width() - 44.0);
                let glyph = if show_list { theme::icon::CHEVRON_UP } else { theme::icon::CHEVRON_DOWN };
                widgets::icon_at(ui, pos2(rect.right() - 18.0, rect.center().y), glyph, 15.0, theme::lerp_color(theme::text_dim(), theme::text(), h));
                if resp.clicked() {
                    open = !open;
                    ui.data_mut(|d| d.insert_temp(open_id, open));
                }
            });
            if show_list {
                let n = app.lyric_prefs.order.len();
                let mut swap: Option<(usize, usize)> = None;
                for (i, entry) in app.lyric_prefs.order.iter_mut().enumerate() {
                    let (p, on) = *entry;
                    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
                    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
                    let mut enabled = on;
                    if toggle(&mut row, &mut enabled, p.name()).changed() {
                        entry.1 = enabled;
                    }
                    row.add_space(10.0);
                    let kind = match p.sync() {
                        crate::lyrics::SyncKind::Syllable => "syllable",
                        crate::lyrics::SyncKind::Word => "word",
                        crate::lyrics::SyncKind::Line => "line",
                        crate::lyrics::SyncKind::Unsynced => "plain",
                    };
                    row.label(egui::RichText::new(p.name()).font(theme::semibold(13.5)).color(if on { theme::text() } else { theme::text_dim() }));
                    row.label(egui::RichText::new(kind).font(theme::regular(12.0)).color(theme::text_dim()));
                    row.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add_enabled(i + 1 < n, egui::Button::new("↓").min_size(vec2(28.0, 24.0))).on_hover_text("Lower").clicked() {
                            swap = Some((i, i + 1));
                        }
                        if ui.add_enabled(i > 0, egui::Button::new("↑").min_size(vec2(28.0, 24.0))).on_hover_text("Higher").clicked() {
                            swap = Some((i, i - 1));
                        }
                    });
                }
                if let Some((a, b)) = swap {
                    app.lyric_prefs.order.swap(a, b);
                }
                ui.add_space(6.0);
            }
        }
    });
}

/// Settings › Appearance › Artist pages: one or more signature services, tried in order.
fn settings_artists(app: &mut App, ui: &mut Ui) {
    settings_section(ui, "Artist pages", None, None, |ui| {
        let desc = "Links to one or more signature APIs (tried in order). Artists get their handwritten signature, with “Signed by …” above it, standing in for their name in the page header; without a signature, their name is set in type.";
        if filter_show(ui, &format!("Signature service {desc} link add")) {
            setting_row_shown(ui, "Signature services", Some(desc), 210.0, |_| {});
            divider(ui);
            ui.add_space(10.0);
            let mut list = crate::artist_signature::endpoints(&app.signature_api);
            let mut dirty = false;
            let mut remove_idx: Option<usize> = None;
            let mut swap_req: Option<(usize, usize)> = None;
            for (i, url) in list.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                    let label_w = (ui.available_width() - 96.0).max(80.0);
                    ui.add_sized(
                        vec2(label_w, 28.0),
                        egui::Label::new(
                            RichText::new(url)
                                .font(theme::regular(12.5))
                                .color(theme::text()),
                        )
                        .truncate(),
                    );
                    if ui.add_enabled(i > 0, egui::Button::new("↑")).on_hover_text("Move up (higher priority)").clicked() {
                        swap_req = Some((i - 1, i));
                    }
                    if ui.add_enabled(i + 1 < list.len(), egui::Button::new("↓")).on_hover_text("Move down (lower priority)").clicked() {
                        swap_req = Some((i, i + 1));
                    }
                    if ui.button("×").on_hover_text("Remove signature service").clicked() {
                        remove_idx = Some(i);
                    }
                });
                ui.add_space(4.0);
            }
            if let Some((a, b)) = swap_req {
                list.swap(a, b);
                dirty = true;
            }
            if let Some(i) = remove_idx {
                list.remove(i);
                dirty = true;
            }
            let draft_id = egui::Id::unique("sig-service-draft");
            let mut draft = ui.data(|d| d.get_temp::<String>(draft_id)).unwrap_or_default();
            let mut commit = false;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                let field_w = (ui.available_width() - 78.0).max(120.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut draft)
                        .hint_text("https://your-signature-service.example")
                        .desired_width(field_w),
                );
                if resp.changed() {
                    ui.data_mut(|d| d.insert_temp(draft_id, draft.clone()));
                }
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if pill(ui, "+ Add", None, !draft.trim().is_empty()).clicked() || enter {
                    commit = true;
                }
            });
            if commit {
                let parsed = crate::artist_signature::endpoints(&draft);
                let mut added = 0;
                for ep in parsed {
                    if !list.contains(&ep) {
                        list.push(ep);
                        added += 1;
                    }
                }
                if added > 0 {
                    dirty = true;
                    draft.clear();
                    ui.data_mut(|d| d.remove::<String>(draft_id));
                }
            }
            if dirty {
                app.signature_api = list.join("\n");
                app.signature_reset();
            }
            ui.add_space(10.0);
        }
    });
}

/// A collapsible Settings section: shows a clean header card with a live summary when
/// closed, and auto-expands during Settings search so every matching row stays visible.
pub(super) fn collapsible_section(
    ui: &mut Ui,
    title: &str,
    summary: &str,
    default_open: bool,
    body: impl FnOnce(&mut Ui),
) {
    if filtering() {
        settings_section(ui, title, Some(summary), None, body);
        return;
    }
    let id = egui::Id::unique(("settings-collapse", title));
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(default_open);
    ui.add_space(18.0);
    let label = if open { format!("▴  {title}") } else { format!("▾  {title}") };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let fill = if resp.hovered() { theme::glass(0.08) } else { theme::surface_fill() };
    ui.painter().rect_filled(rect, theme::panel_radius(), fill);
    ui.painter().rect_stroke(rect, theme::panel_radius(), theme::glass_stroke(), egui::StrokeKind::Inside);
    let inner_w = (rect.width() - 32.0).max(40.0);
    let summary_g = (!summary.is_empty()).then(|| {
        widgets::galley(ui, summary, theme::semibold(12.5), theme::text_dim(), (inner_w * 0.42).max(60.0))
    });
    let summary_w = summary_g.as_ref().map_or(0.0, |g| g.size().x + 12.0);
    let title_w = (inner_w - summary_w).max(40.0);
    let title_g = widgets::galley(ui, &label, theme::bold(15.0), theme::text(), title_w);
    ui.painter().galley(pos2(rect.left() + 16.0, rect.center().y - title_g.size().y / 2.0), title_g, theme::text());
    if let Some(sg) = summary_g {
        ui.painter().galley(pos2(rect.right() - 16.0 - sg.size().x, rect.center().y - sg.size().y / 2.0), sg, theme::text_dim());
    }
    if resp.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(id, open));
    }
    if open {
        ui.add_space(8.0);
        settings_card(ui, body);
    }
}

/// Settings › Appearance (grouped cleanly into collapsible sections — zero features removed).
fn settings_appearance(app: &mut App, ui: &mut Ui) {
    // 1. Core Look — always open for fast everyday access.
    settings_section(ui, "Appearance", None, None, |ui| {
        let desc = if cfg!(windows) {
            "Light or dark pages. System follows Windows' app mode. Now playing stays dark, over the album art."
        } else {
            "Light or dark pages. System follows your system's setting. Now playing stays dark, over the album art."
        };
        let mut pick = None;
        setting_row(ui, "Mode", Some(desc), |ui| {
            let btn = dropdown_button(ui, app.appearance.label(), 160.0, "Mode");
            egui::Popup::menu(&btn).show(|ui| {
                ui.set_width(160.0);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.add_space(4.0);
                for a in theme::Appearance::ALL {
                    if option_row(ui, a.label(), a == app.appearance).clicked() {
                        pick = Some(a);
                        ui.close();
                    }
                }
                ui.add_space(4.0);
            });
        });
        if let Some(a) = pick {
            app.appearance = a;
        }
        divider(ui);
        setting_row(ui, "Visual preset", Some("A bundle of the visual settings below. Barebones turns every animation, blur and glow off for older computers. High visual turns them all on. Changing any of these settings afterwards returns to Custom."), |ui| {
            let mut pick = None;
            let btn = dropdown_button(ui, app.visual.label(), 160.0, "Visual preset");
            egui::Popup::menu(&btn).show(|ui| {
                ui.set_width(160.0);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.add_space(4.0);
                for v in theme::VisualPreset::ALL {
                    if option_row(ui, v.label(), v == app.visual).clicked() {
                        pick = Some(v);
                        ui.close();
                    }
                }
                ui.add_space(4.0);
            });
            if let Some(v) = pick {
                app.visual = v;
                app.apply_visual(Some(ui.ctx()));
            }
        });
        divider(ui);
        setting_row(ui, "Accent-coloured controls", Some("The play button and volume slider in the accent colour, like the progress line."), |ui| {
            toggle(ui, &mut app.accent_controls, "Accent-coloured controls");
        });
        divider(ui);
        setting_row(ui, "Font", Some("For the whole app and the lyrics. Any font installed on this computer works, e.g. one made for your language."), |ui| {
            if let Some(name) = font_picker(ui) {
                theme::set_font_choice(&name);
                app.chrome_applied = None;
            }
        });
        divider(ui);
        settings_zoom(ui);
    });

    // 2. Bezel Edge Glow — collapsible with live mode status.
    let bezel_summary = if app.edge_glow_on {
        format!("On · {}", super::glow_mode_label(app.edge_glow_mode))
    } else {
        "Off".to_owned()
    };
    collapsible_section(ui, "Bezel edge glow", &bezel_summary, app.edge_glow_on, |ui| {
        let edge_desc = if crate::edge_overlay::wayland_blocked() {
            "Bezel per-monitor ambient edge lighting overlay. Note: Wayland unsupported for global overlay positioning."
        } else {
            "Bezel per-monitor screen-edge lighting synchronized with album art and live audio (Ctrl+Alt+G to toggle, Ctrl+Alt+P for lyrics)."
        };
        setting_row_wide(ui, "Bezel edge glow", Some(edge_desc), 190.0, |ui| {
            // Right-to-left slot: toggle sits on the far right, Test Beat sits to its left.
            if toggle(ui, &mut app.edge_glow_on, "Bezel edge glow").changed() {
                app.sync_edge_overlay();
            }
            ui.add_space(6.0);
            if ui.button("Test Beat").clicked() {
                crate::audio::spectrum::trigger_test_beat();
                app.edge_test_beat_until = Some(std::time::Instant::now() + std::time::Duration::from_millis(800));
                app.sync_edge_overlay();
            }
        });
        if app.edge_glow_on {
            divider(ui);
            setting_row(ui, "Animation mode", Some("Music Sync traveling lobes, Ambient wash, Cyclic comet, Breathe, Pulse, or Static border."), |ui| {
                let mut pick = None;
                let btn = dropdown_button(ui, super::glow_mode_label(app.edge_glow_mode), 160.0, "Bezel glow mode");
                egui::Popup::menu(&btn).show(|ui| {
                    ui.set_width(160.0);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    ui.add_space(4.0);
                    for m in crate::edge_overlay::GlowMode::ALL {
                        if option_row(ui, super::glow_mode_label(m), m == app.edge_glow_mode).clicked() {
                            pick = Some(m);
                            ui.close();
                        }
                    }
                    ui.add_space(4.0);
                });
                if let Some(m) = pick {
                    app.edge_glow_mode = m;
                    app.sync_edge_overlay();
                }
            });
            divider(ui);
            setting_row(ui, "Auto album colors", Some("Derive Bezel colors automatically from the playing cover art."), |ui| {
                if toggle(ui, &mut app.edge_auto_colors, "Auto album colors").changed() {
                    app.sync_edge_overlay();
                }
            });
            divider(ui);
            setting_row(ui, "Gradient", Some("Blend two colors around the perimeter or keep a single unified hue."), |ui| {
                let label = if app.edge_two_color { "2 Colors" } else { "1 Color" };
                let btn = dropdown_button(ui, label, 130.0, "Bezel gradient mode");
                let mut pick = None;
                egui::Popup::menu(&btn).show(|ui| {
                    ui.set_width(130.0);
                    ui.add_space(4.0);
                    if option_row(ui, "2 Colors", app.edge_two_color).clicked() {
                        pick = Some(true);
                        ui.close();
                    }
                    if option_row(ui, "1 Color", !app.edge_two_color).clicked() {
                        pick = Some(false);
                        ui.close();
                    }
                    ui.add_space(4.0);
                });
                if let Some(v) = pick {
                    app.edge_two_color = v;
                    app.sync_edge_overlay();
                }
            });
            divider(ui);
            if filter_show(ui, "Mood presets Built-in Bezel palettes plus your saved custom presets.") {
                ui.add_space(10.0);
                ui.label(egui::RichText::new("Mood presets").font(theme::semibold(14.5)).color(theme::text()));
                ui.add_space(2.0);
                ui.label(egui::RichText::new("Built-in Bezel palettes plus your saved custom presets.").font(theme::regular(12.5)).color(theme::text_dim()));
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                    for p in crate::edge_overlay::MOOD_PRESETS {
                        let active = !app.edge_auto_colors
                            && app.edge_primary_hex.eq_ignore_ascii_case(p.primary_hex)
                            && app.edge_secondary_hex.eq_ignore_ascii_case(p.secondary_hex)
                            && app.edge_two_color == p.two_color;
                        let p_rgb = crate::edge_overlay::hex_to_rgb(p.primary_hex).unwrap_or([1.0, 1.0, 1.0]);
                        let dot = Color32::from_rgb((p_rgb[0] * 255.0) as u8, (p_rgb[1] * 255.0) as u8, (p_rgb[2] * 255.0) as u8);
                        let fill = if active { theme::with_alpha(app.accent, 0.22) } else { theme::surface_fill() };
                        let stroke = if active { egui::Stroke::new(1.0, app.accent) } else { theme::glass_stroke() };
                        let mut job = egui::text::LayoutJob::default();
                        job.append("● ", 0.0, egui::text::TextFormat { font_id: theme::semibold(12.0), color: dot, ..Default::default() });
                        job.append(p.name, 0.0, egui::text::TextFormat { font_id: theme::semibold(12.5), color: if active { theme::text() } else { theme::text_dim() }, ..Default::default() });
                        let btn = egui::Button::new(job)
                            .fill(fill)
                            .stroke(stroke)
                            .corner_radius(999.0);
                        if ui.add(btn).on_hover_text(p.primary_hex).clicked() {
                            app.edge_auto_colors = false;
                            app.edge_primary_hex = p.primary_hex.to_owned();
                            app.edge_secondary_hex = p.secondary_hex.to_owned();
                            app.edge_two_color = p.two_color;
                            app.sync_edge_overlay();
                        }
                    }
                    let mut apply_preset: Option<(String, String, bool)> = None;
                    let mut remove_id: Option<String> = None;
                    for cp in &app.edge_custom_presets {
                        let active = !app.edge_auto_colors
                            && app.edge_primary_hex.eq_ignore_ascii_case(&cp.primary_hex)
                            && app.edge_secondary_hex.eq_ignore_ascii_case(&cp.secondary_hex)
                            && app.edge_two_color == cp.two_color;
                        let fill = if active { theme::with_alpha(app.accent, 0.22) } else { theme::surface_fill() };
                        let stroke = if active { egui::Stroke::new(1.0, app.accent) } else { theme::glass_stroke() };
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            let btn = egui::Button::new(
                                egui::RichText::new(&cp.name)
                                    .font(theme::semibold(12.5))
                                    .color(if active { theme::text() } else { theme::text_dim() }),
                            )
                            .fill(fill)
                            .stroke(stroke)
                            .corner_radius(999.0);
                            if ui.add(btn).clicked() {
                                apply_preset = Some((cp.primary_hex.clone(), cp.secondary_hex.clone(), cp.two_color));
                            }
                            if ui.small_button("×").on_hover_text("Delete custom preset").clicked() {
                                remove_id = Some(cp.id.clone());
                            }
                        });
                    }
                    if let Some((primary, secondary, two_color)) = apply_preset {
                        app.edge_auto_colors = false;
                        app.edge_primary_hex = primary;
                        app.edge_secondary_hex = secondary;
                        app.edge_two_color = two_color;
                        app.sync_edge_overlay();
                    }
                    if let Some(id) = remove_id {
                        app.edge_custom_presets.retain(|p| p.id != id);
                    }
                });
                ui.add_space(12.0);
            }
            if !app.edge_auto_colors && filter_show(ui, "Colors & save preset Pick primary/secondary colors or save the current palette as a preset.") {
                divider(ui);
                ui.add_space(10.0);
                ui.label(egui::RichText::new("Colors & save preset").font(theme::semibold(14.5)).color(theme::text()));
                ui.add_space(2.0);
                ui.label(egui::RichText::new("Pick primary/secondary colors or save the current palette as a preset.").font(theme::regular(12.5)).color(theme::text_dim()));
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                    let mut p_rgb = crate::edge_overlay::hex_to_rgb(&app.edge_primary_hex).unwrap_or([0.96, 0.88, 0.72]);
                    let mut p_col = [p_rgb[0], p_rgb[1], p_rgb[2]];
                    if ui.color_edit_button_rgb(&mut p_col).changed() {
                        p_rgb = p_col;
                        app.edge_primary_hex = crate::edge_overlay::rgb_to_hex(p_rgb);
                        app.sync_edge_overlay();
                    }
                    if app.edge_two_color {
                        let mut s_rgb = crate::edge_overlay::hex_to_rgb(&app.edge_secondary_hex).unwrap_or([0.85, 0.51, 0.33]);
                        let mut s_col = [s_rgb[0], s_rgb[1], s_rgb[2]];
                        if ui.color_edit_button_rgb(&mut s_col).changed() {
                            s_rgb = s_col;
                            app.edge_secondary_hex = crate::edge_overlay::rgb_to_hex(s_rgb);
                            app.sync_edge_overlay();
                        }
                    }
                    ui.add(egui::TextEdit::singleline(&mut app.edge_new_preset_name).desired_width(140.0).hint_text("Preset name..."));
                    if ui.button("Save Current").clicked() {
                        let name = app.edge_new_preset_name.trim();
                        let name = if name.is_empty() {
                            format!("Custom {}", app.edge_custom_presets.len() + 1)
                        } else {
                            name.to_owned()
                        };
                        let id = format!("custom-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0));
                        app.edge_custom_presets.push(crate::edge_overlay::CustomMoodPreset {
                            id,
                            name,
                            primary_hex: app.edge_primary_hex.clone(),
                            secondary_hex: app.edge_secondary_hex.clone(),
                            two_color: app.edge_two_color,
                        });
                        app.edge_new_preset_name.clear();
                    }
                    if !app.edge_custom_presets.is_empty()
                        && ui.button("Copy JSON").on_hover_text("Copy custom presets JSON to clipboard").clicked()
                        && let Ok(json) = serde_json::to_string_pretty(&app.edge_custom_presets)
                    {
                        ui.ctx().copy_text(json);
                    }
                });
                ui.add_space(12.0);
            }
            divider(ui);
            setting_row_wide(ui, "Active edges", Some("Choose which screen edges emit Bezel lighting."), 280.0, |ui| {
                // Right-to-left order so pills read left-to-right as Top · Right · Bottom · Left.
                let mut changed = false;
                for (flag, label) in [
                    (&mut app.edge_edges.left, "Left"),
                    (&mut app.edge_edges.bottom, "Bottom"),
                    (&mut app.edge_edges.right, "Right"),
                    (&mut app.edge_edges.top, "Top"),
                ] {
                    let on = *flag;
                    let fill = if on { theme::with_alpha(app.accent, 0.24) } else { theme::surface_fill() };
                    let stroke = if on { egui::Stroke::new(1.0, app.accent) } else { theme::glass_stroke() };
                    let btn = egui::Button::new(
                        egui::RichText::new(label)
                            .font(theme::semibold(12.5))
                            .color(if on { theme::text() } else { theme::text_dim() }),
                    )
                    .fill(fill)
                    .stroke(stroke)
                    .corner_radius(999.0);
                    if ui.add(btn).clicked() {
                        *flag = !*flag;
                        changed = true;
                    }
                    ui.add_space(4.0);
                }
                if changed {
                    app.sync_edge_overlay();
                }
            });
            divider(ui);
            setting_row_wide(ui, "Thickness", Some("Rim width in pixels."), 240.0, |ui| {
                if ui.add(egui::Slider::new(&mut app.edge_thickness, 2.0..=48.0).suffix(" px")).changed() {
                    app.sync_edge_overlay();
                }
            });
            setting_row_wide(ui, "Glow spread", Some("Soft outer bloom radius."), 240.0, |ui| {
                if ui.add(egui::Slider::new(&mut app.edge_glow_spread, 0.1..=1.0).custom_formatter(|v, _| format!("{:.0}%", v * 100.0))).changed() {
                    app.sync_edge_overlay();
                }
            });
            setting_row_wide(ui, "Opacity", Some("Overall edge glow brightness."), 240.0, |ui| {
                if ui.add(egui::Slider::new(&mut app.edge_opacity, 0.1..=1.0).custom_formatter(|v, _| format!("{:.0}%", v * 100.0))).changed() {
                    app.sync_edge_overlay();
                }
            });
            if app.edge_glow_mode != crate::edge_overlay::GlowMode::Static {
                setting_row_wide(ui, "Speed", Some("Animation playback rate."), 240.0, |ui| {
                    if ui.add(egui::Slider::new(&mut app.edge_speed, 0.2..=2.5).suffix("×")).changed() {
                        app.sync_edge_overlay();
                    }
                });
            }
            setting_row_wide(ui, "Corner radius", Some("Soften the corners of the light frame."), 240.0, |ui| {
                if ui.add(egui::Slider::new(&mut app.edge_corner_radius, 0.0..=40.0).suffix(" px")).changed() {
                    app.sync_edge_overlay();
                }
            });
            divider(ui);
            setting_row(ui, "Taskbar-aware bottom edge", Some("Inset the bottom glow above the Windows taskbar."), |ui| {
                if toggle(ui, &mut app.edge_taskbar_inset, "Taskbar-aware bottom edge").changed() {
                    app.sync_edge_overlay();
                }
            });
            setting_row(ui, "Pause in fullscreen", Some("Hide glow on displays running a fullscreen game or video."), |ui| {
                if toggle(ui, &mut app.edge_pause_fullscreen, "Pause in fullscreen").changed() {
                    app.sync_edge_overlay();
                }
            });
            let monitors = crate::edge_overlay::list_monitors();
            if !monitors.is_empty() {
                divider(ui);
                for mon in monitors {
                    let mut enabled = !app.edge_disabled_monitors.contains(&mon.id);
                    let desc = format!("{} × {}", mon.width, mon.height);
                    setting_row_wide(ui, &mon.name, Some(&desc), 280.0, |ui| {
                        if toggle(ui, &mut enabled, &mon.name).changed() {
                            if enabled {
                                app.edge_disabled_monitors.retain(|d| d != &mon.id);
                            } else if !app.edge_disabled_monitors.contains(&mon.id) {
                                app.edge_disabled_monitors.push(mon.id.clone());
                            }
                            crate::edge_overlay::set_monitor_overrides(
                                app.edge_disabled_monitors.clone(),
                                app.edge_monitor_gains.clone(),
                            );
                            app.sync_edge_overlay();
                        }
                        if enabled {
                            ui.add_space(8.0);
                            let gain = app.edge_monitor_gains.entry(mon.id.clone()).or_insert(1.0);
                            if ui.add(egui::Slider::new(gain, 0.3..=1.5).custom_formatter(|v, _| format!("{:.0}%", v * 100.0))).changed() {
                                crate::edge_overlay::set_monitor_overrides(
                                    app.edge_disabled_monitors.clone(),
                                    app.edge_monitor_gains.clone(),
                                );
                                app.sync_edge_overlay();
                            }
                        }
                    });
                }
            }
        }
    });

    // 3. Now Playing & Lyrics Visuals — collapsible dropdown.
    let np_summary = format!("{} · {}", app.lyric_mode.label(), app.cover_style.label());
    collapsible_section(ui, "Now Playing & lyrics visuals", &np_summary, false, |ui| {
        setting_row(ui, "Cover style", Some("Stylised cover art treatment in Now Playing (halftone dots, LED matrix, ASCII, or cross-stitch)."), |ui| {
            let mut pick = None;
            let btn = dropdown_button(ui, app.cover_style.label(), 160.0, "Cover style");
            egui::Popup::menu(&btn).show(|ui| {
                ui.set_width(160.0);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.add_space(4.0);
                for st in super::cover_style::CoverStyle::ALL {
                    if option_row(ui, st.label(), st == app.cover_style).clicked() {
                        pick = Some(st);
                        ui.close();
                    }
                }
                ui.add_space(4.0);
            });
            if let Some(st) = pick {
                app.cover_style = st;
            }
        });
        divider(ui);
        setting_row(ui, "Lyric mode", Some("Classic scrolling karaoke, Constellation starfield, Typewriter, Subtitle, or Plain text in Now Playing."), |ui| {
            let mut pick = None;
            let btn = dropdown_button(ui, app.lyric_mode.label(), 160.0, "Lyric mode");
            egui::Popup::menu(&btn).show(|ui| {
                ui.set_width(160.0);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.add_space(4.0);
                for m in super::LyricMode::ALL {
                    if option_row(ui, m.label(), m == app.lyric_mode).clicked() {
                        pick = Some(m);
                        ui.close();
                    }
                }
                ui.add_space(4.0);
            });
            if let Some(m) = pick {
                app.lyric_mode = m;
            }
        });
        divider(ui);
        setting_row(ui, "High contrast lyrics", Some("Pure-black background behind lyrics in Now Playing for maximum legibility."), |ui| {
            toggle(ui, &mut app.high_contrast_lyrics, "High contrast lyrics");
        });
        divider(ui);
        setting_row(ui, "Constellation 3D depth", Some("Enable pointer parallax, depth-separated planes, and auto-focus camera drift in Constellation lyrics."), |ui| {
            toggle(ui, &mut app.constellation_3d, "Constellation 3D depth");
        });
        divider(ui);
        setting_row(ui, "Animated covers", Some("Where Apple Music has a clip for a song or its album, the cover moves in Now playing and on the album page, looping while the music plays and holding still when it's paused. Finding them sends each song's title and artist to Apple Music, remembered on disk so each song asks once."), |ui| {
            if toggle(ui, &mut app.animated_covers, "Animated covers").changed() {
                app.visual = theme::VisualPreset::Custom;
            }
        });
        divider(ui);
        setting_row(ui, "Now playing backdrop", Some("What plays behind the full-screen player: the theme's own, or one of the alternatives without editing the theme."), |ui| {
            use crate::preset::BgMode;
            let label = |m: Option<BgMode>| match m {
                None => "Theme default".to_owned(),
                Some(m) => match m {
                    BgMode::Kawarp => "Animated warp".to_owned(),
                    BgMode::CoverStatic => "Blurred cover".to_owned(),
                    BgMode::AccentGradient => "Flat accent".to_owned(),
                    BgMode::Solid => "Solid colour".to_owned(),
                    BgMode::CoverFullbleed => "Full-bleed cover".to_owned(),
                },
            };
            let mut pick: Option<Option<BgMode>> = None;
            let btn = dropdown_button(ui, &label(app.np_bg), 220.0, "Now playing backdrop");
            egui::Popup::menu(&btn).show(|ui| {
                ui.set_width(220.0);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.add_space(4.0);
                for option in [None, Some(BgMode::Kawarp), Some(BgMode::CoverStatic), Some(BgMode::AccentGradient), Some(BgMode::Solid), Some(BgMode::CoverFullbleed)] {
                    if option_row(ui, &label(option), option == app.np_bg).clicked() {
                        pick = Some(option);
                        ui.close();
                    }
                }
                ui.add_space(4.0);
            });
            if let Some(p) = pick {
                app.np_bg = p;
                app.visual = theme::VisualPreset::Custom;
            }
        });
        divider(ui);
        setting_row(ui, "Cover shadow and glow", Some("The soft shadow and the glow under the cover in Now playing."), |ui| {
            if toggle(ui, &mut app.cover_fx, "Cover shadow and glow").changed() {
                app.visual = theme::VisualPreset::Custom;
            }
        });
        divider(ui);
        setting_row(ui, "Lyric blur and glow", Some("The theme's blur on lines still to come and glow on the word being sung, in Now playing. Off leaves every line sharp and plain — much less work per frame."), |ui| {
            if toggle(ui, &mut app.lyric_fx, "Lyric blur and glow").changed() {
                app.visual = theme::VisualPreset::Custom;
            }
        });
        divider(ui);
        // Moved in from Lyrics: a visual effect among the others, so the presets reach it
        // (Barebones leaves it off with every other glow).
        setting_row(ui, "Intensive glow", Some("Light the word being sung with a far stronger glow than the theme's own, the way am-lyrics does it. Strength sets how far it goes."), |ui| {
            if toggle(ui, &mut app.lyric_prefs.glow_boost, "Intensive glow").changed() {
                app.visual = theme::VisualPreset::Custom;
            }
        });
        if app.lyric_prefs.glow_boost {
            divider(ui);
            setting_row(ui, "Glow strength", Some("How far the intensive glow goes, from a hint to all the way in."), |ui| {
                let (min, max, step) = super::lyric_prefs::GLOW_STRENGTH;
                let v = &mut app.lyric_prefs.glow_strength;
                if ui.add_enabled(*v < max - 0.01, egui::Button::new("+").min_size(vec2(28.0, 26.0))).on_hover_text("Stronger").clicked() {
                    *v = ((*v + step) * 10.0).round() / 10.0;
                }
                ui.label(egui::RichText::new(format!("{:.0}%", *v * 100.0)).font(theme::semibold(13.0)));
                if ui.add_enabled(*v > min + 0.01, egui::Button::new("−").min_size(vec2(28.0, 26.0))).on_hover_text("Softer").clicked() {
                    *v = ((*v - step) * 10.0).round() / 10.0;
                }
            });
        }
        divider(ui);
        // Native Rust/egui preset tuned to Beautiful Lyrics (credit: sobrycen/beautiful-lyrics,
        // SoCalifornian, and TeamBitChord/BitChord-PC#78).
        let is_beautiful = !app.lyric_light && app.lyric_fx && app.lyric_prefs.glow_boost && app.anim_bg && !app.disable_blur;
        setting_row(
            ui,
            "Beautiful Lyrics style",
            Some("One-click preset for the Apple Music-style look: Full renderer, syllable glow, blur on upcoming lines, and drifting backdrop. Inspired by sobrycen/beautiful-lyrics (SoCalifornian) and TeamBitChord/BitChord-PC#78."),
            |ui| {
                let label = if is_beautiful { "Active" } else { "Apply" };
                if pill(ui, label, None, !is_beautiful).clicked() {
                    app.lyric_light = false;
                    app.lyric_fx = true;
                    app.lyric_prefs.glow_boost = true;
                    app.lyric_prefs.glow_strength = app.lyric_prefs.glow_strength.max(0.75);
                    app.anim_bg = true;
                    app.disable_blur = false;
                    app.visual = theme::VisualPreset::Custom;
                }
            },
        );
        divider(ui);
        setting_row(ui, "Lyrics renderer", Some("How the synced lyrics are drawn. Full is every per-letter animation; Light, ported from Sonora, draws whole words with a plain clipped sweep and one eased scroll — much the same look for a fraction of the work each frame. It gives up the letter waves, the words' sideways pop and the line's swell; Barebones uses it."), |ui| {
            let mut pick = None;
            let btn = dropdown_button(ui, if app.lyric_light { "Light" } else { "Full" }, 160.0, "Lyrics renderer");
            egui::Popup::menu(&btn).show(|ui| {
                ui.set_width(160.0);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                ui.add_space(4.0);
                for (label, light) in [("Full", false), ("Light", true)] {
                    if option_row(ui, label, light == app.lyric_light).clicked() {
                        pick = Some(light);
                        ui.close();
                    }
                }
                ui.add_space(4.0);
            });
            if let Some(light) = pick {
                app.lyric_light = light;
                app.visual = theme::VisualPreset::Custom;
            }
        });
    });

    // 4. Motion & Performance — collapsible dropdown.
    let motion_summary = if app.reduce_motion {
        "Reduced motion"
    } else if app.disable_blur {
        "Low GPU (blur off)"
    } else {
        "Standard"
    };
    collapsible_section(ui, "Motion & performance", motion_summary, false, |ui| {
        setting_row(ui, "Animated background", Some("The album art slowly drifts behind everything."), |ui| {
            if toggle(ui, &mut app.anim_bg, "Animated background").changed() {
                app.visual = theme::VisualPreset::Custom;
            }
        });
        divider(ui);
        setting_row(ui, "Pulse with the music", Some("The background swells with the beat."), |ui| {
            if toggle(ui, &mut app.reactive_bg, "Pulse with the music").changed() {
                app.visual = theme::VisualPreset::Custom;
            }
        });
        divider(ui);
        setting_row(ui, "Disable heavy background blur", Some("Replaces intensive GPU shader blur effects with a clean static ambient tint. Drastically reduces GPU usage, heat and battery consumption on integrated GPUs."), |ui| {
            if toggle(ui, &mut app.disable_blur, "Disable heavy background blur").changed() {
                app.visual = theme::VisualPreset::Custom;
            }
        });
        #[cfg(windows)]
        {
            divider(ui);
            setting_row(ui, "Win11 Glass Surface", Some("Blends Windows 11's native translucent desktop material through the main window backdrop."), |ui| {
                if toggle(ui, &mut app.win_glass_surface, "Win11 Glass Surface").changed() {
                    app.visual = theme::VisualPreset::Custom;
                }
            });
        }
        divider(ui);
        setting_row(ui, "Ambient light", Some("Now playing glows with the video's colours around it."), |ui| {
            if toggle(ui, &mut app.ambient_light, "Ambient light").changed() {
                app.visual = theme::VisualPreset::Custom;
            }
        });
        divider(ui);
        setting_row(ui, "Reduce motion", Some("Every transition lands at once — panels, hover states, the now-playing slide — and a record cover stops spinning. The lyrics' own sweep keeps its timing; how fast it redraws is set in Lyrics."), |ui| {
            if toggle(ui, &mut app.reduce_motion, "Reduce motion").changed() {
                theme::set_motion(!app.reduce_motion);
                theme::install_style(ui.ctx());
                app.visual = theme::VisualPreset::Custom;
            }
        });
        divider(ui);
        setting_row(ui, "Hide cover art", Some("Replace album and track artwork with subtle placeholders across the app for a minimal, distraction-free look or lower memory use."), |ui| {
            toggle(ui, &mut app.hide_cover_art, "Hide cover art");
        });
    });

    // 5. Hardware Lighting (Experimental) — collapsible dropdown.
    let mut hardware_rgb = crate::lighting::is_experimental_lighting_enabled();
    let hw_summary = if hardware_rgb { "On" } else { "Off" };
    collapsible_section(ui, "Hardware lighting (Experimental)", hw_summary, hardware_rgb, |ui| {
        let diag = crate::lighting::get_diagnostics();
        let rgb_desc = format!(
            "Synchronizes keyboard and gaming peripherals with album art (ASUS TUF/ROG kernel ACPI, OpenRGB localhost:6742, SteelSeries GameSense).\nStatus: ASUS [{}] | OpenRGB [{}] | SteelSeries [{}]",
            diag.asus_tuf, diag.openrgb, diag.steelseries
        );
        setting_row(ui, "Ambient hardware lighting", Some(&rgb_desc), |ui| {
            if toggle(ui, &mut hardware_rgb, "Ambient hardware lighting").changed() {
                crate::lighting::set_experimental_lighting(hardware_rgb);
            }
        });
        if hardware_rgb {
            divider(ui);
            let mut beat_rgb = crate::lighting::is_beat_reactive_enabled();
            setting_row(ui, "Beat-reactive lighting", Some("Pulse keyboard and peripheral brightness in sync with audio loudness (rate-limited for hardware safety)."), |ui| {
                if toggle(ui, &mut beat_rgb, "Beat-reactive lighting").changed() {
                    crate::lighting::set_beat_reactive(beat_rgb);
                }
            });
            divider(ui);
            setting_row_wide(ui, "WLED room sync (UDP DRGB)", Some("Stream album-art colors to a WLED controller on your LAN (e.g. 192.168.1.50:21324)."), 290.0, |ui| {
                if pill(ui, "Send Color", None, false).clicked() {
                    let target = app.wled_addr.trim();
                    if !target.is_empty() {
                        let c = app.accent_color();
                        let rgb = crate::lighting::boost_color(c);
                        match crate::lighting::send_wled_rgb(target, rgb, 60) {
                            Ok(()) => app.toast(format!("Sent WLED frame to {target}")),
                            Err(e) => app.toast(format!("WLED error: {e}")),
                        }
                    }
                }
                if ui.add(egui::TextEdit::singleline(&mut app.wled_addr).desired_width(165.0).hint_text("192.168.1.50:21324")).changed() {
                    crate::lighting::set_wled_addr(&app.wled_addr);
                }
            });
        }
    });

    // 6. Hidden playlists (compact card when any are hidden or searching).
    let hidden = app.hidden_playlists.len();
    if hidden > 0 || filtering() {
        let desc = match hidden {
            0 => "Nothing hidden. Right-click a playlist in the sidebar to hide it from there.".to_owned(),
            1 => "1 playlist is hidden from the sidebar. Right-click a playlist there to hide or show it.".to_owned(),
            n => format!("{} playlists are hidden from the sidebar. Right-click a playlist there to hide or show it.", thousands(n as u64)),
        };
        settings_section(ui, "Hidden playlists", None, None, |ui| {
            setting_row(ui, "Hidden playlists", Some(&desc), |ui| {
                if hidden > 0 && pill(ui, "Show all", None, false).clicked() {
                    app.hidden_playlists.clear();
                }
            });
        });
    }
    super::theme_store::section(app, ui);
}

/// Settings › Appearance › Zoom: the size of everything, as Ctrl + plus / minus sets it.
fn settings_zoom(ui: &mut Ui) {
    const STEPS: [f32; 9] = [0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];
    let pct = |z: f32| format!("{}%", (z * 100.0).round() as i32);
    let zoom = ui.ctx().zoom_factor();
    let mut pick = None;
    setting_row(ui, "Zoom", Some("Makes everything bigger or smaller. Ctrl + plus and Ctrl + minus do the same, and Ctrl + 0 goes back to 100%."), |ui| {
        let btn = dropdown_button(ui, &pct(zoom), 120.0, "Zoom");
        egui::Popup::menu(&btn).show(|ui| {
            ui.set_width(120.0);
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            ui.add_space(4.0);
            for z in STEPS {
                if option_row(ui, &pct(z), (z - zoom).abs() < 0.005).clicked() {
                    pick = Some(z);
                    ui.close();
                }
            }
            ui.add_space(4.0);
        });
    });
    if let Some(z) = pick {
        ui.ctx().set_zoom_factor(z);
    }
}

/// Settings › Window.
fn settings_window(app: &mut App, ui: &mut Ui) {
    settings_section(ui, "Window", None, None, |ui| {
        setting_row(ui, "Close to tray", Some("Clicking × hides the window and keeps the music playing. The tray icon is always up: left-click brings the window back, and its menu has the transport buttons, Launch at login and Quit. If the icon never shows up, launching BitChord again brings the window back; --no-tray starts a session without an icon, where × quits for real. On Linux, clicking the song in the system's media controls brings it back too, and Ctrl+Q quits."), |ui| {
            toggle(ui, &mut app.close_to_tray, "Close to tray");
        });
        if let Some(e) = &app.tray_error {
            ui.label(RichText::new(e).font(theme::regular(12.5)).color(theme::RED));
            ui.add_space(8.0);
        }
        if crate::notify::SUPPORTED {
            divider(ui);
            let ok = crate::notify::available();
            let desc = if ok {
                "When a new song starts while the window is minimized, in the tray or behind other windows, show its title, artist and cover in a notification."
            } else {
                "Needs the installed app: Windows only shows notifications from apps in the Start menu."
            };
            ui.add_enabled_ui(ok, |ui| {
                setting_row(ui, "Song notifications", Some(desc), |ui| {
                    toggle(ui, &mut app.song_notifications, "Song notifications");
                });
            });
        }
        divider(ui);
        setting_row(ui, "Launch at login", Some("Start BitChord when the computer does. The OS keeps this: the Run key on Windows, an autostart entry on Linux, a launch agent on macOS — and the tray menu's own Launch at login item flips the same switch."), |ui| {
            if toggle(ui, &mut app.launch_at_login, "Launch at login").changed() {
                crate::autostart::set(app.launch_at_login);
            }
        });
        divider(ui);
        if cfg!(target_os = "linux") {
            use super::titlebar::Choice;
            let dir = app.backend.data_dir().to_owned();
            let saved = Choice::load(&dir);
            setting_row(ui, "Title bar", Some("Who draws the window's title bar and buttons. Automatic uses Bitchord's where the desktop draws none (GNOME on Wayland)."), |ui| {
                let btn = dropdown_button(ui, saved.label(), 120.0, "Title bar");
                egui::Popup::menu(&btn).show(|ui| {
                    ui.set_width(120.0);
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    ui.add_space(4.0);
                    for c in Choice::ALL {
                        if option_row(ui, c.label(), c == saved).clicked() {
                            if let Err(e) = c.save(&dir) {
                                log::warn!("title bar: couldn't save the setting: {e}");
                            }
                            ui.close();
                        }
                    }
                    ui.add_space(4.0);
                });
            });
            divider(ui);
            if saved.own_here() != super::titlebar::custom() && std::env::var_os("YTM_NATIVE_TITLEBAR").is_none() {
                let mut restart = false;
                setting_row(ui, "Restart to apply", Some("The title bar changes from the next start."), |ui| {
                    restart = pill(ui, "Restart now", None, true).clicked();
                });
                if restart {
                    app.restart(ui.ctx());
                }
                divider(ui);
            }
        }
        setting_row(ui, "Collapse sidebar", Some("Show only icons in the sidebar, for narrow windows. The menu button at its top does the same."), |ui| {
            toggle(ui, &mut app.sidebar_collapsed, "Collapse sidebar");
        });
    });

    let api = crate::renderer::api_name();
    let render_summary = if app.wgpu_renderer { api } else { "OpenGL" };
    let render_dirty = app.wgpu_renderer != (crate::renderer::active() == crate::renderer::Renderer::Wgpu);
    collapsible_section(ui, "Rendering", render_summary, render_dirty, |ui| {
        let title = format!("Draw with {api}");
        let desc = format!(
            "Use {api} (wgpu) instead of OpenGL. It isn't faster for this app and takes about three times the memory; try it if OpenGL draws wrong on this computer. If {api} won't start, the app goes back to OpenGL."
        );
        setting_row(ui, &title, Some(&desc), |ui| {
            if toggle(ui, &mut app.wgpu_renderer, &title).changed() {
                use crate::renderer::Renderer;
                let r = if app.wgpu_renderer { Renderer::Wgpu } else { Renderer::OpenGl };
                if let Err(e) = crate::renderer::save(app.backend.data_dir(), r) {
                    log::warn!("renderer: couldn't save the setting: {e}");
                }
            }
        });
        if render_dirty {
            divider(ui);
            let mut restart = false;
            setting_row(ui, "Restart to apply", Some("The app draws with the new renderer from the next start."), |ui| {
                restart = pill(ui, "Restart now", None, true).clicked();
            });
            if restart {
                app.restart(ui.ctx());
            }
        }
    });
}

/// Settings › Account › Connections: Scrobbling, self-hosted Subsonic/Navidrome, and LAN Cast.
fn settings_connections(app: &mut App, ui: &mut Ui) {
    settings_section(ui, "Connections", None, None, |ui| {
        let busy = app.lastfm_busy.load(Ordering::Relaxed);
        let has_custom = crate::lastfm::custom_credentials().is_some();
        let desc = match &app.lastfm_user {
            Some(name) => format!("Scrobbling what you play to {name}'s profile."),
            None if busy => "Allow BitChord on the Last.fm page that opened in your browser.".to_owned(),
            None if has_custom => "Scrobble to Last.fm using your custom API key.".to_owned(),
            None => "Scrobble to Last.fm (built-in key suspended; use a custom key or ListenBrainz).".to_owned(),
        };
        let (mut lf_connect, mut lf_disconnect) = (false, false);
        setting_row_wide(ui, "Last.fm", Some(&desc), 240.0, |ui| {
            if app.lastfm_user.is_some() {
                lf_disconnect = pill(ui, "Disconnect", None, false).clicked();
            } else if busy {
                ui.spinner();
            } else {
                if pill(ui, "Custom key", None, app.lastfm_custom_open || has_custom).clicked() {
                    app.lastfm_custom_open = !app.lastfm_custom_open;
                }
                lf_connect = pill(ui, "Connect", None, false).clicked();
            }
        });
        if app.lastfm_user.is_none() && !busy && app.lastfm_custom_open {
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut app.lastfm_api_key_draft)
                        .hint_text("API key...")
                        .desired_width(150.0),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut app.lastfm_secret_draft)
                        .hint_text("Shared secret...")
                        .desired_width(150.0)
                        .password(true),
                );
                if pill(ui, "Save", None, false).clicked() {
                    match crate::lastfm::set_custom_credentials(&app.lastfm_api_key_draft, &app.lastfm_secret_draft) {
                        Ok(()) => app.toast("Saved custom Last.fm API key"),
                        Err(e) => app.toast(format!("{e}")),
                    }
                }
                if has_custom && pill(ui, "Clear", None, false).clicked() {
                    crate::lastfm::clear_custom_credentials();
                    app.lastfm_api_key_draft.clear();
                    app.lastfm_secret_draft.clear();
                    app.toast("Cleared custom Last.fm API key");
                }
            });
        }
        if lf_connect {
            app.lastfm_sign_in();
        }
        if lf_disconnect {
            app.lastfm_sign_out();
        }
        if app.lastfm_user.is_none() {
            let pano_busy = app.pano_busy.load(Ordering::Relaxed);
            let pano_desc = if pano_busy {
                "Installing Pano Scrobbler via winget..."
            } else {
                "Free Last.fm workaround: reads BitChord's system media controls (SMTC) with no Last.fm API key required."
            };
            setting_row_wide(ui, "Pano Scrobbler (Free Last.fm)", Some(pano_desc), 240.0, |ui| {
                if pano_busy {
                    ui.spinner();
                } else {
                    if pill(ui, "Releases", None, false).clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab("https://github.com/kawaiiDango/pano-scrobbler/releases"));
                    }
                    #[cfg(windows)]
                    if pill(ui, "Install", None, false).clicked() {
                        app.install_pano_scrobbler();
                    }
                }
            });
        }

        let lb_busy = app.listenbrainz_busy.load(Ordering::Relaxed);
        let lb_desc = match &app.listenbrainz_user {
            Some(name) => format!("Scrobbling what you play to {name}'s ListenBrainz profile."),
            None if lb_busy => "Validating user token with ListenBrainz...".to_owned(),
            None => "Scrobble what you play to open-source ListenBrainz using your user token.".to_owned(),
        };
        let (mut lb_connect, mut lb_disconnect) = (false, false);
        setting_row_wide(ui, "ListenBrainz", Some(&lb_desc), 290.0, |ui| {
            if app.listenbrainz_user.is_some() {
                lb_disconnect = pill(ui, "Disconnect", None, false).clicked();
            } else if lb_busy {
                ui.spinner();
            } else {
                ui.add(
                    egui::TextEdit::singleline(&mut app.listenbrainz_token_draft)
                        .hint_text("Paste user token...")
                        .desired_width(160.0)
                        .password(true),
                );
                lb_connect = pill(ui, "Connect", None, false).clicked();
            }
        });
        if lb_connect {
            let token = app.listenbrainz_token_draft.trim().to_owned();
            if !token.is_empty() {
                app.listenbrainz_connect(token);
            }
        }
        if lb_disconnect {
            app.listenbrainz_sign_out();
        }
    });

    let sub_state = app.subsonic_status.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let sub_summary = match &sub_state {
        Some(Ok(_)) => "Connected",
        Some(Err(_)) => "Error",
        None if !app.subsonic.url.trim().is_empty() => "Configured",
        None => "Not configured",
    };
    let sub_open = !app.subsonic.url.trim().is_empty();
    collapsible_section(ui, "Subsonic / Navidrome", sub_summary, sub_open, |ui| {
        let sub_desc = match &sub_state {
            Some(Ok(msg)) => msg.clone(),
            Some(Err(e)) => format!("Error: {e}"),
            None => "Connect a personal Navidrome, Subsonic, or Airsonic server to stream your own FLAC library.".to_owned(),
        };
        setting_row(ui, "Subsonic / Navidrome", Some(&sub_desc), |ui| {
            if pill(ui, "Test", None, false).clicked() {
                let slot = app.subsonic_status.clone();
                let cfg = app.subsonic.clone();
                let http = app.backend.http();
                app.backend.spawn(async move {
                    let res = crate::subsonic::ping(&http, &cfg).await.map_err(|e| e.to_string());
                    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
                });
            }
        });
        if filter_show(ui, "Subsonic Navidrome server URL username password") {
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::TextEdit::singleline(&mut app.subsonic.url).hint_text("https://music.example.com").desired_width(210.0));
                ui.add(egui::TextEdit::singleline(&mut app.subsonic.username).hint_text("Username").desired_width(110.0));
                ui.add(egui::TextEdit::singleline(&mut app.subsonic.password).hint_text("Password").password(true).desired_width(110.0));
            });
            ui.add_space(6.0);
        }
    });

    let (scanning, devices) = app.cast_devices.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let cast_summary = if scanning {
        "Scanning…".to_owned()
    } else if devices.is_empty() {
        "None found".to_owned()
    } else {
        format!("{} found", devices.len())
    };
    collapsible_section(ui, "LAN Cast Receivers", &cast_summary, false, |ui| {
        let cast_desc = if scanning {
            "Scanning local network for Chromecast & AirPlay receivers…".to_owned()
        } else if devices.is_empty() {
            "Discover Chromecast and AirPlay speakers on your local Wi-Fi.".to_owned()
        } else {
            devices.iter().map(|d| d.name.as_str()).collect::<Vec<_>>().join(" · ")
        };
        setting_row(ui, "LAN Cast Receivers", Some(&cast_desc), |ui| {
            if scanning {
                ui.spinner();
            } else if pill(ui, "Scan LAN", None, false).clicked() {
                let slot = app.cast_devices.clone();
                slot.lock().unwrap_or_else(|e| e.into_inner()).0 = true;
                std::thread::Builder::new()
                    .name("bitchord-cast-scan".into())
                    .spawn(move || {
                        let found = crate::cast::discover(std::time::Duration::from_secs(2));
                        *slot.lock().unwrap_or_else(|e| e.into_inner()) = (false, found);
                    })
                    .ok();
            }
        });
    });
}

/// Settings › Network: the proxy everything goes through, a connection test, and a
/// restart when the setting changed.
fn network(app: &mut App, ui: &mut Ui) {
    use crate::proxy::{self, Setting};
    let same = |a: &Setting, b: &Setting| std::mem::discriminant(a) == std::mem::discriminant(b);
    let mut pick = None;
    setting_row(ui, "Proxy", Some("Send everything BitChord fetches through a proxy: songs, lyrics, sign-in and Listen together."), |ui| {
        let btn = dropdown_button(ui, app.proxy_mode.label(), 220.0, "Proxy");
        egui::Popup::menu(&btn).show(|ui| {
            ui.set_width(220.0);
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            ui.add_space(4.0);
            for s in [Setting::System, Setting::Off, Setting::Custom(String::new())] {
                if option_row(ui, s.label(), same(&s, &app.proxy_mode)).clicked() {
                    pick = Some(s);
                    ui.close();
                }
            }
            ui.add_space(4.0);
        });
    });
    if let Some(s) = pick {
        app.proxy_error = None;
        *app.proxy_test.lock().unwrap_or_else(|e| e.into_inner()) = None;
        app.proxy_mode = s.clone();
        // System and Off take effect as picked; a custom address once it's saved.
        if !matches!(s, Setting::Custom(_)) {
            match proxy::save(app.backend.data_dir(), &s) {
                Ok(()) => app.proxy_saved = s,
                Err(e) => app.proxy_error = Some(format!("{e:#}")),
            }
        }
    }
    match &app.proxy_mode {
        Setting::System => {
            divider(ui);
            match (proxy::system(), cfg!(windows)) {
                (Some(p), true) => {
                    setting_row(ui, "System proxy", Some(&format!("Windows is set to use {}.", proxy::redact(&p))), |_| {});
                }
                (None, true) => {
                    setting_row(ui, "System proxy", Some("Windows isn't set to use a proxy, so BitChord connects directly."), |_| {});
                }
                (Some(p), false) => {
                    setting_row(ui, "System proxy", Some(&format!("The environment sets {}.", proxy::redact(&p))), |_| {});
                }
                (None, false) => {
                    setting_row(ui, "System proxy", Some("No HTTPS_PROXY or ALL_PROXY is set, so BitChord connects directly."), |_| {});
                }
            }
        }
        Setting::Custom(_) => {
            divider(ui);
            // The address, its Save and the note are the Proxy row's unit in a search.
            if filter_show(ui, "Proxy custom address save password secret store") {
                ui.add_space(12.0);
                super::text_field(ui, "Address", &mut app.proxy_url, false, "http://127.0.0.1:8080 or socks5://user:pass@host:1080");
                ui.add_space(10.0);
                let custom = Setting::Custom(app.proxy_url.trim().to_owned());
                let saved = app.proxy_saved == custom;
                let mut save = false;
                ui.horizontal(|ui| {
                    save = pill(ui, if saved { "Saved" } else { "Save" }, None, !saved).clicked() && !saved;
                    ui.add_space(8.0);
                    ui.label(RichText::new(format!("A password in the address is kept in {}.", super::secret_store())).font(theme::regular(12.5)).color(theme::text_dim()));
                });
                if save {
                    match proxy::save(app.backend.data_dir(), &custom) {
                        Ok(()) => {
                            app.proxy_saved = custom;
                            app.proxy_error = None;
                        }
                        Err(e) => app.proxy_error = Some(format!("{e:#}")),
                    }
                }
                ui.add_space(12.0);
            }
        }
        Setting::Off => {}
    }
    if let Some(e) = &app.proxy_error
        && filter_show(ui, "proxy error didn't connect save")
    {
        ui.label(RichText::new(e).font(theme::regular(12.5)).color(theme::RED));
        ui.add_space(8.0);
    }
    divider(ui);
    let result = app.proxy_test.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let desc = match &result {
        Some(Some((_, msg))) => msg.clone(),
        Some(None) => "Checking…".to_owned(),
        None => "Checks that YouTube Music answers through this setting.".to_owned(),
    };
    setting_row(ui, "Test connection", Some(&desc), |ui| {
        if matches!(result, Some(None)) {
            ui.spinner();
        } else if pill(ui, "Test", None, false).clicked() {
            let s = match &app.proxy_mode {
                Setting::Custom(_) => Setting::Custom(app.proxy_url.trim().to_owned()),
                other => other.clone(),
            };
            let (slot, b) = (app.proxy_test.clone(), app.backend.clone());
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(None);
            app.backend.spawn(async move {
                let out = match proxy::test(&s).await {
                    Ok(t) => (true, format!("Working: YouTube Music answered in {} ms.", t.as_millis())),
                    Err(e) => (false, format!("Didn't connect: {e:#}")),
                };
                *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Some(out));
                b.wake();
            });
        }
    });
    if app.proxy_saved != *proxy::active() {
        divider(ui);
        let mut restart = false;
        setting_row(ui, "Restart to apply", Some("The new proxy setting is used from the next start."), |ui| {
            restart = pill(ui, "Restart now", None, true).clicked();
        });
        if restart {
            app.restart(ui.ctx());
        }
    }
}

/// The font setting: the theme's own, a bundled face, or one installed on this PC.
/// Returns the new choice ("" for the theme's).
fn font_picker(ui: &mut Ui) -> Option<String> {
    let current = theme::font_choice();
    let btn = dropdown_button(ui, if current.is_empty() { "Theme's font" } else { &current }, 220.0, "Font");
    let just_opened = btn.clicked();
    let mut picked = None;
    egui::Popup::menu(&btn).show(|ui| {
        ui.set_width(220.0);
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
            ui.add_space(4.0);
            let mut row = |ui: &mut Ui, label: &str, value: &str| {
                let on = current.eq_ignore_ascii_case(value);
                let r = option_row(ui, label, on);
                if on && just_opened {
                    r.scroll_to_me(Some(egui::Align::Center));
                }
                if r.clicked() {
                    picked = Some(value.to_owned());
                    ui.close();
                }
            };
            row(ui, "Theme's font", "");
            for name in theme::BUNDLED_FONTS {
                row(ui, name, name);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.label(RichText::new("Installed on this computer").font(theme::semibold(12.0)).color(theme::text_faint()));
            });
            ui.add_space(4.0);
            let ctx = ui.ctx().clone();
            match theme::installed_fonts(move || ctx.request_repaint()) {
                Some(fonts) => {
                    for f in fonts {
                        row(ui, &f.name, &f.name);
                    }
                }
                None => {
                    ui.horizontal(|ui| {
                        ui.add_space(12.0);
                        ui.label(RichText::new("Looking for fonts…").font(theme::regular(13.0)).color(theme::text_dim()));
                    });
                }
            }
            ui.add_space(4.0);
        });
    });
    picked.filter(|p| *p != current)
}

fn output_device_picker(app: &mut App, ui: &mut Ui) {
    let default_label = super::system_device_label();
    let current = match &app.output_device {
        None => default_label.to_owned(),
        Some((id, name)) => match app.output_devices.iter().find(|d| d.id == *id) {
            Some(d) => d.name.clone(),
            None if app.output_devices.is_empty() => name.clone(),
            None => format!("{name} (not connected)"),
        },
    };
    let btn = dropdown_button(ui, &current, 210.0, "Output device");
    // Listed when opened, so a device that just connected shows up.
    if btn.clicked() || app.output_devices.is_empty() {
        app.output_devices = crate::audio::output_devices();
    }
    let mut pick: Option<Option<(String, String)>> = None;
    egui::Popup::menu(&btn).show(|ui| {
        ui.set_width(340.0);
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            ui.add_space(4.0);
            if option_row(ui, default_label, app.output_device.is_none()).clicked() {
                pick = Some(None);
                ui.close();
            }
            for d in &app.output_devices {
                if option_row(ui, &d.name, app.output_device.as_ref().is_some_and(|(id, _)| *id == d.id)).clicked() {
                    pick = Some(Some((d.id.clone(), d.name.clone())));
                    ui.close();
                }
            }
            ui.add_space(4.0);
        });
    });
    if let Some(pick) = pick {
        app.apply_output_device(pick);
    }
}

/// Volume normalization's description: what the levels do, and what it does to the song playing.
fn normalization_desc(app: &App) -> String {
    use crate::audio::Normalize;
    let what = match app.normalize {
        Normalize::Off => return "Songs play as loud as they were made. Normal brings them all to the same level, Quiet to a lower one, and Loud to a boosted target.".to_owned(),
        Normalize::Normal => "Songs play at the same level: loud ones turned down, as on YouTube Music (-14 LUFS), and quiet ones up by as much as 6 dB.",
        Normalize::Quiet => "Songs play at the same, lower level (-19 LUFS): loud ones turned down further, so quiet ones rarely need turning up.",
        Normalize::Loud => "Songs play at a louder target (-11 LUFS): ideal for laptop speakers or noisy listening environments.",
    };
    match (app.current().is_some(), super::shell::normalization_note(app)) {
        (true, Some(note)) => format!("{what} This song: {note}."),
        _ => what.to_owned(),
    }
}

/// A dropdown's closed state: the chosen value and a chevron on a glass pill.
pub(super) fn dropdown_button(ui: &mut Ui, value: &str, width: f32, name: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 36.0), Sense::click());
    let resp = widgets::named(resp, name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || open, 0.12);
    ui.painter().rect_filled(rect, 10.0, theme::glass(0.08 + 0.05 * h));
    widgets::text_at(ui, pos2(rect.left() + 14.0, rect.center().y - 9.0), value, theme::regular(14.0), theme::text(), rect.width() - 44.0);
    let glyph = if open { theme::icon::CHEVRON_UP } else { theme::icon::CHEVRON_DOWN };
    widgets::icon_at(ui, pos2(rect.right() - 18.0, rect.center().y), glyph, 15.0, theme::lerp_color(theme::text_dim(), theme::text(), h));
    resp
}

/// A dropdown option: hover glass, and a check on the chosen one.
pub(super) fn option_row(ui: &mut Ui, label: &str, selected: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    let resp = widgets::named(resp, label).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
    if h > 0.0 || selected {
        ui.painter().rect_filled(rect, 8.0, theme::glass(0.05 * selected as u8 as f32 + 0.08 * h));
    }
    let font = if selected { theme::semibold(14.0) } else { theme::regular(14.0) };
    widgets::text_at(ui, pos2(rect.left() + 12.0, rect.center().y - 9.0), label, font, theme::text(), rect.width() - 44.0);
    if selected {
        widgets::icon_at(ui, pos2(rect.right() - 16.0, rect.center().y), theme::icon::CHECK, 15.0, theme::text());
    }
    resp
}

/// 12345 -> "12,345".
pub(super) fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Small heading above a settings card, with an optional value on the right.
pub(super) fn section_label(ui: &mut Ui, title: &str, value: Option<&str>) {
    ui.add_space(30.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
    ui.painter().text(pos2(rect.left() + 2.0, rect.center().y), Align2::LEFT_CENTER, title, theme::bold(17.0), theme::text());
    if let Some(v) = value {
        ui.painter().text(pos2(rect.right() - 2.0, rect.center().y), Align2::RIGHT_CENTER, v, theme::semibold(13.0), theme::text_dim());
    }
    ui.add_space(10.0);
}

pub(super) fn settings_card(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    settings_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        body(ui);
    });
}

fn settings_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(theme::glass(0.06))
        .stroke(egui::Stroke::new(1.0, theme::glass(0.05)))
        .corner_radius(theme::panel_radius())
        .inner_margin(egui::Margin::symmetric(20, 6))
}

/// The value beside a section's heading: in a search, the category it's in.
fn settings_value(value: Option<&str>) -> Option<String> {
    FILTER.with_borrow(|f| if f.words.is_empty() { value.map(str::to_owned) } else { Some(f.tab.to_owned()) })
}

/// A section of Settings: its heading, a line about it, and a card of rows. In a search
/// it shows only the rows that match, and nothing at all if none do.
pub(super) fn settings_section(ui: &mut Ui, title: &str, value: Option<&str>, note: Option<&str>, body: impl FnOnce(&mut Ui)) {
    if !filtering() {
        section_label(ui, title, value);
        if let Some(n) = note {
            ui.label(RichText::new(n).font(theme::regular(13.0)).color(theme::text_dim()));
            ui.add_space(12.0);
        }
        settings_card(ui, body);
        return;
    }
    FILTER.with_borrow_mut(|f| {
        f.section = title.to_owned();
        f.in_section = 0;
    });
    // In a child, for whether it had anything to show to decide if it takes up room.
    const HEADING: f32 = 60.0;
    let area = ui.available_rect_before_wrap();
    let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("settings-section", title)).max_rect(area).layout(egui::Layout::top_down(egui::Align::Min)));
    child.add_space(HEADING);
    let mut card = settings_frame().begin(&mut child);
    let w = card.content_ui.available_width();
    card.content_ui.set_width(w);
    body(&mut card.content_ui);
    if FILTER.with_borrow(|f| f.in_section > 0) {
        card.end(&mut child);
        let heading = Rect::from_min_size(pos2(area.left(), area.top() + 30.0), vec2(area.width(), 20.0));
        ui.painter().text(pos2(heading.left() + 2.0, heading.center().y), Align2::LEFT_CENTER, title, theme::bold(17.0), theme::text());
        if let Some(v) = settings_value(value).filter(|v| *v != title) {
            ui.painter().text(pos2(heading.right() - 2.0, heading.center().y), Align2::RIGHT_CENTER, v, theme::semibold(13.0), theme::text_dim());
        }
        ui.advance_cursor_after_rect(child.min_rect());
    }
}

/// A settings row: title and description on the left, the control on the right. A search
/// that doesn't find it leaves it out.
pub(super) fn setting_row(ui: &mut Ui, title: &str, desc: Option<&str>, control: impl FnOnce(&mut Ui)) {
    if !filter_show(ui, &format!("{title} {}", desc.unwrap_or_default())) {
        return;
    }
    setting_row_shown(ui, title, desc, 210.0, control);
}

/// A settings row whose controls take `control_w` rather than one control's 230, for a
/// dropdown with a switch beside it (Discord's card lines).
pub(super) fn setting_row_wide(ui: &mut Ui, title: &str, desc: Option<&str>, control_w: f32, control: impl FnOnce(&mut Ui)) {
    if !filter_show(ui, &format!("{title} {}", desc.unwrap_or_default())) {
        return;
    }
    setting_row_shown(ui, title, desc, control_w, control);
}

/// The row itself, without the filter check: for a block that's gated as one unit — a row
/// and the widgets that belong to it show together or not at all.
fn setting_row_shown(ui: &mut Ui, title: &str, desc: Option<&str>, control_w: f32, control: impl FnOnce(&mut Ui)) {
    let w = ui.available_width();
    let stacked = w < control_w + 220.0;
    let text_w = if stacked { w } else { (w - control_w - 20.0).max(200.0) };
    let title_g = widgets::galley(ui, title, theme::semibold(14.5), theme::text(), text_w);
    // Up to three lines, and as many again for each line the description starts itself.
    let desc_g = desc.map(|d| widgets::galley_wrapped(ui, d, theme::regular(12.5), theme::text_dim(), text_w, 3 * (1 + d.matches('\n').count())));
    let text_h = title_g.size().y + desc_g.as_ref().map_or(0.0, |g| g.size().y + 3.0);
    let fade = if ui.is_enabled() { 1.0 } else { 0.45 };
    let title_h = title_g.size().y;
    if stacked {
        let ctl_h = 36.0;
        let (rect, _) = ui.allocate_exact_size(vec2(w, text_h + ctl_h + 26.0), Sense::hover());
        let top = rect.top() + 10.0;
        ui.painter().galley(pos2(rect.left(), top), title_g, theme::with_alpha(theme::text(), fade));
        if let Some(g) = desc_g {
            ui.painter().galley(pos2(rect.left(), top + title_h + 3.0), g, theme::with_alpha(theme::text_dim(), fade));
        }
        let ctl = Rect::from_min_max(pos2(rect.left(), top + text_h + 6.0), pos2(rect.right(), rect.bottom() - 8.0));
        let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(ctl).layout(egui::Layout::right_to_left(egui::Align::Center)));
        control(&mut cui);
    } else {
        let h = (text_h + 26.0).max(58.0);
        let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
        let top = rect.center().y - text_h / 2.0;
        ui.painter().galley(pos2(rect.left(), top), title_g, theme::with_alpha(theme::text(), fade));
        if let Some(g) = desc_g {
            ui.painter().galley(pos2(rect.left(), top + title_h + 3.0), g, theme::with_alpha(theme::text_dim(), fade));
        }
        let ctl = Rect::from_min_max(pos2(rect.left() + text_w + 20.0, rect.top()), rect.max);
        let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(ctl).layout(egui::Layout::right_to_left(egui::Align::Center)));
        control(&mut cui);
    }
}

pub(super) fn divider(ui: &mut Ui) {
    // A search has rows left out: each one it shows draws its own.
    if !filtering() {
        divider_line(ui);
    }
}

/// A settings row that opens somewhere else: the whole row is the button, with a
/// chevron on the right. A search that doesn't find it leaves it out.
pub(super) fn open_row(ui: &mut Ui, title: &str, desc: &str) -> bool {
    if !filter_show(ui, &format!("{title} {desc}")) {
        return false;
    }
    let w = ui.available_width();
    let text_w = (w - 230.0).max(200.0);
    let title_g = widgets::galley(ui, title, theme::semibold(14.5), theme::text(), text_w);
    let desc_g = widgets::galley_wrapped(ui, desc, theme::regular(12.5), theme::text_dim(), text_w, 3);
    let text_h = title_g.size().y + desc_g.size().y + 3.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, (text_h + 26.0).max(58.0)), Sense::click());
    let resp = named(resp, title).on_hover_cursor(egui::CursorIcon::PointingHand);
    let top = rect.center().y - text_h / 2.0;
    let title_h = title_g.size().y;
    ui.painter().galley(pos2(rect.left(), top), title_g, theme::text());
    ui.painter().galley(pos2(rect.left(), top + title_h + 3.0), desc_g, theme::text_dim());
    widgets::icon_at(ui, pos2(rect.right() - 8.0, rect.center().y), icon::CHEVRON_RIGHT, 16.0, theme::text_faint());
    resp.clicked()
}

fn divider_line(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme::glass(0.07));
}

/// On/off switch tinted with the accent.
pub(super) fn toggle(ui: &mut Ui, on: &mut bool, name: &str) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(44.0, 26.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let value = *on;
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), value, name));
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let t = theme::anim_bool(ui.ctx(), resp.id.with("t"), value, 0.16);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    let fade = if ui.is_enabled() { 1.0 } else { 0.4 };
    let off = theme::glass(0.16 + 0.06 * h);
    ui.painter().rect_filled(rect, 13.0, theme::with_alpha(theme::lerp_color(off, accent, t), fade));
    let knob = pos2(egui::lerp(rect.left() + 13.0..=rect.right() - 13.0, t), rect.center().y);
    ui.painter().circle_filled(knob + vec2(0.0, 1.0), 10.0, theme::shade(0.25 * fade));
    ui.painter().circle_filled(knob, 10.0, theme::with_alpha(Color32::WHITE, fade));
    resp
}

/// Whole seconds on a track like the volume slider's, with the ends labelled and the
/// value beside it: click or drag to set (scrolling over it scrolls the page).
fn seconds_slider(ui: &mut Ui, v: &mut u32, range: std::ops::RangeInclusive<u32>, name: &str) -> egui::Response {
    let mut f = *v as f32;
    let resp = step_slider(ui, &mut f, (*range.start() as f32, *range.end() as f32, 1.0), None, |v| format!("{v} s"), name);
    *v = f as u32;
    resp
}

/// A slider over `lo..=hi` in steps of `step`, for a settings row: the value, then the
/// track between its ends. It fills from `from` (`lo` when none) to the knob.
fn step_slider(ui: &mut Ui, v: &mut f32, (lo, hi, step): (f32, f32, f32), from: Option<f32>, text: impl Fn(f32) -> String, name: &str) -> egui::Response {
    let label = |ui: &mut Ui, text: String, w: Option<f32>, font: egui::FontId, color: Color32| {
        let g = widgets::galley(ui, &text, font, color, 60.0);
        let (rect, _) = ui.allocate_exact_size(vec2(w.unwrap_or(g.size().x), 26.0), Sense::hover());
        ui.painter().galley(pos2(rect.right() - g.size().x, rect.center().y - g.size().y / 2.0), g, color);
    };
    label(ui, text(*v), Some(40.0), theme::semibold(13.0), theme::text());
    ui.add_space(6.0);
    label(ui, text(hi), None, theme::regular(12.0), theme::text_dim());
    let resp = slider_track(ui, v, (lo, hi, step), from, 170.0, name);
    label(ui, text(lo), None, theme::regular(12.0), theme::text_dim());
    resp
}

/// Just the track and knob of a step slider, `width` wide.
pub(super) fn slider_track(ui: &mut Ui, v: &mut f32, (lo, hi, step): (f32, f32, f32), from: Option<f32>, width: f32, name: &str) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click_and_drag());
    let track = Rect::from_center_size(rect.center(), vec2(rect.width() - 16.0, 4.0));
    let old = *v;
    if let Some(p) = resp.interact_pointer_pos()
        && (resp.dragged() || resp.clicked())
    {
        let t = ((p.x - track.left()) / track.width()).clamp(0.0, 1.0);
        *v = (((lo + t * (hi - lo)) / step).round() * step).clamp(lo, hi);
    }
    if *v != old {
        resp.mark_changed();
    }
    let value = *v;
    resp.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), value as f64, name));
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || resp.dragged(), 0.12);
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    let x = |v: f32| egui::lerp(track.left()..=track.right(), (v - lo) / (hi - lo));
    let knob = pos2(x(value), track.center().y);
    let from = x(from.unwrap_or(lo));
    ui.painter().rect_filled(track, 2.0, theme::glass(0.15));
    ui.painter().rect_filled(Rect::from_min_max(pos2(from.min(knob.x), track.min.y), pos2(from.max(knob.x), track.max.y)), 2.0, accent);
    ui.painter().circle_filled(knob + vec2(0.0, 1.0), 7.0 + h, theme::shade(0.25));
    ui.painter().circle_filled(knob, 7.0 + h, Color32::WHITE);
    resp
}

/// Draw a key cap whose right edge is at `right`; returns its left edge.
pub(super) fn keycap(ui: &Ui, right: egui::Pos2, key: &str) -> f32 {
    let g = widgets::galley(ui, key, theme::semibold(12.5), theme::text(), 200.0);
    let size = vec2((g.size().x + 18.0).max(30.0), 26.0);
    let rect = Rect::from_min_size(pos2(right.x - size.x, right.y - size.y / 2.0), size);
    ui.painter().rect_filled(rect, 7.0, theme::glass(0.08));
    ui.painter().rect_stroke(rect, 7.0, egui::Stroke::new(1.0, theme::glass(0.12)), egui::StrokeKind::Inside);
    ui.painter().rect_filled(Rect::from_min_max(pos2(rect.left() + 2.0, rect.bottom() - 2.0), pos2(rect.right() - 2.0, rect.bottom())), 2.0, theme::shade(0.25));
    ui.painter().galley(rect.center() - g.size() / 2.0, g, theme::text());
    rect.left()
}

