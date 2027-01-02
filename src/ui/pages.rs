//! Page bodies. Every page fades and slides in when navigated to.

use std::collections::HashSet;
use std::sync::atomic::Ordering;

use egui::{Align2, Color32, Rect, RichText, Sense, Ui, Vec2, pos2, vec2};

use super::row_drag;
use super::widgets::{self, RowOpts, card, chip, h_scroll, named, paint_cover, pill, shelf_header, shelf_header_ext, track_row, video_card};
use super::{Action, App, HomeRows, LibTab, Page, Selection};
use crate::backend::{PlaylistSort, compact};
use crate::model::{Card, ShelfKind, Target, Track};
use crate::theme::{self, icon};

const CARD: f32 = 180.0;

/// How many tiles Apple fits across a feed row at this content width. The site
/// measures from its own viewport, which includes the navigation column this page
/// already sits past.
fn feed_columns(width: f32, square: bool) -> usize {
    let viewport = width + 260.0;
    match square {
        true if viewport < 1260.0 => 4,
        true if viewport < 1580.0 => 5,
        true => 6,
        false if viewport < 1260.0 => 2,
        false if viewport < 1580.0 => 3,
        false => 4,
    }
}

/// One tile of an Apple feed row: a share of the content on wide windows (the
/// site's own breakpoints), and below them as many whole tiles as the width
/// holds. The site's fixed narrow tile left a stub of the next card hanging off
/// the edge, with room for a whole one beside it; tiling leaves neither.
fn feed_tile(ui: &Ui, square: bool) -> f32 {
    let width = ui.available_width();
    let min = if square { 144.0 } else { 240.0 };
    if width >= 1024.0 {
        let cols = feed_columns(width, square);
        return ((width - 20.0 * (cols - 1) as f32) / cols as f32).max(min);
    }
    let cols = (((width + 20.0) / (min + 20.0)).floor() as usize).max(1);
    (width - 20.0 * (cols - 1) as f32) / cols as f32
}

pub fn page(app: &mut App, ui: &mut Ui, now: f64) {
    let t = theme::ease_out(((now - app.page_changed) / 0.32) as f32);
    if t < 1.0 {
        // The fade-in finishes even when nothing else is drawing frames.
        ui.ctx().request_repaint();
    }
    ui.set_opacity(0.15 + 0.85 * t);
    let page = app.page.clone();
    // Each page (each album, each search) keeps its own scroll position.
    let mut area = egui::ScrollArea::vertical().id_salt(("page", &page)).auto_shrink(false);
    // At the window's right edge: clear of where it resizes the window.
    ui.spacing_mut().scroll.bar_outer_margin += super::titlebar::edge_inset();
    // And below the window buttons at the top right, which its strip would cross.
    let outer = ui.max_rect();
    let bar_top = super::titlebar::buttons_rect(ui.ctx()).map_or(0.0, |b| b.height());
    area = area.scroll_bar_rect(Rect::from_min_max(pos2(outer.left(), outer.top() + bar_top), outer.max));
    // Dev hook: YTM_SCROLL=<px> pins the page scroll, for screenshots of lower sections.
    if let Some(y) = super::dev_var("YTM_SCROLL").and_then(|v| v.parse::<f32>().ok()) {
        area = area.vertical_scroll_offset(y);
    }
    // Settings manages its own scrolling, so its list of categories stays put while one
    // of them scrolls.
    if page == Page::Settings {
        settings(app, ui);
        return;
    }
    let out = area.show(ui, |ui| {
        ui.set_max_width((ui.available_width() - 20.0).max(0.0));
        ui.add_space(18.0 * (1.0 - t));
        match &page {
            Page::Home => home(app, ui, now),
            Page::New => new(app, ui, now),
            Page::Mood(p) => mood(app, ui, p, now),
            Page::Search(q) => search(app, ui, q, now),
            Page::Album(id) | Page::Playlist(id) => collection(app, ui, id, now),
            Page::Artist(id) => artist(app, ui, id, now),
            Page::ArtistShelf { artist, title } => artist_shelf(app, ui, artist, title, now),
            Page::Library(tab) => library(app, ui, *tab, now),
            Page::Downloads => downloads(app, ui, now),
            Page::Settings => {}
            Page::Transfer => super::transfer::page(app, ui, now),
            Page::Jam => super::jam::page(app, ui),
        }
        // Room to scroll the last rows clear of the player's frosted strip.
        ui.add_space(96.0);
    });
    selection_bar(app, ui.ctx(), &page, out.inner_rect);
    // Infinite scroll on home: fetch the next shelves when nearing the bottom.
    if page == Page::Home {
        let remaining = out.content_size.y - (out.state.clamped_offset().y + out.inner_rect.height());
        if let Some(h) = &mut app.home {
            // A failed fetch reports nothing (it's a quiet request): allow a retry later.
            if h.loading_more.is_some_and(|t| now - t > 20.0) {
                h.loading_more = None;
            }
            if remaining < 700.0 && h.loading_more.is_none()
                && let Some(token) = h.continuation.clone()
            {
                h.loading_more = Some(now);
                app.backend.request(crate::backend::Req::HomeMore(token));
            }
        }
    }
}

/// What every song row needs from the app, gathered once per frame.
pub(super) struct Rows {
    current: Option<String>,
    playing: bool,
    accent: Color32,
    now: f64,
    hide_explicit: bool,
}

impl Rows {
    pub(super) fn new(app: &App, now: f64) -> Self {
        Self {
            current: app.current_id().map(str::to_owned),
            playing: app.audio.status.playing.load(Ordering::Relaxed),
            accent: app.accent_color(),
            now,
            hide_explicit: app.hide_explicit,
        }
    }

    /// `t` is listed: it isn't an explicit song while those are hidden.
    pub(super) fn shows(&self, t: &Track) -> bool {
        !(self.hide_explicit && t.explicit)
    }

    pub(super) fn opts(&self, liked: &HashSet<String>, t: &Track, number: Option<usize>, show_album: bool) -> RowOpts {
        RowOpts {
            number,
            rank: false,
            show_album,
            current: self.current.as_deref() == Some(t.id.as_str()),
            playing: self.playing,
            accent: self.accent,
            time: self.now,
            liked: liked.contains(&t.id),
            added_by: None,
            pick: false,
            selected: None,
            remove: None,
            hide_duration_hover: false,
        }
    }
}

/// A page's data hasn't arrived: shimmering placeholders while it loads, a retry if the
/// request failed.
fn placeholder(app: &mut App, ui: &mut Ui, now: f64, rows: usize, card: f32) {
    if app.load_failed {
        ui.add_space(40.0);
        ui.label(RichText::new("Couldn't load this page").color(theme::text_dim()));
        ui.add_space(12.0);
        if pill(ui, "Try again", None, false).clicked() {
            app.refresh();
        }
    } else {
        widgets::skeleton(ui, now, rows, card);
    }
}

/// What a collection header's round buttons draw: a font glyph, or the three dots.
enum CircleGlyph {
    Char(char),
    More,
}

/// A round glass action on a collection header (shuffle, search, more).
fn circle_action(ui: &mut Ui, glyph: CircleGlyph, name: &str, active: bool) -> egui::Response {
    // Same 38 px height as the Play pill beside it, so the row shares one centre line.
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(38.0), Sense::click());
    let resp = named(resp, name).on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || open, 0.15);
    let press = if resp.is_pointer_button_down_on() { 18.3 } else { 19.0 };
    ui.painter().circle_filled(rect.center(), press, theme::glass(0.10 + 0.09 * h));
    let color = theme::lerp_color(theme::text_dim(), theme::text(), h.max(active as u8 as f32));
    match glyph {
        CircleGlyph::Char(g) => widgets::icon_at(ui, rect.center(), g, 16.0, color),
        CircleGlyph::More => {
            for i in -1..=1 {
                ui.painter().circle_filled(rect.center() + vec2(i as f32 * 5.2, 0.0), 1.8, color);
            }
        }
    }
    resp
}

/// A page's main Play button. Shows Pause while this page's album / playlist / artist
/// is playing, and toggles instead of restarting when it's already loaded.
fn play_pill(ui: &mut Ui, acts: &mut Vec<Action>, target: &Target, tracks: &[Track], order: Option<&[usize]>) {
    let active = widgets::active_state(ui, target);
    let (label, glyph) = if active == Some(true) { ("Pause", icon::PAUSE) } else { ("Play", icon::PLAY) };
    if pill(ui, label, Some(glyph), true).clicked() {
        if active.is_some() {
            acts.push(Action::TogglePlay);
        } else if !tracks.is_empty() {
            // All of it from the top, in the order it's sorted.
            let plays = match order {
                Some(o) => o.iter().map(|&i| tracks[i].clone()).collect(),
                None => tracks.to_vec(),
            };
            acts.push(Action::Play(plays, 0));
        }
    }
}

fn card_row(ui: &mut Ui, id: &str, title: &str, cards: &[Card], acts: &mut Vec<Action>) {
    if cards.is_empty() {
        return;
    }
    reveal(ui, id, |ui| {
        let (l, r) = shelf_header(ui, title, None, None, widgets::shelf_overflows(ui, id));
        let nudge = r as i32 - l as i32;
        let tile = feed_tile(ui, true);
        h_scroll(ui, id, nudge, cards.len(), tile, 20.0, |ui| {
            ui.spacing_mut().item_spacing.x = 20.0;
            for c in cards {
                card(ui, c, tile, false, None, acts);
            }
        });
    });
}

/// A shelf of Mochy's concert cards: video frames a little wider than tall, the
/// title and who it's by over a scrim at the top. Empty shelves leave no gap.
fn video_row(ui: &mut Ui, id: &str, title: &str, cards: &[Card], acts: &mut Vec<Action>) {
    if cards.is_empty() {
        return;
    }
    reveal(ui, id, |ui| {
        let (l, r) = shelf_header(ui, title, None, None, widgets::shelf_overflows(ui, id));
        let nudge = r as i32 - l as i32;
        // four across a wide window, the frames keeping the phone card's proportions;
        // on a narrower one, fewer and wider rather than a frame cut off at the edge
        let width = ui.available_width();
        let mut cols = 4.0;
        while cols > 1.0 && (width - 20.0 * (cols - 1.0)) / cols < 240.0 {
            cols -= 1.0;
        }
        let tile = ((width - 20.0 * (cols - 1.0)) / cols).min(330.0).min((width - 40.0).max(1.0));
        h_scroll(ui, id, nudge, cards.len(), tile, 20.0, |ui| {
            ui.spacing_mut().item_spacing.x = 20.0;
            for c in cards {
                video_card(ui, c, tile, acts);
            }
        });
    });
}

/// A shelf's first appearance on screen: it fades in over half a second, the way
/// Mochy's TV rows reveal as the list carries them in — rows rise out of the page
/// instead of sitting there. Once it's played, it stays.
fn reveal(ui: &mut Ui, id: &str, body: impl FnOnce(&mut Ui)) {
    let vid = egui::Id::unique(("shelf-reveal", id));
    let now = ui.ctx().input(|i| i.time);
    // anything at or above the view's bottom edge has been reached; below the
    // fold, a shelf keeps still until the scroll brings it in
    let top = ui.cursor().top();
    let on_screen = top <= ui.clip_rect().bottom();
    let mut start = ui.ctx().data(|d| d.get_temp::<f64>(vid)).unwrap_or(f64::INFINITY);
    if start.is_infinite() && on_screen {
        start = now;
    }
    let t = if start.is_finite() { (((now - start) / 0.45) as f32).clamp(0.0, 1.0) } else { 0.0 };
    if t < 1.0 {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    }
    // re-set every frame: temp data dies two frames after its last write
    ui.ctx().data_mut(|d| d.insert_temp(vid, start));
    let te = theme::ease_out(t);
    ui.scope(|ui| {
        ui.set_opacity(0.05 + 0.95 * te);
        body(ui);
    });
}

/// A card shelf with a Show all on its header (`all`: there is more where this came
/// from, and `open` asks for it). The arrows stay: the shelf still scrolls sideways.
fn card_row_all(ui: &mut Ui, id: &str, title: &str, cards: &[Card], all: bool, acts: &mut Vec<Action>, open: impl FnOnce() -> Action) {
    if cards.is_empty() {
        return;
    }
    let (l, r, show_all) = widgets::shelf_header_ext(ui, title, None, None, widgets::shelf_overflows(ui, id), all);
    if show_all {
        acts.push(open());
    }
    let nudge = r as i32 - l as i32;
    let tile = feed_tile(ui, true);
    h_scroll(ui, id, nudge, cards.len(), tile, 20.0, |ui| {
        ui.spacing_mut().item_spacing.x = 20.0;
        for c in cards {
            card(ui, c, tile, false, None, acts);
        }
    });
}

/// Songs laid out in columns of `rows`, scrolling sideways (Quick picks). Clicking a
/// song starts its radio. Returns whether the arrows reached the end.
#[allow(clippy::too_many_arguments)]
fn song_grid(ui: &mut Ui, rows_ctx: &Rows, liked: &HashSet<String>, acts: &mut Vec<Action>, id: &str, title: &str, strap: Option<&str>, tracks: &[Track], rows: usize) -> bool {
    let (l, r) = shelf_header(ui, title, strap, None, widgets::shelf_overflows(ui, id));
    let nudge = r as i32 - l as i32;
    let col_w = feed_tile(ui, false);
    let tracks: Vec<&Track> = tracks.iter().filter(|t| rows_ctx.shows(t)).collect();
    let mut picked = None;
    let (_, reached_end) = h_scroll(ui, id, nudge, tracks.len().div_ceil(rows.max(1)), col_w, 20.0, |ui| {
        ui.spacing_mut().item_spacing.x = 20.0;
        for (c, col) in tracks.chunks(rows.max(1)).enumerate() {
            ui.allocate_ui(vec2(col_w, rows as f32 * 60.0), |ui| {
                ui.set_width(col_w);
                ui.vertical(|ui| {
                    for (i, t) in col.iter().enumerate() {
                        let o = rows_ctx.opts(liked, t, None, false);
                        if track_row(ui, t, &o, acts).clicked() {
                            picked = Some(c * rows + i);
                        }
                    }
                });
            });
        }
    });
    if let Some(i) = picked {
        acts.push(Action::Radio(Track::clone(tracks[i])));
    }
    reached_end
}

/// Where a song list lives: the page its selection belongs to, and whether it's your own
/// playlist (so songs can be taken out of it).
struct ListCtx<'a> {
    sel: &'a mut Selection,
    page: &'a Page,
    own: bool,
    /// When `Some(playlist_id)`, dragging rows within the list rearranges the playlist.
    reorder: Option<&'a str>,
}

/// A long song list; only the rows on screen are built. Clicking one plays `tracks` from it,
/// or picks it while selecting: Ctrl-click picks one song, Shift-click a run of them.
#[allow(clippy::too_many_arguments)]
fn list(ui: &mut Ui, rows: &Rows, liked: &HashSet<String>, tracks: &[Track], order: Option<&[usize]>, show_album: bool, number: impl Fn(usize, &Track) -> Option<usize>, cx: ListCtx, drag: &mut Option<row_drag::RowDrag>, drag_list: egui::Id, acts: &mut Vec<Action>) {
    let ListCtx { sel, page, own, reorder } = cx;
    let selecting = sel.on(page);
    let mods = ui.input(|i| i.modifiers);
    let top = ui.cursor().top();
    widgets::visible_rows(ui, order.map_or(tracks.len(), |o| o.len()), |ui, k| {
        let i = order.map_or(k, |o| o[k]);
        let t = &tracks[i];
        // Keyed on the song as well as the place: a song's open menu closes when the order
        // changes under it, instead of turning into another song's.
        ui.push_id(&t.id, |ui| {
            // Any song can be dragged onto a playlist in the sidebar.
            row_drag::grip(ui, drag, drag_list, i, t);
            let o = RowOpts {
                selected: selecting.then(|| sel.rows.contains(&i)),
                remove: own.then_some(i),
                ..rows.opts(liked, t, number(i, t), show_album)
            };
            if track_row(ui, t, &o, acts).clicked() {
                if selecting || mods.command || mods.shift {
                    // A run of picks is of the rows on show, in their order on screen.
                    sel.pick(page, i, mods.shift, order);
                } else if let Some(o) = order {
                    // What's on show plays, in its order.
                    let plays: Vec<Track> = o.iter().map(|&r| tracks[r].clone()).collect();
                    acts.push(Action::Play(plays, k));
                } else {
                    acts.push(Action::Play(tracks.to_vec(), i));
                }
            }
        });
    });
    if let Some(playlist_id) = reorder.filter(|_| !tracks.is_empty()) {
        let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
        let r_rows = row_drag::Rows { top, first: 0, lowest: 0, end: tracks.len(), accent, spaced: None };
        if let Some(d) = row_drag::feedback(ui, drag, drag_list, r_rows)
            && d.gap != d.from
            && d.gap != d.from + 1
        {
            acts.push(Action::PlaylistMove {
                playlist_id: playlist_id.to_owned(),
                from: d.from,
                gap: d.gap,
                id: d.id,
            });
        }
    } else {
        // These lists don't change order: a picked-up song is only carried out, onto a
        // playlist in the sidebar.
        row_drag::carry(ui, drag, drag_list);
    }
}

/// A list page's "Select" button: turns select mode on and off.
fn select_pill(ui: &mut Ui, sel: &mut Selection, page: &Page) {
    let on = sel.on(page);
    if pill(ui, if on { "Done" } else { "Select" }, Some(icon::LIST_CHECKS), false).clicked() {
        if on { sel.clear() } else { sel.start(page) }
    }
}

/// A list's Sort button, with its orders in a menu. Away while the list is still coming in.
fn sort_pill(ui: &mut Ui, sorts: &mut super::sorts::ListSorts, page: &Page, held: bool) {
    if let Some(list) = super::sorts::list_id(page) {
        sort_pill_list(ui, sorts, page, &list, held);
    }
}

/// The same Sort button for a list that isn't the page's only one (the Uploads page's
/// local music): the page's orders, kept under the list's own id.
fn sort_pill_list(ui: &mut Ui, sorts: &mut super::sorts::ListSorts, page: &Page, list: &str, held: bool) {
    if held {
        return;
    }
    let options = super::sorts::options(page);
    let now = sorts.sort(list);
    let label = match options.iter().find(|(s, _)| *s == now && now != super::sorts::Sort::Default) {
        Some((_, name)) => format!("Sort: {name}"),
        None => "Sort".to_owned(),
    };
    let resp = pill(ui, &label, None, false);
    egui::Popup::menu(&resp).show(|ui| {
        ui.set_width(190.0);
        ui.add_space(3.0);
        for (s, name) in options {
            if widgets::menu_choice(ui, name, s == now) {
                sorts.set_sort(list, s);
            }
        }
        ui.add_space(3.0);
    });
}

/// Your own playlist's Sort button: YouTube Music's orders, saved to the playlist as there,
/// which then loads again in the new order. Away while the list is still coming in.
fn saved_sort_pill(ui: &mut Ui, sorts: &mut super::sorts::ListSorts, id: &str, saved: &[PlaylistSort], busy: bool, sorting: bool, acts: &mut Vec<Action>) {
    // It comes in the order picked here: none of the app's own sorts on top.
    if sorts.sort(id) != super::sorts::Sort::Default {
        sorts.set_sort(id, super::sorts::Sort::Default);
    }
    // One sort at a time: what's ticked is stale until the playlist has loaded again.
    let label = match saved.iter().find(|s| s.on && !s.manual) {
        _ if sorting => "Sorting…".to_owned(),
        Some(s) => format!("Sort: {}", s.name),
        None => "Sort".to_owned(),
    };
    let resp = ui.add_enabled_ui(!busy, |ui| pill(ui, &label, None, false)).inner;
    egui::Popup::menu(&resp).show(|ui| {
        ui.set_width(190.0);
        ui.add_space(3.0);
        for s in saved {
            if widgets::menu_choice(ui, &s.name, s.on) && !s.on {
                acts.push(Action::SortPlaylist(id.to_owned(), s.actions.clone()));
            }
        }
        ui.add_space(3.0);
    });
}

/// The songs a page lists, and whether they're your own playlist's.
fn selectable<'a>(app: &'a App, page: &Page) -> Option<(&'a [Track], bool)> {
    match page {
        Page::Album(id) | Page::Playlist(id) => {
            app.opened(id).map(|o| &o.c).map(|c| (c.tracks.as_slice(), app.logged_in && c.owned && !c.is_album))
        }
        Page::Library(LibTab::Songs) => app.opened(super::LIKED_MUSIC).map(|o| (o.c.tracks.as_slice(), false)),
        Page::Library(LibTab::History) => app.history.as_deref().map(|h| (h, false)),
        Page::Library(LibTab::Uploads) => app.uploads.as_deref().map(|u| (u, false)),
        _ => None,
    }
}

/// While selecting: a bar floating over the bottom of the page with what to do with the picks.
fn selection_bar(app: &mut App, ctx: &egui::Context, page: &Page, area: Rect) {
    if !app.selection.on(page) {
        return;
    }
    let Some((tracks, own)) = selectable(app, page) else { return };
    let n = tracks.len();
    // In the order on screen.
    let order = super::sorts::list_id(page).and_then(|l| app.sorts.order(&l, tracks));
    let picked: Vec<Track> = match &order {
        Some(s) => s.iter().filter(|i| app.selection.rows.contains(i)).map(|&i| tracks[i].clone()).collect(),
        None => app.selection.rows.iter().filter_map(|&i| tracks.get(i).cloned()).collect(),
    };
    let all = !picked.is_empty() && picked.len() == n;
    let all_liked = !picked.is_empty() && picked.iter().all(|t| app.liked.contains(&t.id));
    // Labelled buttons when there's room, icons with tooltips when the window is narrow.
    let wide = area.width() > 820.0;
    let button = |ui: &mut Ui, label: &str, glyph: char, primary: bool| {
        if wide { pill(ui, label, Some(glyph), primary) } else { widgets::icon_button(ui, glyph, 18.0, label, false) }
    };
    let mut acts = Vec::new();
    let mut toggle_all = false;
    let mut done = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    egui::Area::new(egui::Id::unique("selection-bar"))
        .order(egui::Order::Foreground)
        .pivot(Align2::CENTER_BOTTOM)
        .fixed_pos(pos2(area.center().x, area.bottom() - 18.0))
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(theme::menu_fill())
                .corner_radius(14)
                .inner_margin(egui::Margin { left: 20, right: 10, top: 8, bottom: 8 })
                .shadow(egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: theme::shade(0.45) })
                .show(ui, |ui| {
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let count = if picked.is_empty() { "Select songs".to_owned() } else { format!("{} selected", picked.len()) };
                        ui.label(RichText::new(count).font(theme::semibold(14.0)).color(theme::text()));
                        ui.add_space(10.0);
                        if !picked.is_empty() {
                            if button(ui, "Add to playlist", icon::LIST_PLUS, true).clicked() {
                                acts.push(Action::AddToPlaylist(picked.clone()));
                            }
                            if own && button(ui, "Remove from playlist", icon::LIST_MINUS, false).clicked() {
                                acts.push(Action::RemoveFromPlaylist(app.selection.rows.iter().copied().collect()));
                            }
                            if button(ui, if all_liked { "Remove like" } else { "Like" }, icon::HEART, false).clicked() {
                                acts.push(Action::LikeMany(picked.clone(), !all_liked));
                            }
                            if button(ui, "Add to queue", icon::LIST_MUSIC, false).clicked() {
                                acts.extend(picked.iter().cloned().map(Action::Enqueue));
                            }
                            // Local songs have nothing to download: their file is already here.
                            let downloadable: Vec<Track> = picked.iter().filter(|t| !crate::local::is_local(&t.id)).cloned().collect();
                            if !downloadable.is_empty() && !matches!(page, Page::Downloads) && button(ui, "Download", icon::DOWNLOAD, false).clicked() {
                                acts.push(Action::DownloadMany(None, String::new(), Some(downloadable)));
                            }
                        }
                        toggle_all = button(ui, if all { "Select none" } else { "Select all" }, icon::LIST_CHECKS, false).clicked();
                        done |= widgets::icon_button(ui, icon::X, 18.0, "Done selecting", false).clicked();
                    });
                });
        });
    if toggle_all {
        let page = page.clone();
        app.selection.start(&page);
        if !all {
            app.selection.rows = (0..n).collect();
        }
    }
    if done || !acts.is_empty() {
        app.selection.clear();
    }
    app.actions.extend(acts);
}

// ------------------------------------------------------------------ home

fn home(app: &mut App, ui: &mut Ui, now: f64) {
    // No title of its own: the hero opens the page, the way Mochy's phone and TV
    // homes both do — the stage is the greeting.
    // A refresh keeps showing the current feed; the skeleton is only for an empty one.
    if app.home.as_ref().is_none_or(|h| app.home_loading && h.shelves.is_empty()) {
        placeholder(app, ui, now, 3, CARD);
        return;
    }
    let rows = Rows::new(app, now);
    // The hero that opens the page: what's playing, a roll, discoveries, playlists.
    super::hero::draw(app, ui, now);
    // The local rows and the recommendation rows, grown from what you play here,
    // dealt one against the other the way Mochy's home deals its categories between
    // its own rows — two of its own first, the releases after the first round of
    // recommendation rows.
    let reco = &app.reco.rows;
    let new_from = &app.reco.new_from;
    if app.home.as_ref().is_none_or(|h| h.shelves.is_empty()) && reco.is_empty() && new_from.is_empty() && app.home_rows.is_empty() {
        ui.add_space(40.0);
        ui.label(RichText::new("Nothing here yet").color(theme::text_dim()));
    }
    let show_shelf = |title: &str, hidden: &[String]| !hidden.iter().any(|h| h.eq_ignore_ascii_case(title));
    let mut section_names: Vec<String> = Vec::new();
    let hidden = &app.home_hidden;
    // Which local row is next: recently played and most played open the page, keep
    // listening and the forgotten favourites follow against the recommendation rows.
    let mut local = 0usize;
    for (i, r) in reco.iter().enumerate() {
        while local < if i == 0 { 2 } else { 1 } {
            local = draw_local_row(&app.home_rows, local, ui, &rows, &app.liked, &mut app.actions);
        }
        if i == 3 && !new_from.is_empty() {
            section_names.push("New from your artists".to_owned());
            if show_shelf("New from your artists", hidden) {
                card_row(ui, "reco-new", "New from your artists", new_from, &mut app.actions);
            }
        }
        let id = format!("reco-{i}-{}", r.title);
        section_names.push(r.title.clone());
        if show_shelf(&r.title, hidden) {
            reco_grid(ui, &rows, &app.liked, &mut app.actions, &id, r);
        }
    }
    while local < 4 {
        local = draw_local_row(&app.home_rows, local, ui, &rows, &app.liked, &mut app.actions);
    }
    if reco.len() < 3 && !new_from.is_empty() {
        section_names.push("New from your artists".to_owned());
        if show_shelf("New from your artists", hidden) {
            card_row(ui, "reco-new", "New from your artists", new_from, &mut app.actions);
        }
    }
    // From the community — playlists off the artists you play that aren't YouTube's
    // own — and the live shows and music videos of theirs, as Mochy's concert cards:
    // wide frames with the words laid over the top
    if !app.community.is_empty() {
        section_names.push("From the community".to_owned());
        if show_shelf("From the community", hidden) {
            video_row(ui, "local-community", "From the community", &app.community, &mut app.actions);
        }
    }
    if !app.live_shows.is_empty() {
        section_names.push("Live shows".to_owned());
        if show_shelf("Live shows", hidden) {
            video_row(ui, "local-live", "Live shows", &app.live_shows, &mut app.actions);
        }
    }
    if !app.videos_for_you.is_empty() {
        section_names.push("Music videos for you".to_owned());
        if show_shelf("Music videos for you", hidden) {
            video_row(ui, "local-videos", "Music videos for you", &app.videos_for_you, &mut app.actions);
        }
    }
    let Some(h) = &app.home else { return };
    let mut more_picks = None;
    let mut shelf_order: Vec<usize> = (0..h.shelves.len()).collect();
    if !app.home_order.is_empty() {
        shelf_order.sort_by_key(|&idx| {
            let t = &h.shelves[idx].title;
            app.home_order.iter().position(|n| n.eq_ignore_ascii_case(t)).unwrap_or(usize::MAX)
        });
    }
    for (pos, i) in shelf_order.into_iter().enumerate() {
        let s = &h.shelves[i];
        // "All time hits" after the first feed shelf, the way Mochy slots the charts in
        if pos == 1 && !app.all_time_hits.is_empty() {
            section_names.push("All time hits".to_owned());
            if show_shelf("All time hits", hidden) {
                card_row(ui, "local-hits", "All time hits", &app.all_time_hits, &mut app.actions);
            }
        }
        section_names.push(s.title.clone());
        if !show_shelf(&s.title, hidden) {
            continue;
        }
        let id = format!("home-{i}-{}", s.title);
        match &s.kind {
            ShelfKind::Cards(cards) => {
                let cards: Vec<&Card> = cards.iter().filter(|c| !matches!(&c.target, Target::Song(t) if !rows.shows(t))).collect();
                if cards.is_empty() {
                    continue;
                }
                let (strap, thumb) = if s.title == "Listen again" { (None, None) } else { (s.strapline.as_deref(), s.strap_thumb.as_deref()) };
                reveal(ui, &id, |ui| {
                    let (l, r) = shelf_header(ui, &s.title, strap, thumb, widgets::shelf_overflows(ui, &id));
                    let nudge = r as i32 - l as i32;
                    let tile = feed_tile(ui, true);
                    let acts = &mut app.actions;
                    let liked = &app.liked;
                    h_scroll(ui, &id, nudge, cards.len(), tile, 20.0, |ui| {
                        ui.spacing_mut().item_spacing.x = 20.0;
                        for c in cards {
                            let is_liked = matches!(&c.target, Target::Song(t) if liked.contains(&t.id));
                            card(ui, c, tile, is_liked, None, acts);
                        }
                    });
                });
            }
            ShelfKind::Songs { tracks, rows: n } => {
                let reached_end = song_grid(ui, &rows, &app.liked, &mut app.actions, &id, &s.title, s.strapline.as_deref(), tracks, *n);
                if s.title == "Quick picks" && reached_end && !h.picks_loading && !h.picks_expanded {
                    more_picks = tracks.last().map(|t| t.id.clone());
                }
            }
        }
    }
    let loading_more = h.loading_more.is_some();
    if let Some(seed) = more_picks
        && let Some(h) = &mut app.home
    {
        h.picks_loading = true;
        app.backend.request(crate::backend::Req::MoreQuickPicks(seed));
    }
    if loading_more {
        widgets::skeleton(ui, now, 1, CARD);
    }

    // Collapsible Home customization bar (hide/show and reorder shelves — issue #32).
    if !section_names.is_empty() {
        let mut unique: Vec<String> = Vec::new();
        for name in section_names {
            if !unique.iter().any(|u| u.eq_ignore_ascii_case(&name)) {
                unique.push(name);
            }
        }
        let shelf_titles: Vec<String> = app
            .home
            .as_ref()
            .map(|h| h.shelves.iter().map(|s| s.title.clone()).collect())
            .unwrap_or_default();

        ui.add_space(28.0);
        ui.horizontal(|ui| {
            let label = if app.home_customize_open { "▴ Done customizing home" } else { "▾ Customize home" };
            if pill(ui, label, None, app.home_customize_open).clicked() {
                app.home_customize_open = !app.home_customize_open;
            }
            if (!app.home_hidden.is_empty() || !app.home_order.is_empty())
                && pill(ui, "Reset home", None, false).clicked()
            {
                app.home_hidden.clear();
                app.home_order.clear();
            }
        });
        if app.home_customize_open {
            ui.add_space(10.0);
            egui::Frame::new()
                .fill(theme::surface_fill())
                .stroke(theme::glass_stroke())
                .corner_radius(12.0)
                .inner_margin(egui::Margin::symmetric(14, 12))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new("Hide any Home section, or reorder YouTube Music shelves. Built-in history sections stay pinned in place.")
                            .font(theme::regular(12.5))
                            .color(theme::text_dim()),
                    );
                    ui.add_space(8.0);
                    // Initialize editable order list with all current YTM shelf titles if empty or missing new ones.
                    let mut order: Vec<String> = app
                        .home_order
                        .iter()
                        .filter(|n| shelf_titles.iter().any(|t| t.eq_ignore_ascii_case(n)))
                        .cloned()
                        .collect();
                    for t in &shelf_titles {
                        if !order.iter().any(|n| n.eq_ignore_ascii_case(t)) {
                            order.push(t.clone());
                        }
                    }
                    let mut move_req: Option<(usize, isize)> = None;
                    for (idx, name) in unique.iter().enumerate() {
                        let is_hidden = app.home_hidden.iter().any(|h| h.eq_ignore_ascii_case(name));
                        let ord_pos = order.iter().position(|n| n.eq_ignore_ascii_case(name));
                        egui::Frame::new()
                            .fill(theme::glass(if is_hidden { 0.02 } else { 0.045 }))
                            .stroke(theme::glass_stroke())
                            .corner_radius(8.0)
                            .inner_margin(egui::Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if pill(ui, if is_hidden { "Show" } else { "Hide" }, None, is_hidden).clicked() {
                                            if is_hidden {
                                                app.home_hidden.retain(|h| !h.eq_ignore_ascii_case(name));
                                            } else {
                                                app.home_hidden.push(name.clone());
                                            }
                                        }
                                        if let Some(p) = ord_pos {
                                            if ui.add_enabled(p + 1 < order.len(), egui::Button::new("↓")).clicked() {
                                                move_req = Some((p, 1));
                                            }
                                            if ui.add_enabled(p > 0, egui::Button::new("↑")).clicked() {
                                                move_req = Some((p, -1));
                                            }
                                        } else {
                                            ui.label(
                                                RichText::new("Pinned")
                                                    .font(theme::regular(11.5))
                                                    .color(theme::text_faint()),
                                            );
                                        }
                                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(name)
                                                        .font(theme::regular(13.0))
                                                        .color(if is_hidden { theme::text_faint() } else { theme::text() }),
                                                )
                                                .truncate(),
                                            );
                                        });
                                    });
                                });
                            });
                        if idx + 1 < unique.len() {
                            ui.add_space(5.0);
                        }
                    }
                    if let Some((p, dir)) = move_req {
                        let q = (p as isize + dir).clamp(0, (order.len() - 1) as isize) as usize;
                        if p != q {
                            order.swap(p, q);
                            app.home_order = order;
                        }
                    }
                });
        }
    }
}

/// One of Home's local rows (the listening-history half): `which` — recently
/// played (0), most played (1), keep listening (2), the forgotten favourites (3).
/// Empty rows leave no gap: the count moves on either way. Returns the next row.
fn draw_local_row(hr: &HomeRows, which: usize, ui: &mut Ui, rows_ctx: &Rows, liked: &HashSet<String>, acts: &mut Vec<Action>) -> usize {
    match which {
        0 => card_row(ui, "local-recent", "Recently played", &hr.recently_played, acts),
        1 => {
            if !hr.most_played.is_empty() {
                ranked_grid(ui, rows_ctx, liked, acts, "local-most", "Most played", &hr.most_played);
            }
        }
        2 => card_row(ui, "local-keep", "Keep listening", &hr.keep, acts),
        _ => {
            if !hr.forgotten.is_empty() {
                song_grid(ui, rows_ctx, liked, acts, "local-forgotten", "Don't forget these songs", None, &hr.forgotten, 3);
            }
        }
    }
    which + 1
}

/// "Most played", each song with its rank in front of it — Mochy's HomeTrackGrid.
fn ranked_grid(ui: &mut Ui, rows_ctx: &Rows, liked: &HashSet<String>, acts: &mut Vec<Action>, id: &str, title: &str, tracks: &[Track]) {
    reveal(ui, id, |ui| {
        let (l, r) = shelf_header(ui, title, None, None, widgets::shelf_overflows(ui, id));
        let nudge = r as i32 - l as i32;
        let col_w = feed_tile(ui, false);
        let tracks: Vec<&Track> = tracks.iter().filter(|t| rows_ctx.shows(t)).collect();
        let mut picked = None;
        h_scroll(ui, id, nudge, tracks.len().div_ceil(3), col_w, 20.0, |ui| {
            ui.spacing_mut().item_spacing.x = 20.0;
            for (c, col) in tracks.chunks(3).enumerate() {
                ui.allocate_ui(vec2(col_w, 3.0 * 60.0), |ui| {
                    ui.set_width(col_w);
                    ui.vertical(|ui| {
                        for (i, t) in col.iter().enumerate() {
                            // the rank, not a track number: 1 to 20 in front of each song
                            let o = rows_ctx.opts(liked, t, Some(c * 3 + i + 1), false);
                            let o = RowOpts { rank: true, ..o };
                            if track_row(ui, t, &o, acts).clicked() {
                                picked = Some(c * 3 + i);
                            }
                        }
                    });
                });
            }
        });
        if let Some(i) = picked {
            acts.push(Action::Radio(Track::clone(tracks[i])));
        }
    });
}

/// One of Home's recommendation rows (the HomeRecommender port): a song grid with
/// a header for what it grew from — the seed's cover beside the title, a Show all
/// onto the artist or genre — and clicking a song starts its radio, as the feed's do.
/// A row with nowhere to send a Show all (a "Because you like" one) is a handful
/// of songs rather than a grid's worth: it lays out as big covers, the way Listen
/// again does.
fn reco_grid(ui: &mut Ui, rows_ctx: &Rows, liked: &HashSet<String>, acts: &mut Vec<Action>, id: &str, r: &crate::recommend::Row) {
    let strap = match r.kind {
        crate::recommend::Kind::BecauseYouLike => "Because you like",
        crate::recommend::Kind::MoreLike => "More like",
        crate::recommend::Kind::YourGenre => "Because you listen to",
        crate::recommend::Kind::NewGenre => "Try something new",
    };
    reveal(ui, id, |ui| {
        let (l, right, show_all) = shelf_header_ext(ui, &r.title, Some(strap), r.thumb.as_deref(), widgets::shelf_overflows(ui, id), r.endpoint.is_some());
        if show_all {
            match r.endpoint.as_ref() {
                Some(crate::recommend::Endpoint::Artist(id)) => acts.push(Action::Go(Page::Artist(id.clone()))),
                Some(crate::recommend::Endpoint::Mood(params)) => acts.push(Action::Go(Page::Mood(params.clone()))),
                None => {}
            }
        }
        let tracks: Vec<&Track> = r.tracks.iter().filter(|t| rows_ctx.shows(t)).collect();
        if tracks.is_empty() {
            return;
        }
        let nudge = right as i32 - l as i32;
        if r.endpoint.is_none() {
            // Nothing behind a Show all: the songs are the row's whole worth, and
            // covers say more than thin rows do at that size.
            let tile = feed_tile(ui, true);
            h_scroll(ui, id, nudge, tracks.len(), tile, 20.0, |ui| {
                ui.spacing_mut().item_spacing.x = 20.0;
                for t in &tracks {
                    let is_liked = liked.contains(&t.id);
                    card(ui, &super::responses::song_card(t), tile, is_liked, None, acts);
                }
            });
            return;
        }
        let col_w = feed_tile(ui, false);
        let mut picked = None;
        h_scroll(ui, id, nudge, tracks.len().div_ceil(3), col_w, 20.0, |ui| {
            ui.spacing_mut().item_spacing.x = 20.0;
            for (c, col) in tracks.chunks(3).enumerate() {
                ui.allocate_ui(vec2(col_w, 3.0 * 60.0), |ui| {
                    ui.set_width(col_w);
                    ui.vertical(|ui| {
                        for (i, t) in col.iter().enumerate() {
                            let o = rows_ctx.opts(liked, t, None, false);
                            if track_row(ui, t, &o, acts).clicked() {
                                picked = Some(c * 3 + i);
                            }
                        }
                    });
                });
            }
        });
        if let Some(i) = picked {
            acts.push(Action::Radio(Track::clone(tracks[i])));
        }
    });
}

// ------------------------------------------------------------------ new

fn new(app: &mut App, ui: &mut Ui, now: f64) {
    page_title(ui, "New");
    if app.explore.is_none() {
        placeholder(app, ui, now, 2, CARD);
        return;
    }
    let rows = Rows::new(app, now);
    let Some(e) = &app.explore else { return };
    card_row(ui, "ex-new", if app.logged_in { "New releases for you" } else { "Popular new releases" }, &e.new_albums, &mut app.actions);
    if !e.top.is_empty() {
        song_grid(ui, &rows, &app.liked, &mut app.actions, "ex-top", "Top songs", None, &e.top, 4);
    }
    card_row(ui, "ex-charts", "Charts", &e.charts, &mut app.actions);
    for g in &e.moods {
        mood_grid(ui, g, &mut app.actions);
    }
}

/// A group of Moods & genres: its categories in as many columns as fit, each opening its page.
fn mood_grid(ui: &mut Ui, g: &crate::ytm::MoodGroup, acts: &mut Vec<Action>) {
    shelf_header(ui, &g.title, None, None, false);
    let gap = 14.0;
    let w = ui.available_width();
    let cols = ((w + gap) / (190.0 + gap)).floor().max(1.0);
    // A little under the exact share, so rounding never pushes the last one to a new line.
    let bw = ((w - gap * (cols - 1.0)) / cols - 0.5).max(60.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(gap, gap);
        for m in &g.moods {
            if mood_button(ui, m, bw).clicked() {
                acts.push(Action::Go(Page::Mood(m.params.clone())));
            }
        }
    });
}

/// A category's button: its name, and the stripe of its own colour down the left edge.
fn mood_button(ui: &mut Ui, m: &crate::ytm::Mood, w: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 48.0), Sense::click());
    let resp = named(resp, &m.title).on_hover_cursor(egui::CursorIcon::PointingHand);
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let radius = (crate::preset::active().chrome.radius * 0.4).clamp(4.0, 12.0) as u8;
    let p = ui.painter();
    p.rect_filled(rect, radius, theme::glass(0.08 + 0.06 * h));
    let [_, r, g, b] = m.color.to_be_bytes();
    let stripe = Rect::from_min_size(rect.min, vec2(6.0, rect.height()));
    p.rect_filled(stripe, egui::CornerRadius { nw: radius, sw: radius, ne: 0, se: 0 }, Color32::from_rgb(r, g, b));
    let font = theme::semibold(14.5);
    let y = rect.center().y - ui.fonts_mut(|f| f.row_height(&font)) / 2.0;
    widgets::text_at(ui, pos2(rect.left() + 20.0, y), &m.title, font, theme::text(), w - 28.0);
    resp
}

/// A Moods & genres category: its shelves of playlists.
fn mood(app: &mut App, ui: &mut Ui, params: &str, now: f64) {
    let Some(m) = app.mood.as_ref().filter(|m| m.params == params) else {
        placeholder(app, ui, now, 3, CARD);
        return;
    };
    page_title(ui, &m.title);
    let rows = Rows::new(app, now);
    for (i, s) in m.shelves.iter().enumerate() {
        let id = format!("mood-{i}-{}", s.title);
        match &s.kind {
            ShelfKind::Cards(cards) => {
                let cards: Vec<Card> = cards.iter().filter(|c| !matches!(&c.target, Target::Song(t) if !rows.shows(t))).cloned().collect();
                if !cards.is_empty() {
                    card_row(ui, &id, &s.title, &cards, &mut app.actions);
                }
            }
            ShelfKind::Songs { tracks, rows: n } => {
                song_grid(ui, &rows, &app.liked, &mut app.actions, &id, &s.title, s.strapline.as_deref(), tracks, *n);
            }
        }
    }
}

pub(super) fn page_title(ui: &mut Ui, title: &str) {
    // Left-aligned with the page's content, a little below the top edge.
    ui.add_space(18.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), Sense::hover());
    ui.painter().text(pos2(rect.left(), rect.center().y), Align2::LEFT_CENTER, title, theme::bold(34.0), theme::text());
}

// ------------------------------------------------------------------ search

fn search(app: &mut App, ui: &mut Ui, q: &str, now: f64) {
    let pick = super::transfer::pick_banner(app, ui);
    page_title(ui, "Search");
    ui.add_space(10.0);
    // Coming from a suggestion, the sidebar or a link, the field says what's shown.
    // Only when the route changed: clearing the box leaves the route alone until Enter.
    if app.search_synced != q {
        app.search_synced = q.to_owned();
        app.search_text = q.trim().to_owned();
    }
    super::shell::search_field(app, ui, ui.available_width().min(560.0));
    // Where the search looks, as on the website: everywhere, or your own music.
    ui.add_space(10.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        for (scope, label) in [(crate::ytm::Scope::Everywhere, "YT Music"), (crate::ytm::Scope::Library, "Library"), (crate::ytm::Scope::Uploads, "Uploads")] {
            if widgets::chip(ui, label, app.search_scope == scope).clicked() && app.search_scope != scope {
                app.search_scope = scope;
                app.search = None;
            }
        }
        ui.add_space(6.0);
        if widgets::chip(ui, "In Library", app.search_in_library).clicked() {
            app.search_in_library = !app.search_in_library;
        }
    });
    if q.trim().is_empty() {
        ui.add_space(26.0);
        recent_searches(ui, app);
        return;
    }
    if app.search.as_ref().is_none_or(|r| r.query != q) {
        ui.add_space(14.0);
        placeholder(app, ui, now, 2, CARD);
        return;
    }
    let rows = Rows::new(app, now);
    // A song played from here starts its radio, as in YouTube Music, rather than the other
    // results queued after it; the one playing pauses or resumes.
    let current = app.current_id().map(str::to_owned);
    let play = |t: &Track| {
        if pick {
            Action::TransferPick(t.clone())
        } else if current.as_deref() == Some(t.id.as_str()) {
            Action::TogglePlay
        } else {
            Action::Radio(t.clone())
        }
    };
    let Some(r) = &app.search else { return };
    let acts = &mut app.actions;
    let liked = &app.liked;
    // Songs here can be dragged onto a playlist in the sidebar, but not into another order.
    let drag = &mut app.row_drag;
    let ids = |section: &str| egui::Id::unique(("search", section));
    let mut tracks: Vec<&Track> = r.tracks.iter().filter(|t| rows.shows(t)).collect();
    let mut videos: Vec<&Track> = r.videos.iter().filter(|t| rows.shows(t)).collect();
    let mut episodes: Vec<&Track> = r.episodes.iter().filter(|t| rows.shows(t)).collect();
    if app.search_in_library {
        tracks.retain(|t| crate::backend::is_downloaded(t) || crate::local::is_local(&t.id));
        videos.retain(|t| crate::backend::is_downloaded(t) || crate::local::is_local(&t.id));
        episodes.retain(|t| crate::backend::is_downloaded(t) || crate::local::is_local(&t.id));
    }
    if tracks.is_empty() && videos.is_empty() && r.artists.is_empty() && r.albums.is_empty() && r.playlists.is_empty() && r.podcasts.is_empty() && episodes.is_empty() {
        ui.add_space(18.0);
        ui.label(RichText::new("No results").font(theme::bold(20.0)).color(theme::text()));
        return;
    }
    ui.add_space(14.0);
    // Top result: the first artist when the query names one, otherwise the first song.
    let top_card = if let Some(top) = r.artists.first().filter(|a| a.title.eq_ignore_ascii_case(q.trim())) {
        Some((top.clone(), false, false))
    } else {
        tracks.first().copied().map(|t| {
            let c = Card {
                title: t.title.clone(),
                subtitle: format!("{} • {}", if t.music_video { "Video" } else { "Song" }, t.artist_line()),
                thumbs: t.thumbs.clone(),
                target: Target::Song(t.clone()),
                round: false,
                links: t.artists.clone(),
            };
            (c, pick, liked.contains(&t.id))
        })
    };
    let songs_block = |ui: &mut Ui, drag: &mut Option<row_drag::RowDrag>, acts: &mut Vec<Action>| {
        ui.vertical(|ui| {
            ui.label(RichText::new("Songs").font(theme::bold(24.0)));
            ui.add_space(8.0);
            for (i, t) in tracks.iter().copied().take(4).enumerate() {
                // Its own scope, so a picked-up row dims alone.
                ui.push_id(i, |ui| {
                    row_drag::grip(ui, drag, ids("songs"), i, t);
                    // The album beside the artist, as every other song row shows it.
                    let o = RowOpts { pick, ..rows.opts(liked, t, None, true) };
                    if track_row(ui, t, &o, acts).clicked() {
                        acts.push(play(t));
                    }
                });
            }
            row_drag::carry(ui, drag, ids("songs"));
        });
    };
    if ui.available_width() >= 760.0 {
        ui.horizontal_top(|ui| {
            if let Some((c, is_pick, liked_it)) = &top_card {
                top_result(ui, c, *is_pick, *liked_it, acts);
                ui.add_space(24.0);
            }
            songs_block(ui, drag, acts);
        });
    } else {
        if let Some((c, is_pick, liked_it)) = &top_card {
            top_result(ui, c, *is_pick, *liked_it, acts);
            ui.add_space(20.0);
        }
        songs_block(ui, drag, acts);
    }
    card_row(ui, "s-artists", "Artists", &r.artists, acts);
    card_row(ui, "s-albums", "Albums", &r.albums, acts);
    if !videos.is_empty() && !app.hide_search_videos {
        ui.add_space(26.0);
        ui.label(RichText::new("Videos").font(theme::bold(24.0)));
        ui.add_space(10.0);
        for (i, t) in videos.iter().copied().take(6).enumerate() {
            ui.push_id(("videos", i), |ui| {
                row_drag::grip(ui, drag, ids("videos"), i, t);
                let o = RowOpts { pick, ..rows.opts(liked, t, None, false) };
                if track_row(ui, t, &o, acts).clicked() {
                    acts.push(play(t));
                }
            });
        }
        row_drag::carry(ui, drag, ids("videos"));
    }
    if tracks.len() > 4 {
        ui.add_space(26.0);
        ui.label(RichText::new("More songs").font(theme::bold(24.0)));
        ui.add_space(10.0);
        for (i, t) in tracks.iter().copied().skip(4).enumerate() {
            ui.push_id(("more", i), |ui| {
                row_drag::grip(ui, drag, ids("more"), i, t);
                let o = RowOpts { pick, ..rows.opts(liked, t, None, true) };
                if track_row(ui, t, &o, acts).clicked() {
                    acts.push(play(t));
                }
            });
        }
        row_drag::carry(ui, drag, ids("more"));
    }
    card_row(ui, "s-pl", "Playlists", &r.playlists, acts);
    card_row(ui, "s-podcasts", "Podcasts", &r.podcasts, acts);
    if !episodes.is_empty() {
        ui.add_space(26.0);
        ui.label(RichText::new("Episodes").font(theme::bold(24.0)));
        ui.add_space(10.0);
        for (i, t) in episodes.iter().copied().take(6).enumerate() {
            ui.push_id(("episodes", i), |ui| {
                row_drag::grip(ui, drag, ids("episodes"), i, t);
                let o = RowOpts { pick, ..rows.opts(liked, t, None, false) };
                if track_row(ui, t, &o, acts).clicked() {
                    // An episode plays alone: a radio from it would queue songs after it.
                    acts.push(match play(t) {
                        Action::Radio(t) => Action::Play(vec![t], 0),
                        other => other,
                    });
                }
            });
        }
        row_drag::carry(ui, drag, ids("episodes"));
    }
}

/// Apple's search landing: what was opened from the last few searches, with its artwork.
fn recent_searches(ui: &mut Ui, app: &mut App) {
    if app.recent_searches.is_empty() {
        ui.label(RichText::new("Search for artists, songs, albums and playlists.").font(theme::regular(15.0)).color(theme::text_dim()));
        return;
    }
    ui.label(RichText::new("Recently Searched").font(theme::bold(22.0)).color(theme::text()));
    ui.add_space(12.0);
    let w = ui.available_width().min(620.0);
    // The rows are cloned so a removal can be applied after the list is drawn.
    let recents = app.recent_searches.clone();
    let mut remove = None;
    for (i, r) in recents.iter().enumerate() {
        let (rect, resp) = ui.allocate_exact_size(vec2(w, 64.0), Sense::click());
        let resp = named(resp, &r.title).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.contains_pointer(), 0.12);
        ui.painter().rect_filled(rect, 10.0, theme::glass(0.05 + 0.06 * h));
        let art = Rect::from_min_size(rect.left_top() + vec2(8.0, 8.0), Vec2::splat(48.0));
        let radius = if r.round { 24.0 } else { 6.0 };
        match r.thumb.as_deref().filter(|u| !u.is_empty()) {
            Some(url) => {
                let thumbs = [crate::model::Thumb { url: url.to_owned(), width: 300, height: 300 }];
                paint_cover(ui, art, &thumbs, radius, 1.0);
            }
            None => {
                ui.painter().rect_filled(art, radius, theme::glass(0.1));
            }
        }
        let x = art.right() + 14.0;
        widgets::text_at(ui, pos2(x, rect.center().y - 17.0), &r.title, theme::semibold(15.0), theme::text(), rect.right() - x - 12.0);
        widgets::text_at(ui, pos2(x, rect.center().y + 4.0), &r.subtitle, theme::regular(13.0), theme::text_dim(), rect.right() - x - 12.0);
        egui::Popup::context_menu(&resp).show(|ui| {
            ui.set_min_width(200.0);
            if ui.button("Remove from Recently Searched").clicked() {
                remove = Some(i);
                ui.close();
            }
        });
        if resp.clicked() {
            app.actions.push(match &r.target {
                Some(t) => Action::Open(t.clone()),
                // An entry from an earlier version kept only the search.
                None => Action::Go(Page::Search(r.query.clone())),
            });
        }
        ui.add_space(6.0);
    }
    if let Some(i) = remove {
        app.recent_searches.remove(i);
    }
}

/// `pick`: choosing a transfer match, so clicking a song picks it.
fn top_result(ui: &mut Ui, c: &Card, pick: bool, liked: bool, acts: &mut Vec<Action>) {    ui.vertical(|ui| {
        ui.label(RichText::new("Top result").font(theme::bold(24.0)));
        ui.add_space(8.0);
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width().clamp(160.0, 420.0), 236.0), Sense::click());
        let resp = named(resp, &c.title).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.contains_pointer(), 0.2);
        ui.painter().rect_filled(rect, 14.0, theme::glass(0.07 + 0.05 * h));
        let img = Rect::from_min_size(rect.min + vec2(20.0, 20.0), Vec2::splat(110.0));
        paint_cover(ui, img, &c.thumbs, if c.round { 55.0 } else { theme::card_radius() }, 1.0);
        let x = rect.left() + 20.0;
        widgets::text_at(ui, pos2(x, img.bottom() + 16.0), &c.title, theme::bold(26.0), theme::text(), rect.width() - 40.0);
        widgets::linked_text(ui, pos2(x, img.bottom() + 52.0), &c.subtitle, &c.links, theme::regular(14.0), theme::text_dim(), rect.width() - 40.0, acts);
        // Floating play button
        let pc = rect.right_bottom() + vec2(-44.0, -44.0 + 6.0 * (1.0 - h));
        let pr = Rect::from_center_size(pc, Vec2::splat(52.0));
        let active = widgets::active_state(ui, &c.target);
        // A song's: Alt held over it plays a bit of its hook (hook_preview), bars on its cover.
        if let Target::Song(t) = &c.target
            && super::hook_preview::row(ui, t, resp.contains_pointer() && active.is_none())
        {
            ui.painter().rect_filled(img, theme::card_radius(), theme::shade(0.45));
            widgets::equalizer(ui, img.shrink(32.0), ui.input(|i| i.time), true, Color32::WHITE);
        }
        let playing = active == Some(true);
        let label = format!("{} {}", if playing { "Pause" } else { "Play" }, c.title);
        let p = named(ui.interact(pr, resp.id.with("play"), Sense::click()), &label).on_hover_cursor(egui::CursorIcon::PointingHand);
        ui.painter().circle_filled(pc, 26.0, theme::with_alpha(Color32::WHITE, 0.4 + 0.6 * h));
        let nudge = if playing { 0.0 } else { 1.5 };
        widgets::play_pause_glyph(ui, pc + vec2(nudge, 0.0), 10.0, Color32::from_gray(15), playing);
        if p.clicked() {
            acts.push(match &c.target {
                _ if active.is_some() => Action::TogglePlay,
                Target::Song(t) => Action::Radio(t.clone()),
                t => Action::PlayCollection(t.clone(), false),
            });
        } else if resp.clicked() {
            acts.push(match &c.target {
                Target::Song(t) if pick => Action::TransferPick(t.clone()),
                t => Action::Open(t.clone()),
            });
        }
        // Right-click the box for the same menu the tile's ⋮ carries.
        egui::Popup::context_menu(&resp).show(|ui| widgets::card_menu_contents(ui, c, liked, None, acts));
    });
}

// ------------------------------------------------------------------ album / playlist

fn collection(app: &mut App, ui: &mut Ui, id: &str, now: f64) {
    if app.opened(id).is_none() {
        placeholder(app, ui, now, 1, 232.0);
        return;
    }
    let rows = Rows::new(app, now);
    // Whether every song of it is on this computer, and how far a download of it is.
    let downloaded = all_downloaded(app, id);
    let run = app.download_runs.iter().find(|r| r.key == id).map(|r| (r.done, r.total, r.cancelled));
    // The header's animated cover: the release's first song stands in for the album —
    // Apple files the release's clip with its songs, and the canvas finds it there.
    let px = (232.0 * ui.ctx().pixels_per_point()).round().max(256.0) as u32;
    let proxy = app.opened(id).and_then(|o| o.c.tracks.first().cloned());
    let sprite = proxy.and_then(|t| app.animated_cover(ui.ctx(), &t, px));
    let Some(o) = app.lists.get(id) else { return };
    let more = app.receiving(id);
    // Sorted once all of it is here: until then it plays as it arrives.
    app.sorts.hold(id, more);
    // A sort of it is under way. None starts while it loads (what's ticked may be stale).
    let sorting = app.sorting.contains_key(id);
    let busy = sorting || app.lists.loading(id);
    let (c, more) = (&o.c, more);
    let acts = &mut app.actions;
    let tracks = &c.tracks;
    let play_order = super::sorts::list_id(&app.page).and_then(|l| app.sorts.sorted(&l, tracks));
    let is_album = c.is_album;
    if app.auto_update_playlists && !is_album && !more && !busy && run.is_none() && !app.auto_synced_playlists.contains(id) {
        let downloaded_count = tracks.iter().filter(|t| crate::backend::is_downloaded(t)).count();
        if downloaded_count > 0 && downloaded_count < tracks.len() {
            let missing: Vec<Track> = tracks.iter().filter(|t| !crate::backend::is_downloaded(t) && !crate::local::is_local(&t.id)).cloned().collect();
            if !missing.is_empty() {
                app.auto_synced_playlists.insert(id.to_owned());
                acts.push(Action::DownloadMany(Some(Target::Playlist(id.to_owned())), c.title.clone(), Some(missing)));
            }
        }
    }
    let filter_on = app.coll_search.as_ref().is_some_and(|(fid, _)| fid == id);
    let selecting = app.selection.on(&app.page);
    let mut toggle_search = false;
    let mut start_select = false;
    let mut stop_select = false;
    ui.add_space(18.0);
    ui.horizontal_top(|ui| {
        let (img, _) = ui.allocate_exact_size(Vec2::splat(232.0), Sense::hover());
        widgets::soft_shadow(ui, img, 10.0, 40.0, 0.5);
        paint_cover(ui, img, &c.thumbs, theme::card_radius() + 2.0, 1.0);
        if let Some(s) = &sprite {
            widgets::paint_motion(ui, img, theme::card_radius() + 2.0, s);
        }
        widgets::download_veil(ui, img, theme::card_radius() + 2.0, id);
        ui.add_space(26.0);
        ui.vertical(|ui| {
            ui.set_max_width(ui.available_width().min(760.0));
            ui.add_space(24.0);
            ui.label(RichText::new(if is_album { "ALBUM" } else if c.is_show() { "PODCAST" } else { "PLAYLIST" }).font(theme::semibold(12.0)).color(theme::text_dim()));
            ui.label(RichText::new(&c.title).font(theme::bold(40.0)).color(theme::text()));
            ui.add_space(2.0);
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
            widgets::linked_text(ui, r.min, &c.byline(), &c.artists, theme::regular(15.0), theme::text_dim(), r.width(), acts);
            let total: u32 = tracks.iter().filter_map(|t| t.duration).sum();
            if total > 0 {
                ui.label(
                    RichText::new(format!("{} {} • {} min", tracks.len(), c.things(), total / 60)).font(theme::regular(13.5)).color(theme::text_faint()),
                );
            }
            if let Some(d) = c.description.as_deref().filter(|d| !d.trim().is_empty()) {
                ui.add_space(6.0);
                let g = widgets::galley_wrapped(ui, d.trim(), theme::regular(13.5), theme::text_dim(), ui.available_width(), 2);
                ui.label(g);
            }
            ui.add_space(16.0);
            let target = if is_album { Target::Album(id.to_owned()) } else { Target::Playlist(id.to_owned()) };
            // Liked Music and Episodes for later are the account's own lists: they can't be
            // saved, removed, edited or deleted.
            let auto = matches!(id, "LM" | "SE");
            let saved = app.library.as_ref().is_some_and(|l| {
                let cards = if is_album { &l.albums } else { &l.playlists };
                cards.iter().any(|card| card.target == target)
            });
            // Saving only applies to someone else's playlist or an album.
            let save_id = if is_album { c.save_id.clone() } else { (!c.owned).then(|| id.to_owned()) };
            let owned = !is_album && c.owned;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(10.0, 8.0);
                play_pill(ui, acts, &target, tracks, play_order.as_deref());
                if circle_action(ui, CircleGlyph::Char(icon::SHUFFLE), "Shuffle", false).clicked() && !tracks.is_empty() {
                    let mut t = tracks.clone();
                    super::shuffle(&mut t);
                    acts.push(Action::Play(t, 0));
                }
                if !c.sorts.is_empty() && !more {
                    saved_sort_pill(ui, &mut app.sorts, id, &c.sorts, busy, sorting, acts);
                } else if !more {
                    sort_pill(ui, &mut app.sorts, &app.page, false);
                }
                if let Some((.., true)) = run {
                    // Cancelled: the songs on their way finish first.
                    pill(ui, "Stopping\u{2026}", None, false);
                } else if let Some((done, total, _)) = run {
                    if pill(ui, &format!("Downloading {done} of {total}"), Some(icon::X), false).on_hover_text("Cancel download").clicked() {
                        acts.push(Action::CancelDownload(id.to_owned()));
                    }
                } else if downloaded {
                    pill(ui, "Downloaded", Some(icon::CHECK), false).on_hover_text(format!("All {} are on this computer", c.things()));
                } else if !tracks.is_empty() && pill(ui, "Download", Some(icon::DOWNLOAD), false).clicked() {
                    // A whole list goes as it is; a partial one is fetched in full by the backend.
                    let complete = !more && !app.lists.loading(id);
                    acts.push(Action::DownloadMany(Some(target.clone()), c.title.clone(), complete.then(|| tracks.clone())));
                }
                if circle_action(ui, CircleGlyph::Char(icon::SEARCH), "Search in this list", filter_on).clicked() {
                    toggle_search = true;
                }
                let more = circle_action(ui, CircleGlyph::More, "More", false);
                egui::Popup::menu(&more).show(|ui| {
                    ui.set_width(226.0);
                    ui.add_space(3.0);
                    if let Some(first) = tracks.first()
                        && widgets::menu_action(ui, Some(icon::RADIO), "Start radio")
                    {
                        acts.push(Action::Radio(first.clone()));
                    }
                    if let Some(save_id) = save_id.clone()
                        && widgets::menu_action(ui, Some(icon::LIBRARY), if saved { "Remove from library" } else { "Save to library" })
                    {
                        acts.push(Action::SaveCollection(save_id, !saved));
                    }
                    if app.logged_in && !auto && !tracks.is_empty()
                        && widgets::menu_action(ui, Some(icon::LIST_CHECKS), if selecting { "Done selecting" } else { "Select" }) {
                            if selecting { stop_select = true } else { start_select = true }
                        }
                    if app.logged_in && !auto && (save_id.is_some() || owned) {
                        ui.separator();
                    }
                    if owned {
                        if widgets::menu_action(ui, Some(icon::LIST_PLUS), "Add songs") {
                            acts.push(Action::AddSongsToPlaylist(id.to_owned()));
                        }
                        if widgets::menu_action(ui, Some(icon::MUSIC), "Edit playlist") {
                            acts.push(Action::EditPlaylist);
                        }
                        if widgets::menu_action(ui, Some(icon::USERS), "Collaborate") {
                            acts.push(Action::Collaborate);
                        }
                        if widgets::menu_action(ui, Some(icon::TRASH_2), "Delete playlist") {
                            acts.push(Action::DeletePlaylist);
                        }
                    }
                    if app.logged_in && !auto && !owned && save_id.is_none() {
                        ui.separator();
                    }
                    if widgets::menu_action(ui, Some(icon::DOWNLOAD), "Export M3U8") {
                        acts.push(Action::ExportM3u8);
                    }
                    if widgets::menu_action(ui, Some(icon::LINK), "Share") {
                        acts.push(Action::Share(target.clone()));
                    }
                    ui.add_space(3.0);
                });
            });
            if toggle_search {
                let closing = app.coll_search.as_ref().is_some_and(|(fid, _)| fid == id);
                app.coll_search = (!closing).then(|| (id.to_owned(), String::new()));
            }
            if start_select {
                app.selection.start(&app.page);
            }
            if stop_select {
                app.selection.clear();
            }

        });
    });
    let mut dismiss_search = false;
    if let Some((fid, query)) = &mut app.coll_search
        && fid == id
    {
        ui.add_space(14.0);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width().min(420.0), 40.0), Sense::hover());
        ui.painter().rect_filled(rect, 20.0, theme::glass(0.09));
        widgets::icon_at(ui, pos2(rect.left() + 20.0, rect.center().y), icon::SEARCH, 16.0, theme::text_dim());
        let clearable = !query.is_empty();
        let inner = Rect::from_min_max(pos2(rect.left() + 40.0, rect.top() + 4.0), pos2(rect.right() - if clearable { 40.0 } else { 16.0 }, rect.bottom() - 4.0));
        let edit = ui.put(
            inner,
            egui::TextEdit::singleline(query)
                .hint_text(egui::RichText::new("Search in this list").color(theme::text_faint()))
                .font(theme::regular(14.0))
                .align(egui::Align2::LEFT_CENTER)
                .frame(egui::Frame::NONE)
                .desired_width(inner.width()),
        );
        if toggle_search {
            edit.request_focus();
        } else if !edit.has_focus() && query.is_empty() {
            // Left alone empty, the field goes away instead of sitting over the list.
            dismiss_search = true;
        }
        if clearable {
            let x = Rect::from_center_size(pos2(rect.right() - 20.0, rect.center().y), Vec2::splat(26.0));
            let resp = named(ui.interact(x, ui.scope_id().with("coll-clear"), Sense::click()), "Clear search").on_hover_cursor(egui::CursorIcon::PointingHand);
            widgets::icon_at(ui, x.center(), icon::X, 14.0, theme::text_dim());
            if resp.clicked() {
                query.clear();
            }
        }
        ui.add_space(18.0);
    } else {
        ui.add_space(26.0);
    }
    if dismiss_search {
        app.coll_search = None;
    }
    let needle = app.coll_search.as_ref().filter(|(fid, _)| fid == id).map(|(_, q)| q.trim().to_lowercase()).unwrap_or_default();
    let filtered: Vec<Track> = if needle.is_empty() {
        Vec::new()
    } else {
        c.tracks
            .iter()
            .filter(|t| {
                t.title.to_lowercase().contains(&needle)
                    || t.artist_line().to_lowercase().contains(&needle)
                    || t.album.as_ref().is_some_and(|a| a.name.to_lowercase().contains(&needle))
            })
            .cloned()
            .collect()
    };
    let shown: &[Track] = if needle.is_empty() { tracks } else { &filtered };
    let order = super::sorts::list_id(&app.page).and_then(|l| app.sorts.order(&l, shown));
    let number = |i: usize, t: &Track| is_album.then(|| t.track_nr.map_or(i + 1, |n| n as usize));
    let own = app.logged_in && c.owned && !is_album;
    let reorder = (own && order.is_none() && needle.is_empty()).then_some(id);
    list(ui, &rows, &app.liked, shown, order.as_deref(), !is_album, number, ListCtx { sel: &mut app.selection, page: &app.page, own, reorder }, &mut app.row_drag, egui::Id::unique(("list", id)), acts);
    if more {
        widgets::skeleton_rows(ui, now, 3);
    }
}

/// Whether every song of a fully loaded album or playlist is downloaded; worked out once
/// per list (its songs and the downloads folder) and kept until a download changes it.
fn all_downloaded(app: &mut App, id: &str) -> bool {
    use std::hash::{Hash, Hasher};
    let Some(o) = app.lists.get(id) else { return false };
    // Not while it loads or downloads: its files land one by one, and the run says how far it is.
    if app.lists.receiving(id) || app.lists.loading(id) || app.download_runs.iter().any(|r| r.key == id) {
        return false;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    crate::downloads::folder().hash(&mut h);
    crate::downloads::looks().hash(&mut h);
    o.c.tracks.iter().for_each(|t| t.id.hash(&mut h));
    let seen = h.finish();
    if let Some(&(s, all)) = app.all_downloaded.get(id)
        && s == seen
    {
        return all;
    }
    let all = !o.c.tracks.is_empty() && crate::downloads::all_listed(&o.c.tracks);
    app.all_downloaded.insert(id.to_owned(), (seen, all));
    all
}

/// The cover of an album or playlist being downloaded, from its kept copy or its card.
fn run_thumbs<'a>(app: &'a App, key: &str) -> &'a [crate::model::Thumb] {
    if let Some(o) = app.opened(key) {
        return &o.c.thumbs;
    }
    let lib = app.library.iter().flat_map(|l| l.playlists.iter().chain(&l.albums));
    lib.chain(app.sidebar_cache.iter().flatten())
        .find(|c| matches!(&c.target, Target::Album(id) | Target::Playlist(id) if id == key))
        .map_or(&[], |c| &c.thumbs)
}

/// A download of many songs in the Downloads page: its cover (veiled as it goes), its
/// name, how far it's got, and a button to cancel it. True when cancelled.
fn download_run(ui: &mut Ui, r: &crate::backend::DownloadRun, thumbs: &[crate::model::Thumb], width: f32) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 64.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 10.0, theme::glass(0.04));
    let img = Rect::from_min_size(rect.min + vec2(10.0, 10.0), Vec2::splat(44.0));
    if r.title.is_empty() {
        p.rect_filled(img, theme::thumb_radius(), theme::glass(0.07));
        widgets::icon_at(ui, img.center(), icon::DOWNLOAD, 20.0, theme::text_dim());
    } else {
        paint_cover(ui, img, thumbs, theme::thumb_radius(), 1.0);
        widgets::download_veil(ui, img, theme::thumb_radius(), &r.key);
    }
    let close = Rect::from_center_size(pos2(rect.right() - 26.0, rect.center().y), Vec2::splat(32.0));
    let x = img.right() + 14.0;
    let w = close.left() - 14.0 - x;
    let title = if r.title.is_empty() { "Selected songs" } else { &r.title };
    widgets::text_at(ui, pos2(x, rect.top() + 11.0), title, theme::semibold(14.0), theme::text(), w);
    widgets::text_at(ui, pos2(x, rect.top() + 30.0), &if r.cancelled { "Stopping\u{2026}".to_owned() } else { format!("{} of {} songs", r.done, r.total) }, theme::regular(12.5), theme::text_dim(), w);
    let bar = Rect::from_min_size(pos2(x, rect.bottom() - 12.0), vec2(w, 3.0));
    let f = theme::anim(ui.ctx(), ("download-run-bar", &r.key), r.done as f32 / r.total.max(1) as f32, 0.4);
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    p.rect_filled(bar, 1.5, theme::glass(0.1));
    p.rect_filled(Rect::from_min_size(bar.min, vec2(w * f, bar.height())), 1.5, accent);
    if r.cancelled {
        return false;
    }
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(close));
    widgets::icon_button(&mut child, icon::X, 16.0, "Cancel download", false).clicked()
}

// ------------------------------------------------------------------ artist

fn artist(app: &mut App, ui: &mut Ui, id: &str, now: f64) {
    if app.artist.as_ref().is_none_or(|a| a.id != id) {
        placeholder(app, ui, now, 2, CARD);
        return;
    }
    let rows = Rows::new(app, now);
    let accent = app.accent_color();
    let subscribing = app.subscriptions.busy();
    let name = app.artist.as_ref().map(|a| a.name.clone()).unwrap_or_default();
    // The listener's signature service stands in for the name where it has one.
    let signature = app.signature_texture(ui.ctx(), &name);
    let Some(a) = &app.artist else { return };
    let acts = &mut app.actions;
    let top: Vec<Track> = a.top.iter().filter(|t| rows.shows(t)).cloned().collect();
    let top = &top;
    // The hero, full-bleed at the header aspect the artist pages use (about 1.93:1),
    // fading into the page at the bottom. YouTube's banner draws it.
    let w = ui.available_width();
    let screen_h = ui.ctx().input(|i| i.raw.screen_rect.map_or(0.0, |r| r.height()));
    let hero_h = (w / 1.93).clamp(240.0, (screen_h * 0.7).max(380.0));
    let (hero, _) = ui.allocate_exact_size(vec2(w, hero_h), Sense::hover());
    if let Some(t) = a.banner.iter().max_by_key(|t| t.width) {
        let img_ratio = if t.height > 0 { t.width as f32 / t.height as f32 } else { 16.0 / 9.0 };
        // Cover-fit: crop the image's top band to the hero's aspect.
        let vis_h = (img_ratio / (w / hero_h)).min(1.0);
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, vis_h));
        ui.painter().rect_filled(hero, 14.0, theme::glass(0.07));
        widgets::paint_remote(ui, &t.url, hero, 14.0, uv, Color32::WHITE);
    } else {
        ui.painter().rect_filled(hero, 14.0, theme::with_alpha(accent, 0.25));
    }
    // The banner melts into the page on every side — a header wash, not a photograph
    // pasted over it — and the name sits in the foot ramp's dark, where the old shade
    // used to cut the image off hard.
    widgets::melt_edges(ui, hero, theme::bg(), 110.0, 64.0, hero_h * 0.55);
    let base = hero.left_bottom() + vec2(28.0, -30.0);
    match &signature {
        // The artist's own hand, credited above it the way a page signs itself off.
        Some(tex) => {
            let tex_size = tex.size_vec2();
            let aspect = tex_size.x / tex_size.y.max(1.0);
            let mut size = vec2(96.0 * aspect, 96.0);
            let max_w = (w * 0.42).min(340.0);
            if size.x > max_w {
                size = vec2(max_w, max_w / aspect);
            }
            let rect = Rect::from_min_size(pos2(base.x, base.y - 40.0 - size.y), size);
            ui.painter().text(pos2(base.x, rect.top() - 8.0), Align2::LEFT_BOTTOM, format!("Signed by {name}"), theme::regular(12.0), Color32::from_white_alpha(199));
            let tex = egui::load::SizedTexture::from_handle(tex);
            egui::Image::from_texture(tex).uv(Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))).paint_at(ui, rect);
        }
        None => {
            ui.painter().text(base - vec2(0.0, 44.0), Align2::LEFT_BOTTOM, &name, theme::bold(58.0), Color32::WHITE);
        }
    }
    if let Some(s) = a.subscribers {
        ui.painter().text(base - vec2(0.0, 18.0), Align2::LEFT_BOTTOM, format!("{} subscribers", compact(s)), theme::regular(14.0), theme::text_dim());
    }
    ui.add_space(18.0);
    // An artist of your uploads: all your songs by them, as on the website.
    let uploaded = crate::ytm::uploaded(id);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(10.0, 8.0);
        play_pill(ui, acts, &Target::Artist(id.to_owned()), top, None);
        if pill(ui, "Shuffle", Some(icon::SHUFFLE), false).clicked() && !top.is_empty() {
            let mut t = top.clone();
            super::shuffle(&mut t);
            acts.push(Action::Play(t, 0));
        }
        if let Some(first) = top.first()
            && pill(ui, "Radio", Some(icon::RADIO), false).clicked() {
                acts.push(Action::Radio(first.clone()));
            }
        // Greyed out while a subscribe or unsubscribe runs: a click then wouldn't count.
        if a.channel_id.is_some()
            && ui.add_enabled_ui(!subscribing, |ui| pill(ui, if a.subscribed { "Subscribed" } else { "Subscribe" }, None, false)).inner.clicked()
        {
            acts.push(Action::Subscribe(!a.subscribed));
        }
    });
    if !top.is_empty() {
        ui.add_space(26.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(if uploaded { "Songs" } else { "Top songs" }).font(theme::bold(24.0)).color(theme::text()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // With a "Top songs" playlist behind the shelf, Show all opens it; without
                // one, the shelf page stands in and lists everything the page holds.
                if pill(ui, "Show all", None, false).clicked() {
                    match a.top_playlist.clone() {
                        Some(pl) => acts.push(Action::Open(Target::Playlist(pl))),
                        None => acts.push(Action::Go(Page::ArtistShelf { artist: id.to_owned(), title: super::SONGS_SHELF.to_owned() })),
                    }
                }
            });
        });
        ui.add_space(12.0);
        // They can be dragged onto a playlist in the sidebar.
        let drag = &mut app.row_drag;
        let list = egui::Id::unique(("artist-top", id));
        for (i, t) in top.iter().enumerate().take(if uploaded { top.len() } else { 5 }) {
            // Its own scope, so a picked-up row dims alone.
            ui.push_id(i, |ui| {
                row_drag::grip(ui, drag, list, i, t);
                let o = rows.opts(&app.liked, t, None, true);
                if track_row(ui, t, &o, acts).clicked() {
                    acts.push(Action::Play(top.clone(), i));
                }
            });
        }
        row_drag::carry(ui, drag, list);
    }
    // Albums and singles keep their own shelves now, each with its Show all into the
    // artist's full discography for that kind of release.
    card_row_all(ui, "a-albums", "Albums", &a.albums, a.albums_more.is_some(), acts, || Action::Go(Page::ArtistShelf { artist: id.to_owned(), title: "Albums".to_owned() }));
    card_row_all(ui, "a-singles", "Singles", &a.singles, a.singles_more.is_some(), acts, || Action::Go(Page::ArtistShelf { artist: id.to_owned(), title: super::SINGLES_SHELF.to_owned() }));
    // Their songs you've saved, less those hidden as explicit.
    let library: Vec<Card> = a.library.iter().filter(|c| !matches!(&c.target, Target::Song(t) if !rows.shows(t))).cloned().collect();
    if !library.is_empty() {
        card_row(ui, "a-lib", "From your library", &library, acts);
    }
    card_row(ui, "a-pl", "Featured on", &a.playlists, acts);
    card_row(ui, "a-sim", "Fans might also like", &a.similar, acts);
    if let Some(d) = a.description.as_deref().filter(|d| !d.trim().is_empty()) {
        shelf_header(ui, "About", None, None, false);
        let full = ui.available_width().min(820.0);
        let g = widgets::galley_wrapped(ui, d.trim(), theme::regular(14.5), theme::text_dim(), full, 8);
        ui.label(g);
    }
}

/// An artist shelf with everything on it (a Show all): the artist's releases for one
/// kind (`cards`), or every song the page listed (`tracks`). The cards open like any
/// shelf's; the songs play in order, like a playlist's rows do.
fn artist_shelf(app: &mut App, ui: &mut Ui, artist: &str, title: &str, now: f64) {
    let Some(s) = app.shelf.as_ref().filter(|s| s.key == (artist.to_owned(), title.to_owned())) else {
        placeholder(app, ui, now, 1, CARD);
        return;
    };
    if s.loading && s.cards.is_empty() && s.tracks.is_none() {
        placeholder(app, ui, now, 1, CARD);
        return;
    }
    let rows = Rows::new(app, now);
    let acts = &mut app.actions;
    ui.add_space(6.0);
    // The header: the shelf's name over the artist, whose name goes back to their page.
    ui.label(RichText::new(s.title.to_uppercase()).font(theme::semibold(12.0)).color(theme::text_dim()));
    let (name_rect, name_r) = ui.allocate_exact_size(vec2(ui.available_width().min(560.0), 46.0), Sense::click());
    widgets::text_at(ui, pos2(name_rect.left(), name_rect.center().y - 24.0), &s.artist_name, theme::bold(40.0), theme::text(), name_rect.width());
    let name_r = name_r.on_hover_cursor(egui::CursorIcon::PointingHand);
    if name_r.clicked() {
        acts.push(Action::Go(Page::Artist(artist.to_owned())));
    }
    let (count, songs) = match &s.tracks {
        Some(t) => (format!("{} songs", t.len()), true),
        None => (format!("{} releases", s.cards.len()), false),
    };
    ui.label(RichText::new(count).font(theme::regular(13.5)).color(theme::text_faint()));
    ui.add_space(16.0);
    if songs {
        let Some(tracks) = &s.tracks else { return };
        if !tracks.is_empty() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if pill(ui, "Play", Some(icon::PLAY), true).clicked() {
                    acts.push(Action::Play(tracks.clone(), 0));
                }
                if pill(ui, "Shuffle", Some(icon::SHUFFLE), false).clicked() {
                    let mut t = tracks.clone();
                    super::shuffle(&mut t);
                    acts.push(Action::Play(t, 0));
                }
            });
            ui.add_space(14.0);
        }
        let liked = &app.liked;
        let plain = |_: usize, _: &Track| None;
        let mut sel = std::mem::take(&mut app.selection);
        let page = app.page.clone();
        let cx = ListCtx { sel: &mut sel, page: &page, own: false, reorder: None };
        list(ui, &rows, liked, tracks, None, true, plain, cx, &mut app.row_drag, egui::Id::unique(("shelf", app.page.clone())), acts);
        app.selection = sel;
    } else if !s.cards.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(20.0, 22.0);
            for c in &s.cards {
                card(ui, c, CARD, false, None, acts);
            }
        });
    }
    if s.loading {
        ui.add_space(10.0);
        ui.spinner();
    }
}

// ------------------------------------------------------------------ library

fn library(app: &mut App, ui: &mut Ui, tab: LibTab, now: f64) {
    page_title(ui, "Library");
    // The Uploads tab holds this computer's songs too, below the account's: it opens
    // signed out, with its upload half asking for a sign-in.
    if !app.logged_in && tab != LibTab::Uploads {
        ui.add_space(10.0);
        ui.label(RichText::new("Sign in to see your playlists, liked songs and history.").color(theme::text_dim()));
        ui.add_space(12.0);
        if pill(ui, "Sign in with Google", Some(icon::CIRCLE_USER), true).clicked() {
            app.start_sign_in(ui.ctx());
        }
        return;
    }
    ui.add_space(12.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(10.0, 8.0);
        let podcasts = app.show_podcasts;
        for (t, label) in [(LibTab::Playlists, "Playlists"), (LibTab::Songs, "Liked songs"), (LibTab::Albums, "Albums"), (LibTab::Artists, "Artists"), (LibTab::Podcasts, "Podcasts"), (LibTab::History, "History"), (LibTab::Uploads, "Uploads")].into_iter().filter(|(t, _)| podcasts || *t != LibTab::Podcasts) {
            if chip(ui, label, tab == t).clicked() {
                // Tabs swap in place (no history entry); the current one refreshes.
                if tab == t {
                    app.refresh();
                } else {
                    app.page = Page::Library(t);
                    app.page_loaded();
                }
            }
        }
    });
    ui.add_space(12.0);
    // `pinned`: on Library › Playlists, where playlists are pinned.
    let grid = |ui: &mut Ui, cards: &[Card], order: &[usize], pinned: Option<&[String]>, acts: &mut Vec<Action>| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(20.0, 22.0);
            for &i in order {
                let pin = pinned.map(|p| matches!(&cards[i].target, Target::Playlist(id) if p.contains(id)));
                card(ui, &cards[i], CARD, false, pin, acts);
            }
        });
    };
    let rows = Rows::new(app, now);
    let plain = |_: usize, _: &Track| None;
    match tab {
        LibTab::History => {
            listening_stats_card(app, ui);
            if app.history.is_none() {
                placeholder(app, ui, now, 1, 48.0);
                return;
            }
            let Some(h) = &app.history else { return };
            ui.horizontal(|ui| {
                if !h.is_empty() && pill(ui, "Shuffle", Some(icon::SHUFFLE), false).clicked() {
                    let mut t = h.clone();
                    super::shuffle(&mut t);
                    app.actions.push(Action::Play(t, 0));
                }
                sort_pill(ui, &mut app.sorts, &app.page, false);
            });
            ui.add_space(10.0);
            let order = app.sorts.order("history", h);
            list(ui, &rows, &app.liked, h, order.as_deref(), true, plain, ListCtx { sel: &mut app.selection, page: &app.page, own: false, reorder: None }, &mut app.row_drag, egui::Id::unique("history"), &mut app.actions);
        }
        LibTab::Uploads => uploads_tab(app, ui, now, &rows),
        // Liked Music, kept like any playlist.
        LibTab::Songs => {
            if app.opened(super::LIKED_MUSIC).is_none() {
                placeholder(app, ui, now, 1, 48.0);
                return;
            }
            let more = app.receiving(super::LIKED_MUSIC);
            let Some(o) = app.lists.get(super::LIKED_MUSIC) else { return };
            let liked = &o.c.tracks;
            if !liked.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                    if pill(ui, "Play", Some(icon::PLAY), true).clicked() {
                        // All of it from the top, in the order it's sorted.
                        let plays = match app.sorts.sorted(super::LIKED_MUSIC, liked) {
                            Some(o) => o.iter().map(|&i| liked[i].clone()).collect(),
                            None => liked.clone(),
                        };
                        app.actions.push(Action::Play(plays, 0));
                    }
                    if pill(ui, "Shuffle", Some(icon::SHUFFLE), false).clicked() {
                        let mut t = liked.clone();
                        super::shuffle(&mut t);
                        app.actions.push(Action::Play(t, 0));
                    }
                    select_pill(ui, &mut app.selection, &app.page);
                    sort_pill(ui, &mut app.sorts, &app.page, more);
                });
                ui.add_space(10.0);
            }
            let order = app.sorts.order(super::LIKED_MUSIC, liked);
            list(ui, &rows, &app.liked, liked, order.as_deref(), true, plain, ListCtx { sel: &mut app.selection, page: &app.page, own: false, reorder: None }, &mut app.row_drag, egui::Id::unique("liked"), &mut app.actions);
            if more {
                widgets::skeleton_rows(ui, now, 3);
            }
        }
        _ => {
            if app.library.is_none() {
                placeholder(app, ui, now, 2, CARD);
                return;
            }
            let Some(lib) = &app.library else { return };
            if matches!(tab, LibTab::Playlists | LibTab::Albums | LibTab::Artists | LibTab::Podcasts) {
                ui.horizontal(|ui| {
                    sort_pill(ui, &mut app.sorts, &app.page, false);
                });
                ui.add_space(10.0);
            }
            match tab {
                LibTab::Playlists => {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                        if pill(ui, "New playlist", None, false).clicked() {
                            app.actions.push(Action::NewPlaylist(Vec::new()));
                        }
                        if pill(ui, "Import M3U8", Some(icon::FOLDER_OPEN), false).clicked()
                            && let Some(path) = rfd::FileDialog::new().add_filter("M3U Playlist", &["m3u8", "m3u"]).pick_file()
                                && let Ok(pl) = crate::m3u::parse(&path) {
                                    let tracks: Vec<crate::model::Track> = pl.entries.iter().map(crate::m3u::entry_to_track).collect();
                                    app.actions.push(Action::NewPlaylistNamed(pl.name, tracks));
                                }
                        if pill(ui, "Import from Spotify", Some(icon::UPLOAD), false).clicked() {
                            app.actions.push(Action::Go(Page::Transfer));
                        }
                    });
                    ui.add_space(14.0);
                    let pinned = app.pinned.as_slice();
                    let order = super::collections::pinned_first(pinned, &lib.playlists, app.sorts.cards("playlists", &lib.playlists));
                    grid(ui, &lib.playlists, &order, Some(pinned), &mut app.actions)
                }
                LibTab::Albums => grid(ui, &lib.albums, &app.sorts.cards("albums", &lib.albums), None, &mut app.actions),
                LibTab::Artists => grid(ui, &lib.artists, &app.sorts.cards("artists", &lib.artists), None, &mut app.actions),
                LibTab::Podcasts => grid(ui, &lib.podcasts, &app.sorts.cards("podcasts", &lib.podcasts), None, &mut app.actions),
                LibTab::Songs | LibTab::History | LibTab::Uploads => unreachable!(),
            }
        }
    }
}

// ------------------------------------------------------------------ downloads

/// Library › Uploads: two ways to have songs of your own. Uploading puts them in the
/// account's cloud library — playable on any device, but YouTube Music converts what it
/// takes, so a FLAC doesn't stay lossless. Local music plays straight from this
/// computer, each file as it is.
fn listening_stats_card(app: &mut App, ui: &mut Ui) {
    let summary = app.listening.stats_summary_filtered(app.replay_year);
    if summary.total_plays == 0 && app.replay_year.is_none() {
        return;
    }
    let hours = summary.total_secs / 3600;
    let mins = (summary.total_secs % 3600) / 60;
    let time_str = if hours > 0 { format!("{hours}h {mins}m") } else { format!("{mins}m") };
    egui::Frame::new()
        .fill(theme::glass(0.05))
        .stroke(egui::Stroke::new(1.0, theme::glass(0.14)))
        .corner_radius(12.0)
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                ui.label(egui::RichText::new("Listening Replay").font(theme::semibold(15.0)).color(theme::text()));
                ui.add_space(8.0);
                for (year_opt, label) in [(None, "All time"), (Some(2026), "2026"), (Some(2025), "2025")] {
                    if widgets::chip(ui, label, app.replay_year == year_opt).clicked() {
                        app.replay_year = year_opt;
                    }
                }
                if pill(ui, "Import", Some(icon::UPLOAD), false).clicked()
                    && let Some(path) = rfd::FileDialog::new().add_filter("JSON", &["json"]).pick_file()
                        && let Ok(content) = std::fs::read_to_string(&path) {
                            match app.listening.import_json(&content) {
                                Ok(n) => {
                                    app.save_listening();
                                    app.toast(format!("Imported {n} listening events"));
                                }
                                Err(e) => app.toast(format!("Import failed: {e}")),
                            }
                        }
                if pill(ui, "Export", Some(icon::DOWNLOAD), false).clicked()
                    && let Ok(json) = app.listening.export_json()
                        && let Some(path) = rfd::FileDialog::new().set_file_name("bitchord-listening-history.json").add_filter("JSON", &["json"]).save_file() {
                            let _ = std::fs::write(&path, json);
                            app.toast("Listening history exported");
                        }
            });
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(format!(
                    "{} plays · {} · {} tracks · {} artists",
                    summary.total_plays, time_str, summary.unique_tracks, summary.unique_artists
                ))
                .font(theme::regular(13.0))
                .color(theme::text_dim()),
            );
            if !summary.top_artists.is_empty() {
                ui.add_space(6.0);
                let top_line = summary
                    .top_artists
                    .iter()
                    .take(3)
                    .map(|(name, secs, _)| format!("{name} ({}m)", (*secs / 60).max(1)))
                    .collect::<Vec<_>>()
                    .join("  ·  ");
                ui.label(egui::RichText::new(format!("Top artists: {top_line}")).font(theme::regular(12.5)).color(theme::text_dim()));
            }
        });
    ui.add_space(12.0);
}

fn uploads_tab(app: &mut App, ui: &mut Ui, now: f64, rows: &Rows) {
    let plain = |_: usize, _: &Track| None;
    ui.label(RichText::new("Upload to YouTube Music").font(theme::bold(15.0)).color(theme::text()));
    ui.add_space(4.0);
    ui.label(RichText::new("Songs go into the account's cloud library, playable on any device. YouTube Music converts what it takes — MP3, M4A, FLAC, OGG and WMA — so a FLAC doesn't stay lossless.").font(theme::regular(13.0)).color(theme::text_dim()));
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        if pill(ui, "Upload to YouTube Music", Some(icon::UPLOAD), true).clicked() {
            app.pick_uploads(ui.ctx());
        }
        if app.uploads.as_ref().is_some_and(|u| !u.is_empty()) && pill(ui, "Shuffle", Some(icon::SHUFFLE), false).clicked() {
            let mut t = app.uploads.clone().unwrap_or_default();
            super::shuffle(&mut t);
            app.actions.push(Action::Play(t, 0));
        }
    });
    ui.add_space(12.0);
    if !app.logged_in {
        ui.label(RichText::new("Sign in to upload. Local music below works without an account.").font(theme::regular(13.0)).color(theme::text_dim()));
    } else if app.uploads.is_none() {
        placeholder(app, ui, now, 1, 48.0);
    } else if let Some(up) = &app.uploads {
        if up.is_empty() {
            ui.add_space(8.0);
            ui.label(RichText::new("No uploads yet").color(theme::text_dim()));
        } else {
            ui.horizontal(|ui| {
                sort_pill(ui, &mut app.sorts, &app.page, false);
            });
            ui.add_space(10.0);
        }
        let order = app.sorts.order("uploads", up);
        list(ui, rows, &app.liked, up, order.as_deref(), true, plain, ListCtx { sel: &mut app.selection, page: &app.page, own: false, reorder: None }, &mut app.row_drag, egui::Id::unique("uploads"), &mut app.actions);
    }
    ui.add_space(30.0);
    ui.label(RichText::new("Local music").font(theme::bold(15.0)).color(theme::text()));
    ui.add_space(4.0);
    ui.label(RichText::new("Songs from this computer, played straight from their files: nothing is uploaded, and a FLAC plays as the FLAC it is. Add files or a folder, or drop them anywhere on the window.").font(theme::regular(13.0)).color(theme::text_dim()));
    ui.add_space(10.0);
    let empty = app.local.is_empty();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(10.0, 8.0);
        if pill(ui, "Add music", Some(icon::MUSIC), false).clicked() {
            app.pick_local(ui.ctx());
        }
        if pill(ui, "Add folder", Some(icon::FOLDER_OPEN), false).clicked() {
            app.pick_local_folder(ui.ctx());
        }
        if let Some(dir) = app.local_music_dir.clone()
            && pill(ui, "Sync folder", Some(icon::SPARKLES), false).clicked() {
                let ctx = ui.ctx().clone();
                std::thread::Builder::new().name("local-sync".into()).spawn(move || {
                    let _ = crate::local::add_folder_recursive(&dir);
                    ctx.request_repaint();
                }).ok();
                app.toast("Scanning synced music folder…");
            }
        if !empty {
            if pill(ui, "Play", Some(icon::PLAY), true).clicked() {
                // All of them from the top, in the order it's sorted.
                let plays = match app.sorts.sorted("local", &app.local) {
                    Some(o) => o.iter().map(|&i| app.local[i].clone()).collect(),
                    None => app.local.clone(),
                };
                app.actions.push(Action::Play(plays, 0));
            }
            if pill(ui, "Shuffle", Some(icon::SHUFFLE), false).clicked() {
                let mut t = app.local.clone();
                super::shuffle(&mut t);
                app.actions.push(Action::Play(t, 0));
            }
            sort_pill_list(ui, &mut app.sorts, &app.page, "local", false);
        }
    });
    ui.add_space(12.0);
    if empty {
        ui.label(RichText::new("No local music yet").color(theme::text_dim()));
        return;
    }
    let order = app.sorts.order("local", &app.local);
    // Its rows pick nothing: the Select bar belongs to the uploads above, whose rows
    // are a different list.
    let mut no_sel = Selection::default();
    list(ui, rows, &app.liked, &app.local, order.as_deref(), true, plain, ListCtx { sel: &mut no_sel, page: &app.page, own: false, reorder: None }, &mut app.row_drag, egui::Id::unique("local"), &mut app.actions);
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum DlFilter {
    #[default]
    All,
    Completed,
    Failed,
}

fn draw_failed_downloads(app: &mut App, ui: &mut Ui, failed: &[crate::downloads::FailedDownload]) {
    if failed.is_empty() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
        ui.label(
            RichText::new(format!("Failed downloads ({})", failed.len()))
                .font(theme::bold(16.0))
                .color(theme::text()),
        );
        if pill(ui, "Retry All", Some(icon::DOWNLOAD), false).clicked() {
            for f in failed {
                app.actions.push(Action::Download(f.track.clone()));
                crate::downloads::remove_failure(&f.track.id);
            }
        }
        if pill(ui, "Clear All", Some(icon::X), false).clicked() {
            crate::downloads::clear_failures();
        }
    });
    ui.add_space(8.0);
    for f in failed {
        theme::card_frame()
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if pill(ui, "Remove", Some(icon::X), false).clicked() {
                            crate::downloads::remove_failure(&f.track.id);
                        }
                        if pill(ui, "Retry", Some(icon::DOWNLOAD), false).clicked() {
                            app.actions.push(Action::Download(f.track.clone()));
                            crate::downloads::remove_failure(&f.track.id);
                        }
                        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                            let artist = f.track.artist_line();
                            let title = if artist.is_empty() {
                                f.track.title.clone()
                            } else {
                                format!("{} — {artist}", f.track.title)
                            };
                            ui.add(
                                egui::Label::new(
                                    RichText::new(title)
                                        .font(theme::semibold(13.0))
                                        .color(theme::text()),
                                )
                                .truncate(),
                            );
                            ui.label(
                                RichText::new(&f.error)
                                    .font(theme::regular(12.0))
                                    .color(theme::RED),
                            );
                        });
                    });
                });
            });
        ui.add_space(6.0);
    }
}

fn downloads(app: &mut App, ui: &mut Ui, now: f64) {
    page_title(ui, "Downloads");
    let Some(songs) = &app.downloads else { return };
    let failed = crate::downloads::failed();
    ui.add_space(4.0);
    ui.label(
        RichText::new(format!("{} songs \u{2022} {}", songs.len(), crate::downloads::folder().display()))
            .font(theme::regular(13.0))
            .color(theme::text_dim()),
    );
    // Runs side by side, as many to a line as fit at 280 wide or more.
    let mut cancel = None;
    let (gap, full) = (8.0, ui.available_width());
    let cols = (((full + gap) / (280.0 + gap)).floor() as usize).max(1);
    let w = (full - gap * (cols - 1) as f32) / cols as f32;
    for line in app.download_runs.chunks(cols) {
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for r in line {
                if download_run(ui, r, run_thumbs(app, &r.key), w) {
                    cancel = Some(r.key.clone());
                }
            }
        });
    }
    if let Some(key) = cancel {
        app.actions.push(Action::CancelDownload(key));
    }
    // Filter pills: All / Completed / Failed (N).
    let filter_tab_id = egui::Id::unique("downloads-filter-tab");
    let mut filter = ui.data(|d| d.get_temp::<DlFilter>(filter_tab_id)).unwrap_or_default();
    if !songs.is_empty() || !failed.is_empty() {
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            if chip(ui, "All", filter == DlFilter::All).clicked() {
                filter = DlFilter::All;
                ui.data_mut(|d| d.insert_temp(filter_tab_id, filter));
            }
            if chip(ui, "Completed", filter == DlFilter::Completed).clicked() {
                filter = DlFilter::Completed;
                ui.data_mut(|d| d.insert_temp(filter_tab_id, filter));
            }
            let failed_label = format!("Failed ({})", failed.len());
            if chip(ui, &failed_label, filter == DlFilter::Failed).clicked() {
                filter = DlFilter::Failed;
                ui.data_mut(|d| d.insert_temp(filter_tab_id, filter));
            }
        });
    }
    ui.add_space(12.0);
    if filter == DlFilter::Failed {
        if failed.is_empty() {
            ui.label(RichText::new("No failed downloads").font(theme::semibold(15.0)).color(theme::text()));
            ui.add_space(4.0);
            ui.label(
                RichText::new("Downloads that fail will appear here so you can retry or dismiss them.")
                    .font(theme::regular(13.0))
                    .color(theme::text_dim()),
            );
        } else {
            draw_failed_downloads(app, ui, &failed);
        }
        let rows = Rows::new(app, now);
        draw_local_music(app, ui, &rows);
        return;
    }
    if songs.is_empty() {
        ui.label(RichText::new("No downloads yet").font(theme::semibold(16.0)).color(theme::text()));
        ui.add_space(4.0);
        ui.label(
            RichText::new("Right-click a song and choose Download, or a whole album or playlist from its page, to keep it on this computer, playable offline.")
                .font(theme::regular(13.0))
                .color(theme::text_dim()),
        );
        ui.add_space(10.0);
        if pill(ui, "Open folder", Some(icon::FOLDER_OPEN), false).clicked() {
            crate::downloads::open_folder();
        }
        if filter == DlFilter::All && !failed.is_empty() {
            ui.add_space(18.0);
            draw_failed_downloads(app, ui, &failed);
        }
        let rows = Rows::new(app, now);
        draw_local_music(app, ui, &rows);
        return;
    }
    let merged: Vec<Track>;
    let songs: &Vec<Track> = if app.sync_local_to_downloads && !app.local.is_empty() {
        let mut combined = songs.clone();
        let mut seen_ids: HashSet<String> = combined.iter().map(|t| t.id.clone()).collect();
        let mut seen_ta: HashSet<(String, String)> = combined
            .iter()
            .map(|t| (t.title.to_ascii_lowercase(), t.artist_line().to_ascii_lowercase()))
            .collect();
        for lt in &app.local {
            let ta = (lt.title.to_ascii_lowercase(), lt.artist_line().to_ascii_lowercase());
            if seen_ids.insert(lt.id.clone()) && seen_ta.insert(ta) {
                combined.push(lt.clone());
            }
        }
        merged = combined;
        &merged
    } else {
        songs
    };
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        if pill(ui, "Play", Some(icon::PLAY), true).clicked() {
            // All of them from the top, in the order they're sorted.
            let plays = match app.sorts.sorted("downloads", songs) {
                Some(o) => o.iter().map(|&i| songs[i].clone()).collect(),
                None => songs.clone(),
            };
            app.actions.push(Action::Play(plays, 0));
        }
        if pill(ui, "Shuffle", Some(icon::SHUFFLE), false).clicked() {
            let mut t = songs.clone();
            super::shuffle(&mut t);
            app.actions.push(Action::Play(t, 0));
        }
        if pill(ui, "Open folder", Some(icon::FOLDER_OPEN), false).clicked() {
            crate::downloads::open_folder();
        }
        sort_pill(ui, &mut app.sorts, &app.page, false);
    });
    ui.add_space(12.0);
    let rows = Rows::new(app, now);
    let order = app.sorts.order("downloads", songs);
    list(ui, &rows, &app.liked, songs, order.as_deref(), true, |_, _| None, ListCtx { sel: &mut app.selection, page: &app.page, own: false, reorder: None }, &mut app.row_drag, egui::Id::unique("downloads"), &mut app.actions);

    if filter == DlFilter::All && !failed.is_empty() {
        ui.add_space(22.0);
        draw_failed_downloads(app, ui, &failed);
    }

    draw_local_music(app, ui, &rows);
}

fn draw_local_music(app: &mut App, ui: &mut Ui, rows: &Rows) {
    if !app.local.is_empty() {
        ui.add_space(28.0);
        ui.label(RichText::new("Local music").font(theme::bold(16.0)).color(theme::text()));
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!("{} local files played directly from disk (FLAC, MP3, etc.).", app.local.len()))
                .font(theme::regular(13.0))
                .color(theme::text_dim()),
        );
        ui.add_space(10.0);

        // User-created local playlists (#36).
        if !app.local_playlists.is_empty() {
            let mut del_pl: Option<usize> = None;
            let mut dirty = false;
            let mut export_msg: Option<String> = None;
            let pl_count = app.local_playlists.len();
            for pi in 0..pl_count {
                let expanded_id = egui::Id::unique(("local-pl-expanded", pi));
                let renaming_id = egui::Id::unique(("local-pl-renaming", pi));
                let mut is_expanded = ui.data(|d| d.get_temp::<bool>(expanded_id)).unwrap_or(false);
                let mut rename_draft = ui.data(|d| d.get_temp::<String>(renaming_id));
                let pl_tracks = app.local_playlists[pi].resolve(&app.local);
                let pl_name = app.local_playlists[pi].name.clone();
                let mut swap_req: Option<(usize, usize)> = None;
                let mut remove_idx: Option<usize> = None;
                let mut new_name: Option<String> = None;

                theme::card_frame()
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                            if let Some(ref mut draft) = rename_draft {
                                let te = ui.add(
                                    egui::TextEdit::singleline(draft)
                                        .hint_text("Playlist name…")
                                        .desired_width(170.0),
                                );
                                let enter = te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                                if (pill(ui, "Save", Some(icon::CHECK), true).clicked() || enter) && !draft.trim().is_empty() {
                                    new_name = Some(draft.trim().to_owned());
                                    ui.data_mut(|d| d.remove::<String>(renaming_id));
                                } else if pill(ui, "Cancel", None, false).clicked() || esc {
                                    ui.data_mut(|d| d.remove::<String>(renaming_id));
                                } else {
                                    ui.data_mut(|d| d.insert_temp(renaming_id, draft.clone()));
                                }
                            } else {
                                ui.label(
                                    RichText::new(format!("{pl_name} ({})", pl_tracks.len()))
                                        .font(theme::semibold(13.0))
                                        .color(theme::text()),
                                );
                            }
                            if !pl_tracks.is_empty() && pill(ui, "Play", Some(icon::PLAY), false).clicked() {
                                app.actions.push(Action::Play(pl_tracks.clone(), 0));
                            }
                            if !pl_tracks.is_empty() && pill(ui, "Shuffle", Some(icon::SHUFFLE), false).clicked() {
                                let mut sh = pl_tracks.clone();
                                super::shuffle(&mut sh);
                                app.actions.push(Action::Play(sh, 0));
                            }
                            if pill(ui, "Export M3U8…", Some(icon::UPLOAD), false).clicked()
                                && let Some(path) = rfd::FileDialog::new()
                                    .set_title("Export playlist as M3U8")
                                    .set_file_name(format!("{pl_name}.m3u8"))
                                    .add_filter("M3U8 Playlist", &["m3u8"])
                                    .save_file()
                            {
                                match crate::m3u::export(&path, &pl_name, &pl_tracks) {
                                    Ok(()) => export_msg = Some(format!("Exported \u{201c}{pl_name}\u{201d} to M3U8")),
                                    Err(e) => export_msg = Some(format!("Export failed: {e}")),
                                }
                            }
                            if rename_draft.is_none() && pill(ui, "Rename", None, false).clicked() {
                                ui.data_mut(|d| d.insert_temp(renaming_id, pl_name.clone()));
                            }
                            let edit_label = if is_expanded { "Collapse" } else { "Expand/Edit" };
                            if pill(ui, edit_label, Some(if is_expanded { icon::CHEVRON_UP } else { icon::CHEVRON_DOWN }), is_expanded).clicked() {
                                is_expanded = !is_expanded;
                                ui.data_mut(|d| d.insert_temp(expanded_id, is_expanded));
                            }
                            if ui.button("×").on_hover_text("Delete local playlist").clicked() {
                                del_pl = Some(pi);
                            }
                        });

                        if is_expanded {
                            ui.add_space(6.0);
                            if pl_tracks.is_empty() {
                                ui.label(
                                    RichText::new("No tracks in this playlist.")
                                        .font(theme::regular(12.0))
                                        .color(theme::text_faint()),
                                );
                            } else {
                                for (ti, t) in pl_tracks.iter().enumerate() {
                                    ui.horizontal(|ui| {
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            if ui.button("×").on_hover_text("Remove track").clicked() {
                                                remove_idx = Some(ti);
                                            }
                                            if ui.add_enabled(ti + 1 < pl_tracks.len(), egui::Button::new("↓")).on_hover_text("Move down").clicked() {
                                                swap_req = Some((ti, ti + 1));
                                            }
                                            if ui.add_enabled(ti > 0, egui::Button::new("↑")).on_hover_text("Move up").clicked() {
                                                swap_req = Some((ti, ti - 1));
                                            }
                                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                                let artist = t.artist_line();
                                                let line = if artist.is_empty() {
                                                    format!("{}. {}", ti + 1, t.title)
                                                } else {
                                                    format!("{}. {} — {artist}", ti + 1, t.title)
                                                };
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(line)
                                                            .font(theme::regular(12.5))
                                                            .color(theme::text_dim()),
                                                    )
                                                    .truncate(),
                                                );
                                            });
                                        });
                                    });
                                }
                            }
                        }
                    });
                if let Some(name) = new_name {
                    app.local_playlists[pi].name = name;
                    dirty = true;
                }
                if let Some((a, b)) = swap_req {
                    let mut list = pl_tracks.clone();
                    if a < list.len() && b < list.len() {
                        list.swap(a, b);
                        app.local_playlists[pi].ids = list.iter().map(|t| t.id.clone()).collect();
                        app.local_playlists[pi].tracks = list;
                        dirty = true;
                    }
                }
                if let Some(ti) = remove_idx {
                    let mut list = pl_tracks;
                    if ti < list.len() {
                        list.remove(ti);
                        app.local_playlists[pi].ids = list.iter().map(|t| t.id.clone()).collect();
                        app.local_playlists[pi].tracks = list;
                        dirty = true;
                    }
                }
                ui.add_space(6.0);
            }
            if let Some(msg) = export_msg {
                app.toast(msg);
            }
            if let Some(pi) = del_pl {
                let len = app.local_playlists.len();
                app.local_playlists.remove(pi);
                ui.data_mut(|d| {
                    for k in 0..len {
                        d.remove::<bool>(egui::Id::unique(("local-pl-expanded", k)));
                        d.remove::<String>(egui::Id::unique(("local-pl-renaming", k)));
                    }
                });
                dirty = true;
            }
            if dirty {
                super::save_local_playlists(app.backend.data_dir(), &app.local_playlists);
            }
            ui.add_space(6.0);
        }

        let filter_id = egui::Id::unique("downloads-local-filter");
        let artist_id = egui::Id::unique("downloads-local-artist");
        let album_id = egui::Id::unique("downloads-local-album");
        let genre_id = egui::Id::unique("downloads-local-genre");
        let pl_name_id = egui::Id::unique("downloads-local-pl-name");
        let mut query = ui.data(|d| d.get_temp::<String>(filter_id)).unwrap_or_default();
        let mut artist_f = ui.data(|d| d.get_temp::<String>(artist_id)).unwrap_or_default();
        let mut album_f = ui.data(|d| d.get_temp::<String>(album_id)).unwrap_or_default();
        let mut genre_f = ui.data(|d| d.get_temp::<String>(genre_id)).unwrap_or_default();
        let mut pl_name = ui.data(|d| d.get_temp::<String>(pl_name_id)).unwrap_or_default();

        let mut artists: Vec<String> = app
            .local
            .iter()
            .map(|t| t.artist_line())
            .filter(|a| !a.is_empty())
            .collect();
        artists.sort();
        artists.dedup();
        let mut albums: Vec<String> = app
            .local
            .iter()
            .filter_map(|t| t.album.as_ref().map(|a| a.name.clone()))
            .filter(|a| !a.is_empty())
            .collect();
        albums.sort();
        albums.dedup();
        let genres = crate::local::genres();

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            if pill(ui, "Play local", Some(icon::PLAY), false).clicked() {
                app.actions.push(Action::Play(app.local.clone(), 0));
            }
            if pill(ui, "Shuffle local", Some(icon::SHUFFLE), false).clicked() {
                let mut t = app.local.clone();
                super::shuffle(&mut t);
                app.actions.push(Action::Play(t, 0));
            }
            if ui
                .add(
                    egui::TextEdit::singleline(&mut query)
                        .hint_text("Search local music…")
                        .desired_width(200.0),
                )
                .changed()
            {
                ui.data_mut(|d| d.insert_temp(filter_id, query.clone()));
            }
            let a_label = if artist_f.is_empty() { "All artists" } else { &artist_f };
            let abtn = dropdown_button(ui, a_label, 140.0, "Filter by artist");
            egui::Popup::menu(&abtn).show(|ui| {
                ui.set_width(180.0);
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    if option_row(ui, "All artists", artist_f.is_empty()).clicked() {
                        artist_f.clear();
                        ui.data_mut(|d| d.remove::<String>(artist_id));
                        ui.close();
                    }
                    for a in &artists {
                        if option_row(ui, a, artist_f == *a).clicked() {
                            artist_f = a.clone();
                            ui.data_mut(|d| d.insert_temp(artist_id, a.clone()));
                            ui.close();
                        }
                    }
                });
            });
            let al_label = if album_f.is_empty() { "All albums" } else { &album_f };
            let albtn = dropdown_button(ui, al_label, 140.0, "Filter by album");
            egui::Popup::menu(&albtn).show(|ui| {
                ui.set_width(180.0);
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    if option_row(ui, "All albums", album_f.is_empty()).clicked() {
                        album_f.clear();
                        ui.data_mut(|d| d.remove::<String>(album_id));
                        ui.close();
                    }
                    for al in &albums {
                        if option_row(ui, al, album_f == *al).clicked() {
                            album_f = al.clone();
                            ui.data_mut(|d| d.insert_temp(album_id, al.clone()));
                            ui.close();
                        }
                    }
                });
            });
            if !genres.is_empty() {
                let g_label = if genre_f.is_empty() { "All genres" } else { &genre_f };
                let gbtn = dropdown_button(ui, g_label, 140.0, "Filter by genre");
                egui::Popup::menu(&gbtn).show(|ui| {
                    ui.set_width(180.0);
                    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        if option_row(ui, "All genres", genre_f.is_empty()).clicked() {
                            genre_f.clear();
                            ui.data_mut(|d| d.remove::<String>(genre_id));
                            ui.close();
                        }
                        for g in &genres {
                            if option_row(ui, g, genre_f == *g).clicked() {
                                genre_f = g.clone();
                                ui.data_mut(|d| d.insert_temp(genre_id, g.clone()));
                                ui.close();
                            }
                        }
                    });
                });
            }
            if (!query.is_empty() || !artist_f.is_empty() || !album_f.is_empty() || !genre_f.is_empty()) && pill(ui, "Clear", None, false).clicked() {
                query.clear();
                artist_f.clear();
                album_f.clear();
                genre_f.clear();
                ui.data_mut(|d| {
                    d.remove::<String>(filter_id);
                    d.remove::<String>(artist_id);
                    d.remove::<String>(album_id);
                    d.remove::<String>(genre_id);
                });
            }
        });
        ui.add_space(6.0);
        let q = query.trim().to_ascii_lowercase();
        let any_filter = !q.is_empty() || !artist_f.is_empty() || !album_f.is_empty() || !genre_f.is_empty();
        let filtered_idx: Option<Vec<usize>> = any_filter.then(|| {
            app.local
                .iter()
                .enumerate()
                .filter(|(_, t)| {
                    (q.is_empty()
                        || t.title.to_ascii_lowercase().contains(&q)
                        || t.artist_line().to_ascii_lowercase().contains(&q)
                        || t.album.as_ref().map(|a| a.name.as_str()).unwrap_or("").to_ascii_lowercase().contains(&q))
                        && (artist_f.is_empty() || t.artist_line() == artist_f)
                        && (album_f.is_empty() || t.album.as_ref().map(|a| a.name.as_str()).unwrap_or("") == album_f)
                        && (genre_f.is_empty() || crate::local::genre_of(&t.id).as_deref() == Some(genre_f.as_str()))
                })
                .map(|(i, _)| i)
                .collect()
        });
        // Save filtered (or all) local tracks as a local playlist (#36).
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            if ui
                .add(
                    egui::TextEdit::singleline(&mut pl_name)
                        .hint_text("New local playlist name…")
                        .desired_width(190.0),
                )
                .changed()
            {
                ui.data_mut(|d| d.insert_temp(pl_name_id, pl_name.clone()));
            }
            let save_count = filtered_idx.as_ref().map_or(app.local.len(), Vec::len);
            if !pl_name.trim().is_empty() && save_count > 0 && pill(ui, &format!("+ Save ({save_count})"), None, false).clicked() {
                let tracks: Vec<Track> = match &filtered_idx {
                    Some(idxs) => idxs.iter().map(|&i| app.local[i].clone()).collect(),
                    None => app.local.clone(),
                };
                let ids: Vec<String> = tracks.iter().map(|t| t.id.clone()).collect();
                let name = pl_name.trim().to_owned();
                app.local_playlists.push(super::LocalPlaylist { name: name.clone(), ids, tracks });
                super::save_local_playlists(app.backend.data_dir(), &app.local_playlists);
                pl_name.clear();
                ui.data_mut(|d| d.remove::<String>(pl_name_id));
                app.toast(format!("Saved local playlist \u{201c}{name}\u{201d}"));
            }
            if pill(ui, "Import M3U / CSV…", None, false).clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .set_title("Import playlist (M3U / M3U8 / CSV)")
                    .add_filter("Playlists", &["m3u", "m3u8", "csv"])
                    .pick_file()
            {
                let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
                let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Imported Playlist").to_owned();
                let parsed = if ext == "csv" {
                    std::fs::read_to_string(&path).map(|text| crate::m3u::parse_csv(&text, &stem)).map_err(|e| anyhow::anyhow!("{e}"))
                } else {
                    crate::m3u::parse(&path)
                };
                match parsed {
                    Ok(pl) => {
                        let mut matched_tracks: Vec<Track> = Vec::new();
                        let mut matched_ids: Vec<String> = Vec::new();
                        for entry in &pl.entries {
                            // Prefer an existing local file match; otherwise keep YouTube/URI tracks directly.
                            let candidate = crate::m3u::entry_to_track(entry);
                            let local_hit = app.local.iter().find(|lt| {
                                lt.id == candidate.id
                                    || (lt.title.eq_ignore_ascii_case(&entry.title)
                                        && (entry.artist.is_empty()
                                            || lt.artist_line().to_ascii_lowercase().contains(&entry.artist.to_ascii_lowercase())))
                            });
                            let chosen = local_hit.cloned().unwrap_or(candidate);
                            if !chosen.id.is_empty() && !matched_ids.contains(&chosen.id) {
                                matched_ids.push(chosen.id.clone());
                                matched_tracks.push(chosen);
                            }
                        }
                        let count = matched_tracks.len();
                        let total = pl.entries.len();
                        app.local_playlists.push(super::LocalPlaylist {
                            name: pl.name.clone(),
                            ids: matched_ids,
                            tracks: matched_tracks,
                        });
                        super::save_local_playlists(app.backend.data_dir(), &app.local_playlists);
                        app.toast(format!("Imported \u{201c}{}\u{201d} ({count}/{total} tracks)", pl.name));
                    }
                    Err(e) => app.toast(format!("Import failed: {e}")),
                }
            }
        });
        ui.add_space(10.0);
        if let Some(ref idxs) = filtered_idx
            && idxs.is_empty()
        {
            ui.label(RichText::new("No local tracks match your filter.").font(theme::regular(13.0)).color(theme::text_faint()));
        } else {
            list(
                ui,
                rows,
                &app.liked,
                &app.local,
                filtered_idx.as_deref(),
                true,
                |_, _| None,
                ListCtx { sel: &mut app.selection, page: &app.page, own: false, reorder: None },
                &mut app.row_drag,
                egui::Id::unique("downloads-local"),
                &mut app.actions,
            );
        }
    }
}


pub(super) use super::settings_pages::*;
