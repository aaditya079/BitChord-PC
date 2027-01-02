//! Privacy-scrubbed live diagnostics formatter for Settings › About.

use super::super::App;

/// Snapshot of non-sensitive runtime fields included in copied diagnostics.
struct DiagnosticsSnapshot<'a> {
    version: &'a str,
    os: &'a str,
    arch: &'a str,
    renderer: &'a str,
    audio_device: &'a str,
    cross_control: &'a str,
    discord_artwork: &'a str,
    bezel: &'a str,
    hires_addons_active: usize,
    hide_cover_art: bool,
    local_tracks: usize,
    local_playlists: usize,
    failed_downloads: usize,
}

fn format_snapshot(s: &DiagnosticsSnapshot<'_>) -> String {
    format!(
        "BitChord PC v{}\n\
         OS: {} ({})\n\
         Renderer: {}\n\
         Audio output: {}\n\
         Bezel edge glow: {}\n\
         Cross Control: {}\n\
         Discord artwork: {}\n\
         Hi-Res addons active: {}\n\
         Hide cover art: {}\n\
         Local tracks: {}\n\
         Local playlists: {}\n\
         Failed downloads: {}",
        s.version,
        s.os,
        s.arch,
        s.renderer,
        s.audio_device,
        s.bezel,
        s.cross_control,
        s.discord_artwork,
        s.hires_addons_active,
        if s.hide_cover_art { "on" } else { "off" },
        s.local_tracks,
        s.local_playlists,
        s.failed_downloads,
    )
}

/// Build a privacy-scrubbed diagnostic summary for bug reports: never includes
/// account names, cookies, tokens, or home folder paths.
pub(super) fn format_diagnostics(app: &App) -> String {
    let ver = crate::update::current_version();
    let renderer = match crate::renderer::active() {
        crate::renderer::Renderer::OpenGl => "OpenGL".to_owned(),
        crate::renderer::Renderer::Wgpu => format!("wgpu ({})", crate::renderer::api_name()),
    };
    let audio_device = match &app.output_device {
        None => "System default",
        Some((_, name)) => name.as_str(),
    };
    let bezel = if app.edge_glow_on {
        format!("on ({})", super::super::glow_mode_label(app.edge_glow_mode))
    } else {
        "off".to_owned()
    };
    let cross_control = if app.connect_enabled {
        match &app.connect {
            Some(srv) => format!("on ({}, {} connected)", srv.url(), srv.client_count()),
            None => "on (starting)".to_owned(),
        }
    } else {
        "off".to_owned()
    };
    let discord_phase = match app.discord_artwork.status().phase {
        crate::discord_artwork::RenderPhase::Idle => "idle",
        crate::discord_artwork::RenderPhase::Rendering => "rendering",
        crate::discord_artwork::RenderPhase::Uploading => "uploading",
        crate::discord_artwork::RenderPhase::Ready => "ready",
        crate::discord_artwork::RenderPhase::Failed(_) => "failed",
    };
    let discord_artwork = if app.discord_enabled {
        format!(
            "enabled (large: {}, small: {}, phase: {discord_phase})",
            app.discord_prefs.images[0].mode.label(),
            app.discord_prefs.images[1].mode.label(),
        )
    } else {
        format!("disabled (phase: {discord_phase})")
    };
    let hires_addons_active = app
        .hires_sources
        .iter()
        .enumerate()
        .filter(|(i, s)| app.hires_enabled.get(*i).copied().unwrap_or(true) && !s.trim().is_empty())
        .count();

    format_snapshot(&DiagnosticsSnapshot {
        version: &ver,
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        renderer: &renderer,
        audio_device,
        cross_control: &cross_control,
        discord_artwork: &discord_artwork,
        bezel: &bezel,
        hires_addons_active,
        hide_cover_art: app.hide_cover_art,
        local_tracks: crate::local::tracks().len(),
        local_playlists: app.local_playlists.len(),
        failed_downloads: crate::downloads::failed().len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_snapshot_excludes_sensitive_fields_and_includes_live_metrics() {
        let out = format_snapshot(&DiagnosticsSnapshot {
            version: "3.0.0",
            os: "windows",
            arch: "x86_64",
            renderer: "wgpu (DirectX 12)",
            audio_device: "System default",
            cross_control: "on (http://192.168.1.5:7474, 1 connected)",
            discord_artwork: "enabled (large: Album art, small: Off, phase: ready)",
            bezel: "on (Reactive)",
            hires_addons_active: 2,
            hide_cover_art: false,
            local_tracks: 42,
            local_playlists: 3,
            failed_downloads: 1,
        });

        for expected in [
            "BitChord PC v3.0.0",
            "OS: windows (x86_64)",
            "Renderer: wgpu (DirectX 12)",
            "Audio output: System default",
            "Bezel edge glow: on (Reactive)",
            "Cross Control: on (http://192.168.1.5:7474, 1 connected)",
            "Discord artwork: enabled (large: Album art, small: Off, phase: ready)",
            "Hi-Res addons active: 2",
            "Hide cover art: off",
            "Local tracks: 42",
            "Local playlists: 3",
            "Failed downloads: 1",
        ] {
            assert!(out.contains(expected), "missing line {expected:?} in:\n{out}");
        }

        let lower = out.to_lowercase();
        for forbidden in ["cookie", "token", "account", "c:\\users\\", "/home/", "/users/", "secret", "password"] {
            assert!(!lower.contains(forbidden), "unexpected sensitive marker {forbidden:?} in:\n{out}");
        }
    }
}
