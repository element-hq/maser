//! The app state's core operations and the per-frame entry point (with the smoke-test hooks).

use super::*;

impl Maser {
    pub(crate) fn fresh(tx: UnboundedSender<Cmd>, rx: std::sync::mpsc::Receiver<UiFn>) -> Maser {
        Maser {
            tx,
            rx,
            logged_in: false,
            restoring: files::exists(&data_dir().join("session.json")),
            restore_room: files::read(&data_dir().join("last_room"))
                .and_then(|b| String::from_utf8(b).ok())
                .and_then(|s| s.trim().parse().ok()),
            held: None,
            layout: Persisted::default(),
            seen: Persisted::default(),
            layout_dirty: None,
            probed: None,
            translated: HashMap::new(),
            auto: Default::default(),
            verified: None,
            verify: Verify::Idle,
            recovery_key: String::new(),
            verify_later: false,
            typing: vec![],
            typing_hole: false,
            marker: None,
            marker_done: false,
            uploading: None,
            power: None,
            power_asked: String::new(),
            trust: HashMap::new(),
            custom_level: None,
            moderate: None,
            verify_as: None,
            verify_user: None,
            unverified: HashSet::new(),
            accounts: vec![],
            acting: None,
            adding: false,
            logging_out: None,
            sections: vec![],
            new_section: None,
            rail_cache: None,
            files_asked: None,
            powers: Default::default(),
            panel_stack: vec![],
            panel_was: Panel::None,
            panel_back: false,
            hairline: 0.0,
            hs: crate::env::var("MASER_HS").unwrap_or_default(),
            status: String::new(),
            user: String::new(),
            pass: String::new(),
            rooms: vec![],
            selected: None,
            trail: (vec![], 0),
            items: vec![],
            draft: String::new(),
            draft_pills: vec![],
            drafts: HashMap::new(),
            compose: Compose::New,
            edit: None,
            focus_composer: false,
            menu: None,
            removing: None,
            forward: None,
            toast: None,
            history: None,
            search: None,
            source: None,
            spaces: vec![],
            space: None,
            space_filter: String::new(),
            space_open: false,
            room_menu: None,
            video: None,
            dialog: None,
            dialog_as: None,
            dialog_busy: false,
            dialog_err: None,
            goto: None,
            flash: None,
            can_redact: false,
            images: HashMap::new(),
            textures: HashMap::new(),
            lightbox: None,
            downloads: HashMap::new(),
            emotes: vec![],
            recent: vec![],
            emoji_q: String::new(),
            pack: None,
            unfolded: HashSet::new(),
            emoji: None,
            bar: None,
            inject: vec![],
            settings: false,
            settings_at: Default::default(),
            read_to: None,
            last_input: f64::MIN,
            update: None,
            update_skipped: None,
            update_status: String::new(),
            update_notes: None,
            report: Default::default(),
            quit: false,
            list_filter: [false; 4],
            tiles: None,
            map_mem: walkers::MapMemory::default(),
            inject_scroll: None,
            icons: HashMap::new(),
            member_filter: String::new(),
            switcher: None,
            call: None,
            call_room: None,
            logging_in: false,
            hadron: Default::default(),
            row_rects: vec![],
            centre: Rect::NOTHING,
            rings: vec![],
            call_devices: Default::default(),
            call_frames: HashMap::new(),
            call_tex: HashMap::new(),
            call_tile_h: HashMap::new(),
            geo: None,
            share_ask: None,
            shares: Vec::new(),
            voice: Default::default(),
            rich: Default::default(),
            topic: None,
            topic_open: false,
            panel: Panel::None,
            thread: None,
            in_thread: false,
            to_thread: false,
            dropped: None,
            ac_sel: 0,
            ac_bare: None,
            ac_off: None,
            ac_asked: None,
            threads: None,
            threads_more: false,
            threads_asked: false,
            threads_shift: false,
            files: None,
            pending_open: None,
            thread_root: None,
            pending_goto: None,
            opened: false,
            members: vec![],
            invited: HashSet::new(),
            members_stale: false,
            members_asked: 0.0,
            members_count: None,
            top: None,
            heights: Default::default(),
            page_hold: false,
            rescroll: 0,
            paginating: false,
            at_start: false,
            shot: None,
            shot_n: 0,
        }
    }

    pub(crate) fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(if self.in_thread {
            Cmd::InThread(Box::new(cmd))
        } else {
            cmd
        });
    }

    /// Run `f` on the open thread's view (`thread`), or on the room's as things are. A room
    /// opened from inside a thread opens once the room's view is back.
    pub(crate) fn within(&mut self, thread: bool, f: impl FnOnce(&mut Maser)) {
        if !thread {
            return f(self);
        }
        let Some(mut t) = self.thread.take() else {
            return;
        };
        self.swap_view(&mut t.view);
        (self.in_thread, self.thread_root) = (true, Some(t.root.clone()));
        f(self);
        (self.in_thread, self.thread_root) = (false, None);
        self.swap_view(&mut t.view);
        self.thread = Some(t);
        if let Some(id) = self.pending_goto.take() {
            self.goto = Some(Goto {
                id,
                pages: 0,
                settle: 3,
            });
        }
        if let Some(id) = self.pending_open.take() {
            self.open(id);
        }
    }

    fn swap_view(&mut self, v: &mut View) {
        macro_rules! swap { ($($f:ident),*) => { $(std::mem::swap(&mut self.$f, &mut v.$f);)* } }
        swap!(
            items,
            top,
            heights,
            page_hold,
            paginating,
            at_start,
            rescroll,
            goto,
            flash,
            marker,
            marker_done,
            typing,
            typing_hole,
            draft,
            draft_pills,
            rich,
            compose,
            edit,
            focus_composer,
            menu,
            emoji,
            removing,
            hairline,
            read_to
        );
    }

    /// A read receipt on the view's newest message, asked for once per message. Only called while
    /// the user is here (the frame loop): a message that arrives unattended stays unread.
    fn mark_seen(&mut self) {
        let newest = self
            .items
            .iter()
            .rev()
            .find(|i| i.remote())
            .map(|i| i.id.clone());
        if newest.is_some()
            && newest != self.read_to
            && let Some(room) = self.selected.clone()
        {
            self.read_to = newest;
            self.send(Cmd::Seen(room));
        }
    }

    /// Show a thread of the open room in the right panel.
    pub(crate) fn open_thread(&mut self, root: String) {
        let Some(room) = self.selected.clone() else {
            return;
        };
        self.panel = Panel::Thread;
        if self.thread.as_ref().is_some_and(|t| t.root == root) {
            return;
        }
        self.thread = Some(Thread {
            root: root.clone(),
            view: View {
                rescroll: 3,
                focus_composer: true,
                ..Default::default()
            },
        });
        self.send(Cmd::OpenThread(room, Some(root)));
    }

    /// Leave the thread, for the thread index (back) or nothing (close).
    pub(crate) fn close_thread(&mut self, to: Panel) {
        self.thread = None;
        if let Some(room) = self.selected.clone() {
            self.send(Cmd::OpenThread(room.clone(), None));
            if to == Panel::Threads {
                self.send(Cmd::Threads(room));
            }
        }
        self.panel = to;
    }

    /// A file dropped at `pos`: on a room in the list it is for that room (which opens), over the
    /// thread panel for the thread, else for the open room.
    pub(crate) fn drop_at(
        &mut self,
        ctx: &egui::Context,
        path: std::path::PathBuf,
        pos: Option<egui::Pos2>,
    ) {
        if let Some(id) = pos.and_then(|p| {
            self.row_rects
                .iter()
                .find(|(r, _)| r.contains(p))
                .map(|(_, id)| id.clone())
        }) {
            self.open(id.clone());
            return self.upload(id, path);
        }
        let Some(id) = self.selected.clone() else {
            return;
        };
        let edge = ctx.content_rect().right() - self.layout.right.unwrap_or(260.0);
        let thread = self.panel == Panel::Thread && pos.is_some_and(|p| p.x >= edge);
        self.within(thread, |m| m.upload(id, path));
    }

    /// The thread index, on or off.
    pub(crate) fn toggle_threads(&mut self) {
        let Some(room) = self.selected.clone() else {
            return;
        };
        if self.panel == Panel::Threads {
            self.panel = Panel::None;
            return;
        }
        self.panel = Panel::Threads;
        self.send(Cmd::Threads(room));
    }

    /// Send as a given account, then go back to the one talking in the open room.
    pub(crate) fn send_as(&self, user: Option<OwnedUserId>, cmd: Cmd) {
        if let Some(u) = user {
            self.send(Cmd::As(u));
        }
        self.send(cmd);
        if let Some(u) = self.acting.clone() {
            self.send(Cmd::As(u));
        }
    }

    /// Talk in the open room as another of the accounts that are in it.
    pub(crate) fn act_as(&mut self, user: OwnedUserId) {
        self.acting = Some(user);
        if let Some(id) = self.selected.take() {
            self.open(id);
        }
    }

    pub(crate) fn account_colour(&self, user: &OwnedUserId) -> Color32 {
        let n = self
            .accounts
            .iter()
            .position(|a| a.user == *user)
            .unwrap_or(0);
        rgb(self
            .layout
            .accounts
            .get(user.as_str())
            .map_or(SWATCHES[n % SWATCHES.len()], |a| a.0))
    }

    pub(crate) fn account_on(&self, user: &OwnedUserId) -> bool {
        self.layout.accounts.get(user.as_str()).is_none_or(|a| a.1)
    }

    /// Is this the one account whose rooms show? (It cannot be turned off: some account's always
    /// do.)
    pub(crate) fn only_on(&self, user: &OwnedUserId) -> bool {
        self.account_on(user)
            && !self
                .accounts
                .iter()
                .any(|a| a.user != *user && self.account_on(&a.user))
    }

    /// Recolour an account or toggle it (remembered in the layout).
    pub(crate) fn set_account(
        &mut self,
        user: &OwnedUserId,
        colour: Option<u32>,
        on: Option<bool>,
    ) {
        if on == Some(false) && self.only_on(user) {
            return;
        }
        let n = self
            .accounts
            .iter()
            .position(|a| a.user == *user)
            .unwrap_or(0);
        let e = self
            .layout
            .accounts
            .entry(user.to_string())
            .or_insert((SWATCHES[n % SWATCHES.len()], true));
        *e = (colour.unwrap_or(e.0), on.unwrap_or(e.1));
        self.send_off();
    }

    /// Show this account's rooms and no other's.
    pub(crate) fn solo(&mut self, user: &OwnedUserId) {
        self.set_account(user, None, Some(true));
        for a in self.accounts.clone() {
            if a.user != *user {
                self.set_account(&a.user, None, Some(false));
            }
        }
    }

    /// Tell the SDK side which accounts are toggled off.
    // ponytail: an account that is off still syncs, its rooms are only left out; stop its sync if
    // that costs.
    pub(crate) fn send_off(&self) {
        self.send(Cmd::Off(
            self.layout
                .accounts
                .iter()
                .filter(|(_, a)| !a.1)
                .filter_map(|(u, _)| u.parse().ok())
                .collect(),
        ));
    }

    /// (While several accounts are on:) an account's colour as a chunky line, rounded on its right
    /// (it sits against a left edge, which may be in a scroll area's margin: hence the wider
    /// clip); several accounts share it top to bottom.
    pub(crate) fn account_line(&self, ui: &egui::Ui, rect: Rect, who: &[OwnedUserId]) {
        // With one account's rooms showing there is nothing to tell apart.
        if self
            .accounts
            .iter()
            .filter(|a| self.account_on(&a.user))
            .count()
            < 2
        {
            return;
        }
        let p = ui
            .painter()
            .with_clip_rect(ui.clip_rect().union(Rect::from_min_max(
                pos2(rect.left(), ui.clip_rect().top()),
                ui.clip_rect().left_bottom(),
            )));
        let h = rect.height() / who.len().max(1) as f32;
        for (n, u) in who.iter().enumerate() {
            let r = Rect::from_min_size(
                rect.left_top() + Vec2::new(0.0, n as f32 * h),
                Vec2::new(rect.width(), h),
            );
            let (top, bottom) = (
                if n == 0 { 2 } else { 0 },
                if n + 1 == who.len() { 2 } else { 0 },
            );
            p.rect_filled(
                r,
                egui::CornerRadius {
                    nw: 0,
                    ne: top,
                    sw: 0,
                    se: bottom,
                },
                self.account_colour(u),
            );
        }
    }

    /// (While several accounts are on:) whose a room row is, as a dog-ear at its top left corner
    /// (`size` along each edge); several accounts share it as wedges fanned from the corner.
    pub(crate) fn account_ear(
        &self,
        ui: &egui::Ui,
        corner: egui::Pos2,
        size: f32,
        who: &[OwnedUserId],
    ) {
        if who.is_empty()
            || self
                .accounts
                .iter()
                .filter(|a| self.account_on(&a.user))
                .count()
                < 2
        {
            return;
        }
        // (It sits in the scroll area's margin: hence the wider clip.)
        let p = ui
            .painter()
            .with_clip_rect(ui.clip_rect().union(Rect::from_min_max(
                pos2(corner.x, ui.clip_rect().top()),
                ui.clip_rect().left_bottom(),
            )));
        // Where the ray `n` of `who.len()` equal turns from the top edge to the left one meets the
        // ear's long side.
        let at = |n: usize| {
            let a = n as f32 / who.len() as f32 * std::f32::consts::FRAC_PI_2;
            corner + Vec2::angled(a) * size / (a.cos() + a.sin())
        };
        for (n, u) in who.iter().enumerate() {
            p.add(egui::Shape::convex_polygon(
                vec![corner, at(n), at(n + 1)],
                self.account_colour(u),
                Stroke::NONE,
            ));
        }
    }

    /// Back (-1) or forward (1) through the rooms viewed.
    pub(crate) fn step(&mut self, by: isize) {
        let Some(id) = self
            .trail
            .1
            .checked_add_signed(by)
            .and_then(|n| Some((n, self.trail.0.get(n)?.clone())))
        else {
            return;
        };
        self.trail.1 = id.0;
        self.open(id.1);
    }

    pub(crate) fn set_typing(&mut self, names: Vec<String>) {
        self.typing_hole |= !names.is_empty();
        self.typing = names;
    }

    pub(crate) fn paginate(&mut self) {
        if let (Some(id), false, false) = (&self.selected, self.paginating, self.at_start) {
            self.paginating = true;
            self.send(Cmd::Paginate(id.clone()));
        }
    }

    /// New timeline snapshot. Busy rooms' recent events are mostly joins/leaves we don't
    /// show, so keep paginating until there is a screenful of messages.
    /// New room list (and the names pills show for room links).
    pub(crate) fn set_rooms(&mut self, rooms: Vec<RoomSummary>) {
        name_ids(
            rooms
                .iter()
                .flat_map(|r| {
                    let av = r.avatar.as_ref().map(|u| u.to_string());
                    [
                        Some((r.id.to_string(), r.name.clone(), av.clone())),
                        r.alias.clone().map(|a| (a, r.name.clone(), av)),
                    ]
                })
                .flatten(),
        );
        self.rooms = rooms;
        self.rail_cache = None;
        self.order_rooms();
    }

    /// Which of a section's groups a room is in: 2 with mentions, 1 with other missed
    /// notifications, 0 the rest (and those, where the settings do not put them first).
    fn room_group(&self, r: &RoomSummary) -> u8 {
        if !self.layout.mentions_among && r.mentions > 0 {
            2
        } else {
            (!self.layout.notifs_among && r.notifs > 0) as u8
        }
    }

    /// The room list's order: rooms with mentions first, then those with other missed notifications
    /// (the one `held` in the group it had), then the latest activity; or as the settings have it
    /// (either group not apart, and by name).
    pub(crate) fn order_rooms(&mut self) {
        let mut rooms = std::mem::take(&mut self.rooms);
        let held = self.held.clone();
        let by_name = self.layout.by_name;
        let group = |r: &RoomSummary| self.room_group(r);
        // (The open room stays in the group it was opened in until another is opened: read, it does
        // not drop away under the pointer.)
        let first = |r: &RoomSummary| {
            held.as_ref()
                .filter(|h| h.0 == r.id)
                .map_or(0, |h| h.1)
                .max(group(r))
        };
        rooms.sort_by_cached_key(|r| {
            (
                std::cmp::Reverse(first(r)),
                by_name.then(|| r.name.to_lowercase()),
                std::cmp::Reverse(r.ts),
                r.id.clone(),
            )
        });
        self.rooms = rooms;
    }

    pub(crate) fn set_items(&mut self, items: Vec<Item>) {
        name_ids(items.iter().map(|i| {
            (
                i.sender_id.clone(),
                i.sender.clone(),
                i.avatar.as_ref().map(|u| u.to_string()),
            )
        }));
        event_senders(
            items
                .iter()
                .filter(|i| i.remote())
                .map(|i| (i.id.clone(), i.sender_id.clone())),
        );
        // The read marker as it was when the room opened: later ones are our own reading.
        if !self.marker_done
            && let Some(i) = items.iter().find(|i| i.fresh)
        {
            self.marker = Some((i.id.clone(), t()));
        }
        self.marker_done |= !items.is_empty();
        // Something new moves the timeline anyway: the typing line's hole can go with it.
        if self.typing.is_empty() && items.len() != self.items.len() {
            self.typing_hole = false;
        }
        // Emptied (the SDK reset the room's cache, on a gappy sync say): its start is no longer
        // loaded, so the fill below asks again (a thread, whose events only come by
        // paginating, stayed blank).
        if items.is_empty() && !self.items.is_empty() {
            self.at_start = false;
        }
        self.items = items;
        if self
            .items
            .iter()
            .filter(|i| matches!(i.kind, Kind::Msg { .. }))
            .count()
            < 15
        {
            self.paginate();
        }
    }

    /// Write `~/.maser/layout` when the window or panels change (after they have been still for 0.5
    /// s).
    pub(crate) fn persist(&mut self, ctx: &egui::Context) {
        // Outer position (what `with_position` takes) and inner size (what `with_inner_size`
        // takes).
        // (Not a test run's, which is put off the screen.)
        self.layout.win = ctx
            .input(|i| i.viewport().outer_rect.zip(i.viewport().inner_rect))
            .filter(|_| self.shot.is_none())
            .map(|(o, r)| [o.min.x, o.min.y, r.width(), r.height()])
            .or(self.layout.win);
        self.layout.panel = match &self.panel {
            Panel::None => None,
            Panel::Members => Some("members".into()),
            Panel::Member(m) => Some(format!("member:{}", m.id)),
            Panel::Threads => Some("threads".into()),
            Panel::Info => Some("info".into()),
            Panel::Files => Some("files".into()),
            Panel::Thread => self.thread.as_ref().map(|t| format!("thread:{}", t.root)),
        };
        // Each room remembers its own panel and how wide it was.
        if let Some(room) = &self.selected {
            let now = (self.layout.panel.clone(), self.layout.right);
            if self.layout.rooms.get(room.as_str()) != Some(&now) {
                self.layout.rooms.insert(room.to_string(), now);
            }
        }
        if self.layout != self.seen {
            if crate::env::var_os("MASER_TRACE").is_some() {
                eprintln!(
                    "layout: {:?} {:?} -> {:?}",
                    ctx.input(|i| i.viewport().outer_rect),
                    ctx.input(|i| i.viewport().inner_rect),
                    self.layout
                );
            }
            self.seen = self.layout.clone();
            self.layout_dirty = Some(crate::Instant::now());
        }
        if let Some(t) = self.layout_dirty {
            if t.elapsed().as_millis() > 500 {
                self.layout_dirty = None;
                if let Ok(json) = serde_json::to_vec(&self.layout) {
                    files::write(&data_dir().join("layout"), &json);
                }
            } else {
                ctx.request_repaint_after(Duration::from_millis(550));
            }
        }
    }

    pub(crate) fn open(&mut self, id: OwnedRoomId) {
        if self.selected.as_ref() == Some(&id) {
            return;
        } // re-opening would blank the room for a frame
        if self.in_thread {
            self.pending_open = Some(id);
            return;
        } // the fields below are the thread's just now
        (self.thread, self.threads) = (None, None);
        (self.threads_more, self.threads_asked, self.threads_shift) = (false, false, false);
        // A room come to other than by stepping through the trail goes on its end (dropping what
        // was ahead).
        if self.trail.0.get(self.trail.1) != Some(&id) {
            self.trail.0.truncate(self.trail.1 + 1);
            self.trail.0.push(id.clone());
            self.trail.1 = self.trail.0.len() - 1;
        }
        // Talk as whoever we were if they are in this room too, else as the (first) account that
        // is.
        if let Some(r) = self.rooms.iter().find(|r| r.id == id)
            && !self.acting.as_ref().is_some_and(|a| r.who.contains(a))
        {
            self.acting = r.who.first().cloned();
        }
        if let Some(u) = self.acting.clone() {
            self.send(Cmd::As(u));
        }
        // What was aimed at the old room's messages goes with it (an edit gives the draft back).
        self.cancel_compose();
        self.edit = None;
        // What was being written stays with the room it was for; this room's (if any) is taken up
        // again.
        self.rich_leave();
        let left = (
            std::mem::take(&mut self.draft),
            std::mem::take(&mut self.draft_pills),
        );
        if let Some(old) = self.selected.clone()
            && !left.0.trim().is_empty()
        {
            self.drafts.insert(old, left);
        }
        (self.draft, self.draft_pills) = self.drafts.remove(&id).unwrap_or_default();
        self.rich_arrive(&id);
        (self.files, self.files_asked) = (None, None);
        (self.emoji, self.forward) = (None, None);
        self.emotes.clear();
        (
            self.menu,
            self.removing,
            self.history,
            self.source,
            self.goto,
            self.flash,
            self.can_redact,
        ) = (None, None, None, None, None, None, false);
        self.focus_composer = true; // typing goes to the room just opened
        (self.typing, self.typing_hole, self.marker, self.marker_done) =
            (vec![], false, None, false);
        self.video = None;
        if self.rooms.iter().any(|r| r.id == id && r.marked) {
            self.send(Cmd::Rooms(RoomCmd::Unread(id.clone(), false)));
        }
        files::write(&data_dir().join("last_room"), id.as_str().as_bytes());
        // (Opened again while open: held as it was.)
        if self.selected.as_ref() != Some(&id) {
            self.held = self
                .rooms
                .iter()
                .find(|r| r.id == id)
                .map(|r| (id.clone(), self.room_group(r)));
            self.order_rooms();
        }
        self.selected = Some(id.clone());
        self.items.clear();
        self.topic = None;
        self.topic_open = false;
        self.members.clear();
        self.invited.clear();
        // (Asked for below, if its panel is showing.)
        (self.members_stale, self.members_asked) = (false, t());
        self.members_count = self
            .rooms
            .iter()
            .find(|r| r.id == id)
            .map(|r| (r.members, r.members_synced));
        self.member_filter.clear();
        self.panel_stack.clear(); // Back does not lead to another room's views
        (self.top, self.heights, self.page_hold) = (None, Default::default(), false);
        // The right panel as this room last had it (a room new to us keeps it open on the member
        // list, or shut).
        let saved = self.layout.rooms.get(id.as_str()).cloned();
        if let Some((_, Some(w))) = &saved {
            self.layout.right = Some(*w);
        }
        let thread = saved
            .as_ref()
            .and_then(|(p, _)| p.as_deref()?.strip_prefix("thread:").map(str::to_owned));
        self.panel = match &saved {
            Some((p, _)) => Persisted::panel_of(p.as_deref()),
            None if self.panel != Panel::None => Panel::Members,
            None => Panel::None,
        };
        match &self.panel {
            Panel::None => {}
            Panel::Threads => self.send(Cmd::Threads(id.clone())),
            _ => self.send(Cmd::Members(id.clone())),
        }
        if let Panel::Member(m) = &self.panel
            && let Ok(uid) = m.id.parse::<OwnedUserId>()
        {
            self.send(Cmd::Profile(id.clone(), uid));
        }
        self.rescroll = 3;
        self.read_to = None;
        self.at_start = false;
        self.paginating = false;
        self.send(Cmd::Open(id));
        // The room arrives in pieces (members, topic, timeline): wait for the lot, so that it
        // shows in one frame instead of filling in over several. Not for long: a room that
        // takes longer (its first visit, a slow store) fills in as it comes after all.
        // (Not in a browser: the pieces come from this same thread, which cannot wait for itself.)
        self.opened = cfg!(target_arch = "wasm32");
        let until = crate::Instant::now() + Duration::from_millis(250);
        while !self.opened
            && let Ok(f) = self
                .rx
                .recv_timeout(until.saturating_duration_since(crate::Instant::now()))
        {
            f(self);
        }
        if let Some(root) = thread {
            self.open_thread(root);
        }
    }
}

impl eframe::App for Maser {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        // (A scripted run does not take the keyboard from whatever has it, but is to behave as
        // though it had: widgets only have the focus in a window that does.)
        if crate::env::var_os("MASER_KEYS").is_some() {
            raw.focused = true;
        }
        raw.events.append(&mut self.inject);
    }

    /// Leave a live call before the process goes, so the SFU session is closed and the
    /// membership left now (not at the idle timeout or the dead man's switch).
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // (Live shares end with the app: nothing would feed them.)
        let shares = std::mem::take(&mut self.shares);
        let sharing = !shares.is_empty();
        for s in shares {
            let _ = self.tx.send(Cmd::LiveStop(s.user, s.room));
        }
        if self.call.as_ref().is_some_and(|c| !c.ended) || sharing {
            let (ack, done) = std::sync::mpsc::channel();
            self.send(Cmd::Quit(ack));
            let _ = done.recv_timeout(Duration::from_secs(4));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        track_keys(ctx);
        self.edit_moved(ctx);
        #[cfg(target_arch = "wasm32")]
        if let Some(p) = self.video.as_ref().and_then(|v| v.player.as_ref()) {
            p.hide(); // until the timeline lays it out again, this frame
        }
        #[cfg(target_arch = "wasm32")]
        if let Some(c) = rtc::calls() {
            (c.hide_tiles)(); // likewise a call's
        }
        // A test run's window sits off the right of the screen but for a strip, out of the way of
        // whoever is at the machine (wholly off, macOS would stop painting it and stall the
        // steps). How far down varies by process, so two of them do not cover each other.
        if self.shot.is_some()
            && ctx.cumulative_frame_nr() < 5
            && let Some(screen) = ctx.input(|i| i.viewport().monitor_size)
        {
            let down = 40.0 + (std::process::id() % 6) as f32 * 50.0;
            let at = pos2(screen.x - 60.0, down);
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(at));
        }
        // Only on the first pass: a snapshot landing between passes would need yet another re-run.
        if ui.ctx().current_pass_index() == 0 {
            while let Ok(f) = self.rx.try_recv() {
                f(self);
            }
        }
        // MASER_TRACE: what asked for this frame, about once a second (for when it paints without
        // pause).
        if crate::env::var_os("MASER_TRACE").is_some()
            && ui.ctx().current_pass_index() == 0
            && ui.ctx().cumulative_frame_nr() % 60 == 0
        {
            eprintln!(
                "repaint: t {:.3} frame {} dt {:.1}ms {}",
                t(),
                ui.ctx().cumulative_frame_nr(),
                ui.input(|i| i.unstable_dt) * 1e3,
                ui.ctx()
                    .repaint_causes()
                    .iter()
                    .map(|c| c.to_string())
                    .collect::<Vec<_>>()
                    .join("; ")
            );
        }
        let room = self
            .selected
            .as_ref()
            .and_then(|id| self.rooms.iter().find(|r| &r.id == id));
        // Only when it changes: a viewport command asks for another frame, so one a frame never
        // idles.
        let title = room.map_or_else(|| "maser".to_owned(), |r| format!("{} — maser", r.name));
        let key = egui::Id::unique("window title");
        if ctx.data(|d| d.get_temp::<String>(key)).as_ref() != Some(&title) {
            ctx.data_mut(|d| d.insert_temp(key, title.clone()));
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }
        // Here: the window focused and the user doing something (pointer, keys, wheel) just now.
        // ponytail: "just now" is ACTIVE seconds; reading without touching anything for longer
        // sends nothing until the next move.
        const ACTIVE: f64 = 15.0;
        let now = ctx.input(|i| i.time);
        if ctx.input(|i| i.focused && !i.events.is_empty()) {
            self.last_input = now;
        }
        if self.logged_in && now - self.last_input < ACTIVE && ctx.input(|i| i.focused) {
            self.mark_seen();
            if self.panel == Panel::Thread {
                self.within(true, |m| m.mark_seen());
            }
        }
        if self.logged_in {
            // Smoke test hooks: MASER_OPEN=<room name substring>, MASER_PANEL=members.
            if self.selected.is_none()
                && let Ok(want) = crate::env::var("MASER_OPEN")
                && let Some(r) = self.rooms.iter().find(|r| r.name.contains(&want))
            {
                let id = r.id.clone();
                self.open(id.clone());
                if crate::env::var("MASER_PANEL").is_ok() {
                    self.panel = Panel::Members;
                    self.send(Cmd::Members(id));
                }
            }
            // Relaunch lands in the room that was open last.
            if self.selected.is_none()
                && let Some(id) = self.restore_room.clone()
                && self.rooms.iter().any(|r| r.id == id)
            {
                let saved = self.panel.clone();
                self.open(id.clone());
                // `open` resets a profile to the member list; the saved one comes back and
                // resolves.
                if let Panel::Member(m) = saved {
                    if let Ok(uid) = m.id.parse::<OwnedUserId>() {
                        self.send(Cmd::Profile(id, uid));
                    }
                    self.panel = Panel::Member(m);
                }
            }
            if !self.rooms.is_empty() {
                self.restore_room = None;
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::OpenBracket)) {
                self.step(-1);
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::CloseBracket)) {
                self.step(1);
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Comma)) {
                self.settings = true;
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Slash)) {
                shortcuts_toggle(ctx);
            }
            // Alt+Up/Down: the room above or below in the list (with Shift, the next with
            // something unread), from the rows as last drawn.
            let (prev, next, unread) = ctx.input_mut(|i| {
                let alt = egui::Modifiers::ALT;
                let mut key = |m, k| i.consume_key(m, k);
                let (u, d) = (
                    key(alt | egui::Modifiers::SHIFT, egui::Key::ArrowUp),
                    key(alt | egui::Modifiers::SHIFT, egui::Key::ArrowDown),
                );
                (
                    u || key(alt, egui::Key::ArrowUp),
                    d || key(alt, egui::Key::ArrowDown),
                    u || d,
                )
            });
            if prev || next {
                let rows: Vec<&OwnedRoomId> = self.row_rects.iter().map(|(_, id)| id).collect();
                let at = rows
                    .iter()
                    .position(|id| Some(*id) == self.selected.as_ref());
                // (Not an invitation: that is answered, not opened.)
                let wanted = |id: &&&OwnedRoomId| {
                    self.rooms.iter().any(|r| {
                        r.id == ***id
                            && r.section != Section::Invite
                            && (!unread || r.unread > 0 || r.notifs > 0 || r.marked)
                    })
                };
                let to = match (at, next) {
                    (Some(at), true) => rows[at + 1..].iter().find(wanted),
                    (Some(at), false) => rows[..at].iter().rev().find(wanted),
                    (None, _) => rows.iter().find(wanted),
                };
                if let Some(id) = to.map(|id| (*id).clone()) {
                    self.open(id);
                }
            }
            // F6 (back with Shift): the keyboard to the next part of the window: the composer,
            // the room list, the messages.
            let f6 = ctx.input_mut(|i| {
                i.consume_key(egui::Modifiers::NONE, egui::Key::F6) as isize
                    - i.consume_key(egui::Modifiers::SHIFT, egui::Key::F6) as isize
            });
            if f6 != 0 {
                let composer = egui::Id::unique(("composer input", false));
                let stops = [
                    Some(composer),
                    stop_of(ctx, "rooms"),
                    stop_of(ctx, "messages"),
                ];
                let part = egui::Id::unique("f6 part");
                let at = match ctx.memory(|m| m.focused()) {
                    Some(id) if id == composer => 0,
                    None => 0,
                    _ => ctx.data(|d| d.get_temp::<isize>(part)).unwrap_or(0),
                };
                let to = (at + f6).rem_euclid(stops.len() as isize);
                ctx.data_mut(|d| d.insert_temp(part, to));
                if let Some(id) = stops[to as usize] {
                    ctx.memory_mut(|m| m.request_focus(id));
                }
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::K)) {
                self.switcher = if self.switcher.is_some() {
                    None
                } else {
                    Some((String::new(), 0))
                };
            }
            if self.switcher.is_none()
                && let Ok(q) = crate::env::var("MASER_SWITCHER")
            {
                self.switcher = Some((q, 0));
                unsafe { crate::env::remove_var("MASER_SWITCHER") };
            }
            // Smoke test: MASER_KEYS="down up enter wait:30 wheel:400" injects one step per frame
            // once a room is open and settled (wheel scrolls the timeline up by logical
            // px).
            if self.rescroll == 0
                && (!self.items.is_empty()
                    || (self.selected.is_none() && self.restore_room.is_none()))
                && let Ok(keys) = crate::env::var("MASER_KEYS")
            {
                ctx.request_repaint(); // steps are per frame; an idle app paints none
                let (k, rest) = keys.trim().split_once(' ').unwrap_or((keys.trim(), ""));
                if crate::env::var_os("MASER_TRACE").is_some()
                    && !k.starts_with("wait")
                    && !k.starts_with("until")
                    && !k.starts_with("feed")
                    && !(k.starts_with("sas") && !matches!(self.verify, Verify::Emoji(_)))
                {
                    eprintln!("hook: t {:.3} {k}", t());
                }
                let m = egui::Modifiers::NONE;
                let mut next = rest.to_owned();
                // (Nothing here may take another context lock while inside `input_mut`.)
                match k.split_once(':') {
                    Some(("wait", n)) => {
                        if let Some(n) = n.parse::<u32>().ok().filter(|n| *n > 1) {
                            next = format!("wait:{} {rest}", n - 1);
                        }
                    }
                    // sleep:<secs> pauses by the clock (wait counts frames, which run at any rate).
                    Some(("sleep", secs)) => {
                        next = format!("until:{} {rest}", t() + secs.parse::<f64>().unwrap_or(0.0))
                    }
                    Some(("until", d)) => {
                        if t() < d.parse().unwrap_or(0.0) {
                            next = keys.trim().to_owned();
                            ctx.request_repaint_after(Duration::from_millis(50));
                        }
                    }
                    // feed:<path> takes the steps a test writes to that file (and removes it),
                    // then waits for more: for a test that goes by what the log says.
                    #[cfg(not(target_arch = "wasm32"))]
                    Some(("feed", path)) => {
                        let more = std::fs::read_to_string(path).unwrap_or_default();
                        let _ = std::fs::remove_file(path);
                        next = format!("{} {k} {rest}", more.replace('\n', " "));
                        ctx.request_repaint_after(Duration::from_millis(50));
                    }
                    Some(("wheel", d)) => self.inject_scroll = d.parse().ok(),
                    Some(("open", n)) => {
                        if let Some(r) = self.rooms.iter().find(|r| r.name.starts_with(n)) {
                            let id = r.id.clone();
                            self.open(id);
                        }
                    }
                    // Verification hooks: recover:<key with _ for spaces>, verify, sas:yes|no,
                    // bootstrap:<password>.
                    Some(("recover", key)) => {
                        self.verify = Verify::Busy(tr("Recovering…").into());
                        self.send(Cmd::Recover(key.replace('_', " ")));
                    }
                    // Waits for the emoji to be on screen, so the step can't fire too early.
                    Some(("sas", yn)) => {
                        if matches!(self.verify, Verify::Emoji(_)) {
                            self.send(Cmd::Sas(yn == "yes"));
                        } else {
                            next = keys.trim().to_owned();
                        }
                    }
                    Some(("bootstrap", pw)) => self.send(Cmd::Bootstrap(pw.to_owned())),
                    // reset:<password> resets the identity, as the verify prompt's button does
                    // once confirmed (the new recovery key is logged).
                    Some(("reset", pw)) => {
                        self.verify = Verify::Busy(tr("Resetting…").into());
                        self.send(Cmd::Reset(Some(pw.to_owned())));
                    }
                    // Hadron (the first account's): setup makes its recovery key (logged), as
                    // Settings, Transport does; admit:<code> lets a device into its mixnet group.
                    // joininvite accepts the first invitation in the room list.
                    None if k == "joininvite" => {
                        if let Some(r) = self.rooms.iter().find(|r| r.section == Section::Invite) {
                            let cmd = RoomCmd::Join(r.id.to_string());
                            self.send_as(r.who.first().cloned(), Cmd::Rooms(cmd));
                        }
                    }
                    // hadronon switches it on for the first account, as Settings, Transport does;
                    // takeup:<key> gives its recovery key there (_ for a space).
                    None if k == "hadronon" => {
                        if let Some(a) = self.accounts.first_mut() {
                            a.transport.hadron = true;
                            let user = a.user.clone();
                            self.send(Cmd::SetHadron(user, true));
                        }
                    }
                    Some(("takeup", key)) => {
                        if let Some(a) = self.accounts.first() {
                            self.send(Cmd::TakeUp(a.user.clone(), key.replace('_', " ")));
                        }
                    }
                    None if k == "setup" => {
                        if let Some(a) = self.accounts.first() {
                            self.send(Cmd::SetUp(a.user.clone()));
                        }
                    }
                    Some(("admit", code)) => {
                        if let Some(a) = self.accounts.first() {
                            self.send(Cmd::Admit(a.user.clone(), code.to_owned()));
                        }
                    }
                    // contact mints a code to be added with (logged); contact:<code> adds whose
                    // it is.
                    _ if k.split(':').next() == Some("contact") => {
                        if let Some(a) = self.accounts.first() {
                            let code = k.split_once(':').map(|(_, c)| c.to_owned());
                            self.send(Cmd::Contact(a.user.clone(), code));
                        }
                    }
                    // checkupdate looks for a newer release, as the settings' button does.
                    None if k == "checkupdate" => crate::update::check(),
                    // report:<text> sends a problem report, as the settings' button does.
                    Some(("report", text)) => self.send(Cmd::Report(text.replace('_', " "))),
                    Some(("say", text)) => {
                        self.draft = text.replace('_', " ");
                        self.send_draft();
                    }
                    // Attachments: attach:<path> sends a file; pick opens the location picker.
                    Some(("attach", path)) => {
                        if let Some(id) = self.selected.clone() {
                            self.upload(id, path.into());
                        }
                    }
                    None if k == "upload" => self.send_upload(),
                    Some(("loc", ll)) => {
                        if let Some(id) = self.selected.clone()
                            && let Some((lat, lon)) = ll.split_once(',')
                        {
                            self.send(Cmd::Location(
                                id,
                                lat.parse().unwrap_or(0.0),
                                lon.parse().unwrap_or(0.0),
                            ));
                        }
                    }
                    None if k == "pick" => self.pick(51.5074, -0.1278),
                    // share: the "share location" dialog; live:<minutes> starts a live share in
                    // the open room; livestop stops ours.
                    None if k == "share" => self.ask_share(),
                    Some(("live", minutes)) => {
                        if let (Some(room), Ok(m)) = (self.selected.clone(), minutes.parse::<u64>())
                        {
                            self.send(Cmd::LiveStart(room, m * 60_000));
                        }
                    }
                    // voice:<secs> stands in for a recording that long (a warbling tone), stopped;
                    // voicesend sends it; voiceplay plays or pauses the preview, else the newest
                    // voice message.
                    Some(("voice", secs)) => {
                        let n = secs.parse::<f32>().unwrap_or(1.0) * 48_000.0;
                        let tone = |i: usize| {
                            let t = i as f32 / 48_000.0;
                            (t * 1500.0).sin() * (t * 5.0).sin().abs() * 8000.0
                        };
                        self.recorded_voice((0..n as usize).map(|i| tone(i) as i16).collect());
                    }
                    None if k == "voicesend" => self.send_voice(),
                    None if k == "voiceplay" => self.voice_toggle(),
                    None if k == "livestop" => {
                        if let Some(s) = self.shares.first() {
                            self.stop_share(s.room.clone(), s.user.clone());
                        }
                    }
                    // play: starts the newest video in the timeline (as clicking it, but muted).
                    // vseek:<secs> scrubs the playing video (pausing it); vstep:<frames> steps it.
                    Some((op @ ("vseek" | "vstep"), n)) => {
                        if let Some(p) = self.video.as_ref().and_then(|v| v.player.as_ref()) {
                            p.pause();
                            if op == "vseek" {
                                p.seek(n.parse().unwrap_or(0.0));
                            } else {
                                p.step(n.parse().unwrap_or(1));
                            }
                            ctx.data_mut(|d| d.insert_temp(egui::Id::unique("video poke"), t()));
                        }
                    }
                    None if k == "play" => {
                        if let Some(m) = self.items.iter().rev().find_map(|i| match &i.kind {
                            Kind::Msg { media: Some(m), .. } if m.video => Some(m.clone()),
                            _ => None,
                        }) {
                            self.play_video(&m, true);
                        }
                    }
                    // unsend: cancels the newest upload still under way (waiting for one);
                    // save:<path> downloads the newest attachment there.
                    None if k == "unsend" => match (
                        self.items.iter().rev().find(|i| i.upload.is_some()),
                        self.selected.clone(),
                    ) {
                        (Some(i), Some(room)) => self.send(Cmd::Redact(room, i.id.clone())),
                        _ => next = keys.trim().to_owned(),
                    },
                    Some(("save", path)) => {
                        if let Some(m) = self.items.iter().rev().find_map(|i| match &i.kind {
                            Kind::Msg { media: Some(m), .. } => Some(m),
                            _ => None,
                        }) {
                            self.send(Cmd::Save(m.source.clone(), path.into()));
                        }
                    }
                    // logout signs the first account out (unasked).
                    None if k == "logout" => {
                        if let Some(a) = self.accounts.first() {
                            self.send(Cmd::Logout(a.user.clone()));
                        }
                    }
                    // retry sends again all that failed to send in the open room.
                    None if k == "retry" => {
                        if let Some(room) = self.selected.clone() {
                            self.send(Cmd::Retry(room, None));
                        }
                    }
                    None if k == "call" => {
                        if let Some(id) = self.selected.clone() {
                            self.call(id);
                        }
                    }
                    None if k == "hangup" => self.send(Cmd::Hangup),
                    // The first call on offer: accept, decline.
                    None if k == "accept" => {
                        if let Some(r) = self.rings.first().cloned() {
                            self.answer(&r, true);
                        }
                    }
                    None if k == "decline" => {
                        if let Some(r) = self.rings.first().cloned() {
                            self.answer(&r, false);
                        }
                    }
                    // Message actions on the newest message they apply to: act:menu|emoji (the
                    // picker)|reply|edit|remove|history|source|link|translate|react,
                    // cancel (the reply or edit), goto:<matrix URI or matrix.to URL> (as clicking
                    // that link).
                    Some(("act", what)) => {
                        if let Some(i) = self
                            .items
                            .iter()
                            .rev()
                            .find(|i| {
                                i.remote()
                                    && matches!(i.kind, Kind::Msg { .. })
                                    && match what {
                                        "edit" => i.editable,
                                        "history" => i.edited,
                                        "remove" => i.own,
                                        _ => true,
                                    }
                            })
                            .cloned()
                            && let Some(room) = self.selected.clone()
                        {
                            match what {
                                "menu" => self.menu = Some((i.id, ctx.content_rect().center())),
                                "emoji" => {
                                    self.emoji = Some((
                                        Some(i.id),
                                        ctx.content_rect().center() - Vec2::new(150.0, 200.0),
                                    ))
                                }
                                "reply" => self.start_reply(&i),
                                "forward" => self.start_forward(&i.id),
                                "edit" => self.start_edit(&i),
                                "remove" => self.send(Cmd::Redact(room, i.id)),
                                "history" => self.follow(&format!("maser:edits/{}", i.id)),
                                "link" => self.send(Cmd::Link(room, i.id)),
                                "source" => self.view_source(room, i.id),
                                "translate" => self.translate_one(&i.id, None),
                                "translatefrom" => {
                                    self.auto.pick = Some((i.id, ctx.content_rect().center()))
                                }
                                _ => {
                                    self.send(Cmd::React(room, i.id, QUICK_REACTIONS[0].to_owned()))
                                }
                            }
                        }
                    }
                    Some((what @ ("fwdpick" | "fwdto"), arg)) => self.forward_hook(what, arg),
                    None if k == "fwdgo" => self.forward_hook(k, ""),
                    Some(("goto", url)) => self.follow(url),
                    // lang:fr|de|en switches the interface's language.
                    Some(("lang", code)) => {
                        i18n::set_lang(code);
                        self.send(Cmd::Retranslate);
                    }
                    // appsettings:<text> opens the app's settings with that in its search field.
                    Some(("appsettings", q)) => {
                        (self.settings, self.settings_at.1) = (true, q.replace('_', " "));
                    }
                    // Room dialogs: dialog:dm|create|invite|settings|explore, then find:<search
                    // text>, choose (the first match), roomname:<name>,
                    // roomtopic:<topic>, roomavatar:<path>, public, encrypt, submit.
                    Some(("dialog", which)) => match (which, self.selected.clone()) {
                        ("dm", _) => self.show_dialog(Dialog::Dm(Picker::default())),
                        ("create", _) => {
                            self.show_dialog(Dialog::Create(RoomForm::default(), Picker::default()))
                        }
                        ("invite", Some(room)) => {
                            self.show_dialog(Dialog::Invite(room, Picker::default()))
                        }
                        ("settings", _) => self.room_settings(),
                        _ => self.show_dialog(Dialog::Directory(String::new(), None)),
                    },
                    // Room list: roomact:fav|low|unread|link|menu (on the open room), space:<name
                    // prefix> (none: all chats), spaces (opens the switcher),
                    // collapse:<section label, _ for spaces> (toggles it).
                    Some(("roomact", what)) => {
                        if let Some(r) = self
                            .selected
                            .as_ref()
                            .and_then(|id| self.rooms.iter().find(|r| &r.id == id))
                            .cloned()
                        {
                            match what {
                                "fav" => self.send(Cmd::Rooms(RoomCmd::Tag(
                                    r.id,
                                    true,
                                    r.section != Section::Fav,
                                ))),
                                "low" => self.send(Cmd::Rooms(RoomCmd::Tag(
                                    r.id,
                                    false,
                                    r.section != Section::Low,
                                ))),
                                "unread" => self.send(Cmd::Rooms(RoomCmd::Unread(r.id, !r.marked))),
                                "link" => self.send(Cmd::Rooms(RoomCmd::Link(r.id))),
                                _ => {
                                    self.room_menu = Some((
                                        r.id,
                                        ctx.content_rect().left_center() + Vec2::new(120.0, 0.0),
                                    ))
                                }
                            }
                        }
                    }
                    Some(("space", n)) => {
                        self.space = self
                            .spaces
                            .iter()
                            .find(|s| !n.is_empty() && s.name.starts_with(&n.replace('_', " ")))
                            .map(|s| s.id.clone())
                    }
                    None if k == "spaces" => self.space_open = true,
                    // account:<n> opens the nth account's menu; acctoggle:<n> toggles it;
                    // swatch:<n>:<m> gives it the mth colour; as:<n> talks as
                    // it in the open room; login:<user>:<pass> adds an account on the first one's
                    // homeserver.
                    Some(("account", n)) => {
                        ctx.data_mut(|d| {
                            d.insert_temp(
                                egui::Id::unique("account open"),
                                n.parse::<usize>().unwrap_or(0),
                            )
                        });
                    }
                    Some(("acctoggle", n)) => {
                        if let Some(a) = n
                            .parse()
                            .ok()
                            .and_then(|n: usize| self.accounts.get(n))
                            .cloned()
                        {
                            let on = self.account_on(&a.user);
                            self.set_account(&a.user, None, Some(!on));
                        }
                    }
                    Some(("swatch", nm)) => {
                        if let Some((n, m)) = nm.split_once(':')
                            && let Some(a) = n
                                .parse()
                                .ok()
                                .and_then(|n: usize| self.accounts.get(n))
                                .cloned()
                        {
                            self.set_account(
                                &a.user,
                                m.parse().ok().and_then(|m: usize| SWATCHES.get(m)).copied(),
                                None,
                            );
                        }
                    }
                    Some(("as", n)) => {
                        if let Some(a) = n
                            .parse()
                            .ok()
                            .and_then(|n: usize| self.accounts.get(n))
                            .cloned()
                        {
                            self.act_as(a.user);
                        }
                    }
                    Some(("login", up)) => {
                        if let (Some((u, p)), Some(a)) = (up.split_once(':'), self.accounts.first())
                        {
                            self.send(Cmd::Login {
                                hs: a.hs.clone(),
                                user: u.to_owned(),
                                pass: p.to_owned(),
                                transport: a.transport.clone(),
                            });
                        }
                    }
                    None if k == "addaccount" => self.add_account(),
                    // member:<id prefix> shows a member's info; kick / ban open the reason modal
                    // for them.
                    Some(("member", p)) => {
                        if let Some(m) = self.members.iter().find(|m| m.id.starts_with(p)).cloned()
                        {
                            self.panel = Panel::Member(m);
                        }
                    }
                    // verifyuser asks the member shown to verify with us; verifyaccept takes up
                    // their request (sas:yes then confirms the emoji).
                    None if k == "verifyuser" => {
                        if let Panel::Member(m) = self.panel.clone() {
                            self.verify_with(&m.id, &m.name);
                        }
                    }
                    None if k == "verifyaccept" => {
                        let via = self.verify_user.clone().and_then(|t| t.0);
                        self.send_as(via, Cmd::VerifyAccept);
                    }
                    Some(("level", n)) => {
                        if let (Panel::Member(m), Some(room)) = (&self.panel, self.selected.clone())
                            && let (Ok(u), Ok(n)) = (m.id.parse(), n.parse())
                        {
                            self.send(Cmd::Rooms(RoomCmd::Level(room, u, n)));
                        }
                    }
                    None if k == "kick" || k == "ban" => {
                        if let Panel::Member(m) = &self.panel
                            && let Ok(u) = m.id.parse()
                        {
                            self.moderate = Some((k == "ban", u, String::new()));
                        }
                    }
                    // threads toggles the thread index; thread:<n> opens the open room's nth listed
                    // thread (startthread: one on its newest message);
                    // threadsay:<text> sends into the open thread (threadattach:<path> a file, then
                    // upload); threadback / threadclose leave it.
                    None if k == "threads" => self.toggle_threads(),
                    None if k == "info" => self.panel = Panel::Info,
                    None if k == "search" => self.search = Some(Search::default()),
                    // translateroom is the room header's translate button (on, or off again);
                    // translatefrom:<code> turns it on from that language; act:translatefrom
                    // opens the newest message's list of languages.
                    None if k == "translateroom" => {
                        let on = self.translating_room().is_some();
                        self.translate_room((!on).then_some(""));
                    }
                    Some(("translatefrom", code)) => self.translate_room(Some(code)),
                    None if k == "light" || k == "dark" => {
                        self.layout.light = k == "light";
                        apply_theme(ctx, self.layout.light);
                    }
                    None if k == "members" => {
                        if let Some(id) = self.selected.clone() {
                            self.panel = Panel::Members;
                            self.send(Cmd::Members(id));
                        }
                    }
                    None if k == "files" => self.panel = Panel::Files,
                    Some(("thread", n)) => {
                        let rows = self
                            .threads
                            .clone()
                            .or_else(|| {
                                self.selected
                                    .as_ref()
                                    .and_then(|id| self.rooms.iter().find(|r| &r.id == id))
                                    .map(|r| r.threads.clone())
                            })
                            .unwrap_or_default();
                        if let Some(t) = n.parse().ok().and_then(|n: usize| rows.get(n)) {
                            self.open_thread(t.root.clone());
                        }
                    }
                    None if k == "startthread" => {
                        if let Some(i) = self
                            .items
                            .iter()
                            .rev()
                            .find(|i| i.remote() && matches!(i.kind, Kind::Msg { .. }))
                        {
                            self.open_thread(i.id.clone());
                        }
                    }
                    Some(("threadsay", text)) => {
                        let text = text.replace('_', " ");
                        self.within(true, |m| {
                            m.draft = text;
                            m.send_draft();
                        });
                    }
                    Some(("threadattach", path)) => {
                        if let Some(id) = self.selected.clone() {
                            let path = path.to_owned();
                            self.within(true, |m| m.upload(id, path.into()));
                        }
                    }
                    // focus gives the composer the keyboard; paste:<text> pastes into it (a later
                    // step: it must have focus by then).
                    None if k == "focus" => self.focus_composer = true,
                    // type:<text> types into the composer (as paste, needs focus);
                    // key:<up|down|enter|esc> presses a key. appsettings opens
                    // the app's settings; list:<0|1|2|3> lays the room list out (resizable,
                    // scrolling, whole, AndyB); pills:<yes|no> shows the filter pills and pill:<n>
                    // turns one on or off.
                    None if k == "appsettings" => self.settings = true,
                    None if k == "gallery" => ctx.data_mut(|d| {
                        let state = ("Hello world!".to_owned(), true, 2u8, true);
                        d.insert_temp(egui::Id::unique("gallery"), state);
                    }),
                    // pack:mine|room opens the image pack editor (on your own pack, or the open
                    // room's); packadd:<path> adds an image to it.
                    Some(("packadd", path)) => {
                        if let Some(p) = &mut self.pack {
                            p.uploading += 1;
                            self.send(Cmd::Rooms(RoomCmd::PackImage(path.into())));
                        }
                    }
                    Some(("pack", whose)) => {
                        let room = self.selected.clone().filter(|_| whose == "room");
                        self.edit_pack(room);
                    }
                    Some(("list", n)) => {
                        self.layout.list = match n {
                            "1" => ListStyle::Scrolling,
                            "2" => ListStyle::Whole,
                            "3" => ListStyle::AndyB,
                            _ => ListStyle::Resizable,
                        }
                    }
                    // ppp:<n> draws at n pixels a point (1: as a 1x screen would).
                    Some(("ppp", n)) => ctx.set_pixels_per_point(n.parse().unwrap_or(1.0)),
                    // sort:<m><n><a> orders a section's rooms: mentions first, notifications
                    // first, by name (each 1 or 0: sort:110 is as it starts).
                    Some(("sort", f)) => {
                        let on = |n: usize| f.as_bytes().get(n) == Some(&b'1');
                        self.layout.mentions_among = !on(0);
                        self.layout.notifs_among = !on(1);
                        self.layout.by_name = on(2);
                        self.order_rooms();
                    }
                    // section:<name> makes a room list section of the open room's own and puts
                    // it there; unsection takes it out of any.
                    Some(("section", name)) => {
                        if let Some(room) = self.selected.clone() {
                            self.send(Cmd::Rooms(RoomCmd::NewSection(room, name.to_owned())));
                        }
                    }
                    None if k == "unsection" => {
                        if let Some(room) = self.selected.clone() {
                            self.send(Cmd::Rooms(RoomCmd::Section(room, None)));
                        }
                    }
                    Some(("pills", yn)) => self.layout.pills = yn == "yes",
                    Some(("pill", n)) => {
                        if let Some(on) = n
                            .parse()
                            .ok()
                            .and_then(|n: usize| self.list_filter.get_mut(n))
                        {
                            *on = !*on;
                        }
                    }
                    Some(("combined", yn)) => self.layout.combined = yn == "yes",
                    Some(("allspaces", yn)) => self.layout.all_spaces = yn == "yes",
                    // point:<x>,<y> moves the pointer there (points); press clicks where it is.
                    // (Pointer events count only from a frame's start: they go in with the next
                    // one's input.)
                    Some(("point", xy)) => {
                        if let Some((x, y)) = xy.split_once(',') {
                            self.inject.push(egui::Event::PointerMoved(pos2(
                                x.parse().unwrap_or(0.0),
                                y.parse().unwrap_or(0.0),
                            )));
                            ctx.request_repaint();
                        }
                    }
                    None if k == "press" => {
                        if let Some(pos) = ctx.pointer_latest_pos() {
                            self.inject.extend([true, false].map(|pressed| {
                                egui::Event::PointerButton {
                                    pos,
                                    button: egui::PointerButton::Primary,
                                    pressed,
                                    modifiers: Default::default(),
                                }
                            }));
                            ctx.request_repaint();
                        }
                    }
                    // rich turns the rich text composer on, and richtoggle goes between it and
                    // the plain one; the rest are rte.rs's.
                    None if k == "rich" => self.layout.rich = true,
                    None if k == "richtoggle" => self.toggle_rich(),
                    Some((what @ ("richtype" | "richfmt" | "richkey" | "richpaste"), arg)) => {
                        self.rich_hook(what, arg)
                    }
                    // (And the same in the open thread's composer, with its draft.)
                    Some((what @ ("threadrichtype" | "threadrichfmt" | "threadrichkey"), arg)) => {
                        self.within(true, |m| m.rich_hook(&what[6..], arg))
                    }
                    Some(("threaddraft", text)) => {
                        let text = text.replace('_', " ").replace('|', "\n");
                        self.within(true, |m| m.draft = text);
                    }
                    // draft:<text> puts that in the composer (_ a space, | a line break).
                    Some(("draft", text)) => {
                        self.draft = text.replace('_', " ").replace('|', "\n");
                    }
                    Some(("type", text)) => {
                        self.inject.push(egui::Event::Text(text.replace('_', " ")));
                        ctx.request_repaint();
                    }
                    Some(("key", name)) => {
                        // (key:shift-<name> holds shift; cmd- and alt- likewise, in any order.)
                        let (mut shift, mut name) = (egui::Modifiers::NONE, name);
                        while let Some((held, rest)) = name.split_once('-') {
                            shift |= match held {
                                "shift" => egui::Modifiers::SHIFT,
                                "cmd" => egui::Modifiers::COMMAND,
                                "alt" => egui::Modifiers::ALT,
                                _ => break,
                            };
                            name = rest;
                        }
                        if let Some(key) = match name {
                            "up" => Some(egui::Key::ArrowUp),
                            "down" => Some(egui::Key::ArrowDown),
                            "enter" => Some(egui::Key::Enter),
                            "esc" => Some(egui::Key::Escape),
                            "tab" => Some(egui::Key::Tab),
                            "left" => Some(egui::Key::ArrowLeft),
                            "right" => Some(egui::Key::ArrowRight),
                            "backspace" => Some(egui::Key::Backspace),
                            "pgup" => Some(egui::Key::PageUp),
                            "pgdn" => Some(egui::Key::PageDown),
                            "home" => Some(egui::Key::Home),
                            "end" => Some(egui::Key::End),
                            other => egui::Key::from_name(other),
                        } {
                            let event = egui::Event::Key {
                                key,
                                physical_key: None,
                                pressed: true,
                                repeat: false,
                                modifiers: shift,
                            };
                            // (As a real key press does, it goes in with the next frame's
                            // input: Tab and the arrows move the focus as a frame begins, and the
                            // shortcuts are looked for before this.)
                            self.inject.push(event);
                            ctx.request_repaint();
                        }
                    }
                    // drop:<x>[,<y>]:<path> drops a file with the pointer there.
                    Some(("drop", xp)) => {
                        if let Some((at, path)) = xp.split_once(':') {
                            let (x, y) = at.split_once(',').unwrap_or((at, "300"));
                            self.drop_at(
                                ctx,
                                path.into(),
                                Some(pos2(x.parse().unwrap_or(0.0), y.parse().unwrap_or(300.0))),
                            );
                        }
                    }
                    None if k == "send" => self.send_draft(),
                    // pasteimage: as pasting a (generated) image with no text on the clipboard.
                    None if k == "pasteimage" => ctx.input_mut(|i| {
                        i.events
                            .push(egui::Event::PasteImage(Arc::new(egui::ColorImage::filled(
                                [320, 200],
                                Color32::from_rgb(40, 120, 200),
                            ))))
                    }),
                    // selectall selects everything in the focused input (Cmd-A).
                    None if k == "selectall" => ctx.input_mut(|i| {
                        i.events.push(egui::Event::Key {
                            key: egui::Key::A,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers: egui::Modifiers::COMMAND,
                        })
                    }),
                    Some(("paste", text)) => {
                        ctx.input_mut(|i| i.events.push(egui::Event::Paste(text.replace('_', " "))))
                    }
                    None if k == "threadback" => {
                        if self.thread.is_some() {
                            self.close_thread(Panel::Threads);
                        }
                    }
                    None if k == "threadclose" => self.close_thread(Panel::None),
                    None if k == "back" || k == "forward" => {
                        self.step(if k == "back" { -1 } else { 1 })
                    }
                    // test-only: gets past the verify modal (there is no button for it)
                    None if k == "later" => self.verify_later = true,
                    Some(("dialogas", n)) => {
                        self.dialog_as = n
                            .parse()
                            .ok()
                            .and_then(|n: usize| self.accounts.get(n))
                            .map(|a| a.user.clone())
                    }
                    Some(("collapse", label)) => self.toggle_section(&label.replace('_', " ")),
                    Some(("find", q)) => self.dialog_find(&q.replace('_', " ")),
                    None if k == "choose" => self.dialog_choose(),
                    None if k == "submit" => self.dialog_submit(),
                    Some((field @ ("roomname" | "roomtopic" | "roomavatar"), v)) => {
                        if let Some(mut d) = self.dialog.take() {
                            if let Dialog::Create(f, _) | Dialog::Settings(_, f) = &mut d {
                                match field {
                                    "roomname" => f.name = v.replace('_', " "),
                                    "roomtopic" => f.topic = v.replace('_', " "),
                                    _ => self.form_avatar(f, v.into()),
                                }
                            }
                            self.dialog = Some(d);
                        }
                    }
                    None if k == "public" || k == "encrypt" || k == "hadron" => {
                        if let Some(Dialog::Create(f, _) | Dialog::Settings(_, f)) =
                            &mut self.dialog
                        {
                            if k == "public" {
                                f.public = true;
                            } else if k == "hadron" {
                                f.hadron = true;
                            } else {
                                f.encrypt = true;
                            }
                        }
                    }
                    None if k == "cancel" => self.cancel_compose(),
                    // As closing the window does.
                    None if k == "quit" => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                    None if k == "video" => {
                        let m = !self.call.as_ref().is_some_and(|c| c.video_muted);
                        if let Some(c) = &mut self.call {
                            c.video_muted = m;
                        }
                        self.send(Cmd::Video(m));
                    }
                    None if k == "mute" => {
                        let m = !self.call.as_ref().is_some_and(|c| c.muted);
                        if let Some(c) = &mut self.call {
                            c.muted = m;
                        }
                        self.send(Cmd::Mute(m));
                    }
                    None if k == "map" => {
                        if let Some(i) = self
                            .items
                            .iter()
                            .rev()
                            .find(|i| matches!(&i.kind, Kind::Msg { loc: Some(_), .. }))
                        {
                            self.lightbox = Some(Lightbox::Map(i.id.clone()));
                        }
                    }
                    // Right panel width, as a separator drag would set it: the timeline rewraps.
                    Some(("right", w)) => {
                        if let Some(mut st) =
                            egui::PanelState::load(ctx, ui.scope_id().with("right"))
                            && let Ok(w) = w.parse::<f32>()
                        {
                            st.outer_rect.min.x = st.outer_rect.max.x - w;
                            ctx.data_mut(|d| d.insert_persisted(ui.scope_id().with("right"), st));
                        }
                    }
                    Some(("size", wh)) => {
                        if let Some((w, h)) = wh.split_once(',') {
                            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(
                                w.parse().unwrap_or(900.0),
                                h.parse().unwrap_or(600.0),
                            )));
                        }
                    }
                    None if k == "verify" => {
                        self.verify = Verify::Busy(tr("Waiting for your other device…").into());
                        self.send(Cmd::Verify);
                    }
                    _ => {
                        let key = match k {
                            "down" => egui::Key::ArrowDown,
                            "up" => egui::Key::ArrowUp,
                            "esc" => egui::Key::Escape,
                            _ => egui::Key::Enter,
                        };
                        ctx.input_mut(|i| {
                            i.events.push(egui::Event::Key {
                                key,
                                physical_key: None,
                                pressed: true,
                                repeat: false,
                                modifiers: m,
                            })
                        });
                    }
                }
                unsafe {
                    if next.trim().is_empty() {
                        crate::env::remove_var("MASER_KEYS")
                    } else {
                        crate::env::set_var("MASER_KEYS", next.trim())
                    }
                };
                ctx.request_repaint();
            }
            // Drag and drop onto the window: the first file goes to the open room's upload preview.
            let (dropped, hovering) = ctx.input(|i| {
                (
                    i.raw.dropped_files.first().and_then(files::dropped),
                    !i.raw.hovered_files.is_empty(),
                )
            });
            if let Some(path) = dropped {
                self.dropped = Some((path, ctx.input(|i| i.pointer.latest_pos()), t()));
            }
            // (In a browser a file to send arrives a while after it was dropped or chosen, the
            // menu it was chosen from long closed.)
            #[cfg(target_arch = "wasm32")]
            if let Some(path) = files::pick(false, "attach", false, false).pop() {
                self.drop_at(ctx, path, None);
            }
            // A file dragged over the window (or dropped on it) brings it forward: the preview is
            // then answered without a first click that only raises the window (and can cancel it).
            let over = egui::Id::unique("files over");
            if (hovering || self.dropped.is_some())
                != ctx.data(|d| d.get_temp(over).unwrap_or(false))
            {
                ctx.data_mut(|d| d.insert_temp(over, hovering || self.dropped.is_some()));
                if hovering || self.dropped.is_some() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
            }
            // Onto the thread panel: into the thread. No pointer positions arrive during an OS
            // drag, so where it landed is known when the pointer next moves: wait for
            // that (briefly).
            if let Some((path, was, at)) = self.dropped.clone() {
                let now = ctx.input(|i| i.pointer.latest_pos());
                if now != was || t() - at > 0.3 {
                    self.dropped = None;
                    self.drop_at(ctx, path, now);
                } else {
                    ctx.request_repaint();
                }
            }
            if let Some(url) = ctx.data_mut(|d| d.remove_temp::<String>(egui::Id::unique("follow")))
            {
                self.follow(&url);
            }
            self.language_menu(ctx);
            self.message_menu(ctx);
            self.within(true, |m| m.message_menu(ctx));
            self.emoji_picker(ctx);
            self.within(true, |m| m.emoji_picker(ctx));
            self.room_menu(ctx);
            self.main(ui);
            self.remove_modal(ctx);
            self.within(true, |m| m.remove_modal(ctx));
            self.forward_modal(ctx);
            self.moderate_modal(ctx);
            self.upload_modal(ctx);
            self.settings_modal(ctx);
            self.share_modal(ctx);
            self.share_tick(ctx);
            gallery(ctx);
            shortcuts(ctx);
            self.pack_modal(ctx);
            self.update_modal(ctx);
            self.history_modal(ctx);
            self.source_modal(ctx);
            self.search_modal(ctx);
            self.ring_toasts(ctx);
            self.tones(ctx);
            self.dialog(ctx);
            self.add_account_modal(ctx);
            self.logout_modal(ctx);
            self.new_section_modal(ctx);
            // What pills were drawn without this frame: textures we have go in next frame, the
            // rest is asked of the SDK (which fetches each thing once).
            anim_always(self.layout.autoplay);
            for (key, source, max) in anim_wants() {
                self.send(Cmd::Anim(key, source, max));
            }
            for w in pill_wants() {
                match w {
                    Want::Avatar(u) => match self.tex(ctx, &u) {
                        Some(t) => {
                            pill_tex(u, t);
                            ctx.request_repaint();
                        }
                        None => self.send(Cmd::Avatar(u.into())),
                    },
                    Want::Emote(u) => match self.tex(ctx, &format!("e:{u}")) {
                        Some(t) => {
                            pill_tex(format!("e:{u}"), t);
                            ctx.request_repaint();
                        }
                        None => self.send(Cmd::Emote(u.into())),
                    },
                    Want::User(u) => {
                        if let (Some(room), Ok(u)) = (
                            self.selected.clone(),
                            matrix_sdk::ruma::OwnedUserId::try_from(u),
                        ) {
                            self.send(Cmd::Profile(room, u));
                        }
                    }
                    Want::Sender(room, event) => {
                        if let Some(r) = self.rooms.iter().find(|r| {
                            r.id.as_str() == room || r.alias.as_deref() == Some(room.as_str())
                        }) {
                            self.send(Cmd::Sender(r.id.clone(), event));
                        }
                    }
                }
            }
            // Where a dragged file can be dropped: the room, and (with one open) its thread, each
            // outlined and named. ponytail: the OS sends no pointer positions during a
            // drag, so the one under the pointer cannot be lit alone.
            if hovering && self.selected.is_some() {
                let (all, p) = (
                    ctx.content_rect(),
                    ctx.layer_painter(egui::LayerId::new(
                        egui::Order::Foreground,
                        egui::Id::unique("drop zones"),
                    )),
                );
                let edge = all.right() - self.layout.right.unwrap_or(260.0);
                let zones = if self.panel == Panel::Thread {
                    vec![
                        (all.with_max_x(edge), tr("Drop to send to the room")),
                        (all.with_min_x(edge), tr("Drop to send in the thread")),
                    ]
                } else {
                    vec![(all, tr("Drop to send to the room"))]
                };
                for (zone, label) in zones {
                    p.rect_stroke(
                        zone.shrink(SPACE_0_5X),
                        6.0,
                        Stroke::new(3.0, c(ACCENT)),
                        egui::StrokeKind::Inside,
                    );
                    let text = p.layout_no_wrap(
                        label.to_owned(),
                        FontId::proportional(FONT_SIZE_BODY_SM),
                        Color32::WHITE,
                    );
                    let pill = Rect::from_center_size(
                        zone.center(),
                        text.size() + Vec2::new(SPACE_6X, SPACE_3X),
                    );
                    p.rect_filled(pill, pill.height() / 2.0, c(ACCENT));
                    p.galley(
                        pill.center() - text.size() / 2.0,
                        text,
                        Color32::PLACEHOLDER,
                    );
                }
            }
            self.lightbox(ctx);
            self.switcher(ctx);
            self.verify_modal(ctx);
        } else if self.restoring {
            self.main(ui); // empty skeleton in the saved layout
        } else {
            // Smoke test: MASER_PIGEONHOLE="@user:domain daemon group [found] [mls]" logs in
            // on a mixnet (a build with the pigeonhole feature); without mls its rooms are
            // groups of their own.
            if let Ok(how) = crate::env::var("MASER_PIGEONHOLE")
                && let [user, daemon, group, found @ ..] =
                    how.split_whitespace().collect::<Vec<_>>().as_slice()
            {
                unsafe { crate::env::remove_var("MASER_PIGEONHOLE") };
                self.hadron.login.pigeonhole = Some(transport::Pigeonhole {
                    daemon: daemon.to_string(),
                    group: group.to_string(),
                    found: found.contains(&"found"),
                    rooms: !found.contains(&"mls"),
                });
                self.user = user.to_string();
                self.password_login();
            }
            // Smoke test: MASER_LOGIN="user:password" logs in from the login page, at MASER_HS.
            if let Ok(up) = crate::env::var("MASER_LOGIN")
                && let Some((u, p)) = up.split_once(':')
            {
                unsafe { crate::env::remove_var("MASER_LOGIN") };
                (self.user, self.pass) = (u.to_owned(), p.to_owned());
                self.password_login();
            }
            egui::CentralPanel::default().show(ui, |ui| self.login(ui));
        }
        self.persist(ctx);
        if let Some((path, t0, wait)) = &self.shot {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
            if t0.elapsed().as_secs_f64() > *wait {
                // MASER_SHOTS=n: a series `path.1.png … path.n.png` 100 ms apart, then exit.
                let series: u32 = crate::env::var("MASER_SHOTS")
                    .ok()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(1);
                let n = self.shot_n + 1;
                self.shot_n = n;
                let file = if series > 1 {
                    format!("{path}.{n}.png")
                } else {
                    path.clone()
                };
                self.shot = if n < series {
                    Some((path.clone(), crate::Instant::now(), 0.1))
                } else {
                    None
                };
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
                    egui::ScreenshotCallback::new(move |img| {
                        let [w, h] = img.size;
                        let _ =
                            image::RgbaImage::from_raw(w as u32, h as u32, img.as_raw().to_vec())
                                .map(|im| im.save(file));
                        if n >= series {
                            std::process::exit(0);
                        }
                    }),
                ));
            }
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        focus_ring(ctx);
    }
}
