#![recursion_limit = "256"]
// No console window beside the GUI on Windows (eprintln output is then dropped).
#![cfg_attr(windows, windows_subsystem = "windows")]
//! maser: how small can a desktop Matrix client be on matrix-rust-sdk + egui?
//!
//! One tokio thread owns the SDK; the UI thread owns the window. They talk
//! through two queues: `Cmd` (UI → SDK) and `UiSender` closures (SDK → UI)
//! applied to the app state before the next frame. Branch `egui`: the view is
//! eframe/egui instead of blenderui, to compare size and get selectable text,
//! native scrollbars, colour emoji and accessibility.

use std::{collections::{HashMap, HashSet}, pin::Pin, sync::Arc, time::Duration};

mod rtc;

use futures_util::{Stream, StreamExt};

use matrix_sdk::{
    Client, Room, RoomMemberships,
    deserialized_responses::RawSyncOrStrippedState,
    authentication::{
        matrix::MatrixSession,
        oauth::{
            ClientId, ClientRegistrationData, OAuthSession, UserSession,
            registration::{ApplicationType, ClientMetadata, Localized, OAuthGrantType},
        },
    },
    encryption::{VerificationState, verification::{SasState, SasVerification, Verification, VerificationRequest, VerificationRequestState}},
    media::{MediaFormat, MediaRequestParameters, MediaThumbnailSettings},
    ruma::{
        OwnedMxcUri, OwnedRoomId, OwnedUserId, UserId,
        api::client::uiaa,
        events::{SyncStateEvent, key::verification::request::ToDeviceKeyVerificationRequestEvent, room::{MediaSource, message::RoomMessageEventContent, topic::RoomTopicEventContent}},
        media::Method,
        serde::Raw,
    },
    utils::UrlOrQuery,
};
use matrix_sdk_base::latest_event::LatestEventValue;
use serde::{Deserialize, Serialize};
use url::Url;
use matrix_sdk_ui::{
    eyeball_im::{Vector, VectorDiff},
    sync_service::SyncService,
    timeline::{RoomExt, Timeline, TimelineDetails, TimelineEventItemId, TimelineItem},
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

// ---------------------------------------------------------------- snapshots

#[derive(Clone, PartialEq)]
struct RoomSummary {
    id: OwnedRoomId,
    name: String,
    avatar: Option<OwnedMxcUri>,
    alias: Option<String>,
    unread: u64,
    preview: Option<String>,
    members: u64,
    ts: u64,
}

#[derive(Clone, PartialEq)]
struct Member {
    id: String,
    name: String,
    avatar: Option<OwnedMxcUri>,
    /// Profile (name, avatar) read from the store yet? Member rows start as bare ids.
    resolved: bool,
}

#[derive(Clone)]
/// Pick: a map whose centre is the location to share, started at (lat, lon).
/// Upload: preview of a file about to be sent, with its caption being typed.
enum Lightbox { Image(String), Map(String), Pick(f64, f64), Upload(std::path::PathBuf, String) }

/// The right panel.
#[derive(Clone, PartialEq)]
enum Panel {
    None,
    Members,
    Member(Member),
}

/// `~/.maser/layout`: window rect, panel widths and the right panel's contents, so a relaunch
/// draws the same skeleton before the SDK has anything to put in it.
#[derive(Clone, PartialEq, Default, Debug, Serialize, Deserialize)]
struct Persisted {
    win: Option<[f32; 4]>,
    left: Option<f32>,
    right: Option<f32>,
    /// `members` or `member:<user id>`.
    panel: Option<String>,
}

impl Persisted {
    fn load() -> Persisted { std::fs::read(data_dir().join("layout")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default() }
    fn panel(&self) -> Panel {
        match self.panel.as_deref() {
            Some("members") => Panel::Members,
            Some(p) if let Some(id) = p.strip_prefix("member:") => Panel::Member(Member { id: id.to_owned(), name: id.to_owned(), avatar: None, resolved: false }),
            _ => Panel::None,
        }
    }
}

#[derive(Clone, PartialEq)]
enum Kind {
    /// A message: plain body, `formatted_body` when it has an HTML one, an image/video, or a
    /// location (static `m.location`, or a live share's latest beacon).
    /// `emote`: an `m.emote`, shown as "* sender body".
    Msg { body: String, html: Option<String>, media: Option<Media>, loc: Option<Loc>, emote: bool },
    /// A state change, as one line ("alice joined the room").
    State(String),
}

/// A point on the map; `live` is None for a static location, else whether the share is still on.
#[derive(Clone, PartialEq)]
struct Loc { lat: f64, lon: f64, live: Option<bool> }

/// "geo:lat,lon;u=35" -> (lat, lon).
fn geo(uri: &str) -> Option<(f64, f64)> {
    let (lat, lon) = uri.strip_prefix("geo:")?.split(';').next()?.split_once(',')?;
    Some((lat.trim().parse().ok()?, lon.trim().parse().ok()?))
}

/// One tile source for every map; tiles are cached on disk per OSM's policy.
fn tiles(ctx: &egui::Context) -> walkers::HttpTiles {
    let opts = walkers::HttpOptions { cache: Some(data_dir().join("tiles")), user_agent: Some(walkers::HeaderValue::from_static("maser/0.1 (https://github.com/element-hq/maser)")), ..Default::default() };
    walkers::HttpTiles::with_options(walkers::sources::OpenStreetMap, opts, ctx.clone())
}

/// A marker at `at`: accent for a static or live point, grey once a share has ended.
/// Decode a local image with its EXIF orientation applied (phone photos are stored rotated).
fn load_image(path: &std::path::Path) -> Option<image::DynamicImage> {
    use image::ImageDecoder;
    let mut dec = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_decoder().ok()?;
    let o = dec.orientation().ok();
    let mut img = image::DynamicImage::from_decoder(dec).ok()?;
    if let Some(o) = o { img.apply_orientation(o); }
    Some(img)
}

/// Where this machine is, via CoreLocation. `get` is the last fix, None until one arrives
/// or when the user denied access.
#[cfg(target_os = "macos")]
mod geo {
    use std::sync::{Arc, Mutex};
    use objc2::{ClassType, DeclaredClass, declare_class, msg_send_id, mutability, rc::Retained, runtime::ProtocolObject};
    use objc2_foundation::{NSArray, NSObject, NSObjectProtocol};
    use objc2_core_location::{CLAuthorizationStatus, CLLocation, CLLocationManager, CLLocationManagerDelegate};

    type Fix = Arc<Mutex<Option<(f64, f64)>>>;
    declare_class!(
        struct Delegate;
        unsafe impl ClassType for Delegate {
            type Super = NSObject;
            type Mutability = mutability::InteriorMutable;
            const NAME: &'static str = "MaserLocationDelegate";
        }
        impl DeclaredClass for Delegate { type Ivars = Fix; }
        unsafe impl Delegate {
            #[method_id(init)]
            fn init(this: objc2::rc::Allocated<Self>) -> Option<Retained<Self>> {
                let this = this.set_ivars(Fix::default());
                unsafe { msg_send_id![super(this), init] }
            }
        }
        unsafe impl NSObjectProtocol for Delegate {}
        unsafe impl CLLocationManagerDelegate for Delegate {
            #[method(locationManagerDidChangeAuthorization:)]
            unsafe fn did_change_authorization(&self, m: &CLLocationManager) {
                let st = unsafe { m.authorizationStatus() };
                if std::env::var_os("MASER_TRACE").is_some() { eprintln!("geo: authorization {}", st.0); }
                if st == CLAuthorizationStatus::kCLAuthorizationStatusNotDetermined { unsafe { m.requestWhenInUseAuthorization() } } else { unsafe { m.startUpdatingLocation() } }
            }
            #[method(locationManager:didUpdateLocations:)]
            unsafe fn did_update(&self, _m: &CLLocationManager, locs: &NSArray<CLLocation>) {
                if let Some(l) = locs.lastObject() {
                    let c = unsafe { l.coordinate() };
                    *self.ivars().lock().unwrap() = Some((c.latitude, c.longitude));
                }
            }
        }
    );

    pub struct Geo { manager: Retained<CLLocationManager>, _delegate: Retained<Delegate>, fix: Fix }
    impl Geo {
        /// Main thread only (callbacks come through the run loop): called from the UI.
        pub fn start() -> Self {
            let delegate: Retained<Delegate> = unsafe { msg_send_id![Delegate::alloc(), init] };
            let fix = delegate.ivars().clone();
            let manager = unsafe { CLLocationManager::new() };
            // The delegate's authorization callback asks for permission and starts updates.
            unsafe { manager.setDelegate(Some(ProtocolObject::from_ref(&*delegate))) };
            Geo { manager, _delegate: delegate, fix }
        }
        pub fn get(&self) -> Option<(f64, f64)> {
            let _ = &self.manager;
            *self.fix.lock().unwrap()
        }
    }
}
#[cfg(not(target_os = "macos"))]
mod geo {
    pub struct Geo;
    impl Geo { pub fn start() -> Self { Geo } pub fn get(&self) -> Option<(f64, f64)> { None } }
}

/// Image info plus a JPEG thumbnail and blurhash for an outgoing image; None if it isn't a decodable image.
fn thumbnail(path: &std::path::Path) -> Option<(matrix_sdk::attachment::BaseImageInfo, matrix_sdk::attachment::Thumbnail)> {
    use matrix_sdk::attachment::{BaseImageInfo, Thumbnail};
    let img = load_image(path)?;
    let size = std::fs::metadata(path).ok().map(|m| m.len());
    let (w, h) = (img.width(), img.height());
    let t = if w > 800 || h > 800 { img.thumbnail(800, 800) } else { img };
    let rgba = t.to_rgba8();
    let blurhash = blurhash::encode(4, 3, rgba.width(), rgba.height(), &rgba).ok();
    let mut data = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(rgba).to_rgb8().write_to(&mut data, image::ImageFormat::Jpeg).ok()?;
    let data = data.into_inner();
    let u = |n: u64| matrix_sdk::ruma::UInt::try_from(n).ok();
    Some((BaseImageInfo { height: u(h.into()), width: u(w.into()), size: size.and_then(u), blurhash, is_animated: None },
        Thumbnail { size: u(data.len() as u64)?, height: u(t.height().into())?, width: u(t.width().into())?, data, content_type: mime::IMAGE_JPEG }))
}

fn pin(p: &egui::Painter, at: egui::Pos2, live: Option<bool>) {
    let fill = if live == Some(false) { c(TEXT_SECONDARY) } else { c(ACCENT) };
    p.circle(at, 9.0, fill, Stroke::new(2.0, Color32::WHITE));
    p.circle_filled(at, 3.0, Color32::WHITE);
}

/// OSM's attribution, bottom-right of a map.
fn credit(p: &egui::Painter, rect: Rect) {
    let galley = p.layout_no_wrap("© OpenStreetMap".to_owned(), FontId::proportional(9.0), Color32::from_gray(60));
    let r = Rect::from_min_max(rect.right_bottom() - galley.size() - Vec2::new(6.0, 2.0), rect.right_bottom());
    p.rect_filled(r, 0.0, Color32::from_white_alpha(200));
    p.galley(r.min + Vec2::new(3.0, 1.0), galley, Color32::PLACEHOLDER);
}

/// An image or video attachment. Thumbnails are cached under `t:<key>`, originals under
/// `f:<key>`, decoded blurhashes under `b:<hash>` in `Maser::images`.
#[derive(Clone)]
struct Media { key: String, source: MediaSource, blurhash: Option<String>, w: u32, h: u32, video: bool, caption: Option<String>, name: String }
impl PartialEq for Media { fn eq(&self, o: &Self) -> bool { self.key == o.key } }

#[derive(Clone, PartialEq)]
struct Item {
    id: String,
    sender_id: String,
    sender: String,
    avatar: Option<OwnedMxcUri>,
    kind: Kind,
    /// (key, count, includes me)
    reactions: Vec<(String, usize, bool)>,
    /// The replied-to event: (sender, body); body "…" while the SDK fetches it.
    reply: Option<(String, String)>,
    ts: u64,
    own: bool,
    local: bool,
}

// Compound dark-theme semantic tokens (compound-design-tokens, cpd-theme-dark).
const TEXT_PRIMARY: u32 = 0xebeef2;   // --cpd-color-text-primary (gray-1400)
const TEXT_SECONDARY: u32 = 0x808994; // --cpd-color-text-secondary (gray-900)
const TEXT_DISABLED: u32 = 0x656c76;  // --cpd-color-text-disabled (gray-800): timestamps
const BG_CANVAS: u32 = 0x101317;      // --cpd-color-bg-canvas-default
const BG_SUBTLE: u32 = 0x1d1f24;      // --cpd-color-bg-subtle-secondary (gray-300): inputs, hover
const BORDER: u32 = 0x3c3f44;         // --cpd-color-border-interactive-secondary (gray-600)
const SELECTED: u32 = 0x26282d;       // --cpd-color-bg-subtle-primary (gray-400)
const ACCENT: u32 = 0x129a78;         // --cpd-color-bg-accent-rest (green-900)
/// `--cpd-color-bg-decorative-N` / `--cpd-color-text-decorative-N`, N = 1..=6.
const DECORATIVE: [(u32, u32); 6] = [
    (0x002600, 0x56c02c), (0x001b4e, 0x21bacd), (0x37004e, 0xd991de),
    (0x22006a, 0xad9cfe), (0x450018, 0xfe84a2), (0x470000, 0xf6913d),
];

/// Compound's `useIdColorHash`: sum of UTF-16 code units mod 6.
/// Timeline items rendered at first / added per scroll-up; member list row height.
const WINDOW: usize = 100;
const MEMBER_ROW: f32 = 44.0;
/// Room header and members-panel header share this height so their hairlines line up.
const HEADER: f32 = 56.0;


fn decorative(id: &str) -> (u32, u32) {
    DECORATIVE[(id.encode_utf16().map(u32::from).sum::<u32>() % 6) as usize]
}

/// Drop the legacy plain-text reply fallback ("> <@u> quoted\n\nbody").
fn strip_reply_fallback(body: &str) -> String {
    if !body.starts_with("> ") { return body.to_owned(); }
    body.split_once("\n\n").map_or_else(String::new, |(_, rest)| rest.to_owned())
}

/// Seconds since launch, for MASER_TRACE lines.
fn t() -> f64 {
    static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    T0.get_or_init(std::time::Instant::now).elapsed().as_secs_f64()
}

fn clock(ts: u64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_millis_opt(ts as i64).single().map(|t| t.format("%H:%M").to_string()).unwrap_or_default()
}

enum Cmd {
    Login { hs: String, user: String, pass: String },
    /// OIDC (MAS): open the browser, wait for the loopback redirect.
    Oidc { hs: String },
    /// Does this homeserver advertise OAuth 2.0 (native OIDC) login? Hides the password form.
    Probe { hs: String },
    Open(OwnedRoomId),
    Send(OwnedRoomId, String),
    /// Upload a file picked from disk as an attachment.
    Attach(OwnedRoomId, std::path::PathBuf, String),
    /// Send an m.location (lat, lon).
    Location(OwnedRoomId, f64, f64),
    Paginate(OwnedRoomId),
    /// Toggle a reaction (key) on a timeline item (event or transaction id).
    React(OwnedRoomId, String, String),
    /// Load the joined member list for the right panel.
    Members(OwnedRoomId),
    /// Fetch one avatar thumbnail (members scrolled into view).
    Avatar(OwnedMxcUri),
    /// Fetch an original (lightbox): cache key, source.
    Fetch(String, MediaSource),
    /// Download to a temp file and hand it to the OS (videos).
    OpenExternal(MediaSource, String),
    /// Resolve a member row's profile (members scrolled into view).
    Profile(OwnedRoomId, OwnedUserId),
    /// Invalidate the session, wipe the local store, back to the login screen.
    Logout,
    /// Recovery key: restores the cross-signing secrets (so this device signs itself) and key backup.
    Recover(String),
    /// Ask the user's other devices to verify this one (emoji SAS).
    Verify,
    /// The emoji matched (true) or not.
    Sas(bool),
    /// Give up on the request or SAS in progress (so it doesn't linger and block the next one).
    VerifyCancel,
    /// Smoke hook: first device of an account sets up cross-signing (UIA password) and recovery,
    /// printing the recovery key on stderr.
    Bootstrap(String),
    /// Join the room's voice call (needs an encrypted room and an SFU, `MASER_SFU`).
    Call(OwnedRoomId),
    Hangup,
    /// The app is exiting: hang up, then acknowledge.
    Quit(std::sync::mpsc::Sender<()>),
    Mute(bool),
    /// Camera off (true) or on.
    Video(bool),
    /// A member's tile size in physical pixels (simulcast layer choice).
    Tile(String, u32, u32),
}

type Flow = Arc<std::sync::Mutex<(Option<VerificationRequest>, Option<SasVerification>)>>;

/// Where the session-verification modal is.
#[derive(Clone, PartialEq)]
enum Verify { Idle, Busy(String), Emoji(Vec<(&'static str, &'static str)>), Done, Failed(String) }

/// What `session.json` holds: homeserver + either auth API's session.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Saved {
    Matrix(MatrixSession),
    OAuth { client_id: String, user: UserSession },
}

// ---------------------------------------------------------------- view

use egui::{Align, Color32, FontId, Label, Layout, Rect, RichText, Sense, Stroke, TextEdit, TextFormat, Vec2, pos2, text::LayoutJob};

type Image = egui::ColorImage;

/// SDK thread → UI: closures applied to the app before the next frame.
#[derive(Clone)]
struct UiSender {
    tx: std::sync::mpsc::Sender<Box<dyn FnOnce(&mut Maser) + Send>>,
    ctx: egui::Context,
}

impl UiSender {
    fn send(&self, f: impl FnOnce(&mut Maser) + Send + 'static) {
        let _ = self.tx.send(Box::new(f));
        self.ctx.request_repaint();
    }
}

fn c(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

struct Maser {
    tx: UnboundedSender<Cmd>,
    rx: std::sync::mpsc::Receiver<Box<dyn FnOnce(&mut Maser) + Send>>,
    logged_in: bool,
    probed: Option<(String, bool)>, // (homeserver, supports OIDC) from the last Cmd::Probe
    /// Is this device cross-signed by its owner (None: not known yet)? Drives the verify modal.
    verified: Option<bool>,
    verify: Verify,
    recovery_key: String,
    verify_later: bool,
    /// y of the room header's hairline; the stuck day pill straddles it.
    hairline: f32,
    /// A saved session is being restored: show nothing rather than flash the login form.
    restoring: bool,
    /// Room to reopen once the room list arrives (`~/.maser/last_room`).
    restore_room: Option<OwnedRoomId>,
    layout: Persisted,
    seen: Persisted, // last layout noticed by `persist` (panel widths are written into `layout` directly)
    /// Layout changed and not yet written (written once it has been still for half a second).
    layout_dirty: Option<std::time::Instant>,
    status: String,
    hs: String,
    user: String,
    pass: String,
    rooms: Vec<RoomSummary>,
    selected: Option<OwnedRoomId>,
    items: Vec<Item>,
    draft: String,
    /// Decoded images (avatars, thumbnails, originals, blurhashes) by cache key; uploaded as textures on first use.
    images: HashMap<String, Arc<Image>>,
    textures: HashMap<String, egui::TextureHandle>,
    /// Top padding that bottom-aligns a timeline shorter than the viewport.
    pad: f32,
    /// Smoke hook: scroll the timeline by this many logical px this frame.
    inject_scroll: Option<f32>,
    /// Full-screen media viewer: cache key of the original (thumbnail shows until it lands).
    lightbox: Option<Lightbox>,
    tiles: Option<walkers::HttpTiles>,
    /// The lightbox map's view; reset to the point when it opens.
    map_mem: walkers::MapMemory,
    icons: HashMap<&'static str, egui::TextureHandle>,
    member_filter: String,
    /// Cmd/Ctrl-K room switcher: (query, highlighted row).
    switcher: Option<(String, usize)>,
    /// The open room's topic: plain text and, when it has one, HTML; expanded or clamped.
    topic: Option<(String, Option<String>)>,
    topic_open: bool,
    panel: Panel,
    /// Joined members of the open room, sorted by id; rows resolve profiles as they show.
    members: Vec<Member>,
    /// How many of the newest timeline items are rendered; grows as the user scrolls up.
    shown: usize,
    /// Scroll the timeline to its newest message on the next frame (room just opened / sent).
    rescroll: u8,
    /// Content grew at the top (window widened / history paginated): `(height, offset)`
    /// before, so the next frame keeps what was on screen in place.
    /// Last frame's (content height, first rendered event id; the day divider above it keeps
    /// its id across prepends): content that grew above the
    /// viewport shifts the offset by the growth so what is on screen stays put.
    last: Option<(f32, Option<String>)>,
    last_off: f32,
    /// Content height when a widen/paginate was requested; gates another until it grows.
    anchor: Option<f32>,
    set_offset: Option<f32>,
    /// Back-pagination in flight / the room's start was reached.
    paginating: bool,
    at_start: bool,
    /// `--screenshot path`: capture after `shot_wait` seconds and exit (smoke test).
    shot: Option<(String, std::time::Instant, f64)>,
    shot_n: u32,
    /// The call we are in (or that just ended, until dismissed).
    call: Option<rtc::CallState>,
    /// Latest video frame per tile ("you" = our preview, else member id) and its texture.
    call_frames: HashMap<String, Arc<egui::ColorImage>>,
    call_tex: HashMap<String, (egui::TextureHandle, usize)>,
    /// The tile height last reported per member, so a layout change reports once.
    call_tile_h: HashMap<String, u32>,
    /// CoreLocation, started when the location picker first opens.
    geo: Option<geo::Geo>,
}

impl Maser {
    fn fresh(tx: UnboundedSender<Cmd>, rx: std::sync::mpsc::Receiver<Box<dyn FnOnce(&mut Maser) + Send>>) -> Maser {
        Maser {
            tx, rx, logged_in: false, restoring: data_dir().join("session.json").exists(),
            restore_room: std::fs::read_to_string(data_dir().join("last_room")).ok().and_then(|s| s.trim().parse().ok()), layout: Persisted::default(), seen: Persisted::default(), layout_dirty: None, probed: None, verified: None, verify: Verify::Idle, recovery_key: String::new(), verify_later: false, hairline: 0.0, hs: std::env::var("MASER_HS").unwrap_or_default(), status: String::new(), user: String::new(), pass: String::new(),
            rooms: vec![], selected: None, items: vec![], draft: String::new(), images: HashMap::new(), textures: HashMap::new(), lightbox: None, tiles: None, map_mem: walkers::MapMemory::default(), inject_scroll: None, pad: 0.0, icons: HashMap::new(), member_filter: String::new(), switcher: None, call: None, call_frames: HashMap::new(), call_tex: HashMap::new(), call_tile_h: HashMap::new(), geo: None,
            topic: None, topic_open: false, panel: Panel::None, members: vec![], shown: WINDOW, rescroll: 0, last: None, anchor: None,
            set_offset: None, last_off: 0.0, paginating: false, at_start: false, shot: None, shot_n: 0,
        }
    }

    fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }

    fn paginate(&mut self) {
        if let (Some(id), false, false) = (&self.selected, self.paginating, self.at_start) {
            self.paginating = true;
            self.send(Cmd::Paginate(id.clone()));
        }
    }

    /// New timeline snapshot. Busy rooms' recent events are mostly joins/leaves we don't
    /// show, so keep paginating until there is a screenful of messages.
    fn set_items(&mut self, items: Vec<Item>) {
        self.shown += items.len().saturating_sub(self.items.len());
        self.items = items;
        if self.items.iter().filter(|i| matches!(i.kind, Kind::Msg { .. })).count() < 15 {
            self.paginate();
        }
    }

    /// Write `~/.maser/layout` when the window or panels change (after they have been still for 0.5 s).
    fn persist(&mut self, ctx: &egui::Context) {
        // Outer position (what `with_position` takes) and inner size (what `with_inner_size` takes).
        self.layout.win = ctx.input(|i| i.viewport().outer_rect.zip(i.viewport().inner_rect)).map(|(o, r)| [o.min.x, o.min.y, r.width(), r.height()]).or(self.layout.win);
        self.layout.panel = match &self.panel { Panel::None => None, Panel::Members => Some("members".into()), Panel::Member(m) => Some(format!("member:{}", m.id)) };
        if self.layout != self.seen {
            if std::env::var_os("MASER_TRACE").is_some() { eprintln!("layout: {:?} {:?} -> {:?}", ctx.input(|i| i.viewport().outer_rect), ctx.input(|i| i.viewport().inner_rect), self.layout); }
            self.seen = self.layout.clone(); self.layout_dirty = Some(std::time::Instant::now());
        }
        if let Some(t) = self.layout_dirty {
            if t.elapsed().as_millis() > 500 {
                self.layout_dirty = None;
                if let Ok(json) = serde_json::to_vec(&self.layout) { let _ = std::fs::write(data_dir().join("layout"), json); }
            } else {
                ctx.request_repaint_after(Duration::from_millis(550));
            }
        }
    }

    fn open(&mut self, id: OwnedRoomId) {
        if self.selected.as_ref() == Some(&id) { return; } // re-opening would blank the room for a frame
        let _ = std::fs::write(data_dir().join("last_room"), id.as_str());
        self.selected = Some(id.clone());
        self.items.clear();
        self.topic = None;
        self.topic_open = false;
        self.members.clear();
        self.member_filter.clear();
        self.shown = WINDOW;
        if self.panel != Panel::None { self.panel = Panel::Members; self.send(Cmd::Members(id.clone())); }
        self.rescroll = 3;
        self.pad = 0.0;
        self.at_start = false;
        self.paginating = false;
        self.send(Cmd::Open(id));
    }

    fn send_draft(&mut self) {
        if let (Some(id), false) = (&self.selected, self.draft.trim().is_empty()) {
            let body = std::mem::take(&mut self.draft);
            self.rescroll = 3;
            self.send(Cmd::Send(id.clone(), body));
        }
    }

    /// Preview a file before sending: decodes images for the thumbnail (synchronously; local files).
    fn upload(&mut self, _id: OwnedRoomId, path: std::path::PathBuf) {
        // ponytail: decodes on the UI thread; move to a task if huge files stall a frame.
        if let Some(img) = load_image(&path) {
            let rgba = img.thumbnail(512, 512).to_rgba8();
            self.images.insert(format!("u:{}", path.display()), Arc::new(Image::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], &rgba)));
        }
        self.lightbox = Some(Lightbox::Upload(path, String::new()));
    }

    /// Open the location picker at a fallback point; it jumps to the device's fix when one arrives.
    fn pick(&mut self, lat: f64, lon: f64) {
        let geo = self.geo.get_or_insert_with(geo::Geo::start);
        let (lat, lon) = geo.get().unwrap_or((lat, lon));
        self.map_mem = walkers::MapMemory::default();
        let _ = self.map_mem.set_zoom(15.0);
        self.lightbox = Some(Lightbox::Pick(lat, lon));
    }

    fn send_upload(&mut self) {
        if let (Some(id), Some(Lightbox::Upload(path, caption))) = (self.selected.clone(), self.lightbox.take()) {
            self.rescroll = 3;
            self.send(Cmd::Attach(id, path, caption));
        }
    }

    fn hs(&self) -> String {
        if self.hs.is_empty() { "matrix.org".into() } else { self.hs.clone() }
    }

    fn password_login(&mut self) {
        self.status = "Logging in…".into();
        self.send(Cmd::Login { hs: self.hs(), user: self.user.clone(), pass: self.pass.clone() });
    }

    fn login(&mut self, ui: &mut egui::Ui) {
        // A 320 px column centred in the panel (vertical_centered alone centres each widget, not the block).
        let w = 320.0_f32.min(ui.available_width());
        let rect = Rect::from_min_max(pos2(ui.max_rect().center().x - w / 2.0, ui.max_rect().top()), pos2(ui.max_rect().center().x + w / 2.0, ui.max_rect().bottom()));
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(Layout::top_down(Align::Center)), |ui| {
            ui.add_space(40.0);
            if let Some((tex, _)) = self.icon_tex(ui.ctx()) { ui.image((tex, Vec2::splat(96.0))); }
            ui.add_space(8.0);
            ui.heading("maser");
            ui.add_space(16.0);
            let hs = ui.add(TextEdit::singleline(&mut self.hs).margin(egui::Margin::symmetric(8, 6)).hint_text("Homeserver (matrix.org)").desired_width(f32::INFINITY));
            // Ask the server about OIDC once the homeserver has been typed (or at first paint for the default).
            if !hs.has_focus() && self.probed.as_ref().is_none_or(|(h, _)| *h != self.hs()) {
                self.probed = Some((self.hs(), false));
                self.send(Cmd::Probe { hs: self.hs() });
            }
            let oidc = self.probed.as_ref().is_some_and(|(_, o)| *o);
            if !oidc {
                ui.add(TextEdit::singleline(&mut self.user).margin(egui::Margin::symmetric(8, 6)).hint_text("Username").desired_width(f32::INFINITY));
                let pw = ui.add(TextEdit::singleline(&mut self.pass).margin(egui::Margin::symmetric(8, 6)).hint_text("Password").password(true).desired_width(f32::INFINITY));
                if (pw.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) || ui.button("Log in").clicked() { self.password_login(); }
            }
            // Browser (OAuth) login only where the server reported it: elsewhere it can only fail.
            if oidc && ui.button("Log in").clicked() {
                self.status = "Continue in your browser…".into();
                self.send(Cmd::Oidc { hs: self.hs() });
            }
            ui.add_space(8.0);
            ui.small(&self.status);
        });
    }

    /// The app icon (assets/icon.png) as a texture, for the login page.
    fn icon_tex(&mut self, ctx: &egui::Context) -> Option<(egui::TextureId, Vec2)> {
        if !self.images.contains_key("icon") {
            let mut img = image::load_from_memory(include_bytes!("../assets/icon.png")).ok()?.to_rgba8();
            for p in img.pixels_mut() { if p.0[0] < 24 && p.0[1] < 24 && p.0[2] < 24 { p.0[3] = 0; } } // black corners -> transparent
            let img = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], &img);
            self.images.insert("icon".into(), Arc::new(img));
        }
        self.tex(ctx, "icon")
    }

    /// Texture for an avatar we have decoded, uploaded on first use.
    /// A Compound icon (assets/icons, white 48 px rasters of the SVGs) in a 32 px round button.
    fn icon_button(&mut self, ui: &mut egui::Ui, name: &'static str) -> egui::Response {
        let tex = self.icons.entry(name).or_insert_with(|| {
            let png: &[u8] = match name {
                "close" => include_bytes!("../assets/icons/close.png"),
                "back" => include_bytes!("../assets/icons/chevron-left.png"),
                "members" => include_bytes!("../assets/icons/user-profile.png"),
                "video-call" => include_bytes!("../assets/icons/video-call.png"),
                "plus" => include_bytes!("../assets/icons/plus.png"),
                _ => include_bytes!("../assets/icons/send-solid.png"),
            };
            let img = image::load_from_memory(png).expect("icon").to_rgba8();
            let img = egui::ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], &img);
            ui.ctx().load_texture(name, img, egui::TextureOptions::LINEAR)
        }).id();
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
        let v = ui.style().interact(&resp);
        ui.painter().circle_filled(rect.center(), 16.0, if resp.hovered() { v.bg_fill } else { ui.visuals().faint_bg_color });
        egui::Image::from_texture((tex, Vec2::splat(48.0))).tint(v.text_color()).paint_at(ui, egui::Rect::from_center_size(rect.center(), Vec2::splat(20.0)));
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    /// A header row of at least HEADER height from the panel's top, with a full-width hairline
    /// under it. Both the room header and the members header use it, so the lines coincide.
    fn header(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) -> f32 {
        let top = ui.clip_rect().top();
        let h = HEADER - (ui.cursor().top() - top) - 8.0;
        let inner = ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), h), Layout::left_to_right(Align::Center), add).response.rect;
        let y = inner.bottom().max(top + HEADER - 1.0);
        ui.painter().hline(ui.clip_rect().x_range(), y, ui.visuals().widgets.noninteractive.bg_stroke);
        ui.add_space(y - inner.bottom());
        y
    }

    fn call(&mut self, id: OwnedRoomId) {
        self.call = Some(rtc::CallState { status: "Joining…".into(), ..Default::default() });
        self.send(Cmd::Call(id));
    }

    /// The call strip under the room header: status, who is in, video tiles, mute and hang up.
    fn call_bar(&mut self, ui: &mut egui::Ui) {
        let Some(call) = self.call.clone() else { self.call_frames.clear(); self.call_tex.clear(); self.call_tile_h.clear(); return };
        // Resizable at its bottom edge; the tiles fill whatever height it has.
        let panel = egui::Panel::top("call").resizable(true).default_size(320.0).min_size(60.0).frame(egui::Frame::NONE.inner_margin(8).fill(c(0x26282d))).show_separator_line(false).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(bold(&call.status));
                if !call.participants.is_empty() { ui.label(RichText::new(call.participants.join(", ")).color(c(TEXT_SECONDARY))); }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if call.ended {
                        if self.icon_button(ui, "close").clicked() { self.call = None; }
                    } else {
                        if ui.button("Hang up").clicked() { self.send(Cmd::Hangup); self.call = None; }
                        if ui.button(if call.muted { "Unmute" } else { "Mute" }).clicked() { self.send(Cmd::Mute(!call.muted)); if let Some(c) = &mut self.call { c.muted = !call.muted; } }
                        if ui.button(if call.video_muted { "Video on" } else { "Video off" }).clicked() { self.send(Cmd::Video(!call.video_muted)); if let Some(c) = &mut self.call { c.video_muted = !call.video_muted; } }
                    }
                });
            });
            // The panel is as tall as its content, so claim the height it was given (its default,
            // or where the handle was dragged to) whether or not tiles fill it yet.
            let fill = |ui: &mut egui::Ui| { ui.allocate_space(ui.available_size()); };
            if call.ended || self.call_frames.is_empty() { return fill(ui) }
            // Tiles: our preview first, then peers, in the grid whose tiles come out widest for the
            // space (every column count tried, aspect kept); textures re-upload when a frame landed.
            let mut ids: Vec<String> = self.call_frames.keys().cloned().collect();
            ids.sort_by_key(|id| (id != "you", id.clone()));
            let (n, gap, label_h) = (ids.len(), 8.0, 16.0);
            let aspect = { let s = self.call_frames[&ids[0]].size; s[0] as f32 / s[1].max(1) as f32 };
            let avail = ui.available_size();
            let (mut cols, mut tw) = (1, 0.0f32);
            for cands in 1..=n {
                let rows = n.div_ceil(cands) as f32;
                let w = ((avail.x - gap * (cands - 1) as f32) / cands as f32).min((avail.y - (label_h + gap) * rows) / rows * aspect);
                if w > tw { (cols, tw) = (cands, w); }
            }
            let th = tw / aspect;
            let grid_w = cols as f32 * tw + gap * (cols - 1) as f32;
            // Tell the call how big each peer is drawn, so it subscribes a fitting layer.
            let ppp = ui.ctx().pixels_per_point();
            for id in ids.iter().filter(|id| *id != "you") {
                let h = (th * ppp) as u32;
                if self.call_tile_h.get(id) != Some(&h) { self.call_tile_h.insert(id.clone(), h); self.send(Cmd::Tile(id.clone(), (tw * ppp) as u32, h)); }
            }
            for row in ids.chunks(cols) {
                ui.horizontal(|ui| {
                    ui.add_space(((avail.x - grid_w) / 2.0).max(0.0));
                    for id in row {
                        let img = self.call_frames[id].clone();
                        let stamp = Arc::as_ptr(&img) as usize;
                        let tex = self.call_tex.entry(id.clone()).or_insert_with(|| (ui.ctx().load_texture(format!("call:{id}"), (*img).clone(), egui::TextureOptions::LINEAR), stamp));
                        if tex.1 != stamp { tex.0.set((*img).clone(), egui::TextureOptions::LINEAR); tex.1 = stamp; }
                        ui.vertical(|ui| {
                            ui.set_width(tw);
                            ui.add(egui::Image::from_texture((tex.0.id(), Vec2::new(tw, th))).corner_radius(6.0));
                            ui.add(Label::new(RichText::new(if id == "you" { "you" } else { id.rsplit_once(':').map_or(id.as_str(), |(u, _)| u) }).size(11.0).color(c(TEXT_SECONDARY))).truncate());
                        });
                    }
                });
            }
            ui.ctx().request_repaint_after(Duration::from_millis(66)); // frames arrive off the UI thread
            fill(ui);
        });
        // The timeline now starts under the call panel: the stuck day pill straddles that edge.
        self.hairline = panel.response.rect.bottom();
    }

    fn tex(&mut self, ctx: &egui::Context, key: &str) -> Option<(egui::TextureId, Vec2)> {
        if let Some(t) = self.textures.get(key) { return Some((t.id(), t.size_vec2())); }
        let img = self.images.get(key)?.clone();
        let t = ctx.load_texture(key, (*img).clone(), egui::TextureOptions::LINEAR);
        let out = (t.id(), t.size_vec2());
        self.textures.insert(key.to_owned(), t);
        Some(out)
    }

    /// Open the viewer on an original, fetching it if needed.
    fn open_lightbox(&mut self, key: &str, source: MediaSource) {
        self.lightbox = Some(Lightbox::Image(key.to_owned()));
        if !self.images.contains_key(&format!("f:{key}")) { self.send(Cmd::Fetch(key.to_owned(), source)); }
    }

    /// Thumbnail (or blurhash, or grey) fitted into 800x600 and the column; click opens the viewer.
    fn media(&mut self, ui: &mut egui::Ui, m: &Media) {
        let (w, h) = if m.w > 0 && m.h > 0 { (m.w as f32, m.h as f32) } else { (800.0, 600.0) };
        let s = (800.0 / w).min(600.0 / h).min(ui.available_width() / w).min(1.0);
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w * s, h * s), Sense::click());
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        let thumb = self.tex(ui.ctx(), &format!("t:{}", m.key));
        let tex = thumb.or_else(|| {
            let hash = m.blurhash.as_ref()?;
            let key = format!("b:{hash}");
            if !self.images.contains_key(&key) {
                let px = blurhash::decode(hash, 32, 32, 1.0).ok()?;
                self.images.insert(key.clone(), Arc::new(Image::from_rgba_unmultiplied([32, 32], &px)));
            }
            self.tex(ui.ctx(), &key)
        });
        match tex {
            // The thumbnail keeps its own aspect inside the box (info can be wrong or missing).
            Some((t, size)) if thumb.is_some() => { let k = (rect.width() / size.x).min(rect.height() / size.y); ui.painter().image(t, Rect::from_center_size(rect.center(), size * k), uv, Color32::WHITE); }
            Some((t, _)) => { ui.painter().image(t, rect, uv, Color32::WHITE); }
            None => { ui.painter().rect_filled(rect, 4.0, Color32::from_white_alpha(16)); }
        }
        if m.video {
            ui.painter().circle_filled(rect.center(), 24.0, Color32::from_black_alpha(160));
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "▶", FontId::proportional(22.0), Color32::WHITE);
        }
        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            if m.video { self.send(Cmd::OpenExternal(m.source.clone(), m.name.clone())); } else { self.open_lightbox(&m.key, m.source.clone()); }
        }
    }

    /// A fixed, non-interactive map around the point with a marker and a live/ended badge; click
    /// opens the map lightbox on this item (which re-reads the item, so live updates show).
    fn map_thumb(&mut self, ui: &mut egui::Ui, l: &Loc, id: &str) {
        let size = Vec2::new(ui.available_width().min(320.0), 180.0);
        let pos = walkers::lat_lon(l.lat, l.lon);
        let tiles = self.tiles.get_or_insert_with(|| tiles(ui.ctx()));
        let mut mem = walkers::MapMemory::default();
        let _ = mem.set_zoom(15.0);
        let clicked = ui.allocate_ui(size, |ui| {
            walkers::Map::new(Some(tiles), &mut mem, pos).zoom_gesture(false).panning(false).double_click_to_zoom(false).double_click_to_zoom_out(false).show(ui, |ui, r, proj, _| {
                let p = ui.painter();
                pin(p, proj.project(pos).to_pos2(), l.live);
                credit(p, r.rect);
                if let Some(live) = l.live {
                    let (text, fill) = if live { ("LIVE", c(ACCENT)) } else { ("ENDED", c(TEXT_SECONDARY)) };
                    let galley = p.layout_no_wrap(text.to_owned(), FontId::new(10.0, bold_family()), Color32::WHITE);
                    let b = Rect::from_min_size(r.rect.min + Vec2::splat(8.0), galley.size() + Vec2::new(10.0, 4.0));
                    p.rect_filled(b, 4.0, fill);
                    p.galley(b.min + Vec2::new(5.0, 2.0), galley, Color32::PLACEHOLDER);
                }
                if r.hovered() { ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand); }
                r.clicked()
            }).inner
        }).inner;
        if clicked {
            self.map_mem = walkers::MapMemory::default();
            let _ = self.map_mem.set_zoom(15.0);
            self.lightbox = Some(Lightbox::Map(id.to_owned()));
        }
    }

    /// Full-window viewer: the original if loaded, else the thumbnail plus a spinner. Esc or click closes.
    fn lightbox(&mut self, ctx: &egui::Context) {
        // Picker: follow the device fix until the user drags the map (then it is detached).
        if let Some(Lightbox::Pick(lat, lon)) = &mut self.lightbox && self.map_mem.detached().is_none() {
            if let Some((a, o)) = self.geo.as_ref().and_then(|g| g.get()) { (*lat, *lon) = (a, o); } else { ctx.request_repaint_after(Duration::from_millis(500)); }
        }
        let Some(lb) = self.lightbox.clone() else { return };
        // Image: the original if loaded, else the thumbnail plus a spinner. Map: a pannable map
        // that follows the point, so a live share keeps moving while it is open.
        let (full, tex, loc) = match &lb {
            Lightbox::Image(key) => { let full = self.tex(ctx, &format!("f:{key}")); (full, full.or_else(|| self.tex(ctx, &format!("t:{key}"))), None) }
            Lightbox::Map(id) => (None, None, self.items.iter().find(|i| i.id == *id).and_then(|i| if let Kind::Msg { loc, .. } = &i.kind { loc.clone() } else { None })),
            Lightbox::Pick(lat, lon) => (None, None, Some(Loc { lat: *lat, lon: *lon, live: None })),
            Lightbox::Upload(path, _) => (None, self.tex(ctx, &format!("u:{}", path.display())), None),
        };
        let pick = matches!(lb, Lightbox::Pick(..));
        let screen = ctx.content_rect();
        let clicked = egui::Area::new(egui::Id::new("lightbox")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(rect, 0.0, Color32::from_black_alpha(235));
            let inner = rect.shrink(24.0);
            // Upload: the preview sits above a caption row with Cancel / Send.
            let upload = matches!(lb, Lightbox::Upload(..));
            let inner = if upload || pick { Rect::from_min_max(inner.min, pos2(inner.max.x, inner.max.y - 56.0)) } else { inner };
            if let Some((t, size)) = tex {
                let s = (inner.width() / size.x).min(inner.height() / size.y).min(if full.is_some() || upload { f32::INFINITY } else { 1.0 });
                let r = egui::Rect::from_center_size(inner.center(), size * s);
                ui.painter().image(t, r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
            }
            if let Some(l) = &loc {
                let pos = walkers::lat_lon(l.lat, l.lon);
                let tiles = self.tiles.get_or_insert_with(|| tiles(ui.ctx()));
                ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                    walkers::Map::new(Some(tiles), &mut self.map_mem, pos).show(ui, |ui, r, proj, _| {
                        // Picking: the pin sits at the centre and the map moves under it.
                        pin(ui.painter(), if pick { r.rect.center() } else { proj.project(pos).to_pos2() }, l.live);
                        credit(ui.painter(), r.rect);
                    });
                });
                if pick {
                    let b = ui.put(Rect::from_center_size(pos2(inner.center().x, inner.max.y + 28.0), Vec2::new(180.0, 32.0)), egui::Button::new(RichText::new("Share this location").color(Color32::WHITE)).fill(c(ACCENT)));
                    if b.clicked() && let Some(id) = self.selected.clone() {
                        let at = self.map_mem.detached().unwrap_or(pos);
                        self.send(Cmd::Location(id, at.y(), at.x()));
                        self.lightbox = None;
                    }
                }
            } else if matches!(lb, Lightbox::Image(_)) && full.is_none() { ui.put(egui::Rect::from_center_size(inner.center(), Vec2::splat(32.0)), egui::Spinner::new()); }
            if let Lightbox::Upload(path, _) = &lb {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if tex.is_none() { ui.put(Rect::from_center_size(inner.center(), Vec2::new(inner.width(), 24.0)), Label::new(RichText::new(&name).color(Color32::WHITE).size(16.0))); }
                let row = Rect::from_min_max(pos2(inner.min.x, inner.max.y + 12.0), pos2(inner.max.x, inner.max.y + 44.0));
                let mut send = false;
                let mut caption = if let Some(Lightbox::Upload(_, c)) = &self.lightbox { c.clone() } else { String::new() };
                ui.scope_builder(egui::UiBuilder::new().max_rect(row), |ui| ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    send |= ui.add(egui::Button::new(RichText::new("Send").color(Color32::WHITE)).fill(c(ACCENT))).clicked();
                    if ui.button("Cancel").clicked() { self.lightbox = None; }
                    let edit = ui.add(TextEdit::singleline(&mut caption).margin(egui::Margin::symmetric(8, 6)).hint_text(format!("Caption for {name}…")).desired_width(ui.available_width()));
                    if !edit.has_focus() && !send && ui.ctx().memory(|m| m.focused().is_none()) { edit.request_focus(); }
                    send |= edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                }));
                if let Some(Lightbox::Upload(_, c)) = &mut self.lightbox { *c = caption; }
                if send { self.send_upload(); }
            }
            resp.clicked()
        }).inner;
        if clicked || ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) { self.lightbox = None; }
    }

    /// A Compound avatar: the thumbnail if we have it, else the initial on a decorative colour.
    fn avatar(&mut self, ui: &mut egui::Ui, uri: Option<&OwnedMxcUri>, id: &str, name: &str, size: f32) -> egui::Response {
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
        if let Some((tex, _)) = uri.and_then(|u| self.tex(ui.ctx(), u.as_str())) {
            ui.painter().image(tex, rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
        } else {
            let (bg, fg) = decorative(id);
            ui.painter().circle_filled(rect.center(), size / 2.0, c(bg));
            let initial = name.trim_start_matches(['@', '#', '!']).chars().next().map(|ch| ch.to_uppercase().to_string()).unwrap_or_default();
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, initial, FontId::proportional(size * 0.4), c(fg));
        }
        resp
    }

    fn member_avatar(&mut self, ui: &mut egui::Ui, m: &Member, size: f32) {
        if self.avatar(ui, m.avatar.as_ref(), &m.id, &m.name, size).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            self.panel = Panel::Member(m.clone());
        }
    }

    fn reactions(&mut self, ui: &mut egui::Ui, i: &Item) {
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

    fn right_panel(&mut self, ui: &mut egui::Ui) {
        if self.panel == Panel::None { return; }
        let right_max = (ui.available_width() - Self::CENTRE_MIN).max(160.0);
        let right = egui::Panel::right("right").default_size(self.layout.right.unwrap_or(260.0)).min_size(160.0).max_size(right_max).show(ui, |ui| {
            match self.panel.clone() {
                Panel::None => {}
                Panel::Member(m) => {
                    Self::header(ui, |ui| {
                        if self.icon_button(ui, "back").clicked() { self.panel = Panel::Members; }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| if self.icon_button(ui, "close").clicked() { self.panel = Panel::None; });
                    });
                    ui.vertical_centered(|ui| {
                        ui.add_space(24.0);
                        if self.avatar(ui, m.avatar.as_ref(), &m.id, &m.name, 96.0).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && let Some(u) = &m.avatar {
                            self.open_lightbox(u.as_str(), MediaSource::Plain(u.clone()));
                        }
                        ui.add_space(8.0);
                        ui.label(bold(&m.name).size(16.0));
                        ui.label(RichText::new(&m.id).size(12.0).color(c(TEXT_SECONDARY)));
                    });
                }
                Panel::Members => {
                    Self::header(ui, |ui| {
                        ui.label(bold(format!("Members ({})", self.members.len())));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| if self.icon_button(ui, "close").clicked() { self.panel = Panel::None; });
                    });
                    let room = self.selected.clone();
                    ui.add_space(8.0);
                    ui.add(TextEdit::singleline(&mut self.member_filter).margin(egui::Margin::symmetric(8, 6)).hint_text("Filter members").desired_width(f32::INFINITY));
                    ui.add_space(4.0);
                    // ponytail: linear scan of ids + names per frame; index it if 7k members ever show up slow.
                    let q = self.member_filter.to_lowercase();
                    let shown: Vec<usize> = (0..self.members.len()).filter(|&i| q.is_empty() || { let m = &self.members[i]; m.name.to_lowercase().contains(&q) || m.id.to_lowercase().contains(&q) }).collect();
                    // Virtual list: only the visible rows are laid out; they resolve their profile as they appear.
                    egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, MEMBER_ROW, shown.len(), |ui, range| {
                        for idx in range {
                            let m = self.members[shown[idx]].clone();
                            if let Some(u) = &m.avatar && !self.images.contains_key(u.as_str()) { self.send(Cmd::Avatar(u.clone())); }
                            if !m.resolved && let (Some(room), Ok(uid)) = (&room, <&UserId>::try_from(m.id.as_str())) {
                                self.send(Cmd::Profile(room.clone(), uid.to_owned()));
                            }
                            ui.horizontal(|ui| {
                                ui.set_height(MEMBER_ROW);
                                self.member_avatar(ui, &m, 32.0);
                                ui.vertical(|ui| {
                                    ui.add(Label::new(RichText::new(&m.name).size(14.0)).truncate());
                                    ui.add(Label::new(RichText::new(&m.id).size(11.0).color(c(TEXT_SECONDARY))).truncate());
                                });
                            });
                        }
                    });
                }
            }
        }).response.rect.width();
        self.layout.right = Some(right);
    }

    const CENTRE_MIN: f32 = 200.0; // the room header and timeline never get narrower than this

    fn main(&mut self, ui: &mut egui::Ui) {
        let right = if self.panel == Panel::None { 0.0 } else { self.layout.right.unwrap_or(260.0) };
        let left_max = (ui.available_width() - right - Self::CENTRE_MIN).max(200.0);
        let left = egui::Panel::left("rooms").default_size(self.layout.left.unwrap_or(300.0)).min_size(200.0).max_size(left_max).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.add_space(8.0);
                let rooms = self.rooms.clone();
                for r in &rooms {
                    let sel = self.selected.as_ref() == Some(&r.id);
                    // Background goes in a placeholder shape and is sized from the row's final rect:
                    // `max_rect` inside a scroll area is everything below, not the row.
                    let bg = ui.painter().add(egui::Shape::Noop);
                    let resp = ui.scope_builder(egui::UiBuilder::new().sense(Sense::click()), |ui| {
                        // Fixed-height row (a nested layout would otherwise take the whole scroll area);
                        // badge first (right to left) so the text column truncates to what is left.
                        ui.allocate_ui_with_layout(Vec2::new(ui.available_width() - 8.0, 40.0), Layout::right_to_left(Align::Center), |ui| {
                            if r.unread > 0 {
                                ui.add(egui::Button::new(RichText::new(r.unread.to_string()).size(11.0).color(Color32::WHITE)).fill(c(ACCENT)).corner_radius(10.0));
                            }
                            ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 40.0), Layout::left_to_right(Align::Center), |ui| {
                                self.avatar(ui, r.avatar.as_ref(), r.id.as_str(), &r.name, 40.0);
                                ui.vertical(|ui| {
                                    ui.set_max_width(ui.available_width());
                                    ui.add(Label::new(bold(&r.name)).truncate().selectable(false));
                                    ui.add(Label::new(Text::plain(r.preview.as_deref().unwrap_or(""), 12.0, c(TEXT_SECONDARY)).job).truncate().selectable(false));
                                });
                            });
                        });
                    }).response;
                    if sel || resp.hovered() {
                        let colour = if sel { c(SELECTED) } else { Color32::from_white_alpha(8) };
                        ui.painter().set(bg, egui::Shape::rect_filled(resp.rect.expand2(Vec2::new(4.0, 4.0)), 8.0, colour));
                    }
                    if resp.clicked() { self.open(r.id.clone()); }
                    ui.add_space(8.0);
                }
            });
        }).response.rect.width();
        self.layout.left = Some(left);
        self.right_panel(ui);
        egui::Panel::bottom("composer").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let enabled = self.selected.is_some();
                ui.add_enabled_ui(enabled, |ui| if !self.draft.trim().is_empty() {
                    if self.icon_button(ui, "send").clicked() { self.send_draft(); }
                } else {
                    let plus = self.icon_button(ui, "plus");
                    egui::Popup::menu(&plus).show(|ui| {
                        if ui.button("Send attachment").clicked() && let Some(id) = self.selected.clone()
                            && let Some(path) = rfd::FileDialog::new().pick_file() { self.upload(id, path); }
                        if ui.button("Share location").clicked() {
                            // Start from the newest location in the room, else a default.
                            let (lat, lon) = self.items.iter().rev().find_map(|i| if let Kind::Msg { loc: Some(l), .. } = &i.kind { Some((l.lat, l.lon)) } else { None }).unwrap_or((51.5074, -0.1278));
                            self.pick(lat, lon);
                        }
                    });
                });
                let edit = ui.add_enabled(enabled, TextEdit::singleline(&mut self.draft).margin(egui::Margin::symmetric(8, 6)).hint_text("Message…").desired_width(ui.available_width()));
                if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    self.send_draft();
                    edit.request_focus();
                }
            }));
            ui.add_space(6.0);
        });
        let room = self.selected.as_ref().and_then(|id| self.rooms.iter().find(|r| &r.id == id)).cloned();
        egui::Panel::top("header").frame(egui::Frame::NONE.inner_margin(8).fill(ui.visuals().panel_fill)).show_separator_line(false).show(ui, |ui| self.hairline = Self::header(ui, |ui| {
                match &room {
                    Some(r) => {
                        self.avatar(ui, r.avatar.as_ref(), r.id.as_str(), &r.name, 32.0);
                        let topic = self.topic.clone().filter(|(t, _)| !t.trim().is_empty());
                        ui.vertical(|ui| {
                            ui.set_max_width(ui.available_width() - 48.0); // room for the members button
                            // The column fills the row's height, so without a topic centre the name by hand.
                            if topic.is_none() { ui.add_space((ui.available_height() - ui.fonts_mut(|f| f.row_height(&FontId::proportional(16.0)))).max(0.0) / 2.0); }
                            ui.label(bold(&r.name).size(16.0));
                            if let Some((plain, html)) = topic {
                                let text = match html { Some(h) => rich(&h, "", 12.0, c(TEXT_SECONDARY)), None => Text::plain(&plain, 12.0, c(TEXT_SECONDARY)) };
                                // ponytail: collapsed = one truncated line; click (not on a link) toggles the full topic
                                let (resp, opened) = text.show(ui, !self.topic_open, Sense::click());
                                if resp.clicked() && !opened { self.topic_open = !self.topic_open; }
                            }
                        });
                    }
                    None if self.restoring || self.restore_room.is_some() => {}
                    None => { ui.label(RichText::new("Pick a room").color(c(TEXT_SECONDARY))); }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.icon_button(ui, "members").clicked() && let Some(id) = self.selected.clone() {
                        self.panel = if self.panel == Panel::None { self.send(Cmd::Members(id)); Panel::Members } else { Panel::None };
                    }
                    if room.is_some() && self.call.as_ref().is_none_or(|c| c.ended) && self.icon_button(ui, "video-call").clicked() && let Some(id) = self.selected.clone() { self.call(id); }
                });
        }));
        self.call_bar(ui);
        egui::CentralPanel::default().show(ui, |ui| self.timeline(ui));
    }

    fn timeline(&mut self, ui: &mut egui::Ui) {
        // A freshly opened room paints at the top until scroll_to_cursor lands next frame: hide it until then.
        if self.rescroll > 0 { ui.set_invisible(); }
        let mut sa = egui::ScrollArea::vertical().auto_shrink(false).stick_to_bottom(true).id_salt("timeline");
        if let Some(off) = self.set_offset.take() { sa = sa.vertical_scroll_offset(off); }
        let mut first = None;
        let mut pills: Vec<(Rect, String)> = Vec::new();
        let out = sa.show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if let Some(d) = self.inject_scroll.take() { ui.scroll_with_delta(Vec2::new(0.0, d)); }
            if self.pad > 0.0 { ui.add_space(self.pad); }
            let items = self.items[self.items.len().saturating_sub(self.shown)..].to_vec();
            first = items.first().map(|i| i.id.clone());
            let mut prev: Option<(String, u64)> = None;
            let mut run: Vec<(String, u64, bool)> = Vec::new();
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
            // Day pills (laser's rule): above the first item of each day, and above the very first
            // only once the room start is loaded, so a partial load doesn't begin with one.
            let mut last_day: Option<i32> = None;
            for i in &items {
                let (d, label) = day_of(i.ts);
                if last_day.is_some_and(|l| l != d) || (last_day.is_none() && self.at_start) {
                    flush(ui, &mut run);
                    pills.push((day_pill(ui, &label), label));
                    prev = None;
                }
                last_day = Some(d);
                let last = last_id.as_ref() == Some(&i.id);
                if let Kind::State(t) = &i.kind { run.push((t.clone(), i.ts, last)); prev = None; continue; }
                flush(ui, &mut run);
                let Kind::Msg { body, html, media, loc, emote } = &i.kind else { continue };
                let grouped = prev.as_ref().is_some_and(|(s, t)| *s == i.sender_id && i.ts.saturating_sub(*t) < 5 * 60_000);
                prev = Some((i.sender_id.clone(), i.ts));
                let colour = if i.local { c(TEXT_SECONDARY) } else { ui.visuals().text_color() };
                let lead = if *emote { format!("* {} ", i.sender) } else { String::new() };
                let text = if !*emote && media.is_none() && loc.is_none() && emoji_only(body) { Text::plain(body, 2.0 * BODY, colour) }
                    else { match html { Some(h) => rich(h, &lead, BODY, colour), None => Text::plain(&format!("{lead}{body}"), BODY, colour) }.leading(LINE) };
                // Element Web's group layout: 18 px above a new sender's name, the avatar 4 px higher.
                if !grouped { ui.add_space(14.0); }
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
                            ui.add(Label::new(Text::plain(&quote, 12.0, c(TEXT_SECONDARY)).job).truncate());
                            ui.add_space(8.0);
                        }
                        match (media, loc) {
                            (Some(m), _) => {
                                self.media(ui, m);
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
                    });
                }).response.rect;
                // Level with the first line: the name (4 + 20/2) or, grouped, the body (1 + 22/2).
                stamp(ui, row, row.top() + if grouped { LINE_PAD.0 + LINE / 2.0 } else { 14.0 }, i.ts, last);
            }
            flush(ui, &mut run);
            // Room just opened: jump to the newest message once there is content.
            if self.rescroll > 0 && !items.is_empty() { self.rescroll -= 1; ui.scroll_to_cursor(Some(Align::BOTTOM)); ui.ctx().request_repaint(); }
            ui.min_rect().min.y
        });
        let (off, h) = (out.state.clamped_offset().y, out.content_size.y);
        // The newest pill scrolled past stays stuck straddling the header hairline (laser's sticky
        // day), fading out as the next in-flow pill comes within a pill height of it. Above the
        // viewport the in-flow pill is clipped, so the overlay follows it up until it holds.
        let view = out.inner_rect;
        let hold = self.hairline - DAY_PILL / 2.0;
        if let Some((r, label)) = pills.iter().filter(|(r, _)| r.top() <= view.top() + 1.0).last() {
            let y = r.top().max(hold);
            let next = pills.iter().find(|(r, _)| r.top() > view.top() + 1.0);
            let visible = !next.is_some_and(|(r, _)| r.top() - y < DAY_PILL);
            let a = ui.ctx().animate_bool_with_time(egui::Id::new("stuck day"), visible, 0.25);
            if a > 0.0 {
                let band = Rect::from_min_size(pos2(view.left(), y), Vec2::new(view.width(), DAY_PILL));
                // `Painter::with_clip_rect` intersects with the panel's clip; the layer painter doesn't.
                paint_day_pill(&ui.ctx().layer_painter(ui.layer_id()).with_clip_rect(view.with_min_y(hold - 1.0)), band, label, a);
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
        if let Some((h0, f0)) = self.last.take() && f0.is_some() && first != f0 && h != h0 && self.rescroll == 0 {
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
        if std::env::var_os("MASER_TRACE").is_some() && (self.last.as_ref().is_none_or(|l| l.0 != h) || off != self.last_off) {
            eprintln!("tl: t {:.3} pass {} h {:?}->{h} off {off} painted {painted} pad {} view {} first {:?} rescroll {} n {} shown {} set {:?}", ui.input(|i| i.time), ui.ctx().current_pass_index(), self.last.as_ref().map(|l| l.0), self.pad, out.inner_rect.height(), first.as_deref().map(|f| &f[..f.len().min(12)]), self.rescroll, self.items.len(), self.shown, self.set_offset);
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

/// Laid-out text plus the byte ranges of its links.
#[derive(Default)]
struct Text { job: LayoutJob, links: Vec<(std::ops::Range<usize>, String)> }

impl Text {
    fn plain(text: &str, size: f32, colour: Color32) -> Text {
        let mut t = Text::default();
        t.append(text, &TextFormat { font_id: FontId::proportional(size), color: colour, ..Default::default() });
        t
    }

    /// Fixed line height (CSS `line-height`), so rows keep their pitch whatever font a glyph falls back to.
    fn leading(mut self, h: f32) -> Text {
        for s in &mut self.job.sections { s.format.line_height = Some(h); }
        self
    }

    /// Append, linkifying bare http(s) URLs.
    fn append(&mut self, text: &str, f: &TextFormat) {
        let mut rest = text;
        while let Some(i) = rest.find("http://").into_iter().chain(rest.find("https://")).min() {
            let end = i + rest[i..].find(char::is_whitespace).unwrap_or(rest.len() - i);
            let end = i + rest[i..end].trim_end_matches(['.', ',', ';', ':', ')', '!', '?', '>', '"', '\'']).len();
            append(&mut self.job, &rest[..i], f);
            self.link(&rest[i..end], &rest[i..end], f);
            rest = &rest[end..];
        }
        append(&mut self.job, rest, f);
    }

    fn link(&mut self, text: &str, url: &str, f: &TextFormat) {
        let start = self.job.text.len();
        append(&mut self.job, text, &link_format(f));
        self.links.push((start..self.job.text.len(), url.to_owned()));
    }

    /// Show as a label; clicks on a link open it (returns true), hovering shows a hand.
    fn show(mut self, ui: &mut egui::Ui, truncate: bool, sense: Sense) -> (egui::Response, bool) {
        self.job.wrap.max_width = ui.available_width();
        if truncate { self.job.wrap.max_rows = 1; self.job.wrap.break_anywhere = true; }
        let galley = ui.fonts_mut(|f| f.layout_job(self.job));
        let resp = ui.add(Label::new(galley.clone()).sense(sense | Sense::click()));
        let link = resp.hover_pos().filter(|_| !self.links.is_empty()).and_then(|pos| {
            let ch = galley.cursor_from_pos(pos - resp.rect.min).index;
            let byte = galley.text().char_indices().nth(ch.into()).map_or(galley.text().len(), |(b, _)| b);
            self.links.iter().find(|(r, _)| r.contains(&byte)).map(|(_, u)| u.clone())
        });
        if let Some(url) = link {
            ui.output_mut(|o| o.cursor_icon = egui::CursorIcon::PointingHand);
            if resp.clicked() { ui.ctx().open_url(egui::OpenUrl::new_tab(url)); return (resp, true); }
        }
        (resp, false)
    }
}

fn link_format(f: &TextFormat) -> TextFormat {
    TextFormat { color: c(0x60a5fa), underline: Stroke::new(1.0, c(0x60a5fa)), ..f.clone() }
}

/// Only emoji (and whitespace): shown at double size.
/// ponytail: code-point blocks, not the Unicode emoji table, so keycaps (1️⃣) miss and a few
/// text dingbats (✓) hit; switch to the `emojis` crate (already in the lock file) if it matters.
fn emoji_only(s: &str) -> bool {
    let mut any = false;
    s.chars().filter(|c| !c.is_whitespace()).all(|c| {
        let e = matches!(c as u32, 0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x231A..=0x231B | 0x23E9..=0x23FA | 0x2B05..=0x2B55 | 0xE0020..=0xE007F);
        any |= e;
        e || matches!(c, '\u{200D}' | '\u{FE0F}')
    }) && any
}

#[test]
fn emoji_only_lines() {
    for s in ["👍", "🎉 🎉", "❤️", "👨‍👩‍👧", "🇬🇧", "👋🏽"] { assert!(emoji_only(s), "{s}"); }
    for s in ["", " ", "ok 👍", "123", "\u{FE0F}"] { assert!(!emoji_only(s), "{s}"); }
}

fn emoji_family() -> egui::FontFamily { egui::FontFamily::Name("emoji".into()) }

/// `job.append`, but emoji-presentation sequences (`X\u{FE0F}`) go to the "emoji" family so the
/// colour font wins over Inter's text glyph for ❤️ ☺️ ✈️. egui picks the first font with a glyph
/// and ignores the variation selector; the emoji font can't simply go first because Apple Color
/// Emoji also claims space, digits, # and *.
fn append(job: &mut LayoutJob, text: &str, f: &TextFormat) {
    let mut rest = text;
    while let Some(i) = rest.find('\u{FE0F}') {
        let start = rest[..i].char_indices().next_back().map_or(i, |(j, _)| j);
        let end = i + '\u{FE0F}'.len_utf8();
        if start > 0 { job.append(&rest[..start], 0.0, f.clone()); }
        job.append(&rest[start..end], 0.0, TextFormat { font_id: FontId::new(f.font_id.size, emoji_family()), ..f.clone() });
        rest = &rest[end..];
    }
    if !rest.is_empty() { job.append(rest, 0.0, f.clone()); }
}

/// A Matrix HTML body as one egui text layout: ruma-html parses and sanitises it (spec
/// allowlist, reply fallback stripped); inline tags map to text formats, block tags to
/// line breaks. ponytail: no clickable links or images; egui's fonts have no bold face,
/// so <b> is rendered brighter. `lead` is plain text put before it on the first line (an
/// emote's "* sender ").
fn rich(html: &str, lead: &str, size: f32, colour: Color32) -> Text {
    use matrix_sdk::ruma::html::{Html, NodeData, NodeRef};
    struct W { t: Text, at_line_start: bool, prefix: String }
    impl W {
        fn text(&mut self, t: &str, f: &TextFormat) {
            for (n, line) in t.split('\n').enumerate() {
                if n > 0 { self.newline(); }
                if line.is_empty() { continue; }
                if self.at_line_start && !self.prefix.is_empty() { self.t.job.append(&self.prefix, 0.0, f.clone()); }
                self.at_line_start = false;
                self.t.append(line, f);
            }
        }
        fn newline(&mut self) {
            if !self.at_line_start { self.t.job.append("\n", 0.0, TextFormat::default()); self.at_line_start = true; }
        }
    }
    fn walk(w: &mut W, n: NodeRef, f: &TextFormat, size: f32) {
        match n.data() {
            NodeData::Text(t) => { let t = t.borrow(); w.text(&t.replace('\n', " "), f) }
            NodeData::Element(el) => {
                let attr = |k: &str| el.attrs.borrow().iter().find(|a| &*a.name.local == k).map(|a| a.value.to_string());
                let mut f = f.clone();
                let tag = el.name.local.to_string();
                let block = matches!(tag.as_str(), "p" | "div" | "blockquote" | "ul" | "ol" | "li" | "pre" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "hr" | "table" | "tr");
                match tag.as_str() {
                    "b" | "strong" => f.font_id.family = bold_family(),
                    "i" | "em" => f.italics = true,
                    "u" => f.underline = Stroke::new(1.0, f.color),
                    "s" | "del" => f.strikethrough = Stroke::new(1.0, f.color),
                    "code" | "pre" => { f.font_id = FontId::monospace(size); f.background = Color32::from_gray(30); }
                    "a" => f = link_format(&f),
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => f.font_id = FontId::proportional(size * 1.3),
                    "br" => { w.t.job.append("\n", 0.0, TextFormat::default()); w.at_line_start = true; return; }
                    "img" => { w.text(&format!("[{}]", attr("alt").or_else(|| attr("title")).unwrap_or_else(|| "image".into())), &f); return; }
                    _ => {}
                }
                if let Some(col) = attr("data-mx-color").and_then(|s| u32::from_str_radix(s.trim_start_matches('#'), 16).ok()) { f.color = c(col); }
                if block { w.newline(); }
                let saved = w.prefix.clone();
                match tag.as_str() { "li" => w.prefix.push_str("• "), "blockquote" => w.prefix.push_str("│ "), _ => {} }
                if tag == "li" { w.text("", &f); w.t.job.append("• ", 0.0, f.clone()); w.at_line_start = false; w.prefix = saved.clone(); }
                let start = w.t.job.text.len();
                for ch in n.children() { walk(w, ch, &f, size); }
                if tag == "a" && let Some(href) = attr("href") { w.t.links.push((start..w.t.job.text.len(), href)); }
                w.prefix = saved;
                if block { w.newline(); }
            }
            _ => {}
        }
    }
    let doc = Html::parse(html);
    doc.sanitize();
    let base = TextFormat { font_id: FontId::proportional(size), color: colour, ..Default::default() };
    // at_line_start stays true so a leading <p> doesn't break the line after `lead`.
    let mut w = W { t: Text::default(), at_line_start: true, prefix: String::new() };
    w.t.append(lead, &base);
    for ch in doc.children() { walk(&mut w, ch, &base, size); }
    w.t
}

impl Maser {
    /// Fast switcher: filters rooms by name and canonical alias; arrows move, Enter opens, Esc closes.
    fn switcher(&mut self, ctx: &egui::Context) {
        let Some((mut q, mut sel)) = self.switcher.take() else { return };
        let ql = q.to_lowercase();
        let hits: Vec<(OwnedRoomId, String, Option<String>, Option<OwnedMxcUri>)> = self.rooms.iter()
            .filter(|r| ql.is_empty() || r.name.to_lowercase().contains(&ql) || r.alias.as_ref().is_some_and(|a| a.to_lowercase().contains(&ql)))
            .map(|r| (r.id.clone(), r.name.clone(), r.alias.clone(), r.avatar.clone())).collect();
        sel = sel.min(hits.len().saturating_sub(1));
        let (esc, enter, up, down) = ctx.input_mut(|i| (
            i.consume_key(egui::Modifiers::NONE, egui::Key::Escape), i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
            i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp), i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)));
        if up { sel = sel.saturating_sub(1); }
        if down && sel + 1 < hits.len() { sel += 1; }
        let mut pick = if enter { hits.get(sel).map(|h| h.0.clone()) } else { None };
        let mut keep = !esc && pick.is_none();
        let win = egui::Window::new("switcher").title_bar(false).resizable(false).collapsible(false).fixed_size([480.0, 0.0])
            .anchor(egui::Align2::CENTER_TOP, [0.0, 80.0]).show(ctx, |ui| {
                let edit = ui.add(egui::TextEdit::singleline(&mut q).margin(egui::Margin::symmetric(8, 6)).hint_text("Switch to room…").desired_width(f32::INFINITY));
                if edit.changed() { sel = 0; }
                edit.request_focus();
                if hits.is_empty() { ui.label(RichText::new("No rooms").color(c(TEXT_SECONDARY))); }
                egui::ScrollArea::vertical().max_height(8.0 * 40.0).min_scrolled_height(8.0 * 40.0).auto_shrink([false, true]).show(ui, |ui| {
                for (i, (id, name, alias, avatar)) in hits.iter().enumerate() {
                    let bg = ui.painter().add(egui::Shape::Noop);
                    let resp = ui.scope_builder(egui::UiBuilder::new().sense(Sense::click()), |ui| {
                        ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 36.0), Layout::left_to_right(Align::Center), |ui| {
                            ui.set_min_width(ui.available_width());
                            self.avatar(ui, avatar.as_ref(), id.as_str(), name, 28.0);
                            ui.add(Label::new(bold(name)).truncate().selectable(false));
                            if let Some(a) = alias { ui.add(Label::new(RichText::new(a).size(12.0).color(c(TEXT_SECONDARY))).truncate().selectable(false)); }
                        });
                    }).response;
                    if resp.hovered() && ui.input(|i| i.pointer.is_moving()) { sel = i; } // else arrows win
                    if resp.clicked() { pick = Some(id.clone()); keep = false; }
                    if sel == i {
                        ui.painter().set(bg, egui::Shape::rect_filled(resp.rect.expand(2.0), 6.0, c(SELECTED)));
                        if up || down { resp.scroll_to_me(None); }
                    }
                }
                });
            });
        // Click outside the window closes it.
        if let Some(w) = win && let Some(p) = ctx.input(|i| i.pointer.interact_pos().filter(|_| i.pointer.any_click())) && !w.response.rect.contains(p) { keep = false; }
        if let Some(id) = pick { self.open(id); }
        if keep { self.switcher = Some((q, sel)); }
    }
}

impl Maser {
    /// First launch of an unverified device: recovery key or emoji comparison with another device.
    /// Also hosts an incoming request from another device, whatever the state.
    fn verify_modal(&mut self, ctx: &egui::Context) {
        if self.verified == Some(true) && matches!(self.verify, Verify::Idle | Verify::Done) { self.verify = Verify::Idle; return; }
        if self.verify == Verify::Idle && (self.verified != Some(false) || self.verify_later) { return; }
        if std::env::var_os("MASER_TRACE").is_some() && ctx.current_pass_index() == 0 { eprintln!("modal: t {:.3} {}", t(), match &self.verify { Verify::Idle => "idle", Verify::Busy(_) => "busy", Verify::Emoji(_) => "emoji", Verify::Done => "done", Verify::Failed(_) => "failed" }); }
        let mut send = None;
        egui::Modal::new(egui::Id::new("verify")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.vertical_centered(|ui| {
                ui.add_space(8.0);
                ui.label(bold("Verify this session").size(18.0));
                ui.add_space(8.0);
                match self.verify.clone() {
                    Verify::Idle => {
                        ui.label(RichText::new("Prove it's you to read your encrypted messages: enter your recovery key, or confirm from another device.").color(c(TEXT_SECONDARY)));
                        ui.add_space(12.0);
                        ui.add(TextEdit::singleline(&mut self.recovery_key).margin(egui::Margin::symmetric(8, 6)).hint_text("Recovery key").desired_width(f32::INFINITY));
                        ui.add_space(4.0);
                        if ui.add_enabled(!self.recovery_key.trim().is_empty(), egui::Button::new("Recover")).clicked() {
                            self.verify = Verify::Busy("Recovering…".into());
                            send = Some(Cmd::Recover(self.recovery_key.trim().to_owned()));
                        }
                        ui.add_space(12.0);
                        if ui.button("Verify with another device").clicked() {
                            self.verify = Verify::Busy("Accept the request on your other device…".into());
                            send = Some(Cmd::Verify);
                        }
                        ui.add_space(12.0);
                        if ui.button("Not now").clicked() { self.verify_later = true; }
                    }
                    Verify::Busy(what) => { ui.spinner(); ui.add_space(8.0); ui.label(what); ui.add_space(12.0); if ui.button("Not now").clicked() { self.verify_later = true; self.verify = Verify::Idle; send = Some(Cmd::VerifyCancel); } }
                    Verify::Emoji(emoji) => {
                        ui.label(RichText::new("Confirm that the same emoji show on your other device, in the same order.").color(c(TEXT_SECONDARY)));
                        ui.add_space(12.0);
                        // A row of four and a row of three, each centred.
                        for row in emoji.chunks(4) {
                            ui.horizontal(|ui| {
                                ui.add_space((ui.available_width() - 84.0 * row.len() as f32).max(0.0) / 2.0);
                                for (sym, name) in row {
                                    ui.allocate_ui_with_layout(Vec2::new(84.0, 64.0), Layout::top_down(Align::Center), |ui| {
                                        ui.label(RichText::new(*sym).size(30.0));
                                        ui.label(RichText::new(*name).size(11.0).color(c(TEXT_SECONDARY)));
                                    });
                                }
                            });
                        }
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            ui.add_space((ui.available_width() - 230.0).max(0.0) / 2.0);
                            if ui.button("They match").clicked() { self.verify = Verify::Busy("Waiting for your other device…".into()); send = Some(Cmd::Sas(true)); }
                            if ui.button("They don't match").clicked() { self.verify = Verify::Idle; send = Some(Cmd::Sas(false)); }
                        });
                    }
                    Verify::Done => { ui.label("Verified."); ui.add_space(12.0); if ui.button("Close").clicked() { self.verify = Verify::Idle; self.verify_later = true; } }
                    Verify::Failed(e) => {
                        ui.label(RichText::new(e).color(Color32::LIGHT_RED));
                        ui.add_space(12.0);
                        let again = self.verified != Some(true);
                        if ui.button(if again { "Try again" } else { "Close" }).clicked() { self.verify = Verify::Idle; self.verify_later = !again; }
                    }
                }
                ui.add_space(8.0);
            });
        });
        if let Some(cmd) = send { self.send(cmd); }
    }
}

impl eframe::App for Maser {
    /// Leave a live call before the process goes, so the SFU session is closed and the
    /// membership left now (not at the idle timeout or the dead man's switch).
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.call.as_ref().is_some_and(|c| !c.ended) {
            let (ack, done) = std::sync::mpsc::channel();
            self.send(Cmd::Quit(ack));
            let _ = done.recv_timeout(Duration::from_secs(4));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        // Only on the first pass: a snapshot landing between passes would need yet another re-run.
        if ui.ctx().current_pass_index() == 0 { while let Ok(f) = self.rx.try_recv() { f(self); } }
        let room = self.selected.as_ref().and_then(|id| self.rooms.iter().find(|r| &r.id == id));
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(room.map_or_else(|| "maser".to_owned(), |r| format!("{} — maser", r.name))));
        if self.logged_in {
            // Smoke test hooks: MASER_OPEN=<room name substring>, MASER_PANEL=members.
            if self.selected.is_none() && let Ok(want) = std::env::var("MASER_OPEN") && let Some(r) = self.rooms.iter().find(|r| r.name.contains(&want)) {
                let id = r.id.clone();
                self.open(id.clone());
                if std::env::var("MASER_PANEL").is_ok() { self.panel = Panel::Members; self.send(Cmd::Members(id)); }
            }
            // Relaunch lands in the room that was open last.
            if self.selected.is_none() && let Some(id) = self.restore_room.clone() && self.rooms.iter().any(|r| r.id == id) {
                let saved = self.panel.clone();
                self.open(id.clone());
                // `open` resets a profile to the member list; the saved one comes back and resolves.
                if let Panel::Member(m) = saved {
                    if let Ok(uid) = m.id.parse::<OwnedUserId>() { self.send(Cmd::Profile(id, uid)); }
                    self.panel = Panel::Member(m);
                }
            }
            if !self.rooms.is_empty() { self.restore_room = None; }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::K)) {
                self.switcher = if self.switcher.is_some() { None } else { Some((String::new(), 0)) };
            }
            if self.switcher.is_none() && let Ok(q) = std::env::var("MASER_SWITCHER") { self.switcher = Some((q, 0)); unsafe { std::env::remove_var("MASER_SWITCHER") }; }
            // Smoke test: MASER_KEYS="down up enter wait:30 wheel:400" injects one step per frame once a
            // room is open and settled (wheel scrolls the timeline up by logical px).
            if self.rescroll == 0 && (!self.items.is_empty() || (self.selected.is_none() && self.restore_room.is_none())) && let Ok(keys) = std::env::var("MASER_KEYS") {
                ctx.request_repaint(); // steps are per frame; an idle app paints none
                let (k, rest) = keys.trim().split_once(' ').unwrap_or((keys.trim(), ""));
                if std::env::var_os("MASER_TRACE").is_some() && !k.starts_with("wait") && !k.starts_with("until") && !(k.starts_with("sas") && !matches!(self.verify, Verify::Emoji(_))) { eprintln!("hook: t {:.3} {k}", t()); }
                let m = egui::Modifiers::NONE;
                let mut next = rest.to_owned();
                // (Nothing here may take another context lock while inside `input_mut`.)
                match k.split_once(':') {
                    Some(("wait", n)) => if let Some(n) = n.parse::<u32>().ok().filter(|n| *n > 1) { next = format!("wait:{} {rest}", n - 1); },
                    // sleep:<secs> pauses by the clock (wait counts frames, which run at any rate).
                    Some(("sleep", secs)) => next = format!("until:{} {rest}", t() + secs.parse::<f64>().unwrap_or(0.0)),
                    Some(("until", d)) => if t() < d.parse().unwrap_or(0.0) { next = keys.trim().to_owned(); ctx.request_repaint_after(Duration::from_millis(50)); },
                    Some(("wheel", d)) => self.inject_scroll = d.parse().ok(),
                    Some(("open", n)) => if let Some(r) = self.rooms.iter().find(|r| r.name.starts_with(n)) { let id = r.id.clone(); self.open(id); },
                    // Verification hooks: recover:<key with _ for spaces>, verify, sas:yes|no, bootstrap:<password>.
                    Some(("recover", key)) => { self.verify = Verify::Busy("Recovering…".into()); self.send(Cmd::Recover(key.replace('_', " "))); },
                    // Waits for the emoji to be on screen, so the step can't fire too early.
                    Some(("sas", yn)) => if matches!(self.verify, Verify::Emoji(_)) { self.send(Cmd::Sas(yn == "yes")); } else { next = keys.trim().to_owned(); },
                    Some(("bootstrap", pw)) => self.send(Cmd::Bootstrap(pw.to_owned())),
                    Some(("say", text)) => { self.draft = text.replace('_', " "); self.send_draft(); },
                    // Attachments: attach:<path> sends a file; pick opens the location picker.
                    Some(("attach", path)) => if let Some(id) = self.selected.clone() { self.upload(id, path.into()); },
                    None if k == "upload" => self.send_upload(),
                    Some(("loc", ll)) => if let Some(id) = self.selected.clone() && let Some((lat, lon)) = ll.split_once(',') { self.send(Cmd::Location(id, lat.parse().unwrap_or(0.0), lon.parse().unwrap_or(0.0))); },
                    None if k == "pick" => self.pick(51.5074, -0.1278),
                    None if k == "call" => if let Some(id) = self.selected.clone() { self.call(id); },
                    None if k == "hangup" => self.send(Cmd::Hangup),
                    // As closing the window does.
                    None if k == "quit" => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                    None if k == "video" => { let m = !self.call.as_ref().is_some_and(|c| c.video_muted); if let Some(c) = &mut self.call { c.video_muted = m; } self.send(Cmd::Video(m)); },
                    None if k == "mute" => { let m = !self.call.as_ref().is_some_and(|c| c.muted); if let Some(c) = &mut self.call { c.muted = m; } self.send(Cmd::Mute(m)); },
                    None if k == "map" => if let Some(i) = self.items.iter().rev().find(|i| matches!(&i.kind, Kind::Msg { loc: Some(_), .. })) { self.lightbox = Some(Lightbox::Map(i.id.clone())); },
                    // Right panel width, as a separator drag would set it: the timeline rewraps.
                    Some(("right", w)) => if let Some(mut st) = egui::PanelState::load(ctx, ui.scope_id().with("right")) && let Ok(w) = w.parse::<f32>() {
                        st.outer_rect.min.x = st.outer_rect.max.x - w;
                        ctx.data_mut(|d| d.insert_persisted(ui.scope_id().with("right"), st));
                    },
                    Some(("size", wh)) => if let Some((w, h)) = wh.split_once(',') { ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(w.parse().unwrap_or(900.0), h.parse().unwrap_or(600.0)))); },
                    None if k == "verify" => { self.verify = Verify::Busy("Waiting for your other device…".into()); self.send(Cmd::Verify); },
                    _ => {
                        let key = match k { "down" => egui::Key::ArrowDown, "up" => egui::Key::ArrowUp, "esc" => egui::Key::Escape, _ => egui::Key::Enter };
                        ctx.input_mut(|i| i.events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: m }));
                    }
                }
                unsafe { if next.trim().is_empty() { std::env::remove_var("MASER_KEYS") } else { std::env::set_var("MASER_KEYS", next.trim()) } };
                ctx.request_repaint();
            }
            // Drag and drop onto the window: the first file goes to the open room's upload preview.
            let (dropped, hovering) = ctx.input(|i| (i.raw.dropped_files.first().map(|f| f.path().to_path_buf()), !i.raw.hovered_files.is_empty()));
            if let Some(path) = dropped && let Some(id) = self.selected.clone() { self.upload(id, path); }
            self.main(ui);
            if hovering && self.selected.is_some() { ui.painter().rect_stroke(ctx.content_rect().shrink(2.0), 6.0, Stroke::new(3.0, c(ACCENT)), egui::StrokeKind::Inside); }
            self.lightbox(ctx);
            self.switcher(ctx);
            self.verify_modal(ctx);
        } else if self.restoring {
            self.main(ui); // empty skeleton in the saved layout
        } else {
            egui::CentralPanel::default().show(ui, |ui| self.login(ui));
        }
        self.persist(ctx);
        if let Some((path, t0, wait)) = &self.shot {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
            if t0.elapsed().as_secs_f64() > *wait {
                // MASER_SHOTS=n: a series `path.1.png … path.n.png` 100 ms apart, then exit.
                let series: u32 = std::env::var("MASER_SHOTS").ok().and_then(|n| n.parse().ok()).unwrap_or(1);
                let n = self.shot_n + 1;
                self.shot_n = n;
                let file = if series > 1 { format!("{path}.{n}.png") } else { path.clone() };
                self.shot = if n < series { Some((path.clone(), std::time::Instant::now(), 0.1)) } else { None };
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                    let [w, h] = img.size;
                    let _ = image::RgbaImage::from_raw(w as u32, h as u32, img.as_raw().to_vec()).map(|im| im.save(file));
                    if n >= series { std::process::exit(0); }
                })));
            }
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }
}

fn data_dir() -> std::path::PathBuf {
    let d = std::env::home_dir().unwrap_or_default().join(".maser");
    let _ = std::fs::create_dir_all(&d);
    d
}

async fn build_client(hs: &str) -> anyhow_lite::Result<Client> {
    use matrix_sdk::{config::StoreConfig, cross_process_lock::CrossProcessLockConfig};
    // Persist state, crypto, the event cache and media (avatars, thumbnails, originals).
    let dir = data_dir();
    let media = matrix_sdk_sqlite::SqliteMediaStore::open(&dir, None).await.map_err(|e| e.to_string())?;
    let state = matrix_sdk_sqlite::SqliteStateStore::open(&dir, None).await.map_err(|e| e.to_string())?;
    let crypto = matrix_sdk_sqlite::SqliteCryptoStore::open(&dir, None).await.map_err(|e| e.to_string())?;
    let events = matrix_sdk_sqlite::SqliteEventCacheStore::open(&dir, None).await.map_err(|e| e.to_string())?;
    let client = Client::builder()
        .server_name_or_homeserver_url(hs)
        .store_config(StoreConfig::new(CrossProcessLockConfig::SingleProcess).state_store(state).crypto_store(crypto).event_cache_store(events).media_store(media))
        // OAuth (MAS) access tokens are short-lived: refresh them, and persist the new ones.
        .handle_refresh_tokens()
        // Default is Manual: UTDs would never ask the key backup. Fetch a key per failed decryption.
        .with_encryption_settings(matrix_sdk::encryption::EncryptionSettings {
            backup_download_strategy: matrix_sdk::encryption::BackupDownloadStrategy::AfterDecryptionFailure,
            ..Default::default()
        })
        .build()
        .await
        .map_err(|e| e.to_string())?;
    let (c, mut changes) = (client.clone(), client.subscribe_to_session_changes());
    tokio::spawn(async move {
        while let Ok(change) = changes.recv().await {
            match (change, c.session()) {
                (matrix_sdk::SessionChange::TokensRefreshed, Some(matrix_sdk::AuthSession::OAuth(s))) =>
                    save_session(&dir.join("session.json"), &c, Saved::OAuth { client_id: s.client_id.to_string(), user: s.user }),
                (matrix_sdk::SessionChange::TokensRefreshed, Some(matrix_sdk::AuthSession::Matrix(s))) => save_session(&dir.join("session.json"), &c, Saved::Matrix(s)),
                (matrix_sdk::SessionChange::UnknownToken { .. }, _) => eprintln!("maser: session invalid; log out and in again"),
                _ => {}
            }
        }
    });
    Ok(client)
}

struct Sdk {
    client: Client,
    sync: SyncService,
    timelines: HashMap<OwnedRoomId, Arc<Timeline>>,
    /// The open room's live timeline: current items + the diff stream feeding them.
    live: Option<(Vector<Arc<TimelineItem>>, Pin<Box<dyn Stream<Item = Vec<VectorDiff<Arc<TimelineItem>>>> + Send>>, Arc<Timeline>)>,
    /// Replied-to events we've asked the timeline to fetch details for.
    replies_fetched: HashSet<String>,
    last_rooms: Vec<RoomSummary>,
    /// Avatar URIs already requested (the results go to the view's cache).
    fetched: HashSet<String>,
    /// Member rows whose profile has been resolved (reset per member list).
    profiled: HashSet<OwnedUserId>,
    avatar_tx: UnboundedSender<(String, Arc<Image>)>,
    /// The verification in progress (request, and SAS once started), for the modal's buttons.
    sas: Flow,
    call: Option<rtc::Call>,
}

impl Sdk {
    async fn start(client: Client, avatar_tx: UnboundedSender<(String, Arc<Image>)>, ui: UiSender) -> anyhow_lite::Result<Sdk> {
        let sas: Flow = Default::default();
        // Our own device's cross-signing state feeds the verify modal.
        let mut vs = client.encryption().verification_state();
        let ui2 = ui.clone();
        tokio::spawn(async move { loop {
            let v = match vs.get() { VerificationState::Unknown => None, VerificationState::Verified => Some(true), VerificationState::Unverified => Some(false) };
            if std::env::var_os("MASER_TRACE").is_some() { eprintln!("verified: t {:.3} {v:?}", t()); }
            ui2.send(move |m| m.verified = v);
            if vs.next().await.is_none() { break; }
        } });
        if std::env::var_os("MASER_TRACE").is_some() {
            let (c, mut bs) = (client.clone(), client.encryption().backups().state_stream());
            tokio::spawn(async move {
                eprintln!("backup: t {:.3} {:?} recovery {:?}", t(), c.encryption().backups().state(), c.encryption().recovery().state());
                while let Some(s) = bs.next().await { eprintln!("backup: t {:.3} {s:?}", t()); }
            });
            let c = client.clone();
            tokio::spawn(async move { let mut reports = c.event_cache().subscribe_to_decryption_reports(); while let Some(r) = reports.next().await { eprintln!("redecrypt: t {:.3} {r:?}", t()); } });
        }
        // Another of our devices asks to verify us: accept and run the flow in the modal.
        let (ui2, sas2) = (ui.clone(), sas.clone());
        client.add_event_handler(move |ev: ToDeviceKeyVerificationRequestEvent, client: Client| { let (ui, sas) = (ui2.clone(), sas2.clone()); async move {
            if std::env::var_os("MASER_TRACE").is_some() { eprintln!("verify: t {:.3} request from {} {}", t(), ev.sender, ev.content.from_device); }
            // Off the handler: looking the request up takes the crypto lock the sync loop holds while dispatching.
            tokio::spawn(async move {
                if let Some(req) = client.encryption().get_verification_request(&ev.sender, &ev.content.transaction_id).await && req.is_self_verification() {
                    ui.send(|m| m.verify = Verify::Busy("Verifying from your other device…".into()));
                    match req.accept().await { Ok(()) => verify_flow(req, ui, sas).await, Err(e) => ui.send(move |m| m.verify = Verify::Failed(e.to_string())) }
                }
            });
        } });
        let sync = SyncService::builder(client.clone()).build().await.map_err(|e| e.to_string())?;
        sync.start().await;
        Ok(Sdk { client, sync, timelines: HashMap::new(), live: None, last_rooms: vec![], fetched: HashSet::new(), profiled: HashSet::new(), replies_fetched: HashSet::new(), avatar_tx, sas, call: None })
    }

    /// Fetch + decode an avatar thumbnail once; the UI gets it through `avatar_tx`.
    /// Fetch + decode media once, downscaled to fit `max` (0 = as is); the UI gets it through `avatar_tx`.
    fn fetch_media(&mut self, key: String, source: MediaSource, format: MediaFormat, max: (u32, u32)) {
        if !self.fetched.insert(key.clone()) { return; }
        let (media, tx) = (self.client.media(), self.avatar_tx.clone());
        tokio::spawn(async move {
            let Ok(bytes) = media.get_media_content(&MediaRequestParameters { source, format }, true).await else { return };
            let Ok(mut decoded) = image::load_from_memory(&bytes) else { return };
            if max.0 > 0 && (decoded.width() > max.0 || decoded.height() > max.1) { decoded = decoded.thumbnail(max.0, max.1); }
            let rgba = decoded.to_rgba8();
            let _ = tx.send((key, Arc::new(Image::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], &rgba))));
        });
    }

    fn fetch_avatar(&mut self, uri: Option<&OwnedMxcUri>) {
        let Some(uri) = uri else { return };
        if !self.fetched.insert(uri.to_string()) {
            return;
        }
        let (media, uri, tx) = (self.client.media(), uri.clone(), self.avatar_tx.clone());
        tokio::spawn(async move {
            let req = MediaRequestParameters {
                source: MediaSource::Plain(uri.clone()),
                format: MediaFormat::Thumbnail(MediaThumbnailSettings::with_method(Method::Crop, 80u32.into(), 80u32.into())),
            };
            let Ok(bytes) = media.get_media_content(&req, true).await else { return };
            let Ok(decoded) = image::load_from_memory(&bytes) else { return };
            // Cover, don't squash: centre-crop to a square (servers don't always honour `crop`).
            let s = decoded.width().min(decoded.height());
            let mut rgba = decoded.crop_imm((decoded.width() - s) / 2, (decoded.height() - s) / 2, s, s).to_rgba8();
            // Round it here: the layout engine doesn't clip images to border-radius.
            let (w, h) = (rgba.width() as f32, rgba.height() as f32);
            let (cx, cy, r) = (w / 2.0, h / 2.0, w.min(h) / 2.0);
            for (x, y, p) in rgba.enumerate_pixels_mut() {
                let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                p.0[3] = (p.0[3] as f32 * (r - d + 0.5).clamp(0.0, 1.0)) as u8;
            }
            let img = Image::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], &rgba);
            let _ = tx.send((uri.to_string(), Arc::new(img)));
        });
    }

    async fn timeline(&mut self, id: &OwnedRoomId) -> Option<Arc<Timeline>> {
        if let Some(t) = self.timelines.get(id) {
            return Some(t.clone());
        }
        let room: Room = self.client.get_room(id)?;
        let t = Arc::new(room.timeline().await.ok()?);
        // Fetch some history when a room is first opened.
        let _ = t.paginate_backwards(20).await;
        self.timelines.insert(id.clone(), t.clone());
        Some(t)
    }

    fn rooms(&mut self) -> Vec<RoomSummary> {
        let mut rooms: Vec<RoomSummary> = self.client.joined_rooms().into_iter().filter(|r| !r.is_space()).map(|r| {
            let latest = matrix_sdk::BaseRoom::latest_event(&r); // the sync one, not Room::latest_event().await
            let preview = match &latest {
                LatestEventValue::Remote(ev) => ev.raw().get_field::<serde_json::Value>("content").ok().flatten()
                    .and_then(|c| c.get("body")?.as_str().map(|s| s.chars().take(80).collect())),
                _ => None,
            };
            let ts: u64 = latest.timestamp().map(|t| t.0.into()).unwrap_or(0);
            RoomSummary {
                id: r.room_id().to_owned(),
                name: r.cached_display_name().map(|n| n.to_string()).unwrap_or_else(|| r.room_id().to_string()),
                avatar: r.avatar_url(),
                alias: r.canonical_alias().map(|a| a.to_string()),
                unread: r.num_unread_messages(),
                preview,
                members: r.joined_members_count(),
                ts: ts.max(r.recency_stamp().map(u64::from).unwrap_or(0)),
            }
        }).collect();
        rooms.sort_by(|a, b| b.ts.cmp(&a.ts).then_with(|| a.id.cmp(&b.id)));
        for r in &rooms {
            self.fetch_avatar(r.avatar.as_ref());
        }
        rooms
    }

    fn items(&mut self) -> Vec<Item> {
        use matrix_sdk::ruma::events::room::message::{MessageFormat, MessageType};
        use matrix_sdk_ui::timeline::{AnyOtherStateEventContentChange as S, MembershipChange as M, TimelineItemContent as C};
        let me = self.client.user_id().map(|u| u.to_owned());
        let Some((items, _, tl)) = &self.live else { return vec![] };
        let tl = tl.clone();
        let mut to_fetch: Vec<matrix_sdk::ruma::OwnedEventId> = Vec::new();
        let mut thumbs: Vec<(String, MediaSource, MediaFormat)> = Vec::new();
        // Thumbnail: the sender's one for encrypted media (servers can't make one), else a server scale.
        let mut media = |source: &MediaSource, tsrc: Option<&MediaSource>, blurhash: Option<&String>, w: Option<matrix_sdk::ruma::UInt>, h: Option<matrix_sdk::ruma::UInt>, video: bool, body: &str, filename: Option<&String>| {
            let key = match source { MediaSource::Plain(u) => u.to_string(), MediaSource::Encrypted(f) => f.url.to_string() };
            let fmt = MediaFormat::Thumbnail(MediaThumbnailSettings::with_method(Method::Scale, 800u32.into(), 600u32.into()));
            match (source, tsrc) {
                (_, Some(t @ MediaSource::Encrypted(_))) => thumbs.push((format!("t:{key}"), t.clone(), MediaFormat::File)),
                (_, Some(t)) => thumbs.push((format!("t:{key}"), t.clone(), fmt)),
                (MediaSource::Plain(_), None) if !video => thumbs.push((format!("t:{key}"), source.clone(), fmt)),
                (MediaSource::Encrypted(_), None) if !video => thumbs.push((format!("t:{key}"), source.clone(), MediaFormat::File)),
                _ => {}
            }
            let caption = filename.filter(|f| *f != body).map(|_| body.to_owned());
            Media { key, source: source.clone(), blurhash: blurhash.cloned(), w: w.map(u64::from).unwrap_or(0) as u32, h: h.map(u64::from).unwrap_or(0) as u32, video, caption, name: filename.cloned().unwrap_or_else(|| body.to_owned()) }
        };
        let out: Vec<Item> = items.iter().filter_map(|i| {
            let e = i.as_event()?;
            let profile = match e.sender_profile() { TimelineDetails::Ready(p) => Some(p), _ => None };
            let sender = profile.and_then(|p| p.display_name.clone()).unwrap_or_else(|| e.sender().localpart().to_owned());
            let kind = match e.content() {
                // A live share: one item per beacon_info, the beacons aggregate onto it.
                C::MsgLike(ml) if let matrix_sdk_ui::timeline::MsgLikeKind::LiveLocation(s) = &ml.kind => {
                    let live = s.is_live();
                    let loc = s.latest_location().and_then(|l| geo(l.geo_uri())).map(|(lat, lon)| Loc { lat, lon, live: Some(live) });
                    let body = match (live, s.latest_location()) {
                        (true, Some(l)) => format!("Live location, updated {}", clock(l.ts().0.into())),
                        (true, None) => "Live location: waiting for the first update".to_owned(),
                        (false, _) => "Live location ended".to_owned(),
                    };
                    Kind::Msg { body, html: None, media: None, loc, emote: false }
                }
                C::MsgLike(_) => match e.content().as_message() {
                    Some(m) => {
                        let formatted = match m.msgtype() {
                            MessageType::Text(t) => t.formatted.as_ref(),
                            MessageType::Notice(t) => t.formatted.as_ref(),
                            MessageType::Emote(t) => t.formatted.as_ref(),
                            _ => None,
                        };
                        let att = match m.msgtype() {
                            MessageType::Image(c) => { let i = c.info.as_deref(); Some(media(&c.source, i.and_then(|i| i.thumbnail_source.as_ref()), i.and_then(|i| i.blurhash.as_ref()), i.and_then(|i| i.width), i.and_then(|i| i.height), false, &c.body, c.filename.as_ref())) }
                            MessageType::Video(c) => { let i = c.info.as_deref(); Some(media(&c.source, i.and_then(|i| i.thumbnail_source.as_ref()), i.and_then(|i| i.blurhash.as_ref()), i.and_then(|i| i.width), i.and_then(|i| i.height), true, &c.body, c.filename.as_ref())) }
                            _ => None,
                        };
                        let loc = match m.msgtype() {
                            MessageType::Location(l) => geo(&l.geo_uri).map(|(lat, lon)| Loc { lat, lon, live: None }),
                            _ => None,
                        };
                        // A location's body is the geo URI or a description; show only the latter.
                        let body = match m.msgtype() {
                            MessageType::Location(l) => l.location.as_ref().and_then(|c| c.description.clone()).or_else(|| Some(l.body.clone()).filter(|b| !b.starts_with("geo:") && b != "Location")).unwrap_or_default(),
                            _ => strip_reply_fallback(m.body()),
                        };
                        Kind::Msg { body, html: formatted.filter(|f| f.format == MessageFormat::Html).map(|f| f.body.clone()), media: att, loc, emote: matches!(m.msgtype(), MessageType::Emote(_)) }
                    }
                    None => Kind::Msg { body: e.content().as_unable_to_decrypt().map(|_| "🔒 Unable to decrypt".to_owned())?, html: None, media: None, loc: None, emote: false },
                },
                C::MembershipChange(m) => {
                    let who = m.display_name().unwrap_or_else(|| m.user_id().localpart().to_owned());
                    Kind::State(match m.change() {
                        Some(M::Joined) => format!("{who} joined the room"),
                        Some(M::Left) => format!("{who} left the room"),
                        Some(M::Invited) => format!("{sender} invited {who}"),
                        Some(M::Banned) | Some(M::KickedAndBanned) => format!("{sender} banned {who}"),
                        Some(M::Unbanned) => format!("{sender} unbanned {who}"),
                        Some(M::Kicked) => format!("{sender} removed {who}"),
                        Some(M::InvitationAccepted) => format!("{who} accepted the invitation"),
                        Some(M::InvitationRejected) => format!("{who} rejected the invitation"),
                        Some(M::InvitationRevoked) => format!("{sender} withdrew {who}'s invitation"),
                        Some(M::Knocked) => format!("{who} knocked"),
                        _ => format!("{who}'s membership changed"),
                    })
                }
                C::ProfileChange(p) => Kind::State(match (p.displayname_change().is_some(), p.avatar_url_change().is_some()) {
                    (true, _) => format!("{sender} changed their display name"),
                    (_, true) => format!("{sender} changed their avatar"),
                    _ => format!("{sender} changed their profile"),
                }),
                C::OtherState(o) => Kind::State(match o.content() {
                    S::RoomCreate(_) => format!("{sender} created the room"),
                    S::RoomName(_) => format!("{sender} changed the room name"),
                    S::RoomTopic(_) => format!("{sender} changed the topic"),
                    S::RoomAvatar(_) => format!("{sender} changed the room avatar"),
                    S::RoomEncryption(_) => format!("{sender} enabled encryption"),
                    S::RoomJoinRules(_) => format!("{sender} changed who can join"),
                    S::RoomHistoryVisibility(_) => format!("{sender} changed history visibility"),
                    S::RoomPowerLevels(_) => format!("{sender} changed power levels"),
                    S::RoomCanonicalAlias(_) => format!("{sender} changed the room address"),
                    S::RoomPinnedEvents(_) => format!("{sender} changed pinned messages"),
                    S::RoomTombstone(_) => format!("{sender} upgraded the room"),
                    _ => format!("{sender} changed {}", o.content().event_type()),
                }),
                _ => return None,
            };
            Some(Item {
                id: match e.identifier() {
                    TimelineEventItemId::EventId(id) => id.to_string(),
                    TimelineEventItemId::TransactionId(id) => id.to_string(),
                },
                sender_id: e.sender().to_string(),
                sender, avatar: profile.and_then(|p| p.avatar_url.clone()),
                reply: e.content().in_reply_to().map(|r| match &r.event {
                    TimelineDetails::Ready(ev) => {
                        let who = match &ev.sender_profile { TimelineDetails::Ready(p) => p.display_name.clone(), _ => None }.unwrap_or_else(|| ev.sender.localpart().to_owned());
                        let what = ev.content.as_message().map(|m| strip_reply_fallback(m.body())).unwrap_or_else(|| "…".to_owned());
                        (who, what)
                    }
                    // fetch_details_for_event takes the *reply* item's id, not the parent's
                    _ => { to_fetch.extend(e.event_id().map(|id| id.to_owned())); (String::new(), "…".to_owned()) }
                }),
                kind,
                reactions: e.reactions().iter().map(|(k, by)| (k.clone(), by.len(), me.as_ref().is_some_and(|m| by.contains_key(m)))).collect(),
                ts: e.timestamp().0.into(), own: e.is_own(), local: e.is_local_echo(),
            })
        }).collect();
        for i in &out {
            self.fetch_avatar(i.avatar.as_ref());
        }
        for (key, src, fmt) in thumbs { self.fetch_media(key, src, fmt, (800, 600)); }
        for id in to_fetch {
            if self.replies_fetched.insert(id.to_string()) {
                let tl = tl.clone();
                tokio::spawn(async move { let _ = tl.fetch_details_for_event(&id).await; });
            }
        }
        out
    }

    fn push_items(&mut self, ui: &UiSender) {
        let items = self.items();
        ui.send(move |m| { m.set_items(items); });
    }
}

/// Tiny stand-in for anyhow: every error becomes a string for the status line.
mod anyhow_lite {
    pub type Result<T> = std::result::Result<T, String>;
}

/// The room topic as (plain, html): MSC3765 `m.topic` blocks carry a text/html version.
async fn room_topic(room: &Room) -> Option<(String, Option<String>)> {
    let plain = room.topic()?;
    let html = match room.get_state_event_static::<RoomTopicEventContent>().await {
        Ok(Some(RawSyncOrStrippedState::Sync(raw))) => match raw.deserialize() {
            Ok(SyncStateEvent::Original(ev)) => ev.content.topic_block.text.find_html().map(str::to_owned),
            _ => None,
        },
        _ => None,
    };
    Some((plain, html))
}

fn save_session(file: &std::path::Path, client: &Client, saved: Saved) {
    if let Ok(bytes) = serde_json::to_vec(&(client.homeserver().to_string(), saved)) {
        let _ = std::fs::write(file, bytes);
    }
}

/// OIDC authorization-code login: register as a native app with a loopback
/// redirect, open the browser, catch the one redirect request, finish login.
async fn oidc_login(client: &Client) -> anyhow_lite::Result<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.map_err(|e| e.to_string())?;
    let redirect = Url::parse(&format!("http://127.0.0.1:{}/", listener.local_addr().map_err(|e| e.to_string())?.port())).map_err(|e| e.to_string())?;
    let metadata = ClientMetadata {
        client_name: Some(Localized::new("maser".to_owned(), [])),
        ..ClientMetadata::new(
            ApplicationType::Native,
            vec![OAuthGrantType::AuthorizationCode { redirect_uris: vec![redirect.clone()] }],
            Localized::new(Url::parse("https://github.com/element-hq/maser").unwrap(), None),
        )
    };
    let registration = ClientRegistrationData { metadata: Raw::new(&metadata).map_err(|e| e.to_string())?, static_registrations: None };
    let oauth = client.oauth();
    let data = oauth.login(redirect.clone(), None, Some(registration), None).build().await.map_err(|e| e.to_string())?;
    eprintln!("maser: opening {}", data.url);
    match std::env::var("BROWSER") { // BROWSER=true for tests
        Ok(browser) => { let _ = std::process::Command::new(browser).arg(data.url.as_str()).spawn(); }
        Err(_) => open_external(data.url.as_str()),
    }
    // One HTTP request: "GET /?code=...&state=... HTTP/1.1".
    let (mut sock, _) = listener.accept().await.map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; 8192];
    let n = tokio::io::AsyncReadExt::read(&mut sock, &mut buf).await.map_err(|e| e.to_string())?;
    let path = String::from_utf8_lossy(&buf[..n]).split_whitespace().nth(1).unwrap_or("/").to_owned();
    let _ = tokio::io::AsyncWriteExt::write_all(&mut sock, b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<p>Logged in to maser, you can close this tab.</p>").await;
    let url = redirect.join(&path).map_err(|e| e.to_string())?;
    oauth.finish_login(UrlOrQuery::Url(url)).await.map_err(|e| e.to_string())
}

/// Hand a URL or file path to the platform's default handler (browser, viewer).
fn open_external(target: &str) {
    // Windows: rundll32 rather than `cmd /C start`, whose parser mangles `&` in query strings.
    let (cmd, args): (&str, &[&str]) = if cfg!(target_os = "macos") { ("open", &[]) }
        else if cfg!(windows) { ("rundll32", &["url.dll,FileProtocolHandler"]) }
        else { ("xdg-open", &[]) };
    let _ = std::process::Command::new(cmd).args(args).arg(target).spawn();
}

/// Drive one verification request to its end, mirroring it into the modal. The side that did
/// not send the request starts SAS once both are ready (what Element does too). Current state
/// first: the change streams only carry later transitions, and accepting moves us to Ready at once.
async fn verify_flow(req: VerificationRequest, ui: UiSender, slot: Flow) {
    *slot.lock().unwrap() = (Some(req.clone()), None);
    let set = |v: Verify| { if std::env::var_os("MASER_TRACE").is_some() { eprintln!("verify: t {:.3} {}", t(), match &v { Verify::Idle => "idle", Verify::Busy(_) => "busy", Verify::Emoji(_) => "emoji", Verify::Done => "done", Verify::Failed(e) => e }); } ui.send(move |m| m.verify = v) };
    let mut states = req.changes();
    let mut st = req.state();
    let mut started = false;
    let trace = std::env::var_os("MASER_TRACE").is_some();
    loop {
        if trace { eprintln!("verify: t {:.3} request state {} (we started {})", t(), match &st { VerificationRequestState::Created { .. } => "created", VerificationRequestState::Requested { .. } => "requested", VerificationRequestState::Ready { .. } => "ready", VerificationRequestState::Transitioned { .. } => "transitioned", VerificationRequestState::Done => "done", VerificationRequestState::Cancelled(_) => "cancelled" }, req.we_started()); }
        match st {
            VerificationRequestState::Ready { .. } => if !req.we_started() && !started {
                started = true;
                match req.start_sas().await {
                    Ok(Some(_)) => {}
                    Ok(None) => { if trace { eprintln!("verify: t {:.3} start_sas: nothing started", t()); } }
                    Err(e) => { set(Verify::Failed(e.to_string())); return; }
                }
            },
            VerificationRequestState::Transitioned { verification: Verification::SasV1(sas) } => {
                slot.lock().unwrap().1 = Some(sas.clone());
                let mut states = sas.changes();
                let mut st = sas.state();
                loop {
                    if trace { eprintln!("verify: t {:.3} sas state {}", t(), match &st { SasState::Created { .. } => "created", SasState::Started { .. } => "started", SasState::Accepted { .. } => "accepted", SasState::KeysExchanged { .. } => "keys exchanged", SasState::Confirmed => "confirmed", SasState::Done { .. } => "done", SasState::Cancelled(_) => "cancelled" }); }
                    match st {
                        // The other side started SAS (`we_started` on a SAS is about the request, not this).
                        SasState::Started { .. } => if let Err(e) = sas.accept().await { set(Verify::Failed(e.to_string())); return; },
                        SasState::KeysExchanged { emojis: Some(e), .. } => set(Verify::Emoji(e.emojis.iter().map(|e| (e.symbol, e.description)).collect())),
                        SasState::KeysExchanged { emojis: None, .. } => { let _ = sas.cancel().await; set(Verify::Failed("The other device doesn't support emoji verification.".into())); return; }
                        SasState::Done { .. } => { set(Verify::Done); return; }
                        SasState::Cancelled(c) => { set(Verify::Failed(format!("Cancelled: {}", c.reason()))); return; }
                        _ => {}
                    }
                    st = match states.next().await { Some(s) => s, None => return };
                }
            }
            VerificationRequestState::Transitioned { .. } => { let _ = req.cancel().await; set(Verify::Failed("Only emoji verification is supported.".into())); return; }
            VerificationRequestState::Done => { set(Verify::Done); return; }
            VerificationRequestState::Cancelled(c) => { set(Verify::Failed(format!("Cancelled: {}", c.reason()))); return; }
            _ => {}
        }
        st = match states.next().await { Some(s) => s, None => return };
    }
}

async fn backend(mut rx: UnboundedReceiver<Cmd>, ui: UiSender) {
    let set = |ui: &UiSender, f: fn(&mut Maser, String), s: String| {
        ui.send(move |m| { f(m, s); });
    };
    let session_file = data_dir().join("session.json");
    let mut sdk: Option<Sdk> = None;
    let (avatar_tx, mut avatar_rx) = tokio::sync::mpsc::unbounded_channel();

    // Restore a saved session.
    if let Ok(bytes) = std::fs::read(&session_file) {
        let restored: anyhow_lite::Result<Sdk> = async {
            let (hs, saved): (String, Saved) = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            let client = build_client(&hs).await?;
            match saved {
                Saved::Matrix(s) => client.restore_session(s).await,
                Saved::OAuth { client_id, user } => client.restore_session(OAuthSession { client_id: ClientId::new(client_id), user }).await,
            }.map_err(|e| e.to_string())?;
            Sdk::start(client, avatar_tx.clone(), ui.clone()).await
        }.await;
        match restored {
            Ok(s) => { sdk = Some(s); ui.send(move |m| { m.logged_in = true; }); }
            Err(e) => set(&ui, |m, s| { m.status = s; m.restoring = false; }, format!("Restore failed: {e}")),
        }
    }

    // The timeline is live (Timeline::subscribe diffs); the room list is a 1 s poll + diff.
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        let diffs = async {
            match sdk.as_mut().and_then(|s| s.live.as_mut()) {
                Some((_, stream, _)) => stream.next().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            Some((key, img)) = avatar_rx.recv() => {
                ui.send(move |m| { m.images.insert(key, img); });
            },
            Some(diffs) = diffs => if let Some(s) = &mut sdk && let Some((items, _, tl)) = &mut s.live {
                if std::env::var_os("MASER_TRACE").is_some() { eprintln!("diffs: t {:.3} {}", t(), diffs.iter().map(|d| match d { VectorDiff::PushBack { .. } => "push".to_owned(), VectorDiff::Set { index, .. } => format!("set {index}"), VectorDiff::Remove { index } => format!("remove {index}"), VectorDiff::Insert { index, .. } => format!("insert {index}"), VectorDiff::Reset { values } => format!("reset {}", values.len()), VectorDiff::PushFront { .. } => "pushfront".into(), VectorDiff::Clear => "clear".into(), VectorDiff::Append { values } => format!("append {}", values.len()), _ => "other".into() }).collect::<Vec<_>>().join(" ")); }
                for d in diffs { d.apply(items); }
                if std::env::var_os("MASER_TRACE").is_some() { eprintln!("items: {}", items.iter().filter_map(|i| i.as_event()).map(|e| format!("{}{}", if e.is_local_echo() { "L:" } else { "" }, format!("{:?}", e.identifier()))).collect::<Vec<_>>().join(" ")); }
                // The open room is read: a receipt on the newest event (no-op when unchanged).
                let tl = tl.clone();
                tokio::spawn(async move { let _ = tl.mark_as_read(matrix_sdk::ruma::api::client::receipt::create_receipt::v3::ReceiptType::Read).await; });
                s.push_items(&ui);
            },
            Some(cmd) = rx.recv() => match cmd {
                Cmd::Login { hs, user, pass } => {
                    let r: anyhow_lite::Result<Sdk> = async {
                        let client = build_client(&hs).await?;
                        client.matrix_auth().login_username(&user, &pass).initial_device_display_name("maser").await.map_err(|e| e.to_string())?;
                        if let Some(matrix_sdk::AuthSession::Matrix(s)) = client.session() {
                            save_session(&session_file, &client, Saved::Matrix(s));
                        }
                        Sdk::start(client, avatar_tx.clone(), ui.clone()).await
                    }.await;
                    match r {
                        Ok(s) => { sdk = Some(s); ui.send(move |m| { m.logged_in = true; m.pass.clear(); }); }
                        Err(e) => set(&ui, |m, s| m.status = s, e),
                    }
                }
                Cmd::Probe { hs } => {
                    // A throwaway in-memory client: just the auth metadata discovery.
                    let oidc = match Client::builder().server_name_or_homeserver_url(&hs).build().await {
                        Ok(c) => c.oauth().server_metadata().await.is_ok(),
                        Err(_) => false,
                    };
                    ui.send(move |m| if m.probed.as_ref().is_some_and(|(h, _)| *h == hs) { m.probed = Some((hs, oidc)); });
                }
                Cmd::Oidc { hs } => {
                    let r: anyhow_lite::Result<Sdk> = async {
                        let client = build_client(&hs).await?;
                        oidc_login(&client).await?;
                        let s = client.oauth().full_session().ok_or("no session after login")?;
                        save_session(&session_file, &client, Saved::OAuth { client_id: s.client_id.to_string(), user: s.user });
                        Sdk::start(client, avatar_tx.clone(), ui.clone()).await
                    }.await;
                    match r {
                        Ok(s) => { sdk = Some(s); ui.send(move |m| { m.logged_in = true; }); }
                        Err(e) => set(&ui, |m, s| m.status = s, e),
                    }
                }
                Cmd::Call(id) => if let Some(s) = &mut sdk {
                    let encrypted = match s.client.get_room(&id) {
                        Some(r) => {
                            let cached = r.latest_encryption_state().await.map(|e| e.is_encrypted()).unwrap_or(false);
                            if std::env::var_os("MASER_TRACE").is_some() { eprintln!("call: t {:.3} encryption_state {:?}", t(), r.encryption_state()); }
                            // The cached state only refetches while Unknown, so a room another client just
                            // encrypted can still read NotEncrypted: ask the server for the state event.
                            cached || {
                                use matrix_sdk::ruma::{api::client::state::get_state_event_for_key, events::StateEventType};
                                s.client.send(get_state_event_for_key::v3::Request::new(id.clone(), StateEventType::RoomEncryption, String::new())).await.is_ok()
                            }
                        }
                        None => false,
                    };
                    if !encrypted {
                        ui.send(|m| m.call = Some(rtc::CallState { status: "Calls need an encrypted room".into(), ended: true, ..Default::default() }));
                    } else {
                        let sfu = std::env::var("MASER_SFU").unwrap_or_else(|_| "cirrus.arasphere.net:4480".into());
                        let ui2 = ui.clone();
                        s.call = Some(rtc::start(s.client.clone(), id.to_string(), sfu, Arc::new(move |up| match up {
                            rtc::Up::State(state) => ui2.send(move |m| { if state.ended { m.call_frames.clear(); } m.call = Some(state); }),
                            rtc::Up::Frame(id, Some(img)) => ui2.send(move |m| { m.call_frames.insert(id, img); }),
                            rtc::Up::Frame(id, None) => ui2.send(move |m| { m.call_frames.remove(&id); }),
                        })));
                    }
                }
                Cmd::Hangup => if let Some(s) = &mut sdk { s.call = None; },
                Cmd::Quit(ack) => {
                    if let Some(c) = sdk.as_mut().and_then(|s| s.call.take()) { c.hangup().await; }
                    let _ = ack.send(());
                }
                Cmd::Mute(muted) => if let Some(c) = sdk.as_ref().and_then(|s| s.call.as_ref()) { c.set_muted(muted); },
                Cmd::Video(muted) => if let Some(c) = sdk.as_ref().and_then(|s| s.call.as_ref()) { c.set_video_muted(muted); },
                Cmd::Tile(member, w, h) => if let Some(c) = sdk.as_ref().and_then(|s| s.call.as_ref()) { c.set_tile(member, w, h); },
                Cmd::Open(id) => if let Some(s) = &mut sdk {
                    // Sliding sync sends one event per room until the room is subscribed to.
                    s.sync.room_list_service().set_room_subscriptions(&[&id]).await;
                    s.live = None;
                    if let Some(tl) = s.timeline(&id).await {
                        let (items, stream) = tl.subscribe().await;
                        if std::env::var_os("MASER_TRACE").is_some() {
                            for it in items.iter() { if let Some(e) = it.as_event() { eprintln!("item: t {:.3} {:?} {:?} utd {}", t(), e.event_id(), e.timestamp(), e.content().as_unable_to_decrypt().is_some()); } }
                        }
                        s.live = Some((items, Box::pin(stream), tl.clone()));
                        // Paginated events only get sender names/avatars once the member list is known.
                        let tl = tl.clone();
                        tokio::spawn(async move { tl.fetch_members().await });
                    }
                    if let Some(room) = s.client.get_room(&id) {
                        let topic = room_topic(&room).await;
                        let id2 = id.clone();
                        ui.send(move |m| { if m.selected.as_ref() == Some(&id2) { m.topic = topic; } });
                    }
                    s.push_items(&ui);
                }
                Cmd::Send(id, body) => if let Some(s) = &mut sdk && let Some(tl) = s.timeline(&id).await {
                    let content = match body.strip_prefix("/me ") { Some(e) => RoomMessageEventContent::emote_plain(e), None => RoomMessageEventContent::text_plain(body) };
                    let _ = tl.send(content.into()).await;
                }
                Cmd::Attach(id, path, caption) => if let Some(s) = &mut sdk && let Some(tl) = s.timeline(&id).await {
                    let mime = mime_guess2::from_path(&path).first_or_octet_stream();
                    let mut cfg = matrix_sdk_ui::timeline::AttachmentConfig::default();
                    if !caption.trim().is_empty() { cfg.caption = Some(matrix_sdk::ruma::events::room::message::TextMessageEventContent::plain(caption)); }
                    // Images: a JPEG thumbnail (<= 800 px) and a blurhash of it, both from a blocking decode.
                    if let Some((info, thumb)) = tokio::task::spawn_blocking({ let path = path.clone(); move || thumbnail(&path) }).await.ok().flatten() {
                        cfg.info = Some(matrix_sdk::attachment::AttachmentInfo::Image(info));
                        cfg.thumbnail = Some(thumb);
                    }
                    // Off the loop: reading and storing the file can take a while for a big photo.
                    let tl = tl.clone();
                    tokio::spawn(async move { let _ = tl.send_attachment(path, mime, cfg).use_send_queue().await; });
                }
                Cmd::Location(id, lat, lon) => if let Some(s) = &mut sdk && let Some(tl) = s.timeline(&id).await {
                    use matrix_sdk::ruma::events::room::message::{LocationMessageEventContent, MessageType};
                    let geo = format!("geo:{lat:.6},{lon:.6}");
                    let _ = tl.send(RoomMessageEventContent::new(MessageType::Location(LocationMessageEventContent::new(geo.clone(), geo))).into()).await;
                }
                Cmd::Paginate(id) => if let Some(s) = &mut sdk && let Some(tl) = s.timeline(&id).await {
                    // Off the loop: a slow page must not hold up diffs and sends (no local echoes).
                    let ui = ui.clone();
                    tokio::spawn(async move {
                    // An error is not "reached the start": leave at_start false so a scroll retries.
                    let res = tl.paginate_backwards(40).await;
                    if let Err(e) = &res { eprintln!("maser: paginate: {e}"); }
                    ui.send(move |m| {
                        if m.selected.as_ref() == Some(&id) {
                            m.paginating = false; m.at_start = res.as_ref().is_ok_and(|&s| s);
                            // A page of hidden events changes nothing on screen; let the scroll trigger
                            // ask again. Not after an error, or a dead session would loop on the server.
                            if res.is_ok() { m.anchor = None; }
                        }
                    });
                    });
                }
                Cmd::React(room, item, key) => if let Some(s) = &mut sdk && let Some(tl) = s.timeline(&room).await {
                    let id = match <&matrix_sdk::ruma::EventId>::try_from(item.as_str()) {
                        Ok(ev) => TimelineEventItemId::EventId(ev.to_owned()),
                        Err(_) => TimelineEventItemId::TransactionId(item.into()),
                    };
                    let _ = tl.toggle_reaction(&id, &key).await;
                }
                // Member list: ids only (one cheap store query); rows resolve their profile
                // as they scroll into view. Sorted by id since names aren't known yet.
                Cmd::Members(id) => if let Some(s) = &mut sdk {
                    s.profiled.clear();
                    let mut ids = s.client.state_store().get_user_ids(&id, RoomMemberships::JOIN).await.unwrap_or_default();
                    ids.sort();
                    let list: Vec<Member> = ids.into_iter().map(|u| Member { name: u.localpart().to_owned(), id: u.to_string(), avatar: None, resolved: false }).collect();
                    ui.send(move |m| { if m.selected.as_ref() == Some(&id) { m.members = list; } });
                }
                Cmd::Profile(room, uid) => if let Some(s) = &mut sdk && s.profiled.insert(uid.clone()) && let Some(r) = s.client.get_room(&room) {
                    let (name, avatar) = match r.get_member_no_sync(&uid).await {
                        Ok(Some(m)) => (m.name().to_owned(), m.avatar_url().map(|u| u.to_owned())),
                        _ => (uid.localpart().to_owned(), None),
                    };
                    s.fetch_avatar(avatar.as_ref());
                    let id = uid.to_string();
                    ui.send(move |m| {
                        if m.selected.as_ref() != Some(&room) { return; }
                        let resolved = Member { id: id.clone(), name, avatar, resolved: true };
                        if let Ok(i) = m.members.binary_search_by(|x| x.id.cmp(&id)) { m.members[i] = resolved.clone(); }
                        if matches!(&m.panel, Panel::Member(p) if p.id == id) { m.panel = Panel::Member(resolved); }
                       
                    });
                }
                Cmd::Avatar(uri) => if let Some(s) = &mut sdk { s.fetch_avatar(Some(&uri)); },
                // ponytail: 4096 cap keeps textures under GPU limits; tile if anyone posts a 10k panorama.
                Cmd::Fetch(key, source) => if let Some(s) = &mut sdk { s.fetch_media(format!("f:{key}"), source, MediaFormat::File, (4096, 4096)); },
                Cmd::OpenExternal(source, name) => if let Some(s) = &sdk {
                    let media = s.client.media();
                    tokio::spawn(async move {
                        let Ok(bytes) = media.get_media_content(&MediaRequestParameters { source, format: MediaFormat::File }, true).await else { return };
                        let name: String = name.chars().filter(|c| !matches!(c, '/' | '\\')).collect();
                        let path = std::env::temp_dir().join("maser").join(name);
                        let _ = std::fs::create_dir_all(path.parent().unwrap());
                        if std::fs::write(&path, bytes).is_ok() {
                            open_external(&path.to_string_lossy());
                        }
                    });
                },
                Cmd::Recover(key) => if let Some(s) = &sdk {
                    let (enc, ui) = (s.client.encryption(), ui.clone());
                    tokio::spawn(async move {
                        let v = match enc.recovery().recover(&key).await { Ok(()) => Verify::Done, Err(e) => Verify::Failed(format!("Recovery failed: {e}")) };
                        ui.send(move |m| m.verify = v);
                    });
                },
                Cmd::Verify => if let Some(s) = &sdk {
                    let (client, ui, slot) = (s.client.clone(), ui.clone(), s.sas.clone());
                    tokio::spawn(async move {
                        let r: anyhow_lite::Result<VerificationRequest> = async {
                            let me = client.user_id().ok_or("not logged in")?;
                            let id = client.encryption().get_user_identity(me).await.map_err(|e| e.to_string())?.ok_or("This account has no cross-signing identity to verify against.")?;
                            id.request_verification().await.map_err(|e| e.to_string())
                        }.await;
                        if std::env::var_os("MASER_TRACE").is_some() { eprintln!("verify: t {:.3} request {}", t(), match &r { Ok(r) => r.flow_id().to_owned(), Err(e) => e.clone() }); }
                        match r { Ok(req) => verify_flow(req, ui, slot).await, Err(e) => ui.send(move |m| m.verify = Verify::Failed(e)) }
                    });
                },
                Cmd::Sas(ok) => if let Some(s) = &sdk && let Some(sas) = s.sas.lock().unwrap().1.clone() {
                    tokio::spawn(async move { let r = if ok { sas.confirm().await } else { sas.mismatch().await }; if std::env::var_os("MASER_TRACE").is_some() { eprintln!("verify: t {:.3} sas confirm {ok} -> {:?}", t(), r.err()); } });
                },
                Cmd::VerifyCancel => if let Some(s) = &sdk {
                    let (req, sas) = std::mem::take(&mut *s.sas.lock().unwrap());
                    tokio::spawn(async move { if let Some(sas) = sas { let _ = sas.cancel().await; } else if let Some(req) = req { let _ = req.cancel().await; } });
                },
                Cmd::Bootstrap(pw) => if let Some(s) = &sdk {
                    let r: anyhow_lite::Result<String> = async {
                        let enc = s.client.encryption();
                        let user = s.client.user_id().ok_or("not logged in")?.to_owned();
                        if let Err(e) = enc.bootstrap_cross_signing(None).await {
                            let resp = e.as_uiaa_response().ok_or_else(|| e.to_string())?;
                            let mut auth = uiaa::Password::new(user.into(), pw);
                            auth.session = resp.session.clone();
                            enc.bootstrap_cross_signing(Some(uiaa::AuthData::Password(auth))).await.map_err(|e| e.to_string())?;
                        }
                        enc.recovery().enable().await.map_err(|e| e.to_string())
                    }.await;
                    match r { Ok(key) => eprintln!("maser: recovery key {key}"), Err(e) => eprintln!("maser: bootstrap failed: {e}") }
                },
                Cmd::Logout => {
                    if let Some(s) = sdk.take() {
                        let _ = s.client.logout().await;
                        let _ = s.sync.stop().await;
                    }
                    // Stores belong to that user: start the next login clean.
                    let _ = std::fs::remove_dir_all(data_dir());
                    ui.send(move |m| {
                        let (tx, rx) = (m.tx.clone(), std::mem::replace(&mut m.rx, std::sync::mpsc::channel().1));
                        *m = Maser { status: "Logged out".into(), ..Maser::fresh(tx, rx) };
                       
                    });
                }
            },
            _ = tick.tick() => if let Some(s) = &mut sdk {
                let rooms = s.rooms();
                if rooms != s.last_rooms {
                    s.last_rooms = rooms.clone();
                    ui.send(move |m| { m.rooms = rooms; });
                }
            },
        }
    }
}


/// Local calendar day (days from CE) of a timestamp and its separator label; the year only
/// outside the current one.
fn day_of(ts: u64) -> (i32, String) {
    use chrono::{Datelike, TimeZone};
    let Some(t) = chrono::Local.timestamp_millis_opt(ts as i64).single() else { return (0, String::new()) };
    let label = if t.year() == chrono::Local::now().year() { t.format("%A, %-d %B") } else { t.format("%A, %-d %B %Y") };
    (t.num_days_from_ce(), label.to_string())
}

const DAY_PILL: f32 = 24.0;

/// Left margin of every timeline row: its hh:mm, shown while the row is hovered, always on the
/// newest item.
const GUTTER: f32 = 44.0;
/// Element Web's group layout (EventTileView.module.css): body-md text on a 22 px line with
/// 1 px above and 3 px below, so single lines pitch at 26 px and wrapped ones at 22 px.
const BODY: f32 = 15.0;
const LINE: f32 = 22.0;
const LINE_PAD: (f32, f32) = (1.0, 3.0);

/// `y`: centre of the row's first line; shown while the pointer is on that line's tile.
fn stamp(ui: &egui::Ui, row: Rect, y: f32, ts: u64, always: bool) {
    let full = Rect::from_min_max(pos2(ui.max_rect().left(), row.top()), pos2(ui.max_rect().right(), row.bottom()));
    if always || ui.rect_contains_pointer(full) {
        ui.painter().text(pos2(row.left(), y), egui::Align2::LEFT_CENTER, clock(ts), FontId::proportional(11.0), c(TEXT_DISABLED));
    }
}

/// An in-flow day pill: a full-width band (so the stuck copy can take its place), 8 px margins.
fn day_pill(ui: &mut egui::Ui, label: &str) -> Rect {
    ui.add_space(8.0);
    let (band, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), DAY_PILL), Sense::hover());
    paint_day_pill(ui.painter(), band, label, 1.0);
    ui.add_space(8.0);
    band
}

fn paint_day_pill(p: &egui::Painter, band: Rect, label: &str, alpha: f32) {
    let galley = p.layout_no_wrap(label.to_owned(), FontId::new(11.0, bold_family()), c(TEXT_SECONDARY).gamma_multiply(alpha));
    let pill = Rect::from_center_size(band.center(), Vec2::new(galley.size().x + 24.0, DAY_PILL));
    p.rect_filled(pill, DAY_PILL / 2.0, c(0x26282d).gamma_multiply(alpha)); // compound bg-subtle-secondary
    p.galley(pill.center() - galley.size() / 2.0, galley, Color32::PLACEHOLDER);
}

fn bold_family() -> egui::FontFamily { egui::FontFamily::Name("bold".into()) }
fn bold(text: impl Into<String>) -> RichText { RichText::new(text).family(bold_family()) }

/// Inter from the installed fonts (Regular into the proportional family, Bold as "bold").
/// ponytail: no embedding (Regular + Bold is ~690 KB of binary); falls back to egui's Ubuntu
/// Light, with "bold" then aliasing the proportional chain.
fn install_fonts(ctx: &egui::Context) {
    use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily, FontData};
    let home = std::env::home_dir().unwrap_or_default().to_string_lossy().into_owned();
    let dirs = [format!("{home}/Library/Fonts"), "/Library/Fonts".into(), format!("{home}/.local/share/fonts"), "/usr/share/fonts/truetype/inter".into(), "/usr/share/fonts/TTF".into(),
        format!("{home}/AppData/Local/Microsoft/Windows/Fonts"), "C:/Windows/Fonts".into()];
    let find = |names: &[&str]| dirs.iter().flat_map(|d| names.iter().map(move |n| format!("{d}/{n}"))).find_map(|p| std::fs::read(p).ok());
    let mut defs = egui::FontDefinitions::default();
    let bold = find(&["Inter_700Bold.ttf", "Inter-Bold.ttf", "Inter-Bold.otf"]);
    let mut bold_chain = defs.families[&egui::FontFamily::Proportional].clone();
    if let Some(data) = find(&["Inter_400Regular.ttf", "Inter-Regular.ttf", "Inter-Regular.otf"]) {
        defs.font_data.insert("Inter".into(), std::sync::Arc::new(FontData::from_owned(data)));
        defs.families.get_mut(&egui::FontFamily::Proportional).unwrap().insert(0, "Inter".into());
        bold_chain.insert(0, "Inter".into());
    }
    defs.families.insert(bold_family(), bold_chain);
    // No configured fonts: eframe's system font provider then discovers the platform colour
    // emoji font (memory-mapped) for every cluster routed here.
    defs.families.insert(emoji_family(), Vec::new());
    ctx.set_fonts(defs);
    if let Some(data) = bold {
        ctx.add_font(FontInsert::new("Inter-Bold", FontData::from_owned(data), vec![InsertFontFamily { family: bold_family(), priority: FontPriority::Highest }]));
    }
}

fn main() {
    rustls::crypto::ring::default_provider().install_default().expect("rustls provider");
    // `maser --screenshot out.png [--wait secs]`: capture the window after `wait` seconds and exit.
    let shot = std::env::args().skip_while(|a| a != "--screenshot").nth(1);
    let wait: f64 = std::env::args().skip_while(|a| a != "--wait").nth(1).and_then(|w| w.parse().ok()).unwrap_or(5.0);
    let icon = image::load_from_memory(include_bytes!("../assets/icon.png")).ok().map(|icon| {
        let mut rgba = icon.to_rgba8();
        for p in rgba.pixels_mut() { if p.0[0] < 24 && p.0[1] < 24 && p.0[2] < 24 { p.0[3] = 0; } } // black corners -> transparent
        egui::IconData { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() }
    });
    let saved = Persisted::load();
    let mut viewport = egui::ViewportBuilder::default().with_title("maser");
    viewport = match saved.win {
        Some([x, y, w, h]) if w > 100.0 && h > 100.0 => viewport.with_position([x, y]).with_inner_size([w, h]),
        _ => viewport.with_inner_size([900.0, 600.0]),
    };
    viewport = viewport.with_min_inner_size([200.0 + Maser::CENTRE_MIN + 160.0, 300.0]);
    if let Some(icon) = icon { viewport = viewport.with_icon(icon); }
    // Test runs: macOS stops painting an occluded window, which would stall the frame-driven hook
    // steps and the screenshot, so keep it on top.
    if shot.is_some() { viewport = viewport.with_always_on_top(); }
    let opts = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("maser", opts, Box::new(move |cc| {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let (ui_tx, ui_rx) = std::sync::mpsc::channel();
        install_fonts(&cc.egui_ctx);
        // Animated scroll targets outlive the frame that set them and fight the offset
        // corrections the timeline makes when history is prepended.
        // Pad, prepend and stale-offset corrections can each need a re-run of the same frame.
        cc.egui_ctx.options_mut(|o| o.max_passes = std::num::NonZeroUsize::new(3).unwrap());
        cc.egui_ctx.all_styles_mut(|s| {
            // Compound dark: canvas background, primary text, subtle fills and hairlines.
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
            s.scroll_animation = egui::style::ScrollAnimation::none();
            // No kinetic coasting or rubber band: a programmatic offset past the previous frame's
            // bounds (prepend shift, window shrink) would otherwise be treated as overscroll and
            // spring back, leaving a velocity that coasts for half a second (the "drift").
            s.spacing.scroll.kinetic = egui::style::KineticScrollStyle { decay_time: 0.0, rubber_band: false, ..Default::default() };
        });
        let ui = UiSender { tx: ui_tx, ctx: cc.egui_ctx.clone() };
        let saved = saved.clone();
        let mut app = Maser::fresh(tx, ui_rx);
        app.panel = saved.panel();
        app.seen = saved.clone(); app.layout = saved;
        app.shot = shot.map(|p| (p, std::time::Instant::now(), wait));
        std::thread::spawn(move || {
            tokio::runtime::Builder::new_multi_thread().enable_all().worker_threads(2).build().unwrap().block_on(backend(rx, ui));
        });
        Ok(Box::new(app))
    })).expect("eframe");
}
