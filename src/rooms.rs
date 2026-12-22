//! Finding, making and managing rooms: the directory, new chats and rooms, inviting people and
//! room settings. One modal (`Dialog`) at a time; the SDK side of each is `run`.

use super::*;
use matrix_sdk::ruma;
use std::path::{Path, PathBuf};

/// Choosing people: what is typed, what the user directory found for it, and who is chosen.
#[derive(Clone, Default)]
pub(crate) struct Picker {
    pub(crate) query: String,
    pub(crate) results: Vec<Member>,
    pub(crate) chosen: Vec<Member>,
}

/// A room's editable details, for creating one or changing an existing one.
#[derive(Clone, Default)]
pub(crate) struct RoomForm {
    pub(crate) name: String,
    pub(crate) topic: String,
    /// A newly picked avatar image.
    pub(crate) avatar: Option<PathBuf>,
    pub(crate) public: bool,
    /// A hadron room (creating only): encrypted with MLS and held by its members' devices.
    pub(crate) hadron: bool,
    /// Encrypted already (settings only): it cannot be turned off again.
    pub(crate) encrypted: bool,
    /// Turn encryption on (settings only).
    pub(crate) encrypt: bool,
}

/// A room in the public directory.
#[derive(Clone)]
pub(crate) struct DirRoom {
    pub(crate) id: OwnedRoomId,
    pub(crate) name: String,
    pub(crate) alias: Option<String>,
    pub(crate) topic: Option<String>,
    pub(crate) avatar: Option<OwnedMxcUri>,
    pub(crate) members: u64,
}

#[derive(Clone)]
pub(crate) enum Dialog {
    /// Start a chat with the chosen people.
    Dm(Picker),
    Create(RoomForm, Picker),
    /// Invite more people to a room.
    Invite(OwnedRoomId, Picker),
    Settings(OwnedRoomId, RoomForm),
    /// The public room directory: search text, results (None while loading).
    Directory(String, Option<Vec<DirRoom>>),
}

/// What the dialogs ask of the SDK.
pub(crate) enum RoomCmd {
    /// Search the user directory.
    Users(String),
    /// Search the public room directory.
    Directory(String),
    /// Join a room by id or alias.
    Join(String),
    StartDm(Vec<OwnedUserId>),
    Create {
        name: String,
        avatar: Option<PathBuf>,
        public: bool,
        invite: Vec<OwnedUserId>,
        /// Held by its members' devices, not the server (always, with no server).
        hadron: bool,
    },
    Invite(OwnedRoomId, Vec<OwnedUserId>),
    /// Favourite (true) or low priority (false), on or off.
    Tag(OwnedRoomId, bool, bool),
    /// Into that custom section of the room list (its tag), or out of any.
    Section(OwnedRoomId, Option<String>),
    /// Into a new section of that name.
    NewSection(OwnedRoomId, String),
    /// Count the room as a direct chat (People) or not: m.direct.
    Direct(OwnedRoomId, bool),
    /// Mark as unread, or as read (the flag off, and a receipt on the newest message).
    Unread(OwnedRoomId, bool),
    /// Copy a `matrix:` link to the room to the clipboard.
    Link(OwnedRoomId),
    /// Leave a room, or decline an invitation to it.
    Leave(OwnedRoomId),
    /// Change what is given; `encrypt` turns encryption on.
    Set {
        room: OwnedRoomId,
        name: Option<String>,
        topic: Option<String>,
        avatar: Option<PathBuf>,
        encrypt: bool,
    },
    /// Remove someone from a room (true: ban them from it), with a reason.
    Remove(OwnedRoomId, OwnedUserId, bool, String),
    /// Give someone a power level.
    Level(OwnedRoomId, OwnedUserId, i64),
    /// Load an image pack for its editor (`Maser::pack`): a room's, or (None) the user's own.
    Pack(Option<OwnedRoomId>),
    /// Upload an image for the pack being edited.
    PackImage(PathBuf),
    /// Write a pack: the room's (state `key`) or the user's own, and whether the room's is used
    /// everywhere. `open`: the room on screen, whose emoji are then read again.
    PackSave {
        room: Option<OwnedRoomId>,
        key: String,
        content: serde_json::Value,
        everywhere: bool,
        open: Option<OwnedRoomId>,
    },
}

impl RoomCmd {
    /// The room this is about, for those that are about one we may be in.
    pub(crate) fn room(&self) -> Option<OwnedRoomId> {
        match self {
            RoomCmd::Invite(r, _)
            | RoomCmd::Tag(r, ..)
            | RoomCmd::Direct(r, _)
            | RoomCmd::Unread(r, _)
            | RoomCmd::Link(r)
            | RoomCmd::Leave(r)
            | RoomCmd::Set { room: r, .. }
            | RoomCmd::Remove(r, ..)
            | RoomCmd::Level(r, ..) => Some(r.clone()),
            RoomCmd::Pack(r) | RoomCmd::PackSave { room: r, .. } => r.clone(),
            _ => None,
        }
    }
}

impl Picker {
    /// The chosen, or failing that whoever's Matrix id is typed in full.
    fn users(&self) -> Vec<OwnedUserId> {
        let typed = self.query.trim();
        let ids: Vec<&str> = if self.chosen.is_empty() {
            vec![typed]
        } else {
            self.chosen.iter().map(|m| m.id.as_str()).collect()
        };
        ids.into_iter()
            .filter_map(|id| OwnedUserId::try_from(id).ok())
            .collect()
    }

    /// Who could be added: the directory's matches, led by the typed Matrix id if it is one.
    fn candidates(&self) -> Vec<Member> {
        let mut rows = self.results.clone();
        if let Ok(u) = <&UserId>::try_from(self.query.trim())
            && !rows.iter().any(|m| m.id == u.as_str())
        {
            rows.insert(
                0,
                Member {
                    id: u.to_string(),
                    name: u.localpart().to_owned(),
                    avatar: None,
                    resolved: true,
                },
            );
        }
        rows.retain(|m| !self.chosen.iter().any(|c| c.id == m.id));
        rows
    }

    fn choose(&mut self, m: Member) {
        self.chosen.push(m);
        self.query.clear();
        self.results.clear();
    }
}

impl Maser {
    pub(crate) fn show_dialog(&mut self, d: Dialog) {
        // As whoever is talking in the open room, unless the dialog's picker says otherwise.
        self.dialog_as = self
            .acting
            .clone()
            .or_else(|| self.accounts.first().map(|a| a.user.clone()));
        if let Dialog::Directory(q, _) = &d {
            self.send_as(
                self.dialog_as.clone(),
                Cmd::Rooms(RoomCmd::Directory(q.clone())),
            );
        }
        (self.dialog, self.dialog_busy, self.dialog_err) = (Some(d), false, None);
    }

    /// The settings dialog for the open room, filled in with how it is now.
    pub(crate) fn room_settings(&mut self) {
        let Some(r) = self
            .selected
            .as_ref()
            .and_then(|id| self.rooms.iter().find(|r| &r.id == id))
            .cloned()
        else {
            return;
        };
        let topic = self.topic.as_ref().map(|t| t.0.clone()).unwrap_or_default();
        self.show_dialog(Dialog::Settings(
            r.id,
            RoomForm {
                name: r.name,
                topic,
                encrypted: r.encrypted,
                ..Default::default()
            },
        ));
    }

    /// The picker of whichever dialog is open, for search results to land in.
    pub(crate) fn picker_mut(&mut self) -> Option<&mut Picker> {
        match self.dialog.as_mut()? {
            Dialog::Dm(p) | Dialog::Create(_, p) | Dialog::Invite(_, p) => Some(p),
            _ => None,
        }
    }

    /// Set the open dialog's search text (as typing it would) and search.
    pub(crate) fn dialog_find(&mut self, q: &str) {
        match &mut self.dialog {
            Some(Dialog::Directory(cur, res)) => {
                *cur = q.to_owned();
                *res = None;
                self.send_as(
                    self.dialog_as.clone(),
                    Cmd::Rooms(RoomCmd::Directory(q.to_owned())),
                );
            }
            _ => {
                if let Some(p) = self.picker_mut() {
                    p.query = q.to_owned();
                    p.results.clear();
                    self.send_as(
                        self.dialog_as.clone(),
                        Cmd::Rooms(RoomCmd::Users(q.to_owned())),
                    );
                }
            }
        }
    }

    /// Pick the first candidate (person, or directory room to join).
    pub(crate) fn dialog_choose(&mut self) {
        if let Some(Dialog::Directory(_, Some(found))) = &self.dialog
            && let Some(r) = found.first().cloned()
        {
            self.join(&r);
        } else if let Some(p) = self.picker_mut()
            && let Some(m) = p.candidates().into_iter().next()
        {
            p.choose(m);
        }
    }

    fn join(&mut self, r: &DirRoom) {
        if self.rooms.iter().any(|x| x.id == r.id) {
            self.dialog = None;
            self.open(r.id.clone());
            return;
        }
        self.dialog_busy = true;
        self.send_as(
            self.dialog_as.clone(),
            Cmd::Rooms(RoomCmd::Join(
                r.alias.clone().unwrap_or_else(|| r.id.to_string()),
            )),
        );
    }

    /// Do what the open dialog's main button does, if it is filled in enough.
    pub(crate) fn dialog_submit(&mut self) {
        let cmd = match self.dialog.as_ref() {
            Some(Dialog::Dm(p)) if !p.users().is_empty() => RoomCmd::StartDm(p.users()),
            Some(Dialog::Create(f, p)) if !f.name.trim().is_empty() => RoomCmd::Create {
                name: f.name.trim().to_owned(),
                avatar: f.avatar.clone(),
                public: f.public,
                invite: p.users(),
                hadron: f.hadron,
            },
            Some(Dialog::Invite(room, p)) if !p.users().is_empty() => {
                RoomCmd::Invite(room.clone(), p.users())
            }
            Some(Dialog::Settings(room, f)) => {
                let was = self
                    .rooms
                    .iter()
                    .find(|r| &r.id == room)
                    .map(|r| r.name.clone())
                    .unwrap_or_default();
                let topic = self.topic.as_ref().map(|t| t.0.clone()).unwrap_or_default();
                RoomCmd::Set {
                    room: room.clone(),
                    name: Some(f.name.trim().to_owned()).filter(|n| !n.is_empty() && *n != was),
                    topic: Some(f.topic.trim().to_owned()).filter(|t| *t != topic.trim()),
                    avatar: f.avatar.clone(),
                    encrypt: f.encrypt && !f.encrypted,
                }
            }
            _ => return,
        };
        (self.dialog_busy, self.dialog_err) = (true, None);
        self.send_as(self.dialog_as.clone(), Cmd::Rooms(cmd));
    }

    pub(crate) fn dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.dialog.take() else {
            return;
        };
        let (title, action) = match &d {
            Dialog::Dm(_) => (tr("Start a chat"), tr("Start chat")),
            Dialog::Create(..) => (tr("Create a room"), tr("Create room")),
            Dialog::Invite(..) => (tr("Invite people"), tr("Invite")),
            Dialog::Settings(..) => (tr("Room settings"), tr("Save")),
            Dialog::Directory(..) => (tr("Explore rooms"), ""),
        };
        let ready = match &d {
            Dialog::Dm(p) | Dialog::Invite(_, p) => !p.users().is_empty(),
            Dialog::Create(f, _) => !f.name.trim().is_empty(),
            _ => true,
        };
        let (mut close, mut submit, mut join, mut pack) = (false, false, None, None);
        // Hung from a fixed top (not centred): it grows downwards as results come in, and nothing
        // in it moves.
        let id = egui::Id::unique("dialog");
        let top = (ctx.content_rect().height() * 0.15).max(24.0);
        let resp = dialog(id, ctx)
            .area(
                egui::Modal::default_area(id).anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, top)),
            )
            .show(ctx, |ui| {
                ui.set_width(MEDIUM);
                ui.label(bold(title).size(FONT_SIZE_HEADING_SM));
                ui.add_space(SPACE_2X);
                match &mut d {
                    Dialog::Dm(p) | Dialog::Invite(_, p) => self.picker(ui, p, true),
                    Dialog::Create(f, p) => {
                        self.room_form(ui, f, None);
                        ui.add_space(SPACE_2X);
                        // The room's type, as Element Tachyon asks it. With no homeserver (every
                        // account on a mixnet) there is only the one.
                        field_label(ui, tr("Room type"));
                        if self
                            .accounts
                            .iter()
                            .all(|a| a.transport.pigeonhole.is_some())
                        {
                            f.hadron = true;
                        } else {
                            radio(
                                ui,
                                &mut f.hadron,
                                false,
                                tr("Standard: a room on your homeserver"),
                            );
                        }
                        // (Where some account has them on.)
                        // ponytail: not asked of the account the room is made on; it says why
                        // when that one has them off.
                        if self.accounts.iter().any(|a| a.transport.on()) {
                            ui.horizontal(|ui| {
                                radio(ui, &mut f.hadron, true, tr("Invisible chat (Hadron)"));
                                self.invisible_mark(ui, 16.0);
                            });
                        }
                        if f.hadron {
                            help(
                                ui,
                                tr(
                                    "Kept only on its members' devices. No server sees the room, \
                                     or who is in it. Needs recovery set up (Settings, Transport).",
                                ),
                            );
                            ui.label(marked(
                                tr(
                                    "Experimental. An invisible chat exists only on its members' \
                                     devices: nothing is kept on a server, so it cannot be \
                                     restored if every member signs out or loses their device.",
                                ),
                                FONT_SIZE_BODY_SM,
                                TEXT_CRITICAL_PRIMARY,
                            ));
                        } else {
                            ui.add_space(SPACE_2X);
                            radio(
                                ui,
                                &mut f.public,
                                false,
                                tr("Private: by invitation only, encrypted"),
                            );
                            radio(
                                ui,
                                &mut f.public,
                                true,
                                tr("Public: anyone can find and join it"),
                            );
                        }
                        ui.add_space(SPACE_2X);
                        ui.label(
                            RichText::new(tr("Invite people"))
                                .size(FONT_SIZE_BODY_SM)
                                .color(c(TEXT_SECONDARY)),
                        );
                        self.picker(ui, p, false);
                    }
                    Dialog::Settings(room, f) => {
                        let summary = self.rooms.iter().find(|r| &r.id == room).cloned();
                        self.room_form(ui, f, summary.as_ref());
                        ui.add_space(SPACE_2X);
                        ui.add(
                            TextEdit::multiline(&mut f.topic)
                                .margin(INPUT)
                                .hint_text(tr("Topic"))
                                .desired_rows(3)
                                .desired_width(f32::INFINITY),
                        );
                        ui.add_space(SPACE_2X);
                        if f.encrypted {
                            ui.label(
                                RichText::new(tr(
                                    "Messages in this room are end-to-end encrypted.",
                                ))
                                .color(c(TEXT_SECONDARY)),
                            );
                        } else {
                            checkbox(
                                ui,
                                &mut f.encrypt,
                                tr("Turn on end-to-end encryption (it cannot be turned off again)"),
                            );
                        }
                        ui.add_space(SPACE_2X);
                        if ui
                            .button(tr("Custom emoji…"))
                            .on_hover_text(tr("This room's image pack"))
                            .clicked()
                        {
                            pack = Some(room.clone());
                        }
                        ui.add_space(SPACE_2X);
                        ui.add(
                            Label::new(
                                RichText::new(room.as_str())
                                    .monospace()
                                    .size(FONT_SIZE_BODY_XS)
                                    .color(c(TEXT_SECONDARY)),
                            )
                            .wrap()
                            .selectable(true),
                        );
                    }
                    Dialog::Directory(q, found) => {
                        let edit = ui.add(
                            TextEdit::singleline(q)
                                .margin(INPUT)
                                .hint_text(tr("Search public rooms"))
                                .desired_width(f32::INFINITY),
                        );
                        if unclaimed(ui.ctx()) {
                            edit.request_focus();
                        }
                        if edit.changed() {
                            *found = None;
                            self.send_as(
                                self.dialog_as.clone(),
                                Cmd::Rooms(RoomCmd::Directory(q.trim().to_owned())),
                            );
                        }
                        ui.add_space(SPACE_1X);
                        // As high searching or empty as with a screenful of rooms: the buttons
                        // under it stay put.
                        egui::ScrollArea::vertical()
                            .max_height(320.0)
                            .min_scrolled_height(320.0)
                            .auto_shrink(false)
                            .show(ui, |ui| match found {
                                None => {
                                    ui.spinner();
                                }
                                Some(f) if f.is_empty() => {
                                    ui.label(
                                        RichText::new(tr("No rooms found"))
                                            .color(c(TEXT_SECONDARY)),
                                    );
                                }
                                Some(f) => {
                                    for r in f.iter() {
                                        let people = format!(
                                            "{} {}",
                                            r.members,
                                            if r.members == 1 { "member" } else { "members" }
                                        );
                                        let detail =
                                            [r.alias.clone(), Some(people), r.topic.clone()]
                                                .into_iter()
                                                .flatten()
                                                .collect::<Vec<_>>()
                                                .join(" · ");
                                        if self.row(
                                            ui,
                                            r.avatar.as_ref(),
                                            r.id.as_str(),
                                            &r.name,
                                            &detail,
                                        ) {
                                            join = Some(r.clone());
                                        }
                                    }
                                }
                            });
                    }
                }
                if let Some(e) = &self.dialog_err {
                    ui.add_space(SPACE_1X);
                    ui.label(RichText::new(e).color(c(CRITICAL)));
                }
                // With several accounts: which of them starts the chat, makes the room or
                // joins it.
                if self.accounts.len() > 1
                    && matches!(
                        d,
                        Dialog::Dm(_) | Dialog::Create(..) | Dialog::Directory(..)
                    )
                    && let Some(me) = self.dialog_as.clone()
                {
                    ui.add_space(SPACE_4X);
                    ui.horizontal(|ui| {
                        let mut face = |m: &mut Maser, ui: &mut egui::Ui, u: &OwnedUserId| {
                            if let Some(a) = m.accounts.iter().find(|a| a.user == *u).cloned() {
                                let (line, _) = ui
                                    .allocate_exact_size(Vec2::new(3.0, SPACE_6X), Sense::hover());
                                m.account_line(ui, line, std::slice::from_ref(u));
                                m.avatar(ui, a.avatar.as_ref(), u.as_str(), &a.name, 24.0);
                            }
                        };
                        face(self, ui, &me);
                        egui::ComboBox::from_id_salt("dialog as")
                            .selected_text(me.as_str())
                            .show_ui(ui, |ui| {
                                for u in self
                                    .accounts
                                    .iter()
                                    .map(|a| a.user.clone())
                                    .collect::<Vec<_>>()
                                {
                                    ui.horizontal(|ui| {
                                        face(self, ui, &u);
                                        if ui.selectable_label(u == me, u.as_str()).clicked() {
                                            self.dialog_as = Some(u.clone());
                                            // Each account has its own server's directory.
                                            if let Dialog::Directory(q, found) = &mut d {
                                                *found = None;
                                                self.send_as(
                                                    Some(u.clone()),
                                                    Cmd::Rooms(RoomCmd::Directory(
                                                        q.trim().to_owned(),
                                                    )),
                                                );
                                            }
                                        }
                                    });
                                }
                            });
                    });
                }
                buttons(ui, |ui| {
                    if !action.is_empty()
                        && confirmed(ui.add_enabled(
                            ready && !self.dialog_busy,
                            crate::action(action, Act::Primary),
                        ))
                    {
                        submit = true;
                    }
                    if ui
                        .add(crate::action(
                            if action.is_empty() {
                                tr("Close")
                            } else {
                                tr("Cancel")
                            },
                            Act::Secondary,
                        ))
                        .clicked()
                    {
                        close = true;
                    }
                    if self.dialog_busy {
                        ui.spinner();
                    }
                });
            });
        // (Its emoji have an editor of their own, in this one's place.)
        if let Some(room) = pack {
            self.edit_pack(Some(room));
            close = true;
        }
        if close || resp.should_close() {
            (self.dialog_busy, self.dialog_err) = (false, None);
            return;
        }
        self.dialog = Some(d);
        if let Some(r) = join {
            self.join(&r);
        }
        if submit {
            self.dialog_submit();
        }
    }

    /// The people picker: the chosen as chips (click to drop one), a search field, and matches
    /// from the user directory (or the typed Matrix id) to click.
    fn picker(&mut self, ui: &mut egui::Ui, p: &mut Picker, focus: bool) {
        if !p.chosen.is_empty() {
            let chosen = p.chosen.clone();
            ui.horizontal_wrapped(|ui| {
                for m in &chosen {
                    if self.chip(ui, m) {
                        p.chosen.retain(|c| c.id != m.id);
                    }
                }
            });
            ui.add_space(SPACE_1X);
        }
        let edit = ui.add(
            TextEdit::singleline(&mut p.query)
                .margin(INPUT)
                .hint_text(tr("Name or @user:server"))
                .desired_width(f32::INFINITY),
        );
        if focus && unclaimed(ui.ctx()) {
            edit.request_focus();
        }
        if edit.changed() {
            p.results.clear();
            if p.query.trim().chars().count() >= 2 {
                self.send_as(
                    self.dialog_as.clone(),
                    Cmd::Rooms(RoomCmd::Users(p.query.trim().to_owned())),
                );
            }
        }
        ui.add_space(SPACE_1X);
        let mut pick = None;
        egui::ScrollArea::vertical()
            .id_salt("people")
            .max_height(200.0)
            .min_scrolled_height(200.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for m in p.candidates() {
                    if self.row(ui, m.avatar.as_ref(), &m.id, &m.name, &m.id) {
                        pick = Some(m);
                    }
                }
            });
        if let Some(m) = pick {
            p.choose(m);
            edit.request_focus();
        }
    }

    /// A chosen person, as the pill a mention of them is in the timeline, with a cross: click to
    /// drop.
    fn chip(&mut self, ui: &mut egui::Ui, m: &Member) -> bool {
        let label = ui.painter().layout_no_wrap(
            format!("{} ×", m.name),
            FontId::proportional(BODY),
            c(TEXT_PRIMARY),
        );
        let (rect, resp) = ui.allocate_exact_size(
            Vec2::new(22.0 + label.size().x + SPACE_2X, LINE),
            Sense::click(),
        );
        let tex = m
            .avatar
            .as_ref()
            .and_then(|u| self.tex(ui.ctx(), u.as_str()))
            .map(|t| t.0);
        ui.painter()
            .rect_filled(rect.shrink2(Vec2::new(0.0, 1.0)), 10.0, c(BORDER));
        paint_avatar(
            ui.painter(),
            Rect::from_center_size(
                pos2(rect.left() + 10.0, rect.center().y),
                Vec2::splat(SPACE_4X),
            ),
            tex,
            &m.id,
            &m.name,
        );
        ui.painter().galley(
            pos2(rect.left() + 22.0, rect.center().y - label.size().y / 2.0),
            label,
            Color32::PLACEHOLDER,
        );
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(&m.id)
            .clicked()
    }

    /// The avatar (click to pick a new one) and name of a room being made or changed.
    fn room_form(&mut self, ui: &mut egui::Ui, f: &mut RoomForm, room: Option<&RoomSummary>) {
        ui.horizontal(|ui| {
            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(SPACE_16X), Sense::click());
            let picked = f
                .avatar
                .as_ref()
                .map(|p| format!("u:avatar:{}", p.display()));
            let tex = picked
                .and_then(|k| self.tex(ui.ctx(), &k))
                .or_else(|| {
                    room.and_then(|r| r.avatar.as_ref())
                        .and_then(|u| self.tex(ui.ctx(), u.as_str()))
                })
                .map(|t| t.0);
            paint_avatar(
                ui.painter(),
                rect,
                tex,
                room.map_or("new", |r| r.id.as_str()),
                if f.name.trim().is_empty() {
                    "+"
                } else {
                    &f.name
                },
            );
            let clicked = resp
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(tr("Choose a picture"))
                .clicked();
            if let Some(path) = files::pick(clicked, "avatar", false, true)
                .into_iter()
                .next()
            {
                self.form_avatar(f, path);
            }
            let name = ui.add(
                TextEdit::singleline(&mut f.name)
                    .margin(INPUT)
                    .hint_text(tr("Room name"))
                    .desired_width(f32::INFINITY),
            );
            // (The name has the keyboard as the dialog opens.)
            if unclaimed(ui.ctx()) {
                name.request_focus();
            }
        });
    }

    /// Take a picked image as the form's avatar, with a round preview of it.
    pub(crate) fn form_avatar(&mut self, f: &mut RoomForm, path: PathBuf) {
        let Some(img) = load_image(&path) else {
            self.dialog_err = Some(tr("That file is not an image.").into());
            return;
        };
        let s = img.width().min(img.height());
        let mut rgba = img
            .crop_imm((img.width() - s) / 2, (img.height() - s) / 2, s, s)
            .thumbnail(128, 128)
            .to_rgba8();
        let r = rgba.width() as f32 / 2.0;
        for (x, y, p) in rgba.enumerate_pixels_mut() {
            let d = ((x as f32 + 0.5 - r).powi(2) + (y as f32 + 0.5 - r).powi(2)).sqrt();
            p.0[3] = (p.0[3] as f32 * (r - d + 0.5).clamp(0.0, 1.0)) as u8;
        }
        self.images.insert(
            format!("u:avatar:{}", path.display()),
            Arc::new(Image::from_rgba_unmultiplied(
                [rgba.width() as usize, rgba.height() as usize],
                &rgba,
            )),
        );
        f.avatar = Some(path);
    }

    /// A clickable row: avatar, name, a line of detail.
    fn row(
        &mut self,
        ui: &mut egui::Ui,
        avatar: Option<&OwnedMxcUri>,
        id: &str,
        name: &str,
        detail: &str,
    ) -> bool {
        if let Some(u) = avatar
            && !self.images.contains_key(u.as_str())
        {
            self.send(Cmd::Avatar(u.clone()));
        }
        let bg = ui.painter().add(egui::Shape::Noop);
        let resp = ui
            .scope_builder(egui::UiBuilder::new().sense(Sense::click()), |ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), 40.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.set_min_width(ui.available_width());
                        self.avatar(ui, avatar, id, name, 32.0);
                        ui.vertical(|ui| {
                            ui.add(
                                Label::new(RichText::new(name).size(FONT_SIZE_BODY_SM))
                                    .truncate()
                                    .selectable(false),
                            );
                            ui.add(
                                Label::new(
                                    RichText::new(detail)
                                        .size(FONT_SIZE_BODY_XS)
                                        .color(c(TEXT_SECONDARY)),
                                )
                                .truncate()
                                .selectable(false),
                            );
                        });
                    },
                );
            })
            .response;
        if resp.hovered() {
            ui.painter().set(
                bg,
                egui::Shape::rect_filled(resp.rect.expand(SPACE_0_5X), 6.0, veil(8)),
            );
        }
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
    }
}

/// A room creation request: private rooms are encrypted from the start, public ones are listed.
fn new_room(
    name: Option<String>,
    public: bool,
    direct: bool,
    invite: Vec<OwnedUserId>,
) -> ruma::api::client::room::create_room::v3::Request {
    use ruma::{
        api::client::room::{
            Visibility,
            create_room::v3::{Request, RoomPreset},
        },
        events::{InitialStateEvent, room::encryption::RoomEncryptionEventContent},
    };
    let mut r = Request::new();
    (r.name, r.invite, r.is_direct) = (name, invite, direct);
    r.preset = Some(if public {
        RoomPreset::PublicChat
    } else if direct {
        RoomPreset::TrustedPrivateChat
    } else {
        RoomPreset::PrivateChat
    });
    if public {
        r.visibility = Visibility::Public;
    } else {
        r.initial_state = vec![
            InitialStateEvent::with_empty_state_key(
                RoomEncryptionEventContent::with_recommended_defaults(),
            )
            .to_raw_any(),
        ];
    }
    r
}

const PACK: &str = "im.ponies.room_emotes";

/// A pack as it is now: the state key it is under (a room's), its event content and whether the
/// room's is used everywhere.
// ponytail: a room's first pack only; list them to pick from if rooms with several need editing
// here.
async fn load_pack(
    client: &Client,
    room: Option<&ruma::RoomId>,
) -> (String, serde_json::Value, bool) {
    use matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState as S;
    let json = |raw: &str| serde_json::from_str::<serde_json::Value>(raw).ok();
    let account = async |ty: &str| {
        client
            .account()
            .account_data_raw(ty.into())
            .await
            .ok()
            .flatten()
            .and_then(|r| json(r.json().get()))
            .unwrap_or_default()
    };
    let Some(id) = room else {
        return (String::new(), account("im.ponies.user_emotes").await, false);
    };
    let events = match client.get_room(id) {
        Some(r) => r.get_state_events(PACK.into()).await.unwrap_or_default(),
        None => vec![],
    };
    let mut packs: Vec<_> = events
        .iter()
        .filter_map(|e| {
            json(match e {
                S::Sync(e) => e.json().get(),
                S::Stripped(e) => e.json().get(),
            })
        })
        .collect();
    packs.sort_by_key(|e| e["state_key"].as_str().map(str::to_owned));
    // (One emptied by this editor is `{}`: a room's packs cannot be deleted, only left empty.)
    let (key, content) = packs
        .into_iter()
        .find(|e| e["content"].as_object().is_some_and(|c| !c.is_empty()))
        .map(|mut e| {
            (
                e["state_key"].as_str().unwrap_or_default().to_owned(),
                e["content"].take(),
            )
        })
        .unwrap_or_default();
    let everywhere = account("im.ponies.emote_rooms").await["rooms"][id.as_str()]
        .get(&key)
        .is_some();
    (key, content, everywhere)
}

async fn save_pack(
    client: &Client,
    room: Option<&ruma::RoomId>,
    key: &str,
    content: serde_json::Value,
    everywhere: bool,
) -> Result<(), String> {
    let err = |e: matrix_sdk::Error| e.to_string();
    let raw = |v: &serde_json::Value| {
        serde_json::value::to_raw_value(v)
            .map(ruma::serde::Raw::from_json)
            .map_err(|e| e.to_string())
    };
    let Some(id) = room else {
        return client
            .account()
            .set_account_data_raw("im.ponies.user_emotes".into(), raw(&content)?)
            .await
            .map(|_| ())
            .map_err(err);
    };
    client
        .get_room(id)
        .ok_or(tr("Not in that room"))?
        .send_state_event_raw(PACK, key, content)
        .await
        .map_err(err)?;
    // Used everywhere: the room and pack named in the account's im.ponies.emote_rooms (written only
    // when that changes).
    let mut all = client
        .account()
        .account_data_raw("im.ponies.emote_rooms".into())
        .await
        .map_err(err)?
        .and_then(|r| serde_json::from_str::<serde_json::Value>(r.json().get()).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| serde_json::json!({}));
    if all["rooms"][id.as_str()].get(key).is_some() == everywhere {
        return Ok(());
    }
    if !all["rooms"].is_object() {
        all["rooms"] = serde_json::json!({});
    }
    let rooms = all["rooms"].as_object_mut().unwrap();
    if everywhere {
        let entry = rooms
            .entry(id.as_str())
            .or_insert_with(|| serde_json::json!({}));
        if !entry.is_object() {
            *entry = serde_json::json!({});
        }
        entry[key] = serde_json::json!({});
    } else if let Some(packs) = rooms.get_mut(id.as_str()).and_then(|r| r.as_object_mut()) {
        packs.remove(key);
        if packs.is_empty() {
            rooms.remove(id.as_str());
        }
    }
    client
        .account()
        .set_account_data_raw("im.ponies.emote_rooms".into(), raw(&all)?)
        .await
        .map(|_| ())
        .map_err(err)
}

async fn set_avatar(room: &Room, path: &Path) -> Result<(), String> {
    let data = files::read(path).ok_or("cannot read the file")?;
    room.upload_avatar(
        &mime_guess2::from_path(path).first_or_octet_stream(),
        data,
        None,
    )
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// Carry out a dialog's request off the command loop. Searches fill the dialog in (if it still
/// asks for the same thing); the rest close it on success (opening the room they made or
/// joined) or show their error in it.
pub(crate) fn run(client: Client, ui: UiSender, cmd: RoomCmd) {
    crate::spawn(async move {
        let err = |e: matrix_sdk::Error| e.to_string();
        let done: Result<Option<OwnedRoomId>, String> = match cmd {
            RoomCmd::Users(q) => {
                // With no server there is no directory: those whose keys the transport has
                // brought us (on a mixnet, the group's members as their posts arrive).
                let known = async {
                    let users = client.encryption().tracked_users().await.ok()?;
                    let q = q.to_lowercase();
                    Some(
                        users
                            .into_iter()
                            .filter(|u| u.as_str().to_lowercase().contains(&q))
                            .map(|u| {
                                ruma::api::client::user_directory::search_users::v3::User::new(u)
                            })
                            .collect::<Vec<_>>(),
                    )
                };
                let results = match client.photon().is_portable() {
                    true => known.await,
                    false => {
                        drop(known);
                        client.search_users(&q, 10).await.ok().map(|r| r.results)
                    }
                };
                let Some(results) = results else {
                    return;
                };
                let found: Vec<Member> = results
                    .into_iter()
                    .filter(|u| Some(&*u.user_id) != client.user_id())
                    .map(|u| Member {
                        name: u
                            .display_name
                            .unwrap_or_else(|| u.user_id.localpart().to_owned()),
                        id: u.user_id.to_string(),
                        avatar: u.avatar_url,
                        resolved: true,
                    })
                    .collect();
                return ui.send(move |m| {
                    if let Some(p) = m.picker_mut()
                        && p.query.trim() == q
                    {
                        p.results = found;
                    }
                });
            }
            RoomCmd::Directory(q) => {
                let mut req =
                    ruma::api::client::directory::get_public_rooms_filtered::v3::Request::new();
                req.limit = Some(30u32.into());
                req.filter.generic_search_term = Some(q.clone()).filter(|q| !q.is_empty());
                let (chunk, failed) = match client.public_rooms_filtered(req).await {
                    Ok(r) => (r.chunk, None),
                    Err(e) => (vec![], Some(e.to_string())),
                };
                let found: Vec<DirRoom> = chunk
                    .into_iter()
                    .map(|r| DirRoom {
                        name: r
                            .name
                            .or(r.canonical_alias.as_ref().map(|a| a.to_string()))
                            .unwrap_or_else(|| r.room_id.to_string()),
                        alias: r.canonical_alias.map(|a| a.to_string()),
                        topic: r.topic,
                        avatar: r.avatar_url,
                        members: r.num_joined_members.into(),
                        id: r.room_id,
                    })
                    .collect();
                return ui.send(move |m| {
                    if let Some(Dialog::Directory(cur, res)) = &mut m.dialog
                        && cur.trim() == q
                    {
                        *res = Some(found);
                        m.dialog_err = failed;
                    }
                });
            }
            RoomCmd::Section(room, tag) => {
                if let Err(e) = sdk::set_section(&client, &room, tag.as_deref()).await {
                    eprintln!("maser: section of {room}: {e}");
                }
                return;
            }
            RoomCmd::NewSection(room, name) => {
                match sdk::new_section(&client, &name).await {
                    Ok(tag) => {
                        let t = tag.clone();
                        ui.send(move |m| {
                            let at = m.sections.iter().position(|(s, _)| s == sdk::SECTION_CHATS);
                            m.sections.insert(at.unwrap_or(m.sections.len()), (t, name));
                        });
                        if let Err(e) = sdk::set_section(&client, &room, Some(&tag)).await {
                            eprintln!("maser: section of {room}: {e}");
                        }
                    }
                    Err(e) => eprintln!("maser: new section: {e}"),
                }
                return;
            }
            RoomCmd::Tag(room, fav, on) => {
                let Some(r) = client.get_room(&room) else {
                    return;
                };
                // (A favourite or low priority room is in no custom section.)
                if on && let Err(e) = sdk::set_section(&client, &room, None).await {
                    eprintln!("maser: section of {room}: {e}");
                }
                if let Err(e) = if fav {
                    r.set_is_favourite(on, None).await
                } else {
                    r.set_is_low_priority(on, None).await
                } {
                    eprintln!("maser: tagging {room}: {e}");
                }
                return;
            }
            RoomCmd::Direct(room, on) => {
                let Some(r) = client.get_room(&room) else {
                    return;
                };
                if let Err(e) = r.set_is_direct(on).await {
                    eprintln!("maser: direct flag on {room}: {e}");
                }
                return;
            }
            RoomCmd::Unread(room, on) => {
                let Some(r) = client.get_room(&room) else {
                    return;
                };
                if let Err(e) = r.set_unread_flag(on).await {
                    eprintln!("maser: unread flag on {room}: {e}");
                }
                // Read: the flag off and a receipt on its newest message too.
                // ponytail: the newest event the room list previews; a later one it does not show
                // (a state change) can leave the count up until the room is opened.
                if !on && let Some(ev) = matrix_sdk::BaseRoom::latest_event(&r).event_id() {
                    use ruma::{
                        api::client::receipt::create_receipt::v3::ReceiptType,
                        events::receipt::ReceiptThread,
                    };
                    if let Err(e) = r
                        .send_single_receipt(ReceiptType::Read, ReceiptThread::Unthreaded, ev)
                        .await
                    {
                        eprintln!("maser: read receipt on {room}: {e}");
                    }
                }
                return;
            }
            RoomCmd::Pack(room) => {
                let (key, content, everywhere) = load_pack(&client, room.as_deref()).await;
                return ui.send(move |m| {
                    if let Some(p) = &mut m.pack
                        && p.room == room
                    {
                        p.load(key, content, everywhere);
                    }
                });
            }
            RoomCmd::PackImage(path) => {
                let code: String = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("emoji")
                    .to_lowercase()
                    .chars()
                    .map(|ch| {
                        if ch.is_alphanumeric() || ch == '-' {
                            ch
                        } else {
                            '_'
                        }
                    })
                    .collect();
                let up = async {
                    client
                        .media()
                        .upload(
                            &mime_guess2::from_path(&path).first_or_octet_stream(),
                            files::read(&path).ok_or("cannot read the file")?,
                            None,
                        )
                        .await
                        .map_err(|e| e.to_string())
                }
                .await;
                return ui.send(move |m| {
                    if let Some(p) = &mut m.pack {
                        p.uploading = p.uploading.saturating_sub(1);
                        match up {
                            Ok(r) => p
                                .rows
                                .push((code, serde_json::json!({ "url": r.content_uri }))),
                            Err(e) => {
                                p.err =
                                    Some(tf!("Could not upload {0}: {e}", 0 = path.display(), e))
                            }
                        }
                    }
                });
            }
            RoomCmd::PackSave {
                room,
                key,
                content,
                everywhere,
                open,
            } => {
                let before = match &open {
                    Some(open) => emotes(&client, open).await,
                    None => vec![],
                };
                let saved = save_pack(&client, room.as_deref(), &key, content, everywhere).await;
                let ok = saved.is_ok();
                ui.send(move |m| match saved {
                    Ok(()) => m.pack = None,
                    Err(e) => {
                        if let Some(p) = &mut m.pack {
                            (p.busy, p.err) = (false, Some(e));
                        }
                    }
                });
                // The room on screen's emoji, once the change has come back down the sync (looked
                // for each second: a busy server takes a while; given up on after
                // 20, as when the save changed nothing they show).
                if ok && let Some(open) = open {
                    for _ in 0..20 {
                        crate::sleep(Duration::from_secs(1)).await;
                        let packs = emotes(&client, &open).await;
                        if packs != before {
                            ui.send(move |m| {
                                if m.selected.as_ref() == Some(&open) {
                                    m.emotes = packs;
                                }
                            });
                            break;
                        }
                    }
                }
                return;
            }
            RoomCmd::Link(room) => {
                if let Some(r) = client.get_room(&room)
                    && let Ok(uri) = r.matrix_permalink(false).await
                {
                    ui.ctx.copy_text(uri.to_string());
                }
                return;
            }
            RoomCmd::Leave(room) => {
                if let Some(r) = client.get_room(&room)
                    && let Err(e) = r.leave().await
                {
                    eprintln!("maser: leaving {room}: {e}");
                }
                return;
            }
            RoomCmd::Join(target) => match ruma::OwnedRoomOrAliasId::try_from(target) {
                Ok(id) => client
                    .join_room_by_id_or_alias(&id, &[])
                    .await
                    .map(|r| Some(r.room_id().to_owned()))
                    .map_err(err),
                Err(e) => Err(e.to_string()),
            },
            // One person: the chat we already have with them, if any.
            // With no server there is no room but a hadron one.
            // ponytail: a new room each time; find the one we have with them (m.direct is
            // account data, which a transport carries) if that gets in the way.
            RoomCmd::StartDm(users) if client.photon().is_portable() => {
                transport::create_room(&client, None, &users)
                    .await
                    .map(Some)
            }
            RoomCmd::Create {
                name,
                invite,
                hadron,
                ..
            } if hadron || client.photon().is_portable() => {
                // ponytail: no avatar (it would be an upload, which is the server's to take).
                transport::create_room(&client, Some(&name), &invite)
                    .await
                    .map(Some)
            }
            RoomCmd::StartDm(users) => match users.as_slice() {
                [u] => match client.get_dm_room(u) {
                    Some(r) => Ok(r),
                    None => client.create_dm(u).await,
                },
                _ => client.create_room(new_room(None, false, true, users)).await,
            }
            .map(|r| Some(r.room_id().to_owned()))
            .map_err(err),
            RoomCmd::Create {
                name,
                avatar,
                public,
                invite,
                ..
            } => match client
                .create_room(new_room(Some(name), public, false, invite))
                .await
            {
                Ok(r) => {
                    // The room exists either way: a failed avatar is not worth losing it over.
                    if let Some(p) = &avatar
                        && let Err(e) = set_avatar(&r, p).await
                    {
                        eprintln!("maser: room avatar: {e}");
                    }
                    Ok(Some(r.room_id().to_owned()))
                }
                Err(e) => Err(err(e)),
            },
            RoomCmd::Invite(room, users) => {
                async {
                    let r = client.get_room(&room).ok_or(tr("Not in that room"))?;
                    for u in &users {
                        r.invite_user_by_id(u)
                            .await
                            .map_err(|e| format!("{u}: {e}"))?;
                    }
                    Ok(None)
                }
                .await
            }
            RoomCmd::Set {
                room,
                name,
                topic,
                avatar,
                encrypt,
            } => {
                async {
                    let r = client.get_room(&room).ok_or(tr("Not in that room"))?;
                    if let Some(n) = name {
                        r.set_name(n).await.map_err(err)?;
                    }
                    if let Some(t) = &topic {
                        r.set_room_topic(t).await.map_err(err)?;
                    }
                    if let Some(p) = &avatar {
                        set_avatar(&r, p).await?;
                    }
                    if encrypt {
                        r.enable_encryption().await.map_err(err)?;
                    }
                    if let Some(t) = topic {
                        ui.send(move |m| {
                            if m.selected.as_ref() == Some(&room) {
                                m.topic = Some((t, None)).filter(|t| !t.0.is_empty());
                            }
                        });
                    }
                    Ok(None)
                }
                .await
            }
            RoomCmd::Remove(room, user, ban, reason) => {
                async {
                    let r = client.get_room(&room).ok_or(tr("Not in that room"))?;
                    let reason = Some(reason.trim()).filter(|r| !r.is_empty());
                    if ban {
                        r.ban_user(&user, reason).await
                    } else {
                        r.kick_user(&user, reason).await
                    }
                    .map_err(err)?;
                    // They are gone: back to the (re-read) member list.
                    ui.send(move |m| {
                        if m.selected.as_ref() == Some(&room) {
                            m.panel = Panel::Members;
                            m.send(Cmd::Members(room));
                        }
                    });
                    Ok(None)
                }
                .await
            }
            RoomCmd::Level(room, user, level) => {
                async {
                    let r = client.get_room(&room).ok_or(tr("Not in that room"))?;
                    let level = ruma::Int::try_from(level).map_err(|e| e.to_string())?;
                    let sent = r
                        .update_power_levels(vec![(&user, level)])
                        .await
                        .map_err(err);
                    // The panel shows the new level already: read it back (with what it lets us do,
                    // and the member list's roles) once the change has synced,
                    // or at once if it was refused. ponytail: two seconds for
                    // the sync, as packs; watch the room's state if that proves short.
                    let (ui, wait) = (ui.clone(), if sent.is_ok() { 2 } else { 0 });
                    crate::spawn(async move {
                        crate::sleep(Duration::from_secs(wait)).await;
                        ui.send(move |m| {
                            m.power_asked.clear();
                            if m.selected.as_ref() == Some(&room) {
                                m.send(Cmd::Members(room));
                            }
                        });
                    });
                    sent?;
                    Ok(None)
                }
                .await
            }
        };
        // (Also to the log: an invitation is accepted from the room list, with no dialog to
        // show why it could not be.)
        if let Err(e) = &done {
            crate::note(&format!("rooms: {e}"));
        }
        ui.send(move |m| {
            m.dialog_busy = false;
            match done {
                Ok(room) => {
                    m.dialog = None;
                    if let Some(id) = room {
                        m.open(id);
                    }
                }
                Err(e) => m.dialog_err = Some(e),
            }
        });
    });
}
