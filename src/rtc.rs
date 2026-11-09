//! MatrixRTC voice calls over the cascading SFU (csfu).
//!
//! Signalling is matrix-rust-rtc (memberships, media keys, the call engine); media is
//! csfu-client (WebTransport pub/sub, SFrame, Opus); microphone and speaker are cpal. Audio only:
//! there is no native video codec in csfu-client yet.
//!
//! One connection per call, to the SFU we publish on (`MASER_SFU`). Peers' tracks are pulled
//! through it: each peer's membership names its own SFU (`service_url`), which we hand to ours as
//! the origin to cascade from. Addresses are `HKDF(sender key, identity, label)`, so a peer is
//! subscribable only once its media key has arrived over to-device; the key ring and the
//! membership list drive one reconcile loop.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use csfu_client::media::{OPUS_BATCH, OPUS_FRAME_SAMPLES, OpusPipeline, pack_opus_batch, unpack_opus_batch};
use csfu_client::sframe::Encryptor;
use csfu_client::transport::{SfuClient, class_for_label, send_priority};
use csfu_proto::address::{derive_address, derive_track_address, rtc_backend_identity, track};
use csfu_proto::media::{FLAG_DISPOSABLE, FLAG_KEYFRAME};
use csfu_proto::version::RTC_TRANSPORT_TYPE;
use csfu_proto::{Address, CsfuUrl, StreamMeta, TrackInfo, TrackKind};
use csfu_transport::SendOpts;
use futures_util::StreamExt;
use matrix_rtc_call::{CallJoinOptions, CallStatus, JoinTransport, RtcClient};
use matrix_rtc_call_sdk::{AttachOptions, CallEvent, attach_media};
use matrix_rtc_core::compat::MembershipFormat;
use matrix_rtc_core::{EventOrigin, IdentitySubject, JoinedMembership, LeaveSessionParams, RoomOptions, RtcIdentityMapper, RtcTransport, UnsupportedTransport};
use matrix_rtc_matrix_sdk::SdkMatrixBackend;
use matrix_rtc_transport::{
    AudioFrame, ConnectionContext, ConnectionEvent, FrameKeyRing, FrameStream, LocalTrackHandle, MediaKeyHandler, MediaStreamKind, MediaTransport, OwnFocusTransport, PublishOptions,
    RemoteTrackHandle, TransportConnection, TransportError, pool,
};
use tokio::sync::{Notify, broadcast, mpsc, watch};
use tokio::task::JoinHandle;

/// What the UI shows for the call in progress.
#[derive(Clone, Default, PartialEq)]
pub struct CallState {
    pub status: String,
    /// Display names of everyone in the call, ourselves first.
    pub participants: Vec<String>,
    pub muted: bool,
    pub ended: bool,
}

/// A call we are in; dropping it hangs up.
pub struct Call {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    mute: watch::Sender<bool>,
}

impl Call {
    pub fn set_muted(&self, muted: bool) {
        let _ = self.mute.send(muted);
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

type Ui = Arc<dyn Fn(CallState) + Send + Sync>;

/// Join the room's call (`m.call#ROOM`), publishing the microphone on the SFU at `authority`.
pub fn start(client: matrix_sdk::Client, room_id: String, authority: String, ui: Ui) -> Call {
    if std::env::var_os("MASER_TRACE").is_some() {
        struct Stderr;
        impl log::Log for Stderr {
            fn enabled(&self, m: &log::Metadata) -> bool { m.level() <= log::Level::Info || m.target().ends_with("::keys") || m.target().ends_with("::encryption") }
            fn log(&self, r: &log::Record) { if self.enabled(r.metadata()) { eprintln!("rtc: t {:.3} {} {}: {}", crate::t(), r.level(), r.target(), r.args()); } }
            fn flush(&self) {}
        }
        if log::set_logger(&Stderr).is_ok() { log::set_max_level(log::LevelFilter::Trace); }
    }
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
    let (mute, mute_rx) = watch::channel(false);
    tokio::spawn(async move {
        if let Err(e) = run(client, room_id, authority, ui.clone(), stop_rx, mute_rx).await {
            ui(CallState { status: format!("Call failed: {e}"), ended: true, ..Default::default() });
        }
    });
    Call { stop: Some(stop_tx), mute }
}

async fn run(
    client: matrix_sdk::Client,
    room_id: String,
    authority: String,
    ui: Ui,
    mut stop: tokio::sync::oneshot::Receiver<()>,
    mut mute: watch::Receiver<bool>,
) -> Result<(), String> {
    let own_user_id = client.user_id().ok_or("not logged in")?.to_string();
    let own_device_id = client.device_id().ok_or("no device id")?.to_string();
    let backend = Arc::new(SdkMatrixBackend::new(client));
    let rtc = RtcClient::new(backend);
    // Room state (the pre-sticky Element Call format): neither test Synapse nor matrix.org has
    // MSC4354 sticky events on, which the MSC format needs.
    let room = rtc.room(room_id.clone(), RoomOptions { format: MembershipFormat::RoomState }).await.map_err(|e| e.to_string())?;
    room.seeded().await;
    let transport = RtcTransport::Unsupported(UnsupportedTransport {
        transport_type: RTC_TRANSPORT_TYPE.into(),
        extra_fields: BTreeMap::from([("service_url".to_owned(), serde_json::Value::String(authority.clone()))]),
    });
    let opts = CallJoinOptions::new().transport(JoinTransport::Custom(transport));
    let members = room.observe(&opts.join.slot_id).await;
    let call = room.join_call(opts).await.map_err(|e| e.to_string())?;

    let keys = Arc::new(Keys::default());
    let csfu = Arc::new(Csfu { authority, members, keys: keys.clone() });
    let handler = Arc::new(MediaKeyHandler::with_ring(keys));
    let mapper: RtcIdentityMapper = Arc::new(|s: &IdentitySubject<'_>| s.device_id.map(|d| rtc_backend_identity(s.user_id, d, s.member_id)));
    let att = attach_media(
        &call,
        csfu,
        handler,
        AttachOptions {
            own_user_id: own_user_id.clone(),
            own_device_id,
            identity_mapper: mapper,
            stability: Default::default(),
            own_reconnect_budget: pool::OWN_RECONNECT_BUDGET,
            sfu_fallback: false,
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    let engine = att.engine;
    let mut events = att.events;
    let mut status = call.subscribe_status();
    let mut participants = engine.subscribe_participants();
    let trace = std::env::var_os("MASER_TRACE").is_some();

    // The own connection comes up asynchronously; the engine refuses a publish until then.
    let mic = loop {
        tokio::select! {
            r = engine.publish(PublishOptions::microphone()) => match r {
                Ok(m) => break Some(m),
                Err(_) => tokio::time::sleep(Duration::from_millis(300)).await,
            },
            _ = &mut stop => break None,
            _ = status.changed() => if matches!(*status.borrow(), CallStatus::Ended { .. }) { break None },
        }
    };
    let mut state = CallState::default();
    let audio = match mic.as_ref().map(|m| Audio::start(m.clone())) {
        Some(Ok(a)) => Some(a),
        Some(Err(e)) => { state.status = format!("No audio: {e}"); None }
        None => None,
    };
    let no_audio = audio.is_none().then(|| state.status.clone());

    let push = |state: &mut CallState, status: &CallStatus, who: &[matrix_rtc_call_sdk::Participant]| {
        if trace { eprintln!("rtc: t {:.3} status {status:?} participants {}", crate::t(), who.len()); }
        state.status = match status {
            CallStatus::Connecting => "Connecting…".into(),
            CallStatus::Calling { .. } => "Calling…".into(),
            CallStatus::Connected { .. } => "In call".into(),
            CallStatus::Ended { reason } => format!("Call ended ({reason:?})"),
        };
        if let Some(n) = &no_audio && !n.is_empty() { state.status = format!("{} ({n})", state.status); }
        state.participants = who.iter().map(|p| if p.is_local { "you".to_owned() } else { p.user_id.clone() }).collect();
        state.participants.sort_by_key(|p| p != "you");
        ui(state.clone());
    };
    push(&mut state, &status.borrow(), &participants.borrow());
    if mic.is_some() {
        loop {
            tokio::select! {
                _ = &mut stop => break,
                _ = status.changed() => {
                    let s = status.borrow().clone();
                    push(&mut state, &s, &participants.borrow());
                    if matches!(s, CallStatus::Ended { .. }) { break }
                }
                _ = participants.changed() => { let s = status.borrow().clone(); push(&mut state, &s, &participants.borrow()); }
                Ok(()) = mute.changed() => {
                    let m = *mute.borrow();
                    let _ = engine.set_local_muted(MediaStreamKind::Microphone, m).await;
                    state.muted = m;
                    ui(state.clone());
                }
                ev = events.recv() => match ev {
                    Ok(ref ev) if trace && { eprintln!("rtc: t {:.3} {ev:?}", crate::t()); false } => {}
                    Ok(CallEvent::StreamStarted { member_id, kind: MediaStreamKind::Microphone }) => {
                        if let (Some(a), Some(h)) = (&audio, engine.remote_track(&member_id, MediaStreamKind::Microphone)) && let Some(frames) = h.audio_frames() { a.play(member_id, frames); }
                    }
                    Ok(CallEvent::StreamStopped { member_id, kind: MediaStreamKind::Microphone }) => if let Some(a) = &audio { a.stop(&member_id); },
                    Ok(CallEvent::KeyDiscarded { member_id, reason, .. }) => { state.status = format!("Key from {member_id} refused: {reason}"); ui(state.clone()); }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
    drop(audio);
    engine.shutdown().await;
    if let Some(c) = att.own_connection { let _ = c.close().await; }
    let _ = call.leave(LeaveSessionParams::new()).await;
    room.close().await;
    state.ended = true;
    if !state.status.starts_with("Call ended") { state.status = "Call ended".into(); }
    ui(state);
    Ok(())
}

// ---- the csfu media transport ----

/// Media keys by transport identity and index: the ring the core's key handler fills, and what
/// addresses are derived from.
#[derive(Default)]
struct Keys {
    map: Mutex<HashMap<String, BTreeMap<u8, Vec<u8>>>>,
    changed: Notify,
}

#[async_trait]
impl FrameKeyRing for Keys {
    fn ring_size(&self) -> u16 { 256 }
    async fn set_key(&self, identity: &str, index: u8, key: Vec<u8>) -> bool {
        if std::env::var_os("MASER_TRACE").is_some() { eprintln!("rtc: t {:.3} ring set_key {identity} {index}", crate::t()); }
        self.map.lock().unwrap().entry(identity.to_owned()).or_default().insert(index, key);
        self.changed.notify_one();
        if std::env::var_os("MASER_TRACE").is_some() { eprintln!("rtc: t {:.3} ring set_key done", crate::t()); }
        true
    }
}

struct Csfu {
    /// The SFU we publish on, `host:port`.
    authority: String,
    members: watch::Receiver<Vec<JoinedMembership>>,
    keys: Arc<Keys>,
}

fn service_url(t: &RtcTransport) -> Option<&str> {
    match t {
        RtcTransport::Unsupported(u) if u.transport_type == RTC_TRANSPORT_TYPE => u.extra_fields.get("service_url")?.as_str(),
        _ => None,
    }
}

fn device_of(m: &JoinedMembership) -> Option<&str> {
    match &m.origin {
        EventOrigin::Encrypted { sender_device_id: Some(d) } => Some(d),
        EventOrigin::Claimed { device_id } => Some(device_id),
        _ => None,
    }
}

#[async_trait]
impl MediaTransport for Csfu {
    fn transport_type(&self) -> &'static str { RTC_TRANSPORT_TYPE }

    /// Every csfu member shares our one connection: their media cascades through our SFU.
    fn connection_key(&self, transport: &RtcTransport, _publisher: &str) -> Option<String> {
        service_url(transport).map(|_| self.authority.clone())
    }

    fn remote_identity(&self, m: &JoinedMembership) -> Option<String> {
        Some(rtc_backend_identity(&m.sender, device_of(m)?, &m.member_id))
    }

    async fn connect(&self, key: &str, ctx: &ConnectionContext) -> Result<(Box<dyn TransportConnection>, mpsc::UnboundedReceiver<ConnectionEvent>), TransportError> {
        let (c, rx) = self.connect_own(key, ctx).await?;
        Ok((Box::new(c), rx))
    }
}

#[async_trait]
impl OwnFocusTransport for Csfu {
    type Connection = Conn;

    async fn connect_own(&self, key: &str, ctx: &ConnectionContext) -> Result<(Conn, mpsc::UnboundedReceiver<ConnectionEvent>), TransportError> {
        let c = self.prepare_own(key, ctx);
        let rx = c.reconnect(false).await?;
        Ok((c, rx))
    }

    fn prepare_own(&self, _key: &str, ctx: &ConnectionContext) -> Conn {
        let m = &ctx.member;
        Conn(Arc::new(Inner {
            authority: self.authority.clone(),
            own_member_id: m.member_id.clone(),
            own_identity: rtc_backend_identity(&m.user_id, &m.device_id, &m.member_id),
            members: self.members.clone(),
            keys: self.keys.clone(),
            endpoint: tokio::sync::Mutex::new(None),
            sfu: Mutex::new(None),
            events: Mutex::new(None),
            local_index: Mutex::new(None),
            mic: Mutex::new(None),
            epoch: watch::channel(None).0,
            tracks: Mutex::new(HashMap::new()),
            remotes: Mutex::new(HashMap::new()),
            tasks: Mutex::new(Vec::new()),
        }))
    }
}

/// One session with our SFU.
#[derive(Clone)]
pub struct Conn(Arc<Inner>);

struct Inner {
    authority: String,
    own_member_id: String,
    own_identity: String,
    members: watch::Receiver<Vec<JoinedMembership>>,
    keys: Arc<Keys>,
    endpoint: tokio::sync::Mutex<Option<csfu_transport::Endpoint<csfu_transport::endpoint_side::Client>>>,
    sfu: Mutex<Option<Arc<SfuClient>>>,
    events: Mutex<Option<mpsc::UnboundedSender<ConnectionEvent>>>,
    /// The key index our frames carry (set by the key handler once a key is usable).
    local_index: Mutex<Option<u8>>,
    mic: Mutex<Option<Arc<Mic>>>,
    /// What the microphone sender encrypts with and publishes under; `None` until published.
    epoch: watch::Sender<Option<Epoch>>,
    /// Subscribed track addresses (every key epoch of a peer) to the peer's track.
    tracks: Mutex<HashMap<Address, Arc<Remote>>>,
    /// Peers by identity.
    remotes: Mutex<HashMap<String, Arc<Remote>>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

#[derive(Clone)]
struct Epoch {
    kid: u8,
    key: Vec<u8>,
    addr: Address,
    sfu: Arc<SfuClient>,
}

impl Inner {
    fn emit(&self, ev: ConnectionEvent) {
        if let Some(tx) = self.events.lock().unwrap().as_ref() { let _ = tx.send(ev); }
    }

    fn spawn(&self, task: impl std::future::Future<Output = ()> + Send + 'static) {
        self.tasks.lock().unwrap().push(tokio::spawn(task));
    }

    fn abort_all(&self) {
        for t in self.tasks.lock().unwrap().drain(..) { t.abort(); }
    }
}

#[async_trait]
impl TransportConnection for Conn {
    fn connection_key(&self) -> &str { &self.0.authority }

    async fn publish(&self, options: PublishOptions) -> Result<Arc<dyn LocalTrackHandle>, TransportError> {
        if options.kind != MediaStreamKind::Microphone {
            return Err(TransportError::Unsupported("csfu: audio only for now".into()));
        }
        let (tx, rx) = mpsc::channel(8);
        let mic = Arc::new(Mic { frames: tx, muted: AtomicBool::new(options.muted), inner: Arc::downgrade(&self.0) });
        *self.0.mic.lock().unwrap() = Some(mic.clone());
        let (inner, epoch) = (self.0.clone(), self.0.epoch.subscribe());
        tokio::spawn(send_loop(inner, rx, epoch)); // ends with the handle's channel, not the session

        self.0.keys.changed.notify_one();
        Ok(mic)
    }

    fn set_local_key_index(&self, key_index: u8) {
        if std::env::var_os("MASER_TRACE").is_some() { eprintln!("rtc: t {:.3} local key index {key_index}", crate::t()); }
        *self.0.local_index.lock().unwrap() = Some(key_index);
        self.0.keys.changed.notify_one();
        if std::env::var_os("MASER_TRACE").is_some() { eprintln!("rtc: t {:.3} local key index {key_index} set", crate::t()); }
    }

    async fn reconnect(&self, _fresh_token: bool) -> Result<mpsc::UnboundedReceiver<ConnectionEvent>, TransportError> {
        let inner = &self.0;
        let mut ep = inner.endpoint.lock().await;
        if ep.is_none() {
            *ep = Some(SfuClient::endpoint().map_err(|e| TransportError::Connect(format!("{e:?}")))?);
        }
        let sfu = SfuClient::connect(ep.as_ref().unwrap(), &inner.authority).await.map_err(|e| TransportError::Connect(format!("{e:?}")));
        if std::env::var_os("MASER_TRACE").is_some() { eprintln!("rtc: t {:.3} csfu connect {} -> {:?}", crate::t(), inner.authority, sfu.as_ref().err()); }
        let sfu = sfu?;
        drop(ep);
        inner.abort_all();
        // A new session knows nothing: every peer is re-watched and the microphone republished.
        inner.tracks.lock().unwrap().clear();
        inner.remotes.lock().unwrap().clear();
        let _ = inner.epoch.send(None);
        *inner.sfu.lock().unwrap() = Some(sfu.clone());
        let (tx, rx) = mpsc::unbounded_channel();
        *inner.events.lock().unwrap() = Some(tx);
        inner.spawn(recv_loop(inner.clone(), sfu.clone()));
        inner.spawn(reconcile(inner.clone(), sfu));
        Ok(rx)
    }

    async fn close(&self) -> Result<(), TransportError> {
        self.0.abort_all();
        *self.0.sfu.lock().unwrap() = None;
        let _ = self.0.epoch.send(None);
        self.0.emit(ConnectionEvent::Closed { message: "left".into() });
        Ok(())
    }
}

/// A control-plane round trip, bounded: an SFU that stops answering must not wedge the loop.
async fn bounded<T>(what: &str, f: impl std::future::Future<Output = Result<T, csfu_client::transport::ClientError>>) -> Option<T> {
    match tokio::time::timeout(Duration::from_secs(5), f).await {
        Ok(Ok(v)) => Some(v),
        Ok(Err(e)) => { if std::env::var_os("MASER_TRACE").is_some() { eprintln!("rtc: t {:.3} {what} failed: {e:?}", crate::t()); } None }
        Err(_) => { if std::env::var_os("MASER_TRACE").is_some() { eprintln!("rtc: t {:.3} {what} timed out", crate::t()); } None }
    }
}

/// Keep publications and subscriptions in step with the keys and memberships we know.
async fn reconcile(inner: Arc<Inner>, sfu: Arc<SfuClient>) {
    let mut members = inner.members.clone();
    let mut publications = sfu.take_publications();
    let mut watched: HashMap<Address, String> = HashMap::new(); // root -> identity
    let trace = std::env::var_os("MASER_TRACE").is_some();
    let mut muted: HashMap<String, bool> = HashMap::new();
    loop {
        // Our microphone: publish under the current key, re-announce on mute changes.
        let own = inner.local_index.lock().unwrap().and_then(|i| inner.keys.map.lock().unwrap().get(&inner.own_identity)?.get(&i).map(|k| (i, k.clone())));
        let mic = inner.mic.lock().unwrap().clone();
        if trace { eprintln!("rtc: t {:.3} reconcile: own key {:?} mic {} epoch {:?} members {}", crate::t(), own.as_ref().map(|(i, _)| i), mic.is_some(), inner.epoch.borrow().as_ref().map(|e| e.kid), members.borrow().len()); }
        if let (Some((kid, key)), Some(mic)) = (own, mic) {
            let addr = derive_track_address(&inner.own_identity, &key, track::AUDIO);
            let current = inner.epoch.borrow().as_ref().map(|e| e.kid);
            if trace && current != Some(kid) { eprintln!("rtc: t {:.3} publishing under key {kid}", crate::t()); }
            if current != Some(kid) && bounded("publish", sfu.publish(addr, StreamMeta::default())).await.is_some() {
                let _ = inner.epoch.send(Some(Epoch { kid, key: key.clone(), addr, sfu: sfu.clone() }));
            }
            let is_muted = mic.muted.load(Ordering::Relaxed);
            if muted.get("") != Some(&is_muted) || current != Some(kid) {
                let info = TrackInfo { label: track::AUDIO.into(), kind: TrackKind::Audio, muted: is_muted, width: None, height: None };
                if bounded("announce", sfu.announce(derive_address(&inner.own_identity, &key), vec![info])).await.is_some() { muted.insert(String::new(), is_muted); }
            }
        }

        // Peers: everyone else in the slot whose key we hold.
        let mut present = HashSet::new();
        let snapshot = members.borrow().clone();
        for m in snapshot.iter().filter(|m| m.member_id != inner.own_member_id) {
            let (Some(device), Some(origin)) = (device_of(m), m.transports.iter().find_map(service_url)) else { continue };
            let identity = rtc_backend_identity(&m.sender, device, &m.member_id);
            present.insert(identity.clone());
            let keys = inner.keys.map.lock().unwrap().get(&identity).cloned().unwrap_or_default();
            for (kid, key) in keys {
                let root = derive_address(&identity, &key);
                if watched.contains_key(&root) { continue }
                let Some(tracks) = bounded("watch", sfu.watch(root, &CsfuUrl::new(origin, root).to_string())).await else { continue };
                watched.insert(root, identity.clone());
                subscribe(&inner, &sfu, &identity, kid, &key, origin, &tracks, &mut muted).await;
            }
        }
        let known: Vec<String> = inner.remotes.lock().unwrap().keys().cloned().collect();
        for identity in known {
            if !present.contains(&identity) {
                inner.remotes.lock().unwrap().remove(&identity);
                inner.tracks.lock().unwrap().retain(|_, r| r.identity != identity);
                for root in watched.iter().filter(|(_, i)| **i == identity).map(|(r, _)| *r).collect::<Vec<_>>() { watched.remove(&root); let _ = sfu.unwatch(root).await; }
                inner.emit(ConnectionEvent::TrackRemoved { identity: identity.clone(), kind: MediaStreamKind::Microphone });
                inner.emit(ConnectionEvent::RemoteLeft { identity });
            }
        }

        tokio::select! {
            _ = inner.keys.changed.notified() => {}
            _ = members.changed() => {}
            Some((root, tracks)) = async { match &mut publications { Some(rx) => rx.recv().await, None => std::future::pending().await } } => {
                // A peer's track set changed (mute, or a track added); its key is whatever we watched the root under.
                if let Some(identity) = watched.get(&root).cloned() {
                    let origin = members.borrow().iter().find(|m| device_of(m).is_some_and(|d| rtc_backend_identity(&m.sender, d, &m.member_id) == identity)).and_then(|m| m.transports.iter().find_map(service_url)).map(str::to_owned);
                    let keyed = inner.keys.map.lock().unwrap().get(&identity).cloned().unwrap_or_default().into_iter().find(|(_, k)| derive_address(&identity, k) == root);
                    if let (Some(origin), Some((kid, key))) = (origin, keyed) {
                        subscribe(&inner, &sfu, &identity, kid, &key, &origin, &tracks, &mut muted).await;
                    }
                }
            }
        }
    }
}

/// Subscribe a peer's audio track under one key epoch and report its mute state.
async fn subscribe(inner: &Arc<Inner>, sfu: &Arc<SfuClient>, identity: &str, kid: u8, key: &[u8], origin: &str, tracks: &[TrackInfo], muted: &mut HashMap<String, bool>) {
    for t in tracks.iter().filter(|t| t.kind == TrackKind::Audio) {
        let addr = derive_track_address(identity, key, &t.label);
        let known = inner.tracks.lock().unwrap().contains_key(&addr);
        if !known {
            sfu.add_peer_key(addr, kid, key, &t.label);
            if bounded("subscribe", sfu.subscribe_with(addr, &CsfuUrl::new(origin, addr).to_string(), Some(class_for_label(&t.label)))).await.is_none() { continue }
            let remote = {
                let mut remotes = inner.remotes.lock().unwrap();
                match remotes.get(identity) {
                    Some(r) => r.clone(),
                    None => {
                        let r = Arc::new(Remote::new(identity));
                        remotes.insert(identity.to_owned(), r.clone());
                        inner.emit(ConnectionEvent::RemoteJoined { identity: identity.to_owned() });
                        inner.emit(ConnectionEvent::TrackAdded { identity: identity.to_owned(), kind: MediaStreamKind::Microphone, track: r.clone() });
                        r
                    }
                }
            };
            inner.tracks.lock().unwrap().insert(addr, remote);
        }
        if muted.get(identity) != Some(&t.muted) {
            muted.insert(identity.to_owned(), t.muted);
            let identity = identity.to_owned();
            inner.emit(if t.muted { ConnectionEvent::TrackMuted { identity, kind: MediaStreamKind::Microphone } } else { ConnectionEvent::TrackUnmuted { identity, kind: MediaStreamKind::Microphone } });
        }
    }
}

/// Decrypted frames from the SFU, decoded and fanned out to whoever listens to that peer.
async fn recv_loop(inner: Arc<Inner>, sfu: Arc<SfuClient>) {
    let mut frames = sfu.spawn_receiver();
    let trace = std::env::var_os("MASER_TRACE").is_some();
    let mut n = 0u64;
    while let Some(f) = frames.recv().await {
        let Some(remote) = inner.tracks.lock().unwrap().get(&f.address).cloned() else { continue };
        n += 1;
        if trace && n % 50 == 1 { eprintln!("rtc: frame {n} from {} seq {} {} bytes", remote.identity, f.seq, f.payload.len()); }
        let mut dec = remote.decoder.lock().unwrap();
        for pkt in unpack_opus_batch(&f.payload) {
            if let Ok(pcm) = dec.decode(pkt) {
                let _ = remote.frames.send(AudioFrame { samples_per_channel: pcm.len() as u32, data: pcm, sample_rate: 48_000, num_channels: 1 });
            }
        }
    }
    inner.emit(ConnectionEvent::Closed { message: "the SFU session ended".into() });
}

/// Encode the microphone's PCM in 20 ms Opus frames, two to a payload, and send them encrypted
/// under the current key epoch.
async fn send_loop(inner: Arc<Inner>, mut frames: mpsc::Receiver<AudioFrame>, mut epoch: watch::Receiver<Option<Epoch>>) {
    let Ok(mut enc) = OpusPipeline::new() else { return };
    let mut pcm: Vec<i16> = Vec::new();
    let mut packets: Vec<Vec<u8>> = Vec::new();
    let mut seq = 0u64;
    let mut cur: Option<(Epoch, Encryptor)> = None;
    let trace = std::env::var_os("MASER_TRACE").is_some();
    let opts = SendOpts { priority: send_priority(class_for_label(track::AUDIO)), deadline: None };
    let mut got = 0u64;
    while let Some(f) = frames.recv().await {
        got += 1;
        if trace && got % 250 == 1 { eprintln!("rtc: t {:.3} mic frame {got} ({} samples)", crate::t(), f.data.len()); }
        pcm.extend(mono(&f));
        while pcm.len() >= OPUS_FRAME_SAMPLES {
            let chunk: Vec<i16> = pcm.drain(..OPUS_FRAME_SAMPLES).collect();
            if let Ok(p) = enc.encode(&chunk) { packets.push(p); }
            if packets.len() < OPUS_BATCH { continue }
            let payload = pack_opus_batch(&packets);
            packets.clear();
            let muted = inner.mic.lock().unwrap().as_ref().is_some_and(|m| m.muted.load(Ordering::Relaxed));
            let e = epoch.borrow_and_update().clone();
            if cur.as_ref().map(|(c, _)| c.kid) != e.as_ref().map(|e| e.kid) {
                cur = e.map(|e| { let enc = Encryptor::new(e.kid, &e.key, track::AUDIO); (e, enc) });
            }
            if muted { continue }
            if let Some((e, enc)) = &mut cur {
                seq += 1;
                if trace && seq % 50 == 1 { eprintln!("rtc: sent {seq} frames on {}", e.addr); }
                let send = e.sfu.send_frame_with(e.addr, seq, enc, &payload, FLAG_KEYFRAME | FLAG_DISPOSABLE, SendOpts { deadline: Some(std::time::Instant::now() + Duration::from_millis(700)), ..opts });
                if tokio::time::timeout(Duration::from_secs(2), send).await.is_err() && trace { eprintln!("rtc: t {:.3} send {seq} timed out", crate::t()); }
            }
        }
    }
}

/// Interleaved PCM to 48 kHz mono; other rates are passed through (the capture side resamples).
fn mono(f: &AudioFrame) -> Vec<i16> {
    let ch = f.num_channels.max(1) as usize;
    if ch == 1 { return f.data.clone(); }
    f.data.chunks(ch).map(|c| (c.iter().map(|&s| s as i32).sum::<i32>() / ch as i32) as i16).collect()
}

/// Our microphone publication.
struct Mic {
    frames: mpsc::Sender<AudioFrame>,
    muted: AtomicBool,
    inner: std::sync::Weak<Inner>,
}

#[async_trait]
impl LocalTrackHandle for Mic {
    fn kind(&self) -> MediaStreamKind { MediaStreamKind::Microphone }

    fn set_muted(&self, muted: bool) -> Result<(), TransportError> {
        self.muted.store(muted, Ordering::Relaxed);
        if let Some(i) = self.inner.upgrade() { i.keys.changed.notify_one(); }
        Ok(())
    }

    async fn unpublish(&self) -> Result<(), TransportError> { Ok(()) }

    async fn capture_audio(&self, frame: AudioFrame) -> Result<(), TransportError> {
        self.frames.send(frame).await.map_err(|_| TransportError::Closed("publication ended".into()))
    }
}

/// A peer's audio track: one decoder, frames broadcast to every listener.
struct Remote {
    identity: String,
    decoder: Mutex<OpusPipeline>,
    frames: broadcast::Sender<AudioFrame>,
}

impl Remote {
    fn new(identity: &str) -> Self {
        Self { identity: identity.to_owned(), decoder: Mutex::new(OpusPipeline::new().expect("libopus decoder")), frames: broadcast::channel(64).0 }
    }
}

#[async_trait]
impl RemoteTrackHandle for Remote {
    fn kind(&self) -> MediaStreamKind { MediaStreamKind::Microphone }

    fn audio_frames(&self) -> Option<FrameStream<'static, AudioFrame>> {
        let rx = self.frames.subscribe();
        Some(Box::pin(futures_util::stream::unfold(rx, |mut rx| async move {
            loop {
                match rx.recv().await {
                    Ok(f) => return Some((f, rx)),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        })))
    }
}

// ---- microphone and speaker ----

/// cpal in and out. Capture is chunked to 20 ms at 48 kHz mono and pushed into the publication;
/// playback mixes every peer's queue. Streams live on their own thread (cpal streams are not Send).
struct Audio {
    stop: Arc<AtomicBool>,
    queues: Arc<Mutex<HashMap<String, Jitter>>>,
    players: Mutex<HashMap<String, JoinHandle<()>>>,
}

#[derive(Default)]
struct Jitter {
    buf: VecDeque<i16>,
    /// Playing; starts once 40 ms is buffered, stops on underrun.
    live: bool,
}

/// Samples buffered before a peer starts playing (120 ms: payloads are 40 ms, and arrive with jitter).
const PRIME: usize = 6 * OPUS_FRAME_SAMPLES;

impl Audio {
    fn start(mic: Arc<dyn LocalTrackHandle>) -> Result<Audio, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let queues: Arc<Mutex<HashMap<String, Jitter>>> = Default::default();
        let (tx, mut rx) = mpsc::channel::<Vec<i16>>(32);
        tokio::spawn(async move {
            while let Some(data) = rx.recv().await {
                let f = AudioFrame { samples_per_channel: data.len() as u32, data, sample_rate: 48_000, num_channels: 1 };
                if mic.capture_audio(f).await.is_err() { break }
            }
        });
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let (stop2, queues2) = (stop.clone(), queues.clone());
        // Tests: a 440 Hz tone instead of the microphone (no device, no permission prompt).
        let tone = std::env::var_os("MASER_TONE").is_some();
        std::thread::Builder::new().name("audio".into()).spawn(move || {
            match devices::open(tx, queues2, tone) {
                Ok(streams) => {
                    let _ = ready_tx.send(Ok(()));
                    while !stop2.load(Ordering::Relaxed) { std::thread::park_timeout(Duration::from_millis(200)); }
                    drop(streams);
                }
                Err(e) => { let _ = ready_tx.send(Err(e)); }
            }
        }).map_err(|e| e.to_string())?;
        ready_rx.recv_timeout(Duration::from_secs(5)).map_err(|_| "audio devices did not open in 5 s".to_owned())??;
        Ok(Audio { stop, queues, players: Mutex::new(HashMap::new()) })
    }

    fn play(&self, member_id: String, mut frames: FrameStream<'static, AudioFrame>) {
        let queues = self.queues.clone();
        let id = member_id.clone();
        let task = tokio::spawn(async move {
            while let Some(f) = frames.next().await {
                let mut q = queues.lock().unwrap();
                let j = q.entry(id.clone()).or_default();
                j.buf.extend(mono(&f));
                // A second behind is latency nobody wants: skip ahead.
                if j.buf.len() > 48_000 { let n = j.buf.len() - PRIME; j.buf.drain(..n); }
            }
            queues.lock().unwrap().remove(&id);
        });
        if let Some(old) = self.players.lock().unwrap().insert(member_id, task) { old.abort(); }
    }

    fn stop(&self, member_id: &str) {
        if let Some(t) = self.players.lock().unwrap().remove(member_id) { t.abort(); }
        self.queues.lock().unwrap().remove(member_id);
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for (_, t) in self.players.lock().unwrap().drain() { t.abort(); }
    }
}

/// Linear resampler: `step` input samples per output sample.
struct Resampler {
    step: f32,
    pos: f32,
    last: i16,
}

impl Resampler {
    fn new(from_hz: u32, to_hz: u32) -> Self { Self { step: from_hz as f32 / to_hz as f32, pos: 1.0, last: 0 } }

    fn run(&mut self, inp: &[i16]) -> Vec<i16> {
        if inp.is_empty() { return Vec::new(); }
        if self.step == 1.0 { return inp.to_vec(); }
        let n = inp.len();
        let at = |k: usize| if k == 0 { self.last } else { inp[k - 1] };
        let mut out = Vec::with_capacity((n as f32 / self.step) as usize + 2);
        let mut p = self.pos; // fractional index into [last, inp[0], inp[1], ..]
        while p + 1.0 <= n as f32 {
            let k = p as usize;
            let f = p - k as f32;
            out.push((at(k) as f32 * (1.0 - f) + at(k + 1) as f32 * f) as i16);
            p += self.step;
        }
        self.last = inp[n - 1];
        self.pos = p - n as f32;
        out
    }
}

mod devices {
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, Sample, SizedSample, Stream};

    /// Open the default microphone and speaker; the streams stop when dropped.
    pub fn open(tx: mpsc::Sender<Vec<i16>>, queues: Arc<Mutex<HashMap<String, Jitter>>>, tone: bool) -> Result<Vec<Stream>, String> {
        let host = cpal::default_host();
        let output = host.default_output_device().ok_or("no speaker")?;
        let ocfg = output.default_output_config().map_err(|e| e.to_string())?;
        let (och, orate) = (ocfg.channels() as usize, ocfg.sample_rate().0);

        let mut streams = Vec::new();
        if tone {
            std::thread::spawn(move || {
                let start = std::time::Instant::now();
                let mut n = 0u64;
                loop {
                    let frame: Vec<i16> = (0..OPUS_FRAME_SAMPLES).map(|i| ((((n * OPUS_FRAME_SAMPLES as u64 + i as u64) as f32 / 48_000.0) * 440.0 * std::f32::consts::TAU).sin() * 8000.0) as i16).collect();
                    if tx.blocking_send(frame).is_err() { break }
                    n += 1;
                    // Paced from the start, not sleep-to-sleep: a bare 20 ms sleep drifts late and starves the receiver.
                    std::thread::sleep((start + Duration::from_millis(20 * n)).saturating_duration_since(std::time::Instant::now()));
                }
            });
        } else {
            let input = host.default_input_device().ok_or("no microphone")?;
            let icfg = input.default_input_config().map_err(|e| e.to_string())?;
            let (ich, irate) = (icfg.channels() as usize, icfg.sample_rate().0);
            let mut rs = Resampler::new(irate, 48_000);
            let mut acc: Vec<i16> = Vec::new();
            let sink = move |mono: Vec<i16>| {
                acc.extend(rs.run(&mono));
                while acc.len() >= OPUS_FRAME_SAMPLES {
                    let _ = tx.try_send(acc.drain(..OPUS_FRAME_SAMPLES).collect()); // full: the sender is behind, drop
                }
            };
            let i = match icfg.sample_format() {
                cpal::SampleFormat::F32 => capture::<f32>(&input, &icfg.into(), ich, sink),
                cpal::SampleFormat::I16 => capture::<i16>(&input, &icfg.into(), ich, sink),
                cpal::SampleFormat::U16 => capture::<u16>(&input, &icfg.into(), ich, sink),
                f => return Err(format!("unsupported microphone sample format {f:?}")),
            }?;
            i.play().map_err(|e| e.to_string())?;
            streams.push(i);
        }

        // Pull-side resampling from the 48 kHz mix to the device rate.
        let step = 48_000.0 / orate as f32;
        let (mut frac, mut last, mut cur) = (1.0f32, 0i16, 0i16);
        let source = move |out: &mut [f32]| {
            let mut q = queues.lock().unwrap(); // once per callback, not per sample
            for frame in out.chunks_mut(och) {
                frac += step;
                while frac >= 1.0 {
                    last = cur;
                    cur = mix(&mut q);
                    frac -= 1.0;
                }
                let s = (last as f32 * (1.0 - frac) + cur as f32 * frac) / 32768.0;
                for c in frame { *c = s; }
            }
        };
        let o = match ocfg.sample_format() {
            cpal::SampleFormat::F32 => playback::<f32>(&output, &ocfg.into(), source),
            cpal::SampleFormat::I16 => playback::<i16>(&output, &ocfg.into(), source),
            cpal::SampleFormat::U16 => playback::<u16>(&output, &ocfg.into(), source),
            f => return Err(format!("unsupported speaker sample format {f:?}")),
        }?;
        o.play().map_err(|e| e.to_string())?;
        streams.push(o);
        Ok(streams)
    }

    /// One 48 kHz sample: every live peer summed, clipped.
    fn mix(queues: &mut HashMap<String, Jitter>) -> i16 {
        let mut sum = 0i32;
        for j in queues.values_mut() {
            if !j.live && j.buf.len() >= PRIME { j.live = true; }
            if j.live {
                match j.buf.pop_front() {
                    Some(s) => sum += s as i32,
                    None => j.live = false,
                }
            }
        }
        sum.clamp(i16::MIN as i32, i16::MAX as i32) as i16
    }

    fn capture<T: SizedSample>(dev: &cpal::Device, cfg: &cpal::StreamConfig, ch: usize, mut sink: impl FnMut(Vec<i16>) + Send + 'static) -> Result<Stream, String>
    where
        i16: FromSample<T>,
    {
        dev.build_input_stream(
            cfg,
            move |data: &[T], _| sink(data.chunks(ch).map(|f| (f.iter().map(|&s| i16::from_sample(s) as i32).sum::<i32>() / ch as i32) as i16).collect()),
            |e| eprintln!("microphone: {e}"),
            None,
        )
        .map_err(|e| e.to_string())
    }

    fn playback<T: SizedSample + FromSample<f32>>(dev: &cpal::Device, cfg: &cpal::StreamConfig, mut source: impl FnMut(&mut [f32]) + Send + 'static) -> Result<Stream, String> {
        let mut scratch: Vec<f32> = Vec::new();
        dev.build_output_stream(
            cfg,
            move |data: &mut [T], _| {
                scratch.resize(data.len(), 0.0);
                source(&mut scratch);
                for (d, s) in data.iter_mut().zip(&scratch) { *d = T::from_sample(*s); }
            },
            |e| eprintln!("speaker: {e}"),
            None,
        )
        .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_keeps_time() {
        // 44.1 kHz in, 48 kHz out: 441 samples become 480, give or take the boundary sample.
        let mut r = Resampler::new(44_100, 48_000);
        let total: usize = (0..10).map(|_| r.run(&[1000i16; 441]).len()).sum();
        assert!((4795..=4800).contains(&total), "{total}");
        assert_eq!(Resampler::new(48_000, 48_000).run(&[1, 2, 3]), vec![1, 2, 3]);
    }
}
