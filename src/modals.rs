//! The room switcher and the session-verification modal.

use super::*;

impl Maser {
    /// Fast switcher: filters rooms by name, canonical alias and (DMs) the other's id; arrows move,
    /// Enter opens, Esc closes.
    pub(crate) fn switcher(&mut self, ctx: &egui::Context) {
        let Some((mut q, mut sel)) = self.switcher.take() else {
            return;
        };
        let ql = q.to_lowercase();
        let mut found: Vec<&RoomSummary> = self
            .rooms
            .iter()
            .filter(|r| r.section != Section::Invite)
            .filter(|r| {
                ql.is_empty()
                    || r.name.to_lowercase().contains(&ql)
                    || [&r.alias, &r.dm]
                        .into_iter()
                        .flatten()
                        .any(|a| a.to_lowercase().contains(&ql))
            })
            .collect();
        // Those looked at last (this session) first, then by their latest activity; the one we are
        // in, last.
        found.sort_by_key(|r| {
            (
                self.selected.as_ref() == Some(&r.id),
                std::cmp::Reverse(self.trail.0.iter().rposition(|t| *t == r.id)),
                std::cmp::Reverse(r.ts),
            )
        });
        let mut hits: Vec<(OwnedRoomId, String, Option<String>, Option<OwnedMxcUri>)> = found
            .into_iter()
            .map(|r| {
                (
                    r.id.clone(),
                    r.name.clone(),
                    r.alias.clone().or(r.dm.clone()),
                    r.avatar.clone(),
                )
            })
            .collect();
        // Spaces too (after the rooms): picking one narrows the room list to it.
        hits.extend(
            self.spaces
                .iter()
                .filter(|s| !ql.is_empty() && s.name.to_lowercase().contains(&ql))
                .map(|s| {
                    (
                        s.id.clone(),
                        s.name.clone(),
                        Some(tr("Space").to_owned()),
                        s.avatar.clone(),
                    )
                }),
        );
        // ponytail: the first 50 only (every row is laid out each frame); type more to narrow it.
        hits.truncate(50);
        sel = sel.min(hits.len().saturating_sub(1));
        let (esc, enter, up, down) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
            )
        });
        if up {
            sel = sel.saturating_sub(1);
        }
        if down && sel + 1 < hits.len() {
            sel += 1;
        }
        let mut pick = if enter {
            hits.get(sel).map(|h| h.0.clone())
        } else {
            None
        };
        let mut keep = !esc && pick.is_none();
        let win = egui::Window::new("switcher")
            .title_bar(false)
            // (There at once: it is typed into straight away.)
            .fade_in(false)
            .fade_out(false)
            .resizable(false)
            .collapsible(false)
            .fixed_size([480.0, 0.0])
            .anchor(egui::Align2::CENTER_TOP, [0.0, 80.0])
            .show(ctx, |ui| {
                ui.set_width(480.0); // whatever the results: long names truncate
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut q)
                        .margin(FIELD)
                        .hint_text(tr("Switch to room…"))
                        .desired_width(f32::INFINITY),
                );
                if edit.changed() {
                    sel = 0;
                }
                edit.request_focus();
                if hits.is_empty() {
                    ui.label(RichText::new(tr("No rooms")).color(c(TEXT_SECONDARY)));
                }
                egui::ScrollArea::vertical()
                    .max_height(8.0 * 40.0)
                    .min_scrolled_height(8.0 * 40.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (i, (id, name, alias, avatar)) in hits.iter().enumerate() {
                            let bg = ui.painter().add(egui::Shape::Noop);
                            let resp = ui
                                .scope_builder(egui::UiBuilder::new().sense(Sense::click()), |ui| {
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(ui.available_width(), 36.0),
                                        Layout::left_to_right(Align::Center),
                                        |ui| {
                                            ui.set_min_width(ui.available_width());
                                            self.avatar(
                                                ui,
                                                avatar.as_ref(),
                                                id.as_str(),
                                                name,
                                                28.0,
                                            );
                                            ui.add(
                                                Label::new(bold(name)).truncate().selectable(false),
                                            );
                                            if let Some(a) = alias {
                                                ui.add(
                                                    Label::new(
                                                        RichText::new(a)
                                                            .size(FONT_SIZE_BODY_SM)
                                                            .color(c(TEXT_SECONDARY)),
                                                    )
                                                    .truncate()
                                                    .selectable(false),
                                                );
                                            }
                                        },
                                    );
                                })
                                .response;
                            if resp.hovered() && ui.input(|i| i.pointer.is_moving()) {
                                sel = i;
                            } // else arrows win
                            if resp.clicked() {
                                pick = Some(id.clone());
                                keep = false;
                            }
                            if sel == i {
                                ui.painter().set(
                                    bg,
                                    egui::Shape::rect_filled(
                                        resp.rect.expand(SPACE_0_5X),
                                        6.0,
                                        c(SELECTED),
                                    ),
                                );
                                if up || down {
                                    resp.scroll_to_me(None);
                                }
                            }
                        }
                    });
            });
        // Click outside the window closes it.
        if let Some(w) = win
            && let Some(p) =
                ctx.input(|i| i.pointer.interact_pos().filter(|_| i.pointer.any_click()))
            && !w.response.rect.contains(p)
        {
            keep = false;
        }
        if let Some(id) = pick {
            if self.spaces.iter().any(|s| s.id == id) {
                self.space = Some(id);
            } else {
                self.open(id);
            }
        }
        if keep {
            self.switcher = Some((q, sel));
        }
    }
    /// Search messages (the SDK's index of what the event cache has seen): of the open room or
    /// all of them, searched as the term is typed; a result goes to its message.
    // ponytail: the index holds what has been received since it was turned on (sync and
    // scrollback), not a room's whole history; ask the server too if older messages matter.
    pub(crate) fn search_modal(&mut self, ctx: &egui::Context) {
        let Some(mut s) = self.search.take() else {
            return;
        };
        let (was, mut go, mut close) = (
            (s.q.clone(), s.all),
            None,
            ctx.input(|i| i.key_pressed(egui::Key::Escape)),
        );
        let opening = !s.focused; // the click that opened it is not a click away from it
        // A sheet hung from the room header: as wide as the room (to a point), most of its height.
        let width = (self.centre.width() - SPACE_8X).clamp(320.0, 960.0);
        let height = (ctx.content_rect().height() - HEADER - SPACE_16X).max(240.0);
        let area = egui::Area::new(egui::Id::unique("search"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(self.centre.center().x - width / 2.0, HEADER - 1.0))
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .inner_margin(SPACE_3X as i8)
                    .corner_radius(egui::CornerRadius {
                        nw: 0,
                        ne: 0,
                        sw: 10,
                        se: 10,
                    })
                    .show(ui, |ui| {
                        ui.set_width(width - SPACE_6X);
                        ui.set_height(height);
                        ui.horizontal(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                close |= self.icon_button(ui, "close").clicked();
                                let edit = ui.add(
                                    TextEdit::singleline(&mut s.q)
                                        .margin(FIELD)
                                        .hint_text(tr("Search messages…"))
                                        .desired_width(f32::INFINITY),
                                );
                                if !std::mem::replace(&mut s.focused, true) {
                                    edit.request_focus();
                                }
                            });
                        });
                        ui.add_space(SPACE_1X);
                        ui.horizontal(|ui| {
                            radio(ui, &mut s.all, false, tr("This room"));
                            radio(ui, &mut s.all, true, tr("All rooms"));
                            if s.busy {
                                ui.spinner();
                            }
                        });
                        ui.add_space(SPACE_2X);
                        egui::ScrollArea::vertical()
                            .id_salt("search")
                            .auto_shrink(false)
                            .show(ui, |ui| {
                                if s.hits.is_empty() && !s.busy && !s.q.trim().is_empty() {
                                    ui.label(
                                        RichText::new(tr("Nothing found")).color(c(TEXT_SECONDARY)),
                                    );
                                }
                                for (n, h) in s.hits.iter().enumerate() {
                                    // Each as the timeline has it, between the messages either side
                                    // (dimmed); hairlines between results.
                                    if n > 0 {
                                        ui.painter().hline(
                                            ui.max_rect().x_range(),
                                            ui.cursor().top(),
                                            ui.visuals().widgets.noninteractive.bg_stroke,
                                        );
                                    }
                                    ui.add_space(SPACE_3X);
                                    let bg = ui.painter().add(egui::Shape::Noop);
                                    let row = ui
                                        .scope_builder(
                                            egui::UiBuilder::new().sense(Sense::click()),
                                            |ui| {
                                                ui.set_width(ui.available_width());
                                                if s.all {
                                                    ui.add(
                                                        Label::new(
                                                            RichText::new(&h.room_name)
                                                                .size(FONT_SIZE_BODY_SM)
                                                                .color(c(TEXT_SECONDARY)),
                                                        )
                                                        .truncate()
                                                        .selectable(false),
                                                    );
                                                    ui.add_space(SPACE_1X);
                                                }
                                                if let Some(b) = &h.before {
                                                    ui.scope(|ui| {
                                                        ui.set_opacity(0.45);
                                                        self.said(ui, b, None);
                                                    });
                                                    ui.add_space(SPACE_1_5X);
                                                }
                                                self.said_with(ui, &h.hit, None, &s.q, 8);
                                                if let Some(a) = &h.after {
                                                    ui.add_space(SPACE_1_5X);
                                                    ui.scope(|ui| {
                                                        ui.set_opacity(0.45);
                                                        self.said(ui, a, None);
                                                    });
                                                }
                                            },
                                        )
                                        .response
                                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                                    if row.hovered() {
                                        ui.painter().set(
                                            bg,
                                            egui::Shape::rect_filled(
                                                row.rect.expand2(Vec2::new(SPACE_1X, SPACE_1_5X)),
                                                6.0,
                                                veil(8),
                                            ),
                                        );
                                    }
                                    if row.clicked() {
                                        go = Some((h.room.clone(), h.id.clone()));
                                    }
                                    ui.add_space(SPACE_3X);
                                }
                            });
                    })
            })
            .response;
        close |= !opening && area.clicked_elsewhere();
        // Searched again whenever what is asked changes; an answer to an earlier asking is dropped.
        if (s.q.clone(), s.all) != was {
            s.seq += 1;
            if s.q.trim().is_empty() {
                (s.hits, s.busy) = (vec![], false);
            } else if let Some(room) = self.selected.clone() {
                s.busy = true;
                self.send(Cmd::Search(s.q.clone(), room, s.all, s.seq));
            }
        }
        if let Some((room, id)) = go {
            if self.selected.as_ref() != Some(&room) {
                self.open(room);
            }
            self.goto = Some(Goto {
                id,
                pages: 0,
                settle: 3,
            });
        } else if !close {
            self.search = Some(s);
        }
    }

    /// An unverified device: recovery key or emoji comparison with another device. There is no
    /// putting it off: the only other way out is to log out.
    /// Also hosts an incoming request from another device, whatever the state.
    pub(crate) fn verify_modal(&mut self, ctx: &egui::Context) {
        if self.logging_out.is_some() {
            return;
        } // being asked about, from here
        // Of someone else: their id and name (and with it over, their trust is asked for anew).
        if self.verify == Verify::Idle
            && let Some((_, id, _)) = self.verify_user.take()
        {
            self.trust.remove(&id);
        }
        let them = self.verify_user.clone();
        let who = them.as_ref().map(|t| t.2.clone());
        if self.verified == Some(true)
            && matches!(self.verify, Verify::Idle | Verify::Done)
            && them.is_none()
        {
            self.verify = Verify::Idle;
            self.recovery_key.clear(); // used: not there for the next account's
            // On to the next account left unverified: none gets by.
            match self.unverified.iter().next().cloned() {
                Some(u) => (self.verify_as, self.verified) = (Some(u), Some(false)),
                None => return,
            }
        }
        if self.verify == Verify::Idle && (self.verified != Some(false) || self.verify_later) {
            return;
        }
        if crate::env::var_os("MASER_TRACE").is_some() && ctx.current_pass_index() == 0 {
            eprintln!(
                "modal: t {:.3} {}",
                t(),
                match &self.verify {
                    Verify::Idle => "idle",
                    Verify::Asked => "asked",
                    Verify::Busy(_) => "busy",
                    Verify::Emoji(_) => "emoji",
                    Verify::Done => "done",
                    Verify::Failed(_) => "failed",
                    Verify::Reset | Verify::Password | Verify::Key(_) => "reset",
                }
            );
        }
        let mut send = None;
        dialog(egui::Id::new("verify"), ctx).show(ctx, |ui| {
            ui.set_width(MEDIUM);
            ui.vertical_centered(|ui| {
                ui.add_space(SPACE_2X);
                let title = match &who {
                    Some(who) => tf!("Verify {who}", who),
                    None => tr("Verify this session").to_owned(),
                };
                ui.label(bold(title).size(FONT_SIZE_HEADING_SM));
                if self.accounts.len() > 1
                    && let Some(u) = them.as_ref().map_or(&self.verify_as, |t| &t.0)
                {
                    ui.label(
                        RichText::new(u.as_str())
                            .size(FONT_SIZE_BODY_SM)
                            .color(c(TEXT_SECONDARY)),
                    );
                }
                ui.add_space(SPACE_2X);
                match self.verify.clone() {
                    Verify::Idle => {
                        ui.label(
                            RichText::new(tr("Prove it's you to read your encrypted messages: \
                            enter your recovery key, or confirm from another \
                            device."))
                            .color(c(TEXT_SECONDARY)),
                        );
                        if let Some(theirs) =
                            self.verify_as.as_ref().and_then(|u| self.hadron.foreign.get(u))
                        {
                            ui.add_space(SPACE_3X);
                            ui.label(
                                RichText::new(crate::transport::mismatch(theirs))
                                    .size(FONT_SIZE_BODY_SM)
                                    .color(c(CRITICAL)),
                            );
                        }
                        ui.add_space(SPACE_3X);
                        ui.add(
                            TextEdit::singleline(&mut self.recovery_key)
                                .margin(INPUT)
                                .hint_text(tr("Recovery key"))
                                .desired_width(f32::INFINITY),
                        );
                        ui.add_space(SPACE_1X);
                        let ready = !self.recovery_key.trim().is_empty();
                        if confirmed(ui.add_enabled(ready, action(tr("Recover"), Act::Primary))) {
                            self.verify = Verify::Busy(tr("Recovering…").into());
                            send = Some(Cmd::Recover(self.recovery_key.trim().to_owned()));
                        }
                        ui.add_space(SPACE_3X);
                        if ui
                            .add(action(tr("Verify with another device"), Act::Secondary))
                            .clicked()
                        {
                            self.verify =
                                Verify::Busy(tr("Accept the request on your other device…").into());
                            send = Some(Cmd::Verify);
                        }
                        ui.add_space(SPACE_3X);
                        // (With no homeserver there is no identity on one to replace.)
                        let portable = self.accounts.iter().any(|a| {
                            Some(&a.user) == self.verify_as.as_ref()
                                && a.transport.pigeonhole.is_some()
                        });
                        if !portable
                            && ui
                                .add(action(tr("Reset identity…"), Act::Secondary))
                                .clicked()
                        {
                            self.verify = Verify::Reset;
                        }
                        ui.add_space(SPACE_3X);
                        if ui.add(action(tr("Log out"), Act::Destructive)).clicked() {
                            self.logging_out = self.verify_as.clone();
                        }
                    }
                    Verify::Reset | Verify::Password => {
                        let password = self.verify == Verify::Password;
                        ui.label(
                            RichText::new(match password {
                                false => tr("If you have no recovery key and no other device,                                 you can reset your identity. Encrypted messages you can only                                 read with the old recovery key are lost, your other devices                                 must be verified again, and so must you by everyone who had                                 verified you."),
                                true => tr("Your server wants your password to reset your                                 identity."),
                            })
                            .color(c(TEXT_SECONDARY)),
                        );
                        ui.add_space(SPACE_3X);
                        if password {
                            ui.add(
                                TextEdit::singleline(&mut self.recovery_key)
                                    .margin(INPUT)
                                    .hint_text(tr("Password"))
                                    .password(true)
                                    .desired_width(f32::INFINITY),
                            );
                            ui.add_space(SPACE_1X);
                        }
                        let ready = !password || !self.recovery_key.is_empty();
                        ui.horizontal(|ui| {
                            ui.add_space((ui.available_width() - 200.0).max(0.0) / 2.0);
                            if ui
                                .add_enabled(ready, action(tr("Reset identity"), Act::Destructive))
                                .clicked()
                            {
                                self.verify = Verify::Busy(tr("Resetting…").into());
                                let pw = std::mem::take(&mut self.recovery_key);
                                send = Some(Cmd::Reset(password.then_some(pw)));
                            }
                            if ui.add(action(tr("Cancel"), Act::Secondary)).clicked() {
                                self.recovery_key.clear();
                                self.verify = Verify::Idle;
                            }
                        });
                    }
                    Verify::Key(key) => {
                        ui.label(
                            RichText::new(tr("Your identity is reset. This is your new recovery                             key: what your next device is let in with. Keep it somewhere safe."))
                            .color(c(TEXT_SECONDARY)),
                        );
                        ui.add_space(SPACE_3X);
                        ui.add(egui::Label::new(RichText::new(key).monospace()).selectable(true));
                        ui.add_space(SPACE_3X);
                        if ui.add(action(tr("I have saved it"), Act::Secondary)).clicked() {
                            self.verify = Verify::Idle;
                        }
                    }
                    Verify::Asked => {
                        let who = who.clone().unwrap_or_default();
                        ui.label(
                            RichText::new(tf!(
                                "{who} wants to verify with you: you will each be shown some \
                                emoji to compare.",
                                who
                            ))
                            .color(c(TEXT_SECONDARY)),
                        );
                        ui.add_space(SPACE_3X);
                        ui.horizontal(|ui| {
                            ui.add_space((ui.available_width() - 200.0).max(0.0) / 2.0);
                            if confirmed(ui.add(action(tr("Accept"), Act::Primary))) {
                                self.verify = Verify::Busy(tr("Starting…").into());
                                send = Some(Cmd::VerifyAccept);
                            }
                            if ui.add(action(tr("Decline"), Act::Secondary)).clicked() {
                                self.verify = Verify::Idle;
                                send = Some(Cmd::VerifyCancel);
                            }
                        });
                    }
                    Verify::Busy(what) => {
                        ui.spinner();
                        ui.add_space(SPACE_2X);
                        ui.label(what);
                        ui.add_space(SPACE_3X);
                        if ui.add(action(tr("Cancel"), Act::Secondary)).clicked() {
                            self.verify = Verify::Idle;
                            send = Some(Cmd::VerifyCancel);
                        }
                    }
                    Verify::Emoji(emoji) => {
                        let ask = match &who {
                            Some(who) => tf!(
                                "Confirm that {who} sees the same emoji, in the same order.",
                                who
                            ),
                            None => tr("Confirm that the same emoji show on your other \
                            device, in the same order.")
                            .to_owned(),
                        };
                        ui.label(RichText::new(ask).color(c(TEXT_SECONDARY)));
                        ui.add_space(SPACE_3X);
                        // A row of four and a row of three, each centred.
                        for row in emoji.chunks(4) {
                            ui.horizontal(|ui| {
                                ui.add_space(
                                    (ui.available_width() - 84.0 * row.len() as f32).max(0.0) / 2.0,
                                );
                                for (sym, name) in row {
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(84.0, SPACE_16X),
                                        Layout::top_down(Align::Center),
                                        |ui| {
                                            ui.label(
                                                RichText::new(*sym).size(FONT_SIZE_HEADING_XL),
                                            );
                                            ui.label(
                                                RichText::new(*name)
                                                    .size(FONT_SIZE_BODY_XS)
                                                    .color(c(TEXT_SECONDARY)),
                                            );
                                        },
                                    );
                                }
                            });
                        }
                        ui.add_space(SPACE_3X);
                        ui.horizontal(|ui| {
                            ui.add_space((ui.available_width() - 280.0).max(0.0) / 2.0);
                            if confirmed(ui.add(action(tr("They match"), Act::Primary))) {
                                self.verify = Verify::Busy(match &who {
                                    Some(who) => tf!("Waiting for {who}…", who),
                                    None => tr("Waiting for your other device…").into(),
                                });
                                send = Some(Cmd::Sas(true));
                            }
                            if ui
                                .add(action(tr("They don't match"), Act::Secondary))
                                .clicked()
                            {
                                self.verify = Verify::Idle;
                                send = Some(Cmd::Sas(false));
                            }
                        });
                    }
                    Verify::Done => {
                        ui.label(tr("Verified."));
                        ui.add_space(SPACE_3X);
                        if ui.add(action(tr("Close"), Act::Secondary)).clicked() {
                            self.verify = Verify::Idle;
                        }
                    }
                    Verify::Failed(e) => {
                        ui.label(RichText::new(e).color(c(CRITICAL)));
                        ui.add_space(SPACE_3X);
                        let again = self.verified != Some(true) && who.is_none();
                        if ui
                            .add(action(
                                if again { tr("Try again") } else { tr("Close") },
                                Act::Secondary,
                            ))
                            .clicked()
                        {
                            self.verify = Verify::Idle;
                        }
                    }
                }
                ui.add_space(SPACE_2X);
            });
        });
        if let Some(cmd) = send {
            let via = them.map_or_else(|| self.verify_as.clone(), |t| t.0);
            self.send_as(via, cmd);
        }
    }

    /// Ask someone to verify with us by comparing emoji.
    pub(crate) fn verify_with(&mut self, id: &str, name: &str) {
        if self.verify == Verify::Idle
            && let Ok(user) = id.parse()
        {
            self.verify_user = Some((self.acting.clone(), id.to_owned(), name.to_owned()));
            self.verify = Verify::Busy(tf!("Waiting for {who} to accept…", who = name));
            self.send(Cmd::VerifyUser(user));
        }
    }
}
