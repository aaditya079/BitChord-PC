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
        .with_inner_size([640.0, 96.0])
        .with_min_inner_size([320.0, 64.0])
        .with_max_inner_size([1400.0, 320.0])
        .with_resizable(true)
        .with_mouse_passthrough(locked);

    let mut close_req = false;
    let mut toggle_lock = false;

    ctx.show_viewport_immediate(id, builder, |vctx, _| {
        crate::thumbar::detach_owner_window("BitChord Lyrics");
        if vctx.input(|i| i.viewport().close_requested()) {
            close_req = true;
            return;
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(Color32::TRANSPARENT))
            .show(vctx, |ui| {
                let vis = &mut ui.style_mut().visuals;
                vis.window_fill = Color32::TRANSPARENT;
                vis.panel_fill = Color32::TRANSPARENT;
                let r = ui.max_rect().shrink(4.0);
                let hovered = !locked && ui.rect_contains_pointer(r);
                let hover_t = theme::anim_bool(ui.ctx(), ui.scope_id().with("desk-lyrics-hover"), hovered, 0.16);

                // Transparent by default; subtle frosted glass & accent border fade in on hover when unlocked.
                if hover_t > 0.01 {
                    let bg_alpha = if disable_blur { (190.0 * hover_t) as u8 } else { (118.0 * hover_t) as u8 };
                    ui.painter().rect_filled(r, CornerRadius::same(16), Color32::from_rgba_unmultiplied(14, 14, 18, bg_alpha));
                    ui.painter().rect_stroke(
                        r,
                        CornerRadius::same(16),
                        egui::Stroke::new(1.0, theme::with_alpha(accent, 0.42 * hover_t)),
                        egui::StrokeKind::Inside,
                    );
                }

                // Bottom-right resize grip when hovered & unlocked (frameless window resize).
                let grip_r = egui::Rect::from_min_max(pos2(r.right() - 18.0, r.bottom() - 18.0), r.max);
                if !locked {
                    let grip_resp = ui.interact(grip_r, ui.scope_id().with("desk-lyrics-resize"), Sense::drag())
                        .on_hover_cursor(egui::CursorIcon::ResizeNwSe);
                    if grip_resp.drag_started() {
                        ui.ctx().send_viewport_cmd(ViewportCommand::BeginResize(egui::ResizeDirection::SouthEast));
                    }
                }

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

                // Smooth fade/lift transition whenever the active lyric line changes.
                let line_hash = ui.scope_id().with(&main_text);
                let now = ui.input(|i| i.time);
                let state_id = ui.scope_id().with("desk-lyrics-line-state");
                let (prev_id, changed_at) = ui
                    .data(|d| d.get_temp::<(egui::Id, f64)>(state_id))
                    .unwrap_or((line_hash, now - 1.0));
                let changed_at = if prev_id != line_hash {
                    ui.data_mut(|d| d.insert_temp(state_id, (line_hash, now)));
                    now
                } else {
                    ui.data_mut(|d| d.insert_temp(state_id, (prev_id, changed_at)));
                    changed_at
                };
                let fade = ((now - changed_at) as f32 / 0.22).clamp(0.0, 1.0);
                if fade < 1.0 {
                    ui.ctx().request_repaint();
                    ctx.request_repaint();
                }
                let lift = (1.0 - fade) * 6.0;

                let primary_px = (r.height() * 0.25).clamp(15.0, 44.0);
                let sub_px = (r.height() * 0.16).clamp(11.0, 26.0);
                let max_w = (r.width() - 64.0).max(120.0);

                let has_next = next_line.as_deref().is_some_and(|s| !s.is_empty());
                let primary_y = if has_next { r.center().y - sub_px * 0.72 } else { r.center().y } + lift;

                // Soft ambient accent aura + drop shadow behind the active lyric so it pops on transparent backgrounds.
                let primary_galley = widgets::galley(ui, &main_text, FontId::proportional(primary_px), Color32::WHITE, max_w);
                let p_pos = pos2(r.center().x - primary_galley.size().x / 2.0, primary_y - primary_galley.size().y / 2.0);
                let glow_galley = widgets::galley(ui, &main_text, FontId::proportional(primary_px), theme::with_alpha(accent, 0.38 * fade), max_w);
                let shadow_galley = widgets::galley(ui, &main_text, FontId::proportional(primary_px), Color32::from_rgba_unmultiplied(0, 0, 0, (190.0 * fade) as u8), max_w);
                ui.painter().galley(p_pos + Vec2::new(0.0, 2.0), shadow_galley, Color32::TRANSPARENT);
                ui.painter().galley(p_pos + Vec2::new(0.0, 0.0), glow_galley, Color32::TRANSPARENT);
                ui.painter().galley(p_pos, primary_galley, Color32::from_rgba_unmultiplied(255, 255, 255, (255.0 * fade) as u8));

                if let Some(next) = next_line.as_deref().filter(|s| !s.is_empty()) {
                    let sub_col = Color32::from_rgba_unmultiplied(225, 230, 240, (175.0 * fade) as u8);
                    let sub_shadow = Color32::from_rgba_unmultiplied(0, 0, 0, (150.0 * fade) as u8);
                    let sub_galley = widgets::galley(ui, next, FontId::proportional(sub_px), sub_col, max_w);
                    let sub_sh_galley = widgets::galley(ui, next, FontId::proportional(sub_px), sub_shadow, max_w);
                    let s_pos = pos2(r.center().x - sub_galley.size().x / 2.0, r.center().y + primary_px * 0.72 + lift * 0.5 - sub_galley.size().y / 2.0);
                    ui.painter().galley(s_pos + Vec2::new(0.0, 1.5), sub_sh_galley, Color32::TRANSPARENT);
                    ui.painter().galley(s_pos, sub_galley, sub_col);
                }

                // Controls & resize indicator on hover when unlocked.
                if hover_t > 0.05 {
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
                    let icon_col = Color32::from_rgba_unmultiplied(235, 235, 240, (220.0 * hover_t) as u8);
                    ui.painter().text(lock_r.center(), Align2::CENTER_CENTER, icon::PIN.to_string(), FontId::proportional(12.0), icon_col);
                    ui.painter().text(close_r.center(), Align2::CENTER_CENTER, icon::X.to_string(), FontId::proportional(12.0), icon_col);
                    // Subtle resize corner ticks
                    let c = grip_r.max - Vec2::splat(5.0);
                    let stroke = egui::Stroke::new(1.5, theme::with_alpha(accent, 0.7 * hover_t));
                    ui.painter().line_segment([c - Vec2::new(7.0, 0.0), c - Vec2::new(0.0, 7.0)], stroke);
                    ui.painter().line_segment([c - Vec2::new(3.5, 0.0), c - Vec2::new(0.0, 3.5)], stroke);
                }
            });
        if playing && let Some(ms) = wait_ms {
            let dur = std::time::Duration::from_millis(ms);
            vctx.request_repaint_after(dur);
            ctx.request_repaint_after(dur);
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
