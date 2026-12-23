//! The SDK thread's loop: commands from the UI, timeline diffs, the room-list poll.

use super::*;
use matrix_sdk::{deserialized_responses::TimelineEvent, ruma};

/// A timeline item's id from its string: an event id, or a local echo's transaction id.
fn item_id(item: &str) -> TimelineEventItemId {
    match <&ruma::EventId>::try_from(item) {
        Ok(ev) => TimelineEventItemId::EventId(ev.to_owned()),
        Err(_) => TimelineEventItemId::TransactionId(item.into()),
    }
}

/// Text typed in the composer as message content (`/me ` makes an emote): Markdown, sent
/// with its HTML when it has any formatting.
fn text_content(body: &str) -> RoomMessageEventContent {
    // ponytail: the rich composer's message is its plain body, a NUL, and its HTML, in the one
    // string; a `Cmd` of its own if it stays.
    let mut c = match (body.split_once('\0'), body.strip_prefix("/me ")) {
        (Some((plain, html)), _) => RoomMessageEventContent::text_html(plain, html),
        (_, Some(e)) => RoomMessageEventContent::emote_markdown(e),
        _ => RoomMessageEventContent::text_markdown(body),
    };
    // The plain body names a pill by its label, not as the Markdown link it travels as.
    use ruma::events::room::message::MessageType;
    // People named by a pill are mentioned (and so notified).
    let users: Vec<OwnedUserId> = body
        .split("](https://matrix.to/#/")
        .skip(1)
        .filter_map(|s| s.split(')').next()?.parse().ok())
        .collect();
    if !users.is_empty() {
        c = c.add_mentions(ruma::events::Mentions::with_user_ids(users));
    }
    match &mut c.msgtype {
        MessageType::Text(t) => t.body = pill_plain(&t.body),
        MessageType::Emote(t) => t.body = pill_plain(&t.body),
        _ => {}
    }
    c
}

/// Where accounts keep their session and stores: the first in `~/.maser` itself (as when there
/// was only ever one), the others in `~/.maser/accounts/<n>`.
fn slots() -> Vec<std::path::PathBuf> {
    let mut more = files::subdirs(&data_dir().join("accounts"));
    more.sort();
    std::iter::once(data_dir()).chain(more).collect()
}

/// A slot no account is saved in, for a new login.
fn free_slot(accounts: &[Sdk]) -> std::path::PathBuf {
    let free = |d: &std::path::PathBuf| {
        !files::exists(&d.join("session.json")) && !accounts.iter().any(|s| &s.dir == d)
    };
    // (In a browser a signed-out account's stores are deleted only once their last connection
    // closes, which may be after the next login: each login takes a slot that never was.)
    if cfg!(target_arch = "wasm32") {
        let now = crate::SystemTime::now().duration_since(crate::UNIX_EPOCH);
        return data_dir()
            .join("accounts")
            .join(now.map_or(0, |d| d.as_millis()).to_string());
    }
    if free(&data_dir()) {
        return data_dir();
    }
    (1..)
        .map(|n| data_dir().join("accounts").join(n.to_string()))
        .find(free)
        .unwrap()
}

/// Forget an account's session and stores (the layout and other accounts' directories stay).
fn wipe(dir: &std::path::Path) {
    files::clear(dir, "layout"); // (and `dir` once empty: not `~/.maser` itself)
}

fn is(s: &Sdk, user: &OwnedUserId) -> bool {
    s.client.user_id() == Some(&**user)
}

/// Tell the view who is logged in (in order), then fill in each profile.
fn announce(accounts: &[Sdk], ui: &UiSender) {
    let list: Vec<Account> = accounts
        .iter()
        .filter_map(|s| {
            let user = s.client.user_id()?.to_owned();
            Some(Account {
                name: user.localpart().to_owned(),
                avatar: None,
                user,
                hs: s.client.homeserver().to_string(),
                oidc: matches!(s.client.session(), Some(matrix_sdk::AuthSession::OAuth(_))),
                transport: s.transport.config.clone(),
            })
        })
        .collect();
    ui.send(move |m| {
        let list = list
            .into_iter()
            .map(|a| {
                m.accounts
                    .iter()
                    .find(|b| b.user == a.user)
                    .cloned()
                    .unwrap_or(a)
            })
            .collect();
        m.accounts = list;
    });
    for s in accounts {
        let (client, ui, tx) = (s.client.clone(), ui.clone(), s.avatar_tx.clone());
        crate::spawn(async move {
            let (Some(user), Ok(p)) = (
                client.user_id().map(|u| u.to_owned()),
                client.account().fetch_user_profile().await,
            ) else {
                return;
            };
            let (name, avatar) = (
                p.get_static::<ruma::api::client::profile::DisplayName>()
                    .ok()
                    .flatten(),
                p.get_static::<ruma::api::client::profile::AvatarUrl>()
                    .ok()
                    .flatten(),
            );
            // From its own server: the account being acted as may be on one that cannot fetch it.
            if let Some(u) = &avatar {
                crate::sdk::fetch_avatar(client.media(), u.clone(), tx, false);
            }
            ui.send(move |m| {
                if let Some(a) = m.accounts.iter_mut().find(|a| a.user == user) {
                    if let Some(n) = name {
                        a.name = n;
                    }
                    a.avatar = avatar;
                }
            });
        });
    }
}

/// The login form's Cancel: the login in flight gives up.
pub(crate) static LOGIN_CANCEL: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// A login, unless cancelled first.
async fn cancellable(
    login: impl Future<Output = anyhow_lite::Result<Sdk>>,
) -> anyhow_lite::Result<Sdk> {
    tokio::select! {
        r = login => r,
        _ = LOGIN_CANCEL.notified() => Err(tr("Cancelled").to_owned()),
    }
}

/// A login finished: one more account (unless that user already is one).
async fn add(
    r: anyhow_lite::Result<Sdk>,
    dir: &std::path::Path,
    accounts: &mut Vec<Sdk>,
    ui: &UiSender,
) {
    let r = match r {
        Ok(s)
            if accounts
                .iter()
                .any(|a| a.client.user_id() == s.client.user_id()) =>
        {
            let _ = s.client.logout().await;
            let _ = s.sync.stop().await;
            Err(tr("That account is already logged in here").to_owned())
        }
        r => r,
    };
    match r {
        Ok(s) => {
            let user = s.client.user_id().map(|u| u.to_owned());
            accounts.push(s);
            announce(accounts, ui);
            ui.send(move |m| {
                // One just added is the one to look at.
                if let Some(u) = &user {
                    m.solo(u);
                }
                m.logged_in = true;
                m.adding = false;
                m.logging_in = false;
                m.pass.clear();
                m.status.clear();
            });
        }
        Err(e) => {
            wipe(dir);
            ui.send(move |m| (m.status, m.logging_in) = (e, false));
        }
    }
}

pub(crate) async fn backend(mut rx: UnboundedReceiver<Cmd>, ui: UiSender) {
    let set = |ui: &UiSender, f: fn(&mut Maser, String), s: String| {
        ui.send(move |m| {
            f(m, s);
        });
    };
    // Every logged-in account. `cur` is the one commands act as: the view says which with
    // Cmd::As (the identity talking in the open room). `off`: accounts toggled off.
    let mut accounts: Vec<Sdk> = vec![];
    let mut devices: rtc::Devices = Default::default();
    let mut cur = 0usize;
    // The open room as our other accounts have it: what one reads, all have read (it is one row).
    let mut off: Vec<OwnedUserId> = vec![];
    let mut last_rooms: Vec<RoomSummary> = vec![];
    let (avatar_tx, mut avatar_rx) = tokio::sync::mpsc::unbounded_channel();

    // Restore the saved sessions: all at once (each opens its stores, which is most of launch),
    // kept in their order.
    let mut failed = None;
    let restoring: Vec<_> = slots()
        .into_iter()
        .filter_map(|dir| Some((files::read(&dir.join("session.json"))?, dir)))
        .map(|(bytes, dir)| {
            let (avatar_tx, ui) = (avatar_tx.clone(), ui.clone());
            crate::spawn(async move {
                // (How long each part of it takes goes to the log: launch is felt.)
                let (t0, mut t1, mut t2) = (t(), 0.0, 0.0);
                let restored: anyhow_lite::Result<Sdk> = async {
                    let (hs, saved): (String, Saved) =
                        serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
                    let client = build_client(&hs, &dir, true).await?;
                    t1 = t();
                    match saved {
                        Saved::Matrix(s) => client.restore_session(s).await,
                        Saved::OAuth { client_id, user } => {
                            client
                                .restore_session(OAuthSession {
                                    client_id: ClientId::new(client_id),
                                    user,
                                })
                                .await
                        }
                    }
                    .map_err(|e| e.to_string())?;
                    t2 = t();
                    Sdk::start(client, dir.clone(), avatar_tx, ui).await
                }
                .await;
                note(&format!(
                    "launch: {} restored by {:.0} ms: stores {:.0}, session {:.0}, start {:.0}",
                    dir.file_name().unwrap_or_default().to_string_lossy(),
                    t() * 1e3,
                    (t1 - t0) * 1e3,
                    (t2 - t1) * 1e3,
                    (t() - t2) * 1e3
                ));
                restored.map_err(|e| format!("{}: {e}", dir.display()))
            })
        })
        .collect();
    for r in restoring {
        match r.await.unwrap_or_else(|e| Err(e.to_string())) {
            Ok(s) => accounts.push(s),
            Err(e) => {
                eprintln!("maser: restoring {e}");
                failed = Some(e);
            }
        }
    }
    if !accounts.is_empty() {
        announce(&accounts, &ui);
        ui.send(|m| m.logged_in = true);
    } else if let Some(e) = failed {
        set(
            &ui,
            |m, s| {
                m.status = s;
                m.restoring = false;
            },
            tf!("Restore failed: {e}", e),
        );
    }

    update::watch(ui.clone());
    // The timeline is live (Timeline::subscribe diffs); the room list is a 1 s poll + diff.
    let mut tick = crate::interval(Duration::from_secs(1));
    let (mut ticks, mut last_spaces) = (0u32, Vec::<Space>::new());
    let mut last_sections = Vec::<(String, String)>::new();
    // When a message was last sent, until its echo (the next timeline diffs) is in.
    let mut sent: Option<crate::Instant> = None;
    const SLOW: Duration = Duration::from_millis(250);
    loop {
        // The next diffs of the open room's timeline or (true) of the open thread's.
        let diffs = async {
            let Some(s) = accounts.get_mut(cur) else {
                return std::future::pending().await;
            };
            match (s.live.as_mut(), s.thread.as_mut()) {
                (Some((_, a, _)), Some((_, b, _))) => {
                    tokio::select! { d = a.next() => (false, d), d = b.next() => (true, d) }
                }
                (Some((_, a, _)), None) => (false, a.next().await),
                (None, Some((_, b, _))) => (true, b.next().await),
                (None, None) => std::future::pending().await,
            }
        };
        // (What woke the loop is only named inside the macro, and acted on outside it, where
        // rustfmt reaches.)
        enum Wake<I, D> {
            Image(I),
            Diffs(bool, D),
            Cmd(Cmd),
            Tick,
        }
        let wake = tokio::select! {
            Some(i) = avatar_rx.recv() => Wake::Image(i),
            (threaded, Some(diffs)) = diffs => Wake::Diffs(threaded, diffs),
            Some(cmd) = rx.recv() => Wake::Cmd(cmd),
            _ = tick.tick() => Wake::Tick,
        };
        // Everything below runs one at a time: whatever is slow holds up what follows it (a
        // message's own echo among it), so say what was. (A command is named by where it comes
        // in `Cmd`.)
        let (began, what) = (
            crate::Instant::now(),
            match &wake {
                Wake::Image(_) => "image".to_owned(),
                Wake::Diffs(..) => "diffs".to_owned(),
                Wake::Cmd(c) => format!("cmd {:?}", std::mem::discriminant(c)),
                Wake::Tick => "tick".to_owned(),
            },
        );
        if let (Wake::Diffs(..), Some(at)) = (&wake, sent.take())
            && at.elapsed() > SLOW
        {
            note(&format!(
                "slow: echo {} ms after send",
                at.elapsed().as_millis()
            ));
        }
        if matches!(&wake, Wake::Cmd(Cmd::Send(..))) {
            sent = Some(began);
        }
        match wake {
            Wake::Image((key, img)) => {
                ui.send(move |m| {
                    m.images.insert(key, img);
                });
            }
            Wake::Diffs(threaded, diffs) => {
                if let Some(s) = accounts.get_mut(cur)
                    && let Some((items, _, _)) =
                        (if threaded { &mut s.thread } else { &mut s.live })
                {
                    if std::env::var_os("MASER_TRACE").is_some() {
                        eprintln!(
                            "diffs: t {:.3} {}",
                            t(),
                            diffs
                                .iter()
                                .map(|d| match d {
                                    VectorDiff::PushBack { .. } => "push".to_owned(),
                                    VectorDiff::Set { index, .. } => format!("set {index}"),
                                    VectorDiff::Remove { index } => format!("remove {index}"),
                                    VectorDiff::Insert { index, .. } => format!("insert {index}"),
                                    VectorDiff::Reset { values } =>
                                        format!("reset {}", values.len()),
                                    VectorDiff::PushFront { .. } => "pushfront".into(),
                                    VectorDiff::Clear => "clear".into(),
                                    VectorDiff::Append { values } =>
                                        format!("append {}", values.len()),
                                    _ => "other".into(),
                                })
                                .collect::<Vec<_>>()
                                .join(" ")
                        );
                    }
                    for d in diffs {
                        d.apply(items);
                    }
                    if std::env::var_os("MASER_TRACE").is_some() {
                        eprintln!(
                            "items: {}",
                            items
                                .iter()
                                .filter_map(|i| i.as_event())
                                .map(|e| format!(
                                    "{}{}",
                                    if e.is_local_echo() { "L:" } else { "" },
                                    format!("{:?}", e.identifier())
                                ))
                                .collect::<Vec<_>>()
                                .join(" ")
                        );
                    }
                    // (Read receipts are the view's to ask for, Cmd::Seen: only it knows the user
                    // is there.)
                    if threaded {
                        // Its row in the room list has changed: list the room's threads again.
                        if let Some((room, _)) = &s.thread_of {
                            s.listed.remove(room);
                        }
                        s.push_thread_items(&ui);
                    } else {
                        s.push_items(&ui);
                    }
                }
            }
            Wake::Cmd(cmd) => {
                let (cmd, threaded) = match cmd {
                    Cmd::InThread(c) => (*c, true),
                    c => (c, false),
                };
                if let Some(s) = accounts.get_mut(cur) {
                    s.in_thread = threaded;
                }
                match cmd {
                    Cmd::InThread(_) => {}
                    Cmd::Repush => {
                        if let Some(s) = accounts.get_mut(cur) {
                            s.push_items(&ui);
                            s.push_thread_items(&ui);
                        }
                    }
                    // The user is here and has the newest message in front of them: a receipt on
                    // it, as the account talking in the room (no-op when
                    // unchanged; in a thread, a receipt on the thread).
                    Cmd::Seen(id) => {
                        if let Some(s) = accounts.get_mut(cur)
                            && let Some(tl) = s.timeline(&id).await
                        {
                            crate::spawn(async move {
                                use ruma::api::client::receipt::create_receipt::v3::ReceiptType;
                                let _ = tl.mark_as_read(ReceiptType::Read).await;
                                // The read marker too: it is where the "new since you were here"
                                // line goes next time.
                                if !threaded {
                                    let _ = tl.mark_as_read(ReceiptType::FullyRead).await;
                                }
                            });
                        }
                    }
                    Cmd::OpenThread(room, root) => {
                        for s in &mut accounts {
                            (s.thread, s.thread_of) = (None, None);
                        }
                        if let Some(s) = accounts.get_mut(cur)
                            && let Some(root) = root
                            && let Some(r) = s.client.get_room(&room)
                            && let Ok(id) = ruma::OwnedEventId::try_from(root.as_str())
                        {
                            match r
                                .timeline_builder()
                                .with_focus(TimelineFocus::Thread { thread_id: id })
                                .build()
                                .await
                            {
                                Ok(tl) => {
                                    let tl = Arc::new(tl);
                                    let (items, stream) = tl.subscribe().await;
                                    s.thread = Some((items, Box::pin(stream), tl));
                                    s.thread_of = Some((room, root));
                                    s.push_thread_items(&ui);
                                }
                                Err(e) => eprintln!("maser: thread: {e}"),
                            }
                        }
                    }
                    Cmd::Files(room) => {
                        if let Some(s) = accounts.get(cur)
                            && let Some(r) = s.client.get_room(&room)
                        {
                            let (ui, tx) = (ui.clone(), s.avatar_tx.clone());
                            crate::spawn(async move {
                                let files = crate::sdk::list_files(r, ui.clone(), tx).await;
                                ui.send(move |m| {
                                    if m.selected.as_ref() == Some(&room) {
                                        m.files = Some(files);
                                    }
                                });
                            });
                        }
                    }
                    // The room's threads as listed so far (their first page, when none are);
                    // MoreThreads: and the page after. The list is kept while the room's is the
                    // one asked for, so what was paged to stays when the panel is come back to.
                    c @ (Cmd::Threads(_) | Cmd::MoreThreads(_)) => {
                        let more = matches!(c, Cmd::MoreThreads(_));
                        let (Cmd::Threads(room) | Cmd::MoreThreads(room)) = c else {
                            continue;
                        };
                        if let Some(s) = accounts.get_mut(cur)
                            && let Some(r) = s.client.get_room(&room)
                        {
                            let list = match &s.thread_list {
                                Some((id, list)) if *id == room => list.clone(),
                                _ => Arc::new(sdk::ThreadListService::new(r.clone())),
                            };
                            s.thread_list = Some((room.clone(), list.clone()));
                            let ui = ui.clone();
                            crate::spawn(async move {
                                if (more || list.items().is_empty())
                                    && let Err(e) = list.paginate().await
                                {
                                    eprintln!("maser: threads: {e:?}");
                                }
                                let mut rows = thread_rows(&list);
                                thread_unread(&r, &mut rows).await;
                                let end =
                                    sdk::ThreadListPaginationState::Idle { end_reached: true };
                                let left = list.pagination_state() != end;
                                ui.send(move |m| {
                                    if m.selected.as_ref() == Some(&room) {
                                        m.threads_shift = more && m.threads.is_some();
                                        (m.threads, m.threads_more) = (Some(rows), left);
                                        m.threads_asked = false;
                                    }
                                });
                            });
                        }
                    }
                    Cmd::Login {
                        hs,
                        user,
                        pass,
                        transport,
                    } => {
                        let dir = free_slot(&accounts);
                        let r = cancellable(async {
                            let client = if transport.pigeonhole.is_some() {
                                // No homeserver to log in to: a session of our own making, which
                                // the mixnet's group then learns the keys of.
                                let client = build_client(transport::NOWHERE, &dir, true).await?;
                                let s = transport::session(&user)?;
                                client
                                    .restore_session(s.clone())
                                    .await
                                    .map_err(|e| e.to_string())?;
                                save_session(&dir.join("session.json"), &client, Saved::Matrix(s));
                                client
                            } else {
                                let client = build_client(&hs, &dir, false).await?;
                                client
                                    .matrix_auth()
                                    .login_username(&user, &pass)
                                    .initial_device_display_name("maser")
                                    .await
                                    .map_err(|e| e.to_string())?;
                                if let Some(matrix_sdk::AuthSession::Matrix(s)) = client.session() {
                                    let file = dir.join("session.json");
                                    save_session(&file, &client, Saved::Matrix(s));
                                }
                                client
                            };
                            transport.save(&dir);
                            Sdk::start(client, dir.clone(), avatar_tx.clone(), ui.clone()).await
                        })
                        .await;
                        add(r, &dir, &mut accounts, &ui).await;
                    }
                    Cmd::Probe { hs } => {
                        // A throwaway in-memory client: just the auth metadata discovery. (Off this
                        // loop: a server that hangs must not hold up the
                        // login, or its Cancel, behind it.)
                        let ui = ui.clone();
                        crate::spawn(async move {
                            let oidc = match Client::builder()
                                .server_name_or_homeserver_url(&hs)
                                .build()
                                .await
                            {
                                Ok(c) => c.oauth().server_metadata().await.is_ok(),
                                Err(_) => false,
                            };
                            ui.send(move |m| {
                                if m.probed.as_ref().is_some_and(|(h, _)| *h == hs) {
                                    m.probed = Some((hs, Some(oidc)));
                                }
                            });
                        });
                    }
                    Cmd::Oidc { hs, transport } => {
                        let dir = free_slot(&accounts);
                        let r = cancellable(async {
                            let client = build_client(&hs, &dir, false).await?;
                            oidc_login(&client).await?;
                            let s = client
                                .oauth()
                                .full_session()
                                .ok_or("no session after login")?;
                            save_session(
                                &dir.join("session.json"),
                                &client,
                                Saved::OAuth {
                                    client_id: s.client_id.to_string(),
                                    user: s.user,
                                },
                            );
                            transport.save(&dir);
                            Sdk::start(client, dir.clone(), avatar_tx.clone(), ui.clone()).await
                        })
                        .await;
                        add(r, &dir, &mut accounts, &ui).await;
                    }
                    Cmd::Call(id, sfu) => {
                        if let Some(s) = accounts.get_mut(cur) {
                            let encrypted = match s.client.get_room(&id) {
                                Some(r) => {
                                    let cached = r
                                        .latest_encryption_state()
                                        .await
                                        .map(|e| e.is_encrypted())
                                        .unwrap_or(false);
                                    if std::env::var_os("MASER_TRACE").is_some() {
                                        eprintln!(
                                            "call: t {:.3} encryption_state {:?}",
                                            t(),
                                            r.encryption_state()
                                        );
                                    }
                                    // The cached state only refetches while Unknown, so a room
                                    // another client just
                                    // encrypted can still read NotEncrypted: ask the server for the
                                    // state event.
                                    cached || {
                                        use ruma::{
                                            api::client::state::get_state_event_for_key,
                                            events::StateEventType,
                                        };
                                        s.client
                                            .send(get_state_event_for_key::v3::Request::new(
                                                id.clone(),
                                                StateEventType::RoomEncryption,
                                                String::new(),
                                            ))
                                            .await
                                            .is_ok()
                                    }
                                }
                                None => false,
                            };
                            if !encrypted {
                                ui.send(|m| {
                                    m.call = Some(rtc::CallState {
                                        status: tr("Calls need an encrypted room").into(),
                                        ended: true,
                                        ..Default::default()
                                    })
                                });
                            } else {
                                let sfu = crate::env::var("MASER_SFU").unwrap_or(sfu);
                                let ui2 = ui.clone();
                                // Starting a call tells the room (a DM rings); joining one that is
                                // going on is quiet.
                                // (The call library sends nothing either way once someone else is
                                // in.)
                                let room = s.client.get_room(&id);
                                let starting =
                                    !room.as_ref().is_some_and(|r| r.has_active_room_call());
                                let direct = match &room {
                                    Some(r) => r.is_direct().await.unwrap_or(false),
                                    None => false,
                                };
                                let Some(calls) = rtc::calls() else { continue };
                                s.call = Some((calls.join)(rtc::Join {
                                    client: s.client.clone(),
                                    room_id: id.to_string(),
                                    sfu,
                                    direct,
                                    starting,
                                    devices: devices.clone(),
                                    ui: Arc::new(move |up| match up {
                                        rtc::Up::Devices(mics, cams) => {
                                            ui2.send(move |m| m.call_devices = (mics, cams))
                                        }
                                        // (Hung up, the strip is gone: the call's last words do not
                                        // bring it back.)
                                        rtc::Up::State(state) => {
                                            let id = id.clone();
                                            ui2.send(move |m| {
                                                if m.call_room.as_ref() == Some(&id) {
                                                    if state.ended {
                                                        m.call_frames.clear();
                                                    }
                                                    m.call = Some(state);
                                                }
                                            })
                                        }
                                        rtc::Up::Frame(id, Some(img)) => ui2.send(move |m| {
                                            m.call_frames.insert(id, img);
                                        }),
                                        rtc::Up::Frame(id, None) => ui2.send(move |m| {
                                            m.call_frames.remove(&id);
                                        }),
                                    }),
                                }));
                            }
                        }
                    }
                    Cmd::Hangup => {
                        for s in &mut accounts {
                            s.call = None;
                        }
                    }
                    Cmd::Devices(mic, cam) => {
                        devices = (mic, cam);
                        if let Some(c) = accounts.iter().find_map(|s| s.call.as_ref()) {
                            c.set_devices(devices.clone());
                        }
                    }
                    Cmd::Decline(room, event) => {
                        if let Some(r) = accounts.iter().find_map(|s| s.client.get_room(&room))
                            && let Ok(event) = ruma::OwnedEventId::try_from(event)
                        {
                            crate::spawn(async move {
                                let _ = r
                                    .send(ruma::events::rtc::decline::RtcDeclineEventContent::new(
                                        event,
                                    ))
                                    .await;
                            });
                        }
                    }
                    Cmd::As(u) => {
                        if let Some(i) = accounts.iter().position(|s| is(s, &u)) {
                            cur = i;
                        }
                    }
                    Cmd::Off(list) => {
                        off = list;
                        tick.reset_immediately();
                    }
                    Cmd::Manage(u) => {
                        if let Some(s) = accounts.iter().find(|s| is(s, &u)) {
                            let oauth = s.client.oauth();
                            crate::spawn(async move {
                                match oauth
                                    .server_metadata()
                                    .await
                                    .map(|m| m.account_management_uri)
                                {
                                    Ok(Some(url)) => open_external(url.as_str()),
                                    r => eprintln!(
                                        "maser: no account page: {:?}",
                                        r.err().map(|e| e.to_string())
                                    ),
                                }
                            });
                        }
                    }
                    Cmd::Quit(ack) => {
                        for s in &mut accounts {
                            if let Some(c) = s.call.take() {
                                c.hangup().await;
                            }
                        }
                        let _ = ack.send(());
                    }
                    Cmd::Retranslate => {
                        for s in accounts.iter_mut() {
                            s.push_items(&ui);
                            s.push_thread_items(&ui);
                        }
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    Cmd::Report(text) => {
                        let ids = accounts.first().and_then(|s| {
                            Some((
                                s.client.user_id()?.to_string(),
                                s.client.device_id()?.to_string(),
                            ))
                        });
                        let ui = ui.clone();
                        crate::spawn(async move {
                            let sent = crate::report::submit(text, ids).await;
                            ui.send(move |m| match sent {
                                Ok(()) => {
                                    m.report = (String::new(), tr("Report sent. Thank you!").into())
                                }
                                Err(e) => m.report.1 = tf!("Could not send the report ({e})", e),
                            });
                        });
                    }
                    #[cfg(target_arch = "wasm32")]
                    Cmd::Report(_) => {}
                    Cmd::Mute(muted) => {
                        if let Some(c) = accounts.iter().find_map(|s| s.call.as_ref()) {
                            c.set_muted(muted);
                        }
                    }
                    Cmd::Video(muted) => {
                        if let Some(c) = accounts.iter().find_map(|s| s.call.as_ref()) {
                            c.set_video_muted(muted);
                        }
                    }
                    Cmd::Tile(member, w, h) => {
                        if let Some(c) = accounts.iter().find_map(|s| s.call.as_ref()) {
                            c.set_tile(member, w, h);
                        }
                    }
                    Cmd::Open(id) => {
                        // (Traced: a room that stays blank either never got here, or never left.)
                        let trace = crate::env::var_os("MASER_TRACE").is_some();
                        if trace {
                            note(&format!("open: {id}, account {cur} of {}", accounts.len()));
                        }
                        for s in &mut accounts {
                            s.live = None;
                            (s.thread, s.thread_of) = (None, None);
                            if let Some(t) = s.typing.take() {
                                t.abort();
                            }
                        }
                        if let Some(s) = accounts.get_mut(cur) {
                            // The custom emoji this account can use here.
                            // ponytail: read as the room opens; packs changed (or another account
                            // taken up) while it is open show on the next open.
                            // (Off to the side: the room does not wait for its emoji to show.)
                            let (client, id2, ui2) = (s.client.clone(), id.clone(), ui.clone());
                            crate::spawn(async move {
                                let packs = emotes(&client, &id2).await;
                                // (And the emoji it has used lately: read here too, so what
                                // Element used since shows.)
                                let recent = client
                                    .account()
                                    .account_data_raw("io.element.recent_emoji".into())
                                    .await
                                    .ok()
                                    .flatten()
                                    .and_then(|r| {
                                        serde_json::from_str::<serde_json::Value>(r.json().get())
                                            .ok()
                                    })
                                    .map(|v| crate::emoji::recent_parse(&v));
                                ui2.send(move |m| {
                                    if m.selected.as_ref() == Some(&id2) {
                                        m.emotes = packs;
                                        if let Some(r) = recent {
                                            m.recent = r;
                                        }
                                    }
                                });
                            });
                            let t0 = t();
                            // Who is typing, by name, for as long as the room is open (listening
                            // before the room is subscribed to, whose
                            // first response says who is typing now).
                            if let Some(room) = s.client.get_room(&id) {
                                let (guard, mut typing) = room.subscribe_to_typing_notifications();
                                let (ui2, id2, room2) = (ui.clone(), id.clone(), room.clone());
                                s.typing = Some(crate::spawn(async move {
                                    let _guard = guard;
                                    loop {
                                        let users = match typing.recv().await {
                                            Ok(u) => u,
                                            Err(
                                                tokio::sync::broadcast::error::RecvError::Lagged(_),
                                            ) => continue,
                                            Err(_) => break,
                                        };
                                        let mut names = vec![];
                                        for u in users
                                            .iter()
                                            .filter(|u| Some(&***u) != room2.client().user_id())
                                        {
                                            names.push(match room2.get_member_no_sync(u).await {
                                                Ok(Some(m)) => m.name().to_owned(),
                                                _ => u.localpart().to_owned(),
                                            });
                                        }
                                        let id = id2.clone();
                                        ui2.send(move |m| {
                                            if m.selected.as_ref() == Some(&id) {
                                                m.set_typing(names);
                                            }
                                        });
                                    }
                                }));
                            }
                            // Sliding sync sends one event per room until the room is subscribed
                            // to.
                            s.sync
                                .room_list_service()
                                .set_room_subscriptions(&[&id])
                                .await;
                            s.live = None;
                            let t1 = t();
                            if let Some(tl) = s.timeline(&id).await {
                                let t2 = t();
                                let (items, stream) = tl.subscribe().await;
                                static FIRST: std::sync::Once = std::sync::Once::new();
                                FIRST.call_once(|| {
                                    note(&format!(
                                        "launch: room opening: subscription {:.0} ms, timeline \
                                         {:.0}, its items {:.0}",
                                        (t1 - t0) * 1e3,
                                        (t2 - t1) * 1e3,
                                        (t() - t2) * 1e3
                                    ))
                                });
                                if std::env::var_os("MASER_TRACE").is_some() {
                                    for it in items.iter() {
                                        if let Some(e) = it.as_event() {
                                            eprintln!(
                                                "item: t {:.3} {:?} {:?} utd {}",
                                                t(),
                                                e.event_id(),
                                                e.timestamp(),
                                                e.content().as_unable_to_decrypt().is_some()
                                            );
                                        }
                                    }
                                }
                                s.live = Some((items, Box::pin(stream), tl.clone()));
                                // Paginated events only get sender names/avatars once the member
                                // list is known.
                                // (Read from the server, the store's members may have changed
                                // under the list showing: someone who joined in a gap the sync
                                // skipped is no longer "invited".)
                                let (tl, ui, id) = (tl.clone(), ui.clone(), id.clone());
                                crate::spawn(async move {
                                    tl.fetch_members().await;
                                    ui.send(move |m| {
                                        if m.selected.as_ref() == Some(&id) {
                                            m.members_stale = true;
                                        }
                                    });
                                });
                            }
                            if let Some(room) = s.client.get_room(&id) {
                                let topic = room_topic(&room).await;
                                let id2 = id.clone();
                                let can_redact =
                                    match (room.power_levels().await, s.client.user_id()) {
                                        (Ok(p), Some(me)) => p.user_can_redact_event_of_other(me),
                                        _ => false,
                                    };
                                ui.send(move |m| {
                                    if m.selected.as_ref() == Some(&id2) {
                                        m.topic = topic;
                                        m.can_redact = can_redact;
                                    }
                                });
                            }
                            s.push_items(&ui);
                            if trace {
                                note(&format!("open: done, timeline {}", s.live.is_some()));
                            }
                        }
                        // All of it has been sent: the view, which was waiting, can show the room.
                        ui.send(|m| m.opened = true);
                    }
                    Cmd::Send(id, body, reply, into) => {
                        if let Some(s) = accounts.get_mut(cur)
                            && let Some(tl) = s.timeline(&id).await
                        {
                            let (client, translated) = (s.client.clone(), into.is_some());
                            let send = async move {
                                // Into the room's language first, where that is asked for (as it
                                // was written, should that fail).
                                // ponytail: as plain text: a pill or formatting in it goes through
                                // the engine as its Markdown, and may not come out whole.
                                let body = match into {
                                    Some(to) => {
                                        let from = crate::translate::locale();
                                        let asked = vec![body.clone()];
                                        crate::translate::texts(Some(&client), &from, &to, asked)
                                            .await
                                            .pop()
                                            .flatten()
                                            .unwrap_or(body)
                                    }
                                    None => body,
                                };
                                let content = text_content(&body);
                                match reply.and_then(|r| ruma::OwnedEventId::try_from(r).ok()) {
                                    Some(to) => {
                                        if let Err(e) = tl.send_reply(content.into(), to).await {
                                            eprintln!("maser: reply: {e}");
                                        }
                                    }
                                    None => {
                                        let _ = tl.send(content.into()).await;
                                    }
                                }
                            };
                            // (Translating takes a while, the first time a long while: not in
                            // the way of the other commands.)
                            if translated {
                                crate::spawn(send);
                            } else {
                                send.await;
                            }
                        }
                    }
                    Cmd::Edit(room, item, body) => {
                        if let Some(s) = accounts.get_mut(cur)
                            && let Some(tl) = s.timeline(&room).await
                        {
                            if let Err(e) = tl
                                .edit(
                                    &item_id(&item),
                                    matrix_sdk::room::edit::EditedContent::RoomMessage(
                                        text_content(&body).into(),
                                    ),
                                )
                                .await
                            {
                                eprintln!("maser: edit: {e}");
                            }
                        }
                    }
                    Cmd::Update(u) => {
                        let ui = ui.clone();
                        crate::spawn(async move {
                            if let Err(e) = update::apply(u, ui.clone()).await {
                                ui.send(move |m| {
                                    if let Some(u) = &mut m.update {
                                        u.state = Some(Err(e));
                                    }
                                });
                            }
                        });
                    }
                    Cmd::Redact(room, item) => {
                        if let Some(s) = accounts.get_mut(cur)
                            && let Some(tl) = s.timeline(&room).await
                        {
                            if let Err(e) = tl.redact(&item_id(&item), None).await {
                                eprintln!("maser: remove: {e}");
                            }
                        }
                    }
                    Cmd::Translate(jobs, to) => {
                        let client = accounts.get(cur).map(|s| s.client.clone());
                        crate::spawn(crate::translate::run(jobs, to, ui.clone(), client));
                    }
                    Cmd::Retry(room, item) => {
                        if let Some(s) = accounts.get_mut(cur)
                            && let Some(tl) = s.timeline(&room).await
                        {
                            for i in tl.items().await.iter() {
                                if let Some(e) = i.as_event()
                                    && matches!(
                                        e.send_state(),
                                        Some(EventSendState::SendingFailed { .. })
                                    )
                                    && item.as_ref().is_none_or(|id| {
                                        e.transaction_id().is_some_and(|t| t.as_str() == id)
                                    })
                                    && let Some(h) = e.local_echo_send_handle()
                                    && let Err(e) = h.unwedge().await
                                {
                                    eprintln!("maser: retry: {e}");
                                }
                            }
                            // (A failure of the network's stops the room's whole queue, until
                            // told otherwise.)
                            tl.room().send_queue().set_enabled(true);
                        }
                    }
                    // Every version of a message: the original, then its edits in order.
                    Cmd::History(room, event) => {
                        if let Some(s) = accounts.get_mut(cur)
                            && let Some(tl) = s.timeline(&room).await
                            && let Ok(ev) = ruma::OwnedEventId::try_from(event.as_str())
                        {
                            let ui = ui.clone();
                            crate::spawn(async move {
                                let revisions = tl.edit_revisions(&ev).await.unwrap_or_default();
                                let versions: Vec<(u64, String)> = revisions
                                    .into_iter()
                                    .filter_map(|r| {
                                        Some((
                                            r.timestamp.map(|t| t.0.into()).unwrap_or(0),
                                            strip_reply_fallback(r.content.as_message()?.body()),
                                        ))
                                    })
                                    .collect();
                                ui.send(move |m| {
                                    if let Some((id, v)) = &mut m.history
                                        && *id == event
                                    {
                                        *v = Some(versions);
                                    }
                                });
                            });
                        }
                    }
                    Cmd::Rooms(c) => {
                        // A room's own account acts on it: the current one if it is in the room,
                        // else whichever is.
                        let room = c.room();
                        let has =
                            |s: &&Sdk| room.as_ref().is_none_or(|r| s.client.get_room(r).is_some());
                        if let Some(s) = accounts
                            .get(cur)
                            .filter(has)
                            .or_else(|| accounts.iter().find(has))
                            .or(accounts.get(cur))
                        {
                            rooms::run(s.client.clone(), ui.clone(), c);
                        }
                    }
                    Cmd::Sender(room, event) => {
                        if let Some(s) = accounts.get(cur)
                            && let Some(r) = s.client.get_room(&room)
                            && let Ok(ev) = ruma::OwnedEventId::try_from(event.as_str())
                        {
                            let ui = ui.clone();
                            crate::spawn(async move {
                                let Ok(e) = r.event(&ev, None).await else {
                                    return;
                                };
                                let Ok(Some(uid)) =
                                    e.raw().get_field::<ruma::OwnedUserId>("sender")
                                else {
                                    return;
                                };
                                let (name, avatar) = match r.get_member_no_sync(&uid).await {
                                    Ok(Some(m)) => {
                                        (m.name().to_owned(), m.avatar_url().map(|u| u.to_string()))
                                    }
                                    _ => (uid.localpart().to_owned(), None),
                                };
                                ui.send(move |_| {
                                    name_ids([(uid.to_string(), name, avatar)]);
                                    event_senders([(event, uid.to_string())]);
                                });
                            });
                        }
                    }
                    Cmd::Search(q, open, all, seq) => {
                        if let Some(s) = accounts.get(cur) {
                            let (ui, client) = (ui.clone(), s.client.clone());
                            crate::spawn(async move {
                                // The index is fed as events arrive; what the open room's cache
                                // already held is fed to it here
                                // (once is enough: it skips what it has).
                                // ponytail: other rooms' history from before the index existed is
                                // found once they have been opened and searched; walk every room's
                                // cache at start if that is not enough.
                                #[cfg(not(target_arch = "wasm32"))]
                                if let Some(r) = client.get_room(&open)
                                    && let Some(ec) = client.event_cache()
                                    && let Ok((cache, _drop)) = ec.room(&open).await
                                    && let Ok(events) = cache.events().await
                                {
                                    let rules =
                                        r.clone_info().room_version_rules_or_default().redaction;
                                    let _ = client
                                        .search_index()
                                        .lock()
                                        .await
                                        .bulk_handle_timeline_event(
                                            events.into_iter(),
                                            &cache,
                                            &open,
                                            &rules,
                                        )
                                        .await;
                                }
                                let room = (!all).then_some(open);
                                // The best page of results (the index pages on from there; one is
                                // plenty to choose from).
                                // ponytail: no index in a browser (its writer wants threads and
                                // files): the rooms' cached events are scanned for messages with
                                // all of the words, the newest first. No stemming or ranking, edits
                                // match as events of their own, and only what the caches have
                                // loaded is looked at; an index kept in IndexedDB if that falls
                                // short.
                                #[cfg(target_arch = "wasm32")]
                                let found: Vec<(
                                    OwnedRoomId,
                                    TimelineEvent,
                                )> = {
                                    let words: Vec<String> = q
                                        .to_lowercase()
                                        .split_whitespace()
                                        .map(str::to_owned)
                                        .collect();
                                    let rooms = match &room {
                                        Some(r) => client.get_room(r).into_iter().collect(),
                                        None => client.joined_rooms(),
                                    };
                                    let mut found = vec![];
                                    for r in rooms {
                                        let Some(ec) = client.event_cache() else {
                                            continue;
                                        };
                                        let Ok((cache, _drop)) = ec.room(r.room_id()).await else {
                                            continue;
                                        };
                                        for e in cache.events().await.unwrap_or_default() {
                                            let raw = e.raw();
                                            let body = raw
                                                .get_field::<serde_json::Value>("content")
                                                .ok()
                                                .flatten()
                                                .and_then(|c| {
                                                    Some(c.get("body")?.as_str()?.to_lowercase())
                                                });
                                            if raw
                                                .get_field::<String>("type")
                                                .ok()
                                                .flatten()
                                                .as_deref()
                                                == Some("m.room.message")
                                                && !words.is_empty()
                                                && body.is_some_and(|b| {
                                                    words.iter().all(|w| b.contains(w))
                                                })
                                            {
                                                found.push((r.room_id().to_owned(), e));
                                            }
                                        }
                                    }
                                    found.sort_by_key(|(_, e)| std::cmp::Reverse(e.timestamp()));
                                    found.truncate(50);
                                    found
                                };
                                #[cfg(not(target_arch = "wasm32"))]
                                let found: Vec<(
                                    OwnedRoomId,
                                    TimelineEvent,
                                )> = match room.as_ref().map(|r| client.get_room(r)) {
                                    Some(Some(r)) => Box::pin(r.search_messages_events(q))
                                        .next()
                                        .await
                                        .and_then(|p| p.ok())
                                        .unwrap_or_default()
                                        .into_iter()
                                        .map(|e| (r.room_id().to_owned(), e))
                                        .collect(),
                                    Some(None) => vec![],
                                    None => Box::pin(client.search_messages(q).build_events())
                                        .next()
                                        .await
                                        .and_then(|p| p.ok())
                                        .unwrap_or_default(),
                                };
                                // Each with the message before and the one after it, where the
                                // room's cache holds them.
                                // ponytail: neighbours come from what is cached, so a hit deep in
                                // unloaded history shows alone; fetch /context if that matters.
                                let mut hits = vec![];
                                let mut cached: HashMap<OwnedRoomId, Vec<TimelineEvent>> =
                                    HashMap::new();
                                for (room, e) in found {
                                    let Some(r) = client.get_room(&room) else {
                                        continue;
                                    };
                                    if !cached.contains_key(&room) {
                                        let events = match client.event_cache() {
                                            Some(ec) => match ec.room(&room).await {
                                                Ok((cache, _drop)) => {
                                                    cache.events().await.unwrap_or_default()
                                                }
                                                Err(_) => vec![],
                                            },
                                            None => vec![],
                                        };
                                        cached.insert(room.clone(), events);
                                    }
                                    let said = async |e: &TimelineEvent| {
                                        let raw = e.raw();
                                        if raw.get_field::<String>("type").ok().flatten().as_deref()
                                            != Some("m.room.message")
                                        {
                                            return None;
                                        }
                                        let sender = raw
                                            .get_field::<OwnedUserId>("sender")
                                            .ok()
                                            .flatten()?;
                                        let body: String = raw
                                            .get_field::<serde_json::Value>("content")
                                            .ok()
                                            .flatten()
                                            .and_then(|c| {
                                                Some(
                                                    strip_reply_fallback(c.get("body")?.as_str()?)
                                                        .chars()
                                                        .take(600)
                                                        .collect(),
                                                )
                                            })?;
                                        let m = r.get_member_no_sync(&sender).await.ok().flatten();
                                        Some(Said {
                                            who: m.as_ref().map_or_else(
                                                || sender.localpart().to_owned(),
                                                |m| m.name().to_owned(),
                                            ),
                                            avatar: m
                                                .as_ref()
                                                .and_then(|m| m.avatar_url().map(|u| u.to_owned())),
                                            id: sender.to_string(),
                                            body,
                                            ts: raw
                                                .get_field::<u64>("origin_server_ts")
                                                .ok()
                                                .flatten()
                                                .unwrap_or(0),
                                        })
                                    };
                                    let (Some(id), Some(hit)) = (e.event_id(), said(&e).await)
                                    else {
                                        continue;
                                    };
                                    let (mut before, mut after) = (None, None);
                                    let events = &cached[&room];
                                    if let Some(at) = events
                                        .iter()
                                        .position(|x| x.event_id().as_deref() == Some(&*id))
                                    {
                                        for x in events[..at].iter().rev() {
                                            before = said(x).await;
                                            if before.is_some() {
                                                break;
                                            }
                                        }
                                        for x in &events[at + 1..] {
                                            after = said(x).await;
                                            if after.is_some() {
                                                break;
                                            }
                                        }
                                    }
                                    hits.push(SearchHit {
                                        room_name: r
                                            .cached_display_name()
                                            .map(|n| n.to_string())
                                            .unwrap_or_else(|| room.to_string()),
                                        room,
                                        id: id.to_string(),
                                        hit,
                                        before,
                                        after,
                                    });
                                }
                                ui.send(move |m| {
                                    if let Some(s) = &mut m.search
                                        && s.seq == seq
                                    {
                                        (s.hits, s.busy) = (hits, false);
                                    }
                                });
                            });
                        }
                    }
                    Cmd::Source(room, event) => {
                        if let Some(s) = accounts.get_mut(cur)
                            && let Some(r) = s.client.get_room(&room)
                            && let Ok(ev) = ruma::OwnedEventId::try_from(event.as_str())
                        {
                            let (ui, tl) = (ui.clone(), s.timeline(&room).await);
                            crate::spawn(async move {
                                let pretty = |raw: &str| {
                                    serde_json::from_str::<serde_json::Value>(raw)
                                        .ok()
                                        .and_then(|v| serde_json::to_string_pretty(&v).ok())
                                        .unwrap_or_else(|| raw.to_owned())
                                };
                                // An edited message is what its latest edit says: that first.
                                let edit = match &tl {
                                    Some(tl) => tl.item_by_event_id(&ev).await,
                                    None => None,
                                }
                                .and_then(|i| {
                                    Some(tf!(
                                        "Latest edit:\n\n{0}\n\nOriginal:\n\n",
                                        0 = pretty(i.latest_edit_json()?.json().get())
                                    ))
                                })
                                .unwrap_or_default();
                                let show = |json: String| {
                                    let json = format!("{edit}{json}");
                                    let (ui, event) = (ui.clone(), event.clone());
                                    ui.send(move |m| {
                                        if let Some((id, s)) = &mut m.source
                                            && *id == event
                                        {
                                            *s = Some(json);
                                        }
                                    });
                                };
                                // From the event cache (it is on screen, so it is there) before the
                                // server is asked.
                                match r.load_or_fetch_event(&ev, None).await {
                                    // An encrypted event: what we decrypted at once, then what the
                                    // server holds (asked of it: the SDK keeps only the former).
                                    Ok(e) if e.encryption_info().is_some() => {
                                        use ruma::api::client::room::get_room_event::v3::Request;
                                        let clear = tf!(
                                            "Decrypted:\n\n{0}\n\nAs sent (encrypted):\n\n",
                                            0 = pretty(e.raw().json().get())
                                        );
                                        show(format!("{clear}…"));
                                        let sent = match r
                                            .client()
                                            .send(Request::new(r.room_id().to_owned(), ev.clone()))
                                            .await
                                        {
                                            Ok(resp) => pretty(resp.event.json().get()),
                                            Err(e) => tf!("Could not load it: {e}", e),
                                        };
                                        show(format!("{clear}{sent}"));
                                    }
                                    Ok(e) => show(pretty(e.raw().json().get())),
                                    Err(e) => show(tf!("Could not load the event: {e}", e)),
                                }
                            });
                        }
                    }
                    // As new messages of ours: what each says now (its latest edit), without what
                    // it replied to, its thread, its mentions or its reactions. Through the send
                    // queue, so they show as any message being sent does.
                    Cmd::Forward(room, ids, to) => {
                        if let Some(s) = accounts.get_mut(cur)
                            && let Some(tl) = s.timeline(&room).await
                        {
                            let mut said = vec![];
                            for id in ids {
                                if let Ok(ev) = ruma::OwnedEventId::try_from(id)
                                    && let Some(i) = tl.item_by_event_id(&ev).await
                                    && let Some(m) = i.content().as_message()
                                {
                                    said.push(RoomMessageEventContent::new(m.msgtype().clone()));
                                }
                            }
                            for r in to.iter().filter_map(|r| s.client.get_room(r)) {
                                for c in &said {
                                    if let Err(e) = r.send_queue().send(c.clone().into()).await {
                                        eprintln!("maser: forward: {e}");
                                    }
                                }
                            }
                        }
                    }
                    Cmd::Link(room, event) => {
                        if let Some(s) = accounts.get(cur)
                            && let Some(r) = s.client.get_room(&room)
                            && let Ok(ev) = ruma::OwnedEventId::try_from(event)
                        {
                            match r.matrix_event_permalink(ev).await {
                                Ok(uri) => ui.ctx.copy_text(uri.to_string()),
                                Err(e) => eprintln!("maser: link: {e}"),
                            }
                        }
                    }
                    Cmd::Save(source, path) => {
                        if let Some(s) = accounts.get(cur) {
                            let (media, ui) = (s.client.media(), ui.clone());
                            crate::spawn(async move {
                                match download(
                                    &media,
                                    &ui,
                                    &media_key(&source),
                                    source,
                                    MediaFormat::File,
                                )
                                .await
                                {
                                    Ok(bytes) => {
                                        if let Err(e) = crate::files::save(&path, &bytes) {
                                            eprintln!("maser: save {}: {e}", path.display());
                                        }
                                    }
                                    Err(e) => eprintln!("maser: download: {e}"),
                                }
                            });
                        }
                    }
                    Cmd::Attach(id, path, caption) => {
                        if let Some(s) = accounts.get_mut(cur)
                            && let Some(tl) = s.timeline(&id).await
                        {
                            let mime = mime_guess2::from_path(&path).first_or_octet_stream();
                            let mut cfg = matrix_sdk_ui::timeline::AttachmentConfig::default();
                            if !caption.trim().is_empty() {
                                cfg.caption = Some(
                                    ruma::events::room::message::TextMessageEventContent::plain(
                                        caption,
                                    ),
                                );
                            }
                            // Images: a JPEG thumbnail (<= 800 px) and a blurhash of it, both from
                            // a blocking decode.
                            if let Some((info, thumb)) = crate::spawn_blocking({
                                let path = path.clone();
                                move || thumbnail(&path)
                            })
                            .await
                            .ok()
                            .flatten()
                            {
                                cfg.info =
                                    Some(matrix_sdk::attachment::AttachmentInfo::Image(info));
                                cfg.thumbnail = Some(thumb);
                            } else if mime.type_() == mime::VIDEO
                                && let Some((info, thumb)) = crate::spawn_blocking({
                                    let path = path.clone();
                                    move || video_thumbnail(&path)
                                })
                                .await
                                .ok()
                                .flatten()
                            {
                                // Videos: a poster frame as the thumbnail, with size and length.
                                cfg.info =
                                    Some(matrix_sdk::attachment::AttachmentInfo::Video(info));
                                cfg.thumbnail = Some(thumb);
                            } else {
                                // Any other file: its size, for the card receivers draw.
                                let size = crate::files::len(&path)
                                    .and_then(|n| ruma::UInt::try_from(n).ok());
                                cfg.info = Some(matrix_sdk::attachment::AttachmentInfo::File(
                                    matrix_sdk::attachment::BaseFileInfo { size },
                                ));
                            }
                            // Off the loop: reading and storing the file can take a while for a big
                            // photo.
                            let tl = tl.clone();
                            crate::spawn(async move {
                                // (Read here, not by the SDK: in a browser the path is only a
                                // name for bytes we hold.)
                                let Some(bytes) = crate::files::read(&path) else {
                                    return eprintln!(
                                        "maser: attach: cannot read {}",
                                        path.display()
                                    );
                                };
                                let source = matrix_sdk_ui::timeline::AttachmentSource::Data {
                                    bytes,
                                    filename: path
                                        .file_name()
                                        .unwrap_or_default()
                                        .to_string_lossy()
                                        .into_owned(),
                                };
                                let _ =
                                    tl.send_attachment(source, mime, cfg).use_send_queue().await;
                            });
                        }
                    }
                    Cmd::Voice(id, pcm) => {
                        if let Some(s) = accounts.get_mut(cur)
                            && let Some(tl) = s.timeline(&id).await
                        {
                            use matrix_sdk::attachment::{AttachmentInfo, BaseAudioInfo};
                            use matrix_sdk_ui::timeline::{AttachmentConfig, AttachmentSource};
                            let tl = tl.clone();
                            crate::spawn(async move {
                                let wave = voice::waveform(&pcm, voice::BARS);
                                let samples = pcm.len();
                                let Ok(bytes) = voice::to_ogg(pcm).await else {
                                    return crate::note("the voice message did not encode");
                                };
                                let mut cfg = AttachmentConfig::default();
                                cfg.info = Some(AttachmentInfo::Voice(BaseAudioInfo {
                                    duration: Some(Duration::from_millis(samples as u64 / 48)),
                                    size: ruma::UInt::try_from(bytes.len() as u64).ok(),
                                    waveform: Some(wave),
                                }));
                                let source = AttachmentSource::Data {
                                    bytes,
                                    filename: "Voice message.ogg".to_owned(),
                                };
                                let mime = "audio/ogg".parse().unwrap();
                                let _ =
                                    tl.send_attachment(source, mime, cfg).use_send_queue().await;
                            });
                        }
                    }
                    Cmd::FetchVoice(key, source) => {
                        if let Some(s) = accounts.get(cur) {
                            let (media, ui) = (s.client.media(), ui.clone());
                            crate::spawn(async move {
                                let file =
                                    download(&media, &ui, &key, source, MediaFormat::File).await;
                                let pcm = match file {
                                    Ok(bytes) => voice::from_ogg(bytes).await,
                                    Err(e) => Err(e.to_string()),
                                };
                                ui.send(move |m| m.voice_ready(key, pcm));
                            });
                        }
                    }
                    Cmd::Location(id, lat, lon) => {
                        if let Some(s) = accounts.get_mut(cur)
                            && let Some(tl) = s.timeline(&id).await
                        {
                            use ruma::events::room::message::{
                                LocationMessageEventContent, MessageType,
                            };
                            let geo = format!("geo:{lat:.6},{lon:.6}");
                            let _ = tl
                                .send(
                                    RoomMessageEventContent::new(MessageType::Location(
                                        LocationMessageEventContent::new(geo.clone(), geo),
                                    ))
                                    .into(),
                                )
                                .await;
                        }
                    }
                    Cmd::LiveStart(id, ms) => {
                        if let Some(s) = accounts.get(cur)
                            && let (Some(room), Some(user)) =
                                (s.client.get_room(&id), s.client.user_id())
                        {
                            let (ui, user) = (ui.clone(), user.to_owned());
                            crate::spawn(async move {
                                match room.start_live_location_share(ms, None).await {
                                    Ok(r) => ui.send(move |m| {
                                        let event = Some((r.event_id.to_string(), ms));
                                        m.share_changed(id, user, event);
                                    }),
                                    Err(e) => note(&format!("live location: {e}")),
                                }
                            });
                        }
                    }
                    Cmd::Beacon(user, id, lat, lon) => {
                        if let Some(room) = accounts
                            .iter()
                            .find(|s| is(s, &user))
                            .and_then(|s| s.client.get_room(&id))
                        {
                            let ui = ui.clone();
                            crate::spawn(async move {
                                let geo = format!("geo:{lat:.6},{lon:.6}");
                                match room.send_location_beacon(geo).await {
                                    Ok(_) => {}
                                    // (Stopped from elsewhere, or run out: no longer ours.)
                                    Err(matrix_sdk::BeaconError::NotLive) => {
                                        ui.send(move |m| m.share_changed(id, user, None));
                                    }
                                    // (Its start has yet to sync back, or the send failed: again
                                    // shortly.)
                                    Err(e) => {
                                        note(&format!("live location: {e}"));
                                        ui.send(move |m| m.share_retry(&id, &user));
                                    }
                                }
                            });
                        }
                    }
                    // (Awaited here, so that those sent on the way out are done before `Quit`.)
                    Cmd::LiveStop(user, id) => {
                        if let Some(room) = accounts
                            .iter()
                            .find(|s| is(s, &user))
                            .and_then(|s| s.client.get_room(&id))
                            && let Err(e) = room.stop_live_location_share().await
                        {
                            note(&format!("live location: {e}"));
                        }
                    }
                    Cmd::Paginate(id) => {
                        if let Some(s) = accounts.get_mut(cur)
                            && let Some(tl) = s.timeline(&id).await
                        {
                            // Off the loop: a slow page must not hold up diffs and sends (no local
                            // echoes).
                            let (ui, portable) = (ui.clone(), s.client.photon().is_portable());
                            crate::spawn(async move {
                                // An error is not "reached the start": leave at_start false so a
                                // scroll retries.
                                let res = tl.paginate_backwards(40).await;
                                // (Unless there is no server to have more: an invitation's
                                // timeline asks one, and with none would ask at every frame.)
                                let res = match res {
                                    Err(_) if portable => Ok(true),
                                    res => res,
                                };
                                if let Err(e) = &res {
                                    eprintln!("maser: paginate: {e}");
                                }
                                ui.send(move |m| {
                                    m.within(threaded, |m| {
                                        if m.selected.as_ref() == Some(&id) {
                                            m.paginating = false;
                                            m.at_start = res.as_ref().is_ok_and(|&s| s);
                                            // (After an error the timeline does not ask again
                                            // until it is scrolled, or a dead session would loop
                                            // on the server.)
                                            m.page_hold = res.is_err();
                                        }
                                    })
                                });
                            });
                        } else {
                            // No such timeline (not this account's room): nothing is coming, so
                            // stop the spinner.
                            ui.send(move |m| {
                                m.within(threaded, |m| {
                                    if m.selected.as_ref() == Some(&id) {
                                        m.paginating = false;
                                        m.at_start = true;
                                    }
                                })
                            });
                        }
                    }
                    Cmd::React(room, item, key) => {
                        if let Some(s) = accounts.get_mut(cur)
                            && let Some(tl) = s.timeline(&room).await
                        {
                            let _ = tl.toggle_reaction(&item_id(&item), &key).await;
                        }
                    }
                    // Member list: ids only (one cheap store query); rows resolve their profile
                    // as they scroll into view. Sorted by id since names aren't known yet.
                    Cmd::Members(id) => {
                        if let Some(s) = accounts.get_mut(cur) {
                            s.profiled.clear();
                            // asked again as rows show: verification moves on
                            ui.send(|m| m.trust.clear());
                            // Those the store knows of now (with lazy loading: whoever has spoken
                            // lately), the first screenful with their
                            // profiles so the list shows whole; then everyone, once
                            // the server has said (on a task of its own: a server that is down
                            // holds nothing up).
                            let room = s.client.get_room(&id);
                            if let Some(r) = &room
                                && let Ok(p) = r.power_levels().await
                            {
                                let (mut users, rest, id) = (
                                    p.users
                                        .iter()
                                        .map(|(u, l)| (u.to_string(), i64::from(*l)))
                                        .collect::<HashMap<_, _>>(),
                                    i64::from(p.users_default),
                                    id.clone(),
                                );
                                // (A v12 room's creators are above every level, and not in the list
                                // of them.)
                                users.extend(
                                    p.rules
                                        .privileged_creators
                                        .iter()
                                        .flatten()
                                        .map(|u| (u.to_string(), i64::MAX)),
                                );
                                ui.send(move |m| {
                                    if m.selected.as_ref() == Some(&id) {
                                        m.powers = (users, rest);
                                    }
                                });
                            }
                            let members = |ids: Vec<OwnedUserId>| {
                                let mut ids = ids;
                                ids.sort();
                                ids.into_iter()
                                    .map(|u| Member {
                                        name: u.localpart().to_owned(),
                                        id: u.to_string(),
                                        avatar: None,
                                        resolved: false,
                                    })
                                    .collect::<Vec<_>>()
                            };
                            let mut list = members(
                                s.client
                                    .state_store()
                                    .get_user_ids(
                                        &id,
                                        RoomMemberships::JOIN | RoomMemberships::INVITE,
                                    )
                                    .await
                                    .unwrap_or_default(),
                            );
                            let invited = |ids: Vec<OwnedUserId>| {
                                ids.into_iter()
                                    .map(|u| u.to_string())
                                    .collect::<HashSet<_>>()
                            };
                            let pending = invited(
                                s.client
                                    .state_store()
                                    .get_user_ids(&id, RoomMemberships::INVITE)
                                    .await
                                    .unwrap_or_default(),
                            );
                            if let Some(r) = &room {
                                for m in list.iter_mut().take(40) {
                                    let Ok(u) = m.id.parse::<OwnedUserId>() else {
                                        continue;
                                    };
                                    if let Ok(Some(p)) = r.get_member_no_sync(&u).await {
                                        (m.name, m.avatar) = (
                                            p.name().to_owned(),
                                            p.avatar_url().map(|a| a.to_owned()),
                                        );
                                    }
                                    s.fetch_avatar(m.avatar.as_ref());
                                    s.profiled.insert(u);
                                    m.resolved = true;
                                }
                            }
                            let show =
                                move |ui: &UiSender,
                                      id: OwnedRoomId,
                                      mut list: Vec<Member>,
                                      invited: HashSet<String>| {
                                    ui.send(move |m| {
                                        if m.selected.as_ref() == Some(&id) {
                                            name_ids(list.iter().filter(|x| x.resolved).map(|x| {
                                                (
                                                    x.id.clone(),
                                                    x.name.clone(),
                                                    x.avatar.as_ref().map(|u| u.to_string()),
                                                )
                                            }));
                                            // Profiles resolved meanwhile stay (they are not asked
                                            // for twice).
                                            for x in &mut list {
                                                if !x.resolved
                                                    && let Ok(i) = m
                                                        .members
                                                        .binary_search_by(|o| o.id.cmp(&x.id))
                                                    && m.members[i].resolved
                                                {
                                                    *x = m.members[i].clone();
                                                }
                                            }
                                            (m.members, m.invited) = (list, invited);
                                        }
                                    })
                                };
                            show(&ui, id.clone(), list, pending);
                            if let Some(r) = room.filter(|r| !r.are_members_synced()) {
                                let ui = ui.clone();
                                crate::spawn(async move {
                                    if let Err(e) = r.sync_members().await {
                                        eprintln!("maser: members: {e}");
                                        return;
                                    }
                                    let client = r.client();
                                    let store = client.state_store();
                                    show(
                                        &ui,
                                        id,
                                        members(
                                            store
                                                .get_user_ids(
                                                    r.room_id(),
                                                    RoomMemberships::JOIN | RoomMemberships::INVITE,
                                                )
                                                .await
                                                .unwrap_or_default(),
                                        ),
                                        invited(
                                            store
                                                .get_user_ids(r.room_id(), RoomMemberships::INVITE)
                                                .await
                                                .unwrap_or_default(),
                                        ),
                                    );
                                });
                            }
                        }
                    }
                    Cmd::Profile(room, uid) => {
                        if let Some(s) = accounts.get_mut(cur)
                            && s.profiled.insert(uid.clone())
                            && let Some(r) = s.client.get_room(&room)
                        {
                            let (name, avatar) = match r.get_member_no_sync(&uid).await {
                                Ok(Some(m)) => {
                                    (m.name().to_owned(), m.avatar_url().map(|u| u.to_owned()))
                                }
                                _ => (uid.localpart().to_owned(), None),
                            };
                            s.fetch_avatar(avatar.as_ref());
                            let id = uid.to_string();
                            let learn = (
                                id.clone(),
                                name.clone(),
                                avatar.as_ref().map(|u| u.to_string()),
                            );
                            ui.send(move |m| {
                                name_ids([learn]);
                                if m.selected.as_ref() != Some(&room) {
                                    return;
                                }
                                let resolved = Member {
                                    id: id.clone(),
                                    name,
                                    avatar,
                                    resolved: true,
                                };
                                if let Ok(i) = m.members.binary_search_by(|x| x.id.cmp(&id)) {
                                    m.members[i] = resolved.clone();
                                }
                                if matches!(&m.panel, Panel::Member(p) if p.id == id) {
                                    m.panel = Panel::Member(resolved);
                                }
                            });
                        }
                    }
                    Cmd::Typing(room, on) => {
                        if let Some(r) = accounts.get(cur).and_then(|s| s.client.get_room(&room)) {
                            crate::spawn(async move {
                                let _ = r.typing_notice(on).await;
                            });
                        }
                    }
                    // From the crypto store alone (no request): nothing is known of people we share
                    // no encrypted room with.
                    Cmd::Trust(user) => {
                        if let Some(s) = accounts.get(cur) {
                            let e = s.client.encryption();
                            let verified = e
                                .get_user_identity(&user)
                                .await
                                .ok()
                                .flatten()
                                .is_some_and(|i| i.is_verified());
                            let (signed, unverified) = e
                                .get_user_devices(&user)
                                .await
                                .map(|d| {
                                    d.devices()
                                        .map(|d| {
                                            (
                                                d.is_cross_signed_by_owner(),
                                                (
                                                    d.device_id().to_string(),
                                                    d.display_name().unwrap_or_default().to_owned(),
                                                ),
                                            )
                                        })
                                        .partition::<Vec<_>, _>(|d| d.0)
                                })
                                .unwrap_or_default();
                            let [signed, unverified] =
                                [signed, unverified].map(|v| v.into_iter().map(|d| d.1).collect());
                            ui.send(move |m| {
                                m.trust.insert(
                                    user.to_string(),
                                    Some(Trust {
                                        verified,
                                        unverified,
                                        signed,
                                    }),
                                );
                            });
                        }
                    }
                    // ponytail: asked once per room (and again when the member list reloads), not
                    // live as people and devices come and go.
                    Cmd::RoomTrust(room) => {
                        if let Some(s) = accounts.get(cur)
                            && let Some(r) = s.client.get_room(&room)
                        {
                            let (e, ui) = (s.client.encryption(), ui.clone());
                            crate::spawn(async move {
                                if !r
                                    .latest_encryption_state()
                                    .await
                                    .is_ok_and(|s| s.is_encrypted())
                                {
                                    return;
                                }
                                let Ok(members) =
                                    r.members(matrix_sdk::RoomMemberships::JOIN).await
                                else {
                                    return;
                                };
                                let (mut verified, mut unverified) = (true, vec![]);
                                for m in &members {
                                    verified &= e
                                        .get_user_identity(m.user_id())
                                        .await
                                        .ok()
                                        .flatten()
                                        .is_some_and(|i| i.is_verified());
                                    if let Ok(d) = e.get_user_devices(m.user_id()).await {
                                        unverified.extend(
                                            d.devices()
                                                .filter(|d| !d.is_cross_signed_by_owner())
                                                .map(|d| {
                                                    (
                                                        d.device_id().to_string(),
                                                        m.user_id().to_string(),
                                                    )
                                                }),
                                        );
                                    }
                                }
                                ui.send(move |m| {
                                    m.trust.insert(
                                        room.to_string(),
                                        Some(Trust {
                                            verified,
                                            unverified,
                                            signed: vec![],
                                        }),
                                    );
                                });
                            });
                        }
                    }
                    Cmd::Power(room, user) => {
                        if let Some(s) = accounts.get(cur)
                            && let Some(r) = s.client.get_room(&room)
                            && let Some(me) = s.client.user_id().map(|u| u.to_owned())
                        {
                            let ui = ui.clone();
                            crate::spawn(async move {
                                use ruma::events::room::power_levels::UserPowerLevel;
                                let Ok(p) = r.power_levels().await else {
                                    return;
                                };
                                let level = |u: &UserId| match p.for_user(u) {
                                    UserPowerLevel::Int(n) => n.into(),
                                    _ => i64::MAX,
                                };
                                let power = Power {
                                    user: user.to_string(),
                                    level: level(&user),
                                    mine: level(&me),
                                    kick: p.user_can_kick_user(&me, &user),
                                    ban: p.user_can_ban_user(&me, &user),
                                    promote: p.user_can_change_user_power_level(&me, &user),
                                };
                                ui.send(move |m| {
                                    if m.selected.as_ref() == Some(&room) {
                                        m.power = Some(power);
                                    }
                                });
                            });
                        }
                    }
                    Cmd::Anim(key, source, max) => {
                        if let Some(s) = accounts.get(cur) {
                            fetch_anim(s.client.media(), ui.clone(), key, source, max);
                        }
                    }
                    Cmd::Recent(list) => {
                        if let Some(s) = accounts.get(cur) {
                            let account = s.client.account();
                            crate::spawn(async move {
                                let Ok(raw) = serde_json::value::to_raw_value(
                                    &serde_json::json!({ "recent_emoji": list }),
                                ) else {
                                    return;
                                };
                                if let Err(e) = account
                                    .set_account_data_raw(
                                        "io.element.recent_emoji".into(),
                                        ruma::serde::Raw::from_json(raw),
                                    )
                                    .await
                                {
                                    eprintln!("maser: recent emoji: {e}");
                                }
                            });
                        }
                    }
                    Cmd::Emote(uri) => {
                        if let Some(s) = accounts.get_mut(cur) {
                            s.fetch_emote(uri);
                        }
                    }
                    Cmd::Avatar(uri) => {
                        if let Some(s) = accounts.get_mut(cur) {
                            s.fetch_avatar(Some(&uri));
                        }
                    }
                    // ponytail: 4096 cap keeps textures under GPU limits; tile if anyone posts a
                    // 10k panorama.
                    Cmd::Fetch(key, source) => {
                        if let Some(s) = accounts.get_mut(cur) {
                            s.fetch_media(
                                format!("f:{key}"),
                                source,
                                MediaFormat::File,
                                (4096, 4096),
                            );
                        }
                    }
                    Cmd::PlayVideo(key, source, name) => {
                        if let Some(s) = accounts.get(cur) {
                            let (media, ui) = (s.client.media(), ui.clone());
                            crate::spawn(async move {
                                // One file per video (keyed, so same-named ones do not collide),
                                // kept for replays.
                                let name: String = format!(
                                    "{:x}-{name}",
                                    key.bytes().fold(0u64, |h, b| h
                                        .wrapping_mul(31)
                                        .wrapping_add(b.into()))
                                )
                                .chars()
                                .filter(|c| !matches!(c, '/' | '\\'))
                                .collect();
                                // (In a browser the "file" is a blob: URL of the bytes, which the
                                // media store keeps for replays.)
                                #[cfg(target_arch = "wasm32")]
                                let path = {
                                    let _ = name;
                                    match download(&media, &ui, &key, source, MediaFormat::File)
                                        .await
                                        .ok()
                                        .and_then(|bytes| crate::files::blob_url(&bytes))
                                    {
                                        Some(url) => std::path::PathBuf::from(url),
                                        None => return ui.send(|m| m.video = None),
                                    }
                                };
                                #[cfg(not(target_arch = "wasm32"))]
                                let path = std::env::temp_dir().join("maser").join(name);
                                #[cfg(not(target_arch = "wasm32"))]
                                if !path.exists() {
                                    let Ok(bytes) =
                                        download(&media, &ui, &key, source, MediaFormat::File)
                                            .await
                                    else {
                                        return ui.send(|m| m.video = None);
                                    };
                                    let _ = std::fs::create_dir_all(path.parent().unwrap());
                                    if std::fs::write(&path, bytes).is_err() {
                                        return ui.send(|m| m.video = None);
                                    }
                                }
                                ui.send(move |m| m.video_ready(key, path));
                            });
                        }
                    }
                    Cmd::OpenExternal(source, name) => {
                        if let Some(s) = accounts.get(cur) {
                            let (media, ui) = (s.client.media(), ui.clone());
                            crate::spawn(async move {
                                let Ok(bytes) = download(
                                    &media,
                                    &ui,
                                    &media_key(&source),
                                    source,
                                    MediaFormat::File,
                                )
                                .await
                                else {
                                    return;
                                };
                                let name: String =
                                    name.chars().filter(|c| !matches!(c, '/' | '\\')).collect();
                                let path = std::env::temp_dir().join("maser").join(name);
                                let _ = std::fs::create_dir_all(path.parent().unwrap());
                                if std::fs::write(&path, bytes).is_ok() {
                                    open_external(&path.to_string_lossy());
                                }
                            });
                        }
                    }
                    Cmd::Recover(key) => {
                        if let Some(s) = accounts.get(cur) {
                            let (client, ui) = (s.client.clone(), ui.clone());
                            crate::spawn(async move {
                                // (With no homeserver there is no key backup to take up: the
                                // secrets, and our rooms.)
                                let r = match client.photon().is_portable() {
                                    true => transport::recover(&client, &key).await,
                                    false => client
                                        .encryption()
                                        .recovery()
                                        .recover(&key)
                                        .await
                                        .map_err(|e| e.to_string()),
                                };
                                if r.is_ok() {
                                    transport::pin(&client, &key).await;
                                }
                                let v = match r {
                                    Ok(()) => Verify::Done,
                                    Err(e) => Verify::Failed(tf!("Recovery failed: {e}", e)),
                                };
                                ui.send(move |m| m.verify = v);
                            });
                        }
                    }
                    Cmd::Reset(pw) => {
                        if let Some(s) = accounts.get(cur) {
                            let (client, ui) = (s.client.clone(), ui.clone());
                            crate::spawn(async move {
                                use matrix_sdk::encryption::CrossSigningResetAuthType as Auth;
                                let recovery = client.encryption().recovery();
                                // (None: the server wants a password we were not given.)
                                let r: anyhow_lite::Result<Option<String>> = async {
                                    let user = client.user_id().ok_or("not logged in")?.to_owned();
                                    let handle = recovery
                                        .reset_identity()
                                        .await
                                        .map_err(|e| e.to_string())?;
                                    if let Some(handle) = handle {
                                        let auth = match (handle.auth_type(), pw) {
                                            // Approved on the account service's page, which we
                                            // open: the reset waits for it (two minutes).
                                            (Auth::OAuth(o), _) => {
                                                open_external(o.approval_url.as_str());
                                                ui.send(|m| {
                                                    m.verify = Verify::Busy(
                                                        tr("Approve the reset in your browser…")
                                                            .into(),
                                                    )
                                                });
                                                o.as_auth_data()
                                            }
                                            (Auth::Uiaa(u), Some(pw)) => {
                                                u.as_password_auth_data(user.into(), pw)
                                            }
                                            (Auth::Uiaa(_), None) => {
                                                handle.cancel().await;
                                                return Ok(None);
                                            }
                                        };
                                        handle.reset(auth).await.map_err(|e| e.to_string())?;
                                    }
                                    let key = recovery.enable().await.map_err(|e| e.to_string())?;
                                    Ok(Some(key))
                                }
                                .await;
                                if let Ok(Some(key)) = &r {
                                    crate::note(&format!("reset: recovery key {key}"));
                                }
                                let v = match r {
                                    Ok(Some(key)) => Verify::Key(key),
                                    Ok(None) => Verify::Password,
                                    Err(e) => Verify::Failed(tf!("Reset failed: {e}", e)),
                                };
                                ui.send(move |m| m.verify = v);
                            });
                        }
                    }
                    Cmd::Verify => {
                        if let Some(s) = accounts.get(cur) {
                            let (client, ui, slot) = (s.client.clone(), ui.clone(), s.sas.clone());
                            crate::spawn(async move {
                                let r: anyhow_lite::Result<VerificationRequest> = async {
                                    let me = client.user_id().ok_or("not logged in")?;
                                    let id = client
                                        .encryption()
                                        .get_user_identity(me)
                                        .await
                                        .map_err(|e| e.to_string())?;
                                    let id = id
                                        .ok_or(tr("This account has no cross-signing identity \
                                to verify against."))?;
                                    id.request_verification().await.map_err(|e| e.to_string())
                                }
                                .await;
                                if std::env::var_os("MASER_TRACE").is_some() {
                                    eprintln!(
                                        "verify: t {:.3} request {}",
                                        t(),
                                        match &r {
                                            Ok(r) => r.flow_id().to_owned(),
                                            Err(e) => e.clone(),
                                        }
                                    );
                                }
                                match r {
                                    Ok(req) => verify_flow(client.clone(), req, ui, slot).await,
                                    Err(e) => ui.send(move |m| m.verify = Verify::Failed(e)),
                                }
                            });
                        }
                    }
                    Cmd::VerifyUser(user) => {
                        if let Some(s) = accounts.get(cur) {
                            let (client, ui, slot) = (s.client.clone(), ui.clone(), s.sas.clone());
                            crate::spawn(async move {
                                let r: anyhow_lite::Result<VerificationRequest> = async {
                                    let e = client.encryption();
                                    let id = e.request_user_identity(&user).await;
                                    let id = id
                                        .map_err(|e| e.to_string())?
                                        .ok_or(tr("They have not set up verification."))?;
                                    id.request_verification().await.map_err(|e| e.to_string())
                                }
                                .await;
                                match r {
                                    Ok(req) => verify_flow(client.clone(), req, ui, slot).await,
                                    Err(e) => ui.send(move |m| m.verify = Verify::Failed(e)),
                                }
                            });
                        }
                    }
                    Cmd::VerifyAccept => {
                        if let Some(s) = accounts.get(cur)
                            && let Some(req) = s.sas.lock().unwrap().0.clone()
                        {
                            let (client, ui, slot) = (s.client.clone(), ui.clone(), s.sas.clone());
                            crate::spawn(async move {
                                match req.accept().await {
                                    Ok(()) => verify_flow(client.clone(), req, ui, slot).await,
                                    Err(e) => {
                                        ui.send(move |m| m.verify = Verify::Failed(e.to_string()))
                                    }
                                }
                            });
                        }
                    }
                    Cmd::Sas(ok) => {
                        if let Some(s) = accounts.get(cur)
                            && let Some(sas) = s.sas.lock().unwrap().1.clone()
                        {
                            crate::spawn(async move {
                                let r = if ok {
                                    sas.confirm().await
                                } else {
                                    sas.mismatch().await
                                };
                                if std::env::var_os("MASER_TRACE").is_some() {
                                    eprintln!(
                                        "verify: t {:.3} sas confirm {ok} -> {:?}",
                                        t(),
                                        r.err()
                                    );
                                }
                            });
                        }
                    }
                    Cmd::VerifyCancel => {
                        if let Some(s) = accounts.get(cur) {
                            let (req, sas) = std::mem::take(&mut *s.sas.lock().unwrap());
                            crate::spawn(async move {
                                if let Some(sas) = sas {
                                    let _ = sas.cancel().await;
                                } else if let Some(req) = req {
                                    let _ = req.cancel().await;
                                }
                            });
                        }
                    }
                    Cmd::Bootstrap(pw) => {
                        if let Some(s) = accounts.get(cur) {
                            let r: anyhow_lite::Result<String> = async {
                                let enc = s.client.encryption();
                                let user = s.client.user_id().ok_or("not logged in")?.to_owned();
                                if let Err(e) = enc.bootstrap_cross_signing(None).await {
                                    let resp = e.as_uiaa_response().ok_or_else(|| e.to_string())?;
                                    let mut auth = uiaa::Password::new(user.into(), pw);
                                    auth.session = resp.session.clone();
                                    enc.bootstrap_cross_signing(Some(uiaa::AuthData::Password(
                                        auth,
                                    )))
                                    .await
                                    .map_err(|e| e.to_string())?;
                                }
                                enc.recovery().enable().await.map_err(|e| e.to_string())
                            }
                            .await;
                            match r {
                                Ok(key) => crate::note(&format!("recovery key {key}")),
                                Err(e) => crate::note(&format!("bootstrap failed: {e}")),
                            }
                        }
                    }
                    Cmd::SetUp(u) => {
                        if let Some(s) = accounts.iter().find(|s| is(s, &u)) {
                            let (client, ui) = (s.client.clone(), ui.clone());
                            crate::spawn(async move {
                                let r = match client.photon().is_portable() {
                                    true => transport::set_up(&client).await,
                                    false => {
                                        async {
                                            let enc = client.encryption();
                                            enc.bootstrap_cross_signing_if_needed(None)
                                                .await
                                                .map_err(|e| e.to_string())?;
                                            enc.recovery().enable().await.map_err(|e| e.to_string())
                                        }
                                        .await
                                    }
                                };
                                match &r {
                                    Ok(key) => note(&format!("hadron: recovery key {key}")),
                                    Err(e) => note(&format!("hadron: no recovery: {e}")),
                                }
                                ui.send(move |m| {
                                    m.hadron.fresh = Some(u.clone());
                                    m.hadron.keys.insert(u, r);
                                });
                                transport::check(&client, &ui).await;
                            });
                        }
                    }
                    Cmd::Admit(u, code) => {
                        if let Some(s) = accounts.iter().find(|s| is(s, &u)) {
                            let (live, ui) = (s.transport.clone(), ui.clone());
                            crate::spawn(async move {
                                let said = match live.admit(&code).await {
                                    Ok(()) => tr("Admitted: it has a place once the mixnet has \
                                                  carried it there.")
                                    .to_owned(),
                                    Err(e) => e,
                                };
                                ui.send(move |m| m.hadron.admitted = said);
                            });
                        }
                    }
                    Cmd::Contact(u, code) => {
                        if let Some(s) = accounts.iter().find(|s| is(s, &u)) {
                            let (live, ui) = (s.transport.clone(), ui.clone());
                            crate::spawn(async move {
                                let res = live.contact(code.as_deref()).await;
                                match (&res, &code) {
                                    (Ok(c), None) => note(&format!("pigeonhole: contact code {c}")),
                                    (Ok(_), Some(_)) => note("pigeonhole: contact added"),
                                    (Err(e), _) => note(&format!("pigeonhole: contact: {e}")),
                                }
                                ui.send(move |m| match code {
                                    None => drop(m.hadron.codes.insert(u, res)),
                                    Some(_) => {
                                        m.hadron.contacted = match res {
                                            Ok(_) => tr("Added: you can invite each other once \
                                                         the mixnet has carried your keys.")
                                            .to_owned(),
                                            Err(e) => e,
                                        }
                                    }
                                });
                            });
                        }
                    }
                    Cmd::SetHadron(u, on) => {
                        if let Some(s) = accounts.iter_mut().find(|s| is(s, &u)) {
                            s.transport.config.hadron = on;
                            s.transport.config.save(&s.dir);
                            if on {
                                if !s.transport.started {
                                    s.transport.started = true;
                                    transport::start(&s.client, &s.transport.config);
                                }
                                let (client, ui) = (s.client.clone(), ui.clone());
                                crate::spawn(async move { transport::check(&client, &ui).await });
                            } else {
                                ui.send(move |m| drop(m.hadron.unready.remove(&u)));
                            }
                        }
                    }
                    Cmd::TakeUp(u, key) => {
                        if let Some(s) = accounts.iter().find(|s| is(s, &u)) {
                            let (client, ui) = (s.client.clone(), ui.clone());
                            crate::spawn(async move {
                                let r = client.encryption().recovery().recover(&key).await;
                                if r.is_ok() {
                                    transport::pin(&client, &key).await;
                                }
                                let said = match r {
                                    // (Its devices are asked first, for a few seconds.)
                                    Ok(()) => {
                                        tr("Taking up this account's invisible chats…").into()
                                    }
                                    Err(e) => tf!("Recovery failed: {e}", e),
                                };
                                ui.send(move |m| m.hadron.took = said);
                                crate::sleep(Duration::from_secs(15)).await;
                                transport::check(&client, &ui).await;
                            });
                        }
                    }
                    Cmd::SetIroh(u, iroh) => {
                        if let Some(s) = accounts.iter_mut().find(|s| is(s, &u)) {
                            s.transport.config.iroh = iroh;
                            s.transport.config.save(&s.dir);
                        }
                    }
                    Cmd::Logout(u) => {
                        if let Some(i) = accounts.iter().position(|s| is(s, &u)) {
                            let s = accounts.remove(i);
                            s.client.photon().disconnect_portable();
                            let _ = s.client.logout().await;
                            let _ = s.sync.stop().await;
                            cur = 0;
                            // Stores belong to that user: start the next login clean.
                            if !accounts.is_empty() {
                                wipe(&s.dir);
                                announce(&accounts, &ui);
                                tick.reset_immediately();
                                ui.send(move |m| {
                                    // Its verify modal goes with it.
                                    m.unverified.remove(&u);
                                    if m.verify_as.as_ref() == Some(&u) {
                                        (m.verify_as, m.verified, m.verify) =
                                            (None, None, Verify::Idle);
                                        m.recovery_key.clear();
                                    }
                                    if m.acting.as_ref() == Some(&u) {
                                        (m.acting, m.selected) = (None, None);
                                        m.items.clear();
                                    }
                                });
                                continue;
                            }
                            files::remove_all(&data_dir());
                            ui.send(move |m| {
                                let (tx, rx) = (
                                    m.tx.clone(),
                                    std::mem::replace(&mut m.rx, std::sync::mpsc::channel().1),
                                );
                                *m = Maser {
                                    status: tr("Logged out").into(),
                                    ..Maser::fresh(tx, rx)
                                };
                            });
                        }
                    }
                }
            }
            Wake::Tick => {
                // An account waiting for a place in its mixnet group: the code to hand over,
                // when there is one, and when it is in.
                for s in accounts.iter_mut().filter(|s| !s.transport.syncs()) {
                    let now = s.transport.voucher().await.ok();
                    if s.voucher.as_ref() != Some(&now)
                        && let Some(user) = s.client.user_id().map(|u| u.to_owned())
                    {
                        s.voucher = Some(now.clone());
                        match &now {
                            Some(Some(code)) => note(&format!("pigeonhole: voucher {code}")),
                            Some(None) => note("pigeonhole: asking for a place in the group"),
                            None => note("pigeonhole: in the group"),
                        }
                        ui.send(move |m| {
                            match now {
                                Some(code) => m.hadron.vouchers.insert(user, code),
                                None => m.hadron.vouchers.remove(&user),
                            };
                        });
                    }
                }
                if !accounts.is_empty() {
                    // One list from every account that is on; a room several of them are in appears
                    // once.
                    let mut rooms: Vec<RoomSummary> = vec![];
                    let mut at: HashMap<OwnedRoomId, usize> = HashMap::new();
                    // (How long naming senders, listing rooms and their threads took, for the
                    // log.)
                    let mut parts = [Duration::ZERO; 3];
                    for (n, s) in accounts
                        .iter_mut()
                        .enumerate()
                        .filter(|(_, s)| !off.iter().any(|u| is(s, u)))
                    {
                        let t0 = crate::Instant::now();
                        s.name_senders().await;
                        let t1 = crate::Instant::now();
                        let mut list = s.rooms();
                        let t2 = crate::Instant::now();
                        // (Traced: when an invitation, a member or a message got here, for
                        // timing a slow transport.)
                        if std::env::var_os("MASER_TRACE").is_some() {
                            static WAS: std::sync::Mutex<String> =
                                std::sync::Mutex::new(String::new());
                            let now = list
                                .iter()
                                .map(|r| {
                                    format!(
                                        "{} {:?} members {} says {:?}; ",
                                        r.name, r.section, r.members, r.preview
                                    )
                                })
                                .collect::<String>();
                            let mut was = WAS.lock().unwrap();
                            if *was != now {
                                note(&format!("rooms: {now}"));
                                *was = now;
                            }
                        }
                        s.threads(&mut list).await;
                        for (n, d) in [t1 - t0, t2 - t1, t2.elapsed()].into_iter().enumerate() {
                            parts[n] += d;
                        }
                        for r in list {
                            match at.get(&r.id) {
                                Some(&i) => {
                                    let o = &mut rooms[i];
                                    o.who.extend(r.who);
                                    // Unread as the account talking has it (each reads for itself);
                                    // else as the first in the room does.
                                    if n == cur {
                                        (o.unread, o.notifs, o.mentions, o.marked) =
                                            (r.unread, r.notifs, r.mentions, r.marked);
                                    }
                                    // Previewed as the account that has seen the most has it
                                    // (another may lag, or lack the keys).
                                    if r.at > o.at {
                                        (o.preview, o.rich, o.at, o.ts) =
                                            (r.preview, r.rich, r.at, o.ts.max(r.ts));
                                    }
                                }
                                None => {
                                    at.insert(r.id.clone(), rooms.len());
                                    rooms.push(r);
                                }
                            }
                        }
                    }
                    // Rooms with mentions first (within each section), then other missed
                    // notifications, then the latest activity
                    // (`Maser::order_rooms` sorts again, holding the open room where it was).
                    rooms.sort_by(|a, b| {
                        (b.mentions > 0)
                            .cmp(&(a.mentions > 0))
                            .then((b.notifs > 0).cmp(&(a.notifs > 0)))
                            .then(b.ts.cmp(&a.ts))
                            .then_with(|| a.id.cmp(&b.id))
                    });
                    if rooms != last_rooms {
                        if last_rooms.is_empty() {
                            let [names, list, threads] = parts.map(|d| d.as_millis());
                            note(&format!(
                                "launch: {} rooms listed by {:.0} ms: names {names}, rooms \
                                 {list}, threads {threads}",
                                rooms.len(),
                                t() * 1e3
                            ));
                        }
                        last_rooms = rooms.clone();
                        ui.send(move |m| {
                            m.set_rooms(rooms);
                        });
                    }
                    if began.elapsed() > SLOW {
                        let [names, list, threads] = parts.map(|d| d.as_millis());
                        note(&format!(
                            "slow: tick so far {} ms: names {names}, rooms {list}, threads \
                             {threads}, of {} rooms",
                            began.elapsed().as_millis(),
                            last_rooms.len()
                        ));
                    }
                    // ponytail: spaces re-read from the store every 5 s; follow their state events
                    // if that lags or costs.
                    ticks += 1;
                    if ticks % 5 == 1 {
                        let mut spaces: Vec<Space> = vec![];
                        for s in accounts
                            .iter_mut()
                            .filter(|s| !off.iter().any(|u| is(s, u)))
                        {
                            for sp in s.spaces().await {
                                match spaces.iter_mut().find(|x| x.id == sp.id) {
                                    Some(x) => x.who.extend(sp.who),
                                    None => spaces.push(sp),
                                }
                            }
                        }
                        // The room list's custom sections, likewise (each account's, the first's
                        // order first).
                        let mut sections: Vec<(String, String)> = vec![];
                        for s in accounts.iter().filter(|s| !off.iter().any(|u| is(s, u))) {
                            for sec in sdk::sections(&s.client).await {
                                if !sections.iter().any(|(t, _)| *t == sec.0) {
                                    let chats =
                                        sections.iter().position(|(t, _)| t == sdk::SECTION_CHATS);
                                    let custom = sec.0.starts_with(sdk::SECTION_TAG);
                                    sections.insert(
                                        chats.filter(|_| custom).unwrap_or(sections.len()),
                                        sec,
                                    );
                                }
                            }
                        }
                        if sections != last_sections {
                            last_sections = sections.clone();
                            ui.send(move |m| m.sections = sections);
                        }
                        spaces.sort_by_key(|s| s.name.to_lowercase());
                        if spaces != last_spaces {
                            last_spaces = spaces.clone();
                            ui.send(move |m| {
                                name_ids(spaces.iter().map(|s| {
                                    (
                                        s.id.to_string(),
                                        s.name.clone(),
                                        s.avatar.as_ref().map(|u| u.to_string()),
                                    )
                                }));
                                if m.space
                                    .as_ref()
                                    .is_some_and(|id| !spaces.iter().any(|s| &s.id == id))
                                {
                                    m.space = None;
                                }
                                m.spaces = spaces;
                                m.rail_cache = None;
                            });
                        }
                    }
                }
            }
        }
        if began.elapsed() > SLOW {
            note(&format!(
                "slow: {what} took {} ms",
                began.elapsed().as_millis()
            ));
        }
        // (A tick that overran is not followed at once by those it missed: the next is a second
        // from its end, the loop free for the rest in between.)
        if what == "tick" {
            tick.reset();
        }
    }
}
