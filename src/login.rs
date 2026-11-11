//! The login page.

use super::*;

impl Maser {
    pub(crate) fn hs(&self) -> String {
        if self.hs.is_empty() { "matrix.org".into() } else { self.hs.clone() }
    }

    pub(crate) fn password_login(&mut self) {
        (self.status, self.logging_in) = ("Logging in…".into(), true);
        self.send(Cmd::Login { hs: self.hs(), user: self.user.clone(), pass: self.pass.clone() });
    }

    pub(crate) fn login(&mut self, ui: &mut egui::Ui) {
        // A 320 px column centred in the panel (vertical_centered alone centres each widget, not the block).
        let w = 320.0_f32.min(ui.available_width());
        let rect = Rect::from_min_max(pos2(ui.max_rect().center().x - w / 2.0, ui.max_rect().top()), pos2(ui.max_rect().center().x + w / 2.0, ui.max_rect().bottom()));
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(Layout::top_down(Align::Center)), |ui| {
            ui.add_space(40.0);
            if let Some((tex, _)) = self.icon_tex(ui.ctx()) { ui.image((tex, Vec2::splat(96.0))); }
            ui.add_space(8.0);
            ui.heading("maser");
            ui.add_space(16.0);
            self.login_form(ui);
        });
    }

    /// "Add another account": the login form again, on matrix.org to start with.
    pub(crate) fn add_account(&mut self) {
        (self.adding, self.probed) = (true, None);
        self.hs = "https://matrix.org".into();
        self.user.clear();
        self.status.clear();
    }

    pub(crate) fn add_account_modal(&mut self, ctx: &egui::Context) {
        if !self.adding { return; }
        let resp = egui::Modal::new(egui::Id::unique("add account")).show(ctx, |ui| {
            ui.set_width(320.0);
            ui.vertical_centered(|ui| {
                ui.label(bold("Add another account").size(18.0));
                ui.add_space(12.0);
                self.login_form(ui);
                if ui.button("Cancel").clicked() { self.adding = false; }
            });
        });
        if resp.should_close() { self.adding = false; }
    }

    /// "Log out" asks first: this device's keys go with the session.
    pub(crate) fn logout_modal(&mut self, ctx: &egui::Context) {
        let Some(user) = self.logging_out.clone() else { return };
        let resp = egui::Modal::new(egui::Id::unique("log out")).show(ctx, |ui| {
            ui.set_width(360.0);
            ui.label(bold("Log out?").size(18.0));
            ui.add_space(8.0);
            ui.label(format!("{user} will be logged out of maser on this device."));
            ui.label(RichText::new("Its encryption keys here are deleted: without a verified session elsewhere or your recovery key, its encrypted messages cannot be read again.").color(c(TEXT_SECONDARY)));
            ui.add_space(12.0);
            ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 28.0), Layout::right_to_left(Align::Center), |ui| {
                if ui.add(egui::Button::new(RichText::new("Log out").color(Color32::WHITE)).fill(c(CRITICAL))).clicked() { self.send(Cmd::Logout(user.clone())); self.logging_out = None; }
                if ui.button("Cancel").clicked() { self.logging_out = None; }
            });
        });
        if resp.should_close() { self.logging_out = None; }
    }

    /// Homeserver, then what it takes to log in there: a password, or the browser (OAuth/MAS).
    fn login_form(&mut self, ui: &mut egui::Ui) {
        {
            let hs = ui.add(TextEdit::singleline(&mut self.hs).margin(egui::Margin::symmetric(8, 6)).hint_text("Homeserver (matrix.org)").desired_width(f32::INFINITY));
            // Ask the server about OIDC once the homeserver has been typed (or at first paint for the default).
            if !hs.has_focus() && self.probed.as_ref().is_none_or(|(h, _)| *h != self.hs()) {
                self.probed = Some((self.hs(), false));
                self.send(Cmd::Probe { hs: self.hs() });
            }
            let oidc = self.probed.as_ref().is_some_and(|(_, o)| *o);
            if !oidc {
                ui.add(TextEdit::singleline(&mut self.user).margin(egui::Margin::symmetric(8, 6)).hint_text("Username").desired_width(f32::INFINITY));
                let pw = ui.add(TextEdit::singleline(&mut self.pass).margin(egui::Margin::symmetric(8, 6)).hint_text("Password").password(true).desired_width(f32::INFINITY));
                let enter = pw.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if !self.logging_in && (enter || ui.button("Log in").clicked()) { self.password_login(); }
            }
            // Browser (OAuth) login only where the server reported it: elsewhere it can only fail.
            if oidc && !self.logging_in && ui.button("Log in").clicked() {
                (self.status, self.logging_in) = ("Continue in your browser…".into(), true);
                self.send(Cmd::Oidc { hs: self.hs() });
            }
            // A server that does not answer (or a browser tab closed) need not be waited out.
            if self.logging_in && ui.button("Cancel").clicked() { LOGIN_CANCEL.notify_waiters(); }
            ui.add_space(8.0);
            ui.small(&self.status);
        }
    }
}
