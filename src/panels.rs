//! The window's layout: room list, room header, call strip, right panel, composer.

use super::*;

impl Maser {
    /// The app icon (assets/icon.png) as a texture, for the login page.
    pub(crate) fn icon_tex(&mut self, ctx: &egui::Context) -> Option<(egui::TextureId, Vec2)> {
        if !self.images.contains_key("icon") {
            let mut img = image::load_from_memory(include_bytes!("../assets/icon.png")).ok()?.to_rgba8();
            for p in img.pixels_mut() { if p.0[0] < 24 && p.0[1] < 24 && p.0[2] < 24 { p.0[3] = 0; } } // black corners -> transparent
            let img = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], &img);
            self.images.insert("icon".into(), Arc::new(img));
        }
        self.tex(ctx, "icon")
    }

    /// Texture for an avatar we have decoded, uploaded on first use.
    /// A Compound icon (assets/icons, white 48 px rasters of the SVGs) in a 32 px round button.
    pub(crate) fn icon(&mut self, ctx: &egui::Context, name: &'static str) -> egui::TextureId {
        self.icons.entry(name).or_insert_with(|| {
            let png: &[u8] = match name {
                "close" => include_bytes!("../assets/icons/close.png"),
                "back" => include_bytes!("../assets/icons/chevron-left.png"),
                "members" => include_bytes!("../assets/icons/user-profile.png"),
                "video-call" => include_bytes!("../assets/icons/video-call.png"),
                "plus" => include_bytes!("../assets/icons/plus.png"),
                "chevron-down" => include_bytes!("../assets/icons/chevron-down.png"),
                "chevron-right" => include_bytes!("../assets/icons/chevron-right.png"),
                "play" => include_bytes!("../assets/icons/play-solid.png"),
                "pause" => include_bytes!("../assets/icons/pause-solid.png"),
                "volume-on" => include_bytes!("../assets/icons/volume-on-solid.png"),
                "volume-off" => include_bytes!("../assets/icons/volume-off-solid.png"),
                "explore" => include_bytes!("../assets/icons/explore.png"),
                "settings" => include_bytes!("../assets/icons/settings.png"),
                "threads" => include_bytes!("../assets/icons/threads.png"),
                "home" => include_bytes!("../assets/icons/home-solid.png"),
                "info" => include_bytes!("../assets/icons/info.png"),
                "files" => include_bytes!("../assets/icons/files.png"),
                "user-add" => include_bytes!("../assets/icons/user-add.png"),
                "document" => include_bytes!("../assets/icons/document.png"),
                "download" => include_bytes!("../assets/icons/download.png"),
                _ => include_bytes!("../assets/icons/send-solid.png"),
            };
            let img = image::load_from_memory(png).expect("icon").to_rgba8();
            let img = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], &img);
            ctx.load_texture(name, img, egui::TextureOptions::LINEAR)
        }).id()
    }

    /// A Compound icon in a 32 px round button.
    pub(crate) fn icon_button(&mut self, ui: &mut egui::Ui, name: &'static str) -> egui::Response {
        let tex = self.icon(ui.ctx(), name);
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
        let v = ui.style().interact(&resp);
        ui.painter().circle_filled(rect.center(), 16.0, if resp.hovered() { v.bg_fill } else { ui.visuals().faint_bg_color });
        egui::Image::from_texture((tex, Vec2::splat(48.0))).tint(v.text_color()).paint_at(ui, egui::Rect::from_center_size(rect.center(), Vec2::splat(20.0)));
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    /// A header row of at least HEADER height from the panel's top, with a full-width hairline
    /// under it. Both the room header and the members header use it, so the lines coincide.
    pub(crate) fn header(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) -> f32 {
        let top = ui.clip_rect().top();
        let h = HEADER - (ui.cursor().top() - top) - 8.0;
        let inner = ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), h), Layout::left_to_right(Align::Center), add).response.rect;
        // A header grown past HEADER (an expanded topic) keeps a grid unit under its content.
        let y = if inner.bottom() > top + HEADER - 8.0 { inner.bottom() + 8.0 } else { top + HEADER - 1.0 };
        ui.painter().hline(ui.clip_rect().x_range(), y, ui.visuals().widgets.noninteractive.bg_stroke);
        ui.add_space((y - ui.cursor().top()).max(0.0)); // from the cursor, which is an item spacing past `inner`
        y
    }

    pub(crate) fn call(&mut self, id: OwnedRoomId) {
        self.call = Some(rtc::CallState { status: "Joining…".into(), ..Default::default() });
        self.send(Cmd::Call(id));
    }

    /// The call strip under the room header: status, who is in, video tiles, mute and hang up.
    pub(crate) fn call_bar(&mut self, ui: &mut egui::Ui) {
        let Some(call) = self.call.clone() else { self.call_frames.clear(); self.call_tex.clear(); self.call_tile_h.clear(); return };
        // Resizable at its bottom edge; the tiles fill whatever height it has.
        let panel = egui::Panel::top("call").resizable(true).default_size(320.0).min_size(60.0).frame(egui::Frame::NONE.inner_margin(8).fill(c(0x26282d))).show_separator_line(false).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(bold(&call.status));
                if !call.participants.is_empty() { ui.label(RichText::new(call.participants.join(", ")).color(c(TEXT_SECONDARY))); }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if call.ended {
                        if self.icon_button(ui, "close").clicked() { self.call = None; }
                    } else {
                        if ui.button("Hang up").clicked() { self.send(Cmd::Hangup); self.call = None; }
                        if ui.button(if call.muted { "Unmute" } else { "Mute" }).clicked() { self.send(Cmd::Mute(!call.muted)); if let Some(c) = &mut self.call { c.muted = !call.muted; } }
                        if ui.button(if call.video_muted { "Video on" } else { "Video off" }).clicked() { self.send(Cmd::Video(!call.video_muted)); if let Some(c) = &mut self.call { c.video_muted = !call.video_muted; } }
                    }
                });
            });
            // The panel is as tall as its content, so claim the height it was given (its default,
            // or where the handle was dragged to) whether or not tiles fill it yet.
            let fill = |ui: &mut egui::Ui| { ui.allocate_space(ui.available_size()); };
            if call.ended || self.call_frames.is_empty() { return fill(ui) }
            // Tiles: our preview first, then peers, in the grid whose tiles come out widest for the
            // space (every column count tried, aspect kept); textures re-upload when a frame landed.
            let mut ids: Vec<String> = self.call_frames.keys().cloned().collect();
            ids.sort_by_key(|id| (id != "you", id.clone()));
            let (n, gap, label_h) = (ids.len(), 8.0, 16.0);
            let aspect = { let s = self.call_frames[&ids[0]].size; s[0] as f32 / s[1].max(1) as f32 };
            let avail = ui.available_size();
            let (mut cols, mut tw) = (1, 0.0f32);
            for cands in 1..=n {
                let rows = n.div_ceil(cands) as f32;
                let w = ((avail.x - gap * (cands - 1) as f32) / cands as f32).min((avail.y - (label_h + gap) * rows) / rows * aspect);
                if w > tw { (cols, tw) = (cands, w); }
            }
            let th = tw / aspect;
            let grid_w = cols as f32 * tw + gap * (cols - 1) as f32;
            // Tell the call how big each peer is drawn, so it subscribes a fitting layer.
            let ppp = ui.ctx().pixels_per_point();
            for id in ids.iter().filter(|id| *id != "you") {
                let h = (th * ppp) as u32;
                if self.call_tile_h.get(id) != Some(&h) { self.call_tile_h.insert(id.clone(), h); self.send(Cmd::Tile(id.clone(), (tw * ppp) as u32, h)); }
            }
            for row in ids.chunks(cols) {
                ui.horizontal(|ui| {
                    ui.add_space(((avail.x - grid_w) / 2.0).max(0.0));
                    for id in row {
                        let img = self.call_frames[id].clone();
                        let stamp = Arc::as_ptr(&img) as usize;
                        let tex = self.call_tex.entry(id.clone()).or_insert_with(|| (ui.ctx().load_texture(format!("call:{id}"), (*img).clone(), egui::TextureOptions::LINEAR), stamp));
                        if tex.1 != stamp { tex.0.set((*img).clone(), egui::TextureOptions::LINEAR); tex.1 = stamp; }
                        ui.vertical(|ui| {
                            ui.set_width(tw);
                            ui.add(egui::Image::from_texture((tex.0.id(), Vec2::new(tw, th))).corner_radius(6.0));
                            ui.add(Label::new(RichText::new(if id == "you" { "you" } else { id.rsplit_once(':').map_or(id.as_str(), |(u, _)| u) }).size(11.0).color(c(TEXT_SECONDARY))).truncate());
                        });
                    }
                });
            }
            ui.ctx().request_repaint_after(Duration::from_millis(66)); // frames arrive off the UI thread
            fill(ui);
        });
        // The timeline now starts under the call panel: the stuck day pill straddles that edge.
        self.hairline = panel.response.rect.bottom();
    }

    pub(crate) fn right_panel(&mut self, ui: &mut egui::Ui) {
        if self.panel == Panel::None { return; }
        let right_max = (ui.available_width() - Self::CENTRE_MIN).max(160.0);
        let right = egui::Panel::right(("right", self.selected.as_ref().map(|r| r.to_string()))).default_size(self.layout.right.unwrap_or(260.0)).min_size(160.0).max_size(right_max).show(ui, |ui| {
            match self.panel.clone() {
                Panel::None => {}
                Panel::Threads => {
                    Self::header(ui, |ui| {
                        ui.label(bold("Threads"));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| if self.icon_button(ui, "close").clicked() { self.panel = Panel::None; });
                    });
                    ui.add_space(8.0);
                    match self.threads.clone() {
                        None => { ui.spinner(); }
                        Some(rows) if rows.is_empty() => { ui.label(RichText::new("No threads in this room yet. Start one from a message's menu.").color(c(TEXT_SECONDARY))); }
                        Some(rows) => { egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| for t in &rows {
                            let row = ui.scope_builder(egui::UiBuilder::new().sense(Sense::click()), |ui| ui.horizontal(|ui| {
                                ui.set_width(ui.available_width());
                                ui.vertical(|ui| {
                                    ui.set_max_width(ui.available_width() - 32.0);
                                    let name = if t.unread > 0 { bold(&t.name) } else { RichText::new(&t.name) };
                                    ui.add(Label::new(name.size(14.0)).truncate().selectable(false));
                                    let what = format!("{} {} · {}", t.replies, if t.replies == 1 { "reply" } else { "replies" }, brief(t.ts));
                                    ui.add(Label::new(RichText::new(what).size(11.0).color(c(TEXT_SECONDARY))).truncate().selectable(false));
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| thread_badge(ui, t));
                            })).response.on_hover_cursor(egui::CursorIcon::PointingHand);
                            if row.clicked() { self.open_thread(t.root.clone()); }
                            ui.add_space(8.0);
                        }); }
                    }
                }
                Panel::Thread => {
                    let back = self.thread.as_ref().map_or(Panel::None, |t| t.back.clone());
                    let bottom = Self::header(ui, |ui| {
                        // Back to what the panel showed before the thread, when it showed anything.
                        if back != Panel::None && self.icon_button(ui, "back").clicked() { self.close_thread(back.clone()); }
                        ui.label(bold("Thread"));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| if self.icon_button(ui, "close").clicked() { self.close_thread(Panel::None); });
                    });
                    self.within(true, |m| {
                        m.hairline = bottom;
                        m.composer(ui);
                        egui::CentralPanel::default().show(ui, |ui| m.timeline(ui));
                    });
                }
                Panel::Member(m) => {
                    Self::header(ui, |ui| {
                        if self.icon_button(ui, "back").clicked() { self.panel = Panel::Members; }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| if self.icon_button(ui, "close").clicked() { self.panel = Panel::None; });
                    });
                    let (room, user) = (self.selected.clone(), m.id.parse::<OwnedUserId>().ok());
                    if self.power_asked != m.id && let (Some(room), Some(user)) = (room.clone(), user.clone()) {
                        (self.power, self.custom_level, self.power_asked) = (None, None, m.id.clone());
                        self.send(Cmd::Power(room, user));
                    }
                    let power = self.power.clone().filter(|p| p.user == m.id);
                    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| ui.vertical_centered(|ui| {
                        ui.add_space(24.0);
                        // The avatar fills the panel (less three grid units a side), up to 256 px.
                        let size = (ui.available_width() - 48.0).clamp(64.0, 256.0);
                        if self.big_avatar(ui, m.avatar.as_ref(), &m.id, &m.name, size).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && let Some(u) = &m.avatar {
                            self.open_lightbox(u.as_str(), MediaSource::Plain(u.clone()));
                        }
                        ui.add_space(8.0);
                        ui.label(bold(&m.name).size(16.0));
                        ui.label(RichText::new(&m.id).size(12.0).color(c(TEXT_SECONDARY)));
                        let (Some(room), Some(user)) = (room, user) else { return };
                        if let Some(p) = &power {
                            ui.add_space(8.0);
                            if p.promote {
                                // Levels above our own cannot be given.
                                egui::ComboBox::from_id_salt("power").selected_text(role(p.level)).show_ui(ui, |ui| {
                                    for l in [150, 100, 50, 0] {
                                        if ui.add_enabled(l <= p.mine, egui::Button::selectable(l == p.level, role(l))).clicked() && l != p.level {
                                            self.dialog_err = None;
                                            self.send(Cmd::Rooms(RoomCmd::Level(room.clone(), user.clone(), l)));
                                        }
                                    }
                                    if ui.selectable_label(self.custom_level.is_some(), "Custom…").clicked() { self.custom_level = Some(if p.level == i64::MAX { 0 } else { p.level }); }
                                });
                                if let Some(mut l) = self.custom_level {
                                    ui.allocate_ui_with_layout(Vec2::new(140.0, 24.0), Layout::left_to_right(Align::Center), |ui| {
                                        ui.add(egui::DragValue::new(&mut l).range(-1000..=p.mine.min(1000)));
                                        self.custom_level = Some(l);
                                        if ui.button("Set level").clicked() { self.dialog_err = None; self.send(Cmd::Rooms(RoomCmd::Level(room.clone(), user.clone(), l))); }
                                    });
                                }
                            } else {
                                ui.label(RichText::new(role(p.level)).color(c(TEXT_SECONDARY)));
                            }
                        }
                        ui.add_space(12.0);
                        if self.acting.as_ref() != Some(&user) && ui.button("Message").on_hover_text("Open a chat with them").clicked() { self.dialog_err = None; self.send(Cmd::Rooms(RoomCmd::StartDm(vec![user.clone()]))); }
                        if let Some(p) = &power {
                            if p.kick && ui.button(RichText::new("Remove from room").color(c(CRITICAL))).clicked() { self.moderate = Some((false, user.clone(), String::new())); }
                            if p.ban && ui.button(RichText::new("Ban from room").color(c(CRITICAL))).clicked() { self.moderate = Some((true, user.clone(), String::new())); }
                        }
                        if self.dialog.is_none() && let Some(e) = &self.dialog_err { ui.add_space(4.0); ui.label(RichText::new(e).color(c(CRITICAL))); }
                    }));
                }
                Panel::Members => {
                    Self::header(ui, |ui| {
                        ui.label(bold(format!("Members ({})", self.members.len())));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if self.icon_button(ui, "close").clicked() { self.panel = Panel::None; }
                        });
                    });
                    let room = self.selected.clone();
                    ui.add_space(8.0);
                    // The filter, with inviting people to its right.
                    ui.horizontal(|ui| ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.icon_button(ui, "user-add").on_hover_text("Invite people").clicked() && let Some(room) = self.selected.clone() { self.show_dialog(Dialog::Invite(room, Picker::default())); }
                        ui.add(TextEdit::singleline(&mut self.member_filter).margin(egui::Margin::symmetric(8, 6)).hint_text("Filter members").desired_width(ui.available_width()));
                    }));
                    ui.add_space(4.0);
                    // ponytail: linear scan of ids + names per frame; index it if 7k members ever show up slow.
                    let q = self.member_filter.to_lowercase();
                    let shown: Vec<usize> = (0..self.members.len()).filter(|&i| q.is_empty() || { let m = &self.members[i]; m.name.to_lowercase().contains(&q) || m.id.to_lowercase().contains(&q) }).collect();
                    // Virtual list: only the visible rows are laid out; they resolve their profile as they appear.
                    egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, MEMBER_ROW, shown.len(), |ui, range| {
                        for idx in range {
                            let m = self.members[shown[idx]].clone();
                            if let Some(u) = &m.avatar && !self.images.contains_key(u.as_str()) { self.send(Cmd::Avatar(u.clone())); }
                            if !m.resolved && let (Some(room), Ok(uid)) = (&room, <&UserId>::try_from(m.id.as_str())) {
                                self.send(Cmd::Profile(room.clone(), uid.to_owned()));
                            }
                            // The whole row opens the member's info.
                            let row = ui.horizontal(|ui| {
                                ui.set_height(MEMBER_ROW);
                                ui.set_width(ui.available_width());
                                self.member_avatar(ui, &m, 32.0);
                                ui.vertical(|ui| {
                                    ui.add(Label::new(RichText::new(&m.name).size(14.0)).truncate().selectable(false));
                                    ui.add(Label::new(RichText::new(&m.id).size(11.0).color(c(TEXT_SECONDARY))).truncate().selectable(false));
                                });
                            }).response.interact(Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                            if row.clicked() { self.panel = Panel::Member(m.clone()); }
                        }
                    });
                }
            }
        }).response.rect.width();
        self.layout.right = Some(right);
    }

    pub(crate) const CENTRE_MIN: f32 = 200.0; // the room header and timeline never get narrower than this

    pub(crate) fn main(&mut self, ui: &mut egui::Ui) {
        let right = if self.panel == Panel::None { 0.0 } else { self.layout.right.unwrap_or(260.0) };
        let left_max = (ui.available_width() - right - Self::CENTRE_MIN).max(200.0);
        self.space_panel(ui);
        self.room_list(ui, left_max);
        self.right_panel(ui);
        self.composer(ui);
        let room = self.selected.as_ref().and_then(|id| self.rooms.iter().find(|r| &r.id == id)).cloned();
        egui::Panel::top("header").frame(egui::Frame::NONE.inner_margin(egui::Margin { left: 8, right: 8, top: 8, bottom: 0 }).fill(ui.visuals().panel_fill)).show_separator_line(false).show(ui, |ui| self.hairline = Self::header(ui, |ui| {
                match &room {
                    Some(r) => {
                        // In the timeline's columns: the avatar over its avatars, name and topic over its message bodies.
                        let (indent, gap) = columns(false);
                        ui.add_space(indent);
                        self.avatar(ui, r.avatar.as_ref(), r.id.as_str(), &r.name, AVATAR);
                        ui.add_space(gap - ui.spacing().item_spacing.x);
                        let topic = self.topic.clone().filter(|(t, _)| !t.trim().is_empty());
                        ui.vertical(|ui| {
                            ui.set_max_width(ui.available_width() - (4.0 * 40.0 + 16.0)); // room for the four buttons and a gap before them, so the topic truncates (or wraps) short of them
                            // The column fills the row's height, so without a topic centre the name by hand.
                            if topic.is_none() { ui.add_space((ui.available_height() - ui.fonts_mut(|f| f.row_height(&FontId::proportional(16.0)))).max(0.0) / 2.0); }
                            ui.add(Label::new(bold(&r.name).size(16.0)).truncate());
                            if let Some((plain, html)) = topic {
                                let text = match html { Some(h) => rich(&h, "", 12.0, c(TEXT_SECONDARY)), None => Text::plain(&plain, 12.0, c(TEXT_SECONDARY)) };
                                // ponytail: collapsed = one truncated line; click (not on a link) toggles the full topic
                                let (resp, opened) = text.show(ui, !self.topic_open, Sense::click());
                                if resp.clicked() && !opened { self.topic_open = !self.topic_open; }
                            }
                        });
                    }
                    None if self.restoring || self.restore_room.is_some() => {}
                    None => { ui.label(RichText::new("Pick a room").color(c(TEXT_SECONDARY))); }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.icon_button(ui, "members").clicked() && let Some(id) = self.selected.clone() {
                        self.panel = if self.panel == Panel::Members { Panel::None } else { self.send(Cmd::Members(id)); Panel::Members };
                    }
                    if room.is_some() && self.icon_button(ui, "threads").on_hover_text("Threads").clicked() { self.toggle_threads(); }
                    if room.is_some() && self.call.as_ref().is_none_or(|c| c.ended) && self.icon_button(ui, "video-call").clicked() && let Some(id) = self.selected.clone() { self.call(id); }
                    if room.is_some() && self.icon_button(ui, "settings").on_hover_text("Room settings").clicked() { self.room_settings(); }
                });
        }));
        self.call_bar(ui);
        egui::CentralPanel::default().show(ui, |ui| self.timeline(ui));
    }
}

/// A thread's missed notifications (a green count) or, merely unread, a grey dot. In a
/// right-to-left layout: it takes its place at the right.
pub(crate) fn thread_badge(ui: &mut egui::Ui, t: &ThreadRow) {
    if t.notifs > 0 {
        let count = ui.painter().layout_no_wrap(t.notifs.to_string(), FontId::proportional(10.0), Color32::WHITE);
        let (b, _) = ui.allocate_exact_size(Vec2::new((count.size().x + 8.0).max(16.0), 16.0), Sense::hover());
        ui.painter().rect_filled(b, 8.0, c(ACCENT));
        ui.painter().galley(b.center() - count.size() / 2.0, count, Color32::PLACEHOLDER);
    } else if t.unread > 0 {
        let (b, _) = ui.allocate_exact_size(Vec2::new(16.0, 16.0), Sense::hover());
        ui.painter().circle_filled(b.center(), 3.5, c(TEXT_SECONDARY));
    }
}
