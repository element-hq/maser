//! Forwarding: messages are picked in a timeline (a checkbox each where the avatars were, and a
//! bar where the composer was), then the rooms they go to are chosen in a dialog.

use super::*;

/// The most messages forwarded at once, and the most rooms they go to.
const MOST: usize = 10;
const MOST_ROOMS: usize = 5;
/// How many rooms are suggested (those looked at last).
const SUGGESTED: usize = 5;
/// How long a toast stays, and how long of that it takes to fade.
const TOAST: f64 = 3.0;
const FADE: f64 = 0.3;

pub(crate) struct Forwarding {
    /// Picked in the open thread's timeline (not the room's).
    pub(crate) thread: bool,
    /// The messages picked, in the order they were.
    pub(crate) ids: Vec<String>,
    /// The dialog, once Forward is pressed.
    pub(crate) to: Option<To>,
}

impl Forwarding {
    /// Pick a message, or put it back. False when it could not be picked: there are `MOST`.
    fn toggle(&mut self, id: &str) -> bool {
        match self.ids.iter().position(|i| i == id) {
            Some(at) => drop(self.ids.remove(at)),
            None if self.ids.len() < MOST => self.ids.push(id.to_owned()),
            None => return false,
        }
        true
    }
}

/// The dialog: what is typed, the rooms chosen, and whether its field has been given the
/// keyboard.
#[derive(Default)]
pub(crate) struct To {
    q: String,
    rooms: Vec<OwnedRoomId>,
    focused: bool,
}

/// A room that can be forwarded to: its id, name, what is under the name (its alias, or whose
/// chat it is: never its id), and its avatar.
type Dest = (OwnedRoomId, String, String, Option<OwnedMxcUri>);

impl Maser {
    /// The messages being picked in this timeline (the room's, or the thread's), if any are.
    pub(crate) fn picking(&self) -> Option<&Forwarding> {
        self.forward.as_ref().filter(|f| f.thread == self.in_thread)
    }

    /// Into picking, with this message picked.
    pub(crate) fn start_forward(&mut self, id: &str) {
        self.forward = Some(Forwarding {
            thread: self.in_thread,
            ids: vec![id.to_owned()],
            to: None,
        });
    }

    /// Pick a message, or put it back.
    pub(crate) fn pick_message(&mut self, id: &str) {
        if self.forward.as_mut().is_some_and(|f| !f.toggle(id)) {
            let said = tr("Maximum messages selected").to_owned();
            self.toast = Some((said, false, t() + TOAST));
        }
    }

    /// The smoke hooks: fwdpick:<n> picks (or puts back) the nth newest message, fwdgo opens the
    /// dialog, fwdto:<name> chooses a room there (or puts it back).
    pub(crate) fn forward_hook(&mut self, what: &str, arg: &str) {
        match what {
            "fwdpick" => {
                let nth = arg.parse().unwrap_or(0);
                let msgs = self.items.iter().rev().filter(|i| i.remote());
                if let Some(id) = msgs.map(|i| i.id.clone()).nth(nth) {
                    self.pick_message(&id);
                }
            }
            "fwdgo" => {
                if let Some(f) = &mut self.forward {
                    f.to = Some(To::default());
                }
            }
            _ => {
                let id = self
                    .rooms
                    .iter()
                    .find(|r| r.name == arg)
                    .map(|r| r.id.clone());
                if let (Some(id), Some(to)) =
                    (id, self.forward.as_mut().and_then(|f| f.to.as_mut()))
                {
                    match to.rooms.iter().position(|r| *r == id) {
                        Some(at) => drop(to.rooms.remove(at)),
                        None => to.rooms.push(id),
                    }
                }
            }
        }
    }

    /// In place of the composer while messages are picked: how many, Cancel and Forward. False
    /// when none are being picked here (and nothing was drawn).
    pub(crate) fn forward_bar(&mut self, ui: &mut egui::Ui) -> bool {
        let Some(n) = self.picking().map(|f| f.ids.len()) else {
            return false;
        };
        let icon = self.icon(ui.ctx(), "forward");
        let (mut cancel, mut go) = (false, false);
        // (The designs' bar: 6x around a row as tall as its buttons.)
        let frame = egui::Frame::new()
            .fill(ui.visuals().panel_fill)
            .inner_margin(egui::Margin::symmetric(0, SPACE_6X as i8));
        egui::Panel::bottom(("forward bar", self.in_thread))
            .frame(frame)
            .show(ui, |ui| {
                let row = Vec2::new(ui.available_width(), SPACE_9X);
                ui.allocate_ui_with_layout(row, Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = SPACE_3X;
                    ui.add_space(SPACE_6X);
                    ui.add(egui::Image::new((icon, Vec2::splat(SPACE_6X))).tint(c(ICON_PRIMARY)));
                    ui.label(
                        RichText::new(tf!("{n} selected", n))
                            .size(FONT_SIZE_BODY_MD)
                            .color(c(TEXT_PRIMARY)),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = SPACE_4X;
                        ui.add_space(SPACE_6X);
                        go = ui
                            .add_enabled(n > 0, action(tr("Forward"), Act::Primary))
                            .clicked();
                        cancel = ui.add(action(tr("Cancel"), Act::Secondary)).clicked();
                    });
                });
            });
        // (Esc is the dialog's own while that is open.)
        let dialog = self.forward.as_ref().is_some_and(|f| f.to.is_some());
        if cancel || (!dialog && ui.input(|i| i.key_pressed(egui::Key::Escape))) {
            self.forward = None;
        } else if go && let Some(f) = &mut self.forward {
            f.to = Some(To::default());
        }
        true
    }

    /// Where the picked messages can go, for what is typed: the rooms looked at last (up to
    /// `SUGGESTED`), then the rest by their latest activity. Not the room they are from.
    fn destinations(&self, q: &str) -> (Vec<Dest>, Vec<Dest>) {
        let q = q.trim().to_lowercase();
        let mut rooms: Vec<&RoomSummary> = self
            .rooms
            .iter()
            .filter(|r| r.section != Section::Invite && self.selected.as_ref() != Some(&r.id))
            .filter(|r| {
                q.is_empty()
                    || r.name.to_lowercase().contains(&q)
                    || [&r.alias, &r.dm]
                        .into_iter()
                        .flatten()
                        .any(|a| a.to_lowercase().contains(&q))
            })
            .collect();
        rooms.sort_by_key(|r| std::cmp::Reverse(r.ts));
        let mut recent: Vec<&OwnedRoomId> = vec![];
        for id in self.trail.0.iter().rev() {
            if recent.len() < SUGGESTED && !recent.contains(&id) {
                recent.push(id);
            }
        }
        let dest = |r: &&RoomSummary| -> Dest {
            let under = r.alias.clone().or(r.dm.clone());
            (
                r.id.clone(),
                r.name.clone(),
                under.unwrap_or_default(),
                r.avatar.clone(),
            )
        };
        let suggested = recent
            .iter()
            .filter_map(|id| rooms.iter().find(|r| r.id == **id))
            .map(dest)
            .collect();
        let rest = rooms
            .iter()
            .filter(|r| !recent.contains(&&r.id))
            .map(dest)
            .collect();
        (suggested, rest)
    }

    /// A room chosen, in the dialog's field: a pill of its avatar and name, and a cross. True
    /// when it was clicked (which takes it out).
    fn dest_chip(&mut self, ui: &mut egui::Ui, d: &Dest) -> bool {
        let ink = c(TEXT_ON_SOLID_PRIMARY);
        let name = ui.painter().layout_no_wrap(
            d.1.clone(),
            FontId::new(FONT_SIZE_BODY_SM, crate::text::bold_family()),
            ink,
        );
        let size = Vec2::new(
            SPACE_1X + SPACE_5X + SPACE_1X + name.size().x + SPACE_1X + SPACE_4X + SPACE_1X,
            SPACE_6X,
        );
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &d.1));
        let tex = (d.3.as_ref())
            .and_then(|u| self.tex(ui.ctx(), u.as_str()))
            .map(|t| t.0);
        let close = self.icon(ui.ctx(), "close");
        let p = ui.painter();
        p.rect_filled(rect, rect.height() / 2.0, c(BG_ACTION_PRIMARY_REST));
        let avatar = Rect::from_center_size(
            pos2(rect.left() + SPACE_0_5X + SPACE_5X / 2.0, rect.center().y),
            Vec2::splat(SPACE_5X),
        );
        crate::media::paint_avatar(p, avatar, tex, d.0.as_str(), &d.1);
        p.galley(
            pos2(
                avatar.right() + SPACE_1X,
                rect.center().y - name.size().y / 2.0,
            ),
            name,
            ink,
        );
        egui::Image::from_texture((close, Vec2::splat(SPACE_12X)))
            .tint(ink)
            .paint_at(
                ui,
                Rect::from_center_size(
                    pos2(rect.right() - SPACE_1X - SPACE_2X, rect.center().y),
                    Vec2::splat(SPACE_4X),
                ),
            );
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
    }

    /// A room in the dialog's list: its avatar (a tick once chosen), its name over its address,
    /// and a hairline under. True when it was clicked.
    fn dest_row(&mut self, ui: &mut egui::Ui, d: &Dest, chosen: bool) -> bool {
        let (rect, resp) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), SPACE_14X), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, chosen, &d.1));
        let tex = (d.3.as_ref())
            .and_then(|u| self.tex(ui.ctx(), u.as_str()))
            .map(|t| t.0);
        let tick = self.icon(ui.ctx(), "check");
        let p = ui.painter();
        if resp.hovered() {
            p.rect_filled(rect, RADIUS, c(BG_SUBTLE_SECONDARY));
        }
        let avatar = Rect::from_center_size(
            pos2(rect.left() + SPACE_4X + SPACE_8X / 2.0, rect.center().y),
            Vec2::splat(SPACE_8X),
        );
        if chosen {
            p.circle_filled(avatar.center(), SPACE_8X / 2.0, c(BG_ACCENT_REST));
            egui::Image::from_texture((tick, Vec2::splat(SPACE_12X)))
                .tint(c(ICON_ON_SOLID_PRIMARY))
                .paint_at(
                    ui,
                    Rect::from_center_size(avatar.center(), Vec2::splat(SPACE_6X)),
                );
        } else {
            crate::media::paint_avatar(p, avatar, tex, d.0.as_str(), &d.1);
        }
        let left = avatar.right() + SPACE_3X;
        let width = rect.right() - SPACE_4X - left;
        let line = |text: &str, bold: bool, size: f32, ink: Tok| {
            let mut job = LayoutJob::simple_singleline(
                text.to_owned(),
                FontId::new(
                    size,
                    if bold {
                        crate::text::bold_family()
                    } else {
                        egui::FontFamily::Proportional
                    },
                ),
                c(ink),
            );
            job.wrap = egui::text::TextWrapping::truncate_at_width(width);
            p.layout_job(job)
        };
        let name = line(&d.1, true, FONT_SIZE_BODY_MD, TEXT_PRIMARY);
        let under = (!d.2.is_empty()).then(|| line(&d.2, false, FONT_SIZE_BODY_SM, TEXT_SECONDARY));
        let both = name.size().y + under.as_ref().map_or(0.0, |u| u.size().y);
        let top = rect.center().y - both / 2.0;
        let below = top + name.size().y;
        p.galley(pos2(left, top), name, Color32::PLACEHOLDER);
        if let Some(under) = under {
            p.galley(pos2(left, below), under, Color32::PLACEHOLDER);
        }
        p.hline(
            rect.x_range(),
            rect.bottom(),
            Stroke::new(BORDER_WIDTH_1, c(BG_SUBTLE_SECONDARY)),
        );
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
    }

    /// The rooms the picked messages are to go to: closing or cancelling it goes back to the
    /// picking, as it was.
    pub(crate) fn forward_modal(&mut self, ctx: &egui::Context) {
        let Some(mut to) = self.forward.as_mut().and_then(|f| f.to.take()) else {
            return;
        };
        let (suggested, rest) = self.destinations(&to.q);
        // (Those chosen, as they are known now: one may be filtered out of the lists.)
        let chips: Vec<Dest> = (to.rooms.iter())
            .filter_map(|id| self.rooms.iter().find(|r| r.id == *id))
            .map(|r| {
                (
                    r.id.clone(),
                    r.name.clone(),
                    String::new(),
                    r.avatar.clone(),
                )
            })
            .collect();
        let (mut done, mut toggled) = (None, None);
        let field = egui::Id::unique("forward to");
        let resp = dialog(egui::Id::unique("forward"), ctx).show(ctx, |ui| {
            ui.set_width(WIDE - 2.0 * SPACE_8X);
            ui.horizontal(|ui| {
                ui.label(bold(tr("Forward messages")).size(FONT_SIZE_HEADING_MD));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.icon_button(ui, "close").clicked() {
                        done = Some(false);
                    }
                });
            });
            ui.add_space(SPACE_4X);
            let hint = tr("Search for people or rooms");
            if chips.is_empty() {
                let icon = self.icon(ui.ctx(), "search");
                search(ui, field, icon, &mut to.q, hint);
            } else {
                let focused = ui.memory(|m| m.has_focus(field));
                egui::Frame::new()
                    .corner_radius(SPACE_5X)
                    .inner_margin(egui::Margin::symmetric(SPACE_3X as i8, SPACE_2X as i8))
                    .stroke(Stroke::new(
                        BORDER_WIDTH_1,
                        c(if focused {
                            TEXT_PRIMARY
                        } else {
                            BORDER_INTERACTIVE_SECONDARY
                        }),
                    ))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::splat(SPACE_2X);
                            for d in &chips {
                                if self.dest_chip(ui, d) {
                                    toggled = Some(d.0.clone());
                                }
                            }
                        });
                        ui.add_space(SPACE_1X);
                        ui.add(
                            TextEdit::singleline(&mut to.q)
                                .id(field)
                                .frame(egui::Frame::NONE)
                                .hint_text(RichText::new(hint).color(c(TEXT_SECONDARY)))
                                .desired_width(f32::INFINITY),
                        );
                    });
            }
            if !std::mem::replace(&mut to.focused, true) {
                ui.memory_mut(|m| m.request_focus(field));
            }
            ui.add_space(SPACE_4X);
            egui::ScrollArea::vertical()
                .max_height(5.0 * SPACE_14X + SPACE_8X)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (title, rooms) in [(tr("Suggested"), &suggested), (tr("Chats"), &rest)] {
                        if rooms.is_empty() {
                            continue;
                        }
                        ui.add_space(SPACE_2X);
                        ui.label(bold(title).size(FONT_SIZE_BODY_SM).color(c(TEXT_SECONDARY)));
                        ui.add_space(SPACE_1X);
                        for d in rooms {
                            if self.dest_row(ui, d, to.rooms.contains(&d.0)) {
                                toggled = Some(d.0.clone());
                            }
                        }
                    }
                    if suggested.is_empty() && rest.is_empty() {
                        ui.add_space(SPACE_4X);
                        ui.label(RichText::new(tr("No rooms match")).color(c(TEXT_SECONDARY)));
                    }
                });
            // Two of a width, the one the dialog is for on the right.
            ui.add_space(SPACE_6X);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = SPACE_4X;
                let each = Vec2::new((ui.available_width() - SPACE_4X) / 2.0, SPACE_12X);
                if ui
                    .add(action(tr("Cancel"), Act::Secondary).sized(each))
                    .clicked()
                {
                    done = Some(false);
                }
                let go = action(tr("Forward"), Act::Primary).sized(each);
                if ui.add_enabled(!to.rooms.is_empty(), go).clicked() {
                    done = Some(true);
                }
            });
        });
        // (No more than `MOST_ROOMS`: one more cannot be chosen.)
        if let Some(id) = toggled {
            match to.rooms.iter().position(|r| *r == id) {
                Some(at) => {
                    to.rooms.remove(at);
                }
                None if to.rooms.len() < MOST_ROOMS => {
                    to.rooms.push(id);
                    to.q.clear();
                }
                None => {}
            }
            ctx.memory_mut(|m| m.request_focus(field));
        }
        if resp.should_close() {
            done = done.or(Some(false));
        }
        match (done, self.forward.take()) {
            // Sent on in the order they are in the timeline. To one room: we go there, where they
            // show as they are sent; to several, we are told here.
            (Some(true), Some(mut f)) => {
                let rooms = to.rooms;
                self.within(f.thread, |m| {
                    f.ids
                        .sort_by_key(|id| m.items.iter().position(|i| i.id == *id));
                    if let Some(room) = m.selected.clone() {
                        m.send(Cmd::Forward(room, f.ids, rooms.clone()));
                    }
                });
                match &rooms[..] {
                    [one] => self.open(one.clone()),
                    _ => {
                        let said = tr("Messages forwarded").to_owned();
                        self.toast = Some((said, true, t() + TOAST));
                    }
                }
            }
            (Some(_), f) => self.forward = f,
            (None, f) => {
                self.forward = f;
                if let Some(f) = &mut self.forward {
                    f.to = Some(to);
                }
            }
        }
    }

    /// What was just done (or could not be), for a moment, over the foot of the room's timeline.
    pub(crate) fn toast(&mut self, ui: &egui::Ui, view: Rect) {
        let Some((text, tick, until)) = &self.toast else {
            return;
        };
        let left = until - t();
        if left <= 0.0 {
            self.toast = None;
            return;
        }
        let a = (left / FADE).min(1.0) as f32;
        let ink = c(TEXT_ON_SOLID_PRIMARY).gamma_multiply(a);
        let p = ui.ctx().layer_painter(egui::LayerId::new(
            egui::Order::Tooltip,
            egui::Id::new("toast"),
        ));
        let words = p.layout_no_wrap(
            text.clone(),
            FontId::new(FONT_SIZE_BODY_SM, crate::text::bold_family()),
            ink,
        );
        let mark = if *tick { SPACE_5X + SPACE_2X } else { 0.0 };
        let rect = Rect::from_center_size(
            pos2(view.center().x, view.bottom() - SPACE_3X - SPACE_9X / 2.0),
            Vec2::new(words.size().x + mark + 2.0 * SPACE_4X, SPACE_9X),
        );
        p.rect_filled(
            rect,
            rect.height() / 2.0,
            c(BG_ACTION_PRIMARY_REST).gamma_multiply(a),
        );
        if *tick {
            let icon = self.icon(ui.ctx(), "check");
            p.image(
                icon,
                Rect::from_center_size(
                    pos2(rect.left() + SPACE_4X + SPACE_5X / 2.0, rect.center().y),
                    Vec2::splat(SPACE_5X),
                ),
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                ink,
            );
        }
        p.galley(
            pos2(
                rect.left() + SPACE_4X + mark,
                rect.center().y - words.size().y / 2.0,
            ),
            words,
            ink,
        );
        ui.ctx().request_repaint();
    }
}

#[test]
fn no_more_than_ten_are_picked() {
    let mut f = Forwarding {
        thread: false,
        ids: (0..MOST).map(|n| n.to_string()).collect(),
        to: None,
    };
    assert!(!f.toggle("more"));
    assert_eq!(f.ids.len(), MOST);
    assert!(f.toggle("3") && f.toggle("more"));
    assert!(f.ids.contains(&"more".to_owned()) && !f.ids.contains(&"3".to_owned()));
}
