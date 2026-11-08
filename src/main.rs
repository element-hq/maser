#![recursion_limit = "256"]
//! maser: how small can a desktop Matrix client be on matrix-rust-sdk + blenderui?
//!
//! One tokio thread owns the SDK; the UI thread owns the window. They talk
//! through two queues: `Cmd` (UI → SDK) and `UiSender` closures (SDK → UI)
//! that overwrite plain snapshot structs on the view, like laser's JSON
//! snapshots but without the serialisation.

use std::{collections::HashMap, pin::Pin, sync::Arc, time::Duration};

use futures_util::{Stream, StreamExt};

use blenderui::prelude::*;
use matrix_sdk::{
    Client, Room,
    authentication::{
        matrix::MatrixSession,
        oauth::{
            ClientId, ClientRegistrationData, OAuthSession, UserSession,
            registration::{ApplicationType, ClientMetadata, Localized, OAuthGrantType},
        },
    },
    ruma::{OwnedRoomId, events::room::message::RoomMessageEventContent, serde::Raw},
    utils::UrlOrQuery,
};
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
    unread: u64,
    ts: u64,
}

#[derive(Clone, PartialEq)]
struct Item {
    id: String,
    sender: String,
    body: String,
    own: bool,
    local: bool,
}

enum Cmd {
    Login { hs: String, user: String, pass: String },
    /// OIDC (MAS): open the browser, wait for the loopback redirect.
    Oidc { hs: String },
    Open(OwnedRoomId),
    Send(OwnedRoomId, String),
    Paginate(OwnedRoomId),
}

/// What `session.json` holds: homeserver + either auth API's session.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Saved {
    Matrix(MatrixSession),
    OAuth { client_id: String, user: UserSession },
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
}

impl Maser {
    fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }

    fn send_draft(&mut self, cx: &mut Context<Self>) {
        if let (Some(id), false) = (&self.selected, self.draft.trim().is_empty()) {
            let body = std::mem::take(&mut self.draft);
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

    fn main(&mut self, cx: &mut Context<Self>) -> Div {
        let rooms = self.rooms.iter().map(|r| {
            let id = r.id.clone();
            let sel = self.selected.as_ref() == Some(&r.id);
            div().flex().items_center().px_2().py_1().gap_2().cursor_pointer()
                .class(if sel { "bg-zinc-700" } else { "" })
                .child(div().flex_1().truncate().child(r.name.clone()))
                .child(if r.unread > 0 { span().text_size(px(11.0)).child(r.unread.to_string()) } else { span() })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.selected = Some(id.clone());
                    this.items.clear();
                    this.send(Cmd::Open(id.clone()));
                    cx.notify();
                }))
        });
        let items = self.items.iter().map(|i| {
            div().flex().flex_col().px_3().py_1()
                .child(div().text_size(px(11.0)).class(if i.own { "text-sky-400" } else { "text-zinc-400" }).child(i.sender.clone()))
                .child(div().class(if i.local { "text-zinc-500" } else { "" }).child(i.body.clone()))
        });
        let room_name = self.selected.as_ref()
            .and_then(|id| self.rooms.iter().find(|r| &r.id == id))
            .map_or_else(|| "Pick a room".to_owned(), |r| r.name.clone());
        let sel = self.selected.clone();
        div().flex().size_full()
            .child(div().flex().flex_col().w(px(240.0)).h_full().class("overflow-y-auto border-r border-zinc-700").children(rooms))
            .child(div().flex().flex_col().flex_1().h_full()
                .child(div().flex().items_center().h(px(32.0)).px_3().class("border-b border-zinc-700").child(b().child(room_name))
                    .child(div().flex_1())
                    .child(button().child("Older").disabled(sel.is_none()).on_click(cx.listener(|this, _: &ClickEvent, _, _| {
                        if let Some(id) = &this.selected { this.send(Cmd::Paginate(id.clone())); }
                    }))))
                .child(div().flex().flex_col().flex_1().min_h(px(0.0)).class("overflow-y-auto").children(items))
                .child(div().flex().gap_2().p_2()
                    .child(input().id("composer").placeholder("Message…").value(self.draft.clone()).flex_1().disabled(sel.is_none())
                        .on_change(cx.listener(|this, e: &ChangeEvent, _, cx| { this.draft = e.value.clone(); cx.notify(); }))
                        // Return: ../blenderui forwards the kit's submit (after the change above) as a key-down.
                        .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| if e.keystroke.key == "Return" { this.send_draft(cx) })))
                    .child(button().id("send").child("Send").disabled(sel.is_none())
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.send_draft(cx))))))
    }
}

impl Render for Maser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
}

impl Sdk {
    async fn start(client: Client) -> anyhow_lite::Result<Sdk> {
        let sync = SyncService::builder(client.clone()).build().await.map_err(|e| e.to_string())?;
        sync.start().await;
        Ok(Sdk { client, sync, timelines: HashMap::new(), live: None, last_rooms: vec![] })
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

    fn rooms(&self) -> Vec<RoomSummary> {
        let mut rooms: Vec<RoomSummary> = self.client.joined_rooms().into_iter().filter(|r| !r.is_space()).map(|r| {
            let ts: u64 = r.latest_event_timestamp().map(|t| t.0.into()).unwrap_or(0);
            RoomSummary {
                id: r.room_id().to_owned(),
                name: r.cached_display_name().map(|n| n.to_string()).unwrap_or_else(|| r.room_id().to_string()),
                unread: r.num_unread_messages(),
                ts: ts.max(r.recency_stamp().map(u64::from).unwrap_or(0)),
            }
        }).collect();
        rooms.sort_by(|a, b| b.ts.cmp(&a.ts).then_with(|| a.id.cmp(&b.id)));
        rooms
    }

    fn items(&self) -> Vec<Item> {
        let Some((items, _)) = &self.live else { return vec![] };
        items.iter().filter_map(|i| i.as_event()).filter_map(|e| {
            let body = match e.content().as_message() {
                Some(m) => m.body().to_owned(),
                None => e.content().as_unable_to_decrypt().map(|_| "🔒 Unable to decrypt".to_owned())?,
            };
            let sender = match e.sender_profile() {
                TimelineDetails::Ready(p) => p.display_name.clone(),
                _ => None,
            }.unwrap_or_else(|| e.sender().localpart().to_owned());
            Some(Item {
                id: match e.identifier() {
                    TimelineEventItemId::EventId(id) => id.to_string(),
                    TimelineEventItemId::TransactionId(id) => id.to_string(),
                },
                sender, body, own: e.is_own(), local: e.is_local_echo(),
            })
        }).collect()
    }

    fn push_items(&self, ui: &UiSender, view: Entity<Maser>) {
        let items = self.items();
        ui.send(move |cx| { view.update(cx, |m, cx| { m.items = items; cx.notify(); }); });
    }
}

/// Tiny stand-in for anyhow: every error becomes a string for the status line.
mod anyhow_lite {
    pub type Result<T> = std::result::Result<T, String>;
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

    // Restore a saved session.
    if let Ok(bytes) = std::fs::read(&session_file) {
        let restored: anyhow_lite::Result<Sdk> = async {
            let (hs, saved): (String, Saved) = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            let client = build_client(&hs).await?;
            match saved {
                Saved::Matrix(s) => client.restore_session(s).await,
                Saved::OAuth { client_id, user } => client.restore_session(OAuthSession { client_id: ClientId::new(client_id), user }).await,
            }.map_err(|e| e.to_string())?;
            Sdk::start(client).await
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
                        Sdk::start(client).await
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
                        Sdk::start(client).await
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
                    }
                    s.push_items(&ui, view);
                }
                Cmd::Send(id, body) => if let Some(s) = &mut sdk && let Some(tl) = s.timeline(&id).await {
                    let _ = tl.send(RoomMessageEventContent::text_plain(body).into()).await;
                }
                Cmd::Paginate(id) => if let Some(s) = &mut sdk && let Some(tl) = s.timeline(&id).await {
                    let _ = tl.paginate_backwards(50).await;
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
            ..Default::default()
        };
        let win = cx.open_window(opts, |_, cx| cx.new(|_| Maser {
            tx, logged_in: false, status: String::new(), hs: String::new(), user: String::new(), pass: String::new(),
            rooms: vec![], selected: None, items: vec![], draft: String::new(),
        })).unwrap();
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
