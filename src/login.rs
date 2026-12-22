//! The login page.

use super::*;

impl Maser {
    pub(crate) fn hs(&self) -> String {
        if self.hs.is_empty() {
            "matrix.org".into()
        } else {
            self.hs.clone()
        }
    }

    pub(crate) fn password_login(&mut self) {
        (self.status, self.logging_in) = (tr("Logging in…").into(), true);
        self.send(Cmd::Login {
            hs: self.hs(),
            user: self.user.clone(),
            pass: self.pass.clone(),
            transport: self.hadron.login.clone(),
        });
    }

    pub(crate) fn login(&mut self, ui: &mut egui::Ui) {
        // A 320 px column centred in the panel (vertical_centered alone centres each widget, not
        // the block).
        let w = NARROW.min(ui.available_width());
        let rect = Rect::from_min_max(
            pos2(ui.max_rect().center().x - w / 2.0, ui.max_rect().top()),
            pos2(ui.max_rect().center().x + w / 2.0, ui.max_rect().bottom()),
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::top_down(Align::Center)),
            |ui| {
                ui.add_space(SPACE_10X);
                if let Some((tex, _)) = self.icon_tex(ui.ctx()) {
                    ui.image((tex, Vec2::splat(SPACE_24X)));
                }
                ui.add_space(SPACE_2X);
                ui.heading("maser");
                ui.add_space(SPACE_4X);
                self.login_form(ui);
            },
        );
    }

    /// "Add another account": the login form again, on matrix.org to start with.
    pub(crate) fn add_account(&mut self) {
        (self.adding, self.probed) = (true, None);
        self.hs = "https://matrix.org".into();
        self.user.clear();
        self.status.clear();
    }

    pub(crate) fn add_account_modal(&mut self, ctx: &egui::Context) {
        if !self.adding {
            return;
        }
        let resp = dialog(egui::Id::unique("add account"), ctx).show(ctx, |ui| {
            ui.set_width(NARROW);
            ui.vertical_centered(|ui| {
                ui.label(bold(tr("Add another account")).size(FONT_SIZE_HEADING_SM));
                ui.add_space(SPACE_3X);
                self.login_form(ui);
                if ui.add(action(tr("Cancel"), Act::Secondary)).clicked() {
                    self.adding = false;
                }
            });
        });
        if resp.should_close() {
            self.adding = false;
        }
    }

    /// "Log out" asks first: this device's keys go with the session.
    pub(crate) fn logout_modal(&mut self, ctx: &egui::Context) {
        let Some(user) = self.logging_out.clone() else {
            return;
        };
        let resp = dialog(egui::Id::unique("log out"), ctx).show(ctx, |ui| {
            ui.set_width(NARROW);
            ui.label(bold(tr("Log out?")).size(FONT_SIZE_HEADING_SM));
            ui.add_space(SPACE_2X);
            ui.label(tf!(
                "{user} will be logged out of maser on this device.",
                user
            ));
            ui.label(
                RichText::new(tr(
                    "Its encryption keys here are deleted: without a verified \
                session elsewhere or your recovery key, its encrypted messages cannot be read \
                again.",
                ))
                .color(c(TEXT_SECONDARY)),
            );
            buttons(ui, |ui| {
                if confirmed(ui.add(action(tr("Log out"), Act::Destructive))) {
                    self.send(Cmd::Logout(user.clone()));
                    self.logging_out = None;
                }
                if ui.add(action(tr("Cancel"), Act::Secondary)).clicked() {
                    self.logging_out = None;
                }
            });
        });
        if resp.should_close() {
            self.logging_out = None;
        }
    }

    /// "New section…": its name, then the room goes into it.
    pub(crate) fn new_section_modal(&mut self, ctx: &egui::Context) {
        let Some((room, whose, mut name)) = self.new_section.take() else {
            return;
        };
        let (mut make, mut keep) = (false, true);
        let resp = dialog(egui::Id::unique("new section"), ctx).show(ctx, |ui| {
            ui.set_width(NARROW);
            ui.label(bold(tr("New section")).size(FONT_SIZE_HEADING_SM));
            ui.add_space(SPACE_3X);
            let field = ui.add(
                TextEdit::singleline(&mut name)
                    .margin(INPUT)
                    .hint_text(tr("Name"))
                    .desired_width(f32::INFINITY),
            );
            make = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if unclaimed(ui.ctx()) && !make {
                field.request_focus();
            }
            buttons(ui, |ui| {
                make |= ui.add(action(tr("Create"), Act::Primary)).clicked();
                keep = !ui.add(action(tr("Cancel"), Act::Secondary)).clicked();
            });
        });
        if make && !name.trim().is_empty() {
            let cmd = RoomCmd::NewSection(room, name.trim().to_owned());
            self.send_as(whose, Cmd::Rooms(cmd));
        } else if keep && !resp.should_close() {
            self.new_section = Some((room, whose, name));
        }
    }

    /// Homeserver, then what it takes to log in there: a password, or the browser (OAuth/MAS).
    fn login_form(&mut self, ui: &mut egui::Ui) {
        // What carries the account: a homeserver, or (where this build can) a mixnet with none.
        if transport::PIGEONHOLE {
            let mut mixnet = self.hadron.login.pigeonhole.is_some();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = SPACE_6X;
                radio(ui, &mut mixnet, false, tr("Matrix"));
                radio(ui, &mut mixnet, true, tr("Katzenpost mixnet"));
            });
            if mixnet != self.hadron.login.pigeonhole.is_some() {
                self.hadron.login.pigeonhole = mixnet.then(|| transport::Pigeonhole {
                    daemon: "127.0.0.1:33000".into(),
                    group: "hadron".into(),
                    found: true,
                    rooms: true,
                });
                self.user.clear();
            }
            ui.add_space(SPACE_2X);
        }
        if let Some(p) = &mut self.hadron.login.pigeonhole {
            let field = |ui: &mut egui::Ui, text: &mut String, hint: &str| {
                ui.add(
                    TextEdit::singleline(text)
                        .margin(FIELD)
                        .hint_text(hint)
                        .desired_width(f32::INFINITY),
                )
            };
            field(
                ui,
                &mut self.user,
                tr("User id (@name:domain, of your choosing)"),
            );
            field(
                ui,
                &mut p.daemon,
                tr("Katzenpost client daemon (socket or host:port)"),
            );
            field(ui, &mut p.group, tr("Group"));
            toggle(
                ui,
                &mut p.found,
                tr("Found the group"),
                tr("Otherwise one of its members lets this device in, with a code it is shown."),
            );
            toggle(
                ui,
                &mut p.rooms,
                tr("Rooms as groups of their own"),
                tr(
                    "No MLS, and far less for the mixnet to carry; the group above is then \
                     only your own devices'. Otherwise everyone meets in that one group.",
                ),
            );
            if transport::IROH {
                transport::route(ui, &mut self.hadron.login.iroh);
            }
            if !self.logging_in && ui.add(action(tr("Log in"), Act::Primary)).clicked() {
                (self.status, self.logging_in) = (tr("Reaching the mixnet…").into(), true);
                self.send(Cmd::Login {
                    hs: String::new(),
                    user: self.user.clone(),
                    pass: String::new(),
                    transport: self.hadron.login.clone(),
                });
            }
            if self.logging_in && ui.add(action(tr("Cancel"), Act::Secondary)).clicked() {
                LOGIN_CANCEL.notify_waiters();
            }
            ui.add_space(SPACE_2X);
            ui.small(&self.status);
            return;
        }
        {
            let hs = ui.add(
                TextEdit::singleline(&mut self.hs)
                    .margin(FIELD)
                    .hint_text(tr("Homeserver (matrix.org)"))
                    .desired_width(f32::INFINITY),
            );
            // Ask the server about OIDC once the homeserver has been typed (or at first paint for
            // the default).
            if !hs.has_focus() && self.probed.as_ref().is_none_or(|(h, _)| *h != self.hs()) {
                self.probed = Some((self.hs(), None));
                self.send(Cmd::Probe { hs: self.hs() });
            }
            // Until it answers, neither form: which of them it takes is not known.
            let Some(oidc) = self.probed.as_ref().and_then(|(_, o)| *o) else {
                ui.add_space(SPACE_2X);
                ui.add(egui::Spinner::new());
                ui.small(tr("Discovering login mechanisms…"));
                return;
            };
            transport::hadron(ui, &mut self.hadron.login.hadron);
            if self.hadron.login.hadron && transport::IROH {
                transport::route(ui, &mut self.hadron.login.iroh);
            }
            if !oidc {
                ui.add(
                    TextEdit::singleline(&mut self.user)
                        .margin(FIELD)
                        .hint_text(tr("Username"))
                        .desired_width(f32::INFINITY),
                );
                let pw = ui.add(
                    TextEdit::singleline(&mut self.pass)
                        .margin(FIELD)
                        .hint_text(tr("Password"))
                        .password(true)
                        .desired_width(f32::INFINITY),
                );
                let enter = pw.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if !self.logging_in
                    && (enter || ui.add(action(tr("Log in"), Act::Primary)).clicked())
                {
                    self.password_login();
                }
            }
            // Browser (OAuth) login only where the server reported it: elsewhere it can only fail.
            if oidc && !self.logging_in && ui.add(action(tr("Log in"), Act::Primary)).clicked() {
                (self.status, self.logging_in) = (tr("Continue in your browser…").into(), true);
                self.send(Cmd::Oidc {
                    hs: self.hs(),
                    transport: self.hadron.login.clone(),
                });
            }
            // A server that does not answer (or a browser tab closed) need not be waited out.
            if self.logging_in && ui.add(action(tr("Cancel"), Act::Secondary)).clicked() {
                LOGIN_CANCEL.notify_waiters();
            }
            ui.add_space(SPACE_2X);
            ui.small(&self.status);
        }
    }
}
