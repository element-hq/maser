//! Images, video thumbnails, maps, avatars and the lightbox.

use super::*;

/// Animated images: each one's frames (a texture and when it ends, in seconds from the start; none:
/// not animated, or not here yet), those to ask the SDK for, and whether they play without being
/// pointed at (the setting).
#[derive(Default)]
struct Anims {
    known: HashMap<String, Vec<(egui::TextureHandle, f64)>>,
    wants: Vec<(String, MediaSource, u32)>,
    always: bool,
}

thread_local! { static ANIMS: std::cell::RefCell<Anims> = Default::default(); }

pub(crate) fn anim_always(on: bool) {
    ANIMS.with_borrow_mut(|a| a.always = on);
}
pub(crate) fn anim_wants() -> Vec<(String, MediaSource, u32)> {
    ANIMS.with_borrow_mut(|a| std::mem::take(&mut a.wants))
}
pub(crate) fn anim_set(key: String, frames: Vec<(egui::TextureHandle, f64)>) {
    ANIMS.with_borrow_mut(|a| {
        a.known.insert(key, frames);
    });
}

/// The frame to show now of the animated image `key`, while it plays: pointed at (in `rect`), or
/// always (the setting, or `play`). One not here yet is asked for, once (from `source`, to fit
/// `max` pixels a side).
pub(crate) fn anim_frame(
    ui: &egui::Ui,
    key: &str,
    source: Option<&MediaSource>,
    max: u32,
    rect: Rect,
    play: bool,
) -> Option<egui::TextureId> {
    ANIMS.with_borrow_mut(|a| {
        if !(play || a.always || ui.rect_contains_pointer(rect)) {
            return None;
        }
        let Some(frames) = a.known.get(key) else {
            if let Some(s) = source {
                a.known.insert(key.to_owned(), vec![]);
                a.wants.push((key.to_owned(), s.clone(), max));
            }
            return None;
        };
        let t = ui.input(|i| i.time) % frames.last()?.1;
        let (tex, end) = frames.iter().find(|f| t < f.1)?;
        ui.ctx()
            .request_repaint_after(Duration::from_secs_f64((end - t).max(0.01)));
        Some(tex.id())
    })
}

/// "geo:lat,lon;u=35" -> (lat, lon).
pub(crate) fn geo(uri: &str) -> Option<(f64, f64)> {
    let (lat, lon) = uri
        .strip_prefix("geo:")?
        .split(';')
        .next()?
        .split_once(',')?;
    Some((lat.trim().parse().ok()?, lon.trim().parse().ok()?))
}

/// One tile source for every map; tiles are cached on disk per OSM's policy.
pub(crate) fn tiles(ctx: &egui::Context) -> walkers::HttpTiles {
    let opts = walkers::HttpOptions {
        cache: Some(data_dir().join("tiles")),
        user_agent: Some(walkers::HeaderValue::from_static(
            "maser/0.1 (https://github.com/element-hq/maser)",
        )),
        ..Default::default()
    };
    walkers::HttpTiles::with_options(walkers::sources::OpenStreetMap, opts, ctx.clone())
}

/// A marker at `at`: accent for a static or live point, grey once a share has ended.
/// Decode a local image with its EXIF orientation applied (phone photos are stored rotated).
pub(crate) fn load_image(path: &std::path::Path) -> Option<image::DynamicImage> {
    use image::ImageDecoder;
    let mut dec = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let o = dec.orientation().ok();
    let mut img = image::DynamicImage::from_decoder(dec).ok()?;
    if let Some(o) = o {
        img.apply_orientation(o);
    }
    Some(img)
}

/// A byte count for people: "812 B", "34 KB", "1.2 MB".
pub(crate) fn human_size(bytes: u64) -> String {
    let b = bytes as f64;
    match bytes {
        0..1024 => tf!("{bytes} B", bytes),
        1024..1_048_576 => tf!("{0} KB", 0 = format!("{:.0}", b / 1024.0)),
        1_048_576..1_073_741_824 => tf!("{0} MB", 0 = format!("{:.1}", b / 1_048_576.0)),
        _ => tf!("{0} GB", 0 = format!("{:.1}", b / 1_073_741_824.0)),
    }
}

/// A 2 px bar along the bottom of `rect` for something `frac` (0 to 1) done. `radius`: a card's
/// rounded corners (the bar sits within its 1 px border and follows them); 0 for an image.
pub(crate) fn progress(ui: &egui::Ui, rect: Rect, radius: f32, frac: f32) {
    let rect = if radius > 0.0 { rect.shrink(1.0) } else { rect };
    let done = Rect::from_min_max(
        pos2(rect.left(), rect.bottom() - SPACE_0_5X),
        pos2(
            rect.left() + rect.width() * frac.clamp(0.0, 1.0),
            rect.bottom(),
        ),
    );
    ui.painter()
        .with_clip_rect(done.intersect(ui.clip_rect()))
        .rect_filled(rect, (radius - 1.0).max(0.0), c(ACCENT));
}

/// How many pixels a point a PNG says it was made at (its pHYs chunk: a retina screenshot's says
/// 144 dpi, 5669 pixels a metre), 1 where it does not say or it is no PNG.
fn png_scale(png: &[u8]) -> u32 {
    let at = png.windows(4).take(1 << 16).position(|w| w == b"pHYs");
    match at.and_then(|at| png.get(at + 4..at + 13)) {
        // (Pixels a metre across, and down, then the unit: 1 is the metre.)
        Some(&[a, b, c, d, _, _, _, _, 1]) => (u32::from_be_bytes([a, b, c, d]) as f32 / 2834.6)
            .round()
            .clamp(1.0, 4.0) as u32,
        _ => 1,
    }
}

#[test]
fn png_scale_reads_phys() {
    let phys = |ppm: u32| {
        [
            b"pHYs".as_slice(),
            &ppm.to_be_bytes(),
            &ppm.to_be_bytes(),
            &[1],
        ]
        .concat()
    };
    assert_eq!(png_scale(&phys(5669)), 2);
    assert_eq!(png_scale(&phys(2835)), 1);
    assert_eq!(png_scale(b"no such chunk"), 1);
}

/// Image info plus a JPEG thumbnail and blurhash for an outgoing image; None if it isn't a
/// decodable image.
pub(crate) fn thumbnail(
    path: &std::path::Path,
) -> Option<(
    matrix_sdk::attachment::BaseImageInfo,
    matrix_sdk::attachment::Thumbnail,
)> {
    use matrix_sdk::attachment::{BaseImageInfo, Thumbnail};
    let img = load_image(path)?;
    let size = std::fs::metadata(path).ok().map(|m| m.len());
    // (Its size as sent is in points: a retina screenshot's is half its pixels.)
    let scale = std::fs::read(path).map_or(1, |b| png_scale(&b));
    let (w, h) = (img.width() / scale, img.height() / scale);
    let t = if w > 800 || h > 800 {
        img.thumbnail(800, 800)
    } else {
        img
    };
    let rgba = t.to_rgba8();
    let blurhash = blurhash::encode(4, 3, rgba.width(), rgba.height(), &rgba).ok();
    let mut data = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(rgba)
        .to_rgb8()
        .write_to(&mut data, image::ImageFormat::Jpeg)
        .ok()?;
    let data = data.into_inner();
    let u = |n: u64| matrix_sdk::ruma::UInt::try_from(n).ok();
    Some((
        BaseImageInfo {
            height: u(h.into()),
            width: u(w.into()),
            size: size.and_then(u),
            blurhash,
            is_animated: None,
        },
        Thumbnail {
            size: u(data.len() as u64)?,
            height: u(t.height().into())?,
            width: u(t.width().into())?,
            data,
            content_type: mime::IMAGE_JPEG,
        },
    ))
}

/// A video's poster frame and details for sending it. ponytail: asks Quick Look (`qlmanage`)
/// for the frame and Spotlight (`mdls`) for size and length, so macOS only (None elsewhere:
/// the video then goes without a thumbnail); decode a frame ourselves to cover other platforms.
pub(crate) fn video_thumbnail(
    path: &std::path::Path,
) -> Option<(
    matrix_sdk::attachment::BaseVideoInfo,
    matrix_sdk::attachment::Thumbnail,
)> {
    use std::process::Command;
    let dir = std::env::temp_dir()
        .join("maser")
        .join(format!("poster-{}", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    // Videos only, and not for ever: Quick Look can hang on other files (it did on a .zip, and the
    // preview waits on this).
    if mime_guess2::from_path(path).first()?.type_() != mime::VIDEO {
        return None;
    }
    let mut ql = Command::new("qlmanage")
        .args(["-t", "-s", "800", "-o"])
        .arg(&dir)
        .arg(path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let began = std::time::Instant::now();
    while ql.try_wait().ok()?.is_none() {
        if began.elapsed() > Duration::from_secs(5) {
            let _ = ql.kill();
            let _ = ql.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let png = dir.join(format!("{}.png", path.file_name()?.to_string_lossy()));
    let poster = thumbnail(&png);
    let _ = std::fs::remove_file(&png);
    let (image, thumb) = poster?;
    let md = |key: &str| {
        Command::new("mdls")
            .args(["-raw", "-name", key])
            .arg(path)
            .output()
            .ok()
            .and_then(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .trim()
                    .parse::<f64>()
                    .ok()
            })
    };
    let u = |n: f64| matrix_sdk::ruma::UInt::try_from(n as u64).ok();
    let info = matrix_sdk::attachment::BaseVideoInfo {
        duration: md("kMDItemDurationSeconds").map(Duration::from_secs_f64),
        // Spotlight may not know the file (yet): the poster has the right shape at least.
        width: md("kMDItemPixelWidth").and_then(u).or(image.width),
        height: md("kMDItemPixelHeight").and_then(u).or(image.height),
        size: std::fs::metadata(path).ok().and_then(|m| u(m.len() as f64)),
        blurhash: image.blurhash,
    };
    Some((info, thumb))
}

pub(crate) fn pin(p: &egui::Painter, at: egui::Pos2, live: Option<bool>) {
    let fill = if live == Some(false) {
        c(TEXT_SECONDARY)
    } else {
        c(ACCENT)
    };
    p.circle(at, 9.0, fill, Stroke::new(2.0, Color32::WHITE));
    p.circle_filled(at, 3.0, Color32::WHITE);
}

/// OSM's attribution, bottom-right of a map.
pub(crate) fn credit(p: &egui::Painter, rect: Rect) {
    let galley = p.layout_no_wrap(
        "© OpenStreetMap".to_owned(),
        FontId::proportional(FONT_SIZE_BODY_XS),
        Color32::from_gray(60),
    );
    let r = Rect::from_min_max(
        rect.right_bottom() - galley.size() - Vec2::new(SPACE_1_5X, SPACE_0_5X),
        rect.right_bottom(),
    );
    p.rect_filled(r, 0.0, Color32::from_white_alpha(200));
    p.galley(r.min + Vec2::new(3.0, 1.0), galley, Color32::PLACEHOLDER);
}

/// A pasted image as a PNG in the temp dir (a folder to itself, so that it has a plain name).
pub(crate) fn save_pasted(img: &egui::ColorImage) -> Option<std::path::PathBuf> {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let dir = std::env::temp_dir().join("maser").join(format!(
        "paste-{}-{}",
        std::process::id(),
        N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("image.png");
    image::RgbaImage::from_raw(
        img.width() as u32,
        img.height() as u32,
        img.as_raw().to_vec(),
    )?
    .save(&path)
    .ok()?;
    Some(path)
}

impl Maser {
    /// Preview a file before sending: decodes images for the thumbnail (synchronously; local
    /// files).
    pub(crate) fn upload(&mut self, _id: OwnedRoomId, path: std::path::PathBuf) {
        // ponytail: decodes (or, for a video, asks Quick Look for a frame) on the UI thread; move
        // to a task if big files stall a frame.
        let preview = load_image(&path)
            .or_else(|| image::load_from_memory(&video_thumbnail(&path)?.1.data).ok());
        if let Some(img) = preview {
            // (`thumbnail` would scale a small one up to this.)
            let rgba = if img.width() > 1600 || img.height() > 1200 {
                img.thumbnail(1600, 1200)
            } else {
                img
            }
            .to_rgba8();
            self.images.insert(
                format!("u:{}", path.display()),
                Arc::new(Image::from_rgba_unmultiplied(
                    [rgba.width() as usize, rgba.height() as usize],
                    &rgba,
                )),
            );
        }
        self.uploading = Some((path, String::new()));
        self.to_thread = self.in_thread;
    }

    /// The file about to be sent: its preview (an image, or a video's poster frame; at most
    /// 800x600) or failing that its name, over a caption and Cancel / Send.
    pub(crate) fn upload_modal(&mut self, ctx: &egui::Context) {
        let Some((path, mut caption)) = self.uploading.clone() else {
            return;
        };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let tex = self.tex(ctx, &format!("u:{}", path.display()));
        let (mut send, mut cancel) = (false, false);
        let resp = dialog(egui::Id::unique("upload"), ctx).show(ctx, |ui| {
            let max = Vec2::new(800.0, 600.0)
                .min(ctx.content_rect().size() - Vec2::new(SPACE_16X, 180.0));
            match tex {
                Some((t, size)) => {
                    // Never scaled up.
                    let size = size * (max.x / size.x).min(max.y / size.y).min(1.0);
                    ui.set_width(size.x.max(320.0));
                    ui.vertical_centered(|ui| {
                        ui.add(egui::Image::from_texture((t, size)).corner_radius(4.0))
                    });
                }
                None => {
                    ui.set_width(NARROW);
                    ui.label(bold(&name).size(FONT_SIZE_HEADING_SM));
                }
            }
            ui.add_space(SPACE_2X);
            let edit = ui.add(
                TextEdit::singleline(&mut caption)
                    .margin(INPUT)
                    .hint_text(tf!("Caption for {name}…", name))
                    .desired_width(f32::INFINITY),
            );
            // The caption has the keyboard from the start (whatever had it before), and Enter in it
            // sends.
            let fresh = egui::Id::unique("upload focused");
            if !ui
                .ctx()
                .data(|d| d.get_temp::<bool>(fresh).unwrap_or(false))
            {
                ui.ctx().data_mut(|d| d.insert_temp(fresh, true));
                edit.request_focus();
            }
            send |= (edit.has_focus() || edit.lost_focus())
                && ui.input(|i| i.key_pressed(egui::Key::Enter));
            buttons(ui, |ui| {
                send |= ui.add(action(tr("Send"), Act::Primary)).clicked();
                cancel |= ui.add(action(tr("Cancel"), Act::Secondary)).clicked();
                // With a thread open: which of the two it goes to (where it was picked from or
                // dropped).
                if self.thread.is_some() {
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.label(
                            RichText::new(if self.to_thread {
                                tr("To the thread")
                            } else {
                                tr("To the room")
                            })
                            .size(FONT_SIZE_BODY_SM)
                            .color(c(TEXT_SECONDARY)),
                        )
                    });
                }
            });
        });
        self.uploading = if cancel || resp.should_close() {
            None
        } else {
            Some((path, caption))
        };
        if send {
            self.send_upload();
        }
        if self.uploading.is_none() {
            ctx.data_mut(|d| d.remove_temp::<bool>(egui::Id::unique("upload focused")));
            // Not sent either: typing goes on in the composer it was for (the caption had the
            // keyboard).
            self.within(self.to_thread, |m| m.focus_composer = true);
        }
    }

    /// Open the location picker at a fallback point; it jumps to the device's fix when one arrives.
    pub(crate) fn pick(&mut self, lat: f64, lon: f64) {
        let geo = self.geo.get_or_insert_with(geo::Geo::start);
        let (lat, lon) = geo.get().unwrap_or((lat, lon));
        self.map_mem = walkers::MapMemory::default();
        let _ = self.map_mem.set_zoom(15.0);
        self.lightbox = Some(Lightbox::Pick(lat, lon));
        self.to_thread = self.in_thread;
    }

    pub(crate) fn send_upload(&mut self) {
        if let (Some(id), Some((path, caption))) = (self.selected.clone(), self.uploading.take()) {
            // Into the thread it was picked from (dropped if that has been closed since).
            self.within(self.to_thread, |m| {
                m.rescroll = 3;
                m.focus_composer = true;
                m.send(Cmd::Attach(id, path, caption));
            });
        }
    }

    pub(crate) fn tex(
        &mut self,
        ctx: &egui::Context,
        key: &str,
    ) -> Option<(egui::TextureId, Vec2)> {
        if let Some(t) = self.textures.get(key) {
            return Some((t.id(), t.size_vec2()));
        }
        let img = self.images.get(key)?.clone();
        let t = ctx.load_texture(key, (*img).clone(), MIPPED);
        let out = (t.id(), t.size_vec2());
        self.textures.insert(key.to_owned(), t);
        Some(out)
    }

    /// Open the viewer on an original, fetching it if needed.
    pub(crate) fn open_lightbox(&mut self, key: &str, source: MediaSource, (w, h): (u32, u32)) {
        self.lightbox = Some(Lightbox::Image(key.to_owned(), w, h));
        if !self.images.contains_key(&format!("f:{key}")) {
            self.send(Cmd::Fetch(key.to_owned(), source));
        }
    }

    /// An image or video in small (`h` high, at most three times as wide), for where it is quoted:
    /// its thumbnail, or a blank until that loads.
    pub(crate) fn thumb(&mut self, ui: &mut egui::Ui, m: &Media, h: f32) {
        let tex = self.tex(ui.ctx(), &format!("t:{}", m.key));
        let aspect = match tex {
            Some((_, s)) if s.y > 0.0 => s.x / s.y,
            _ if m.w > 0 && m.h > 0 => m.w as f32 / m.h as f32,
            _ => 4.0 / 3.0,
        };
        let (rect, _) = ui.allocate_exact_size(
            Vec2::new((h * aspect).clamp(h / 3.0, h * 3.0), h),
            Sense::hover(),
        );
        match tex {
            // (Cropped to the box where the clamp bit.)
            Some((t, s)) => {
                let k = (rect.width() / s.x).max(rect.height() / s.y);
                let (u, v) = (rect.width() / (s.x * k), rect.height() / (s.y * k));
                egui::Image::from_texture((t, rect.size()))
                    .uv(Rect::from_min_max(
                        pos2(0.5 - u / 2.0, 0.5 - v / 2.0),
                        pos2(0.5 + u / 2.0, 0.5 + v / 2.0),
                    ))
                    .corner_radius(4)
                    .paint_at(ui, rect);
            }
            None => {
                ui.painter().rect_filled(rect, 4.0, veil(16));
            }
        }
    }

    /// Thumbnail (or blurhash, or grey) fitted into 800x600 and the column; click opens the viewer.
    /// Returns where it was drawn.
    pub(crate) fn media(&mut self, ui: &mut egui::Ui, m: &Media) -> Rect {
        // The size an event gives is in points, as other clients draw it (and as those that know
        // a retina screenshot's scale send it: half its pixels, as `thumbnail` does).
        // ponytail: a retina screenshot from a client that sends its pixel size is twice as big.
        let (w, h) = if m.w > 0 && m.h > 0 {
            (m.w as f32, m.h as f32)
        } else {
            (800.0, 600.0)
        };
        let s = (800.0 / w)
            .min(600.0 / h)
            .min(ui.available_width() / w)
            .min(1.0);
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w * s, h * s), Sense::click());
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        let thumb = self.tex(ui.ctx(), &format!("t:{}", m.key));
        let tex = thumb.or_else(|| {
            let hash = m.blurhash.as_ref()?;
            let key = format!("b:{hash}");
            if !self.images.contains_key(&key) {
                let px = blurhash::decode(hash, 32, 32, 1.0).ok()?;
                self.images.insert(
                    key.clone(),
                    Arc::new(Image::from_rgba_unmultiplied([32, 32], &px)),
                );
            }
            self.tex(ui.ctx(), &key)
        });
        // An animated one plays (pointed at, or always: the setting); still, it says what it is.
        let gif = m.mime == "image/gif";
        let anim = if gif {
            anim_frame(ui, &m.key, Some(&m.source), 800, rect, false)
        } else {
            None
        };
        match tex {
            _ if anim.is_some() => {
                ui.painter().image(anim.unwrap(), rect, uv, Color32::WHITE);
            }
            // The thumbnail keeps its own aspect inside the box (info can be wrong or missing).
            Some((t, size)) if thumb.is_some() => {
                let k = (rect.width() / size.x).min(rect.height() / size.y);
                ui.painter().image(
                    t,
                    Rect::from_center_size(rect.center(), size * k),
                    uv,
                    Color32::WHITE,
                );
            }
            Some((t, _)) => {
                ui.painter().image(t, rect, uv, Color32::WHITE);
            }
            None => {
                ui.painter().rect_filled(rect, 4.0, veil(16));
            }
        }
        if gif && anim.is_none() {
            let g = ui.painter().layout_no_wrap(
                "GIF".to_owned(),
                FontId::new(FONT_SIZE_BODY_XS, bold_family()),
                Color32::WHITE,
            );
            let tag = Rect::from_min_size(
                rect.left_bottom() + Vec2::new(8.0, -8.0 - g.size().y - SPACE_1X),
                g.size() + Vec2::new(10.0, SPACE_1X),
            );
            ui.painter()
                .rect_filled(tag, 4.0, Color32::from_black_alpha(160));
            ui.painter().galley(
                tag.min + Vec2::new(5.0, SPACE_0_5X),
                g,
                Color32::PLACEHOLDER,
            );
        }
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        // The video playing here takes over its thumbnail (and its clicks).
        if let Some(&p) = self.downloads.get(&m.key) {
            progress(ui, rect, 0.0, p);
        }
        if m.video && self.video.as_ref().is_some_and(|v| v.key == m.key) {
            self.video_view(ui, rect, &resp);
            return rect;
        }
        // (Its play button shows while pointed at; the real controls need the video, which is not
        // fetched for a hover.)
        if m.video && ui.rect_contains_pointer(rect) {
            let play = self.icon(ui.ctx(), "play");
            ui.painter()
                .circle_filled(rect.center(), 24.0, Color32::from_black_alpha(160));
            egui::Image::from_texture((play, Vec2::splat(SPACE_12X))).paint_at(
                ui,
                Rect::from_center_size(rect.center(), Vec2::splat(SPACE_7X)),
            );
        }
        if resp.clicked() {
            if m.video {
                self.play_video(m, false);
            } else {
                self.open_lightbox(&m.key, m.source.clone(), (m.w, m.h));
            }
        }
        rect
    }

    /// A file (or audio) attachment: icon, name, type and size, and a download button. Clicking
    /// the card itself opens the file with the OS.
    /// Returns where it was drawn.
    pub(crate) fn file_card(&mut self, ui: &mut egui::Ui, m: &Media) -> Rect {
        let (rect, resp) = ui.allocate_exact_size(
            Vec2::new(ui.available_width().min(360.0), 56.0),
            Sense::click(),
        );
        ui.painter().rect(
            rect,
            8.0,
            c(if resp.hovered() { SELECTED } else { BG_SUBTLE }),
            Stroke::new(1.0, c(BORDER)),
            egui::StrokeKind::Inside,
        );
        let icon = self.icon(ui.ctx(), "document");
        let badge = pos2(rect.left() + SPACE_7X, rect.center().y);
        ui.painter().circle_filled(badge, 18.0, c(BORDER));
        egui::Image::from_texture((icon, Vec2::splat(SPACE_12X)))
            .tint(c(TEXT_PRIMARY))
            .paint_at(ui, Rect::from_center_size(badge, Vec2::splat(SPACE_5X)));
        // Name over "TYPE · size", truncated to the space left of the download button.
        let kind = std::path::Path::new(&m.name)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_uppercase)
            .or_else(|| Some(m.mime.clone()).filter(|s| !s.is_empty()))
            .unwrap_or_else(|| tr("File").to_owned());
        let detail = if m.size > 0 {
            format!("{kind} · {}", human_size(m.size))
        } else {
            kind
        };
        let text = Rect::from_min_max(
            pos2(rect.left() + SPACE_14X, rect.top() + 9.0),
            pos2(rect.right() - SPACE_12X, rect.bottom() - 9.0),
        );
        let mut col = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(text)
                .layout(Layout::top_down(Align::Min)),
        );
        col.spacing_mut().item_spacing.y = SPACE_0_5X;
        col.add(
            Label::new(RichText::new(&m.name).size(FONT_SIZE_BODY_SM))
                .truncate()
                .selectable(false),
        );
        col.add(
            Label::new(
                RichText::new(detail)
                    .size(FONT_SIZE_BODY_SM)
                    .color(c(TEXT_SECONDARY)),
            )
            .truncate()
            .selectable(false),
        );
        let mut right = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_center_size(
            pos2(rect.right() - 26.0, rect.center().y),
            Vec2::splat(SPACE_8X),
        )));
        if self
            .icon_button(&mut right, "download")
            .on_hover_text(tr("Download"))
            .clicked()
        {
            self.download(m);
        } else if resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            self.send(Cmd::OpenExternal(m.source.clone(), m.name.clone()));
        }
        if let Some(&p) = self.downloads.get(&m.key) {
            progress(ui, rect, 8.0, p);
        }
        rect
    }

    /// A fixed, non-interactive map around the point with a marker and a live/ended badge; click
    /// opens the map lightbox on this item (which re-reads the item, so live updates show).
    pub(crate) fn map_thumb(&mut self, ui: &mut egui::Ui, l: &Loc, id: &str) -> Rect {
        let size = Vec2::new(ui.available_width().min(320.0), 180.0);
        let pos = walkers::lat_lon(l.lat, l.lon);
        let tiles = self.tiles.get_or_insert_with(|| tiles(ui.ctx()));
        let mut mem = walkers::MapMemory::default();
        let _ = mem.set_zoom(15.0);
        let shown = ui.allocate_ui(size, |ui| {
            {
                walkers::Map::new(Some(tiles), &mut mem, pos)
                    .zoom_gesture(false)
                    .panning(false)
                    .double_click_to_zoom(false)
                    .double_click_to_zoom_out(false)
                    .show(ui, |ui, r, proj, _| {
                        let p = ui.painter();
                        pin(p, proj.project(pos).to_pos2(), l.live);
                        credit(p, r.rect);
                        if let Some(live) = l.live {
                            let (text, fill) = if live {
                                (tr("LIVE"), c(ACCENT))
                            } else {
                                (tr("ENDED"), c(TEXT_SECONDARY))
                            };
                            let galley = p.layout_no_wrap(
                                text.to_owned(),
                                FontId::new(FONT_SIZE_BODY_XS, bold_family()),
                                Color32::WHITE,
                            );
                            let b = Rect::from_min_size(
                                r.rect.min + Vec2::splat(SPACE_2X),
                                galley.size() + Vec2::new(10.0, SPACE_1X),
                            );
                            p.rect_filled(b, 4.0, fill);
                            p.galley(
                                b.min + Vec2::new(5.0, SPACE_0_5X),
                                galley,
                                Color32::PLACEHOLDER,
                            );
                        }
                        if r.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        r.clicked()
                    })
                    .inner
            }
        });
        if shown.inner {
            self.map_mem = walkers::MapMemory::default();
            let _ = self.map_mem.set_zoom(15.0);
            self.lightbox = Some(Lightbox::Map(id.to_owned()));
        }
        shown.response.rect
    }

    /// Full-window viewer: the original if loaded, else the thumbnail plus a spinner. Esc or a
    /// click beside it closes.
    pub(crate) fn lightbox(&mut self, ctx: &egui::Context) {
        // Picker: follow the device fix until the user drags the map (then it is detached).
        if let Some(Lightbox::Pick(lat, lon)) = &mut self.lightbox
            && self.map_mem.detached().is_none()
        {
            if let Some((a, o)) = self.geo.as_ref().and_then(|g| g.get()) {
                (*lat, *lon) = (a, o);
            } else {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        }
        let Some(lb) = self.lightbox.clone() else {
            return;
        };
        // Image: the original if loaded, else the thumbnail plus a spinner. Map: a pannable map
        // that follows the point, so a live share keeps moving while it is open.
        let (full, tex, loc) = match &lb {
            Lightbox::Image(key, w, h) => {
                let full = self.tex(ctx, &format!("f:{key}"));
                // Until the original is here, the thumbnail at the original's size (as fetched:
                // 4096 at most), so nothing changes size when it arrives. (A size
                // the event does not give: the thumbnail's own.)
                let size = (*w > 0 && *h > 0)
                    .then(|| Vec2::new(*w as f32, *h as f32))
                    .map(|s| s * (4096.0 / s.x).min(4096.0 / s.y).min(1.0));
                (
                    full,
                    full.or_else(|| {
                        self.tex(ctx, &format!("t:{key}"))
                            .map(|(t, own)| (t, size.unwrap_or(own)))
                    }),
                    None,
                )
            }
            Lightbox::Map(id) => (
                None,
                None,
                self.items.iter().find(|i| i.id == *id).and_then(|i| {
                    if let Kind::Msg { loc, .. } = &i.kind {
                        loc.clone()
                    } else {
                        None
                    }
                }),
            ),
            Lightbox::Pick(lat, lon) => (
                None,
                None,
                Some(Loc {
                    lat: *lat,
                    lon: *lon,
                    live: None,
                }),
            ),
        };
        let pick = matches!(lb, Lightbox::Pick(..));
        let screen = ctx.content_rect();
        let clicked = egui::Area::new(egui::Id::new("lightbox"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click_and_drag());
                ui.painter()
                    .rect_filled(rect, 0.0, Color32::from_black_alpha(235));
                let mut zoomed = false;
                let inner = rect.shrink(SPACE_6X);
                let inner = if pick {
                    Rect::from_min_max(inner.min, pos2(inner.max.x, inner.max.y - SPACE_14X))
                } else {
                    inner
                };
                if let Some((t, size)) = tex {
                    let s = (inner.width() / size.x)
                        .min(inner.height() / size.y)
                        // never beyond natural size (one image pixel per point, as browsers do)
                        .min(1.0);
                    // Zoom (times the fitted size) and pan, per image: a click on it zooms in to
                    // its pixels (twice, for a small one) and back, the wheel
                    // or a pinch zooms about the pointer, a drag pans.
                    let id = egui::Id::unique("lightbox zoom");
                    let key = if let Lightbox::Image(key, ..) = &lb {
                        key.clone()
                    } else {
                        String::new()
                    };
                    let (mut z, mut off) = ui
                        .data(|d| d.get_temp::<(String, f32, Vec2)>(id))
                        .filter(|v| v.0 == key)
                        .map_or((1.0, Vec2::ZERO), |v| (v.1, v.2));
                    let at = ui
                        .input(|i| i.pointer.latest_pos())
                        .unwrap_or(inner.center());
                    let on = egui::Rect::from_center_size(inner.center() + off, size * s * z)
                        .contains(at);
                    let to = if resp.clicked() && on {
                        zoomed = true;
                        if z > 1.0 {
                            1.0
                        } else if s < 0.8 {
                            1.0 / s
                        } else {
                            2.0
                        }
                    } else {
                        (z * ui.input(|i| i.zoom_delta() * (i.smooth_scroll_delta.y * 0.005).exp()))
                            .clamp(1.0, (4.0 / s).max(8.0))
                    };
                    // (What is under the pointer stays under it.)
                    off += (at - (inner.center() + off)) * (1.0 - to / z);
                    z = to;
                    if resp.dragged() {
                        off += resp.drag_delta();
                    }
                    let lim = size * s * z / 2.0;
                    off = if z > 1.0 {
                        off.clamp(-lim, lim)
                    } else {
                        Vec2::ZERO
                    };
                    ui.data_mut(|d| d.insert_temp(id, (key, z, off)));
                    if z > 1.0 {
                        ui.ctx().set_cursor_icon(if resp.dragged() {
                            egui::CursorIcon::Grabbing
                        } else {
                            egui::CursorIcon::Grab
                        });
                    }
                    let r = egui::Rect::from_center_size(inner.center() + off, size * s * z);
                    // (An animated one plays here whatever the setting. ponytail: from the
                    // timeline's frames, 800 pixels a side at most.)
                    let t = if let Lightbox::Image(key, ..) = &lb {
                        anim_frame(ui, key, None, 800, r, true).unwrap_or(t)
                    } else {
                        t
                    };
                    ui.painter().image(
                        t,
                        r,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                    if let Lightbox::Image(key, ..) = &lb
                        && let Some(&p) = self.downloads.get(key)
                    {
                        progress(ui, r, 0.0, p);
                    }
                }
                if let Some(l) = &loc {
                    let pos = walkers::lat_lon(l.lat, l.lon);
                    let tiles = self.tiles.get_or_insert_with(|| tiles(ui.ctx()));
                    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                        walkers::Map::new(Some(tiles), &mut self.map_mem, pos).show(
                            ui,
                            |ui, r, proj, _| {
                                // Picking: the pin sits at the centre and the map moves under it.
                                pin(
                                    ui.painter(),
                                    if pick {
                                        r.rect.center()
                                    } else {
                                        proj.project(pos).to_pos2()
                                    },
                                    l.live,
                                );
                                credit(ui.painter(), r.rect);
                            },
                        );
                    });
                    if pick {
                        let b = ui.put(
                            Rect::from_center_size(
                                pos2(inner.center().x, inner.max.y + SPACE_7X),
                                Vec2::new(180.0, SPACE_8X),
                            ),
                            egui::Button::new(
                                RichText::new(tr("Share this location")).color(Color32::WHITE),
                            )
                            .fill(c(ACCENT)),
                        );
                        if b.clicked()
                            && let Some(id) = self.selected.clone()
                        {
                            let at = self.map_mem.detached().unwrap_or(pos);
                            self.within(self.to_thread, |m| {
                                m.send(Cmd::Location(id, at.y(), at.x()))
                            });
                            self.lightbox = None;
                        }
                    }
                } else if matches!(lb, Lightbox::Image(..)) && full.is_none() {
                    ui.put(
                        egui::Rect::from_center_size(inner.center(), Vec2::splat(SPACE_8X)),
                        egui::Spinner::new(),
                    );
                }
                // Close, in the corner (a map takes every click on it, so clicking away is not
                // enough).
                let close = ui
                    .scope_builder(
                        egui::UiBuilder::new().max_rect(Rect::from_min_size(
                            rect.right_top() + Vec2::new(-44.0, SPACE_3X),
                            Vec2::splat(SPACE_8X),
                        )),
                        |ui| {
                            self.icon_button(ui, "close")
                                .on_hover_text(tr("Close (Esc)"))
                                .clicked()
                        },
                    )
                    .inner;
                close || (resp.clicked() && !zoomed)
            })
            .inner;
        if clicked || ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.lightbox = None;
            ctx.data_mut(|d| {
                d.remove_temp::<(String, f32, Vec2)>(egui::Id::unique("lightbox zoom"))
            });
        }
    }

    /// A Compound avatar: the thumbnail if we have it, else the initial on a decorative colour.
    pub(crate) fn avatar(
        &mut self,
        ui: &mut egui::Ui,
        uri: Option<&OwnedMxcUri>,
        id: &str,
        name: &str,
        size: f32,
    ) -> egui::Response {
        // (For the pointer only: what it is on, or beside, is the stop for Tab.)
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::CLICK);
        let tex = uri
            .and_then(|u| self.tex(ui.ctx(), u.as_str()))
            .map(|t| t.0);
        paint_avatar(ui.painter(), rect, tex, id, name);
        resp
    }

    /// A profile-sized avatar: the original once it is here (asked for once), the thumbnail until
    /// then.
    pub(crate) fn big_avatar(
        &mut self,
        ui: &mut egui::Ui,
        uri: Option<&OwnedMxcUri>,
        id: &str,
        name: &str,
        size: f32,
    ) -> egui::Response {
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
        match uri.and_then(|u| self.tex(ui.ctx(), &format!("f:{u}"))) {
            // Centre-cropped to a square, in a circle.
            Some((t, sz)) => {
                let s = sz.x.min(sz.y);
                egui::Image::from_texture((t, Vec2::splat(size)))
                    .uv(Rect::from_center_size(
                        pos2(0.5, 0.5),
                        Vec2::new(s / sz.x, s / sz.y),
                    ))
                    .corner_radius(size / 2.0)
                    .paint_at(ui, rect);
            }
            None => {
                let tex = uri
                    .and_then(|u| self.tex(ui.ctx(), u.as_str()))
                    .map(|t| t.0);
                paint_avatar(ui.painter(), rect, tex, id, name);
                let asked = egui::Id::unique("big avatar");
                if let Some(u) = uri
                    && ui.ctx().data(|d| d.get_temp::<String>(asked)).as_deref() != Some(u.as_str())
                {
                    ui.ctx().data_mut(|d| d.insert_temp(asked, u.to_string()));
                    self.send(Cmd::Fetch(u.to_string(), MediaSource::Plain(u.clone())));
                }
            }
        }
        resp
    }

    pub(crate) fn member_avatar(&mut self, ui: &mut egui::Ui, m: &Member, size: f32) -> Rect {
        let resp = self
            .avatar(ui, m.avatar.as_ref(), &m.id, &m.name, size)
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.clicked() {
            self.panel = Panel::Member(m.clone());
        }
        resp.rect
    }

    /// What we know of someone's trust, asked for the first time it is wanted.
    pub(crate) fn trust_of(&mut self, id: &str) -> Option<Trust> {
        if !self.trust.contains_key(id)
            && let Ok(user) = id.parse()
        {
            self.trust.insert(id.to_owned(), None);
            self.send(Cmd::Trust(user));
        } else if !self.trust.contains_key(id)
            && let Ok(room) = id.parse()
        {
            self.trust.insert(id.to_owned(), None);
            self.send(Cmd::RoomTrust(room));
        }
        self.trust.get(id).cloned().flatten()
    }

    /// Compound's mark for it, centred on `at`: a red roundel while they have devices they have
    /// not verified, else a green rosette once we have verified them, else nothing.
    pub(crate) fn trust_mark(&mut self, ui: &egui::Ui, id: &str, at: egui::Pos2, size: f32) {
        let Some(t) = self.trust_of(id) else { return };
        let (name, colour) = if !t.unverified.is_empty() {
            ("error", CRITICAL)
        } else if t.verified {
            ("verified", ACCENT)
        } else {
            return;
        };
        let icon = self.icon(ui.ctx(), name);
        // On a disc of the background, so it reads over whatever it overlaps.
        ui.painter()
            .circle_filled(at, size / 2.0 + 1.0, ui.visuals().panel_fill);
        let rect = Rect::from_center_size(at, Vec2::splat(size));
        egui::Image::from_texture((icon, Vec2::splat(SPACE_12X)))
            .tint(c(colour))
            .paint_at(ui, rect);
        let (room, n) = (id.starts_with('!'), t.unverified.len());
        ui.interact(rect, ui.id().with(("trust", id)), Sense::hover())
            .on_hover_text(match (room, n) {
                (true, 0) => tr("Everyone in this room is verified").to_owned(),
                (false, 0) => tr("Verified").to_owned(),
                _ => i18n::devices(n, false) + if room { tr(" in this room") } else { "" },
            });
    }
}

/// The avatar itself: the (pre-rounded) texture, else the initial on a decorative colour.
pub(crate) fn paint_avatar(
    p: &egui::Painter,
    rect: Rect,
    tex: Option<egui::TextureId>,
    id: &str,
    name: &str,
) {
    let Some(tex) = tex else {
        let (bg, fg) = decorative(id);
        p.circle_filled(rect.center(), rect.width() / 2.0, c(bg));
        let initial = name
            .trim_start_matches(['@', '#', '!'])
            .chars()
            .next()
            .map(|ch| ch.to_uppercase().to_string())
            .unwrap_or_default();
        p.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            initial,
            FontId::new((rect.width() * 0.4).max(9.0), bold_family()),
            c(fg),
        );
        return;
    };
    p.image(
        tex,
        rect,
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        Color32::WHITE,
    );
}
