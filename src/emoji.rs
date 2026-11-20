//! Emoji: the picker (for reactions and the composer) and custom emoji from MSC2545 image packs.

use super::*;

/// Image packs' emoji: each pack's name and its (shortcode, mxc URI)s.
pub(crate) type Packs = Vec<(String, Vec<(String, String)>)>;

/// An MSC2545 pack event's content as its emoji (images that are only stickers left out); None if
/// it has none.
pub(crate) fn emote_pack(
    name: &str,
    content: &serde_json::Value,
) -> Option<(String, Vec<(String, String)>)> {
    // No usage given means every usage; an image's own goes before its pack's.
    let usage = |v: &serde_json::Value| {
        v["usage"]
            .as_array()
            .filter(|u| !u.is_empty())
            .map(|u| u.iter().any(|x| x == "emoticon"))
    };
    let pack = usage(&content["pack"]).unwrap_or(true);
    let images: Vec<_> = content["images"]
        .as_object()?
        .iter()
        .filter(|(_, i)| usage(i).unwrap_or(pack))
        .filter_map(|(code, i)| {
            Some((
                code.clone(),
                i["url"]
                    .as_str()
                    .filter(|u| u.starts_with("mxc://"))?
                    .to_owned(),
            ))
        })
        .collect();
    (!images.is_empty()).then(|| {
        (
            content["pack"]["display_name"]
                .as_str()
                .filter(|n| !n.trim().is_empty())
                .unwrap_or(name)
                .to_owned(),
            images,
        )
    })
}

/// A draft's `:shortcode:`s as the pack images they name: MSC2545's inline `<img data-mx-emoticon>`
/// (Markdown passes HTML through; `pill_plain` gives the plain body its shortcodes back).
// ponytail: also inside Markdown code, where the tag then shows as text; parse the Markdown first
// if that bites.
pub(crate) fn emote_expand(body: &str, packs: &Packs) -> String {
    let (mut out, mut rest) = (String::new(), body);
    while let Some(a) = rest.find(':') {
        let after = &rest[a + 1..];
        // (A pack is other people's data: nothing that could break out of the attributes it goes
        // in.)
        let hit = after.find(':').and_then(|b| {
            Some((
                b,
                packs.iter().flat_map(|p| &p.1).find(|(code, url)| {
                    *code == after[..b]
                        && !code.contains(['"', '<', '>', '&'])
                        && !url.contains(['"', '<', '>', '&'])
                })?,
            ))
        });
        match hit {
            Some((b, (code, url))) => {
                out.push_str(&rest[..a]);
                out.push_str(&format!(
                    "<img data-mx-emoticon src=\"{url}\" alt=\":{code}:\" \
                    title=\":{code}:\" height=\"32\">"
                ));
                rest = &after[b + 1..];
            }
            None => {
                out.push_str(&rest[..a + 1]);
                rest = after;
            }
        }
    }
    out + rest
}

#[test]
fn packs_and_shortcodes() {
    let pack = serde_json::json!({ "pack": { "display_name": "Cats", "usage": ["sticker"] },
    "images": {
        "sticker": { "url": "mxc://x/s" },
        "blob": { "url": "mxc://x/blob", "usage": ["emoticon"] },
        "bad\"": { "url": "mxc://x/bad", "usage": ["emoticon"] },
        "web": { "url": "https://x/web", "usage": ["emoticon"] },
    } });
    let packs = vec![emote_pack("fallback", &pack).unwrap()];
    assert_eq!(packs[0].0, "Cats");
    assert_eq!(
        packs[0].1.iter().map(|i| i.0.as_str()).collect::<Vec<_>>(),
        ["bad\"", "blob"]
    );
    assert_eq!(
        emote_pack(
            "mine",
            &serde_json::json!({ "images": { "a": { "url": "mxc://x/a" } } })
        )
        .unwrap()
        .0,
        "mine"
    );
    assert!(emote_pack("none", &serde_json::json!({ "images": {} })).is_none());
    let sent = emote_expand("10:30 :blob::blob: :bad\": :nope: :", &packs);
    let img =
        "<img data-mx-emoticon src=\"mxc://x/blob\" alt=\":blob:\" title=\":blob:\" height=\"32\">";
    assert_eq!(sent, format!("10:30 {img}{img} :bad\": :nope: :"));
    assert_eq!(pill_plain(&sent), "10:30 :blob::blob: :bad\": :nope: :");
}

/// An image pack in its editor: what is loaded, as it is being changed.
#[derive(Clone, Default)]
pub(crate) struct PackEdit {
    /// The room whose pack it is; None: the user's own.
    pub(crate) room: Option<OwnedRoomId>,
    /// The state key a room's pack is under.
    key: String,
    /// The pack's event content as loaded (what is not edited here is kept); None until it is.
    content: Option<serde_json::Value>,
    name: String,
    /// Each image: its shortcode, and its entry in the pack.
    pub(crate) rows: Vec<(String, serde_json::Value)>,
    /// A room's pack: usable in every room (the account's im.ponies.emote_rooms).
    everywhere: bool,
    pub(crate) uploading: usize,
    pub(crate) busy: bool,
    pub(crate) err: Option<String>,
}

impl PackEdit {
    pub(crate) fn load(&mut self, key: String, mut content: serde_json::Value, everywhere: bool) {
        if !content.is_object() {
            content = serde_json::json!({});
        }
        self.name = content["pack"]["display_name"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        self.rows = content["images"]
            .as_object()
            .map(|i| {
                i.iter()
                    .map(|(code, i)| (code.clone(), i.clone()))
                    .collect()
            })
            .unwrap_or_default();
        (self.key, self.content, self.everywhere) = (key, Some(content), everywhere);
    }

    /// The content to write, or what is wrong with it.
    fn content(&self) -> Result<serde_json::Value, String> {
        let mut out = self.content.clone().ok_or(tr("Not loaded yet"))?;
        let mut images = serde_json::Map::new();
        for (code, image) in &self.rows {
            let code = code.trim();
            if code.is_empty() || code.contains([':', ' ']) {
                return Err(
                    tr("A shortcode cannot be empty or have spaces or colons in it").into(),
                );
            }
            if images.insert(code.to_owned(), image.clone()).is_some() {
                return Err(tf!("Two images are called :{code}:", code));
            }
        }
        out["images"] = images.into();
        if !out["pack"].is_object() {
            out["pack"] = serde_json::json!({});
        }
        match self.name.trim() {
            "" => {
                out["pack"].as_object_mut().unwrap().remove("display_name");
            }
            name => out["pack"]["display_name"] = name.into(),
        }
        Ok(out)
    }
}

#[test]
fn pack_edits_keep_the_rest() {
    let mut p = PackEdit::default();
    let old = serde_json::json!({
        "pack": { "display_name": "Old", "attribution": "me" },
        "images": { "a": { "url": "mxc://x/a", "info": { "w": 1 } } },
    });
    p.load("k".into(), old, true);
    p.name = " New ".into();
    p.rows[0].0 = "b".into();
    p.rows
        .push(("c".into(), serde_json::json!({ "url": "mxc://x/c" })));
    assert_eq!(
        p.content().unwrap(),
        serde_json::json!({
            "pack": { "display_name": "New", "attribution": "me" },
            "images": {
                "b": { "url": "mxc://x/a", "info": { "w": 1 } },
                "c": { "url": "mxc://x/c" },
            },
        })
    );
    p.rows[1].0 = "b".into();
    assert!(p.content().is_err());
    p.rows[1].0 = "has space".into();
    assert!(p.content().is_err());
}

const COLS: usize = 9;
const CELL: f32 = 34.0;

/// `io.element.recent_emoji`'s content as the emoji used lately: `{"recent_emoji": [[emoji, times],
/// …]}`, the last used first.
pub(crate) fn recent_parse(v: &serde_json::Value) -> Vec<(String, u64)> {
    v["recent_emoji"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| Some((e.get(0)?.as_str()?.to_owned(), e.get(1)?.as_u64()?)))
        .collect()
}

/// The `n` quick reactions: the emoji used last, then the others used by how often (of a tie, the
/// later used), then the usual ones.
pub(crate) fn quick(recent: &[(String, u64)], n: usize) -> Vec<String> {
    let mut rest: Vec<&(String, u64)> = recent.iter().skip(1).collect();
    rest.sort_by_key(|e| std::cmp::Reverse(e.1));
    let usual = QUICK_REACTIONS
        .iter()
        .filter(|d| !recent.iter().any(|(e, _)| e == *d))
        .map(|d| d.to_string());
    recent
        .first()
        .into_iter()
        .chain(rest)
        .map(|e| e.0.clone())
        .chain(usual)
        .take(n)
        .collect()
}

#[test]
fn quick_reactions_order() {
    assert_eq!(quick(&[], 3), ["👍", "👎", "😄"]);
    let recent = recent_parse(&serde_json::json!({
        "recent_emoji": [["🦀", 1], ["👎", 2], ["mxc://x/y", 9], ["🎉", 2]],
    }));
    assert_eq!(
        quick(&recent, 6),
        ["🦀", "mxc://x/y", "👎", "🎉", "👍", "😄"]
    );
}

impl Maser {
    /// A custom emoji (an mxc URI) fitted in `rect`, asked for until it is here.
    pub(crate) fn paint_emote(&mut self, ui: &egui::Ui, rect: Rect, uri: &str) {
        let key = format!("e:{uri}");
        let still = self.tex(ui.ctx(), &key);
        if still.is_none() {
            self.send(Cmd::Emote(uri.into()));
        }
        // (An animated one plays as animated images do: its frames are asked for when it is first
        // to play.)
        let anim = anim_frame(
            ui,
            &key,
            Some(&MediaSource::Plain(uri.into())),
            96,
            rect,
            false,
        );
        if let Some(t) = anim.or(still.map(|s| s.0)) {
            ui.painter().image(
                t,
                still.map_or(rect, |s| fit(rect, s.1)),
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
    }

    /// What a custom emoji is called in the packs this room can use (":shortcode:").
    pub(crate) fn emote_name(&self, uri: &str) -> Option<String> {
        self.emotes
            .iter()
            .flat_map(|p| &p.1)
            .find(|(_, u)| u == uri)
            .map(|(code, _)| format!(":{code}:"))
    }

    /// An emoji to pick, in a square `size` a side (a custom one as its image); hovering names it.
    /// True when clicked.
    pub(crate) fn emoji_cell(&mut self, ui: &mut egui::Ui, key: &str, size: f32) -> bool {
        let (r, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
        if resp.hovered() || resp.has_focus() {
            ui.painter().rect_filled(r, 6.0, veil(16));
        }
        let name = if key.starts_with("mxc://") {
            self.paint_emote(ui, r.shrink(size * 0.15), key);
            self.emote_name(key)
                .unwrap_or_else(|| tr("Custom emoji").to_owned())
        } else {
            let g = ui
                .painter()
                .layout_job(Text::plain(key, size * 0.65, ui.visuals().text_color()).job);
            ui.painter()
                .galley(r.center() - g.size() / 2.0, g, Color32::PLACEHOLDER);
            emojis::get(key).map_or(key, |e| e.name()).to_owned()
        };
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(name)
            .clicked()
    }

    /// An emoji was picked: it goes to the front of those used lately, counted once more, and the
    /// account is told.
    pub(crate) fn used_emoji(&mut self, key: &str) {
        let n = self
            .recent
            .iter()
            .position(|(e, _)| e == key)
            .map_or(0, |i| self.recent.remove(i).1);
        self.recent.insert(0, (key.to_owned(), n + 1));
        self.recent.truncate(100); // (as Element keeps)
        self.send(Cmd::Recent(self.recent.clone()));
    }

    /// The emoji picker (`Maser::emoji`): the room's custom emoji by pack, then Unicode's by group,
    /// searched by name. A pick reacts to the message it was opened on, or goes into the
    /// composer.
    // ponytail: no skin tones; `emojis` has the tone variants when they are wanted.
    pub(crate) fn emoji_picker(&mut self, ctx: &egui::Context) {
        let Some((target, pos)) = self.emoji.clone() else {
            return;
        };
        let q = self.emoji_q.trim().to_lowercase();
        // Rows of one height (only those in view are laid out): a heading, or a row of (what is
        // sent, what it is called).
        let mut rows: Vec<Result<Vec<(String, String)>, String>> = vec![];
        let mut section = |name: &str, cells: Vec<(String, String)>| {
            if cells.is_empty() {
                return;
            }
            rows.push(Err(name.to_owned()));
            rows.extend(cells.chunks(COLS).map(|r| Ok(r.to_vec())));
        };
        for (pack, images) in &self.emotes {
            section(
                pack,
                images
                    .iter()
                    .filter(|(code, _)| code.to_lowercase().contains(&q))
                    .map(|(code, url)| (url.clone(), format!(":{code}:")))
                    .collect(),
            );
        }
        for g in emojis::Group::iter() {
            use emojis::Group::*;
            let name = match g {
                SmileysAndEmotion => tr("Smileys"),
                PeopleAndBody => tr("People"),
                AnimalsAndNature => tr("Animals and nature"),
                FoodAndDrink => tr("Food and drink"),
                TravelAndPlaces => tr("Travel and places"),
                Activities => tr("Activities"),
                Objects => tr("Objects"),
                Symbols => tr("Symbols"),
                Flags => tr("Flags"),
            };
            // (Unicode 17's are not in the system's emoji font yet: they show as a missing glyph.)
            section(
                name,
                g.emojis()
                    .filter(|e| e.unicode_version().major() < 17)
                    .filter(|e| e.name().contains(&q) || e.shortcodes().any(|s| s.contains(&q)))
                    .map(|e| (e.as_str().to_owned(), e.name().to_owned()))
                    .collect(),
            );
        }
        let (mut open, mut pick) = (true, None);
        let id = egui::Id::unique("emoji picker");
        egui::Popup::new(
            id,
            ctx.clone(),
            egui::PopupAnchor::Position(pos),
            egui::LayerId::new(egui::Order::Foreground, id),
        )
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .open_bool(&mut open)
        .show(|ui| {
            ui.set_width(COLS as f32 * CELL);
            let search = ui.add(
                TextEdit::singleline(&mut self.emoji_q)
                    .hint_text(tr("Search emoji"))
                    .desired_width(f32::INFINITY),
            );
            // The keyboard starts in the search (and stays there over an Enter that found
            // nothing), but Tab may take it on to the emoji.
            let now = ctx.cumulative_frame_nr();
            let last: Option<u64> = ctx.data_mut(|d| d.get_temp(id));
            ctx.data_mut(|d| d.insert_temp(id, now));
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            if last.is_none_or(|l| l + 1 < now) || search.lost_focus() && enter {
                search.request_focus();
            }
            // Enter takes the first found.
            if enter && (search.has_focus() || search.lost_focus()) {
                pick = rows
                    .iter()
                    .find_map(|r| r.as_ref().ok()?.first().map(|c| c.0.clone()));
            }
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            if rows.is_empty() {
                ui.label(RichText::new(tr("No emoji found")).color(c(TEXT_SECONDARY)));
            }
            egui::ScrollArea::vertical()
                .max_height(8.0 * CELL)
                .auto_shrink([false, true])
                .show_rows(ui, CELL, rows.len(), |ui, range| {
                    for row in &rows[range] {
                        match row {
                            Err(name) => {
                                ui.allocate_ui_with_layout(
                                    Vec2::new(ui.available_width(), CELL),
                                    Layout::left_to_right(Align::Max),
                                    |ui| {
                                        ui.add(
                                            Label::new(
                                                RichText::new(name)
                                                    .size(FONT_SIZE_BODY_SM)
                                                    .color(c(TEXT_SECONDARY)),
                                            )
                                            .selectable(false),
                                        )
                                    },
                                );
                            }
                            Ok(cells) => {
                                ui.horizontal(|ui| {
                                    for (key, _) in cells {
                                        if self.emoji_cell(ui, key, CELL) {
                                            pick = Some(key.clone());
                                        }
                                    }
                                });
                            }
                        }
                    }
                });
            // The quick reactions: the one used last, then those used most.
            ui.separator();
            ui.horizontal(|ui| {
                for key in quick(&self.recent, COLS) {
                    if self.emoji_cell(ui, &key, CELL) {
                        pick = Some(key);
                    }
                }
            });
        });
        if let Some(key) = pick {
            open = false;
            self.used_emoji(&key);
            match target {
                Some(item) => {
                    if let Some(room) = self.selected.clone() {
                        self.send(Cmd::React(room, item, key));
                    }
                }
                // Into the composer where its cursor is: a custom one as a pill of its shortcode
                // (shown as the image; `emote_expand` sends it).
                None => {
                    if let Some(put) = if key.starts_with("mxc://") {
                        self.emote_name(&key)
                            .map(|n| format!("{PILL_MARK}{n}{PILL_MARK}"))
                    } else {
                        Some(key.clone())
                    } {
                        // (Into the message being edited, if it was that one's button.)
                        let for_edit = egui::Id::unique("emoji for edit");
                        let for_edit = ctx.data(|d| d.get_temp(for_edit)) == Some(true);
                        let thread = self.in_thread;
                        let (input, text, pills) = match &mut self.edit {
                            Some(edit) if for_edit => ("edit input", &mut edit.1, &mut edit.3),
                            _ => ("composer input", &mut self.draft, &mut self.draft_pills),
                        };
                        let input = egui::Id::unique((input, thread));
                        if key.starts_with("mxc://") && !pills.contains(&(put.clone(), key.clone()))
                        {
                            pills.push((put.clone(), key.clone()));
                        }
                        let mut state = TextEdit::load_state(ctx, input).unwrap_or_default();
                        let chars: usize = state
                            .cursor
                            .char_range()
                            .map_or(usize::MAX, |r| r.primary.index.into());
                        let at = text
                            .char_indices()
                            .nth(chars)
                            .map_or(text.len(), |(b, _)| b);
                        text.insert_str(at, &put);
                        state
                            .cursor
                            .set_char_range(Some(egui::text::CCursorRange::one(
                                egui::text::CCursor::new(text[..at + put.len()].chars().count()),
                            )));
                        state.store(ctx, input);
                        ctx.memory_mut(|m| m.request_focus(input));
                        // (And for the frames after: the input gives the keyboard up on the
                        // click that picked this, which it sees after.)
                        match &mut self.rich.edit {
                            Some(edit) if for_edit => edit.refocus = 3,
                            _ => self.rich.refocus = 3,
                        }
                    }
                }
            }
        }
        if !open {
            self.emoji = None;
            self.emoji_q.clear();
        }
    }

    /// Edit an image pack: a room's, or (None) the user's own.
    pub(crate) fn edit_pack(&mut self, room: Option<OwnedRoomId>) {
        self.pack = Some(PackEdit {
            room: room.clone(),
            ..Default::default()
        });
        self.send(Cmd::Rooms(RoomCmd::Pack(room)));
    }

    /// The image pack editor: the pack's name and its images, each with its shortcode; more are
    /// added from files.
    // ponytail: everything in a pack is offered as emoji and sticker alike (no per-image usage),
    // and a room has one pack here.
    pub(crate) fn pack_modal(&mut self, ctx: &egui::Context) {
        let Some(mut p) = self.pack.take() else {
            return;
        };
        let (mut save, mut close) = (false, false);
        let whose = match &p.room {
            Some(r) => self
                .rooms
                .iter()
                .find(|x| x.id == *r)
                .map_or_else(|| r.to_string(), |x| x.name.clone()),
            None => self
                .acting
                .as_ref()
                .map_or_else(|| tr("Your own").to_owned(), |u| tf!("Your own ({u})", u)),
        };
        let resp = dialog(egui::Id::unique("pack"), ctx).show(ctx, |ui| {
            ui.set_width(MEDIUM);
            ui.label(bold(tr("Custom emoji")).size(FONT_SIZE_HEADING_SM));
            ui.label(RichText::new(whose).color(c(TEXT_SECONDARY)));
            ui.add_space(SPACE_3X);
            if p.content.is_none() {
                ui.spinner();
                return;
            }
            ui.add(
                TextEdit::singleline(&mut p.name)
                    .margin(INPUT)
                    .hint_text(tr("Pack name"))
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(SPACE_2X);
            let mut gone = None;
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (n, (code, image)) in p.rows.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            let (r, _) =
                                ui.allocate_exact_size(Vec2::splat(SPACE_8X), Sense::hover());
                            if let Some(uri) = image["url"].as_str() {
                                self.paint_emote(ui, r, uri);
                            }
                            ui.label(RichText::new(":").color(c(TEXT_SECONDARY)));
                            ui.add(
                                TextEdit::singleline(code)
                                    .id_salt(("pack code", n))
                                    .hint_text("shortcode")
                                    .desired_width(240.0),
                            );
                            ui.label(RichText::new(":").color(c(TEXT_SECONDARY)));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let remove = action(tr("Remove"), Act::DestructiveSecondary);
                                if ui.add(remove.small()).clicked() {
                                    gone = Some(n);
                                }
                            });
                        });
                    }
                });
            if let Some(n) = gone {
                p.rows.remove(n);
            }
            if p.rows.is_empty() && p.uploading == 0 {
                ui.label(RichText::new(tr("No images yet.")).color(c(TEXT_SECONDARY)));
            }
            ui.add_space(SPACE_2X);
            ui.horizontal(|ui| {
                let clicked = ui.add(action(tr("Add images…"), Act::Secondary)).clicked();
                let paths = files::pick(clicked, "pack", true, true);
                if !paths.is_empty() {
                    p.uploading += paths.len();
                    for path in paths {
                        self.send(Cmd::Rooms(RoomCmd::PackImage(path)));
                    }
                }
                if p.uploading > 0 {
                    ui.spinner();
                    ui.label(RichText::new(tr("Uploading…")).color(c(TEXT_SECONDARY)));
                }
            });
            if p.room.is_some() {
                ui.add_space(SPACE_2X);
                checkbox(
                    ui,
                    &mut p.everywhere,
                    tr("Use this pack in every room (for you)"),
                );
            }
            if let Some(e) = &p.err {
                ui.add_space(SPACE_2X);
                ui.label(RichText::new(e).color(c(CRITICAL)));
            }
            buttons(ui, |ui| {
                let ready = !p.busy && p.uploading == 0;
                if confirmed(ui.add_enabled(ready, action(tr("Save"), Act::Primary))) {
                    save = true;
                }
                if ui.add(action(tr("Cancel"), Act::Secondary)).clicked() {
                    close = true;
                }
                if p.busy {
                    ui.spinner();
                }
            });
        });
        if save {
            match p.content() {
                Ok(content) => {
                    (p.busy, p.err) = (true, None);
                    self.send(Cmd::Rooms(RoomCmd::PackSave {
                        room: p.room.clone(),
                        key: p.key.clone(),
                        content,
                        everywhere: p.everywhere,
                        open: self.selected.clone(),
                    }));
                }
                Err(e) => p.err = Some(e),
            }
        }
        // (Not put away by a stray click while there is work in it to lose.)
        if !(close || resp.should_close() && p.content.is_none()) {
            self.pack = Some(p);
        }
    }
}
