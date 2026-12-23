//! What can be done to a message: the right-click menu, removal, the edit history and following
//! Matrix permalinks.

use super::*;

/// `--cpd-color-text-critical-primary`: destructive actions.

/// One of the app's settings.
#[derive(Clone, Copy, PartialEq)]
enum Setting {
    Theme,
    Autoplay,
    Language,
    ListStyle,
    MentionsFirst,
    NotifsFirst,
    SortBy,
    Pills,
    Combined,
    AllSpaces,
    Sfu,
    Emoji,
    Transport,
    About,
    Report,
}

/// The settings dialog's tabs.
const SETTINGS_TABS: [&str; 6] = [
    "Appearance",
    "Room list",
    "Calls",
    "Emoji",
    "Transport",
    "About",
];
/// The height of what is under them.
const SETTINGS_HEIGHT: f32 = SPACE_64X;
/// Every setting: the tab it is under, and the text it shows (in English), which is what the
/// search field finds it by and marks.
// ponytail: these repeat the literals in `setting`; a setting drawn into a list would end that.
// Buttons, the language chosen and the version are shown but not searched.
const SETTINGS: [(usize, Setting, &[&str]); 15] = [
    (0, Setting::Theme, &["Theme", "Dark", "Light"]),
    (
        0,
        Setting::Autoplay,
        &[
            "Always play animated images",
            "Otherwise they play while pointed at.",
        ],
    ),
    (0, Setting::Language, &["Language"]),
    (
        1,
        Setting::ListStyle,
        &[
            "Layout",
            "One list, with sections that resize",
            "Sections that each scroll, with lines between them",
            "One list, with whole sections",
            "AndyB roomlist: what is unread, most pressing first, then the rest",
        ],
    ),
    (
        1,
        Setting::MentionsFirst,
        &[
            "Mentions first",
            "Rooms you are mentioned in come first in each section.",
        ],
    ),
    (
        1,
        Setting::NotifsFirst,
        &[
            "Notifications first",
            "Rooms with notifications come first in each section.",
        ],
    ),
    (
        1,
        Setting::SortBy,
        &["Then order rooms by", "Most recent", "Name"],
    ),
    (
        1,
        Setting::Pills,
        &[
            "Filter pills",
            "Unread, People, Rooms and Mentions, over the list.",
        ],
    ),
    (1, Setting::Combined, &["People and rooms in one section"]),
    (
        1,
        Setting::AllSpaces,
        &[
            "Show all spaces",
            "Otherwise the space panel shows only those with something unread.",
        ],
    ),
    (
        2,
        Setting::Sfu,
        &[
            "SFU",
            "The server your side of a call publishes on (host:port). Used from the next \
             call.",
        ],
    ),
    (
        3,
        Setting::Emoji,
        &[
            "Custom emoji",
            "Yours, for every room. A room's own are in its settings.",
        ],
    ),
    (
        4,
        Setting::Transport,
        &[
            "Hadron rooms are encrypted with MLS and held by their members' devices, not by a \
             server. This is what carries each account's.",
            "Invisible chats (Hadron)",
            "Direct route between devices (iroh)",
            "Set up recovery",
            "Admit a device",
        ],
    ),
    (5, Setting::About, &["maser", "Check for updates"]),
    (
        5,
        Setting::Report,
        &[
            "Report a problem",
            "What went wrong?",
            "Send report",
            "Sends what you write here and this app's logs to Element. The logs name your \
             accounts, devices and rooms.",
        ],
    ),
];

/// Whether every one of `words` (lower case) is somewhere in `texts`.
fn found<'a>(words: &[String], texts: impl Iterator<Item = &'a str>) -> bool {
    let texts: Vec<String> = texts.map(str::to_lowercase).collect();
    words
        .iter()
        .all(|w| texts.iter().any(|t| t.contains(w.as_str())))
}

#[test]
fn settings_are_found_by_what_they_show() {
    let shown = |n: usize| SETTINGS[n].2.iter().copied();
    assert!(found(&["dark".into(), "theme".into()], shown(0)));
    // (Not by words that are not on screen.)
    assert!(!found(&["gif".into()], shown(1)));
    assert!(!found(&["dark".into(), "gif".into()], shown(0)));
}

impl Maser {
    /// The menu opened by right-clicking a message. Called before the timeline is laid out, so
    /// the click that opens it is over by the time the popup looks for one to close on.
    pub(crate) fn message_menu(&mut self, ctx: &egui::Context) {
        let Some((id, pos)) = self.menu.clone() else {
            return;
        };
        let (Some(room), Some(i)) = (
            self.selected.clone(),
            self.items.iter().find(|i| i.id == id).cloned(),
        ) else {
            self.menu = None;
            return;
        };
        let media = match &i.kind {
            Kind::Msg { media: Some(m), .. } => Some(m.clone()),
            _ => None,
        };
        let mut open = true;
        let menu = egui::Id::unique("message menu");
        let anim = crate::roomlist::instant(ctx, menu);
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
            // One that failed to send is not on the server: it can be sent again, or dropped.
            if !i.remote() {
                menu_focus(ui);
                if ui.button(tr("Retry")).clicked() {
                    self.send(Cmd::Retry(room.clone(), Some(id.clone())));
                }
                if ui
                    .button(RichText::new(tr("Remove")).color(c(CRITICAL)))
                    .clicked()
                {
                    self.send(Cmd::Redact(room.clone(), id.clone()));
                }
                return;
            }
            ui.horizontal(|ui| {
                // (Not rows of the menu: small rounded buttons, inset as the rows' text is.)
                ui.add_space(SPACE_3X);
                ui.spacing_mut().button_padding = Vec2::splat(SPACE_1X);
                ui.visuals_mut().widgets.hovered.corner_radius = RADIUS.into();
                ui.visuals_mut().widgets.active.corner_radius = RADIUS.into();
                for key in crate::emoji::quick(&self.recent, QUICK_REACTIONS.len()) {
                    let picked = if key.starts_with("mxc://") {
                        self.emoji_cell(ui, &key, 26.0)
                    } else {
                        ui.button(
                            Text::plain(&key, FONT_SIZE_HEADING_SM, ui.visuals().text_color()).job,
                        )
                        .clicked()
                    };
                    if picked {
                        self.used_emoji(&key);
                        self.send(Cmd::React(room.clone(), id.clone(), key));
                    }
                }
                // Any other: the picker, where this menu was.
                if ui
                    .button(RichText::new("…").size(FONT_SIZE_HEADING_SM))
                    .on_hover_text(tr("More emoji"))
                    .clicked()
                {
                    self.emoji = Some((Some(id.clone()), pos));
                }
                ui.add_space(SPACE_3X);
            });
            ui.separator();
            menu_focus(ui);
            if matches!(i.kind, Kind::Msg { removed: false, .. })
                && ui.button(tr("Forward")).clicked()
            {
                self.start_forward(&id);
            }
            if ui.button(tr("Reply")).clicked() {
                self.start_reply(&i);
            }
            if !self.in_thread && ui.button(tr("Reply in thread")).clicked() {
                self.open_thread(id.clone());
            }
            if i.editable && ui.button(tr("Edit")).clicked() {
                self.start_edit(&i);
            }
            // (The link the menu was opened on, if it was on one: text.rs notes it.)
            if let Some((url, _)) = ui
                .data(|d| d.get_temp::<(String, egui::Pos2)>(egui::Id::unique("menu link")))
                .filter(|l| l.1 == pos)
                && ui.button(tr("Copy link address")).clicked()
            {
                ui.ctx().copy_text(url);
            }
            if ui.button(tr("Copy link to message")).clicked() {
                self.send(Cmd::Link(room.clone(), id.clone()));
            }
            let text = matches!(
                &i.kind,
                Kind::Msg {
                    media: None,
                    loc: None,
                    removed: false,
                    ..
                }
            );
            if crate::translate::AVAILABLE && text && ui.button(tr("Translate from…")).clicked() {
                self.auto.pick = Some((id.clone(), pos));
            }
            if ui.button(tr("View source")).clicked() {
                self.view_source(room.clone(), id.clone());
            }
            if let Some(m) = &media
                && ui.button(tr("Download")).clicked()
            {
                self.download(m);
            }
            if (i.own || self.can_redact)
                && ui
                    .button(RichText::new(tr("Remove")).color(c(CRITICAL)))
                    .clicked()
            {
                self.removing = Some(id.clone());
            }
        });
        ctx.global_style_mut(|s| s.animation_time = anim);
        if !open {
            self.menu = None;
        }
        if !open {
            menu_closed(ctx);
        }
    }

    pub(crate) fn view_source(&mut self, room: OwnedRoomId, id: String) {
        self.source = Some((id.clone(), None));
        self.send(Cmd::Source(room, id));
    }

    /// An event's JSON as the SDK holds it (decrypted, for an encrypted room).
    pub(crate) fn source_modal(&mut self, ctx: &egui::Context) {
        let Some((id, json)) = self.source.clone() else {
            return;
        };
        let mut close = false;
        let resp = dialog(egui::Id::unique("source"), ctx).show(ctx, |ui| {
            ui.set_width(WIDE);
            ui.label(bold(tr("Event source")).size(FONT_SIZE_HEADING_SM));
            ui.label(
                RichText::new(&id)
                    .size(FONT_SIZE_BODY_SM)
                    .color(c(TEXT_SECONDARY)),
            );
            ui.add_space(SPACE_2X);
            match &json {
                None => {
                    ui.spinner();
                }
                Some(j) => {
                    egui::ScrollArea::vertical()
                        .max_height(420.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.add(
                                Label::new(RichText::new(j).monospace().size(FONT_SIZE_BODY_SM))
                                    .wrap(),
                            )
                        });
                }
            }
            buttons(ui, |ui| {
                if ui.add(action(tr("Close"), Act::Secondary)).clicked() {
                    close = true;
                }
                if let Some(j) = &json
                    && ui.add(action(tr("Copy"), Act::Secondary)).clicked()
                {
                    ui.ctx().copy_text(j.clone());
                }
            });
        });
        if close || resp.should_close() {
            self.source = None;
        }
    }

    /// Ask where to save an attachment, then fetch it there.
    pub(crate) fn download(&mut self, m: &Media) {
        let name: String = m
            .name
            .chars()
            .filter(|c| !matches!(c, '/' | '\\'))
            .collect();
        if let Some(path) = files::save_as(&name) {
            self.send(Cmd::Save(m.source.clone(), path));
        }
    }

    /// The app's settings: a tab for each group of them, or (with something in the search field)
    /// every one that matches, under the name of the tab it is in.
    pub(crate) fn settings_modal(&mut self, ctx: &egui::Context) {
        if !self.settings {
            return;
        }
        let (mut close, mut pack) = (false, false);
        let resp = dialog(egui::Id::unique("settings"), ctx).show(ctx, |ui| {
            ui.set_width(WIDE);
            ui.label(bold(tr("Settings")).size(FONT_SIZE_HEADING_SM));
            ui.add_space(SPACE_4X);
            let (mut tab, mut q) = std::mem::take(&mut self.settings_at);
            let icon = self.icon(ctx, "search");
            let input = egui::Id::unique("settings search");
            let field = search(ui, input, icon, &mut q, tr("Search settings"));
            if unclaimed(ctx) {
                field.request_focus();
            }
            let words: Vec<String> = q.split_whitespace().map(str::to_lowercase).collect();
            // (Tabs are of no use to a search: what it finds is from any of them. The list takes
            // their room, so the dialog stays the size it was.)
            let (bar, top) = (egui::Id::unique("settings tabs"), ui.cursor().top());
            let mut list = SETTINGS_HEIGHT;
            if words.is_empty() {
                let mut current = Some(tab);
                tabs(ui, &SETTINGS_TABS.map(tr), &mut current);
                tab = current.unwrap_or(tab);
                ui.data_mut(|d| d.insert_temp(bar, ui.cursor().top() - top));
            } else {
                list += ui.data(|d| d.get_temp::<f32>(bar)).unwrap_or(0.0);
            }
            ui.add_space(SPACE_5X);
            // (As tall whatever is in it: the dialog does not jump about between tabs.)
            mark(&words);
            egui::ScrollArea::vertical()
                .max_height(list)
                .auto_shrink(false)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = SPACE_2X;
                    let mut last = None;
                    for (at, setting, shown) in SETTINGS {
                        let name = tr(SETTINGS_TABS[at]);
                        let hit = match words.is_empty() {
                            true => at == tab,
                            false => found(&words, shown.iter().map(|s| tr(s)).chain([name])),
                        };
                        if !hit {
                            continue;
                        }
                        if last.is_some() {
                            ui.add_space(SPACE_3X);
                        }
                        if !words.is_empty() && last != Some(at) {
                            let mut job = marked(name, FONT_SIZE_BODY_MD, TEXT_SECONDARY);
                            for s in &mut job.sections {
                                s.format.font_id.family = bold_family();
                            }
                            ui.label(job);
                        }
                        last = Some(at);
                        self.setting(ui, setting, &mut pack);
                    }
                    if last.is_none() {
                        help(ui, tr("No settings match."));
                    }
                });
            mark(&[]);
            self.settings_at = (tab, q);
            buttons(ui, |ui| {
                close = ui.add(action(tr("Close"), Act::Secondary)).clicked()
            });
        });
        if pack {
            self.settings = false;
            self.edit_pack(None);
        }
        if close || resp.should_close() {
            self.settings = false;
        }
    }

    /// One of the app's settings, as it is in the settings dialog.
    /// What carries each account's hadron rooms, and what there is to do about it: a direct
    /// route on or off, recovery (a user's devices share one place in a room, which goes into
    /// none until recovery is set up), and on a mixnet, who is let into the group.
    fn transports(&mut self, ui: &mut egui::Ui) {
        use transport::{IROH, route};
        help(
            ui,
            tr(
                "Hadron rooms are encrypted with MLS and held by their members' devices, not by \
                 a server. This is what carries each account's.",
            ),
        );
        let code = |ui: &mut egui::Ui, text: &str| {
            ui.add(egui::Label::new(RichText::new(text).monospace()).selectable(true));
        };
        for n in 0..self.accounts.len() {
            let a = self.accounts[n].clone();
            ui.push_id(n, |ui| {
                ui.add_space(SPACE_3X);
                field_label(ui, a.user.as_str());
                match &a.transport.pigeonhole {
                    Some(p) => help(
                        ui,
                        &(tf!(
                            "Katzenpost Pigeonhole: the group {group}, through the client daemon \
                             at {daemon}. No homeserver.",
                            group = p.group,
                            daemon = p.daemon
                        ) + match p.rooms {
                            true => tr(" Each room is a group of its own (no MLS)."),
                            false => "",
                        }),
                    ),
                    None => help(
                        ui,
                        &tf!("Matrix: to-device messages through {hs}.", hs = a.hs),
                    ),
                }
                if let Some(theirs) = self.hadron.foreign.get(&a.user) {
                    ui.label(
                        RichText::new(transport::mismatch(theirs))
                            .size(FONT_SIZE_BODY_SM)
                            .color(c(CRITICAL)),
                    );
                }
                // (An account with no homeserver has nothing but hadron.)
                if a.transport.pigeonhole.is_none() {
                    let mut on = a.transport.hadron;
                    if transport::hadron(ui, &mut on) {
                        self.accounts[n].transport.hadron = on;
                        self.send(Cmd::SetHadron(a.user.clone(), on));
                    }
                    if !on {
                        return;
                    }
                }
                match self.hadron.unready.get(&a.user) {
                    Some(true) => {
                        help(
                            ui,
                            tr(
                                "This device has not taken up this account's invisible chats. \
                                 Enter the account's recovery key:",
                            ),
                        );
                        ui.add(
                            TextEdit::singleline(&mut self.hadron.key)
                                .margin(INPUT)
                                .hint_text(tr("Recovery key"))
                                .desired_width(f32::INFINITY),
                        );
                        if ui.add(action(tr("Recover"), Act::Secondary)).clicked()
                            && !self.hadron.key.trim().is_empty()
                        {
                            let key = std::mem::take(&mut self.hadron.key);
                            self.hadron.took = tr("Recovering…").into();
                            self.send(Cmd::TakeUp(a.user.clone(), key.trim().to_owned()));
                        }
                        help(ui, &self.hadron.took);
                    }
                    Some(false) => help(
                        ui,
                        tr("Invisible chats need this account's recovery set up first (below)."),
                    ),
                    None => {}
                }
                let mut iroh = a.transport.iroh;
                if IROH && route(ui, &mut iroh) {
                    self.accounts[n].transport.iroh = iroh;
                    self.send(Cmd::SetIroh(a.user.clone(), iroh));
                }
                if IROH && iroh != transport::Iroh::Off {
                    help(
                        ui,
                        tr(
                            "The members of this account's rooms learn this device's address. A \
                             change takes effect when maser next starts.",
                        ),
                    );
                }
                match (self.hadron.vouchers.get(&a.user), &a.transport.pigeonhole) {
                    (Some(None), _) => help(ui, tr("Asking the mixnet for a place in the group…")),
                    (Some(Some(voucher)), _) => {
                        help(
                            ui,
                            tr(
                                "Waiting for a place in the group. Give this code to someone in \
                                 it:",
                            ),
                        );
                        code(ui, voucher);
                    }
                    (None, Some(_)) => {
                        field_label(ui, tr("Admit a device"));
                        ui.add(
                            TextEdit::singleline(&mut self.hadron.admit)
                                .margin(INPUT)
                                .hint_text(tr("The code it was shown"))
                                .desired_width(f32::INFINITY),
                        );
                        if ui.add(action(tr("Admit"), Act::Secondary)).clicked()
                            && !self.hadron.admit.trim().is_empty()
                        {
                            let code = std::mem::take(&mut self.hadron.admit);
                            self.hadron.admitted.clear();
                            self.send(Cmd::Admit(a.user.clone(), code));
                        }
                        help(ui, &self.hadron.admitted);
                    }
                    (None, None) => {}
                }
                let rooms = a.transport.pigeonhole.as_ref().is_some_and(|p| p.rooms);
                if rooms {
                    field_label(ui, tr("Contacts"));
                    help(
                        ui,
                        tr(
                            "People meet by a code one hands the other: show yours, or add \
                             theirs. Then either can invite the other to rooms.",
                        ),
                    );
                    if ui.add(action(tr("Show a code"), Act::Secondary)).clicked() {
                        self.hadron.codes.remove(&a.user);
                        self.send(Cmd::Contact(a.user.clone(), None));
                    }
                    match self.hadron.codes.get(&a.user) {
                        Some(Ok(c)) => code(ui, c),
                        Some(Err(e)) => help(ui, e),
                        None => {}
                    }
                    ui.add(
                        TextEdit::singleline(&mut self.hadron.contact)
                            .margin(INPUT)
                            .hint_text(tr("The code they were shown"))
                            .desired_width(f32::INFINITY),
                    );
                    if ui.add(action(tr("Add"), Act::Secondary)).clicked()
                        && !self.hadron.contact.trim().is_empty()
                    {
                        let code = std::mem::take(&mut self.hadron.contact);
                        self.hadron.contacted.clear();
                        self.send(Cmd::Contact(a.user.clone(), Some(code)));
                    }
                    help(ui, &self.hadron.contacted);
                }
                // (Rooms with no MLS have no leaf to recover.)
                if !rooms
                    && ui
                        .add(action(tr("Set up recovery"), Act::Secondary))
                        .clicked()
                {
                    self.hadron.keys.remove(&a.user);
                    self.send(Cmd::SetUp(a.user.clone()));
                }
                match self.hadron.keys.get(&a.user) {
                    Some(Ok(key)) => {
                        help(
                            ui,
                            tr(
                                "The recovery key: what another device of this account is let in \
                                 with. Keep it somewhere safe.",
                            ),
                        );
                        code(ui, key);
                    }
                    Some(Err(e)) => help(ui, e),
                    None => {}
                }
                // (Below the fold of a list that has more than one account's: brought into view.)
                if self.hadron.fresh.as_ref() == Some(&a.user) {
                    self.hadron.fresh = None;
                    ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
                }
            });
        }
    }

    fn setting(&mut self, ui: &mut egui::Ui, setting: Setting, pack: &mut bool) {
        // (AndyB's list is an order of its own: how the others are sorted is not its business.)
        let sorted = self.layout.list != ListStyle::AndyB;
        match setting {
            Setting::Theme => {
                field_label(ui, tr("Theme"));
                let mut light = self.layout.light;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = SPACE_6X;
                    radio(ui, &mut light, false, tr("Dark"));
                    radio(ui, &mut light, true, tr("Light"));
                });
                if light != self.layout.light {
                    self.layout.light = light;
                    apply_theme(ui.ctx(), light);
                }
            }
            Setting::Language => {
                field_label(ui, tr("Language"));
                let mut lang = self.layout.lang.clone();
                let named = [
                    ("", tr("System")),
                    ("en", "English"),
                    ("fr", "Français"),
                    ("de", "Deutsch"),
                ];
                let current = named.iter().find(|(code, _)| *code == lang);
                egui::ComboBox::from_id_salt("language")
                    .selected_text(current.map_or("", |(_, name)| name))
                    .show_ui(ui, |ui| {
                        for (code, name) in named {
                            ui.selectable_value(&mut lang, code.to_owned(), name);
                        }
                    });
                if lang != self.layout.lang {
                    i18n::set_lang(&lang);
                    self.layout.lang = lang;
                    self.send(Cmd::Retranslate);
                }
            }
            Setting::Autoplay => {
                toggle(
                    ui,
                    &mut self.layout.autoplay,
                    tr("Always play animated images"),
                    tr("Otherwise they play while pointed at."),
                );
            }
            Setting::ListStyle => {
                field_label(ui, tr("Layout"));
                for (style, label) in [
                    (
                        ListStyle::Resizable,
                        tr("One list, with sections that resize"),
                    ),
                    (
                        ListStyle::Scrolling,
                        tr("Sections that each scroll, with lines between them"),
                    ),
                    (ListStyle::Whole, tr("One list, with whole sections")),
                    (
                        ListStyle::AndyB,
                        tr("AndyB roomlist: what is unread, most pressing first, then the rest"),
                    ),
                ] {
                    radio(ui, &mut self.layout.list, style, label);
                }
            }
            Setting::MentionsFirst | Setting::NotifsFirst => {
                ui.add_enabled_ui(sorted, |ui| {
                    let (among, label) = match setting {
                        Setting::MentionsFirst => {
                            (&mut self.layout.mentions_among, tr("Mentions first"))
                        }
                        _ => (&mut self.layout.notifs_among, tr("Notifications first")),
                    };
                    let mut first = !*among;
                    let what = if setting == Setting::MentionsFirst {
                        tr("Rooms you are mentioned in come first in each section.")
                    } else {
                        tr("Rooms with notifications come first in each section.")
                    };
                    if toggle(ui, &mut first, label, what).clicked() {
                        *among = !first;
                        self.order_rooms();
                    }
                })
                .inner
            }
            Setting::SortBy => {
                ui.add_enabled_ui(sorted, |ui| {
                    field_label(ui, tr("Then order rooms by"));
                    let was = self.layout.by_name;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = SPACE_6X;
                        radio(ui, &mut self.layout.by_name, false, tr("Most recent"));
                        radio(ui, &mut self.layout.by_name, true, tr("Name"));
                    });
                    if self.layout.by_name != was {
                        self.order_rooms();
                    }
                })
                .inner
            }
            Setting::Pills => {
                toggle(
                    ui,
                    &mut self.layout.pills,
                    tr("Filter pills"),
                    tr("Unread, People, Rooms and Mentions, over the list."),
                );
            }
            Setting::Combined => {
                toggle(
                    ui,
                    &mut self.layout.combined,
                    tr("People and rooms in one section"),
                    "",
                );
            }
            Setting::AllSpaces => {
                toggle(
                    ui,
                    &mut self.layout.all_spaces,
                    tr("Show all spaces"),
                    tr("Otherwise the space panel shows only those with something unread."),
                );
            }
            Setting::Sfu if crate::rtc::calls().is_none() => {
                help(ui, tr("This build has no calls."));
            }
            Setting::Sfu => {
                field_label(ui, "SFU");
                ui.add(
                    egui::TextEdit::singleline(&mut self.layout.sfu)
                        .hint_text(crate::rtc::calls().map_or("", |c| c.sfu))
                        .margin(INPUT)
                        .desired_width(f32::INFINITY),
                );
                help(
                    ui,
                    tr(
                        "The server your side of a call publishes on (host:port). Used from \
                         the next call.",
                    ),
                );
            }
            Setting::Emoji => {
                field_label(ui, tr("Custom emoji"));
                help(
                    ui,
                    tr("Yours, for every room. A room's own are in its settings."),
                );
                *pack |= ui
                    .add(action(tr("Edit my emoji…"), Act::Secondary))
                    .clicked();
            }
            Setting::Transport => self.transports(ui),
            Setting::Report => {
                field_label(ui, tr("Report a problem"));
                ui.add(
                    TextEdit::multiline(&mut self.report.0)
                        .hint_text(tr("What went wrong?"))
                        .margin(INPUT)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY),
                );
                help(
                    ui,
                    tr(
                        "Sends what you write here and this app's logs to Element. The logs \
                         name your accounts, devices and rooms.",
                    ),
                );
                let ready = !self.report.0.trim().is_empty();
                if ui
                    .add_enabled(ready, action(tr("Send report"), Act::Secondary))
                    .clicked()
                {
                    self.send(Cmd::Report(self.report.0.clone()));
                    self.report.1 = tr("Sending…").into();
                }
                help(ui, &self.report.1);
            }
            Setting::About => {
                field_label(ui, &format!("maser {}", crate::update::VERSION));
                // (A build that updates itself, a release run from the app bundle, then offers
                // what it finds; others say that there is one, with its page.)
                if cfg!(not(target_arch = "wasm32")) {
                    help(ui, &self.update_status);
                    if let Some(url) = &self.update_notes {
                        ui.hyperlink_to(tr("What's new"), url);
                    }
                    // Asked for: one declined with "Later" is offered again.
                    if ui
                        .add(action(tr("Check for updates"), Act::Secondary))
                        .clicked()
                    {
                        self.update_skipped = None;
                        self.update_status = tr("Checking…").into();
                        self.update_notes = None;
                        crate::update::check();
                    }
                }
            }
        }
    }

    /// Removal cannot be undone, so it is confirmed.
    pub(crate) fn remove_modal(&mut self, ctx: &egui::Context) {
        let Some(id) = self.removing.clone() else {
            return;
        };
        let mut choice = None;
        let resp = dialog(egui::Id::unique("remove"), ctx).show(ctx, |ui| {
            ui.set_width(NARROW);
            ui.label(bold(tr("Remove this message?")).size(FONT_SIZE_HEADING_SM));
            ui.add_space(SPACE_1X);
            ui.label(
                RichText::new(tr("It is removed for everyone, and this cannot be undone."))
                    .color(c(TEXT_SECONDARY)),
            );
            buttons(ui, |ui| {
                // Remove has the keyboard (Enter does it) unless Cancel was tabbed to.
                if confirmed(ui.add(action(tr("Remove"), Act::Destructive))) {
                    choice = Some(true);
                }
                if ui.add(action(tr("Cancel"), Act::Secondary)).clicked() {
                    choice = Some(false);
                }
            });
        });
        if choice == Some(true)
            && let Some(room) = self.selected.clone()
        {
            self.send(Cmd::Redact(room, id));
        }
        if choice.is_some() || resp.should_close() {
            self.removing = None;
        }
    }

    /// Kicking or banning someone asks why first.
    pub(crate) fn moderate_modal(&mut self, ctx: &egui::Context) {
        let Some((ban, user, mut reason)) = self.moderate.clone() else {
            return;
        };
        let mut choice = None;
        let resp = dialog(egui::Id::unique("moderate"), ctx).show(ctx, |ui| {
            ui.set_width(NARROW);
            ui.label(
                bold(if ban {
                    tf!("Ban {user}?", user)
                } else {
                    tf!("Remove {user}?", user)
                })
                .size(FONT_SIZE_HEADING_SM),
            );
            ui.add_space(SPACE_1X);
            ui.label(
                RichText::new(if ban {
                    tr("They are removed from the room and cannot come back until unbanned.")
                } else {
                    tr("They are removed from the room, and can rejoin if it lets them.")
                })
                .color(c(TEXT_SECONDARY)),
            );
            ui.add_space(SPACE_2X);
            let edit = ui.add(
                TextEdit::singleline(&mut reason)
                    .margin(INPUT)
                    .hint_text(tr("Reason (optional)"))
                    .desired_width(f32::INFINITY),
            );
            if unclaimed(ui.ctx()) {
                edit.request_focus();
            }
            buttons(ui, |ui| {
                if confirmed(ui.add(action(
                    tr(if ban { "Ban" } else { "Remove from room" }),
                    Act::Destructive,
                ))) {
                    choice = Some(true);
                }
                if ui.add(action(tr("Cancel"), Act::Secondary)).clicked() {
                    choice = Some(false);
                }
            });
        });
        if choice == Some(true)
            && let Some(room) = self.selected.clone()
        {
            self.dialog_err = None;
            self.send(Cmd::Rooms(RoomCmd::Remove(
                room,
                user.clone(),
                ban,
                reason.clone(),
            )));
        }
        self.moderate = if choice.is_some() || resp.should_close() {
            None
        } else {
            Some((ban, user, reason))
        };
    }

    /// Every version of an edited message, newest first, each as a diff against the one before.
    pub(crate) fn history_modal(&mut self, ctx: &egui::Context) {
        let Some((_, versions)) = self.history.clone() else {
            return;
        };
        let resp = dialog(egui::Id::unique("history"), ctx).show(ctx, |ui| {
            ui.set_width(MEDIUM);
            ui.label(bold(tr("Message edits")).size(FONT_SIZE_HEADING_SM));
            ui.add_space(SPACE_3X);
            match &versions {
                None => {
                    ui.spinner();
                }
                Some(v) if v.len() < 2 => {
                    ui.label(
                        RichText::new(tr("No earlier versions were found."))
                            .color(c(TEXT_SECONDARY)),
                    );
                }
                Some(v) => {
                    egui::ScrollArea::vertical()
                        .max_height(420.0)
                        .show(ui, |ui| {
                            for n in (0..v.len()).rev() {
                                let (ts, body) = &v[n];
                                ui.label(
                                    RichText::new(format!(
                                        "{} · {} {}",
                                        if n == 0 { tr("Original") } else { tr("Edited") },
                                        day_of(*ts).1,
                                        clock(*ts)
                                    ))
                                    .size(FONT_SIZE_BODY_SM)
                                    .color(c(TEXT_SECONDARY)),
                                );
                                let mut job = if n == 0 {
                                    Text::plain(body, BODY, c(TEXT_PRIMARY)).job
                                } else {
                                    diff_job(&v[n - 1].1, body, BODY)
                                };
                                job.wrap.max_width = ui.available_width();
                                ui.label(job);
                                ui.add_space(SPACE_3X);
                            }
                        });
                }
            }
            buttons(ui, |ui| {
                ui.add(action(tr("Close"), Act::Secondary)).clicked()
            })
        });
        if resp.inner || resp.should_close() {
            self.history = None;
        }
    }

    /// A link was clicked: one of ours (a message's edit history), a Matrix permalink into a
    /// room we are in, or something for the browser.
    pub(crate) fn follow(&mut self, url: &str) {
        if let Some(id) = url.strip_prefix("maser:edits/") {
            if let Some(room) = self.selected.clone() {
                self.history = Some((id.to_owned(), None));
                self.send(Cmd::History(room, id.to_owned()));
            }
        } else if let Some(id) = url.strip_prefix("maser:original/") {
            self.translated.remove(id.split('#').next().unwrap_or(id));
        } else if url == "maser:fold" {
            // (A run of state changes opened out or put back: the timeline did that where it was
            // clicked.)
        } else if !self.navigate(url) {
            open_external(url);
        }
    }

    /// Open the room (and scroll to the event) a `matrix:` URI or matrix.to URL names; false
    /// when it is not one or we are not in that room.
    fn navigate(&mut self, url: &str) -> bool {
        use matrix_sdk::ruma::{MatrixToUri, MatrixUri, matrix_uri::MatrixId};
        let Ok(id) = MatrixUri::parse(url)
            .map(|u| u.id().clone())
            .or_else(|_| MatrixToUri::parse(url).map(|u| u.id().clone()))
        else {
            return false;
        };
        let (room, event) = match &id {
            MatrixId::Room(r) => (r.to_string(), None),
            MatrixId::RoomAlias(a) => (a.to_string(), None),
            MatrixId::Event(r, e) => (r.to_string(), Some(e.to_string())),
            // A person: their profile in the right panel (of the open room).
            MatrixId::User(u) => {
                let Some(room) = self.selected.clone() else {
                    return false;
                };
                let known = self.members.iter().find(|m| m.id == u.as_str()).cloned();
                self.panel = Panel::Member(known.unwrap_or_else(|| Member {
                    id: u.to_string(),
                    name: u.localpart().to_owned(),
                    avatar: None,
                    resolved: false,
                }));
                self.send(Cmd::Profile(room, u.clone()));
                return true;
            }
            _ => return false,
        };
        let Some(room) = self
            .rooms
            .iter()
            .find(|r| r.id.as_str() == room || r.alias.as_deref() == Some(room.as_str()))
            .map(|r| r.id.clone())
        else {
            return false;
        };
        self.open(room);
        self.goto = event.map(|id| Goto {
            id,
            pages: 0,
            settle: 3,
        });
        true
    }
}

/// Is this a link `Maser::follow` should see before the browser does?
pub(crate) fn is_internal_link(url: &str) -> bool {
    url.starts_with("maser:") || url.starts_with("matrix:") || url.starts_with("https://matrix.to/")
}
