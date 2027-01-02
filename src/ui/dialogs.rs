//! Dialogs: new and edited playlists, collaborators, confirmations, and their parts.

use egui::{Color32, Ui};

use crate::backend::Req;
use crate::model::{Target, Track};
use crate::theme;

use super::{Action, App, Dialog, notes, pages, widgets};

impl App {
    pub(super) fn draw_dialog(&mut self, ctx: &egui::Context) {
        if let Some(Dialog::ConfirmClearCache) = &self.dialog {
            let mut body = "Saved covers, translated lyrics and the lyrics check's browser data are deleted. They come back as you play and browse. Your library and your downloads stay as they are.".to_owned();
            if let Some(n) = self.storage.known().map(|u| u.cache).filter(|n| *n > 0) {
                body.push_str(&format!(" This frees up {}.", crate::cache::format_size(n)));
            }
            match confirm(ctx, "Clear the cache?", &body, "Clear cache", "Clear cache") {
                Some(true) => {
                    self.clear_cache(ctx);
                    self.dialog = None;
                }
                Some(false) => self.dialog = None,
                None => {}
            }
            return;
        }
        if let Some(Dialog::ConfirmRemoveDownloads) = &self.dialog {
            let mut body = "Every downloaded song is deleted. They stay in your library and stream again when you play them, so they'll need a connection.".to_owned();
            if let Some(n) = self.storage.known().map(|u| u.downloads).filter(|n| *n > 0) {
                body.push_str(&format!(" This frees up {}.", crate::cache::format_size(n)));
            }
            match confirm(ctx, "Remove all downloads?", &body, "Remove all", "Remove all downloads") {
                Some(true) => {
                    self.remove_downloads(ctx);
                    self.dialog = None;
                }
                Some(false) => self.dialog = None,
                None => {}
            }
            return;
        }
        if let Some(Dialog::ConfirmDelete { id, title }) = &self.dialog {
            let (id, title) = (id.clone(), title.clone());
            let body = format!("\u{201c}{title}\u{201d} will be removed from your YouTube Music library. This can't be undone.");
            match confirm(ctx, "Delete playlist?", &body, "Delete", "Delete playlist") {
                Some(true) => {
                    self.dialog = None;
                    self.delete_soon(id);
                }
                Some(false) => self.dialog = None,
                None => {}
            }
            return;
        }
        let Some(mut dialog) = self.dialog.take() else { return };
        let accent = self.accent_color();
        let mut done = false;
        let heading = match &dialog {
            Dialog::PickPlaylist(_) => "Add to playlist",
            Dialog::NewPlaylist { .. } => "New playlist",
            Dialog::EditPlaylist { .. } => "Edit playlist",
            Dialog::ConfirmDelete { .. } => "Delete playlist",
            Dialog::ConfirmClearCache => "Clear cache",
            Dialog::ConfirmRemoveDownloads => "Remove all downloads",
            Dialog::ConfirmDownload { .. } => "Download",
            Dialog::Collaborate { .. } => "Collaborate",
            Dialog::SongCredits(_) => "Song credits",
            Dialog::Connect => "Cross Control",
            Dialog::AddSongs { .. } => "Add songs",
        };
        // The same modal card as "Delete playlist?" and the update dialog.
        let modal = egui::Modal::new(egui::Id::unique("playlist-dialog")).frame(notes::surface()).backdrop_color(theme::shade(0.55)).show(ctx, |ui| {
            ui.set_width(440.0_f32.min(ctx.content_rect().width() - 48.0));
            egui::Frame::new().inner_margin(egui::Margin { left: 26, right: 26, top: 24, bottom: 22 }).show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
                ui.label(egui::RichText::new(heading).font(theme::bold(22.0)).color(theme::text()));
                ui.add_space(18.0);
                match &mut dialog {
                    Dialog::PickPlaylist(tracks) => {
                        if dialog_row(ui, None, Some(theme::icon::LIST_PLUS), "New playlist") {
                            self.actions.push(Action::NewPlaylist(tracks.clone()));
                            done = true;
                        }
                        ui.add_space(6.0);
                        // Local playlists work without signing in (supports streaming, downloaded, and local tracks).
                        let quick_name_id = egui::Id::unique("pick-local-pl-name");
                        let mut quick_name = ui.data(|d| d.get_temp::<String>(quick_name_id)).unwrap_or_default();
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(8.0, 0.0);
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut quick_name)
                                        .hint_text("New local playlist (no sign-in)…")
                                        .desired_width(240.0),
                                )
                                .changed()
                            {
                                ui.data_mut(|d| d.insert_temp(quick_name_id, quick_name.clone()));
                            }
                            if !quick_name.trim().is_empty() && super::widgets::pill(ui, "Create", None, true).clicked() {
                                let name = quick_name.trim().to_owned();
                                let mut pl = super::LocalPlaylist { name: name.clone(), ..Default::default() };
                                let added = pl.add_tracks(tracks);
                                self.local_playlists.push(pl);
                                ui.data_mut(|d| d.remove::<String>(quick_name_id));
                                self.toast(format!("Saved {added} song(s) to local playlist \u{201c}{name}\u{201d}"));
                                done = true;
                            }
                        });
                        if !self.local_playlists.is_empty() {
                            ui.add_space(8.0);
                            ui.label(egui::RichText::new("Local playlists (offline, no sign-in)").font(theme::semibold(12.0)).color(theme::text_faint()));
                            ui.add_space(4.0);
                            let mut add_local: Option<usize> = None;
                            for (pi, pl) in self.local_playlists.iter().enumerate() {
                                if dialog_row(ui, None, Some(theme::icon::LIST_PLUS), &pl.name) {
                                    add_local = Some(pi);
                                }
                            }
                            if let Some(pi) = add_local {
                                let added = self.local_playlists[pi].add_tracks(tracks);
                                let name = self.local_playlists[pi].name.clone();
                                self.toast(if added > 0 {
                                    format!("Added {added} song(s) to \u{201c}{name}\u{201d}")
                                } else {
                                    format!("Already in \u{201c}{name}\u{201d}")
                                });
                                done = true;
                            }
                        }
                        ui.add_space(6.0);
                        pages::divider(ui);
                        ui.add_space(6.0);
                        let cards = self.library.as_ref().map(|l| l.playlists.clone()).unwrap_or_default();
                        let order = super::collections::pinned_first(&self.pinned, &cards, 0..cards.len());
                        egui::ScrollArea::vertical().max_height(340.0).auto_shrink([false, true]).show(ui, |ui| {
                            for card in order.into_iter().map(|i| &cards[i]) {
                                if let Target::Playlist(id) = &card.target {
                                    if !id.starts_with("PL") { continue; }
                                    if dialog_row(ui, Some(&card.thumbs), None, &card.title) {
                                        let video_ids = tracks.iter().map(|t| t.id.clone()).collect();
                                        self.last_add_playlist = Some(id.clone());
                                        self.backend.request(Req::AddToPlaylist { playlist_id: id.clone(), video_ids });
                                        done = true;
                                    }
                                }
                            }
                        });
                    }
                    Dialog::NewPlaylist { title, tracks } => {
                        let name = text_field(ui, "Name", title, false, "My playlist");
                        if ui.memory(|m| m.focused().is_none()) { name.request_focus(); }
                        ui.add_space(8.0);
                        ui.label(egui::RichText::new("Private · only you can see it").font(theme::regular(12.5)).color(theme::text_faint()));
                        ui.add_space(24.0);
                        let enter = name.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let (ok, cancel) = dialog_buttons(ui, "Create", !title.trim().is_empty(), accent);
                        if (ok || enter) && !title.trim().is_empty() {
                            self.backend.request(Req::CreatePlaylist { title: title.trim().to_owned(), video_ids: tracks.iter().map(|t| t.id.clone()).collect() });
                            done = true;
                        }
                        done |= cancel;
                    }
                    Dialog::EditPlaylist { id, title, description, privacy } => {
                        text_field(ui, "Name", title, false, "Playlist name");
                        ui.add_space(16.0);
                        text_field(ui, "Description", description, true, "Add an optional description");
                        ui.add_space(16.0);
                        field_label(ui, "Visibility");
                        privacy_picker(ui, privacy);
                        ui.add_space(26.0);
                        let (ok, cancel) = dialog_buttons(ui, "Save", !title.trim().is_empty(), accent);
                        if ok {
                            self.backend.request(Req::EditPlaylist { id: id.clone(), title: title.trim().to_owned(), description: description.clone(), privacy: privacy.clone() });
                            done = true;
                        }
                        done |= cancel;
                    }
                    Dialog::ConfirmDownload { target, title, tracks, count } => {
                        let what = if target.is_some() { format!("\u{201c}{title}\u{201d} has {count} songs") } else { format!("{count} songs are") };
                        let body = format!("{what} not downloaded yet. They download in the background, and the song that's playing goes first.");
                        ui.add(egui::Label::new(egui::RichText::new(body).font(theme::regular(14.0)).color(theme::text_dim())).wrap());
                        ui.add_space(22.0);
                        let (ok, cancel) = dialog_buttons(ui, &format!("Download {count} songs"), true, accent);
                        if ok {
                            let (target, title, tracks) = (target.clone(), title.clone(), Some(std::mem::take(tracks)));
                            self.backend.request(Req::DownloadMany { target, title, tracks, confirmed: true });
                        }
                        done = ok || cancel;
                    }
                    Dialog::Collaborate { info, busy, confirm_off, .. } => done = self.collaborate_dialog(ui, info, busy, confirm_off, accent),
                    Dialog::SongCredits(t) => done = self.song_credits_dialog(ui, t, accent),
                    Dialog::Connect => done = self.connect_dialog(ui, accent),
                    Dialog::AddSongs { playlist_id, query, results, searching, added } => {
                        let resp = text_field(ui, "", query, false, "Search songs to add…");
                        let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if *searching {
                                ui.spinner();
                            } else if (widgets::pill(ui, "Search", None, false).clicked() || enter) && !query.trim().is_empty() {
                                *searching = true;
                                self.backend.request(Req::DialogSearchSongs(query.trim().to_owned()));
                            }
                        });
                        ui.add_space(12.0);
                        egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                            if results.is_empty() && !*searching {
                                ui.label(egui::RichText::new("Search for a song above and click Add.").font(theme::regular(13.0)).color(theme::text_dim()));
                            }
                            for t in results.iter() {
                                let is_added = added.contains(&t.id);
                                let artists = t.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.set_max_width((ui.available_width() - 90.0).max(120.0));
                                        ui.label(egui::RichText::new(&t.title).font(theme::semibold(13.5)).color(theme::text()));
                                        if !artists.is_empty() {
                                            ui.label(egui::RichText::new(artists).font(theme::regular(12.0)).color(theme::text_dim()));
                                        }
                                    });
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        let label = if is_added { "Added" } else { "Add" };
                                        if widgets::pill(ui, label, (!is_added).then_some(theme::icon::LIST_PLUS), is_added).clicked() && !is_added {
                                            added.insert(t.id.clone());
                                            self.backend.request(Req::AddToPlaylist {
                                                playlist_id: playlist_id.clone(),
                                                video_ids: vec![t.id.clone()],
                                            });
                                        }
                                    });
                                });
                                ui.add_space(6.0);
                            }
                        });
                        ui.add_space(14.0);
                        let (ok, cancel) = dialog_buttons(ui, "Done", true, accent);
                        if ok || cancel {
                            done = true;
                        }
                    }
                    Dialog::ConfirmDelete { .. } | Dialog::ConfirmClearCache | Dialog::ConfirmRemoveDownloads => unreachable!("drawn by confirm"),
                }
            });
        });
        let dismissed = modal.should_close() || ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if !done && !dismissed { self.dialog = Some(dialog); }
    }

    /// The Collaborate dialog's body: the two switches, the invite link and who has
    /// joined. True once it's closed.
    fn collaborate_dialog(&mut self, ui: &mut Ui, info: &mut Option<crate::ytm::Collaboration>, busy: &mut bool, confirm_off: &mut bool, accent: Color32) -> bool {
        use crate::ytm::CollabChange;
        let Some(c) = info.clone() else {
            ui.label(egui::RichText::new("Loading…").font(theme::regular(14.0)).color(theme::text_dim()));
            ui.add_space(24.0);
            return done_button(ui);
        };
        let mut change = None;
        if *confirm_off {
            ui.label(egui::RichText::new("Turn off collaboration?").font(theme::semibold(15.0)).color(theme::text()));
            ui.add_space(6.0);
            ui.label(egui::RichText::new("Collaborators will be removed from the playlist. Songs they added stay.").font(theme::regular(13.0)).color(theme::text_dim()));
            ui.add_space(24.0);
            let (ok, cancel) = dialog_buttons(ui, "Turn off", !*busy, accent);
            if ok {
                change = Some(CollabChange::Collaborate(false));
            }
            if ok || cancel {
                *confirm_off = false;
            }
        } else {
            ui.add_enabled_ui(!*busy, |ui| {
                let desc = if c.private && !c.on { "Collaborators can add songs. Makes this private playlist unlisted." } else { "Collaborators can add songs." };
                pages::setting_row(ui, "Collaborate", Some(desc), |ui| {
                    let mut on = c.on;
                    if pages::toggle(ui, &mut on, "Collaborate").changed() {
                        if on { change = Some(CollabChange::Collaborate(true)) } else { *confirm_off = true }
                    }
                });
                if c.on {
                    pages::setting_row(ui, "Allow new collaborators", Some("Turn off to stop new people joining with the link."), |ui| {
                        let mut on = c.allow_new;
                        if pages::toggle(ui, &mut on, "Allow new collaborators").changed() {
                            change = Some(CollabChange::AllowNew(on));
                        }
                    });
                }
            });
            if c.on {
                ui.add_space(10.0);
                if let Some(link) = c.invite_link.as_deref().filter(|_| c.allow_new) {
                    if widgets::pill(ui, "Copy invite link", Some(theme::icon::LINK), true).clicked() {
                        ui.ctx().copy_text(link.to_owned());
                        self.toast("Invite link copied. Whoever opens it can add songs.");
                    }
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new("Send the link to the people you want to add. They join from YouTube Music.").font(theme::regular(12.5)).color(theme::text_faint()));
                } else {
                    ui.label(egui::RichText::new("New collaborators can't join. Turn on Allow new collaborators for an invite link.").font(theme::regular(12.5)).color(theme::text_faint()));
                }
                ui.add_space(16.0);
                field_label(ui, "Collaborators");
                if c.collaborators.is_empty() {
                    ui.label(egui::RichText::new("No one has joined yet.").font(theme::regular(13.5)).color(theme::text_dim()));
                }
                for name in &c.collaborators {
                    ui.label(egui::RichText::new(name).font(theme::regular(14.0)).color(theme::text()));
                    ui.add_space(4.0);
                }
            }
            ui.add_space(24.0);
            // Each switch applies right away, so there's nothing to cancel.
            if done_button(ui) {
                return true;
            }
        }
        if let Some(change) = change {
            *busy = true;
            self.backend.request(Req::SetCollaboration { info: c, change });
        }
        false
    }

    fn song_credits_dialog(&mut self, ui: &mut Ui, t: &Track, accent: Color32) -> bool {
        let is_current = self.current_id() == Some(&t.id);
        let quality_str = if is_current {
            self.audio_info.as_ref().map(|(_, info)| info.badge().to_owned())
        } else if let Some(path) = crate::downloads::path(&t.id) {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("m4a");
            Some(crate::local::probe_info(&path, ext, "Downloaded", 0, t.duration.unwrap_or(0) as u64 * 1000).badge().to_owned())
        } else if let Some(path) = crate::local::path(&t.id) {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("mp3");
            Some(crate::local::probe_info(&path, ext, "Local file", 0, t.duration.unwrap_or(0) as u64 * 1000).badge().to_owned())
        } else {
            None
        };

        egui::ScrollArea::vertical().max_height(380.0).auto_shrink([false, true]).show(ui, |ui| {
            field_label(ui, "Title");
            ui.label(egui::RichText::new(&t.title).font(theme::bold(15.0)).color(theme::text()));
            ui.add_space(12.0);

            field_label(ui, "Artists");
            let artists = if t.artists.is_empty() {
                "Unknown Artist".to_owned()
            } else {
                t.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ")
            };
            ui.label(egui::RichText::new(artists).font(theme::regular(14.0)).color(theme::text_dim()));
            ui.add_space(12.0);

            if let Some(album) = &t.album {
                field_label(ui, "Album");
                ui.label(egui::RichText::new(&album.name).font(theme::regular(14.0)).color(theme::text_dim()));
                ui.add_space(12.0);
            }

            if let Some(nr) = t.track_nr {
                field_label(ui, "Track Number");
                ui.label(egui::RichText::new(format!("#{nr}")).font(theme::regular(14.0)).color(theme::text_dim()));
                ui.add_space(12.0);
            }

            if let Some(dur) = t.duration {
                field_label(ui, "Duration");
                ui.label(egui::RichText::new(super::fmt_time(dur)).font(theme::regular(14.0)).color(theme::text_dim()));
                ui.add_space(12.0);
            }

            if let Some(q) = quality_str {
                field_label(ui, "Audio Quality");
                ui.label(egui::RichText::new(q).font(theme::bold(13.5)).color(accent));
                ui.add_space(12.0);
            }

            if !crate::local::is_local(&t.id) {
                field_label(ui, "YouTube ID");
                ui.label(egui::RichText::new(&t.id).font(theme::regular(12.0)).color(theme::text_faint()));
                ui.add_space(12.0);
            }
        });
        ui.add_space(20.0);
        done_button(ui)
    }

    fn connect_dialog(&mut self, ui: &mut Ui, accent: Color32) -> bool {
        let mut done = false;
        egui::ScrollArea::vertical().max_height(460.0).auto_shrink([false, true]).show(ui, |ui| {
            ui.label(egui::RichText::new("BitChord Mobile App").font(theme::bold(15.0)).color(theme::text()));
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new("Link directly with BitChord on Android on the same Wi-Fi or hotspot to hand off playback and control either device.")
                    .font(theme::regular(13.0))
                    .color(theme::text_dim()),
            );
            ui.add_space(10.0);

            if let Some(mc) = self.mobile_connect.clone() {
                let snap = mc.snapshot();
                if let Some(p) = &snap.pairing {
                    match &p.status {
                        crate::mobile_connect::PairingStatus::Connecting => {
                            ui.label(egui::RichText::new(format!("Connecting to {}...", p.device_name)).font(theme::semibold(13.0)).color(theme::text_dim()));
                        }
                        crate::mobile_connect::PairingStatus::WaitingCode(code) => {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(format!("Pairing code for {}:", p.device_name)).font(theme::bold(13.0)).color(theme::text()));
                                ui.add_space(6.0);
                                ui.label(egui::RichText::new(code).font(theme::bold(18.0)).color(accent));
                            });
                        }
                        crate::mobile_connect::PairingStatus::Paired => {
                            ui.label(egui::RichText::new(format!("Paired with {}", p.device_name)).font(theme::semibold(13.0)).color(accent));
                        }
                        crate::mobile_connect::PairingStatus::Failed(err) => {
                            ui.label(egui::RichText::new(format!("Pairing failed ({}): {err}", p.device_name)).font(theme::regular(12.5)).color(theme::RED));
                        }
                    }
                    ui.add_space(8.0);
                }

                if let Some(rid) = &snap.remote_id {
                    let phone = snap.devices.iter().find(|d| &d.id == rid);
                    let pname = phone.map_or("Phone", |d| d.name.as_str());
                    let pstate = phone.and_then(|d| d.state.as_ref());
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(format!("Playing on {pname}")).font(theme::bold(13.5)).color(accent));
                        if let Some(st) = pstate && let Some(tr) = &st.track {
                            ui.label(egui::RichText::new(format!("— {}", tr.title)).font(theme::regular(13.0)).color(theme::text_dim()));
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let is_playing = pstate.is_some_and(|s| s.playing);
                        if ui.button(egui::RichText::new("Prev").font(theme::regular(12.5))).clicked() {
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
                        if ui.button(egui::RichText::new(if is_playing { "Pause" } else { "Play" }).font(theme::bold(12.5))).clicked() {
                            mc.send_control(crate::mobile_connect::ControlPayload {
                                action: if is_playing { "pause" } else { "play" }.into(),
                                position_ms: None,
                                id: None,
                                index: None,
                                volume: None,
                                repeat: None,
                                shuffle: None,
                                autoplay: None,
                            });
                        }
                        if ui.button(egui::RichText::new("Next").font(theme::regular(12.5))).clicked() {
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
                        if ui.button(egui::RichText::new("Take Back to PC").font(theme::bold(12.5)).color(accent)).clicked() {
                            mc.take_back();
                            self.toast("Taking playback back to PC");
                        }
                    });
                    ui.add_space(10.0);
                }

                if snap.devices.is_empty() {
                    ui.label(egui::RichText::new("Searching for BitChord Mobile on LAN...").font(theme::regular(12.5)).color(theme::text_faint()));
                } else {
                    for d in &snap.devices {
                        let badge = if d.connected { "Connected" } else if d.paired { "Paired" } else { "Found" };
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(&d.name).font(theme::semibold(13.0)).color(theme::text()));
                                ui.label(egui::RichText::new(format!("({}:{})", d.host, d.port)).font(theme::regular(11.5)).color(theme::text_faint()));
                                ui.label(egui::RichText::new(badge).font(theme::semibold(11.5)).color(if d.connected { accent } else { theme::text_dim() }));
                            });
                            ui.add_space(2.0);
                            ui.horizontal(|ui| {
                                if d.connected {
                                    if snap.remote_id.as_deref() != Some(d.id.as_str())
                                        && !self.queue.tracks.is_empty()
                                        && ui.button(egui::RichText::new("Send to Phone").font(theme::bold(12.0)).color(accent)).clicked()
                                    {
                                        let was_playing = self.playing();
                                        let load = crate::mobile_connect::LoadPayload {
                                            tracks: self.queue.tracks.iter().map(Self::track_to_connect).collect(),
                                            index: self.queue.index.unwrap_or(0),
                                            position_ms: self.audio.status.position().as_millis() as u64,
                                            playing: was_playing,
                                            repeat: Some(self.mobile_repeat()),
                                            shuffle: Some(self.queue.shuffled()),
                                        };
                                        mc.transfer_to_phone(d.id.clone(), load);
                                        if was_playing {
                                            self.toggle();
                                        }
                                        self.toast(format!("Sent playback to {}", d.name));
                                    }
                                    if ui.button(egui::RichText::new("Disconnect").font(theme::regular(12.0))).clicked() {
                                        mc.disconnect();
                                    }
                                } else if ui.button(egui::RichText::new(if d.paired { "Reconnect" } else { "Pair" }).font(theme::bold(12.0))).clicked() {
                                    mc.pair_device(d.id.clone());
                                }
                                if d.paired && ui.button(egui::RichText::new("Forget").font(theme::regular(12.0))).clicked() {
                                    mc.forget(d.id.clone());
                                }
                            });
                        });
                        ui.add_space(6.0);
                    }
                }

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.set_max_width(ui.available_width());
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.mobile_manual_addr)
                            .hint_text("Manual phone IP:port (e.g. 192.168.43.1:47231)")
                            .desired_width(ui.available_width() - 92.0),
                    );
                    let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (ui.button(egui::RichText::new("Connect").font(theme::bold(12.5))).clicked() || enter)
                        && !self.mobile_manual_addr.trim().is_empty()
                    {
                        let addr = self.mobile_manual_addr.trim().to_owned();
                        mc.pair_manual(addr);
                    }
                });
            }

            ui.add_space(16.0);
            ui.separator();
            ui.add_space(12.0);
            ui.label(egui::RichText::new("Browser Remote (Cross Control)").font(theme::bold(15.0)).color(theme::text()));
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new("Scan the QR code with your phone camera or visit the link on your local Wi-Fi network to control BitChord.")
                    .font(theme::regular(13.0))
                    .color(theme::text_dim()),
            );
            ui.add_space(12.0);

            if let Some(srv) = &self.connect {
                let url = srv.url().to_owned();
                let pin = srv.pin().to_owned();
                let clients = srv.client_count();

                let qr_id = egui::Id::unique("connect-qr-code");
                let cached = ui.data_mut(|d| d.get_temp::<(String, egui::TextureHandle)>(qr_id));
                let tex = if let Some((_, tex)) = cached.filter(|(u, _)| *u == url) {
                    Some(tex)
                } else if let Some(qr_img) = srv.qr_image() {
                    let tex = ui.ctx().load_texture("connect-qr-code", qr_img, egui::TextureOptions::NEAREST);
                    ui.data_mut(|d| d.insert_temp(qr_id, (url.clone(), tex.clone())));
                    Some(tex)
                } else {
                    None
                };
                if let Some(tex) = tex {
                    ui.vertical_centered(|ui| {
                        let size = egui::vec2(160.0, 160.0);
                        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                        ui.painter().rect_filled(rect.expand(6.0), 8.0, Color32::WHITE);
                        ui.painter().image(tex.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                    });
                    ui.add_space(12.0);
                }

                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Address:").font(theme::bold(13.0)).color(theme::text()));
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(&url).font(theme::bold(13.0)).color(accent));
                    ui.add_space(8.0);
                    if ui.button(egui::RichText::new("Copy").font(theme::regular(12.0))).clicked() {
                        ui.ctx().copy_text(url.clone());
                        self.toast("Copied URL to clipboard");
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Pairing PIN:").font(theme::bold(13.0)).color(theme::text()));
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new(&pin).font(theme::bold(15.0)).color(accent));
                });
                ui.add_space(8.0);

                let status_text = if clients > 0 {
                    format!("Connected: {clients} device(s)")
                } else {
                    "Waiting for devices to connect...".to_owned()
                };
                ui.label(egui::RichText::new(status_text).font(theme::regular(12.5)).color(if clients > 0 { accent } else { theme::text_faint() }));
            } else {
                ui.label(
                    egui::RichText::new("Cross Control server is currently disabled.")
                        .font(theme::regular(13.5))
                        .color(theme::text_dim()),
                );
                ui.add_space(10.0);
                if ui.button(egui::RichText::new("Start Cross Control").font(theme::bold(13.0))).clicked() {
                    self.connect_enabled = true;
                    self.connect = crate::connect::ConnectServer::start(crate::connect::DEFAULT_PORT);
                    self.toast("Cross Control started");
                }
            }
        });

        ui.add_space(18.0);
        let (ok, cancel) = dialog_buttons(ui, "Close", true, accent);
        if ok || cancel {
            done = true;
        }
        done
    }
}

fn field_label(ui: &mut Ui, label: &str) {
    ui.label(egui::RichText::new(label).font(theme::semibold(13.0)).color(theme::text_dim()));
    ui.add_space(8.0);
}

/// A labelled text box on a glass fill, like the jam and transfer pages' inputs.
pub(super) fn text_field(ui: &mut Ui, label: &str, text: &mut String, multiline: bool, hint: &str) -> egui::Response {
    use egui::{Sense, vec2};
    if !label.is_empty() {
        field_label(ui, label);
    }
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), if multiline { 96.0 } else { 42.0 }), Sense::hover());
    // Painted first, so the text box draws over it.
    let bg = ui.painter().add(egui::Shape::Noop);
    let inner = rect.shrink2(vec2(14.0, if multiline { 10.0 } else { 4.0 }));
    let edit = if multiline { egui::TextEdit::multiline(text).desired_rows(4) } else { egui::TextEdit::singleline(text).align(egui::Align2::LEFT_CENTER) };
    let resp = ui.put(
        inner,
        edit.hint_text(egui::RichText::new(hint).color(theme::text_faint())).font(theme::regular(14.0)).frame(egui::Frame::NONE).desired_width(inner.width()),
    );
    let focus = theme::anim_bool(ui.ctx(), resp.id.with("focus"), resp.has_focus(), 0.15);
    ui.painter().set(bg, egui::Shape::Vec(vec![
        egui::Shape::rect_filled(rect, 10.0, theme::glass(0.08 + 0.03 * focus)),
        egui::Shape::rect_stroke(rect, 10.0, egui::Stroke::new(1.0, theme::glass(0.06 + 0.18 * focus)), egui::StrokeKind::Inside),
    ]));
    resp
}

/// Private / Unlisted / Public as one segmented control; nothing picked keeps the current setting.
fn privacy_picker(ui: &mut Ui, privacy: &mut Option<String>) {
    use egui::{Sense, vec2};
    let (track, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
    ui.painter().rect_filled(track, 10.0, theme::glass(0.08));
    let options = [("PRIVATE", "Private"), ("UNLISTED", "Unlisted"), ("PUBLIC", "Public")];
    let w = (track.width() - 6.0) / options.len() as f32;
    for (i, (value, label)) in options.into_iter().enumerate() {
        let r = egui::Rect::from_min_size(track.min + vec2(3.0 + w * i as f32, 3.0), vec2(w, track.height() - 6.0));
        let resp = widgets::named(ui.interact(r, ui.scope_id().with(("privacy", value)), Sense::click()), label).on_hover_cursor(egui::CursorIcon::PointingHand);
        let on = privacy.as_deref() == Some(value);
        let s = theme::anim_bool(ui.ctx(), resp.id.with("s"), on, 0.15);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
        let fill = theme::lerp_color(theme::glass(0.06 * h), theme::text(), s);
        if fill.a() > 0 { ui.painter().rect_filled(r, 8.0, fill); }
        let color = theme::lerp_color(theme::with_alpha(theme::text(), 0.7 + 0.3 * h), theme::on_text(), s);
        ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, label, theme::semibold(13.0), color);
        if resp.clicked() {
            *privacy = if on { None } else { Some(value.to_owned()) };
        }
    }
    if privacy.is_none() {
        ui.add_space(8.0);
        ui.label(egui::RichText::new("Unchanged. Pick one to change who can see it.").font(theme::regular(12.5)).color(theme::text_faint()));
    }
}

/// Cancel and a primary button, right-aligned: (primary clicked, cancel clicked).
fn dialog_buttons(ui: &mut Ui, primary: &str, enabled: bool, accent: Color32) -> (bool, bool) {
    use egui::{Sense, vec2};
    let (mut ok, mut cancel) = (false, false);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let fg = if accent.r() as u32 + accent.g() as u32 + accent.b() as u32 > 480 { Color32::from_gray(15) } else { Color32::WHITE };
        let g = ui.painter().layout_no_wrap(primary.to_owned(), theme::semibold(14.0), fg);
        let (rect, resp) = ui.allocate_exact_size(vec2(g.size().x + 40.0, 38.0), if enabled { Sense::click() } else { Sense::hover() });
        let resp = widgets::named(resp, primary);
        let resp = if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() && enabled, 0.15);
        let fill = theme::lerp_color(accent, Color32::WHITE, 0.12 * h);
        ui.painter().rect_filled(rect, 19.0, theme::with_alpha(fill, if enabled { 1.0 } else { 0.35 }));
        ui.painter().galley_with_override_text_color(rect.center() - g.size() / 2.0, g, theme::with_alpha(fg, if enabled { 1.0 } else { 0.6 }));
        ok = resp.clicked();
        cancel = widgets::pill(ui, "Cancel", None, false).clicked();
    });
    (ok, cancel)
}

/// A lone right-aligned Done for a dialog whose changes apply as they're made.
fn done_button(ui: &mut Ui) -> bool {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| widgets::pill(ui, "Done", None, true).clicked()).inner
}

/// A playlist (or "New playlist") row in the Add to playlist dialog.
fn dialog_row(ui: &mut Ui, thumbs: Option<&[crate::model::Thumb]>, glyph: Option<char>, label: &str) -> bool {
    use egui::{Sense, pos2, vec2};
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::click());
    let resp = widgets::named(resp, label).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
    if h > 0.0 { ui.painter().rect_filled(rect, 10.0, theme::glass(0.08 * h)); }
    let art = egui::Rect::from_center_size(pos2(rect.left() + 28.0, rect.center().y), vec2(40.0, 40.0));
    match (thumbs, glyph) {
        (Some(t), _) => widgets::paint_cover(ui, art, t, 6.0, 1.0),
        (None, Some(g)) => {
            ui.painter().rect_filled(art, 6.0, theme::glass(0.1));
            widgets::icon_at(ui, art.center(), g, 18.0, theme::text());
        }
        _ => {}
    }
    let x = art.right() + 14.0;
    widgets::text_at(ui, pos2(x, rect.center().y - 9.0), label, theme::semibold(14.0), theme::text(), rect.right() - x - 10.0);
    resp.clicked()
}

/// A question like "Delete playlist?" as a modal card, its answer in red: Some(true)
/// yes, Some(false) cancel, None still open. `name` is the button's, for screen readers.
fn confirm(ctx: &egui::Context, heading: &str, body: &str, label: &str, name: &str) -> Option<bool> {
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::unique("confirm-delete")).frame(notes::surface()).backdrop_color(theme::shade(0.55)).show(ctx, |ui| {
        ui.set_width(400.0_f32.min(ctx.content_rect().width() - 48.0));
        egui::Frame::new().inner_margin(egui::Margin { left: 26, right: 26, top: 24, bottom: 22 }).show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
            ui.label(egui::RichText::new(heading).font(theme::bold(22.0)).color(theme::text()));
            ui.add_space(10.0);
            ui.add(egui::Label::new(egui::RichText::new(body).font(theme::regular(14.0)).color(theme::text_dim())).wrap());
            ui.add_space(22.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                // Destructive action in red, white text.
                let g = ui.painter().layout_no_wrap(label.to_owned(), theme::semibold(14.0), Color32::WHITE);
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(g.size().x + 40.0, 38.0), egui::Sense::click());
                let resp = widgets::named(resp, name).on_hover_cursor(egui::CursorIcon::PointingHand);
                let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
                ui.painter().rect_filled(rect, 19.0, theme::lerp_color(Color32::from_rgb(214, 40, 57), Color32::from_rgb(236, 56, 72), h));
                ui.painter().galley(rect.center() - g.size() / 2.0, g, Color32::WHITE);
                if resp.clicked() {
                    answer = Some(true);
                }
                if widgets::pill(ui, "Cancel", None, false).clicked() {
                    answer = Some(false);
                }
            });
        });
    });
    if answer.is_none() && (modal.should_close() || ctx.input(|i| i.key_pressed(egui::Key::Escape))) {
        answer = Some(false);
    }
    answer
}

/// Popup menu for multi-artist tracks so the user can pick which artist page to open.
#[allow(dead_code)]
pub(super) fn pick_artist_menu(_ui: &mut Ui, resp: &egui::Response, artists: &[crate::model::Link], acts: &mut Vec<Action>) {
    let linked: Vec<_> = artists.iter().filter(|a| a.id.is_some()).collect();
    if linked.is_empty() {
        return;
    }
    egui::Popup::menu(resp).show(|ui| {
        ui.set_min_width(180.0);
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 2.0);
        for artist in linked {
            if let Some(id) = &artist.id
                && ui.button(egui::RichText::new(&artist.name).font(theme::regular(13.5)).color(theme::text())).clicked()
            {
                acts.push(Action::Open(Target::Artist(id.clone())));
                ui.close();
            }
        }
    });
}
