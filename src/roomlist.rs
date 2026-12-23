//! The room list (one scroll): the space switcher in its header, sections that collapse and resize,
//! room rows and their right-click menu.

use super::*;

const SECTION_LABEL: f32 = SPACE_7X;
/// The strip under a section that drags its height.
const GRIP: f32 = SPACE_1_5X;

impl Maser {
    pub(crate) fn room_list(&mut self, ui: &mut egui::Ui, max: f32) {
        self.row_rects.clear();
        let left = egui::Panel::left("rooms")
            .default_size(self.layout.left.unwrap_or(300.0))
            .min_size(200.0)
            .max_size(max)
            .show(ui, |ui| {
                self.room_list_header(ui);
                let style = self.layout.list;
                self.share_banner(ui);
                if self.layout.pills {
                    self.filter_pills(ui);
                }
                let gap = std::mem::replace(&mut ui.spacing_mut().item_spacing.y, 0.0);
                let within = self.space.clone().map(|s| self.space_rooms(&s));
                // The pills that are on (`PILLS`) leave in only the rooms that are all of them.
                let pills = if self.layout.pills {
                    self.list_filter
                } else {
                    [false; 4]
                };
                let kept = |r: &RoomSummary| {
                    let is = [
                        r.unread > 0 || r.notifs > 0 || r.marked || r.section == Section::Invite,
                        r.dm.is_some(),
                        r.dm.is_none(),
                        r.mentions > 0,
                    ];
                    (0..4).all(|n| !pills[n] || is[n])
                };
                // Sections with nothing in them are left out (bar Rooms, so the list is never
                // bare). Rows are (which room, how tall): with thousands of rooms
                // only those in view are laid out.
                let row = |r: &RoomSummary| {
                    ROW + if r.threads.is_empty() {
                        0.0
                    } else {
                        r.threads.len() as f32 * THREAD_ROW + SPACE_2X
                    }
                };
                // (With people and rooms as one, the Rooms section is "Chats" and has both.)
                let one = self.layout.combined;
                // Which sections, in order: Invites and Favourites, then People, Rooms and the
                // custom ones as the account has them (`sdk::sections`), then Low priority. A
                // room tagged into a custom section is there and not where it would be (but an
                // invitation or a favourite stays one).
                let customs = self.sections.clone();
                fn custom_of<'a>(r: &'a RoomSummary, all: &[(String, String)]) -> Option<&'a str> {
                    r.custom.as_deref().filter(|t| {
                        !matches!(r.section, Section::Invite | Section::Fav)
                            && all.iter().any(|(c, _)| c == t)
                    })
                }
                let mut plan: Vec<(Option<Section>, &str, &str)> = customs
                    .iter()
                    .map(|(tag, name)| match tag.as_str() {
                        sdk::SECTION_PEOPLE => (Some(Section::Dm), "", "People"),
                        sdk::SECTION_CHATS => (Some(Section::Room), "", "Rooms"),
                        tag => (None, tag, name.as_str()),
                    })
                    .collect();
                // (Before the account's have been read: the two there always are.)
                if plan.is_empty() {
                    plan = vec![
                        (Some(Section::Dm), "", "People"),
                        (Some(Section::Room), "", "Rooms"),
                    ];
                }
                plan.insert(0, (Some(Section::Fav), "", "Favourites"));
                plan.insert(0, (Some(Section::Invite), "", "Invites"));
                plan.push((Some(Section::Low), "", "Low priority"));
                let groups: Vec<(&str, Vec<(usize, f32)>)> = plan
                    .iter()
                    .filter(|(s, ..)| !(one && *s == Some(Section::Dm)))
                    .map(|(s, tag, label)| {
                        (
                            if one && *s == Some(Section::Room) {
                                "Chats"
                            } else {
                                *label
                            },
                            self.rooms
                                .iter()
                                .enumerate()
                                .filter(|(_, r)| {
                                    let here = match s {
                                        Some(s) => {
                                            custom_of(r, &customs).is_none()
                                                && (r.section == *s
                                                    || (one
                                                        && *s == Section::Room
                                                        && r.section == Section::Dm))
                                        }
                                        None => custom_of(r, &customs) == Some(*tag),
                                    };
                                    here && kept(r)
                                        && within.as_ref().is_none_or(|w| w.contains(&r.id))
                                })
                                .map(|(n, r)| (n, row(r)))
                                .collect::<Vec<_>>(),
                        )
                    })
                    .filter(|(label, list)| !list.is_empty() || matches!(*label, "Rooms" | "Chats"))
                    .collect();
                // (AndyB: all of it as two sections instead, in `inbox_rank`'s order and by name
                // within that.)
                let groups = if style == ListStyle::AndyB {
                    let mut all: Vec<_> = groups.into_iter().flat_map(|(_, l)| l).collect();
                    all.sort_by_cached_key(|(n, _)| {
                        let r = &self.rooms[*n];
                        (inbox_rank(r), r.name.to_lowercase())
                    });
                    let read = all.partition_point(|(n, _)| inbox_rank(&self.rooms[*n]) < 10);
                    let rest = all.split_off(read);
                    vec![("Unread", all), ("Read", rest)]
                } else {
                    groups
                };
                let open: Vec<bool> = groups
                    .iter()
                    .map(|(l, _)| !self.layout.collapsed.iter().any(|c| c == l))
                    .collect();
                if style == ListStyle::Scrolling {
                    return self.sections_scrolling(ui, &groups, &open, gap);
                }
                egui::ScrollArea::vertical()
                    .id_salt("room list")
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        for (n, (label, list)) in groups.iter().enumerate() {
                            // (Resizable sections have a hairline between them.)
                            if !self.section_head(
                                ui,
                                label,
                                list,
                                open[n],
                                style == ListStyle::Resizable && n > 0,
                            ) {
                                continue;
                            }
                            // A section shows its first ten rooms or so: as much of it as its
                            // height, which the strip under it drags
                            // (remembered), up to all of it. The list as a whole scrolls.
                            // (Less the space under its last row: the strip and the next section's
                            // title are space enough.)
                            let tall = |rows: usize| {
                                (4.0 + list.iter().take(rows).map(|(_, h)| h).sum::<f32>()
                                    - (ROW - SPACE_10X))
                                    .max(0.0)
                            };
                            let (content, ten) = (tall(list.len()), tall(10));
                            let least = content.min(tall(1));
                            // (`Whole`: sections are whole and not for dragging.)
                            let resizable = style == ListStyle::Resizable;
                            let h = if resizable {
                                self.layout
                                    .sections
                                    .get(*label)
                                    .copied()
                                    .unwrap_or(ten)
                                    .clamp(least, content)
                            } else {
                                content
                            };
                            let (rect, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), h),
                                Sense::hover(),
                            );
                            let mut sec = ui.new_child(egui::UiBuilder::new().max_rect(rect));
                            // (Clipped a little under itself: a row's highlight reaches 4 px past
                            // it.)
                            sec.set_clip_rect(
                                Rect::from_min_max(
                                    rect.min - Vec2::new(SPACE_2X, 0.0),
                                    rect.max + Vec2::new(SPACE_2X, SPACE_1X),
                                )
                                .intersect(ui.clip_rect()),
                            );
                            let mut y = rect.top() + SPACE_1X;
                            for (n, rh) in list {
                                if y >= rect.bottom() {
                                    break;
                                }
                                let at = Rect::from_min_size(
                                    pos2(rect.left(), y),
                                    Vec2::new(rect.width(), *rh),
                                );
                                // (Only the rows in view are laid out.)
                                if sec.is_rect_visible(at) {
                                    let mut row =
                                        sec.new_child(egui::UiBuilder::new().max_rect(at));
                                    row.spacing_mut().item_spacing.y = gap;
                                    let r = self.rooms[*n].clone();
                                    self.room_row(&mut row, &r);
                                }
                                y += rh;
                            }
                            let (grip, drag) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), GRIP),
                                if resizable {
                                    Sense::DRAG
                                } else {
                                    Sense::hover()
                                },
                            );
                            if !resizable {
                                continue;
                            }
                            let drag = drag.on_hover_cursor(egui::CursorIcon::ResizeVertical);
                            if drag.dragged() {
                                // Dragged past the bottom (or top) of the list, it keeps going for
                                // as long as it is held
                                // there, faster the further past, the list scrolling to keep the
                                // strip where it is.
                                let (view, at) = (
                                    ui.clip_rect(),
                                    ui.ctx()
                                        .pointer_latest_pos()
                                        .map_or(grip.center().y, |p| p.y),
                                );
                                let past = (at - (view.bottom() - SPACE_4X)).max(0.0)
                                    + (at - (view.top() + SPACE_4X)).min(0.0);
                                let run = (past * 15.0).clamp(-2000.0, 2000.0)
                                    * ui.input(|i| i.stable_dt).min(0.1);
                                let to = (h + drag.drag_delta().y).clamp(least, content);
                                let ran = (to + run).clamp(least, content);
                                self.layout.sections.insert((*label).to_owned(), ran);
                                if ran != to {
                                    ui.scroll_with_delta(Vec2::new(0.0, to - ran));
                                    ui.ctx().request_repaint();
                                }
                            }
                        }
                    });
            })
            .response
            .rect
            .width();
        self.layout.left = Some(left);
    }

    /// The filter pills over the list (a setting): each turns on and off with a click, and the
    /// list is the rooms that are all of those that are on.
    const PILLS: [&str; 4] = ["Unread", "People", "Rooms", "Mentions"];
    fn filter_pills(&mut self, ui: &mut egui::Ui) {
        ui.add_space(SPACE_1_5X);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(SPACE_1_5X, SPACE_1_5X);
            for (n, label) in Self::PILLS.into_iter().enumerate() {
                let on = self.list_filter[n];
                let text = ui.painter().layout_no_wrap(
                    tr(label).to_owned(),
                    FontId::proportional(FONT_SIZE_BODY_SM),
                    c(if on { BG_CANVAS } else { TEXT_PRIMARY }),
                );
                let (rect, resp) =
                    ui.allocate_exact_size(text.size() + Vec2::new(SPACE_5X, 10.0), Sense::click());
                ui.painter().rect(
                    rect,
                    rect.height() / 2.0,
                    if on {
                        c(TEXT_PRIMARY)
                    } else if resp.hovered() {
                        veil(12)
                    } else {
                        Color32::TRANSPARENT
                    },
                    Stroke::new(1.0, c(BORDER)),
                    egui::StrokeKind::Inside,
                );
                ui.painter().galley(
                    rect.center() - text.size() / 2.0,
                    text,
                    Color32::PLACEHOLDER,
                );
                if resp
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    self.list_filter[n] = !on;
                    // (People and Rooms are each what the other is not: one of them at a time.)
                    if !on && (n == 1 || n == 2) {
                        self.list_filter[3 - n] = false;
                    }
                }
            }
        });
        ui.add_space(SPACE_0_5X);
    }

    /// A section's title: its chevron and name (a click folds it), with `hairline` a line along its
    /// top, and while folded the count of what waits in it. Returns whether it is open.
    fn section_head(
        &mut self,
        ui: &mut egui::Ui,
        label: &str,
        list: &[(usize, f32)],
        open: bool,
        hairline: bool,
    ) -> bool {
        let (rect, head) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), SECTION_LABEL),
            Sense::click(),
        );
        // (Across the panel's margins.)
        if hairline {
            ui.painter()
                .with_clip_rect(ui.clip_rect().expand2(Vec2::new(SPACE_2X, 0.0)))
                .hline(
                    (rect.left() - SPACE_2X)..=(rect.right() + SPACE_2X),
                    rect.top(),
                    Stroke::new(1.0, c(BORDER)),
                );
        }
        let chevron = self.icon(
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
                Rect::from_center_size(
                    pos2(rect.left() + SPACE_2X, rect.center().y),
                    Vec2::splat(SPACE_4X),
                ),
            );
        ui.painter().text(
            pos2(rect.left() + SPACE_5X, rect.center().y),
            egui::Align2::LEFT_CENTER,
            tr(label),
            FontId::proportional(FONT_SIZE_BODY_SM),
            c(TEXT_SECONDARY),
        );
        if head
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            self.toggle_section(label);
        }
        if !open {
            // Collapsed, it still says what waits in it: how many invitations, or rooms not read
            // (green where any has missed notifications, as a room's own count is).
            let waiting = |r: &RoomSummary| {
                r.section == Section::Invite || r.unread > 0 || r.notifs > 0 || r.marked
            };
            let (count, loud) = list
                .iter()
                .map(|(i, _)| &self.rooms[*i])
                .filter(|r| waiting(r))
                .fold((0, false), |(k, loud), r| {
                    (k + 1, loud || r.notifs > 0 || r.section == Section::Invite)
                });
            if count > 0 {
                let text = ui.painter().layout_no_wrap(
                    count.to_string(),
                    FontId::proportional(FONT_SIZE_BODY_XS),
                    if loud {
                        Color32::WHITE
                    } else {
                        ui.visuals().text_color()
                    },
                );
                let b = Rect::from_center_size(
                    pos2(0.0, rect.center().y),
                    Vec2::new((text.size().x + 10.0).max(18.0), 18.0),
                );
                let b = b.translate(Vec2::new(rect.right() - SPACE_2X - b.right(), 0.0));
                ui.painter()
                    .rect_filled(b, 9.0, if loud { c(ACCENT) } else { veil(24) });
                ui.painter()
                    .galley(b.center() - text.size() / 2.0, text, Color32::PLACEHOLDER);
            }
        }
        open
    }

    /// `ListStyle::Scrolling`: each section scrolls on its own, a hairline along its top. All but
    /// the last open one have a height (dragged, remembered, never more than their content);
    /// the last takes what is left.
    fn sections_scrolling(
        &mut self,
        ui: &mut egui::Ui,
        groups: &[(&str, Vec<(usize, f32)>)],
        open: &[bool],
        gap: f32,
    ) {
        let last_open = open.iter().rposition(|o| *o);
        for (n, (label, list)) in groups.iter().enumerate() {
            if !self.section_head(ui, label, list, open[n], n > 0) {
                continue;
            }
            let below: f32 = (n + 1..groups.len())
                .map(|m| SECTION_LABEL + if open[m] { ROW + GRIP } else { 0.0 })
                .sum();
            let room = (ui.available_height() - below).max(ROW);
            let key = egui::Id::unique(("section content", *label));
            let content: f32 = ui
                .ctx()
                .data(|d| d.get_temp(key))
                .unwrap_or(list.iter().map(|(_, h)| h).sum());
            let last = last_open == Some(n);
            let h = if last {
                room
            } else {
                self.layout
                    .sections
                    .get(*label)
                    .copied()
                    .unwrap_or(content)
                    .min(content)
                    .min(room)
            };
            let measured = ui
                .allocate_ui(Vec2::new(ui.available_width(), h), |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt(*label)
                        .auto_shrink(false)
                        .show_viewport(ui, |ui, view| {
                            let (mut y, mut skipped, w) = (4.0, 4.0, ui.available_width());
                            for (n, h) in list {
                                // (Only the rows in view are laid out.)
                                if y + h < view.top() || y > view.bottom() {
                                    skipped += h;
                                } else {
                                    ui.add_space(std::mem::take(&mut skipped));
                                    let (rect, _) =
                                        ui.allocate_exact_size(Vec2::new(w, *h), Sense::hover());
                                    let mut row =
                                        ui.new_child(egui::UiBuilder::new().max_rect(rect));
                                    row.spacing_mut().item_spacing.y = gap;
                                    let r = self.rooms[*n].clone();
                                    self.room_row(&mut row, &r);
                                }
                                y += h;
                            }
                            ui.add_space(skipped);
                        })
                        .content_size
                        .y
                })
                .inner;
            ui.ctx().data_mut(|d| d.insert_temp(key, measured));
            if !last {
                let (grip, drag) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), GRIP), Sense::DRAG);
                let drag = drag.on_hover_cursor(egui::CursorIcon::ResizeVertical);
                if drag.hovered() || drag.dragged() {
                    ui.painter().hline(
                        grip.x_range(),
                        grip.center().y,
                        Stroke::new(2.0, c(BORDER)),
                    );
                }
                if drag.dragged() {
                    self.layout.sections.insert(
                        (*label).to_owned(),
                        (h + drag.drag_delta().y).clamp(ROW, content.max(ROW)),
                    );
                }
            }
        }
    }

    /// The rail at the far left: our accounts, then (when in any spaces) "All chats", the space
    /// we are in and those with notifications missed in their rooms (the count is their badge),
    /// in tree order; click to switch to one. The rest are in the switcher.
    pub(crate) fn space_panel(&mut self, ui: &mut egui::Ui) {
        // Element Web's collapsed space panel: 64 px wide (as the designs have it), its 32 px
        // buttons 16 px apart (ours after the layout's own spacing), the user's avatar at the
        // top a little larger.
        const RAIL: f32 = SPACE_16X;
        let gap = 16.0 - ui.spacing().item_spacing.y;
        let missed = |m: &Maser, within: Option<&HashSet<OwnedRoomId>>| {
            m.rooms
                .iter()
                .filter(|r| within.is_none_or(|w| w.contains(&r.id)))
                .map(|r| r.notifs)
                .sum::<u64>()
        };
        let mut entries = vec![];
        if !self.spaces.is_empty() {
            entries.push((None, tr("All chats").to_owned(), None, missed(self, None)));
        }
        if self.rail_cache.is_none() {
            self.rail_cache = Some(
                self.space_tree(None)
                    .into_iter()
                    .map(|(_, s)| {
                        let n = missed(self, Some(&self.space_rooms(&s.id)));
                        (s.id, s.name, s.avatar, n)
                    })
                    .collect(),
            );
        }
        let all = self.layout.all_spaces;
        let mut spaces: Vec<_> = self
            .rail_cache
            .iter()
            .flatten()
            .filter(|(id, _, _, n)| all || *n > 0 || Some(id) == self.space.as_ref())
            .cloned()
            .collect();
        spaces.sort_by_key(|s| self.rail_rank(s.0.as_str()));
        entries.extend(
            spaces
                .into_iter()
                .map(|(id, name, avatar, n)| (Some(id), name, avatar, n)),
        );
        // What can be dragged to another place among its kind (accounts 0, spaces 1): its id,
        // where it is, and whether it is being dragged or was just dropped.
        let mut rail: Vec<(String, u8, Rect, bool, bool)> = vec![];
        egui::Panel::left("spaces")
            .resizable(false)
            .default_size(RAIL)
            .min_size(RAIL)
            .max_size(RAIL)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.add_space(SPACE_3X);
                            self.account_rail(ui, &mut rail, gap);
                            for (id, name, avatar, n) in entries {
                                let resp = self
                                    .space_avatar(
                                        ui,
                                        avatar.as_ref(),
                                        id.as_ref().map(|i| i.as_str()),
                                        &name,
                                        32.0,
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                                let resp = match &id {
                                    Some(i) => {
                                        let r = resp.interact(Sense::DRAG);
                                        rail.push((
                                            i.to_string(),
                                            1,
                                            r.rect,
                                            r.dragged(),
                                            r.drag_stopped(),
                                        ));
                                        r
                                    }
                                    None => resp,
                                };
                                // Its name at once (not after the usual pause): the rail is all
                                // initials and avatars.
                                if resp.hovered() && !resp.dragged() {
                                    egui::Tooltip::always_open(
                                        ui.ctx().clone(),
                                        resp.layer_id,
                                        resp.id,
                                        &resp,
                                    )
                                    .gap(4.0)
                                    .show(|ui| ui.label(&name));
                                }
                                // (The one showing: Element's 3 px border, a pixel clear of it.)
                                if self.space == id {
                                    ui.painter().rect_stroke(
                                        resp.rect.expand(1.0),
                                        12.0,
                                        Stroke::new(3.0, c(TEXT_PRIMARY)),
                                        egui::StrokeKind::Outside,
                                    );
                                }
                                if n > 0 {
                                    let count = ui.painter().layout_no_wrap(
                                        n.to_string(),
                                        FontId::proportional(FONT_SIZE_BODY_XS),
                                        Color32::WHITE,
                                    );
                                    let b = Rect::from_center_size(
                                        resp.rect.right_top() + Vec2::new(-2.0, SPACE_0_5X),
                                        Vec2::new((count.size().x + SPACE_2X).max(16.0), 16.0),
                                    );
                                    ui.painter().rect_filled(b, 8.0, c(ACCENT));
                                    ui.painter().galley(
                                        b.center() - count.size() / 2.0,
                                        count,
                                        Color32::PLACEHOLDER,
                                    );
                                }
                                if resp.clicked() {
                                    self.space = id;
                                }
                                ui.add_space(gap);
                            }
                            // One being dragged: a line where it would go, among its kind, and on
                            // release it goes there.
                            if let Some((key, kind, _, _, dropped)) =
                                rail.iter().find(|r| r.3 || r.4).cloned()
                                && let Some(p) = ui.input(|i| i.pointer.interact_pos())
                            {
                                let peers: Vec<_> =
                                    rail.iter().filter(|r| r.1 == kind && r.0 != key).collect();
                                let before = peers.iter().find(|r| p.y < r.2.center().y);
                                if let Some(y) = before
                                    .map(|r| r.2.top() - SPACE_2X)
                                    .or(peers.last().map(|r| r.2.bottom() + SPACE_2X))
                                {
                                    ui.painter().hline(
                                        ui.max_rect().x_range().shrink(SPACE_1_5X),
                                        y,
                                        Stroke::new(2.0, c(ACCENT)),
                                    );
                                }
                                ui.output_mut(|o| o.cursor_icon = egui::CursorIcon::Grabbing);
                                if dropped {
                                    let before = before.map(|r| r.0.clone());
                                    self.rail_move(kind, key, before);
                                }
                            }
                        })
                    });
                // At the foot of the rail: the app's settings.
                let foot = Rect::from_center_size(
                    pos2(ui.max_rect().center().x, ui.max_rect().bottom() - 26.0),
                    Vec2::splat(SPACE_8X),
                );
                if ui
                    .scope_builder(egui::UiBuilder::new().max_rect(foot), |ui| {
                        self.icon_button(ui, "settings")
                    })
                    .inner
                    .on_hover_text(tr("Settings"))
                    .clicked()
                {
                    self.settings = true;
                }
            });
    }

    /// Our accounts, at the top of the rail: a click shows that account's rooms alone, a
    /// shift-click turns it on or off beside the others, and a right-click opens its menu.
    /// One that is off is greyed out; while several are on, each has its colour as a line to its
    /// left.
    fn account_rail(
        &mut self,
        ui: &mut egui::Ui,
        rail: &mut Vec<(String, u8, Rect, bool, bool)>,
        gap: f32,
    ) {
        let mut accounts: Vec<(usize, Account)> =
            self.accounts.clone().into_iter().enumerate().collect();
        accounts.sort_by_key(|(_, a)| self.rail_rank(a.user.as_str()));
        // (With one account there is nothing to switch between: a click is its menu.)
        let only = accounts.len() == 1;
        for (n, a) in accounts {
            let on = self.account_on(&a.user);
            let resp = self
                .avatar(ui, a.avatar.as_ref(), a.user.as_str(), &a.name, 36.0)
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .interact(Sense::DRAG);
            rail.push((
                a.user.to_string(),
                0,
                resp.rect,
                resp.dragged(),
                resp.drag_stopped(),
            ));
            if resp.secondary_clicked() || (only && resp.clicked()) {
                egui::Popup::open_id(ui.ctx(), egui::Popup::default_response_id(&resp));
            } else if resp.clicked() {
                if ui.input(|i| i.modifiers.shift) {
                    self.set_account(&a.user, None, Some(!on));
                } else {
                    self.solo(&a.user);
                }
            }
            if on {
                self.account_line(
                    ui,
                    Rect::from_min_size(
                        pos2(ui.ctx().content_rect().left(), resp.rect.top()),
                        Vec2::new(3.0, SPACE_9X),
                    ),
                    std::slice::from_ref(&a.user),
                );
            } else {
                ui.painter().circle_filled(
                    resp.rect.center(),
                    18.5,
                    c(BG_CANVAS).gamma_multiply(0.7),
                );
            }
            let open = egui::Id::unique("account open");
            if ui.ctx().data(|d| d.get_temp::<usize>(open)) == Some(n) {
                ui.ctx().data_mut(|d| d.remove_temp::<usize>(open));
                egui::Popup::open_id(ui.ctx(), egui::Popup::default_response_id(&resp));
            }
            // (Opened above and by the hook, not by a click.)
            egui::Popup::menu(&resp)
                .open_memory(None)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .style(menu_style)
                .show(|ui| self.account_menu(ui, &a, on));
            ui.add_space(gap);
        }
        if !self.accounts.is_empty() && !self.spaces.is_empty() {
            let (line, _) = ui.allocate_exact_size(Vec2::new(SPACE_6X, 1.0), Sense::hover());
            ui.painter().rect_filled(line, 0.0, c(BORDER));
            ui.add_space(gap);
        }
    }

    /// Where an account or space comes in the rail: as dragged, else after those that were.
    fn rail_rank(&self, id: &str) -> usize {
        self.layout
            .rail
            .iter()
            .position(|k| k == id)
            .unwrap_or(usize::MAX)
    }

    /// An account (kind 0) or space (1) dragged to before another of its kind (or to their end).
    /// The order kept is of all of that kind, the spaces the rail is not showing included.
    fn rail_move(&mut self, kind: u8, key: String, before: Option<String>) {
        let mut all: Vec<String> = if kind == 0 {
            self.accounts.iter().map(|a| a.user.to_string()).collect()
        } else {
            self.space_tree(None)
                .into_iter()
                .map(|(_, s)| s.id.to_string())
                .collect()
        };
        all.sort_by_key(|k| self.rail_rank(k));
        all.retain(|k| *k != key);
        let at = before
            .and_then(|b| all.iter().position(|k| *k == b))
            .unwrap_or(all.len());
        all.insert(at, key);
        self.layout.rail.retain(|k| !all.contains(k));
        self.layout.rail.extend(all);
    }

    /// Who an account is, whether its rooms show, its colour, and managing it, logging it out
    /// or adding another.
    fn account_menu(&mut self, ui: &mut egui::Ui, a: &Account, on: bool) {
        ui.set_min_width(240.0);
        // (What is not a row of the menu: in from its edges, as the rows' text is.)
        let inset = egui::Margin::symmetric(SPACE_4X as i8, SPACE_1X as i8);
        egui::Frame::new().inner_margin(inset).show(ui, |ui| {
            ui.horizontal(|ui| {
                self.avatar(ui, a.avatar.as_ref(), a.user.as_str(), &a.name, 40.0);
                ui.vertical(|ui| {
                    ui.add(Label::new(bold(&a.name)).selectable(false));
                    ui.add(Label::new(
                        RichText::new(a.user.as_str())
                            .size(FONT_SIZE_BODY_SM)
                            .color(c(TEXT_SECONDARY)),
                    ));
                });
            });
            ui.add_space(SPACE_1X);
            let mut show = on;
            let only = self.only_on(&a.user);
            let shown = ui.add_enabled_ui(!only, |ui| {
                checkbox(ui, &mut show, tr("Show this account's rooms"))
            });
            if shown.inner.changed() || show != on {
                self.set_account(&a.user, None, Some(show));
            }
            ui.add_space(SPACE_1X);
            let mine = self.account_colour(&a.user);
            ui.horizontal(|ui| {
                for s in SWATCHES {
                    let (r, resp) = ui.allocate_exact_size(Vec2::splat(SPACE_5X), Sense::click());
                    ui.painter().circle_filled(r.center(), 7.0, rgb(s));
                    if rgb(s) == mine {
                        ui.painter().circle_stroke(
                            r.center(),
                            9.5,
                            Stroke::new(1.5, c(TEXT_PRIMARY)),
                        );
                    }
                    if resp
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        self.set_account(&a.user, Some(s), None);
                    }
                }
            });
        });
        ui.separator();
        if a.oidc && ui.button(tr("Manage account")).clicked() {
            self.send(Cmd::Manage(a.user.clone()));
            ui.close();
        }
        // (Asked about first, in a modal: it loses this device's keys.)
        if ui
            .button(RichText::new(tr("Log out")).color(c(CRITICAL)))
            .clicked()
        {
            self.logging_out = Some(a.user.clone());
            ui.close();
        }
        ui.separator();
        if ui.button(tr("Add another account")).clicked() {
            self.add_account();
            ui.close();
        }
    }

    pub(crate) fn toggle_section(&mut self, label: &str) {
        match self.layout.collapsed.iter().position(|c| c == label) {
            Some(i) => {
                self.layout.collapsed.remove(i);
            }
            None => self.layout.collapsed.push(label.to_owned()),
        }
    }

    /// The selected space (or "All chats"), which opens the space switcher, then the directory
    /// and new-chat buttons.
    fn room_list_header(&mut self, ui: &mut egui::Ui) {
        let space = self
            .space
            .as_ref()
            .and_then(|id| self.spaces.iter().find(|s| &s.id == id))
            .cloned();
        Self::header(ui, |ui| {
            let title = ui
                .scope_builder(egui::UiBuilder::new().sense(Sense::click()), |ui| {
                    ui.set_max_width(ui.available_width() - 84.0); // room for the two buttons
                    if let Some(s) = &space {
                        self.space_avatar(
                            ui,
                            s.avatar.as_ref(),
                            Some(s.id.as_str()),
                            &s.name,
                            24.0,
                        );
                    }
                    ui.add(
                        Label::new(
                            bold(space.as_ref().map_or(tr("All chats"), |s| &s.name))
                                .size(FONT_SIZE_BODY_LG),
                        )
                        .truncate()
                        .selectable(false),
                    );
                    let chevron = self.icon(ui.ctx(), "chevron-down");
                    ui.add(
                        egui::Image::from_texture((chevron, Vec2::splat(SPACE_4X)))
                            .tint(c(TEXT_SECONDARY)),
                    );
                })
                .response
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if std::mem::take(&mut self.space_open) {
                egui::Popup::open_id(ui.ctx(), egui::Popup::default_response_id(&title));
            }
            egui::Popup::menu(&title)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .style(menu_style)
                .show(|ui| self.space_menu(ui));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let plus = self
                    .icon_button(ui, "plus")
                    .on_hover_text(tr("New chat or room"));
                egui::Popup::menu(&plus).style(menu_style).show(|ui| {
                    if ui.button(tr("Start a chat")).clicked() {
                        self.show_dialog(Dialog::Dm(Picker::default()));
                    }
                    if ui.button(tr("Create a room")).clicked() {
                        self.show_dialog(Dialog::Create(RoomForm::default(), Picker::default()));
                    }
                });
                if self
                    .icon_button(ui, "explore")
                    .on_hover_text(tr("Explore rooms"))
                    .clicked()
                {
                    self.show_dialog(Dialog::Directory(String::new(), None));
                }
            });
        });
    }

    /// The space switcher: a filter (Enter takes the first match), "All chats", then the tree of
    /// joined spaces (or the flat matches while filtering).
    fn space_menu(&mut self, ui: &mut egui::Ui) {
        ui.set_width(280.0);
        let edit = ui.add(
            TextEdit::singleline(&mut self.space_filter)
                .margin(FIELD)
                .hint_text(tr("Filter spaces"))
                .desired_width(f32::INFINITY),
        );
        edit.request_focus(); // the only thing to type into while the switcher is open
        let q = self.space_filter.trim().to_lowercase();
        // With several accounts on, each one's spaces under its name (one that several are in,
        // under each).
        let on: Vec<Account> = self
            .accounts
            .iter()
            .filter(|a| self.account_on(&a.user))
            .cloned()
            .collect();
        let groups: Vec<Option<Account>> = if on.len() > 1 {
            on.into_iter().map(Some).collect()
        } else {
            vec![None]
        };
        let groups: Vec<(Option<Account>, Vec<(usize, Space)>)> = groups
            .into_iter()
            .map(|a| {
                let who = a.as_ref().map(|a| &a.user);
                let rows = if q.is_empty() {
                    self.space_tree(who)
                } else {
                    self.spaces
                        .iter()
                        .filter(|s| {
                            who.is_none_or(|u| s.who.contains(u))
                                && s.name.to_lowercase().contains(&q)
                        })
                        .map(|s| (0, s.clone()))
                        .collect()
                };
                (a, rows)
            })
            .filter(|(_, rows)| !rows.is_empty())
            .collect();
        let mut pick = None;
        // Up and Down move through the rows (from the first, again whenever the filter changes) and
        // Enter takes the one they are on.
        let rows = groups.iter().map(|g| g.1.len()).sum::<usize>() + q.is_empty() as usize;
        let at_id = egui::Id::unique("space cursor");
        let (was, mut at) = ui
            .data(|d| d.get_temp::<(String, usize)>(at_id))
            .filter(|(was, _)| *was == q)
            .unwrap_or_default();
        let step = ui.input(|i| {
            i.key_pressed(egui::Key::ArrowDown) as isize
                - i.key_pressed(egui::Key::ArrowUp) as isize
        });
        at = at.saturating_add_signed(step).min(rows.saturating_sub(1));
        let moved = step != 0 || was != q;
        ui.data_mut(|d| d.insert_temp(at_id, (q.clone(), at)));
        // (the field is refocused every frame, so it never reports losing focus)
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
        let mut n = 0;
        ui.add_space(SPACE_1X);
        egui::ScrollArea::vertical()
            .max_height(360.0)
            .min_scrolled_height(360.0)
            .show(ui, |ui| {
                if q.is_empty() {
                    if self.space_row(
                        ui,
                        0,
                        None,
                        None,
                        tr("All chats"),
                        self.space.is_none(),
                        (at == n).then_some(moved),
                    ) || (enter && at == n)
                    {
                        pick = Some(None);
                    }
                    n += 1;
                }
                for (a, rows) in &groups {
                    if let Some(a) = a {
                        ui.add_space(SPACE_1_5X);
                        ui.horizontal(|ui| {
                            let (dot, _) =
                                ui.allocate_exact_size(Vec2::new(14.0, 14.0), Sense::hover());
                            ui.painter().circle_filled(
                                dot.center(),
                                3.5,
                                self.account_colour(&a.user),
                            );
                            ui.add(
                                Label::new(
                                    RichText::new(a.user.as_str())
                                        .size(FONT_SIZE_BODY_XS)
                                        .color(c(TEXT_SECONDARY)),
                                )
                                .truncate()
                                .selectable(false),
                            );
                        });
                    }
                    for (depth, s) in rows {
                        if self.space_row(
                            ui,
                            *depth,
                            s.avatar.as_ref(),
                            Some(s.id.as_str()),
                            &s.name,
                            self.space.as_ref() == Some(&s.id),
                            (at == n).then_some(moved),
                        ) || (enter && at == n)
                        {
                            pick = Some(Some(s.id.clone()));
                        }
                        n += 1;
                    }
                }
                if groups.is_empty() {
                    ui.label(
                        RichText::new(if q.is_empty() {
                            tr("You are not in any spaces")
                        } else {
                            tr("No spaces match")
                        })
                        .color(c(TEXT_SECONDARY)),
                    );
                }
            });
        if let Some(space) = pick {
            self.space = space;
            self.space_filter.clear();
            ui.data_mut(|d| d.remove_temp::<(String, usize)>(at_id));
            ui.close();
        }
    }

    /// A space's avatar: a square with rounded corners (people and rooms are round), its
    /// initial until it has one; "All chats" (no id) is a house.
    fn space_avatar(
        &mut self,
        ui: &mut egui::Ui,
        avatar: Option<&OwnedMxcUri>,
        id: Option<&str>,
        name: &str,
        size: f32,
    ) -> egui::Response {
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
        let Some(id) = id else {
            ui.painter().rect_filled(rect, size / 4.0, c(BORDER));
            let home = self.icon(ui.ctx(), "home");
            egui::Image::from_texture((home, Vec2::splat(SPACE_12X)))
                .tint(c(TEXT_PRIMARY))
                .paint_at(
                    ui,
                    Rect::from_center_size(rect.center(), Vec2::splat(size * 0.5625)),
                );
            return resp;
        };
        match avatar.and_then(|u| self.tex(ui.ctx(), &format!("sq:{u}"))) {
            Some((tex, _)) => {
                ui.painter().image(
                    tex,
                    rect,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            None => {
                let (bg, fg) = decorative(id);
                ui.painter().rect_filled(rect, size / 4.0, c(bg));
                let initial = name
                    .chars()
                    .next()
                    .map(|ch| ch.to_uppercase().to_string())
                    .unwrap_or_default();
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    initial,
                    FontId::new((size * 0.4).max(9.0), bold_family()),
                    c(fg),
                );
            }
        }
        resp
    }

    fn space_row(
        &mut self,
        ui: &mut egui::Ui,
        depth: usize,
        avatar: Option<&OwnedMxcUri>,
        id: Option<&str>,
        name: &str,
        selected: bool,
        cursor: Option<bool>,
    ) -> bool {
        let bg = ui.painter().add(egui::Shape::Noop);
        let resp = ui
            .scope_builder(egui::UiBuilder::new().sense(Sense::click()), |ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), 32.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.add_space(SPACE_1X + depth as f32 * SPACE_4X);
                        self.space_avatar(ui, avatar, id, name, 24.0);
                        ui.add(
                            Label::new(RichText::new(name).size(FONT_SIZE_BODY_SM))
                                .truncate()
                                .selectable(false),
                        );
                    },
                );
            })
            .response;
        // (`cursor`: the keyboard is on this row, and has just moved to it.)
        if cursor == Some(true) {
            resp.scroll_to_me(None);
        }
        if selected || resp.hovered() || cursor.is_some() {
            ui.painter().set(
                bg,
                egui::Shape::rect_filled(
                    resp.rect,
                    6.0,
                    if cursor.is_some() {
                        c(BORDER)
                    } else if selected {
                        c(SELECTED)
                    } else {
                        veil(8)
                    },
                ),
            );
        }
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
    }

    /// Joined spaces (`who`'s, or everyone's) as a tree, depth first: (depth, space). Top level
    /// are those no joined space lists as a child.
    fn space_tree(&self, who: Option<&OwnedUserId>) -> Vec<(usize, Space)> {
        let spaces: Vec<&Space> = self
            .spaces
            .iter()
            .filter(|s| who.is_none_or(|u| s.who.contains(u)))
            .collect();
        let children: HashSet<&OwnedRoomId> = spaces.iter().flat_map(|s| &s.children).collect();
        let mut stack: Vec<(usize, &Space)> = spaces
            .iter()
            .copied()
            .rev()
            .filter(|s| !children.contains(&s.id))
            .map(|s| (0, s))
            .collect();
        let (mut out, mut seen) = (vec![], HashSet::new());
        while let Some((depth, s)) = stack.pop() {
            if !seen.insert(&s.id) {
                continue;
            } // a space can sit in several, or in a loop: list it once
            out.push((depth, s.clone()));
            stack.extend(
                spaces
                    .iter()
                    .copied()
                    .rev()
                    .filter(|c| s.children.contains(&c.id))
                    .map(|c| (depth + 1, c)),
            );
        }
        out.extend(
            spaces
                .iter()
                .copied()
                .filter(|s| !seen.contains(&s.id))
                .map(|s| (0, s.clone())),
        ); // only reachable through a loop
        out
    }

    /// Every room in a space, through its subspaces.
    fn space_rooms(&self, space: &OwnedRoomId) -> HashSet<OwnedRoomId> {
        let (mut out, mut stack) = (HashSet::new(), vec![space.clone()]);
        while let Some(id) = stack.pop() {
            if let Some(s) = self.spaces.iter().find(|s| s.id == id) {
                stack.extend(
                    s.children
                        .iter()
                        .filter(|c| out.insert((*c).clone()))
                        .cloned(),
                );
            }
        }
        out
    }

    fn room_row(&mut self, ui: &mut egui::Ui, r: &RoomSummary) {
        let sel = self.selected.as_ref() == Some(&r.id);
        // Background goes in a placeholder shape and is sized from the row's final rect:
        // `max_rect` inside a scroll area is everything below, not the row.
        let bg = ui.painter().add(egui::Shape::Noop);
        // The preview takes the clicks on it when it has a link: those not on the link are the
        // row's all the same.
        let mut preview: Option<(egui::Response, bool)> = None;
        let resp = ui
            .scope_builder(egui::UiBuilder::new().sense(Sense::click()), |ui| {
                // Fixed-height row (a nested layout would otherwise take the whole scroll area);
                // the right column first (right to left) so the text column truncates to what is
                // left.
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width() - SPACE_2X, 40.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        // Right column: when the previewed message was sent, over a count of missed
                        // notifications (green) or, for a room that is merely unread, a grey dot.
                        let when = ui.painter().layout_no_wrap(
                            if r.at > 0 { brief(r.at) } else { String::new() },
                            FontId::proportional(FONT_SIZE_BODY_XS),
                            c(TEXT_SECONDARY),
                        );
                        let count = ui.painter().layout_no_wrap(
                            if r.notifs > 0 {
                                r.notifs.to_string()
                            } else {
                                String::new()
                            },
                            FontId::proportional(FONT_SIZE_BODY_XS),
                            Color32::WHITE,
                        );
                        let badge = Vec2::new((count.size().x + 10.0).max(18.0), 18.0);
                        // A call going on: a camera at the far right, the badge to its left.
                        let cam = if r.call { 22.0 } else { 0.0 };
                        let (side, _) = ui.allocate_exact_size(
                            Vec2::new(when.size().x.max(badge.x + cam), 40.0),
                            Sense::hover(),
                        );
                        ui.painter().galley(
                            pos2(side.right() - when.size().x, side.top() + SPACE_0_5X),
                            when,
                            Color32::PLACEHOLDER,
                        );
                        if r.call {
                            let tex = self.icon(ui.ctx(), "video-call-solid");
                            egui::Image::from_texture((tex, Vec2::splat(SPACE_12X)))
                                .tint(c(ACCENT))
                                .paint_at(
                                    ui,
                                    Rect::from_min_size(
                                        pos2(side.right() - 18.0, side.bottom() - 18.0),
                                        Vec2::splat(18.0),
                                    ),
                                );
                        }
                        let b = Rect::from_min_size(
                            pos2(side.right() - cam - badge.x, side.bottom() - badge.y),
                            badge,
                        );
                        // (Something unsent matters more than what is unread.)
                        if r.unsent {
                            crate::timeline::bang(
                                ui.painter(),
                                pos2(b.right() - 9.0, b.center().y),
                            );
                        } else if r.notifs > 0 {
                            ui.painter().rect_filled(b, 9.0, c(ACCENT));
                            ui.painter().galley(
                                b.center() - count.size() / 2.0,
                                count,
                                Color32::PLACEHOLDER,
                            );
                        } else if r.unread > 0 || r.marked {
                            ui.painter().circle_filled(
                                pos2(b.right() - 9.0, b.center().y),
                                4.0,
                                c(TEXT_SECONDARY),
                            );
                        }
                        ui.allocate_ui_with_layout(
                            Vec2::new(ui.available_width(), 40.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                self.avatar(ui, r.avatar.as_ref(), r.id.as_str(), &r.name, 40.0);
                                ui.vertical(|ui| {
                                    ui.set_max_width(ui.available_width());
                                    let name =
                                        Label::new(bold(&r.name)).truncate().selectable(false);
                                    if r.hadron {
                                        // (a row no taller than the name, as without the mark)
                                        ui.spacing_mut().interact_size.y = 0.0;
                                        ui.horizontal(|ui| {
                                            ui.scope(|ui| {
                                                ui.set_max_width(ui.available_width() - 22.0);
                                                ui.add(name);
                                            });
                                            self.invisible_mark(ui, 14.0);
                                        });
                                    } else {
                                        ui.add(name);
                                    }
                                    // Formatted as the timeline has it (its first line's worth),
                                    // links and all.
                                    // ponytail: parsed afresh each frame for each row on screen;
                                    // cache per room if a long list of formatted previews shows in
                                    // a profile.
                                    match &r.rich {
                                        Some((lead, html)) => {
                                            preview = Some(
                                                rich(
                                                    html,
                                                    lead,
                                                    FONT_SIZE_BODY_SM,
                                                    c(TEXT_SECONDARY),
                                                )
                                                .inline(FONT_SIZE_BODY_SM)
                                                .show(ui, true, Sense::hover()),
                                            )
                                        }
                                        None => {
                                            preview = Some(
                                                Text::plain(
                                                    r.preview.as_deref().unwrap_or(""),
                                                    FONT_SIZE_BODY_SM,
                                                    c(TEXT_SECONDARY),
                                                )
                                                .inline(FONT_SIZE_BODY_SM)
                                                .show(ui, true, Sense::hover()),
                                            )
                                        }
                                    }
                                });
                            },
                        );
                    },
                );
            })
            .response
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        self.row_rects
            .push((resp.rect.intersect(ui.clip_rect()), r.id.clone()));
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListItem, true, sel, &r.name));
        if resp.gained_focus() {
            resp.scroll_to_me(None);
        }
        // Where F6 lands in the list: the open room, else the first.
        stop(ui.ctx(), "rooms", resp.id, sel);
        let menu_key = resp.has_focus() && menu_key(ui.ctx());
        let (clicked, secondary) =
            preview.map_or((resp.clicked(), resp.secondary_clicked()), |(p, opened)| {
                (
                    resp.clicked() || (p.clicked() && !opened),
                    resp.secondary_clicked() || p.secondary_clicked(),
                )
            });
        if sel || resp.contains_pointer() {
            let colour = if sel { c(SELECTED) } else { veil(8) };
            ui.painter().set(
                bg,
                egui::Shape::rect_filled(
                    resp.rect.expand2(Vec2::new(SPACE_1X, SPACE_1X)),
                    8.0,
                    colour,
                ),
            );
        }
        // With several accounts on, whose room this is: their colours in a dog-ear at the row's
        // top, against the list's left edge.
        self.account_ear(
            ui,
            resp.rect.left_top() - Vec2::new(SPACE_2X, SPACE_1X),
            8.0,
            &r.who,
        );
        let invite = r.section == Section::Invite;
        // An invitation is answered from its menu; any other room opens.
        if secondary || menu_key || (invite && clicked) {
            // (Under the pointer, or under the row when it was the keyboard.)
            let at = ui
                .ctx()
                .pointer_latest_pos()
                .filter(|p| resp.rect.contains(*p));
            if at.is_none() {
                menu_from(ui.ctx(), resp.id);
            }
            let at = at.unwrap_or(resp.rect.left_bottom() + Vec2::new(SPACE_10X, 0.0));
            self.room_menu = Some((r.id.clone(), at));
            ui.ctx().request_discard("menu");
        } else if clicked {
            self.open(r.id.clone());
        }
        ui.add_space(SPACE_2X);
        // Its threads, as a one-deep tree hanging off the avatar: a name and a line of preview
        // each.
        let gap = std::mem::replace(&mut ui.spacing_mut().item_spacing.y, 0.0);
        let line = Stroke::new(1.0, c(BORDER));
        for (k, t) in r.threads.iter().enumerate() {
            let (rect, row) = ui.allocate_exact_size(
                Vec2::new(ui.available_width() - SPACE_2X, THREAD_ROW),
                Sense::click(),
            );
            let open = sel
                && self.panel == Panel::Thread
                && self.thread.as_ref().is_some_and(|x| x.root == t.root);
            let text = rect.with_min_x(rect.left() + SPACE_10X);
            if open || row.contains_pointer() {
                ui.painter().rect_filled(
                    text.expand2(Vec2::new(SPACE_1X, 0.0)),
                    4.0,
                    if open { c(SELECTED) } else { veil(8) },
                );
            }
            // The trunk comes down from the avatar (through the gap under the room, for the first)
            // and stops at the last branch.
            let (x, y) = (rect.left() + SPACE_5X, rect.center().y);
            ui.painter().vline(
                x,
                (rect.top() - if k == 0 { 8.0 } else { 0.0 })..=(if k + 1 == r.threads.len() {
                    y
                } else {
                    rect.bottom()
                }),
                line,
            );
            ui.painter().hline(x..=(x + 14.0), y, line);
            let mut inner = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(text)
                    .layout(Layout::right_to_left(Align::Center)),
            );
            // Right column, as a room's: when it was last replied to, over what we have missed in
            // it.
            let when = inner.painter().layout_no_wrap(
                brief(t.ts),
                FontId::proportional(FONT_SIZE_BODY_XS),
                c(TEXT_SECONDARY),
            );
            inner.allocate_ui_with_layout(
                Vec2::new(when.size().x.max(16.0), THREAD_ROW),
                Layout::top_down(Align::RIGHT),
                |ui| {
                    ui.add_space(SPACE_1X);
                    let (r, _) = ui.allocate_exact_size(when.size(), Sense::hover());
                    ui.painter().galley(r.min, when, Color32::PLACEHOLDER);
                    crate::panels::thread_badge(ui, t);
                },
            );
            // As a room's row in small: its name (the root message) over its newest reply.
            // (Each formatted as a room's preview is: its first line's worth, links and all.)
            let line =
                |rich_: &Option<(String, String)>, plain: &str, size: f32, colour: Color32| {
                    match rich_ {
                        Some((lead, html)) => rich(html, lead, size, colour),
                        None => Text::plain(plain, size, colour),
                    }
                    .inline(size)
                };
            let name = line(
                &t.name_rich,
                &t.name,
                FONT_SIZE_BODY_SM,
                inner.visuals().text_color(),
            )
            .strong();
            let size = inner.available_size();
            let (said, opened) = inner
                .allocate_ui_with_layout(size, Layout::top_down(Align::LEFT), |ui| {
                    ui.add_space(SPACE_0_5X);
                    let (name, on_link) = name.show(ui, true, Sense::hover());
                    let (said, opened) = line(
                        &t.rich,
                        t.preview.as_deref().unwrap_or(""),
                        FONT_SIZE_BODY_SM,
                        c(TEXT_SECONDARY),
                    )
                    .show(ui, true, Sense::hover());
                    (name.clicked() || said.clicked(), on_link || opened)
                })
                .inner;
            if row
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
                || (said && !opened)
            {
                self.open(r.id.clone());
                self.open_thread(t.root.clone());
            }
        }
        if !r.threads.is_empty() {
            ui.add_space(SPACE_2X);
        }
        ui.spacing_mut().item_spacing.y = gap;
    }

    /// The menu opened by right-clicking a room (or clicking an invitation). Called before the
    /// list is laid out, as `message_menu` is.
    pub(crate) fn room_menu(&mut self, ctx: &egui::Context) {
        let Some((id, pos)) = self.room_menu.clone() else {
            return;
        };
        let Some(r) = self.rooms.iter().find(|r| r.id == id).cloned() else {
            self.room_menu = None;
            return;
        };
        let mut open = true;
        let menu = egui::Id::unique("room menu");
        let anim = instant(ctx, menu);
        egui::Popup::new(
            menu,
            ctx.clone(),
            egui::PopupAnchor::Position(pos),
            egui::LayerId::new(egui::Order::Foreground, menu),
        )
        .kind(egui::PopupKind::Menu)
        .layout(Layout::top_down_justified(Align::Min))
        .style(menu_style)
        .open_bool(&mut open)
        .show(|ui| {
            // As the account whose room (or invitation) it is.
            let whose = self
                .acting
                .clone()
                .filter(|a| r.who.contains(a))
                .or_else(|| r.who.first().cloned());
            let mut ask = |m: &mut Maser, cmd: RoomCmd| m.send_as(whose.clone(), Cmd::Rooms(cmd));
            menu_focus(ui);
            if r.section == Section::Invite {
                if ui.button(tr("Accept invitation")).clicked() {
                    ask(self, RoomCmd::Join(id.to_string()));
                }
                if ui
                    .button(RichText::new(tr("Decline")).color(c(CRITICAL)))
                    .clicked()
                {
                    ask(self, RoomCmd::Leave(id.clone()));
                }
                return;
            }
            let (fav, low) = (r.section == Section::Fav, r.section == Section::Low);
            if ui
                .button(if fav {
                    tr("Remove from favourites")
                } else {
                    tr("Favourite")
                })
                .clicked()
            {
                ask(self, RoomCmd::Tag(id.clone(), true, !fav));
            }
            if ui
                .button(if low {
                    tr("Not low priority")
                } else {
                    tr("Low priority")
                })
                .clicked()
            {
                ask(self, RoomCmd::Tag(id.clone(), false, !low));
            }
            // Its custom section: one of those there are, a new one, or none.
            ui.menu_button(tr("Move to section"), |ui| {
                for (tag, name) in self.sections.clone() {
                    if !tag.starts_with(sdk::SECTION_TAG) {
                        continue;
                    }
                    let here = r.custom.as_deref() == Some(tag.as_str());
                    if ui.radio(here, name).clicked() && !here {
                        ask(self, RoomCmd::Section(id.clone(), Some(tag)));
                    }
                }
                if r.custom.is_some() && ui.button(tr("None")).clicked() {
                    ask(self, RoomCmd::Section(id.clone(), None));
                }
                if ui.button(tr("New section…")).clicked() {
                    self.new_section = Some((id.clone(), whose.clone(), String::new()));
                }
            });
            let dm = r.dm.is_some();
            if ui
                .button(if dm {
                    tr("Move to Rooms")
                } else {
                    tr("Move to People")
                })
                .clicked()
            {
                ask(self, RoomCmd::Direct(id.clone(), !dm));
            }
            // By what the row claims: its dot or count (messages not read, or the flag) means it
            // can be marked read.
            let unread = r.marked || r.unread > 0 || r.notifs > 0;
            if ui
                .button(if unread {
                    tr("Mark as read")
                } else {
                    tr("Mark as unread")
                })
                .clicked()
            {
                ask(self, RoomCmd::Unread(id.clone(), !unread));
            }
            if ui.button(tr("Copy link")).clicked() {
                ask(self, RoomCmd::Link(id.clone()));
            }
            if ui
                .button(RichText::new(tr("Leave room")).color(c(CRITICAL)))
                .clicked()
            {
                ask(self, RoomCmd::Leave(id.clone()));
            }
        });
        ctx.global_style_mut(|s| s.animation_time = anim);
        if !open {
            self.room_menu = None;
            menu_closed(ctx);
        }
    }
}

/// A thread under its room in the list: its name and a line of preview.
const THREAD_ROW: f32 = SPACE_9X;
/// A room's row: 40 of avatar and 8 under it, each followed by the list's item spacing.
const ROW: f32 = 54.0;

/// A menu about to be shown is there at once: its first (measuring) pass is redone rather than
/// shown blank, and it does not fade in. Returns the animation time to put back after showing it.
pub(crate) fn instant(ctx: &egui::Context, menu: egui::Id) -> f32 {
    if !egui::Popup::is_id_open(ctx, menu) {
        ctx.request_discard("menu");
    }
    // ponytail: `Popup` has no `fade_in(false)`, so animations are off while it is laid out.
    let t = ctx.global_style().animation_time;
    ctx.global_style_mut(|s| s.animation_time = 1e-6);
    t
}
