//! Calls in a browser: what rtc.rs has from native libraries (QUIC, Opus, VP8, the microphone,
//! camera and speaker) the page has of its own, driven through rtc.js. Media stays encoded on
//! this side: the browser's codecs hand over packets and take them, and what is drawn is a
//! `<video>` per tile, laid over the canvas (no pixels pass through here).
//!
//! The engine's track handles carry frames of PCM and I420. Here they carry the encoded bytes
//! instead (`coded_*` below make and read them), so that the rest of rtc.rs runs as it is.

use super::*;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "/src/web/rtc.js")]
extern "C" {
    type Session;
    #[wasm_bindgen(catch)]
    async fn connect(url: &str, hash: Option<String>) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(method)]
    fn start(
        this: &Session,
        control: &Closure<dyn FnMut(Vec<u8>)>,
        media: &Closure<dyn FnMut(Vec<u8>)>,
        closed: &Closure<dyn FnMut()>,
    );
    #[wasm_bindgen(method)]
    fn control(this: &Session, bytes: &[u8]);
    #[wasm_bindgen(method)]
    fn media(this: &Session, bytes: &[u8], order: i32, ttl: f64);
    #[wasm_bindgen(method)]
    fn close(this: &Session);

    #[wasm_bindgen(catch)]
    async fn devices() -> Result<JsValue, JsValue>;
    fn stop(handle: &JsValue);
    #[wasm_bindgen(js_name = micStart)]
    fn mic_start(
        device: Option<String>,
        packet: &Closure<dyn FnMut(Vec<u8>)>,
        error: &Closure<dyn FnMut(String)>,
    ) -> JsValue;
    #[wasm_bindgen(js_name = camStart)]
    fn cam_start(
        device: Option<String>,
        layers: Vec<u32>,
        chunk: &Closure<dyn FnMut(u32, Vec<u8>, bool, f64)>,
        error: &Closure<dyn FnMut(String)>,
    ) -> JsValue;
    #[wasm_bindgen(js_name = camKeyframe)]
    fn cam_keyframe();
    #[wasm_bindgen(js_name = audioSink)]
    fn audio_sink() -> JsValue;
    #[wasm_bindgen(js_name = audioPush)]
    fn audio_push(sink: &JsValue, bytes: &[u8]);
    #[wasm_bindgen(js_name = tilePush)]
    fn tile_push(id: &str, bytes: &[u8], key: bool);
    #[wasm_bindgen(js_name = tilePlace)]
    fn tile_place(id: &str, x: f32, y: f32, w: f32, h: f32);
    #[wasm_bindgen(js_name = tilesHide)]
    fn tiles_hide();
    #[wasm_bindgen(js_name = tileRemove)]
    fn tile_remove(id: Option<String>);
}

const OPUS_FRAME_SAMPLES: usize = 960;

fn said(e: JsValue) -> String {
    e.as_string()
        .unwrap_or_else(|| js_sys::JsString::from(js_sys::Object::from(e).to_string()).into())
}

// ---- the session

/// The page's WebTransport session, as csfu-client's link.
// ponytail: the three callbacks (and through them the session's state) are kept by one another,
// and so by the page, after the session ends: a few hundred bytes per call.
struct Link(Session);

impl csfu_client::transport::RawLink for Link {
    fn control(&self, framed: Vec<u8>) -> Result<(), String> {
        self.0.control(&framed);
        Ok(())
    }
    fn media(&self, frame: Vec<u8>, opts: SendOpts) -> Result<(), String> {
        // (0: no deadline.)
        let ttl = opts.deadline.map_or(0.0, |at| {
            let left = at.saturating_duration_since(crate::Instant::now());
            (left.as_secs_f64() * 1e3).max(1.0)
        });
        self.0.media(&frame, opts.priority, ttl);
        Ok(())
    }
    fn close(&self) {
        self.0.close();
    }
}

/// A session with the SFU at `authority`. Its certificate is self-signed (and short-lived):
/// a browser takes it by its hash, which is ours to be told (`MASER_SFU_HASH`).
// ponytail: the hash is a setting only as a test hook's variable; the SFU's membership could
// carry it (Element Call's `cert_hash`), or the SFU a certificate browsers accept.
pub(super) async fn connect_sfu(authority: &str) -> Result<Arc<SfuClient>, String> {
    use std::{cell::OnceCell, rc::Rc};
    let url = format!("https://{authority}/csfu");
    let session: Session = connect(&url, crate::env::var("MASER_SFU_HASH").ok())
        .await
        .map_err(said)?
        .unchecked_into();
    let inbound = Rc::new(OnceCell::new());
    let on = |f: fn(&csfu_client::transport::RawInbound, &[u8])| {
        let inbound = inbound.clone();
        Closure::<dyn FnMut(Vec<u8>)>::new(move |bytes: Vec<u8>| {
            if let Some(i) = inbound.get() {
                f(i, &bytes)
            }
        })
    };
    let (control, media) = (on(|i, b| i.control(b)), on(|i, b| i.media(b)));
    let closed = {
        let inbound = inbound.clone();
        Closure::<dyn FnMut()>::new(move || {
            if let Some(i) = inbound.get() {
                i.closed()
            }
        })
    };
    session.start(&control, &media, &closed);
    let (client, i) = SfuClient::connect_raw(authority, Box::new(Link(session)));
    let _ = inbound.set(i);
    (control.forget(), media.forget(), closed.forget());
    Ok(client)
}

// ---- frames that are not: the encoded bytes, in the engine's frame types

/// An Opus packet as an `AudioFrame` (a byte per sample; `sample_rate` 0 says so).
fn coded_audio(packet: &[u8]) -> AudioFrame {
    AudioFrame {
        data: packet.iter().map(|&b| b as i16).collect(),
        sample_rate: 0,
        num_channels: 1,
        samples_per_channel: OPUS_FRAME_SAMPLES as u32,
    }
}

fn audio_bytes(f: &AudioFrame) -> Vec<u8> {
    f.data.iter().map(|&b| b as u8).collect()
}

/// A VP8 chunk as a `VideoFrame`: the bytes in the Y plane, `stride_y` 1 for a keyframe,
/// `stride_u` the simulcast layer (sending) and the timestamp its duration in microseconds.
pub(super) fn coded_video(chunk: Vec<u8>, key: bool, layer: u32, micros: i64) -> VideoFrame {
    VideoFrame {
        buffer: I420Buffer {
            width: 0,
            height: 0,
            data_y: chunk,
            stride_y: key as u32,
            data_u: Vec::new(),
            stride_u: layer,
            data_v: Vec::new(),
            stride_v: 0,
        },
        rotation: Default::default(),
        timestamp_us: micros,
    }
}

// ---- what we send

/// As natively, but for the encoding: the packets arrive encoded.
pub(super) async fn send_loop(
    inner: Arc<Inner>,
    mut frames: mpsc::Receiver<AudioFrame>,
    mut epoch: watch::Receiver<Option<Epoch>>,
) {
    let mut packets: Vec<Vec<u8>> = Vec::new();
    let mut seq = 0u64;
    let mut cur: Option<(Epoch, Encryptor)> = None;
    let priority = send_priority(class_for_label(track::AUDIO));
    while let Some(f) = frames.recv().await {
        packets.push(audio_bytes(&f));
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
            let opts = SendOpts {
                priority,
                deadline: Some(crate::Instant::now() + Duration::from_millis(700)),
            };
            let flags = FLAG_KEYFRAME | FLAG_DISPOSABLE;
            let _ = e
                .sfu
                .send_frame_with(e.audio, seq, enc, &payload, flags, opts)
                .await;
        }
    }
}

/// Our camera publication: the encoder's chunks, in order (none may be skipped).
pub(super) struct Cam {
    pub(super) frame: mpsc::UnboundedSender<VideoFrame>,
    pub(super) muted: AtomicBool,
    pub(super) inner: std::sync::Weak<Inner>,
    #[allow(dead_code)]
    pub(super) size: (u32, u32),
}

pub(super) fn cam_channel() -> (
    mpsc::UnboundedSender<VideoFrame>,
    mpsc::UnboundedReceiver<VideoFrame>,
) {
    mpsc::unbounded_channel()
}

#[async_trait(?Send)]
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
            .send(frame)
            .map_err(|_| TransportError::Closed("publication ended".into()))
    }
}

/// Send the encoder's chunks, each layer under its own address and key. A new key epoch, a
/// mute change or a keyframe request has every layer start again at a keyframe (asked of the
/// encoder; what it had already made is dropped).
pub(super) async fn video_send_loop(
    inner: Arc<Inner>,
    mut frames: mpsc::UnboundedReceiver<VideoFrame>,
    mut epoch: watch::Receiver<Option<Epoch>>,
) {
    let mut encryptors: [Option<Encryptor>; 3] = [None, None, None];
    let (mut seqs, mut started) = ([0u64; 3], [false; 3]);
    let mut cur: Option<Epoch> = None;
    let opts = SendOpts {
        priority: send_priority(class_for_label(track::VIDEO)),
        deadline: None,
    };
    while let Some(f) = frames.recv().await {
        let e = epoch
            .borrow_and_update()
            .clone()
            .filter(|e| e.video.is_some());
        let mut force = inner.keyframe.swap(false, Ordering::Relaxed);
        if cur.as_ref().map(|c| (c.kid, c.video)) != e.as_ref().map(|e| (e.kid, e.video)) {
            cur = e;
            for (enc, spec) in encryptors.iter_mut().zip(VIDEO_LAYERS) {
                *enc = cur
                    .as_ref()
                    .map(|e| Encryptor::new(e.kid, &e.key, spec.label));
            }
            force = true;
        }
        if force {
            started = [false; 3];
            cam_keyframe();
        }
        let muted = inner
            .cam
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|c| c.muted.load(Ordering::Relaxed));
        let (Some(e), false) = (&cur, muted) else {
            continue;
        };
        let (i, key) = (f.buffer.stride_u as usize % 3, f.buffer.stride_y == 1);
        started[i] |= key;
        let (Some(enc), true) = (&mut encryptors[i], started[i]) else {
            continue;
        };
        seqs[i] += 1;
        let dur = Duration::from_micros(f.timestamp_us.max(0) as u64);
        let payload = pack_video_payload(dur, &f.buffer.data_y);
        let flags = if key { FLAG_KEYFRAME } else { 0 };
        let send = e
            .sfu
            .send_frame_with(e.video.unwrap()[i], seqs[i], enc, &payload, flags, opts);
        let _ = timeout(Duration::from_secs(2), send).await;
    }
}

// ---- what peers send

/// A peer's audio track: its packets, broadcast to every listener.
pub(super) struct RemoteAudio {
    pub(super) identity: String,
    frames: broadcast::Sender<AudioFrame>,
}

impl RemoteAudio {
    pub(super) fn new(identity: &str) -> Self {
        Self {
            identity: identity.to_owned(),
            frames: broadcast::channel(64).0,
        }
    }

    pub(super) fn packet(&self, packet: &[u8]) {
        let _ = self.frames.send(coded_audio(packet));
    }
}

#[async_trait(?Send)]
impl RemoteTrackHandle for RemoteAudio {
    fn kind(&self) -> MediaStreamKind {
        MediaStreamKind::Microphone
    }

    fn audio_frames(&self) -> Option<FrameStream<'static, AudioFrame>> {
        Some(frames_of(self.frames.subscribe()))
    }
}

/// A peer's camera: its chunks reordered, in order to whoever draws them.
// ponytail: a chunk the tile's decoder cannot take (one was dropped before it) leaves the tile
// frozen until the sender's next keyframe; have rtc.js say so and ask for one.
pub(super) struct RemoteVideo {
    pub(super) identity: String,
    pub(super) state: Mutex<VideoRx>,
    frames: broadcast::Sender<VideoFrame>,
}

pub(super) struct VideoRx {
    pub(super) reorder: SeqReorderBuffer,
    pub(super) started: bool,
    pub(super) asked: crate::Instant,
}

impl RemoteVideo {
    pub(super) fn new(identity: &str) -> Self {
        Self {
            identity: identity.to_owned(),
            state: Mutex::new(VideoRx {
                reorder: SeqReorderBuffer::new(true),
                started: false,
                asked: crate::Instant::now(),
            }),
            frames: broadcast::channel(256).0,
        }
    }

    pub(super) fn chunk(&self, data: Vec<u8>) {
        let key = data.first().is_some_and(|b| b & 1 == 0); // VP8: bit 0 clear = keyframe
        let _ = self.frames.send(coded_video(data, key, 0, 0));
    }
}

#[async_trait(?Send)]
impl RemoteTrackHandle for RemoteVideo {
    fn kind(&self) -> MediaStreamKind {
        MediaStreamKind::Camera
    }

    fn video_frames(&self) -> Option<FrameStream<'static, VideoFrame>> {
        Some(frames_of(self.frames.subscribe()))
    }
}

fn frames_of<T: Clone + 'static>(rx: broadcast::Receiver<T>) -> FrameStream<'static, T> {
    Box::pin(futures_util::stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(f) => return Some((f, rx)),
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }))
}

// ---- the microphone and what is heard

/// The microphone, encoding into our publication, and each peer's sound playing.
pub(super) struct Audio {
    mic: JsValue,
    playing: Mutex<HashMap<String, (JsValue, JoinHandle<()>)>>,
    _packet: Closure<dyn FnMut(Vec<u8>)>,
    _error: Closure<dyn FnMut(String)>,
}

impl Audio {
    pub(super) fn start(
        handle: Arc<dyn LocalTrackHandle>,
        device: Option<String>,
    ) -> Result<Audio, String> {
        let packet = Closure::<dyn FnMut(Vec<u8>)>::new(move |p: Vec<u8>| {
            let handle = handle.clone();
            spawn(async move {
                let _ = handle.capture_audio(coded_audio(&p)).await;
            });
        });
        let error = Closure::<dyn FnMut(String)>::new(|e| crate::note(&format!("microphone: {e}")));
        Ok(Audio {
            mic: mic_start(device, &packet, &error),
            playing: Default::default(),
            _packet: packet,
            _error: error,
        })
    }

    pub(super) fn play(&self, id: String, mut frames: FrameStream<'static, AudioFrame>) {
        let sink = audio_sink();
        let to = sink.clone();
        let task = spawn(async move {
            while let Some(f) = frames.next().await {
                audio_push(&to, &audio_bytes(&f));
            }
        });
        if let Some((old, task)) = self.playing.lock().unwrap().insert(id, (sink, task)) {
            task.abort();
            stop(&old);
        }
    }

    pub(super) fn stop(&self, id: &str) {
        if let Some((sink, task)) = self.playing.lock().unwrap().remove(id) {
            task.abort();
            stop(&sink);
        }
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        stop(&self.mic);
        for (_, (sink, task)) in self.playing.lock().unwrap().drain() {
            task.abort();
            stop(&sink);
        }
    }
}

// ---- the camera, and the tiles

/// What the app is given to draw for a tile: only its shape (the picture is the `<video>`
/// placed over it).
fn tile_image() -> Arc<egui::ColorImage> {
    Arc::new(egui::ColorImage::filled([16, 9], egui::Color32::BLACK))
}

/// The camera, encoding its three layers into our publication; its preview is tile "you".
pub(super) struct Video {
    cam: JsValue,
    ui: Ui,
    _chunk: Closure<dyn FnMut(u32, Vec<u8>, bool, f64)>,
    _error: Closure<dyn FnMut(String)>,
}

impl Video {
    pub(super) fn start(
        handle: Arc<dyn LocalTrackHandle>,
        _tone: bool,
        ui: Ui,
        device: Option<String>,
    ) -> Result<Video, String> {
        let chunk = Closure::<dyn FnMut(u32, Vec<u8>, bool, f64)>::new(
            move |layer, bytes: Vec<u8>, key, micros: f64| {
                let _ = handle.capture_video(coded_video(bytes, key, layer, micros as i64));
            },
        );
        let error = Closure::<dyn FnMut(String)>::new(|e| crate::note(&format!("camera: {e}")));
        let layers = VIDEO_LAYERS
            .iter()
            .enumerate()
            .flat_map(|(i, spec)| {
                let (w, h) = layer_dims(VIDEO_W, VIDEO_H, spec.scale);
                let fps = if i == 2 { VIDEO_FPS / 2 } else { VIDEO_FPS };
                [w, h, video_bitrate(w, h, fps as f64, spec.floor_bps), fps]
            })
            .collect();
        ui(Up::Frame("you".into(), Some(tile_image())));
        Ok(Video {
            cam: cam_start(device, layers, &chunk, &error),
            ui,
            _chunk: chunk,
            _error: error,
        })
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        stop(&self.cam);
        (self.ui)(Up::Frame("you".into(), None));
    }
}

/// A peer's chunks into their tile, which the app is told of at the first.
pub(super) async fn show(id: String, mut frames: FrameStream<'static, VideoFrame>, ui: Ui) {
    let mut shown = false;
    while let Some(f) = frames.next().await {
        tile_push(&id, &f.buffer.data_y, f.buffer.stride_y == 1);
        if !std::mem::replace(&mut shown, true) {
            ui(Up::Frame(id.clone(), Some(tile_image())));
        }
    }
}

/// A member's tile is done with (all of them, with none named).
pub(super) fn forget_tile(id: Option<&str>) {
    tile_remove(id.map(str::to_owned));
}

/// Where the app draws a member's tile this frame (points, which are CSS pixels times `zoom`).
pub(crate) fn place_tile(id: &str, rect: egui::Rect, zoom: f32) {
    let r = rect * zoom;
    tile_place(id, r.left(), r.top(), r.width(), r.height());
}

/// Each frame begins with no tile showing: those the app draws are placed again.
pub(crate) fn hide_tiles() {
    tiles_hide();
}

/// The microphones and cameras there are, by name.
pub(super) async fn list_devices() -> (Vec<String>, Vec<String>) {
    let names = |v: JsValue| -> Vec<String> {
        js_sys::Array::from(&v)
            .iter()
            .filter_map(|s| s.as_string())
            .collect()
    };
    match devices().await {
        Ok(both) => {
            let both = js_sys::Array::from(&both);
            (names(both.get(0)), names(both.get(1)))
        }
        Err(_) => Default::default(),
    }
}
