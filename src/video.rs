//! In-timeline video. On macOS an AVPlayer decodes the file and plays its sound, and frames
//! are pulled from an AVPlayerItemVideoOutput into an egui texture. Elsewhere a thread of ours
//! plays what a `Source` decodes: Media Foundation on Windows, FFmpeg where it is bundled (the
//! `ffmpeg` feature: Linux, see cross.sh). With neither there is no player (`Player::open` is
//! None) and videos open in the OS one.

use super::*;

/// The video playing in the timeline: its media key, the player once the file is downloaded
/// (None until then), and the texture its frames go to.
pub(crate) struct Playing {
    pub(crate) key: String,
    pub(crate) player: Option<Player>,
    tex: Option<egui::TextureHandle>,
    muted: bool,
}

/// RGBA pixels (`w` by `h`) turned clockwise by quarter `turns`: the new size and the pixels.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn turned(w: usize, h: usize, rgba: Vec<u8>, turns: u8) -> ([usize; 2], Vec<u8>) {
    if turns % 4 == 0 {
        return ([w, h], rgba);
    }
    let (nw, nh) = if turns % 2 == 1 { (h, w) } else { (w, h) };
    let mut out = Vec::with_capacity(rgba.len());
    for y in 0..nh {
        for x in 0..nw {
            let (sx, sy) = match turns % 4 {
                1 => (y, h - 1 - x),
                2 => (w - 1 - x, h - 1 - y),
                _ => (w - 1 - y, x),
            };
            out.extend_from_slice(&rgba[(sy * w + sx) * 4..][..4]);
        }
    }
    ([nw, nh], out)
}

#[test]
fn turned_quarter_turns() {
    // 2x1: A B. Clockwise once: A over B; twice: B A; thrice: B over A.
    let px = |v: &[u8]| v.iter().flat_map(|&p| [p; 4]).collect::<Vec<u8>>();
    assert_eq!(turned(2, 1, px(&[1, 2]), 1), ([1, 2], px(&[1, 2])));
    assert_eq!(turned(2, 1, px(&[1, 2]), 2), ([2, 1], px(&[2, 1])));
    assert_eq!(turned(2, 1, px(&[1, 2]), 3), ([1, 2], px(&[2, 1])));
    // 2x2: A B / C D, clockwise once: C A / D B.
    assert_eq!(
        turned(2, 2, px(&[1, 2, 3, 4]), 1),
        ([2, 2], px(&[3, 1, 4, 2]))
    );
}

#[cfg(all(target_os = "macos", not(feature = "ffmpeg")))]
mod imp {
    use objc2::{
        Encode, Encoding, RefEncode, class, msg_send, msg_send_id,
        rc::{Allocated, Retained},
        runtime::AnyObject,
    };
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CMTime {
        value: i64,
        timescale: i32,
        flags: u32,
        epoch: i64,
    }
    unsafe impl Encode for CMTime {
        const ENCODING: Encoding = Encoding::Struct(
            "?",
            &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING],
        );
    }
    unsafe impl RefEncode for CMTime {
        const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGAffineTransform {
        a: f64,
        b: f64,
        c: f64,
        d: f64,
        tx: f64,
        ty: f64,
    }
    unsafe impl Encode for CGAffineTransform {
        const ENCODING: Encoding = Encoding::Struct("CGAffineTransform", &[f64::ENCODING; 6]);
    }

    /// `CVPixelBufferRef`'s pointee.
    #[repr(C)]
    struct CVBuffer {
        _opaque: [u8; 0],
    }
    unsafe impl RefEncode for CVBuffer {
        const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("__CVBuffer", &[]));
    }

    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {}
    #[link(name = "CoreMedia", kind = "framework")]
    unsafe extern "C" {
        fn CMTimeMakeWithSeconds(seconds: f64, timescale: i32) -> CMTime;
        fn CMTimeGetSeconds(t: CMTime) -> f64;
    }
    #[link(name = "QuartzCore", kind = "framework")]
    unsafe extern "C" {
        fn CACurrentMediaTime() -> f64;
    }
    #[link(name = "CoreVideo", kind = "framework")]
    unsafe extern "C" {
        static kCVPixelBufferPixelFormatTypeKey: *const AnyObject;
        fn CVPixelBufferLockBaseAddress(b: *mut c_void, flags: u64) -> i32;
        fn CVPixelBufferUnlockBaseAddress(b: *mut c_void, flags: u64) -> i32;
        fn CVPixelBufferGetBaseAddress(b: *mut c_void) -> *const u8;
        fn CVPixelBufferGetBytesPerRow(b: *mut c_void) -> usize;
        fn CVPixelBufferGetWidth(b: *mut c_void) -> usize;
        fn CVPixelBufferGetHeight(b: *mut c_void) -> usize;
        fn CVPixelBufferRelease(b: *mut c_void);
    }

    pub(crate) struct Player {
        player: Retained<AnyObject>,
        item: Retained<AnyObject>,
        output: Retained<AnyObject>,
        /// Quarter turns clockwise the frames are stored short of upright (a phone's portrait
        /// video: one).
        turns: u8,
    }

    impl Player {
        /// A paused player on a local file. Use from the UI thread only.
        pub(crate) fn open(path: &std::path::Path) -> Option<Player> {
            let c = std::ffi::CString::new(path.to_str()?).ok()?;
            unsafe {
                let s: Retained<AnyObject> =
                    msg_send_id![class!(NSString), stringWithUTF8String: c.as_ptr()];
                let url: Retained<AnyObject> = msg_send_id![class!(NSURL), fileURLWithPath: &*s];
                let item: Retained<AnyObject> =
                    msg_send_id![class!(AVPlayerItem), playerItemWithURL: &*url];
                // Frames as BGRA, which is a byte swap from what egui wants.
                let bgra: Retained<AnyObject> = msg_send_id![
                    class!(NSNumber),
                    numberWithUnsignedInt: u32::from_be_bytes(*b"BGRA")
                ];
                let attrs: Retained<AnyObject> = msg_send_id![
                    class!(NSDictionary),
                    dictionaryWithObject: &*bgra,
                    forKey: &*kCVPixelBufferPixelFormatTypeKey
                ];
                let alloc: Allocated<AnyObject> =
                    msg_send_id![class!(AVPlayerItemVideoOutput), alloc];
                let output: Retained<AnyObject> =
                    msg_send_id![alloc, initWithPixelBufferAttributes: &*attrs];
                let _: () = msg_send![&*item, addOutput: &*output];
                let player: Retained<AnyObject> =
                    msg_send_id![class!(AVPlayer), playerWithPlayerItem: &*item];
                // How the track says its frames are to be turned (the output hands them over as
                // stored).
                let asset: Retained<AnyObject> = msg_send_id![&*item, asset];
                let vide: Retained<AnyObject> =
                    msg_send_id![class!(NSString), stringWithUTF8String: c"vide".as_ptr()];
                let tracks: Retained<AnyObject> =
                    msg_send_id![&*asset, tracksWithMediaType: &*vide];
                let track: Option<Retained<AnyObject>> = msg_send_id![&*tracks, firstObject];
                let turns = track.map_or(0, |t| {
                    let m: CGAffineTransform = msg_send![&*t, preferredTransform];
                    match (m.a.round() as i8, m.b.round() as i8) {
                        (0, 1) => 1,
                        (-1, 0) => 2,
                        (0, -1) => 3,
                        _ => 0,
                    }
                });
                Some(Player {
                    player,
                    item,
                    output,
                    turns,
                })
            }
        }

        /// The frame for now, if it is a new one.
        // ponytail: one CPU copy per frame (two for a turned one); fine to 1080p.
        pub(crate) fn frame(&self) -> Option<egui::ColorImage> {
            unsafe {
                let t: CMTime = msg_send![&*self.output, itemTimeForHostTime: CACurrentMediaTime()];
                let new: bool = msg_send![&*self.output, hasNewPixelBufferForItemTime: t];
                if !new {
                    return None;
                }
                let buf: *mut CVBuffer = msg_send![
                    &*self.output,
                    copyPixelBufferForItemTime: t,
                    itemTimeForDisplay: std::ptr::null_mut::<CMTime>()
                ];
                if buf.is_null() {
                    return None;
                }
                let b = buf.cast::<c_void>();
                CVPixelBufferLockBaseAddress(b, 1); // read only
                let (w, h, stride, base) = (
                    CVPixelBufferGetWidth(b),
                    CVPixelBufferGetHeight(b),
                    CVPixelBufferGetBytesPerRow(b),
                    CVPixelBufferGetBaseAddress(b),
                );
                let mut rgba = Vec::with_capacity(w * h * 4);
                if !base.is_null() {
                    for y in 0..h {
                        for px in
                            std::slice::from_raw_parts(base.add(y * stride), w * 4).chunks_exact(4)
                        {
                            rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
                        }
                    }
                }
                CVPixelBufferUnlockBaseAddress(b, 1);
                CVPixelBufferRelease(b);
                (rgba.len() == w * h * 4 && w > 0).then(|| {
                    let (size, rgba) = super::turned(w, h, rgba, self.turns);
                    egui::ColorImage::from_rgba_unmultiplied(size, &rgba)
                })
            }
        }

        pub(crate) fn play(&self) {
            unsafe {
                let _: () = msg_send![&*self.player, play];
            }
        }
        pub(crate) fn pause(&self) {
            unsafe {
                let _: () = msg_send![&*self.player, pause];
            }
        }
        pub(crate) fn playing(&self) -> bool {
            let rate: f32 = unsafe { msg_send![&*self.player, rate] };
            rate != 0.0
        }
        pub(crate) fn set_muted(&self, muted: bool) {
            unsafe {
                let _: () = msg_send![&*self.player, setMuted: muted];
            }
        }
        /// To the exact time (no tolerance: the default lands on a nearby keyframe, so scrubbing
        /// jumps).
        pub(crate) fn seek(&self, secs: f64) {
            unsafe {
                let zero = CMTimeMakeWithSeconds(0.0, 600);
                let _: () = msg_send![
                    &*self.player,
                    seekToTime: CMTimeMakeWithSeconds(secs, 600),
                    toleranceBefore: zero,
                    toleranceAfter: zero
                ];
            }
        }
        /// Forward (or back) by whole frames.
        pub(crate) fn step(&self, frames: isize) {
            unsafe {
                let _: () = msg_send![&*self.item, stepByCount: frames];
            }
        }
        /// Seconds in.
        pub(crate) fn position(&self) -> f64 {
            unsafe {
                let t: CMTime = msg_send![&*self.player, currentTime];
                CMTimeGetSeconds(t)
            }
            .max(0.0)
        }
        /// Length in seconds; 0 until the file's is known.
        pub(crate) fn duration(&self) -> f64 {
            let d = unsafe {
                let t: CMTime = msg_send![&*self.item, duration];
                CMTimeGetSeconds(t)
            };
            if d.is_finite() { d } else { 0.0 }
        }
    }

    impl Drop for Player {
        fn drop(&mut self) {
            self.pause();
        }
    }
}

/// In a browser: a `<video>` element laid over the canvas where the thumbnail is (the browser
/// decodes, plays the sound and draws its own controls). `open` takes the file's blob: URL.
// ponytail: the element is above everything egui paints, a menu or dialog over the video too;
// hide it while one is open if that comes up.
#[cfg(target_arch = "wasm32")]
mod imp {
    use wasm_bindgen::JsCast;
    pub(crate) struct Player(web_sys::HtmlVideoElement);
    impl Player {
        pub(crate) fn open(url: &std::path::Path) -> Option<Player> {
            let doc = web_sys::window()?.document()?;
            let v: web_sys::HtmlVideoElement = doc.create_element("video").ok()?.dyn_into().ok()?;
            v.set_src(&url.to_string_lossy());
            v.set_controls(true);
            v.style()
                .set_css_text("position: fixed; display: none; background: #000;");
            doc.body()?.append_child(&v).ok()?;
            Some(Player(v))
        }
        /// Where the element goes this frame (in points, which are CSS pixels times `zoom`):
        /// over `rect`, showing only what is inside `clip` (the timeline scrolls under its
        /// header and composer).
        pub(crate) fn place(&self, rect: egui::Rect, clip: egui::Rect, zoom: f32) {
            let inset = |a: f32, b: f32| ((a - b) * zoom).max(0.0);
            self.0.style().set_css_text(&format!(
                "position: fixed; background: #000; left: {}px; top: {}px; width: {}px; \
                 height: {}px; clip-path: inset({}px {}px {}px {}px);",
                rect.left() * zoom,
                rect.top() * zoom,
                rect.width() * zoom,
                rect.height() * zoom,
                inset(clip.top(), rect.top()),
                inset(rect.right(), clip.right()),
                inset(rect.bottom(), clip.bottom()),
                inset(clip.left(), rect.left()),
            ));
        }
        /// Out of sight until placed again (each frame begins so: a video scrolled out of view
        /// is not laid out, and so not placed).
        pub(crate) fn hide(&self) {
            let _ = self.0.style().set_property("display", "none");
        }
        pub(crate) fn frame(&self) -> Option<egui::ColorImage> {
            None
        }
        pub(crate) fn play(&self) {
            let _ = self.0.play();
        }
        pub(crate) fn pause(&self) {
            let _ = self.0.pause();
        }
        pub(crate) fn playing(&self) -> bool {
            !self.0.paused()
        }
        pub(crate) fn set_muted(&self, muted: bool) {
            self.0.set_muted(muted);
        }
        pub(crate) fn seek(&self, secs: f64) {
            self.0.set_current_time(secs);
        }
        pub(crate) fn step(&self, frames: isize) {
            self.seek(self.position() + frames as f64 / 30.0); // ponytail: a frame is 1/30 s
        }
        pub(crate) fn position(&self) -> f64 {
            self.0.current_time()
        }
        pub(crate) fn duration(&self) -> f64 {
            Some(self.0.duration())
                .filter(|d| d.is_finite())
                .unwrap_or(0.0)
        }
    }
    impl Drop for Player {
        fn drop(&mut self) {
            self.0.remove();
            let _ = web_sys::Url::revoke_object_url(&self.0.src());
        }
    }
}

#[cfg(not(any(
    target_os = "macos",
    windows,
    feature = "ffmpeg",
    target_arch = "wasm32"
)))]
mod imp {
    pub(crate) struct Player;
    impl Player {
        pub(crate) fn open(_: &std::path::Path) -> Option<Player> {
            None
        }
        pub(crate) fn frame(&self) -> Option<egui::ColorImage> {
            None
        }
        pub(crate) fn play(&self) {}
        pub(crate) fn pause(&self) {}
        pub(crate) fn playing(&self) -> bool {
            false
        }
        pub(crate) fn set_muted(&self, _: bool) {}
        pub(crate) fn seek(&self, _: f64) {}
        pub(crate) fn step(&self, _: isize) {}
        pub(crate) fn position(&self) -> f64 {
            0.0
        }
        pub(crate) fn duration(&self) -> f64 {
            0.0
        }
    }
}

/// The player over a `Source`: one thread reads the file's samples in order and holds each
/// until the clock (wall time while playing) reaches it, when a picture becomes the frame to
/// show and sound goes to the speaker's queue.
// ponytail: the clock is not the sound card's, so sound trails or leads the picture by up to
// the queue's slack (~0.1 s); slave the clock to the samples played if lip sync matters.
#[cfg(any(windows, feature = "ffmpeg"))]
mod imp {
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex, mpsc},
        time::{Duration, Instant},
    };

    /// At (seconds in): a picture, or interleaved sound (rate, channels, samples).
    pub(super) enum Sample {
        Video(f64, egui::ColorImage),
        Audio(f64, u32, usize, Vec<f32>),
    }

    pub(super) trait Source: Sized {
        fn open(path: &std::path::Path) -> Option<Self>;
        /// Seconds; 0 if unknown.
        fn duration(&self) -> f64;
        /// The next sample in file order, decoded; None at the end.
        fn read(&mut self) -> Option<Sample>;
        /// To the keyframe at or before `secs` (the player skips on from there to `secs`).
        fn seek(&mut self, secs: f64);
    }

    /// How far ahead of the clock sound is queued.
    const LEAD: f64 = 0.1;

    #[derive(Default)]
    struct Shared {
        frame: Option<egui::ColorImage>,
        muted: bool,
        quit: bool,
        base: f64,
        since: Option<Instant>,
        dur: f64,
        seek: Option<f64>,
        steps: isize,
        pcm: VecDeque<f32>,
    }
    impl Shared {
        fn pos(&self) -> f64 {
            self.base + self.since.map_or(0.0, |s| s.elapsed().as_secs_f64())
        }
    }

    pub(crate) struct Player(Arc<Mutex<Shared>>);

    impl Player {
        /// A paused player on a local file (None if it cannot be decoded).
        pub(crate) fn open(path: &std::path::Path) -> Option<Player> {
            let shared = Arc::<Mutex<Shared>>::default();
            let (tx, rx) = mpsc::channel();
            let (s, path) = (shared.clone(), path.to_owned());
            std::thread::spawn(move || run::<super::source::Src>(&path, s, tx));
            rx.recv().ok()?.then_some(Player(shared))
        }
        /// The frame for now, if it is a new one.
        pub(crate) fn frame(&self) -> Option<egui::ColorImage> {
            self.0.lock().unwrap().frame.take()
        }
        pub(crate) fn play(&self) {
            let mut s = self.0.lock().unwrap();
            if s.since.is_none() {
                s.since = Some(Instant::now());
            }
        }
        pub(crate) fn pause(&self) {
            let mut s = self.0.lock().unwrap();
            s.base = s.pos();
            s.since = None;
        }
        pub(crate) fn playing(&self) -> bool {
            self.0.lock().unwrap().since.is_some()
        }
        pub(crate) fn set_muted(&self, muted: bool) {
            self.0.lock().unwrap().muted = muted;
        }
        pub(crate) fn seek(&self, secs: f64) {
            let mut s = self.0.lock().unwrap();
            s.seek = Some(secs);
            s.base = secs;
            if s.since.is_some() {
                s.since = Some(Instant::now());
            }
        }
        /// Forward (or back) by whole frames.
        pub(crate) fn step(&self, frames: isize) {
            self.0.lock().unwrap().steps += frames;
        }
        pub(crate) fn position(&self) -> f64 {
            let s = self.0.lock().unwrap();
            if s.dur > 0.0 {
                s.pos().min(s.dur)
            } else {
                s.pos()
            }
        }
        pub(crate) fn duration(&self) -> f64 {
            self.0.lock().unwrap().dur
        }
    }

    impl Drop for Player {
        fn drop(&mut self) {
            self.0.lock().unwrap().quit = true;
        }
    }

    fn run<S: Source>(
        path: &std::path::Path,
        shared: Arc<Mutex<Shared>>,
        ready: mpsc::Sender<bool>,
    ) {
        let Some(mut src) = S::open(path) else {
            let _ = ready.send(false);
            return;
        };
        shared.lock().unwrap().dur = src.duration();
        let _ = ready.send(true);
        let speaker = speaker(shared.clone());
        let nap = |secs: f64| std::thread::sleep(Duration::from_secs_f64(secs.clamp(0.001, 0.01)));
        let mut held: Option<Sample> = None; // read, but not due yet
        let mut from: Option<f64> = None; // after a seek: what comes before this is skipped
        // pictures to show at once, playing or not: the first, a seek's, steps
        let mut show = 1usize;
        // the last picture shown, and the time between two
        let (mut last, mut gap) = (0.0f64, 1.0 / 30.0);
        loop {
            let (playing, pos, seek) = {
                let mut s = shared.lock().unwrap();
                if s.quit {
                    return;
                }
                // Back a frame is a seek to it; forward is a picture more to show.
                if s.steps < 0 {
                    let to = (last + s.steps as f64 * gap).max(0.0);
                    s.seek = Some(to);
                    s.base = to;
                } else {
                    show += s.steps as usize;
                }
                s.steps = 0;
                let seek = s.seek.take();
                if seek.is_some() {
                    s.pcm.clear();
                }
                (s.since.is_some(), s.pos(), seek)
            };
            if let Some(to) = seek {
                src.seek(to);
                held = None;
                from = Some(to);
                show = show.max(1);
            }
            if !playing && show == 0 {
                nap(0.01);
                continue;
            }
            let Some(sample) = held.take().or_else(|| src.read()) else {
                // The end: stop there.
                let mut s = shared.lock().unwrap();
                if s.since.take().is_some() {
                    s.base = s.dur.max(last);
                }
                show = 0;
                drop(s);
                nap(0.01);
                continue;
            };
            match sample {
                Sample::Video(at, img) => {
                    if from.is_some_and(|to| at + gap / 2.0 < to) {
                        continue;
                    }
                    from = None;
                    if show == 0 && at > pos {
                        held = Some(Sample::Video(at, img));
                        nap(at - pos);
                        continue;
                    }
                    if at > last && at - last < 1.0 {
                        gap = at - last;
                    }
                    last = at;
                    let mut s = shared.lock().unwrap();
                    s.frame = Some(img);
                    if show > 0 {
                        show -= 1;
                        if s.since.is_none() {
                            s.base = at;
                        }
                    }
                }
                Sample::Audio(at, rate, ch, pcm) => {
                    if !playing || from.is_some_and(|to| at < to) {
                        continue;
                    }
                    if at > pos + LEAD {
                        held = Some(Sample::Audio(at, rate, ch, pcm));
                        nap(at - pos - LEAD);
                        continue;
                    }
                    if let Some((_, to_rate, to_ch)) = &speaker {
                        let pcm = fit(&pcm, rate, ch, *to_rate, *to_ch);
                        shared.lock().unwrap().pcm.extend(pcm);
                    }
                }
            }
        }
    }

    /// The default speaker, playing the queue while the clock runs: the stream, its rate and
    /// channels.
    fn speaker(shared: Arc<Mutex<Shared>>) -> Option<(cpal::Stream, u32, usize)> {
        use cpal::traits::{DeviceTrait, HostTrait};
        let dev = cpal::default_host().default_output_device()?;
        let cfg = dev.default_output_config().ok()?;
        let (rate, ch) = (cfg.sample_rate().0, cfg.channels() as usize);
        let stream = crate::rtc::devices::speaker(&dev, cfg, move |out: &mut [f32]| {
            let mut s = shared.lock().unwrap();
            let (live, vol) = (s.since.is_some(), if s.muted { 0.0 } else { 1.0 });
            for o in out {
                *o = if live {
                    s.pcm.pop_front().unwrap_or(0.0) * vol
                } else {
                    0.0
                };
            }
        })
        .ok()?;
        Some((stream, rate, ch))
    }

    /// Interleaved sound at another rate and channel count (mono goes to every channel; of more,
    /// the first are kept).
    // ponytail: linear, each chunk on its own (nothing carried across its edges): fine for a
    // clip's sound, use a real resampler if the edges are ever heard.
    pub(super) fn fit(pcm: &[f32], rate: u32, ch: usize, to_rate: u32, to_ch: usize) -> Vec<f32> {
        let (ch, rate) = (ch.max(1), rate.max(1));
        let n = pcm.len() / ch;
        if n == 0 {
            return Vec::new();
        }
        let m = (n as u64 * to_rate as u64 / rate as u64) as usize;
        let mut out = Vec::with_capacity(m * to_ch);
        for i in 0..m {
            let x = i as f64 * rate as f64 / to_rate as f64;
            let (a, f) = ((x as usize).min(n - 1), x.fract() as f32);
            let b = (a + 1).min(n - 1);
            for c in 0..to_ch {
                let c = c.min(ch - 1);
                out.push(pcm[a * ch + c] * (1.0 - f) + pcm[b * ch + c] * f);
            }
        }
        out
    }

    #[test]
    fn fit_resamples_and_maps_channels() {
        // Same rate, mono to stereo: each sample twice.
        assert_eq!(fit(&[0.0, 1.0], 48_000, 1, 48_000, 2), [0.0, 0.0, 1.0, 1.0]);
        // Twice the rate: the samples between are halfway; stereo to mono keeps the left.
        assert_eq!(
            fit(&[0.0, 9.0, 1.0, 9.0], 24_000, 2, 48_000, 1),
            [0.0, 0.5, 1.0, 1.0]
        );
        assert!(fit(&[], 48_000, 2, 44_100, 2).is_empty());
    }
}

/// FFmpeg (static, see cross.sh): demux, decode, swscale to RGBA, swresample to stereo floats.
#[cfg(feature = "ffmpeg")]
mod source {
    use super::imp::{Sample, Source};
    use rusty_ffmpeg::ffi;
    use std::ptr::{null, null_mut};

    pub(super) struct Src {
        fmt: *mut ffi::AVFormatContext,
        /// Video, then audio: stream index (-1 for none), decoder, seconds per timestamp unit.
        dec: [(i32, *mut ffi::AVCodecContext, f64); 2],
        sws: *mut ffi::SwsContext,
        swr: *mut ffi::SwrContext,
        pkt: *mut ffi::AVPacket,
        frame: *mut ffi::AVFrame,
        /// The file's first timestamp, in seconds (positions count from it).
        start: f64,
        done: bool,
    }

    impl Src {
        unsafe fn decoder(&mut self, k: usize, kind: ffi::AVMediaType) -> bool {
            unsafe {
                let mut codec: *const ffi::AVCodec = null();
                let i = ffi::av_find_best_stream(self.fmt, kind, -1, -1, &mut codec, 0);
                if i < 0 {
                    return false;
                }
                let st = *(*self.fmt).streams.add(i as usize);
                let mut ctx = ffi::avcodec_alloc_context3(codec);
                if ctx.is_null() {
                    return false;
                }
                (*ctx).thread_count = 0; // as many as there are cores
                if ffi::avcodec_parameters_to_context(ctx, (*st).codecpar) < 0
                    || ffi::avcodec_open2(ctx, codec, null_mut()) < 0
                {
                    ffi::avcodec_free_context(&mut ctx);
                    return false;
                }
                self.dec[k] = (
                    i,
                    ctx,
                    (*st).time_base.num as f64 / (*st).time_base.den.max(1) as f64,
                );
                true
            }
        }

        // ponytail: as stored, so a rotated phone video plays sideways (as on macOS).
        unsafe fn picture(&mut self, at: f64) -> Option<Sample> {
            unsafe {
                let f = &*self.frame;
                let (w, h) = (f.width, f.height);
                self.sws = ffi::sws_getCachedContext(
                    self.sws,
                    w,
                    h,
                    f.format,
                    w,
                    h,
                    ffi::AV_PIX_FMT_RGBA,
                    ffi::SWS_BILINEAR as i32,
                    null_mut(),
                    null_mut(),
                    null(),
                );
                if self.sws.is_null() || w <= 0 || h <= 0 {
                    return None;
                }
                // Straight into egui's pixels: opaque RGBA is what a Color32 is.
                let mut px = vec![egui::Color32::BLACK; (w * h) as usize];
                let (dst, lines) = (
                    [
                        px.as_mut_ptr().cast::<u8>(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                    ],
                    [w * 4, 0, 0, 0],
                );
                ffi::sws_scale(
                    self.sws,
                    f.data.as_ptr().cast(),
                    f.linesize.as_ptr(),
                    0,
                    h,
                    dst.as_ptr(),
                    lines.as_ptr(),
                );
                Some(Sample::Video(
                    at,
                    egui::ColorImage::new([w as usize, h as usize], px),
                ))
            }
        }

        unsafe fn sound(&mut self, at: f64) -> Option<Sample> {
            unsafe {
                let f = &*self.frame;
                if self.swr.is_null() {
                    let mut stereo: ffi::AVChannelLayout = std::mem::zeroed();
                    ffi::av_channel_layout_default(&mut stereo, 2);
                    if ffi::swr_alloc_set_opts2(
                        &mut self.swr,
                        &stereo,
                        ffi::AV_SAMPLE_FMT_FLT,
                        f.sample_rate,
                        &f.ch_layout,
                        f.format,
                        f.sample_rate,
                        0,
                        null_mut(),
                    ) < 0
                        || ffi::swr_init(self.swr) < 0
                    {
                        ffi::swr_free(&mut self.swr);
                        return None;
                    }
                }
                let mut pcm = vec![0f32; f.nb_samples as usize * 2];
                let mut out = pcm.as_mut_ptr().cast::<u8>();
                let n = ffi::swr_convert(
                    self.swr,
                    &mut out,
                    f.nb_samples,
                    f.extended_data.cast(),
                    f.nb_samples,
                );
                if n <= 0 {
                    return None;
                }
                pcm.truncate(n as usize * 2);
                Some(Sample::Audio(at, f.sample_rate as u32, 2, pcm))
            }
        }
    }

    impl Source for Src {
        fn open(path: &std::path::Path) -> Option<Self> {
            unsafe {
                let c = std::ffi::CString::new(path.to_str()?).ok()?;
                // (Dropped on any way out, which frees what there is so far.)
                let mut s = Src {
                    fmt: null_mut(),
                    dec: [(-1, null_mut(), 0.0); 2],
                    sws: null_mut(),
                    swr: null_mut(),
                    pkt: ffi::av_packet_alloc(),
                    frame: ffi::av_frame_alloc(),
                    start: 0.0,
                    done: false,
                };
                if ffi::avformat_open_input(&mut s.fmt, c.as_ptr(), null(), null_mut()) < 0
                    || ffi::avformat_find_stream_info(s.fmt, null_mut()) < 0
                {
                    return None;
                }
                if !s.decoder(0, ffi::AVMEDIA_TYPE_VIDEO) {
                    return None;
                }
                s.decoder(1, ffi::AVMEDIA_TYPE_AUDIO);
                if (*s.fmt).start_time != ffi::AV_NOPTS_VALUE {
                    s.start = (*s.fmt).start_time as f64 / ffi::AV_TIME_BASE as f64;
                }
                Some(s)
            }
        }

        fn duration(&self) -> f64 {
            let d = unsafe { (*self.fmt).duration };
            if d > 0 {
                d as f64 / ffi::AV_TIME_BASE as f64
            } else {
                0.0
            }
        }

        fn read(&mut self) -> Option<Sample> {
            unsafe {
                loop {
                    // What the decoders have ready, before they are fed more.
                    for k in 0..2 {
                        let (_, ctx, unit) = self.dec[k];
                        if ctx.is_null() || ffi::avcodec_receive_frame(ctx, self.frame) != 0 {
                            continue;
                        }
                        let ts = (*self.frame).best_effort_timestamp;
                        let at = if ts == ffi::AV_NOPTS_VALUE {
                            0.0
                        } else {
                            ts as f64 * unit - self.start
                        };
                        let sample = if k == 0 {
                            self.picture(at)
                        } else {
                            self.sound(at)
                        };
                        ffi::av_frame_unref(self.frame);
                        if sample.is_some() {
                            return sample;
                        }
                    }
                    if self.done {
                        return None;
                    }
                    if ffi::av_read_frame(self.fmt, self.pkt) < 0 {
                        // The end of the file: an empty packet has the decoders give up what they
                        // hold.
                        self.done = true;
                        for (_, ctx, _) in self.dec {
                            if !ctx.is_null() {
                                ffi::avcodec_send_packet(ctx, null());
                            }
                        }
                        continue;
                    }
                    if let Some(&(_, ctx, _)) =
                        self.dec.iter().find(|d| d.0 == (*self.pkt).stream_index)
                    {
                        ffi::avcodec_send_packet(ctx, self.pkt);
                    }
                    ffi::av_packet_unref(self.pkt);
                }
            }
        }

        fn seek(&mut self, secs: f64) {
            unsafe {
                ffi::av_seek_frame(
                    self.fmt,
                    -1,
                    ((secs + self.start) * ffi::AV_TIME_BASE as f64) as i64,
                    ffi::AVSEEK_FLAG_BACKWARD as i32,
                );
                for (_, ctx, _) in self.dec {
                    if !ctx.is_null() {
                        ffi::avcodec_flush_buffers(ctx);
                    }
                }
                self.done = false;
            }
        }
    }

    impl Drop for Src {
        fn drop(&mut self) {
            unsafe {
                for d in &mut self.dec {
                    ffi::avcodec_free_context(&mut d.1);
                }
                ffi::avformat_close_input(&mut self.fmt);
                ffi::sws_freeContext(self.sws);
                ffi::swr_free(&mut self.swr);
                ffi::av_packet_free(&mut self.pkt);
                ffi::av_frame_free(&mut self.frame);
            }
        }
    }
}

/// Media Foundation's source reader: it decodes, and converts pictures to RGB32 and sound to PCM.
// ponytail: compiled, never run (no Windows machine here).
#[cfg(all(windows, not(feature = "ffmpeg")))]
mod source {
    use super::imp::{Sample, Source};
    use windows::{
        Win32::{
            Media::MediaFoundation::*,
            System::Com::{COINIT_MULTITHREADED, CoInitializeEx},
        },
        core::{GUID, HSTRING, PROPVARIANT},
    };

    const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
    /// Media Foundation's clock: 100 ns.
    const TICK: f64 = 1e-7;

    pub(super) struct Src {
        reader: IMFSourceReader,
        dur: f64,
    }

    impl Src {
        fn start(path: &std::path::Path) -> windows::core::Result<Src> {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
                let mut attrs = None;
                MFCreateAttributes(&mut attrs, 1)?;
                let attrs = attrs.ok_or_else(windows::core::Error::empty)?;
                // so it will convert to RGB32
                attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
                let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), &attrs)?;
                let want = |stream: u32, major: &GUID, sub: &GUID| -> windows::core::Result<()> {
                    let ty = MFCreateMediaType()?;
                    ty.SetGUID(&MF_MT_MAJOR_TYPE, major)?;
                    ty.SetGUID(&MF_MT_SUBTYPE, sub)?;
                    reader.SetCurrentMediaType(stream, None, &ty)
                };
                want(VIDEO, &MFMediaType_Video, &MFVideoFormat_RGB32)?;
                // Sound is optional: floats if the reader will convert, else 16-bit (`read` takes
                // either).
                if want(AUDIO, &MFMediaType_Audio, &MFAudioFormat_Float).is_err() {
                    let _ = want(AUDIO, &MFMediaType_Audio, &MFAudioFormat_PCM);
                }
                let dur = reader
                    .GetPresentationAttribute(
                        MF_SOURCE_READER_MEDIASOURCE.0 as u32,
                        &MF_PD_DURATION,
                    )
                    .ok()
                    .and_then(|v| u64::try_from(&v).ok())
                    .unwrap_or(0) as f64
                    * TICK;
                Ok(Src { reader, dur })
            }
        }

        fn next(&mut self) -> windows::core::Result<Option<Sample>> {
            unsafe {
                loop {
                    let (mut stream, mut flags, mut ts, mut sample) = (0u32, 0u32, 0i64, None);
                    self.reader.ReadSample(
                        MF_SOURCE_READER_ANY_STREAM.0 as u32,
                        0,
                        Some(&mut stream),
                        Some(&mut flags),
                        Some(&mut ts),
                        Some(&mut sample),
                    )?;
                    if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                        return Ok(None);
                    }
                    let Some(sample) = sample else { continue }; // a gap in the stream
                    let at = ts as f64 * TICK;
                    let ty = self.reader.GetCurrentMediaType(stream)?;
                    let major = ty.GetGUID(&MF_MT_MAJOR_TYPE)?;
                    let buf = sample.ConvertToContiguousBuffer()?;
                    let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
                    buf.Lock(&mut p, None, Some(&mut len))?;
                    let bytes = std::slice::from_raw_parts(p, len as usize);
                    let out = if major == MFMediaType_Video {
                        let size = ty.GetUINT64(&MF_MT_FRAME_SIZE)?;
                        let (w, h) = ((size >> 32) as usize, size as u32 as usize);
                        // Rows are `stride` apart, and bottom-up if it is negative; BGRX to RGBA.
                        let stride = ty
                            .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                            .map_or(w as i32 * 4, |s| s as i32);
                        let pitch = stride.unsigned_abs() as usize;
                        let mut px = Vec::with_capacity(w * h);
                        if pitch >= w * 4 && bytes.len() >= pitch * h.saturating_sub(1) + w * 4 {
                            for y in 0..h {
                                let row = if stride < 0 { h - 1 - y } else { y } * pitch;
                                px.extend(
                                    bytes[row..row + w * 4]
                                        .chunks_exact(4)
                                        .map(|b| egui::Color32::from_rgb(b[2], b[1], b[0])),
                                );
                            }
                        }
                        (px.len() == w * h && w > 0)
                            .then(|| Sample::Video(at, egui::ColorImage::new([w, h], px)))
                    } else if major == MFMediaType_Audio {
                        let (rate, ch) = (
                            ty.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?,
                            ty.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)? as usize,
                        );
                        let pcm = if ty.GetGUID(&MF_MT_SUBTYPE)? == MFAudioFormat_Float {
                            bytes
                                .chunks_exact(4)
                                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                                .collect()
                        } else {
                            bytes
                                .chunks_exact(2)
                                .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
                                .collect()
                        };
                        Some(Sample::Audio(at, rate, ch, pcm))
                    } else {
                        None
                    };
                    buf.Unlock()?;
                    if out.is_some() {
                        return Ok(out);
                    }
                }
            }
        }
    }

    impl Source for Src {
        fn open(path: &std::path::Path) -> Option<Self> {
            Self::start(path).ok()
        }
        fn duration(&self) -> f64 {
            self.dur
        }
        fn read(&mut self) -> Option<Sample> {
            self.next().ok().flatten()
        }
        fn seek(&mut self, secs: f64) {
            let _ = unsafe {
                self.reader
                    .SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from((secs / TICK) as i64))
            };
        }
    }
}

use imp::Player;

fn mmss(secs: f64) -> String {
    format!("{}:{:06.3}", secs as u64 / 60, secs % 60.0)
}

impl Maser {
    /// A video in the timeline was clicked: fetch it (the player starts when it arrives).
    pub(crate) fn play_video(&mut self, m: &Media, muted: bool) {
        self.video = Some(Playing {
            key: m.key.clone(),
            player: None,
            tex: None,
            muted,
        });
        self.send(Cmd::PlayVideo(
            m.key.clone(),
            m.source.clone(),
            m.name.clone(),
        ));
    }

    /// The file is on disk: play it here, or failing that (no player on this platform, or it
    /// cannot open the file) in the OS one.
    pub(crate) fn video_ready(&mut self, key: String, path: std::path::PathBuf) {
        let Some(v) = self.video.as_mut().filter(|v| v.key == key) else {
            return;
        };
        match Player::open(&path) {
            Some(p) => {
                p.set_muted(v.muted);
                p.play();
                v.player = Some(p);
            }
            None => {
                self.video = None;
                open_external(&path.to_string_lossy());
            }
        }
    }

    /// The playing video, drawn over its thumbnail in `rect`: the current frame, and (while
    /// under the pointer) play/pause, time, a seek bar and mute. A click on the
    /// picture also toggles play.
    pub(crate) fn video_view(&mut self, ui: &mut egui::Ui, rect: Rect, resp: &egui::Response) {
        let icons = ["play", "pause", "volume-on", "volume-off"].map(|n| self.icon(ui.ctx(), n));
        let Some(v) = self.video.as_mut() else { return };
        let Some(p) = &v.player else {
            ui.put(
                Rect::from_center_size(rect.center(), Vec2::splat(SPACE_8X)),
                egui::Spinner::new(),
            );
            return;
        };
        // In a browser the element is the view, controls and all: it only needs putting in place.
        #[cfg(target_arch = "wasm32")]
        if true {
            let _ = (icons, resp);
            return p.place(rect, ui.clip_rect(), ui.ctx().zoom_factor());
        }
        if let Some(img) = p.frame() {
            match &mut v.tex {
                Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                None => {
                    v.tex = Some(
                        ui.ctx()
                            .load_texture("video", img, egui::TextureOptions::LINEAR),
                    )
                }
            }
        }
        let paint = ui.painter().with_clip_rect(rect);
        if let Some(t) = &v.tex {
            let k = (rect.width() / t.size_vec2().x).min(rect.height() / t.size_vec2().y);
            paint.rect_filled(rect, 0.0, Color32::BLACK);
            paint.image(
                t.id(),
                Rect::from_center_size(rect.center(), t.size_vec2() * k),
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        let (pos, dur, playing) = (p.position(), p.duration(), p.playing());
        // Paused: the frame a scrub or step lands on arrives a little after it was asked for.
        let poke = egui::Id::unique("video poke");
        let poked = ui
            .ctx()
            .data(|d| d.get_temp::<f64>(poke))
            .is_some_and(|at| t() - at < 0.5);
        if playing || poked {
            ui.ctx().request_repaint();
        } else if v.tex.is_none() {
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
        let mut toggle = resp.clicked();
        if ui.rect_contains_pointer(rect) {
            let bar = Rect::from_min_max(pos2(rect.left(), rect.bottom() - SPACE_9X), rect.max);
            paint.rect_filled(bar, 0.0, Color32::from_black_alpha(160));
            let button = |ui: &mut egui::Ui, x: f32, name: &str, icon: egui::TextureId| {
                let r = Rect::from_center_size(pos2(x, bar.center().y), Vec2::splat(SPACE_7X));
                let b = ui
                    .interact(r, egui::Id::unique(("video", name)), Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                egui::Image::from_texture((icon, Vec2::splat(SPACE_12X)))
                    .tint(if b.hovered() {
                        Color32::WHITE
                    } else {
                        Color32::from_white_alpha(200)
                    })
                    .paint_at(
                        ui,
                        Rect::from_center_size(r.center(), Vec2::splat(SPACE_5X)),
                    );
                b.clicked()
            };
            toggle |= button(
                ui,
                bar.left() + 22.0,
                "play",
                icons[if playing { 1 } else { 0 }],
            );
            if button(
                ui,
                bar.right() - 22.0,
                "mute",
                icons[if v.muted { 3 } else { 2 }],
            ) {
                v.muted = !v.muted;
                p.set_muted(v.muted);
            }
            // The position is left-aligned in a slot as wide as the duration: its start and "/
            // duration" both stay put as it ticks.
            let [now, total] = [mmss(pos), format!(" / {}", mmss(dur))].map(|s| {
                paint.layout_no_wrap(s, FontId::proportional(FONT_SIZE_BODY_SM), Color32::WHITE)
            });
            // (As wide as the duration could be in the widest digit: digits are not all one width
            // in this font.)
            let slot = ('0'..='9')
                .map(|d| {
                    paint
                        .layout_no_wrap(
                            mmss(dur.max(pos))
                                .chars()
                                .map(|ch| if ch.is_ascii_digit() { d } else { ch })
                                .collect(),
                            FontId::proportional(FONT_SIZE_BODY_SM),
                            Color32::WHITE,
                        )
                        .size()
                        .x
                })
                .fold(0.0, f32::max);
            let (x, y) = (bar.left() + SPACE_11X, bar.center().y - now.size().y / 2.0);
            let track = Rect::from_min_max(
                pos2(
                    x + slot + total.size().x + SPACE_3X,
                    bar.center().y - SPACE_0_5X,
                ),
                pos2(bar.right() - SPACE_11X, bar.center().y + SPACE_0_5X),
            );
            paint.galley(pos2(x, y), now, Color32::PLACEHOLDER);
            paint.galley(pos2(x + slot, y), total, Color32::PLACEHOLDER);
            if track.width() > 20.0 {
                let at = track.left()
                    + track.width()
                        * if dur > 0.0 {
                            (pos / dur).clamp(0.0, 1.0) as f32
                        } else {
                            0.0
                        };
                paint.rect_filled(track, 2.0, Color32::from_white_alpha(70));
                paint.rect_filled(track.with_max_x(at), 2.0, c(ACCENT));
                let seek = ui
                    .interact(
                        track.expand2(Vec2::new(SPACE_1_5X, SPACE_3X)),
                        egui::Id::unique(("video", "seek")),
                        Sense::click_and_drag(),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                paint.circle_filled(
                    pos2(at, track.center().y),
                    if seek.has_focus() { 8.0 } else { 6.0 },
                    Color32::WHITE,
                );
                if (seek.is_pointer_button_down_on() || seek.dragged())
                    && dur > 0.0
                    && let Some(pt) = seek.interact_pointer_pos()
                {
                    seek.request_focus();
                    p.seek(((pt.x - track.left()) / track.width()).clamp(0.0, 1.0) as f64 * dur);
                    ui.ctx().data_mut(|d| d.insert_temp(poke, t()));
                    ui.ctx().request_repaint();
                }
                // Once picked, the scrubber steps a frame at a time with the arrow keys (which then
                // do not move focus).
                if seek.has_focus() {
                    ui.memory_mut(|m| {
                        m.set_focus_lock_filter(
                            seek.id,
                            egui::EventFilter {
                                horizontal_arrows: true,
                                ..Default::default()
                            },
                        )
                    });
                    let by = ui.input_mut(|i| {
                        i.count_and_consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)
                            as isize
                            - i.count_and_consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)
                                as isize
                    });
                    if by != 0 {
                        p.pause();
                        p.step(by);
                        ui.ctx().data_mut(|d| d.insert_temp(poke, t()));
                        ui.ctx().request_repaint();
                    }
                }
            }
        }
        if toggle {
            if playing {
                p.pause();
            } else {
                if dur > 0.0 && pos >= dur - 0.05 {
                    p.seek(0.0);
                }
                p.play();
            }
            ui.ctx().request_repaint();
        }
    }
}
