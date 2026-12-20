//! Standalone always-on-top desktop lyrics window: a borderless translucent OS
//! viewport showing the current and upcoming synced lyric lines over other apps.

use egui::{Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, Vec2, ViewportBuilder, ViewportCommand, ViewportId, pos2, vec2};

use super::{App, theme, widgets};

const MIN_SIZE: Vec2 = vec2(320.0, 64.0);
const MAX_SIZE: Vec2 = vec2(1400.0, 320.0);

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
        .with_min_inner_size(MIN_SIZE)
        .with_max_inner_size(MAX_SIZE)
        .with_resizable(true)
        .with_mouse_passthrough(locked);

    let mut close_req = false;
    let mut toggle_lock = false;

    ctx.show_viewport_immediate(id, builder, |vctx, _| {
        crate::thumbar::configure_overlay_window("BitChord Lyrics");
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

                // Transparent by default (zero background rect when not hovered);
                // subtle frosted-glass pill & accent border fade in smoothly on hover when unlocked.
                if hover_t > 0.01 {
                    let bg_alpha = if disable_blur { (190.0 * hover_t) as u8 } else { (118.0 * hover_t) as u8 };
                    ui.painter().rect_filled(r, CornerRadius::same(16), Color32::from_rgba_unmultiplied(14, 14, 18, bg_alpha));
                    ui.painter().rect_stroke(
                        r,
                        CornerRadius::same(16),
                        Stroke::new(1.0, theme::with_alpha(accent, 0.45 * hover_t)),
                        egui::StrokeKind::Inside,
                    );
                }

                // Controls & resize grip are registered BEFORE drag_resp so they always win pointer events.
                let close_r = Rect::from_center_size(pos2(r.right() - 20.0, r.top() + 20.0), Vec2::splat(22.0));
                let lock_r = Rect::from_center_size(pos2(r.right() - 46.0, r.top() + 20.0), Vec2::splat(22.0));
                let grip_r = Rect::from_min_max(pos2(r.right() - 20.0, r.bottom() - 20.0), r.max);

                let (close_hovered, lock_hovered, grip_busy) = if !locked {
                    let close_resp = ui
                        .interact(close_r, ui.scope_id().with("desk-lyrics-close"), Sense::click())
                        .on_hover_text("Close desktop lyrics")
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if close_resp.clicked() {
                        close_req = true;
                    }
                    let lock_resp = ui
                        .interact(lock_r, ui.scope_id().with("desk-lyrics-lock"), Sense::click())
                        .on_hover_text("Lock click-through (unlock in Settings › Lyrics)")
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    if lock_resp.clicked() {
                        toggle_lock = true;
                    }
                    let grip_resp = ui
                        .interact(grip_r, ui.scope_id().with("desk-lyrics-resize"), Sense::drag())
                        .on_hover_cursor(egui::CursorIcon::ResizeNwSe);
                    if grip_resp.drag_started() {
                        ui.ctx().send_viewport_cmd(ViewportCommand::BeginResize(egui::ResizeDirection::SouthEast));
                    }
                    if grip_resp.dragged() {
                        let delta = grip_resp.drag_delta();
                        if delta != Vec2::ZERO {
                            let cur = ui
                                .ctx()
                                .input(|i| i.viewport().inner_rect.map(|vr| vr.size()))
                                .unwrap_or_else(|| r.size() + Vec2::splat(8.0));
                            let next = Vec2::new(
                                (cur.x + delta.x).clamp(MIN_SIZE.x, MAX_SIZE.x),
                                (cur.y + delta.y).clamp(MIN_SIZE.y, MAX_SIZE.y),
                            );
                            ui.ctx().send_viewport_cmd(ViewportCommand::InnerSize(next));
                        }
                    }
                    (close_resp.hovered(), lock_resp.hovered(), grip_resp.hovered() || grip_resp.dragged())
                } else {
                    (false, false, false)
                };

                // Drag whole surface when unlocked, excluding buttons and resize grip.
                let drag_resp = ui.interact(r, ui.scope_id().with("desk-lyrics-drag"), Sense::click_and_drag());
                if !locked && !close_hovered && !lock_hovered && !grip_busy && drag_resp.drag_started() {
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

                // Smooth cubic ease-out slide-up + fade-in whenever the active lyric line changes.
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
                let raw_t = ((now - changed_at) as f32 / 0.26).clamp(0.0, 1.0);
                let fade = 1.0 - (1.0 - raw_t).powi(3);
                if raw_t < 1.0 {
                    ui.ctx().request_repaint();
                    ctx.request_repaint();
                }
                let lift = (1.0 - fade) * 8.0;

                let primary_px = (r.height() * 0.25).clamp(15.0, 44.0);
                let sub_px = (r.height() * 0.16).clamp(11.0, 26.0);
                let max_w = (r.width() - 64.0).max(120.0);

                let has_next = next_line.as_deref().is_some_and(|s| !s.is_empty());
                let primary_y = if has_next { r.center().y - sub_px * 0.78 } else { r.center().y - 3.0 } + lift;

                // Multi-layer soft text shadow + ambient accent glow behind the active lyric.
                let primary_galley = widgets::galley(ui, &main_text, FontId::proportional(primary_px), Color32::WHITE, max_w);
                let p_pos = pos2(r.center().x - primary_galley.size().x / 2.0, primary_y - primary_galley.size().y / 2.0);
                let deep_shadow = widgets::galley(
                    ui,
                    &main_text,
                    FontId::proportional(primary_px),
                    Color32::from_rgba_unmultiplied(0, 0, 0, (195.0 * fade) as u8),
                    max_w,
                );
                let soft_shadow = widgets::galley(
                    ui,
                    &main_text,
                    FontId::proportional(primary_px),
                    Color32::from_rgba_unmultiplied(0, 0, 0, (135.0 * fade) as u8),
                    max_w,
                );
                let glow_galley = widgets::galley(
                    ui,
                    &main_text,
                    FontId::proportional(primary_px),
                    theme::with_alpha(accent, 0.42 * fade),
                    max_w,
                );
                ui.painter().galley(p_pos + vec2(0.0, 2.5), deep_shadow, Color32::TRANSPARENT);
                ui.painter().galley(p_pos + vec2(0.0, 1.0), soft_shadow, Color32::TRANSPARENT);
                ui.painter().galley(p_pos, glow_galley, Color32::TRANSPARENT);
                ui.painter().galley(p_pos, primary_galley.clone(), Color32::from_rgba_unmultiplied(255, 255, 255, (255.0 * fade) as u8));

                // Subtle animated accent underline / breathing aura + shimmer beneath the active line.
                let pulse = if playing { 0.5 + 0.5 * (now * 2.4).sin() as f32 } else { 0.35 };
                let bar_w = (primary_galley.size().x * 0.55).clamp(36.0, max_w * 0.7) * (0.5 + 0.5 * fade);
                let bar_y = p_pos.y + primary_galley.size().y + 3.0;
                let bar_l = pos2(r.center().x - bar_w * 0.5, bar_y);
                let bar_r = pos2(r.center().x + bar_w * 0.5, bar_y);
                ui.painter().line_segment(
                    [bar_l, bar_r],
                    Stroke::new(4.0, theme::with_alpha(accent, (0.16 + 0.14 * pulse) * fade)),
                );
                ui.painter().line_segment(
                    [bar_l, bar_r],
                    Stroke::new(1.5, theme::with_alpha(accent, (0.62 + 0.28 * pulse) * fade)),
                );
                if playing && bar_w > 24.0 {
                    let phase = ((now * 0.55) % 1.0) as f32;
                    let sx = bar_l.x + phase * bar_w;
                    let seg = (bar_w * 0.18).min(24.0);
                    let sl = pos2((sx - seg * 0.5).max(bar_l.x), bar_y);
                    let sr = pos2((sx + seg * 0.5).min(bar_r.x), bar_y);
                    if sr.x > sl.x {
                        ui.painter().line_segment(
                            [sl, sr],
                            Stroke::new(2.0, Color32::from_rgba_unmultiplied(255, 255, 255, (190.0 * fade) as u8)),
                        );
                    }
                }

                if let Some(next) = next_line.as_deref().filter(|s| !s.is_empty()) {
                    let sub_col = Color32::from_rgba_unmultiplied(228, 232, 242, (180.0 * fade) as u8);
                    let sub_shadow = Color32::from_rgba_unmultiplied(0, 0, 0, (160.0 * fade) as u8);
                    let sub_galley = widgets::galley(ui, next, FontId::proportional(sub_px), sub_col, max_w);
                    let sub_sh_galley = widgets::galley(ui, next, FontId::proportional(sub_px), sub_shadow, max_w);
                    let s_pos = pos2(r.center().x - sub_galley.size().x / 2.0, r.center().y + primary_px * 0.78 + lift * 0.5 - sub_galley.size().y / 2.0);
                    ui.painter().galley(s_pos + vec2(0.0, 1.5), sub_sh_galley, Color32::TRANSPARENT);
                    ui.painter().galley(s_pos, sub_galley, sub_col);
                }

                // Custom vector Lock & Close pills + resize indicator on hover when unlocked.
                if hover_t > 0.05 {
                    draw_lock_pill(ui.painter(), lock_r.center(), hover_t, lock_hovered, accent);
                    draw_close_pill(ui.painter(), close_r.center(), hover_t, close_hovered);
                    let c = grip_r.max - vec2(5.0, 5.0);
                    let stroke = Stroke::new(1.5, theme::with_alpha(accent, 0.75 * hover_t));
                    ui.painter().line_segment([c - vec2(7.0, 0.0), c - vec2(0.0, 7.0)], stroke);
                    ui.painter().line_segment([c - vec2(3.5, 0.0), c - vec2(0.0, 3.5)], stroke);
                }
            });
        if playing {
            let step = wait_ms.map_or(33, |ms| ms.min(33));
            let dur = std::time::Duration::from_millis(step);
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

fn draw_lock_pill(painter: &egui::Painter, c: Pos2, hover_t: f32, active: bool, accent: Color32) {
    let pill_alpha = if active { 48.0 } else { 22.0 };
    painter.circle_filled(c, 10.5, Color32::from_rgba_unmultiplied(255, 255, 255, (pill_alpha * hover_t) as u8));
    if active {
        painter.circle_stroke(c, 10.5, Stroke::new(1.0, theme::with_alpha(accent, 0.55 * hover_t)));
    }
    let col = Color32::from_rgba_unmultiplied(240, 240, 245, ((if active { 255.0 } else { 220.0 }) * hover_t) as u8);
    let stroke = Stroke::new(1.4, col);
    // Padlock body
    let body = Rect::from_center_size(c + vec2(0.0, 2.2), vec2(8.5, 6.2));
    painter.rect_stroke(body, CornerRadius::same(2), stroke, egui::StrokeKind::Middle);
    // Keyhole dot
    painter.circle_filled(body.center(), 1.0, col);
    // Shackle U-arch
    let shackle = [
        pos2(c.x - 2.6, c.y - 1.0),
        pos2(c.x - 2.6, c.y - 3.6),
        pos2(c.x - 1.4, c.y - 4.8),
        pos2(c.x + 1.4, c.y - 4.8),
        pos2(c.x + 2.6, c.y - 3.6),
        pos2(c.x + 2.6, c.y - 1.0),
    ];
    painter.add(egui::Shape::line(shackle.to_vec(), stroke));
}

fn draw_close_pill(painter: &egui::Painter, c: Pos2, hover_t: f32, active: bool) {
    let pill = if active {
        Color32::from_rgba_unmultiplied(235, 72, 88, (185.0 * hover_t) as u8)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, (22.0 * hover_t) as u8)
    };
    painter.circle_filled(c, 10.5, pill);
    let col = Color32::from_rgba_unmultiplied(245, 245, 250, ((if active { 255.0 } else { 220.0 }) * hover_t) as u8);
    let stroke = Stroke::new(1.6, col);
    painter.line_segment([c + vec2(-3.8, -3.8), c + vec2(3.8, 3.8)], stroke);
    painter.line_segment([c + vec2(-3.8, 3.8), c + vec2(3.8, -3.8)], stroke);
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
