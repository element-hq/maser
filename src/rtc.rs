//! MatrixRTC voice calls over the cascading SFU (csfu).
//!
//! Signalling is matrix-rust-rtc (memberships, media keys, the call engine); media is
//! csfu-client (WebTransport pub/sub, SFrame, Opus) plus VP8 through the system libvpx;
//! microphone and speaker are cpal, the camera nokhwa (AVFoundation).
//!
//! One connection per call, to the SFU we publish on (`MASER_SFU`). Peers' tracks are pulled
//! through it: each peer's membership names its own SFU (`service_url`), which we hand to ours as
//! the origin to cascade from. Addresses are `HKDF(sender key, identity, label)`, so a peer is
//! subscribable only once its media key has arrived over to-device; the key ring and the
//! membership list drive one reconcile loop.

/// The SFU calls publish on unless the settings name another.
pub(crate) const SFU: &str = "cirrus.arasphere.net:4480";

use crate::{i18n::tr, tf};
/// (No stderr in a browser: what is traced goes to its console.)
#[cfg(target_arch = "wasm32")]
macro_rules! eprintln {
    ($($t:tt)*) => { web_sys::console::log_1(&format!($($t)*).into()) };
}

#[cfg(not(target_arch = "wasm32"))]
use std::collections::VecDeque;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
#[cfg(not(target_arch = "wasm32"))]
use csfu_client::media::OPUS_FRAME_SAMPLES;
#[cfg(not(target_arch = "wasm32"))]
use csfu_client::media::OpusPipeline;
use csfu_client::media::{OPUS_BATCH, pack_opus_batch, unpack_opus_batch};
use csfu_client::payload::{pack_video_payload, unpack_video_payload};
use csfu_client::reorder::SeqReorderBuffer;
use csfu_client::sframe::Encryptor;
use csfu_client::transport::{SendOpts, SfuClient, class_for_label, send_priority};
use csfu_client::video::{VIDEO_LAYERS, layer_dims, video_bitrate};
use csfu_proto::address::{derive_address, derive_track_address, rtc_backend_identity, track};
use csfu_proto::media::{FLAG_DISPOSABLE, FLAG_KEYFRAME};
use csfu_proto::version::RTC_TRANSPORT_TYPE;
use csfu_proto::{Address, CsfuUrl, StreamMeta, TrackInfo, TrackKind};
use futures_util::StreamExt;
use matrix_rtc_call::{CallJoinOptions, CallStatus, JoinTransport, RtcClient};
use matrix_rtc_call_sdk::{AttachOptions, CallEvent, attach_media};
use matrix_rtc_core::compat::MembershipFormat;
use matrix_rtc_core::executor::{JoinHandle, sleep, spawn, timeout};
use matrix_rtc_core::{
    EventOrigin, IdentitySubject, JoinedMembership, LeaveSessionParams, RoomOptions,
    RtcIdentityMapper, RtcTransport, UnsupportedTransport,
};
use matrix_rtc_matrix_sdk::SdkMatrixBackend;
use matrix_rtc_transport::{
    AudioFrame, ConnectionContext, ConnectionEvent, Dimensions, FrameKeyRing, FrameStream,
    I420Buffer, LocalTrackHandle, MediaConstraints, MediaKeyHandler, MediaStreamKind,
    MediaTransport, OwnFocusTransport, PublishOptions, QualityLimit, RemoteTrackHandle,
    ResolvedConstraints, StreamDemand, TransportConnection, TransportError, VideoDetail,
    VideoFrame, VideoSourceConfig, pool,
};
use tokio::sync::{Notify, broadcast, mpsc, watch};

/// What the UI shows for the call in progress.
#[derive(Clone, Default, PartialEq)]
pub struct CallState {
    pub status: String,
    /// Display names of everyone in the call, ourselves first.
    pub participants: Vec<String>,
    pub muted: bool,
    pub video_muted: bool,
    pub ended: bool,
}

/// What the call sends the UI: its state, or a video frame for a tile (`"you"` is the preview;
/// `None` clears the tile).
pub enum Up {
    State(CallState),
    /// The microphones and cameras there are to choose from, by name.
    Devices(Vec<String>, Vec<String>),
    Frame(String, Option<Arc<egui::ColorImage>>),
}

/// A call we are in; dropping it hangs up.
pub struct Call {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    done: Option<JoinHandle<()>>,
    mute: watch::Sender<bool>,
    video_mute: watch::Sender<bool>,
    tile: mpsc::UnboundedSender<(String, u32, u32)>,
    devices: watch::Sender<Devices>,
}

/// The microphone and camera to capture from, by name (`None`: the system's default).
pub type Devices = (Option<String>, Option<String>);

#[cfg(not(target_arch = "wasm32"))]
/// The microphones and cameras there are.
fn list_devices() -> (Vec<String>, Vec<String>) {
    use cpal::traits::{DeviceTrait, HostTrait};
    let mics = cpal::default_host()
        .input_devices()
        .map(|d| d.filter_map(|d| d.name().ok()).collect())
        .unwrap_or_default();
    let cams = nokhwa::query(nokhwa::utils::ApiBackend::Auto)
        .map(|c| c.iter().map(|c| c.human_name()).collect())
        .unwrap_or_default();
    (mics, cams)
}

impl Call {
    /// Hang up and wait (bounded) for the teardown: the SFU session closed, the membership left.
    pub async fn hangup(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(done) = self.done.take() {
            let _ = timeout(Duration::from_secs(3), done).await;
        }
    }

    pub fn set_muted(&self, muted: bool) {
        let _ = self.mute.send(muted);
    }

    /// The size a member's tile is drawn at, in physical pixels: picks their simulcast layer.
    pub fn set_tile(&self, member_id: String, width: u32, height: u32) {
        let _ = self.tile.send((member_id, width, height));
    }

    pub fn set_devices(&self, devices: Devices) {
        let _ = self.devices.send(devices);
    }

    pub fn set_video_muted(&self, muted: bool) {
        let _ = self.video_mute.send(muted);
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
type Ui = Arc<dyn Fn(Up) + Send + Sync>;
#[cfg(target_arch = "wasm32")]
type Ui = Arc<dyn Fn(Up)>;

/// Join the room's call (`m.call#ROOM`), publishing the microphone on the SFU at `authority`.
pub fn start(
    client: matrix_sdk::Client,
    room_id: String,
    authority: String,
    kind: matrix_rtc_call::CallKind,
    devices: Devices,
    ui: Ui,
) -> Call {
    if crate::env::var_os("MASER_TRACE").is_some() {
        struct Stderr;
        impl log::Log for Stderr {
            fn enabled(&self, m: &log::Metadata) -> bool {
                m.level() <= log::Level::Info
                    || m.target().ends_with("::keys")
                    || m.target().ends_with("::encryption")
            }
            fn log(&self, r: &log::Record) {
                if self.enabled(r.metadata()) {
                    eprintln!(
                        "rtc: t {:.3} {} {}: {}",
                        crate::t(),
                        r.level(),
                        r.target(),
                        r.args()
                    );
                }
            }
            fn flush(&self) {}
        }
        if log::set_logger(&Stderr).is_ok() {
            log::set_max_level(log::LevelFilter::Trace);
        }
    }
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
    let (mute, mute_rx) = watch::channel(false);
    let (video_mute, video_mute_rx) = watch::channel(false);
    let (tile, tile_rx) = mpsc::unbounded_channel();
    let (devices, devices_rx) = watch::channel(devices);
    let done = spawn(async move {
        if let Err(e) = run(
            client,
            room_id,
            authority,
            kind,
            ui.clone(),
            stop_rx,
            mute_rx,
            video_mute_rx,
            tile_rx,
            devices_rx,
        )
        .await
        {
            ui(Up::State(CallState {
                status: tf!("Call failed: {e}", e),
                ended: true,
                ..Default::default()
            }));
        }
    });
    Call {
        stop: Some(stop_tx),
        done: Some(done),
        mute,
        video_mute,
        tile,
        devices,
    }
}

async fn run(
    client: matrix_sdk::Client,
    room_id: String,
    authority: String,
    kind: matrix_rtc_call::CallKind,
    ui: Ui,
    mut stop: tokio::sync::oneshot::Receiver<()>,
    mut mute: watch::Receiver<bool>,
    mut video_mute: watch::Receiver<bool>,
    mut tiles_rx: mpsc::UnboundedReceiver<(String, u32, u32)>,
    mut devices: watch::Receiver<Devices>,
) -> Result<(), String> {
    let own_user_id = client.user_id().ok_or("not logged in")?.to_string();
    let own_device_id = client.device_id().ok_or("no device id")?.to_string();
    let backend = Arc::new(SdkMatrixBackend::new(client));
    let rtc = RtcClient::new(backend);
    // Room state (the pre-sticky Element Call format): neither test Synapse nor matrix.org has
    // MSC4354 sticky events on, which the MSC format needs.
    let room = rtc
        .room(
            room_id.clone(),
            RoomOptions {
                format: MembershipFormat::RoomState,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    room.seeded().await;
    let transport = RtcTransport::Unsupported(UnsupportedTransport {
        transport_type: RTC_TRANSPORT_TYPE.into(),
        extra_fields: BTreeMap::from([(
            "service_url".to_owned(),
            serde_json::Value::String(authority.clone()),
        )]),
    });
    let opts = CallJoinOptions::new()
        .transport(JoinTransport::Custom(transport))
        .kind(kind);
    let members = room.observe(&opts.join.slot_id).await;
    let call = room.join_call(opts).await.map_err(|e| e.to_string())?;

    let keys = Arc::new(Keys::default());
    let csfu = Arc::new(Csfu {
        authority,
        members,
        keys: keys.clone(),
    });
    let handler = Arc::new(MediaKeyHandler::with_ring(keys));
    let mapper: RtcIdentityMapper = Arc::new(|s: &IdentitySubject<'_>| {
        s.device_id
            .map(|d| rtc_backend_identity(s.user_id, d, s.member_id))
    });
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
    let trace = crate::env::var_os("MASER_TRACE").is_some();

    // The own connection comes up asynchronously; the engine refuses a publish until then.
    let mic = loop {
        tokio::select! {
            r = engine.publish(PublishOptions::microphone()) => match r {
                Ok(m) => break Some(m),
                Err(_) => sleep(Duration::from_millis(300)).await,
            },
            _ = &mut stop => break None,
            _ = status.changed() => {
                if matches!(*status.borrow(), CallStatus::Ended { .. }) {
                    break None;
                }
            }
        }
    };
    let mut state = CallState::default();
    let mut chosen = devices.borrow_and_update().clone();
    let mut audio = match mic
        .as_ref()
        .map(|m| Audio::start(m.clone(), chosen.0.clone()))
    {
        Some(Ok(a)) => Some(a),
        Some(Err(e)) => {
            state.status = tf!("No audio: {e}", e);
            None
        }
        None => None,
    };
    let no_audio = audio.is_none().then(|| state.status.clone());
    // The camera: published muted when nothing captures, so peers see a deliberate off.
    let tone = crate::env::var_os("MASER_TONE").is_some();
    let cam = if mic.is_some() {
        engine
            .publish(PublishOptions::camera(VideoSourceConfig {
                width: VIDEO_W,
                height: VIDEO_H,
            }))
            .await
            .ok()
    } else {
        None
    };
    let mut video = match cam
        .as_ref()
        .map(|c| Video::start(c.clone(), tone, ui.clone(), chosen.1.clone()))
    {
        Some(Ok(v)) => Some(v),
        Some(Err(e)) => {
            let _ = engine.set_local_muted(MediaStreamKind::Camera, true).await;
            state.video_muted = true;
            state.status = tf!("No camera: {e}", e);
            None
        }
        None => None,
    };
    let mut tiles: HashMap<String, JoinHandle<()>> = HashMap::new();
    // Listed once the camera has been opened (and so allowed), off the runtime.
    {
        let ui = ui.clone();
        #[cfg(not(target_arch = "wasm32"))]
        tokio::task::spawn_blocking(move || {
            let (mics, cams) = list_devices();
            ui(Up::Devices(mics, cams));
        });
        #[cfg(target_arch = "wasm32")]
        spawn(async move {
            let (mics, cams) = list_devices().await;
            ui(Up::Devices(mics, cams));
        });
    }
    // Whose audio plays, for handing to a newly chosen device.
    let mut playing: HashSet<String> = HashSet::new();

    let push =
        |state: &mut CallState, status: &CallStatus, who: &[matrix_rtc_call_sdk::Participant]| {
            if trace {
                eprintln!(
                    "rtc: t {:.3} status {status:?} participants {}",
                    crate::t(),
                    who.len()
                );
            }
            state.status = match status {
                CallStatus::Connecting => tr("Connecting…").into(),
                CallStatus::Calling { .. } => tr("Calling…").into(),
                CallStatus::Connected { .. } => tr("In call").into(),
                CallStatus::Ended { reason } => {
                    tf!("Call ended ({reason})", reason = format!("{:?}", reason))
                }
            };
            if let Some(n) = &no_audio
                && !n.is_empty()
            {
                state.status = format!("{} ({n})", state.status);
            }
            state.participants = who
                .iter()
                .map(|p| {
                    if p.is_local {
                        "you".to_owned()
                    } else {
                        p.user_id.clone()
                    }
                })
                .collect();
            state.participants.sort_by_key(|p| p != "you");
            ui(Up::State(state.clone()));
        };
    push(&mut state, &status.borrow(), &participants.borrow());
    if mic.is_some() {
        loop {
            // (What woke the loop is only named inside the macro, and acted on outside it, where
            // rustfmt reaches.)
            enum Wake<T, E> {
                Stop,
                Status,
                Participants,
                Mute,
                Tile(T),
                Devices,
                VideoMute,
                Event(E),
            }
            let wake = tokio::select! {
                _ = &mut stop => Wake::Stop,
                _ = status.changed() => Wake::Status,
                _ = participants.changed() => Wake::Participants,
                Ok(()) = mute.changed() => Wake::Mute,
                Some(t) = tiles_rx.recv() => Wake::Tile(t),
                Ok(()) = devices.changed() => Wake::Devices,
                Ok(()) = video_mute.changed() => Wake::VideoMute,
                ev = events.recv() => Wake::Event(ev),
            };
            match wake {
                Wake::Stop => break,
                Wake::Status => {
                    let s = status.borrow().clone();
                    push(&mut state, &s, &participants.borrow());
                    if matches!(s, CallStatus::Ended { .. }) {
                        break;
                    }
                }
                Wake::Participants => {
                    let s = status.borrow().clone();
                    push(&mut state, &s, &participants.borrow());
                }
                Wake::Mute => {
                    let m = *mute.borrow();
                    let _ = engine.set_local_muted(MediaStreamKind::Microphone, m).await;
                    state.muted = m;
                    ui(Up::State(state.clone()));
                }
                Wake::Tile((member, w, h)) => {
                    engine.set_constraints(
                        member,
                        MediaStreamKind::Camera,
                        MediaConstraints {
                            detail: VideoDetail::Dimensions(Dimensions {
                                width: w,
                                height: h,
                            }),
                            ..Default::default()
                        },
                    );
                }
                Wake::Devices => {
                    let (m, c) = devices.borrow_and_update().clone();
                    if m != chosen.0
                        && let Some(h) = &mic
                    {
                        audio = None; // the device before goes first
                        match Audio::start(h.clone(), m.clone()) {
                            Ok(a) => {
                                for id in &playing {
                                    if let Some(f) = engine
                                        .remote_track(id, MediaStreamKind::Microphone)
                                        .and_then(|t| t.audio_frames())
                                    {
                                        a.play(id.clone(), f);
                                    }
                                }
                                audio = Some(a);
                            }
                            Err(e) => {
                                state.status = tf!("No audio: {e}", e);
                                ui(Up::State(state.clone()));
                            }
                        }
                    }
                    if c != chosen.1
                        && !tone
                        && let Some(h) = &cam
                    {
                        video = None;
                        match Video::start(h.clone(), tone, ui.clone(), c.clone()) {
                            Ok(v) => video = Some(v),
                            Err(e) => {
                                state.status = tf!("No camera: {e}", e);
                                ui(Up::State(state.clone()));
                            }
                        }
                    }
                    chosen = (m, c);
                }
                Wake::VideoMute => {
                    let m = *video_mute.borrow() || video.is_none();
                    let _ = engine.set_local_muted(MediaStreamKind::Camera, m).await;
                    state.video_muted = m;
                    ui(Up::State(state.clone()));
                }
                Wake::Event(ev) => match ev {
                    Ok(ref ev)
                        if trace && {
                            eprintln!("rtc: t {:.3} {ev:?}", crate::t());
                            false
                        } => {}
                    Ok(CallEvent::StreamStarted {
                        member_id,
                        kind: MediaStreamKind::Microphone,
                    }) => {
                        playing.insert(member_id.clone());
                        if let (Some(a), Some(h)) = (
                            &audio,
                            engine.remote_track(&member_id, MediaStreamKind::Microphone),
                        ) && let Some(frames) = h.audio_frames()
                        {
                            a.play(member_id, frames);
                        }
                    }
                    Ok(CallEvent::StreamStopped {
                        member_id,
                        kind: MediaStreamKind::Microphone,
                    }) => {
                        playing.remove(&member_id);
                        if let Some(a) = &audio {
                            a.stop(&member_id);
                        }
                    }
                    Ok(CallEvent::StreamStarted {
                        member_id,
                        kind: MediaStreamKind::Camera,
                    }) => {
                        if let Some(h) = engine.remote_track(&member_id, MediaStreamKind::Camera)
                            && let Some(frames) = h.video_frames()
                        {
                            let (ui, id) = (ui.clone(), member_id.clone());
                            #[cfg(not(target_arch = "wasm32"))]
                            let task = spawn(async move {
                                let mut frames = frames;
                                while let Some(f) = frames.next().await {
                                    ui(Up::Frame(
                                        id.clone(),
                                        Some(Arc::new(i420_to_rgba(&f.buffer))),
                                    ));
                                }
                            });
                            #[cfg(target_arch = "wasm32")]
                            let task = spawn(show(id, frames, ui));
                            if let Some(old) = tiles.insert(member_id, task) {
                                old.abort();
                            }
                        }
                    }
                    Ok(CallEvent::StreamStopped {
                        member_id,
                        kind: MediaStreamKind::Camera,
                    }) => {
                        if let Some(t) = tiles.remove(&member_id) {
                            t.abort();
                        }
                        #[cfg(target_arch = "wasm32")]
                        forget_tile(Some(&member_id));
                        ui(Up::Frame(member_id, None));
                    }
                    Ok(CallEvent::StreamMuted {
                        member_id,
                        kind: MediaStreamKind::Camera,
                    }) => ui(Up::Frame(member_id, None)),
                    Ok(CallEvent::KeyDiscarded {
                        member_id, reason, ..
                    }) => {
                        state.status = format!("Key from {member_id} refused: {reason}");
                        ui(Up::State(state.clone()));
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                },
            }
        }
    }
    drop(audio);
    drop(video);
    for (_, t) in tiles {
        t.abort();
    }
    engine.shutdown().await;
    if let Some(c) = att.own_connection {
        let _ = c.close().await;
    }
    let _ = call.leave(LeaveSessionParams::new()).await;
    room.close().await;
    #[cfg(target_arch = "wasm32")]
    forget_tile(None);
    state.ended = true;
    if !state.status.starts_with("Call ended") {
        state.status = tr("Call ended").into();
    }
    ui(Up::State(state));
    Ok(())
}

/// In a browser (web/rtc.rs): its microphone, camera and codecs, and its WebTransport.
#[cfg(target_arch = "wasm32")]
#[path = "web/rtc.rs"]
mod web;
#[cfg(target_arch = "wasm32")]
use web::*;
#[cfg(target_arch = "wasm32")]
pub(crate) use web::{hide_tiles, place_tile};

// ---- the csfu media transport ----

/// Media keys by transport identity and index: the ring the core's key handler fills, and what
/// addresses are derived from.
#[derive(Default)]
struct Keys {
    map: Mutex<HashMap<String, BTreeMap<u8, Vec<u8>>>>,
    changed: Notify,
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl FrameKeyRing for Keys {
    fn ring_size(&self) -> u16 {
        256
    }
    async fn set_key(&self, identity: &str, index: u8, key: Vec<u8>) -> bool {
        if crate::env::var_os("MASER_TRACE").is_some() {
            eprintln!("rtc: t {:.3} ring set_key {identity} {index}", crate::t());
        }
        self.map
            .lock()
            .unwrap()
            .entry(identity.to_owned())
            .or_default()
            .insert(index, key);
        self.changed.notify_one();
        if crate::env::var_os("MASER_TRACE").is_some() {
            eprintln!("rtc: t {:.3} ring set_key done", crate::t());
        }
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
        RtcTransport::Unsupported(u) if u.transport_type == RTC_TRANSPORT_TYPE => {
            u.extra_fields.get("service_url")?.as_str()
        }
        _ => None,
    }
}

fn device_of(m: &JoinedMembership) -> Option<&str> {
    match &m.origin {
        EventOrigin::Encrypted {
            sender_device_id: Some(d),
        } => Some(d),
        EventOrigin::Claimed { device_id } => Some(device_id),
        _ => None,
    }
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl MediaTransport for Csfu {
    fn transport_type(&self) -> &'static str {
        RTC_TRANSPORT_TYPE
    }

    /// Every csfu member shares our one connection: their media cascades through our SFU.
    fn connection_key(&self, transport: &RtcTransport, _publisher: &str) -> Option<String> {
        service_url(transport).map(|_| self.authority.clone())
    }

    fn remote_identity(&self, m: &JoinedMembership) -> Option<String> {
        Some(rtc_backend_identity(&m.sender, device_of(m)?, &m.member_id))
    }

    async fn connect(
        &self,
        key: &str,
        ctx: &ConnectionContext,
    ) -> Result<
        (
            Box<dyn TransportConnection>,
            mpsc::UnboundedReceiver<ConnectionEvent>,
        ),
        TransportError,
    > {
        let (c, rx) = self.connect_own(key, ctx).await?;
        Ok((Box::new(c), rx))
    }
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl OwnFocusTransport for Csfu {
    type Connection = Conn;

    async fn connect_own(
        &self,
        key: &str,
        ctx: &ConnectionContext,
    ) -> Result<(Conn, mpsc::UnboundedReceiver<ConnectionEvent>), TransportError> {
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
            #[cfg(not(target_arch = "wasm32"))]
            endpoint: tokio::sync::Mutex::new(None),
            sfu: Mutex::new(None),
            events: Mutex::new(None),
            local_index: Mutex::new(None),
            mic: Mutex::new(None),
            cam: Mutex::new(None),
            keyframe: AtomicBool::new(false),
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
    #[cfg(not(target_arch = "wasm32"))]
    endpoint:
        tokio::sync::Mutex<Option<csfu_transport::Endpoint<csfu_transport::endpoint_side::Client>>>,
    sfu: Mutex<Option<Arc<SfuClient>>>,
    events: Mutex<Option<mpsc::UnboundedSender<ConnectionEvent>>>,
    /// The key index our frames carry (set by the key handler once a key is usable).
    local_index: Mutex<Option<u8>>,
    mic: Mutex<Option<Arc<Mic>>>,
    cam: Mutex<Option<Arc<Cam>>>,
    /// A subscriber (or the SFU for one) asked for a keyframe: the next video frame is one.
    keyframe: AtomicBool,
    /// What our senders encrypt with and publish under; `None` until published.
    epoch: watch::Sender<Option<Epoch>>,
    /// Subscribed track addresses (every key epoch of a peer) to the peer's track.
    tracks: Mutex<HashMap<Address, Track>>,
    /// Peers by identity.
    remotes: Mutex<HashMap<String, Peer>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

#[derive(Clone)]
struct Epoch {
    kid: u8,
    key: Vec<u8>,
    audio: Address,
    /// The simulcast layers (`VIDEO_LAYERS` order), published once a camera exists.
    video: Option<[Address; 3]>,
    sfu: Arc<SfuClient>,
}

#[derive(Clone)]
enum Track {
    Audio(Arc<RemoteAudio>),
    Video(Arc<RemoteVideo>),
}

impl Track {
    fn identity(&self) -> &str {
        match self {
            Track::Audio(a) => &a.identity,
            Track::Video(v) => &v.identity,
        }
    }
}

#[derive(Default)]
struct Peer {
    audio: Option<Arc<RemoteAudio>>,
    video: Option<Arc<RemoteVideo>>,
    /// The key epoch and SFU the peer's tracks were last announced under.
    key: (u8, Vec<u8>),
    origin: String,
    /// The video layers the peer announces.
    layers: Vec<TrackInfo>,
    /// The tile height the host wants, in pixels; `None` before it said.
    want: Option<u32>,
    /// Whether the host wants video at all (visible, not released).
    demand: bool,
    /// The layer subscribed right now.
    current: Option<(String, Address)>,
}

impl Inner {
    fn emit(&self, ev: ConnectionEvent) {
        if let Some(tx) = self.events.lock().unwrap().as_ref() {
            let _ = tx.send(ev);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        self.tasks.lock().unwrap().push(spawn(task));
    }

    #[cfg(target_arch = "wasm32")]
    fn spawn(&self, task: impl Future<Output = ()> + 'static) {
        self.tasks.lock().unwrap().push(spawn(task));
    }

    fn abort_all(&self) {
        for t in self.tasks.lock().unwrap().drain(..) {
            t.abort();
        }
    }
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl TransportConnection for Conn {
    fn connection_key(&self) -> &str {
        &self.0.authority
    }

    async fn publish(
        &self,
        options: PublishOptions,
    ) -> Result<Arc<dyn LocalTrackHandle>, TransportError> {
        let handle: Arc<dyn LocalTrackHandle> = match options.kind {
            MediaStreamKind::Microphone => {
                let (tx, rx) = mpsc::channel(8);
                let mic = Arc::new(Mic {
                    frames: tx,
                    muted: AtomicBool::new(options.muted),
                    inner: Arc::downgrade(&self.0),
                });
                *self.0.mic.lock().unwrap() = Some(mic.clone());
                // ends with the handle's channel, not the session
                spawn(send_loop(self.0.clone(), rx, self.0.epoch.subscribe()));
                mic
            }
            MediaStreamKind::Camera => {
                let size = options
                    .video
                    .map_or((VIDEO_W, VIDEO_H), |v| (v.width, v.height));
                #[cfg(not(target_arch = "wasm32"))]
                let (tx, rx) = watch::channel(None);
                #[cfg(target_arch = "wasm32")]
                let (tx, rx) = cam_channel();
                let cam = Arc::new(Cam {
                    frame: tx,
                    muted: AtomicBool::new(options.muted),
                    inner: Arc::downgrade(&self.0),
                    size,
                });
                *self.0.cam.lock().unwrap() = Some(cam.clone());
                spawn(video_send_loop(
                    self.0.clone(),
                    rx,
                    self.0.epoch.subscribe(),
                ));
                cam
            }
            k => {
                return Err(TransportError::Unsupported(format!(
                    "csfu: {k:?} is not published"
                )));
            }
        };
        self.0.keys.changed.notify_one();
        Ok(handle)
    }

    async fn apply_constraints(
        &self,
        identity: &str,
        kind: MediaStreamKind,
        resolved: ResolvedConstraints,
    ) -> Result<(), TransportError> {
        if kind != MediaStreamKind::Camera {
            return Ok(());
        }
        if let Some(peer) = self.0.remotes.lock().unwrap().get_mut(identity) {
            peer.demand = resolved.demand == StreamDemand::Active;
            peer.want = match resolved.detail {
                VideoDetail::Dimensions(d) => Some(d.height),
                VideoDetail::Quality(QualityLimit::Low) => Some(180),
                VideoDetail::Quality(QualityLimit::Medium) => Some(360),
                VideoDetail::Quality(QualityLimit::High) => Some(720),
                VideoDetail::Auto => None,
            };
        }
        self.0.keys.changed.notify_one(); // reconcile re-picks the layer
        Ok(())
    }

    fn set_local_key_index(&self, key_index: u8) {
        if crate::env::var_os("MASER_TRACE").is_some() {
            eprintln!("rtc: t {:.3} local key index {key_index}", crate::t());
        }
        *self.0.local_index.lock().unwrap() = Some(key_index);
        self.0.keys.changed.notify_one();
        if crate::env::var_os("MASER_TRACE").is_some() {
            eprintln!("rtc: t {:.3} local key index {key_index} set", crate::t());
        }
    }

    async fn reconnect(
        &self,
        _fresh_token: bool,
    ) -> Result<mpsc::UnboundedReceiver<ConnectionEvent>, TransportError> {
        let inner = &self.0;
        #[cfg(target_arch = "wasm32")]
        let sfu = connect_sfu(&inner.authority)
            .await
            .map_err(TransportError::Connect)?;
        #[cfg(not(target_arch = "wasm32"))]
        let sfu = {
            let mut ep = inner.endpoint.lock().await;
            if ep.is_none() {
                *ep = Some(
                    SfuClient::endpoint().map_err(|e| TransportError::Connect(format!("{e:?}")))?,
                );
            }
            // WebTransport first; where QUIC does not get through (UDP blocked, a proxy), the SFU's
            // WebSocket endpoint on the same port.
            let trace = crate::env::var_os("MASER_TRACE").is_some();
            let wt = timeout(
                Duration::from_secs(5),
                SfuClient::connect(ep.as_ref().unwrap(), &inner.authority),
            )
            .await;
            if trace {
                eprintln!(
                    "rtc: t {:.3} csfu webtransport {} -> {:?}",
                    crate::t(),
                    inner.authority,
                    wt.as_ref().map(|r| r.as_ref().err())
                );
            }
            match wt {
                Ok(Ok(sfu)) if crate::env::var_os("MASER_FORCE_WS").is_none() => sfu,
                _ => {
                    let ws = SfuClient::connect_ws(&inner.authority)
                        .await
                        .map_err(|e| TransportError::Connect(format!("{e:?}")));
                    if trace {
                        eprintln!(
                            "rtc: t {:.3} csfu websocket {} -> {:?}",
                            crate::t(),
                            inner.authority,
                            ws.as_ref().err()
                        );
                    }
                    ws?
                }
            }
        };
        inner.abort_all();
        // A new session knows nothing: every peer is re-watched and the microphone republished.
        inner.tracks.lock().unwrap().clear();
        inner.remotes.lock().unwrap().clear();
        let _ = inner.epoch.send(None);
        let old = inner.sfu.lock().unwrap().replace(sfu.clone());
        if let Some(old) = old {
            old.close().await;
        }
        let (tx, rx) = mpsc::unbounded_channel();
        *inner.events.lock().unwrap() = Some(tx);
        inner.spawn(recv_loop(inner.clone(), sfu.clone()));
        if let Some(mut reqs) = sfu.take_keyframe_requests() {
            let inner = inner.clone();
            inner.clone().spawn(async move {
                while reqs.recv().await.is_some() {
                    inner.keyframe.store(true, Ordering::Relaxed);
                }
            });
        }
        inner.spawn(reconcile(inner.clone(), sfu));
        Ok(rx)
    }

    async fn close(&self) -> Result<(), TransportError> {
        self.0.abort_all();
        // Tell the SFU: its session would otherwise sit there until the idle timeout.
        let sfu = self.0.sfu.lock().unwrap().take();
        if let Some(sfu) = sfu {
            sfu.close().await;
        }
        let _ = self.0.epoch.send(None);
        self.0.emit(ConnectionEvent::Closed {
            message: "left".into(),
        });
        Ok(())
    }
}

/// A control-plane round trip, bounded: an SFU that stops answering must not wedge the loop.
async fn bounded<T>(
    what: &str,
    f: impl std::future::Future<Output = Result<T, csfu_client::transport::ClientError>>,
) -> Option<T> {
    match timeout(Duration::from_secs(5), f).await {
        Ok(Ok(v)) => Some(v),
        Ok(Err(e)) => {
            if crate::env::var_os("MASER_TRACE").is_some() {
                eprintln!("rtc: t {:.3} {what} failed: {e:?}", crate::t());
            }
            None
        }
        Err(_) => {
            if crate::env::var_os("MASER_TRACE").is_some() {
                eprintln!("rtc: t {:.3} {what} timed out", crate::t());
            }
            None
        }
    }
}

/// Keep publications and subscriptions in step with the keys and memberships we know.
async fn reconcile(inner: Arc<Inner>, sfu: Arc<SfuClient>) {
    let mut members = inner.members.clone();
    let mut publications = sfu.take_publications();
    let mut watched: HashMap<Address, String> = HashMap::new(); // root -> identity
    let trace = crate::env::var_os("MASER_TRACE").is_some();
    let mut muted: HashMap<String, bool> = HashMap::new();
    let mut announced: Option<String> = None;
    loop {
        // Our microphone: publish under the current key, re-announce on mute changes.
        let own = inner.local_index.lock().unwrap().and_then(|i| {
            inner
                .keys
                .map
                .lock()
                .unwrap()
                .get(&inner.own_identity)?
                .get(&i)
                .map(|k| (i, k.clone()))
        });
        let mic = inner.mic.lock().unwrap().clone();
        let cam = inner.cam.lock().unwrap().clone();
        if trace {
            eprintln!(
                "rtc: t {:.3} reconcile: own key {:?} mic {} cam {} epoch {:?} members {}",
                crate::t(),
                own.as_ref().map(|(i, _)| i),
                mic.is_some(),
                cam.is_some(),
                inner.epoch.borrow().as_ref().map(|e| e.kid),
                members.borrow().len()
            );
        }
        if let (Some((kid, key)), Some(mic)) = (own, mic) {
            let me = &inner.own_identity;
            let current = inner.epoch.borrow().clone().filter(|e| e.kid == kid);
            let mut epoch = match current {
                Some(e) => Some(e),
                None => {
                    if trace {
                        eprintln!("rtc: t {:.3} publishing under key {kid}", crate::t());
                    }
                    let audio = derive_track_address(me, &key, track::AUDIO);
                    bounded("publish", sfu.publish(audio, StreamMeta::default()))
                        .await
                        .map(|_| Epoch {
                            kid,
                            key: key.clone(),
                            audio,
                            video: None,
                            sfu: sfu.clone(),
                        })
                }
            };
            if let Some(e) = &mut epoch
                && cam.is_some()
                && e.video.is_none()
            {
                let addrs = VIDEO_LAYERS.map(|l| derive_track_address(me, &key, l.label));
                let mut ok = true;
                for a in addrs {
                    ok &= bounded("publish", sfu.publish(a, StreamMeta::default()))
                        .await
                        .is_some();
                }
                if ok {
                    e.video = Some(addrs);
                }
            }
            let changed = inner.epoch.send_if_modified(|cur| {
                let same = cur.as_ref().is_some_and(|c| {
                    epoch
                        .as_ref()
                        .is_some_and(|e| c.kid == e.kid && c.video == e.video)
                });
                if !same {
                    *cur = epoch.clone();
                }
                !same
            });
            // The track list: re-announced when the key, the track set or a mute flag changes.
            let mic_muted = mic.muted.load(Ordering::Relaxed);
            let cam_muted = cam.as_ref().is_none_or(|c| c.muted.load(Ordering::Relaxed));
            let flags = format!("{kid}/{mic_muted}/{cam_muted}");
            if epoch.is_some() && (changed || announced.as_deref() != Some(&flags)) {
                let mut infos = vec![TrackInfo {
                    label: track::AUDIO.into(),
                    kind: TrackKind::Audio,
                    muted: mic_muted,
                    width: None,
                    height: None,
                }];
                if let Some(c) = &cam
                    && epoch.as_ref().is_some_and(|e| e.video.is_some())
                {
                    for l in VIDEO_LAYERS {
                        let (w, h) = layer_dims(c.size.0, c.size.1, l.scale);
                        infos.push(TrackInfo {
                            label: l.label.into(),
                            kind: TrackKind::Video,
                            muted: cam_muted,
                            width: Some(w),
                            height: Some(h),
                        });
                    }
                }
                if bounded("announce", sfu.announce(derive_address(me, &key), infos))
                    .await
                    .is_some()
                {
                    announced = Some(flags);
                }
            }
        }

        // Peers: everyone else in the slot whose key we hold.
        let mut present = HashSet::new();
        let snapshot = members.borrow().clone();
        for m in snapshot
            .iter()
            .filter(|m| m.member_id != inner.own_member_id)
        {
            let (Some(device), Some(origin)) =
                (device_of(m), m.transports.iter().find_map(service_url))
            else {
                continue;
            };
            let identity = rtc_backend_identity(&m.sender, device, &m.member_id);
            present.insert(identity.clone());
            let keys = inner
                .keys
                .map
                .lock()
                .unwrap()
                .get(&identity)
                .cloned()
                .unwrap_or_default();
            for (kid, key) in keys {
                let root = derive_address(&identity, &key);
                if watched.contains_key(&root) {
                    continue;
                }
                let Some(tracks) = bounded(
                    "watch",
                    sfu.watch(root, &CsfuUrl::new(origin, root).to_string()),
                )
                .await
                else {
                    continue;
                };
                watched.insert(root, identity.clone());
                subscribe(
                    &inner, &sfu, &identity, kid, &key, origin, &tracks, &mut muted,
                )
                .await;
            }
        }
        let known: Vec<String> = inner.remotes.lock().unwrap().keys().cloned().collect();
        for identity in &known {
            if present.contains(identity) {
                apply_layer(&inner, &sfu, identity).await;
            }
        }
        for identity in known {
            if !present.contains(&identity) {
                let peer = inner
                    .remotes
                    .lock()
                    .unwrap()
                    .remove(&identity)
                    .unwrap_or_default();
                inner
                    .tracks
                    .lock()
                    .unwrap()
                    .retain(|_, r| r.identity() != identity);
                for root in watched
                    .iter()
                    .filter(|(_, i)| **i == identity)
                    .map(|(r, _)| *r)
                    .collect::<Vec<_>>()
                {
                    watched.remove(&root);
                    let _ = sfu.unwatch(root).await;
                }
                if peer.audio.is_some() {
                    inner.emit(ConnectionEvent::TrackRemoved {
                        identity: identity.clone(),
                        kind: MediaStreamKind::Microphone,
                    });
                }
                if peer.video.is_some() {
                    inner.emit(ConnectionEvent::TrackRemoved {
                        identity: identity.clone(),
                        kind: MediaStreamKind::Camera,
                    });
                }
                inner.emit(ConnectionEvent::RemoteLeft { identity });
            }
        }

        let published = async {
            match &mut publications {
                Some(rx) => rx.recv().await,
                None => std::future::pending().await,
            }
        };
        let changed = tokio::select! {
            _ = inner.keys.changed.notified() => None,
            _ = members.changed() => None,
            Some(p) = published => Some(p),
        };
        if let Some((root, tracks)) = changed {
            // A peer's track set changed (mute, or a track added); its key is whatever we watched
            // the root under.
            if let Some(identity) = watched.get(&root).cloned() {
                let origin = members
                    .borrow()
                    .iter()
                    .find(|m| {
                        device_of(m).is_some_and(|d| {
                            rtc_backend_identity(&m.sender, d, &m.member_id) == identity
                        })
                    })
                    .and_then(|m| m.transports.iter().find_map(service_url))
                    .map(str::to_owned);
                let keyed = inner
                    .keys
                    .map
                    .lock()
                    .unwrap()
                    .get(&identity)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .find(|(_, k)| derive_address(&identity, k) == root);
                if let (Some(origin), Some((kid, key))) = (origin, keyed) {
                    subscribe(
                        &inner, &sfu, &identity, kid, &key, &origin, &tracks, &mut muted,
                    )
                    .await;
                }
            }
        }
    }
}

/// Subscribe a peer's audio under one key epoch, record its video layers, and report mute states;
/// which video layer is subscribed is [`apply_layer`]'s.
async fn subscribe(
    inner: &Arc<Inner>,
    sfu: &Arc<SfuClient>,
    identity: &str,
    kid: u8,
    key: &[u8],
    origin: &str,
    tracks: &[TrackInfo],
    muted: &mut HashMap<String, bool>,
) {
    {
        let mut remotes = inner.remotes.lock().unwrap();
        if !remotes.contains_key(identity) {
            remotes.insert(
                identity.to_owned(),
                Peer {
                    demand: true,
                    ..Default::default()
                },
            );
            inner.emit(ConnectionEvent::RemoteJoined {
                identity: identity.to_owned(),
            });
        }
        // A key the peer has sent ahead of using it (a rotation): nothing is published under it
        // yet, and what plays under the key before must keep playing until something is.
        if tracks.is_empty() {
            return;
        }
        let peer = remotes.get_mut(identity).unwrap();
        peer.key = (kid, key.to_vec());
        peer.origin = origin.to_owned();
        peer.layers = tracks
            .iter()
            .filter(|t| {
                t.kind == TrackKind::Video && VIDEO_LAYERS.iter().any(|l| l.label == t.label)
            })
            .cloned()
            .collect();
    }
    if let Some(t) = tracks.iter().find(|t| t.label == track::AUDIO) {
        let addr = derive_track_address(identity, key, &t.label);
        let known = inner.tracks.lock().unwrap().contains_key(&addr);
        if !known {
            sfu.add_peer_key(addr, kid, key, &t.label);
            if bounded(
                "subscribe",
                sfu.subscribe_with(
                    addr,
                    &CsfuUrl::new(origin, addr).to_string(),
                    Some(class_for_label(&t.label)),
                ),
            )
            .await
            .is_some()
            {
                let remote = {
                    let mut remotes = inner.remotes.lock().unwrap();
                    let peer = remotes.get_mut(identity).unwrap();
                    peer.audio
                        .get_or_insert_with(|| {
                            let a = Arc::new(RemoteAudio::new(identity));
                            inner.emit(ConnectionEvent::TrackAdded {
                                identity: identity.to_owned(),
                                kind: MediaStreamKind::Microphone,
                                track: a.clone(),
                            });
                            a
                        })
                        .clone()
                };
                inner
                    .tracks
                    .lock()
                    .unwrap()
                    .insert(addr, Track::Audio(remote));
            }
        }
        mute_flag(inner, identity, MediaStreamKind::Microphone, t.muted, muted);
    }
    if let Some(t) = tracks.iter().find(|t| t.kind == TrackKind::Video) {
        mute_flag(inner, identity, MediaStreamKind::Camera, t.muted, muted);
    }
    apply_layer(inner, sfu, identity).await;
}

fn mute_flag(
    inner: &Arc<Inner>,
    identity: &str,
    kind: MediaStreamKind,
    is_muted: bool,
    muted: &mut HashMap<String, bool>,
) {
    let flag = format!("{identity}/{kind:?}");
    if muted.get(&flag) != Some(&is_muted) {
        muted.insert(flag, is_muted);
        let identity = identity.to_owned();
        inner.emit(if is_muted {
            ConnectionEvent::TrackMuted { identity, kind }
        } else {
            ConnectionEvent::TrackUnmuted { identity, kind }
        });
    }
}

/// The layer for a tile `want` pixels high: the smallest one at least four fifths as tall, else
/// the tallest. Half size until the host has said.
fn choose(layers: &[TrackInfo], want: Option<u32>) -> Option<&TrackInfo> {
    if layers.is_empty() {
        return None;
    }
    let Some(want) = want else {
        return layers
            .iter()
            .find(|t| t.label == track::VIDEO_HALF)
            .or(layers.first());
    };
    let mut sorted: Vec<&TrackInfo> = layers.iter().collect();
    sorted.sort_by_key(|t| t.height.unwrap_or(0));
    sorted
        .iter()
        .find(|t| t.height.unwrap_or(0) * 5 >= want * 4)
        .or(sorted.last())
        .copied()
}

/// Subscribe the layer a peer's tile wants, dropping the one before; a switch starts the decoder
/// again at the next keyframe (its own sequence numbers).
async fn apply_layer(inner: &Arc<Inner>, sfu: &Arc<SfuClient>, identity: &str) {
    let (label, kid, key, origin, current, video) = {
        let mut remotes = inner.remotes.lock().unwrap();
        let Some(peer) = remotes.get_mut(identity) else {
            return;
        };
        let label = if peer.demand {
            choose(&peer.layers, peer.want).map(|t| t.label.clone())
        } else {
            None
        };
        if label.is_some() && peer.video.is_none() {
            let v = Arc::new(RemoteVideo::new(identity));
            peer.video = Some(v.clone());
            inner.emit(ConnectionEvent::TrackAdded {
                identity: identity.to_owned(),
                kind: MediaStreamKind::Camera,
                track: v,
            });
        }
        (
            label,
            peer.key.0,
            peer.key.1.clone(),
            peer.origin.clone(),
            peer.current.clone(),
            peer.video.clone(),
        )
    };
    let target = label.map(|l| {
        let a = derive_track_address(identity, &key, &l);
        (l, a)
    });
    if target.as_ref().map(|t| t.1) == current.as_ref().map(|c| c.1) {
        return;
    }
    let Some(video) = video else { return };
    if let Some((label, addr)) = &target {
        sfu.add_peer_key(*addr, kid, &key, label);
        if bounded(
            "subscribe",
            sfu.subscribe_with(
                *addr,
                &CsfuUrl::new(&origin, *addr).to_string(),
                Some(class_for_label(label)),
            ),
        )
        .await
        .is_none()
        {
            return;
        }
        {
            let mut st = video.state.lock().unwrap();
            st.reorder = SeqReorderBuffer::new(true);
            st.started = false;
        }
        inner
            .tracks
            .lock()
            .unwrap()
            .insert(*addr, Track::Video(video.clone()));
        let _ = sfu.request_keyframe(*addr).await;
    }
    if let Some((_, old)) = &current {
        inner.tracks.lock().unwrap().remove(old);
        let _ = sfu.unsubscribe(*old).await;
    }
    if let Some(peer) = inner.remotes.lock().unwrap().get_mut(identity) {
        peer.current = target;
    }
    if crate::env::var_os("MASER_TRACE").is_some() {
        eprintln!(
            "rtc: t {:.3} {identity}: video layer {:?}",
            crate::t(),
            inner
                .remotes
                .lock()
                .unwrap()
                .get(identity)
                .and_then(|p| p.current.as_ref().map(|c| c.0.clone()))
        );
    }
}

/// Decrypted frames from the SFU, decoded and fanned out to whoever listens to that peer.
async fn recv_loop(inner: Arc<Inner>, sfu: Arc<SfuClient>) {
    let mut frames = sfu.spawn_receiver();
    let trace = crate::env::var_os("MASER_TRACE").is_some();
    let mut n = 0u64;
    while let Some(f) = frames.recv().await {
        let Some(track) = inner.tracks.lock().unwrap().get(&f.address).cloned() else {
            continue;
        };
        n += 1;
        if trace && n % 50 == 1 {
            eprintln!(
                "rtc: frame {n} from {} seq {} {} bytes",
                track.identity(),
                f.seq,
                f.payload.len()
            );
        }
        match track {
            Track::Audio(remote) => {
                #[cfg(target_arch = "wasm32")]
                unpack_opus_batch(&f.payload)
                    .into_iter()
                    .for_each(|pkt| remote.packet(pkt));
                #[cfg(not(target_arch = "wasm32"))]
                let mut dec = remote.decoder.lock().unwrap();
                #[cfg(not(target_arch = "wasm32"))]
                for pkt in unpack_opus_batch(&f.payload) {
                    if let Ok(pcm) = dec.decode(pkt) {
                        let _ = remote.frames.send(AudioFrame {
                            samples_per_channel: pcm.len() as u32,
                            data: pcm,
                            sample_rate: 48_000,
                            num_channels: 1,
                        });
                    }
                }
            }
            Track::Video(remote) => {
                let Some((_, chunk)) = unpack_video_payload(&f.payload) else {
                    continue;
                };
                let flags = if chunk.first().is_some_and(|b| b & 1 == 0) {
                    FLAG_KEYFRAME
                } else {
                    0
                }; // VP8: bit 0 clear = keyframe
                let now = crate::Instant::now();
                let (emitted, want_key) = {
                    let mut st = remote.state.lock().unwrap();
                    let emitted = st.reorder.push(f.seq, chunk.to_vec(), flags, now);
                    if !emitted.is_empty() {
                        st.started = true;
                    }
                    let want = !st.started && now.duration_since(st.asked) > Duration::from_secs(1);
                    if want {
                        st.asked = now;
                    }
                    (emitted, want)
                };
                if want_key {
                    let _ = sfu.request_keyframe(f.address).await;
                }
                #[cfg(target_arch = "wasm32")]
                emitted
                    .into_iter()
                    .for_each(|(_, data, _)| remote.chunk(data));
                #[cfg(not(target_arch = "wasm32"))]
                for (_, data, _) in emitted {
                    let decoded = remote.state.lock().unwrap().decoder.decode(&data);
                    match decoded {
                        Some(buf) => {
                            let _ = remote.frames.send(Some(Arc::new(VideoFrame {
                                buffer: buf,
                                rotation: Default::default(),
                                timestamp_us: 0,
                            })));
                        }
                        None => {
                            // Lost a reference: start again at the next keyframe.
                            {
                                let mut st = remote.state.lock().unwrap();
                                st.reorder = SeqReorderBuffer::new(true);
                                st.started = false;
                                st.asked = now;
                            }
                            let _ = sfu.request_keyframe(f.address).await;
                        }
                    }
                }
            }
        }
    }
    inner.emit(ConnectionEvent::Closed {
        message: "the SFU session ended".into(),
    });
}

#[cfg(not(target_arch = "wasm32"))]
/// Encode the microphone's PCM in 20 ms Opus frames, two to a payload, and send them encrypted
/// under the current key epoch.
async fn send_loop(
    inner: Arc<Inner>,
    mut frames: mpsc::Receiver<AudioFrame>,
    mut epoch: watch::Receiver<Option<Epoch>>,
) {
    let Ok(mut enc) = OpusPipeline::new() else {
        return;
    };
    let mut pcm: Vec<i16> = Vec::new();
    let mut packets: Vec<Vec<u8>> = Vec::new();
    let mut seq = 0u64;
    let mut cur: Option<(Epoch, Encryptor)> = None;
    let trace = crate::env::var_os("MASER_TRACE").is_some();
    let opts = SendOpts {
        priority: send_priority(class_for_label(track::AUDIO)),
        deadline: None,
    };
    let mut got = 0u64;
    while let Some(f) = frames.recv().await {
        got += 1;
        if trace && got % 250 == 1 {
            eprintln!(
                "rtc: t {:.3} mic frame {got} ({} samples)",
                crate::t(),
                f.data.len()
            );
        }
        pcm.extend(mono(&f));
        while pcm.len() >= OPUS_FRAME_SAMPLES {
            let chunk: Vec<i16> = pcm.drain(..OPUS_FRAME_SAMPLES).collect();
            if let Ok(p) = enc.encode(&chunk) {
                packets.push(p);
            }
            if packets.len() < OPUS_BATCH {
                continue;
            }
            let payload = pack_opus_batch(&packets);
            packets.clear();
            let muted = inner
                .mic
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|m| m.muted.load(Ordering::Relaxed));
            let e = epoch.borrow_and_update().clone();
            if cur.as_ref().map(|(c, _)| c.kid) != e.as_ref().map(|e| e.kid) {
                cur = e.map(|e| {
                    let enc = Encryptor::new(e.kid, &e.key, track::AUDIO);
                    (e, enc)
                });
            }
            if muted {
                continue;
            }
            if let Some((e, enc)) = &mut cur {
                seq += 1;
                if trace && seq % 50 == 1 {
                    eprintln!("rtc: sent {seq} frames on {}", e.audio);
                }
                let send = e.sfu.send_frame_with(
                    e.audio,
                    seq,
                    enc,
                    &payload,
                    FLAG_KEYFRAME | FLAG_DISPOSABLE,
                    SendOpts {
                        deadline: Some(crate::Instant::now() + Duration::from_millis(700)),
                        ..opts
                    },
                );
                if timeout(Duration::from_secs(2), send).await.is_err() && trace {
                    eprintln!("rtc: t {:.3} send {seq} timed out", crate::t());
                }
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Interleaved PCM to 48 kHz mono; other rates are passed through (the capture side resamples).
fn mono(f: &AudioFrame) -> Vec<i16> {
    let ch = f.num_channels.max(1) as usize;
    if ch == 1 {
        return f.data.clone();
    }
    f.data
        .chunks(ch)
        .map(|c| (c.iter().map(|&s| s as i32).sum::<i32>() / ch as i32) as i16)
        .collect()
}

/// Our microphone publication.
struct Mic {
    frames: mpsc::Sender<AudioFrame>,
    muted: AtomicBool,
    inner: std::sync::Weak<Inner>,
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl LocalTrackHandle for Mic {
    fn kind(&self) -> MediaStreamKind {
        MediaStreamKind::Microphone
    }

    fn set_muted(&self, muted: bool) -> Result<(), TransportError> {
        self.muted.store(muted, Ordering::Relaxed);
        if let Some(i) = self.inner.upgrade() {
            i.keys.changed.notify_one();
        }
        Ok(())
    }

    async fn unpublish(&self) -> Result<(), TransportError> {
        Ok(())
    }

    async fn capture_audio(&self, frame: AudioFrame) -> Result<(), TransportError> {
        self.frames
            .send(frame)
            .await
            .map_err(|_| TransportError::Closed("publication ended".into()))
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// A peer's audio track: one decoder, frames broadcast to every listener.
struct RemoteAudio {
    identity: String,
    decoder: Mutex<OpusPipeline>,
    frames: broadcast::Sender<AudioFrame>,
}

#[cfg(not(target_arch = "wasm32"))]
impl RemoteAudio {
    fn new(identity: &str) -> Self {
        Self {
            identity: identity.to_owned(),
            decoder: Mutex::new(OpusPipeline::new().expect("libopus decoder")),
            frames: broadcast::channel(64).0,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl RemoteTrackHandle for RemoteAudio {
    fn kind(&self) -> MediaStreamKind {
        MediaStreamKind::Microphone
    }

    fn audio_frames(&self) -> Option<FrameStream<'static, AudioFrame>> {
        let rx = self.frames.subscribe();
        Some(Box::pin(futures_util::stream::unfold(
            rx,
            |mut rx| async move {
                loop {
                    match rx.recv().await {
                        Ok(f) => return Some((f, rx)),
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => return None,
                    }
                }
            },
        )))
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// A peer's camera: reordered, decoded, latest frame wins.
struct RemoteVideo {
    identity: String,
    state: Mutex<VideoRx>,
    frames: watch::Sender<Option<Arc<VideoFrame>>>,
}

#[cfg(not(target_arch = "wasm32"))]
struct VideoRx {
    decoder: vp8::Decoder,
    reorder: SeqReorderBuffer,
    /// A keyframe has been seen since the last reset.
    started: bool,
    /// When a keyframe was last requested.
    asked: crate::Instant,
}

#[cfg(not(target_arch = "wasm32"))]
impl RemoteVideo {
    fn new(identity: &str) -> Self {
        let state = VideoRx {
            decoder: vp8::Decoder::new().expect("libvpx decoder"),
            reorder: SeqReorderBuffer::new(true),
            started: false,
            asked: crate::Instant::now() - Duration::from_secs(2),
        };
        Self {
            identity: identity.to_owned(),
            state: Mutex::new(state),
            frames: watch::channel(None).0,
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl RemoteTrackHandle for RemoteVideo {
    fn kind(&self) -> MediaStreamKind {
        MediaStreamKind::Camera
    }

    fn video_frames(&self) -> Option<FrameStream<'static, VideoFrame>> {
        let rx = self.frames.subscribe();
        Some(Box::pin(futures_util::stream::unfold(
            rx,
            |mut rx| async move {
                loop {
                    rx.changed().await.ok()?;
                    let f = rx.borrow_and_update().clone();
                    if let Some(f) = f {
                        return Some(((*f).clone(), rx));
                    }
                }
            },
        )))
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Our camera publication: the latest captured frame, encoded by `video_send_loop`.
struct Cam {
    frame: watch::Sender<Option<Arc<VideoFrame>>>,
    muted: AtomicBool,
    inner: std::sync::Weak<Inner>,
    size: (u32, u32),
}

#[cfg(not(target_arch = "wasm32"))]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl LocalTrackHandle for Cam {
    fn kind(&self) -> MediaStreamKind {
        MediaStreamKind::Camera
    }

    fn set_muted(&self, muted: bool) -> Result<(), TransportError> {
        self.muted.store(muted, Ordering::Relaxed);
        if let Some(i) = self.inner.upgrade() {
            i.keys.changed.notify_one();
            i.keyframe.store(true, Ordering::Relaxed);
        }
        Ok(())
    }

    async fn unpublish(&self) -> Result<(), TransportError> {
        Ok(())
    }

    fn capture_video(&self, frame: VideoFrame) -> Result<(), TransportError> {
        self.frame
            .send(Some(Arc::new(frame)))
            .map_err(|_| TransportError::Closed("publication ended".into()))
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Encode captured frames as three VP8 layers (full, half, quarter; the quarter at half the frame
/// rate) and send them under the current key epoch; each new epoch, mute change or keyframe
/// request starts every layer with a keyframe.
async fn video_send_loop(
    inner: Arc<Inner>,
    mut frames: watch::Receiver<Option<Arc<VideoFrame>>>,
    mut epoch: watch::Receiver<Option<Epoch>>,
) {
    struct Layer {
        enc: Option<vp8::Encoder>,
        encryptor: Option<Encryptor>,
        seq: u64,
    }
    let mut layers: [Layer; 3] = std::array::from_fn(|_| Layer {
        enc: None,
        encryptor: None,
        seq: 0,
    });
    let mut cur: Option<Epoch> = None;
    let mut n = 0u64;
    let mut last = crate::Instant::now();
    let trace = crate::env::var_os("MASER_TRACE").is_some();
    let opts = SendOpts {
        priority: send_priority(class_for_label(track::VIDEO)),
        deadline: None,
    };
    while frames.changed().await.is_ok() {
        let Some(f) = frames.borrow_and_update().clone() else {
            continue;
        };
        let e = epoch
            .borrow_and_update()
            .clone()
            .filter(|e| e.video.is_some());
        let mut force = inner.keyframe.swap(false, Ordering::Relaxed);
        if cur.as_ref().map(|c| (c.kid, c.video)) != e.as_ref().map(|e| (e.kid, e.video)) {
            cur = e;
            for (l, spec) in layers.iter_mut().zip(VIDEO_LAYERS) {
                l.encryptor = cur
                    .as_ref()
                    .map(|e| Encryptor::new(e.kid, &e.key, spec.label));
            }
            force = true;
        }
        let muted = inner
            .cam
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|c| c.muted.load(Ordering::Relaxed));
        let Some(e) = &cur else { continue };
        if muted {
            continue;
        }
        let now = crate::Instant::now();
        let dur = now
            .duration_since(last)
            .clamp(Duration::from_millis(1), Duration::from_millis(200));
        last = now;
        n += 1;
        let half = shrink(&f.buffer, 2);
        let quarter = shrink(&half, 2);
        for (i, (layer, spec)) in layers.iter_mut().zip(VIDEO_LAYERS).enumerate() {
            let (buf, fps, dur) = match i {
                0 => (&f.buffer, VIDEO_FPS, dur),
                1 => (&half, VIDEO_FPS, dur),
                _ => (&quarter, VIDEO_FPS / 2, dur * 2),
            };
            if i == 2 && n % 2 == 1 {
                continue;
            } // the thumbnail layer at half the rate
            let (w, h) = (buf.width, buf.height);
            if layer.enc.as_ref().is_none_or(|x| x.size() != (w, h)) {
                layer.enc =
                    vp8::Encoder::new(w, h, video_bitrate(w, h, fps as f64, spec.floor_bps) / 1000)
                        .ok();
                force = true;
            }
            let (Some(encoder), Some(encryptor)) = (&mut layer.enc, &mut layer.encryptor) else {
                continue;
            };
            let Some((bytes, key)) = encoder.encode(buf, dur.as_millis() as u64, force) else {
                continue;
            };
            layer.seq += 1;
            let addr = e.video.unwrap()[i];
            if trace && layer.seq % 100 == 1 {
                eprintln!(
                    "rtc: sent {} {} ({} bytes, key {key}) on {addr}",
                    spec.label,
                    layer.seq,
                    bytes.len()
                );
            }
            let payload = pack_video_payload(dur, &bytes);
            let send = e.sfu.send_frame_with(
                addr,
                layer.seq,
                encryptor,
                &payload,
                if key { FLAG_KEYFRAME } else { 0 },
                opts,
            );
            if timeout(Duration::from_secs(2), send).await.is_err() && trace {
                eprintln!("rtc: t {:.3} video send timed out", crate::t());
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Box-filter downscale of an I420 frame by an integer factor (even sizes assumed).
fn shrink(b: &I420Buffer, n: usize) -> I420Buffer {
    fn plane(src: &[u8], stride: usize, w: usize, h: usize, n: usize) -> (Vec<u8>, usize, usize) {
        let (ow, oh) = ((w / n).max(1), (h / n).max(1));
        let mut out = Vec::with_capacity(ow * oh);
        for y in 0..oh {
            for x in 0..ow {
                let mut acc = 0u32;
                for dy in 0..n {
                    for dx in 0..n {
                        acc +=
                            src[(y * n + dy).min(h - 1) * stride + (x * n + dx).min(w - 1)] as u32;
                    }
                }
                out.push((acc / (n * n) as u32) as u8);
            }
        }
        (out, ow, oh)
    }
    let (w, h) = (b.width as usize, b.height as usize);
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let (y, ow, oh) = plane(&b.data_y, b.stride_y as usize, w, h, n);
    let (u, uw, _) = plane(&b.data_u, b.stride_u as usize, cw, ch, n);
    let (v, _, _) = plane(&b.data_v, b.stride_v as usize, cw, ch, n);
    I420Buffer {
        width: ow as u32,
        height: oh as u32,
        data_y: y,
        stride_y: ow as u32,
        data_u: u,
        stride_u: uw as u32,
        data_v: v,
        stride_v: uw as u32,
    }
}

// ---- video: codec, pixels, capture ----

/// Capture ceiling: 720p, with half and quarter layers derived from it.
const VIDEO_W: u32 = 1280;
const VIDEO_H: u32 = 720;
const VIDEO_FPS: u32 = 30;

#[cfg(not(target_arch = "wasm32"))]
/// MSYS2's libvpx imports `_setjmp`, which zig's UCRT import library (cross.sh) lacks: it is
/// the CRT's `__intrinsic_setjmp` under another name, so the import slot is filled in here.
#[cfg(all(windows, target_env = "gnu"))]
mod setjmp {
    unsafe extern "C" {
        fn __intrinsic_setjmp();
    }
    #[unsafe(no_mangle)]
    #[used]
    static __imp__setjmp: unsafe extern "C" fn() = __intrinsic_setjmp;
}

#[cfg(not(target_arch = "wasm32"))]
/// VP8 over the system libvpx: realtime settings, one layer.
mod vp8 {
    use matrix_rtc_transport::I420Buffer;
    use std::ffi::c_int;
    use vpx_sys as ffi;

    pub struct Encoder {
        ctx: ffi::vpx_codec_ctx_t,
        size: (u32, u32),
        pts: i64,
        buf: Vec<u8>,
    }
    pub struct Decoder {
        ctx: ffi::vpx_codec_ctx_t,
    }
    // The contexts are only ever touched from one task at a time.
    unsafe impl Send for Encoder {}
    unsafe impl Send for Decoder {}

    fn check(e: ffi::vpx_codec_err_t) -> Result<(), String> {
        if e == ffi::vpx_codec_err_t::VPX_CODEC_OK {
            Ok(())
        } else {
            Err(format!("libvpx: {e:?}"))
        }
    }

    impl Encoder {
        pub fn new(w: u32, h: u32, kbps: u32) -> Result<Self, String> {
            unsafe {
                let iface = ffi::vpx_codec_vp8_cx();
                // libvpx fills these in; zero is not a valid value for their enum fields.
                let mut cfg = std::mem::MaybeUninit::<ffi::vpx_codec_enc_cfg_t>::uninit();
                check(ffi::vpx_codec_enc_config_default(
                    iface,
                    cfg.as_mut_ptr(),
                    0,
                ))?;
                let mut cfg = cfg.assume_init();
                cfg.g_w = w;
                cfg.g_h = h;
                cfg.g_timebase = ffi::vpx_rational { num: 1, den: 1000 };
                cfg.rc_target_bitrate = kbps;
                cfg.rc_end_usage = ffi::vpx_rc_mode::VPX_CBR;
                cfg.g_lag_in_frames = 0;
                cfg.g_threads = 2;
                cfg.g_error_resilient = 1;
                cfg.kf_max_dist = 300;
                let mut ctx = std::mem::MaybeUninit::<ffi::vpx_codec_ctx_t>::uninit();
                check(ffi::vpx_codec_enc_init_ver(
                    ctx.as_mut_ptr(),
                    iface,
                    &cfg,
                    0,
                    ffi::VPX_ENCODER_ABI_VERSION as c_int,
                ))?;
                let mut ctx = ctx.assume_init();
                // Fastest preset: this is a video call, not an archive.
                ffi::vpx_codec_control_(
                    &mut ctx,
                    ffi::vp8e_enc_control_id::VP8E_SET_CPUUSED as c_int,
                    8 as c_int,
                );
                Ok(Self {
                    ctx,
                    size: (w, h),
                    pts: 0,
                    buf: Vec::new(),
                })
            }
        }

        pub fn size(&self) -> (u32, u32) {
            self.size
        }

        /// One frame in, at most one compressed frame out: `(bytes, is_keyframe)`.
        pub fn encode(
            &mut self,
            f: &I420Buffer,
            duration_ms: u64,
            keyframe: bool,
        ) -> Option<(Vec<u8>, bool)> {
            let (w, h) = (f.width as usize, f.height as usize);
            let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
            // A frame whose planes are shorter than its size says (seen once from the camera path)
            // is dropped, not a panic.
            let short = |d: &[u8], stride: u32, rows: usize, cols: usize| {
                rows == 0 || cols == 0 || d.len() < (rows - 1) * stride as usize + cols
            };
            if short(&f.data_y, f.stride_y, h, w)
                || short(&f.data_u, f.stride_u, ch, cw)
                || short(&f.data_v, f.stride_v, ch, cw)
            {
                if crate::env::var_os("MASER_TRACE").is_some() {
                    eprintln!(
                        "rtc: short frame {w}x{h} y {} u {} v {}",
                        f.data_y.len(),
                        f.data_u.len(),
                        f.data_v.len()
                    );
                }
                return None;
            }
            self.buf.clear();
            for r in 0..h {
                self.buf
                    .extend_from_slice(&f.data_y[r * f.stride_y as usize..][..w]);
            }
            for r in 0..ch {
                self.buf
                    .extend_from_slice(&f.data_u[r * f.stride_u as usize..][..cw]);
            }
            for r in 0..ch {
                self.buf
                    .extend_from_slice(&f.data_v[r * f.stride_v as usize..][..cw]);
            }
            unsafe {
                let mut img = std::mem::MaybeUninit::<ffi::vpx_image_t>::uninit();
                ffi::vpx_img_wrap(
                    img.as_mut_ptr(),
                    ffi::vpx_img_fmt::VPX_IMG_FMT_I420,
                    w as u32,
                    h as u32,
                    1,
                    self.buf.as_mut_ptr(),
                );
                let img = img.assume_init();
                let flags = if keyframe {
                    ffi::VPX_EFLAG_FORCE_KF as i64
                } else {
                    0
                };
                if ffi::vpx_codec_encode(
                    &mut self.ctx,
                    &img,
                    self.pts,
                    duration_ms.max(1) as _,
                    flags as _,
                    ffi::VPX_DL_REALTIME as _,
                ) != ffi::vpx_codec_err_t::VPX_CODEC_OK
                {
                    return None;
                }
                self.pts += duration_ms.max(1) as i64;
                let mut iter: ffi::vpx_codec_iter_t = std::ptr::null();
                let mut out = None;
                loop {
                    let pkt = ffi::vpx_codec_get_cx_data(&mut self.ctx, &mut iter);
                    if pkt.is_null() {
                        break;
                    }
                    if (*pkt).kind == ffi::vpx_codec_cx_pkt_kind::VPX_CODEC_CX_FRAME_PKT {
                        let fr = (*pkt).data.frame;
                        out = Some((
                            std::slice::from_raw_parts(fr.buf as *const u8, fr.sz).to_vec(),
                            fr.flags & ffi::VPX_FRAME_IS_KEY != 0,
                        ));
                    }
                }
                out
            }
        }
    }

    impl Drop for Encoder {
        fn drop(&mut self) {
            unsafe {
                ffi::vpx_codec_destroy(&mut self.ctx);
            }
        }
    }

    impl Decoder {
        pub fn new() -> Result<Self, String> {
            unsafe {
                let mut ctx = std::mem::MaybeUninit::<ffi::vpx_codec_ctx_t>::uninit();
                check(ffi::vpx_codec_dec_init_ver(
                    ctx.as_mut_ptr(),
                    ffi::vpx_codec_vp8_dx(),
                    std::ptr::null(),
                    0,
                    ffi::VPX_DECODER_ABI_VERSION as c_int,
                ))?;
                Ok(Self {
                    ctx: ctx.assume_init(),
                })
            }
        }

        /// `None` on a corrupt frame or a missing reference: the caller resyncs on a keyframe.
        pub fn decode(&mut self, data: &[u8]) -> Option<I420Buffer> {
            unsafe {
                if ffi::vpx_codec_decode(
                    &mut self.ctx,
                    data.as_ptr(),
                    data.len() as _,
                    std::ptr::null_mut(),
                    0,
                ) != ffi::vpx_codec_err_t::VPX_CODEC_OK
                {
                    return None;
                }
                let mut iter: ffi::vpx_codec_iter_t = std::ptr::null();
                let img = ffi::vpx_codec_get_frame(&mut self.ctx, &mut iter);
                if img.is_null() {
                    return None;
                }
                let img = &*img;
                let (w, h) = (img.d_w as usize, img.d_h as usize);
                let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
                let plane = |i: usize, rows: usize, cols: usize| -> Vec<u8> {
                    let stride = img.stride[i] as usize;
                    let mut v = Vec::with_capacity(rows * cols);
                    for r in 0..rows {
                        v.extend_from_slice(std::slice::from_raw_parts(
                            img.planes[i].add(r * stride),
                            cols,
                        ));
                    }
                    v
                };
                Some(I420Buffer {
                    width: w as u32,
                    height: h as u32,
                    data_y: plane(0, h, w),
                    stride_y: w as u32,
                    data_u: plane(1, ch, cw),
                    stride_u: cw as u32,
                    data_v: plane(2, ch, cw),
                    stride_v: cw as u32,
                })
            }
        }
    }

    impl Drop for Decoder {
        fn drop(&mut self) {
            unsafe {
                ffi::vpx_codec_destroy(&mut self.ctx);
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// BT.601 limited-range, 2x2 chroma. Odd edges are dropped.
fn rgb_to_i420(rgb: &[u8], w: u32, h: u32) -> I420Buffer {
    let (w, h) = ((w & !1) as usize, (h & !1) as usize);
    let (cw, ch) = (w / 2, h / 2);
    let stride = (rgb.len() / h.max(1)) / 3 * 3; // bytes per source row
    let px = |x: usize, y: usize| {
        let o = y * stride + x * 3;
        (rgb[o] as f32, rgb[o + 1] as f32, rgb[o + 2] as f32)
    };
    let mut y_plane = vec![0u8; w * h];
    let (mut u, mut v) = (vec![0u8; cw * ch], vec![0u8; cw * ch]);
    for y in 0..h {
        for x in 0..w {
            let (r, g, b) = px(x, y);
            y_plane[y * w + x] = (0.257 * r + 0.504 * g + 0.098 * b + 16.0) as u8;
        }
    }
    for cy in 0..ch {
        for cx in 0..cw {
            let (mut sr, mut sg, mut sb) = (0.0, 0.0, 0.0);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (r, g, b) = px(cx * 2 + dx, cy * 2 + dy);
                sr += r;
                sg += g;
                sb += b;
            }
            let (r, g, b) = (sr / 4.0, sg / 4.0, sb / 4.0);
            u[cy * cw + cx] = (-0.148 * r - 0.291 * g + 0.439 * b + 128.0) as u8;
            v[cy * cw + cx] = (0.439 * r - 0.368 * g - 0.071 * b + 128.0) as u8;
        }
    }
    I420Buffer {
        width: w as u32,
        height: h as u32,
        data_y: y_plane,
        stride_y: w as u32,
        data_u: u,
        stride_u: cw as u32,
        data_v: v,
        stride_v: cw as u32,
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn i420_to_rgba(b: &I420Buffer) -> egui::ColorImage {
    let (w, h) = (b.width as usize, b.height as usize);
    let mut px = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let yy = (b.data_y[y * b.stride_y as usize + x] as f32 - 16.0) * 1.164;
            let u = b.data_u[(y / 2) * b.stride_u as usize + x / 2] as f32 - 128.0;
            let v = b.data_v[(y / 2) * b.stride_v as usize + x / 2] as f32 - 128.0;
            let c = |f: f32| f.clamp(0.0, 255.0) as u8;
            px.push(egui::Color32::from_rgb(
                c(yy + 1.596 * v),
                c(yy - 0.392 * u - 0.813 * v),
                c(yy + 2.017 * u),
            ));
        }
    }
    egui::ColorImage {
        size: [w, h],
        source_size: egui::Vec2::new(w as f32, h as f32),
        pixels: px,
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Camera capture on its own thread: frames go to the publication and, as a preview, to the UI.
struct Video {
    stop: Arc<AtomicBool>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Video {
    fn start(
        cam: Arc<dyn LocalTrackHandle>,
        tone: bool,
        ui: Ui,
        device: Option<String>,
    ) -> Result<Video, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let stop2 = stop.clone();
        std::thread::Builder::new()
            .name("camera".into())
            .spawn(move || {
                let push = |buf: I420Buffer| {
                    ui(Up::Frame("you".into(), Some(Arc::new(i420_to_rgba(&buf)))));
                    cam.capture_video(VideoFrame {
                        buffer: buf,
                        rotation: Default::default(),
                        timestamp_us: 0,
                    })
                    .is_ok()
                };
                let period = Duration::from_millis(1000 / VIDEO_FPS as u64);
                if tone {
                    let _ = ready_tx.send(Ok(()));
                    let start = crate::Instant::now();
                    let mut n = 0u64;
                    while !stop2.load(Ordering::Relaxed) {
                        if !push(test_card(n)) {
                            break;
                        }
                        n += 1;
                        std::thread::sleep(
                            (start + period * n as u32)
                                .saturating_duration_since(crate::Instant::now()),
                        );
                    }
                } else {
                    let mut camera = match camera::open(device.as_deref()) {
                        Ok(c) => {
                            let _ = ready_tx.send(Ok(()));
                            c
                        }
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                    };
                    let mut next = crate::Instant::now();
                    while !stop2.load(Ordering::Relaxed) {
                        let Ok((rgb, w, h)) = camera.frame() else {
                            break;
                        };
                        if crate::Instant::now() < next {
                            continue;
                        } // the device runs faster than we send
                        next += period;
                        if !push(rgb_to_i420(&rgb, w, h)) {
                            break;
                        }
                    }
                }
                ui(Up::Frame("you".into(), None));
            })
            .map_err(|e| e.to_string())?;
        ready_rx
            .recv_timeout(Duration::from_secs(15))
            .map_err(|_| "the camera did not open in 15 s".to_owned())??;
        Ok(Video { stop })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Video {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// A moving test card (colour bands and a sweeping bar) for `MASER_TONE` runs; `MASER_TONE=noise`
/// adds grain, so that it costs the encoder, the uplink and the decoder what a camera's picture
/// does.
fn test_card(n: u64) -> I420Buffer {
    let (w, h) = (VIDEO_W as usize, VIDEO_H as usize);
    let mut rgb = vec![0u8; w * h * 3];
    let noise = crate::env::var("MASER_TONE").is_ok_and(|v| v == "noise");
    let mut seed = n.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let bar = (n as usize * 8) % w;
    for y in 0..h {
        for x in 0..w {
            let band = x * 7 / w;
            let (r, g, b) = [
                (255, 255, 255),
                (255, 255, 0),
                (0, 255, 255),
                (0, 255, 0),
                (255, 0, 255),
                (255, 0, 0),
                (0, 0, 255),
            ][band];
            let dark = y > h * 3 / 4;
            let on_bar = (x as isize - bar as isize).abs() < 12;
            let o = (y * w + x) * 3;
            let (r, g, b) = if on_bar {
                (255, 255, 255)
            } else if dark {
                (r / 4, g / 4, b / 4)
            } else {
                (r, g, b)
            };
            rgb[o] = r;
            rgb[o + 1] = g;
            rgb[o + 2] = b;
            if noise {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                for c in &mut rgb[o..o + 3] {
                    *c = c.saturating_add((seed & 63) as u8).saturating_sub(32);
                }
            }
        }
    }
    rgb_to_i420(&rgb, w as u32, h as u32)
}

#[cfg(not(target_arch = "wasm32"))]
mod camera {
    use nokhwa::pixel_format::RgbFormat;
    use nokhwa::utils::{CameraIndex, RequestedFormat, RequestedFormatType};

    pub struct Camera {
        inner: nokhwa::Camera,
        scale: u32,
    }

    /// The camera of that name (else the default), RGB, downscaled by an integer factor to at most
    /// 640 wide.
    pub fn open(name: Option<&str>) -> Result<Camera, String> {
        nokhwa::nokhwa_initialize(|_| {});
        let t0 = crate::Instant::now();
        while !nokhwa::nokhwa_check() && t0.elapsed() < std::time::Duration::from_secs(10) {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if !nokhwa::nokhwa_check() {
            return Err("no camera permission".into());
        }
        let index = name
            .and_then(|n| {
                nokhwa::query(nokhwa::utils::ApiBackend::Auto)
                    .ok()?
                    .into_iter()
                    .find(|c| c.human_name() == n)
                    .map(|c| c.index().clone())
            })
            .unwrap_or(CameraIndex::Index(0));
        let mut inner = nokhwa::Camera::new(
            index,
            RequestedFormat::new::<RgbFormat>(RequestedFormatType::AbsoluteHighestFrameRate),
        )
        .map_err(|e| e.to_string())?;
        inner.open_stream().map_err(|e| e.to_string())?;
        let scale = (inner.resolution().width_x as u32)
            .div_ceil(super::VIDEO_W)
            .max(1);
        Ok(Camera { inner, scale })
    }

    impl Camera {
        /// One frame as packed RGB plus its size.
        pub fn frame(&mut self) -> Result<(Vec<u8>, u32, u32), String> {
            let img = self
                .inner
                .frame()
                .and_then(|b| b.decode_image::<RgbFormat>())
                .map_err(|e| e.to_string())?;
            let (w, h, s) = (img.width(), img.height(), self.scale);
            if s == 1 {
                return Ok((img.into_raw(), w, h));
            }
            let (ow, oh) = (w / s, h / s);
            let src = img.as_raw();
            let mut out = Vec::with_capacity((ow * oh * 3) as usize);
            for oy in 0..oh {
                for ox in 0..ow {
                    let mut acc = [0u32; 3];
                    for dy in 0..s {
                        for dx in 0..s {
                            let o = (((oy * s + dy) * w + ox * s + dx) * 3) as usize;
                            for c in 0..3 {
                                acc[c] += src[o + c] as u32;
                            }
                        }
                    }
                    for c in acc {
                        out.push((c / (s * s)) as u8);
                    }
                }
            }
            Ok((out, ow, oh))
        }
    }
}

// ---- microphone and speaker ----

#[cfg(not(target_arch = "wasm32"))]
/// cpal in and out. Capture is chunked to 20 ms at 48 kHz mono and pushed into the publication;
/// playback mixes every peer's queue. Streams live on their own thread (cpal streams are not Send).
struct Audio {
    stop: Arc<AtomicBool>,
    queues: Arc<Mutex<HashMap<String, Jitter>>>,
    players: Mutex<HashMap<String, JoinHandle<()>>>,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct Jitter {
    buf: VecDeque<i16>,
    /// Playing; starts once `depth` is buffered, stops on underrun.
    live: bool,
    /// Samples buffered before it starts playing: PRIME, more while the peer's sound arrives in
    /// bursts (`deepen`).
    depth: usize,
    /// Frames since the depth last grew.
    calm: u32,
    /// Times it ran dry while playing (MASER_TRACE reports them).
    dry: u32,
}

#[cfg(not(target_arch = "wasm32"))]
/// Samples buffered before a peer starts playing (120 ms: payloads are 40 ms, and arrive with
/// jitter).
const PRIME: usize = 6 * OPUS_FRAME_SAMPLES;

#[cfg(not(target_arch = "wasm32"))]
/// The depth after a frame that came `wait` samples of time after the one before. A wait the
/// buffer could not cover (but not a pause: the peer muted, or stopped talking) deepens it to
/// cover that and a payload more, up to half a second: latency instead of a gap in every burst.
/// 5 s without one and it eases back by a frame.
fn deepen(j: &mut Jitter, wait: usize) {
    j.depth = j.depth.max(PRIME);
    if wait > j.depth && wait < 48_000 {
        j.depth = (wait + 2 * OPUS_FRAME_SAMPLES).min(24_000);
        j.calm = 0;
    } else {
        j.calm += 1;
        if j.calm >= 250 {
            j.calm = 0;
            j.depth = (j.depth - OPUS_FRAME_SAMPLES).max(PRIME);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Audio {
    fn start(mic: Arc<dyn LocalTrackHandle>, device: Option<String>) -> Result<Audio, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let queues: Arc<Mutex<HashMap<String, Jitter>>> = Default::default();
        let (tx, mut rx) = mpsc::channel::<Vec<i16>>(32);
        spawn(async move {
            while let Some(data) = rx.recv().await {
                let f = AudioFrame {
                    samples_per_channel: data.len() as u32,
                    data,
                    sample_rate: 48_000,
                    num_channels: 1,
                };
                if mic.capture_audio(f).await.is_err() {
                    break;
                }
            }
        });
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let (stop2, queues2) = (stop.clone(), queues.clone());
        // Tests: a 440 Hz tone instead of the microphone (no device, no permission prompt).
        let tone = crate::env::var_os("MASER_TONE").is_some();
        std::thread::Builder::new()
            .name("audio".into())
            .spawn(move || {
                match devices::open(tx, queues2, tone, device.as_deref()) {
                    Ok(streams) => {
                        let _ = ready_tx.send(Ok(()));
                        while !stop2.load(Ordering::Relaxed) {
                            std::thread::park_timeout(Duration::from_millis(200));
                        }
                        // Paused first: cpal's stream on a device that is not the default holds a
                        // handle to itself (its disconnect listener), so
                        // dropping it alone leaves the microphone open.
                        for s in &streams {
                            let _ = cpal::traits::StreamTrait::pause(s);
                        }
                        drop(streams);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "audio devices did not open in 5 s".to_owned())??;
        Ok(Audio {
            stop,
            queues,
            players: Mutex::new(HashMap::new()),
        })
    }

    fn play(&self, member_id: String, mut frames: FrameStream<'static, AudioFrame>) {
        let queues = self.queues.clone();
        let id = member_id.clone();
        let trace = crate::env::var_os("MASER_TRACE").is_some();
        let task = spawn(async move {
            let (mut n, mut last, mut gap) = (0u32, crate::Instant::now(), 0.0f32);
            while let Some(f) = frames.next().await {
                let mut q = queues.lock().unwrap();
                let j = q.entry(id.clone()).or_default();
                let wait = last.elapsed().as_secs_f32();
                last = crate::Instant::now();
                deepen(j, (wait * 48_000.0) as usize);
                if trace {
                    gap = gap.max(wait * 1e3);
                    n += 1;
                    if n % 50 == 0 {
                        eprintln!(
                            "rtc: t {:.3} audio {id}: 50 frames, longest wait {gap:.0} ms, {} ms \
                                queued (starts at {}), ran dry {} times",
                            crate::t(),
                            j.buf.len() / 48,
                            j.depth / 48,
                            j.dry
                        );
                        gap = 0.0;
                        j.dry = 0;
                    }
                }
                j.buf.extend(mono(&f));
                // A second more than it needs is latency nobody wants: skip ahead.
                if j.buf.len() > j.depth + 48_000 {
                    let n = j.buf.len() - j.depth;
                    j.buf.drain(..n);
                }
            }
            queues.lock().unwrap().remove(&id);
        });
        if let Some(old) = self.players.lock().unwrap().insert(member_id, task) {
            old.abort();
        }
    }

    fn stop(&self, member_id: &str) {
        if let Some(t) = self.players.lock().unwrap().remove(member_id) {
            t.abort();
        }
        self.queues.lock().unwrap().remove(member_id);
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Audio {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for (_, t) in self.players.lock().unwrap().drain() {
            t.abort();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Linear resampler: `step` input samples per output sample.
struct Resampler {
    step: f32,
    pos: f32,
    last: i16,
}

#[cfg(not(target_arch = "wasm32"))]
impl Resampler {
    fn new(from_hz: u32, to_hz: u32) -> Self {
        Self {
            step: from_hz as f32 / to_hz as f32,
            pos: 1.0,
            last: 0,
        }
    }

    fn run(&mut self, inp: &[i16]) -> Vec<i16> {
        if inp.is_empty() {
            return Vec::new();
        }
        if self.step == 1.0 {
            return inp.to_vec();
        }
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

#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod devices {
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, Sample, SizedSample, Stream};

    /// Open the microphone of that name (else the default) and the default speaker; the streams
    /// stop when dropped.
    pub fn open(
        tx: mpsc::Sender<Vec<i16>>,
        queues: Arc<Mutex<HashMap<String, Jitter>>>,
        tone: bool,
        mic: Option<&str>,
    ) -> Result<Vec<Stream>, String> {
        let host = cpal::default_host();
        let output = host.default_output_device().ok_or("no speaker")?;
        let ocfg = output.default_output_config().map_err(|e| e.to_string())?;
        let (och, orate) = (ocfg.channels() as usize, ocfg.sample_rate().0);

        let mut streams = Vec::new();
        if tone {
            std::thread::spawn(move || {
                let start = crate::Instant::now();
                let mut n = 0u64;
                loop {
                    let frame: Vec<i16> = (0..OPUS_FRAME_SAMPLES)
                        .map(|i| {
                            ((((n * OPUS_FRAME_SAMPLES as u64 + i as u64) as f32 / 48_000.0)
                                * 440.0
                                * std::f32::consts::TAU)
                                .sin()
                                * 8000.0) as i16
                        })
                        .collect();
                    if tx.blocking_send(frame).is_err() {
                        break;
                    }
                    n += 1;
                    // Paced from the start, not sleep-to-sleep: a bare 20 ms sleep drifts late and
                    // starves the receiver.
                    std::thread::sleep(
                        (start + Duration::from_millis(20 * n))
                            .saturating_duration_since(crate::Instant::now()),
                    );
                }
            });
        } else {
            let mut acc: Vec<i16> = Vec::new();
            streams.push(microphone(mic, move |pcm| {
                acc.extend(pcm);
                while acc.len() >= OPUS_FRAME_SAMPLES {
                    // full: the sender is behind, drop
                    let _ = tx.try_send(acc.drain(..OPUS_FRAME_SAMPLES).collect());
                }
            })?);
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
                for c in frame {
                    *c = s;
                }
            }
        };
        let o = speaker(&output, ocfg, source)?;
        streams.push(o);
        Ok(streams)
    }

    /// The microphone of that name (else the default), started: `sink` gets what it hears as
    /// 48 kHz mono.
    pub(crate) fn microphone(
        mic: Option<&str>,
        mut sink: impl FnMut(Vec<i16>) + Send + 'static,
    ) -> Result<Stream, String> {
        let host = cpal::default_host();
        let input = mic
            .and_then(|n| {
                host.input_devices()
                    .ok()?
                    .find(|d| d.name().ok().as_deref() == Some(n))
            })
            .or_else(|| host.default_input_device())
            .ok_or("no microphone")?;
        let icfg = input.default_input_config().map_err(|e| e.to_string())?;
        let (ich, irate) = (icfg.channels() as usize, icfg.sample_rate().0);
        let mut rs = Resampler::new(irate, 48_000);
        let sink = move |mono: Vec<i16>| sink(rs.run(&mono));
        let i = match icfg.sample_format() {
            cpal::SampleFormat::F32 => capture::<f32>(&input, &icfg.into(), ich, sink),
            cpal::SampleFormat::I16 => capture::<i16>(&input, &icfg.into(), ich, sink),
            cpal::SampleFormat::U16 => capture::<u16>(&input, &icfg.into(), ich, sink),
            f => return Err(format!("unsupported microphone sample format {f:?}")),
        }?;
        i.play().map_err(|e| e.to_string())?;
        Ok(i)
    }

    /// A started stream on that speaker, which `source` fills (floats, whatever the device takes).
    pub(crate) fn speaker(
        output: &cpal::Device,
        cfg: cpal::SupportedStreamConfig,
        source: impl FnMut(&mut [f32]) + Send + 'static,
    ) -> Result<Stream, String> {
        let o = match cfg.sample_format() {
            cpal::SampleFormat::F32 => playback::<f32>(output, &cfg.into(), source),
            cpal::SampleFormat::I16 => playback::<i16>(output, &cfg.into(), source),
            cpal::SampleFormat::U16 => playback::<u16>(output, &cfg.into(), source),
            f => return Err(format!("unsupported speaker sample format {f:?}")),
        }?;
        o.play().map_err(|e| e.to_string())?;
        Ok(o)
    }

    /// One 48 kHz sample: every live peer summed, clipped.
    fn mix(queues: &mut HashMap<String, Jitter>) -> i16 {
        let mut sum = 0i32;
        for j in queues.values_mut() {
            if !j.live && j.buf.len() >= j.depth.max(PRIME) {
                j.live = true;
            }
            if j.live {
                match j.buf.pop_front() {
                    Some(s) => sum += s as i32,
                    None => {
                        j.live = false;
                        j.dry += 1;
                    }
                }
            }
        }
        sum.clamp(i16::MIN as i32, i16::MAX as i32) as i16
    }

    fn capture<T: SizedSample>(
        dev: &cpal::Device,
        cfg: &cpal::StreamConfig,
        ch: usize,
        mut sink: impl FnMut(Vec<i16>) + Send + 'static,
    ) -> Result<Stream, String>
    where
        i16: FromSample<T>,
    {
        dev.build_input_stream(
            cfg,
            move |data: &[T], _| {
                sink(
                    data.chunks(ch)
                        .map(|f| {
                            (f.iter().map(|&s| i16::from_sample(s) as i32).sum::<i32>() / ch as i32)
                                as i16
                        })
                        .collect(),
                )
            },
            |e| eprintln!("microphone: {e}"),
            None,
        )
        .map_err(|e| e.to_string())
    }

    fn playback<T: SizedSample + FromSample<f32>>(
        dev: &cpal::Device,
        cfg: &cpal::StreamConfig,
        mut source: impl FnMut(&mut [f32]) + Send + 'static,
    ) -> Result<Stream, String> {
        let mut scratch: Vec<f32> = Vec::new();
        dev.build_output_stream(
            cfg,
            move |data: &mut [T], _| {
                scratch.resize(data.len(), 0.0);
                source(&mut scratch);
                for (d, s) in data.iter_mut().zip(&scratch) {
                    *d = T::from_sample(*s);
                }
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
    fn jitter_deepens_for_bursts_only() {
        let mut j = Jitter::default();
        deepen(&mut j, 960);
        assert_eq!(j.depth, PRIME);
        // 200 ms between frames: more than it holds, so it holds that and a payload from now on.
        deepen(&mut j, 9_600);
        assert_eq!(j.depth, 9_600 + 1_920);
        // A pause is not jitter; and calm eases it back, a frame per 5 s, no further than where it
        // began.
        deepen(&mut j, 96_000);
        assert_eq!(j.depth, 11_520);
        for _ in 0..250 {
            deepen(&mut j, 960);
        }
        assert_eq!(j.depth, 11_520 - 960);
        for _ in 0..250 * 20 {
            deepen(&mut j, 960);
        }
        assert_eq!(j.depth, PRIME);
    }

    #[test]
    fn resampler_keeps_time() {
        // 44.1 kHz in, 48 kHz out: 441 samples become 480, give or take the boundary sample.
        let mut r = Resampler::new(44_100, 48_000);
        let total: usize = (0..10).map(|_| r.run(&[1000i16; 441]).len()).sum();
        assert!((4795..=4800).contains(&total), "{total}");
        assert_eq!(
            Resampler::new(48_000, 48_000).run(&[1, 2, 3]),
            vec![1, 2, 3]
        );
    }
}
