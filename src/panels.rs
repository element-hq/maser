//! The window's layout: room list, room header, call strip, right panel, composer.

use super::*;

impl Maser {
    /// The app icon (assets/icon.png) as a texture, for the login page.
    pub(crate) fn icon_tex(&mut self, ctx: &egui::Context) -> Option<(egui::TextureId, Vec2)> {
        if !self.images.contains_key("icon") {
            let mut img = image::load_from_memory(include_bytes!("../assets/icon.png"))
                .ok()?
                .to_rgba8();
            for p in img.pixels_mut() {
                if p.0[0] < 24 && p.0[1] < 24 && p.0[2] < 24 {
                    p.0[3] = 0;
                }
            } // black corners -> transparent
            let img = egui::ColorImage::from_rgba_unmultiplied(
                [img.width() as usize, img.height() as usize],
                &img,
            );
            self.images.insert("icon".into(), Arc::new(img));
        }
        self.tex(ctx, "icon")
    }

    /// Texture for an avatar we have decoded, uploaded on first use.
    /// A Compound icon (assets/icons, white 48 px rasters of the SVGs) in a 32 px round button.
    pub(crate) fn icon(&mut self, ctx: &egui::Context, name: &'static str) -> egui::TextureId {
        self.icons
            .entry(name)
            .or_insert_with(|| {
                let png: &[u8] = match name {
                    "close" => include_bytes!("../assets/icons/close.png"),
                    "forward" => include_bytes!("../assets/icons/forward.png"),
                    "check" => include_bytes!("../assets/icons/check.png"),
                    "react" => include_bytes!("../assets/icons/reaction-add.png"),
                    "reply" => include_bytes!("../assets/icons/reply.png"),
                    "retry" => include_bytes!("../assets/icons/restart.png"),
                    "translate" => include_bytes!("../assets/icons/translate.png"),
                    "edit" => include_bytes!("../assets/icons/edit.png"),
                    "more" => include_bytes!("../assets/icons/overflow-horizontal.png"),
                    "back" => include_bytes!("../assets/icons/chevron-left.png"),
                    "members" => include_bytes!("../assets/icons/user-profile.png"),
                    "video-call" => include_bytes!("../assets/icons/video-call.png"),
                    "video-call-solid" => include_bytes!("../assets/icons/video-call-solid.png"),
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
                    "search" => include_bytes!("../assets/icons/search.png"),
                    "theme" => include_bytes!("../assets/icons/theme.png"),
                    "files" => include_bytes!("../assets/icons/files.png"),
                    "user-add" => include_bytes!("../assets/icons/user-add.png"),
                    "document" => include_bytes!("../assets/icons/document.png"),
                    "download" => include_bytes!("../assets/icons/download.png"),
                    "verified" => include_bytes!("../assets/icons/verified.png"),
                    "invisible" => include_bytes!("../assets/icons/invisible.png"),
                    "error" => include_bytes!("../assets/icons/error-solid.png"),
                    "bold" => include_bytes!("../assets/icons/bold.png"),
                    "italic" => include_bytes!("../assets/icons/italic.png"),
                    "underline" => include_bytes!("../assets/icons/underline.png"),
                    "strikethrough" => include_bytes!("../assets/icons/strikethrough.png"),
                    "inline-code" => include_bytes!("../assets/icons/inline-code.png"),
                    "code" => include_bytes!("../assets/icons/code.png"),
                    "list-bulleted" => include_bytes!("../assets/icons/list-bulleted.png"),
                    "list-numbered" => include_bytes!("../assets/icons/list-numbered.png"),
                    "indent-increase" => include_bytes!("../assets/icons/indent-increase.png"),
                    "indent-decrease" => include_bytes!("../assets/icons/indent-decrease.png"),
                    "quote" => include_bytes!("../assets/icons/quote.png"),
                    "link" => include_bytes!("../assets/icons/link.png"),
                    "text-formatting" => include_bytes!("../assets/icons/text-formatting.png"),
                    _ => include_bytes!("../assets/icons/send-solid.png"),
                };
                let img = image::load_from_memory(png).expect("icon").to_rgba8();
                let img = egui::ColorImage::from_rgba_unmultiplied(
                    [img.width() as usize, img.height() as usize],
                    &img,
                );
                ctx.load_texture(name, img, MIPPED)
            })
            .id()
    }

    /// The mark of an invisible chat (a hadron room), as Element Tachyon has it beside the room's
    /// name: an eye struck through.
    pub(crate) fn invisible_mark(&mut self, ui: &mut egui::Ui, size: f32) {
        let tex = self.icon(ui.ctx(), "invisible");
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
        egui::Image::from_texture((tex, Vec2::splat(SPACE_12X)))
            .tint(c(TEXT_SECONDARY))
            .paint_at(ui, rect);
        resp.on_hover_text(tr("Invisible chat"));
    }

    /// How a room is encrypted, for its info: a title and what it means.
    fn encryption(&self, r: &RoomSummary) -> (String, &'static str) {
        // A mixnet account whose transport carries rooms itself has no MLS in them.
        let group = self.accounts.iter().any(|a| {
            r.who.contains(&a.user) && a.transport.pigeonhole.as_ref().is_some_and(|p| p.rooms)
        });
        match (r.hadron, group) {
            (true, true) => (
                tr("Encrypted (Pigeonhole)").into(),
                tr(
                    "An invisible chat: a Katzenpost Pigeonhole group of its own, which the \
                     mixnet encrypts between its members' devices (no MLS). No server sees it.",
                ),
            ),
            (true, false) => (
                tf!(
                    "Encrypted (Hadron, {suite})",
                    suite = transport::KEY_AGREEMENT
                ),
                match cfg!(feature = "pq") {
                    true => tr(
                        "An invisible chat: messages are end-to-end encrypted with MLS between \
                         the members' devices, using X-Wing key agreement. No server sees it.",
                    ),
                    false => tr(
                        "An invisible chat: messages are end-to-end encrypted with MLS between \
                         the members' devices, using X25519 key agreement. No server sees it.",
                    ),
                },
            ),
            (false, _) if r.encrypted => (
                tr("Encrypted").into(),
                tr("Messages in this room are end-to-end encrypted."),
            ),
            _ => (tr("Not encrypted").into(), ""),
        }
    }

    /// A Compound icon in a 32 px round button.
    pub(crate) fn icon_button(&mut self, ui: &mut egui::Ui, name: &'static str) -> egui::Response {
        let tex = self.icon(ui.ctx(), name);
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(SPACE_8X), Sense::click());
        // (Its name, for a screen reader: the icon says nothing to it.)
        let enabled = ui.is_enabled();
        resp.widget_info(|| {
            let label = match name {
                "close" => tr("Close"),
                "react" => tr("Emoji"),
                "reply" => tr("Reply"),
                "edit" => tr("Edit"),
                "more" => tr("More"),
                "back" => tr("Back"),
                "members" => tr("Members"),
                "video-call" => tr("Video call"),
                "plus" => tr("Add"),
                "explore" => tr("Explore rooms"),
                "settings" => tr("Settings"),
                "threads" => tr("Threads"),
                "info" => tr("Room info"),
                "search" => tr("Search"),
                "translate" => tr("Translate"),
                "user-add" => tr("Invite"),
                "download" => tr("Download"),
                "send" => tr("Send"),
                "play" => tr("Play"),
                "pause" => tr("Pause"),
                other => other,
            };
            egui::WidgetInfo::labeled(egui::Role::Button, enabled, label)
        });
        let v = ui.style().interact(&resp);
        ui.painter().circle_filled(
            rect.center(),
            16.0,
            if resp.hovered() {
                v.bg_fill
            } else {
                ui.visuals().faint_bg_color
            },
        );
        egui::Image::from_texture((tex, Vec2::splat(SPACE_12X)))
            .tint(v.text_color())
            .paint_at(
                ui,
                egui::Rect::from_center_size(rect.center(), Vec2::splat(SPACE_5X)),
            );
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    /// A header row of at least HEADER height from the panel's top, with a full-width hairline
    /// under it. Both the room header and the members header use it, so the lines coincide.
    pub(crate) fn header(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) -> f32 {
        let top = ui.clip_rect().top();
        // As much room under the content as the panel's margin leaves over it: it sits at the
        // middle of HEADER.
        let pad = ui.cursor().top() - top;
        let h = HEADER - 2.0 * pad;
        let inner = ui
            .allocate_ui_with_layout(
                Vec2::new(ui.available_width(), h),
                Layout::left_to_right(Align::Center),
                add,
            )
            .response
            .rect;
        // A header grown past HEADER (an expanded topic) keeps a grid unit under its content.
        let y = if inner.bottom() > top + HEADER - pad {
            inner.bottom() + SPACE_2X
        } else {
            top + HEADER - 1.0
        };
        ui.painter().hline(
            ui.clip_rect().x_range(),
            y,
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
        // from the cursor, which is an item spacing past `inner`
        ui.add_space((y - ui.cursor().top()).max(0.0));
        y
    }

    pub(crate) fn call(&mut self, id: OwnedRoomId) {
        let Some(calls) = rtc::calls() else { return };
        self.ringback(&id);
        (self.call, self.call_room) = (
            Some(rtc::CallState {
                status: tr("Joining…").into(),
                ..Default::default()
            }),
            Some(id.clone()),
        );
        self.rings.retain(|r| r.room != id);
        self.send(Cmd::Devices(
            self.layout.mic.clone(),
            self.layout.cam.clone(),
        ));
        let sfu = self.layout.sfu.trim();
        self.send(Cmd::Call(
            id,
            if sfu.is_empty() { calls.sfu } else { sfu }.to_owned(),
        ));
    }

    /// Take the call on offer (open its room and join) or decline it.
    pub(crate) fn answer(&mut self, ring: &Ring, accept: bool) {
        self.rings.retain(|r| r.event != ring.event);
        if accept {
            self.open(ring.room.clone());
            self.call(ring.room.clone());
        } else {
            self.send(Cmd::Decline(ring.room.clone(), ring.event.clone()));
        }
    }

    /// Calls on offer, as toasts down the top left: accept, decline, or close (which only puts
    /// the toast away). One goes when its notification lapses or the call it announced is over.
    pub(crate) fn ring_toasts(&mut self, ctx: &egui::Context) {
        let now = crate::SystemTime::now()
            .duration_since(crate::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let rooms = &self.rooms;
        self.rings.retain_mut(|r| {
            let on = rooms.iter().any(|s| s.id == r.room && s.call);
            r.seen |= on;
            now < r.until && (on || !r.seen)
        });
        if self.rings.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_secs(1)); // lapsing needs no event
        egui::Area::new(egui::Id::unique("rings"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::LEFT_TOP, Vec2::splat(SPACE_3X))
            .show(ctx, |ui| {
                for ring in self.rings.clone() {
                    let name = self
                        .rooms
                        .iter()
                        .find(|s| s.id == ring.room)
                        .map(|s| s.name.clone())
                        .unwrap_or_default();
                    egui::Frame::popup(ui.style())
                        .inner_margin(SPACE_3X as i8)
                        .show(ui, |ui| {
                            ui.set_width(260.0);
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.set_width(220.0);
                                    ui.add(
                                        Label::new(bold(&if ring.ring {
                                            tf!("{0} is calling", 0 = ring.who)
                                        } else {
                                            tf!("{0} started a call", 0 = ring.who)
                                        }))
                                        .wrap(),
                                    );
                                    if !ring.ring || name != ring.who {
                                        ui.add(
                                            Label::new(
                                                RichText::new(&name).color(c(TEXT_SECONDARY)),
                                            )
                                            .truncate(),
                                        );
                                    }
                                });
                                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                                    if self.icon_button(ui, "close").clicked() {
                                        self.rings.retain(|r| r.event != ring.event);
                                    }
                                });
                            });
                            ui.add_space(SPACE_2X);
                            ui.horizontal(|ui| {
                                if ui.add(action(tr("Accept"), Act::Primary).small()).clicked() {
                                    self.answer(&ring, true);
                                }
                                if ui
                                    .add(action(tr("Decline"), Act::Secondary).small())
                                    .clicked()
                                {
                                    self.answer(&ring, false);
                                }
                            });
                        });
                    ui.add_space(SPACE_2X);
                }
            });
    }

    /// The call strip under the room header: status, who is in, video tiles, mute and hang up.
    pub(crate) fn call_bar(&mut self, ui: &mut egui::Ui) {
        let Some(call) = self.call.clone() else {
            self.call_frames.clear();
            self.call_tex.clear();
            self.call_tile_h.clear();
            return;
        };
        if self.call_room != self.selected {
            return;
        } // it belongs to the room it is in
        // Resizable at its bottom edge; the tiles fill whatever height it has.
        let panel = egui::Panel::top("call")
            .resizable(true)
            .default_size(320.0)
            .min_size(60.0)
            .frame(
                egui::Frame::NONE
                    .inner_margin(SPACE_2X as i8)
                    .fill(c(SELECTED)),
            )
            .show_separator_line(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(bold(&call.status));
                    if !call.participants.is_empty() {
                        ui.label(
                            RichText::new(call.participants.join(", ")).color(c(TEXT_SECONDARY)),
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if call.ended {
                            if self.icon_button(ui, "close").clicked() {
                                (self.call, self.call_room) = (None, None);
                            }
                        } else {
                            if ui
                                .add(action(tr("Hang up"), Act::Destructive).small())
                                .clicked()
                            {
                                self.send(Cmd::Hangup);
                                (self.call, self.call_room) = (None, None);
                            }
                            // Which microphone and camera: remembered, and switched under the call.
                            let (mics, cams) = self.call_devices.clone();
                            for (what, list, cam) in
                                [(tr("Camera"), cams, true), (tr("Microphone"), mics, false)]
                            {
                                if list.len() < 2 {
                                    continue;
                                }
                                let cur = if cam {
                                    self.layout.cam.clone()
                                } else {
                                    self.layout.mic.clone()
                                };
                                let mut pick = cur.clone();
                                egui::ComboBox::from_id_salt(what)
                                    .width(120.0)
                                    .selected_text(
                                        cur.as_deref()
                                            .filter(|n| list.iter().any(|l| l == n))
                                            .unwrap_or(what),
                                    )
                                    .show_ui(ui, |ui| {
                                        for name in &list {
                                            ui.selectable_value(
                                                &mut pick,
                                                Some(name.clone()),
                                                name,
                                            );
                                        }
                                    });
                                if pick != cur {
                                    if cam {
                                        self.layout.cam = pick;
                                    } else {
                                        self.layout.mic = pick;
                                    }
                                    self.send(Cmd::Devices(
                                        self.layout.mic.clone(),
                                        self.layout.cam.clone(),
                                    ));
                                }
                            }
                            if ui
                                .button(if call.muted { tr("Unmute") } else { tr("Mute") })
                                .clicked()
                            {
                                self.send(Cmd::Mute(!call.muted));
                                if let Some(c) = &mut self.call {
                                    c.muted = !call.muted;
                                }
                            }
                            if ui
                                .button(if call.video_muted {
                                    tr("Video on")
                                } else {
                                    tr("Video off")
                                })
                                .clicked()
                            {
                                self.send(Cmd::Video(!call.video_muted));
                                if let Some(c) = &mut self.call {
                                    c.video_muted = !call.video_muted;
                                }
                            }
                        }
                    });
                });
                // The panel is as tall as its content, so claim the height it was given (its
                // default, or where the handle was dragged to) whether or not tiles
                // fill it yet.
                let fill = |ui: &mut egui::Ui| {
                    ui.allocate_space(ui.available_size());
                };
                if call.ended || self.call_frames.is_empty() {
                    return fill(ui);
                }
                // Tiles: our preview first, then peers, in the grid whose tiles come out widest for
                // the space (every column count tried, aspect kept); textures
                // re-upload when a frame landed.
                let mut ids: Vec<String> = self.call_frames.keys().cloned().collect();
                ids.sort_by_key(|id| (id != "you", id.clone()));
                let (n, gap, label_h) = (ids.len(), 8.0, 16.0);
                let aspect = {
                    let s = self.call_frames[&ids[0]].size;
                    s[0] as f32 / s[1].max(1) as f32
                };
                let avail = ui.available_size();
                let (mut cols, mut tw) = (1, 0.0f32);
                for cands in 1..=n {
                    let rows = n.div_ceil(cands) as f32;
                    let w = ((avail.x - gap * (cands - 1) as f32) / cands as f32)
                        .min((avail.y - (label_h + gap) * rows) / rows * aspect);
                    if w > tw {
                        (cols, tw) = (cands, w);
                    }
                }
                let th = tw / aspect;
                let grid_w = cols as f32 * tw + gap * (cols - 1) as f32;
                // Tell the call how big each peer is drawn, so it subscribes a fitting layer.
                let ppp = ui.ctx().pixels_per_point();
                for id in ids.iter().filter(|id| *id != "you") {
                    let h = (th * ppp) as u32;
                    if self.call_tile_h.get(id) != Some(&h) {
                        self.call_tile_h.insert(id.clone(), h);
                        self.send(Cmd::Tile(id.clone(), (tw * ppp) as u32, h));
                    }
                }
                for row in ids.chunks(cols) {
                    ui.horizontal(|ui| {
                        ui.add_space(((avail.x - grid_w) / 2.0).max(0.0));
                        for id in row {
                            let img = self.call_frames[id].clone();
                            let stamp = Arc::as_ptr(&img) as usize;
                            let tex = self.call_tex.entry(id.clone()).or_insert_with(|| {
                                (
                                    ui.ctx().load_texture(
                                        format!("call:{id}"),
                                        (*img).clone(),
                                        egui::TextureOptions::LINEAR,
                                    ),
                                    stamp,
                                )
                            });
                            if tex.1 != stamp {
                                tex.0.set((*img).clone(), egui::TextureOptions::LINEAR);
                                tex.1 = stamp;
                            }
                            ui.vertical(|ui| {
                                ui.set_width(tw);
                                // Each picture whole, at its own shape, within its tile (the
                                // tiles take our preview's shape; a peer's camera may differ).
                                let (_at, _) =
                                    ui.allocate_exact_size(Vec2::new(tw, th), Sense::hover());
                                let s = tex.0.size_vec2();
                                let fit = s * (tw / s.x).min(th / s.y);
                                egui::Image::from_texture((tex.0.id(), fit))
                                    .corner_radius(6.0)
                                    .paint_at(ui, Rect::from_center_size(_at.center(), fit));
                                // (In a browser the picture is a <video> laid over this.)
                                #[cfg(target_arch = "wasm32")]
                                if let Some(c) = rtc::calls() {
                                    (c.place_tile)(id, _at, ui.ctx().zoom_factor());
                                }
                                ui.add(
                                    Label::new(
                                        RichText::new(if id == "you" {
                                            "you"
                                        } else {
                                            id.rsplit_once(':').map_or(id.as_str(), |(u, _)| u)
                                        })
                                        .size(FONT_SIZE_BODY_XS)
                                        .color(c(TEXT_SECONDARY)),
                                    )
                                    .truncate(),
                                );
                            });
                        }
                    });
                }
                // frames arrive off the UI thread
                ui.ctx().request_repaint_after(Duration::from_millis(66));
                fill(ui);
            });
        // The timeline now starts under the call panel: the stuck day pill straddles that edge.
        self.hairline = panel.response.rect.bottom();
    }

    pub(crate) fn right_panel(&mut self, ui: &mut egui::Ui) {
        // Each view the panel moves on from is remembered for Back (not a thread, which is closed
        // on leaving; nor when the move was Back, or the same view with its details filled in).
        let key = |p: &Panel| {
            (
                std::mem::discriminant(p),
                match p {
                    Panel::Member(m) => m.id.clone(),
                    _ => String::new(),
                },
            )
        };
        if key(&self.panel) != key(&self.panel_was) {
            let was = std::mem::replace(&mut self.panel_was, self.panel.clone());
            if self.panel == Panel::None {
                self.panel_stack.clear();
            } else if !self.panel_back && !matches!(was, Panel::None | Panel::Thread) {
                self.panel_stack.push(was);
            }
        }
        // However the member list was reached (Back, in a room whose members were never asked
        // for), it is loaded; and read again when membership has changed. Not every frame:
        // a list that stays empty, or a flood of changes, would swamp the SDK's loop.
        let says = self
            .rooms
            .iter()
            .find(|r| Some(&r.id) == self.selected.as_ref());
        let says = says.map(|r| (r.members, r.members_synced));
        if says != self.members_count {
            (self.members_count, self.members_stale) = (says, true);
        }
        if self.panel == Panel::Members
            && (self.members.is_empty() || self.members_stale)
            && let Some(room) = self.selected.clone()
        {
            let wait = self.members_asked + MEMBERS_EVERY - t();
            if wait <= 0.0 {
                (self.members_stale, self.members_asked) = (false, t());
                self.send(Cmd::Members(room));
            } else if self.members_stale {
                ui.ctx()
                    .request_repaint_after(Duration::from_secs_f64(wait));
            }
        }
        self.panel_back = false;
        if self.panel == Panel::None {
            return;
        }
        let right_max = (ui.available_width() - Self::CENTRE_MIN).max(160.0);
        // (Its frame:) a thread fills the panel edge to edge, as the room does its own: composer,
        // hairlines and all.
        let margin = if self.panel == Panel::Thread {
            egui::Margin::ZERO
        } else {
            egui::Margin::symmetric(SPACE_2X as i8, SPACE_0_5X as i8)
        };
        let panel = egui::Panel::right(("right", self.selected.as_ref().map(|r| r.to_string())))
            .default_size(self.layout.right.unwrap_or(260.0))
            .min_size(160.0)
            .max_size(right_max)
            .frame(egui::Frame::side_top_panel(ui.style()).inner_margin(margin));
        let shown = panel.show(ui, |ui| {
            match self.panel.clone() {
                Panel::None => {}
                Panel::Threads => {
                    Self::header(ui, |ui| {
                        self.back_button(ui);
                        ui.label(bold(tr("Threads")));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if self.icon_button(ui, "close").clicked() {
                                self.panel = Panel::None;
                            }
                        });
                    });
                    ui.add_space(SPACE_2X);
                    match self.threads.clone() {
                        // Loading: the spinner where the newest thread will be.
                        None => {
                            let r = ui.available_rect_before_wrap();
                            egui::Spinner::new().paint_at(
                                ui,
                                Rect::from_center_size(
                                    pos2(r.center().x, r.bottom() - SPACE_5X),
                                    Vec2::splat(SPACE_5X),
                                ),
                            );
                        }
                        Some(rows) if rows.is_empty() => {
                            ui.label(
                                RichText::new(tr(
                                    "No threads in this room yet. Start one from a message's menu.",
                                ))
                                .color(c(TEXT_SECONDARY)),
                            );
                        }
                        // As a timeline: oldest at the top, newest at the bottom (where it opens),
                        // and a short list sits at the bottom (padded by
                        // its height as last measured).
                        Some(rows) => {
                            let key = egui::Id::unique("threads height");
                            let (view, was): (f32, f32) = (
                                ui.available_height(),
                                ui.ctx().data(|d| d.get_temp(key)).unwrap_or(0.0),
                            );
                            let mut area = egui::ScrollArea::vertical()
                                .id_salt("threads")
                                .auto_shrink(false)
                                .stick_to_bottom(true);
                            let jump = egui::Id::new("threads jump");
                            if let Some(y) = ui.ctx().data_mut(|d| d.remove_temp::<f32>(jump)) {
                                area = area.vertical_scroll_offset(y);
                            }
                            let out = area.show(ui, |ui| {
                                // (The test hook's wheel, while the pointer is over the list.)
                                if ui.rect_contains_pointer(ui.clip_rect())
                                    && let Some(d) = self.inject_scroll.take()
                                {
                                    ui.scroll_with_delta(Vec2::new(0.0, d));
                                }
                                ui.add_space((view - was).max(0.0));
                                let top = ui.cursor().top();
                                for (n, t) in rows.iter().rev().enumerate() {
                                    // A hairline between one thread and the next, across the
                                    // whole panel (through its 8 px margins).
                                    if n > 0 {
                                        let (line, _) = ui.allocate_exact_size(
                                            Vec2::new(ui.available_width(), 1.0),
                                            Sense::hover(),
                                        );
                                        ui.painter()
                                            .with_clip_rect(
                                                ui.clip_rect().expand2(Vec2::new(SPACE_2X, 0.0)),
                                            )
                                            .rect_filled(
                                                line.expand2(Vec2::new(SPACE_2X, 0.0)),
                                                0.0,
                                                c(BORDER),
                                            );
                                        ui.add_space(SPACE_2X);
                                    }
                                    // The root as the timeline has it, then (past an ellipsis
                                    // for what is between) the newest reply.
                                    let row = ui
                                        .scope_builder(
                                            egui::UiBuilder::new().sense(Sense::click()),
                                            |ui| {
                                                self.said(ui, &t.first, None);
                                                if let Some(l) = &t.latest {
                                                    // How many replies, between the root and
                                                    // the newest of them.
                                                    let n = match t.replies {
                                                        1 => tr("1 reply").to_owned(),
                                                        n => tf!("{n} replies", n),
                                                    };
                                                    ui.horizontal(|ui| {
                                                        ui.add_space(AVATAR + SPACE_2X);
                                                        ui.label(
                                                            RichText::new(n)
                                                                .size(FONT_SIZE_BODY_XS)
                                                                .color(c(TEXT_SECONDARY)),
                                                        );
                                                    });
                                                    ui.add_space(SPACE_1X);
                                                    self.said(ui, l, Some(t));
                                                }
                                            },
                                        )
                                        .response
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .on_hover_text(format!(
                                            "{} {}",
                                            t.replies,
                                            if t.replies == 1 { "reply" } else { "replies" }
                                        ));
                                    if row.clicked() {
                                        self.open_thread(t.root.clone());
                                    }
                                    ui.add_space(SPACE_2X);
                                }
                                ui.cursor().top() - top
                            });
                            let h = out.inner;
                            if (h - was).abs() > 0.5 {
                                // Older threads came in above: what was in view stays there.
                                if std::mem::take(&mut self.threads_shift) && was > 0.0 {
                                    let y = out.state.offset().y + h - was;
                                    ui.ctx().data_mut(|d| d.insert_temp(jump, y));
                                }
                                ui.ctx().data_mut(|d| d.insert_temp(key, h));
                                ui.ctx().request_discard("threads height");
                            }
                            // Within a screen of the oldest listed (as a list shorter than the
                            // panel is from the start): the page before them is asked for.
                            if self.threads_more
                                && !self.threads_asked
                                && out.state.offset().y < view
                                && let Some(room) = self.selected.clone()
                            {
                                self.threads_asked = true;
                                self.send(Cmd::MoreThreads(room));
                            }
                        }
                    }
                }
                Panel::Thread => {
                    let bottom = egui::Frame::NONE
                        .inner_margin(egui::Margin {
                            left: SPACE_2X as i8,
                            right: SPACE_2X as i8,
                            top: SPACE_0_5X as i8,
                            bottom: 0,
                        })
                        .show(ui, |ui| {
                            Self::header(ui, |ui| {
                                // Back is to where we came from, else the room's threads.
                                if self
                                    .icon_button(ui, "back")
                                    .on_hover_text(tr("Back"))
                                    .clicked()
                                {
                                    let to = self.panel_stack.pop().unwrap_or(Panel::Threads);
                                    self.panel_back = true;
                                    self.close_thread(to);
                                }
                                ui.label(bold(tr("Thread")));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if self.icon_button(ui, "close").clicked() {
                                        self.close_thread(Panel::None);
                                    }
                                });
                            })
                        })
                        .inner;
                    self.within(true, |m| {
                        m.hairline = bottom;
                        m.composer(ui);
                        egui::CentralPanel::default().show(ui, |ui| m.timeline(ui));
                    });
                }
                Panel::Member(m) => {
                    // A profile the member list resolved (before or since this was opened) is this
                    // one's too.
                    let m = match self.members.binary_search_by(|x| x.id.cmp(&m.id)) {
                        Ok(i) if !m.resolved && self.members[i].resolved => {
                            let found = self.members[i].clone();
                            self.panel = Panel::Member(found.clone());
                            found
                        }
                        _ => m,
                    };
                    Self::header(ui, |ui| {
                        self.back_button(ui);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if self.icon_button(ui, "close").clicked() {
                                self.panel = Panel::None;
                            }
                        });
                    });
                    let (room, user) = (self.selected.clone(), m.id.parse::<OwnedUserId>().ok());
                    if self.power_asked != m.id
                        && let (Some(room), Some(user)) = (room.clone(), user.clone())
                    {
                        // (What is shown stays until the answer, if it is theirs: a level just set
                        // is not blanked while it is read back.)
                        (self.custom_level, self.power_asked) = (None, m.id.clone());
                        self.send(Cmd::Power(room, user));
                        self.trust.remove(&m.id); // asked afresh
                    }
                    let power = self.power.clone().filter(|p| p.user == m.id);
                    egui::ScrollArea::vertical()
                        .auto_shrink(false)
                        .show(ui, |ui| {
                            ui.vertical_centered(|ui| self.member_body(ui, &m, room, user, power))
                        });
                }
                Panel::Info => {
                    Self::header(ui, |ui| {
                        if !self.panel_stack.is_empty() {
                            self.back_button(ui);
                        }
                        ui.label(bold(tr("Room info")));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if self.icon_button(ui, "close").clicked() {
                                self.panel = Panel::None;
                            }
                        });
                    });
                    let room = self
                        .selected
                        .as_ref()
                        .and_then(|id| self.rooms.iter().find(|r| &r.id == id))
                        .cloned();
                    if let Some(r) = room {
                        egui::ScrollArea::vertical()
                            .auto_shrink(false)
                            .show(ui, |ui| {
                                ui.add_space(SPACE_4X);
                                ui.vertical_centered(|ui| {
                                    self.avatar(
                                        ui,
                                        r.avatar.as_ref(),
                                        r.id.as_str(),
                                        &r.name,
                                        88.0,
                                    );
                                    ui.add_space(SPACE_2X);
                                    ui.label(bold(&r.name).size(FONT_SIZE_HEADING_SM));
                                    if let Some(a) = &r.alias {
                                        ui.label(
                                            RichText::new(a)
                                                .size(FONT_SIZE_BODY_SM)
                                                .color(c(TEXT_SECONDARY)),
                                        );
                                    }
                                    // How it is encrypted, as Tachyon's badge and security row.
                                    let (title, what) = self.encryption(&r);
                                    ui.add_space(SPACE_2X);
                                    ui.horizontal(|ui| {
                                        // (centred by hand: a row takes the width it is given)
                                        let text = ui.painter().layout_no_wrap(
                                            title.clone(),
                                            FontId::proportional(FONT_SIZE_BODY_SM),
                                            c(if r.hadron || r.encrypted {
                                                ACCENT
                                            } else {
                                                TEXT_SECONDARY
                                            }),
                                        );
                                        let mark = if r.hadron { 16.0 + SPACE_1X } else { 0.0 };
                                        ui.add_space(
                                            ((ui.available_width() - text.size().x - mark) / 2.0)
                                                .max(0.0),
                                        );
                                        ui.spacing_mut().item_spacing.x = SPACE_1X;
                                        if r.hadron {
                                            self.invisible_mark(ui, 16.0);
                                        }
                                        ui.label(text);
                                    });
                                    if !what.is_empty() {
                                        help(ui, what);
                                    }
                                });
                                if let Some((plain, html)) =
                                    self.topic.clone().filter(|(t, _)| !t.trim().is_empty())
                                {
                                    ui.add_space(SPACE_3X);
                                    match html {
                                        Some(h) => {
                                            rich(&h, "", FONT_SIZE_BODY_SM, c(TEXT_SECONDARY))
                                        }
                                        None => Text::plain(
                                            &plain,
                                            FONT_SIZE_BODY_SM,
                                            c(TEXT_SECONDARY),
                                        ),
                                    }
                                    .centred()
                                    .show(
                                        ui,
                                        false,
                                        Sense::hover(),
                                    );
                                }
                                ui.add_space(SPACE_4X);
                                // On to the other panels, and the room's settings.
                                for (icon, label) in [
                                    ("members", tr("People")),
                                    ("threads", tr("Threads")),
                                    ("files", tr("Files")),
                                    ("settings", tr("Settings")),
                                ] {
                                    let (rect, row) = ui.allocate_exact_size(
                                        Vec2::new(ui.available_width(), 40.0),
                                        Sense::click(),
                                    );
                                    if row.hovered() {
                                        ui.painter().rect_filled(rect, 8.0, veil(8));
                                    }
                                    let tex = self.icon(ui.ctx(), icon);
                                    egui::Image::from_texture((tex, Vec2::splat(SPACE_12X)))
                                        .tint(c(TEXT_SECONDARY))
                                        .paint_at(
                                            ui,
                                            Rect::from_center_size(
                                                pos2(rect.left() + SPACE_5X, rect.center().y),
                                                Vec2::splat(SPACE_5X),
                                            ),
                                        );
                                    ui.painter().text(
                                        pos2(rect.left() + SPACE_11X, rect.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        label,
                                        FontId::proportional(FONT_SIZE_BODY_SM),
                                        ui.visuals().text_color(),
                                    );
                                    if row
                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                        .clicked()
                                    {
                                        match icon {
                                            "members" => {
                                                self.panel = Panel::Members;
                                                self.send(Cmd::Members(r.id.clone()));
                                            }
                                            "threads" => self.toggle_threads(),
                                            "files" => self.panel = Panel::Files,
                                            _ => self.room_settings(),
                                        }
                                    }
                                }
                            });
                    }
                }
                Panel::Files => {
                    Self::header(ui, |ui| {
                        self.back_button(ui);
                        ui.label(bold(tr("Files")));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if self.icon_button(ui, "close").clicked() {
                                self.panel = Panel::None;
                            }
                        });
                    });
                    ui.add_space(SPACE_2X);
                    // Asked for when the panel opens on a room (and again for each room it is open
                    // on).
                    if self.files.is_none()
                        && let Some(room) = self.selected.clone()
                        && self.files_asked.as_ref() != Some(&room)
                    {
                        self.files_asked = Some(room.clone());
                        self.send(Cmd::Files(room));
                    }
                    match self.files.clone() {
                        None => {
                            let r = ui.available_rect_before_wrap();
                            egui::Spinner::new().paint_at(
                                ui,
                                Rect::from_center_size(
                                    pos2(r.center().x, r.bottom() - SPACE_5X),
                                    Vec2::splat(SPACE_5X),
                                ),
                            );
                        }
                        Some(files) if files.is_empty() => {
                            ui.label(
                                RichText::new(tr("No files in this room's recent history."))
                                    .color(c(TEXT_SECONDARY)),
                            );
                        }
                        // As a timeline: oldest at the top, newest at the bottom (where it opens),
                        // a short list at the bottom.
                        Some(files) => {
                            let key = egui::Id::unique("files height");
                            let (view, was): (f32, f32) = (
                                ui.available_height(),
                                ui.ctx().data(|d| d.get_temp(key)).unwrap_or(0.0),
                            );
                            let h = egui::ScrollArea::vertical()
                                .id_salt("files")
                                .auto_shrink(false)
                                .stick_to_bottom(true)
                                .show(ui, |ui| {
                                    ui.add_space((view - was).max(0.0));
                                    let top = ui.cursor().top();
                                    for (m, who, ts, id) in &files {
                                        // Who sent it (to their profile) and when (to it in the
                                        // room); then the image or video as its
                                        // thumbnail, anything else as its card; then its caption,
                                        // name and size.
                                        if let Some(u) = &who.avatar
                                            && !self.images.contains_key(u.as_str())
                                        {
                                            self.send(Cmd::Avatar(u.clone()));
                                        }
                                        ui.horizontal(|ui| {
                                            self.member_avatar(ui, who, 32.0);
                                            ui.vertical(|ui| {
                                                ui.add(
                                                    Label::new(
                                                        bold(&who.name)
                                                            .size(FONT_SIZE_BODY_SM)
                                                            .color(c(decorative(&who.id).1)),
                                                    )
                                                    .truncate()
                                                    .selectable(false),
                                                );
                                                let when = ui
                                                    .add(
                                                        Label::new(
                                                            RichText::new(dated(*ts))
                                                                .size(FONT_SIZE_BODY_XS)
                                                                .color(c(TEXT_SECONDARY)),
                                                        )
                                                        .truncate()
                                                        .selectable(false)
                                                        .sense(Sense::click()),
                                                    )
                                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                    .on_hover_text(tr("Show in the room"));
                                                if when.hovered() {
                                                    ui.painter().hline(
                                                        when.rect.x_range(),
                                                        when.rect.bottom() - 1.0,
                                                        Stroke::new(1.0, c(TEXT_SECONDARY)),
                                                    );
                                                }
                                                if when.clicked() {
                                                    self.goto = Some(Goto {
                                                        id: id.clone(),
                                                        pages: 0,
                                                        settle: 3,
                                                    });
                                                }
                                            });
                                        });
                                        ui.add_space(SPACE_1X);
                                        if m.file {
                                            self.file_card(ui, m);
                                        } else {
                                            self.media(ui, m);
                                        }
                                        if let Some(cap) = &m.caption {
                                            ui.add(
                                                Label::new(plain_job(
                                                    cap,
                                                    FONT_SIZE_BODY_SM,
                                                    ui.visuals().text_color(),
                                                ))
                                                .wrap(),
                                            );
                                        }
                                        let size = if m.size > 0 {
                                            format!(" ({})", crate::media::human_size(m.size))
                                        } else {
                                            String::new()
                                        };
                                        ui.add(
                                            Label::new(plain_job(
                                                &format!("{}{size}", m.name),
                                                FONT_SIZE_BODY_SM,
                                                ui.visuals().text_color(),
                                            ))
                                            .truncate(),
                                        );
                                        ui.add_space(SPACE_4X);
                                    }
                                    ui.cursor().top() - top
                                })
                                .inner;
                            if (h - was).abs() > 0.5 {
                                ui.ctx().data_mut(|d| d.insert_temp(key, h));
                                ui.ctx().request_discard("files height");
                            }
                        }
                    }
                }
                Panel::Members => {
                    Self::header(ui, |ui| {
                        self.back_button(ui);
                        ui.label(bold(tf!(
                            "Members ({0})",
                            0 = self.members.len() - self.invited.len()
                        )));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if self.icon_button(ui, "close").clicked() {
                                self.panel = Panel::None;
                            }
                        });
                    });
                    let room = self.selected.clone();
                    ui.add_space(SPACE_2X);
                    // The filter, with inviting people to its right.
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if self
                                .icon_button(ui, "user-add")
                                .on_hover_text(tr("Invite people"))
                                .clicked()
                                && let Some(room) = self.selected.clone()
                            {
                                self.show_dialog(Dialog::Invite(room, Picker::default()));
                            }
                            ui.add(
                                TextEdit::singleline(&mut self.member_filter)
                                    .margin(FIELD)
                                    .hint_text(tr("Filter members"))
                                    .desired_width(ui.available_width()),
                            );
                        })
                    });
                    ui.add_space(SPACE_1X);
                    // ponytail: linear scan of ids + names per frame; index it if 7k members ever
                    // show up slow.
                    let q = self.member_filter.to_lowercase();
                    let mut shown: Vec<usize> = (0..self.members.len())
                        .filter(|&i| {
                            q.is_empty() || {
                                let m = &self.members[i];
                                m.name.to_lowercase().contains(&q)
                                    || m.id.to_lowercase().contains(&q)
                            }
                        })
                        .collect();
                    // Those who have joined, then (under a heading of their own) those invited; in
                    // each the most powerful first, then by name (the list itself stays in id
                    // order, which the sort keeps for ties). ponytail: sorted
                    // every frame, by the localpart until a row's profile is read (so a row can
                    // move once); cache the order if big rooms drag.
                    shown.sort_by_cached_key(|&i| {
                        let m = &self.members[i];
                        (
                            self.invited.contains(&m.id),
                            std::cmp::Reverse(
                                self.powers.0.get(&m.id).copied().unwrap_or(self.powers.1),
                            ),
                            m.name.to_lowercase(),
                        )
                    });
                    // Virtual list: only the visible rows are laid out; they resolve their profile
                    // as they appear. Names more than one member goes by: those
                    // rows say which (their id) as well.
                    let mut seen: HashMap<&str, u32> = HashMap::new();
                    for m in &self.members {
                        *seen.entry(m.name.as_str()).or_default() += 1;
                    }
                    let shared: HashSet<String> = seen
                        .into_iter()
                        .filter(|(_, n)| *n > 1)
                        .map(|(k, _)| k.to_owned())
                        .collect();
                    // (The heading is a row of the list, None, ahead of the first of them.)
                    let pending = shown
                        .iter()
                        .filter(|&&i| self.invited.contains(&self.members[i].id))
                        .count();
                    let mut shown: Vec<Option<usize>> = shown.into_iter().map(Some).collect();
                    if pending > 0 {
                        shown.insert(shown.len() - pending, None);
                    }
                    egui::ScrollArea::vertical().auto_shrink(false).show_rows(
                        ui,
                        MEMBER_ROW,
                        shown.len(),
                        |ui, range| {
                            for idx in range {
                                let Some(i) = shown[idx] else {
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(ui.available_width(), MEMBER_ROW),
                                        Layout::left_to_right(Align::Max),
                                        |ui| ui.label(bold(tf!("Invited ({pending})", pending))),
                                    );
                                    continue;
                                };
                                let m = self.members[i].clone();
                                if let Some(u) = &m.avatar
                                    && !self.images.contains_key(u.as_str())
                                {
                                    self.send(Cmd::Avatar(u.clone()));
                                }
                                if !m.resolved
                                    && let (Some(room), Ok(uid)) =
                                        (&room, <&UserId>::try_from(m.id.as_str()))
                                {
                                    self.send(Cmd::Profile(room.clone(), uid.to_owned()));
                                }
                                // The whole row opens the member's info.
                                let row = ui
                                    .horizontal(|ui| {
                                        ui.set_height(MEMBER_ROW);
                                        ui.set_width(ui.available_width());
                                        let avatar = self.member_avatar(ui, &m, 32.0);
                                        self.trust_mark(
                                            ui,
                                            &m.id,
                                            avatar.right_bottom() - Vec2::splat(SPACE_1X),
                                            14.0,
                                        );
                                        // Under the name: their role when they have power here, and
                                        // their id when the name alone does not say who.
                                        let role = match self
                                            .powers
                                            .0
                                            .get(&m.id)
                                            .copied()
                                            .unwrap_or(self.powers.1)
                                        {
                                            0 => None,
                                            i64::MAX | 150 => Some(tr("Owner").to_owned()),
                                            100 => Some(tr("Admin").to_owned()),
                                            50 => Some(tr("Mod").to_owned()),
                                            n => Some(format!("PL {n}")),
                                        };
                                        let under = role
                                            .into_iter()
                                            .chain(shared.contains(&m.name).then(|| m.id.clone()))
                                            .collect::<Vec<_>>()
                                            .join(" · ");
                                        let name = Label::new(
                                            RichText::new(&m.name).size(FONT_SIZE_BODY_SM),
                                        )
                                        .truncate()
                                        .selectable(false);
                                        // (A name alone goes straight in the row, which centres it
                                        // against the avatar.)
                                        if under.is_empty() {
                                            ui.add(name);
                                        } else {
                                            ui.vertical(|ui| {
                                                ui.add(name);
                                                ui.add(
                                                    Label::new(
                                                        RichText::new(under)
                                                            .size(FONT_SIZE_BODY_XS)
                                                            .color(c(TEXT_SECONDARY)),
                                                    )
                                                    .truncate()
                                                    .selectable(false),
                                                );
                                            });
                                        }
                                    })
                                    .response
                                    .interact(Sense::click())
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                                if row.clicked() {
                                    self.panel = Panel::Member(m.clone());
                                }
                            }
                        },
                    );
                }
            }
        });
        self.layout.right = Some(shown.response.rect.width());
    }

    /// A member's panel under its header: who they are, their level here, their standing with us
    /// (and their devices'), and what can be done about them.
    fn member_body(
        &mut self,
        ui: &mut egui::Ui,
        m: &Member,
        room: Option<OwnedRoomId>,
        user: Option<OwnedUserId>,
        power: Option<Power>,
    ) {
        ui.add_space(SPACE_6X);
        // The avatar fills the panel (less three grid units a side), up to 256 px.
        let size = (ui.available_width() - SPACE_12X).clamp(64.0, 256.0);
        if self
            .big_avatar(ui, m.avatar.as_ref(), &m.id, &m.name, size)
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
            && let Some(u) = &m.avatar
        {
            self.open_lightbox(u.as_str(), MediaSource::Plain(u.clone()), (0, 0));
        }
        ui.add_space(SPACE_2X);
        ui.label(bold(&m.name).size(FONT_SIZE_BODY_LG));
        ui.label(
            RichText::new(&m.id)
                .size(FONT_SIZE_BODY_SM)
                .color(c(TEXT_SECONDARY)),
        );
        let (Some(room), Some(user)) = (room, user) else {
            return;
        };
        if let Some(p) = &power {
            ui.add_space(SPACE_2X);
            if p.promote {
                // Levels above our own cannot be given.
                egui::ComboBox::from_id_salt("power")
                    .selected_text(role(p.level))
                    .show_ui(ui, |ui| {
                        for l in [150, 100, 50, 0] {
                            if ui
                                .add_enabled(
                                    l <= p.mine,
                                    egui::Button::selectable(l == p.level, role(l)),
                                )
                                .clicked()
                                && l != p.level
                            {
                                self.dialog_err = None;
                                if let Some(x) = &mut self.power {
                                    x.level = l;
                                } // shown at once
                                self.send(Cmd::Rooms(RoomCmd::Level(
                                    room.clone(),
                                    user.clone(),
                                    l,
                                )));
                            }
                        }
                        if ui
                            .selectable_label(self.custom_level.is_some(), tr("Custom…"))
                            .clicked()
                        {
                            self.custom_level = Some(if p.level == i64::MAX { 0 } else { p.level });
                        }
                    });
                if let Some(mut l) = self.custom_level {
                    ui.allocate_ui_with_layout(
                        Vec2::new(200.0, SPACE_8X),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.add(egui::DragValue::new(&mut l).range(-1000..=p.mine.min(1000)));
                            self.custom_level = Some(l);
                            if ui
                                .add(action(tr("Set level"), Act::Secondary).small())
                                .clicked()
                            {
                                self.dialog_err = None;
                                if let Some(x) = &mut self.power {
                                    x.level = l;
                                }
                                self.send(Cmd::Rooms(RoomCmd::Level(
                                    room.clone(),
                                    user.clone(),
                                    l,
                                )));
                            }
                        },
                    );
                }
            } else {
                ui.label(RichText::new(role(p.level)).color(c(TEXT_SECONDARY)));
            }
        }
        // Their standing with us: verified or not, and the devices they have not verified
        // themselves.
        if let Some(t) = self.trust_of(&m.id) {
            // (`fold`: a chevron after it, down while what it heads is showing; a click turns it.)
            let mut line = |m: &mut Maser,
                            ui: &mut egui::Ui,
                            icon: &'static str,
                            colour: Tok,
                            text: String,
                            fold: Option<bool>| {
                let galley = ui.painter().layout_no_wrap(
                    text,
                    FontId::proportional(FONT_SIZE_BODY_SM),
                    c(colour),
                );
                let (rect, resp) = ui.allocate_exact_size(
                    Vec2::new(
                        20.0 + galley.size().x + if fold.is_some() { 18.0 } else { 0.0 },
                        20.0,
                    ),
                    if fold.is_some() {
                        Sense::click()
                    } else {
                        Sense::hover()
                    },
                );
                let tex = m.icon(ui.ctx(), icon);
                egui::Image::from_texture((tex, Vec2::splat(SPACE_12X)))
                    .tint(c(colour))
                    .paint_at(
                        ui,
                        Rect::from_min_size(
                            rect.min + Vec2::new(0.0, SPACE_0_5X),
                            Vec2::splat(SPACE_4X),
                        ),
                    );
                if let Some(open) = fold {
                    let chevron = m.icon(
                        ui.ctx(),
                        if open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                    );
                    egui::Image::from_texture((chevron, Vec2::splat(SPACE_12X)))
                        .tint(c(TEXT_SECONDARY))
                        .paint_at(
                            ui,
                            Rect::from_min_size(
                                pos2(rect.right() - SPACE_4X, rect.top() + SPACE_0_5X),
                                Vec2::splat(SPACE_4X),
                            ),
                        );
                }
                ui.painter().galley(
                    pos2(
                        rect.left() + SPACE_5X,
                        rect.center().y - galley.size().y / 2.0,
                    ),
                    galley,
                    Color32::PLACEHOLDER,
                );
                resp.on_hover_cursor(if fold.is_some() {
                    egui::CursorIcon::PointingHand
                } else {
                    egui::CursorIcon::Default
                })
                .clicked()
            };
            if t.verified {
                ui.add_space(SPACE_2X);
                line(self, ui, "verified", ACCENT, tr("Verified").into(), None);
            } else if !self.accounts.iter().any(|a| a.user == m.id) {
                ui.add_space(SPACE_2X);
                if ui.add(action(tr("Verify"), Act::Secondary)).clicked() {
                    self.verify_with(&m.id, &m.name);
                }
            }
            // The devices: lines that start together, the block of them centred (as wide as its
            // widest line).
            let groups = [
                (&t.unverified, "error", CRITICAL, "unverified"),
                (&t.signed, "verified", ACCENT, "verified"),
            ]
            .map(|(devices, icon, colour, kind)| {
                let names: Vec<String> = devices
                    .iter()
                    .map(|(id, name)| {
                        if name.is_empty() {
                            id.clone()
                        } else {
                            format!("{name} ({id})")
                        }
                    })
                    .collect();
                (
                    i18n::devices(names.len(), kind == "verified"),
                    names,
                    icon,
                    colour,
                )
            });
            // The verified ones (there can be many, and nothing to do about them) stay folded away
            // until asked for.
            let key = egui::Id::unique(("verified devices", &m.id));
            let open = ui.data(|d| d.get_temp(key)).unwrap_or(false);
            let shown = |icon: &str| icon != "verified" || open;
            let width = groups
                .iter()
                .filter(|g| !g.1.is_empty())
                .flat_map(|g| {
                    g.1.iter()
                        .filter(|_| shown(g.2))
                        .map(|n| (n, 12.0, 0.0))
                        .chain([(&g.0, 13.0, if g.2 == "verified" { 38.0 } else { 20.0 })])
                })
                .map(|(text, size, pad)| {
                    pad + ui
                        .painter()
                        .layout_no_wrap(
                            text.clone(),
                            FontId::proportional(size),
                            Color32::PLACEHOLDER,
                        )
                        .size()
                        .x
                })
                .fold(0.0, f32::max)
                .min(ui.available_width());
            if width > 0.0 {
                ui.add_space(SPACE_3X);
                ui.allocate_ui_with_layout(
                    Vec2::new(width, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        for (head, names, icon, colour) in groups {
                            if names.is_empty() {
                                continue;
                            }
                            if line(
                                self,
                                ui,
                                icon,
                                colour,
                                head,
                                (icon == "verified").then_some(open),
                            ) {
                                ui.data_mut(|d| d.insert_temp(key, !open));
                            }
                            if !shown(icon) {
                                continue;
                            }
                            for n in names {
                                ui.add(
                                    Label::new(
                                        RichText::new(n)
                                            .size(FONT_SIZE_BODY_SM)
                                            .color(c(TEXT_SECONDARY)),
                                    )
                                    .wrap(),
                                );
                            }
                        }
                    },
                );
            }
        }
        ui.add_space(SPACE_3X);
        ui.spacing_mut().item_spacing.y = SPACE_2X;
        if self.acting.as_ref() != Some(&user)
            && ui
                .add(action(tr("Message"), Act::Secondary))
                .on_hover_text(tr("Open a chat with them"))
                .clicked()
        {
            self.dialog_err = None;
            self.send(Cmd::Rooms(RoomCmd::StartDm(vec![user.clone()])));
        }
        if let Some(p) = &power {
            let danger = |t: &str| action(t, Act::DestructiveSecondary);
            if p.kick && ui.add(danger(tr("Remove from room"))).clicked() {
                self.moderate = Some((false, user.clone(), String::new()));
            }
            if p.ban && ui.add(danger(tr("Ban from room"))).clicked() {
                self.moderate = Some((true, user.clone(), String::new()));
            }
        }
        if self.dialog.is_none()
            && let Some(e) = &self.dialog_err
        {
            ui.add_space(SPACE_1X);
            ui.label(RichText::new(e).color(c(CRITICAL)));
        }
    }

    // the room header and timeline never get narrower than this
    pub(crate) const CENTRE_MIN: f32 = 200.0;

    pub(crate) fn main(&mut self, ui: &mut egui::Ui) {
        let right = if self.panel == Panel::None {
            0.0
        } else {
            self.layout.right.unwrap_or(260.0)
        };
        let left_max = (ui.available_width() - right - Self::CENTRE_MIN).max(200.0);
        self.space_panel(ui);
        self.room_list(ui, left_max);
        self.right_panel(ui);
        self.composer(ui);
        let room = self
            .selected
            .as_ref()
            .and_then(|id| self.rooms.iter().find(|r| &r.id == id))
            .cloned();
        egui::Panel::top("header")
            .frame(
                egui::Frame::NONE
                    .inner_margin(egui::Margin {
                        left: SPACE_2X as i8,
                        right: SPACE_2X as i8,
                        top: SPACE_2X as i8,
                        bottom: 0,
                    })
                    .fill(ui.visuals().panel_fill),
            )
            .show_separator_line(false)
            .show(ui, |ui| {
                self.hairline = Self::header(ui, |ui| {
                    match &room {
                        Some(r) => {
                            // Over the timeline's columns: the avatar (the designs' 40 px) from
                            // where its avatars start, the name 3x on from it.
                            let (indent, _) = columns(false);
                            ui.add_space(indent);
                            self.avatar(ui, r.avatar.as_ref(), r.id.as_str(), &r.name, SPACE_10X);
                            ui.add_space(SPACE_3X - ui.spacing().item_spacing.x);
                            let topic = self.topic.clone().filter(|(t, _)| !t.trim().is_empty());
                            ui.vertical(|ui| {
                                // room for the five buttons and a gap before them, so the topic
                                // truncates (or wraps) short of them
                                let room = ui.available_width() - (5.0 * 40.0 + SPACE_4X);
                                ui.set_max_width(room.max(0.0));
                                // The column fills the row's height: the name, and under it one
                                // line of topic, are put at its middle by hand (an opened topic
                                // grows down from there).
                                let line = |ui: &egui::Ui, size| {
                                    ui.fonts_mut(|f| f.row_height(&FontId::proportional(size)))
                                };
                                let mut text = line(ui, FONT_SIZE_BODY_LG);
                                if topic.is_some() {
                                    text +=
                                        ui.spacing().item_spacing.y + line(ui, FONT_SIZE_BODY_SM);
                                }
                                ui.add_space((ui.available_height() - text).max(0.0) / 2.0);
                                // (a row no taller than the name, which the sum above counts)
                                ui.spacing_mut().interact_size.y = 0.0;
                                ui.horizontal(|ui| {
                                    let mark = if r.hadron { 16.0 + SPACE_2X } else { 0.0 };
                                    ui.scope(|ui| {
                                        ui.set_max_width(ui.available_width() - mark);
                                        ui.add(
                                            Label::new(bold(&r.name).size(FONT_SIZE_BODY_LG))
                                                .truncate(),
                                        );
                                    });
                                    if r.hadron {
                                        self.invisible_mark(ui, 16.0);
                                    }
                                });
                                if let Some((plain, html)) = topic {
                                    let text = match html {
                                        Some(h) => {
                                            rich(&h, "", FONT_SIZE_BODY_SM, c(TEXT_SECONDARY))
                                        }
                                        None => Text::plain(
                                            &plain,
                                            FONT_SIZE_BODY_SM,
                                            c(TEXT_SECONDARY),
                                        ),
                                    };
                                    // ponytail: collapsed = one truncated line; click (not on a
                                    // link) toggles the full topic
                                    let (resp, opened) =
                                        text.show(ui, !self.topic_open, Sense::click());
                                    if resp.clicked() && !opened {
                                        self.topic_open = !self.topic_open;
                                    }
                                }
                            });
                        }
                        None if self.restoring || self.restore_room.is_some() => {}
                        None => {
                            ui.label(RichText::new(tr("Pick a room")).color(c(TEXT_SECONDARY)));
                        }
                    }
                    self.centre = ui.clip_rect();
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.icon_button(ui, "members").clicked()
                            && let Some(id) = self.selected.clone()
                        {
                            self.panel = if self.panel == Panel::Members {
                                Panel::None
                            } else {
                                self.send(Cmd::Members(id));
                                Panel::Members
                            };
                        }
                        if let Some(r) = &room {
                            let b = self.icon_button(ui, "threads").on_hover_text(tr("Threads"));
                            // What is unread in its threads, on the button: notifications missed
                            // (green), else how many threads have something new (grey).
                            let (notifs, unread) = (
                                r.threads.iter().map(|t| t.notifs).sum::<u64>(),
                                r.threads.iter().filter(|t| t.unread > 0).count() as u64,
                            );
                            if notifs + unread > 0 {
                                let n = ui.painter().layout_no_wrap(
                                    (if notifs > 0 { notifs } else { unread }).to_string(),
                                    FontId::proportional(FONT_SIZE_BODY_XS),
                                    Color32::WHITE,
                                );
                                let badge = Rect::from_center_size(
                                    b.rect.right_top() + Vec2::new(-5.0, 5.0),
                                    Vec2::new((n.size().x + SPACE_2X).max(16.0), 16.0),
                                );
                                ui.painter().rect_filled(
                                    badge,
                                    8.0,
                                    c(if notifs > 0 { ACCENT } else { BORDER }),
                                );
                                ui.painter().galley(
                                    badge.center() - n.size() / 2.0,
                                    n,
                                    Color32::PLACEHOLDER,
                                );
                            }
                            if b.clicked() {
                                self.toggle_threads();
                            }
                        }
                        if rtc::calls().is_some()
                            && room.is_some()
                            && self.call.as_ref().is_none_or(|c| c.ended)
                            && self.icon_button(ui, "video-call").clicked()
                            && let Some(id) = self.selected.clone()
                        {
                            self.call(id);
                        }
                        if room.is_some() && crate::translate::AVAILABLE {
                            self.translate_button(ui);
                        }
                        if room.is_some()
                            && self
                                .icon_button(ui, "search")
                                .on_hover_text(tr("Search messages"))
                                .clicked()
                        {
                            self.search = Some(Search::default());
                        }
                        if room.is_some()
                            && self
                                .icon_button(ui, "info")
                                .on_hover_text(tr("Room info"))
                                .clicked()
                        {
                            self.panel = if self.panel == Panel::Info {
                                Panel::None
                            } else {
                                Panel::Info
                            };
                        }
                    });
                })
            });
        self.call_bar(ui);
        egui::CentralPanel::default().show(ui, |ui| self.timeline(ui));
        self.translate_seen();
    }
}

/// A thread's missed notifications (a green count) or, merely unread, a grey dot. In a
/// right-to-left layout: it takes its place at the right.
impl Maser {
    /// Back, in a right panel's header: to the view it was showing before, else the room's info.
    fn back_button(&mut self, ui: &mut egui::Ui) {
        if self
            .icon_button(ui, "back")
            .on_hover_text(tr("Back"))
            .clicked()
        {
            self.panel = self.panel_stack.pop().unwrap_or(Panel::Info);
            self.panel_back = true;
        }
    }

    /// A message in brief, as the timeline has one: the sender's avatar, their name (when it was
    /// sent at the right, over `badge`'s unread count) and two lines at most of what they said.
    pub(crate) fn said(&mut self, ui: &mut egui::Ui, s: &Said, badge: Option<&ThreadRow>) {
        self.said_with(ui, s, badge, "", 2)
    }

    /// As `said`, with the words of `marked` highlighted where the message has them, in `rows`
    /// lines at most.
    pub(crate) fn said_with(
        &mut self,
        ui: &mut egui::Ui,
        s: &Said,
        badge: Option<&ThreadRow>,
        marked: &str,
        rows: usize,
    ) {
        ui.horizontal_top(|ui| {
            self.avatar(ui, s.avatar.as_ref(), &s.id, &s.who, AVATAR);
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if let Some(t) = badge {
                            thread_badge(ui, t);
                        }
                        ui.label(
                            RichText::new(brief(s.ts))
                                .size(FONT_SIZE_BODY_XS)
                                .color(c(TEXT_SECONDARY)),
                        );
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.add(
                                Label::new(bold(&s.who).size(BODY).color(c(decorative(&s.id).1)))
                                    .truncate()
                                    .selectable(false),
                            )
                        });
                    });
                });
                let mut body = marked_job(
                    &s.body,
                    marked,
                    FONT_SIZE_BODY_SM,
                    ui.visuals().text_color(),
                );
                body.wrap.max_rows = rows;
                ui.add(Label::new(body).selectable(false));
            });
        });
    }
}

pub(crate) fn thread_badge(ui: &mut egui::Ui, t: &ThreadRow) {
    if t.notifs > 0 {
        let count = ui.painter().layout_no_wrap(
            t.notifs.to_string(),
            FontId::proportional(FONT_SIZE_BODY_XS),
            Color32::WHITE,
        );
        let (b, _) = ui.allocate_exact_size(
            Vec2::new((count.size().x + SPACE_2X).max(16.0), 16.0),
            Sense::hover(),
        );
        ui.painter().rect_filled(b, 8.0, c(ACCENT));
        ui.painter()
            .galley(b.center() - count.size() / 2.0, count, Color32::PLACEHOLDER);
    } else if t.unread > 0 {
        let (b, _) = ui.allocate_exact_size(Vec2::new(SPACE_4X, SPACE_4X), Sense::hover());
        ui.painter()
            .circle_filled(b.center(), 3.5, c(TEXT_SECONDARY));
    }
}
