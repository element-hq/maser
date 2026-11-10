//! The message timeline: rows, day pills and scroll anchoring.

use super::*;

/// Local calendar day (days from CE) of a timestamp and its separator label; the year only
/// outside the current one.
pub(crate) fn day_of(ts: u64) -> (i32, String) {
    use chrono::{Datelike, TimeZone};
    let Some(t) = chrono::Local.timestamp_millis_opt(ts as i64).single() else { return (0, String::new()) };
    let label = if t.year() == chrono::Local::now().year() { t.format("%A, %-d %B") } else { t.format("%A, %-d %B %Y") };
    (t.num_days_from_ce(), label.to_string())
}

pub(crate) const DAY_PILL: f32 = 24.0;
/// Seconds the sticky day stays after the last scroll.
const STICKY_DAY: f64 = 3.0;

/// Left margin of every timeline row: its hh:mm, shown while the row is hovered, always on the
/// newest item.
pub(crate) const GUTTER: f32 = 44.0;
/// Element Web's group layout (EventTileView.module.css): body-md text on a 22 px line with
/// 1 px above and 3 px below, so single lines pitch at 26 px and wrapped ones at 22 px.
pub(crate) const BODY: f32 = 15.0;
pub(crate) const LINE: f32 = 22.0;
pub(crate) const LINE_PAD: (f32, f32) = (1.0, 3.0);

/// `y`: centre of the row's first line; shown while the pointer is on that line's tile.
pub(crate) fn stamp(ui: &egui::Ui, row: Rect, y: f32, ts: u64, always: bool) {
    let full = Rect::from_min_max(pos2(ui.max_rect().left(), row.top()), pos2(ui.max_rect().right(), row.bottom()));
    if always || ui.rect_contains_pointer(full) {
        ui.painter().text(pos2(row.left(), y), egui::Align2::LEFT_CENTER, clock(ts), FontId::proportional(11.0), c(TEXT_DISABLED));
    }
}

/// An in-flow day pill: a full-width band (so the stuck copy can take its place), 8 px margins.
pub(crate) fn day_pill(ui: &mut egui::Ui, label: &str) -> Rect {
    ui.add_space(8.0);
    let (band, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), DAY_PILL), Sense::hover());
    paint_day_pill(ui.painter(), band, label, 1.0);
    ui.add_space(8.0);
    band
}

pub(crate) fn paint_day_pill(p: &egui::Painter, band: Rect, label: &str, alpha: f32) {
    let galley = p.layout_no_wrap(label.to_owned(), FontId::new(11.0, bold_family()), c(TEXT_SECONDARY).gamma_multiply(alpha));
    let pill = Rect::from_center_size(band.center(), Vec2::new(galley.size().x + 24.0, DAY_PILL));
    p.rect_filled(pill, DAY_PILL / 2.0, c(0x26282d).gamma_multiply(alpha)); // compound bg-subtle-secondary
    p.galley(pill.center() - galley.size() / 2.0, galley, Color32::PLACEHOLDER);
}

impl Maser {
    pub(crate) fn reactions(&mut self, ui: &mut egui::Ui, i: &Item) {
        if i.reactions.is_empty() { return; }
        let Some(room) = self.selected.clone() else { return };
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            for (key, count, mine) in &i.reactions {
                let chip = egui::Button::new(Text::plain(&format!("{key} {count}"), 12.0, ui.visuals().text_color()).job).corner_radius(10.0).selected(*mine);
                if ui.add(chip).clicked() { self.send(Cmd::React(room.clone(), i.id.clone(), key.clone())); }
            }
        });
        ui.add_space(4.0);
    }

    /// Who has read up to a message: small overlapping faces at the right, the most recent
    /// rightmost; past four, three of them and a count of the rest.
    fn facepile(&mut self, ui: &mut egui::Ui, who: &[String]) {
        const FACE: f32 = 16.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), FACE + 2.0), Sense::hover());
        let shown = if who.len() > 4 { 3 } else { who.len() };
        let mut x = rect.right() - 8.0;
        let mut names = vec![];
        for id in &who[..shown] {
            let (name, avatar) = face(id);
            let tex = avatar.as_ref().and_then(|u| self.tex(ui.ctx(), u).map(|t| t.0).or_else(|| { if !self.images.contains_key(u) { self.send(Cmd::Avatar(u.as_str().into())); } None }));
            let r = Rect::from_min_size(pos2(x - FACE, rect.top()), Vec2::splat(FACE));
            // A ring in the background's colour sets each face off from the one it overlaps.
            ui.painter().circle_filled(r.center(), FACE / 2.0 + 1.5, c(BG_CANVAS));
            paint_avatar(ui.painter(), r, tex, id, &name);
            names.push(name);
            x -= FACE - 4.0;
        }
        if who.len() > shown {
            let more = ui.painter().layout_no_wrap(format!("+{}", who.len() - shown), FontId::proportional(11.0), c(TEXT_SECONDARY));
            x -= 8.0 + more.size().x;
            ui.painter().galley(pos2(x, rect.center().y - more.size().y / 2.0), more, Color32::PLACEHOLDER);
            names.push(format!("and {} more", who.len() - shown));
        }
        ui.interact(rect.with_min_x(x - 4.0), ui.id().with(("read by", who.first())), Sense::hover()).on_hover_text(format!("Read by {}", names.join(", ")));
    }

    pub(crate) fn timeline(&mut self, ui: &mut egui::Ui) {
        // A freshly opened room paints at the top until scroll_to_cursor lands next frame: hide it until then.
        if self.rescroll > 0 {
            ui.set_invisible();
            // And those passes are not shown at all (once there is something to scroll to): the
            // frame is run again until the scroll has landed, so nothing blinks on a send or a room opening.
            if !self.items.is_empty() { ui.ctx().request_discard("timeline rescroll"); }
        }
        // A permalink's event: widen the rendered window to it, or page back towards it.
        if let Some(g) = self.goto.clone() && self.rescroll == 0 && !self.items.is_empty() {
            match self.items.iter().rposition(|i| i.id == g.id) {
                Some(idx) => self.shown = self.shown.max(self.items.len() - idx + 10),
                None if g.pages < 30 && !self.at_start => if !self.paginating { self.goto = Some(Goto { pages: g.pages + 1, ..g }); self.paginate(); },
                None => self.goto = None,
            }
        }
        let mut sa = egui::ScrollArea::vertical().auto_shrink(false).stick_to_bottom(true).id_salt("timeline");
        if let Some(off) = self.set_offset.take() { sa = sa.vertical_scroll_offset(off); }
        let mut first = None;
        let mut pills: Vec<(Rect, String)> = Vec::new();
        // Where each rendered day starts (its pill, or the first item when that has none).
        let mut days: Vec<(f32, String)> = Vec::new();
        let out = sa.show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if let Some(d) = self.inject_scroll.take() { ui.scroll_with_delta(Vec2::new(0.0, d)); }
            if self.pad > 0.0 { ui.add_space(self.pad); }
            let items = self.items[self.items.len().saturating_sub(self.shown)..].to_vec();
            first = items.first().map(|i| i.id.clone());
            let mut prev: Option<(String, u64)> = None;
            let mut run: Vec<(String, u64, bool)> = Vec::new();
            // Read receipts on the state changes of a run: shown under it.
            let mut run_read: Vec<String> = Vec::new();
            let last_id = items.last().map(|i| i.id.clone());
            let system = |ui: &mut egui::Ui, t: &str, ts: u64, last: bool| {
                ui.add_space(LINE_PAD.0);
                let row = ui.horizontal(|ui| { ui.add_space(GUTTER); ui.label(RichText::new(t).size(13.0).line_height(Some(LINE)).color(c(TEXT_SECONDARY))); }).response.rect;
                ui.add_space(LINE_PAD.1);
                stamp(ui, row, row.center().y, ts, last);
            };
            let flush = |ui: &mut egui::Ui, run: &mut Vec<(String, u64, bool)>| {
                match run.len() { 0 => {}, 1..=3 => for (t, ts, last) in run.iter() { system(ui, t, *ts, *last) }, n => system(ui, &format!("{}, and {} more changes", run[0].0, n - 1), run[0].1, run[n - 1].2) }
                run.clear();
            };
        let (indent, gap) = columns(self.in_thread);
        // Nothing yet of a room or thread that is open (each has something: its creation, its
        // root): still loading, the spinner where its newest message will be.
        if self.items.is_empty() && self.selected.is_some() { if !self.at_start { self.paginate(); let r = ui.available_rect_before_wrap(); egui::Spinner::new().paint_at(ui, Rect::from_center_size(pos2(r.center().x, r.bottom() - 20.0), Vec2::splat(20.0))); } return; }
            // Day pills (laser's rule): above the first item of each day, and above the very first
            // only once the room start is loaded, so a partial load doesn't begin with one.
            let mut last_day: Option<i32> = None;
            for i in &items {
                let (d, label) = day_of(i.ts);
                if last_day.is_some_and(|l| l != d) || (last_day.is_none() && self.at_start) {
                    flush(ui, &mut run);
                    let band = day_pill(ui, &label);
                    days.push((band.top(), label.clone()));
                    pills.push((band, label));
                    prev = None;
                } else if last_day.is_none() {
                    days.push((ui.cursor().top(), label));
                }
                last_day = Some(d);
                let last = last_id.as_ref() == Some(&i.id);
                if let Kind::State(t) = &i.kind { run.push((t.clone(), i.ts, last)); run_read.extend(i.receipts.iter().cloned()); prev = None; continue; }
                flush(ui, &mut run);
                if !run_read.is_empty() { self.facepile(ui, &std::mem::take(&mut run_read)); }
                let Kind::Msg { body, html, media, loc, emote } = &i.kind else { continue };
                let grouped = prev.as_ref().is_some_and(|(s, t)| *s == i.sender_id && i.ts.saturating_sub(*t) < 5 * 60_000);
                prev = Some((i.sender_id.clone(), i.ts));
                let colour = if i.local { c(TEXT_SECONDARY) } else { ui.visuals().text_color() };
                let lead = if *emote { format!("* {} ", i.sender) } else { String::new() };
                let text = if !*emote && media.is_none() && loc.is_none() && emoji_only(body) { Text::plain(body, 2.0 * BODY, colour) }
                    else { match html { Some(h) => rich(h, &lead, BODY, colour), None => Text::plain(&format!("{lead}{body}"), BODY, colour) }.leading(LINE) };
                let text = if i.edited { text.note("(edited)", &format!("maser:edits/{}", i.id)) } else { text };
                // Element Web's group layout: 18 px above a new sender's name, the avatar 4 px higher.
                if !grouped { ui.add_space(14.0); }
                // Where we had read up to: a green line that goes after a few seconds (painted
                // over the gap, so nothing moves when it does).
                if let Some((id, since)) = &self.marker && *id == i.id {
                    let a = ((READ_LINE - (t() - since)) as f32).clamp(0.0, 1.0);
                    if a > 0.0 {
                        let y = ui.cursor().top() - if grouped { 0.0 } else { 7.0 };
                        ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.5, c(ACCENT).gamma_multiply(a)));
                        ui.ctx().request_repaint();
                    } else { self.marker = None; }
                }
                let bg = ui.painter().add(egui::Shape::Noop);
                let row = ui.horizontal_top(|ui| {
                    ui.add_space(GUTTER);
                    if grouped {
                        ui.add_space(32.0 + ui.spacing().item_spacing.x);
                    } else {
                        let who = Member { id: i.sender_id.clone(), name: i.sender.clone(), avatar: i.avatar.clone(), resolved: true };
                        self.member_avatar(ui, &who, 32.0);
                    }
                    ui.vertical(|ui| {
                        if !grouped {
                            ui.add_space(4.0);
                            if !*emote { ui.label(bold(&i.sender).size(BODY).line_height(Some(20.0)).color(c(decorative(&i.sender_id).1))); }
                        }
                        ui.add_space(LINE_PAD.0);
                        if let Some((who, what)) = &i.reply {
                            let quote = if who.is_empty() { format!("│ {what}") } else { format!("│ {who}: {what}") };
                            ui.add(Label::new(plain_job(&quote, 12.0, c(TEXT_SECONDARY))).truncate());
                            ui.add_space(8.0);
                        }
                        match (media, loc) {
                            (Some(m), _) => {
                                if m.file { self.file_card(ui, m); } else { self.media(ui, m); }
                                if let Some(cap) = &m.caption { ui.add_space(4.0); Text::plain(cap, BODY, colour).leading(LINE).show(ui, false, Sense::hover()); }
                            }
                            (None, Some(l)) => {
                                self.map_thumb(ui, l, &i.id);
                                if !body.is_empty() { ui.add_space(4.0); text.show(ui, false, Sense::hover()); }
                            }
                            (None, None) => { text.show(ui, false, Sense::hover()); }
                        }
                        ui.add_space(LINE_PAD.1);
                        self.reactions(ui, i);
                        // A thread hangs off it: into the thread panel.
                        if let Some(n) = i.thread && !self.in_thread {
                            let label = RichText::new(format!("{n} {} in thread", if n == 1 { "reply" } else { "replies" })).size(12.0).color(c(ACCENT));
                            if ui.add(Label::new(label).selectable(false).sense(Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() { self.open_thread(i.id.clone()); }
                            ui.add_space(4.0);
                        }
                    });
                }).response.rect;
                // The whole row: where a permalink lands (lit up for a moment), and what hovering
                // and right-clicking a message mean.
                let full = Rect::from_x_y_ranges(ui.max_rect().x_range(), row.y_range());
                if let Some(g) = &mut self.goto && g.id == i.id {
                    // Several frames, like the jump to the bottom: the layout above is still settling.
                    ui.scroll_to_rect(full, Some(Align::Center));
                    g.settle -= 1;
                    if g.settle == 0 { self.goto = None; }
                    self.flash = Some((i.id.clone(), t() + 2.5));
                    ui.ctx().request_repaint();
                }
                let flash = self.flash.as_ref().filter(|(id, _)| *id == i.id).map(|(_, until)| ((until - t()) as f32).clamp(0.0, 1.0)).filter(|a| *a > 0.0);
                let hovered = i.remote() && ui.rect_contains_pointer(full);
                if let Some(a) = flash {
                    ui.painter().set(bg, egui::Shape::rect_filled(full, 0.0, c(ACCENT).gamma_multiply(0.35 * a)));
                    ui.ctx().request_repaint();
                } else if hovered || self.menu.as_ref().is_some_and(|(id, _)| *id == i.id) {
                    ui.painter().set(bg, egui::Shape::rect_filled(full, 0.0, Color32::from_white_alpha(6)));
                }
                if hovered && ui.input(|p| p.pointer.secondary_clicked()) && let Some(pos) = ui.input(|p| p.pointer.interact_pos()) { self.menu = Some((i.id.clone(), pos)); }
                // Level with the first line: the name (4 + 20/2) or, grouped, the body (1 + 22/2).
                stamp(ui, row, row.top() + if grouped { LINE_PAD.0 + LINE / 2.0 } else { 14.0 }, i.ts, last);
                if !i.receipts.is_empty() { self.facepile(ui, &i.receipts); }
            }
            flush(ui, &mut run);
            if !run_read.is_empty() { self.facepile(ui, &std::mem::take(&mut run_read)); }
            // Who is typing, under the newest message. Its space stays once they stop (until the
            // timeline next changes), so the messages do not drop back down.
            if !self.typing.is_empty() || self.typing_hole {
                let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 26.0), Sense::hover());
                if !self.typing.is_empty() {
                    let left = rect.left() + GUTTER + 32.0 + ui.spacing().item_spacing.x;
                    let bubble = Rect::from_min_size(pos2(left, rect.center().y - 8.0), Vec2::new(30.0, 16.0));
                    ui.painter().rect_filled(bubble, 8.0, c(BORDER));
                    let now = ui.input(|i| i.time);
                    for n in 0..3 {
                        let a = 0.35 + 0.65 * (0.5 + 0.5 * ((now * 4.0 - n as f64 * 0.9).sin() as f32));
                        ui.painter().circle_filled(pos2(bubble.left() + 8.0 + 7.0 * n as f32, bubble.center().y), 2.0, c(TEXT_SECONDARY).gamma_multiply(a));
                    }
                    ui.painter().text(pos2(bubble.right() + 8.0, rect.center().y), egui::Align2::LEFT_CENTER, typing_text(&self.typing), FontId::proportional(12.0), c(TEXT_SECONDARY));
                    ui.ctx().request_repaint_after(Duration::from_millis(80));
                }
            }
            // Room just opened: jump to the newest message once there is content.
            if self.rescroll > 0 && !items.is_empty() { self.rescroll -= 1; ui.scroll_to_cursor(Some(Align::BOTTOM)); ui.ctx().request_repaint(); }
            ui.min_rect().min.y
        });
        let (off, h) = (out.state.clamped_offset().y, out.content_size.y);
        // The sticky day: while scrolling (and for a few seconds after) the day of whatever is at
        // the top shows a grid unit below the timeline's top edge, giving way as the next day's
        // in-flow pill comes up to it.
        let view = out.inner_rect;
        let hold = self.hairline + 8.0;
        let now = ui.input(|i| i.time);
        let key = egui::Id::unique(("day scroll", self.in_thread));
        let (was, mut moved): (f32, f64) = ui.ctx().data(|d| d.get_temp(key)).unwrap_or((off, f64::NEG_INFINITY));
        if self.rescroll > 0 { moved = f64::NEG_INFINITY; } else if (off - was).abs() > 0.5 { moved = now; }
        ui.ctx().data_mut(|d| d.insert_temp(key, (off, moved)));
        let recent = now - moved < STICKY_DAY;
        if recent { ui.ctx().request_repaint_after(Duration::from_secs_f64(STICKY_DAY - (now - moved) + 0.05)); }
        if let Some((_, label)) = days.iter().filter(|(top, _)| *top <= hold).last() {
            let next = pills.iter().find(|(r, _)| r.top() > hold);
            let visible = recent && !next.is_some_and(|(r, _)| r.top() - hold < DAY_PILL + 8.0);
            let a = ui.ctx().animate_bool_with_time(egui::Id::unique(("stuck day", self.in_thread)), visible, 0.25);
            if a > 0.0 {
                let band = Rect::from_min_size(pos2(view.left(), hold), Vec2::new(view.width(), DAY_PILL));
                // `Painter::with_clip_rect` intersects with the panel's clip; the layer painter doesn't.
                paint_day_pill(&ui.ctx().layer_painter(ui.layer_id()).with_clip_rect(view.with_min_y(self.hairline)), band, label, a);
            }
        }
        // Overlay, not a layout item: in the content it would change the height and the first-item
        // key every time pagination starts or stops, each needing another pass to re-anchor.
        if self.paginating { egui::Spinner::new().paint_at(ui, Rect::from_center_size(pos2(out.inner_rect.center().x, out.inner_rect.top() + 20.0), Vec2::splat(20.0))); }
        // egui lays the content out with last frame's offset and only sticks to the bottom and
        // clamps afterwards, so a frame whose content or viewport height changed (resize, rewrap)
        // paints with a stale offset. Re-run it with the final one.
        let painted = out.inner_rect.min.y - out.inner;
        // Short timelines sit at the bottom: pad the top by the shortfall (re-run the frame when it changes).
        let pad = (out.inner_rect.height() - (h - self.pad)).max(0.0);
        let pad_delta = pad - self.pad;
        if pad_delta.abs() > 0.5 { self.pad = pad; ui.ctx().request_discard("timeline pad"); }
        // Items were prepended (first rendered item changed) and the content grew: shift the
        // offset by the growth so nothing jumps (the frame is discarded and re-run with it).
        // Appends leave the offset alone; stick_to_bottom handles the at-bottom case.
        if let Some((h0, f0)) = self.last.take() && f0.is_some() && first != f0 && h != h0 && self.rescroll == 0 && self.goto.is_none() {
            // The pad shrinks in the same frame the content grows: count both, or the offset
            // overshoots the bottom and egui paints one pass with blank space under the content.
            // From the painted offset, not the final one: when stuck to the bottom egui has
            // already moved that to the new end, and adding the growth again overshoots.
            self.set_offset = Some(painted + (h - h0) + pad_delta);
            // Re-run this frame with the corrected offset so the uncorrected layout is never shown.
            ui.ctx().request_discard("timeline prepend");
        } else if (painted - off).abs() > 0.5 && self.rescroll == 0 {
            self.set_offset = Some(off);
            ui.ctx().request_discard("timeline stale offset");
        }
        if std::env::var_os("MASER_TRACE").is_some() && (was != Some(h) || off != self.last_off) {
            eprintln!("tl: t {:.3} pass {} h {:?}->{h} off {off} painted {painted} pad {} view {} first {:?} rescroll {} n {} shown {} set {:?}", ui.input(|i| i.time), ui.ctx().current_pass_index(), was, self.pad, out.inner_rect.height(), first.as_deref().map(|f| &f[..f.len().min(12)]), self.rescroll, self.items.len(), self.shown, self.set_offset);
        }
        self.last = Some((h, first)); self.last_off = off;
        if self.anchor.is_some_and(|h0| h != h0) { self.anchor = None; }
        // Infinite scroll: near the top (or the content doesn't fill the view), widen the rendered
        // window, then back-paginate. `anchor` holds it until the content grows or a page completes.
        if off < 400.0 && self.rescroll == 0 && self.anchor.is_none() {
            if self.shown < self.items.len() { self.shown += WINDOW; self.anchor = Some(h); }
            else if !self.paginating && !self.at_start { self.paginate(); self.anchor = Some(h); }
        }
    }
}

/// How long the read marker's line shows.
const READ_LINE: f64 = 5.0;

/// "Alice is typing", "Alice and Bob are typing", "Alice, Bob and 3 others are typing".
fn typing_text(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [a] => format!("{a} is typing"),
        [a, b] => format!("{a} and {b} are typing"),
        [a, b, rest @ ..] => format!("{a}, {b} and {} other{} are typing", rest.len(), if rest.len() == 1 { "" } else { "s" }),
    }
}

#[test]
fn typing_texts() {
    let n = |k: usize| ["Alice", "Bob", "Carol", "Dan", "Eve"][..k].iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(typing_text(&n(1)), "Alice is typing");
    assert_eq!(typing_text(&n(2)), "Alice and Bob are typing");
    assert_eq!(typing_text(&n(3)), "Alice, Bob and 1 other are typing");
    assert_eq!(typing_text(&n(5)), "Alice, Bob and 3 others are typing");
}
        // Just above the oldest message: at the top, or (a short timeline sits at the bottom) over it.
        let was = self.last.as_ref().map(|l| l.0);
