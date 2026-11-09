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
                "explore" => include_bytes!("../assets/icons/explore.png"),
                "settings" => include_bytes!("../assets/icons/settings.png"),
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
        let right = egui::Panel::right("right").default_size(self.layout.right.unwrap_or(260.0)).min_size(160.0).max_size(right_max).show(ui, |ui| {
            match self.panel.clone() {
                Panel::None => {}
                Panel::Member(m) => {
                    Self::header(ui, |ui| {
                        if self.icon_button(ui, "back").clicked() { self.panel = Panel::Members; }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| if self.icon_button(ui, "close").clicked() { self.panel = Panel::None; });
                    });
                    ui.vertical_centered(|ui| {
                        ui.add_space(24.0);
                        if self.avatar(ui, m.avatar.as_ref(), &m.id, &m.name, 96.0).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && let Some(u) = &m.avatar {
                            self.open_lightbox(u.as_str(), MediaSource::Plain(u.clone()));
                        }
                        ui.add_space(8.0);
                        ui.label(bold(&m.name).size(16.0));
                        ui.label(RichText::new(&m.id).size(12.0).color(c(TEXT_SECONDARY)));
                    });
                }
                Panel::Members => {
                    Self::header(ui, |ui| {
                        ui.label(bold(format!("Members ({})", self.members.len())));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if self.icon_button(ui, "close").clicked() { self.panel = Panel::None; }
                            if self.icon_button(ui, "user-add").on_hover_text("Invite people").clicked() && let Some(room) = self.selected.clone() { self.show_dialog(Dialog::Invite(room, Picker::default())); }
                        });
                    });
                    let room = self.selected.clone();
                    ui.add_space(8.0);
                    ui.add(TextEdit::singleline(&mut self.member_filter).margin(egui::Margin::symmetric(8, 6)).hint_text("Filter members").desired_width(f32::INFINITY));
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
                            ui.horizontal(|ui| {
                                ui.set_height(MEMBER_ROW);
                                self.member_avatar(ui, &m, 32.0);
                                ui.vertical(|ui| {
                                    ui.add(Label::new(RichText::new(&m.name).size(14.0)).truncate());
                                    ui.add(Label::new(RichText::new(&m.id).size(11.0).color(c(TEXT_SECONDARY))).truncate());
                                });
                            });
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
        let left = egui::Panel::left("rooms").default_size(self.layout.left.unwrap_or(300.0)).min_size(200.0).max_size(left_max).show(ui, |ui| {
            // ponytail: "All chats" until spaces exist; then the selected space's avatar and name.
            Self::header(ui, |ui| {
                ui.label(bold("All chats").size(16.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let plus = self.icon_button(ui, "plus").on_hover_text("New chat or room");
                    egui::Popup::menu(&plus).show(|ui| {
                        if ui.button("Start a chat").clicked() { self.show_dialog(Dialog::Dm(Picker::default())); }
                        if ui.button("Create a room").clicked() { self.show_dialog(Dialog::Create(RoomForm::default(), Picker::default())); }
                    });
                    if self.icon_button(ui, "explore").on_hover_text("Explore rooms").clicked() { self.show_dialog(Dialog::Directory(String::new(), None)); }
                });
            });
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.add_space(8.0);
                let rooms = self.rooms.clone();
                for r in &rooms {
                    let sel = self.selected.as_ref() == Some(&r.id);
                    // Background goes in a placeholder shape and is sized from the row's final rect:
                    // `max_rect` inside a scroll area is everything below, not the row.
                    let bg = ui.painter().add(egui::Shape::Noop);
                    let resp = ui.scope_builder(egui::UiBuilder::new().sense(Sense::click()), |ui| {
                        // Fixed-height row (a nested layout would otherwise take the whole scroll area);
                        // badge first (right to left) so the text column truncates to what is left.
                        ui.allocate_ui_with_layout(Vec2::new(ui.available_width() - 8.0, 40.0), Layout::right_to_left(Align::Center), |ui| {
                            // Right column: when the previewed message was sent, over the unread badge.
                            let when = ui.painter().layout_no_wrap(if r.at > 0 { brief(r.at) } else { String::new() }, FontId::proportional(11.0), c(TEXT_SECONDARY));
                            let count = ui.painter().layout_no_wrap(if r.unread > 0 { r.unread.to_string() } else { String::new() }, FontId::proportional(11.0), Color32::WHITE);
                            let badge = Vec2::new((count.size().x + 10.0).max(18.0), 18.0);
                            let (side, _) = ui.allocate_exact_size(Vec2::new(when.size().x.max(if r.unread > 0 { badge.x } else { 0.0 }), 40.0), Sense::hover());
                            ui.painter().galley(pos2(side.right() - when.size().x, side.top() + 2.0), when, Color32::PLACEHOLDER);
                            if r.unread > 0 {
                                let b = Rect::from_min_size(pos2(side.right() - badge.x, side.bottom() - badge.y), badge);
                                ui.painter().rect_filled(b, 9.0, c(ACCENT));
                                ui.painter().galley(b.center() - count.size() / 2.0, count, Color32::PLACEHOLDER);
                            }
                            ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 40.0), Layout::left_to_right(Align::Center), |ui| {
                                self.avatar(ui, r.avatar.as_ref(), r.id.as_str(), &r.name, 40.0);
                                ui.vertical(|ui| {
                                    ui.set_max_width(ui.available_width());
                                    ui.add(Label::new(bold(&r.name)).truncate().selectable(false));
                                    ui.add(Label::new(plain_job(r.preview.as_deref().unwrap_or(""), 12.0, c(TEXT_SECONDARY))).truncate().selectable(false));
                                });
                            });
                        });
                    }).response;
                    if sel || resp.hovered() {
                        let colour = if sel { c(SELECTED) } else { Color32::from_white_alpha(8) };
                        ui.painter().set(bg, egui::Shape::rect_filled(resp.rect.expand2(Vec2::new(4.0, 4.0)), 8.0, colour));
                    }
                    if resp.clicked() { self.open(r.id.clone()); }
                    ui.add_space(8.0);
                }
            });
        }).response.rect.width();
        self.layout.left = Some(left);
        self.right_panel(ui);
        self.composer(ui);
        let room = self.selected.as_ref().and_then(|id| self.rooms.iter().find(|r| &r.id == id)).cloned();
        egui::Panel::top("header").frame(egui::Frame::NONE.inner_margin(egui::Margin { left: 8, right: 8, top: 8, bottom: 0 }).fill(ui.visuals().panel_fill)).show_separator_line(false).show(ui, |ui| self.hairline = Self::header(ui, |ui| {
                match &room {
                    Some(r) => {
                        self.avatar(ui, r.avatar.as_ref(), r.id.as_str(), &r.name, 32.0);
                        let topic = self.topic.clone().filter(|(t, _)| !t.trim().is_empty());
                        ui.vertical(|ui| {
                            ui.set_max_width(ui.available_width() - 48.0); // room for the members button
                            // The column fills the row's height, so without a topic centre the name by hand.
                            if topic.is_none() { ui.add_space((ui.available_height() - ui.fonts_mut(|f| f.row_height(&FontId::proportional(16.0)))).max(0.0) / 2.0); }
                            ui.label(bold(&r.name).size(16.0));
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
                        self.panel = if self.panel == Panel::None { self.send(Cmd::Members(id)); Panel::Members } else { Panel::None };
                    }
                    if room.is_some() && self.call.as_ref().is_none_or(|c| c.ended) && self.icon_button(ui, "video-call").clicked() && let Some(id) = self.selected.clone() { self.call(id); }
                    if room.is_some() && self.icon_button(ui, "settings").on_hover_text("Room settings").clicked() { self.room_settings(); }
                });
        }));
        self.call_bar(ui);
        egui::CentralPanel::default().show(ui, |ui| self.timeline(ui));
    }
}
