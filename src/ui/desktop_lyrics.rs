//! Standalone always-on-top desktop lyrics window: a borderless translucent OS
//! viewport showing the current and upcoming synced lyric lines over other apps.

use egui::{Align2, Color32, CornerRadius, FontId, Sense, Vec2, ViewportBuilder, ViewportCommand, ViewportId, pos2};

use super::{App, theme, widgets};
use theme::icon;

pub(super) fn draw(app: &mut App, ctx: &egui::Context) {
    if !app.desktop_lyrics {
        return;
    }
    let Some(track) = app.current().cloned() else {
        return;
    };

    let (current_line, next_line, wait_ms) = active_lines(app);
    let accent = app.accent_color();
    let locked = app.desktop_lyrics_locked;
    let playing = app.playing();
    let disable_blur = app.disable_blur;

    let id = ViewportId::from_hash_of("bitchord-desktop-lyrics");
    let builder = ViewportBuilder::default()
        .with_title("BitChord Lyrics")
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_taskbar(false)
        .with_inner_size([620.0, 92.0])
        .with_resizable(false)
        .with_mouse_passthrough(locked);

    let mut close_req = false;
    let mut toggle_lock = false;

    ctx.show_viewport_immediate(id, builder, |vctx, _| {
        if vctx.input(|i| i.viewport().close_requested()) {
            close_req = true;
            return;
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(vctx, |ui| {
                let r = ui.max_rect().shrink(4.0);
                let bg = if disable_blur {
                    Color32::from_rgba_unmultiplied(16, 16, 20, 238)
                } else {
                    Color32::from_rgba_unmultiplied(16, 16, 20, 196)
                };
                ui.painter().rect_filled(r, CornerRadius::same(16), bg);
                ui.painter().rect_stroke(
                    r,
                    CornerRadius::same(16),
                    egui::Stroke::new(1.0, theme::with_alpha(accent, 0.35)),
                    egui::StrokeKind::Inside,
                );

                // Drag whole surface when unlocked.
                let drag_resp = ui.interact(r, ui.scope_id().with("desk-lyrics-drag"), Sense::click_and_drag());
                if !locked && drag_resp.drag_started() {
                    ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
                }

                let main_text = current_line
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        let artists = track.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
                        if artists.is_empty() {
                            format!("♪  {}", track.title)
                        } else {
                            format!("♪  {} — {artists}", track.title)
                        }
                    });

                let max_w = r.width() - 72.0;
                let primary_galley = widgets::galley(ui, &main_text, FontId::proportional(19.0), Color32::WHITE, max_w);
                let has_next = next_line.as_deref().is_some_and(|s| !s.is_empty());
                let primary_y = if has_next { r.center().y - 11.0 } else { r.center().y };
                ui.painter().galley(
                    pos2(r.center().x - primary_galley.size().x / 2.0, primary_y - primary_galley.size().y / 2.0),
                    primary_galley,
                    Color32::WHITE,
                );

                if let Some(next) = next_line.as_deref().filter(|s| !s.is_empty()) {
                    let sub_galley = widgets::galley(
                        ui,
                        next,
                        FontId::proportional(13.0),
                        Color32::from_rgba_unmultiplied(210, 214, 224, 170),
                        max_w,
                    );
                    ui.painter().galley(
                        pos2(r.center().x - sub_galley.size().x / 2.0, r.center().y + 15.0 - sub_galley.size().y / 2.0),
                        sub_galley,
                        Color32::from_rgba_unmultiplied(210, 214, 224, 170),
                    );
                }

                // Controls on hover when unlocked.
                if !locked && ui.rect_contains_pointer(r) {
                    let close_r = egui::Rect::from_center_size(pos2(r.right() - 18.0, r.top() + 18.0), Vec2::splat(22.0));
                    let lock_r = egui::Rect::from_center_size(pos2(r.right() - 44.0, r.top() + 18.0), Vec2::splat(22.0));
                    if ui
                        .interact(close_r, ui.scope_id().with("desk-lyrics-close"), Sense::click())
                        .on_hover_text("Close desktop lyrics")
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        close_req = true;
                    }
                    if ui
                        .interact(lock_r, ui.scope_id().with("desk-lyrics-lock"), Sense::click())
                        .on_hover_text("Lock click-through (unlock in Settings › Lyrics)")
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        toggle_lock = true;
                    }
                    ui.painter().text(
                        lock_r.center(),
                        Align2::CENTER_CENTER,
                        icon::PIN.to_string(),
                        FontId::proportional(12.0),
                        Color32::from_rgba_unmultiplied(230, 230, 235, 200),
                    );
                    ui.painter().text(
                        close_r.center(),
                        Align2::CENTER_CENTER,
                        icon::X.to_string(),
                        FontId::proportional(12.0),
                        Color32::from_rgba_unmultiplied(230, 230, 235, 200),
                    );
                }
            });
        if playing && let Some(ms) = wait_ms {
            vctx.request_repaint_after(std::time::Duration::from_millis(ms));
        }
    });

    if close_req {
        app.desktop_lyrics = false;
    }
    if toggle_lock {
        app.desktop_lyrics_locked = !app.desktop_lyrics_locked;
    }
}

fn active_lines(app: &App) -> (Option<String>, Option<String>, Option<u64>) {
    let Some((id, set)) = &app.lyrics else {
        return (None, None, None);
    };
    let Some(lyrics) = app.lyric_prefs.choose(id, set).and_then(|p| set.get(p)) else {
        return (None, None, None);
    };
    if lyrics.sync == crate::lyrics::Sync::None {
        return (None, None, None);
    }
    let offset = app.lyric_prefs.offset(id, lyrics.provider, lyrics.sync == crate::lyrics::Sync::Word);
    let pos_ms = ((app.audio.status.position().as_secs_f64() + offset) * 1000.0).round().max(0.0) as i32;
    let idx = lyrics
        .lines
        .iter()
        .enumerate()
        .rfind(|(_, l)| !l.instrumental && l.start <= pos_ms && !l.text.trim().is_empty())
        .map(|(i, _)| i);
    let Some(i) = idx else {
        let first = lyrics.lines.iter().find(|l| !l.instrumental && !l.text.trim().is_empty());
        let wait = first.map(|l| (l.start - pos_ms).clamp(50, 2000) as u64);
        return (None, first.map(|l| l.text.trim().to_owned()), wait);
    };
    let cur = Some(lyrics.lines[i].text.trim().to_owned());
    let next_row = lyrics.lines[(i + 1)..]
        .iter()
        .find(|l| !l.instrumental && !l.text.trim().is_empty());
    let wait = next_row.map(|l| (l.start - pos_ms).clamp(50, 2000) as u64);
    (cur, next_row.map(|l| l.text.trim().to_owned()), wait)
}
