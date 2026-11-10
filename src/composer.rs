//! The composer: a new message, a reply (its target quoted above) or an edit of a sent message.

use super::*;

impl Maser {
    /// Reply to a message: it is quoted above the composer until sent or cancelled.
    pub(crate) fn start_reply(&mut self, i: &Item) {
        self.cancel_compose();
        let Kind::Msg { body, media, .. } = &i.kind else { return };
        let what = if body.is_empty() { media.as_ref().map(|m| m.name.clone()).unwrap_or_default() } else { body.clone() };
        self.compose = Compose::Reply(i.id.clone(), i.sender.clone(), what);
        self.focus_composer = true;
    }

    /// Put a sent message back in the composer; what was being typed is kept for afterwards.
    pub(crate) fn start_edit(&mut self, i: &Item) {
        self.cancel_compose();
        let Kind::Msg { body, emote, .. } = &i.kind else { return };
        let text = if *emote { format!("/me {body}") } else { body.clone() };
        self.compose = Compose::Edit { id: i.id.clone(), saved: std::mem::replace(&mut self.draft, text) };
        self.focus_composer = true;
    }

    /// Back to a plain new message (an abandoned edit gives the earlier draft back).
    pub(crate) fn cancel_compose(&mut self) {
        if let Compose::Edit { saved, .. } = std::mem::take(&mut self.compose) { self.draft = saved; }
    }

    pub(crate) fn send_draft(&mut self) {
        let Some(room) = self.selected.clone() else { return };
        if self.draft.trim().is_empty() { return; }
        let body = std::mem::take(&mut self.draft);
        self.send(Cmd::Typing(room.clone(), false));
        match std::mem::take(&mut self.compose) {
            // An edit changes a message in place: no jump to the bottom.
            Compose::Edit { id, saved } => { self.draft = saved; self.send(Cmd::Edit(room, id, body)); }
            Compose::Reply(id, ..) => { self.rescroll = 3; self.send(Cmd::Send(room, body, Some(id))); }
            Compose::New => { self.rescroll = 3; self.send(Cmd::Send(room, body, None)); }
        }
    }

    pub(crate) fn composer(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom(if self.in_thread { "thread composer" } else { "composer" }).show(ui, |ui| {
            ui.add_space(6.0);
            // What the message is attached to, above the input.
            let context = match &self.compose {
                Compose::New => None,
                Compose::Reply(_, who, what) => Some((format!("Replying to {who}"), what.clone())),
                Compose::Edit { .. } => Some(("Editing message".to_owned(), String::new())),
            };
            if let Some((title, quote)) = context {
                let row = ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    ui.add(Label::new(bold(title).size(12.0).color(c(TEXT_SECONDARY))).selectable(false));
                    ui.add(Label::new(plain_job(quote.lines().next().unwrap_or(""), 12.0, c(TEXT_SECONDARY))).truncate().selectable(false));
                }).response.rect;
                ui.painter().rect_filled(Rect::from_min_size(row.left_top(), Vec2::new(2.0, row.height())), 1.0, c(ACCENT));
                ui.add_space(4.0);
            }
            ui.horizontal(|ui| ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let enabled = self.selected.is_some();
                ui.add_enabled_ui(enabled, |ui| if !self.draft.trim().is_empty() {
                    if self.icon_button(ui, "send").clicked() { self.send_draft(); }
                // ponytail: no attachments or locations into a thread yet (their modals send to the room); route them when wanted.
                } else if self.compose == Compose::New && !self.in_thread {
                    let plus = self.icon_button(ui, "plus");
                    egui::Popup::menu(&plus).show(|ui| {
                        if ui.button("Send attachment").clicked() && let Some(id) = self.selected.clone()
                            && let Some(path) = rfd::FileDialog::new().pick_file() { self.upload(id, path); }
                        if ui.button("Share location").clicked() {
                            // Start from the newest location in the room, else a default.
                            let (lat, lon) = self.items.iter().rev().find_map(|i| if let Kind::Msg { loc: Some(l), .. } = &i.kind { Some((l.lat, l.lon)) } else { None }).unwrap_or((51.5074, -0.1278));
                            self.pick(lat, lon);
                        }
                    });
                });
                // A reply or edit is abandoned here (or with Esc), not by sending.
                let esc = self.lightbox.is_none() && self.menu.is_none() && self.history.is_none() && self.switcher.is_none() && ui.input(|i| i.key_pressed(egui::Key::Escape));
                if self.compose != Compose::New && (self.icon_button(ui, "close").on_hover_text("Cancel").clicked() || esc) {
                    self.cancel_compose();
                }
                let hint = if matches!(self.compose, Compose::Reply(..)) { "Reply…" } else if self.in_thread { "Reply in thread…" } else { "Message…" };
                // With several accounts: who we are talking as here, at the far left.
                let me = self.acting.clone().filter(|_| enabled && self.accounts.len() > 1).and_then(|u| self.accounts.iter().find(|a| a.user == u).cloned());
                // Enter sends; Shift-Enter is a line break (what Enter is to a multiline edit).
                // ponytail: the input grows with its lines without limit; scroll it past a dozen if essays get pasted.
                let input = egui::Id::unique(("composer input", self.in_thread));
                let send = enabled && ui.memory(|m| m.has_focus(input)) && ui.input_mut(|i| !i.modifiers.shift && i.consume_key(i.modifiers, egui::Key::Enter));
                let edit = ui.add_enabled(enabled, TextEdit::multiline(&mut self.draft).id(input).desired_rows(1).margin(egui::Margin::symmetric(8, 6)).hint_text(hint).desired_width(ui.available_width() - if me.is_some() { 44.0 } else { 0.0 }));
                if let Some(a) = me {
                    let who = self.selected.as_ref().and_then(|id| self.rooms.iter().find(|r| &r.id == id)).map(|r| r.who.clone()).filter(|w| !w.is_empty()).unwrap_or_else(|| vec![a.user.clone()]);
                    // The account talking left the list (toggled off, logged out): another of the room's takes over.
                    if !who.contains(&a.user) { self.act_as(who[0].clone()); }
                    let resp = self.avatar(ui, a.avatar.as_ref(), a.user.as_str(), &a.name, 28.0).on_hover_text(format!("Talking as {}", a.user));
                    // The line and avatar are who is talking; with more of our accounts in the room, the avatar picks another.
                    self.account_line(ui, Rect::from_min_size(resp.rect.left_top() - Vec2::new(16.0, 0.0), Vec2::new(3.0, 28.0)), std::slice::from_ref(&a.user)); // 16: against the panel's edge
                    if who.len() > 1 {
                        egui::Popup::menu(&resp.on_hover_cursor(egui::CursorIcon::PointingHand)).show(|ui| for u in &who {
                            if ui.selectable_label(*u == a.user, format!("Talk as {u}")).clicked() { self.act_as(u.clone()); ui.close(); }
                        });
                    }
                }
                if std::mem::take(&mut self.focus_composer) { edit.request_focus(); }
                // Others see us typing (the SDK paces the notices).
                if edit.changed() && let Some(room) = self.selected.clone() { self.send(Cmd::Typing(room, !self.draft.is_empty())); }
                if send { self.send_draft(); }
            }));
            ui.add_space(6.0);
        });
    }
}
