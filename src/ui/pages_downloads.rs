//! Downloads, local music, and local playlists page UI.

use std::collections::{BTreeMap, HashSet};

use egui::{Color32, Rect, RichText, Sense, Ui, Vec2, pos2, vec2};

use super::super::widgets::{self, chip, paint_cover, pill};
use super::super::{Action, App};
use super::{ListCtx, Rows, dropdown_button, list, option_row, page_title, sort_pill};
use crate::model::{Target, Thumb, Track};
use crate::theme::{self, icon};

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
                            let err_color = if theme::light() {
                                Color32::from_rgb(0xC0, 0x26, 0x38)
                            } else {
                                theme::RED
                            };
                            ui.label(
                                RichText::new(&f.error)
                                    .font(theme::regular(12.0))
                                    .color(err_color),
                            );
                        });
                    });
                });
            });
        ui.add_space(6.0);
    }
}

fn draw_download_summary(ui: &mut Ui, songs: &[Track]) {
    if songs.is_empty() {
        return;
    }
    let mut formats: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut sources: BTreeMap<String, usize> = BTreeMap::new();
    for t in songs {
        if let Some(fmt) = crate::downloads::format_label(&t.id) {
            *formats.entry(fmt).or_insert(0) += 1;
        }
        if let Some(src) = crate::downloads::source_of(&t.id) {
            let src = src.trim();
            if !src.is_empty() {
                *sources.entry(src.to_owned()).or_insert(0) += 1;
            }
        }
    }
    if formats.is_empty() && sources.is_empty() {
        return;
    }
    let mut fmt_list: Vec<(&'static str, usize)> = formats.into_iter().collect();
    fmt_list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let mut src_list: Vec<(String, usize)> = sources.into_iter().collect();
    src_list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
        let badge = |ui: &mut Ui, text: &str| {
            egui::Frame::new()
                .fill(theme::glass(0.06))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(8, 2))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(text)
                            .font(theme::semibold(11.5))
                            .color(theme::text_dim()),
                    );
                });
        };
        for (fmt, count) in &fmt_list {
            badge(ui, &format!("{fmt} \u{00b7} {count}"));
        }
        for (src, count) in &src_list {
            badge(ui, &format!("{src} \u{00b7} {count}"));
        }
    });
}

/// Crisp vector pencil icon centered in `rect` for the cover edit hover overlay.
fn paint_pencil(p: &egui::Painter, center: egui::Pos2, size: f32, color: Color32) {
    let r = size * 0.5;
    let stroke = egui::Stroke::new((size * 0.12).max(1.2), color);
    // Shaft diagonal from bottom-left tip toward top-right end.
    let tip = pos2(center.x - r * 0.85, center.y + r * 0.85);
    let b1 = pos2(center.x - r * 0.35, center.y + r * 0.72);
    let b2 = pos2(center.x - r * 0.72, center.y + r * 0.35);
    let t1 = pos2(center.x + r * 0.65, center.y - r * 0.28);
    let t2 = pos2(center.x + r * 0.28, center.y - r * 0.65);
    p.add(egui::Shape::closed_line(vec![tip, b1, t1, t2, b2], stroke));
    p.line_segment([pos2(center.x + r * 0.06, center.y - r * 0.43), pos2(center.x + r * 0.43, center.y - r * 0.06)], stroke);
}

pub(super) fn downloads(app: &mut App, ui: &mut Ui, now: f64) {
    page_title(ui, "Downloads");
    let Some(songs) = &app.downloads else { return };
    let failed = crate::downloads::failed();
    ui.add_space(4.0);
    ui.label(
        RichText::new(format!("{} songs \u{2022} {}", songs.len(), crate::downloads::folder().display()))
            .font(theme::regular(13.0))
            .color(theme::text_dim()),
    );
    draw_download_summary(ui, songs);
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
            super::super::shuffle(&mut t);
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
                let pl_cover = app.local_playlists[pi].cover.clone();
                let mut swap_req: Option<(usize, usize)> = None;
                let mut remove_idx: Option<usize> = None;
                let mut new_name: Option<String> = None;
                let mut new_cover: Option<String> = None;

                theme::card_frame()
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing = vec2(10.0, 6.0);
                            // 40×40 rounded cover square with pencil hover overlay to upload a custom cover.
                            let (cover_rect, cover_resp) = ui.allocate_exact_size(Vec2::splat(40.0), Sense::click());
                            let radius = 6.0;
                            if let Some(ref uri) = pl_cover
                                && !uri.is_empty()
                            {
                                let cover_thumbs = [Thumb { url: uri.clone(), width: 0, height: 0 }];
                                paint_cover(ui, cover_rect, &cover_thumbs, radius, 1.0);
                            } else if let Some(first) = pl_tracks.first()
                                && !first.thumbs.is_empty()
                            {
                                paint_cover(ui, cover_rect, &first.thumbs, radius, 1.0);
                            } else {
                                ui.painter().rect_filled(cover_rect, radius, theme::glass(0.07));
                                widgets::icon_at(ui, cover_rect.center(), icon::MUSIC, 18.0, theme::text_faint());
                            }
                            if cover_resp.hovered() || cover_resp.has_focus() {
                                ui.painter().rect_filled(cover_rect, radius, Color32::from_black_alpha(140));
                                paint_pencil(ui.painter(), cover_rect.center(), 15.0, Color32::WHITE);
                            }
                            if cover_resp
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text("Change playlist cover")
                                .clicked()
                                && let Some(path) = rfd::FileDialog::new()
                                    .set_title("Choose playlist cover")
                                    .add_filter("Images", &["png", "jpg", "jpeg", "webp"])
                                    .pick_file()
                            {
                                let covers_dir = app.backend.data_dir().join("local-covers");
                                match std::fs::read(&path) {
                                    Ok(bytes) => match crate::local::save_cover(&covers_dir, &bytes) {
                                        Some(name) => {
                                            new_cover = Some(format!("{}{name}", crate::local::COVER));
                                            export_msg = Some(format!("Updated cover for \u{201c}{pl_name}\u{201d}"));
                                        }
                                        None => {
                                            export_msg = Some("Unsupported image format (use PNG, JPG, or WebP)".to_owned());
                                        }
                                    },
                                    Err(e) => {
                                        export_msg = Some(format!("Could not read image: {e}"));
                                    }
                                }
                            }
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
                                    super::super::shuffle(&mut sh);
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
                if let Some(cover) = new_cover {
                    app.local_playlists[pi].cover = Some(cover);
                    dirty = true;
                }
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
                super::super::save_local_playlists(app.backend.data_dir(), &app.local_playlists);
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
                super::super::shuffle(&mut t);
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
                app.local_playlists.push(super::super::LocalPlaylist { name: name.clone(), ids, tracks, cover: None });
                super::super::save_local_playlists(app.backend.data_dir(), &app.local_playlists);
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
                        app.local_playlists.push(super::super::LocalPlaylist {
                            name: pl.name.clone(),
                            ids: matched_ids,
                            tracks: matched_tracks,
                            cover: None,
                        });
                        super::super::save_local_playlists(app.backend.data_dir(), &app.local_playlists);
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
