//! The message timeline: rows, day pills and scroll anchoring.

use super::*;

/// Local calendar day (days from CE) of a timestamp and its separator label; the year only
/// outside the current one.
pub(crate) fn day_of(ts: u64) -> (i32, String) {
    use chrono::{Datelike, TimeZone};
    // (Asked of every item every frame, and chrono's answer is not cheap: remembered by the
    // quarter of an hour, which every time zone's days begin on.)
    type Seen = std::cell::RefCell<HashMap<(u64, i18n::Lang), (i32, String)>>;
    thread_local! { static SEEN: Seen = Default::default(); }
    if let Some(known) = SEEN.with_borrow(|s| s.get(&(ts / 900_000, i18n::lang())).cloned()) {
        return known;
    }
    let Some(t) = chrono::Local.timestamp_millis_opt(ts as i64).single() else {
        return (0, String::new());
    };
    let label = if t.year() == chrono::Local::now().year() {
        t.format_localized(tr("%A, %-d %B"), i18n::locale())
    } else {
        t.format_localized(tr("%A, %-d %B %Y"), i18n::locale())
    };
    let out = (t.num_days_from_ce(), label.to_string());
    SEEN.with_borrow_mut(|s| s.insert((ts / 900_000, i18n::lang()), out.clone()));
    out
}

/// What the timeline lays out, measures and scrolls by: a message, or a run of state changes
/// (which fold into a line), with the day pill above it where it is the first of its day.
pub(crate) struct Block {
    items: std::ops::Range<usize>,
    pill: Option<String>,
    /// The day it is in (what the sticky day shows while it is at the top).
    day: String,
    /// A message straight after another from the same sender: no avatar or name.
    grouped: bool,
    run: bool,
}

impl Block {
    /// What a remembered height was measured for: another shape of the same block is measured
    /// afresh.
    fn sig(&self) -> u64 {
        (self.items.len() as u64) << 2 | (self.pill.is_some() as u64) << 1 | self.grouped as u64
    }
}

/// The items as blocks. Day pills (laser's rule): above the first item of each day, and above the
/// very first only once the room start is loaded, so a partial load doesn't begin with one.
pub(crate) fn blocks(items: &[Item], at_start: bool) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::with_capacity(items.len());
    let mut last_day: Option<i32> = None;
    let mut prev: Option<(&str, u64)> = None;
    for (n, i) in items.iter().enumerate() {
        let (d, day) = day_of(i.ts);
        let new_day = last_day.is_some_and(|l| l != d) || (last_day.is_none() && at_start);
        last_day = Some(d);
        if new_day {
            prev = None;
        }
        let run = matches!(i.kind, Kind::State(_));
        if run
            && !new_day
            && let Some(b) = out.last_mut().filter(|b| b.run)
        {
            b.items.end = n + 1;
            continue;
        }
        let grouped = !run
            && prev.is_some_and(|(s, t)| s == i.sender_id && i.ts.saturating_sub(t) < 5 * 60_000);
        prev = (!run).then_some((i.sender_id.as_str(), i.ts));
        out.push(Block {
            items: n..n + 1,
            pill: new_day.then(|| day.clone()),
            day,
            grouped,
            run,
        });
    }
    out
}

/// What a block not yet measured is taken to be tall (the scrollbar's guess; a row is measured
/// before it comes into view).
const ROW_GUESS: f32 = 48.0;
/// How far past the view's edges rows are laid out, so their heights are known before they show.
const OVER: f32 = 600.0;
/// The typing line's height.
const TYPING: f32 = 26.0;

pub(crate) const DAY_PILL: f32 = SPACE_6X;
/// Seconds the sticky day stays after the last scroll.
const STICKY_DAY: f64 = 3.0;

/// The avatar column at the left of every timeline row (the composer keeps to it too). A row's
/// hh:mm goes in it (under the avatar, where there is one): shown while the row is hovered,
/// always on the newest item.
pub(crate) const AVATAR: f32 = SPACE_8X;

/// How far in from the panel's own margin (a grid unit) the avatar column starts, and the gap
/// between it and the message bodies: two grid units from the edge and two between (Element
/// Web has about three of each, which reads loose beside the rest of the app). The thread
/// panel is too narrow for either: flush left there, and a grid unit between.
pub(crate) fn columns(thread: bool) -> (f32, f32) {
    if thread { (0.0, 8.0) } else { (8.0, 16.0) }
}
/// Element Web's group layout (EventTileView.module.css): body-md text on a 22 px line with
/// 1 px above and 3 px below, so single lines pitch at 26 px and wrapped ones at 22 px.
pub(crate) const BODY: f32 = FONT_SIZE_BODY_MD;
pub(crate) const LINE: f32 = 22.0;
pub(crate) const LINE_PAD: (f32, f32) = (1.0, 3.0);
/// Kept clear at the right of message text: where the read receipts go (three faces and a count).
pub(crate) const RECEIPTS: f32 = SPACE_20X;

/// The same in the (narrow) thread panel: only what this message's own pile takes, so text
/// reflows as readers arrive rather than every message giving up the full margin.
fn thread_margin(readers: usize) -> f32 {
    match readers {
        0 => 24.0,
        1..=4 => 18.0 + 12.0 * readers as f32,
        _ => RECEIPTS,
    }
}

/// A red (!): something of ours could not be sent.
pub(crate) fn bang(p: &egui::Painter, at: egui::Pos2) {
    p.circle_filled(at, 7.0, c(CRITICAL));
    p.text(
        at,
        egui::Align2::CENTER_CENTER,
        "!",
        FontId::proportional(FONT_SIZE_BODY_XS),
        Color32::WHITE,
    );
}

/// How sending one of ours stands, where its read receipts will go (at the first face's place):
/// an empty circle while it is queued, a ticked one once the server has it, a red (!) if it could
/// not be sent.
fn send_status(ui: &egui::Ui, y: f32, i: &Item) {
    let at = pos2(ui.max_rect().right() - SPACE_4X, y);
    let p = ui.painter();
    let hint = match &i.failed {
        Some(e) => {
            bang(p, at);
            tf!("Message sending failed: {e}", e)
        }
        None => {
            let line = Stroke::new(1.5, c(TEXT_SECONDARY));
            p.circle_stroke(at, 6.0, line);
            if !i.local {
                let tick = [(-3.0, 0.0), (-1.0, 2.5), (3.0, -2.5)];
                p.line(tick.iter().map(|d| at + Vec2::from(*d)).collect(), line);
            }
            if i.local {
                tr("Sending…")
            } else {
                tr("Sent")
            }
            .to_owned()
        }
    };
    ui.interact(
        Rect::from_center_size(at, Vec2::splat(SPACE_4X)),
        ui.id().with(("send status", &i.id)),
        Sense::hover(),
    )
    .on_hover_text(hint);
}

/// `y`: centre of the line of the row it goes beside; shown while the pointer is on the row's tile.
pub(crate) fn stamp(ui: &egui::Ui, row: Rect, indent: f32, y: f32, ts: u64, always: bool) {
    let full = Rect::from_min_max(
        pos2(ui.max_rect().left(), row.top()),
        pos2(ui.max_rect().right(), row.bottom()),
    );
    if always || ui.rect_contains_pointer(full) {
        ui.painter().text(
            pos2(row.left() + indent + AVATAR / 2.0, y),
            egui::Align2::CENTER_CENTER,
            clock(ts),
            FontId::proportional(FONT_SIZE_BODY_XS),
            c(TEXT_DISABLED),
        );
    }
}

/// An in-flow day pill: a full-width band (so the stuck copy can take its place), 8 px margins.
pub(crate) fn day_pill(ui: &mut egui::Ui, label: &str) -> Rect {
    ui.add_space(SPACE_2X);
    let (band, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), DAY_PILL), Sense::hover());
    paint_day_pill(ui.painter(), band, label, 1.0);
    ui.add_space(SPACE_2X);
    band
}

pub(crate) fn paint_day_pill(p: &egui::Painter, band: Rect, label: &str, alpha: f32) {
    let galley = p.layout_no_wrap(
        label.to_owned(),
        FontId::new(FONT_SIZE_BODY_XS, bold_family()),
        c(TEXT_SECONDARY).gamma_multiply(alpha),
    );
    let pill = Rect::from_center_size(
        band.center(),
        Vec2::new(galley.size().x + SPACE_6X, DAY_PILL),
    );
    p.rect_filled(pill, DAY_PILL / 2.0, c(SELECTED).gamma_multiply(alpha));
    p.galley(
        pill.center() - galley.size() / 2.0,
        galley,
        Color32::PLACEHOLDER,
    );
}

impl Maser {
    pub(crate) fn reactions(&mut self, ui: &mut egui::Ui, i: &Item) {
        if i.reactions.is_empty() {
            return;
        }
        let Some(room) = self.selected.clone() else {
            return;
        };
        ui.add_space(SPACE_1X);
        ui.horizontal_wrapped(|ui| {
            // Chips: smaller than buttons, and pills.
            let s = ui.spacing_mut();
            (s.item_spacing, s.button_padding, s.interact_size.y) = (
                Vec2::splat(SPACE_1X),
                Vec2::new(SPACE_2X, SPACE_0_5X),
                SPACE_6X,
            );
            for (key, by, mine) in &i.reactions {
                let count = by.len();
                // A custom emoji (its key is the image's URI) is painted in the room left for it
                // ahead of the count.
                let custom = key.starts_with("mxc://");
                let mut label = Text::plain(
                    &if custom {
                        count.to_string()
                    } else {
                        format!("{key} {count}")
                    },
                    FONT_SIZE_BODY_SM,
                    ui.visuals().text_color(),
                )
                .job;
                if custom {
                    label.sections[0].leading_space = 20.0;
                }
                let mut chip = ui.add(
                    egui::Button::new(label)
                        .corner_radius(SPACE_3X)
                        .selected(*mine),
                );
                if custom {
                    self.paint_emote(
                        ui,
                        Rect::from_center_size(
                            pos2(
                                chip.rect.left() + ui.spacing().button_padding.x + SPACE_2X,
                                chip.rect.center().y,
                            ),
                            Vec2::splat(SPACE_4X),
                        ),
                        key,
                    );
                }
                // Pointed at: who gave it, and what it is called.
                let name = if custom {
                    self.emote_name(key)
                } else {
                    emojis::get(key)
                        .and_then(|e| e.shortcode())
                        .map(|s| format!(":{s}:"))
                }
                .unwrap_or_else(|| key.clone());
                let who = listed(by);
                chip = chip.on_hover_text(tf!("{who} reacted with {name}", who, name));
                if chip.clicked() {
                    self.send(Cmd::React(room.clone(), i.id.clone(), key.clone()));
                }
            }
        });
        ui.add_space(SPACE_1X);
    }

    /// Who has read up to here, the latest first: faces at the right of a row, centred on `y`
    /// (message text keeps RECEIPTS clear of that edge), taking no room of their own. Click
    /// for everyone and when they got here.
    fn facepile(&mut self, ui: &mut egui::Ui, y: f32, who: &[(String, u64)]) {
        const FACE: f32 = SPACE_4X;
        let rect = Rect::from_center_size(
            pos2(ui.max_rect().right() - RECEIPTS / 2.0, y),
            Vec2::new(RECEIPTS, FACE),
        );
        let shown = if who.len() > 4 { 3 } else { who.len() };
        let mut x = rect.right() - SPACE_2X;
        let mut names = vec![];
        let mut tex = |m: &mut Maser, ui: &egui::Ui, avatar: Option<String>| {
            avatar.as_ref().and_then(|u| {
                m.tex(ui.ctx(), u).map(|t| t.0).or_else(|| {
                    if !m.images.contains_key(u) {
                        m.send(Cmd::Avatar(u.as_str().into()));
                    }
                    None
                })
            })
        };
        for (id, _) in &who[..shown] {
            let (name, avatar) = face(id);
            let tex = tex(self, ui, avatar);
            let r = Rect::from_min_size(pos2(x - FACE, rect.top()), Vec2::splat(FACE));
            // A ring in the background's colour sets each face off from the one it overlaps.
            ui.painter()
                .circle_filled(r.center(), FACE / 2.0 + 1.5, c(BG_CANVAS));
            paint_avatar(ui.painter(), r, tex, id, &name);
            names.push(name);
            x -= FACE - SPACE_1X;
        }
        if who.len() > shown {
            let more = ui.painter().layout_no_wrap(
                format!("+{}", who.len() - shown),
                FontId::proportional(FONT_SIZE_BODY_XS),
                c(TEXT_SECONDARY),
            );
            x -= 8.0 + more.size().x;
            ui.painter().galley(
                pos2(x, rect.center().y - more.size().y / 2.0),
                more,
                Color32::PLACEHOLDER,
            );
            names.push(tf!("and {0} more", 0 = who.len() - shown));
        }
        let resp = ui
            .interact(
                rect.with_min_x(x - SPACE_1X),
                ui.id().with(("read by", &who[0].0)),
                Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tf!("Read by {0}", 0 = names.join(", ")));
        egui::Popup::menu(&resp)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(260.0);
                ui.label(bold(tf!("Read by {0}", 0 = who.len())));
                egui::ScrollArea::vertical()
                    .max_height(320.0)
                    .show(ui, |ui| {
                        for (id, ts) in who {
                            let (name, avatar) = face(id);
                            let tex = tex(self, ui, avatar.clone());
                            // Today's by the clock, older ones by their day too.
                            let when = match (brief(*ts), clock(*ts)) {
                                _ if *ts == 0 => String::new(),
                                (day, at) if day == at => at,
                                (day, at) => format!("{day} {at}"),
                            };
                            let row = ui
                                .allocate_ui_with_layout(
                                    Vec2::new(ui.available_width(), 28.0),
                                    Layout::right_to_left(Align::Center),
                                    |ui| {
                                        ui.add(
                                            Label::new(
                                                RichText::new(when)
                                                    .size(FONT_SIZE_BODY_XS)
                                                    .color(c(TEXT_SECONDARY)),
                                            )
                                            .selectable(false),
                                        );
                                        ui.with_layout(
                                            Layout::left_to_right(Align::Center),
                                            |ui| {
                                                let (r, _) = ui.allocate_exact_size(
                                                    Vec2::splat(SPACE_6X),
                                                    Sense::hover(),
                                                );
                                                paint_avatar(ui.painter(), r, tex, id, &name);
                                                ui.add(
                                                    Label::new(
                                                        RichText::new(&name)
                                                            .size(FONT_SIZE_BODY_SM),
                                                    )
                                                    .truncate()
                                                    .selectable(false),
                                                );
                                            },
                                        );
                                    },
                                )
                                .response
                                .rect;
                            // Who they are: their page in the right panel.
                            let row = ui
                                .interact(row, ui.id().with(("reader", id)), Sense::click())
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(id);
                            if row.hovered() {
                                ui.painter()
                                    .rect_filled(row.rect.expand(SPACE_0_5X), 4.0, veil(8));
                            }
                            if row.clicked() {
                                self.panel = Panel::Member(Member {
                                    id: id.clone(),
                                    name,
                                    avatar: avatar.map(Into::into),
                                    resolved: true,
                                });
                                ui.close();
                            }
                        }
                    });
            });
    }

    /// The open room's (or thread's) messages. It scrolls itself, by item: where it is, is "this
    /// item's block, its bottom this many px under the view's bottom" (`top`; none: at the newest
    /// message, where it stays as more come), so history arriving above moves nothing, a resize
    /// keeps the bottom where it was, and nothing is laid out twice to find either out. Only the
    /// blocks in view (and `OVER` past it) are laid out; the rest are their remembered heights.
    pub(crate) fn timeline(&mut self, ui: &mut egui::Ui) {
        let (indent, gap) = columns(self.in_thread);
        // Nothing yet of a room or thread that is open (each has something: its creation, its
        // root): still loading, the spinner where its newest message will be.
        if self.items.is_empty() && self.selected.is_some() {
            if !self.at_start {
                self.paginate();
                let r = ui.available_rect_before_wrap();
                egui::Spinner::new().paint_at(
                    ui,
                    Rect::from_center_size(
                        pos2(r.center().x, r.bottom() - SPACE_5X),
                        Vec2::splat(SPACE_5X),
                    ),
                );
            }
            return;
        }
        let view = ui.available_rect_before_wrap();
        ui.allocate_rect(view, Sense::hover());
        let mut tl = ui.new_child(egui::UiBuilder::new().max_rect(view));
        tl.set_clip_rect(view.intersect(ui.clip_rect()));
        let ui = &mut tl;
        ui.spacing_mut().item_spacing.y = 0.0;
        let blocks = blocks(&self.items, self.at_start);
        let n = blocks.len();
        // ponytail: every block's height is looked up every frame (a hash each); keep running sums
        // if rooms with tens of thousands of loaded messages make that show.
        let hs: Vec<f32> = blocks
            .iter()
            .map(|b| {
                self.heights
                    .get(&self.items[b.items.start].id)
                    .filter(|(sig, _)| *sig == b.sig())
                    .map_or(ROW_GUESS, |(_, h)| *h)
            })
            .collect();
        let tail = if !self.typing.is_empty() || self.typing_hole {
            TYPING
        } else {
            0.0
        };
        let total = hs.iter().sum::<f32>() + tail;
        let block_of = |p: usize| blocks.partition_point(|b| b.items.end <= p);
        // Where we are: the block whose bottom is `below` px under the view's bottom edge (none:
        // at the newest message, and staying there as more come). By its bottom, as that is the
        // edge that holds still when the window is resized or the text rewraps.
        let mut top: Option<(usize, f32)> = self.top.as_ref().and_then(|(id, below)| {
            Some((
                block_of(self.items.iter().rposition(|i| i.id == *id)?),
                *below,
            ))
        });
        // To the newest message (a room just opened, something sent, the button).
        let jumped = std::mem::take(&mut self.rescroll) > 0;
        if jumped {
            top = None;
        }
        // A permalink's event: to the middle of the view (for a few frames: its height is a guess
        // until it has been laid out), or page back towards it.
        if let Some(g) = self.goto.clone() {
            match self.items.iter().rposition(|i| i.id == g.id) {
                Some(p) => {
                    let b = block_of(p);
                    top = Some((b, (hs[b] - view.height()) / 2.0));
                    self.flash = Some((g.id.clone(), t() + 2.5));
                    self.goto = (g.settle > 1).then(|| Goto {
                        settle: g.settle - 1,
                        ..g
                    });
                    ui.ctx().request_repaint();
                }
                None if g.pages < 30 && !self.at_start => {
                    if !self.paginating {
                        self.goto = Some(Goto {
                            pages: g.pages + 1,
                            ..g
                        });
                        self.paginate();
                    }
                }
                None => self.goto = None,
            }
        }
        // The wheel (ours while the pointer is on the timeline and nothing over it), the scrollbar
        // and the smoke hook: up is positive.
        let mut delta = self.inject_scroll.take().unwrap_or(0.0);
        if ui.rect_contains_pointer(view) {
            delta += ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.y));
        }
        // The keys, with this timeline's composer focused (or, for the room's, nothing): a page
        // is most of the view, Home is the top of what is loaded (which pages further back) and
        // End the newest. Home and End are the text's own while there is a draft.
        let focus = ui.memory(|m| m.focused());
        let input = egui::Id::unique(("composer input", self.in_thread));
        let overlay = self.lightbox.is_some()
            || self.menu.is_some()
            || self.emoji.is_some()
            || self.history.is_some()
            || self.switcher.is_some();
        if !overlay && (focus == Some(input) || (focus.is_none() && !self.in_thread)) {
            let ends = focus.is_none() || self.draft.is_empty();
            let mut key = |k| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
            if key(egui::Key::PageUp) {
                delta += view.height() * 0.9;
            }
            if key(egui::Key::PageDown) {
                delta -= view.height() * 0.9;
            }
            if ends && key(egui::Key::Home) {
                delta = f32::INFINITY;
            }
            if ends && key(egui::Key::End) {
                (top, delta) = (None, 0.0);
            }
        }
        let scrolled = delta != 0.0;
        // Up from the bottom: the newest block is where we are from here on.
        if delta > 0.0 && top.is_none() && n > 0 && total > view.height() {
            top = Some((n - 1, -tail));
        }
        if let Some((b, below)) = &mut top {
            *below += delta;
            // No further up than the top of what is loaded.
            *below = below.min(hs[..=*b].iter().sum::<f32>() - view.height());
            while *below >= hs[*b] && *b > 0 {
                *below -= hs[*b];
                *b -= 1;
            }
            while *below < 0.0 && *b + 1 < n {
                *b += 1;
                *below += hs[*b];
            }
            // The newest block's bottom (and the typing line's) is in view: at the bottom.
            if *b + 1 == n && *below <= 0.5 - tail {
                top = None;
            }
        }
        self.top = top.map(|(b, below)| (self.items[blocks[b].items.start].id.clone(), below));
        // The blocks to lay out: `up` from the one whose bottom is at `bot`, each put where its
        // remembered height says and (measured, and not that tall) moved so that its bottom is
        // where it was to be; then those under it, from `next` at `y` downwards.
        let (b0, bot0) = match top {
            Some((b, below)) => (b, view.bottom() + below),
            None => (n.saturating_sub(1), view.bottom() - tail),
        };
        let (mut up, mut bot) = ((n > 0).then_some(b0), bot0);
        let (mut next, mut y) = (b0 + 1, bot0);
        let (layer, clip) = (ui.layer_id(), ui.clip_rect());
        let mut pills: Vec<(Rect, String)> = Vec::new();
        // Where each block laid out starts, and the day it is in.
        let mut days: Vec<(f32, String)> = Vec::new();
        let mut laid = 0;
        {
            // The state changes in a row so far: (text, time, the newest item, id).
            let mut run: Vec<(String, u64, bool, String)> = Vec::new();
            // Read receipts on the state changes of a run: shown at the end of its last line.
            let mut run_read: Vec<(String, u64)> = Vec::new();
            let last_id = self.items.last().map(|i| i.id.clone());
            // The newest the server has, if it is ours and nobody has read it yet: marked as sent.
            let sent_id = self
                .items
                .iter()
                .rfind(|i| !i.local)
                .filter(|i| i.own && i.receipts.is_empty())
                .map(|i| i.id.clone());
            // A line of what happened, and after it a link (if any): where it was drawn, and
            // whether the link was clicked.
            let system = |ui: &mut egui::Ui, t: &str, ts: u64, last: bool, link: &str| {
                ui.add_space(LINE_PAD.0);
                let mut clicked = false;
                let row = ui
                    .horizontal(|ui| {
                        ui.add_space(indent + AVATAR + gap);
                        // (As message text is, so it wraps and the link is in reach however long
                        // the line.)
                        let text =
                            Text::plain(t, FONT_SIZE_BODY_SM, c(TEXT_SECONDARY)).leading(LINE);
                        clicked = if link.is_empty() {
                            text
                        } else {
                            text.note(link, "maser:fold")
                        }
                        .show(ui, false, Sense::hover())
                        .1;
                    })
                    .response
                    .rect;
                ui.add_space(LINE_PAD.1);
                stamp(ui, row, indent, row.center().y, ts, last);
                (row, clicked)
            };
            // More than three in a row are one line ("(show\u{a0}all)" opens them out, "(collapse)"
            // on the first puts them back): where the last line was drawn, and the run whose link
            // was clicked.
            let flush = |ui: &mut egui::Ui,
                         run: &mut Vec<(String, u64, bool, String)>,
                         open: &HashSet<String>| {
                let (many, opened) = (run.len() > 3, run.iter().any(|r| open.contains(&r.3)));
                let (mut row, mut toggled) = (None, false);
                if many && !opened {
                    let (r, hit) = system(
                        ui,
                        &tf!("{0}, and {1} more changes", 0 = run[0].0, 1 = run.len() - 1),
                        run[0].1,
                        run[run.len() - 1].2,
                        tr("(show\u{a0}all)"),
                    );
                    (row, toggled) = (Some(r), hit);
                } else {
                    for (n, (t, ts, last, _)) in run.iter().enumerate() {
                        let (r, hit) = system(
                            ui,
                            t,
                            *ts,
                            *last,
                            if many && n == 0 { tr("(collapse)") } else { "" },
                        );
                        (row, toggled) = (Some(r), toggled || hit);
                    }
                }
                let ids = std::mem::take(run).into_iter().map(|r| r.3);
                (row, toggled.then(|| (!opened, ids.collect::<Vec<_>>())))
            };
            // The run of state changes so far, and who has read up to it.
            macro_rules! flush {
                ($ui:expr) => {{
                    let (row, toggled) = flush($ui, &mut run, &self.unfolded);
                    if let Some((open, ids)) = toggled {
                        for id in ids {
                            if open {
                                self.unfolded.insert(id);
                            } else {
                                self.unfolded.remove(&id);
                            }
                        }
                    }
                    if let Some(row) = row
                        && !run_read.is_empty()
                    {
                        let who = std::mem::take(&mut run_read);
                        self.facepile($ui, row.center().y, &who);
                    }
                }};
            }
            loop {
                let (bi, at, down) = if let Some(b) = up.filter(|_| bot > view.top() - OVER) {
                    (b, bot - hs[b], false)
                } else if next < n && y < view.bottom() + OVER / 2.0 {
                    (next, y, true)
                } else {
                    break;
                };
                let shapes = ui.ctx().graphics_mut(|g| g.entry(layer).next_idx());
                laid += 1;
                let b = &blocks[bi];
                let items: Vec<Item> = self.items[b.items.clone()].to_vec();
                let mut pill = None;
                let mut row_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(("row", &items[0].id))
                        .max_rect(Rect::from_min_size(
                            pos2(view.left(), at),
                            Vec2::new(view.width(), f32::INFINITY),
                        )),
                );
                {
                    let ui = &mut row_ui;
                    if let Some(label) = &b.pill {
                        pill = Some(day_pill(ui, label));
                    }
                    if b.run {
                        for i in &items {
                            if let Kind::State(t) = &i.kind {
                                let last = last_id.as_ref() == Some(&i.id);
                                run.push((t.clone(), i.ts, last, i.id.clone()));
                                run_read.extend(i.receipts.iter().cloned());
                            }
                        }
                        flush!(ui);
                    } else if let Kind::Msg {
                        body,
                        html,
                        media,
                        loc,
                        emote,
                        removed,
                    } = &items[0].kind
                    {
                        let i = &items[0];
                        let last = last_id.as_ref() == Some(&i.id);
                        let grouped = b.grouped;
                        // Being picked from (to forward): a checkbox where the avatars were, and
                        // the row is what is clicked.
                        let picking = self.picking().is_some();
                        let picked = self.picking().is_some_and(|f| f.ids.contains(&i.id));
                        let pickable = picking && i.remote() && !*removed;
                        // Someone else's words, as text: what the translate buttons are for.
                        let translatable = crate::translate::AVAILABLE
                            && i.remote()
                            && media.is_none()
                            && loc.is_none()
                            && !*removed;
                        let auto = self.translating_room().is_some();
                        let colour = if *removed {
                            c(TEXT_SECONDARY)
                        } else {
                            ui.visuals().text_color()
                        };
                        let lead = if *emote {
                            format!("* {} ", i.sender)
                        } else {
                            String::new()
                        };
                        let text =
                            if !*emote && media.is_none() && loc.is_none() && emoji_only(body) {
                                Text::plain(body, 2.0 * BODY, colour)
                            } else {
                                match html {
                                    Some(h) => rich(h, &lead, BODY, colour),
                                    None => Text::plain(&format!("{lead}{body}"), BODY, colour),
                                }
                                .leading(LINE)
                            };
                        let text = if i.edited {
                            text.note(tr("(edited)"), &format!("maser:edits/{}", i.id))
                        } else {
                            text
                        };
                        // Translated: that in its place, marked (a click on the mark puts it back).
                        // (What it was in rides on the mark's link, for its hover.)
                        let text = match self.translated.get(&i.id) {
                            Some((from, Some(t))) => {
                                Text::plain(&format!("{lead}{t}"), BODY, colour)
                                    .leading(LINE)
                                    .note(
                                        tr("(translated)"),
                                        &format!("maser:original/{}#from={from}", i.id),
                                    )
                            }
                            Some((_, None)) => {
                                text.note(tr("(translating…)"), &format!("maser:original/{}", i.id))
                            }
                            None => {
                                // The room's button is on: this one, in view, is to be looked at.
                                if translatable && auto {
                                    self.auto.want.push(i.id.clone());
                                }
                                text
                            }
                        };
                        // Element Web's group layout, measured off it: a new sender's avatar 16 px
                        // under the last line before it (3 of them that line's own), the name 4 px
                        // lower than the avatar's top, and 5 px between the name and the body (so
                        // the time, beside the body's first line, clears the avatar above it).
                        if !grouped {
                            ui.add_space(SPACE_3X);
                        }
                        // Where we had read up to: a green line that goes after a few seconds
                        // (painted over the gap, so nothing moves when it does).
                        if let Some((id, since)) = &self.marker
                            && *id == i.id
                        {
                            let a = ((READ_LINE - (t() - since)) as f32).clamp(0.0, 1.0);
                            if a > 0.0 {
                                let y = ui.cursor().top() - if grouped { 0.0 } else { 6.5 };
                                ui.painter().hline(
                                    ui.max_rect().x_range(),
                                    y,
                                    Stroke::new(1.5, c(ACCENT).gamma_multiply(a)),
                                );
                                ui.ctx().request_repaint();
                            } else {
                                self.marker = None;
                            }
                        }
                        let bg = ui.painter().add(egui::Shape::Noop);
                        let row = ui
                            .horizontal_top(|ui| {
                                if grouped || picking {
                                    ui.add_space(indent + AVATAR + gap);
                                } else {
                                    let who = Member {
                                        id: i.sender_id.clone(),
                                        name: i.sender.clone(),
                                        avatar: i.avatar.clone(),
                                        resolved: true,
                                    };
                                    ui.add_space(indent);
                                    self.member_avatar(ui, &who, AVATAR);
                                    ui.add_space(gap - ui.spacing().item_spacing.x);
                                }
                                ui.vertical(|ui| {
                                    ui.set_max_width(
                                        ui.available_width()
                                            - if self.in_thread {
                                                thread_margin(i.receipts.len())
                                            } else {
                                                RECEIPTS
                                            },
                                    );
                                    if !grouped {
                                        ui.add_space(SPACE_1X);
                                        if !*emote {
                                            ui.label(
                                                bold(&i.sender)
                                                    .size(BODY)
                                                    .line_height(Some(20.0))
                                                    .color(c(decorative(&i.sender_id).1)),
                                            );
                                            ui.add_space(SPACE_1X);
                                        }
                                    }
                                    ui.add_space(LINE_PAD.0);
                                    // What it replies to: who said it, over up to three lines of it
                                    // (formatted as it was), behind a bar. A
                                    // click anywhere on it goes to that message.
                                    if let Some((to, who, what, to_html, to_media)) = &i.reply {
                                        use egui::scroll_area::{
                                            ScrollBarVisibility, ScrollSource,
                                        };
                                        let quote = ui
                                            .horizontal_top(|ui| {
                                                ui.add_space(SPACE_3X);
                                                ui.vertical(|ui| {
                                                    if !who.is_empty() {
                                                        ui.add(
                                                            Label::new(
                                                                bold(who)
                                                                    .size(FONT_SIZE_BODY_SM)
                                                                    .color(c(TEXT_SECONDARY)),
                                                            )
                                                            .truncate()
                                                            .selectable(false),
                                                        );
                                                    }
                                                    // (An image or video: its thumbnail in small,
                                                    // not its caption or name.)
                                                    if let Some(m) = to_media {
                                                        self.thumb(ui, m, 48.0);
                                                        return;
                                                    }
                                                    // (Shown translated, it is quoted so.)
                                                    let translated = self
                                                        .translated
                                                        .get(to)
                                                        .and_then(|t| t.1.as_ref());
                                                    let text = match to_html {
                                                        _ if translated.is_some() => Text::plain(
                                                            translated.map_or("", |t| t),
                                                            FONT_SIZE_BODY_SM,
                                                            c(TEXT_SECONDARY),
                                                        ),
                                                        Some(h) => rich(
                                                            h,
                                                            "",
                                                            FONT_SIZE_BODY_SM,
                                                            c(TEXT_SECONDARY),
                                                        ),
                                                        None => Text::plain(
                                                            what,
                                                            FONT_SIZE_BODY_SM,
                                                            c(TEXT_SECONDARY),
                                                        ),
                                                    }
                                                    .leading(18.0);
                                                    egui::ScrollArea::vertical()
                                                        .id_salt(("quote", &i.id))
                                                        .max_height(54.0)
                                                        .scroll_source(ScrollSource::NONE)
                                                        .scroll_bar_visibility(
                                                            ScrollBarVisibility::AlwaysHidden,
                                                        )
                                                        .show(ui, |ui| {
                                                            text.show(ui, false, Sense::hover())
                                                        });
                                                });
                                            })
                                            .response
                                            .rect;
                                        ui.painter().rect_filled(
                                            Rect::from_min_size(
                                                quote.left_top(),
                                                Vec2::new(2.0, quote.height()),
                                            ),
                                            1.0,
                                            c(TEXT_SECONDARY),
                                        );
                                        if ui
                                            .interact(
                                                quote,
                                                ui.id().with(("quote", &i.id)),
                                                Sense::click(),
                                            )
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            self.goto = Some(Goto {
                                                id: to.clone(),
                                                pages: 0,
                                                settle: 3,
                                            });
                                        }
                                        ui.add_space(SPACE_1_5X);
                                    }
                                    match (media, loc) {
                                        (Some(m), _) => {
                                            // One of ours still uploading: narrower by the room its
                                            // cancel button takes beside it.
                                            let at = ui
                                                .scope(|ui| {
                                                    if i.upload.is_some() {
                                                        ui.set_max_width(
                                                            ui.available_width() - SPACE_10X,
                                                        );
                                                    }
                                                    if m.voice.is_some() {
                                                        self.voice_tile(ui, m)
                                                    } else if m.file {
                                                        self.file_card(ui, m)
                                                    } else {
                                                        self.media(ui, m)
                                                    }
                                                })
                                                .inner;
                                            if let Some(p) = i.upload {
                                                progress(ui, at, if m.file { 8.0 } else { 0.0 }, p);
                                                // Cancelling drops the local echo, and with it the
                                                // upload (or what is left to send).
                                                if self.side_close(ui, at, tr("Cancel upload"))
                                                    && let Some(room) = self.selected.clone()
                                                {
                                                    self.send(Cmd::Redact(room, i.id.clone()));
                                                }
                                            }
                                            if let Some(cap) = &m.caption {
                                                ui.add_space(SPACE_1X);
                                                Text::plain(cap, BODY, colour).leading(LINE).show(
                                                    ui,
                                                    false,
                                                    Sense::hover(),
                                                );
                                            }
                                        }
                                        (None, Some(l)) => {
                                            let at = self.map_thumb(ui, l, &i.id);
                                            // A live share of ours that is on: stopped from here.
                                            if self.sharing(i)
                                                && self.side_close(ui, at, tr("Stop sharing"))
                                                && let Some(room) = self.selected.clone()
                                                && let Ok(user) = i.sender_id.parse()
                                            {
                                                self.stop_share(room, user);
                                            }
                                            if !body.is_empty() {
                                                ui.add_space(SPACE_1X);
                                                text.show(ui, false, Sense::hover());
                                            }
                                        }
                                        (None, None)
                                            if self.edit.as_ref().is_some_and(|e| e.0 == i.id) =>
                                        {
                                            self.edit_box(ui)
                                        }
                                        (None, None) => {
                                            text.show(ui, false, Sense::hover());
                                            // (A live share of ours with no place yet, so no map
                                            // to put its stop button beside.)
                                            if self.sharing(i)
                                                && self
                                                    .icon_button(ui, "close")
                                                    .on_hover_text(tr("Stop sharing"))
                                                    .clicked()
                                                && let Some(room) = self.selected.clone()
                                                && let Ok(user) = i.sender_id.parse()
                                            {
                                                self.stop_share(room, user);
                                            }
                                        }
                                    }
                                    ui.add_space(LINE_PAD.1);
                                    self.reactions(ui, i);
                                    // A thread hangs off it: into the thread panel.
                                    if let Some((n, latest)) = &i.thread
                                        && !self.in_thread
                                    {
                                        ui.add_space(SPACE_1X);
                                        if self.thread_chip(ui, *n, latest.as_ref()) {
                                            self.open_thread(i.id.clone());
                                        }
                                        ui.add_space(SPACE_1X);
                                    }
                                });
                            })
                            .response
                            .rect;
                        // The whole row: where a permalink lands (lit up for a moment), and what
                        // hovering and right-clicking a message mean.
                        let full = Rect::from_x_y_ranges(ui.max_rect().x_range(), row.y_range());
                        // (Lit as Element Web lights it: rounded, from a grid unit left of the
                        // avatar column.)
                        let lit = full.with_min_x(full.left() + (indent - SPACE_2X).max(0.0));
                        // With the keyboard, a message is a stop for Tab and the arrows, and
                        // Enter (or the menu key) opens its menu: everything the pointer can do
                        // to it is there.
                        let key = ui.interact(
                            lit,
                            ui.scope_id().with(("msg", &i.id)),
                            if pickable {
                                Sense::click()
                            } else {
                                Sense::focusable_noninteractive()
                            },
                        );
                        if pickable && key.clicked() {
                            self.pick_message(&i.id);
                        }
                        let key = if pickable {
                            key.on_hover_cursor(egui::CursorIcon::PointingHand)
                        } else {
                            key
                        };
                        key.widget_info(|| {
                            let said = match &i.kind {
                                Kind::Msg { body, .. } => format!("{}: {body}", i.sender),
                                Kind::State(what) => what.clone(),
                            };
                            egui::WidgetInfo::labeled(egui::Role::ListItem, true, said)
                        });
                        // (Where F6 lands: the lowest in view, which is the first laid out that
                        // is.)
                        if !self.in_thread && lit.bottom() <= view.bottom() + 1.0 {
                            stop(ui.ctx(), "messages", key.id, false);
                        }
                        if key.has_focus() {
                            // (Into view, when Tab or an arrow got to one that is not.)
                            if key.gained_focus() && !view.contains_rect(lit) {
                                let up = view.top() + SPACE_4X - lit.top();
                                let down = view.bottom() - SPACE_4X - lit.bottom();
                                self.inject_scroll =
                                    Some(if up > 0.0 { up } else { down.min(0.0) });
                                ui.ctx().request_repaint();
                            }
                            let enter = ui.input(|p| p.key_pressed(egui::Key::Enter));
                            if !picking && (enter || menu_key(ui.ctx())) && self.menu.is_none() {
                                self.menu = Some((i.id.clone(), lit.left_bottom()));
                                menu_from(ui.ctx(), key.id);
                                ui.ctx().request_discard("menu");
                            }
                        }
                        let flash = self
                            .flash
                            .as_ref()
                            .filter(|(id, _)| *id == i.id)
                            .map(|(_, until)| ((until - t()) as f32).clamp(0.0, 1.0))
                            .filter(|a| *a > 0.0);
                        // (The pointer on the actions is on the message they are for, though they
                        // reach over the one above.)
                        let frame = ui.ctx().cumulative_frame_nr();
                        let actions =
                            egui::LayerId::new(egui::Order::Middle, egui::Id::new("msg actions"));
                        let on_bar = self
                            .bar
                            .as_ref()
                            .filter(|(_, r, f)| {
                                // (The bar is a layer of its own, over the timeline's.)
                                let over = ui.ctx().pointer_hover_pos().filter(|p| r.contains(*p));
                                let top = over.and_then(|p| ui.ctx().layer_id_at(p));
                                *f + 1 >= frame
                                    && (top == Some(actions) || ui.rect_contains_pointer(*r))
                            })
                            .map(|(id, ..)| *id == i.id);
                        let hovered = !picking
                            && (i.remote() || i.failed.is_some())
                            && on_bar.unwrap_or_else(|| ui.rect_contains_pointer(full));
                        if let Some(a) = flash {
                            ui.painter().set(
                                bg,
                                egui::Shape::rect_filled(
                                    lit,
                                    8.0,
                                    c(ACCENT).gamma_multiply(0.35 * a),
                                ),
                            );
                            ui.ctx().request_repaint();
                        } else if hovered
                            || (pickable && key.hovered())
                            || self.menu.as_ref().is_some_and(|(id, _)| *id == i.id)
                        {
                            ui.painter()
                                .set(bg, egui::Shape::rect_filled(lit, 8.0, veil(6)));
                        }
                        if hovered
                            && ui.input(|p| p.pointer.secondary_clicked())
                            && let Some(pos) = ui.input(|p| p.pointer.interact_pos())
                        {
                            self.menu = Some((i.id.clone(), pos));
                            ui.ctx().request_discard("menu");
                        }
                        // Its actions, floating at its top right (as Element's): react, reply,
                        // thread, edit, and the rest in the menu.
                        if hovered
                            && matches!(i.kind, Kind::Msg { removed: false, .. })
                            && self.edit.as_ref().is_none_or(|e| e.0 != i.id)
                        {
                            let acts: Vec<(&'static str, &str)> = [
                                ("retry", tr("Retry")),
                                ("translate", tr("Translate")),
                                ("react", tr("React")),
                                ("reply", tr("Reply")),
                                ("threads", tr("Reply in thread")),
                                ("edit", tr("Edit")),
                                ("more", tr("Options")),
                            ]
                            .into_iter()
                            .filter(|(a, _)| match *a {
                                // (One that failed to send: only that, and the menu.)
                                "retry" => i.failed.is_some(),
                                "more" => true,
                                _ if !i.remote() => false,
                                "translate" => translatable,
                                "threads" => !self.in_thread,
                                "edit" => i.editable,
                                _ => true,
                            })
                            .collect();
                            let bar = Rect::from_min_size(
                                pos2(
                                    full.right() - SPACE_3X - (acts.len() as f32 * 30.0 + SPACE_1X),
                                    full.top() - 22.0,
                                ),
                                Vec2::new(acts.len() as f32 * 30.0 + SPACE_1X, 32.0),
                            );
                            self.bar = Some((i.id.clone(), bar, frame));
                            // In a layer over the timeline: the bar reaches over the message
                            // above, which is laid out after this one (the rows go bottom up)
                            // and whose text and links would otherwise take the pointer there.
                            let clip = ui.clip_rect();
                            egui::Area::new(actions.id)
                                .order(actions.order)
                                .fixed_pos(bar.min)
                                .constrain(false)
                                .fade_in(false)
                                .show(ui.ctx(), |ui| {
                                    ui.set_clip_rect(clip);
                                    ui.allocate_rect(bar, Sense::hover());
                                    ui.painter().rect(
                                        bar,
                                        8.0,
                                        c(BG_CANVAS),
                                        Stroke::new(1.0, c(BORDER)),
                                        egui::StrokeKind::Inside,
                                    );
                                });
                            let mut side = ui.new_child(
                                egui::UiBuilder::new()
                                    .layer_id(actions)
                                    .max_rect(bar.shrink(3.0))
                                    .layout(Layout::left_to_right(Align::Center)),
                            );
                            side.spacing_mut().item_spacing.x = SPACE_0_5X;
                            for (act, hint) in acts {
                                let tex = self.icon(side.ctx(), act);
                                let (r, resp) = side
                                    .allocate_exact_size(Vec2::new(SPACE_7X, 26.0), Sense::click());
                                // Being translated (the engine and a model are fetched when
                                // first used, which takes a while): a spinner for the button.
                                if act == "translate"
                                    && matches!(self.translated.get(&i.id), Some((_, None)))
                                {
                                    egui::Spinner::new().paint_at(
                                        &side,
                                        Rect::from_center_size(r.center(), Vec2::splat(SPACE_4X)),
                                    );
                                    resp.on_hover_text(tr("Translating…"));
                                    continue;
                                }
                                if resp.hovered() {
                                    side.painter().rect_filled(r, 6.0, veil(16));
                                }
                                egui::Image::from_texture((tex, Vec2::splat(SPACE_12X)))
                                    .tint(c(if resp.hovered() {
                                        TEXT_PRIMARY
                                    } else {
                                        TEXT_SECONDARY
                                    }))
                                    .paint_at(
                                        &side,
                                        Rect::from_center_size(r.center(), Vec2::splat(SPACE_5X)),
                                    );
                                if !resp
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .on_hover_text(hint)
                                    .clicked()
                                {
                                    continue;
                                }
                                match act {
                                    "reply" => self.start_reply(i),
                                    "translate" => self.translate_one(&i.id, None),
                                    "retry" => {
                                        if let Some(room) = self.selected.clone() {
                                            self.send(Cmd::Retry(room, Some(i.id.clone())));
                                        }
                                    }
                                    "threads" => self.open_thread(i.id.clone()),
                                    "edit" => self.start_edit(i),
                                    // The emoji picker, or the menu, under the button.
                                    "react" => {
                                        self.emoji = Some((
                                            Some(i.id.clone()),
                                            r.left_bottom() + Vec2::new(0.0, SPACE_1X),
                                        ));
                                        ui.ctx().request_discard("menu");
                                    }
                                    _ => {
                                        self.menu = Some((
                                            i.id.clone(),
                                            r.left_bottom() + Vec2::new(0.0, SPACE_1X),
                                        ));
                                        ui.ctx().request_discard("menu");
                                    }
                                }
                            }
                        }
                        // Beside the first line of the body: under the name (4 + 20 + 5) and so the
                        // avatar, when the row has them (an emote has no name line: its body is
                        // beside the avatar, so no time).
                        let at =
                            row.top() + LINE_PAD.0 + LINE / 2.0 + if grouped { 0.0 } else { 29.0 };
                        if pickable {
                            // Beside its first line of text; beside the middle of a picture.
                            let top = row.top() + if grouped { 0.0 } else { 29.0 };
                            let y = match (media, loc) {
                                (None, None) if !grouped && *emote => at - 29.0,
                                (None, None) => at,
                                _ => (top + row.bottom()) / 2.0,
                            };
                            let at = Rect::from_center_size(
                                pos2(row.left() + indent + AVATAR / 2.0, y),
                                Vec2::splat(SPACE_5X),
                            );
                            tick_box(ui, at, picked, key.hovered(), true);
                        } else if !picking && (grouped || !*emote) {
                            stamp(ui, row, indent, at, i.ts, last);
                        }
                        // The root of the open thread: its timestamp goes to where it is in the
                        // room.
                        if self.in_thread && self.thread_root.as_deref() == Some(i.id.as_str()) {
                            let at = Rect::from_center_size(
                                pos2(row.left() + indent + AVATAR / 2.0, at),
                                Vec2::new(AVATAR + SPACE_1X, SPACE_4X),
                            );
                            if ui
                                .interact(at, ui.id().with("root stamp"), Sense::click())
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(tr("Show in the room"))
                                .clicked()
                            {
                                self.pending_goto = Some(i.id.clone());
                            }
                        }
                        // On its last line (of text, or of what hangs under it).
                        if !i.receipts.is_empty() {
                            self.facepile(ui, row.bottom() - 14.0, &i.receipts);
                        } else if i.own && (i.local || sent_id.as_ref() == Some(&i.id)) {
                            send_status(ui, row.bottom() - 14.0, i);
                        }
                    }
                }
                let h = row_ui.min_rect().bottom() - at;
                self.heights.insert(items[0].id.clone(), (b.sig(), h));
                // (Laid out upwards and not as tall as was remembered: what it painted moves, so
                // its bottom is where the block under it starts. What it answers to with the
                // pointer stays put until the next frame, which has its height.)
                let moved = if down { 0.0 } else { hs[bi] - h };
                if moved != 0.0 {
                    ui.ctx().graphics_mut(|g| {
                        let list = g.entry(layer);
                        let end = list.next_idx();
                        list.transform_range(
                            shapes,
                            end,
                            egui::emath::TSTransform::from_translation(Vec2::new(0.0, moved)),
                        );
                        // (Its clips moved with it: still no further than the timeline's own.)
                        for idx in shapes.0..end.0 {
                            list.mutate_shape(egui::layers::ShapeIdx(idx), |s| {
                                let was = s.clip_rect.translate(Vec2::new(0.0, -moved));
                                s.clip_rect = if (was.min - clip.min).length() < 0.01 {
                                    clip
                                } else {
                                    s.clip_rect.intersect(clip)
                                };
                            });
                        }
                    });
                }
                days.push((at + moved, b.day.clone()));
                if let (Some(band), Some(label)) = (pill, &b.pill) {
                    pills.push((band.translate(Vec2::new(0.0, moved)), label.clone()));
                }
                if down {
                    y += h;
                    next += 1;
                } else {
                    bot -= h;
                    up = bi.checked_sub(1);
                }
            }
        }
        // Who is typing, under the newest message. Its space stays once they stop (until the
        // timeline next changes), so the messages do not drop back down.
        if tail > 0.0 && next == n {
            let rect = Rect::from_min_size(pos2(view.left(), y), Vec2::new(view.width(), tail));
            y += tail;
            if !self.typing.is_empty() {
                let left = rect.left() + indent + AVATAR + gap;
                let bubble = Rect::from_min_size(
                    pos2(left, rect.center().y - SPACE_2X),
                    Vec2::new(30.0, SPACE_4X),
                );
                ui.painter().rect_filled(bubble, 8.0, c(BORDER));
                let now = ui.input(|i| i.time);
                for n in 0..3 {
                    let a = 0.35 + 0.65 * (0.5 + 0.5 * ((now * 4.0 - n as f64 * 0.9).sin() as f32));
                    ui.painter().circle_filled(
                        pos2(bubble.left() + SPACE_2X + 7.0 * n as f32, bubble.center().y),
                        2.0,
                        c(TEXT_SECONDARY).gamma_multiply(a),
                    );
                }
                ui.painter().text(
                    pos2(bubble.right() + SPACE_2X, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    typing_text(&self.typing),
                    FontId::proportional(FONT_SIZE_BODY_SM),
                    c(TEXT_SECONDARY),
                );
                ui.ctx().request_repaint_after(Duration::from_millis(80));
            }
        }
        // Scrolled past the top of what is loaded (its rows were shorter than remembered): back,
        // next frame.
        if let (None, Some((_, below))) = (up, &mut self.top)
            && bot > view.top() + 0.5
        {
            *below -= bot - view.top();
            ui.ctx().request_repaint();
        }
        // How far down from the top of everything loaded the view is (by remembered heights).
        let range = (total - view.height()).max(0.0);
        let at_px = top.map_or(range, |(b, below)| {
            (hs[..=b].iter().sum::<f32>() - below - view.height()).clamp(0.0, range)
        });
        // The sticky day: while scrolling (and for a few seconds after) the day of whatever is at
        // the top shows a grid unit below the timeline's top edge, giving way as the next day's
        // in-flow pill comes up to it.
        days.sort_by(|a, b| a.0.total_cmp(&b.0));
        pills.sort_by(|a, b| a.0.top().total_cmp(&b.0.top()));
        let hold = self.hairline + SPACE_2X;
        let now = ui.input(|i| i.time);
        let key = egui::Id::unique(("day scroll", self.in_thread));
        let mut moved: f64 = ui
            .ctx()
            .data(|d| d.get_temp(key))
            .unwrap_or(f64::NEG_INFINITY);
        if jumped || scrolled {
            moved = if jumped { f64::NEG_INFINITY } else { now };
            ui.ctx().data_mut(|d| d.insert_temp(key, moved));
        }
        let recent = now - moved < STICKY_DAY;
        if recent {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(STICKY_DAY - (now - moved) + 0.05));
        }
        if let Some((_, label)) = days.iter().filter(|(top, _)| *top <= hold).last() {
            let next = pills.iter().find(|(r, _)| r.top() > hold);
            let visible =
                recent && !next.is_some_and(|(r, _)| r.top() - hold < DAY_PILL + SPACE_2X);
            let a = ui.ctx().animate_bool_with_time(
                egui::Id::unique(("stuck day", self.in_thread)),
                visible,
                0.25,
            );
            if a > 0.0 {
                let band =
                    Rect::from_min_size(pos2(view.left(), hold), Vec2::new(view.width(), DAY_PILL));
                // `Painter::with_clip_rect` intersects with the panel's clip; the layer painter
                // doesn't.
                paint_day_pill(
                    &ui.ctx()
                        .layer_painter(ui.layer_id())
                        .with_clip_rect(view.with_min_y(self.hairline)),
                    band,
                    label,
                    a,
                );
            }
        }
        // The scrollbar: a thumb at the right edge while scrolling or pointed at, which drags.
        if range > 0.0 {
            let len = (view.height() * view.height() / total).max(SPACE_8X);
            let track = view.with_min_x(view.right() - SPACE_2X);
            let bar = ui.interact(
                track,
                egui::Id::unique(("timeline bar", self.in_thread)),
                Sense::DRAG,
            );
            if bar.dragged() {
                self.inject_scroll =
                    Some(-bar.drag_delta().y * range / (view.height() - len).max(1.0));
                ui.ctx().request_repaint();
            }
            let held = bar.hovered() || bar.dragged();
            if held || recent {
                ui.painter().rect_filled(
                    Rect::from_min_size(
                        pos2(
                            view.right() - SPACE_2X + SPACE_0_5X,
                            view.top() + (view.height() - len) * at_px / range,
                        ),
                        Vec2::new(SPACE_1_5X, len),
                    ),
                    SPACE_1X,
                    veil(if held { 96 } else { 48 }),
                );
            }
        }
        // Scrolled up: a button at the bottom right goes back to the newest message.
        if top.is_some() && range - at_px > 200.0 {
            let r = Rect::from_center_size(
                view.right_bottom() - Vec2::new(SPACE_9X, SPACE_7X),
                Vec2::splat(SPACE_9X),
            );
            let b = ui
                .interact(r, ui.scope_id().with("to bottom"), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(tr("Jump to bottom"));
            ui.painter().circle(
                r.center(),
                18.0,
                c(if b.hovered() { SELECTED } else { BG_SUBTLE }),
                Stroke::new(1.0, c(BORDER)),
            );
            let down = self.icon(ui.ctx(), "chevron-down");
            egui::Image::from_texture((down, Vec2::splat(SPACE_12X)))
                .tint(ui.visuals().text_color())
                .paint_at(
                    ui,
                    Rect::from_center_size(r.center(), Vec2::splat(SPACE_5X)),
                );
            if b.clicked() {
                self.rescroll = 3;
            }
        }
        // Just above the oldest message: at the top, or (a short timeline sits at the bottom) over
        // it.
        if self.paginating {
            egui::Spinner::new().paint_at(
                ui,
                Rect::from_center_size(
                    pos2(
                        view.center().x,
                        view.top() + ((view.height() - total).max(0.0) - SPACE_5X).max(20.0),
                    ),
                    Vec2::splat(SPACE_5X),
                ),
            );
        }
        if crate::env::var_os("MASER_TRACE").is_some()
            && (scrolled || jumped || ui.ctx().current_pass_index() > 0)
        {
            eprintln!(
                "tl: t {:.3} pass {} top {:?} at {at_px} of {total} view {} laid {laid} of {n} \
                 blocks",
                ui.input(|i| i.time),
                ui.ctx().current_pass_index(),
                top,
                view.height(),
            );
        }
        // Infinite scroll: near the top (or what is loaded does not fill the view), page back.
        self.page_hold &= !scrolled;
        if at_px < 400.0 && !self.page_hold {
            self.paginate();
        }
        if !self.in_thread {
            self.toast(ui, view);
        }
    }
}

impl Maser {
    /// Compound's close (X) button beside something in the timeline, to its right and level with
    /// its middle: cancels an upload, stops a live share. True when clicked.
    fn side_close(&mut self, ui: &mut egui::Ui, at: Rect, hint: &str) -> bool {
        let place = Rect::from_center_size(
            pos2(at.right() + SPACE_6X, at.center().y),
            Vec2::splat(SPACE_8X),
        );
        let mut side = ui.new_child(egui::UiBuilder::new().max_rect(place));
        self.icon_button(&mut side, "close")
            .on_hover_text(hint)
            .clicked()
    }
}

/// How long the read marker's line shows.
const READ_LINE: f64 = 5.0;

/// "Alice is typing", "Alice and Bob are typing", "Alice, Bob and 3 others are typing".
fn typing_text(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [a] => tf!("{a} is typing", a),
        [a, b] => tf!("{a} and {b} are typing", a, b),
        [a, b, _] => tf!("{a}, {b} and 1 other are typing", a, b),
        [a, b, rest @ ..] => tf!("{a}, {b} and {0} others are typing", a, b, 0 = rest.len()),
    }
}

#[test]
fn typing_texts() {
    let n = |k: usize| {
        ["Alice", "Bob", "Carol", "Dan", "Eve"][..k]
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(typing_text(&n(1)), "Alice is typing");
    assert_eq!(typing_text(&n(2)), "Alice and Bob are typing");
    assert_eq!(typing_text(&n(3)), "Alice, Bob and 1 other are typing");
    assert_eq!(typing_text(&n(5)), "Alice, Bob and 3 others are typing");
}

impl Maser {
    /// Under a thread's root in the room: how many replies it has and the newest of them (who, and
    /// the start of what they said), as one chip that opens the thread. True when clicked.
    fn thread_chip(&mut self, ui: &mut egui::Ui, replies: u32, latest: Option<&Said>) -> bool {
        let quiet = |t: RichText| t.size(FONT_SIZE_BODY_SM).color(c(TEXT_SECONDARY));
        egui::Frame::NONE
            .fill(c(BG_SUBTLE_SECONDARY))
            .corner_radius(SPACE_2X)
            .inner_margin(egui::Margin::symmetric(SPACE_3X as i8, SPACE_1_5X as i8))
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(600.0));
                ui.horizontal(|ui| {
                    let icon = self.icon(ui.ctx(), "threads");
                    ui.add(
                        egui::Image::from_texture((icon, Vec2::splat(SPACE_5X)))
                            .tint(c(TEXT_SECONDARY)),
                    );
                    let count = match replies {
                        0 => tr("Thread").to_owned(),
                        1 => tr("1 reply").to_owned(),
                        n => tf!("{n} replies", n),
                    };
                    ui.add(Label::new(quiet(bold(count))).selectable(false));
                    if let Some(l) = latest {
                        ui.add_space(SPACE_1X);
                        self.avatar(ui, l.avatar.as_ref(), &l.id, &l.who, SPACE_5X);
                        ui.add(Label::new(quiet(bold(&l.who))).selectable(false));
                        let said = Label::new(quiet(RichText::new(&l.body)));
                        ui.add(said.truncate().selectable(false));
                    }
                });
            })
            .response
            .interact(Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
    }
}

/// Names as a phrase: "Ann", "Ann and Bob", "Ann, Bob and Cy", and past six "Ann, Bob, Cy, Di, Ed,
/// Flo and 3 others".
fn listed(names: &[String]) -> String {
    let (shown, more) = if names.len() > 7 {
        (&names[..6], names.len() - 6)
    } else {
        (names, 0)
    };
    match (shown, more) {
        ([], _) => String::new(),
        ([one], 0) => one.clone(),
        ([most @ .., last], 0) => tf!("{0} and {last}", 0 = most.join(", "), last),
        (all, n) => tf!("{0} and {n} others", 0 = all.join(", "), n),
    }
}

#[test]
fn names_listed() {
    let n = |k: usize| (0..k).map(|i| format!("u{i}")).collect::<Vec<_>>();
    assert_eq!(listed(&n(1)), "u0");
    assert_eq!(listed(&n(2)), "u0 and u1");
    assert_eq!(listed(&n(3)), "u0, u1 and u2");
    assert_eq!(listed(&n(9)), "u0, u1, u2, u3, u4, u5 and 3 others");
}

#[test]
fn blocks_fold_runs_and_group() {
    let item = |id: &str, sender: &str, ts: u64, state: bool| Item {
        id: id.into(),
        sender_id: sender.into(),
        sender: sender.into(),
        avatar: None,
        kind: if state {
            Kind::State("joined".into())
        } else {
            Kind::Msg {
                body: "hi".into(),
                html: None,
                media: None,
                loc: None,
                emote: false,
                removed: false,
            }
        },
        reactions: vec![],
        reply: None,
        ts,
        own: false,
        local: false,
        upload: None,
        edited: false,
        editable: false,
        fresh: false,
        receipts: vec![],
        failed: None,
        thread: None,
    };
    const DAY: u64 = 86_400_000;
    let items = [
        item("a", "@x", 10 * DAY, true),
        item("b", "@y", 10 * DAY + 1, true),
        item("c", "@x", 10 * DAY + 2, false),
        item("d", "@x", 10 * DAY + 3, false),
        item("e", "@y", 10 * DAY + 4, false),
        item("f", "@y", 12 * DAY, false),
    ];
    let b = blocks(&items, true);
    let shape: Vec<_> = b
        .iter()
        .map(|b| (b.items.clone(), b.pill.is_some(), b.grouped, b.run))
        .collect();
    assert_eq!(
        shape,
        [
            (0..2, true, false, true), // the state changes as one, under the first day's pill
            (2..3, false, false, false), // a message
            (3..4, false, true, false), // the same sender again: grouped
            (4..5, false, false, false), // another sender
            (5..6, true, false, false), // a new day: its pill, and not grouped
        ]
    );
    // (No pill over the first item until the room's start is loaded.)
    assert!(blocks(&items, false)[0].pill.is_none());
}
