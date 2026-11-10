//! In-timeline video. On macOS an AVPlayer decodes the file and plays its sound, and frames
//! are pulled from an AVPlayerItemVideoOutput into an egui texture; elsewhere there is no
//! player (`Player::open` is None) and videos open in the OS one.

use super::*;

/// The video playing in the timeline: its media key, the player once the file is downloaded
/// (None until then), and the texture its frames go to.
pub(crate) struct Playing {
    pub(crate) key: String,
    pub(crate) player: Option<Player>,
    tex: Option<egui::TextureHandle>,
    muted: bool,
}

#[cfg(target_os = "macos")]
mod imp {
    use objc2::{Encode, Encoding, RefEncode, class, msg_send, msg_send_id, rc::{Allocated, Retained}, runtime::AnyObject};
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CMTime { value: i64, timescale: i32, flags: u32, epoch: i64 }
    unsafe impl Encode for CMTime { const ENCODING: Encoding = Encoding::Struct("?", &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING]); }
    unsafe impl RefEncode for CMTime { const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING); }

    /// `CVPixelBufferRef`'s pointee.
    #[repr(C)]
    struct CVBuffer { _opaque: [u8; 0] }
    unsafe impl RefEncode for CVBuffer { const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("__CVBuffer", &[])); }

    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {}
    #[link(name = "CoreMedia", kind = "framework")]
    unsafe extern "C" {
        fn CMTimeMakeWithSeconds(seconds: f64, timescale: i32) -> CMTime;
        fn CMTimeGetSeconds(t: CMTime) -> f64;
    }
    #[link(name = "QuartzCore", kind = "framework")]
    unsafe extern "C" { fn CACurrentMediaTime() -> f64; }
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

    pub(crate) struct Player { player: Retained<AnyObject>, item: Retained<AnyObject>, output: Retained<AnyObject> }

    impl Player {
        /// A paused player on a local file. Use from the UI thread only.
        pub(crate) fn open(path: &std::path::Path) -> Option<Player> {
            let c = std::ffi::CString::new(path.to_str()?).ok()?;
            unsafe {
                let s: Retained<AnyObject> = msg_send_id![class!(NSString), stringWithUTF8String: c.as_ptr()];
                let url: Retained<AnyObject> = msg_send_id![class!(NSURL), fileURLWithPath: &*s];
                let item: Retained<AnyObject> = msg_send_id![class!(AVPlayerItem), playerItemWithURL: &*url];
                // Frames as BGRA, which is a byte swap from what egui wants.
                let bgra: Retained<AnyObject> = msg_send_id![class!(NSNumber), numberWithUnsignedInt: u32::from_be_bytes(*b"BGRA")];
                let attrs: Retained<AnyObject> = msg_send_id![class!(NSDictionary), dictionaryWithObject: &*bgra, forKey: &*kCVPixelBufferPixelFormatTypeKey];
                let alloc: Allocated<AnyObject> = msg_send_id![class!(AVPlayerItemVideoOutput), alloc];
                let output: Retained<AnyObject> = msg_send_id![alloc, initWithPixelBufferAttributes: &*attrs];
                let _: () = msg_send![&*item, addOutput: &*output];
                let player: Retained<AnyObject> = msg_send_id![class!(AVPlayer), playerWithPlayerItem: &*item];
                Some(Player { player, item, output })
            }
        }

        /// The frame for now, if it is a new one.
        // ponytail: frames come as stored, so a rotated phone video plays sideways; apply the
        // track's preferredTransform if that turns up. One CPU copy per frame; fine to 1080p.
        pub(crate) fn frame(&self) -> Option<egui::ColorImage> {
            unsafe {
                let t: CMTime = msg_send![&*self.output, itemTimeForHostTime: CACurrentMediaTime()];
                let new: bool = msg_send![&*self.output, hasNewPixelBufferForItemTime: t];
                if !new { return None; }
                let buf: *mut CVBuffer = msg_send![&*self.output, copyPixelBufferForItemTime: t, itemTimeForDisplay: std::ptr::null_mut::<CMTime>()];
                if buf.is_null() { return None; }
                let b = buf.cast::<c_void>();
                CVPixelBufferLockBaseAddress(b, 1); // read only
                let (w, h, stride, base) = (CVPixelBufferGetWidth(b), CVPixelBufferGetHeight(b), CVPixelBufferGetBytesPerRow(b), CVPixelBufferGetBaseAddress(b));
                let mut rgba = Vec::with_capacity(w * h * 4);
                if !base.is_null() {
                    for y in 0..h {
                        for px in std::slice::from_raw_parts(base.add(y * stride), w * 4).chunks_exact(4) { rgba.extend_from_slice(&[px[2], px[1], px[0], 255]); }
                    }
                }
                CVPixelBufferUnlockBaseAddress(b, 1);
                CVPixelBufferRelease(b);
                (rgba.len() == w * h * 4 && w > 0).then(|| egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba))
            }
        }

        pub(crate) fn play(&self) { unsafe { let _: () = msg_send![&*self.player, play]; } }
        pub(crate) fn pause(&self) { unsafe { let _: () = msg_send![&*self.player, pause]; } }
        pub(crate) fn playing(&self) -> bool { let rate: f32 = unsafe { msg_send![&*self.player, rate] }; rate != 0.0 }
        pub(crate) fn set_muted(&self, muted: bool) { unsafe { let _: () = msg_send![&*self.player, setMuted: muted]; } }
        /// To the exact time (no tolerance: the default lands on a nearby keyframe, so scrubbing jumps).
        pub(crate) fn seek(&self, secs: f64) { unsafe { let zero = CMTimeMakeWithSeconds(0.0, 600); let _: () = msg_send![&*self.player, seekToTime: CMTimeMakeWithSeconds(secs, 600), toleranceBefore: zero, toleranceAfter: zero]; } }
        /// Forward (or back) by whole frames.
        pub(crate) fn step(&self, frames: isize) { unsafe { let _: () = msg_send![&*self.item, stepByCount: frames]; } }
        /// Seconds in.
        pub(crate) fn position(&self) -> f64 { unsafe { let t: CMTime = msg_send![&*self.player, currentTime]; CMTimeGetSeconds(t) }.max(0.0) }
        /// Length in seconds; 0 until the file's is known.
        pub(crate) fn duration(&self) -> f64 { let d = unsafe { let t: CMTime = msg_send![&*self.item, duration]; CMTimeGetSeconds(t) }; if d.is_finite() { d } else { 0.0 } }
    }

    impl Drop for Player { fn drop(&mut self) { self.pause(); } }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    pub(crate) struct Player;
    impl Player {
        pub(crate) fn open(_: &std::path::Path) -> Option<Player> { None }
        pub(crate) fn frame(&self) -> Option<egui::ColorImage> { None }
        pub(crate) fn play(&self) {}
        pub(crate) fn pause(&self) {}
        pub(crate) fn playing(&self) -> bool { false }
        pub(crate) fn set_muted(&self, _: bool) {}
        pub(crate) fn seek(&self, _: f64) {}
        pub(crate) fn step(&self, _: isize) {}
        pub(crate) fn position(&self) -> f64 { 0.0 }
        pub(crate) fn duration(&self) -> f64 { 0.0 }
    }
}

use imp::Player;

fn mmss(secs: f64) -> String { format!("{}:{:06.3}", secs as u64 / 60, secs % 60.0) }

impl Maser {
    /// A video in the timeline was clicked: fetch it (the player starts when it arrives).
    pub(crate) fn play_video(&mut self, m: &Media, muted: bool) {
        self.video = Some(Playing { key: m.key.clone(), player: None, tex: None, muted });
        self.send(Cmd::PlayVideo(m.key.clone(), m.source.clone(), m.name.clone()));
    }

    /// The file is on disk: play it here, or failing that (no player on this platform, or it
    /// cannot open the file) in the OS one.
    pub(crate) fn video_ready(&mut self, key: String, path: std::path::PathBuf) {
        let Some(v) = self.video.as_mut().filter(|v| v.key == key) else { return };
        match Player::open(&path) {
            Some(p) => { p.set_muted(v.muted); p.play(); v.player = Some(p); }
            None => { self.video = None; open_external(&path.to_string_lossy()); }
        }
    }

    /// The playing video, drawn over its thumbnail in `rect`: the current frame, and (while
    /// under the pointer) play/pause, time, a seek bar and mute. A click on the
    /// picture also toggles play.
    pub(crate) fn video_view(&mut self, ui: &mut egui::Ui, rect: Rect, resp: &egui::Response) {
        let icons = ["play", "pause", "volume-on", "volume-off"].map(|n| self.icon(ui.ctx(), n));
        let Some(v) = self.video.as_mut() else { return };
        let Some(p) = &v.player else { ui.put(Rect::from_center_size(rect.center(), Vec2::splat(32.0)), egui::Spinner::new()); return };
        if let Some(img) = p.frame() {
            match &mut v.tex { Some(t) => t.set(img, egui::TextureOptions::LINEAR), None => v.tex = Some(ui.ctx().load_texture("video", img, egui::TextureOptions::LINEAR)) }
        }
        let paint = ui.painter().with_clip_rect(rect);
        if let Some(t) = &v.tex {
            let k = (rect.width() / t.size_vec2().x).min(rect.height() / t.size_vec2().y);
            paint.rect_filled(rect, 0.0, Color32::BLACK);
            paint.image(t.id(), Rect::from_center_size(rect.center(), t.size_vec2() * k), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        let (pos, dur, playing) = (p.position(), p.duration(), p.playing());
        // Paused: the frame a scrub or step lands on arrives a little after it was asked for.
        let poke = egui::Id::unique("video poke");
        let poked = ui.ctx().data(|d| d.get_temp::<f64>(poke)).is_some_and(|at| t() - at < 0.5);
        if playing || poked { ui.ctx().request_repaint(); } else if v.tex.is_none() { ui.ctx().request_repaint_after(Duration::from_millis(50)); }
        let mut toggle = resp.clicked();
        if ui.rect_contains_pointer(rect) {
            let bar = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 36.0), rect.max);
            paint.rect_filled(bar, 0.0, Color32::from_black_alpha(160));
            let button = |ui: &mut egui::Ui, x: f32, name: &str, icon: egui::TextureId| {
                let r = Rect::from_center_size(pos2(x, bar.center().y), Vec2::splat(28.0));
                let b = ui.interact(r, egui::Id::unique(("video", name)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                egui::Image::from_texture((icon, Vec2::splat(48.0))).tint(if b.hovered() { Color32::WHITE } else { Color32::from_white_alpha(200) }).paint_at(ui, Rect::from_center_size(r.center(), Vec2::splat(20.0)));
                b.clicked()
            };
            toggle |= button(ui, bar.left() + 22.0, "play", icons[if playing { 1 } else { 0 }]);
            if button(ui, bar.right() - 22.0, "mute", icons[if v.muted { 3 } else { 2 }]) { v.muted = !v.muted; p.set_muted(v.muted); }
            // The position is right-aligned in a slot as wide as the duration, so "/ duration" stays put as it ticks.
            let [now, total] = [mmss(pos), format!(" / {}", mmss(dur))].map(|s| paint.layout_no_wrap(s, FontId::proportional(12.0), Color32::WHITE));
            // (As wide as the duration could be in the widest digit: digits are not all one width in this font.)
            let slot = ('0'..='9').map(|d| paint.layout_no_wrap(mmss(dur.max(pos)).chars().map(|ch| if ch.is_ascii_digit() { d } else { ch }).collect(), FontId::proportional(12.0), Color32::WHITE).size().x).fold(0.0, f32::max);
            let (x, y) = (bar.left() + 44.0, bar.center().y - now.size().y / 2.0);
            let track = Rect::from_min_max(pos2(x + slot + total.size().x + 12.0, bar.center().y - 2.0), pos2(bar.right() - 44.0, bar.center().y + 2.0));
            paint.galley(pos2(x + slot - now.size().x, y), now, Color32::PLACEHOLDER);
            paint.galley(pos2(x + slot, y), total, Color32::PLACEHOLDER);
            if track.width() > 20.0 {
                let at = track.left() + track.width() * if dur > 0.0 { (pos / dur).clamp(0.0, 1.0) as f32 } else { 0.0 };
                paint.rect_filled(track, 2.0, Color32::from_white_alpha(70));
                paint.rect_filled(track.with_max_x(at), 2.0, c(ACCENT));
                let seek = ui.interact(track.expand2(Vec2::new(6.0, 12.0)), egui::Id::unique(("video", "seek")), Sense::click_and_drag()).on_hover_cursor(egui::CursorIcon::PointingHand);
                paint.circle_filled(pos2(at, track.center().y), if seek.has_focus() { 8.0 } else { 6.0 }, Color32::WHITE);
                if (seek.is_pointer_button_down_on() || seek.dragged()) && dur > 0.0 && let Some(pt) = seek.interact_pointer_pos() {
                    seek.request_focus();
                    p.seek(((pt.x - track.left()) / track.width()).clamp(0.0, 1.0) as f64 * dur);
                    ui.ctx().data_mut(|d| d.insert_temp(poke, t())); ui.ctx().request_repaint();
                }
                // Once picked, the scrubber steps a frame at a time with the arrow keys (which then do not move focus).
                if seek.has_focus() {
                    ui.memory_mut(|m| m.set_focus_lock_filter(seek.id, egui::EventFilter { horizontal_arrows: true, ..Default::default() }));
                    let by = ui.input_mut(|i| i.count_and_consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight) as isize - i.count_and_consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft) as isize);
                    if by != 0 { p.pause(); p.step(by); ui.ctx().data_mut(|d| d.insert_temp(poke, t())); ui.ctx().request_repaint(); }
                }
            }
        }
        if toggle {
            if playing { p.pause(); } else { if dur > 0.0 && pos >= dur - 0.05 { p.seek(0.0); } p.play(); }
            ui.ctx().request_repaint();
        }
    }
}
