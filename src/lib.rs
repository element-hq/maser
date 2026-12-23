#![recursion_limit = "256"]
//! maser: how small can a desktop Matrix client be on matrix-rust-sdk + egui?
//!
//! One tokio thread owns the SDK; the UI thread owns the window. They talk
//! through two queues: `Cmd` (UI → SDK) and `UiSender` closures (SDK → UI)
//! applied to the app state before the next frame. Branch `egui`: the view is
//! eframe/egui instead of blenderui, to compare size and get selectable text,
//! native scrollbars, colour emoji and accessibility.

use std::{
    collections::{HashMap, HashSet},
    pin::Pin,
    sync::Arc,
    time::Duration,
};

mod actions;
mod app;
mod backend;
mod blur;
mod composer;
mod controls;
mod cpd;
#[cfg(not(target_arch = "wasm32"))]
pub mod devices;
mod emoji;
mod files;
mod forward;
mod geo;
pub mod i18n;
mod live;
mod login;
mod media;
mod modals;
mod panels;
mod report;
mod roomlist;
mod rooms;
pub mod rtc;
mod rte;
mod sdk;
mod text;
mod timeline;
mod translate;
mod transport;
#[cfg_attr(target_arch = "wasm32", path = "web/update.rs")]
mod update;
mod video;
mod voice;

use {
    actions::*, backend::*, controls::*, cpd::*, emoji::*, media::*, rooms::*, sdk::*, text::*,
    timeline::*,
};

use futures_util::{Stream, StreamExt};
// Tasks, timers and clocks that are tokio's and std's natively, and in a browser (one thread, no
// tokio runtime, no std clock) the page's event loop and `performance.now()`.
pub(crate) use matrix_sdk_common::{
    executor::{JoinHandle, spawn},
    sleep::sleep,
};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use tokio::task::spawn_blocking;
/// tokio's `interval`; in a browser (which has no tokio timer) as much of it as is used here.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use tokio::time::interval;
pub use web_time::Instant;
pub(crate) use web_time::{SystemTime, UNIX_EPOCH};
#[cfg(target_arch = "wasm32")]
pub(crate) struct Interval(Duration, Pin<Box<dyn Future<Output = ()>>>);
#[cfg(target_arch = "wasm32")]
pub(crate) fn interval(every: Duration) -> Interval {
    Interval(every, Box::pin(sleep(Duration::ZERO)))
}
#[cfg(target_arch = "wasm32")]
impl Interval {
    pub(crate) async fn tick(&mut self) {
        (&mut self.1).await;
        self.reset();
    }
    pub(crate) fn reset(&mut self) {
        self.1 = Box::pin(sleep(self.0));
    }
    pub(crate) fn reset_immediately(&mut self) {
        self.1 = Box::pin(sleep(Duration::ZERO));
    }
}
/// (A browser has the one thread: what would block elsewhere runs where it is.)
#[cfg(target_arch = "wasm32")]
pub(crate) async fn spawn_blocking<T>(
    f: impl FnOnce() -> T,
) -> Result<T, std::convert::Infallible> {
    Ok(f())
}
use i18n::tr;

use matrix_sdk::{
    Client, Room, RoomMemberships,
    authentication::{
        matrix::MatrixSession,
        oauth::{
            ClientId, ClientRegistrationData, OAuthSession, UserSession,
            registration::{ApplicationType, ClientMetadata, Localized, OAuthGrantType},
        },
    },
    deserialized_responses::RawSyncOrStrippedState,
    encryption::{
        VerificationState,
        verification::{
            SasState, SasVerification, Verification, VerificationRequest, VerificationRequestState,
        },
    },
    media::{MediaFormat, MediaRequestParameters, MediaThumbnailSettings},
    ruma::{
        OwnedMxcUri, OwnedRoomId, OwnedUserId, UserId,
        api::client::uiaa,
        events::{
            SyncStateEvent,
            key::verification::request::ToDeviceKeyVerificationRequestEvent,
            room::{MediaSource, message::RoomMessageEventContent, topic::RoomTopicEventContent},
        },
        media::Method,
        serde::Raw,
    },
    utils::UrlOrQuery,
};
use matrix_sdk_base::latest_event::LatestEventValue;
use matrix_sdk_ui::{
    eyeball_im::{Vector, VectorDiff},
    sync_service::SyncService,
    timeline::{
        EventSendState, RoomExt, Timeline, TimelineDetails, TimelineEventItemId, TimelineFocus,
        TimelineItem,
    },
};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use url::Url;

// ---------------------------------------------------------------- snapshots

#[derive(Clone, PartialEq)]
struct RoomSummary {
    id: OwnedRoomId,
    name: String,
    avatar: Option<OwnedMxcUri>,
    alias: Option<String>,
    /// Who a DM is with (their id).
    dm: Option<String>,
    unread: u64,
    preview: Option<String>,
    /// The previewed message as formatted text, where it has that: what goes before it ("who: ")
    /// and its HTML.
    rich: Option<(String, String)>,
    members: u64,
    /// Whether all its members are known to the store (not after a gap in the sync).
    members_synced: bool,
    /// Sort key: the latest activity.
    ts: u64,
    /// When the previewed event was sent (0: none).
    at: u64,
    encrypted: bool,
    /// An invisible chat (a hadron room): held by its members' devices, which no server sees.
    hadron: bool,
    section: Section,
    /// Missed notifications (the green count; merely unread shows a grey dot).
    notifs: u64,
    /// Unread messages that mention us.
    mentions: u64,
    /// Marked as unread by hand.
    marked: bool,
    /// Which of our accounts are in it.
    who: Vec<OwnedUserId>,
    /// Its threads worth a row under it: with something unread, and active in the last week.
    threads: Vec<ThreadRow>,
    /// The custom section it is tagged into (its tag: `sdk::SECTION_TAG`...), if any.
    custom: Option<String>,
    /// A call is going on in it.
    call: bool,
    /// A message of ours in it could not be sent.
    unsent: bool,
}

/// A call someone started, offered as a toast until answered, declined, closed or lapsed.
#[derive(Clone)]
struct Ring {
    room: OwnedRoomId,
    /// The notification event (what a decline refers to).
    event: String,
    who: String,
    /// Asked to ring (a DM), not just to tell the room.
    ring: bool,
    /// When it lapses (ms since the epoch).
    until: u64,
    /// The room's call has been seen going on: the toast goes when it stops.
    seen: bool,
}

/// A thread, as the room list and the thread index show it: named by its first message, as a room
/// is by its name. A message in brief: who sent it (user id, name, avatar), what it says and when.
#[derive(Clone, Debug, Default, PartialEq)]
struct Said {
    id: String,
    who: String,
    avatar: Option<OwnedMxcUri>,
    body: String,
    ts: u64,
}

#[derive(Clone, PartialEq)]
struct ThreadRow {
    /// The event the thread hangs off.
    root: String,
    /// The root message and (once replied to) the newest reply, as the threads panel shows them.
    first: Said,
    latest: Option<Said>,
    name: String,
    /// Its newest reply, as a room's preview: "who: what".
    preview: Option<String>,
    /// Either of those where it is formatted, as a room's (`RoomSummary::rich`): ("who: ", its
    /// HTML).
    name_rich: Option<(String, String)>,
    rich: Option<(String, String)>,
    replies: u32,
    /// When it was last replied to.
    ts: u64,
    unread: u64,
    notifs: u64,
}

/// One of the accounts we are logged in as.
#[derive(Clone, PartialEq)]
struct Account {
    user: OwnedUserId,
    name: String,
    avatar: Option<OwnedMxcUri>,
    hs: String,
    /// Logged in through the server's account service (MAS), which then has a page to manage it.
    oidc: bool,
    /// What carries its hadron rooms.
    transport: transport::Transport,
}

/// What an account can be colour coded with (the nth account starts with the nth).
const SWATCHES: [u32; 8] = [
    0x0dbd8b, 0x4a9eff, 0xf5a623, 0xe64f7a, 0xa66cf0, 0x2ec4c4, 0xd9d94a, 0xff7847,
];

/// A member's standing in the open room, and what we may do about it.
#[derive(Clone, PartialEq)]
struct Power {
    user: String,
    /// Power levels (`i64::MAX`: a creator of a room where creators outrank every level).
    level: i64,
    mine: i64,
    kick: bool,
    ban: bool,
    /// May we change their level?
    promote: bool,
}

/// A power level as people say it.
fn role(level: i64) -> String {
    match level {
        i64::MAX => tr("Owner").into(),
        150 => tr("Owner (150)").into(),
        100 => tr("Admin (100)").into(),
        50 => tr("Mod (50)").into(),
        0 => tr("User (0)").into(),
        n => tf!("Custom ({n})", n),
    }
}

#[derive(Clone, PartialEq)]
struct Member {
    id: String,
    name: String,
    avatar: Option<OwnedMxcUri>,
    /// Profile (name, avatar) read from the store yet? Member rows start as bare ids.
    resolved: bool,
}

/// Someone's standing with us: their identity verified by ours, and their devices that they
/// have not signed themselves (id, name), then those they have.
#[derive(Clone, Default)]
struct Trust {
    verified: bool,
    unverified: Vec<(String, String)>,
    signed: Vec<(String, String)>,
}

#[derive(Clone)]
/// Image: its key and (where the event says) its size, which the thumbnail is shown at until the
/// original is here. Pick: a map whose centre is the location to share, started at (lat, lon).
enum Lightbox {
    Image(String, u32, u32),
    Map(String),
    Pick(f64, f64),
}

/// The right panel.
#[derive(Clone, PartialEq)]
enum Panel {
    None,
    Members,
    Member(Member),
    /// The room itself (avatar, name, alias, topic) and the way to the other panels and its
    /// settings.
    Info,
    /// The room's attachments.
    Files,
    /// Every thread in the room.
    Threads,
    /// One thread (`Maser::thread`): its timeline and composer.
    Thread,
}

/// What a timeline and its composer keep between frames. The room's lives in `Maser`'s own
/// fields; an open thread's is swapped into them while the thread is drawn or updated
/// (`Maser::within`), so both are drawn by the same code.
#[derive(Default)]
struct View {
    items: Vec<Item>,
    top: Option<(String, f32)>,
    heights: HashMap<String, (u64, f32)>,
    /// The last page of history failed: none is asked for again until the timeline is scrolled.
    page_hold: bool,
    paginating: bool,
    at_start: bool,
    rescroll: u8,
    goto: Option<Goto>,
    flash: Option<(String, f64)>,
    marker: Option<(String, f64)>,
    marker_done: bool,
    typing: Vec<String>,
    typing_hole: bool,
    draft: String,
    draft_pills: Vec<(String, String)>,
    rich: rte::Rich,
    compose: Compose,
    edit: Option<(String, String, bool, Vec<(String, String)>)>,
    focus_composer: bool,
    menu: Option<(String, egui::Pos2)>,
    /// The emoji picker, where it is: reacting to this message, or (None) writing in the composer.
    emoji: Option<(Option<String>, egui::Pos2)>,
    removing: Option<String>,
    hairline: f32,
    read_to: Option<String>,
}

/// The thread open in the right panel: its root event and its timeline's state.
struct Thread {
    root: String,
    view: View,
}

/// The room list's layout (app settings). `Resizable`: one scroll, each section as tall as dragged
/// (its first ten rooms to start with). `Scrolling`: each section scrolls on its own, hairlines
/// between them. `Whole`: one scroll with every section whole.
#[derive(Clone, Copy, PartialEq, Default, Debug, Serialize, Deserialize)]
enum ListStyle {
    Resizable,
    Scrolling,
    #[default]
    #[serde(alias = "Filtered")]
    Whole,
    /// One flat list for working from the top until nothing is unread (`inbox_rank`), then what
    /// is read, which collapses.
    AndyB,
}

/// Where a room comes in the AndyB list: invites, mentions, notifications, other unread activity,
/// then (10 on) what is read. Notifications and activity go people, favourites, rooms, low
/// priority; what is read goes favourites, rooms, people, low priority.
fn inbox_rank(r: &RoomSummary) -> u8 {
    let kind = |order: [Section; 4]| order.iter().position(|s| *s == r.section).unwrap_or(2) as u8;
    let unread = [Section::Dm, Section::Fav, Section::Room, Section::Low];
    match r {
        r if r.section == Section::Invite => 0,
        r if r.mentions > 0 => 1,
        r if r.notifs > 0 => 2 + kind(unread),
        r if r.unread > 0 || r.marked => 6 + kind(unread),
        _ => 10 + kind([Section::Fav, Section::Room, Section::Dm, Section::Low]),
    }
}

/// `~/.maser/layout`: window rect, panel widths and the right panel's contents, so a relaunch
/// draws the same skeleton before the SDK has anything to put in it.
#[derive(Clone, PartialEq, Default, Debug, Serialize, Deserialize)]
struct Persisted {
    win: Option<[f32; 4]>,
    left: Option<f32>,
    right: Option<f32>,
    /// `members`, `member:<user id>`, `threads` or `thread:<root event id>`.
    panel: Option<String>,
    /// Per room: what its right panel showed (as `panel`) and how wide.
    #[serde(default)]
    rooms: HashMap<String, (Option<String>, Option<f32>)>,
    /// Room list sections (by label): dragged heights, and which are collapsed.
    #[serde(default)]
    sections: HashMap<String, f32>,
    #[serde(default)]
    collapsed: Vec<String>,
    /// Per account (user id): its colour, and whether it is toggled on.
    #[serde(default)]
    accounts: HashMap<String, (u32, bool)>,
    /// The rail's accounts and spaces (user and room ids) in the order they were dragged into;
    /// any not listed follow, in their own order.
    #[serde(default)]
    rail: Vec<String>,
    /// The light theme, not the dark.
    #[serde(default)]
    light: bool,
    /// The rooms (by id) whose messages in view are translated (the room header's button), and
    /// from what (a language's code; empty: whatever each is most like).
    #[serde(default)]
    translate: HashMap<String, String>,
    /// Those of them where what we send is translated too (into that language).
    #[serde(default)]
    translate_sent: Vec<String>,
    /// The interface's language ("en", "fr", "de"; empty: the system's).
    #[serde(default)]
    lang: String,
    /// How the room list is laid out.
    #[serde(default)]
    list: ListStyle,
    /// How a section's rooms are ordered (not AndyB's, which has its own): rooms with mentions
    /// not put first, nor those with other missed notifications; and by name, not by the latest
    /// activity. (Named for what is off, so that a layout saved before them reads as it was.)
    #[serde(default)]
    mentions_among: bool,
    /// The composer is the rich text editor (the button beside it says).
    #[serde(default)]
    rich: bool,
    #[serde(default)]
    notifs_among: bool,
    #[serde(default)]
    by_name: bool,
    /// Filter pills (Unread, People, Rooms, Mentions) along its top.
    #[serde(default)]
    pills: bool,
    /// People and rooms are one section of it ("Chats"), not two.
    #[serde(default)]
    combined: bool,
    /// The space panel shows every space, not only those with something unread.
    #[serde(default)]
    all_spaces: bool,
    /// Animated images play all the time, not only while pointed at.
    #[serde(default)]
    autoplay: bool,
    /// The SFU our side of a call publishes on, host:port (empty: the one calls come with).
    #[serde(default)]
    sfu: String,
    /// The microphone and camera calls capture from, by name (none: the system's default).
    #[serde(default)]
    mic: Option<String>,
    #[serde(default)]
    cam: Option<String>,
}

impl Persisted {
    fn load() -> Persisted {
        files::read(&data_dir().join("layout"))
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    fn panel(&self) -> Panel {
        Self::panel_of(self.panel.as_deref())
    }
    /// (A thread is opened by `Maser::open_thread`, not from here.)
    fn panel_of(panel: Option<&str>) -> Panel {
        match panel {
            Some("members") => Panel::Members,
            Some("threads") => Panel::Threads,
            Some("info") => Panel::Info,
            Some("files") => Panel::Files,
            Some(p) if let Some(id) = p.strip_prefix("member:") => Panel::Member(Member {
                id: id.to_owned(),
                name: id.to_owned(),
                avatar: None,
                resolved: false,
            }),
            _ => Panel::None,
        }
    }
}

#[derive(Clone, PartialEq)]
enum Kind {
    /// A message: plain body, `formatted_body` when it has an HTML one, an image/video, or a
    /// location (static `m.location`, or a live share's latest beacon).
    /// `emote`: an `m.emote`, shown as "* sender body". `removed`: redacted, the body says by whom.
    Msg {
        body: String,
        html: Option<String>,
        media: Option<Media>,
        loc: Option<Loc>,
        emote: bool,
        removed: bool,
    },
    /// A state change, as one line ("alice joined the room").
    State(String),
}

/// A point on the map; `live` is None for a static location, else whether the share is still on.
#[derive(Clone, PartialEq)]
struct Loc {
    lat: f64,
    lon: f64,
    live: Option<bool>,
}

/// An image, video or file attachment. Thumbnails are cached under `t:<key>`, originals under
/// `f:<key>`, decoded blurhashes under `b:<hash>` in `Maser::images`.
/// `file`: anything that is not an image or video (a card with a download button); `size` in
/// bytes (0 unknown) and `mime` as the sender gave them.
#[derive(Clone)]
struct Media {
    key: String,
    source: MediaSource,
    blurhash: Option<String>,
    w: u32,
    h: u32,
    video: bool,
    file: bool,
    size: u64,
    mime: String,
    caption: Option<String>,
    name: String,
    /// A voice message: its length in seconds and its waveform (each bar 0 to 1).
    voice: Option<(f64, Vec<f32>)>,
}
impl PartialEq for Media {
    fn eq(&self, o: &Self) -> bool {
        self.key == o.key
    }
}

#[derive(Clone, PartialEq)]
struct Item {
    id: String,
    sender_id: String,
    sender: String,
    avatar: Option<OwnedMxcUri>,
    kind: Kind,
    /// (key, count, includes me)
    /// Each reaction: its key, who gave it (by name, the first first), and whether we did.
    reactions: Vec<(String, Vec<String>, bool)>,
    /// The replied-to event: (its id, sender, body, HTML body, its image or video where that has
    /// a thumbnail); body "…" while the SDK fetches it.
    reply: Option<(String, String, String, Option<String>, Option<Media>)>,
    ts: u64,
    own: bool,
    local: bool,
    /// An attachment of ours not sent yet: how much of it is uploaded (0 to 1).
    upload: Option<f32>,
    /// One of ours that could not be sent: why. It stays queued until retried or removed.
    failed: Option<String>,
    /// Has been edited: shows the "(edited)" link to its history.
    edited: bool,
    /// A text message of ours the composer can edit.
    editable: bool,
    /// The first item after our read marker: what follows is new to us.
    fresh: bool,
    /// Who else has read up to here, most recent first.
    /// Who has read up to here (bar us) and when, the latest first.
    receipts: Vec<(String, u64)>,
    /// The root of a thread: how many replies it has, and the newest of them (once known).
    thread: Option<(u32, Option<Said>)>,
}

impl Item {
    /// Sent and known to the server (an event id, not a local echo's transaction id): can be
    /// replied to, linked and removed.
    fn remote(&self) -> bool {
        self.id.starts_with('$')
    }
}

/// The message search dialog: what is asked, of this room or all, and what was found for search
/// number `seq`.
#[derive(Clone, Default)]
struct Search {
    q: String,
    all: bool,
    hits: Vec<SearchHit>,
    seq: u64,
    busy: bool,
    focused: bool,
}

/// A message found: where it is and what it says.
#[derive(Clone)]
struct SearchHit {
    room: OwnedRoomId,
    room_name: String,
    id: String,
    hit: Said,
    before: Option<Said>,
    after: Option<Said>,
}

/// What the composer is writing.
#[derive(Clone, PartialEq, Default)]
enum Compose {
    #[default]
    New,
    /// A reply to this event, quoted above the composer: (event id, sender, body, its image or
    /// video).
    Reply(String, String, String, Option<Media>),
}

/// A permalink being followed: scroll to this event once it is in the timeline, paginating
/// back (`pages` so far) until it is. `settle` frames of scrolling remain once it is found.
#[derive(Clone)]
struct Goto {
    id: String,
    pages: u8,
    settle: u8,
}

/// The reactions the message menu offers.
const QUICK_REACTIONS: [&str; 8] = ["👍", "👎", "😄", "🎉", "❤️", "🚀", "👀", "😢"];

// Compound's semantic colour tokens (src/cpd.rs, generated by cpd.py), under the names used here.
const BG_CANVAS: Tok = cpd::BG_CANVAS_DEFAULT;
const BG_SUBTLE: Tok = cpd::BG_SUBTLE_SECONDARY; // inputs, hover
const BORDER: Tok = cpd::BORDER_INTERACTIVE_SECONDARY;
const SELECTED: Tok = cpd::BG_SUBTLE_PRIMARY;
const ACCENT: Tok = cpd::BG_ACCENT_REST;
const CRITICAL: Tok = cpd::TEXT_CRITICAL_PRIMARY;
const LINK: Tok = cpd::TEXT_LINK_EXTERNAL;
/// The padding inside a text field.
const FIELD: egui::Margin = egui::Margin::symmetric(SPACE_2X as i8, SPACE_1_5X as i8);
/// Corner radii (Compound has no tokens for them: these are the values its components use).
const RADIUS: u8 = 8;
const RADIUS_LARGE: u8 = 12;
/// `--cpd-color-bg-decorative-N` / `--cpd-color-text-decorative-N`, N = 1..=6.
const DECORATIVE: [(Tok, Tok); 6] = [
    (cpd::BG_DECORATIVE_1, cpd::TEXT_DECORATIVE_1),
    (cpd::BG_DECORATIVE_2, cpd::TEXT_DECORATIVE_2),
    (cpd::BG_DECORATIVE_3, cpd::TEXT_DECORATIVE_3),
    (cpd::BG_DECORATIVE_4, cpd::TEXT_DECORATIVE_4),
    (cpd::BG_DECORATIVE_5, cpd::TEXT_DECORATIVE_5),
    (cpd::BG_DECORATIVE_6, cpd::TEXT_DECORATIVE_6),
];

/// Compound's `useIdColorHash`: sum of UTF-16 code units mod 6.
/// Member list row height.
const MEMBER_ROW: f32 = SPACE_11X;
/// Room header and members-panel header share this height so their hairlines line up (as the
/// designs have it: 64 px).
const HEADER: f32 = SPACE_16X;

fn decorative(id: &str) -> (Tok, Tok) {
    DECORATIVE[(id.encode_utf16().map(u32::from).sum::<u32>() % 6) as usize]
}

/// Drop the legacy plain-text reply fallback ("> <@u> quoted\n\nbody"). (Only that: a message
/// that just begins with a quote is all its own.)
fn strip_reply_fallback(body: &str) -> String {
    if !(body.starts_with("> <@") || body.starts_with("> * <@")) {
        return body.to_owned();
    }
    body.split_once("\n\n")
        .map_or_else(String::new, |(_, rest)| rest.to_owned())
}

/// Seconds since launch, for MASER_TRACE lines.
pub fn t() -> f64 {
    static T0: std::sync::OnceLock<crate::Instant> = std::sync::OnceLock::new();
    T0.get_or_init(crate::Instant::now).elapsed().as_secs_f64()
}

fn clock(ts: u64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_millis_opt(ts as i64)
        .single()
        .map(|t| t.format("%H:%M").to_string())
        .unwrap_or_default()
}

/// Where a room goes in the room list.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Section {
    Fav,
    Invite,
    Dm,
    Room,
    Low,
}

/// A joined space, what it lists as children (rooms and spaces) and which of our accounts are in
/// it.
#[derive(Clone, PartialEq)]
struct Space {
    id: OwnedRoomId,
    name: String,
    avatar: Option<OwnedMxcUri>,
    children: Vec<OwnedRoomId>,
    who: Vec<OwnedUserId>,
}

/// When something happened, in full: the date, year and time.
fn dated(ts: u64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_millis_opt(ts as i64)
        .single()
        .map(|t| {
            t.format_localized(tr("%-d %b %Y, %H:%M"), i18n::locale())
                .to_string()
        })
        .unwrap_or_default()
}

/// When something happened, briefly, for the room list: the time today, the weekday within the
/// last week, else the date.
fn brief(ts: u64) -> String {
    use chrono::TimeZone;
    let Some(t) = chrono::Local.timestamp_millis_opt(ts as i64).single() else {
        return String::new();
    };
    let days = (chrono::Local::now().date_naive() - t.date_naive()).num_days();
    let how = match days {
        0 => "%H:%M",
        1..7 => "%a",
        _ => tr("%-d %b"),
    };
    t.format_localized(how, i18n::locale()).to_string()
}

enum Cmd {
    /// The directory, new chats and rooms, invites and room settings (see `rooms`).
    Rooms(RoomCmd),
    /// On a mixnet (`transport.pigeonhole`) there is no homeserver or password: `user` is the
    /// whole user id.
    Login {
        hs: String,
        user: String,
        pass: String,
        transport: transport::Transport,
    },
    /// OIDC (MAS): open the browser, wait for the loopback redirect.
    Oidc {
        hs: String,
        transport: transport::Transport,
    },
    /// Whether that account has hadron rooms: on at once, off from its next start.
    SetHadron(OwnedUserId, bool),
    /// Give that account's recovery key, for its device here to take up its hadron rooms.
    TakeUp(OwnedUserId, String),
    /// Whether that account has a direct route (iroh) beside its server, from its next start.
    SetIroh(OwnedUserId, transport::Iroh),
    /// Give the device whose code this is a place in that account's mixnet group.
    Admit(OwnedUserId, String),
    /// Meet another user on that account's mixnet: mint a code for them to add us with, or
    /// add whoever's code this is.
    Contact(OwnedUserId, Option<String>),
    /// Set that account's recovery up (and with it its hadron identity); the view is told the
    /// recovery key.
    SetUp(OwnedUserId),
    /// Does this homeserver advertise OAuth 2.0 (native OIDC) login? Hides the password form.
    Probe {
        hs: String,
    },
    Open(OwnedRoomId),
    /// The wrapped command is about the open thread's timeline, not the room's.
    InThread(Box<Cmd>),
    /// Send the open timelines' items again (something they are drawn from has come).
    Repush,
    /// Follow a thread of the room (its root event), or none any more.
    OpenThread(OwnedRoomId, Option<String>),
    /// List the room's threads.
    Threads(OwnedRoomId),
    /// List more of them: the next (older) page.
    MoreThreads(OwnedRoomId),
    /// List the room's attachments (for the files panel).
    Files(OwnedRoomId),
    /// Send a text message, as a reply when an event id is given; translated first into a
    /// language (from ours), when one is given.
    Send(OwnedRoomId, String, Option<String>, Option<String>),
    /// Replace a message of ours (timeline item id) with new text.
    Edit(OwnedRoomId, String, String),
    /// Remove a message (timeline item id).
    Redact(OwnedRoomId, String),
    /// Send what these messages of a room say (in this order) on to other rooms.
    Forward(OwnedRoomId, Vec<String>, Vec<OwnedRoomId>),
    /// Translate these (message id, its language, its text) into a language.
    Translate(Vec<(String, String, String)>, String),
    /// Send again what failed to send in the room: the one item, or all of them.
    Retry(OwnedRoomId, Option<String>),
    /// The user, present, has the room's (or in a thread, the thread's) newest message before them:
    /// read receipt.
    Seen(OwnedRoomId),
    /// Take this release: download, verify, swap the bundle, restart.
    Update(update::Update),
    /// Fetch every version of an edited message for the history modal.
    History(OwnedRoomId, String),
    /// Find who sent an event, for the pill of a link to it.
    Sender(OwnedRoomId, String),
    /// Fetch an event's JSON for the source viewer.
    Source(OwnedRoomId, String),
    /// Search messages for this, in the open room or (`true`) all of them; the number says which
    /// search it was.
    Search(String, OwnedRoomId, bool, u64),
    /// Copy a `matrix:` permalink to the event to the clipboard.
    Link(OwnedRoomId, String),
    /// Download an attachment to a path the user picked.
    Save(MediaSource, std::path::PathBuf),
    /// Upload a file picked from disk as an attachment.
    Attach(OwnedRoomId, std::path::PathBuf, String),
    /// Send an m.location (lat, lon).
    Location(OwnedRoomId, f64, f64),
    /// Start sharing live location in the room, for so many ms; then (by whose share it is) a
    /// beacon of where we are, and the end of it.
    LiveStart(OwnedRoomId, u64),
    Beacon(OwnedUserId, OwnedRoomId, f64, f64),
    LiveStop(OwnedUserId, OwnedRoomId),
    /// Send this sound (48 kHz mono) to the room as a voice message.
    Voice(OwnedRoomId, Arc<Vec<i16>>),
    /// Fetch and decode a voice message (its media key and source), for `voice_ready`.
    FetchVoice(String, MediaSource),
    Paginate(OwnedRoomId),
    /// Toggle a reaction (key) on a timeline item (event or transaction id).
    React(OwnedRoomId, String, String),
    /// Fetch an animated image's frames (`anim_frame` plays them): its key, where it is, and the
    /// most pixels a side to keep.
    Anim(String, MediaSource, u32),
    /// Fetch a custom emoji's image (keyed `e:<uri>`).
    Emote(OwnedMxcUri),
    /// Save the emoji used lately (`Maser::recent`) to the account: `io.element.recent_emoji`,
    /// which Element keeps too.
    Recent(Vec<(String, u64)>),
    /// Load the joined member list for the right panel.
    Members(OwnedRoomId),
    /// Fetch one avatar thumbnail (members scrolled into view).
    Avatar(OwnedMxcUri),
    /// Fetch an original (lightbox): cache key, source.
    Fetch(String, MediaSource),
    /// Download a video to a temp file for the in-timeline player: media key, source, file name.
    PlayVideo(String, MediaSource, String),
    /// Download to a temp file and hand it to the OS (videos).
    OpenExternal(MediaSource, String),
    /// Resolve a member row's profile (members scrolled into view).
    Profile(OwnedRoomId, OwnedUserId),
    /// Invalidate the session, wipe the local store, back to the login screen.
    /// Log an account out and forget its stores.
    Logout(OwnedUserId),
    /// Act as this account from here on (the identity talking in the open room).
    As(OwnedUserId),
    /// The accounts toggled off: their rooms and spaces are left out.
    Off(Vec<OwnedUserId>),
    /// We are (or have stopped) typing in a room.
    Typing(OwnedRoomId, bool),
    /// A member's power level in a room, and ours over them.
    Power(OwnedRoomId, OwnedUserId),
    /// Whether we have verified someone, and which of their devices they have not.
    Trust(OwnedUserId),
    /// The same for a whole room, kept under the room's id: verified when everyone in it is.
    RoomTrust(OwnedRoomId),
    /// Open the account's page at its account service (MAS).
    Manage(OwnedUserId),
    /// Recovery key: restores the cross-signing secrets (so this device signs itself) and key
    /// backup.
    Recover(String),
    /// Replace the account's cryptographic identity (nothing left to prove this device by), and
    /// set up recovery for the new one. With the account's password, once the server asked.
    Reset(Option<String>),
    /// Ask the user's other devices to verify this one (emoji SAS).
    Verify,
    /// Ask that user to verify with us (emoji SAS), in our direct chat with them.
    VerifyUser(OwnedUserId),
    /// Take up the request we were asked about.
    VerifyAccept,
    /// The emoji matched (true) or not.
    Sas(bool),
    /// Give up on the request or SAS in progress (so it doesn't linger and block the next one).
    VerifyCancel,
    /// Smoke hook: first device of an account sets up cross-signing (UIA password) and recovery,
    /// printing the recovery key on stderr.
    Bootstrap(String),
    /// Join the room's call (needs an encrypted room), publishing on that SFU (settings;
    /// `MASER_SFU` overrides).
    Call(OwnedRoomId, String),
    Hangup,
    /// The microphone and camera to capture from (this call and the next).
    Devices(Option<String>, Option<String>),
    /// Decline the call that notification event (in that room) announced.
    Decline(OwnedRoomId, String),
    /// The app is exiting: hang up, then acknowledge.
    Quit(std::sync::mpsc::Sender<()>),
    Mute(bool),
    /// The language changed: the open timelines again, with their state lines in it.
    Retranslate,
    /// "Report a problem": what the user wrote, sent with the logs.
    Report(String),
    /// Camera off (true) or on.
    Video(bool),
    /// A member's tile size in physical pixels (simulcast layer choice).
    Tile(String, u32, u32),
}

type Flow = Arc<std::sync::Mutex<(Option<VerificationRequest>, Option<SasVerification>)>>;

/// Where the session-verification modal is.
#[derive(Clone, PartialEq)]
enum Verify {
    Idle,
    /// Someone else asks to verify with us: taken up or declined.
    Asked,
    Busy(String),
    Emoji(Vec<(&'static str, &'static str)>),
    Done,
    Failed(String),
    /// Reset the account's cryptographic identity: asked whether to, asked for the password
    /// (a server that wants one for it), and the recovery key the new identity was given.
    Reset,
    Password,
    Key(String),
}

/// What `session.json` holds: homeserver + either auth API's session.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Saved {
    Matrix(MatrixSession),
    OAuth {
        client_id: String,
        user: UserSession,
    },
}

// ---------------------------------------------------------------- view

use egui::{
    Align, Color32, FontId, Label, Layout, Rect, RichText, Sense, Stroke, TextEdit, TextFormat,
    Vec2, pos2, text::LayoutJob,
};

type Image = egui::ColorImage;

/// What the SDK's side sends the UI. (`Send` where that is another thread: in a browser it is
/// the same one, and what the SDK hands back, its errors among it, is not `Send` there.)
#[cfg(not(target_arch = "wasm32"))]
type UiFn = Box<dyn FnOnce(&mut Maser) + Send>;
#[cfg(target_arch = "wasm32")]
type UiFn = Box<dyn FnOnce(&mut Maser)>;

/// SDK thread → UI: closures applied to the app before the next frame.
#[derive(Clone)]
struct UiSender {
    tx: std::sync::mpsc::Sender<UiFn>,
    ctx: egui::Context,
}

impl UiSender {
    fn send(&self, f: impl FnOnce(&mut Maser) + matrix_sdk_common::SendOutsideWasm + 'static) {
        let _ = self.tx.send(Box::new(f));
        self.ctx.request_repaint();
    }
}

/// The light theme is on.
static LIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
fn light() -> bool {
    LIGHT.load(std::sync::atomic::Ordering::Relaxed)
}

/// A colour token as the theme in use has it.
fn c(t: Tok) -> Color32 {
    let [r, g, b, a] = (if light() { t.1 } else { t.0 }).to_be_bytes();
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// A colour that is the same in both themes (account swatches, colours messages ask for), from
/// 0xRRGGBB.
fn rgb(x: u32) -> Color32 {
    Color32::from_rgb((x >> 16) as u8, (x >> 8) as u8, x as u8)
}

/// Nothing has the keyboard, and it is a dialog field's to take: not in the frame Enter is pressed,
/// when a one-line field has just let go of it for the dialog's action (`confirmed`) to see.
fn unclaimed(ctx: &egui::Context) -> bool {
    ctx.memory(|m| m.focused().is_none()) && !ctx.input(|i| i.key_pressed(egui::Key::Enter))
}

/// A dialog's positive action, as drawn: it has the keyboard (so Enter does it) unless something
/// else in the dialog does, and Enter in a one-line field (which lets go of the keyboard at it)
/// does it too. True when it is to be done.
fn confirmed(r: egui::Response) -> bool {
    // (Not the Enter that opened the dialog: only one pressed in a dialog already showing.)
    let frame = r.ctx.cumulative_frame_nr();
    let before = r.ctx.data_mut(|d| d.get_temp::<u64>(r.id));
    if before != Some(frame) {
        r.ctx.data_mut(|d| d.insert_temp(r.id, frame));
    }
    let free = r.enabled() && r.ctx.memory(|m| m.focused().is_none());
    if free {
        r.request_focus();
    }
    let enter = free
        && before.is_some_and(|b| b + 1 == frame)
        && r.ctx.input(|i| i.key_pressed(egui::Key::Enter));
    r.clicked() || enter
}

/// How artwork and pictures are sampled: with mipmaps, since they are stored at twice the size
/// they are drawn at or more (for 2x screens), and on a 1x screen plain linear sampling skips
/// pixels (jagged icons).
const MIPPED: egui::TextureOptions = egui::TextureOptions {
    mipmap_mode: Some(egui::TextureFilter::Linear),
    ..egui::TextureOptions::LINEAR
};

/// The least time between two readings of the member list (each is a pass over the store, on the
/// loop that everything else waits its turn on).
const MEMBERS_EVERY: f64 = 3.0;

/// A faint wash over the background (hover, placeholders): lighter on dark, darker on light.
fn veil(alpha: u8) -> Color32 {
    if light() {
        Color32::from_black_alpha(alpha)
    } else {
        Color32::from_white_alpha(alpha)
    }
}

/// Dress egui in the theme: Compound's canvas background, primary text, subtle fills and hairlines.
fn apply_theme(ctx: &egui::Context, on_light: bool) {
    LIGHT.store(on_light, std::sync::atomic::Ordering::Relaxed);
    ctx.set_theme(if on_light {
        egui::Theme::Light
    } else {
        egui::Theme::Dark
    });
    ctx.all_styles_mut(|s| {
        s.visuals = if on_light {
            egui::Visuals::light()
        } else {
            egui::Visuals::dark()
        };
        let v = &mut s.visuals;
        v.panel_fill = c(BG_CANVAS);
        v.window_fill = c(BG_CANVAS);
        v.extreme_bg_color = c(BG_SUBTLE);
        v.faint_bg_color = c(BG_SUBTLE);
        v.override_text_color = Some(c(TEXT_PRIMARY));
        v.widgets.noninteractive.bg_stroke.color = c(BORDER);
        v.widgets.noninteractive.fg_stroke.color = c(TEXT_PRIMARY);
        v.widgets.inactive.bg_fill = c(SELECTED);
        v.widgets.inactive.weak_bg_fill = c(SELECTED);
        v.widgets.hovered.bg_fill = c(BORDER);
        v.widgets.hovered.weak_bg_fill = c(BORDER);
        v.widgets.active.bg_fill = c(BORDER);
        v.widgets.active.weak_bg_fill = c(BORDER);
        v.selection.bg_fill = c(ACCENT).linear_multiply(0.4);
        // Compound's type scale: chrome in body-sm, captions in body-xs, titles in heading-sm
        // semibold (message text is body-md: `BODY`).
        use egui::TextStyle as T;
        s.text_styles = [
            (T::Small, FontId::proportional(FONT_SIZE_BODY_XS)),
            (T::Body, FontId::proportional(FONT_SIZE_BODY_SM)),
            (T::Button, FontId::proportional(FONT_SIZE_BODY_SM)),
            (T::Monospace, FontId::monospace(FONT_SIZE_BODY_SM)),
            (T::Heading, FontId::new(FONT_SIZE_HEADING_SM, bold_family())),
        ]
        .into();
        // Its 4 px grid, and its shapes: inputs and inline buttons 8, menus and dialogs 12.
        s.spacing.item_spacing = Vec2::new(SPACE_2X, SPACE_1X);
        s.spacing.button_padding = Vec2::new(SPACE_3X, SPACE_1X);
        s.spacing.interact_size.y = SPACE_7X;
        s.spacing.menu_margin = egui::Margin::same(SPACE_2X as i8);
        s.spacing.window_margin = egui::Margin::same(SPACE_6X as i8);
        for w in [
            &mut v.widgets.noninteractive,
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.corner_radius = RADIUS.into();
        }
        v.menu_corner_radius = RADIUS_LARGE.into();
        v.window_corner_radius = RADIUS_LARGE.into();
        v.window_stroke = Stroke::new(BORDER_WIDTH_1, c(BORDER));
        v.popup_shadow = egui::Shadow {
            offset: [0, 4],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(if on_light { 26 } else { 96 }),
        };
        v.window_shadow = v.popup_shadow;
    });
}

struct Maser {
    tx: UnboundedSender<Cmd>,
    rx: std::sync::mpsc::Receiver<UiFn>,
    logged_in: bool,
    /// The homeserver last asked how it logs in (`Cmd::Probe`), and whether by OIDC: `None` until
    /// it answers.
    probed: Option<(String, Option<bool>)>,
    /// Messages shown translated (by id): the language each was in (its English name) and what
    /// it says in ours, or `None` while that is awaited.
    translated: HashMap<String, (&'static str, Option<String>)>,
    /// Translating everything in view (the room header's button).
    auto: translate::Auto,
    /// Is this device cross-signed by its owner (None: not known yet)? Drives the verify modal.
    verified: Option<bool>,
    verify: Verify,
    recovery_key: String,
    verify_later: bool,
    /// The account the verify modal is about.
    verify_as: Option<OwnedUserId>,
    /// The verification in the modal is of someone else: the account of ours doing it (None: the
    /// one in use), and their id and name.
    verify_user: Option<(Option<OwnedUserId>, String, String)>,
    /// The accounts whose session here is not verified.
    unverified: HashSet<OwnedUserId>,
    /// Who we are logged in as, the one talking in the open room, and whether the
    /// "add another account" login is up.
    accounts: Vec<Account>,
    acting: Option<OwnedUserId>,
    adding: bool,
    /// The account being asked about logging out of.
    logging_out: Option<OwnedUserId>,
    /// The room list's custom sections and where Rooms and People come among them, in order, as
    /// (tag, name): `sdk::sections`.
    sections: Vec<(String, String)>,
    /// "New section…" asked from a room's menu: the room to put in it, as whom, and the name so
    /// far.
    new_section: Option<(OwnedRoomId, Option<OwnedUserId>, String)>,
    /// The spaces in tree order with what was missed in each (id, name, avatar, count): worked
    /// out when the rooms or spaces change, not every frame (it is spaces x rooms).
    /// The right panel's views before this one (what Back returns to), the one shown last frame,
    /// and whether this frame's change was Back itself.
    /// The room whose files were last asked for.
    files_asked: Option<OwnedRoomId>,
    panel_stack: Vec<Panel>,
    panel_was: Panel,
    panel_back: bool,
    rail_cache: Option<Vec<(OwnedRoomId, String, Option<OwnedMxcUri>, u64)>>,
    /// y of the bottom of the room header (or call panel): the top of the timeline.
    hairline: f32,
    /// A saved session is being restored: show nothing rather than flash the login form.
    restoring: bool,
    /// Room to reopen once the room list arrives (`~/.maser/last_room`).
    restore_room: Option<OwnedRoomId>,
    /// The open room and the group it was in when opened (2: mentions, 1: other missed
    /// notifications, 0: neither): it stays in that group in the room list until another room
    /// is opened (reading it would sink it at once).
    held: Option<(OwnedRoomId, u8)>,
    layout: Persisted,
    // last layout noticed by `persist` (panel widths are written into `layout` directly)
    seen: Persisted,
    /// Layout changed and not yet written (written once it has been still for half a second).
    layout_dirty: Option<crate::Instant>,
    status: String,
    /// Transports: what the login form has chosen, and what settings shows of each account's.
    hadron: transport::Form,
    hs: String,
    user: String,
    pass: String,
    rooms: Vec<RoomSummary>,
    selected: Option<OwnedRoomId>,
    /// Rooms viewed, oldest first, and where in them we are (Cmd/Ctrl-[ and ] step through).
    trail: (Vec<OwnedRoomId>, usize),
    items: Vec<Item>,
    draft: String,
    /// Pills in the draft: (their marked label as it sits in the text, the link).
    draft_pills: Vec<(String, String)>,
    /// What was being written in the rooms we have left (text, pills), for when we are back.
    // ponytail: in memory, and the room's composer only; persist (and keep threads' drafts) if
    // losing them on quit bites.
    drafts: HashMap<OwnedRoomId, (String, Vec<(String, String)>)>,
    compose: Compose,
    /// A sent message being rewritten where it stands in the timeline: (its id, the new text,
    /// whether its box still wants the keyboard).
    edit: Option<(String, String, bool, Vec<(String, String)>)>,
    /// Give the composer keyboard focus on the next frame (a reply was just started, an edit
    /// ended).
    focus_composer: bool,
    /// The message menu: (item id, where it was opened).
    menu: Option<(String, egui::Pos2)>,
    emoji: Option<(Option<String>, egui::Pos2)>,
    /// A message (item id) waiting for "Remove?" to be confirmed.
    removing: Option<String>,
    /// Messages being picked to forward, and then where to.
    forward: Option<forward::Forwarding>,
    /// What was just done, shown for a moment: its text, whether it is ticked, and until when.
    toast: Option<(String, bool, f64)>,
    /// The edit-history modal: the event and its versions (timestamp, body), oldest first; None
    /// while loading.
    history: Option<(String, Option<Vec<(u64, String)>>)>,
    /// Joined spaces, the one the room list is narrowed to, and the switcher's filter text
    /// (`space_open`: open the switcher this frame).
    spaces: Vec<Space>,
    space: Option<OwnedRoomId>,
    space_filter: String,
    space_open: bool,
    /// The video playing in the timeline.
    video: Option<video::Playing>,
    /// The room whose right-click menu is open, and where.
    room_menu: Option<(OwnedRoomId, egui::Pos2)>,
    /// The open room/people dialog, whether its request is under way, and how that failed.
    dialog: Option<Dialog>,
    dialog_busy: bool,
    /// The account the dialog acts as.
    dialog_as: Option<OwnedUserId>,
    dialog_err: Option<String>,
    /// State changes shown one by one, where a run of them would be summed up in a line (by id).
    unfolded: HashSet<String>,
    /// The image pack being edited (settings, room settings).
    pack: Option<PackEdit>,
    /// The source viewer: the event and its JSON (None while loading).
    source: Option<(String, Option<String>)>,
    /// The message search, while its dialog is up.
    search: Option<Search>,
    goto: Option<Goto>,
    /// The message a permalink landed on, highlighted until this time (`t()`).
    flash: Option<(String, f64)>,
    /// May we remove other people's messages in the open room?
    can_redact: bool,
    /// The open room's power levels: those set per user (by id), and everyone else's.
    powers: (HashMap<String, i64>, i64),
    /// What the acting account's crypto knows of people, by user id (None: asked, not yet told).
    trust: HashMap<String, Option<Trust>>,
    /// Decoded images (avatars, thumbnails, originals, blurhashes) by cache key; uploaded as
    /// textures on first use.
    images: HashMap<String, Arc<Image>>,
    textures: HashMap<String, egui::TextureHandle>,
    /// Scroll the timeline by this many logical px next frame (the smoke hook, its scrollbar).
    inject_scroll: Option<f32>,
    /// The app settings dialog is open.
    settings: bool,
    /// The settings dialog: the tab it is on, and what is in its search field.
    settings_at: (usize, String),
    /// The newest message a read receipt was asked for (`mark_seen`), and when the user last did
    /// anything.
    read_to: Option<String>,
    last_input: f64,
    /// A newer release on offer (update.rs), the one that was declined, and the restart once one
    /// is in place.
    update: Option<update::Update>,
    update_skipped: Option<String>,
    /// What the last look for one found, for the settings.
    update_status: String,
    /// The newer release's page, once one was found.
    update_notes: Option<String>,
    /// "Report a problem": what is being written, and how sending it went.
    report: (String, String),
    quit: bool,
    /// The room list's filter pill that is on (`Maser::PILLS`), while they are shown.
    list_filter: [bool; 4],
    /// Smoke hooks' pointer events, for the next frame's input.
    inject: Vec<egui::Event>,
    /// The custom emoji the open room can use (MSC2545 image packs), and what is typed in the
    /// picker's search.
    emotes: Packs,
    /// The emoji used lately, the last first, each with how often: the quick reactions
    /// (`emoji::quick`).
    recent: Vec<(String, u64)>,
    emoji_q: String,
    /// The actions floating over the hovered message: whose they are, where, and the frame they
    /// were last drawn in (the pointer over them is over that message, not the one they
    /// overlap).
    bar: Option<(String, Rect, u64)>,
    /// Media being downloaded, by `Media::key`: how much of it is here (0 to 1).
    // ponytail: one figure per attachment; its thumbnail and original arriving together share (and
    // end) it.
    downloads: HashMap<String, f32>,
    /// Full-screen media viewer: cache key of the original (thumbnail shows until it lands).
    lightbox: Option<Lightbox>,
    /// A file about to be sent, and the caption being typed for it.
    uploading: Option<(std::path::PathBuf, String)>,
    /// The file or location being picked is for the open thread, not the room.
    to_thread: bool,
    /// A file dropped on the window, where the pointer was known to be then, and when: it
    /// goes to the room or the thread once the pointer says which it was dropped on.
    dropped: Option<(std::path::PathBuf, Option<egui::Pos2>, f64)>,
    /// The mention list over the composer: the highlighted row, the mention (its start in the
    /// draft) it was dismissed for, and the room whose members were asked for on its account.
    ac_sel: usize,
    ac_off: Option<usize>,
    /// Tab was pressed on a bare word starting there: it is completed as a mention of someone (as
    /// if it began with @).
    ac_bare: Option<usize>,
    ac_asked: Option<OwnedRoomId>,
    tiles: Option<walkers::HttpTiles>,
    /// The lightbox map's view; reset to the point when it opens.
    map_mem: walkers::MapMemory,
    icons: HashMap<&'static str, egui::TextureHandle>,
    member_filter: String,
    /// Who is typing in the open room (names), and whether their line's space is kept now
    /// that they have stopped (so the timeline does not jump back down).
    typing: Vec<String>,
    typing_hole: bool,
    /// Where we had read up to when the room was opened (the item after it) and when that was
    /// shown: a line that fades. `marker_done`: decided for this visit.
    marker: Option<(String, f64)>,
    marker_done: bool,
    /// The member in the right panel: their power (and who it was asked for), a custom level
    /// being typed, and a kick (false) or ban (true) of someone awaiting its reason.
    power: Option<Power>,
    power_asked: String,
    custom_level: Option<i64>,
    moderate: Option<(bool, OwnedUserId, String)>,
    /// Cmd/Ctrl-K room switcher: (query, highlighted row).
    switcher: Option<(String, usize)>,
    /// The open room's topic: plain text and, when it has one, HTML; expanded or clamped.
    topic: Option<(String, Option<String>)>,
    topic_open: bool,
    panel: Panel,
    /// The open thread, whether its view is the one swapped in right now, the open room's
    /// threads (None: loading) and a room to open once the swap is undone.
    thread: Option<Thread>,
    in_thread: bool,
    threads: Option<Vec<ThreadRow>>,
    /// There are older threads than those listed; the next page of them is asked for; and it has
    /// come (so the list stays where it was, under what was added above).
    threads_more: bool,
    threads_asked: bool,
    threads_shift: bool,
    /// The open room's attachments, oldest first (`None` while they are fetched): (it, who sent
    /// it, when).
    files: Option<Vec<(Media, Member, u64, String)>>,
    pending_open: Option<OwnedRoomId>,
    /// While the thread's view is in place: the thread's root, and (asked for from there) the
    /// event to go to in the room once its view is back.
    thread_root: Option<String>,
    pending_goto: Option<String>,
    /// The SDK side has sent all there is to show of the room just opened (`Maser::open` waits for
    /// it).
    opened: bool,
    /// Joined members of the open room, sorted by id; rows resolve profiles as they show.
    members: Vec<Member>,
    /// Those of `members` who are invited and have not joined: their own section of the list.
    invited: HashSet<String>,
    /// Membership has changed since the list was read; and when it was last asked for (it is
    /// asked for again no sooner than `MEMBERS_EVERY` later, however much changes or fails).
    members_stale: bool,
    members_asked: f64,
    /// How many the open room said had joined, and whether its members were all known, when
    /// the list was last found out of date: a change in either is one more way to find that out
    /// (after a gap in the sync, the SDK says the members are no longer all known).
    members_count: Option<(u64, bool)>,
    /// Scroll the timeline to its newest message on the next frame (room just opened / sent).
    rescroll: u8,
    /// Where the timeline is scrolled to: the item whose block's bottom is this many px under the
    /// view's bottom (none: at the newest message). And the height each block was when last laid
    /// out, by its first item's id (with what it was then: `Block::sig`).
    top: Option<(String, f32)>,
    heights: HashMap<String, (u64, f32)>,
    /// The last page of history failed: none is asked for again until the timeline is scrolled.
    page_hold: bool,
    /// Back-pagination in flight / the room's start was reached.
    paginating: bool,
    at_start: bool,
    /// `--screenshot path`: capture after `shot_wait` seconds and exit (smoke test).
    shot: Option<(String, crate::Instant, f64)>,
    shot_n: u32,
    /// The call we are in (or that just ended, until dismissed).
    call: Option<rtc::CallState>,
    /// The room that call is in: its strip shows there only.
    call_room: Option<OwnedRoomId>,
    /// A login is in flight (the form offers Cancel).
    logging_in: bool,
    /// Where the room list's rows were drawn this frame: a file dropped on one is for that room.
    row_rects: Vec<(Rect, OwnedRoomId)>,
    /// Where the room (header, timeline, composer) is on screen: the search dialog hangs under its
    /// header.
    centre: Rect,
    /// Calls being offered (the toasts).
    rings: Vec<Ring>,
    /// The microphones and cameras there are, as the call in progress listed them.
    call_devices: (Vec<String>, Vec<String>),
    /// Latest video frame per tile ("you" = our preview, else member id) and its texture.
    call_frames: HashMap<String, Arc<egui::ColorImage>>,
    call_tex: HashMap<String, (egui::TextureHandle, usize)>,
    /// The tile height last reported per member, so a layout change reports once.
    call_tile_h: HashMap<String, u32>,
    /// CoreLocation, started when the location picker first opens.
    geo: Option<geo::Geo>,
    /// The "share location" dialog, while it asks; and our live shares that are on.
    share_ask: Option<live::ShareAsk>,
    shares: Vec<live::Share>,
    voice: voice::Voice,
    rich: rte::Rich,
}

/// A line for the log (stderr: ~/.maser/maser.log when launched as an app), with the time.
pub fn note(what: &str) {
    let line = format!("{} maser: {what}", chrono::Local::now().format("%F %T"));
    #[cfg(target_arch = "wasm32")]
    web_sys::console::log_1(&line.into());
    #[cfg(not(target_arch = "wasm32"))]
    eprintln!("{line}");
}

fn data_dir() -> std::path::PathBuf {
    let d = std::env::home_dir().unwrap_or_default().join(".maser");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Tiny stand-in for anyhow: every error becomes a string for the status line.
mod anyhow_lite {
    pub type Result<T> = std::result::Result<T, String>;
}

#[cfg(not(target_arch = "wasm32"))]
pub fn run() {
    // Each account holds a pool of connections to each of its four SQLite stores (two or three
    // files apiece): a few accounts are past the 256 files a macOS app may have open by default,
    // after which stores, sockets and logins all fail. Ask for more (10240 is macOS's most).
    #[cfg(unix)]
    unsafe {
        let mut l = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut l) == 0 && l.rlim_cur < 10240 {
            l.rlim_cur = l.rlim_max.min(10240);
            libc::setrlimit(libc::RLIMIT_NOFILE, &l);
        }
    }
    // Launched as an app (stderr is /dev/null: a device, but no terminal; not a pipe or a file,
    // which whoever ran us reads), what we print goes to ~/.maser/maser.log: sync trouble
    // (`note`), errors, a panic's message. Kept to about a megabyte, with the one before beside it.
    #[cfg(unix)]
    if !std::io::IsTerminal::is_terminal(&std::io::stderr())
        && unsafe {
            let mut st: libc::stat = std::mem::zeroed();
            libc::fstat(2, &mut st) != 0 || st.st_mode & libc::S_IFMT == libc::S_IFCHR
        }
    {
        use std::os::fd::AsRawFd;
        let path = data_dir().join("maser.log");
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1 << 20) {
            let _ = std::fs::rename(&path, path.with_extension("log.old"));
        }
        if let Ok(f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            unsafe {
                libc::dup2(f.as_raw_fd(), 2);
            }
        }
    }
    t(); // (The clock launch is timed by starts here.)
    note(&format!("started, version {}", update::VERSION));
    // The SDK's log lines go where ours do. MASER_LOG chooses which, as RUST_LOG would
    // (`debug`, `matrix_sdk::event_cache=debug`): by default, what it reports at info and up.
    // ponytail: the log is cut to size only at launch; rotate while running if a session's
    // grows too large (a report sends each file's last megabyte).
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(tracing_subscriber::EnvFilter::new(
            std::env::var("MASER_LOG").unwrap_or_else(|_| "info".into()),
        ))
        .init();
    rustls::crypto::ring::default_provider()
        .install_default()
        .expect("rustls provider");
    // `maser --screenshot out.png [--wait secs]`: capture the window after `wait` seconds and exit.
    let shot = std::env::args().skip_while(|a| a != "--screenshot").nth(1);
    let wait: f64 = std::env::args()
        .skip_while(|a| a != "--wait")
        .nth(1)
        .and_then(|w| w.parse().ok())
        .unwrap_or(5.0);
    let icon = image::load_from_memory(include_bytes!("../assets/icon.png"))
        .ok()
        .map(|icon| {
            let mut rgba = icon.to_rgba8();
            for p in rgba.pixels_mut() {
                if p.0[0] < 24 && p.0[1] < 24 && p.0[2] < 24 {
                    p.0[3] = 0;
                }
            } // black corners -> transparent
            egui::IconData {
                width: rgba.width(),
                height: rgba.height(),
                rgba: rgba.into_raw(),
            }
        });
    let saved = Persisted::load();
    let mut viewport = egui::ViewportBuilder::default().with_title("maser");
    viewport = match saved.win {
        Some([x, y, w, h]) if w > 100.0 && h > 100.0 => {
            viewport.with_position([x, y]).with_inner_size([w, h])
        }
        _ => viewport.with_inner_size([900.0, 600.0]),
    };
    viewport = viewport.with_min_inner_size([200.0 + Maser::CENTRE_MIN + 160.0, 300.0]);
    if let Some(icon) = icon {
        viewport = viewport.with_icon(icon);
    }
    // Test runs: macOS stops painting an occluded window, which would stall the frame-driven hook
    // steps and the screenshot, so keep it on top; but it does not take the keyboard from whoever
    // is at the machine (the hooks' input is injected, not typed).
    let test = shot.is_some();
    if test {
        viewport = viewport.with_always_on_top().with_active(false);
    }
    let opts = eframe::NativeOptions {
        viewport,
        #[cfg(target_os = "macos")]
        event_loop_builder: Some(Box::new(move |b| {
            use winit::platform::macos::EventLoopBuilderExtMacOS;
            b.with_activate_ignoring_other_apps(!test);
        })),
        ..Default::default()
    };
    eframe::run_native(
        "maser",
        opts,
        Box::new(move |cc| {
            let (mut app, rx, ui) = create(cc, saved);
            app.shot = shot.map(|p| (p, crate::Instant::now(), wait));
            std::thread::spawn(move || {
                tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .worker_threads(2)
                    .build()
                    .unwrap()
                    .block_on(backend(rx, ui));
            });
            Ok(Box::new(app))
        }),
    )
    .expect("eframe");
}

/// The test hooks' environment (`MASER_KEYS` and friends): the process's own natively; in a
/// browser, which has none, the page's query string (`?MASER_KEYS=later&MASER_HS=...`).
#[cfg(not(target_arch = "wasm32"))]
pub use std::env;
#[cfg(target_arch = "wasm32")]
pub mod env {
    use std::{cell::RefCell, collections::HashMap, ffi::OsString};
    thread_local! {
        static VARS: RefCell<HashMap<String, String>> = RefCell::new(
            web_sys::window()
                .and_then(|w| w.location().search().ok())
                .unwrap_or_default()
                .trim_start_matches('?')
                .split('&')
                .filter_map(|kv| kv.split_once('='))
                .filter_map(|(k, v)| Some((k.to_owned(), js_sys::decode_uri_component(v).ok()?.into())))
                .collect(),
        );
    }
    pub fn var(k: &str) -> Result<String, std::env::VarError> {
        VARS.with_borrow(|v| v.get(k).cloned())
            .ok_or(std::env::VarError::NotPresent)
    }
    pub fn var_os(k: &str) -> Option<OsString> {
        var(k).ok().map(Into::into)
    }
    pub unsafe fn set_var(k: &str, value: &str) {
        VARS.with_borrow_mut(|v| v.insert(k.to_owned(), value.to_owned()));
    }
    pub unsafe fn remove_var(k: &str) {
        VARS.with_borrow_mut(|v| v.remove(k));
    }
}

/// In a browser (web/): the app draws on the page's canvas, and the SDK's side of it runs on the
/// page's own event loop, between frames (there is the one thread).
#[cfg(target_arch = "wasm32")]
pub fn run() {
    use wasm_bindgen::JsCast;
    std::panic::set_hook(Box::new(|info| {
        web_sys::console::error_1(&info.to_string().into());
    }));
    t();
    note(&format!("started, version {}", update::VERSION));
    let saved = Persisted::load();
    wasm_bindgen_futures::spawn_local(async move {
        let canvas = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.get_element_by_id("maser"))
            .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok())
            .expect("the page has a canvas with id `maser`");
        let started = eframe::WebRunner::new()
            .start(
                canvas,
                eframe::WebOptions::default(),
                Box::new(move |cc| {
                    let (app, rx, ui) = create(cc, saved);
                    wasm_bindgen_futures::spawn_local(backend(rx, ui));
                    Ok(Box::new(app))
                }),
            )
            .await;
        if let Err(e) = started {
            web_sys::console::error_1(&e);
        }
    });
}

/// The app as it starts (fonts, theme, what was saved), and the two ends its SDK side takes.
fn create(
    cc: &eframe::CreationContext<'_>,
    saved: Persisted,
) -> (Maser, UnboundedReceiver<Cmd>, UiSender) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (ui_tx, ui_rx) = std::sync::mpsc::channel();
    install_fonts(&cc.egui_ctx);
    // Animated scroll targets outlive the frame that set them and fight the offset
    // corrections the timeline makes when history is prepended.
    // Pad, prepend and stale-offset corrections can each need a re-run of the same frame.
    cc.egui_ctx
        .options_mut(|o| o.max_passes = std::num::NonZeroUsize::new(4).unwrap());
    apply_theme(&cc.egui_ctx, saved.light);
    i18n::set_lang(&saved.lang);
    cc.egui_ctx.all_styles_mut(|s| {
        s.scroll_animation = egui::style::ScrollAnimation::none();
        // No kinetic coasting or rubber band: a programmatic offset past the previous
        // frame's bounds (prepend shift, window shrink) would otherwise be
        // treated as overscroll and spring back, leaving a velocity that
        // coasts for half a second (the "drift").
        s.spacing.scroll.kinetic = egui::style::KineticScrollStyle {
            decay_time: 0.0,
            rubber_band: false,
            ..Default::default()
        };
    });
    #[cfg(target_arch = "wasm32")]
    files::init(&cc.egui_ctx);
    let ui = UiSender {
        tx: ui_tx,
        ctx: cc.egui_ctx.clone(),
    };
    let mut app = Maser::fresh(tx, ui_rx);
    app.panel = saved.panel();
    app.seen = saved.clone();
    app.layout = saved;
    app.send_off();
    (app, rx, ui)
}

/// Sizes, gaps and colours come from Compound's tokens (cpd.rs), not from numbers at the call site.
#[test]
fn no_literal_sizes() {
    let needles = [
        [".si", "ze("].concat(),
        ["add_sp", "ace("].concat(),
        ["FontId::prop", "ortional("].concat(),
        ["Modal", "::new("].concat(),
        [" c(", "0x"].concat(),
    ];
    for f in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap() {
        let path = f.unwrap().path();
        // (rtc.rs: the call view, not swept yet.)
        if path.ends_with("cpd.rs") || path.ends_with("rtc.rs") || path.is_dir() {
            continue;
        }
        for (n, line) in std::fs::read_to_string(&path).unwrap().lines().enumerate() {
            for needle in &needles {
                let literal = line.match_indices(needle.as_str()).any(|(i, _)| {
                    needle.ends_with("0x")
                        || needle.starts_with("Modal") && !path.ends_with("controls.rs")
                        || line[i + needle.len()..].starts_with(|c: char| c.is_ascii_digit())
                });
                assert!(
                    !literal,
                    "{}:{}: use a cpd token (or `dialog`) for `{needle}`",
                    path.display(),
                    n + 1
                );
            }
        }
    }
}

#[test]
fn only_a_reply_fallback_is_stripped() {
    assert_eq!(
        strip_reply_fallback("> <@a:hs> said\n> more\n\nreply"),
        "reply"
    );
    assert_eq!(strip_reply_fallback("> * <@a:hs> waves\n\nreply"), "reply");
    assert_eq!(
        strip_reply_fallback("> a quote\nand more"),
        "> a quote\nand more"
    );
}
