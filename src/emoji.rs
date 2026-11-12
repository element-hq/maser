//! Emoji: the picker (for reactions and the composer) and custom emoji from MSC2545 image packs.

use super::*;

/// Image packs' emoji: each pack's name and its (shortcode, mxc URI)s.
pub(crate) type Packs = Vec<(String, Vec<(String, String)>)>;

/// An MSC2545 pack event's content as its emoji (images that are only stickers left out); None if it has none.
pub(crate) fn emote_pack(name: &str, content: &serde_json::Value) -> Option<(String, Vec<(String, String)>)> {
    // No usage given means every usage; an image's own goes before its pack's.
    let usage = |v: &serde_json::Value| v["usage"].as_array().filter(|u| !u.is_empty()).map(|u| u.iter().any(|x| x == "emoticon"));
    let pack = usage(&content["pack"]).unwrap_or(true);
    let images: Vec<_> = content["images"].as_object()?.iter()
        .filter(|(_, i)| usage(i).unwrap_or(pack))
        .filter_map(|(code, i)| Some((code.clone(), i["url"].as_str().filter(|u| u.starts_with("mxc://"))?.to_owned()))).collect();
    (!images.is_empty()).then(|| (content["pack"]["display_name"].as_str().filter(|n| !n.trim().is_empty()).unwrap_or(name).to_owned(), images))
}

/// A draft's `:shortcode:`s as the pack images they name: MSC2545's inline `<img data-mx-emoticon>`
/// (Markdown passes HTML through; `pill_plain` gives the plain body its shortcodes back).
// ponytail: also inside Markdown code, where the tag then shows as text; parse the Markdown first if that bites.
pub(crate) fn emote_expand(body: &str, packs: &Packs) -> String {
    let (mut out, mut rest) = (String::new(), body);
    while let Some(a) = rest.find(':') {
        let after = &rest[a + 1..];
        // (A pack is other people's data: nothing that could break out of the attributes it goes in.)
        let hit = after.find(':').and_then(|b| Some((b, packs.iter().flat_map(|p| &p.1).find(|(code, url)| *code == after[..b] && !code.contains(['"', '<', '>', '&']) && !url.contains(['"', '<', '>', '&']))?)));
        match hit {
            Some((b, (code, url))) => {
                out.push_str(&rest[..a]);
                out.push_str(&format!("<img data-mx-emoticon src=\"{url}\" alt=\":{code}:\" title=\":{code}:\" height=\"32\">"));
                rest = &after[b + 1..];
            }
            None => { out.push_str(&rest[..a + 1]); rest = after; }
        }
    }
    out + rest
}

#[test]
fn packs_and_shortcodes() {
    let pack = serde_json::json!({ "pack": { "display_name": "Cats", "usage": ["sticker"] }, "images": {
        "sticker": { "url": "mxc://x/s" },
        "blob": { "url": "mxc://x/blob", "usage": ["emoticon"] },
        "bad\"": { "url": "mxc://x/bad", "usage": ["emoticon"] },
        "web": { "url": "https://x/web", "usage": ["emoticon"] },
    } });
    let packs = vec![emote_pack("fallback", &pack).unwrap()];
    assert_eq!(packs[0].0, "Cats");
    assert_eq!(packs[0].1.iter().map(|i| i.0.as_str()).collect::<Vec<_>>(), ["bad\"", "blob"]);
    assert_eq!(emote_pack("mine", &serde_json::json!({ "images": { "a": { "url": "mxc://x/a" } } })).unwrap().0, "mine");
    assert!(emote_pack("none", &serde_json::json!({ "images": {} })).is_none());
    let sent = emote_expand("10:30 :blob::blob: :bad\": :nope: :", &packs);
    let img = "<img data-mx-emoticon src=\"mxc://x/blob\" alt=\":blob:\" title=\":blob:\" height=\"32\">";
    assert_eq!(sent, format!("10:30 {img}{img} :bad\": :nope: :"));
    assert_eq!(pill_plain(&sent), "10:30 :blob::blob: :bad\": :nope: :");
}

const COLS: usize = 9;
const CELL: f32 = 34.0;

impl Maser {
    /// A custom emoji (an mxc URI) fitted in `rect`, asked for until it is here.
    pub(crate) fn paint_emote(&mut self, ui: &egui::Ui, rect: Rect, uri: &str) {
        match self.tex(ui.ctx(), &format!("e:{uri}")) {
            Some((t, size)) => { ui.painter().image(t, fit(rect, size), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE); }
            None => self.send(Cmd::Emote(uri.into())),
        }
    }

    /// What a custom emoji is called in the packs this room can use (":shortcode:").
    pub(crate) fn emote_name(&self, uri: &str) -> Option<String> {
        self.emotes.iter().flat_map(|p| &p.1).find(|(_, u)| u == uri).map(|(code, _)| format!(":{code}:"))
    }

    /// The emoji picker (`Maser::emoji`): the room's custom emoji by pack, then Unicode's by group, searched
    /// by name. A pick reacts to the message it was opened on, or goes into the composer.
    // ponytail: no skin tones and no recently used; `emojis` has the tone variants when they are wanted.
    pub(crate) fn emoji_picker(&mut self, ctx: &egui::Context) {
        let Some((target, pos)) = self.emoji.clone() else { return };
        let q = self.emoji_q.trim().to_lowercase();
        // Rows of one height (only those in view are laid out): a heading, or a row of (what is sent, what it is called).
        let mut rows: Vec<Result<Vec<(String, String)>, String>> = vec![];
        let mut section = |name: &str, cells: Vec<(String, String)>| {
            if cells.is_empty() { return; }
            rows.push(Err(name.to_owned()));
            rows.extend(cells.chunks(COLS).map(|r| Ok(r.to_vec())));
        };
        for (pack, images) in &self.emotes {
            section(pack, images.iter().filter(|(code, _)| code.to_lowercase().contains(&q)).map(|(code, url)| (url.clone(), format!(":{code}:"))).collect());
        }
        for g in emojis::Group::iter() {
            use emojis::Group::*;
            let name = match g { SmileysAndEmotion => "Smileys", PeopleAndBody => "People", AnimalsAndNature => "Animals and nature", FoodAndDrink => "Food and drink", TravelAndPlaces => "Travel and places", Activities => "Activities", Objects => "Objects", Symbols => "Symbols", Flags => "Flags" };
            // (Unicode 17's are not in the system's emoji font yet: they show as a missing glyph.)
            section(name, g.emojis().filter(|e| e.unicode_version().major() < 17).filter(|e| e.name().contains(&q) || e.shortcodes().any(|s| s.contains(&q))).map(|e| (e.as_str().to_owned(), e.name().to_owned())).collect());
        }
        let (mut open, mut pick) = (true, None);
        let id = egui::Id::unique("emoji picker");
        egui::Popup::new(id, ctx.clone(), egui::PopupAnchor::Position(pos), egui::LayerId::new(egui::Order::Foreground, id))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).open_bool(&mut open).show(|ui| {
                ui.set_width(COLS as f32 * CELL);
                ui.add(TextEdit::singleline(&mut self.emoji_q).hint_text("Search emoji").desired_width(f32::INFINITY)).request_focus();
                // Enter takes the first found.
                if ui.input(|i| i.key_pressed(egui::Key::Enter)) { pick = rows.iter().find_map(|r| r.as_ref().ok()?.first().map(|c| c.0.clone())); }
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                if rows.is_empty() { ui.label(RichText::new("No emoji found").color(c(TEXT_SECONDARY))); }
                egui::ScrollArea::vertical().max_height(8.0 * CELL).auto_shrink([false, true]).show_rows(ui, CELL, rows.len(), |ui, range| for row in &rows[range] {
                    match row {
                        Err(name) => { ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), CELL), Layout::left_to_right(Align::Max), |ui| ui.add(Label::new(RichText::new(name).size(12.0).color(c(TEXT_SECONDARY))).selectable(false))); }
                        Ok(cells) => { ui.horizontal(|ui| for (key, name) in cells {
                            let (r, resp) = ui.allocate_exact_size(Vec2::splat(CELL), Sense::click());
                            if resp.hovered() { ui.painter().rect_filled(r, 6.0, veil(16)); }
                            if key.starts_with("mxc://") { self.paint_emote(ui, r.shrink(5.0), key); } else {
                                let g = ui.painter().layout_job(Text::plain(key, 22.0, ui.visuals().text_color()).job);
                                ui.painter().galley(r.center() - g.size() / 2.0, g, Color32::PLACEHOLDER);
                            }
                            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(name).clicked() { pick = Some(key.clone()); }
                        }); }
                    }
                });
            });
        if let Some(key) = pick {
            open = false;
            match target {
                Some(item) => if let Some(room) = self.selected.clone() { self.send(Cmd::React(room, item, key)); },
                // Into the composer where its cursor is: a custom one as its shortcode (`emote_expand` sends the image).
                None => if let Some(put) = if key.starts_with("mxc://") { self.emote_name(&key) } else { Some(key) } {
                    let input = egui::Id::unique(("composer input", self.in_thread));
                    let mut state = TextEdit::load_state(ctx, input).unwrap_or_default();
                    let chars: usize = state.cursor.char_range().map_or(usize::MAX, |r| r.primary.index.into());
                    let at = self.draft.char_indices().nth(chars).map_or(self.draft.len(), |(b, _)| b);
                    self.draft.insert_str(at, &put);
                    state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(self.draft[..at + put.len()].chars().count()))));
                    state.store(ctx, input);
                    ctx.memory_mut(|m| m.request_focus(input));
                }
            }
        }
        if !open { self.emoji = None; self.emoji_q.clear(); }
    }
}
