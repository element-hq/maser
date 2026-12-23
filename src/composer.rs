//! The composer: a new message, a reply (its target quoted above) or an edit of a sent message.

use super::*;

impl Maser {
    /// Reply to a message: it is quoted above the composer until sent or cancelled.
    pub(crate) fn start_reply(&mut self, i: &Item) {
        self.cancel_compose();
        let Kind::Msg { body, media, .. } = &i.kind else {
            return;
        };
        // (Shown translated, it is quoted so.)
        let what = if let Some((_, Some(translated))) = self.translated.get(&i.id) {
            translated.clone()
        } else if body.is_empty() {
            media.as_ref().map(|m| m.name.clone()).unwrap_or_default()
        } else {
            body.clone()
        };
        self.compose = Compose::Reply(
            i.id.clone(),
            i.sender.clone(),
            what,
            media.clone().filter(|m| !m.file),
        );
        self.focus_composer = true;
    }

    /// Rewrite a sent message where it stands: its text in a box in the timeline, in its place.
    pub(crate) fn start_edit(&mut self, i: &Item) {
        if let Some((text, pills)) = edit_text(i) {
            self.edit = Some((i.id.clone(), text, true, pills));
        }
    }

    /// From the message being edited (or, with none, the composer) to our previous (-1) or next
    /// (1) message that can be: Up and Down walk the timeline. Past the newest is the composer
    /// again.
    // ponytail: moving on drops what was changed and not sent; keep per-message drafts if that
    // bites.
    pub(crate) fn edit_step(&mut self, by: isize) {
        let ours: Vec<&Item> = self
            .items
            .iter()
            .filter(|i| edit_text(i).is_some())
            .collect();
        let at = self
            .edit
            .as_ref()
            .and_then(|(id, ..)| ours.iter().position(|i| i.id == *id))
            .unwrap_or(ours.len()) as isize;
        match usize::try_from(at + by).ok().map(|n| ours.get(n)) {
            Some(Some(i)) => {
                let (text, pills) = edit_text(i).unwrap_or_default();
                self.edit = Some((i.id.clone(), text, true, pills));
            }
            Some(None) => {
                self.edit = None;
                self.focus_composer = true;
            }
            None => {} // nothing older: stay
        }
    }

    /// The box a message being edited is in the timeline, where its text was: the composer's
    /// input (mentions completed, pills) and its buttons. Enter (or the button) sends the new
    /// version, Esc gives up (both back to the composer); Up off its first line and Down off its
    /// last go to the message before and after.
    pub(crate) fn edit_box(&mut self, ui: &mut egui::Ui) {
        /// Room for the three buttons beside the text.
        const BUTTONS: f32 = SPACE_8X * 3.0 + SPACE_4X;
        /// Between the text and the box around it, above and below.
        const PAD: f32 = 3.0;
        let Some((id, mut text, focus, mut pills)) = self.edit.take() else {
            return;
        };
        let input = egui::Id::unique(("edit input", self.in_thread));
        // It is the composer's input, rich or plain as that is: with a document of its own, which
        // is the composer's for as long as this takes (as its text is the draft, where the
        // composer's ways work on that).
        let mut own = self.rich.edit.take().filter(|_| !focus).unwrap_or_default();
        std::mem::swap(&mut self.rich, &mut *own);
        self.edit_swap(&mut text, &mut pills);
        self.rich_adopt();
        self.link_modal(ui.ctx(), input);
        self.edit_swap(&mut text, &mut pills);
        let rich = self.rich_on();
        // (First: with its list up, the arrows, Enter and Esc are the list's.)
        let m = self.mention_keys(ui, input, &mut text, &mut pills, true);
        if rich {
            self.rich_keys(ui, input, m.focused, &mut text);
        }
        let (first, last): (bool, bool) =
            ui.ctx().data(|d| d.get_temp(input)).unwrap_or((true, true));
        let none = egui::Modifiers::NONE;
        let (up, down, enter, esc) = if ui.memory(|m| m.has_focus(input)) && !focus {
            ui.input_mut(|i| {
                (
                    // (Not with shift, which selects: `consume_key` would take it as the same.)
                    first && !i.modifiers.shift && i.consume_key(none, egui::Key::ArrowUp),
                    last && !i.modifiers.shift && i.consume_key(none, egui::Key::ArrowDown),
                    !i.modifiers.shift && i.consume_key(i.modifiers, egui::Key::Enter),
                    i.consume_key(none, egui::Key::Escape),
                )
            })
        } else {
            (false, false, false, false)
        };
        // The text goes where the message's was (same font and line height), a little down: the
        // box painted around it starts where the message did, as the row above is painted after
        // this one (its code's background would be over a box that reached into it).
        let bg = ui.painter().add(egui::Shape::Noop);
        let fmt = TextFormat {
            font_id: FontId::proportional(BODY),
            color: ui.visuals().text_color(),
            line_height: Some(crate::timeline::LINE),
            ..Default::default()
        };
        let width = ui.available_width();
        // (Rich text's formats are over it, in its box.)
        // (Clear of a code background in the row above, which hangs a little under its line.)
        ui.add_space(SPACE_0_5X);
        let top = ui.cursor().top();
        if rich {
            self.rich_bar(ui, SPACE_1X);
        }
        let doc = rich.then(|| self.rich.doc());
        let mut layout = doc
            .as_ref()
            .map(|d| crate::rte::layouter(d, pills.clone(), fmt.color));
        let layout = layout.as_mut().map(|l| l as crate::rte::Layouter);
        // (A text field is at least as tall as a control: not this one, which is as tall as its
        // lines, as the message was.)
        let control = std::mem::take(&mut ui.spacing_mut().interact_size.y);
        ui.add_space(PAD);
        let under = ui.painter().add(egui::Shape::Noop);
        let out = self.mention_field(
            ui,
            input,
            &mut text,
            &mut pills,
            &m,
            fmt,
            true,
            layout,
            |t| {
                t.frame(egui::Frame::NONE)
                    .margin(egui::Margin::ZERO)
                    .min_size(Vec2::new(0.0, SPACE_8X))
                    .vertical_align(Align::Center)
                    .desired_width(width - BUTTONS)
            },
        );
        ui.spacing_mut().interact_size.y = control;
        ui.add_space(PAD);
        match &doc {
            Some(doc) => crate::rte::marks(ui, doc, &out, under),
            None => {
                self.edit_swap(&mut text, &mut pills);
                self.format_bar(ui, input, &out);
                self.edit_swap(&mut text, &mut pills);
            }
        }
        // Beside it, the composer's buttons: an emoji, between rich text and plain, and sending
        // (which Enter does not do from inside a list, quote or code block).
        let for_edit = egui::Id::unique("emoji for edit");
        let field = out.response.rect;
        let beside = Rect::from_min_max(
            pos2(field.right(), field.top()),
            pos2(field.left() + width, field.bottom()),
        );
        let buttons = ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(beside)
                .layout(Layout::right_to_left(Align::Center)),
            |ui| {
                let filled = !text.trim().is_empty();
                let send = ui.add_enabled_ui(filled, |ui| self.icon_button(ui, "send").clicked());
                let b = self.icon_button(ui, "react").on_hover_text(tr("Emoji"));
                if b.clicked() {
                    self.emoji = Some((None, b.rect.left_top()));
                    ui.ctx().data_mut(|d| d.insert_temp(for_edit, true));
                }
                if self.rich_button(ui) {
                    // (The keyboard stays here: `toggle_rich` would give it to the composer.)
                    (self.layout.rich, self.rich.refocus) = (!self.layout.rich, 3);
                }
                send.inner
            },
        );
        let enter = enter || buttons.inner;
        let mut around = field.union(beside);
        around.min.y = around.min.y.min(top);
        let around = around.expand2(Vec2::new(SPACE_2X, PAD));
        ui.painter().set(
            bg,
            egui::Shape::Vec(vec![
                egui::Shape::rect_filled(around, 6.0, ui.visuals().extreme_bg_color),
                egui::Shape::rect_stroke(
                    around,
                    6.0,
                    ui.visuals().selection.stroke,
                    egui::StrokeKind::Inside,
                ),
            ]),
        );
        let end = egui::text::CCursor::new(text.chars().count());
        if focus {
            out.response.request_focus();
            out.response.scroll_to_me(None);
            let mut state = out.state.clone();
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(end)));
            state.store(ui.ctx(), input);
        }
        // Which line the cursor is on, for next frame's Up and Down.
        let row = |c| out.galley.layout_from_cursor(c).row;
        let at = out.cursor_range.map_or(end, |r| r.primary);
        ui.ctx().data_mut(|d| {
            d.insert_temp(
                input,
                if focus {
                    (true, true)
                } else {
                    (row(at) == 0, row(at) == row(end))
                },
            )
        });
        self.edit = Some((id.clone(), text.clone(), false, pills.clone()));
        if esc || enter {
            if enter
                && !text.trim().is_empty()
                && let Some(room) = self.selected.clone()
            {
                self.edit_swap(&mut text, &mut pills);
                let body = match rich {
                    true => self.rich_body(),
                    false => pill_expand(&self.draft, &self.draft_pills),
                };
                self.edit_swap(&mut text, &mut pills);
                self.send(Cmd::Edit(room, id, emote_expand(&body, &self.emotes)));
            }
            self.edit = None;
            self.focus_composer = true;
        } else if up || down {
            // Not now: the message it goes to may be yet to be drawn this frame, and there would
            // then be two of this box in it. `edit_moved` takes it up as the next frame starts.
            let step: isize = if up { -1 } else { 1 };
            ui.ctx()
                .data_mut(|d| d.insert_temp(egui::Id::unique("edit step"), step));
            ui.ctx().request_repaint();
        }
        std::mem::swap(&mut self.rich, &mut *own);
        self.rich.edit = Some(own);
    }

    /// The draft and its pills for an edit's text and its, and back.
    fn edit_swap(&mut self, text: &mut String, pills: &mut Vec<(String, String)>) {
        std::mem::swap(&mut self.draft, text);
        std::mem::swap(&mut self.draft_pills, pills);
    }

    /// The edit goes to the message before or after, where an arrow key asked last frame.
    pub(crate) fn edit_moved(&mut self, ctx: &egui::Context) {
        let step = ctx.data_mut(|d| d.remove_temp::<isize>(egui::Id::unique("edit step")));
        if let Some(step) = step {
            self.edit_step(step);
        }
    }

    /// Back to a plain new message.
    pub(crate) fn cancel_compose(&mut self) {
        self.compose = Compose::New;
    }

    pub(crate) fn send_draft(&mut self) {
        let Some(room) = self.selected.clone() else {
            return;
        };
        if self.draft.trim().is_empty() {
            return;
        }
        // /part (or /leave) leaves the room, as the room list's menu does.
        if matches!(self.draft.trim(), "/part" | "/leave") {
            self.draft.clear();
            self.send(Cmd::Rooms(RoomCmd::Leave(room)));
            return;
        }
        let body = match self.rich_on() {
            true => self.rich_body(),
            false => pill_expand(&self.draft, &self.draft_pills),
        };
        (self.draft.clear(), self.draft_pills.clear());
        let body = emote_expand(&body, &self.emotes);
        self.send(Cmd::Typing(room.clone(), false));
        let into = self.translate_into();
        match std::mem::take(&mut self.compose) {
            Compose::Reply(id, ..) => {
                self.rescroll = 3;
                self.send(Cmd::Send(room, body, Some(id), into));
            }
            Compose::New => {
                self.rescroll = 3;
                self.send(Cmd::Send(room, body, None, into));
            }
        }
    }

    /// Who (@) or what room (#) a mention being typed could be: (as a member row, its link),
    /// best matches first, people by who spoke last. Rooms match on their name or alias.
    fn candidates(&mut self, sigil: char, q: &str) -> Vec<(Member, String)> {
        let hit = |a: &str| a.to_lowercase().contains(q);
        // Emoji by shortcode (the room's packs' first, then Unicode's): what is put in the text
        // rides in the link, as "emoji:…".
        if sigil == ':' {
            let custom = self
                .emotes
                .iter()
                .flat_map(|p| &p.1)
                .filter(|(code, _)| hit(code))
                .map(|(code, uri)| {
                    (
                        code.to_lowercase(),
                        Member {
                            id: uri.clone(),
                            name: format!(":{code}:"),
                            avatar: None,
                            resolved: true,
                        },
                        format!("emoji::{code}:"),
                    )
                });
            let unicode = emojis::iter()
                .filter(|e| e.unicode_version().major() < 17)
                .filter_map(|e| {
                    let code = e.shortcodes().find(|s| s.contains(q))?;
                    Some((
                        code.to_owned(),
                        Member {
                            id: format!(":{code}:"),
                            name: e.as_str().to_owned(),
                            avatar: None,
                            resolved: true,
                        },
                        format!("emoji:{}", e.as_str()),
                    ))
                });
            let mut out: Vec<_> = custom.chain(unicode).collect();
            out.sort_by_key(|(code, m, _)| {
                (
                    !code.starts_with(q),
                    !m.id.starts_with("mxc://"),
                    code.len(),
                )
            });
            return out
                .into_iter()
                .take(8)
                .map(|(_, m, put)| (m, put))
                .collect();
        }
        let mut out: Vec<(Member, String)> = if sigil == '@' {
            // The member list is otherwise only fetched for the right panel.
            if self.members.is_empty()
                && let Some(room) = self.selected.clone()
                && self.ac_asked.as_ref() != Some(&room)
            {
                self.ac_asked = Some(room.clone());
                self.send(Cmd::Members(room));
            }
            self.members
                .iter()
                .filter(|m| hit(&m.name) || hit(&m.id))
                .map(|m| (m.clone(), format!("https://matrix.to/#/{}", m.id)))
                .collect()
        } else {
            self.rooms
                .iter()
                .filter(|r| hit(&r.name) || r.alias.as_deref().is_some_and(hit))
                .map(|r| {
                    let at = r.alias.clone().unwrap_or_else(|| r.id.to_string());
                    (
                        Member {
                            id: at.clone(),
                            name: r.name.clone(),
                            avatar: r.avatar.clone(),
                            resolved: true,
                        },
                        format!("https://matrix.to/#/{at}"),
                    )
                })
                .collect()
        };
        // ponytail: a linear scan a frame while the list is up; index it if rooms of 10k members
        // drag. Within that, whoever spoke last in the timeline we have (others than me)
        // comes first.
        let spoke: HashMap<&str, usize> = self
            .items
            .iter()
            .rev()
            .enumerate()
            .filter(|(_, i)| !i.own)
            .map(|(n, i)| (i.sender_id.as_str(), n))
            .rev()
            .collect();
        out.sort_by_key(|(m, _)| {
            (
                !(m.name.to_lowercase().starts_with(q)
                    || m.id
                        .trim_start_matches(['@', '#', '!'])
                        .to_lowercase()
                        .starts_with(q)),
                spoke.get(m.id.as_str()).copied().unwrap_or(usize::MAX),
            )
        });
        out.truncate(8);
        // Members are known by id until a row shows them: these rows do.
        for (m, _) in out.iter().filter(|(m, _)| !m.resolved) {
            if let (Some(room), Ok(uid)) = (self.selected.clone(), m.id.parse::<OwnedUserId>()) {
                self.send(Cmd::Profile(room, uid));
            }
            if let Some(u) = &m.avatar
                && !self.images.contains_key(u.as_str())
            {
                self.send(Cmd::Avatar(u.clone()));
            }
        }
        out
    }

    /// What a picked mention is in the text: its pill's label and a space; someone named first
    /// thing is addressed ("Neil: "). What a picked mention or emoji puts in the text.
    fn mention_text(start: usize, (m, url): &(Member, String)) -> String {
        // (A custom emoji is a pill too, shown as its image: `id` is that image.)
        if m.id.starts_with("mxc://") {
            return format!("{PILL_MARK}{}{PILL_MARK} ", m.name);
        }
        if let Some(emoji) = url.strip_prefix("emoji:") {
            return format!("{emoji} ");
        }
        format!(
            "{PILL_MARK}{}{PILL_MARK}{}",
            m.name,
            if start == 0 && url.contains("/#/@") {
                ": "
            } else {
                " "
            }
        )
    }

    /// Put a picked mention in the text as a pill, in place of what was typed of it.
    fn pick_mention(
        ctx: &egui::Context,
        input: egui::Id,
        text: &mut String,
        pills: &mut Vec<(String, String)>,
        start: usize,
        cursor: usize,
        (m, url): &(Member, String),
    ) {
        let label = format!("{PILL_MARK}{}{PILL_MARK}", m.name);
        let put = Self::mention_text(start, &(m.clone(), url.clone()));
        text.replace_range(start..cursor, &put);
        let at = text[..start + put.len()].chars().count();
        let pill = (
            label,
            if m.id.starts_with("mxc://") {
                m.id.clone()
            } else {
                url.clone()
            },
        );
        if (m.id.starts_with("mxc://") || !url.starts_with("emoji:")) && !pills.contains(&pill) {
            pills.push(pill);
        }
        if let Some(mut s) = TextEdit::load_state(ctx, input) {
            s.cursor.set_char_range(Some(egui::text::CCursorRange::one(
                egui::text::CCursor::new(at),
            )));
            s.store(ctx, input);
        }
        ctx.memory_mut(|m| m.request_focus(input)); // (a click on the list took it)
        ctx.request_repaint();
    }

    /// A message input (the composer's, an edit's), first half: a mention being typed in it
    /// (@someone, #room) and who or what it could be. Up and Down move through them, Enter
    /// picks, Esc puts the list away; Tab completes (and on a bare word, lists people as if it
    /// began with @). Takes those keys before the input's owner (and then `mention_field`,
    /// which shows the input and the list) can.
    fn mention_keys(
        &mut self,
        ui: &mut egui::Ui,
        input: egui::Id,
        text: &mut String,
        pills: &mut Vec<(String, String)>,
        enabled: bool,
    ) -> Mentioning {
        let focused = ui.memory(|m| m.has_focus(input));
        // The list is the input's that has the keyboard, or had it last (a click on the list takes
        // it away).
        let owner = egui::Id::unique("mention owner");
        if focused {
            ui.ctx().data_mut(|d| d.insert_temp(owner, input));
        }
        let live = enabled
            && (focused
                || (ui.memory(|m| m.focused().is_none())
                    && ui.ctx().data(|d| d.get_temp::<egui::Id>(owner)) == Some(input)));
        let cursor = TextEdit::load_state(ui.ctx(), input)
            .filter(|_| live)
            .and_then(|s| s.cursor.char_range())
            .map(|r| {
                text.char_indices()
                    .nth(r.primary.index.into())
                    .map_or(text.len(), |(b, _)| b)
            });
        let token = cursor.and_then(|cur| {
            mention_at(text, cur).map(|(start, sigil, q)| (start, cur, sigil, q.to_lowercase()))
        });
        // A bare word: Tab on it lists who it could be, as if it began with @ (for as long as the
        // cursor stays in that word).
        let bare = cursor
            .and_then(|cur| {
                crate::text::word_at(text, cur)
                    .map(|(start, q)| (start, cur, '@', q.to_lowercase()))
            })
            .filter(|_| token.is_none());
        if live && bare.as_ref().map(|b| b.0) != self.ac_bare {
            self.ac_bare = None;
        }
        let offer = focused && bare.is_some() && self.ac_bare.is_none();
        let token = token.or(bare.clone().filter(|_| self.ac_bare.is_some()));
        if live && token.as_ref().map(|t| t.0) != self.ac_off {
            self.ac_off = None;
        }
        let cands = match &token {
            Some((_, _, sigil, q)) if self.ac_off.is_none() => self.candidates(*sigil, q),
            _ => vec![],
        };
        // Tab completes the one picked out, as its pill; Tab again (or Shift-Tab) swaps that pill
        // for the next match (or the one before), round and round, for as long as the
        // cursor stays just after it.
        let cyc = input.with("mention cycle");
        let cycle = ui
            .ctx()
            .data(|d| d.get_temp::<(usize, String, Vec<(Member, String)>, usize)>(cyc))
            .filter(|(at, put, ..)| {
                text.get(*at..at + put.len()) == Some(put.as_str())
                    && cursor == Some(at + put.len())
            });
        // (Tab is the input's while either is on offer, not the key that moves focus on.)
        // (Not offered in a rich list, where Tab moves the item in.)
        let offer = offer && !(self.rich_on() && self.rich.listed());
        let tabbing = focused && (!cands.is_empty() || cycle.is_some() || offer);
        let (back, tab) = if tabbing {
            ui.input_mut(|i| {
                (
                    i.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab),
                    i.consume_key(egui::Modifiers::NONE, egui::Key::Tab),
                )
            })
        } else {
            (false, false)
        };
        if tab
            && offer
            && cycle.is_none()
            && let Some((start, ..)) = bare
        {
            (self.ac_bare, self.ac_sel, self.ac_off) = (Some(start), 0, None);
            ui.ctx().request_repaint();
            return Mentioning {
                token: None,
                cands: vec![],
                focused,
                tabbing,
            };
        }
        if (tab || back)
            && !cands.is_empty()
            && let Some((start, cur, ..)) = &token
        {
            let n = self.ac_sel.min(cands.len() - 1);
            Self::pick_mention(ui.ctx(), input, text, pills, *start, *cur, &cands[n]);
            ui.ctx().data_mut(|d| {
                d.insert_temp(
                    cyc,
                    (
                        *start,
                        Self::mention_text(*start, &cands[n]),
                        cands.clone(),
                        n,
                    ),
                )
            });
        } else if (tab || back)
            && let Some((at, was, list, n)) = cycle
        {
            let n = (n + if back { list.len() - 1 } else { 1 }) % list.len();
            text.replace_range(at..at + was.len(), "");
            Self::pick_mention(ui.ctx(), input, text, pills, at, at, &list[n]);
            ui.ctx()
                .data_mut(|d| d.insert_temp(cyc, (at, Self::mention_text(at, &list[n]), list, n)));
        }
        let cands = if tab || back { vec![] } else { cands };
        if !cands.is_empty() && focused {
            let n = cands.len();
            self.ac_sel = self.ac_sel.min(n - 1);
            let mut pick = None;
            ui.input_mut(|i| {
                let none = egui::Modifiers::NONE;
                if i.consume_key(none, egui::Key::ArrowDown) {
                    self.ac_sel = (self.ac_sel + 1) % n;
                }
                if i.consume_key(none, egui::Key::ArrowUp) {
                    self.ac_sel = (self.ac_sel + n - 1) % n;
                }
                if i.consume_key(none, egui::Key::Enter) {
                    pick = Some(self.ac_sel);
                }
                if i.consume_key(none, egui::Key::Escape) {
                    self.ac_off = token.as_ref().map(|t| t.0);
                }
            });
            if let (Some(n), Some((start, cur, ..))) = (pick, &token) {
                Self::pick_mention(ui.ctx(), input, text, pills, *start, *cur, &cands[n]);
                return Mentioning {
                    token: None,
                    cands: vec![],
                    focused,
                    tabbing,
                };
            }
        }
        Mentioning {
            token: token.map(|t| (t.0, t.1)),
            cands,
            focused,
            tabbing,
        }
    }

    /// A message input, second half: the input itself (as `build` dresses it), its pills kept
    /// whole and painted, Matrix links pasted into it made pills, and the mention list over it.
    /// `esc`: Esc is the owner's to act on (else it only puts the list away, and egui takes the
    /// focus).
    #[allow(clippy::too_many_arguments)]
    fn mention_field(
        &mut self,
        ui: &mut egui::Ui,
        input: egui::Id,
        text: &mut String,
        pills: &mut Vec<(String, String)>,
        m: &Mentioning,
        fmt: TextFormat,
        esc: bool,
        layout: Option<crate::rte::Layouter>,
        build: impl FnOnce(TextEdit<'_>) -> TextEdit<'_>,
    ) -> egui::text_edit::TextEditOutput {
        // Pills (a mention picked, a Matrix link pasted) are their label in the text, with room
        // ahead of it for the avatar; the pill itself is painted over that afterwards.
        let mut pasted = ui
            .input(|i| {
                i.events.iter().find_map(|e| {
                    if let egui::Event::Paste(s) = e {
                        Some(s.clone())
                    } else {
                        None
                    }
                })
            })
            .filter(|_| m.focused);
        // A copied file, or an image (which egui hands over when the clipboard has no text), is
        // an attachment: previewed as one picked with the button is, and not typed in as its name.
        if m.focused
            && self.uploading.is_none()
            && let Some(room) = self.selected.clone()
        {
            let image = ui.input(|i| {
                i.events.iter().find_map(|e| {
                    if let egui::Event::PasteImage(img) = e {
                        Some(img.clone())
                    } else {
                        None
                    }
                })
            });
            let file = match image {
                Some(img) => save_pasted(&img),
                // (Not under the smoke hooks, whose pastes are their own text: the real clipboard
                // is not theirs to read.)
                None => pasted
                    .as_ref()
                    .filter(|_| crate::env::var_os("MASER_KEYS").is_none())
                    .and_then(|_| {
                        #[cfg(target_arch = "wasm32")]
                        return None::<std::path::PathBuf>;
                        #[cfg(not(target_arch = "wasm32"))]
                        arboard::Clipboard::new()
                            .ok()?
                            .get()
                            .file_list()
                            .ok()?
                            .into_iter()
                            .next()
                    }),
            };
            if let Some(path) = file {
                ui.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Paste(_))));
                pasted = None;
                self.upload(room, path);
            }
        }
        // A link pasted over selected text makes that text the link (Markdown), not the link in its
        // place.
        if let Some(url) = pasted.as_deref().map(str::trim).filter(|u| {
            ["https://", "http://", "matrix:", "mailto:"]
                .iter()
                .any(|p| u.starts_with(p))
                && !u.contains(char::is_whitespace)
        }) && let Some(mut st) = TextEdit::load_state(ui.ctx(), input)
            && let Some(r) = st.cursor.char_range().filter(|r| !r.is_empty())
        {
            let byte = |c: egui::text::CCursor| {
                text.char_indices()
                    .nth(c.index.into())
                    .map_or(text.len(), |(b, _)| b)
            };
            let (a, b) = (
                byte(r.primary).min(byte(r.secondary)),
                byte(r.primary).max(byte(r.secondary)),
            );
            // (Not over a pill, which is a link already, nor over several lines.)
            if !text[a..b].contains([PILL_MARK, '\n']) && !text[a..b].trim().is_empty() {
                let link = format!("[{}]({url})", &text[a..b]);
                text.replace_range(a..b, &link);
                st.cursor.set_char_range(Some(egui::text::CCursorRange::one(
                    egui::text::CCursor::new(text[..a + link.len()].chars().count()),
                )));
                st.store(ui.ctx(), input);
                ui.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Paste(_))));
                pasted = None;
            }
        }
        pills.retain(|(l, _)| text.contains(l.as_str()));
        let labels = pills.clone();
        let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap: f32| {
            let mut job = LayoutJob::default();
            job.wrap.max_width = wrap;
            let mut rest = text.as_str();
            while let Some((i, label, url)) = labels
                .iter()
                .filter_map(|(l, u)| rest.find(l.as_str()).map(|i| (i, l, u)))
                .min_by_key(|x| x.0)
            {
                job.append(&rest[..i], 0.0, fmt.clone());
                rest = &rest[i + label.len()..];
                // A custom emoji: room for its image, and its shortcode out of sight (too small to
                // see, and clear).
                if url.starts_with("mxc://") {
                    job.append("", EMOTE, fmt.clone());
                    job.append(
                        label,
                        0.0,
                        TextFormat {
                            font_id: FontId::proportional(HIDDEN),
                            color: Color32::TRANSPARENT,
                            ..fmt.clone()
                        },
                    );
                    continue;
                }
                job.append("", PILL_LEAD, fmt.clone());
                job.append(label, 0.0, fmt.clone());
                // (Room for the pill's rounded end, and a gap before what follows: as the
                // timeline's.)
                job.append("", PILL_TAIL, fmt.clone());
            }
            job.append(rest, 0.0, fmt.clone());
            ui.fonts_mut(|f| f.layout_job(job))
        };
        let before = text.clone();
        // (The keys egui would otherwise move or drop the focus on, while they mean something
        // here.)
        let keys = egui::EventFilter {
            horizontal_arrows: true,
            vertical_arrows: true,
            // (And Tab in a rich list, which moves its item in.)
            tab: m.tabbing || (self.rich_on() && self.rich.listed()),
            escape: esc || !m.cands.is_empty(),
        };
        // (The rich composer lays its text out itself, leaving the same room for pills.)
        let layouter: crate::rte::Layouter = match layout {
            Some(layout) => layout,
            None => &mut layouter,
        };
        let out = build(TextEdit::multiline(text).id(input).desired_rows(1))
            .event_filter(keys)
            .layouter(layouter)
            .show(ui);
        let edit = out.response.response.clone();
        // A pill is one thing: an edit that takes part of it takes it all, and the cursor steps
        // over it.
        {
            let mut st = out.state.clone();
            let mut moved = None;
            if let Some((fixed, at)) = pill_whole(&before, text, pills) {
                *text = fixed;
                moved = Some((at, at));
            }
            let spans: Vec<(usize, usize)> = pills
                .iter()
                .flat_map(|(l, _)| {
                    text.match_indices(l.as_str()).map(|(i, _)| {
                        (
                            text[..i].chars().count(),
                            text[..i + l.len()].chars().count(),
                        )
                    })
                })
                .collect();
            let was_id = input.with("cursor");
            let was: usize = ui.ctx().data(|d| d.get_temp(was_id)).unwrap_or(0);
            // Into a pill from one side comes out of the other; a click inside lands on the nearer
            // edge.
            let snap = |i: usize| {
                spans
                    .iter()
                    .find(|(a, b)| *a < i && i < *b)
                    .map_or(i, |&(a, b)| {
                        if was <= a {
                            b
                        } else if was >= b {
                            a
                        } else if i - a < b - i {
                            a
                        } else {
                            b
                        }
                    })
            };
            if let Some(r) = st.cursor.char_range() {
                let now: (usize, usize) = (r.primary.index.into(), r.secondary.index.into());
                let (p, q) = moved.unwrap_or(now);
                let to = (snap(p), snap(q));
                if moved.is_some() || to != now {
                    st.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                        egui::text::CCursor::new(to.1),
                        egui::text::CCursor::new(to.0),
                    )));
                    st.store(ui.ctx(), input);
                    ui.ctx().request_repaint();
                }
                ui.ctx().data_mut(|d| d.insert_temp(was_id, to.0));
            }
        }
        if let Some(p) = pasted
            && let (new, Some(end)) = pill_paste(text, &p)
        {
            pills.extend(new);
            // The cursor was after the link: now after its pill.
            let mut state = out.state.clone();
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(
                    egui::text::CCursor::new(text[..end].chars().count()),
                )));
            state.store(ui.ctx(), input);
            ui.ctx().request_repaint();
        } else {
            let at = |byte: usize| {
                out.galley
                    .pos_from_cursor(egui::text::CCursor::new(text[..byte].chars().count()))
                    .translate(out.galley_pos.to_vec2())
            };
            let painter = ui.painter().with_clip_rect(out.text_clip_rect);
            let hover = edit.hover_pos();
            let mut over = None;
            for (label, url) in pills.iter() {
                for (i, _) in text.match_indices(label.as_str()) {
                    let (a, b) = (at(i), at(i + label.len()));
                    if url.starts_with("mxc://") {
                        let r = Rect::from_center_size(
                            pos2(a.left() - EMOTE / 2.0, a.center().y),
                            Vec2::splat(EMOTE),
                        );
                        if out.text_clip_rect.intersects(r) {
                            self.paint_emote(ui, r, url);
                        }
                        if hover.is_some_and(|p| r.contains(p)) {
                            over = Some(label.trim_matches(PILL_MARK).to_owned());
                        }
                        continue;
                    }
                    paint_pill(&painter, a, b, url, label.trim_matches(PILL_MARK), &fmt);
                    if hover.is_some_and(|p| {
                        Rect::from_min_max(pos2(a.left() - PILL_LEAD, a.top()), b.right_bottom())
                            .contains(p)
                    }) {
                        over = Some(url.clone());
                    }
                }
            }
            // Hovering a pill says where it goes.
            if let Some(url) = over {
                edit.clone().on_hover_text_at_pointer(url);
            }
        }
        // The mention list, growing up from the input's top edge.
        if !m.cands.is_empty() {
            let mut clicked = None;
            egui::Area::new(input.with("mentions"))
                .order(egui::Order::Foreground)
                .pivot(egui::Align2::LEFT_BOTTOM)
                .fixed_pos(edit.rect.left_top() - Vec2::new(0.0, SPACE_1_5X))
                .show(ui.ctx(), |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.set_width(edit.rect.width().min(360.0));
                        for (n, (c_, url)) in m.cands.iter().enumerate() {
                            let bg = ui.painter().add(egui::Shape::Noop);
                            let row = ui
                                .scope_builder(egui::UiBuilder::new().sense(Sense::click()), |ui| {
                                    ui.horizontal(|ui| {
                                        ui.set_width(ui.available_width());
                                        if !url.starts_with("emoji:") {
                                            self.avatar(
                                                ui,
                                                c_.avatar.as_ref(),
                                                &c_.id,
                                                &c_.name,
                                                24.0,
                                            );
                                            ui.add(
                                                Label::new(RichText::new(&c_.name))
                                                    .selectable(false),
                                            );
                                            ui.add(
                                                Label::new(
                                                    RichText::new(&c_.id)
                                                        .size(FONT_SIZE_BODY_XS)
                                                        .color(c(TEXT_SECONDARY)),
                                                )
                                                .truncate()
                                                .selectable(false),
                                            );
                                        } else if c_.id.starts_with("mxc://") {
                                            let (r, _) = ui.allocate_exact_size(
                                                Vec2::splat(SPACE_6X),
                                                Sense::hover(),
                                            );
                                            self.paint_emote(ui, r, &c_.id);
                                            ui.add(
                                                Label::new(RichText::new(&c_.name))
                                                    .selectable(false),
                                            );
                                        } else {
                                            ui.add(
                                                Label::new(
                                                    Text::plain(
                                                        &c_.name,
                                                        FONT_SIZE_HEADING_SM,
                                                        ui.visuals().text_color(),
                                                    )
                                                    .job,
                                                )
                                                .selectable(false),
                                            );
                                            ui.add(
                                                Label::new(RichText::new(&c_.id)).selectable(false),
                                            );
                                        }
                                    })
                                })
                                .response;
                            if n == self.ac_sel || row.hovered() {
                                ui.painter().set(
                                    bg,
                                    egui::Shape::rect_filled(
                                        row.rect.expand(SPACE_0_5X),
                                        4.0,
                                        if n == self.ac_sel {
                                            c(SELECTED)
                                        } else {
                                            veil(8)
                                        },
                                    ),
                                );
                            }
                            if row
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                clicked = Some(n);
                            }
                        }
                    });
                });
            if let (Some(n), Some((start, cur))) = (clicked, m.token) {
                Self::pick_mention(ui.ctx(), input, text, pills, start, cur, &m.cands[n]);
            }
        }
        out
    }

    pub(crate) fn composer(&mut self, ui: &mut egui::Ui) {
        if self.forward_bar(ui) {
            return;
        }
        // (The frame it changes in is laid out again unseen: its bar comes or goes, and the panel
        // is for a frame the height it was.)
        if self.rich_adopt() {
            ui.ctx()
                .request_discard("the composer changed between rich and plain");
        }
        self.link_modal(
            ui.ctx(),
            egui::Id::unique(("composer input", self.in_thread)),
        );
        let (indent, gap) = columns(self.in_thread);
        // The input's box starts its own margin left of the body column (where the gap allows), so
        // what is typed, in the timeline's font, starts where the timeline's text does.
        let inset = (gap - ui.spacing().item_spacing.x).min(8.0);
        egui::Panel::bottom(if self.in_thread {
            "thread composer"
        } else {
            "composer"
        })
        .show(ui, |ui| {
            ui.add_space(SPACE_1_5X);
            // What could not be sent (the first of it says why), and a way to try it all again.
            if let Some(e) = self.items.iter().find_map(|i| i.failed.clone()) {
                let room = self.selected.clone();
                let (mut retry, mut delete) = (false, false);
                ui.horizontal(|ui| {
                    ui.add_space(SPACE_3X);
                    egui::Sides::new().shrink_left().truncate().show(
                        ui,
                        |ui| {
                            let why = tf!("Message sending failed: {e}", e);
                            ui.label(
                                RichText::new(&why)
                                    .size(FONT_SIZE_BODY_SM)
                                    .color(c(CRITICAL)),
                            )
                            .on_hover_text(why);
                        },
                        |ui| {
                            ui.add_space(SPACE_3X);
                            let act = Act::DestructiveSecondary;
                            delete = ui.add(action(tr("Delete all"), act)).clicked();
                            retry = ui.add(action(tr("Retry all"), Act::Secondary)).clicked();
                        },
                    );
                });
                if let Some(room) = room {
                    if retry {
                        self.send(Cmd::Retry(room.clone(), None));
                    }
                    // (Local echoes: dropped from the queue, with nothing to undo.)
                    for i in self.items.iter().filter(|i| delete && i.failed.is_some()) {
                        self.send(Cmd::Redact(room.clone(), i.id.clone()));
                    }
                }
                ui.add_space(SPACE_1X);
            }
            // What the message is attached to, above the input.
            let context = match &self.compose {
                Compose::New => None,
                Compose::Reply(_, who, what, media) => {
                    Some((tf!("Replying to {who}", who), what.clone(), media.clone()))
                }
            };
            if let Some((title, quote, media)) = context {
                let row = ui
                    .horizontal(|ui| {
                        ui.add_space(SPACE_3X);
                        ui.add(
                            Label::new(
                                bold(title).size(FONT_SIZE_BODY_SM).color(c(TEXT_SECONDARY)),
                            )
                            .selectable(false),
                        );
                        // An image or video as its thumbnail (once that is here: it is, for one on
                        // screen), else its first line.
                        match media
                            .filter(|m| self.tex(ui.ctx(), &format!("t:{}", m.key)).is_some())
                        {
                            Some(m) => self.thumb(ui, &m, 32.0),
                            None => {
                                ui.add(
                                    Label::new(plain_job(
                                        quote.lines().next().unwrap_or(""),
                                        FONT_SIZE_BODY_SM,
                                        c(TEXT_SECONDARY),
                                    ))
                                    .truncate()
                                    .selectable(false),
                                );
                            }
                        }
                    })
                    .response
                    .rect;
                ui.painter().rect_filled(
                    Rect::from_min_size(row.left_top(), Vec2::new(2.0, row.height())),
                    1.0,
                    c(ACCENT),
                );
                ui.add_space(SPACE_1X);
            }
            if !self.in_thread && self.voice_row(ui, indent + AVATAR + gap) {
                ui.add_space(SPACE_1_5X);
                return;
            }
            // Rich text: its formats, over the row.
            if self.rich_on() {
                self.rich_bar(ui, indent + AVATAR + gap);
            }
            // The row is as tall as the input (which grows with its lines), and all in it is
            // centred on that: the height is last frame's, since the buttons are placed before
            // the input is, and where that proves wrong the frame is laid out again unseen.
            let tall = egui::Id::unique(("composer height", self.in_thread));
            let was: f32 = ui.ctx().data(|d| d.get_temp(tall)).unwrap_or(SPACE_8X);
            let row = Vec2::new(ui.available_width(), was);
            // (The input's own height is what is remembered: the row's is never less than it was
            // asked for, so would not come back down.)
            let mut now = was;
            ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), {
                |ui| {
                    let enabled = self.selected.is_some();
                    ui.add_enabled_ui(enabled, |ui| {
                        if !self.draft.trim().is_empty() {
                            if self.icon_button(ui, "send").clicked() {
                                self.send_draft();
                            }
                        } else if self.compose == Compose::New {
                            let plus = self.icon_button(ui, "plus");
                            egui::Popup::menu(&plus).style(menu_style).show(|ui| {
                                let clicked = ui.button(tr("Send attachment")).clicked();
                                if let Some(id) = self.selected.clone()
                                    && let Some(path) = files::pick(clicked, "attach", false, false)
                                        .into_iter()
                                        .next()
                                {
                                    self.upload(id, path);
                                }
                                if ui.button(tr("Send voice message")).clicked() {
                                    self.record_voice();
                                }
                                if ui.button(tr("Share location")).clicked() {
                                    self.ask_share();
                                }
                            });
                        }
                    });
                    if enabled {
                        let b = self.icon_button(ui, "react").on_hover_text(tr("Emoji"));
                        if b.clicked() {
                            self.emoji = Some((None, b.rect.left_top()));
                            let for_edit = egui::Id::unique("emoji for edit");
                            ui.ctx().data_mut(|d| d.insert_temp(for_edit, false));
                        }
                    }
                    if enabled && self.rich_button(ui) {
                        self.toggle_rich();
                    }
                    // The input, as an edit's is: mentions completed over it, pills in it (the
                    // list's keys go first).
                    let input = egui::Id::unique(("composer input", self.in_thread));
                    let (mut draft, mut pills) = (
                        std::mem::take(&mut self.draft),
                        std::mem::take(&mut self.draft_pills),
                    );
                    let m = self.mention_keys(ui, input, &mut draft, &mut pills, enabled);
                    // Rich text: the draft is its document's text, which is styled as that is.
                    let rich = self.rich_on();
                    if rich {
                        self.rich_keys(ui, input, m.focused, &mut draft);
                    }
                    let doc = rich.then(|| self.rich.doc());
                    // A reply is abandoned here (or with Esc), not by sending.
                    let esc = self.lightbox.is_none()
                        && self.menu.is_none()
                        && self.emoji.is_none()
                        && self.history.is_none()
                        && self.switcher.is_none()
                        && ui.input(|i| i.key_pressed(egui::Key::Escape));
                    if self.compose != Compose::New
                        && (self
                            .icon_button(ui, "close")
                            .on_hover_text(tr("Cancel"))
                            .clicked()
                            || esc)
                    {
                        self.cancel_compose();
                    }
                    // (Short in a thread: a hint that wraps in the narrow panel makes its composer
                    // taller than the room's.)
                    let hint = if matches!(self.compose, Compose::Reply(..)) || self.in_thread {
                        tr("Reply…")
                    } else {
                        tr("Message…")
                    };
                    // The input starts where the timeline's message bodies do, leaving the avatar
                    // column: with several accounts, who we are talking as here
                    // goes in it.
                    let me = self
                        .acting
                        .clone()
                        .filter(|_| enabled && self.accounts.len() > 1)
                        .and_then(|u| self.accounts.iter().find(|a| a.user == u).cloned());
                    // Enter sends; Shift-Enter is a line break (what Enter is to a multiline edit).
                    // ponytail: the input grows with its lines without limit; scroll it past a
                    // dozen if essays get pasted.
                    let send = enabled
                        && m.focused
                        && ui.input_mut(|i| {
                            !i.modifiers.shift && i.consume_key(i.modifiers, egui::Key::Enter)
                        });
                    let fmt = TextFormat {
                        font_id: FontId::proportional(BODY),
                        color: ui
                            .visuals()
                            .override_text_color
                            .unwrap_or_else(|| ui.visuals().widgets.inactive.text_color()),
                        ..Default::default()
                    };
                    // Up off the top of the input: into the timeline, editing our last message.
                    let top: bool = ui.ctx().data(|d| d.get_temp(input)).unwrap_or(true);
                    if m.focused
                        && m.cands.is_empty()
                        && top
                        // (Not with shift, which selects.)
                        && ui.input_mut(|i| {
                            !i.modifiers.shift
                                && i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
                        })
                    {
                        self.edit_step(-1);
                    }
                    let width = ui.available_width() - indent - AVATAR - gap + inset;
                    // (A hint would be under a list's first bullet.)
                    let hint = if doc.as_ref().is_some_and(|d| !d.plain()) {
                        ""
                    } else {
                        hint
                    };
                    let mut layout = doc
                        .as_ref()
                        .map(|d| crate::rte::layouter(d, pills.clone(), fmt.color));
                    let under = ui.painter().add(egui::Shape::Noop);
                    let out = self.mention_field(
                        ui,
                        input,
                        &mut draft,
                        &mut pills,
                        &m,
                        fmt,
                        false,
                        layout.as_mut().map(|l| l as crate::rte::Layouter),
                        |t| {
                            // (No hint is none given: the field with an empty one is clipped
                            // to it, and shows nothing of an empty quote or list.)
                            let t = match hint.is_empty() {
                                true => t,
                                false => t.hint_text(hint),
                            };
                            t.font(FontId::proportional(BODY))
                                .margin(FIELD)
                                .desired_width(width)
                                .interactive(enabled)
                                // (No box around it, nor a ring when it has the focus: the
                                // panel is the input.)
                                .frame(egui::Frame::NONE.inner_margin(FIELD))
                                .min_size(Vec2::new(0.0, SPACE_8X))
                                .vertical_align(Align::Center)
                        },
                    );
                    (self.draft, self.draft_pills) = (draft, pills);
                    let on_top = out
                        .cursor_range
                        .is_none_or(|r| out.galley.layout_from_cursor(r.primary).row == 0);
                    ui.ctx().data_mut(|d| d.insert_temp(input, on_top));
                    match &doc {
                        Some(doc) => crate::rte::marks(ui, doc, &out, under),
                        None => self.format_bar(ui, input, &out),
                    }
                    let edit = out.response.response;
                    now = edit.rect.height().max(SPACE_8X);
                    if let Some(a) = me {
                        let who = self
                            .selected
                            .as_ref()
                            .and_then(|id| self.rooms.iter().find(|r| &r.id == id))
                            .map(|r| r.who.clone())
                            .filter(|w| !w.is_empty())
                            .unwrap_or_else(|| vec![a.user.clone()]);
                        // The account talking left the list (toggled off, logged out): another of
                        // the room's takes over.
                        if !who.contains(&a.user) {
                            self.act_as(who[0].clone());
                        }
                        ui.add_space(gap - ui.spacing().item_spacing.x - inset);
                        let resp = self
                            .avatar(ui, a.avatar.as_ref(), a.user.as_str(), &a.name, AVATAR)
                            .on_hover_text(tf!("Talking as {0}", 0 = a.user));
                        // The line and avatar are who is talking; with more of our accounts in the
                        // room, the avatar picks another.
                        self.account_line(
                            ui,
                            Rect::from_min_size(
                                pos2(ui.clip_rect().left(), resp.rect.top()),
                                Vec2::new(3.0, AVATAR),
                            ),
                            std::slice::from_ref(&a.user),
                        ); // against the panel's edge
                        // Whether the room is to be trusted: green with everyone in it verified,
                        // red with an unverified device about.
                        if let Some(id) = self.selected.clone() {
                            self.trust_mark(
                                ui,
                                id.as_str(),
                                resp.rect.right_bottom() - Vec2::splat(SPACE_1X),
                                14.0,
                            );
                        }
                        if who.len() > 1 {
                            egui::Popup::menu(
                                &resp.on_hover_cursor(egui::CursorIcon::PointingHand),
                            )
                            .style(menu_style)
                            .show(|ui| {
                                for u in &who {
                                    if ui
                                        .selectable_label(*u == a.user, tf!("Talk as {u}", u))
                                        .clicked()
                                    {
                                        self.act_as(u.clone());
                                        ui.close();
                                    }
                                }
                            });
                        }
                    }
                    if std::mem::take(&mut self.focus_composer) {
                        edit.request_focus();
                    }
                    // Others see us typing (the SDK paces the notices).
                    if edit.changed()
                        && let Some(room) = self.selected.clone()
                    {
                        self.send(Cmd::Typing(room, !self.draft.is_empty()));
                    }
                    if send {
                        self.send_draft();
                    }
                }
            });
            if (now - was).abs() > 0.5 {
                ui.ctx().data_mut(|d| d.insert_temp(tall, now));
                ui.ctx().request_discard("the composer's height changed");
            }
            ui.add_space(SPACE_1_5X);
        });
    }
}

/// A mention being typed in an input, from `Maser::mention_keys` to `Maser::mention_field`:
/// its span in the text (bytes), what it could be, and whether the input has the keyboard
/// (and Tab, while there is something to complete).
struct Mentioning {
    token: Option<(usize, usize)>,
    cands: Vec<(Member, String)>,
    focused: bool,
    tabbing: bool,
}

/// What editing a message starts from (an emote as the command that makes one) and its pills
/// (the mentions its HTML has); `None` for what cannot be edited as text.
// ponytail: a mention is found again by its label in the body; one sent under other words stays
// plain text (and is sent so).
fn edit_text(i: &Item) -> Option<(String, Vec<(String, String)>)> {
    let Kind::Msg {
        body,
        html,
        emote,
        media: None,
        loc: None,
        removed: false,
    } = &i.kind
    else {
        return None;
    };
    if !i.editable {
        return None;
    }
    Some(edit_pills(
        if *emote {
            format!("/me {body}")
        } else {
            body.clone()
        },
        html.as_deref(),
    ))
}

/// A message's plain text with the mentions its HTML has as pills: (the text, the pills).
fn edit_pills(mut text: String, html: Option<&str>) -> (String, Vec<(String, String)>) {
    let (mut pills, mut from) = (vec![], 0);
    for (name, url) in html
        .map(|h| rich(h, "", BODY, Color32::WHITE).inline(BODY).mentions())
        .unwrap_or_default()
    {
        let Some(at) = text[from..].find(&name).map(|n| from + n) else {
            continue;
        };
        let label = format!("{PILL_MARK}{name}{PILL_MARK}");
        text.replace_range(at..at + name.len(), &label);
        from = at + label.len();
        if !pills.contains(&(label.clone(), url.clone())) {
            pills.push((label, url));
        }
    }
    (text, pills)
}

#[test]
fn edit_pills_keeps_mentions() {
    assert_eq!(edit_pills("hi".to_owned(), None), ("hi".to_owned(), vec![]));
    let url = "https://matrix.to/#/@zed:hs";
    let pill = format!("{PILL_MARK}Zed{PILL_MARK}");
    assert_eq!(
        edit_pills(
            "ask Zed now".to_owned(),
            Some(&format!("ask <a href=\"{url}\">Zed</a> now"))
        ),
        (
            format!("ask {pill} now"),
            vec![(pill.clone(), url.to_owned())]
        )
    );
    // And as it is sent again: the mention it was.
    assert_eq!(
        pill_expand(&format!("ask {pill} now"), &[(pill, url.to_owned())]),
        format!("ask [Zed]({url}) now")
    );
}

/// What an edit (`before` to `after`) should have been, had it treated pills (their labels in the
/// text) as single characters: one that cut into a pill takes all of it. The text and where the
/// cursor goes (in chars), or `None` for an edit that left every pill whole.
fn pill_whole(before: &str, after: &str, pills: &[(String, String)]) -> Option<(String, usize)> {
    if before == after {
        return None;
    }
    // What changed: `before[cut]` became `ins`.
    let p = before
        .char_indices()
        .zip(after.chars())
        .find(|((_, x), y)| x != y)
        .map_or(before.len().min(after.len()), |((i, _), _)| i);
    let s: usize = before[p..]
        .chars()
        .rev()
        .zip(after[p..].chars().rev())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len_utf8())
        .sum();
    let (cut, ins) = (p..before.len() - s, &after[p..after.len() - s]);
    let hit = pills
        .iter()
        .flat_map(|(l, _)| {
            before
                .match_indices(l.as_str())
                .map(|(i, _)| i..i + l.len())
        })
        .find(|r| {
            if cut.is_empty() {
                r.start < cut.start && cut.start < r.end
            } else {
                cut.start < r.end
                    && r.start < cut.end
                    && !(cut.start <= r.start && r.end <= cut.end)
            }
        })?;
    let (from, to) = (cut.start.min(hit.start), cut.end.max(hit.end));
    let fixed = format!("{}{ins}{}", &before[..from], &before[to..]);
    let at = fixed[..from + ins.len()].chars().count();
    Some((fixed, at))
}

#[test]
fn pill_whole_takes_the_pill() {
    let pill = format!("{PILL_MARK}Alice{PILL_MARK}");
    let pills = [(pill.clone(), String::new())];
    let text = format!("hi {pill} there");
    // Backspace after it (its closing mark goes): all of it goes.
    let after = format!("hi {PILL_MARK}Alice there");
    assert_eq!(
        pill_whole(&text, &after, &pills),
        Some(("hi  there".to_owned(), 3))
    );
    // Typing inside replaces it; edits elsewhere, and selecting it whole, are left alone.
    assert_eq!(
        pill_whole(
            &text,
            &format!("hi {PILL_MARK}AlXice{PILL_MARK} there"),
            &pills
        ),
        Some(("hi X there".to_owned(), 4))
    );
    assert_eq!(
        pill_whole(&text, &format!("hi {pill} there!"), &pills),
        None
    );
    assert_eq!(pill_whole(&text, "hi  there", &pills), None);
}
