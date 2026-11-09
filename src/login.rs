//! The login page.

use super::*;

impl Maser {
    pub(crate) fn hs(&self) -> String {
        if self.hs.is_empty() { "matrix.org".into() } else { self.hs.clone() }
    }

    pub(crate) fn password_login(&mut self) {
        self.status = "Logging in…".into();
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
                if (pw.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) || ui.button("Log in").clicked() { self.password_login(); }
            }
            // Browser (OAuth) login only where the server reported it: elsewhere it can only fail.
            if oidc && ui.button("Log in").clicked() {
                self.status = "Continue in your browser…".into();
                self.send(Cmd::Oidc { hs: self.hs() });
            }
            ui.add_space(8.0);
            ui.small(&self.status);
        });
    }
}
