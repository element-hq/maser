//! What can be done to a message: the right-click menu, removal, the edit history and following
//! Matrix permalinks.

use super::*;

/// `--cpd-color-text-critical-primary`: destructive actions.

impl Maser {
    /// The menu opened by right-clicking a message. Called before the timeline is laid out, so
    /// the click that opens it is over by the time the popup looks for one to close on.
    pub(crate) fn message_menu(&mut self, ctx: &egui::Context) {
        let Some((id, pos)) = self.menu.clone() else {
            return;
        };
        let (Some(room), Some(i)) = (
            self.selected.clone(),
            self.items.iter().find(|i| i.id == id).cloned(),
        ) else {
            self.menu = None;
            return;
        };
        let media = match &i.kind {
            Kind::Msg { media: Some(m), .. } => Some(m.clone()),
            _ => None,
        };
        let mut open = true;
        let menu = egui::Id::unique("message menu");
        let anim = crate::roomlist::instant(ctx, menu);
        egui::Popup::new(
            menu,
            ctx.clone(),
            egui::PopupAnchor::Position(pos),
            egui::LayerId::new(egui::Order::Foreground, menu),
        )
        .kind(egui::PopupKind::Menu)
        .layout(Layout::top_down_justified(Align::Min))
        .style(egui::containers::menu::menu_style)
        .open_bool(&mut open)
        .show(|ui| {
            ui.horizontal(|ui| {
                for key in crate::emoji::quick(&self.recent, QUICK_REACTIONS.len()) {
                    let picked = if key.starts_with("mxc://") {
                        self.emoji_cell(ui, &key, 26.0)
                    } else {
                        ui.button(
                            Text::plain(&key, FONT_SIZE_HEADING_SM, ui.visuals().text_color()).job,
                        )
                        .clicked()
                    };
                    if picked {
                        self.used_emoji(&key);
                        self.send(Cmd::React(room.clone(), id.clone(), key));
                    }
                }
                // Any other: the picker, where this menu was.
                if ui
                    .button(RichText::new("…").size(FONT_SIZE_HEADING_SM))
                    .on_hover_text("More emoji")
                    .clicked()
                {
                    self.emoji = Some((Some(id.clone()), pos));
                }
            });
            ui.separator();
            if ui.button("Reply").clicked() {
                self.start_reply(&i);
            }
            if !self.in_thread && ui.button("Reply in thread").clicked() {
                self.open_thread(id.clone());
            }
            if i.editable && ui.button("Edit").clicked() {
                self.start_edit(&i);
            }
            // (The link the menu was opened on, if it was on one: text.rs notes it.)
            if let Some((url, _)) = ui
                .data(|d| d.get_temp::<(String, egui::Pos2)>(egui::Id::unique("menu link")))
                .filter(|l| l.1 == pos)
                && ui.button("Copy link address").clicked()
            {
                ui.ctx().copy_text(url);
            }
            if ui.button("Copy link to message").clicked() {
                self.send(Cmd::Link(room.clone(), id.clone()));
            }
            if ui.button("View source").clicked() {
                self.view_source(room.clone(), id.clone());
            }
            if let Some(m) = &media
                && ui.button("Download").clicked()
            {
                self.download(m);
            }
            if (i.own || self.can_redact)
                && ui
                    .button(RichText::new("Remove").color(c(CRITICAL)))
                    .clicked()
            {
                self.removing = Some(id.clone());
            }
        });
        ctx.global_style_mut(|s| s.animation_time = anim);
        if !open {
            self.menu = None;
        }
    }

    pub(crate) fn view_source(&mut self, room: OwnedRoomId, id: String) {
        self.source = Some((id.clone(), None));
        self.send(Cmd::Source(room, id));
    }

    /// An event's JSON as the SDK holds it (decrypted, for an encrypted room).
    pub(crate) fn source_modal(&mut self, ctx: &egui::Context) {
        let Some((id, json)) = self.source.clone() else {
            return;
        };
        let mut close = false;
        let resp = dialog(egui::Id::unique("source"), ctx).show(ctx, |ui| {
            ui.set_width(WIDE);
            ui.label(bold("Event source").size(FONT_SIZE_HEADING_SM));
            ui.label(
                RichText::new(&id)
                    .size(FONT_SIZE_BODY_SM)
                    .color(c(TEXT_SECONDARY)),
            );
            ui.add_space(SPACE_2X);
            match &json {
                None => {
                    ui.spinner();
                }
                Some(j) => {
                    egui::ScrollArea::vertical()
                        .max_height(420.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.add(
                                Label::new(RichText::new(j).monospace().size(FONT_SIZE_BODY_SM))
                                    .wrap(),
                            )
                        });
                }
            }
            ui.add_space(SPACE_2X);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(action("Close", Act::Secondary)).clicked() {
                    close = true;
                }
                if let Some(j) = &json
                    && ui.add(action("Copy", Act::Secondary)).clicked()
                {
                    ui.ctx().copy_text(j.clone());
                }
            });
        });
        if close || resp.should_close() {
            self.source = None;
        }
    }

    /// Ask where to save an attachment, then fetch it there.
    pub(crate) fn download(&mut self, m: &Media) {
        let name: String = m
            .name
            .chars()
            .filter(|c| !matches!(c, '/' | '\\'))
            .collect();
        if let Some(path) = rfd::FileDialog::new().set_file_name(name).save_file() {
            self.send(Cmd::Save(m.source.clone(), path));
        }
    }

    /// The app's settings: the theme, and how the room list is laid out.
    pub(crate) fn settings_modal(&mut self, ctx: &egui::Context) {
        if !self.settings {
            return;
        }
        let (mut close, mut pack) = (false, false);
        let resp = dialog(egui::Id::unique("settings"), ctx).show(ctx, |ui| {
            ui.set_width(MEDIUM);
            ui.label(bold("Settings").size(FONT_SIZE_HEADING_SM));
            section(ui, "Theme");
            let mut light = self.layout.light;
            ui.horizontal(|ui| {
                ui.radio_value(&mut light, false, "Dark");
                ui.radio_value(&mut light, true, "Light");
            });
            if light != self.layout.light {
                self.layout.light = light;
                apply_theme(ui.ctx(), light);
            }
            ui.add_space(SPACE_1X);
            ui.checkbox(
                &mut self.layout.autoplay,
                "Always play animated images (otherwise while pointed at)",
            );
            section(ui, "Room list");
            for (style, label) in [
                (ListStyle::Resizable, "One list, with sections that resize"),
                (
                    ListStyle::Scrolling,
                    "Sections that each scroll, with lines between them",
                ),
                (ListStyle::Whole, "One list, with whole sections"),
                (
                    ListStyle::AndyB,
                    "AndyB roomlist: what is unread, most pressing first, then the rest",
                ),
            ] {
                ui.radio_value(&mut self.layout.list, style, label);
            }
            ui.add_space(SPACE_1X);
            // (Not AndyB's, which is an order of its own.)
            ui.add_enabled_ui(self.layout.list != ListStyle::AndyB, |ui| {
                let was = (
                    self.layout.mentions_among,
                    self.layout.notifs_among,
                    self.layout.by_name,
                );
                let (mut mentions, mut notifs) = (!was.0, !was.1);
                ui.checkbox(&mut mentions, "Rooms with mentions first in each section");
                ui.checkbox(
                    &mut notifs,
                    "Rooms with notifications first in each section",
                );
                (self.layout.mentions_among, self.layout.notifs_among) = (!mentions, !notifs);
                ui.horizontal(|ui| {
                    ui.label("Then");
                    ui.radio_value(&mut self.layout.by_name, false, "the most recent first");
                    ui.radio_value(&mut self.layout.by_name, true, "by name");
                });
                let now = (
                    self.layout.mentions_among,
                    self.layout.notifs_among,
                    self.layout.by_name,
                );
                if now != was {
                    self.order_rooms();
                }
            });
            ui.add_space(SPACE_1X);
            ui.checkbox(
                &mut self.layout.pills,
                "Filter pills (Unread, People, Rooms, Mentions)",
            );
            ui.checkbox(&mut self.layout.combined, "People and rooms in one section");
            section(ui, "Calls");
            ui.horizontal(|ui| {
                ui.label("SFU");
                ui.add(
                    egui::TextEdit::singleline(&mut self.layout.sfu)
                        .hint_text(crate::rtc::SFU)
                        .desired_width(f32::INFINITY),
                )
                .on_hover_text(
                    "The csfu server your side of a call publishes on (host:port). \
                        Used from the next call.",
                );
            });
            section(ui, "Custom emoji");
            ui.horizontal(|ui| {
                if ui.button("Edit my emoji…").clicked() {
                    pack = true;
                }
                ui.label(RichText::new("A room's are in its settings").color(c(TEXT_SECONDARY)));
            });
            ui.add_space(SPACE_3X);
            ui.label(
                RichText::new(format!("maser {}", crate::update::VERSION)).color(c(TEXT_SECONDARY)),
            );
            // (Builds that update themselves: releases, run from the app bundle.)
            if crate::update::source().is_some() {
                ui.horizontal(|ui| {
                    // Asked for: one declined with "Later" is offered again.
                    if ui.button("Check for updates").clicked() {
                        self.update_skipped = None;
                        self.update_status = "Checking…".into();
                        crate::update::check();
                    }
                    ui.label(RichText::new(&self.update_status).color(c(TEXT_SECONDARY)));
                });
            }
            ui.add_space(SPACE_3X);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(action("Close", Act::Secondary)).clicked() {
                    close = true;
                }
            });
        });
        if pack {
            self.settings = false;
            self.edit_pack(None);
        }
        if close || resp.should_close() {
            self.settings = false;
        }
    }

    /// Removal cannot be undone, so it is confirmed.
    pub(crate) fn remove_modal(&mut self, ctx: &egui::Context) {
        let Some(id) = self.removing.clone() else {
            return;
        };
        let mut choice = None;
        let resp = dialog(egui::Id::unique("remove"), ctx).show(ctx, |ui| {
            ui.set_width(NARROW);
            ui.label(bold("Remove this message?").size(FONT_SIZE_HEADING_SM));
            ui.add_space(SPACE_1X);
            ui.label(
                RichText::new("It is removed for everyone, and this cannot be undone.")
                    .color(c(TEXT_SECONDARY)),
            );
            ui.add_space(SPACE_3X);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // Remove has the keyboard (Enter does it) unless Cancel was tabbed to.
                if confirmed(ui.add(action("Remove", Act::Destructive))) {
                    choice = Some(true);
                }
                if ui.add(action("Cancel", Act::Secondary)).clicked() {
                    choice = Some(false);
                }
            });
        });
        if choice == Some(true)
            && let Some(room) = self.selected.clone()
        {
            self.send(Cmd::Redact(room, id));
        }
        if choice.is_some() || resp.should_close() {
            self.removing = None;
        }
    }

    /// Kicking or banning someone asks why first.
    pub(crate) fn moderate_modal(&mut self, ctx: &egui::Context) {
        let Some((ban, user, mut reason)) = self.moderate.clone() else {
            return;
        };
        let mut choice = None;
        let resp = dialog(egui::Id::unique("moderate"), ctx).show(ctx, |ui| {
            ui.set_width(NARROW);
            ui.label(
                bold(format!("{} {user}?", if ban { "Ban" } else { "Remove" }))
                    .size(FONT_SIZE_HEADING_SM),
            );
            ui.add_space(SPACE_1X);
            ui.label(
                RichText::new(if ban {
                    "They are removed from the room and cannot come back until unbanned."
                } else {
                    "They are removed from the room, and can rejoin if it lets them."
                })
                .color(c(TEXT_SECONDARY)),
            );
            ui.add_space(SPACE_2X);
            let edit = ui.add(
                TextEdit::singleline(&mut reason)
                    .margin(FIELD)
                    .hint_text("Reason (optional)")
                    .desired_width(f32::INFINITY),
            );
            if unclaimed(ui.ctx()) {
                edit.request_focus();
            }
            ui.add_space(SPACE_3X);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if confirmed(ui.add(action(if ban { "Ban" } else { "Remove" }, Act::Destructive))) {
                    choice = Some(true);
                }
                if ui.add(action("Cancel", Act::Secondary)).clicked() {
                    choice = Some(false);
                }
            });
        });
        if choice == Some(true)
            && let Some(room) = self.selected.clone()
        {
            self.dialog_err = None;
            self.send(Cmd::Rooms(RoomCmd::Remove(
                room,
                user.clone(),
                ban,
                reason.clone(),
            )));
        }
        self.moderate = if choice.is_some() || resp.should_close() {
            None
        } else {
            Some((ban, user, reason))
        };
    }

    /// Every version of an edited message, newest first, each as a diff against the one before.
    pub(crate) fn history_modal(&mut self, ctx: &egui::Context) {
        let Some((_, versions)) = self.history.clone() else {
            return;
        };
        let resp = dialog(egui::Id::unique("history"), ctx).show(ctx, |ui| {
            ui.set_width(MEDIUM);
            ui.label(bold("Message edits").size(FONT_SIZE_HEADING_SM));
            ui.add_space(SPACE_3X);
            match &versions {
                None => {
                    ui.spinner();
                }
                Some(v) if v.len() < 2 => {
                    ui.label(
                        RichText::new("No earlier versions were found.").color(c(TEXT_SECONDARY)),
                    );
                }
                Some(v) => {
                    egui::ScrollArea::vertical()
                        .max_height(420.0)
                        .show(ui, |ui| {
                            for n in (0..v.len()).rev() {
                                let (ts, body) = &v[n];
                                ui.label(
                                    RichText::new(format!(
                                        "{} · {} {}",
                                        if n == 0 { "Original" } else { "Edited" },
                                        day_of(*ts).1,
                                        clock(*ts)
                                    ))
                                    .size(FONT_SIZE_BODY_SM)
                                    .color(c(TEXT_SECONDARY)),
                                );
                                let mut job = if n == 0 {
                                    Text::plain(body, BODY, c(TEXT_PRIMARY)).job
                                } else {
                                    diff_job(&v[n - 1].1, body, BODY)
                                };
                                job.wrap.max_width = ui.available_width();
                                ui.label(job);
                                ui.add_space(SPACE_3X);
                            }
                        });
                }
            }
            ui.add_space(SPACE_1X);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add(action("Close", Act::Secondary)).clicked()
            })
            .inner
        });
        if resp.inner || resp.should_close() {
            self.history = None;
        }
    }

    /// A link was clicked: one of ours (a message's edit history), a Matrix permalink into a
    /// room we are in, or something for the browser.
    pub(crate) fn follow(&mut self, url: &str) {
        if let Some(id) = url.strip_prefix("maser:edits/") {
            if let Some(room) = self.selected.clone() {
                self.history = Some((id.to_owned(), None));
                self.send(Cmd::History(room, id.to_owned()));
            }
        } else if url == "maser:fold" {
            // (A run of state changes opened out or put back: the timeline did that where it was
            // clicked.)
        } else if !self.navigate(url) {
            open_external(url);
        }
    }

    /// Open the room (and scroll to the event) a `matrix:` URI or matrix.to URL names; false
    /// when it is not one or we are not in that room.
    fn navigate(&mut self, url: &str) -> bool {
        use matrix_sdk::ruma::{MatrixToUri, MatrixUri, matrix_uri::MatrixId};
        let Ok(id) = MatrixUri::parse(url)
            .map(|u| u.id().clone())
            .or_else(|_| MatrixToUri::parse(url).map(|u| u.id().clone()))
        else {
            return false;
        };
        let (room, event) = match &id {
            MatrixId::Room(r) => (r.to_string(), None),
            MatrixId::RoomAlias(a) => (a.to_string(), None),
            MatrixId::Event(r, e) => (r.to_string(), Some(e.to_string())),
            // A person: their profile in the right panel (of the open room).
            MatrixId::User(u) => {
                let Some(room) = self.selected.clone() else {
                    return false;
                };
                let known = self.members.iter().find(|m| m.id == u.as_str()).cloned();
                self.panel = Panel::Member(known.unwrap_or_else(|| Member {
                    id: u.to_string(),
                    name: u.localpart().to_owned(),
                    avatar: None,
                    resolved: false,
                }));
                self.send(Cmd::Profile(room, u.clone()));
                return true;
            }
            _ => return false,
        };
        let Some(room) = self
            .rooms
            .iter()
            .find(|r| r.id.as_str() == room || r.alias.as_deref() == Some(room.as_str()))
            .map(|r| r.id.clone())
        else {
            return false;
        };
        self.open(room);
        self.goto = event.map(|id| Goto {
            id,
            pages: 0,
            settle: 3,
        });
        true
    }
}

/// Is this a link `Maser::follow` should see before the browser does?
pub(crate) fn is_internal_link(url: &str) -> bool {
    url.starts_with("maser:") || url.starts_with("matrix:") || url.starts_with("https://matrix.to/")
}
