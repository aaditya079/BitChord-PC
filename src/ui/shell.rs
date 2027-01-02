//! App chrome: background, sidebar, top bar, player bar, queue drawer, toasts.

use egui::{Align2, Color32, Pos2, Rect, Sense, Ui, Vec2, pos2, vec2};

use super::row_drag;
use super::widgets::{self, icon_at, icon_button, named, paint_cover, text_at};
use super::{Action, App, LibTab, NpTab, Page, Repeat, fmt_time, glyphs};
use super::lists::LIKED_MUSIC;
use crate::backend::Req;
use crate::model::Target;
use crate::shader::Params;
use crate::theme::{self, icon};

// ------------------------------------------------------------------ background

/// Vertical gradient (top colour → bottom colour) over `rect`.
pub fn vgradient(painter: &egui::Painter, rect: Rect, top: Color32, bottom: Color32) {
    gradient(painter, rect, [top, top, bottom, bottom]);
}

/// Horizontal gradient (left colour → right colour) over `rect`.
pub fn hgradient(painter: &egui::Painter, rect: Rect, left: Color32, right: Color32) {
    gradient(painter, rect, [left, right, left, right]);
}

/// Corner colours: left top, right top, left bottom, right bottom.
fn gradient(painter: &egui::Painter, rect: Rect, c: [Color32; 4]) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), c[0]);
    mesh.colored_vertex(rect.right_top(), c[1]);
    mesh.colored_vertex(rect.left_bottom(), c[2]);
    mesh.colored_vertex(rect.right_bottom(), c[3]);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 3, 2);
    painter.add(egui::Shape::mesh(mesh));
}

/// The background mode browse pages use: the theme's own choice, else whatever now
/// playing uses.
fn page_mode(look: &crate::preset::Preset) -> crate::preset::BgMode {
    use crate::preset::{BgMode, PageBg};
    match look.app.page_bg {
        PageBg::Same => look.background.mode,
        PageBg::Static => BgMode::CoverStatic,
        PageBg::Accent => BgMode::AccentGradient,
        PageBg::Solid => BgMode::Solid,
    }
}

/// Whether the pages' background moves while music plays (static themes need no frames).
pub fn pages_bg_moves(look: &crate::preset::Preset) -> bool {
    use crate::preset::BgMode;
    let b = &look.background;
    matches!(page_mode(look), BgMode::Kawarp | BgMode::CoverFullbleed) && b.speed > 0.0 && b.intensity > 0.0
}

/// `only`: paint just this part (the rest is covered by now playing).
/// The background's flat colour, under its art and gradients.
pub fn base_color(app: &App) -> Color32 {
    app.look().solid()
}

pub fn background(app: &mut App, ui: &mut Ui, screen: Rect, now: f64, only: Option<Rect>) {
    use crate::preset::BgMode;
    let dt = (now - app.last_frame).clamp(0.0, 0.1);
    app.last_frame = now;
    let look = app.look();
    let b = &look.background;
    let mode = page_mode(look);
    // Light pages are the art at full strength under a white wash, a pale tint of the cover.
    let light = theme::light();
    let dim = if light { 1.0 } else { look.app.page_dim.unwrap_or(b.page_dim).clamp(0.02, 1.0) };
    let has_art_bg = app.bg.is_some() && !app.hide_cover_art;
    // Now playing animates the shader itself, so keep the clock running for it too.
    let animated = matches!(b.mode, BgMode::Kawarp | BgMode::CoverFullbleed) && b.speed > 0.0;
    let moving = app.anim_bg && animated && has_art_bg && app.playing();
    if moving {
        app.bg_time += dt * b.speed as f64;
    }
    let painter = match only {
        Some(r) => ui.painter().with_clip_rect(r),
        None => ui.painter().clone(),
    };
    let glass_surface = cfg!(windows) && app.win_glass_surface && !app.fullscreen && only.is_none();
    let base = base_color(app);
    if glass_surface {
        let alpha = if light { 175 } else { 145 };
        painter.rect_filled(screen, 0.0, Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), alpha));
        if mode != BgMode::Solid && has_art_bg {
            vgradient(&painter, screen, theme::with_alpha(app.accent_color(), 0.12), Color32::TRANSPARENT);
        }
        return;
    }
    painter.rect_filled(screen, 0.0, base);
    // Still fill on artless pages: skip heavy shader/gradient drift work cleanly.
    if !has_art_bg {
        if light {
            painter.rect_filled(screen, 0.0, Color32::from_white_alpha(212));
        }
        return;
    }
    let art = matches!(mode, BgMode::Kawarp | BgMode::CoverStatic | BgMode::CoverFullbleed);
    if let Some(bg) = app.bg.as_ref().filter(|_| art && !app.disable_blur) {
        let blend = theme::ease_in_out(((now - app.art_changed) / 1.4) as f32);
        if blend < 1.0 {
            // The crossfade to new art finishes even while paused.
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
        }
        let level = if app.reactive_bg && app.playing() { app.audio.status.level() * b.reactive } else { 0.0 };
        let still = mode == BgMode::CoverStatic;
        bg.paint(
            &painter,
            screen,
            Params {
                time: app.bg_time as f32,
                blend,
                intensity: if still { 0.0 } else { b.intensity * 0.9 },
                saturation: b.saturation * 0.9,
                dim,
                scale: (b.scale - 0.08).max(1.0) + if still { 0.0 } else { level.min(0.5) * 0.08 },
            },
        );
    } else if mode == BgMode::Solid {
        // Plain colour: nothing over it.
    } else {
        vgradient(&painter, screen, theme::with_alpha(app.accent_color(), 0.18 * dim / 0.5), look.solid());
    }
    if light {
        painter.rect_filled(screen, 0.0, Color32::from_white_alpha(212));
    } else if mode != BgMode::Solid {
        // Keep text readable: darken toward the bottom and under the sidebar.
        vgradient(&painter, screen, theme::shade(0.12), theme::shade(0.55));
    }
}

// ------------------------------------------------------------------ sidebar

/// How the theme draws nav items.
#[derive(Clone, Copy)]
struct NavLook {
    style: crate::preset::NavStyle,
    radius: f32,
    accent: Color32,
}

impl NavLook {
    fn of(app: &App) -> Self {
        Self { style: app.look().app.nav, radius: (app.look().chrome.radius * 0.6).clamp(4.0, 16.0), accent: app.accent_color() }
    }
}

/// A nav item's background in the theme's nav style; returns its icon colour.
/// `h` and `s` are the hover and selected animations (0..1).
fn nav_bg(ui: &Ui, look: NavLook, rect: Rect, h: f32, s: f32) -> Color32 {
    use crate::preset::NavStyle;
    let (nav_r, accent) = (look.radius, look.accent);
    let icon_fg = theme::lerp_color(theme::text_dim(), theme::text(), (h + s).min(1.0));
    match look.style {
        NavStyle::Pill => {
            ui.painter().rect_filled(rect, nav_r, theme::glass(0.05 * h + 0.10 * s));
            icon_fg
        }
        NavStyle::Accent => {
            ui.painter().rect_filled(rect, nav_r, theme::glass(0.05 * h));
            ui.painter().rect_filled(rect, nav_r, theme::with_alpha(accent, 0.22 * s));
            theme::lerp_color(icon_fg, accent, s)
        }
        NavStyle::Bar => {
            ui.painter().rect_filled(rect, nav_r, theme::glass(0.05 * h));
            let bar = Rect::from_center_size(pos2(rect.left() + 2.0, rect.center().y), vec2(3.0, 20.0 * s));
            ui.painter().rect_filled(bar, 2.0, accent);
            icon_fg
        }
    }
}

/// A pinned playlist's pin leans over, like one stuck in a board.
const PIN_TILT: f32 = 45.0;

/// Sidebar width expanded and collapsed to an icon rail (points).
pub const SIDEBAR_W: f32 = 236.0;
pub const RAIL_W: f32 = 76.0;

/// How collapsed the sidebar is, 0 (full) to 1 (icon rail), eased over the toggle.
pub fn sidebar_collapse(app: &App, ctx: &egui::Context) -> f32 {
    let t = ctx.animate_bool_with_time(egui::Id::unique("sidebar-collapse"), app.sidebar_collapsed, 0.28 * theme::speed());
    // Ease in-out: starts and lands gently in both directions.
    t * t * (3.0 - 2.0 * t)
}

/// One of the two chevrons that walk the page history, drawn into `rect` on the logo's
/// line: right-aligned there when the sidebar is expanded, centred in the rail when it
/// has collapsed (the logo has faded out by then). `enabled` dims a chevron whose
/// direction has no pages to go to.
fn history_button(ui: &mut Ui, rect: Rect, glyph: char, name: &str, enabled: bool) -> bool {
    let resp = ui.interact(rect, egui::Id::unique("sidebar-history").with(name), Sense::click());
    let resp = named(resp, name);
    let resp = if enabled { resp.on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
    let h = if enabled { theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15) } else { 0.0 };
    if h > 0.0 {
        ui.painter().circle_filled(rect.center(), 11.0, theme::glass(0.10 * h));
    }
    let ink = if enabled { theme::lerp_color(theme::text_dim(), theme::text(), h) } else { theme::with_alpha(theme::text_dim(), 0.45) };
    icon_at(ui, rect.center(), glyph, 16.0, ink);
    resp.clicked()
}

/// One layout for both states, so collapsing animates: the panel narrows while icons
/// and covers keep their column (24 pt from the left) and the labels fade and clip.
pub fn sidebar(app: &mut App, ui: &mut Ui) {
    const ICON_X: f32 = 24.0;
    let t = sidebar_collapse(app, ui.ctx());
    let collapsed = app.sidebar_collapsed;
    // Labels fade out over the first two thirds of collapsing (and back in late).
    let a = ((1.0 - t) * 1.5 - 0.5).clamp(0.0, 1.0);
    // Content width when expanded: text keeps its truncation while the panel narrows.
    let w = ui.available_width();
    let full_w = w + (SIDEBAR_W - RAIL_W) * t;

    // Logo, with the page history on its line. The chevron pair is placed by hand rather
    // than laid out after the logo, so it can end up centred in the rail: it hugs the
    // content's right edge when expanded (as flow layout gave it) and slides left as the
    // panel narrows, landing in the middle of the collapsed rail, where the logo has
    // faded out to make room. Laid out after the logo instead, both chevrons would end
    // up past the rail's edge, the forward one entirely outside it.
    let row_top = ui.cursor().top();
    let row_left = ui.cursor().left();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(8.0);
        let (r, resp) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click());
        app_logo(ui, r, theme::with_alpha(Color32::WHITE, a), app.app_icon);
        let resp = named(resp, "Home");
        let resp = if collapsed { resp } else { resp.on_hover_cursor(egui::CursorIcon::PointingHand) };
        if resp.clicked() && !collapsed {
            app.actions.push(Action::Go(Page::Home));
        }
    });
    // Two 22 pt chevrons and the 4 pt gap between them.
    const PAIR_W: f32 = 48.0;
    let right_x = full_w - PAIR_W;
    let centre_x = ((w - PAIR_W) / 2.0).max(0.0);
    let pair_x = right_x + (centre_x - right_x) * t;
    let pair_y = row_top + 5.0;
    let back_r = Rect::from_min_size(pos2(row_left + pair_x, pair_y), Vec2::splat(22.0));
    let fwd_r = Rect::from_min_size(pos2(back_r.right() + 4.0, pair_y), Vec2::splat(22.0));
    // Back also closes the now-playing overlay, so it's live whenever that is open.
    let (can_back, can_forward) = (app.np_open || !app.back.is_empty(), !app.forward.is_empty());
    if history_button(ui, back_r, icon::CHEVRON_LEFT, "Back", can_back) {
        app.nav_back();
    }
    if history_button(ui, fwd_r, icon::CHEVRON_RIGHT, "Forward", can_forward) {
        app.nav_forward();
    }
    ui.add_space(14.0);

    let mut go_to: Option<Page> = None;
    let look = NavLook::of(app);
    let nav = |ui: &mut Ui, glyph: &'static [u8], size: f32, label: &str, page: Page, selected: bool, go_to: &mut Option<Page>| {
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), Sense::click());
        let mut resp = named(resp, label).on_hover_cursor(egui::CursorIcon::PointingHand);
        if collapsed {
            resp = resp.on_hover_text(label);
        }
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
        let s = theme::anim_bool(ui.ctx(), resp.id.with("s"), selected, 0.2);
        let icon_fg = nav_bg(ui, look, rect, h, s);
        glyphs::draw(ui, pos2(rect.left() + ICON_X, rect.center().y), size, glyph, icon_fg);
        if a > 0.0 {
            let fg = theme::lerp_color(theme::text_dim(), theme::text(), (h + s).min(1.0));
            let font = if selected { theme::semibold(15.0) } else { theme::regular(15.0) };
            ui.painter().text(pos2(rect.left() + 48.0, rect.center().y), Align2::LEFT_CENTER, label, font, theme::with_alpha(fg, a));
        }
        if resp.clicked() {
            *go_to = Some(page);
        }
    };
    let p = app.page.clone();
    const APPLE: f32 = glyphs::APPLE_GLYPH;
    const LUCIDE: f32 = glyphs::LUCIDE_GLYPH;
    nav(ui, glyphs::SEARCH, APPLE, "Search", Page::Search(String::new()), matches!(p, Page::Search(_)), &mut go_to);
    nav(ui, glyphs::HOME, APPLE, "Home", Page::Home, p == Page::Home, &mut go_to);
    nav(ui, glyphs::EXPLORE, APPLE, "New", Page::New, matches!(p, Page::New | Page::Mood(_)), &mut go_to);
    nav(ui, glyphs::LIBRARY, APPLE, "Library", Page::Library(LibTab::Playlists), matches!(p, Page::Library(_)), &mut go_to);
    nav(ui, glyphs::DOWNLOAD, APPLE, "Downloads", Page::Downloads, p == Page::Downloads, &mut go_to);
    // Subtle direct row for Local music (jumps to Downloads where Local music lives until Phase 2 splits it).
    {
        let local_count = app.local.len();
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
        let tip = if local_count > 0 { format!("Local music ({local_count})") } else { "Local music".to_owned() };
        let resp = named(resp, "Local music").on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
        let icon_fg = nav_bg(ui, look, rect, h, 0.0);
        icon_at(ui, pos2(rect.left() + ICON_X, rect.center().y), icon::FOLDER_OPEN, 16.0, icon_fg);
        if a > 0.0 {
            let fg = theme::lerp_color(theme::text_dim(), theme::text(), h);
            let mut label_max_x = rect.right() - 8.0;
            if local_count > 0 {
                let badge = local_count.to_string();
                let g = widgets::galley(ui, &badge, theme::semibold(10.5), theme::text_dim(), 48.0);
                let bw = (g.size().x + 10.0).max(20.0);
                let br = Rect::from_center_size(pos2(rect.right() - 8.0 - bw / 2.0, rect.center().y), vec2(bw, 17.0));
                ui.painter().rect_filled(br, 8.5, theme::with_alpha(theme::glass(0.10 + 0.06 * h), a));
                ui.painter().galley(br.center() - g.size() / 2.0, g, theme::with_alpha(theme::text_dim(), a));
                label_max_x = br.left() - 6.0;
            }
            let label_w = label_max_x - (rect.left() + 48.0);
            if label_w > 10.0 {
                let lg = widgets::galley(ui, "Local music", theme::regular(13.5), theme::with_alpha(fg, a * 0.9), label_w);
                ui.painter().galley(pos2(rect.left() + 48.0, rect.center().y - lg.size().y / 2.0), lg, theme::with_alpha(fg, a * 0.9));
            }
        }
        if resp.clicked() {
            go_to = Some(Page::Downloads);
        }
    }

    ui.add_space(14.0);
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(line, 0.0, theme::glass(0.08));
    ui.add_space(14.0 - 4.0 * t);

    // Playlists that appeared since the order was last changed join it at the end, so a
    // drag can place any of them.
    if let Some(l) = &app.library {
        for c in &l.playlists {
            if let Target::Playlist(id) = &c.target
                && !app.playlist_order.contains(id)
            {
                app.playlist_order.push(id.clone());
            }
        }
    }
    // Drag-to-reorder and right-click-to-hide results, applied once the rows are done.
    let mut reorder: Option<(String, String)> = None;
    let mut hide: Option<String> = None;

    let transferring = super::transfer::sidebar_visible(app, ui.input(|i| i.time));
    // Room under the list: Settings, the app's sign-off, and the transfer card.
    let bottom_h = if transferring { 112.0 } else { 48.0 };
    let list_h = (ui.available_height() - bottom_h).max(0.0);
    ui.allocate_ui(vec2(ui.available_width(), list_h), |ui| {
        if !app.logged_in {
            // Too wide to squeeze: cross-fade the message and the rail's icon.
            if t < 0.5 {
                ui.multiply_opacity(1.0 - 2.0 * t);
                ui.label(egui::RichText::new("Sign in to see your playlists").color(theme::text_dim()));
                ui.add_space(8.0);
                if widgets::pill(ui, "Sign in", None, false).clicked() {
                    app.start_sign_in(ui.ctx());
                }
            } else {
                ui.multiply_opacity(2.0 * t - 1.0);
                nav(ui, glyphs::PERSON_CIRCLE, LUCIDE, "Sign in", Page::Settings, false, &mut go_to);
            }
            return;
        }
        // The heading folds away with the labels.
        let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0 * (1.0 - t)), Sense::hover());
        if a > 0.0 {
            ui.painter().text(head.left_top() + vec2(8.0, 0.0), Align2::LEFT_TOP, "PLAYLISTS", theme::semibold(11.0), theme::with_alpha(theme::text_faint(), a));
        }
        let bars = if t > 0.0 { egui::scroll_area::ScrollBarVisibility::AlwaysHidden } else { egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded };
        egui::ScrollArea::vertical().id_salt("sidebar-pl").auto_shrink(false).scroll_bar_visibility(bars).show(ui, |ui| {
            // Last launch's list until the library arrives.
            let Some(playlists) = app.library.as_ref().map(|l| &l.playlists).or(app.sidebar_cache.as_ref()) else {
                // The spinner animates every frame: give up on a request that never answered.
                if app.library_requested.elapsed() < std::time::Duration::from_secs(20) {
                    ui.horizontal(|ui| {
                        ui.add_space(ICON_X - 8.0);
                        ui.spinner();
                    });
                } else if t < 0.5 {
                    ui.multiply_opacity(1.0 - 2.0 * t);
                    ui.label(egui::RichText::new("Couldn't load your playlists").color(theme::text_dim()));
                    ui.add_space(8.0);
                    if widgets::pill(ui, "Try again", None, false).clicked() {
                        app.request_library();
                    }
                }
                return;
            };
            let mut visible: Vec<&crate::model::Card> = playlists
                .iter()
                .filter(|c| !matches!(&c.target, Target::Playlist(id) if app.hidden_playlists.contains(id)))
                .collect();
            visible.sort_by_key(|c| match &c.target {
                Target::Playlist(id) => app.playlist_order.iter().position(|x| x == id).unwrap_or(usize::MAX),
                _ => usize::MAX,
            });
            // Pinned playlists come first, last pinned on top, over the manual order.
            visible.sort_by_key(|c| match &c.target {
                Target::Playlist(id) => app.pinned.iter().position(|p| p == id).unwrap_or(usize::MAX),
                _ => usize::MAX,
            });
            let drag_key = egui::Id::unique("sidebar-pl-drag");
            let dragging: Option<String> = ui.data(|d| d.get_temp(drag_key));
            let down = ui.input(|i| i.pointer.any_down());
            let pointer = ui.input(|i| i.pointer.interact_pos());
            // A song dragged out of a list goes into the playlist it's let go on: your own
            // playlists (the ones "Add to playlist" offers) and Liked Music.
            let accent = app.accent_color();
            row_drag::scroll_targets(ui, &app.row_drag);
            let mut song_dropped = None;
            for c in &visible {
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 48.0), Sense::click_and_drag());
                let id = match &c.target {
                    Target::Playlist(id) => id.clone(),
                    _ => continue,
                };
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                // A song held over this playlist, or let go on it.
                let takes = id.starts_with("PL") || id == LIKED_MUSIC;
                let over = if takes { row_drag::target(ui, &mut app.row_drag, rect) } else { None };
                if let Some(row_drag::Over::Dropped(t)) = &over {
                    song_dropped = Some((id.clone(), t.clone()));
                }
                let is_dragged = dragging.as_deref() == Some(id.as_str());
                let mut resp = named(resp, &c.title).on_hover_cursor(if is_dragged { egui::CursorIcon::Grabbing } else { egui::CursorIcon::PointingHand });
                if collapsed {
                    resp = resp.on_hover_text(&c.title);
                }
                if resp.drag_started() {
                    ui.data_mut(|d| d.insert_temp(drag_key, id.clone()));
                }
                if let Some(did) = &dragging
                    && did != &id
                    && down
                    && pointer.is_some_and(|p| rect.contains(p))
                {
                    reorder = Some((did.clone(), id.clone()));
                }
                let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
                let selected = matches!(&c.target, Target::Playlist(id) if app.page == Page::Playlist(id.clone()));
                let lift = if is_dragged { 0.10 } else { 0.0 };
                ui.painter().rect_filled(rect, 8.0, theme::glass(0.05 * h + if selected { 0.08 } else { 0.0 } + lift));
                if matches!(over, Some(row_drag::Over::Held)) {
                    ui.painter().rect_filled(rect, 8.0, theme::with_alpha(accent, 0.18));
                    ui.painter().rect_stroke(rect, 8.0, egui::Stroke::new(1.5, accent), egui::StrokeKind::Inside);
                }
                let img = Rect::from_center_size(pos2(rect.left() + ICON_X, rect.center().y), Vec2::splat(36.0));
                paint_cover(ui, img, &c.thumbs, theme::thumb_radius(), 1.0);
                if let Target::Album(id) | Target::Playlist(id) = &c.target {
                    widgets::download_veil(ui, img, theme::thumb_radius(), id);
                }
                // Pinned: a badge on the cover's corner.
                let pinned = app.pinned.contains(&id);
                if pinned {
                    let at = img.right_bottom() - vec2(1.0, 1.0);
                    ui.painter().circle_filled(at, 8.0, theme::shade(0.8));
                    widgets::icon_turned(ui, at, icon::PIN, 10.0, Color32::WHITE, PIN_TILT);
                }
                if a > 0.0 {
                    let w = full_w - 58.0;
                    text_at(ui, pos2(img.right() + 10.0, rect.top() + 7.0), &c.title, theme::semibold(13.5), theme::with_alpha(theme::text(), a), w);
                    text_at(ui, pos2(img.right() + 10.0, rect.top() + 26.0), &c.subtitle, theme::regular(12.0), theme::with_alpha(theme::text_dim(), a), w);
                }
                egui::Popup::context_menu(&resp).show(|ui| {
                    ui.set_min_width(190.0);
                    if ui.button(if pinned { "Unpin playlist" } else { "Pin playlist" }).clicked() {
                        app.actions.push(Action::Pin(id.clone(), !pinned));
                        ui.close();
                    }
                    if ui.button("Hide from sidebar").clicked() {
                        hide = Some(id.clone());
                        ui.close();
                    }
                });
                if resp.clicked() && !is_dragged {
                    app.actions.push(Action::Open(c.target.clone()));
                }
            }
            if ui.input(|i| i.pointer.any_released()) {
                ui.data_mut(|d| d.remove_temp::<String>(drag_key));
            }
            match song_dropped {
                Some((id, t)) if id == LIKED_MUSIC => {
                    app.actions.push(Action::Like(t, true));
                    app.toast("Added to Liked Music");
                }
                Some((playlist_id, t)) => app.backend.request(Req::AddToPlaylist { playlist_id, video_ids: vec![t.id] }),
                None => {}
            }
        });
    });
    if let Some(id) = hide {
        app.hidden_playlists.insert(id);
    }
    if let Some((dragged, target)) = reorder
        && let (Some(from), Some(to)) = (app.playlist_order.iter().position(|x| x == &dragged), app.playlist_order.iter().position(|x| x == &target)) {
            let id = app.playlist_order.remove(from);
            app.playlist_order.insert(to.min(app.playlist_order.len()), id);
        }
    // A downloaded update (Restart), or for the .deb a new one that's out (its notes).
    let (ready, available) = match app.updater.as_ref().map(|u| u.state()) {
        Some(crate::update::State::Ready { version, .. }) => (Some(version), false),
        Some(crate::update::State::Available { version, .. }) => (Some(version), true),
        _ => (None, false),
    };
    let mut restart = false;
    ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
        nav(ui, glyphs::SETTINGS, LUCIDE, "Settings", Page::Settings, p == Page::Settings, &mut go_to);
        if transferring {
            super::transfer::sidebar_card(app, ui, collapsed, a, ICON_X);
        }
        if let Some(v) = &ready {
            ui.add_space(6.0);
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::click());
            let title = if available { "Update available" } else { "Restart to update" };
            let mut resp = named(resp, title).on_hover_cursor(egui::CursorIcon::PointingHand);
            if collapsed {
                resp = resp.on_hover_text(if available { format!("BitChord {v} is out") } else { format!("Restart to update to BitChord {v}") });
            }
            let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
            ui.painter().rect_filled(rect, 12.0, theme::with_alpha(look.accent, 0.22 + 0.12 * h));
            glyphs::draw(ui, pos2(rect.left() + ICON_X, rect.center().y), LUCIDE, glyphs::SPARKLES, theme::text());
            if a > 0.0 {
                ui.painter().text(pos2(rect.left() + 46.0, rect.top() + 17.0), Align2::LEFT_CENTER, title, theme::semibold(13.5), theme::with_alpha(theme::text(), a));
                ui.painter().text(pos2(rect.left() + 46.0, rect.top() + 35.0), Align2::LEFT_CENTER, format!("BitChord {v}"), theme::regular(12.0), theme::with_alpha(theme::text(), 0.75 * a));
            }
            if resp.clicked() && available {
                app.notes_dialog = Some(super::notes::NotesDialog { version: v.clone(), ready: true });
            } else {
                restart = resp.clicked();
            }
        }
    });
    if restart {
        app.restart_to_update(ui.ctx());
    }
    if let Some(page) = go_to {
        if matches!(page, Page::Search(_)) {
            // Search lands on the search page with the caret in the box; already there,
            // it just brings the box back.
            app.search_refocus = true;
            if !matches!(app.page, Page::Search(_)) {
                app.actions.push(Action::Go(Page::Search(String::new())));
            }
        } else {
            app.actions.push(Action::Go(page));
        }
    }
}

// ------------------------------------------------------------------ top bar

/// Round button with a clockwise arrow, drawn like the icon font's (Lucide's rotate-cw),
/// which the bundled subset doesn't have.
fn refresh_button(ui: &mut Ui) -> egui::Response {
    const SIZE: f32 = 18.0;
    let d = SIZE + 18.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(d), Sense::click());
    let resp = named(resp, "Refresh").on_hover_text("Refresh (F5)").on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    if h > 0.0 {
        ui.painter().circle_filled(rect.center(), d / 2.0, theme::glass(0.10 * h));
    }
    let color = theme::lerp_color(theme::text_dim(), theme::text(), h);
    let press = if resp.is_pointer_button_down_on() { 0.9 } else { 1.0 };
    // On Lucide's 24-unit grid, centred on (12, 12).
    let unit = SIZE * press / 24.0;
    let at = |x: f32, y: f32| rect.center() + vec2(x - 12.0, y - 12.0) * unit;
    let stroke = egui::Stroke::new(2.0 * unit, color);
    // A circle of radius 9 from three o'clock round to the top right, then on to the arrow.
    let mut arc: Vec<Pos2> = (0..=40)
        .map(|i| {
            let a = (i as f32 / 40.0) * 315.0_f32.to_radians();
            at(12.0 + 9.0 * a.cos(), 12.0 + 9.0 * a.sin())
        })
        .collect();
    arc.push(at(21.0, 8.0));
    let painter = ui.painter();
    painter.add(egui::Shape::line(arc, stroke));
    painter.add(egui::Shape::line(vec![at(21.0, 3.0), at(21.0, 8.0), at(16.0, 8.0)], stroke));
    resp
}

/// Compact `"Mixing"` pill with a smooth center-outward ripple animation painted purely
/// with `egui::Painter`. Respects `reduce_motion`: when enabled, draws a calm static pill
/// with no animation repaint.
pub(super) fn paint_mixing_badge(
    ui: &Ui,
    center: Pos2,
    accent: Color32,
    alpha: f32,
    reduce_motion: bool,
) -> f32 {
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha <= 0.01 {
        return 0.0;
    }
    let label = "Mixing";
    let font = theme::semibold(10.5);
    let fg = theme::with_alpha(accent, alpha);
    let g = widgets::galley(ui, label, font, fg, 80.0);
    let pad_x = if reduce_motion { 10.0 } else { 11.0 };
    let pill_w = g.size().x + pad_x * 2.0;
    let pill_h = 20.0;
    let pill = Rect::from_center_size(center, vec2(pill_w, pill_h));
    let r = pill_h * 0.5;
    let painter = ui.painter();

    if !reduce_motion {
        // Two staggered center-outward expanding ripple rings.
        let t = ui.input(|i| i.time);
        const PERIOD: f64 = 1.6;
        for phase in [0.0, 0.5] {
            let p = (((t / PERIOD) + phase).fract()) as f32;
            let eased = 1.0 - (1.0 - p).powi(3);
            let expand = eased * 14.0;
            let fade = (1.0 - p).powi(2) * 0.55 * alpha;
            if fade > 0.01 {
                let ring = pill.expand2(vec2(expand, expand * 0.45));
                painter.rect_stroke(
                    ring,
                    r + expand * 0.45,
                    egui::Stroke::new(1.25, theme::with_alpha(accent, fade)),
                    egui::StrokeKind::Outside,
                );
            }
        }
        // Subtle pulsing inner tint radiating from the pill center.
        let pulse = (t * std::f64::consts::TAU / PERIOD).sin() as f32 * 0.5 + 0.5;
        painter.rect_filled(pill, r, theme::with_alpha(accent, (0.14 + 0.10 * pulse) * alpha));
        painter.rect_stroke(
            pill,
            r,
            egui::Stroke::new(1.0, theme::with_alpha(accent, (0.42 + 0.20 * pulse) * alpha)),
            egui::StrokeKind::Inside,
        );
        super::pace::repaint_after(ui.ctx(), std::time::Duration::from_millis(33));
    } else {
        painter.rect_filled(pill, r, theme::with_alpha(accent, 0.16 * alpha));
        painter.rect_stroke(
            pill,
            r,
            egui::Stroke::new(1.0, theme::with_alpha(accent, 0.45 * alpha)),
            egui::StrokeKind::Inside,
        );
    }

    let text_pos = pos2(center.x - g.size().x * 0.5, center.y - g.size().y * 0.5);
    painter.galley(text_pos, g, fg);
    pill_w
}

/// Top-bar quick menu button beside the refresh button, exposing one-click shortcuts.
fn quick_menu_button(app: &mut App, ui: &mut Ui) {
    const SIZE: f32 = 18.0;
    let d = SIZE + 18.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(d), Sense::click());
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let resp = named(resp, "Quick menu")
        .on_hover_text("Quick menu")
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || open, 0.15);
    if h > 0.0 {
        ui.painter().circle_filled(rect.center(), d / 2.0, theme::glass(0.10 * h));
    }
    let color = if open {
        app.accent_color()
    } else {
        theme::lerp_color(theme::text_dim(), theme::text(), h)
    };
    icon_at(ui, rect.center(), icon::ELLIPSIS_VERTICAL, SIZE, color);
    egui::Popup::menu(&resp)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(210.0);
            ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
            ui.add_space(4.0);
            let glow_label = if app.edge_glow_on {
                "Bezel Edge Glow: On"
            } else {
                "Bezel Edge Glow: Off"
            };
            if widgets::menu_action(ui, Some(icon::SPARKLES), glow_label) {
                app.edge_glow_on = !app.edge_glow_on;
                app.sync_edge_overlay();
                app.toast(if app.edge_glow_on {
                    "Bezel edge glow on"
                } else {
                    "Bezel edge glow off"
                });
                ui.close();
            }
            if widgets::menu_action(ui, Some(icon::SETTINGS), "Equalizer / Audio") {
                app.settings_tab = super::pages::SettingsTab::Playback;
                app.actions.push(Action::Go(Page::Settings));
                ui.close();
            }
            if widgets::menu_action(ui, Some(icon::RADIO), "Cross Control") {
                app.dialog = Some(super::Dialog::Connect);
                ui.close();
            }
            if widgets::menu_action(ui, Some(icon::DOWNLOAD), "Downloads") {
                app.actions.push(Action::Go(Page::Downloads));
                ui.close();
            }
            ui.add_space(4.0);
        });
}

pub fn top_bar(app: &mut App, ui: &mut Ui) {
    // The search field lives on the Search page: nothing here to anchor suggestions to.
    // Its focus flag is left alone here: the page still has to see it before the box
    // is drawn, or it would keep overwriting what's being typed with the page's query.
    app.search_rect = None;
    // Painted over the panel's top-right rather than laid out: the page's heading can
    // then start on the title bar's line instead of under a row kept for the avatar.
    let panel = ui.max_rect();
    let row = Rect::from_min_size(panel.min, vec2(panel.width(), 44.0));
    let right = panel.right() - super::titlebar::right_gap(ui.ctx(), row, 20.0);
    let at = pos2(right - 36.0, panel.top());
    // Its own layer, above the pages: a page's header art scrolls up into this corner
    // and would otherwise cover the picture and take its clicks.
    egui::Area::new(ui.scope_id().with("account")).order(egui::Order::Middle).fixed_pos(at).show(ui.ctx(), |ui| {
        let (r, resp) = ui.allocate_exact_size(Vec2::splat(36.0), Sense::click());
        let resp = named(resp, "Account").on_hover_cursor(egui::CursorIcon::PointingHand);
        let initial = app.account_name.as_deref().and_then(|n| n.chars().next()).unwrap_or('?');
        if app.logged_in {
            ui.painter().circle_filled(r.center(), 18.0, theme::lerp_color(app.accent_color(), Color32::BLACK, 0.35));
            if let Some(avatar) = &app.account_avatar {
                widgets::paint_remote(ui, avatar, r, 18.0, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            } else {
                ui.painter().text(r.center(), Align2::CENTER_CENTER, initial, theme::bold(16.0), Color32::WHITE);
            }
        } else {
            ui.painter().circle_filled(r.center(), 18.0, theme::glass(0.12));
            icon_at(ui, r.center(), icon::USER, 18.0, theme::text_dim());
        }
        if resp.clicked() {
            app.actions.push(Action::Go(Page::Settings));
        }
        if app.loading {
            // Clear the refresh and quick menu buttons to the left of the avatar.
            let spin = Rect::from_min_size(r.min + vec2(-138.0, 8.0), Vec2::splat(20.0));
            let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(spin));
            cui.spinner();
        }
    });
    // The quick menu button, beside the refresh button.
    egui::Area::new(ui.scope_id().with("top-quick-menu"))
        .order(egui::Order::Middle)
        .fixed_pos(pos2(at.x - 110.0, panel.top()))
        .show(ui.ctx(), |ui| {
            let r = Rect::from_min_size(pos2(at.x - 110.0, panel.top()), Vec2::splat(44.0));
            let mut mui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(r)
                    .layout(egui::Layout::centered_and_justified(egui::Direction::LeftToRight)),
            );
            quick_menu_button(app, &mut mui);
        });
    // The refresh button, beside the account circle (this fork has no back/forward row
    // in the top bar: they live on the sidebar's logo line).
    {
        let r = Rect::from_min_size(pos2(at.x - 68.0, panel.top()), Vec2::splat(44.0));
        let mut rui = ui.new_child(egui::UiBuilder::new().max_rect(r).layout(egui::Layout::centered_and_justified(egui::Direction::LeftToRight)));
        if refresh_button(&mut rui).clicked() {
            app.refresh();
        }
    }
}

/// The search pill: typeahead, suggestions and Enter to search. The Search page draws
/// it; `app.search_rect` anchors the suggestions under it.
pub fn search_field(app: &mut App, ui: &mut Ui, width: f32) {
    // Anywhere on the pill focuses the box, not just on the text area inside it.
    let (rect, field) = ui.allocate_exact_size(vec2(width, 42.0), Sense::click());
    let field = field.on_hover_cursor(egui::CursorIcon::Text);
    let focus = theme::anim_bool(ui.ctx(), "search-focus", app.search_focused, 0.2);
    ui.painter().rect_filled(rect, 21.0, theme::glass(0.09 + 0.05 * focus));
    if focus > 0.0 {
        ui.painter().rect_stroke(rect, 21.0, egui::Stroke::new(1.0, theme::glass(0.25 * focus)), egui::StrokeKind::Inside);
    }
    icon_at(ui, pos2(rect.left() + 22.0, rect.center().y), icon::SEARCH, 17.0, theme::text_dim());
    let clearable = !app.search_text.is_empty();
    let inner = Rect::from_min_max(pos2(rect.left() + 42.0, rect.top() + 4.0), pos2(rect.right() - if clearable { 46.0 } else { 16.0 }, rect.bottom() - 4.0));
    // Up and Down walk the suggestions (past either end back to what was typed). Taken
    // before the box sees them, where they'd move the caret. Only bare arrows (Shift
    // selects text), and only suggestions for what's typed now, not ones still being replaced.
    let fresh = app.suggestions.0 == app.search_text.trim();
    let n = if fresh { app.suggestions.1.len() } else { 0 };
    if app.search_focused && n > 0 && ui.input(|i| i.modifiers.is_none()) {
        ui.input_mut(|i| {
            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                app.suggest_sel = match app.suggest_sel {
                    None => Some(0),
                    Some(s) if s + 1 < n => Some(s + 1),
                    Some(_) => None,
                };
            }
            if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                app.suggest_sel = match app.suggest_sel {
                    None => Some(n - 1),
                    Some(0) => None,
                    Some(s) => Some(s - 1),
                };
            }
        });
    }
    let edit = ui.put(
        inner,
        egui::TextEdit::singleline(&mut app.search_text)
            .hint_text(egui::RichText::new(if app.show_podcasts { "Search songs, albums, artists, podcasts" } else { "Search songs, albums, artists" }).color(theme::text_faint()))
            .font(theme::regular(15.0))
            .frame(egui::Frame::NONE)
            .align(egui::Align2::LEFT_CENTER)
            .desired_width(inner.width()),
    );
    app.search_rect = Some(rect);
    if std::mem::take(&mut app.search_refocus) {
        edit.request_focus();
    }
    app.search_focused = edit.has_focus();
    let mut cleared = false;
    if clearable {
        let x = Rect::from_center_size(pos2(rect.right() - 25.0, rect.center().y), Vec2::splat(30.0));
        let resp = named(ui.interact(x, ui.scope_id().with("search-clear"), Sense::click()), "Clear search").on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
        if h > 0.0 {
            ui.painter().circle_filled(x.center(), 15.0, theme::glass(0.10 * h));
        }
        icon_at(ui, x.center(), icon::X, 16.0, theme::lerp_color(theme::text_dim(), theme::text(), h));
        if resp.clicked() {
            // Back to the empty search page: the old results go with the text.
            app.search_text.clear();
            app.search_synced = String::new();
            app.suggestions = Default::default();
            app.suggest_sel = None;
            cleared = true;
            app.actions.push(Action::Go(Page::Search(String::new())));
            edit.request_focus();
        }
    }
    // A click focuses the box; `/` does it from any page (App::shortcuts), so the box
    // doesn't have to be on screen to be found.
    if field.clicked() {
        edit.request_focus();
    }
    // While it's empty and unfocused, the pill advertises the key that opens it.
    if !app.search_focused && app.search_text.is_empty() {
        let at = pos2(rect.right() - 22.0, rect.center().y);
        let h = theme::anim_bool(ui.ctx(), "search-hint", ui.rect_contains_pointer(Rect::from_center_size(at, Vec2::splat(24.0))), 0.15);
        let painter = ui.painter();
        painter.rect_filled(Rect::from_center_size(at, vec2(20.0, 20.0)), 5.0, theme::glass(0.07 + 0.05 * h));
        painter.text(at, egui::Align2::CENTER_CENTER, "/", theme::semibold(12.0), theme::text_dim());
    }
    if edit.changed() || edit.gained_focus() || cleared {
        app.suggest_sel = None;
        let now = ui.input(|i| i.time);
        // Show cached results immediately, then refresh after a short typing pause.
        let first = app.suggestions.1.is_empty();
        let query = app.search_text.trim();
        app.suggestions = app.suggest_cache.iter()
            .find(|(q, _)| q == query)
            .cloned()
            .unwrap_or_default();
        let delay = if first || cleared || edit.gained_focus() { 0.0 } else { 0.06 };
        app.suggest_due = Some(now + delay);
    }
    // The event loop can otherwise sleep past the debounce deadline.
    if let Some(due) = app.suggest_due {
        let now = ui.input(|i| i.time);
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64((due - now).max(0.0)));
    }
    if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        let picked = app.suggest_sel.filter(|_| fresh).and_then(|s| app.suggestions.1.get(s)).map(|s| s.text.clone());
        let q = picked.unwrap_or_else(|| app.search_text.trim().to_owned());
        if !q.is_empty() {
            app.suggestions = Default::default();
            app.actions.push(Action::Go(Page::Search(q)));
        }
    }
}

/// Search suggestions dropdown under the search box.
pub fn suggestions(app: &mut App, ctx: &egui::Context) {
    let Some(rect) = app.search_rect else { return };
    // Through a press on a remove button too: its release briefly takes the box's focus.
    let show = (app.search_focused || app.forget_held) && !app.suggestions.1.is_empty() && !app.np_open;
    let t = theme::anim_bool(ctx, "suggest-open", show, 0.15);
    if t <= 0.0 {
        return;
    }
    egui::Area::new(egui::Id::unique("suggestions"))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.left_bottom() + vec2(0.0, 6.0 - 6.0 * (1.0 - t)))
        .show(ctx, |ui| {
            ui.set_opacity(t);
            egui::Frame::new()
                .fill(theme::menu_fill())
                .corner_radius(14)
                .inner_margin(6)
                .shadow(egui::epaint::Shadow { offset: [0, 10], blur: 30, spread: 0, color: theme::shade(0.5) })
                .show(ui, |ui| {
                    ui.set_width(rect.width() - 12.0);
                    if !ui.input(|i| i.pointer.any_down() || i.pointer.any_released()) {
                        app.forget_held = false;
                    }
                    // Releasing that press is a click outside the box, which takes its focus
                    // (and this list) away: give it back until the press is over.
                    if app.forget_held {
                        app.search_refocus = true;
                    }
                    let now = ui.input(|i| i.time);
                    for (i, s) in app.suggestions.1.clone().into_iter().enumerate() {
                        let term = s.text;
                        // The removed one folds away, and the rows below slide up into its place.
                        if let Some((_, at)) = app.forgetting.as_ref().filter(|(t, _)| s.forget.as_deref() == Some(t.as_str())) {
                            let p = ((now - at) / 0.18).clamp(0.0, 1.0) as f32;
                            let e = 1.0 - (1.0 - p).powi(3);
                            let gap = ui.spacing().item_spacing.y;
                            // Its spacing folds away with it, so nothing jumps at the end.
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), (40.0 + gap) * (1.0 - e)), Sense::hover());
                            ui.spacing_mut().item_spacing.y = gap;
                            ui.scope(|ui| {
                                ui.set_clip_rect(r.intersect(ui.clip_rect()));
                                ui.set_opacity(1.0 - e);
                                let cy = r.top() + 20.0;
                                icon_at(ui, pos2(r.left() + 20.0, cy), icon::HISTORY, 15.0, theme::text_dim());
                                suggestion_text(ui, pos2(r.left() + 42.0, cy - 9.0), &term, &app.suggestions.0, r.width() - 88.0);
                            });
                            ui.ctx().request_repaint();
                            continue;
                        }
                        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
                        let resp = named(resp, &term).on_hover_cursor(egui::CursorIcon::PointingHand);
                        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.contains_pointer() || app.suggest_sel == Some(i), 0.1);
                        ui.painter().rect_filled(r, 8.0, theme::glass(0.08 * h));
                        let glyph = if s.forget.is_some() { icon::HISTORY } else { icon::SEARCH };
                        icon_at(ui, pos2(r.left() + 20.0, r.center().y), glyph, 15.0, theme::text_dim());
                        let room = if s.forget.is_some() { 88.0 } else { 52.0 };
                        suggestion_text(ui, pos2(r.left() + 42.0, r.center().y - 9.0), &term, &app.suggestions.0, r.width() - room);
                        // A past search can be removed from the account's history.
                        if let Some(token) = s.forget {
                            let x = Rect::from_center_size(pos2(r.right() - 22.0, r.center().y), Vec2::splat(30.0));
                            let xr = named(ui.interact(x, resp.id.with("forget"), Sense::click()), "Remove from recent searches")
                                .on_hover_text("Remove")
                                .on_hover_cursor(egui::CursorIcon::PointingHand);
                            let xh = theme::anim_bool(ui.ctx(), xr.id.with("h"), xr.hovered(), 0.1);
                            if xh > 0.0 {
                                ui.painter().circle_filled(x.center(), 15.0, theme::glass(0.12 * xh));
                            }
                            icon_at(ui, x.center(), icon::TRASH_2, 15.0, theme::lerp_color(theme::text_dim(), theme::text(), xh));
                            // On the press, and one per press: the next row's button slides
                            // under the held pointer.
                            if (xr.is_pointer_button_down_on() || xr.clicked()) && !app.forget_held {
                                app.forget_held = true;
                                // One still folding away is done.
                                if let Some((t, _)) = app.forgetting.take() {
                                    app.suggestions.1.retain(|s| s.forget.as_deref() != Some(t.as_str()));
                                }
                                app.forgetting = Some((token.clone(), now));
                                app.suggest_sel = None;
                                app.suggest_round += 1;
                                app.suggest_cache.clear();
                                app.forgets_pending += 1;
                                app.search_refocus = true;
                                app.backend.request(crate::backend::Req::ForgetSearch(token));
                            }
                        }
                        // Pointer-down, not click: the text box loses focus (hiding this) first.
                        if resp.is_pointer_button_down_on() || resp.clicked() {
                            app.suggestions = Default::default();
                            app.search_focused = false;
                            app.actions.push(Action::Go(Page::Search(term)));
                            break;
                        }
                    }
                    if let Some((t, _)) = app.forgetting.take_if(|(_, at)| now - *at >= 0.18) {
                        app.suggestions.1.retain(|s| s.forget.as_deref() != Some(t.as_str()));
                    }
                });
        });
}

/// A suggestion with what's typed in bold and the rest dimmed, as on music.youtube.com.
fn suggestion_text(ui: &Ui, pos: Pos2, text: &str, typed: &str, width: f32) {
    let n = text.chars().zip(typed.chars()).take_while(|(a, b)| a.to_lowercase().eq(b.to_lowercase())).count();
    let split = if n == typed.chars().count() { text.char_indices().nth(n).map_or(text.len(), |(i, _)| i) } else { 0 };
    let (bold, rest) = text.split_at(split);
    let mut job = egui::text::LayoutJob::default();
    job.append(bold, 0.0, egui::TextFormat { font_id: theme::semibold(15.0), color: theme::text(), ..Default::default() });
    job.append(rest, 0.0, egui::TextFormat { font_id: theme::regular(15.0), color: theme::text_dim(), ..Default::default() });
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(10.0));
    let g = ui.fonts_mut(|f| f.layout_job(job));
    ui.painter().galley(pos, g, theme::text());
}

// ------------------------------------------------------------------ player bar

/// The player: one frosted capsule floating over the bottom of the window, as in the
/// BitChord desktop app. Transport on the left, the sleeve with its titles and seek
/// line in the middle, favourites / lyrics / queue / volume on the right.
const DOCK_H: f32 = 56.0;
const DOCK_FOOT: f32 = 16.0;
const DOCK_GUTTER: f32 = 12.0;

/// Smoothly centers the floating player dock within `page`, holding its horizontal
/// position steady while the pointer is hovering over it so controls never shift
/// away mid-click when the sidebar or queue drawer animates.
fn dock_centre(ctx: &egui::Context, page: Rect, width: f32, held: bool) -> f32 {
    let centre = page.center().x;
    let travel = (page.width() / 2.0 - DOCK_GUTTER - width / 2.0).max(0.0);
    let inside = |x: f32| x.clamp(centre - travel, centre + travel);
    let id = egui::Id::unique("player-dock-at");
    let anim = egui::Id::unique("player-dock-anim");
    let shown = if held {
        let at = ctx.data(|d| d.get_temp::<f32>(id)).unwrap_or(centre);
        let at = inside(at);
        ctx.animate_value_with_time(anim, at, 0.0);
        at
    } else {
        inside(ctx.animate_value_with_time(anim, centre, 0.2 * theme::speed()))
    };
    ctx.data_mut(|d| d.insert_temp(id, shown));
    shown
}

/// Compact frosted capsule above the Floating Glass Player Dock showing the
/// current synced lyric line. Clicking it jumps straight to Now Playing › Lyrics.
fn paint_dock_lyrics_pill(app: &mut App, ui: &mut Ui, cap: Rect) {
    let Some((id, set)) = &app.lyrics else { return };
    let Some(lyrics) = app.lyric_prefs.choose(id, set).and_then(|p| set.get(p)) else { return };
    if lyrics.sync == crate::lyrics::Sync::None {
        return;
    }
    let offset = app.lyric_prefs.offset(id, lyrics.provider, lyrics.sync == crate::lyrics::Sync::Word);
    let pos_ms = ((app.audio.status.position().as_secs_f64() + offset) * 1000.0).round().max(0.0) as i32;
    let Some((idx, line)) = lyrics
        .lines
        .iter()
        .enumerate()
        .rfind(|(_, l)| !l.instrumental && l.start <= pos_ms && !l.text.trim().is_empty())
    else {
        return;
    };
    let text = line.text.trim();
    let max_w = (cap.width() - 24.0).max(140.0);
    let font = theme::semibold(12.5);
    let fg = theme::text();
    let galley = widgets::galley(ui, text, font, fg, max_w - 40.0);
    let pill_w = (galley.size().x + 40.0).clamp(120.0, max_w);
    let pill_h = 28.0;
    let pill_rect = Rect::from_min_size(pos2(cap.center().x - pill_w / 2.0, cap.top() - pill_h - 8.0), vec2(pill_w, pill_h));

    let resp = ui.interact(pill_rect, ui.scope_id().with("dock-lyrics-pill"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Click to open full lyrics");
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let bg = theme::panel(if app.disable_blur { 0.94 } else { 0.80 + 0.08 * h });
    widgets::soft_shadow(ui, pill_rect, pill_h / 2.0, 8.0, 0.22);
    ui.painter().rect_filled(pill_rect, pill_h / 2.0, bg);
    ui.painter().rect_stroke(pill_rect, pill_h / 2.0, egui::Stroke::new(1.0, theme::glass(0.18 + 0.12 * h)), egui::StrokeKind::Inside);
    icon_at(ui, pos2(pill_rect.left() + 14.0, pill_rect.center().y), icon::MUSIC, 12.0, app.accent_color());
    let text_pos = pos2(pill_rect.left() + 26.0, pill_rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(text_pos, galley, fg);
    if resp.clicked() {
        app.np_open = true;
        app.np_tab = super::NpTab::Lyrics;
    }
    if app.playing()
        && let Some(next) = lyrics.lines[(idx + 1)..].iter().find(|l| !l.instrumental && !l.text.trim().is_empty())
    {
        let wait_ms = (next.start - pos_ms).clamp(50, 2000) as u64;
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(wait_ms));
    }
}

/// Crisp vector Devices / Connect icon (monitor + overlapping phone on a 24-unit grid),
/// matching the Spotify Connect look without needing an extra glyph in the font subset.
fn devices_icon(ui: &Ui, center: Pos2, size: f32, color: Color32) {
    let unit = size / 24.0;
    let at = |x: f32, y: f32| center + vec2(x - 12.0, y - 12.0) * unit;
    let stroke = egui::Stroke::new(1.85 * unit, color);
    let painter = ui.painter();
    // Monitor frame (open at bottom-right where the phone sits)
    let mon = egui::epaint::PathShape::line(
        vec![
            at(13.0, 17.0),
            at(3.0, 17.0),
            at(2.2, 16.2),
            at(2.2, 5.2),
            at(3.0, 4.4),
            at(19.0, 4.4),
            at(19.8, 5.2),
            at(19.8, 9.0),
        ],
        stroke,
    );
    painter.add(egui::Shape::Path(mon));
    // Monitor stand
    painter.line_segment([at(10.0, 17.0), at(10.0, 20.5)], stroke);
    painter.line_segment([at(7.0, 20.5), at(12.5, 20.5)], stroke);
    // Phone rounded rect on right
    let phone_r = Rect::from_min_max(at(15.2, 10.5), at(21.6, 20.8));
    painter.rect_stroke(phone_r, 1.8 * unit, stroke, egui::StrokeKind::Middle);
    // Small speaker/home dot at bottom of phone
    painter.circle_filled(at(18.4, 18.6), 0.7 * unit, color);
}

/// Compact clickable pill above the dock showing which remote device is playing.
fn paint_dock_remote_badge(app: &mut App, ui: &mut Ui, cap: Rect, phone_name: &str, accent: Color32) {
    let label = format!("Listening on {phone_name}");
    let font = theme::semibold(11.5);
    let galley = widgets::galley(ui, &label, font, accent, (cap.width() * 0.6).max(120.0));
    let pill_w = galley.size().x + 34.0;
    let pill_h = 24.0;
    let pill_rect = Rect::from_min_size(pos2(cap.right() - pill_w - 14.0, cap.top() - pill_h - 8.0), vec2(pill_w, pill_h));
    let resp = ui
        .interact(pill_rect, ui.scope_id().with("dock-remote-badge"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Click to manage Connect devices");
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let bg = theme::panel(if app.disable_blur { 0.94 } else { 0.82 + 0.08 * h });
    widgets::soft_shadow(ui, pill_rect, pill_h / 2.0, 6.0, 0.22);
    ui.painter().rect_filled(pill_rect, pill_h / 2.0, bg);
    ui.painter().rect_stroke(
        pill_rect,
        pill_h / 2.0,
        egui::Stroke::new(1.0, theme::with_alpha(accent, 0.45 + 0.25 * h)),
        egui::StrokeKind::Inside,
    );
    devices_icon(ui, pos2(pill_rect.left() + 13.0, pill_rect.center().y), 13.0, accent);
    let text_pos = pos2(pill_rect.left() + 24.0, pill_rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(text_pos, galley, accent);
    if resp.clicked() {
        app.dialog = Some(super::Dialog::Connect);
    }
}

/// Floating Glass Player Dock over the bottom of the window: transport on the left,
/// artwork + title + seek bar in the middle, and likes / lyrics / queue / volume on the right.
pub fn player_bar(app: &mut App, ui: &mut Ui, now: f64, frosted: bool, page: Rect) {
    let full = ui.max_rect();
    if frosted {
        vgradient(ui.painter(), full, theme::panel(0.0), theme::panel(0.54));
        let guard = Rect::from_min_max(pos2(full.left(), full.bottom() - DOCK_FOOT - DOCK_H), full.max);
        ui.interact(guard, ui.scope_id().with("player-guard"), Sense::click());
    }
    let w = (page.width() - 2.0 * DOCK_GUTTER).clamp(0.0, 668.0);
    let band_id = egui::Id::unique("player-dock-band");
    let band = ui.ctx().data(|d| d.get_temp::<Rect>(band_id)).unwrap_or_else(|| {
        Rect::from_center_size(pos2(page.center().x, full.bottom() - DOCK_FOOT - DOCK_H / 2.0), vec2(w, DOCK_H + 20.0))
    });
    let held = frosted && ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| band.contains(p));
    let centre = dock_centre(ui.ctx(), page, w, held);
    let cap = Rect::from_min_size(pos2(centre - w / 2.0, full.bottom() - DOCK_FOOT - DOCK_H), vec2(w, DOCK_H));
    ui.ctx().data_mut(|d| d.insert_temp(band_id, cap.expand(10.0)));
    let accent = app.accent_color();
    let ctx = ui.ctx().clone();
    if !app.disable_blur {
        paint_player_glow(&ctx, ui.painter(), cap, accent);
    }
    widgets::soft_shadow(ui, cap, DOCK_H / 2.0, 14.0, 0.3);
    let fill = theme::panel(if app.disable_blur { 0.96 } else { 0.86 });
    ui.painter().rect_filled(cap, DOCK_H / 2.0, fill);
    ui.painter().rect_stroke(cap, DOCK_H / 2.0, egui::Stroke::new(1.0, theme::glass(0.2)), egui::StrokeKind::Inside);

    let mc_snap = app.mobile_connect.as_ref().map(|mc| mc.snapshot());
    let mc_connected = mc_snap.as_ref().is_some_and(|s| s.active_id.is_some());
    let remote_phone = mc_snap.as_ref().and_then(|s| {
        let rid = s.remote_id.as_deref()?;
        s.devices.iter().find(|d| d.id == rid).cloned()
    });
    let is_remote = remote_phone.is_some();
    let remote_state = remote_phone.as_ref().and_then(|d| d.state.as_ref());

    if frosted && app.dock_lyrics_pill && !is_remote {
        paint_dock_lyrics_pill(app, ui, cap);
    }
    if frosted && let Some(phone) = &remote_phone {
        paint_dock_remote_badge(app, ui, cap, &phone.name, accent);
    }
    if frosted && !is_remote {
        let mixed = theme::anim_bool(&ctx, "dock-automix-on", app.mixing(), 0.3);
        if mixed > 0.01 {
            paint_mixing_badge(ui, pos2(cap.left() + 48.0, cap.top() - 20.0), accent, mixed, app.reduce_motion);
        }
    }

    let status = app.audio.status.clone();
    // An Automix handoff keeps the outgoing song on this strip until the next one is
    // the louder of the two.
    let hold = if is_remote {
        None
    } else {
        app.mix_hold().map(|h| (h.total, h.mix, app.mix_hold_pos(h)))
    };
    let track = if is_remote {
        remote_state.and_then(|st| st.track.as_ref()).map(App::connect_to_track)
    } else {
        match &hold {
            Some(_) => app.shown().cloned(),
            None => app.current().cloned(),
        }
    };
    let enabled = track.is_some();
    let playing = if is_remote {
        remote_state.is_some_and(|st| st.playing)
    } else {
        app.playing()
    };
    let buffering = if is_remote {
        remote_state.and_then(|st| st.buffering).unwrap_or(false)
    } else {
        app.buffering
    };
    let cy = cap.center().y;
    let narrow = cap.width() < 550.0;
    let pad = 16.0;
    let run_w = if narrow { 112.0 } else { 184.0 };
    // The Devices button takes a slot; the speed button, when shown, takes one more.
    let right_w = if app.tempo_on { 198.0 } else { 165.0 };
    let run_l = cap.left() + pad;
    let right_l = cap.right() - pad - right_w;
    let lcd_l = run_l + run_w + 8.0;
    let cover = Rect::from_center_size(pos2(lcd_l + 17.0, cy), Vec2::splat(34.0));
    let text_l = cover.right() + 8.0;
    let text_r = right_l - 6.0;
    let text_w = (text_r - text_l).max(20.0);
    let ink = |h: f32| {
        let c = theme::lerp_color(theme::text_dim(), theme::text(), h);
        if enabled { c } else { c.gamma_multiply(0.45) }
    };
    // Accent-coloured controls: the play state and the volume slider take the accent
    // colour, like the progress line (this fork's transport is glyphs only, so the
    // glyphs carry it rather than a filled circle). The flag is read out here: the
    // closure must not hold the app, for the transport's calls below.
    let accent_controls = app.accent_controls;
    let control = |h: f32| {
        if accent_controls {
            theme::lerp_color(theme::with_alpha(accent, 0.55), accent, h)
        } else {
            ink(h)
        }
    };

    // Transport: shuffle | previous · play · next | repeat. The glyphs alone carry the
    // state; no button fills.
    let tbtn = |ui: &mut Ui, x: f32, key: &str, name: &str| -> egui::Response {
        let r = Rect::from_center_size(pos2(x, cy), Vec2::splat(28.0));
        let resp = ui.interact(r, ui.scope_id().with(("bar-t", key)), Sense::click());
        named(resp, name).on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand)
    };
    let mid = run_l + (run_w - 8.0) / 2.0;
    if !narrow {
        let shuffle_mode = match remote_state {
            Some(st) => {
                if st.shuffle {
                    super::ShuffleMode::Shuffle
                } else {
                    super::ShuffleMode::Off
                }
            }
            None => {
                if app.shuffle_mode.is_smart() {
                    super::ShuffleMode::Smart
                } else if app.queue.shuffled() {
                    super::ShuffleMode::Shuffle
                } else {
                    super::ShuffleMode::Off
                }
            }
        };
        let on = shuffle_mode.is_on();
        let smart = shuffle_mode.is_smart();
        let r = tbtn(ui, run_l + 14.0, "shuffle", shuffle_mode.tooltip());
        let h = theme::anim_bool(&ctx, r.id.with("h"), r.hovered(), 0.12);
        glyphs::draw(ui, r.rect.center(), 28.0, glyphs::SHUFFLE, if on { accent } else { ink(h) });
        if smart {
            // Distinct badge dot for Smart Shuffle (inspired by sonorahq/sonora 7e2805c / #2107)
            // so users can tell Off vs Shuffle vs Smart Shuffle apart at a glance.
            let dot = r.rect.center() + vec2(9.0, -7.0);
            ui.painter().circle_filled(dot, 3.0, accent);
            ui.painter().circle_stroke(dot, 3.0, egui::Stroke::new(1.0, theme::shade(0.6)));
        }
        if r.clicked() {
            if is_remote {
                if let Some(mc) = &app.mobile_connect {
                    mc.send_control(crate::mobile_connect::ControlPayload {
                        action: "shuffle".into(),
                        position_ms: None,
                        id: None,
                        index: None,
                        volume: None,
                        repeat: None,
                        shuffle: None,
                        autoplay: None,
                    });
                }
            } else {
                app.shuffle_toggle();
            }
        }
    }
    let r = tbtn(ui, mid - 33.0, "prev", "Previous");
    let h = theme::anim_bool(&ctx, r.id.with("h"), r.hovered(), 0.12);
    glyphs::draw(ui, r.rect.center(), 26.0, glyphs::PREVIOUS, ink(h));
    if r.clicked() && enabled {
        if is_remote {
            if let Some(mc) = &app.mobile_connect {
                mc.send_control(crate::mobile_connect::ControlPayload {
                    action: "prev".into(),
                    position_ms: None,
                    id: None,
                    index: None,
                    volume: None,
                    repeat: None,
                    shuffle: None,
                    autoplay: None,
                });
            }
        } else {
            app.prev();
        }
    }
    let r = tbtn(ui, mid, "play", if playing { "Pause" } else { "Play" });
    let h = theme::anim_bool(&ctx, r.id.with("h"), r.hovered(), 0.12);
    let c = r.rect.center();
    let morph = theme::anim_bool(&ctx, "bar-play-morph", playing || buffering, 0.18);
    if buffering {
        let a = now as f32 * 6.0;
        let pts: Vec<Pos2> = (0..16).map(|i| c + vec2((a + i as f32 * 0.24).cos(), (a + i as f32 * 0.24).sin()) * 8.0).collect();
        ui.painter().add(egui::Shape::Path(egui::epaint::PathShape::line(pts, egui::epaint::PathStroke::new(2.2, ink(0.6)))));
        ctx.request_repaint_after(std::time::Duration::from_millis(33));
    } else {
        // The glyphs cross-fade rather than swap: the site keeps its pause mark up
        // through a buffer, and a hard cut between the two weights flickers.
        let fg = control(0.55 + 0.45 * h);
        if morph < 1.0 {
            glyphs::draw(ui, c, 28.0, glyphs::PLAY, theme::with_alpha(fg, 1.0 - morph));
        }
        if morph > 0.0 {
            glyphs::draw(ui, c, 28.0, glyphs::PAUSE, theme::with_alpha(fg, morph));
        }
    }
    if r.clicked() && enabled {
        if is_remote {
            if let Some(mc) = &app.mobile_connect {
                mc.send_control(crate::mobile_connect::ControlPayload {
                    action: "toggle".into(),
                    position_ms: None,
                    id: None,
                    index: None,
                    volume: None,
                    repeat: None,
                    shuffle: None,
                    autoplay: None,
                });
            }
        } else {
            app.toggle();
        }
    }
    let r = tbtn(ui, mid + 33.0, "next", "Next");
    let h = theme::anim_bool(&ctx, r.id.with("h"), r.hovered(), 0.12);
    glyphs::draw(ui, r.rect.center(), 26.0, glyphs::NEXT, ink(h));
    if r.clicked() && enabled {
        if is_remote {
            if let Some(mc) = &app.mobile_connect {
                mc.send_control(crate::mobile_connect::ControlPayload {
                    action: "next".into(),
                    position_ms: None,
                    id: None,
                    index: None,
                    volume: None,
                    repeat: None,
                    shuffle: None,
                    autoplay: None,
                });
            }
        } else {
            app.next();
        }
    }
    if !narrow {
        let repeat_mode = match remote_state {
            Some(st) => match st.repeat {
                crate::mobile_connect::RepeatMode::Off => Repeat::Off,
                crate::mobile_connect::RepeatMode::All => Repeat::All,
                crate::mobile_connect::RepeatMode::One => Repeat::One,
            },
            None => app.queue.repeat,
        };
        let (glyph, on) = match repeat_mode {
            Repeat::Off => (glyphs::REPEAT, false),
            Repeat::All => (glyphs::REPEAT, true),
            Repeat::One => (glyphs::REPEAT_ONE, true),
        };
        let r = tbtn(ui, run_l + run_w - 8.0 - 14.0, "repeat", "Repeat");
        let h = theme::anim_bool(&ctx, r.id.with("h"), r.hovered(), 0.12);
        glyphs::draw(ui, r.rect.center(), 28.0, glyph, if on { accent } else { ink(h) });
        if r.clicked() {
            if is_remote {
                if let Some(mc) = &app.mobile_connect {
                    mc.send_control(crate::mobile_connect::ControlPayload {
                        action: "repeat".into(),
                        position_ms: None,
                        id: None,
                        index: None,
                        volume: None,
                        repeat: None,
                        shuffle: None,
                        autoplay: None,
                    });
                }
            } else {
                app.queue.repeat = match app.queue.repeat {
                    Repeat::Off => Repeat::All,
                    Repeat::All => Repeat::One,
                    Repeat::One => Repeat::Off,
                };
            }
        }
    }

    // Seek: a thin line under the sleeve and titles, thicker while it has the pointer.
    let held = hold.is_some();
    let (total, mix) = if is_remote {
        let total = remote_state
            .map(|st| st.duration_ms as f32 / 1000.0)
            .or_else(|| track.as_ref().and_then(|t| t.duration).map(|d| d as f32))
            .unwrap_or(0.0);
        (total, 0.0)
    } else {
        match &hold {
            Some((total, mix, _)) => (*total, *mix),
            None => {
                let total = status
                    .duration()
                    .map(|d| d.as_secs_f32())
                    .or(track.as_ref().and_then(|t| t.duration).map(|d| d as f32))
                    .unwrap_or(0.0);
                let next = app.queue.upcoming().is_some() || app.autoplay;
                let mix = match (total > 0.0, next, app.queue.repeat) {
                    (true, true, repeat) if repeat != Repeat::One => {
                        status.mix_secs(status.duration().or_else(|| track.as_ref().and_then(|t| t.duration).map(|s| std::time::Duration::from_secs(s as u64)))).min(total * 0.5)
                    }
                    _ => 0.0,
                };
                (total, mix)
            }
        }
    };
    let smooth = if is_remote {
        remote_state.map(|st| st.position_ms as f32 / 1000.0).unwrap_or(0.0)
    } else {
        match &hold {
            Some((_, _, pos)) => *pos,
            None => status.position_smooth().as_secs_f32(),
        }
    };
    let pos = app.seek_drag.unwrap_or(smooth).min(total.max(0.0));
    let seek_hit = Rect::from_min_max(pos2(text_l, cap.bottom() - 13.0), pos2(text_r, cap.bottom() - 2.0));
    let sresp = ui.interact(seek_hit, ui.scope_id().with("bar-seek"), if held { Sense::hover() } else { Sense::click_and_drag() });
    let sresp = if total > 0.0 && !held { sresp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { sresp };
    sresp.widget_info(|| egui::WidgetInfo::slider(total > 0.0 && !held, pos as f64, "Seek"));
    let focus = theme::anim_bool(&ctx, "bar-seek-h", total > 0.0 && !held && (sresp.hovered() || sresp.dragged()), 0.15);
    let (sx0, sx1) = (text_l, text_r);
    let sy = cap.bottom() - 7.0;
    let thick = 2.0 + 2.0 * focus;
    let line_r = Rect::from_min_max(pos2(sx0, sy - thick / 2.0), pos2(sx1, sy + thick / 2.0));
    ui.painter().rect_filled(line_r, thick / 2.0, theme::glass(0.18));
    // Automix's handoff window, tinted on the part still to play.
    if mix > 0.5 {
        let edge = sx0 + (sx1 - sx0) * ((total - mix) / total);
        let band = Rect::from_min_max(pos2(edge, line_r.top()), line_r.max);
        ui.painter().rect_filled(band, thick / 2.0, theme::with_alpha(accent, 0.30));
        let tick = Rect::from_min_size(pos2(edge - 0.75, line_r.top()), vec2(1.5, thick));
        ui.painter().rect_filled(tick, 0.75, theme::with_alpha(accent, 0.9));
    }
    let frac = if total > 0.0 { (pos / total).clamp(0.0, 1.0) } else { 0.0 };
    if frac > 0.0 {
        ui.painter().rect_filled(Rect::from_min_size(line_r.min, vec2(line_r.width() * frac, thick)), thick / 2.0, accent);
    }
    // Peak replay ("Best Part") marker on player bar
    if let Some(best_sec) = app.most_replayed.filter(|&s| s >= 0.0 && total > s && !held) {
        let best_frac = (best_sec / total).clamp(0.0, 1.0);
        let bx = sx0 + (sx1 - sx0) * best_frac;
        let tick = Rect::from_min_size(pos2(bx - 1.0, line_r.top() - 1.0), vec2(2.5, thick + 2.0));
        let tick_hit = tick.expand2(vec2(3.0, 4.0));
        let bresp = ui.interact(tick_hit, ui.scope_id().with("bar_best_part"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(format!("Jump to Best Part ({})", super::fmt_time(best_sec as u32)));
        if bresp.clicked() {
            app.actions.push(Action::Seek(best_sec));
            app.toast(format!("Jumped to best part ({})", super::fmt_time(best_sec as u32)));
        }
        let tick_col = if bresp.hovered() { Color32::from_rgb(255, 230, 80) } else { Color32::from_rgb(245, 190, 40) };
        ui.painter().rect_filled(tick, 1.0, tick_col);
    }
    let at = |p: Pos2| (((p.x - sx0) / (sx1 - sx0).max(1.0)).clamp(0.0, 1.0) * total).max(0.0);

    // Sleeve: the mark when nothing is playing; a click goes up into the player.
    match &track {
        Some(t) => {
            widgets::paint_cover_xfade(ui, egui::Id::unique("player-bar-art"), cover, &t.thumbs, 6.0, 1.0);
            let ar = ui.interact(cover, ui.scope_id().with("bar-art"), Sense::click());
            let ar = named(ar, "Open now playing").on_hover_cursor(egui::CursorIcon::PointingHand);
            let ah = theme::anim_bool(&ctx, ar.id.with("h"), ar.hovered(), 0.15);
            if ah > 0.0 {
                // egui has no blur of what's already drawn: frost the sleeve with a milky
                // pane and a scrim, so the art reads soft under the expand mark.
                ui.painter().rect_filled(cover, 6.0, theme::glass(0.16 * ah));
                ui.painter().rect_filled(cover, 6.0, theme::shade(0.3 * ah));
                glyphs::draw(ui, cover.center(), 14.0, glyphs::MAXIMIZE_2, theme::with_alpha(Color32::WHITE, ah));
            }
            if ar.clicked() {
                app.actions.push(Action::OpenNowPlaying(true));
            }
        }
        None => {
            ui.painter().rect_filled(cover, 6.0, theme::glass(0.08));
            app_logo(ui, cover.shrink(2.0), Color32::WHITE, app.app_icon);
        }
    }

    // Titles, dimmed while the seek line has the pointer; the artist line gives way to
    // the times, which take the same row so nothing overlaps.
    let (title, _) = match &track {
        Some(t) => (t.title.clone(), ()),
        None => ("BitChord".to_owned(), ()),
    };
    let fade = 1.0 - 0.7 * focus;
    let afade = 1.0 - focus;
    let explicit = track.as_ref().is_some_and(|t| t.explicit);
    let tr = widgets::title_at(ui, pos2(text_l, cy - 15.0), &title, explicit, theme::semibold(13.0), theme::with_alpha(theme::text(), fade), text_w);
    if let Some(t) = &track {
        let tre = ui.interact(tr, ui.scope_id().with("bar-title"), Sense::click());
        if named(tre, &widgets::song_name(&t.title, t.explicit)).on_hover_text(&t.title).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            app.actions.push(Action::OpenNowPlaying(true));
        }
    }
    let mut ax = text_l;
    if afade > 0.01 && let Some(t) = &track {
        for (i, a) in t.artists.iter().enumerate() {
            let s = if i + 1 < t.artists.len() { format!("{}, ", a.name) } else { a.name.clone() };
            let r = text_at(ui, pos2(ax, cy + 2.0), &s, theme::regular(11.5), theme::with_alpha(theme::text_dim(), afade), (text_l + text_w - ax).max(10.0));
            if let Some(id) = &a.id {
                let resp = ui.interact(r, ui.scope_id().with(("bar-artist", i)), Sense::click());
                let resp = named(resp, &a.name).on_hover_cursor(egui::CursorIcon::PointingHand);
                if resp.hovered() {
                    ui.painter().hline(r.x_range(), r.bottom(), egui::Stroke::new(1.0, theme::text_dim()));
                }
                if resp.clicked() {
                    app.actions.push(Action::Open(Target::Artist(id.clone())));
                }
            }
            ax = r.right();
            if ax > text_l + text_w {
                break;
            }
        }
    }
    if focus > 0.0 && total > 0.0 {
        let col = theme::with_alpha(theme::text(), focus);
        let left_g = widgets::galley(ui, &fmt_time(pos as u32), theme::semibold(11.5), theme::text(), 80.0);
        let left_w = left_g.size().x;
        ui.painter().galley(pos2(text_l, cy + 2.0), left_g, col);
        let right_time = if app.show_total_duration {
            fmt_time(total.max(0.0) as u32)
        } else {
            let left = fmt_time((total - pos).max(0.0) as u32);
            format!("-{left}")
        };
        let g = widgets::galley(ui, &right_time, theme::semibold(11.5), theme::text(), 80.0);
        let right_pos = pos2(text_r - g.size().x, cy + 2.0);
        if right_pos.x > text_l + left_w + 6.0 {
            let right_rect = Rect::from_min_size(right_pos - vec2(4.0, 2.0), g.size() + vec2(8.0, 4.0));
            let time_resp = ui.interact(right_rect, ui.scope_id().with("shell_time_toggle"), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(if app.show_total_duration { "Click to show remaining time" } else { "Click to show total length" });
            if time_resp.clicked() {
                app.show_total_duration = !app.show_total_duration;
            }
            let time_col = if time_resp.hovered() { theme::text() } else { col };
            ui.painter().galley(right_pos, g, time_col);
        }
    }

    // Right: favourite, lyrics, up next, devices, (speed), volume. Hovering the volume slides a
    // slider over the other buttons, as in the reference.
    let vol = remote_state
        .map(|st| st.volume.clamp(0.0, 1.0))
        .unwrap_or_else(|| app.audio.volume());
    let rslot = |i: usize| right_l + 21.0 + i as f32 * 33.0;
    let devices_at = if app.tempo_on { 4 } else { 3 };
    let vol_at = if app.tempo_on { 5 } else { 4 };
    let vol_r = Rect::from_center_size(pos2(rslot(vol_at), cy), Vec2::splat(28.0));
    let slider = Rect::from_min_size(pos2(vol_r.left() - 103.0, cy - 10.0), vec2(96.0, 20.0));
    let open_id = ui.scope_id().with("bar-vol");
    let was = ui.data(|d| d.get_temp::<bool>(open_id).unwrap_or(false));
    // Pointer position, not `rect_contains_pointer`: the window's own title-bar layers
    // sit above this bar, so egui would report the pointer as being over them.
    let hover = |r: Rect| ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| r.contains(p));
    let band = Rect::from_min_max(pos2(slider.left() - 3.0, cy - 14.0), pos2(vol_r.right(), cy + 14.0));
    let open = hover(vol_r) || (was && (hover(band) || ui.input(|i| i.pointer.any_down())));
    ui.data_mut(|d| d.insert_temp(open_id, open));
    let reveal = theme::spring_bool(&ctx, "bar-vol-reveal", open).clamp(0.0, 1.0);
    let rbtn = |ui: &mut Ui, i: usize, key: &str, name: &str| -> egui::Response {
        let r = Rect::from_center_size(pos2(rslot(i), cy), Vec2::splat(28.0));
        let resp = ui.interact(r, ui.scope_id().with(("bar-r", key)), Sense::click());
        named(resp, name).on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand)
    };
    if reveal < 0.5 {
        // What's heard, like Now playing's menu: a song version standing in for the video.
        let heard = if held || is_remote { track.clone() } else { app.playing_track().cloned().or_else(|| track.clone()) };
        let liked = heard.as_ref().is_some_and(|t| app.liked.contains(&t.id));
        let r = rbtn(ui, 0, "like", if liked { "Remove from favourites" } else { "Add to favourites" });
        let h = theme::anim_bool(&ctx, r.id.with("h"), r.hovered(), 0.15);
        let pop = heard.as_ref().map_or(0.0, |t| theme::anim_bool(&ctx, ("liked", &t.id), liked, 0.3));
        let dim = if heard.is_some() { 1.0 } else { 0.4 };
        // The filled star grows in under the ring rather than replacing it, as the
        // reference's own two-weight mark does.
        let tint = theme::lerp_color(ink(h), accent, pop).gamma_multiply(dim);
        glyphs::draw(ui, r.rect.center(), 18.0, glyphs::STAR, tint);
        if pop > 0.0 {
            glyphs::draw(ui, r.rect.center(), 18.0, glyphs::STAR_FILLED, theme::with_alpha(tint, tint.a() as f32 / 255.0 * pop));
        }
        if r.clicked()
            && let Some(t) = heard
        {
            app.actions.push(Action::Like(t, !liked));
        }
        let lyrics_on = app.np_open && app.np_tab == NpTab::Lyrics && !app.no_lyrics();
        let r = rbtn(ui, 1, "lyrics", "Lyrics");
        let h = theme::anim_bool(&ctx, r.id.with("h"), r.hovered(), 0.15);
        glyphs::draw(ui, r.rect.center(), 18.0, if lyrics_on { glyphs::LYRICS } else { glyphs::LYRICS_OFF }, if lyrics_on { accent } else { ink(h) });
        if r.clicked() {
            if lyrics_on {
                app.np_open = false;
            } else {
                app.np_tab = NpTab::Lyrics;
                app.actions.push(Action::OpenNowPlaying(true));
            }
        }
        // In now playing the queue is its Up next panel; elsewhere, the side panel.
        let r = rbtn(ui, 2, "queue", "Up next");
        let h = theme::anim_bool(&ctx, r.id.with("h"), r.hovered(), 0.15);
        glyphs::draw(ui, r.rect.center(), 18.0, glyphs::QUEUE, if app.queue_shown() { accent } else { ink(h) });
        if r.clicked() {
            app.toggle_queue();
        }
        // 1-click Devices / Connect button, lit with accent when a phone is connected or active.
        let dev_tip = if let Some(phone) = &remote_phone {
            format!("Listening on {} — switch device", phone.name)
        } else if mc_connected {
            "Connected to phone — manage devices".to_owned()
        } else {
            "Connect to a device".to_owned()
        };
        let r = rbtn(ui, devices_at, "devices", &dev_tip);
        let h = theme::anim_bool(&ctx, r.id.with("h"), r.hovered(), 0.15);
        let dev_fg = if mc_connected || is_remote {
            accent
        } else {
            theme::lerp_color(theme::text_dim(), theme::text(), h)
        };
        devices_icon(ui, r.rect.center(), 18.0, dev_fg);
        if is_remote {
            ui.painter().circle_filled(pos2(r.rect.center().x, r.rect.bottom() - 1.0), 2.0, accent);
        }
        if r.clicked() {
            app.dialog = Some(super::Dialog::Connect);
        }
    } else {
        volume_slider(app, ui, slider, "bar");
    }
    let r = rbtn(ui, vol_at, "vol", "Mute");
    let h = theme::anim_bool(&ctx, r.id.with("h"), r.hovered(), 0.15);
    // Three arcs, not two: the desktop app lights them a third at a time.
    let step = glyphs::volume_step(vol);
    glyphs::draw(ui, r.rect.center(), 18.0, glyphs::VOLUME[step], theme::lerp_color(theme::text_dim(), theme::text(), h));
    if r.hovered() {
        let delta = volume_wheel_delta(ui, app.vol_wheel_step);
        if delta != 0.0 {
            let next_v = (vol + delta).clamp(0.0, 1.0);
            if is_remote {
                if let Some(mc) = &app.mobile_connect {
                    mc.send_control(crate::mobile_connect::ControlPayload {
                        action: "volume".into(),
                        position_ms: None,
                        id: None,
                        index: None,
                        volume: Some(next_v),
                        repeat: None,
                        shuffle: None,
                        autoplay: None,
                    });
                }
            } else {
                app.audio.set_volume(next_v);
            }
        }
    }
    if r.clicked() {
        if is_remote {
            let next_v = if vol > 0.0 {
                ui.ctx().data_mut(|d| d.insert_temp(unmute_id(), vol));
                0.0
            } else {
                ui.ctx().data(|d| d.get_temp::<f32>(unmute_id())).unwrap_or(0.6)
            };
            if let Some(mc) = &app.mobile_connect {
                mc.send_control(crate::mobile_connect::ControlPayload {
                    action: "volume".into(),
                    position_ms: None,
                    id: None,
                    index: None,
                    volume: Some(next_v),
                    repeat: None,
                    shuffle: None,
                    autoplay: None,
                });
            }
        } else {
            toggle_mute(app, ui.ctx());
        }
    }
    // The speed button, when the setting is on: the speed it's at, lit (with the dot
    // under it) when it isn't 1×. Clicking opens a small card with its slider.
    if app.tempo_on && reveal < 0.5 {
        let resp = rbtn(ui, 3, "tempo", "Playback speed");
        tempo_button(app, ui, resp, accent, cap.bottom());
    }

    if total > 0.0
        && let Some(p) = sresp.interact_pointer_pos()
    {
        if sresp.dragged() {
            app.seek_drag = Some(at(p));
        }
        if sresp.drag_stopped() || sresp.clicked() {
            let target_s = at(p);
            app.seek_drag = None;
            if is_remote {
                if let Some(mc) = &app.mobile_connect {
                    mc.send_control(crate::mobile_connect::ControlPayload {
                        action: "seek".into(),
                        position_ms: Some((target_s * 1000.0).round() as u64),
                        id: None,
                        index: None,
                        volume: None,
                        repeat: None,
                        shuffle: None,
                        autoplay: None,
                    });
                }
            } else {
                app.actions.push(Action::Seek(target_s));
            }
        }
    }
}

/// The player bar's speed button: the speed it's at, lit (with the dot under it) when
/// it isn't 1×. Clicking opens a small card with its slider.
fn tempo_button(app: &mut App, ui: &mut Ui, resp: egui::Response, accent: Color32, dot_floor: f32) {
    let ctx = ui.ctx().clone();
    let jam = app.jam.active();
    let changed = !jam && (app.speed - 1.0).abs() > 0.001;
    let r = resp.rect;
    let h = theme::anim_bool(&ctx, resp.id.with("h"), resp.hovered(), 0.15);
    if h > 0.0 {
        ui.painter().rect_filled(r, r.height() / 2.0, theme::glass(0.10 * h));
    }
    let color = if changed { theme::text() } else { theme::lerp_color(theme::text_dim(), theme::text(), h) };
    let speed = if jam { 1.0 } else { app.speed };
    let g = widgets::galley(ui, &super::pages::times(speed), theme::semibold(12.5), color, 60.0);
    ui.painter().galley(r.center() - g.size() / 2.0, g, color);
    if changed {
        ui.painter().circle_filled(pos2(r.center().x, (r.bottom() + 3.0).min(dot_floor)), 2.0, accent);
    }
    // A small card over the button: the speed, its slider under it.
    egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        use crate::audio::tempo::{MAX_SPEED, MIN_SPEED};
        ui.set_width(248.0);
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        ui.add_space(6.0);
        let pad = 10.0;
        if jam {
            ui.horizontal(|ui| {
                ui.add_space(pad);
                ui.add(egui::Label::new(egui::RichText::new(super::pages::TEMPO_IN_JAM).font(theme::regular(12.5)).color(theme::text_dim())).wrap());
            });
            ui.add_space(6.0);
        }
        ui.add_enabled_ui(!jam, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(pad);
                ui.label(egui::RichText::new("Speed").font(theme::semibold(13.5)).color(theme::text()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(pad);
                    ui.label(egui::RichText::new(super::pages::times(speed)).font(theme::regular(13.0)).color(theme::text_dim()));
                });
            });
            ui.horizontal(|ui| {
                ui.add_space(pad - 8.0);
                super::pages::slider_track(ui, &mut app.speed, (MIN_SPEED, MAX_SPEED, 0.05), Some(1.0), ui.available_width() - pad + 8.0, "Speed");
            });
            // Always there, so the card keeps its size while the slider moves.
            ui.add_space(5.0);
            let (d, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
            ui.painter().rect_filled(d.shrink2(vec2(8.0, 0.0)), 0.0, theme::glass(0.08));
            ui.add_space(5.0);
            let normal = (app.speed - 1.0).abs() < 0.001;
            ui.add_enabled_ui(!normal, |ui| {
                if normal {
                    ui.multiply_opacity(0.4);
                }
                if widgets::menu_action(ui, Some(icon::HISTORY), "Back to normal") {
                    app.speed = 1.0;
                }
            });
        });
        ui.add_space(4.0);
    });
}

/// Cached 128x128 offscreen radial glow built once per accent color change, painted behind
/// the floating player capsule for subtle Liquid Glass depth at ~0% per-frame GPU cost.
fn paint_player_glow(ctx: &egui::Context, painter: &egui::Painter, cap: Rect, accent: Color32) {
    let rgb = [accent.r(), accent.g(), accent.b()];
    let id = egui::Id::unique("player-glow-cache");
    let tex = match ctx.data(|d| d.get_temp::<([u8; 3], egui::TextureHandle)>(id)) {
        Some((cached_rgb, t)) if cached_rgb == rgb => t,
        _ => {
            const N: usize = 128;
            let mut pixels = Vec::with_capacity(N * N);
            let half = (N as f32 - 1.0) * 0.5;
            for y in 0..N {
                let dy = (y as f32 - half) / half;
                for x in 0..N {
                    let dx = (x as f32 - half) / half;
                    let dist = (dx * dx + dy * dy).sqrt().min(1.0);
                    let falloff = (1.0 - dist).powf(2.2);
                    let a = (falloff * 255.0).round() as u8;
                    pixels.push(Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], a));
                }
            }
            let img = egui::ColorImage { size: [N, N], source_size: vec2(N as f32, N as f32), pixels };
            let t = ctx.load_texture("player-glow", img, egui::TextureOptions::LINEAR);
            ctx.data_mut(|d| d.insert_temp(id, (rgb, t.clone())));
            t
        }
    };
    let glow_rect = cap.expand2(vec2(56.0, 28.0));
    painter.image(tex.id(), glow_rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), theme::with_alpha(Color32::WHITE, 0.20));
}

/// The bundled app icon fitted into the sidebar and the idle player sleeve.
fn app_logo(ui: &Ui, r: Rect, tint: Color32, icon_id: &str) {
    let key = egui::Id::unique(("bitchord-logo", icon_id));
    let tex = match ui.ctx().data(|d| d.get_temp::<egui::TextureHandle>(key)) {
        Some(t) => t,
        None => {
            let img = if icon_id == crate::appicon::CLASSIC {
                image::load_from_memory(crate::appicon::PNG).ok().map(|i| i.into_rgba8())
            } else {
                let variant = crate::appicon::get(icon_id);
                variant.rgba(256).or_else(|| image::load_from_memory(crate::appicon::PNG).ok().map(|i| i.into_rgba8()))
            };
            let Some(img) = img else { return };
            let color = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
            let options = egui::TextureOptions {
                magnification: egui::TextureFilter::Linear,
                minification: egui::TextureFilter::Linear,
                wrap_mode: egui::TextureWrapMode::ClampToEdge,
                mipmap_mode: Some(egui::TextureFilter::Linear),
            };
            let t = ui.ctx().load_texture(format!("bitchord-logo-{icon_id}"), color, options);
            ui.ctx().data_mut(|d| d.insert_temp(key, t.clone()));
            t
        }
    };
    let size = tex.size_vec2();
    let scale = (r.width() / size.x).min(r.height() / size.y);
    let dst = Rect::from_center_size(r.center(), size * scale);
    ui.painter().image(tex.id(), dst, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), tint);
}

/// Where Mute keeps the volume to go back to (the player bar's, the mini player's and
/// the keyboard's — one slot, not one per caller).
pub fn unmute_id() -> egui::Id {
    egui::Id::unique("unmute")
}

/// Mute and back, from the player bar, the mini strip or the keyboard. What the volume
/// was before the mute is remembered, so unmuting returns to it rather than to a guess.
pub fn toggle_mute(app: &mut App, ctx: &egui::Context) {
    let vol = app.audio.volume();
    if vol > 0.0 {
        ctx.data_mut(|d| d.insert_temp(unmute_id(), vol));
        app.audio.set_volume(0.0);
    } else {
        app.audio.set_volume(ctx.data(|d| d.get_temp::<f32>(unmute_id())).unwrap_or(0.6));
    }
}

/// The volume track: click or drag to set, scroll over it to nudge.
/// What volume normalization does to the song playing, for its setting. None while it's off.
pub(super) fn normalization_note(app: &App) -> Option<String> {
    if app.normalize == crate::audio::Normalize::Off {
        return None;
    }
    Some(match app.audio.normalization() {
        None => "no loudness figure from YouTube, so it plays as it is".to_owned(),
        Some(db) if db.abs() < 0.05 => "already at the level".to_owned(),
        Some(db) => format!("turned {} {:.1} dB", if db > 0.0 { "up" } else { "down" }, db.abs()),
    })
}

/// Convert smooth scroll wheel/touchpad delta (points) into a volume delta using
/// `step` per wheel notch (`70.0` pt), preserving fractional touchpad deltas smoothly.
pub(super) fn volume_wheel_delta(ui: &Ui, step: f32) -> f32 {
    let scroll = ui.input(|i| i.smooth_scroll_delta.y);
    if scroll == 0.0 {
        return 0.0;
    }
    const NOTCH_PX: f32 = 70.0;
    (scroll / NOTCH_PX) * step.clamp(0.01, 0.15)
}

/// The volume track: click or drag to set, scroll over it to nudge. Pointed at, the
/// volume shows above the knob.
pub(super) fn volume_slider(app: &mut App, ui: &mut Ui, slider: Rect, salt: &str) {
    let remote_vol = app.mobile_connect.as_ref().and_then(|mc| {
        let s = mc.snapshot();
        let rid = s.remote_id?;
        let d = s.devices.into_iter().find(|d| d.id == rid)?;
        Some(d.state?.volume.clamp(0.0, 1.0))
    });
    let vol = remote_vol.unwrap_or_else(|| app.audio.volume());
    let vresp = ui.interact(slider, ui.scope_id().with(salt), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
    vresp.widget_info(|| egui::WidgetInfo::slider(true, vol as f64, "Volume"));
    let vh = theme::spring_bool(ui.ctx(), ui.scope_id().with((salt, "h")), vresp.hovered() || vresp.dragged()).clamp(0.0, 1.0);
    let track_r = Rect::from_center_size(slider.center(), vec2(slider.width(), 4.0));
    ui.painter().rect_filled(track_r, 2.0, theme::glass(0.15));
    let fill = Rect::from_min_size(track_r.min, vec2(track_r.width() * vol, 4.0));
    let (bar, knob) = if app.accent_controls {
        let a = app.accent_color();
        (a, a)
    } else {
        (theme::lerp_color(theme::text_dim(), theme::text(), vh), theme::text())
    };
    ui.painter().rect_filled(fill, 2.0, bar);
    ui.painter().circle_filled(pos2(fill.right(), track_r.center().y), 2.0 + 4.5 * vh, knob);
    let mut updated_vol = None;
    if let Some(p) = vresp.interact_pointer_pos()
        && (vresp.dragged() || vresp.clicked())
    {
        updated_vol = Some(((p.x - track_r.left()) / track_r.width().max(1.0)).clamp(0.0, 1.0));
    }
    if vresp.hovered() {
        let delta = volume_wheel_delta(ui, app.vol_wheel_step);
        if delta != 0.0 {
            updated_vol = Some((vol + delta).clamp(0.0, 1.0));
        }
    }
    if let Some(next_v) = updated_vol {
        if remote_vol.is_some() {
            if let Some(mc) = &app.mobile_connect {
                mc.send_control(crate::mobile_connect::ControlPayload {
                    action: "volume".into(),
                    position_ms: None,
                    id: None,
                    index: None,
                    volume: Some(next_v),
                    repeat: None,
                    shuffle: None,
                    autoplay: None,
                });
            }
        } else {
            app.audio.set_volume(next_v);
        }
    }
    if vh > 0.0 {
        // Where the volume is now, after this frame's drag or scroll. Above everything,
        // so the player bar's popup slider doesn't cut it off.
        let now = updated_vol.unwrap_or(vol);
        let at = pos2(track_r.left() + track_r.width() * now, track_r.top() - 12.0);
        let layer = egui::LayerId::new(egui::Order::Tooltip, ui.scope_id().with((salt, "pct")));
        ui.ctx().layer_painter(layer).text(at, Align2::CENTER_BOTTOM, format!("{}%", (now * 100.0).round()), theme::semibold(12.0), theme::with_alpha(theme::text(), vh));
    }
}

// ------------------------------------------------------------------ queue drawer

pub fn queue_drawer(app: &mut App, ui: &mut Ui) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Up next").font(theme::bold(20.0)));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Left of the window buttons, which sit over the drawer's top right; the
            // drawer's frame keeps off the window's edge only what its scroll bar needs,
            // so the row inset in queue_list gives this header its breathing room back.
            ui.add_space(super::titlebar::right_gap(ui.ctx(), ui.max_rect(), 14.0));
            // Sleep timer menu in queue drawer header.
            sleep_timer_button(app, ui);
            // Left of Close, with more in the queue than the song playing.
            if app.queue.tracks.len() > usize::from(app.queue.index.is_some()) && icon_button(ui, icon::TRASH_2, 15.0, "Clear queue", false).clicked() {
                app.actions.push(Action::QueueClear);
            }
            if icon_button(ui, icon::X, 16.0, "Close queue", false).clicked() {
                app.queue_open = false;
            }
        });
    });
    ui.add_space(8.0);
    queue_list(app, ui, "drawer", 14.0);
}

fn sleep_timer_button(app: &mut App, ui: &mut Ui) {
    let active = app.sleep_until.is_some() || app.sleep_after_track;
    let tip = if app.sleep_after_track {
        "Sleep timer: end of track".to_owned()
    } else if let Some(until) = app.sleep_until {
        let secs = until.saturating_duration_since(std::time::Instant::now()).as_secs();
        format!("Sleep timer: {}m {:02}s left", secs / 60, secs % 60)
    } else {
        "Sleep timer".to_owned()
    };
    let label = if app.sleep_after_track {
        "End".to_owned()
    } else if let Some(until) = app.sleep_until {
        let mins = until.saturating_duration_since(std::time::Instant::now()).as_secs().div_ceil(60);
        format!("{mins}m")
    } else {
        "Sleep".to_owned()
    };
    let resp = ui
        .add(
            egui::Button::new(
                egui::RichText::new(label)
                    .font(theme::semibold(12.0))
                    .color(if active { app.accent_color() } else { theme::text_dim() }),
            )
            .fill(theme::glass(if active { 0.14 } else { 0.06 }))
            .corner_radius(8.0),
        )
        .on_hover_text(tip)
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    egui::Popup::menu(&resp).show(|ui| {
        ui.set_min_width(140.0);
        if ui.button("Off").clicked() {
            app.clear_sleep_timer();
            ui.close();
        }
        for mins in [15u64, 30, 45, 60] {
            if ui.button(format!("{mins} minutes")).clicked() {
                app.set_sleep_timer(std::time::Duration::from_secs(mins * 60));
                ui.close();
            }
        }
        if ui.button("End of current track").clicked() {
            app.clear_sleep_timer();
            app.sleep_after_track = true;
            ui.close();
        }
    });
}

/// "Playing from playlist", and its name, which opens it.
fn playing_from(app: &mut App, ui: &mut Ui) {
    let Some((kind, name, target)) = app.playing_from() else { return };
    ui.label(egui::RichText::new(format!("Playing from {kind}")).font(theme::regular(12.5)).color(theme::text_dim()));
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, 22.0), Sense::hover());
    let r = text_at(ui, pos2(rect.left(), rect.top() + 1.0), &name, theme::semibold(15.0), theme::text(), w);
    let resp = named(ui.interact(r, ui.scope_id().with("playing-from"), Sense::click()), &name).on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter().hline(r.x_range(), r.bottom(), egui::Stroke::new(1.0, theme::text()));
    }
    if resp.clicked() {
        // Liked Music is Library › Songs, where it was played from.
        let liked = matches!(&target, Target::Playlist(id) if id == super::lists::LIKED_MUSIC);
        app.actions.push(if liked { Action::Go(Page::Library(LibTab::Songs)) } else { Action::Open(target) });
    }
    ui.add_space(8.0);
}

/// Up next's scroll area for `n` songs. A new current song (`at`: its index and id),
/// or a new queue, brings it to the top of the list, as far as the list can scroll.
fn queue_area(ui: &Ui, salt: &str, at: (Option<usize>, Option<String>), n: usize) -> egui::ScrollArea {
    let area = egui::ScrollArea::vertical().id_salt(("queue", salt)).auto_shrink(false);
    let clamp_key = egui::Id::unique(("queue-clamp", salt));
    if let Some(clamped) = ui.data_mut(|d| d.remove_temp::<f32>(clamp_key)) {
        return area.vertical_scroll_offset(clamped);
    }
    let shown = egui::Id::unique(("queue-at", salt));
    if ui.data(|d| d.get_temp::<(Option<usize>, Option<String>)>(shown)).as_ref() == Some(&at) {
        return area;
    }
    let h = widgets::ROW_H + ui.spacing().item_spacing.y;
    let view = ui.available_height();
    let content_h = if n == 0 { 0.0 } else { (n as f32 * h - ui.spacing().item_spacing.y).max(0.0) };
    let max_offset = (content_h - view).max(0.0);
    let row = at.0.unwrap_or(0) as f32 * h;
    ui.data_mut(|d| d.insert_temp(shown, at));
    // Clamp strictly to content height so Up Next never overscrolls past the last song.
    area.vertical_scroll_offset(row.min(max_offset).max(0.0))
}

/// The whole queue, scrolled to the current song when it changes: the songs already
/// played are above it. Shared by the drawer and now playing.
/// `bar_inset`: the strip at the right that stays clear of the rows, where the panel's
/// scroll bar hugs the edge — so it never crosses the remove ✕ or the ⋯ menu, and a
/// scrub down it doesn't light the rows' ✕ buttons up as it passes.
pub fn queue_list(app: &mut App, ui: &mut Ui, salt: &str, bar_inset: f32) {
    let rows = super::pages::Rows::new(app, ui.input(|i| i.time));
    if app.queue.tracks.is_empty() {
        ui.label(egui::RichText::new("Nothing queued yet").color(theme::text_dim()));
        return;
    }
    let start = app.queue.index.unwrap_or(0);
    // Above the list, so they stay in sight however far up it's scrolled.
    playing_from(app, ui);
    ui.checkbox(&mut app.autoplay, egui::RichText::new("Autoplay similar songs").color(theme::text_dim())).on_hover_cursor(egui::CursorIcon::PointingHand);
    ui.add_space(6.0);
    let at = (app.queue.index, app.queue.current().map(|t| t.id.clone()));
    let area = queue_area(ui, salt, at, app.queue.tracks.len());
    let out = area.show(ui, |ui| {
        // The rows keep off the panel's edge by `bar_inset`, where the scroll bar hugs
        // the edge: it never crosses the remove ✕ or the ⋯ menu, and a scrub down it
        // doesn't light the rows' ✕ buttons up as it passes.
        let width = ui.max_rect().width() - bar_inset;
        ui.allocate_ui(vec2(width, 0.0), |ui| {
            let accent = app.accent_color();
            let (queue, liked, acts, has_current, drag) = (&app.queue.tracks, &app.liked, &mut app.actions, app.queue.index.is_some(), &mut app.row_drag);
            // Songs can be dragged into another order, those played too, as in YouTube
            // Music's queue, and songs dragged in from other lists land where they're let
            // go; in a room only the host drives, that's the relay's to say.
            let (list, movable) = (egui::Id::unique(("queue", salt)), !app.jam.locked());
            let top = ui.cursor().top();
            // The whole queue: the songs already played stay above the one playing.
            widgets::visible_rows(ui, queue.len(), |ui, i| {
                let t = &queue[i];
                let current = i == start && has_current;
                if movable && !current {
                    row_drag::grip(ui, drag, list, i, t);
                }
                let o = widgets::RowOpts { current, hide_duration_hover: !current, ..rows.opts(liked, t, None, false) };
                let resp = widgets::track_row(ui, t, &o, acts);
                if resp.clicked() {
                    // The playing row pauses/resumes instead of doing nothing.
                    acts.push(if current { Action::TogglePlay } else { Action::QueueJump(i) });
                }
                if !current && drag.is_none() && ui.rect_contains_pointer(Rect::from_min_max(resp.rect.min, pos2(resp.rect.right() + 42.0, resp.rect.bottom()))) {
                    // The remove ✗, in the length's place — the length makes way for it
                    // while the row is hovered (RowOpts::hide_duration_hover).
                    let x = Rect::from_center_size(resp.rect.right_center() - vec2(26.0, 0.0), Vec2::splat(28.0));
                    let xr = named(ui.interact(x, resp.id.with("rm"), Sense::click()), "Remove from queue").on_hover_cursor(egui::CursorIcon::PointingHand);
                    ui.painter().circle_filled(x.center(), 14.0, theme::panel(0.6));
                    icon_at(ui, x.center(), icon::X, 14.0, theme::text());
                    if xr.clicked() {
                        acts.push(Action::QueueRemove(i));
                    }
                }
            });
            let rows = row_drag::Rows { top, first: 0, lowest: 0, end: queue.len(), accent, spaced: None };
            if let Some(d) = row_drag::feedback(ui, drag, list, rows) {
                acts.push(Action::QueueMove { from: d.from, gap: d.gap, id: d.id });
            }
            if movable && let Some((gap, track)) = row_drag::receive(ui, drag, list, rows) {
                acts.push(Action::QueueInsert { gap, track });
            }
        });
    });
    // Clamp any stale scroll offset (e.g. after removing tracks or resizing taller)
    // using egui 0.37's public `unclamped_offset()` API via `queue_area`.
    let max_offset = (out.content_size.y - out.inner_rect.height()).max(0.0);
    if out.state.unclamped_offset().y > max_offset + 0.5 {
        ui.data_mut(|d| d.insert_temp(egui::Id::unique(("queue-clamp", salt)), max_offset));
        ui.ctx().request_repaint();
    }
}

// ------------------------------------------------------------------ toast

pub fn toast(app: &mut App, ctx: &egui::Context, now: f64) {
    let Some((msg, shown)) = &app.toast else { return };
    if *shown < 0.0 {
        return;
    }
    let (msg, shown) = (msg.clone(), *shown);
    let mut age = (now - shown) as f32;
    let hold = app.toast_hold();
    let undo = app.undo.is_some();
    // Pointed at, it stays (and comes back if it was fading), to be read or undone.
    let over = ctx.pointer_hover_pos().zip(ctx.memory(|m| m.area_rect(egui::Id::unique("toast")))).is_some_and(|(p, r)| r.contains(p));
    if over && age > 0.25 {
        age = 0.25;
        if let Some((_, s)) = &mut app.toast {
            *s = now - 0.25;
        }
    }
    let t = theme::ease_out(age / 0.25) * (1.0 - ((age - hold) / 0.4).clamp(0.0, 1.0));
    let screen = ctx.content_rect();
    let mut clicked = false;
    egui::Area::new(egui::Id::unique("toast"))
        .order(egui::Order::Tooltip)
        .pivot(Align2::CENTER_BOTTOM)
        // Above the player bar; in the mini player, over the strip's middle.
        .fixed_pos(Pos2::new(screen.center().x, if screen.height() < 200.0 { screen.center().y + 22.0 } else { screen.bottom() - 104.0 } + 14.0 * (1.0 - t)))
        .show(ctx, |ui| {
            ui.set_opacity(t);
            egui::Frame::new()
                .fill(theme::menu_fill())
                .corner_radius(12)
                .inner_margin(egui::Margin::symmetric(18, 12))
                .shadow(egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: theme::shade(0.45) })
                .show(ui, |ui| {
                    ui.set_max_width((screen.width() - 48.0).clamp(120.0, 520.0));
                    let color = theme::text();
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(msg.as_str()).font(theme::regular(14.0)).color(color));
                        if undo {
                            ui.add_space(10.0);
                            let text = ui.painter().layout_no_wrap("Undo".to_owned(), theme::semibold(14.0), color);
                            let (r, resp) = ui.allocate_exact_size(text.size(), Sense::click());
                            let resp = named(resp, "Undo").on_hover_text("Undo (Ctrl+Z)").on_hover_cursor(egui::CursorIcon::PointingHand);
                            if resp.hovered() {
                                ui.painter().hline(r.x_range(), r.bottom(), egui::Stroke::new(1.0, color));
                            }
                            ui.painter().galley(r.min, text, color);
                            clicked = resp.clicked();
                        }
                    });
                });
        });
    if clicked {
        app.actions.push(Action::Undo);
    }
    // Frames only while it fades in or out; in between it just waits.
    if (0.25..hold).contains(&age) {
        ctx.request_repaint_after(std::time::Duration::from_secs_f32(hold - age));
    } else if age < hold + 0.4 {
        ctx.request_repaint();
    } else {
        // Faded out: gone, whatever else would have kept it.
        app.toast = None;
        app.settle();
    }
}

/// How long Alt must be held alone before hook previews activate.
const ALT_WAIT: f64 = 0.25;

/// Whether Alt has been held on its own a moment, in the focused window. A key with it
/// makes it a shortcut (Alt+Left goes back): nothing shows until it's let go.
/// Ported from `grapedjuice/ytm-rs` (Aeri) PR `#1077` (commit `6a6d49b`).
pub(super) fn alt_alone(ctx: &egui::Context) -> bool {
    // Alt itself comes as a key too (`AltLeft`), held down: not another one. A key counts
    // even when it went down and up within one frame (a quick Alt+Left).
    let not_alt = |k: &egui::Key| !matches!(k, egui::Key::AltLeft | egui::Key::AltRight);
    let (down, other, now) = ctx.input(|i| {
        let m = i.modifiers;
        let key = i.keys_down.iter().any(not_alt) || i.events.iter().any(|e| matches!(e, egui::Event::Key { key, pressed: true, .. } if not_alt(key)));
        (i.focused && m.alt, m.ctrl || m.shift || m.command || m.mac_cmd || key, i.time)
    });
    let id = egui::Id::unique("alt-alone-since");
    // When it went down, or never (infinity) once it was used with something else.
    let since = ctx.data_mut(|d| {
        let since = d.get_temp_mut_or_default::<Option<f64>>(id);
        *since = match (down, other) {
            (false, _) => None,
            (true, true) => Some(f64::INFINITY),
            (true, false) => Some(since.unwrap_or(now)),
        };
        *since
    });
    let Some(since) = since else { return false };
    let left = ALT_WAIT - (now - since);
    if left > 0.0 && since.is_finite() {
        ctx.request_repaint_after(std::time::Duration::from_secs_f32(left as f32));
    }
    left <= 0.0
}

#[cfg(test)]
mod tests {
    use super::{DOCK_GUTTER, dock_centre};

    #[test]
    fn dock_holds_mid_glide_and_stays_clear_of_the_queue() {
        let ctx = egui::Context::default();
        let width = 668.0;
        let frame = |time, right, held| {
            let page = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(right, 600.0));
            let mut x = 0.0;
            ctx.run_ui(egui::RawInput { time: Some(time), ..Default::default() }, |_| {
                x = dock_centre(&ctx, page, width, held);
            })
            .drop_without_applying_deltas();
            x
        };

        assert_eq!(frame(0.0, 1120.0, false), 560.0);
        frame(0.01, 960.0, false);
        let moving = frame(0.04, 960.0, false);
        assert!(480.0 < moving && moving < 560.0);
        assert_eq!(frame(0.05, 960.0, true), moving);
        assert_eq!(frame(0.50, 960.0, true), moving);
        assert_eq!(frame(0.51, 960.0, false), moving);
        assert_eq!(frame(0.80, 960.0, false), 480.0);

        let shifted = frame(0.81, 780.0, true);
        assert_eq!(shifted + width / 2.0, 780.0 - DOCK_GUTTER);
        assert_eq!(frame(1.0, 780.0, false), shifted);
        assert_eq!(frame(1.30, 780.0, false), 390.0);
    }

    /// Up next with `n` songs, a frame for each current song in `playing`: the scroll offset
    /// each frame drew its rows at, in rows.
    fn queue_offsets(n: usize, playing: &[usize]) -> Vec<f32> {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(340.0, 600.0));
        let mut drawn = Vec::new();
        for (frame, &i) in playing.iter().enumerate() {
            let raw = egui::RawInput { screen_rect: Some(screen), time: Some(frame as f64 / 60.0), ..Default::default() };
            ctx.run_ui(raw, |ui| {
                let h = super::widgets::ROW_H + ui.spacing().item_spacing.y;
                let area = super::queue_area(ui, "test", (Some(i), Some(i.to_string())), n);
                let view = ui.cursor().top();
                area.show(ui, |ui| {
                    drawn.push((view - ui.cursor().top()) / h);
                    super::widgets::visible_rows(ui, n, |ui, _| {
                        ui.allocate_space(egui::vec2(100.0, super::widgets::ROW_H));
                    });
                });
            })
            .drop_without_applying_deltas();
        }
        drawn
    }

    /// At the queue's end there's nothing to scroll past: Up next is drawn where it stays,
    /// not past its last song and back.
    #[test]
    fn up_next_never_scrolls_past_its_last_song() {
        let at = queue_offsets(30, &[0, 0, 29, 29, 29, 29]);
        assert!(at[2] < 29.0 && at[2..].iter().all(|o| (o - at[2]).abs() < 0.01), "{at:?}");
        // Fewer songs than fit: it never moves.
        assert_eq!(queue_offsets(3, &[0, 1, 1, 2, 2]), [0.0; 5]);
    }
}
