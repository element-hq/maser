//! The SDK side's state: client, sync, the open room's timeline and its snapshot for the view.

use super::*;
/// Redactions seen arrive, by the event each removes: who sent it, and the reason it gave.
/// ponytail: grows by one small entry per redaction seen in a run; cap it if that ever matters.
static REDACTIONS: std::sync::Mutex<std::collections::BTreeMap<String, (String, Option<String>)>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Custom room list sections, as Element Web keeps them: a room is in one by a tag of this prefix
/// (in its m.tag), and the sections' names and order are in the account's
/// `im.vector.web.settings`, where the order also places Rooms ("chats") and People.
pub(crate) const SECTION_TAG: &str = "element.io.section.";
pub(crate) const SECTION_CHATS: &str = "chats";
pub(crate) const SECTION_PEOPLE: &str = "im.vector.fake.direct";
const SETTINGS: &str = "im.vector.web.settings";
/// Which custom section each room is tagged into (rooms in none are not here): filled from the
/// store at the start, then kept by the tag events that arrive.
/// ponytail: by room alone, so a room two accounts tag differently is where the last heard says.
pub(crate) static ROOM_SECTIONS: std::sync::Mutex<std::collections::BTreeMap<OwnedRoomId, String>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

fn note_section(room: &matrix_sdk::ruma::RoomId, tags: &matrix_sdk::ruma::events::tag::Tags) {
    let tag = tags
        .keys()
        .map(|t| t.as_ref())
        .find(|t| t.starts_with(SECTION_TAG));
    let mut all = ROOM_SECTIONS.lock().unwrap();
    match tag {
        Some(t) => all.insert(room.to_owned(), t.to_owned()),
        None => all.remove(room),
    };
}

/// The account's sections in the order they are shown, as (tag, name): the custom ones, with
/// Rooms and People (no name) where they come among them.
pub(crate) async fn sections(client: &Client) -> Vec<(String, String)> {
    let settings = client.account().account_data_raw(SETTINGS.into()).await;
    let settings: serde_json::Value = settings
        .ok()
        .flatten()
        .and_then(|r| serde_json::from_str(r.json().get()).ok())
        .unwrap_or_default();
    let name = |tag: &str| {
        let s = settings.get("RoomList.CustomSectionData")?.get(tag)?;
        (tag.starts_with(SECTION_TAG) && s.get("tag")?.as_str()? == tag)
            .then(|| s.get("name")?.as_str().map(str::to_owned))?
    };
    let order = settings.get("RoomList.OrderedCustomSections");
    let mut out: Vec<(String, String)> = order
        .and_then(|o| o.as_array())
        .into_iter()
        .flatten()
        .filter_map(|t| t.as_str())
        .filter_map(|t| match t {
            SECTION_CHATS | SECTION_PEOPLE => Some((t.to_owned(), String::new())),
            t => Some((t.to_owned(), name(t)?)),
        })
        .collect();
    let has = |out: &[(String, String)], t: &str| out.iter().any(|(o, _)| o == t);
    if !has(&out, SECTION_PEOPLE) {
        out.insert(0, (SECTION_PEOPLE.to_owned(), String::new()));
    }
    if !has(&out, SECTION_CHATS) {
        out.push((SECTION_CHATS.to_owned(), String::new()));
    }
    out
}

/// Makes a section of that name (before Rooms, as Element does) and returns its tag.
pub(crate) async fn new_section(client: &Client, name: &str) -> Result<String, String> {
    let err = |e: matrix_sdk::Error| e.to_string();
    let was = client.account().account_data_raw(SETTINGS.into()).await;
    // (The event holds the rest of Element Web's settings too: all of it is written back.)
    let mut settings: serde_json::Value = was
        .map_err(err)?
        .and_then(|r| serde_json::from_str(r.json().get()).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    let tag = format!("{SECTION_TAG}{}", matrix_sdk::ruma::TransactionId::new());
    let mut order: Vec<String> = sections(client).await.into_iter().map(|(t, _)| t).collect();
    let at = order
        .iter()
        .position(|t| t == SECTION_CHATS)
        .unwrap_or(order.len());
    order.insert(at, tag.clone());
    settings["RoomList.OrderedCustomSections"] = serde_json::json!(order);
    if !settings["RoomList.CustomSectionData"].is_object() {
        settings["RoomList.CustomSectionData"] = serde_json::json!({});
    }
    settings["RoomList.CustomSectionData"][&tag] =
        serde_json::json!({ "tag": tag, "name": name, "spaceId": "home-space" });
    let raw = serde_json::value::to_raw_value(&settings).map_err(|e| e.to_string())?;
    client
        .account()
        .set_account_data_raw(
            SETTINGS.into(),
            matrix_sdk::ruma::serde::Raw::from_json(raw),
        )
        .await
        .map_err(err)?;
    Ok(tag)
}

/// Puts the room in that section, or (None) in none. A room is in one of a custom section,
/// Favourites and Low priority (as Element has it): the others' tags come off.
pub(crate) async fn set_section(
    client: &Client,
    room: &matrix_sdk::ruma::RoomId,
    tag: Option<&str>,
) -> Result<(), String> {
    use matrix_sdk::ruma::events::tag::{TagInfo, TagName};
    let r = client.get_room(room).ok_or("no such room")?;
    for old in r
        .tags()
        .await
        .map_err(|e| e.to_string())?
        .unwrap_or_default()
        .into_keys()
    {
        let other = matches!(old, TagName::Favorite | TagName::LowPriority) && tag.is_some();
        if old.as_ref().starts_with(SECTION_TAG) || other {
            r.remove_tag(old).await.map_err(|e| e.to_string())?;
        }
    }
    if let Some(t) = tag {
        r.set_tag(TagName::from(t), TagInfo::new())
            .await
            .map_err(|e| e.to_string())?;
    }
    let mut all = ROOM_SECTIONS.lock().unwrap();
    match tag {
        Some(t) => all.insert(room.to_owned(), t.to_owned()),
        None => all.remove(room),
    };
    Ok(())
}

/// A timeline's changes as they come. (`Send` where the SDK's futures are: not in a browser,
/// which has the one thread.)
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type Diffs = Pin<Box<dyn Stream<Item = Vec<VectorDiff<Arc<TimelineItem>>>> + Send>>;
#[cfg(target_arch = "wasm32")]
pub(crate) type Diffs = Pin<Box<dyn Stream<Item = Vec<VectorDiff<Arc<TimelineItem>>>>>>;

pub(crate) use matrix_sdk_ui::timeline::thread_list_service::{
    ThreadListPaginationState, ThreadListService,
};

/// `known`: `hs` is the homeserver's own address, as a saved session has it (found when it was
/// logged in): it is not looked for again, which is two requests before anything shows, and a
/// launch that fails with no network.
pub(crate) async fn build_client(
    hs: &str,
    dir: &std::path::Path,
    known: bool,
) -> anyhow_lite::Result<Client> {
    // Persist state, crypto, the event cache and media (avatars, thumbnails, originals).
    let dir = dir.to_owned();
    let builder = Client::builder();
    let builder = match known {
        true => builder.homeserver_url(hs),
        false => builder.server_name_or_homeserver_url(hs),
    };
    // An account with no homeserver: what its transport does not answer fails once, at once.
    let builder = match hs.starts_with(transport::NOWHERE) {
        true => builder.request_config(matrix_sdk::config::RequestConfig::new().disable_retry()),
        false => builder,
    };
    #[cfg(not(target_arch = "wasm32"))]
    let builder = {
        use matrix_sdk::{config::StoreConfig, cross_process_lock::CrossProcessLockConfig};
        let _ = std::fs::create_dir_all(&dir);
        // (Opened together: each takes tens of milliseconds, and launch waits for them all.)
        let (media, state, crypto, events) = tokio::try_join!(
            matrix_sdk_sqlite::SqliteMediaStore::open(&dir, None),
            matrix_sdk_sqlite::SqliteStateStore::open(&dir, None),
            matrix_sdk_sqlite::SqliteCryptoStore::open(&dir, None),
            matrix_sdk_sqlite::SqliteEventCacheStore::open(&dir, None),
        )
        .map_err(|e| e.to_string())?;
        builder
            .store_config(
                StoreConfig::new(CrossProcessLockConfig::SingleProcess)
                    .state_store(state)
                    .crypto_store(crypto)
                    .event_cache_store(events)
                    .media_store(media),
            )
            // Message search: an index of each room's events as the event cache receives them,
            // kept beside the stores (as they are, unencrypted).
            .search_index_store(
                matrix_sdk::search_index::SearchIndexStoreKind::UnencryptedDirectory(
                    dir.join("search"),
                ),
            )
    };
    // In a browser: the same four stores as IndexedDB databases named for the account's slot.
    // (No search index there: it is files. A search scans the event cache instead.)
    #[cfg(target_arch = "wasm32")]
    let builder = builder.indexeddb_store(&dir.to_string_lossy(), None);
    let client = builder
        // OAuth (MAS) access tokens are short-lived: refresh them, and persist the new ones.
        .handle_refresh_tokens()
        // Threads are timelines of their own: replies stay out of the room's, and are read apart.
        .with_threading_support(matrix_sdk::ThreadingSupport::Enabled {
            with_subscriptions: false,
        })
        // Unread counts are counted from our read receipt's event: a room that synced with a gap
        // (only its latest event) is paged back to it in the background, or its badge would
        // count only what the sync happened to carry.
        .with_enable_automatic_back_pagination(true)
        // Default is Manual: UTDs would never ask the key backup. Fetch a key per failed
        // decryption.
        .with_encryption_settings(matrix_sdk::encryption::EncryptionSettings {
            backup_download_strategy:
                matrix_sdk::encryption::BackupDownloadStrategy::AfterDecryptionFailure,
            ..Default::default()
        })
        .build()
        .await
        // (The SDK's error is its first attempt's, the .well-known lookup, though the name was
        // then tried as the homeserver's own address too: say that it is neither.)
        .map_err(|e| tf!("No homeserver found at {hs} ({e})", hs, e))?;
    let (c, mut changes) = (client.clone(), client.subscribe_to_session_changes());
    crate::spawn(async move {
        while let Ok(change) = changes.recv().await {
            match (change, c.session()) {
                (
                    matrix_sdk::SessionChange::TokensRefreshed,
                    Some(matrix_sdk::AuthSession::OAuth(s)),
                ) => save_session(
                    &dir.join("session.json"),
                    &c,
                    Saved::OAuth {
                        client_id: s.client_id.to_string(),
                        user: s.user,
                    },
                ),
                (
                    matrix_sdk::SessionChange::TokensRefreshed,
                    Some(matrix_sdk::AuthSession::Matrix(s)),
                ) => save_session(&dir.join("session.json"), &c, Saved::Matrix(s)),
                (matrix_sdk::SessionChange::UnknownToken { .. }, _) => {
                    eprintln!("maser: session invalid; log out and in again")
                }
                _ => {}
            }
        }
    });
    Ok(client)
}

pub(crate) struct Sdk {
    pub(crate) client: Client,
    pub(crate) sync: Arc<SyncService>,
    /// What carries its hadron rooms, as connected.
    pub(crate) transport: transport::Live,
    /// What the view was last told of our wait for a place in a mixnet group.
    pub(crate) voucher: Option<Option<Option<String>>>,
    pub(crate) timelines: HashMap<OwnedRoomId, Arc<Timeline>>,
    /// The open room's live timeline: current items + the diff stream feeding them.
    pub(crate) live: Option<(Vector<Arc<TimelineItem>>, Diffs, Arc<Timeline>)>,
    /// Replied-to events we've asked the timeline to fetch details for.
    pub(crate) replies_fetched: HashSet<String>,
    /// Where this account's session and stores live.
    pub(crate) dir: std::path::PathBuf,
    /// Avatar URIs already requested (the results go to the view's cache).
    pub(crate) fetched: HashSet<String>,
    /// Member rows whose profile has been resolved (reset per member list).
    pub(crate) profiled: HashSet<OwnedUserId>,
    pub(crate) avatar_tx: UnboundedSender<(String, Arc<Image>)>,
    pub(crate) ui: UiSender,
    /// The verification in progress (request, and SAS once started), for the modal's buttons.
    pub(crate) sas: Flow,
    pub(crate) call: Option<rtc::Call>,
    /// Follows who is typing in the open room.
    pub(crate) typing: Option<crate::JoinHandle<()>>,
    /// The open thread's timeline (as `live`), whose it is (room, root event), and whether
    /// the command being handled is about it (`Cmd::InThread`).
    pub(crate) thread: Option<(Vector<Arc<TimelineItem>>, Diffs, Arc<Timeline>)>,
    pub(crate) thread_of: Option<(OwnedRoomId, String)>,
    pub(crate) in_thread: bool,
    /// Threads per room for the room list, and the (activity, unread count) each was listed at.
    pub(crate) thread_rows: Arc<std::sync::Mutex<HashMap<OwnedRoomId, Vec<ThreadRow>>>>,
    pub(crate) listed: HashMap<OwnedRoomId, (u64, u64)>,
    /// The pass reading their unread state, while it runs.
    pub(crate) thread_poll: Option<crate::JoinHandle<()>>,
    /// The threads panel's list, of the room it is open on: kept to page on through (and it
    /// follows new replies).
    pub(crate) thread_list: Option<(OwnedRoomId, Arc<ThreadListService>)>,
    /// What reactions previewed in the room list were to: the target event's first line.
    pub(crate) reacted: Reacted,
    /// The display names of those the room list's previews are by, per room (None: they have
    /// none); `name_senders` fills it.
    senders: HashMap<(OwnedRoomId, OwnedUserId), Option<String>>,
    /// Our hadron rooms, and whether each is our device group (the room our own devices keep
    /// each other in step through: not one to list); `name_senders` fills it.
    hadron: HashMap<OwnedRoomId, bool>,
}

/// A change of room state in words, with what it was changed to (`name`: a user id as people call
/// them).
fn state_text(
    sender: &str,
    o: &matrix_sdk_ui::timeline::AnyOtherStateEventContentChange,
    name: &dyn Fn(&str) -> String,
) -> String {
    use matrix_sdk::ruma::events::StateEventContentChange as Ch;
    use matrix_sdk_ui::timeline::AnyOtherStateEventContentChange as S;
    use serde_json::{Value, to_value};
    // (As JSON: the new content, and the one before it.)
    macro_rules! json {
        ($c:expr) => {
            match $c {
                Ch::Original {
                    content,
                    prev_content,
                } => (
                    to_value(content).unwrap_or_default(),
                    prev_content
                        .as_ref()
                        .and_then(|p| to_value(p).ok())
                        .unwrap_or_default(),
                ),
                _ => (Value::Null, Value::Null),
            }
        };
    }
    let text = |v: &Value| v.as_str().filter(|t| !t.is_empty()).map(str::to_owned);
    match o {
        S::RoomCreate(_) => tf!("{sender} created the room", sender),
        S::RoomName(c) => match text(&json!(c).0["name"]) {
            Some(t) => tf!("{sender} changed the room name to {t}", sender, t),
            None => tf!("{sender} removed the room name", sender),
        },
        S::RoomTopic(c) => match text(&json!(c).0["topic"]) {
            Some(t) => tf!("{sender} changed the topic to {t}", sender, t),
            None => tf!("{sender} removed the topic", sender),
        },
        S::RoomCanonicalAlias(c) => match text(&json!(c).0["alias"]) {
            Some(t) => tf!("{sender} changed the room address to {t}", sender, t),
            None => tf!("{sender} removed the room address", sender),
        },
        S::RoomAvatar(_) => tf!("{sender} changed the room avatar", sender),
        S::RoomEncryption(_) => tf!("{sender} enabled encryption", sender),
        S::RoomJoinRules(c) => format!(
            "{sender} {}",
            match json!(c).0["join_rule"].as_str() {
                Some("public") => tr("made the room public"),
                Some("invite") => tr("made the room invite-only"),
                Some("knock" | "knock_restricted") => tr("made the room one to ask to join"),
                Some("restricted") => tr("let members of a space join the room"),
                _ => tr("changed who can join"),
            }
        ),
        S::RoomHistoryVisibility(c) => format!(
            "{sender} {}",
            match json!(c).0["history_visibility"].as_str() {
                Some("world_readable") => tr("made the history readable by anyone"),
                Some("shared") => tr("made the history visible to all members"),
                Some("invited") =>
                    tr("made the history visible to members from when they were invited"),
                Some("joined") => tr("made the history visible to members from when they joined"),
                _ => tr("changed history visibility"),
            }
        ),
        S::RoomPowerLevels(c) => {
            let (new, old) = json!(c);
            let level = |v: &Value, u: &str| {
                v["users"][u]
                    .as_i64()
                    .or(v["users_default"].as_i64())
                    .unwrap_or(0)
            };
            let users: std::collections::BTreeSet<&String> = [&new, &old]
                .into_iter()
                .filter_map(|v| v["users"].as_object())
                .flat_map(|m| m.keys())
                .collect();
            let made: Vec<String> = users
                .into_iter()
                .filter(|u| level(&new, u) != level(&old, u))
                .map(|u| match level(&new, u) {
                    100 => tf!("made {0} an Admin", 0 = name(u)),
                    50 => tf!("made {0} a Moderator", 0 = name(u)),
                    0 => tf!("made {0} a regular user", 0 = name(u)),
                    n => tf!("set {0}'s power level to {n}", 0 = name(u), n),
                })
                .collect();
            if made.is_empty() {
                tf!("{sender} changed the room's permissions", sender)
            } else {
                format!("{sender} {}", made.join(", "))
            }
        }
        S::RoomPinnedEvents(_) => tf!("{sender} changed pinned messages", sender),
        S::RoomTombstone(_) => tf!("{sender} upgraded the room", sender),
        _ => tf!("{sender} changed {0}", sender, 0 = o.event_type()),
    }
}

#[test]
fn power_levels_in_words() {
    use matrix_sdk::ruma::events::{
        StateEventContentChange as Ch, room::power_levels::RoomPowerLevelsEventContent as P,
    };
    let content = |j: serde_json::Value| serde_json::from_value::<P>(j).unwrap();
    let c = Ch::Original {
        content: content(serde_json::json!({"users": {"@a:x": 100, "@b:x": 100, "@c:x": 7}})),
        prev_content: Some(
            serde_json::from_value(serde_json::json!({"users": {"@b:x": 100, "@d:x": 50}}))
                .unwrap(),
        ),
    };
    let said = state_text(
        "M",
        &matrix_sdk_ui::timeline::AnyOtherStateEventContentChange::RoomPowerLevels(c),
        &|u| u[1..2].to_uppercase(),
    );
    assert_eq!(
        said,
        "M made A an Admin, set C's power level to 7, made D a regular user"
    );
}

impl Sdk {
    pub(crate) async fn start(
        client: Client,
        dir: std::path::PathBuf,
        avatar_tx: UnboundedSender<(String, Arc<Image>)>,
        ui: UiSender,
    ) -> anyhow_lite::Result<Sdk> {
        let transport = transport::connect(&client, &dir).await?;
        // Invisible chats in a key agreement this build has not: said, where the user would
        // otherwise look for them.
        let (ui2, client2, on) = (ui.clone(), client.clone(), transport.config.on());
        crate::spawn(async move {
            if !on {
                return;
            }
            if !client2.photon().is_portable() {
                transport::check(&client2, &ui2).await;
            }
            if let (Some(theirs), Some(me)) = (
                transport::foreign(&client2).await,
                client2.user_id().map(ToOwned::to_owned),
            ) {
                crate::note(&format!(
                    "hadron: {me} uses {theirs}, not {}",
                    transport::KEY_AGREEMENT
                ));
                ui2.send(move |m| drop(m.hadron.foreign.insert(me, theirs)));
            }
        });
        let sas: Flow = Default::default();
        // Attachments on their way up say how far they are (`Item::upload`).
        client.send_queue().enable_upload_progress(true);
        // Our own device's cross-signing state feeds the verify modal.
        let mut vs = client.encryption().verification_state();
        let (ui2, me) = (ui.clone(), client.user_id().map(|u| u.to_owned()));
        crate::spawn(async move {
            loop {
                let v = match vs.get() {
                    VerificationState::Unknown => None,
                    VerificationState::Verified => Some(true),
                    VerificationState::Unverified => Some(false),
                };
                if crate::env::var_os("MASER_TRACE").is_some() {
                    eprintln!("verified: t {:.3} {v:?}", t());
                }
                // One modal for every account: it stays with an unverified one until that is dealt
                // with.
                let me = me.clone();
                ui2.send(move |m| {
                    // Each account's own state: the modal moves on to the next one left unverified.
                    if let Some(u) = &me {
                        if v == Some(false) {
                            m.unverified.insert(u.clone());
                        } else {
                            m.unverified.remove(u);
                        }
                    }
                    if v == Some(false) {
                        m.verified = v;
                        m.verify_as = me;
                    } else if m.verify_as.is_none() || m.verify_as == me {
                        m.verified = v;
                    }
                });
                if vs.next().await.is_none() {
                    break;
                }
            }
        });
        if crate::env::var_os("MASER_TRACE").is_some() {
            let (c, mut bs) = (client.clone(), client.encryption().backups().state_stream());
            crate::spawn(async move {
                eprintln!(
                    "backup: t {:.3} {:?} recovery {:?}",
                    t(),
                    c.encryption().backups().state(),
                    c.encryption().recovery().state()
                );
                while let Some(s) = bs.next().await {
                    eprintln!("backup: t {:.3} {s:?}", t());
                }
            });
            let c = client.clone();
            crate::spawn(async move {
                let Some(cache) = c.event_cache() else { return };
                let mut reports = cache.subscribe_to_decryption_reports();
                while let Some(r) = reports.next().await {
                    eprintln!("redecrypt: t {:.3} {r:?}", t());
                }
            });
        }
        // Another of our devices asks to verify us: accept and run the flow in the modal.
        let (ui2, sas2) = (ui.clone(), sas.clone());
        client.add_event_handler(
            move |ev: ToDeviceKeyVerificationRequestEvent, client: Client| {
                let (ui, sas) = (ui2.clone(), sas2.clone());
                async move {
                    if crate::env::var_os("MASER_TRACE").is_some() {
                        eprintln!(
                            "verify: t {:.3} request from {} {}",
                            t(),
                            ev.sender,
                            ev.content.from_device
                        );
                    }
                    // Off the handler: looking the request up takes the crypto lock the sync loop
                    // holds while dispatching.
                    crate::spawn(async move {
                        let Some(req) = client
                            .encryption()
                            .get_verification_request(&ev.sender, &ev.content.transaction_id)
                            .await
                        else {
                            return;
                        };
                        if !req.is_self_verification() {
                            return verify_asked(req, &client, ui, sas);
                        }
                        {
                            ui.send(|m| {
                                m.verify =
                                    Verify::Busy(tr("Verifying from your other device…").into())
                            });
                            match req.accept().await {
                                Ok(()) => verify_flow(client.clone(), req, ui, sas).await,
                                Err(e) => {
                                    ui.send(move |m| m.verify = Verify::Failed(e.to_string()))
                                }
                            }
                        }
                    });
                }
            },
        );
        // Someone asks, in a room, to verify with us (the SDK drops requests gone stale).
        let (ui2, sas2) = (ui.clone(), sas.clone());
        client.add_event_handler(
            move |ev: matrix_sdk::ruma::events::room::message::OriginalSyncRoomMessageEvent,
                  client: Client| {
                let (ui, sas) = (ui2.clone(), sas2.clone());
                async move {
                    use matrix_sdk::ruma::events::room::message::MessageType;
                    if !matches!(ev.content.msgtype, MessageType::VerificationRequest(_))
                        || Some(&*ev.sender) == client.user_id()
                    {
                        return;
                    }
                    // (Off the handler, as above.)
                    crate::spawn(async move {
                        let e = client.encryption();
                        if let Some(req) =
                            e.get_verification_request(&ev.sender, &ev.event_id).await
                        {
                            verify_asked(req, &client, ui, sas);
                        }
                    });
                }
            },
        );
        // Which custom section each room is in (`ROOM_SECTIONS`): as stored, then as it changes.
        client.add_event_handler(
            |ev: matrix_sdk::ruma::events::tag::TagEvent, room: Room| async move {
                note_section(room.room_id(), &ev.content.tags);
            },
        );
        let c = client.clone();
        crate::spawn(async move {
            for r in c.joined_rooms() {
                if let Ok(Some(tags)) = r.tags().await {
                    note_section(r.room_id(), &tags);
                }
            }
        });
        // A message is removed: who by and why are kept for its "Message removed" line (the
        // timeline's own item of a message removed while we watch has lost them).
        let ui2 = ui.clone();
        client.add_event_handler(
            move |_: matrix_sdk::ruma::events::room::redaction::SyncRoomRedactionEvent,
                  raw: matrix_sdk::event_handler::RawEvent,
                  room: Room| {
                let ui = ui2.clone();
                async move {
                    let Ok(ev) = serde_json::from_str::<serde_json::Value>(raw.get()) else {
                        return;
                    };
                    let text = |v: Option<&serde_json::Value>| v?.as_str().map(str::to_owned);
                    let content = ev.get("content");
                    // (Where the event says what it removes depends on the room's version.)
                    let target = text(ev.get("redacts"))
                        .or_else(|| text(content.and_then(|c| c.get("redacts"))));
                    if let (Some(target), Some(by)) = (target, text(ev.get("sender"))) {
                        let reason = text(content.and_then(|c| c.get("reason")));
                        REDACTIONS.lock().unwrap().insert(target, (by, reason));
                        let id = room.room_id().to_owned();
                        ui.send(move |m| {
                            if m.selected.as_ref() == Some(&id) {
                                m.send(Cmd::Repush);
                            }
                        });
                    }
                }
            },
        );
        // Someone joined, left or was invited: the open room's member list is out of date (its
        // panel reads it again, at its own pace: member events can come by the hundred).
        let ui2 = ui.clone();
        client.add_event_handler(
            move |_: matrix_sdk::ruma::events::room::member::SyncRoomMemberEvent, room: Room| {
                let ui = ui2.clone();
                async move {
                    let id = room.room_id().to_owned();
                    ui.send(move |m| {
                        if m.selected.as_ref() == Some(&id) {
                            m.members_stale = true;
                        }
                    });
                }
            },
        );
        // Someone starts a call (MSC4075): offered as a toast while the notification lasts.
        let ui2 = ui.clone();
        // (Every message-like event is looked at, and read raw: the event travels under its
        // unstable name, which the typed enum here does not decode.)
        client.add_event_handler(
            move |ev: matrix_sdk::ruma::events::AnySyncMessageLikeEvent,
                  raw: matrix_sdk::event_handler::RawEvent,
                  room: Room| {
                let ui = ui2.clone();
                async move {
                    if !ev.event_type().to_string().ends_with("rtc.notification")
                        || ev.sender() == room.own_user_id()
                    {
                        return;
                    }
                    let Ok(c) = serde_json::from_str::<serde_json::Value>(raw.get()) else {
                        return;
                    };
                    let c = &c["content"];
                    let now = crate::SystemTime::now()
                        .duration_since(crate::UNIX_EPOCH)
                        .map_or(0, |d| d.as_millis() as u64);
                    // (Two minutes is the longest a receiver honours; the server's stamp, should
                    // the sender's clock be off.)
                    let server_ts = u64::from(ev.origin_server_ts().0);
                    let until = c["sender_ts"].as_u64().unwrap_or(server_ts).min(server_ts)
                        + c["lifetime"].as_u64().unwrap_or(30_000).min(120_000);
                    if crate::env::var_os("MASER_TRACE").is_some() {
                        eprintln!(
                            "ring: t {:.3} from {} for {} ms",
                            t(),
                            ev.sender(),
                            until.saturating_sub(now)
                        );
                    }
                    if now >= until {
                        return;
                    }
                    let who = room
                        .get_member_no_sync(ev.sender())
                        .await
                        .ok()
                        .flatten()
                        .map_or_else(
                            || ev.sender().localpart().to_owned(),
                            |m| m.name().to_owned(),
                        );
                    let ring = Ring {
                        room: room.room_id().to_owned(),
                        event: ev.event_id().to_string(),
                        who,
                        ring: c["notification_type"] == "ring",
                        until,
                        seen: false,
                    };
                    ui.send(move |m| {
                        // (A build with no calls has nothing to answer one with.)
                        if rtc::calls().is_some() && !m.rings.iter().any(|r| r.event == ring.event)
                        {
                            m.rings.push(ring);
                        }
                    });
                }
            },
        );
        let sync = Arc::new(
            SyncService::builder(client.clone())
                .build()
                .await
                .map_err(|e| e.to_string())?,
        );
        // (With a transport in the homeserver's place there is nothing to sync with: what
        // arrives, arrives through it.)
        if transport.syncs() {
            sync.start().await;
            // A sync that fails (the network gone, the laptop asleep) stops for good unless started
            // again: so it is, every few seconds until it runs. Each change of state is logged.
            crate::spawn({
                let (sync, who) = (
                    sync.clone(),
                    client.user_id().map(|u| u.to_string()).unwrap_or_default(),
                );
                async move {
                    use matrix_sdk_ui::sync_service::State;
                    let mut states = sync.state();
                    let mut state = states.get();
                    loop {
                        crate::note(&format!("sync {who}: {state:?}"));
                        // (Stopped by us, on logging out or switching the account off: Idle or
                        // Terminated, left alone.)
                        while matches!(state, State::Error(_)) {
                            crate::sleep(Duration::from_secs(5)).await;
                            sync.start().await;
                            state = states.get();
                            if matches!(state, State::Error(_)) {
                                let _ = states.next().await;
                                state = states.get();
                            }
                        }
                        let Some(next) = states.next().await else {
                            return;
                        };
                        state = next;
                    }
                }
            });
        }
        Ok(Sdk {
            client,
            sync,
            transport,
            voucher: None,
            timelines: HashMap::new(),
            live: None,
            dir,
            fetched: HashSet::new(),
            profiled: HashSet::new(),
            replies_fetched: HashSet::new(),
            avatar_tx,
            ui,
            sas,
            call: None,
            typing: None,
            thread: None,
            thread_of: None,
            in_thread: false,
            thread_rows: Default::default(),
            listed: HashMap::new(),
            thread_poll: None,
            thread_list: None,
            reacted: Default::default(),
            senders: HashMap::new(),
            hadron: HashMap::new(),
        })
    }

    /// Fetch + decode an avatar thumbnail once; the UI gets it through `avatar_tx`.
    /// Fetch + decode media once, downscaled to fit `max` (0 = as is); the UI gets it through
    /// `avatar_tx`.
    pub(crate) fn fetch_media(
        &mut self,
        key: String,
        source: MediaSource,
        format: MediaFormat,
        max: (u32, u32),
    ) {
        if self.fetched.insert(key.clone()) {
            fetch_image(
                self.client.media(),
                self.ui.clone(),
                self.avatar_tx.clone(),
                key,
                source,
                format,
                max,
            );
        }
    }

    pub(crate) fn fetch_avatar(&mut self, uri: Option<&OwnedMxcUri>) {
        let Some(uri) = uri else { return };
        if !self.fetched.insert(uri.to_string()) {
            return;
        }
        fetch_avatar(
            self.client.media(),
            uri.clone(),
            self.avatar_tx.clone(),
            false,
        );
    }

    /// A custom emoji's image, once (keyed `e:<uri>`): the server's thumbnail (which also turns
    /// formats we cannot decode into one we can), else the image itself.
    pub(crate) fn fetch_emote(&mut self, uri: OwnedMxcUri) {
        let key = format!("e:{uri}");
        if !self.fetched.insert(key.clone()) {
            return;
        }
        let (media, tx) = (self.client.media(), self.avatar_tx.clone());
        crate::spawn(async move {
            for format in [
                MediaFormat::Thumbnail(MediaThumbnailSettings::with_method(
                    Method::Scale,
                    96u32.into(),
                    96u32.into(),
                )),
                MediaFormat::File,
            ] {
                let req = MediaRequestParameters {
                    source: MediaSource::Plain(uri.clone()),
                    format,
                };
                if let Ok(bytes) = media.get_media_content(&req, true).await
                    && let Ok(mut img) = image::load_from_memory(&bytes)
                {
                    if img.width() > 96 || img.height() > 96 {
                        img = img.thumbnail(96, 96);
                    }
                    let rgba = img.to_rgba8();
                    let _ = tx.send((
                        key,
                        Arc::new(Image::from_rgba_unmultiplied(
                            [rgba.width() as usize, rgba.height() as usize],
                            &rgba,
                        )),
                    ));
                    return;
                }
            }
        });
    }
}

/// An avatar thumbnail to the UI through `tx`: cropped round or, for a space (`square`, keyed
/// `sq:<uri>`), to a square with rounded corners.
pub(crate) fn fetch_avatar(
    media: matrix_sdk::Media,
    uri: OwnedMxcUri,
    tx: UnboundedSender<(String, Arc<Image>)>,
    square: bool,
) {
    {
        crate::spawn(async move {
            let req = MediaRequestParameters {
                source: MediaSource::Plain(uri.clone()),
                format: MediaFormat::Thumbnail(MediaThumbnailSettings::with_method(
                    Method::Crop,
                    80u32.into(),
                    80u32.into(),
                )),
            };
            let Ok(bytes) = media.get_media_content(&req, true).await else {
                return;
            };
            let Ok(decoded) = image::load_from_memory(&bytes) else {
                return;
            };
            // Cover, don't squash: centre-crop to a square (servers don't always honour `crop`).
            let s = decoded.width().min(decoded.height());
            let mut rgba = decoded
                .crop_imm((decoded.width() - s) / 2, (decoded.height() - s) / 2, s, s)
                .to_rgba8();
            // Round it here: the layout engine doesn't clip images to border-radius.
            let (w, h) = (rgba.width() as f32, rgba.height() as f32);
            // (A circle is the square whose corners are rounded all the way.)
            let (cx, cy) = (w / 2.0, h / 2.0);
            let q = w.min(h) / if square { 4.0 } else { 2.0 };
            for (x, y, p) in rgba.enumerate_pixels_mut() {
                let (dx, dy) = (
                    ((x as f32 + 0.5 - cx).abs() - (cx - q)).max(0.0),
                    ((y as f32 + 0.5 - cy).abs() - (cy - q)).max(0.0),
                );
                p.0[3] =
                    (p.0[3] as f32 * (q - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0)) as u8;
            }
            let img = Image::from_rgba_unmultiplied(
                [rgba.width() as usize, rgba.height() as usize],
                &rgba,
            );
            let _ = tx.send((
                if square {
                    format!("sq:{uri}")
                } else {
                    uri.to_string()
                },
                Arc::new(img),
            ));
        });
    }
}

/// The MSC2545 image packs usable as emoji in `room`: the user's own, the room's, and those of the
/// rooms they have enabled everywhere.
pub(crate) async fn emotes(client: &Client, room: &matrix_sdk::ruma::RoomId) -> Packs {
    let json = |raw: &str| serde_json::from_str::<serde_json::Value>(raw).ok();
    let account = async |ty: &str| {
        client
            .account()
            .account_data_raw(ty.into())
            .await
            .ok()
            .flatten()
            .and_then(|r| json(r.json().get()))
    };
    // A room's packs (one per state key), or the one named.
    let of = async |id: &matrix_sdk::ruma::RoomId, key: Option<&str>| -> Packs {
        let Some(r) = client.get_room(id) else {
            return vec![];
        };
        let ty = matrix_sdk::ruma::events::StateEventType::from("im.ponies.room_emotes");
        let events = match key {
            Some(k) => r
                .get_state_event(ty, k)
                .await
                .ok()
                .flatten()
                .into_iter()
                .collect(),
            None => r.get_state_events(ty).await.unwrap_or_default(),
        };
        events
            .iter()
            .filter_map(|e| {
                json(match e {
                    matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState::Sync(e) => {
                        e.json().get()
                    }
                    matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState::Stripped(e) => {
                        e.json().get()
                    }
                })
            })
            .filter_map(|e| {
                emote_pack(
                    e["state_key"]
                        .as_str()
                        .filter(|k| !k.is_empty())
                        .unwrap_or(r.name().as_deref().unwrap_or(tr("Room emoji"))),
                    &e["content"],
                )
            })
            .collect()
    };
    let mut packs: Packs = account("im.ponies.user_emotes")
        .await
        .and_then(|c| emote_pack(tr("My emoji"), &c))
        .into_iter()
        .collect();
    packs.extend(of(room, None).await);
    if let Some(rooms) = account("im.ponies.emote_rooms").await
        && let Some(rooms) = rooms["rooms"].as_object()
    {
        for (id, keys) in rooms {
            let Ok(id) = <&matrix_sdk::ruma::RoomId>::try_from(id.as_str()) else {
                continue;
            };
            if id == room {
                continue;
            }
            for key in keys.as_object().into_iter().flat_map(|k| k.keys()) {
                packs.extend(of(id, Some(key)).await);
            }
        }
    }
    packs
}

impl Sdk {
    pub(crate) async fn timeline(&mut self, id: &OwnedRoomId) -> Option<Arc<Timeline>> {
        if self.in_thread
            && let Some((_, _, t)) = &self.thread
        {
            return Some(t.clone());
        }
        if let Some(t) = self.timelines.get(id) {
            return Some(t.clone());
        }
        let room: Room = self.client.get_room(id)?;
        let t = Arc::new(
            room.timeline_builder()
                .with_focus(TimelineFocus::Live {
                    hide_threaded_events: true,
                })
                .build()
                .await
                .ok()?,
        );
        // What is already held (at least the event the room list previews) shows at once; the view
        // asks for history.
        self.timelines.insert(id.clone(), t.clone());
        Some(t)
    }

    /// Look up (in the store) the display names of those the room list's previews are by, for
    /// `rooms` to use: each once, as a preview by them first shows.
    // ponytail: kept for the session; a name changed since shows after a restart.
    pub(crate) async fn name_senders(&mut self) {
        for r in self.client.joined_rooms() {
            if r.is_photon() && !self.hadron.contains_key(r.room_id()) {
                let ours = self.client.photon().is_device_group(r.room_id()).await;
                self.hadron.insert(r.room_id().to_owned(), ours);
            }
            // (Someone the store does not have yet, the last condition, is asked after again.)
            if let LatestEventValue::Remote(ev) = matrix_sdk::BaseRoom::latest_event(&r)
                && let Some(u) = ev.raw().get_field::<OwnedUserId>("sender").ok().flatten()
                && Some(&*u) != self.client.user_id()
                && !self
                    .senders
                    .contains_key(&(r.room_id().to_owned(), u.clone()))
                && let Ok(Some(m)) = r.get_member_no_sync(&u).await
            {
                self.senders.insert(
                    (r.room_id().to_owned(), u),
                    m.display_name().map(str::to_owned),
                );
            }
        }
    }

    pub(crate) fn rooms(&mut self) -> Vec<RoomSummary> {
        let me = self.client.user_id().map(|u| u.to_owned());
        let all = self
            .client
            .joined_rooms()
            .into_iter()
            .map(|r| (r, false))
            .chain(self.client.invited_rooms().into_iter().map(|r| (r, true)));
        // A room upgraded to one we are in is history: its successor is the room.
        let replaced = |r: &Room| {
            r.successor_room().is_some_and(|s| {
                self.client
                    .get_room(&s.room_id)
                    .is_some_and(|n| n.state() == matrix_sdk::RoomState::Joined)
            })
        };
        let custom = ROOM_SECTIONS.lock().unwrap().clone();
        let rooms: Vec<RoomSummary> = all
            .filter(|(r, _)| !r.is_space() && !replaced(r))
            .filter(|(r, _)| self.hadron.get(r.room_id()) != Some(&true))
            .map(|(r, invite)| {
                // the sync one, not Room::latest_event().await
                let latest = matrix_sdk::BaseRoom::latest_event(&r);
                // What it says now: an edit's content is its replacement (the outer body is a "* "
                // fallback).
                let content = |ev: &matrix_sdk::deserialized_responses::TimelineEvent| {
                    ev.raw()
                        .get_field::<serde_json::Value>("content")
                        .ok()
                        .flatten()
                        .map(|c| c.get("m.new_content").cloned().unwrap_or(c))
                };
                let preview = match &latest {
                    LatestEventValue::Remote(ev) => content(ev)
                        // A reaction is "who reacted with what" (`threads` adds what to); anything
                        // else "who: its body".
                        .and_then(|c| {
                            match c.get("m.relates_to").and_then(|r| r.get("key")?.as_str()) {
                                Some(key) => Some((
                                    tr(" reacted "),
                                    if key.starts_with("mxc://") {
                                        tr("with a custom emoji").to_owned()
                                    } else {
                                        key.to_owned()
                                    },
                                )),
                                // (A live location share has no body: it is named.)
                                None => match c.get("live") {
                                    Some(_) => Some((": ", tr("Live location").to_owned())),
                                    None => c
                                        .get("body")?
                                        .as_str()
                                        .map(|s| (": ", clip(s, 80).to_owned())),
                                },
                            }
                        })
                        // The author by display name (`name_senders` has looked it up), else by
                        // username.
                        .map(|(sep, body)| {
                            match ev.raw().get_field::<OwnedUserId>("sender").ok().flatten() {
                                Some(u) => format!(
                                    "{}{sep}{body}",
                                    if Some(&*u) == me.as_deref() {
                                        tr("You")
                                    } else {
                                        self.senders
                                            .get(&(r.room_id().to_owned(), u.clone()))
                                            .and_then(|n| n.as_deref())
                                            .unwrap_or(u.localpart())
                                    }
                                ),
                                None => body,
                            }
                        }),
                    _ => None,
                };
                // (A reaction with a custom emoji: its image, after "who reacted ".)
                let emoji = match &latest {
                    LatestEventValue::Remote(ev) => content(ev).and_then(|c| {
                        let key = c.get("m.relates_to")?.get("key")?.as_str()?;
                        let who = preview.as_ref()?.split_once(tr(" reacted "))?.0;
                        key.starts_with("mxc://").then(|| {
                            let src = key.replace('"', "");
                            (
                                format!("{who}{}", tr(" reacted ")),
                                format!("<img data-mx-emoticon src=\"{src}\">"),
                            )
                        })
                    }),
                    _ => None,
                };
                let rich = match &latest {
                    _ if emoji.is_some() => emoji,
                    LatestEventValue::Remote(ev) => content(ev)
                        .filter(|c| {
                            c.get("format").and_then(|f| f.as_str())
                                == Some("org.matrix.custom.html")
                        })
                        .and_then(|c| Some(c.get("formatted_body")?.as_str()?.to_owned()))
                        .zip(
                            preview
                                .as_ref()
                                .and_then(|p| p.split_once(": "))
                                .map(|(who, _)| format!("{who}: ")),
                        )
                        .map(|(html, lead)| (lead, html)),
                    _ => None,
                };
                let ts: u64 = latest.timestamp().map(|t| t.0.into()).unwrap_or(0);
                RoomSummary {
                    id: r.room_id().to_owned(),
                    name: r
                        .cached_display_name()
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| r.room_id().to_string()),
                    avatar: r.avatar_url(),
                    alias: r.canonical_alias().map(|a| a.to_string()),
                    dm: r.direct_targets().iter().next().map(|u| u.to_string()),
                    unread: r.num_unread_messages(),
                    preview,
                    rich,
                    at: ts,
                    encrypted: r.encryption_state().is_encrypted(),
                    hadron: r.is_photon(),
                    section: if invite {
                        Section::Invite
                    } else if r.is_favourite() {
                        Section::Fav
                    } else if r.is_low_priority() {
                        Section::Low
                    } else if r.direct_targets_length() > 0 {
                        Section::Dm
                    } else {
                        Section::Room
                    },
                    notifs: r.num_unread_notifications(),
                    mentions: r.num_unread_mentions(),
                    marked: r.is_marked_unread(),
                    who: me.clone().into_iter().collect(),
                    threads: vec![],
                    custom: custom.get(r.room_id()).cloned(),
                    call: r.has_active_room_call(),
                    unsent: matches!(latest, LatestEventValue::LocalCannotBeSent(_)),
                    members: r.joined_members_count(),
                    members_synced: r.are_members_synced(),
                    ts: ts.max(r.recency_stamp().map(u64::from).unwrap_or(0)),
                }
            })
            .collect();
        for r in &rooms {
            self.fetch_avatar(r.avatar.as_ref());
        }
        rooms
    }

    /// Joined spaces with their children, from each one's `m.space.child` state.
    pub(crate) async fn spaces(&mut self) -> Vec<Space> {
        use matrix_sdk::{
            deserialized_responses::RawAnySyncOrStrippedState as State,
            ruma::events::StateEventType,
        };
        let mut out = vec![];
        for r in self
            .client
            .joined_rooms()
            .into_iter()
            .filter(|r| r.is_space())
        {
            let children = r
                .get_state_events(StateEventType::SpaceChild)
                .await
                .unwrap_or_default()
                .into_iter()
                .filter_map(|e| {
                    let (key, content) = match &e {
                        State::Sync(e) => (
                            e.get_field::<String>("state_key"),
                            e.get_field::<serde_json::Value>("content"),
                        ),
                        State::Stripped(e) => (
                            e.get_field::<String>("state_key"),
                            e.get_field::<serde_json::Value>("content"),
                        ),
                    };
                    // A child with no `via` has been removed.
                    content.ok().flatten().filter(|c| {
                        c.get("via")
                            .and_then(|v| v.as_array())
                            .is_some_and(|v| !v.is_empty())
                    })?;
                    OwnedRoomId::try_from(key.ok().flatten()?).ok()
                })
                .collect();
            self.fetch_avatar(r.avatar_url().as_ref());
            if let Some(u) = r.avatar_url()
                && self.fetched.insert(format!("sq:{u}"))
            {
                fetch_avatar(self.client.media(), u, self.avatar_tx.clone(), true);
            }
            out.push(Space {
                id: r.room_id().to_owned(),
                name: r
                    .cached_display_name()
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| r.room_id().to_string()),
                avatar: r.avatar_url(),
                children,
                who: self
                    .client
                    .user_id()
                    .map(|u| u.to_owned())
                    .into_iter()
                    .collect(),
            });
        }
        out.sort_by_key(|s| s.name.to_lowercase());
        out
    }

    /// The room list's threads: each room's are listed (a request) when its activity or unread
    /// count changes, and their unread state read from the event cache every time.
    pub(crate) async fn threads(&mut self, rooms: &mut [RoomSummary]) {
        const DAY: u64 = 86_400_000;
        let day = (crate::SystemTime::now()
            .duration_since(crate::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0))
        .saturating_sub(DAY);
        for r in rooms.iter_mut().filter(|r| r.section != Section::Invite) {
            let Some(room) = self.client.get_room(&r.id) else {
                continue;
            };
            // A reaction previewed: "... to <what it was to>", that message looked up once (the
            // event cache, else the server).
            if let LatestEventValue::Remote(ev) = matrix_sdk::BaseRoom::latest_event(&room)
                && ev
                    .raw()
                    .get_field::<String>("type")
                    .ok()
                    .flatten()
                    .as_deref()
                    == Some("m.reaction")
                && let Some(to) = ev
                    .raw()
                    .get_field::<serde_json::Value>("content")
                    .ok()
                    .flatten()
                    .and_then(|c| {
                        c.get("m.relates_to")?
                            .get("event_id")?
                            .as_str()?
                            .parse::<matrix_sdk::ruma::OwnedEventId>()
                            .ok()
                    })
            {
                // ponytail: looked up off to the side (never holding up the room list), so it shows
                // from the list's next update.
                let known = self.reacted.lock().unwrap().get(&to).cloned();
                if known.is_none() {
                    self.reacted
                        .lock()
                        .unwrap()
                        .insert(to.clone(), Default::default());
                    let (cache, room, to) = (self.reacted.clone(), room.clone(), to.clone());
                    crate::spawn(async move {
                        let body = room
                            .load_or_fetch_event(&to, None)
                            .await
                            .ok()
                            .and_then(|e| {
                                e.raw()
                                    .get_field::<serde_json::Value>("content")
                                    .ok()
                                    .flatten()
                            })
                            .and_then(|c| {
                                let plain = clip(
                                    strip_reply_fallback(c.get("body")?.as_str()?)
                                        .lines()
                                        .next()
                                        .unwrap_or(""),
                                    60,
                                )
                                .to_owned();
                                // As it was formatted, where it was (not its markdown).
                                let html = c
                                    .get("formatted_body")
                                    .and_then(|f| f.as_str())
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| escape(&plain));
                                Some((plain, html))
                            })
                            .unwrap_or_default();
                        cache.lock().unwrap().insert(to, body);
                    });
                }
                let known = known.filter(|(plain, _)| !plain.is_empty());
                if let (Some(p), Some((plain, html))) = (&mut r.preview, known) {
                    let to = tr(" to ");
                    // (After a custom emoji's image too.)
                    r.rich = Some(match r.rich.take() {
                        Some((lead, emoji)) => (lead, format!("{emoji}{to}{html}")),
                        None => (format!("{p}{to}"), html),
                    });
                    *p = format!("{p}{to}{plain}");
                }
            }
            // ponytail: only rooms active in the last day or unread are asked, and only for their
            // first page of threads; an older unread thread in a quiet, read room is missed.
            if (r.ts >= day || r.unread > 0) && self.listed.get(&r.id) != Some(&(r.ts, r.unread)) {
                self.listed.insert(r.id.clone(), (r.ts, r.unread));
                let (cache, id, room) = (self.thread_rows.clone(), r.id.clone(), room.clone());
                crate::spawn(async move {
                    let mut rows = list_threads(&room).await;
                    thread_unread(&room, &mut rows).await;
                    cache.lock().unwrap().insert(id, rows);
                });
            }
            let mut rows = self
                .thread_rows
                .lock()
                .unwrap()
                .get(&r.id)
                .cloned()
                .unwrap_or_default();
            // (Only those with something unread, and active in the last week.)
            rows.retain(|t| (t.unread > 0 || t.notifs > 0) && t.ts >= day.saturating_sub(6 * DAY));
            rows.sort_by(|a, b| b.ts.cmp(&a.ts)); // the most recently active first
            r.threads = rows;
        }
        // Their unread state is read off to the side, one pass at a time (never holding up the
        // tick, and so what is typed: the event cache is waited on, behind a sync, per thread), so
        // it shows a tick or so late.
        if self.thread_poll.as_ref().is_none_or(|h| h.is_finished()) {
            let (cache, client) = (self.thread_rows.clone(), self.client.clone());
            self.thread_poll = Some(crate::spawn(async move {
                let all: Vec<_> = cache
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|(id, rows)| (id.clone(), rows.clone()))
                    .collect();
                for (id, mut rows) in all {
                    // (Only those the list could show.)
                    rows.retain(|t| t.ts >= day.saturating_sub(6 * DAY));
                    let Some(room) = client.get_room(&id).filter(|_| !rows.is_empty()) else {
                        continue;
                    };
                    thread_unread(&room, &mut rows).await;
                    // (By root: the room's threads may have been listed again meanwhile.)
                    if let Some(now) = cache.lock().unwrap().get_mut(&id) {
                        for t in now {
                            if let Some(n) = rows.iter().find(|n| n.root == t.root) {
                                (t.unread, t.notifs) = (n.unread, n.notifs);
                            }
                        }
                    }
                }
            }));
        }
    }

    pub(crate) fn items(&mut self, thread: bool) -> Vec<Item> {
        use matrix_sdk::ruma::events::room::message::{MessageFormat, MessageType};
        use matrix_sdk_ui::timeline::{
            AnyOtherStateEventContentChange as S, MembershipChange as M, TimelineItemContent as C,
        };
        let me = self.client.user_id().map(|u| u.to_owned());
        let Some((items, _, tl)) = (if thread { &self.thread } else { &self.live }) else {
            return vec![];
        };
        let tl = tl.clone();
        let mut to_fetch: Vec<matrix_sdk::ruma::OwnedEventId> = Vec::new();
        let mut thumbs: Vec<(String, MediaSource, MediaFormat)> = Vec::new();
        // Set by the read marker, for the item after it.
        let mut fresh = false;
        // Those a power level change names, by the names their own events here go under.
        // ponytail: someone with nothing in the loaded timeline is their username; ask the store if
        // that grates.
        let names: HashMap<String, String> = items
            .iter()
            .filter_map(|i| {
                let e = i.as_event()?;
                match e.sender_profile() {
                    TimelineDetails::Ready(p) => {
                        Some((e.sender().to_string(), p.display_name.clone()?))
                    }
                    _ => None,
                }
            })
            .collect();
        let out: Vec<Item> = items
            .iter()
            .filter_map(|i| {
                let Some(e) = i.as_event() else {
                    if matches!(
                        i.as_virtual(),
                        Some(matrix_sdk_ui::timeline::VirtualTimelineItem::ReadMarker)
                    ) {
                        fresh = true;
                    }
                    return None;
                };
                let profile = match e.sender_profile() {
                    TimelineDetails::Ready(p) => Some(p),
                    _ => None,
                };
                let sender = profile
                    .and_then(|p| p.display_name.clone())
                    .unwrap_or_else(|| e.sender().localpart().to_owned());
                let kind = match e.content() {
                    // A live share: one item per beacon_info, the beacons aggregate onto it.
                    C::MsgLike(ml)
                        if let matrix_sdk_ui::timeline::MsgLikeKind::LiveLocation(s) = &ml.kind =>
                    {
                        let live = s.is_live();
                        let loc =
                            s.latest_location()
                                .and_then(|l| geo(l.geo_uri()))
                                .map(|(lat, lon)| Loc {
                                    lat,
                                    lon,
                                    live: Some(live),
                                });
                        let body = match (live, s.latest_location()) {
                            (true, Some(l)) => {
                                tf!("Live location, updated {0}", 0 = clock(l.ts().0.into()))
                            }
                            (true, None) => {
                                tr("Live location: waiting for the first update").to_owned()
                            }
                            (false, _) => tr("Live location ended").to_owned(),
                        };
                        Kind::Msg {
                            body,
                            html: None,
                            media: None,
                            loc,
                            emote: false,
                            removed: false,
                        }
                    }
                    C::MsgLike(_) => match e.content().as_message() {
                        Some(m) => {
                            let formatted = match m.msgtype() {
                                MessageType::Text(t) => t.formatted.as_ref(),
                                MessageType::Notice(t) => t.formatted.as_ref(),
                                MessageType::Emote(t) => t.formatted.as_ref(),
                                _ => None,
                            };
                            let att = attachment(m.msgtype(), &mut thumbs);
                            let loc = match m.msgtype() {
                                MessageType::Location(l) => geo(&l.geo_uri).map(|(lat, lon)| Loc {
                                    lat,
                                    lon,
                                    live: None,
                                }),
                                _ => None,
                            };
                            // A location's body is the geo URI or a description; show only the
                            // latter.
                            let body = match m.msgtype() {
                                MessageType::Location(l) => l
                                    .location
                                    .as_ref()
                                    .and_then(|c| c.description.clone())
                                    .or_else(|| {
                                        Some(l.body.clone())
                                            .filter(|b| !b.starts_with("geo:") && b != "Location")
                                    })
                                    .unwrap_or_default(),
                                _ => strip_reply_fallback(m.body()),
                            };
                            Kind::Msg {
                                body,
                                html: formatted
                                    .filter(|f| f.format == MessageFormat::Html)
                                    .map(|f| f.body.clone()),
                                media: att,
                                loc,
                                emote: matches!(m.msgtype(), MessageType::Emote(_)),
                                removed: false,
                            }
                        }
                        // Removed: by whom and why are in the redaction, which the event carries.
                        None if e.content().is_redacted() => {
                            let because = e
                                .latest_json()
                                .and_then(|j| {
                                    j.get_field::<serde_json::Value>("unsigned").ok().flatten()
                                })
                                .and_then(|u| u.get("redacted_because").cloned());
                            // (Removed while we watched: as its redaction said when it came.)
                            let seen = e.event_id().and_then(|id| {
                                REDACTIONS.lock().unwrap().get(id.as_str()).cloned()
                            });
                            let by = because
                                .as_ref()
                                .and_then(|b| b.get("sender")?.as_str().map(str::to_owned))
                                .or_else(|| seen.as_ref().map(|s| s.0.clone()))
                                .and_then(|u| u.parse::<OwnedUserId>().ok());
                            // ponytail: someone else's removal names them by username; resolve
                            // their display name if moderators' read badly.
                            let by = by.map(|u| {
                                if u == e.sender() {
                                    sender.clone()
                                } else {
                                    u.localpart().to_owned()
                                }
                            });
                            let reason = because
                                .as_ref()
                                .and_then(|b| {
                                    b.get("content")?.get("reason")?.as_str().map(str::to_owned)
                                })
                                .or_else(|| seen.and_then(|s| s.1))
                                .filter(|r| !r.trim().is_empty());
                            let body = match by {
                                Some(b) => tf!("Message removed by {b}", b),
                                None => tr("Message removed").to_owned(),
                            } + reason
                                .map(|r| format!(": {r}"))
                                .as_deref()
                                .unwrap_or_default();
                            Kind::Msg {
                                body,
                                html: None,
                                media: None,
                                loc: None,
                                emote: false,
                                removed: true,
                            }
                        }
                        None => Kind::Msg {
                            body: e
                                .content()
                                .as_unable_to_decrypt()
                                .map(|_| tr("🔒 Unable to decrypt").to_owned())?,
                            html: None,
                            media: None,
                            loc: None,
                            emote: false,
                            removed: false,
                        },
                    },
                    C::MembershipChange(m) => {
                        let who = m
                            .display_name()
                            .unwrap_or_else(|| m.user_id().localpart().to_owned());
                        Kind::State(match m.change() {
                            Some(M::Joined) => tf!("{who} joined the room", who),
                            Some(M::Left) => tf!("{who} left the room", who),
                            Some(M::Invited) => tf!("{sender} invited {who}", sender, who),
                            Some(M::Banned) | Some(M::KickedAndBanned) => {
                                tf!("{sender} banned {who}", sender, who)
                            }
                            Some(M::Unbanned) => tf!("{sender} unbanned {who}", sender, who),
                            Some(M::Kicked) => tf!("{sender} removed {who}", sender, who),
                            Some(M::InvitationAccepted) => {
                                tf!("{who} accepted the invitation", who)
                            }
                            Some(M::InvitationRejected) => {
                                tf!("{who} rejected the invitation", who)
                            }
                            Some(M::InvitationRevoked) => {
                                tf!("{sender} withdrew {who}'s invitation", sender, who)
                            }
                            Some(M::Knocked) => tf!("{who} knocked", who),
                            _ => tf!("{who}'s membership changed", who),
                        })
                    }
                    C::ProfileChange(p) => {
                        let avatar = p.avatar_url_change().is_some();
                        Kind::State(
                            match p
                                .displayname_change()
                                .map(|c| (c.old.as_deref(), c.new.as_deref()))
                            {
                                Some((old, Some(new))) => {
                                    let who = old.unwrap_or(p.user_id().localpart());
                                    let named = match old {
                                        Some(_) => {
                                            tf!("{who} changed their name to {new}", who, new)
                                        }
                                        None => tf!("{who} set their name to {new}", who, new),
                                    };
                                    named
                                        + if avatar {
                                            tr(" and changed their avatar")
                                        } else {
                                            ""
                                        }
                                }
                                Some((old, None)) => tf!(
                                    "{0} removed their name",
                                    0 = old.unwrap_or(p.user_id().localpart())
                                ),
                                None if avatar => tf!("{sender} changed their avatar", sender),
                                None => tf!("{sender} changed their profile", sender),
                            },
                        )
                    }
                    C::OtherState(o) => Kind::State(state_text(&sender, o.content(), &|u| {
                        names.get(u).cloned().unwrap_or_else(|| {
                            u.split(':')
                                .next()
                                .unwrap_or(u)
                                .trim_start_matches('@')
                                .to_owned()
                        })
                    })),
                    _ => return None,
                };
                Some(Item {
                    id: match e.identifier() {
                        TimelineEventItemId::EventId(id) => id.to_string(),
                        TimelineEventItemId::TransactionId(id) => id.to_string(),
                    },
                    sender_id: e.sender().to_string(),
                    sender,
                    avatar: profile.and_then(|p| p.avatar_url.clone()),
                    reply: e.content().in_reply_to().map(|r| match &r.event {
                        TimelineDetails::Ready(ev) => {
                            let who = match &ev.sender_profile {
                                TimelineDetails::Ready(p) => p.display_name.clone(),
                                _ => None,
                            }
                            .unwrap_or_else(|| ev.sender.localpart().to_owned());
                            let what = ev
                                .content
                                .as_message()
                                .map(|m| strip_reply_fallback(m.body()))
                                .unwrap_or_else(|| {
                                    if ev.content.is_redacted() {
                                        tr("Message removed").to_owned()
                                    } else {
                                        "…".to_owned()
                                    }
                                });
                            let html = ev
                                .content
                                .as_message()
                                .and_then(|m| match m.msgtype() {
                                    MessageType::Text(t) => t.formatted.as_ref(),
                                    MessageType::Notice(t) => t.formatted.as_ref(),
                                    MessageType::Emote(t) => t.formatted.as_ref(),
                                    _ => None,
                                })
                                .filter(|f| f.format == MessageFormat::Html)
                                .map(|f| f.body.clone());
                            // An image or video is quoted as its thumbnail, where it has one
                            // (queued here as the timeline's are).
                            let had = thumbs.len();
                            let media = ev
                                .content
                                .as_message()
                                .and_then(|m| attachment(m.msgtype(), &mut thumbs))
                                .filter(|m| !m.file && thumbs.len() > had);
                            (r.event_id.to_string(), who, what, html, media)
                        }
                        // fetch_details_for_event takes the *reply* item's id, not the parent's
                        _ => {
                            to_fetch.extend(e.event_id().map(|id| id.to_owned()));
                            (
                                r.event_id.to_string(),
                                String::new(),
                                "…".to_owned(),
                                None,
                                None,
                            )
                        }
                    }),
                    kind,
                    reactions: e
                        .reactions()
                        .iter()
                        .map(|(k, by)| {
                            (
                                k.clone(),
                                by.keys()
                                    .map(|u| {
                                        names
                                            .get(u.as_str())
                                            .cloned()
                                            .unwrap_or_else(|| u.localpart().to_owned())
                                    })
                                    .collect(),
                                me.as_ref().is_some_and(|m| by.contains_key(m)),
                            )
                        })
                        .collect(),
                    ts: e.timestamp().0.into(),
                    own: e.is_own(),
                    local: e.is_local_echo(),
                    upload: match e.send_state() {
                        Some(EventSendState::NotSentYet { progress }) => {
                            Some(progress.as_ref().map_or(0.0, |p| {
                                p.progress.current as f32 / p.progress.total.max(1) as f32
                            }))
                        }
                        Some(EventSendState::SendingFailed { .. }) => Some(0.0),
                        _ => None,
                    },
                    failed: match e.send_state() {
                        Some(EventSendState::SendingFailed { error, .. }) => Some(
                            clip(error.to_string().lines().next().unwrap_or(""), 200).to_owned(),
                        ),
                        _ => None,
                    },
                    edited: e.content().as_message().is_some_and(|m| m.is_edited()),
                    fresh: std::mem::take(&mut fresh),
                    thread: e.content().thread_summary().map(|s| {
                        let latest = match &s.latest_event {
                            TimelineDetails::Ready(l) => l.content.as_message().map(|m| {
                                let p = match &l.sender_profile {
                                    TimelineDetails::Ready(p) => Some(p),
                                    _ => None,
                                };
                                Said {
                                    id: l.sender.to_string(),
                                    who: p
                                        .and_then(|p| p.display_name.clone())
                                        .unwrap_or_else(|| l.sender.localpart().to_owned()),
                                    avatar: p.and_then(|p| p.avatar_url.clone()),
                                    body: clip(strip_reply_fallback(m.body()).trim(), 200)
                                        .replace('\n', " "),
                                    ts: l.timestamp.0.into(),
                                }
                            }),
                            _ => None,
                        };
                        (s.num_replies, latest)
                    }),
                    // ponytail: receipts on events we do not show (unknown kinds) are not shown
                    // either.
                    receipts: {
                        let mut r: Vec<(u64, String)> = e
                            .read_receipts()
                            .iter()
                            .filter(|(u, _)| Some(*u) != me.as_ref())
                            .map(|(u, r)| (r.ts.map(|t| t.0.into()).unwrap_or(0), u.to_string()))
                            .collect();
                        r.sort_by(|a, b| b.0.cmp(&a.0));
                        r.into_iter().map(|r| (r.1, r.0)).collect()
                    },
                    editable: e.is_editable()
                        && e.content().as_message().is_some_and(|m| {
                            matches!(
                                m.msgtype(),
                                MessageType::Text(_)
                                    | MessageType::Emote(_)
                                    | MessageType::Notice(_)
                            )
                        }),
                })
            })
            .collect();
        for i in &out {
            self.fetch_avatar(i.avatar.as_ref());
        }
        for (key, src, fmt) in thumbs {
            self.fetch_media(key, src, fmt, (800, 600));
        }
        for id in to_fetch {
            if self.replies_fetched.insert(id.to_string()) {
                let tl = tl.clone();
                crate::spawn(async move {
                    let _ = tl.fetch_details_for_event(&id).await;
                });
            }
        }
        out
    }

    /// The open room's timeline, to the view: only while that room is still the one it shows
    /// (another may have been opened since, whose own items are yet to come: the old room's
    /// must not fill it).
    pub(crate) fn push_items(&mut self, ui: &UiSender) {
        let Some(room) = self.live.as_ref().map(|l| l.2.room().room_id().to_owned()) else {
            return;
        };
        let items = self.items(false);
        static SHOWN: std::sync::Once = std::sync::Once::new();
        if !items.is_empty() {
            SHOWN.call_once(|| note(&format!("launch: a timeline shown by {:.0} ms", t() * 1e3)));
        }
        ui.send(move |m| {
            if m.selected.as_ref() == Some(&room) {
                m.set_items(items);
            }
        });
    }

    pub(crate) fn push_thread_items(&mut self, ui: &UiSender) {
        let Some((_, root)) = self.thread_of.clone() else {
            return;
        };
        let items = self.items(true);
        ui.send(move |m| {
            if m.thread.as_ref().is_some_and(|t| t.root == root) {
                m.within(true, |m| m.set_items(items));
            }
        });
    }
}

/// What each reacted-to message says (plain, and as HTML), by its id; empty while being looked up.
type Reacted = Arc<std::sync::Mutex<HashMap<matrix_sdk::ruma::OwnedEventId, (String, String)>>>;

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;")
}

/// A room's threads, the most recently active first, named by their first message and who sent it.
/// The first `n` characters, and on to the end of the word they stop in: a preview's link is whole
/// or absent. A long word counts as 20: it is likely a link, shown as a short pill, and what
/// follows it is wanted too. ponytail: a word is however long it is; cap it if a megabyte of
/// base64 turns up in a room list.
fn clip(s: &str, n: usize) -> &str {
    let (mut end, mut count) = (0, 0);
    for w in s.split_inclusive(char::is_whitespace) {
        if count >= n {
            break;
        }
        count += w.chars().count().min(20);
        end += w.len();
    }
    s[..end].trim_end()
}

#[test]
fn clip_keeps_words_whole() {
    assert_eq!(
        clip("see https://example.org/long now", 8),
        "see https://example.org/long"
    );
    assert_eq!(clip("short", 80), "short");
    assert_eq!(clip("héllo wörld", 5), "héllo");
    // (A permalink does not use the preview up: what follows its pill shows.)
    let link = format!(
        "(flagging https://matrix.to/#/{} in case it melts)",
        "x".repeat(120)
    );
    assert_eq!(clip(&link, 80), link);
}

pub(crate) async fn list_threads(room: &Room) -> Vec<ThreadRow> {
    // ponytail: a hadron room's threads are not listed (the list is the server's to give, and
    // no server holds the room); walk its event cache for thread roots if they are missed.
    if room.is_photon() {
        return vec![];
    }
    let service = ThreadListService::new(room.clone());
    // ponytail: the first page only (the room list shows the lately active, which are on it); the
    // threads panel pages on, with a service of its own.
    if let Err(e) = service.paginate().await {
        eprintln!("maser: threads: {e:?}");
    }
    thread_rows(&service)
}

/// The threads a list service has loaded so far, newest first.
pub(crate) fn thread_rows(service: &ThreadListService) -> Vec<ThreadRow> {
    use matrix_sdk::ruma::events::room::message::{MessageFormat, MessageType};
    // "Who: what they said" (its first line), as a room's preview; and, where it is formatted,
    // ("who: ", its HTML).
    let said = |e: &matrix_sdk_ui::timeline::thread_list_service::ThreadListItemEvent| {
        let m = e.content.as_ref()?.as_message()?;
        let body = clip(m.body().lines().next().unwrap_or(""), 80);
        let who = if e.is_own {
            tr("You").to_owned()
        } else {
            match &e.sender_profile {
                TimelineDetails::Ready(p) => p.display_name.clone(),
                _ => None,
            }
            .unwrap_or_else(|| e.sender.localpart().to_owned())
        };
        let html = match m.msgtype() {
            MessageType::Text(t) => t.formatted.as_ref(),
            MessageType::Notice(t) => t.formatted.as_ref(),
            MessageType::Emote(t) => t.formatted.as_ref(),
            _ => None,
        }
        .filter(|f| f.format == MessageFormat::Html)
        .map(|f| (format!("{who}: "), f.body.clone()));
        (!body.is_empty()).then(|| (format!("{who}: {body}"), html))
    };
    let full = |e: &matrix_sdk_ui::timeline::thread_list_service::ThreadListItemEvent| {
        let p = match &e.sender_profile {
            TimelineDetails::Ready(p) => Some(p),
            _ => None,
        };
        Said {
            id: e.sender.to_string(),
            who: p
                .and_then(|p| p.display_name.clone())
                .unwrap_or_else(|| e.sender.localpart().to_owned()),
            avatar: p.and_then(|p| p.avatar_url.clone()),
            body: e
                .content
                .as_ref()
                .and_then(|c| c.as_message())
                .map(|m| strip_reply_fallback(m.body()).chars().take(300).collect())
                .unwrap_or_default(),
            ts: e.timestamp.0.into(),
        }
    };
    service
        .items()
        .into_iter()
        .map(|t| {
            let (name, preview) = (said(&t.root_event), t.latest_event.as_ref().and_then(said));
            ThreadRow {
                root: t.root_event.event_id.to_string(),
                first: full(&t.root_event),
                latest: t.latest_event.as_ref().map(full),
                name_rich: name.as_ref().and_then(|n| n.1.clone()),
                name: name.map_or_else(|| tr("Thread").to_owned(), |n| n.0),
                rich: preview.as_ref().and_then(|p| p.1.clone()),
                preview: preview.map(|p| p.0),
                replies: t.num_replies,
                ts: t
                    .latest_event
                    .as_ref()
                    .unwrap_or(&t.root_event)
                    .timestamp
                    .0
                    .into(),
                unread: 0,
                notifs: 0,
            }
        })
        .collect()
}

/// How much of each thread we have not read, as the event cache counts it.
pub(crate) async fn thread_unread(room: &Room, rows: &mut [ThreadRow]) {
    for t in rows {
        if let Ok(root) = matrix_sdk::ruma::EventId::parse(&t.root)
            && let Some(ec) = room.client().event_cache()
            && let Ok((cache, _)) = ec.thread(room.room_id(), &root).await
        {
            t.unread = cache.num_unread_messages().await.unwrap_or(0);
            t.notifs = cache.num_unread_notifications().await.unwrap_or(0);
        }
    }
}

/// The room topic as (plain, html): MSC3765 `m.topic` blocks carry a text/html version.
pub(crate) async fn room_topic(room: &Room) -> Option<(String, Option<String>)> {
    let plain = room.topic()?;
    let html = match room.get_state_event_static::<RoomTopicEventContent>().await {
        Ok(Some(RawSyncOrStrippedState::Sync(raw))) => match raw.deserialize() {
            Ok(SyncStateEvent::Original(ev)) => {
                ev.content.topic_block.text.find_html().map(str::to_owned)
            }
            _ => None,
        },
        _ => None,
    };
    Some((plain, html))
}

pub(crate) fn save_session(file: &std::path::Path, client: &Client, saved: Saved) {
    if let Ok(bytes) = serde_json::to_vec(&(client.homeserver().to_string(), saved)) {
        files::write(file, &bytes);
    }
}

/// OIDC authorization-code login in a browser: the provider's page opens in another tab, which
/// it sends back to `callback.html` beside ours; that page tells this one (which has the client
/// the login was begun with) where it was sent, and closes.
#[cfg(target_arch = "wasm32")]
pub(crate) async fn oidc_login(client: &Client) -> anyhow_lite::Result<()> {
    use wasm_bindgen::{JsCast, closure::Closure};
    let js = |e: wasm_bindgen::JsValue| format!("{e:?}");
    let window = web_sys::window().ok_or("no window")?;
    let here = Url::parse(&window.location().href().map_err(js)?).map_err(|e| e.to_string())?;
    let redirect = here.join("callback.html").map_err(|e| e.to_string())?;
    // A provider (MAS) takes a web client's redirect only over https and on its `client_uri`'s
    // host: served over http (a developer's localhost) we are a native app with a loopback
    // redirect, as the desktop build is.
    let dev = redirect.scheme() == "http";
    let about = match dev {
        true => Url::parse("https://github.com/element-hq/maser").unwrap(),
        false => redirect.join("/").map_err(|e| e.to_string())?,
    };
    let metadata = ClientMetadata {
        client_name: Some(Localized::new("maser".to_owned(), [])),
        ..ClientMetadata::new(
            if dev {
                ApplicationType::Native
            } else {
                ApplicationType::Web
            },
            vec![OAuthGrantType::AuthorizationCode {
                redirect_uris: vec![redirect.clone()],
            }],
            Localized::new(about, None),
        )
    };
    let registration = ClientRegistrationData {
        metadata: Raw::new(&metadata).map_err(|e| e.to_string())?,
        static_registrations: None,
    };
    let oauth = client.oauth();
    let data = oauth
        .login(redirect, None, Some(registration), None)
        .build()
        .await
        .map_err(|e| e.to_string())?;
    let channel = web_sys::BroadcastChannel::new("maser-oidc").map_err(js)?;
    let (tx, rx) = tokio::sync::oneshot::channel::<String>();
    let mut tx = Some(tx);
    let heard =
        Closure::<dyn FnMut(web_sys::MessageEvent)>::new(move |e: web_sys::MessageEvent| {
            if let (Some(tx), Some(url)) = (tx.take(), e.data().as_string()) {
                let _ = tx.send(url);
            }
        });
    channel.set_onmessage(Some(heard.as_ref().unchecked_ref()));
    if !matches!(
        window.open_with_url_and_target(data.url.as_str(), "_blank"),
        Ok(Some(_))
    ) {
        channel.close();
        return Err(tr("The browser blocked the login page: allow pop-ups for this site").into());
    }
    let url = rx.await;
    channel.close();
    let url = Url::parse(&url.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    oauth
        .finish_login(UrlOrQuery::Url(url))
        .await
        .map_err(|e| e.to_string())
}

/// OIDC authorization-code login: register as a native app with a loopback
/// redirect, open the browser, catch the one redirect request, finish login.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) async fn oidc_login(client: &Client) -> anyhow_lite::Result<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let redirect = Url::parse(&format!(
        "http://127.0.0.1:{}/",
        listener.local_addr().map_err(|e| e.to_string())?.port()
    ))
    .map_err(|e| e.to_string())?;
    let metadata = ClientMetadata {
        client_name: Some(Localized::new("maser".to_owned(), [])),
        ..ClientMetadata::new(
            ApplicationType::Native,
            vec![OAuthGrantType::AuthorizationCode {
                redirect_uris: vec![redirect.clone()],
            }],
            Localized::new(
                Url::parse("https://github.com/element-hq/maser").unwrap(),
                None,
            ),
        )
    };
    let registration = ClientRegistrationData {
        metadata: Raw::new(&metadata).map_err(|e| e.to_string())?,
        static_registrations: None,
    };
    let oauth = client.oauth();
    let data = oauth
        .login(redirect.clone(), None, Some(registration), None)
        .build()
        .await
        .map_err(|e| e.to_string())?;
    eprintln!("maser: opening {}", data.url);
    match crate::env::var("BROWSER") {
        // BROWSER=true for tests
        Ok(browser) => {
            let _ = std::process::Command::new(browser)
                .arg(data.url.as_str())
                .spawn();
        }
        Err(_) => open_external(data.url.as_str()),
    }
    // One HTTP request: "GET /?code=...&state=... HTTP/1.1".
    let (mut sock, _) = listener.accept().await.map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; 8192];
    let n = tokio::io::AsyncReadExt::read(&mut sock, &mut buf)
        .await
        .map_err(|e| e.to_string())?;
    let path = String::from_utf8_lossy(&buf[..n])
        .split_whitespace()
        .nth(1)
        .unwrap_or("/")
        .to_owned();
    let _ = tokio::io::AsyncWriteExt::write_all(
        &mut sock,
        b"HTTP/1.1 200 OK\r\nContent-Type: \
        text/html\r\nConnection: close\r\n\r\n<p>Logged in to maser, you can close this \
        tab.</p>",
    )
    .await;
    let url = redirect.join(&path).map_err(|e| e.to_string())?;
    oauth
        .finish_login(UrlOrQuery::Url(url))
        .await
        .map_err(|e| e.to_string())
}

/// Open a URL in another tab.
#[cfg(target_arch = "wasm32")]
pub(crate) fn open_external(target: &str) {
    if let Some(w) = web_sys::window() {
        let _ = w.open_with_url_and_target(target, "_blank");
    }
}

/// Hand a URL or file path to the platform's default handler (browser, viewer).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn open_external(target: &str) {
    // Windows: rundll32 rather than `cmd /C start`, whose parser mangles `&` in query strings.
    let (cmd, args): (&str, &[&str]) = if cfg!(target_os = "macos") {
        ("open", &[])
    } else if cfg!(windows) {
        ("rundll32", &["url.dll,FileProtocolHandler"])
    } else {
        ("xdg-open", &[])
    };
    let _ = std::process::Command::new(cmd)
        .args(args)
        .arg(target)
        .spawn();
}

/// Someone else's request to verify with us: kept for `Cmd::VerifyAccept`, and the modal asks
/// (unless it is busy with another).
fn verify_asked(req: VerificationRequest, client: &Client, ui: UiSender, slot: Flow) {
    if req.we_started() || !matches!(req.state(), VerificationRequestState::Requested { .. }) {
        return;
    }
    let (me, them) = (
        client.user_id().map(ToOwned::to_owned),
        req.other_user_id().to_string(),
    );
    ui.send(move |m| {
        if m.verify == Verify::Idle {
            *slot.lock().unwrap() = (Some(req), None);
            let name = m.members.iter().find(|p| p.id == them);
            let name = name.map_or_else(|| them.clone(), |p| p.name.clone());
            (m.verify, m.verify_user) = (Verify::Asked, Some((me, them, name)));
        }
    });
}

/// Drive one verification request to its end, mirroring it into the modal. The side that did
/// not send the request starts SAS once both are ready (what Element does too). Current state
/// first: the change streams only carry later transitions, and accepting moves us to Ready at once.
pub(crate) async fn verify_flow(
    client: Client,
    req: VerificationRequest,
    ui: UiSender,
    slot: Flow,
) {
    *slot.lock().unwrap() = (Some(req.clone()), None);
    let set = |v: Verify| {
        if crate::env::var_os("MASER_TRACE").is_some() {
            eprintln!(
                "verify: t {:.3} {}",
                t(),
                match &v {
                    Verify::Idle => "idle",
                    Verify::Asked => "asked",
                    Verify::Busy(_) => "busy",
                    Verify::Emoji(_) => "emoji",
                    Verify::Done => "done",
                    Verify::Failed(e) => e,
                    Verify::Reset | Verify::Password | Verify::Key(_) => "reset",
                }
            );
        }
        ui.send(move |m| m.verify = v)
    };
    let mut states = req.changes();
    let mut st = req.state();
    let mut started = false;
    let trace = crate::env::var_os("MASER_TRACE").is_some();
    loop {
        if trace {
            eprintln!(
                "verify: t {:.3} request state {} (we started {})",
                t(),
                match &st {
                    VerificationRequestState::Created { .. } => "created",
                    VerificationRequestState::Requested { .. } => "requested",
                    VerificationRequestState::Ready { .. } => "ready",
                    VerificationRequestState::Transitioned { .. } => "transitioned",
                    VerificationRequestState::Done => "done",
                    VerificationRequestState::Cancelled(_) => "cancelled",
                },
                req.we_started()
            );
        }
        match st {
            VerificationRequestState::Ready { .. } => {
                if !req.we_started() && !started {
                    started = true;
                    match req.start_sas().await {
                        Ok(Some(_)) => {}
                        Ok(None) => {
                            if trace {
                                eprintln!("verify: t {:.3} start_sas: nothing started", t());
                            }
                        }
                        Err(e) => {
                            set(Verify::Failed(e.to_string()));
                            return;
                        }
                    }
                }
            }
            VerificationRequestState::Transitioned {
                verification: Verification::SasV1(sas),
            } => {
                slot.lock().unwrap().1 = Some(sas.clone());
                let mut states = sas.changes();
                let mut st = sas.state();
                loop {
                    if trace {
                        eprintln!(
                            "verify: t {:.3} sas state {}",
                            t(),
                            match &st {
                                SasState::Created { .. } => "created",
                                SasState::Started { .. } => "started",
                                SasState::Accepted { .. } => "accepted",
                                SasState::KeysExchanged { .. } => "keys exchanged",
                                SasState::Confirmed => "confirmed",
                                SasState::Done { .. } => "done",
                                SasState::Cancelled(_) => "cancelled",
                            }
                        );
                    }
                    match st {
                        // The other side started SAS (`we_started` on a SAS is about the request,
                        // not this).
                        SasState::Started { .. } => {
                            if let Err(e) = sas.accept().await {
                                set(Verify::Failed(e.to_string()));
                                return;
                            }
                        }
                        SasState::KeysExchanged {
                            emojis: Some(e), ..
                        } => set(Verify::Emoji(
                            e.emojis.iter().map(|e| (e.symbol, e.description)).collect(),
                        )),
                        SasState::KeysExchanged { emojis: None, .. } => {
                            let _ = sas.cancel().await;
                            set(Verify::Failed(
                                tr("The other device doesn't support emoji verification.").into(),
                            ));
                            return;
                        }
                        SasState::Done { .. } => {
                            // Our signature of them goes up now, and their keys are asked for
                            // again, so they show as verified at once.
                            let e = client.encryption();
                            let _ = e.send_queued_requests().await;
                            if !req.is_self_verification() {
                                let _ = e.request_user_identity(req.other_user_id()).await;
                            }
                            set(Verify::Done);
                            return;
                        }
                        SasState::Cancelled(c) => {
                            set(Verify::Failed(tf!("Cancelled: {0}", 0 = c.reason())));
                            return;
                        }
                        _ => {}
                    }
                    // (What a step queued in reply, in a room: sent now, not at the next e2ee sync.)
                    let _ = client.encryption().send_queued_requests().await;
                    st = match states.next().await {
                        Some(s) => s,
                        None => return,
                    };
                }
            }
            VerificationRequestState::Transitioned { .. } => {
                let _ = req.cancel().await;
                set(Verify::Failed(
                    tr("Only emoji verification is supported.").into(),
                ));
                return;
            }
            VerificationRequestState::Done => {
                set(Verify::Done);
                return;
            }
            VerificationRequestState::Cancelled(c) => {
                set(Verify::Failed(tf!("Cancelled: {0}", 0 = c.reason())));
                return;
            }
            _ => {}
        }
        st = match states.next().await {
            Some(s) => s,
            None => return,
        };
    }
}

/// Fetch + decode an image off to the side, downscaled to fit `max` (0 = as is); the UI gets it
/// through `tx`.
pub(crate) fn fetch_image(
    media: matrix_sdk::Media,
    ui: UiSender,
    tx: UnboundedSender<(String, Arc<Image>)>,
    key: String,
    source: MediaSource,
    format: MediaFormat,
    max: (u32, u32),
) {
    crate::spawn(async move {
        // (The key is `t:` or `f:` and the attachment's own.)
        let Ok(bytes) = download(&media, &ui, &key[2..], source, format).await else {
            return;
        };
        let Ok(mut decoded) = image::load_from_memory(&bytes) else {
            return;
        };
        if max.0 > 0 && (decoded.width() > max.0 || decoded.height() > max.1) {
            decoded = decoded.thumbnail(max.0, max.1);
        }
        let rgba = decoded.to_rgba8();
        let _ = tx.send((
            key,
            Arc::new(Image::from_rgba_unmultiplied(
                [rgba.width() as usize, rgba.height() as usize],
                &rgba,
            )),
        ));
    });
}

/// An animated GIF's frames to the UI (`anim_set`) as textures fitted to `max` pixels a side, each
/// with when it ends (seconds from the start); none if it is not one, or is a single frame.
// ponytail: GIF only (no animated WebP or APNG); frames stay for the session and stop at ~64 MB of
// pixels an image.
pub(crate) fn fetch_anim(
    media: matrix_sdk::Media,
    ui: UiSender,
    key: String,
    source: MediaSource,
    max: u32,
) {
    crate::spawn(async move {
        let bytes = media
            .get_media_content(
                &MediaRequestParameters {
                    source,
                    format: MediaFormat::File,
                },
                true,
            )
            .await
            .unwrap_or_default();
        let (ctx, name) = (ui.ctx.clone(), key.clone());
        let frames = crate::spawn_blocking(move || {
            use image::AnimationDecoder;
            let (mut out, mut end, mut budget) = (vec![], 0.0, 64i64 << 20);
            let Ok(dec) = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(&bytes)) else {
                return out;
            };
            for f in dec.into_frames().map_while(Result::ok) {
                // (As browsers do: a delay too short to mean it is a tenth of a second.)
                let (n, d) = f.delay().numer_denom_ms();
                let ms = n as f64 / d.max(1) as f64;
                end += if ms < 20.0 { 0.1 } else { ms / 1000.0 };
                let mut img = image::DynamicImage::ImageRgba8(f.into_buffer());
                if img.width() > max || img.height() > max {
                    img = img.thumbnail(max, max);
                }
                let rgba = img.to_rgba8();
                budget -= rgba.len() as i64;
                if budget < 0 {
                    break;
                }
                out.push((
                    ctx.load_texture(
                        &name,
                        Image::from_rgba_unmultiplied(
                            [rgba.width() as usize, rgba.height() as usize],
                            &rgba,
                        ),
                        egui::TextureOptions::LINEAR,
                    ),
                    end,
                ));
            }
            if out.len() < 2 {
                out.clear();
            }
            out
        })
        .await
        .unwrap_or_default();
        ui.send(move |_| anim_set(key, frames));
    });
}

/// What an attachment is known by (`Media::key`): its URI.
pub(crate) fn media_key(source: &MediaSource) -> String {
    match source {
        MediaSource::Plain(u) => u.to_string(),
        MediaSource::Encrypted(f) => f.url.to_string(),
    }
}

/// Media from the cache or the server; while it comes from the server, how much is here shows
/// on the attachment known by `key` (`Maser::downloads`).
pub(crate) async fn download(
    media: &matrix_sdk::Media,
    ui: &UiSender,
    key: &str,
    source: MediaSource,
    format: MediaFormat,
) -> matrix_sdk::Result<Vec<u8>> {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    // The last percentage told (one message a percent, not a chunk); 0 until there is one to clear.
    // ponytail: a response without a Content-Length (total 0) shows no bar; fall back to the
    // event's size if servers omit it.
    let told = Arc::new(AtomicU64::new(0));
    let request = MediaRequestParameters { source, format };
    let mut get = media.get_media_content(&request, true);
    let mut progress = get.subscribe_to_recv_progress();
    let report = {
        let (ui, key, told) = (ui.clone(), key.to_owned(), told.clone());
        async move {
            while let Some(p) = progress.next().await {
                let pct = (p.current as u64 * 100)
                    .checked_div(p.total as u64)
                    .unwrap_or(0)
                    .max(1);
                if p.total > 0 && told.swap(pct, Relaxed) != pct {
                    let key = key.clone();
                    ui.send(move |m| {
                        m.downloads.insert(key, pct as f32 / 100.0);
                    });
                }
            }
        }
    };
    let out = {
        use futures_util::future::{Either, select};
        match select(std::pin::pin!(get.into_future()), std::pin::pin!(report)).await {
            Either::Left((out, _)) => out,
            // (The progress stream ended first: the request is still to be waited for.)
            Either::Right(((), get)) => get.await,
        }
    };
    if told.load(Relaxed) > 0 {
        let key = key.to_owned();
        ui.send(move |m| {
            m.downloads.remove(&key);
        });
    }
    out
}

/// A message's attachment (image, video, file, audio) as the UI has one; what to fetch for its
/// thumbnail is added to `thumbs`.
pub(crate) fn attachment(
    m: &matrix_sdk::ruma::events::room::message::MessageType,
    thumbs: &mut Vec<(String, MediaSource, MediaFormat)>,
) -> Option<Media> {
    use matrix_sdk::ruma::{UInt, events::room::message::MessageType};
    // Thumbnail: the sender's one for encrypted media (servers can't make one), else a server
    // scale.
    let mut media = |source: &MediaSource,
                     tsrc: Option<&MediaSource>,
                     blurhash: Option<&String>,
                     w: Option<UInt>,
                     h: Option<UInt>,
                     video: bool,
                     body: &str,
                     filename: Option<&String>,
                     size: Option<UInt>| {
        let key = media_key(source);
        let fmt = MediaFormat::Thumbnail(MediaThumbnailSettings::with_method(
            Method::Scale,
            800u32.into(),
            600u32.into(),
        ));
        match (source, tsrc) {
            (_, Some(t @ MediaSource::Encrypted(_))) => {
                thumbs.push((format!("t:{key}"), t.clone(), MediaFormat::File))
            }
            (_, Some(t)) => thumbs.push((format!("t:{key}"), t.clone(), fmt)),
            (MediaSource::Plain(_), None) if !video => {
                thumbs.push((format!("t:{key}"), source.clone(), fmt))
            }
            (MediaSource::Encrypted(_), None) if !video => {
                thumbs.push((format!("t:{key}"), source.clone(), MediaFormat::File))
            }
            _ => {}
        }
        let caption = filename.filter(|f| *f != body).map(|_| body.to_owned());
        Media {
            key,
            source: source.clone(),
            blurhash: blurhash.cloned(),
            w: w.map(u64::from).unwrap_or(0) as u32,
            h: h.map(u64::from).unwrap_or(0) as u32,
            video,
            file: false,
            size: size.map(u64::from).unwrap_or(0),
            mime: String::new(),
            caption,
            name: filename.cloned().unwrap_or_else(|| body.to_owned()),
            voice: None,
        }
    };
    match m {
        MessageType::Image(c) => {
            let i = c.info.as_deref();
            Some(Media {
                mime: i.and_then(|i| i.mimetype.clone()).unwrap_or_default(),
                ..media(
                    &c.source,
                    i.and_then(|i| i.thumbnail_source.as_ref()),
                    i.and_then(|i| i.blurhash.as_ref()),
                    i.and_then(|i| i.width),
                    i.and_then(|i| i.height),
                    false,
                    &c.body,
                    c.filename.as_ref(),
                    i.and_then(|i| i.size),
                )
            })
        }
        MessageType::Video(c) => {
            let i = c.info.as_deref();
            Some(media(
                &c.source,
                i.and_then(|i| i.thumbnail_source.as_ref()),
                i.and_then(|i| i.blurhash.as_ref()),
                i.and_then(|i| i.width),
                i.and_then(|i| i.height),
                true,
                &c.body,
                c.filename.as_ref(),
                i.and_then(|i| i.size),
            ))
        }
        // Files and audio: a card, no thumbnail (built as a video so none is fetched).
        MessageType::File(c) => {
            let i = c.info.as_deref();
            Some(Media {
                video: false,
                file: true,
                mime: i.and_then(|i| i.mimetype.clone()).unwrap_or_default(),
                ..media(
                    &c.source,
                    None,
                    None,
                    None,
                    None,
                    true,
                    &c.body,
                    c.filename.as_ref(),
                    i.and_then(|i| i.size),
                )
            })
        }
        MessageType::Audio(c) => {
            let i = c.info.as_deref();
            // A voice message (or any audio that says how it sounds): its length and waveform.
            let voice = (c.voice.is_some() || c.audio.is_some()).then(|| {
                let length = c.audio.as_ref().map(|a| a.duration);
                let length = length.or(i.and_then(|i| i.duration)).unwrap_or_default();
                let bars = c.audio.iter().flat_map(|a| &a.waveform);
                let wave = bars.map(|b| u64::from(b.get()) as f32 / 1024.0).collect();
                (length.as_secs_f64(), wave)
            });
            Some(Media {
                video: false,
                file: true,
                mime: i.and_then(|i| i.mimetype.clone()).unwrap_or_default(),
                voice,
                ..media(
                    &c.source,
                    None,
                    None,
                    None,
                    None,
                    true,
                    &c.body,
                    c.filename.as_ref(),
                    i.and_then(|i| i.size),
                )
            })
        }
        _ => None,
    }
}

/// A room's attachments, oldest first: (the attachment, who sent it, when, its event).
// ponytail: the newest 1000 events at most (decrypted here; a server's URL filter cannot see into
// encrypted rooms), stopping at 60 files; page further back on demand if rooms need their whole
// history.
pub(crate) async fn list_files(
    room: Room,
    ui: UiSender,
    tx: UnboundedSender<(String, Arc<Image>)>,
) -> Vec<(Media, Member, u64, String)> {
    use matrix_sdk::ruma::events::{
        AnySyncMessageLikeEvent, AnySyncTimelineEvent, SyncMessageLikeEvent,
    };
    let (mut out, mut from, mut thumbs) = (vec![], None::<String>, vec![]);
    for _ in 0..10 {
        let mut opts = matrix_sdk::room::MessagesOptions::backward().from(from.as_deref());
        opts.limit = 100u32.into();
        let Ok(page) = room.messages(opts).await else {
            break;
        };
        for ev in &page.chunk {
            let Ok(AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomMessage(
                SyncMessageLikeEvent::Original(m),
            ))) = ev.raw().deserialize()
            else {
                continue;
            };
            let Some(media) = attachment(&m.content.msgtype, &mut thumbs) else {
                continue;
            };
            let (name, avatar) = match room.get_member_no_sync(&m.sender).await {
                Ok(Some(p)) => (p.name().to_owned(), p.avatar_url().map(|u| u.to_owned())),
                _ => (m.sender.localpart().to_owned(), None),
            };
            let who = Member {
                id: m.sender.to_string(),
                name,
                avatar,
                resolved: true,
            };
            out.push((
                media,
                who,
                m.origin_server_ts.0.into(),
                m.event_id.to_string(),
            ));
        }
        from = page.end;
        if from.is_none() || out.len() >= 60 {
            break;
        }
    }
    for (key, src, fmt) in thumbs {
        fetch_image(
            room.client().media(),
            ui.clone(),
            tx.clone(),
            key,
            src,
            fmt,
            (800, 600),
        );
    }
    out.reverse();
    out
}
