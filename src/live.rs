//! Sharing where this machine is, live: the dialog that asks (the place as it is now, or live for
//! how long), the beacons sent while a share is on, and the room list's notice of it.
//! ponytail: a share lives in this process only. Quitting stops it; one started elsewhere (or
//! before a crash) can be stopped from its message but is not fed.

use super::*;

/// A live share of ours that is on.
pub(crate) struct Share {
    pub(crate) room: OwnedRoomId,
    pub(crate) user: OwnedUserId,
    /// Its `beacon_info` event.
    pub(crate) event: String,
    /// When it runs out (ms since the epoch).
    pub(crate) until: u64,
    /// When (`t()`) its last beacon went.
    pub(crate) sent: f64,
}

/// The dialog's state: which duration is picked (an index into `DURATIONS`), and the minutes
/// typed for a custom one.
#[derive(Default)]
pub(crate) struct ShareAsk {
    choice: usize,
    minutes: String,
}

const DURATIONS: [&str; 5] = [
    "For 10 minutes",
    "For 1 hour",
    "For 8 hours",
    "Until the end of the day",
    "For this many minutes:",
];

/// How often a share says where we are, in seconds.
const BEACON_EVERY: f64 = 30.0;

fn now_ms() -> u64 {
    chrono::Utc::now().timestamp_millis() as u64
}

/// The minutes a choice in the dialog comes to (None: nothing usable typed).
fn minutes(ask: &ShareAsk) -> Option<u64> {
    match ask.choice {
        0 => Some(10),
        1 => Some(60),
        2 => Some(8 * 60),
        3 => {
            let now = chrono::Local::now();
            let midnight = (now.date_naive() + chrono::Days::new(1)).and_time(Default::default());
            Some(((midnight - now.naive_local()).num_minutes().max(1)) as u64)
        }
        _ => ask.minutes.trim().parse().ok().filter(|m| *m > 0),
    }
}

impl Maser {
    /// "Share location" was chosen: ask which kind.
    pub(crate) fn ask_share(&mut self) {
        self.share_ask = Some(ShareAsk::default());
    }

    pub(crate) fn share_modal(&mut self, ctx: &egui::Context) {
        let Some(mut ask) = self.share_ask.take() else {
            return;
        };
        let (mut here, mut live, mut close) = (false, false, false);
        let resp = dialog(egui::Id::unique("share location"), ctx).show(ctx, |ui| {
            ui.set_width(NARROW);
            ui.label(bold(tr("Share location")).size(FONT_SIZE_HEADING_SM));
            ui.add_space(SPACE_4X);
            here = ui
                .add(action(tr("Share current location…"), Act::Secondary))
                .clicked();
            ui.add_space(SPACE_5X);
            field_label(ui, tr("Or share your live location:"));
            ui.add_space(SPACE_1X);
            for (n, label) in DURATIONS.into_iter().enumerate() {
                radio(ui, &mut ask.choice, n, tr(label));
            }
            if ask.choice == DURATIONS.len() - 1 {
                ui.add(
                    TextEdit::singleline(&mut ask.minutes)
                        .margin(INPUT)
                        .desired_width(SPACE_20X),
                );
            }
            buttons(ui, |ui| {
                let share = action(tr("Share live location"), Act::Primary);
                live = confirmed(ui.add_enabled(minutes(&ask).is_some(), share));
                close = ui.add(action(tr("Cancel"), Act::Secondary)).clicked();
            });
        });
        if here {
            // Start from the newest location in the room, else a default.
            let newest = self.items.iter().rev().find_map(|i| match &i.kind {
                Kind::Msg { loc: Some(l), .. } => Some((l.lat, l.lon)),
                _ => None,
            });
            let (lat, lon) = newest.unwrap_or((51.5074, -0.1278));
            self.pick(lat, lon);
        } else if live {
            if let (Some(room), Some(m)) = (self.selected.clone(), minutes(&ask)) {
                self.geo.get_or_insert_with(geo::Geo::start);
                self.send(Cmd::LiveStart(room, m * 60_000));
            }
        } else if !close && !resp.should_close() {
            self.share_ask = Some(ask);
        }
    }

    /// The backend has started a share (or, with `event` None, found one of ours is over).
    pub(crate) fn share_changed(
        &mut self,
        room: OwnedRoomId,
        user: OwnedUserId,
        event: Option<(String, u64)>,
    ) {
        self.shares.retain(|s| s.room != room || s.user != user);
        if let Some((event, ms)) = event {
            self.shares.push(Share {
                room,
                user,
                event,
                until: now_ms() + ms,
                sent: f64::NEG_INFINITY,
            });
        }
    }

    /// A beacon did not go: the next is tried in a few seconds, not at the usual interval.
    pub(crate) fn share_retry(&mut self, room: &OwnedRoomId, user: &OwnedUserId) {
        for s in &mut self.shares {
            if s.room == *room && s.user == *user {
                s.sent = t() - BEACON_EVERY + 3.0;
            }
        }
    }

    /// Stop `user`'s live share in `room`.
    pub(crate) fn stop_share(&mut self, room: OwnedRoomId, user: OwnedUserId) {
        self.shares.retain(|s| s.room != room || s.user != user);
        let _ = self.tx.send(Cmd::LiveStop(user, room));
    }

    /// Every frame: shares that have run out are dropped, and the others say where we are when
    /// it is time to.
    pub(crate) fn share_tick(&mut self, ctx: &egui::Context) {
        if self.shares.is_empty() {
            return;
        }
        let now = now_ms();
        self.shares.retain(|s| s.until > now);
        // (MASER_FIX=lat,lon stands in for the location service, for tests.)
        let fixed = crate::env::var("MASER_FIX").ok().and_then(|f| {
            let (lat, lon) = f.split_once(',')?;
            Some((lat.parse().ok()?, lon.parse().ok()?))
        });
        let fix = fixed.or_else(|| self.geo.get_or_insert_with(geo::Geo::start).get());
        for s in &mut self.shares {
            if let Some((lat, lon)) = fix
                && t() - s.sent >= BEACON_EVERY
            {
                s.sent = t();
                let _ = self
                    .tx
                    .send(Cmd::Beacon(s.user.clone(), s.room.clone(), lat, lon));
            }
        }
        ctx.request_repaint_after(Duration::from_secs(5));
    }

    /// The room list's notice that a live share is on: a click goes to the share's message.
    pub(crate) fn share_banner(&mut self, ui: &mut egui::Ui) {
        let Some(s) = self.shares.first() else {
            return;
        };
        let url = format!("https://matrix.to/#/{}/{}", s.room, s.event);
        let text = tr("Sharing your live location");
        ui.add_space(SPACE_1_5X);
        let notice = egui::Frame::new()
            .fill(c(BG_CRITICAL_SUBTLE))
            .corner_radius(RADIUS)
            .inner_margin(egui::Margin::symmetric(SPACE_3X as i8, SPACE_2X as i8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let label = RichText::new(text).color(c(TEXT_CRITICAL_PRIMARY));
                ui.add(Label::new(label).selectable(false));
            })
            .response
            .interact(Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        notice.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
        if notice.clicked() {
            self.follow(&url);
        }
    }

    /// Whether the message `i` is a live share of ours that is still on (so can be stopped).
    pub(crate) fn sharing(&self, i: &Item) -> bool {
        let live = matches!(&i.kind, Kind::Msg { loc: Some(l), .. } if l.live == Some(true));
        i.own && (live || self.shares.iter().any(|s| s.event == i.id))
    }
}
