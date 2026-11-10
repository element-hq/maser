//! The room switcher and the session-verification modal.

use super::*;

impl Maser {
    /// Fast switcher: filters rooms by name and canonical alias; arrows move, Enter opens, Esc closes.
    pub(crate) fn switcher(&mut self, ctx: &egui::Context) {
        let Some((mut q, mut sel)) = self.switcher.take() else { return };
        let ql = q.to_lowercase();
        let mut hits: Vec<(OwnedRoomId, String, Option<String>, Option<OwnedMxcUri>)> = self.rooms.iter()
            .filter(|r| r.section != Section::Invite).filter(|r| ql.is_empty() || r.name.to_lowercase().contains(&ql) || r.alias.as_ref().is_some_and(|a| a.to_lowercase().contains(&ql)))
            .map(|r| (r.id.clone(), r.name.clone(), r.alias.clone(), r.avatar.clone())).collect();
        // Spaces too (after the rooms): picking one narrows the room list to it.
        hits.extend(self.spaces.iter().filter(|s| !ql.is_empty() && s.name.to_lowercase().contains(&ql)).map(|s| (s.id.clone(), s.name.clone(), Some("Space".to_owned()), s.avatar.clone())));
        // ponytail: the first 50 only (every row is laid out each frame); type more to narrow it.
        hits.truncate(50);
        sel = sel.min(hits.len().saturating_sub(1));
        let (esc, enter, up, down) = ctx.input_mut(|i| (
            i.consume_key(egui::Modifiers::NONE, egui::Key::Escape), i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
            i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp), i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)));
        if up { sel = sel.saturating_sub(1); }
        if down && sel + 1 < hits.len() { sel += 1; }
        let mut pick = if enter { hits.get(sel).map(|h| h.0.clone()) } else { None };
        let mut keep = !esc && pick.is_none();
        let win = egui::Window::new("switcher").title_bar(false).resizable(false).collapsible(false).fixed_size([480.0, 0.0])
            .anchor(egui::Align2::CENTER_TOP, [0.0, 80.0]).show(ctx, |ui| {
                ui.set_width(480.0); // whatever the results: long names truncate
                let edit = ui.add(egui::TextEdit::singleline(&mut q).margin(egui::Margin::symmetric(8, 6)).hint_text("Switch to room…").desired_width(f32::INFINITY));
                if edit.changed() { sel = 0; }
                edit.request_focus();
                if hits.is_empty() { ui.label(RichText::new("No rooms").color(c(TEXT_SECONDARY))); }
                egui::ScrollArea::vertical().max_height(8.0 * 40.0).min_scrolled_height(8.0 * 40.0).auto_shrink([false, true]).show(ui, |ui| {
                for (i, (id, name, alias, avatar)) in hits.iter().enumerate() {
                    let bg = ui.painter().add(egui::Shape::Noop);
                    let resp = ui.scope_builder(egui::UiBuilder::new().sense(Sense::click()), |ui| {
                        ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 36.0), Layout::left_to_right(Align::Center), |ui| {
                            ui.set_min_width(ui.available_width());
                            self.avatar(ui, avatar.as_ref(), id.as_str(), name, 28.0);
                            ui.add(Label::new(bold(name)).truncate().selectable(false));
                            if let Some(a) = alias { ui.add(Label::new(RichText::new(a).size(12.0).color(c(TEXT_SECONDARY))).truncate().selectable(false)); }
                        });
                    }).response;
                    if resp.hovered() && ui.input(|i| i.pointer.is_moving()) { sel = i; } // else arrows win
                    if resp.clicked() { pick = Some(id.clone()); keep = false; }
                    if sel == i {
                        ui.painter().set(bg, egui::Shape::rect_filled(resp.rect.expand(2.0), 6.0, c(SELECTED)));
                        if up || down { resp.scroll_to_me(None); }
                    }
                }
                });
            });
        // Click outside the window closes it.
        if let Some(w) = win && let Some(p) = ctx.input(|i| i.pointer.interact_pos().filter(|_| i.pointer.any_click())) && !w.response.rect.contains(p) { keep = false; }
        if let Some(id) = pick { if self.spaces.iter().any(|s| s.id == id) { self.space = Some(id); } else { self.open(id); } }
        if keep { self.switcher = Some((q, sel)); }
    }
    /// First launch of an unverified device: recovery key or emoji comparison with another device.
    /// Also hosts an incoming request from another device, whatever the state.
    pub(crate) fn verify_modal(&mut self, ctx: &egui::Context) {
        if self.verified == Some(true) && matches!(self.verify, Verify::Idle | Verify::Done) { self.verify = Verify::Idle; return; }
        if self.verify == Verify::Idle && (self.verified != Some(false) || self.verify_later) { return; }
        if std::env::var_os("MASER_TRACE").is_some() && ctx.current_pass_index() == 0 { eprintln!("modal: t {:.3} {}", t(), match &self.verify { Verify::Idle => "idle", Verify::Busy(_) => "busy", Verify::Emoji(_) => "emoji", Verify::Done => "done", Verify::Failed(_) => "failed" }); }
        let mut send = None;
        egui::Modal::new(egui::Id::new("verify")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.vertical_centered(|ui| {
                ui.add_space(8.0);
                ui.label(bold("Verify this session").size(18.0));
                if self.accounts.len() > 1 && let Some(u) = &self.verify_as { ui.label(RichText::new(u.as_str()).size(12.0).color(c(TEXT_SECONDARY))); }
                ui.add_space(8.0);
                match self.verify.clone() {
                    Verify::Idle => {
                        ui.label(RichText::new("Prove it's you to read your encrypted messages: enter your recovery key, or confirm from another device.").color(c(TEXT_SECONDARY)));
                        ui.add_space(12.0);
                        ui.add(TextEdit::singleline(&mut self.recovery_key).margin(egui::Margin::symmetric(8, 6)).hint_text("Recovery key").desired_width(f32::INFINITY));
                        ui.add_space(4.0);
                        if ui.add_enabled(!self.recovery_key.trim().is_empty(), egui::Button::new("Recover")).clicked() {
                            self.verify = Verify::Busy("Recovering…".into());
                            send = Some(Cmd::Recover(self.recovery_key.trim().to_owned()));
                        }
                        ui.add_space(12.0);
                        if ui.button("Verify with another device").clicked() {
                            self.verify = Verify::Busy("Accept the request on your other device…".into());
                            send = Some(Cmd::Verify);
                        }
                        ui.add_space(12.0);
                        if ui.button("Not now").clicked() { self.verify_later = true; }
                    }
                    Verify::Busy(what) => { ui.spinner(); ui.add_space(8.0); ui.label(what); ui.add_space(12.0); if ui.button("Not now").clicked() { self.verify_later = true; self.verify = Verify::Idle; send = Some(Cmd::VerifyCancel); } }
                    Verify::Emoji(emoji) => {
                        ui.label(RichText::new("Confirm that the same emoji show on your other device, in the same order.").color(c(TEXT_SECONDARY)));
                        ui.add_space(12.0);
                        // A row of four and a row of three, each centred.
                        for row in emoji.chunks(4) {
                            ui.horizontal(|ui| {
                                ui.add_space((ui.available_width() - 84.0 * row.len() as f32).max(0.0) / 2.0);
                                for (sym, name) in row {
                                    ui.allocate_ui_with_layout(Vec2::new(84.0, 64.0), Layout::top_down(Align::Center), |ui| {
                                        ui.label(RichText::new(*sym).size(30.0));
                                        ui.label(RichText::new(*name).size(11.0).color(c(TEXT_SECONDARY)));
                                    });
                                }
                            });
                        }
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            ui.add_space((ui.available_width() - 230.0).max(0.0) / 2.0);
                            if ui.button("They match").clicked() { self.verify = Verify::Busy("Waiting for your other device…".into()); send = Some(Cmd::Sas(true)); }
                            if ui.button("They don't match").clicked() { self.verify = Verify::Idle; send = Some(Cmd::Sas(false)); }
                        });
                    }
                    Verify::Done => { ui.label("Verified."); ui.add_space(12.0); if ui.button("Close").clicked() { self.verify = Verify::Idle; self.verify_later = true; } }
                    Verify::Failed(e) => {
                        ui.label(RichText::new(e).color(Color32::LIGHT_RED));
                        ui.add_space(12.0);
                        let again = self.verified != Some(true);
                        if ui.button(if again { "Try again" } else { "Close" }).clicked() { self.verify = Verify::Idle; self.verify_later = !again; }
                    }
                }
                ui.add_space(8.0);
            });
        });
        if let Some(cmd) = send { self.send_as(self.verify_as.clone(), cmd); }
    }
}
