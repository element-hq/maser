#![recursion_limit = "256"]
//! maser: how small can a desktop Matrix client be on matrix-rust-sdk + blenderui?
//!
//! One tokio thread owns the SDK; the UI thread owns the window. They talk
//! through two queues: `Cmd` (UI → SDK) and `UiSender` closures (SDK → UI)
//! that overwrite plain snapshot structs on the view, like laser's JSON
//! snapshots but without the serialisation.

use std::{collections::{HashMap, HashSet}, pin::Pin, rc::Rc, sync::Arc, time::Duration};

use futures_util::{Stream, StreamExt};

use blenderui::prelude::*;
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
    media::{MediaFormat, MediaRequestParameters, MediaThumbnailSettings},
    ruma::{
        OwnedMxcUri, OwnedRoomId, OwnedUserId, UserId,
        events::{SyncStateEvent, room::{MediaSource, message::RoomMessageEventContent, topic::RoomTopicEventContent}},
        media::Method,
        serde::Raw,
    },
    utils::UrlOrQuery,
};
use matrix_sdk_base::{StateStore, latest_event::LatestEventValue};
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

/// The right panel.
#[derive(Clone, PartialEq)]
enum Panel {
    None,
    Members,
    Member(Member),
}

#[derive(Clone, PartialEq)]
enum Kind {
    /// A message: plain body, and `formatted_body` when it has an HTML one.
    Msg { body: String, html: Option<String> },
    /// A state change, as one line ("alice joined the room").
    State(String),
    /// The SDK's date divider.
    Day,
}

#[derive(Clone, PartialEq)]
struct Item {
    id: String,
    sender_id: String,
    sender: String,
    avatar: Option<OwnedMxcUri>,
    kind: Kind,
    /// (key, count, includes me)
    reactions: Vec<(String, usize, bool)>,
    ts: u64,
    own: bool,
    local: bool,
}

// Compound dark-theme tokens (compound-design-tokens), on Blender's grey canvas.
const TEXT_SECONDARY: u32 = 0xa9b2bc;
const BORDER: u32 = 0x3f4349;
const SELECTED: u32 = 0x4a4d52;
const ACCENT: u32 = 0x0dbd8b;
/// `--cpd-color-bg-decorative-N` / `--cpd-color-text-decorative-N`, N = 1..=6.
const DECORATIVE: [(u32, u32); 6] = [
    (0x002600, 0x56c02c), (0x001b4e, 0x21bacd), (0x37004e, 0xd991de),
    (0x22006a, 0xad9cfe), (0x450018, 0xfe84a2), (0x470000, 0xf6913d),
];

/// Compound's `useIdColorHash`: sum of UTF-16 code units mod 6.
/// Timeline items rendered at first / added per scroll-up; member list row height.
const WINDOW: usize = 100;
const MEMBER_ROW: f32 = 44.0;

/// A Compound avatar: the thumbnail if we have it, else the initial on a decorative colour.
fn avatar_el(avatars: &HashMap<OwnedMxcUri, Arc<blenderui::paint::Image>>, uri: Option<&OwnedMxcUri>, id: &str, name: &str, size: f32) -> Div {
    let d = div().w(px(size)).h(px(size)).flex_shrink_0().rounded_full().overflow_hidden();
    if let Some(pic) = uri.and_then(|u| avatars.get(u)) {
        return d.child(img().image(pic.clone()).w(px(size)).h(px(size)).class("object-cover"));
    }
    let (bg, fg) = decorative(id);
    let initial = name.trim_start_matches(['@', '#', '!']).chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
    d.flex().items_center().justify_center().bg(rgb(bg)).text_color(rgb(fg)).font_weight(FontWeight::SEMIBOLD).text_size(px(size * 0.4)).child(initial)
}

fn decorative(id: &str) -> (u32, u32) {
    DECORATIVE[(id.encode_utf16().map(u32::from).sum::<u32>() % 6) as usize]
}

fn clock(ts: u64) -> String {
    use chrono::TimeZone;
    chrono::Local.timestamp_millis_opt(ts as i64).single().map(|t| t.format("%H:%M").to_string()).unwrap_or_default()
}

enum Cmd {
    Login { hs: String, user: String, pass: String },
    /// OIDC (MAS): open the browser, wait for the loopback redirect.
    Oidc { hs: String },
    Open(OwnedRoomId),
    Send(OwnedRoomId, String),
    Paginate(OwnedRoomId),
    /// Toggle a reaction (key) on a timeline item (event or transaction id).
    React(OwnedRoomId, String, String),
    /// Load the joined member list for the right panel.
    Members(OwnedRoomId),
    /// Fetch one avatar thumbnail (members scrolled into view).
    Avatar(OwnedMxcUri),
    /// Resolve a member row's profile (members scrolled into view).
    Profile(OwnedRoomId, OwnedUserId),
    /// Invalidate the session, wipe the local store, back to the login screen.
    Logout,
}

/// What `session.json` holds: homeserver + either auth API's session.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Saved {
    Matrix(MatrixSession),
    OAuth { client_id: String, user: UserSession },
}

/// A Matrix HTML body as blenderui elements: ruma-html parses and sanitises it
/// (spec tag/attribute allowlist, reply fallback stripped); the UA stylesheet
/// does the rest. Parsed on each render: bodies are short.
impl Maser {
fn rich(&self, html: &str) -> Div {
    use matrix_sdk::ruma::html::{Html, NodeData, NodeRef};
    fn node(me: &Maser, n: NodeRef) -> Option<AnyElement> {
        match n.data() {
            NodeData::Text(t) => {
                // spans don't line-wrap internally here: plain text goes in bare, emoji-bearing text in a span
                let mut parts = me.text(&t.borrow(), 14.0);
                Some(if parts.len() == 1 { parts.remove(0) } else { span().children(parts).into_any_element() })
            }
            NodeData::Element(el) => {
                let attr = |k: &str| el.attrs.borrow().iter().find(|a| &*a.name.local == k).map(|a| a.value.to_string());
                // Div::new wants a 'static tag: the sanitizer's allowlist, or span.
                let tag = match &*el.name.local {
                    "a" => "a", "b" => "b", "strong" => "strong", "i" => "i", "em" => "em", "u" => "u",
                    "s" => "s", "del" => "del", "code" => "code", "pre" => "pre", "br" => "br", "p" => "p",
                    "div" => "div", "blockquote" => "blockquote", "ul" => "ul", "ol" => "ol", "li" => "li",
                    "h1" => "h1", "h2" => "h2", "h3" => "h3", "h4" => "h4", "h5" => "h5", "h6" => "h6",
                    "sup" => "sup", "sub" => "sub", "hr" => "hr", "table" => "table", "thead" => "thead",
                    "tbody" => "tbody", "tr" => "tr", "th" => "th", "td" => "td", "caption" => "caption",
                    "details" => "details", "summary" => "summary",
                    // ponytail: inline images show their alt text; wire mxc fetching if anyone misses them
                    "img" => return Some(format!("[{}]", attr("alt").or_else(|| attr("title")).unwrap_or_else(|| "image".into())).into_any_element()),
                    _ => "span",
                };
                let mut d = Div::new(tag);
                if let Some(href) = attr("href") {
                    d = d.href(href.clone()).cursor_pointer().on_click(move |_, _, _| { let _ = std::process::Command::new("open").arg(&href).spawn(); });
                }
                let style = [attr("data-mx-color").map(|c| format!("color:{c};")), attr("data-mx-bg-color").map(|c| format!("background:{c};"))]
                    .into_iter().flatten().collect::<String>();
                if !style.is_empty() {
                    d = d.attr("style", style);
                }
                for c in n.children() {
                    if let Some(c) = node(me, c) { d = d.child(c); }
                }
                Some(d.into_any_element())
            }
            _ => None,
        }
    }
    let doc = Html::parse(html);
    doc.sanitize();
    let mut root = div().class("break-words");
    for c in doc.children() {
        if let Some(c) = node(self, c) { root = root.child(c); }
    }
    root
}
}

/// Emoji presentation code points (Unicode emoji blocks; symbols with text presentation
/// such as © are deliberately left to the text font).
fn is_emoji(c: char) -> bool {
    matches!(c as u32,
        0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x2B00..=0x2BFF | 0x2300..=0x23FF
        | 0x3030 | 0x303D | 0x3297 | 0x3299 | 0x203C | 0x2049)
}

/// Characters that extend an emoji run: ZWJ, variation selectors, skin tones, keycap, tags.
fn is_emoji_joiner(c: char) -> bool {
    matches!(c as u32, 0x200D | 0xFE0E | 0xFE0F | 0x1F3FB..=0x1F3FF | 0x20E3 | 0xE0020..=0xE007F | 0x23 | 0x2A | 0x30..=0x39)
}

// ---------------------------------------------------------------- view

struct Maser {
    tx: UnboundedSender<Cmd>,
    logged_in: bool,
    status: String,
    hs: String,
    user: String,
    pass: String,
    rooms: Vec<RoomSummary>,
    selected: Option<OwnedRoomId>,
    items: Vec<Item>,
    draft: String,
    /// Decoded avatar thumbnails, filled in by the SDK thread as they arrive.
    avatars: Rc<HashMap<OwnedMxcUri, Arc<blenderui::paint::Image>>>,
    /// Colour emoji bitmaps by (sequence, px): the kit's text engine has no emoji font.
    emoji: std::cell::RefCell<HashMap<(String, u32), Option<Arc<blenderui::paint::Image>>>>,
    /// The open room's topic: plain text and, when it has one, HTML; expanded or clamped.
    topic: Option<(String, Option<String>)>,
    topic_open: bool,
    panel: Panel,
    /// Joined members of the open room, sorted by name (shared with the virtual list's row closure).
    members: Rc<Vec<Member>>,
    /// How many of the newest timeline items are rendered; grows as the user scrolls up.
    shown: usize,
    /// Re-anchor the timeline to its newest message on the next render (room just opened).
    rescroll: bool,
    /// Back-pagination in flight / the room's start was reached.
    paginating: bool,
    at_start: bool,
}

impl Maser {
    fn fresh(tx: UnboundedSender<Cmd>) -> Maser {
        Maser {
            tx, logged_in: false, status: String::new(), hs: String::new(), user: String::new(), pass: String::new(),
            rooms: vec![], selected: None, items: vec![], draft: String::new(), avatars: Default::default(), emoji: Default::default(), topic: None, topic_open: false, panel: Panel::None, members: Default::default(), shown: WINDOW, rescroll: true, paginating: false, at_start: false,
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
        // Keep the rendered window covering what it did: new messages append at the end.
        self.shown += items.len().saturating_sub(self.items.len());
        self.items = items;
        if self.items.iter().filter(|i| matches!(i.kind, Kind::Msg { .. })).count() < 15 {
            self.paginate();
        }
    }

    fn send_draft(&mut self, cx: &mut Context<Self>) {
        if let (Some(id), false) = (&self.selected, self.draft.trim().is_empty()) {
            let body = std::mem::take(&mut self.draft);
            self.rescroll = true;
            self.send(Cmd::Send(id.clone(), body));
            cx.notify();
        }
    }

    fn hs(&self) -> String {
        if self.hs.is_empty() { "matrix.org".into() } else { self.hs.clone() }
    }

    fn password_login(&mut self, cx: &mut Context<Self>) {
        self.status = "Logging in…".into();
        self.send(Cmd::Login { hs: self.hs(), user: self.user.clone(), pass: self.pass.clone() });
        cx.notify();
    }

    fn login(&mut self, cx: &mut Context<Self>) -> Div {
        let field = |id: &'static str, ph: &'static str, val: &str, pw: bool, set: fn(&mut Maser, String)| {
            let mut i = input().id(id).placeholder(ph).value(val.to_owned()).w_full();
            if pw {
                i = i.input_type("password");
            }
            i.on_change(cx.listener(move |this, e: &ChangeEvent, _, cx| {
                set(this, e.value.clone());
                cx.notify();
            }))
        };
        div().flex().flex_col().gap_2().p_4().w(px(320.0))
            .child(h2().m_0().child("maser"))
            .child(field("hs", "Homeserver (matrix.org)", &self.hs, false, |m, v| m.hs = v))
            .child(field("user", "Username", &self.user, false, |m, v| m.user = v))
            .child(field("pass", "Password", &self.pass, true, |m, v| m.pass = v)
                .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| if e.keystroke.key == "Return" { this.password_login(cx) })))
            .child(div().flex().gap_2()
                .child(button().id("login").child("Log in").on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.password_login(cx))))
                .child(button().id("oidc").child("Log in with browser").on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.status = "Continue in your browser…".into();
                    this.send(Cmd::Oidc { hs: this.hs() });
                    cx.notify();
                }))))
            .child(div().text_size(px(12.0)).child(self.status.clone()))
    }

    /// `text` as inline children: plain runs as strings, emoji runs as colour bitmaps
    /// `size` px tall (cached), since the kit's text engine has no emoji font.
    fn text(&self, text: &str, size: f32) -> Vec<AnyElement> {
        // split into (run, is_emoji)
        let mut runs: Vec<(String, bool)> = Vec::new();
        for c in text.chars() {
            // spaces inside an emoji run stay in it: the emoji font spaces them naturally
            let e = match runs.last() {
                Some((_, true)) => is_emoji(c) || is_emoji_joiner(c) || c == ' ',
                _ => is_emoji(c),
            };
            match runs.last_mut() {
                Some((r, k)) if *k == e => r.push(c),
                _ => runs.push((c.to_string(), e)),
            }
        }
        runs.into_iter().map(|(run, is_emoji)| {
            if is_emoji {
                let run = run.trim_end().to_owned(); // the layout drops boundary spaces; mx-1 stands in
                let key = (run.clone(), size as u32);
                let cached = self.emoji.borrow_mut().entry(key).or_insert_with(|| blenderui::paint::Image::emoji(&run, (size * 2.0) as u32).map(Arc::new)).clone();
                if let Some(pic) = cached {
                    let h = size * 1.25;
                    let w = h * pic.width as f32 / pic.height.max(1) as f32;
                    return img().image(pic).h(px(h)).w(px(w)).class("inline-block align-text-bottom mx-1").into_any_element();
                }
            }
            run.into_any_element()
        }).collect()
    }

    fn reactions(&self, i: &Item, cx: &mut Context<Self>) -> Option<Div> {
        if i.reactions.is_empty() { return None; }
        let room = self.selected.clone()?;
        let mut row = div().flex().flex_wrap().gap_1().pt_1();
        for (key, count, mine) in &i.reactions {
            let (room, item, key2) = (room.clone(), i.id.clone(), key.clone());
            let mut chip = div().flex().items_center().gap_1().px_2().rounded_full().cursor_pointer().text_size(px(12.0))
                .bg(rgb(if *mine { 0x1f4a3d } else { SELECTED }))
                .children(self.text(key, 14.0))
                .child(count.to_string())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, _| this.send(Cmd::React(room.clone(), item.clone(), key2.clone()))));
            if *mine { chip = chip.border_1().border_color(rgb(ACCENT)); }
            row = row.child(chip);
        }
        Some(row)
    }

    /// An avatar that opens the member's profile in the right panel when clicked.
    fn member_avatar(&self, m: &Member, size: f32, cx: &mut Context<Self>) -> Div {
        let m = m.clone();
        self.avatar(m.avatar.as_ref(), &m.id, &m.name, size).cursor_pointer()
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| { this.panel = Panel::Member(m.clone()); cx.notify(); }))
    }

    fn right_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        let close = |label: &'static str, cx: &mut Context<Self>, to: Panel| button().child(label)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| { this.panel = to.clone(); cx.notify(); }));
        let panel = div().flex().flex_col().w(px(260.0)).h_full().border_l_1().border_color(rgb(BORDER));
        match &self.panel {
            Panel::None => None,
            Panel::Member(m) => Some(panel
                .child(div().flex().items_center().h(px(48.0)).px_3().gap_2().border_b_1().border_color(rgb(BORDER))
                    .child(close("Back", cx, Panel::Members)).child(div().flex_1()).child(close("Close", cx, Panel::None)))
                .child(div().flex().flex_col().items_center().gap_2().p_4()
                    .child(self.avatar(m.avatar.as_ref(), &m.id, &m.name, 96.0))
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(16.0)).child(m.name.clone()))
                    .child(div().text_size(px(12.0)).text_color(rgb(TEXT_SECONDARY)).class("break-all").child(m.id.clone())))),
            Panel::Members => {
                let (members, avatars, view, tx, room) = (self.members.clone(), self.avatars.clone(), cx.entity(), self.tx.clone(), self.selected.clone());
                let list = uniform_list("members", members.len(), move |range, _, _| {
                    members[range].iter().map(|m| {
                        if let Some(u) = &m.avatar && !avatars.contains_key(u) { let _ = tx.send(Cmd::Avatar(u.clone())); }
                        if !m.resolved && let (Some(room), Ok(uid)) = (&room, <&UserId>::try_from(m.id.as_str())) {
                            let _ = tx.send(Cmd::Profile(room.clone(), uid.to_owned()));
                        }
                        let (m2, view) = (m.clone(), view.clone());
                        div().flex().items_center().gap_2().px_3().h(px(MEMBER_ROW))
                            .child(avatar_el(&avatars, m.avatar.as_ref(), &m.id, &m.name, 32.0).cursor_pointer()
                                .on_click(move |_, _, cx| { view.update(cx, |this, cx| { this.panel = Panel::Member(m2.clone()); cx.notify(); }); }))
                            .child(div().flex().flex_col().flex_1().min_w(px(0.0))
                                .child(div().truncate().text_size(px(14.0)).child(m.name.clone()))
                                .child(div().truncate().text_size(px(11.0)).text_color(rgb(TEXT_SECONDARY)).child(m.id.clone())))
                    }).collect::<Vec<_>>()
                }).item_height(px(MEMBER_ROW)).flex_1().min_h(px(0.0));
                Some(panel
                    .child(div().flex().items_center().h(px(48.0)).px_3().gap_2().border_b_1().border_color(rgb(BORDER))
                        .child(div().font_weight(FontWeight::SEMIBOLD).flex_1().child(format!("Members ({})", self.members.len())))
                        .child(close("Close", cx, Panel::None)))
                    .child(list))
            }
        }
    }

    /// A Compound avatar: the thumbnail if we have it, else the initial on a decorative colour.
    fn avatar(&self, uri: Option<&OwnedMxcUri>, id: &str, name: &str, size: f32) -> Div {
        avatar_el(&self.avatars, uri, id, name, size)
    }

    fn main(&mut self, cx: &mut Context<Self>) -> Div {
        let rooms: Vec<Div> = self.rooms.iter().map(|r| {
            let id = r.id.clone();
            let sel = self.selected.as_ref() == Some(&r.id);
            let mut row = div().flex().items_center().gap_3().px_3().py_2().rounded_lg().cursor_pointer()
                .child(self.avatar(r.avatar.as_ref(), r.id.as_str(), &r.name, 40.0))
                .child(div().flex().flex_col().flex_1().min_w(px(0.0))
                    .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(r.name.clone()))
                    .child(div().truncate().text_size(px(12.0)).text_color(rgb(TEXT_SECONDARY)).child(r.preview.clone().unwrap_or_default())))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.selected = Some(id.clone());
                    this.items.clear();
                    this.topic = None;
                    this.topic_open = false;
                    this.members = Default::default();
                    this.shown = WINDOW;
                    if this.panel != Panel::None { this.panel = Panel::Members; this.send(Cmd::Members(id.clone())); }
                    this.rescroll = true;
                    this.at_start = false;
                    this.paginating = false;
                    this.send(Cmd::Open(id.clone()));
                    cx.notify();
                }));
            if sel {
                row = row.bg(rgb(SELECTED));
            }
            if r.unread > 0 {
                row = row.child(div().px_2().rounded_full().bg(rgb(ACCENT)).text_color(white()).text_size(px(11.0)).font_weight(FontWeight::SEMIBOLD).child(r.unread.to_string()));
            }
            row
        }).collect();
        // Compound groups consecutive messages from one sender within a few minutes, and
        // folds long runs of state changes into one line.
        let system = |text: String| div().px_4().py_1().text_size(px(12.0)).text_color(rgb(TEXT_SECONDARY)).child(text);
        let mut prev: Option<(&str, u64)> = None;
        let mut rows: Vec<Div> = Vec::new();
        let mut run: Vec<&Item> = Vec::new(); // pending consecutive state items
        let flush_run = |run: &mut Vec<&Item>, rows: &mut Vec<Div>| {
            match run.len() {
                0 => {}
                1..=3 => for i in run.iter() { if let Kind::State(t) = &i.kind { rows.push(system(t.clone())); } },
                n => { if let Kind::State(t) = &run[0].kind { rows.push(system(format!("{t}, and {} more changes", n - 1))); } }
            }
            run.clear();
        };
        // Only the newest `shown` items become elements; scrolling up widens the window.
        for i in &self.items[self.items.len().saturating_sub(self.shown)..] {
            if let Kind::State(_) = i.kind {
                run.push(i);
                prev = None;
                continue;
            }
            flush_run(&mut run, &mut rows);
            let Kind::Msg { body, html } = &i.kind else {
                // Kind::Day
                use chrono::TimeZone;
                let day = chrono::Local.timestamp_millis_opt(i.ts as i64).single().map(|t| t.format("%A, %-d %B %Y").to_string()).unwrap_or_default();
                rows.push(div().flex().items_center().gap_3().px_4().py_2()
                    .child(div().flex_1().h(px(1.0)).bg(rgb(BORDER)))
                    .child(div().text_size(px(12.0)).text_color(rgb(TEXT_SECONDARY)).child(day))
                    .child(div().flex_1().h(px(1.0)).bg(rgb(BORDER))));
                prev = None;
                continue;
            };
            let grouped = prev.is_some_and(|(s, t)| s == i.sender_id && i.ts.saturating_sub(t) < 5 * 60_000);
            prev = Some((&i.sender_id, i.ts));
            let body = match html {
                Some(h) => self.rich(h),
                None => div().class("whitespace-pre-wrap break-words").children(self.text(body, 14.0)),
            };
            let body = if i.local { body.text_color(rgb(TEXT_SECONDARY)) } else { body };
            let body = match self.reactions(i, cx) {
                Some(r) => div().child(body).child(r),
                None => body,
            };
            if grouped {
                rows.push(div().flex().gap_3().px_4().child(div().w(px(32.0)).flex_shrink_0()).child(body.flex_1().min_w(px(0.0))));
                continue;
            }
            let who = Member { id: i.sender_id.clone(), name: i.sender.clone(), avatar: i.avatar.clone(), resolved: true };
            rows.push(div().flex().gap_3().px_4().pt_2()
                .child(self.member_avatar(&who, 32.0, cx))
                .child(div().flex().flex_col().flex_1().min_w(px(0.0))
                    .child(div().flex().items_baseline().gap_2()
                        .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(14.0)).child(i.sender.clone()))
                        .child(div().text_size(px(11.0)).text_color(rgb(TEXT_SECONDARY)).child(clock(i.ts))))
                    .child(body)));
        }
        flush_run(&mut run, &mut rows);
        let items = rows;
        let room = self.selected.as_ref().and_then(|id| self.rooms.iter().find(|r| &r.id == id));
        let topic = self.topic.as_ref().filter(|(t, _)| !t.trim().is_empty()).map(|(plain, html)| {
            let body = match html { Some(h) => self.rich(h), None => div().children(self.text(plain, 12.0)) };
            let mut t = div().text_size(px(12.0)).text_color(rgb(TEXT_SECONDARY)).cursor_pointer().child(body)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| { this.topic_open = !this.topic_open; cx.notify(); }));
            if !self.topic_open {
                t = t.max_h(px(3.0 * 14.0)).overflow_hidden(); // 3 lines; click to expand
            }
            t
        });
        let header = match room {
            Some(r) => div().flex().items_center().gap_3()
                .child(self.avatar(r.avatar.as_ref(), r.id.as_str(), &r.name, 32.0))
                .child(div().flex().flex_col().flex_1().min_w(px(0.0))
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(16.0)).truncate().child(r.name.clone()))
                    .children(topic)),
            None => div().text_color(rgb(TEXT_SECONDARY)).child("Pick a room"),
        };
        let members_label = room.map_or_else(|| "Members".to_owned(), |r| format!("Members ({})", r.members));
        let sel = self.selected.clone();
        div().flex().size_full()
            .child(div().flex().flex_col().w(px(300.0)).h_full().px_2().py_2().gap_1().border_r_1().border_color(rgb(BORDER)).class("overflow-y-auto").children(rooms))
            .child(div().flex().flex_col().flex_1().h_full().min_w(px(0.0))
                .child(div().flex().items_center().min_h(px(48.0)).px_4().py_2().gap_3().border_b_1().border_color(rgb(BORDER))
                    .child(header.flex_1().min_w(px(0.0)))
                    .child(button().child(members_label).disabled(sel.is_none()).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(id) = &this.selected {
                            this.panel = if this.panel == Panel::None { this.send(Cmd::Members(id.clone())); Panel::Members } else { Panel::None };
                            cx.notify();
                        }
                    })))
                    .child(if self.paginating { div().text_size(px(12.0)).text_color(rgb(TEXT_SECONDARY)).child("Loading…") } else { div() }))
                .child(div().id("timeline").flex().flex_col().flex_1().min_h(px(0.0)).py_2().class("overflow-y-auto").children(items)
                    .on_scroll_wheel(cx.listener(|this, e: &ScrollWheelEvent, window, cx| {
                        let near_top = window.scroll_state("timeline").is_none_or(|((_, y), _)| y < 400.0);
                        if e.delta > 0.0 && near_top {
                            if this.shown < this.items.len() { this.shown += WINDOW; cx.notify(); } else { this.paginate(); }
                        }
                    })))
                .child(div().flex().gap_2().px_4().py_3().border_t_1().border_color(rgb(BORDER))
                    .child(input().id("composer").placeholder("Message…").value(self.draft.clone()).flex_1().disabled(sel.is_none())
                        .on_change(cx.listener(|this, e: &ChangeEvent, _, cx| { this.draft = e.value.clone(); cx.notify(); }))
                        // Return: ../blenderui forwards the kit's submit (after the change above) as a key-down.
                        .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| if e.keystroke.key == "Return" { this.send_draft(cx) })))
                    .child(button().id("send").child("Send").disabled(sel.is_none())
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.send_draft(cx))))))
            .children(self.right_panel(cx))
    }
}

impl Render for Maser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let room = self.selected.as_ref().and_then(|id| self.rooms.iter().find(|r| &r.id == id));
        window.set_window_title(&room.map_or_else(|| "maser".to_owned(), |r| format!("{} — maser", r.name)));
        if std::mem::take(&mut self.rescroll) {
            window.set_scroll_from_bottom("timeline", 0.0);
        }
        let page = if self.logged_in { self.main(cx) } else { self.login(cx) };
        html().styled().size_full().child(body().m_0().size_full().child(page))
    }
}

// ---------------------------------------------------------------- sdk thread

fn data_dir() -> std::path::PathBuf {
    let d = std::env::home_dir().unwrap_or_default().join(".maser");
    let _ = std::fs::create_dir_all(&d);
    d
}

async fn build_client(hs: &str) -> anyhow_lite::Result<Client> {
    use matrix_sdk::{config::StoreConfig, cross_process_lock::CrossProcessLockConfig};
    // Persist state, crypto and the event cache; media lives in memory (we render none yet).
    let dir = data_dir();
    let state = matrix_sdk_sqlite::SqliteStateStore::open(&dir, None).await.map_err(|e| e.to_string())?;
    let crypto = matrix_sdk_sqlite::SqliteCryptoStore::open(&dir, None).await.map_err(|e| e.to_string())?;
    let events = matrix_sdk_sqlite::SqliteEventCacheStore::open(&dir, None).await.map_err(|e| e.to_string())?;
    Client::builder()
        .server_name_or_homeserver_url(hs)
        .store_config(StoreConfig::new(CrossProcessLockConfig::SingleProcess).state_store(state).crypto_store(crypto).event_cache_store(events))
        .build()
        .await
        .map_err(|e| e.to_string())
}

struct Sdk {
    client: Client,
    sync: SyncService,
    timelines: HashMap<OwnedRoomId, Arc<Timeline>>,
    /// The open room's live timeline: current items + the diff stream feeding them.
    live: Option<(Vector<Arc<TimelineItem>>, Pin<Box<dyn Stream<Item = Vec<VectorDiff<Arc<TimelineItem>>>> + Send>>)>,
    last_rooms: Vec<RoomSummary>,
    /// Avatar URIs already requested (the results go to the view's cache).
    fetched: HashSet<OwnedMxcUri>,
    /// Member rows whose profile has been resolved (reset per member list).
    profiled: HashSet<OwnedUserId>,
    avatar_tx: UnboundedSender<(OwnedMxcUri, Arc<blenderui::paint::Image>)>,
}

impl Sdk {
    async fn start(client: Client, avatar_tx: UnboundedSender<(OwnedMxcUri, Arc<blenderui::paint::Image>)>) -> anyhow_lite::Result<Sdk> {
        let sync = SyncService::builder(client.clone()).build().await.map_err(|e| e.to_string())?;
        sync.start().await;
        Ok(Sdk { client, sync, timelines: HashMap::new(), live: None, last_rooms: vec![], fetched: HashSet::new(), profiled: HashSet::new(), avatar_tx })
    }

    /// Fetch + decode an avatar thumbnail once; the UI gets it through `avatar_tx`.
    fn fetch_avatar(&mut self, uri: Option<&OwnedMxcUri>) {
        let Some(uri) = uri else { return };
        if !self.fetched.insert(uri.clone()) {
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
            if let Some(img) = blenderui::paint::Image::from_rgba(rgba.width(), rgba.height(), &rgba) {
                let _ = tx.send((uri, Arc::new(img)));
            }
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
        use matrix_sdk_ui::timeline::{AnyOtherStateEventContentChange as S, MembershipChange as M, TimelineItemContent as C, VirtualTimelineItem};
        let me = self.client.user_id().map(|u| u.to_owned());
        let Some((items, _)) = &self.live else { return vec![] };
        let out: Vec<Item> = items.iter().filter_map(|i| {
            if let Some(VirtualTimelineItem::DateDivider(ts)) = i.as_virtual() {
                return Some(Item { id: format!("day{}", ts.0), sender_id: String::new(), sender: String::new(), avatar: None, kind: Kind::Day, reactions: vec![], ts: ts.0.into(), own: false, local: false });
            }
            let e = i.as_event()?;
            let profile = match e.sender_profile() { TimelineDetails::Ready(p) => Some(p), _ => None };
            let sender = profile.and_then(|p| p.display_name.clone()).unwrap_or_else(|| e.sender().localpart().to_owned());
            let kind = match e.content() {
                C::MsgLike(_) => match e.content().as_message() {
                    Some(m) => {
                        let formatted = match m.msgtype() {
                            MessageType::Text(t) => t.formatted.as_ref(),
                            MessageType::Notice(t) => t.formatted.as_ref(),
                            MessageType::Emote(t) => t.formatted.as_ref(),
                            _ => None,
                        };
                        Kind::Msg { body: m.body().to_owned(), html: formatted.filter(|f| f.format == MessageFormat::Html).map(|f| f.body.clone()) }
                    }
                    None => Kind::Msg { body: e.content().as_unable_to_decrypt().map(|_| "🔒 Unable to decrypt".to_owned())?, html: None },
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
                kind,
                reactions: e.reactions().iter().map(|(k, by)| (k.clone(), by.len(), me.as_ref().is_some_and(|m| by.contains_key(m)))).collect(),
                ts: e.timestamp().0.into(), own: e.is_own(), local: e.is_local_echo(),
            })
        }).collect();
        for i in &out {
            self.fetch_avatar(i.avatar.as_ref());
        }
        out
    }

    fn push_items(&mut self, ui: &UiSender, view: Entity<Maser>) {
        let items = self.items();
        ui.send(move |cx| { view.update(cx, |m, cx| { m.set_items(items); cx.notify(); }); });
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
    let browser = std::env::var("BROWSER").unwrap_or_else(|_| "open".into()); // BROWSER=true for tests
    let _ = std::process::Command::new(browser).arg(data.url.as_str()).spawn();
    // One HTTP request: "GET /?code=...&state=... HTTP/1.1".
    let (mut sock, _) = listener.accept().await.map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; 8192];
    let n = tokio::io::AsyncReadExt::read(&mut sock, &mut buf).await.map_err(|e| e.to_string())?;
    let path = String::from_utf8_lossy(&buf[..n]).split_whitespace().nth(1).unwrap_or("/").to_owned();
    let _ = tokio::io::AsyncWriteExt::write_all(&mut sock, b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<p>Logged in to maser, you can close this tab.</p>").await;
    let url = redirect.join(&path).map_err(|e| e.to_string())?;
    oauth.finish_login(UrlOrQuery::Url(url)).await.map_err(|e| e.to_string())
}

async fn backend(mut rx: UnboundedReceiver<Cmd>, ui: UiSender, view: Entity<Maser>) {
    let set = |ui: &UiSender, f: fn(&mut Maser, String), s: String| {
        ui.send(move |cx| { view.update(cx, |m, cx| { f(m, s); cx.notify(); }); });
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
            Sdk::start(client, avatar_tx.clone()).await
        }.await;
        match restored {
            Ok(s) => { sdk = Some(s); ui.send(move |cx| { view.update(cx, |m, cx| { m.logged_in = true; cx.notify(); }); }); }
            Err(e) => set(&ui, |m, s| m.status = s, format!("Restore failed: {e}")),
        }
    }

    // The timeline is live (Timeline::subscribe diffs); the room list is a 1 s poll + diff.
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        let diffs = async {
            match sdk.as_mut().and_then(|s| s.live.as_mut()) {
                Some((_, stream)) => stream.next().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            Some((uri, img)) = avatar_rx.recv() => {
                ui.send(move |cx| { view.update(cx, |m, cx| { Rc::make_mut(&mut m.avatars).insert(uri, img); cx.notify(); }); });
            },
            Some(diffs) = diffs => if let Some(s) = &mut sdk && let Some((items, _)) = &mut s.live {
                for d in diffs { d.apply(items); }
                s.push_items(&ui, view);
            },
            Some(cmd) = rx.recv() => match cmd {
                Cmd::Login { hs, user, pass } => {
                    let r: anyhow_lite::Result<Sdk> = async {
                        let client = build_client(&hs).await?;
                        client.matrix_auth().login_username(&user, &pass).initial_device_display_name("maser").await.map_err(|e| e.to_string())?;
                        if let Some(matrix_sdk::AuthSession::Matrix(s)) = client.session() {
                            save_session(&session_file, &client, Saved::Matrix(s));
                        }
                        Sdk::start(client, avatar_tx.clone()).await
                    }.await;
                    match r {
                        Ok(s) => { sdk = Some(s); ui.send(move |cx| { view.update(cx, |m, cx| { m.logged_in = true; m.pass.clear(); cx.notify(); }); }); }
                        Err(e) => set(&ui, |m, s| m.status = s, e),
                    }
                }
                Cmd::Oidc { hs } => {
                    let r: anyhow_lite::Result<Sdk> = async {
                        let client = build_client(&hs).await?;
                        oidc_login(&client).await?;
                        let s = client.oauth().full_session().ok_or("no session after login")?;
                        save_session(&session_file, &client, Saved::OAuth { client_id: s.client_id.to_string(), user: s.user });
                        Sdk::start(client, avatar_tx.clone()).await
                    }.await;
                    match r {
                        Ok(s) => { sdk = Some(s); ui.send(move |cx| { view.update(cx, |m, cx| { m.logged_in = true; cx.notify(); }); }); }
                        Err(e) => set(&ui, |m, s| m.status = s, e),
                    }
                }
                Cmd::Open(id) => if let Some(s) = &mut sdk {
                    // Sliding sync sends one event per room until the room is subscribed to.
                    s.sync.room_list_service().set_room_subscriptions(&[&id]).await;
                    s.live = None;
                    if let Some(tl) = s.timeline(&id).await {
                        let (items, stream) = tl.subscribe().await;
                        s.live = Some((items, Box::pin(stream)));
                        // Paginated events only get sender names/avatars once the member list is known.
                        let tl = tl.clone();
                        tokio::spawn(async move { tl.fetch_members().await });
                    }
                    if let Some(room) = s.client.get_room(&id) {
                        let topic = room_topic(&room).await;
                        let id2 = id.clone();
                        ui.send(move |cx| { view.update(cx, |m, cx| { if m.selected.as_ref() == Some(&id2) { m.topic = topic; } cx.notify(); }); });
                    }
                    s.push_items(&ui, view);
                }
                Cmd::Send(id, body) => if let Some(s) = &mut sdk && let Some(tl) = s.timeline(&id).await {
                    let _ = tl.send(RoomMessageEventContent::text_plain(body).into()).await;
                }
                Cmd::Paginate(id) => if let Some(s) = &mut sdk && let Some(tl) = s.timeline(&id).await {
                    let at_start = tl.paginate_backwards(40).await.unwrap_or(true);
                    ui.send(move |cx| { view.update(cx, |m, cx| {
                        if m.selected.as_ref() == Some(&id) { m.paginating = false; m.at_start = at_start; }
                        cx.notify();
                    }); });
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
                    ui.send(move |cx| { view.update(cx, |m, cx| { if m.selected.as_ref() == Some(&id) { m.members = Rc::new(list); } cx.notify(); }); });
                }
                Cmd::Profile(room, uid) => if let Some(s) = &mut sdk && s.profiled.insert(uid.clone()) && let Some(r) = s.client.get_room(&room) {
                    let (name, avatar) = match r.get_member_no_sync(&uid).await {
                        Ok(Some(m)) => (m.name().to_owned(), m.avatar_url().map(|u| u.to_owned())),
                        _ => (uid.localpart().to_owned(), None),
                    };
                    s.fetch_avatar(avatar.as_ref());
                    let id = uid.to_string();
                    ui.send(move |cx| { view.update(cx, |m, cx| {
                        if m.selected.as_ref() != Some(&room) { return; }
                        let resolved = Member { id: id.clone(), name, avatar, resolved: true };
                        if let Ok(i) = m.members.binary_search_by(|x| x.id.cmp(&id)) { Rc::make_mut(&mut m.members)[i] = resolved.clone(); }
                        if matches!(&m.panel, Panel::Member(p) if p.id == id) { m.panel = Panel::Member(resolved); }
                        cx.notify();
                    }); });
                }
                Cmd::Avatar(uri) => if let Some(s) = &mut sdk { s.fetch_avatar(Some(&uri)); },
                Cmd::Logout => {
                    if let Some(s) = sdk.take() {
                        let _ = s.client.logout().await;
                        let _ = s.sync.stop().await;
                    }
                    // Stores belong to that user: start the next login clean.
                    let _ = std::fs::remove_dir_all(data_dir());
                    ui.send(move |cx| { view.update(cx, |m, cx| {
                        *m = Maser { tx: m.tx.clone(), status: "Logged out".into(), ..Maser::fresh(m.tx.clone()) };
                        cx.notify();
                    }); });
                }
            },
            _ = tick.tick() => if let Some(s) = &mut sdk {
                let rooms = s.rooms();
                if rooms != s.last_rooms {
                    s.last_rooms = rooms.clone();
                    ui.send(move |cx| { view.update(cx, |m, cx| { m.rooms = rooms; cx.notify(); }); });
                }
            },
        }
    }
}

fn main() {
    rustls::crypto::ring::default_provider().install_default().expect("rustls provider");
    // `maser --screenshot out.ppm`: render the window off-screen and exit (UI smoke test).
    let shot = std::env::args().skip_while(|a| a != "--screenshot").nth(1);
    let app = if shot.is_some() { Application::headless() } else { Application::new() };
    app.run(move |cx: &mut App| {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let ui = cx.ui_sender();
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds { origin: point(px(0.0), px(0.0)), size: size(px(900.0), px(600.0)) })),
            titlebar: Some(TitlebarOptions { title: Some("maser".into()), ..Default::default() }),
            ..Default::default()
        };
        // Dock icon (a bare executable has none). The PNG has black corners: key them out.
        if let Ok(icon) = image::load_from_memory(include_bytes!("../assets/icon.png")) {
            let mut rgba = icon.to_rgba8();
            for p in rgba.pixels_mut() {
                if p.0[0] < 24 && p.0[1] < 24 && p.0[2] < 24 { p.0[3] = 0; }
            }
            cx.set_app_icon(rgba.width(), rgba.height(), &rgba);
        }
        let menu_tx = tx.clone();
        cx.add_app_menu_item("Log out", "", move |_| { let _ = menu_tx.send(Cmd::Logout); });
        let win = cx.open_window(opts, |_, cx| cx.new(|_| Maser::fresh(tx))).unwrap();
        let view = win.root();
        std::thread::spawn(move || {
            tokio::runtime::Builder::new_multi_thread().enable_all().worker_threads(2).build().unwrap().block_on(backend(rx, ui, view));
        });
        if let Some(path) = shot {
            // Headless smoke test: `--steps "wait 5;click 120 12;type hi;key Return"`, then draw.
            let steps = std::env::args().skip_while(|a| a != "--steps").nth(1).unwrap_or_default();
            for step in steps.split(';').map(str::trim).filter(|s| !s.is_empty()) {
                let a: Vec<&str> = if step.starts_with("type ") { step.splitn(2, ' ').collect() } else { step.splitn(3, ' ').collect() };
                match a[0] {
                    "wait" => for _ in 0..(a[1].parse::<f64>().unwrap() * 10.0) as u64 { std::thread::sleep(Duration::from_millis(100)); cx.run_pending(); },
                    "click" => cx.simulate_click(win.id, a[1].parse().unwrap(), a[2].parse().unwrap()),
                    "type" => cx.simulate_key(win.id, a[1], ""),
                    "key" => cx.simulate_key(win.id, "", a[1]),
                    "drag" => { let v: Vec<f32> = a[1..].join(" ").split(' ').map(|x| x.parse().unwrap()).collect(); cx.simulate_drag(win.id, (v[0], v[1]), (v[2], v[3])) }
                    "scroll" => { let v = a[1..].join(" "); let v: Vec<&str> = v.split(' ').collect(); cx.simulate_scroll(win.id, v[0].parse().unwrap(), v[1].parse().unwrap(), v[2].parse().unwrap()) }
                    _ => panic!("bad step {step}"),
                }
                cx.draw(win.id);
            }
            let (w, h, px) = cx.draw(win.id);
            let mut out = format!("P6 {w} {h} 255\n").into_bytes();
            out.extend(px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]));
            std::fs::write(path, out).unwrap();
            std::process::exit(0);
        }
    });
}
