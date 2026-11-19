//! Voice messages: recording one from the microphone, the preview of it before it is sent, and
//! playing those in the timeline (a waveform to scrub, at a choice of speeds). On the wire one is
//! Opus in Ogg, as the other Matrix clients send; here it is 48 kHz mono samples.
//! ponytail: only Ogg Opus plays here (other audio stays a file card), and a message is decoded
//! whole before it plays; stream it if hour-long ones turn up.

//! The sound itself is the target's: cpal and libopus natively; in a browser (web/voice.rs)
//! WebAudio for the microphone and the speaker, and its own Opus.

use super::*;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Mutex,
};

#[cfg(target_arch = "wasm32")]
#[path = "web/voice.rs"]
mod web;
#[cfg(target_arch = "wasm32")]
use web::{Mic, Speaker, close, mic_error};

#[cfg(not(target_arch = "wasm32"))]
type Mic = cpal::Stream;
#[cfg(not(target_arch = "wasm32"))]
type Speaker = cpal::Stream;
/// (Natively a microphone that opened stays open.)
#[cfg(not(target_arch = "wasm32"))]
fn mic_error(_: &Mic) -> Option<String> {
    None
}

const RATE: usize = 48_000;
/// An Opus frame: 20 ms.
const FRAME: usize = 960;
/// The longest recording, and the most of a received one that is decoded.
const LONGEST: usize = 30 * 60 * RATE;
/// The speeds, in the order the button goes through them.
const SPEEDS: [f32; 4] = [1.0, 1.5, 2.0, 0.5];
/// The bars in the waveform sent with a message.
pub(crate) const BARS: usize = 100;
/// The preview's key, where a message's is its media's.
const PREVIEW: &str = "voice preview";

/// How many 20 ms frames `samples` of sound and the `skip` an encoder holds back take.
fn frames(samples: usize, skip: usize) -> usize {
    (samples + skip).div_ceil(FRAME).max(1)
}

/// Opus packets (a frame each, of `samples` of sound after the `skip` the encoder held back)
/// as an Ogg Opus file.
fn mux(packets: &[Vec<u8>], samples: usize, skip: usize) -> Result<Vec<u8>, String> {
    use ogg::writing::{PacketWriteEndInfo as End, PacketWriter};
    let io = |e: std::io::Error| e.to_string();
    let mut head = b"OpusHead\x01\x01".to_vec();
    head.extend((skip as u16).to_le_bytes());
    head.extend((RATE as u32).to_le_bytes());
    head.extend([0, 0, 0]); // no gain, one stream
    let mut out = PacketWriter::new(Vec::new());
    out.write_packet(head, 1, End::EndPage, 0).map_err(io)?;
    let tags = b"OpusTags\x05\0\0\0maser\0\0\0\0".to_vec();
    out.write_packet(tags, 1, End::EndPage, 0).map_err(io)?;
    for (n, packet) in packets.iter().enumerate() {
        // (The last page's position is where the sound ends, short of its last frame's.)
        let (end, at) = match n + 1 == packets.len() {
            true => (End::EndStream, samples + skip),
            false => (End::NormalPacket, ((n + 1) * FRAME).min(samples + skip)),
        };
        out.write_packet(packet.clone(), 1, end, at as u64)
            .map_err(io)?;
    }
    Ok(out.into_inner())
}

/// `pcm` as an Ogg Opus file.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn encode(pcm: &[i16]) -> Result<Vec<u8>, String> {
    use audiopus::{Application, Bitrate, Channels, SampleRate, coder::Encoder};
    let e = |e: audiopus::Error| e.to_string();
    let mut enc =
        Encoder::new(SampleRate::Hz48000, Channels::Mono, Application::Voip).map_err(e)?;
    enc.set_bitrate(Bitrate::BitsPerSecond(24_000)).map_err(e)?;
    // What the encoder holds back: a decoder drops that much from the start, so that much more
    // (silence) goes in at the end.
    let skip = enc.lookahead().map_err(e)? as usize;
    let mut packets = Vec::new();
    let mut packet = [0u8; 1500];
    for n in 0..frames(pcm.len(), skip) {
        let mut frame = [0i16; FRAME];
        let from = pcm.get(n * FRAME..).unwrap_or_default();
        let from = &from[..from.len().min(FRAME)];
        frame[..from.len()].copy_from_slice(from);
        let len = enc.encode(&frame, &mut packet).map_err(e)?;
        packets.push(packet[..len].to_vec());
    }
    mux(&packets, pcm.len(), skip)
}

/// `pcm` as an Ogg Opus file, made off the interface's thread (natively) or by the browser.
pub(crate) async fn to_ogg(pcm: Arc<Vec<i16>>) -> Result<Vec<u8>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    return crate::spawn_blocking(move || encode(&pcm))
        .await
        .map_err(|e| e.to_string())?;
    #[cfg(target_arch = "wasm32")]
    {
        // ponytail: libopus's lookahead at 48 kHz, which is what browsers encode with; they do
        // not say. Off by a few ms of leading sound if one differs.
        const SKIP: usize = 312;
        let mut padded = pcm.to_vec();
        padded.resize(frames(pcm.len(), SKIP) * FRAME, 0);
        mux(&web::encode(padded).await?, pcm.len(), SKIP)
    }
}

/// The sound of a voice message's file, likewise.
pub(crate) async fn from_ogg(bytes: Vec<u8>) -> Result<Vec<i16>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    return crate::spawn_blocking(move || decode(&bytes))
        .await
        .map_err(|e| e.to_string())?;
    #[cfg(target_arch = "wasm32")]
    web::decode(bytes).await.map(|mut pcm| {
        pcm.truncate(LONGEST);
        pcm
    })
}

/// The sound of an Ogg Opus file (mixed down to mono).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn decode(bytes: &[u8]) -> Result<Vec<i16>, String> {
    use audiopus::{Channels, SampleRate, coder::Decoder};
    let mut file = ogg::PacketReader::new(std::io::Cursor::new(bytes));
    let mut next = || file.read_packet().map_err(|e| e.to_string());
    let head = next()?
        .filter(|p| p.data.starts_with(b"OpusHead") && p.data.len() >= 19)
        .ok_or("not an Ogg Opus file")?;
    let (ch, skip) = (
        head.data[9] as usize,
        u16::from_le_bytes([head.data[10], head.data[11]]) as usize,
    );
    let channels = match ch {
        1 => Channels::Mono,
        2 => Channels::Stereo,
        _ => return Err(format!("{ch} channels")),
    };
    next()?; // (the tags)
    let mut dec = Decoder::new(SampleRate::Hz48000, channels).map_err(|e| e.to_string())?;
    // (120 ms: the longest an Opus packet gets.)
    let (mut pcm, mut buf, mut end) = (Vec::new(), vec![0i16; 5760 * ch], 0);
    while let Some(p) = next()?.filter(|_| pcm.len() < LONGEST) {
        let n = dec
            .decode(Some(&p.data[..]), &mut buf[..], false)
            .map_err(|e| e.to_string())?;
        let mono = |f: &[i16]| (f.iter().map(|s| *s as i32).sum::<i32>() / ch as i32) as i16;
        pcm.extend(buf[..n * ch].chunks(ch).map(mono));
        end = p.absgp_page() as usize;
    }
    if end > 0 {
        pcm.truncate(end);
    }
    pcm.drain(..skip.min(pcm.len()));
    Ok(pcm)
}

/// The loudest sample in each of `bars` equal stretches of `pcm`, as a fraction of the loudest of
/// all (or of a quiet voice, where it is quieter than that).
pub(crate) fn waveform(pcm: &[i16], bars: usize) -> Vec<f32> {
    let peak = |c: &[i16]| c.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
    let peaks: Vec<u16> = pcm
        .chunks(pcm.len().div_ceil(bars).max(1))
        .map(peak)
        .collect();
    let top = peaks.iter().copied().max().unwrap_or(0).max(2000) as f32;
    peaks.iter().map(|p| *p as f32 / top).collect()
}

/// "1:05".
fn clock(secs: f64) -> String {
    format!("{}:{:02}", secs as u64 / 60, secs as u64 % 60)
}

/// The stretch of sound laid down at a time: 10 ms, half of a grain.
const HOP: usize = 480;
/// How far either side of where a grain should start one that fits better is looked for: 10 ms,
/// so a whole period of the lowest voice (some 80 Hz) is in reach. Less, and grains of a deep
/// voice join out of step, which is heard as an echo (worst slowed down, where they repeat).
const SEEK: usize = 480;

/// What the speaker's thread and the interface share of a message being played.
struct Play {
    pcm: Arc<Vec<i16>>,
    playing: bool,
    /// At its end it starts again (a ringtone), where a message stops.
    looped: bool,
    speed: f32,
    /// Where in `pcm` the next grain is due from.
    at: f64,
    /// Where the last grain's sound carries on (so the next, taken from there, joins it exactly).
    carry: usize,
    /// The last grain's fading half, to mix into the next.
    tail: [f32; HOP],
    /// Sound made and not yet played.
    out: VecDeque<f32>,
}

impl Play {
    /// The next 10 ms of sound. Faster or slower with the pitch kept (WSOLA): overlapping grains
    /// taken from the recording at the speed's pace, each from where near its place it best
    /// carries on from the last.
    fn hop(&mut self) {
        let pcm = self.pcm.clone();
        let s = |i: usize| pcm.get(i).copied().unwrap_or(0) as f32;
        let (due, carry) = (self.at as usize, self.carry);
        // How alike a grain from there is to what the last carries on with, whatever its
        // loudness (else the loudest place nearby wins, in step or not).
        let fit = |from: &usize| {
            let at = |i: usize| (s(from + i), s(carry + i));
            let (both, own) = (0..HOP)
                .step_by(2)
                .map(at)
                .fold((0.0, 1.0), |(both, own), (a, b)| {
                    (both + a * b, own + a * a)
                });
            both / own.sqrt()
        };
        let from = match due == carry {
            true => due,
            false => (due.saturating_sub(SEEK)..due + SEEK)
                .step_by(2)
                .max_by(|a, b| fit(a).total_cmp(&fit(b)))
                .unwrap_or(due),
        };
        for i in 0..HOP {
            let rise = 0.5 - 0.5 * (std::f32::consts::PI * i as f32 / HOP as f32).cos();
            self.out
                .push_back((self.tail[i] + s(from + i) * rise) / 32768.0);
            self.tail[i] = s(from + HOP + i) * (1.0 - rise);
        }
        self.carry = from + HOP;
        self.at += HOP as f64 * self.speed as f64;
        if self.at as usize >= pcm.len() {
            self.playing = self.looped;
            self.seek(0.0);
        }
    }

    fn seek(&mut self, to: f64) {
        self.at = to.clamp(0.0, self.pcm.len() as f64);
        self.carry = self.at as usize;
        self.tail = [0.0; HOP];
        self.out.clear();
    }
}

/// A message's sound on the default speaker (paused at first); it stops when dropped.
pub(crate) struct Player {
    play: Arc<Mutex<Play>>,
    _speaker: Speaker,
}

impl Player {
    fn new(pcm: Arc<Vec<i16>>, speed: f32) -> Result<Self, String> {
        #[cfg(not(target_arch = "wasm32"))]
        let (dev, cfg) = {
            use cpal::traits::{DeviceTrait, HostTrait};
            let dev = cpal::default_host()
                .default_output_device()
                .ok_or("no speaker")?;
            let cfg = dev.default_output_config().map_err(|e| e.to_string())?;
            (dev, cfg)
        };
        #[cfg(not(target_arch = "wasm32"))]
        let (step, ch) = (
            RATE as f32 / cfg.sample_rate().0 as f32,
            cfg.channels() as usize,
        );
        // (A browser's takes 48 kHz mono as it is.)
        #[cfg(target_arch = "wasm32")]
        let (step, ch) = (1.0f32, 1usize);
        // (MASER_MUTE: tests should not be heard.)
        let volume = match crate::env::var_os("MASER_MUTE") {
            Some(_) => 0.0,
            None => 1.0,
        };
        let play = Arc::new(Mutex::new(Play {
            pcm,
            playing: false,
            looped: false,
            speed,
            at: 0.0,
            carry: 0,
            tail: [0.0; HOP],
            out: VecDeque::new(),
        }));
        let shared = play.clone();
        // From 48 kHz to the speaker's rate, between the two samples either side.
        let (mut frac, mut last, mut cur) = (1.0f32, 0.0f32, 0.0f32);
        let source = move |out: &mut [f32]| {
            let mut p = shared.lock().unwrap();
            for frame in out.chunks_mut(ch) {
                if !p.playing {
                    frame.fill(0.0);
                    continue;
                }
                frac += step;
                while frac >= 1.0 {
                    if p.out.is_empty() {
                        p.hop();
                    }
                    (last, cur) = (cur, p.out.pop_front().unwrap_or(0.0));
                    frac -= 1.0;
                }
                frame.fill((last * (1.0 - frac) + cur * frac) * volume);
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        let _speaker = crate::rtc::devices::speaker(&dev, cfg, source)?;
        #[cfg(target_arch = "wasm32")]
        let _speaker = web::speaker(source)?;
        Ok(Self { play, _speaker })
    }
}

/// Stop a stream that is about to be dropped. (cpal's can hold a handle to itself, its
/// disconnect listener, and so outlive the drop: paused first, the microphone is let go.)
#[cfg(not(target_arch = "wasm32"))]
fn close(stream: &cpal::Stream) {
    let _ = cpal::traits::StreamTrait::pause(stream);
}

impl Drop for Player {
    fn drop(&mut self) {
        close(&self._speaker);
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        if let Some((mic, _)) = &self.live {
            close(mic);
        }
    }
}

/// A recording, in the composer: being made, then (stopped) ready to hear and send.
pub(crate) struct Recording {
    /// The microphone and what it has heard, until stopped.
    live: Option<(Mic, Arc<Mutex<Vec<i16>>>)>,
    pcm: Arc<Vec<i16>>,
    wave: Vec<f32>,
    error: Option<String>,
}

/// The voice messages' state: the recording in the composer, the one playing (its key, and
/// its player once its sound is here), and the speed (an index into `SPEEDS`).
#[derive(Default)]
pub(crate) struct Voice {
    recording: Option<Recording>,
    playing: Option<(String, Option<Player>)>,
    speed: usize,
    tones: Tones,
}

/// A call's tones: the ringtone of one on offer and the ringback of one we ring with (Element
/// Web's), and someone joining or leaving the call we are in (Element Call's).
#[derive(Default)]
struct Tones {
    /// The ringtone or the ringback, while it goes round.
    looping: Option<(&'static str, Player)>,
    /// A join or a leave, until it has played.
    once: Option<Player>,
    /// How many were in our call last frame (none: no call, or not in yet).
    were: usize,
    /// We rang: the ringback goes until then, or until someone answers.
    ringback: Option<crate::Instant>,
}

/// As long as a ring lasts (MSC4075's default lifetime).
/// ponytail: the ringback runs its 30 s though the other side declines; stop it on their
/// rtc.decline when that is handled.
const RINGS_FOR: Duration = Duration::from_secs(30);
/// Joins and leaves are quiet in a call larger than this (as in Element Call).
const TONES_UP_TO: usize = 8;

/// A tone's sound (assets/sounds, Ogg Opus), decoded when first asked for. None until it is (a
/// browser decodes in its own time) or if it will not decode.
fn tone(name: &'static str) -> Option<Arc<Vec<i16>>> {
    static TONES: Mutex<BTreeMap<&str, Option<Arc<Vec<i16>>>>> = Mutex::new(BTreeMap::new());
    let mut tones = TONES.lock().unwrap();
    if let Some(pcm) = tones.get(name) {
        return pcm.clone();
    }
    let bytes: &[u8] = match name {
        "ring" => include_bytes!("../assets/sounds/ring.ogg"),
        "ringback" => include_bytes!("../assets/sounds/ringback.ogg"),
        "join" => include_bytes!("../assets/sounds/join.ogg"),
        _ => include_bytes!("../assets/sounds/leave.ogg"),
    };
    #[cfg(not(target_arch = "wasm32"))]
    let pcm = decode(bytes).ok().map(Arc::new);
    #[cfg(target_arch = "wasm32")]
    let pcm = {
        wasm_bindgen_futures::spawn_local(async move {
            let pcm = from_ogg(bytes.to_vec()).await.ok().map(Arc::new);
            TONES.lock().unwrap().insert(name, pcm);
        });
        None
    };
    tones.insert(name, pcm.clone());
    pcm
}

/// `name`'s tone, playing (once, or round and round).
fn sound(name: &'static str, looped: bool) -> Option<Player> {
    let player = Player::new(tone(name)?, 1.0).ok()?;
    {
        let mut p = player.play.lock().unwrap();
        (p.playing, p.looped) = (true, looped);
    }
    Some(player)
}

impl Maser {
    /// We are about to call `room`: a direct chat with no call going on is rung, and we hear it.
    pub(crate) fn ringback(&mut self, room: &OwnedRoomId) {
        let rings = self
            .rooms
            .iter()
            .any(|s| s.id == *room && s.dm.is_some() && !s.call);
        self.voice.tones.ringback = rings.then(|| crate::Instant::now() + RINGS_FOR);
    }

    /// Each frame: the tones that the calls on offer and the call we are in ask for.
    pub(crate) fn tones(&mut self, ctx: &egui::Context) {
        let call = self.call.as_ref().filter(|c| !c.ended);
        let n = call.map_or(0, |c| c.participants.len());
        let ringing = self.rings.iter().any(|r| r.ring);
        let t = &mut self.voice.tones;
        if call.is_none() || n > 1 {
            t.ringback = None;
        }
        let want = match call {
            None if ringing => Some("ring"),
            Some(_)
                if t.ringback
                    .is_some_and(|until| crate::Instant::now() < until) =>
            {
                Some("ringback")
            }
            _ => None,
        };
        if t.looping.as_ref().map(|(name, _)| *name) != want {
            t.looping = want.and_then(|name| Some((name, sound(name, true)?)));
        }
        if want.is_some() {
            ctx.request_repaint_after(Duration::from_secs(1)); // a ringback lapses unprompted
        }
        // Someone came or went (us going included; us coming is not a change worth a tone).
        if t.were > 0 && n != t.were && n.max(t.were) <= TONES_UP_TO {
            t.once = sound(if n > t.were { "join" } else { "leave" }, false);
        } else if t
            .once
            .as_ref()
            .is_some_and(|p| !p.play.lock().unwrap().playing)
        {
            t.once = None;
        }
        t.were = n;
    }

    /// "Send voice message" was chosen: start.
    pub(crate) fn record_voice(&mut self) {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let sink = heard.clone();
        let heard_more = move |pcm: Vec<i16>| sink.lock().unwrap().extend(pcm);
        #[cfg(not(target_arch = "wasm32"))]
        let mic = crate::rtc::devices::microphone(self.layout.mic.as_deref(), heard_more);
        #[cfg(target_arch = "wasm32")]
        let mic = web::microphone(self.layout.mic.as_deref(), heard_more);
        let (live, error) = match mic {
            Ok(mic) => (Some((mic, heard)), None),
            Err(e) => (None, Some(e)),
        };
        self.voice.recording = Some(Recording {
            live,
            pcm: Default::default(),
            wave: Vec::new(),
            error,
        });
    }

    /// A recording that is `pcm`, stopped: as `record_voice` and then Stop, for tests.
    pub(crate) fn recorded_voice(&mut self, pcm: Vec<i16>) {
        let mut rec = Recording {
            live: None,
            pcm: Arc::new(pcm),
            wave: Vec::new(),
            error: None,
        };
        self.stop_recording(&mut rec);
        self.voice.recording = Some(rec);
    }

    /// The recording is over: what was heard becomes the preview.
    fn stop_recording(&mut self, rec: &mut Recording) {
        if let Some((mic, heard)) = rec.live.take() {
            close(&mic);
            rec.pcm = Arc::new(std::mem::take(&mut heard.lock().unwrap()));
        }
        rec.wave = waveform(&rec.pcm, BARS);
        let player = Player::new(rec.pcm.clone(), SPEEDS[self.voice.speed]);
        self.voice.playing = Some((PREVIEW.to_owned(), player.ok()));
    }

    /// Send the recording to the open room.
    pub(crate) fn send_voice(&mut self) {
        if let (Some(rec), Some(room)) = (self.voice.recording.take(), self.selected.clone()) {
            self.voice.playing = None;
            self.send(Cmd::Voice(room, rec.pcm.clone()));
        }
    }

    /// The composer's row while there is a recording: it being made (the time and the last few
    /// seconds' sound, with Stop), then its preview, with send; either can be abandoned. False
    /// when there is none (and the composer is the usual one). `left` is where the timeline's
    /// message bodies start.
    pub(crate) fn voice_row(&mut self, ui: &mut egui::Ui, left: f32) -> bool {
        let Some(mut rec) = self.voice.recording.take() else {
            return false;
        };
        // (A browser's microphone is refused, or not, after it was asked for.)
        if let Some(e) = rec.live.as_ref().and_then(|(mic, _)| mic_error(mic)) {
            (rec.live, rec.error) = (None, Some(e));
        }
        let (mut stop, mut send, mut close) = (false, false, false);
        ui.horizontal(|ui| {
            ui.add_space(left - ui.spacing().item_spacing.x);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if rec.live.is_some() {
                    stop = ui.add(action(tr("Stop"), Act::Primary)).clicked();
                } else if rec.error.is_none() {
                    send = self.icon_button(ui, "send").clicked();
                }
                let cancel = self.icon_button(ui, "close");
                close = cancel.on_hover_text(tr("Cancel")).clicked();
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    if let Some(e) = &rec.error {
                        let text = tf!("The microphone could not be opened: {error}", error = e);
                        ui.label(RichText::new(text).color(c(TEXT_CRITICAL_PRIMARY)));
                    } else if let Some((_, heard)) = &rec.live {
                        // The time so far, and the last three seconds' sound.
                        let (secs, wave) = {
                            let pcm = heard.lock().unwrap();
                            stop |= pcm.len() >= LONGEST;
                            let recent = &pcm[pcm.len().saturating_sub(3 * RATE)..];
                            (pcm.len() as f64 / RATE as f64, waveform(recent, 60))
                        };
                        ui.label(RichText::new("●").color(c(TEXT_CRITICAL_PRIMARY)));
                        ui.label(tf!("Recording… {time}", time = clock(secs)));
                        let size = Vec2::new(ui.available_width().min(340.0), SPACE_8X);
                        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                        bars(ui, rect, &wave, 1.0);
                        ui.ctx().request_repaint_after(Duration::from_millis(50));
                    } else {
                        ui.set_max_width(ui.available_width().min(480.0));
                        let secs = rec.pcm.len() as f64 / RATE as f64;
                        self.voice_controls(ui, PREVIEW, &rec.wave, secs);
                    }
                });
            });
        });
        if stop {
            self.stop_recording(&mut rec);
        }
        if close {
            self.voice.playing = None;
        } else {
            self.voice.recording = Some(rec);
            if send {
                self.send_voice();
            }
        }
        true
    }

    /// A voice message in the timeline.
    pub(crate) fn voice_tile(&mut self, ui: &mut egui::Ui, m: &Media) -> Rect {
        let Some((secs, wave)) = &m.voice else {
            return self.file_card(ui, m);
        };
        let tile = egui::Frame::new()
            .fill(c(BG_SUBTLE))
            .stroke(Stroke::new(1.0, c(BORDER)))
            .corner_radius(RADIUS)
            .inner_margin(egui::Margin::symmetric(SPACE_2X as i8, SPACE_2X as i8))
            .show(ui, |ui| {
                ui.set_width((ui.available_width()).min(340.0));
                self.voice_controls(ui, &m.key, wave, *secs)
            });
        if tile.inner {
            self.voice.playing = Some((m.key.clone(), None));
            self.send(Cmd::FetchVoice(m.key.clone(), m.source.clone()));
        }
        tile.response.rect
    }

    /// The sound of the message that was asked to play is here (or could not be had).
    pub(crate) fn voice_ready(&mut self, key: String, pcm: Result<Vec<i16>, String>) {
        let speed = SPEEDS[self.voice.speed];
        if self.voice.playing.as_ref().is_none_or(|(k, _)| *k != key) {
            return;
        }
        match pcm.and_then(|pcm| Player::new(Arc::new(pcm), speed)) {
            Ok(p) => {
                p.play.lock().unwrap().playing = true;
                self.voice.playing = Some((key, Some(p)));
            }
            Err(e) => {
                crate::note(&format!("voice message: {e}"));
                self.voice.playing = None;
            }
        }
    }

    /// Play or pause the newest voice message in the timeline (or the preview, with
    /// one), as its button does: for tests.
    pub(crate) fn voice_toggle(&mut self) {
        let newest = self.items.iter().rev().find_map(|i| match &i.kind {
            Kind::Msg { media: Some(m), .. } if m.voice.is_some() => Some(m.clone()),
            _ => None,
        });
        match (&self.voice.playing, newest) {
            (Some((_, Some(p))), _) => {
                let mut p = p.play.lock().unwrap();
                p.playing = !p.playing;
            }
            (None, Some(m)) => {
                self.voice.playing = Some((m.key.clone(), None));
                self.send(Cmd::FetchVoice(m.key, m.source));
            }
            _ => {}
        }
    }

    /// A voice message's controls: play or pause, its waveform (a click or drag on it scrubs),
    /// the time and the speed. True when it was asked to play and its sound is not here yet.
    fn voice_controls(&mut self, ui: &mut egui::Ui, key: &str, wave: &[f32], secs: f64) -> bool {
        let mine = self.voice.playing.as_ref().filter(|(k, _)| k == key);
        let fetching = mine.is_some_and(|(_, p)| p.is_none());
        let player = mine.and_then(|(_, p)| p.as_ref()).map(|p| p.play.clone());
        // Where it is (a fraction, and seconds), from the sound itself once that is here.
        let (playing, at, secs) = match &player {
            Some(p) => {
                let p = p.lock().unwrap();
                let len = p.pcm.len().max(1) as f64;
                (p.playing, p.at / len, len / RATE as f64)
            }
            None => (false, 0.0, secs),
        };
        let mut wanted = false;
        ui.horizontal(|ui| {
            if fetching {
                ui.add_sized(Vec2::splat(SPACE_8X), egui::Spinner::new());
            } else {
                let icon = if playing { "pause" } else { "play" };
                if self.icon_button(ui, icon).clicked() {
                    match &player {
                        Some(p) => p.lock().unwrap().playing = !playing,
                        None => wanted = true,
                    }
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let speed = SPEEDS[self.voice.speed];
                let label = RichText::new(format!("{speed}×")).size(FONT_SIZE_BODY_SM);
                let button = egui::Button::new(label)
                    .corner_radius(RADIUS)
                    .min_size(Vec2::new(SPACE_10X, SPACE_6X));
                if ui.add(button).on_hover_text(tr("Playback speed")).clicked() {
                    self.voice.speed = (self.voice.speed + 1) % SPEEDS.len();
                    if let Some((_, Some(p))) = &self.voice.playing {
                        p.play.lock().unwrap().speed = SPEEDS[self.voice.speed];
                    }
                }
                let shown = if at > 0.0 { at * secs } else { secs };
                let time = RichText::new(clock(shown))
                    .size(FONT_SIZE_BODY_SM)
                    .color(c(TEXT_SECONDARY));
                // (As wide whatever the digits, so the waveform beside it stays put.)
                ui.add_sized(
                    Vec2::new(SPACE_10X, SPACE_8X),
                    Label::new(time).selectable(false),
                );
                let size = Vec2::new(ui.available_width(), SPACE_8X);
                let (rect, scrub) = ui.allocate_exact_size(size, Sense::click_and_drag());
                let enabled = ui.is_enabled();
                scrub.widget_info(|| {
                    egui::WidgetInfo::slider(enabled, at * secs, tr("Position in the message"))
                });
                bars(ui, rect, wave, at as f32);
                // Scrubbing: the pointer, or (focused) the arrow keys, five seconds at a time.
                let arrow = |key| scrub.has_focus() && ui.input(|i| i.key_pressed(key));
                let to = if let Some(pos) = scrub.interact_pointer_pos() {
                    Some(((pos.x - rect.left()) / rect.width()) as f64)
                } else if arrow(egui::Key::ArrowLeft) {
                    Some(at - 5.0 / secs)
                } else if arrow(egui::Key::ArrowRight) {
                    Some(at + 5.0 / secs)
                } else {
                    None
                };
                if let (Some(to), Some(p)) = (to, &player) {
                    let mut p = p.lock().unwrap();
                    let len = p.pcm.len() as f64;
                    p.seek(to.clamp(0.0, 1.0) * len);
                }
                if scrub.hovered() && player.is_some() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
            });
        });
        if playing {
            ui.ctx().request_repaint();
        }
        wanted
    }
}

/// A waveform in `rect`: `wave` as bars, those before `played` (a fraction of the way along)
/// stronger than the rest.
fn bars(ui: &egui::Ui, rect: Rect, wave: &[f32], played: f32) {
    let n = (rect.width() / 3.0) as usize;
    for b in 0..n {
        // The loudest of the stretch of `wave` this bar stands for.
        let (from, to) = (b * wave.len() / n, (b + 1) * wave.len() / n);
        let stretch = wave.get(from..to.max(from + 1)).unwrap_or_default();
        let loud = stretch.iter().copied().fold(0.0, f32::max);
        let x = (rect.left() + b as f32 * 3.0).round() + 0.5;
        let half = (loud * rect.height() / 2.0).max(1.0);
        let colour = match (b as f32) < played * n as f32 {
            true => TEXT_PRIMARY,
            false => BORDER_INTERACTIVE_SECONDARY,
        };
        ui.painter().line_segment(
            [
                pos2(x, rect.center().y - half),
                pos2(x, rect.center().y + half),
            ],
            Stroke::new(1.0, c(colour)),
        );
    }
}

#[test]
fn ogg_opus_round_trip() {
    // A second and a bit of a 440 Hz tone comes back the same length, and still loud.
    let tone = |i: usize| ((i as f32 / RATE as f32 * 440.0 * std::f32::consts::TAU).sin() * 8000.0);
    let pcm: Vec<i16> = (0..RATE + 123).map(|i| tone(i) as i16).collect();
    let back = decode(&encode(&pcm).unwrap()).unwrap();
    assert_eq!(back.len(), pcm.len());
    assert!(waveform(&back, 10).iter().all(|v| *v > 0.5));
}

#[test]
fn slowed_down_keeps_a_deep_voice_in_step() {
    // A buzz at 85 Hz, at half speed: what comes out still repeats every period of it (grains
    // joined out of step would not).
    let period = RATE / 85;
    let buzz = |i: usize| ((i % period) as f32 / period as f32 - 0.5) * 16000.0;
    let mut p = Play {
        pcm: Arc::new((0..RATE).map(|i| buzz(i) as i16).collect()),
        playing: true,
        looped: false,
        speed: 0.5,
        at: 0.0,
        carry: 0,
        tail: [0.0; HOP],
        out: VecDeque::new(),
    };
    while p.out.len() < RATE {
        p.hop();
    }
    let out: Vec<f32> = p.out.into_iter().skip(HOP).collect();
    let pairs = || out.iter().zip(&out[period..]);
    let alike = pairs().map(|(a, b)| a * b).sum::<f32>() / pairs().map(|(a, _)| a * a).sum::<f32>();
    assert!(alike > 0.9, "{alike}");
}

#[test]
fn plays_through_at_any_speed() {
    let pcm: Arc<Vec<i16>> = Arc::new((0..RATE as i32).map(|i| (i % 200 * 100) as i16).collect());
    let play = |speed| Play {
        pcm: pcm.clone(),
        playing: true,
        looped: false,
        speed,
        at: 0.0,
        carry: 0,
        tail: [0.0; HOP],
        out: VecDeque::new(),
    };
    // A second of sound is a hundred hops, and at twice the speed fifty.
    let hops = |speed| {
        let (mut p, mut n) = (play(speed), 0);
        while p.playing {
            p.hop();
            n += 1;
        }
        n
    };
    assert_eq!((hops(1.0), hops(2.0)), (100, 50));
    // At 1x what comes out is the recording itself (after the first hop's fade in).
    let mut p = play(1.0);
    p.hop();
    p.hop();
    let same = |(i, s): (usize, &f32)| (s * 32768.0 - pcm[i] as f32).abs() < 1.0;
    assert!(p.out.iter().enumerate().skip(HOP).all(same));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn tones_decode() {
    for (name, secs) in [
        ("ring", 2.2),
        ("ringback", 3.0),
        ("join", 0.9),
        ("leave", 0.9),
    ] {
        let len = tone(name).expect(name).len() as f64 / RATE as f64;
        assert!((len - secs).abs() < 0.1, "{name} is {len} s");
    }
}
