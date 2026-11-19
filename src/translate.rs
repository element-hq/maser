//! Machine translation of messages into the user's own language: an experiment, in the web build
//! and desktop builds with the `bergamot` feature. Bergamot translates (Mozilla's engine: on the
//! web as its own wasm module in a worker, fetched when first asked for by `web/translate.js`;
//! on the desktop linked in, `native` below; a model per pair of languages); whatlang says what
//! language a message is in. A message's button translates it; the room header's, everything
//! in view of the room for as long as it is on. Either guesses the language, or is told it.
// ponytail: whatlang, not CLD2/3 (C++, and no build of either for this wasm target): swap `detect`
// if short messages are guessed badly. Models are fetched afresh each page load (the browser's
// HTTP cache aside): keep them in the Cache API if that costs.

use super::*;

/// Is there an engine in this build?
pub(crate) const AVAILABLE: bool = cfg!(any(target_arch = "wasm32", feature = "bergamot"));

/// What the room header's button has asked for, in the rooms it is on in (`Persisted::translate`:
/// remembered): every message in view translated.
#[derive(Default)]
pub(crate) struct Auto {
    /// Messages in view this frame that are not translated.
    pub(crate) want: Vec<String>,
    /// Those looked at already (ours to read as they are, or sent off: not asked again).
    seen: HashSet<String>,
    /// What most of a room's foreign messages are in (`Maser::room_language`), for that room
    /// and that many items.
    most: Option<((Option<OwnedRoomId>, usize), Option<Language>)>,
    /// The room header's button's menu is open (the pointer is over the button, or the menu).
    menu: bool,
    /// A message's "Translate from" is open: its id, and where.
    pub(crate) pick: Option<(String, egui::Pos2)>,
}

/// The user's language, as the two letters the models are named by.
pub(crate) fn locale() -> String {
    crate::env::var("MASER_LOCALE")
        .ok()
        .or_else(sys_locale::get_locale)
        .and_then(|l| l.get(..2).map(str::to_lowercase))
        .unwrap_or_else(|| "en".into())
}

/// A language to translate from: the two letters its models are named by, and its name (in
/// English).
// ponytail: the names are English whatever our language; a table per language if that grates.
type Language = (String, &'static str);

/// The languages whatlang tells apart, as the models name them.
const LANGS: [(whatlang::Lang, &str); 47] = {
    use whatlang::Lang::*;
    [
        (Eng, "en"),
        (Fra, "fr"),
        (Deu, "de"),
        (Spa, "es"),
        (Ita, "it"),
        (Por, "pt"),
        (Nld, "nl"),
        (Pol, "pl"),
        (Rus, "ru"),
        (Ukr, "uk"),
        (Ces, "cs"),
        (Bul, "bg"),
        (Est, "et"),
        (Pes, "fa"),
        (Nob, "nb"),
        (Cmn, "zh"),
        (Ara, "ar"),
        (Hin, "hi"),
        (Jpn, "ja"),
        (Kor, "ko"),
        (Heb, "he"),
        (Ben, "bn"),
        (Dan, "da"),
        (Swe, "sv"),
        (Fin, "fi"),
        (Tur, "tr"),
        (Hun, "hu"),
        (Ell, "el"),
        (Bel, "be"),
        (Mar, "mr"),
        (Kan, "kn"),
        (Ron, "ro"),
        (Slv, "sl"),
        (Slk, "sk"),
        (Lit, "lt"),
        (Lav, "lv"),
        (Tam, "ta"),
        (Tel, "te"),
        (Mal, "ml"),
        (Guj, "gu"),
        (Vie, "vi"),
        (Urd, "ur"),
        (Tha, "th"),
        (Aze, "az"),
        (Ind, "id"),
        (Cat, "ca"),
        (Tgl, "tl"),
    ]
};

/// The languages to choose from, by name.
pub(crate) fn languages() -> Vec<Language> {
    let mut all: Vec<Language> = LANGS
        .iter()
        .map(|(lang, code)| ((*code).to_owned(), lang.eng_name()))
        .collect();
    all.sort_by_key(|l| l.1);
    all
}

/// The language of `text`, if whatlang is sure of it, it is a sentence, or `guess` will do.
fn detect(text: &str, guess: bool) -> Option<Language> {
    use whatlang::Lang::*;
    let info = whatlang::detect(text)?;
    // (Dutch is often taken for Afrikaans, which there is no model for: Dutch's does for both.)
    let lang = match info.lang() {
        Afr => Nld,
        lang => lang,
    };
    let code = LANGS
        .iter()
        .find(|l| l.0 == lang)
        .map_or(lang.code(), |l| l.1);
    // (whatlang is seldom "reliable" between close languages, Dutch and Afrikaans say, however
    // long the text: a sentence's best guess is taken too.)
    // ponytail: five words; a short English line taken for something else comes out as
    // nonsense marked "(translated)", which a click on the mark puts back.
    (guess || info.is_reliable() || text.split_whitespace().count() >= 5)
        .then(|| (code.to_owned(), lang.eng_name()))
}

/// Is `text` more like our language than `other` (the one a room is said to be in)? Between
/// two, whatlang can tell for a sentence, which among them all it often cannot.
// ponytail: five words, as `detect`: for fewer it is wrong too often ("merci beaucoup" is
// English to it), and those are left to `same` once translated.
fn ours(text: &str, local: &str, other: &str) -> bool {
    let of = |code: &str| LANGS.iter().find(|l| l.1 == code).map(|l| l.0);
    let (Some(local), Some(other)) = (of(local), of(other)) else {
        return false;
    };
    text.split_whitespace().count() >= 5
        && whatlang::Detector::with_allowlist(vec![local, other]).detect_lang(text) == Some(local)
}

/// Did translating change nothing but case and punctuation? (What was in our language already
/// comes back from the engine as it went.)
fn same(a: &str, b: &str) -> bool {
    let letters = |s: &str| {
        let kept = s.chars().filter(|c| c.is_alphanumeric());
        kept.flat_map(char::to_lowercase).collect::<String>()
    };
    letters(a) == letters(b)
}

#[test]
fn what_is_already_in_our_language_is_left() {
    assert!(ours("The build is failing on main again :(", "en", "fr"));
    assert!(!ours("je pense que c'est une bonne idée", "en", "fr"));
    assert!(!ours("merci beaucoup", "en", "fr"));
    assert!(same("see you tomorrow", "See You Tomorrow."));
    assert!(!same("à demain", "see you tomorrow"));
}

impl Maser {
    /// Translate a message (its button): from whatever language it is most like, or from that
    /// one (the menu's "Translate from").
    pub(crate) fn translate_one(&mut self, id: &str, from: Option<Language>) {
        self.translate(&[id.to_owned()], true, from);
    }

    /// Where the room header's button is on in the room that is open: the language its messages
    /// are taken to be in (its code; empty: whatever each is most like).
    pub(crate) fn translating_room(&self) -> Option<&String> {
        self.layout.translate.get(self.selected.as_ref()?.as_str())
    }

    /// The room header's button: translate what is in view of this room, and what comes into
    /// view (from `from`, as `translating_room` has it), or with `None` put it all back as it
    /// was written.
    pub(crate) fn translate_room(&mut self, from: Option<&str>) {
        let Some(room) = self.selected.as_ref().map(|r| r.to_string()) else {
            return;
        };
        match from {
            Some(from) => self.layout.translate.insert(room, from.to_owned()),
            None => self.layout.translate.remove(&room),
        };
        // (Turned off, or on from another language: as it was written, to start from.)
        for i in &self.items {
            self.translated.remove(&i.id);
        }
        self.auto.seen.clear();
    }

    /// What most of the room's messages that are not in our language are in, as far as loaded
    /// (worked out again when more are).
    pub(crate) fn room_language(&mut self) -> Option<Language> {
        let key = (self.selected.clone(), self.items.len());
        if self.auto.most.as_ref().is_none_or(|m| m.0 != key) {
            let local = locale();
            let mut count: HashMap<Language, usize> = HashMap::new();
            for i in &self.items {
                if let Kind::Msg { body, .. } = &i.kind
                    && let Some(lang) = detect(body, false).filter(|l| l.0 != local)
                {
                    *count.entry(lang).or_default() += 1;
                }
            }
            let most = count.into_iter().max_by_key(|c| c.1).map(|c| c.0);
            self.auto.most = Some((key, most));
        }
        self.auto.most.as_ref().and_then(|m| m.1.clone())
    }

    /// The language what we send in the open room is to be translated into, where its menu asks
    /// for that: the one its messages are translated from (chosen, or what most are in).
    pub(crate) fn translate_into(&mut self) -> Option<String> {
        let room = self.selected.as_ref()?.to_string();
        let from = self.translating_room()?.clone();
        if !AVAILABLE || !self.layout.translate_sent.contains(&room) {
            return None;
        }
        match from.is_empty() {
            true => self.room_language().map(|l| l.0),
            false => Some(from),
        }
    }

    /// After a frame's timeline: the messages it showed untranslated, where the room's button is
    /// on, go to be translated (those whose language is clear, and not ours).
    pub(crate) fn translate_seen(&mut self) {
        let mut want = std::mem::take(&mut self.auto.want);
        want.retain(|id| self.auto.seen.insert(id.clone()));
        let from = self.translating_room().cloned().unwrap_or_default();
        let from = languages().into_iter().find(|l| l.0 == from);
        if !want.is_empty() {
            self.translate(&want, false, from);
        }
    }

    /// Send the messages `ids` that are in another language off to be translated into ours:
    /// from `from`, else from what each is most like. With `guess` any will do; without, one
    /// that is more like ours than `from`, or with no `from` not clearly in any, is left.
    fn translate(&mut self, ids: &[String], guess: bool, from: Option<Language>) {
        let local = locale();
        let mut jobs = vec![];
        for i in self.items.iter().filter(|i| ids.contains(&i.id)) {
            let Kind::Msg { body, .. } = &i.kind else {
                continue;
            };
            let lang = match (&from, detect(body, guess)) {
                (Some(from), _) if !guess && ours(body, &local, &from.0) => None,
                (Some(from), _) => Some(from.clone()),
                (None, l) => l.filter(|l| l.0 != local),
            };
            if let Some((code, name)) = lang {
                self.translated.insert(i.id.clone(), (name, None));
                jobs.push((i.id.clone(), code, body.clone()));
            }
        }
        if !jobs.is_empty() {
            self.send(Cmd::Translate(jobs, local));
        }
    }

    /// "Auto (Dutch)", or "Auto" where no language is guessed: the first of a list of them.
    fn auto_label(guess: Option<&str>) -> String {
        match guess {
            Some(lang) => tf!("Auto ({lang})", lang),
            None => tr("Auto").to_owned(),
        }
    }

    /// The room header's translate button (a click turns it on or off), and its menu while the
    /// pointer is over either (or after a right click): the language to translate from (at first
    /// whatever each message is most like), and whether what we send is translated into it.
    pub(crate) fn translate_button(&mut self, ui: &mut egui::Ui) {
        let Some(room) = self.selected.as_ref().map(|r| r.to_string()) else {
            return;
        };
        let on = self.translating_room().cloned();
        let b = self.icon_button(ui, "translate");
        if b.clicked() {
            self.translate_room(on.is_none().then_some(""));
        }
        if on.is_some() {
            ui.painter()
                .circle_stroke(b.rect.center(), 15.0, Stroke::new(2.0, c(ACCENT)));
        }
        self.auto.menu |= b.hovered() || b.secondary_clicked();
        if !self.auto.menu {
            return;
        }
        let guess = self.room_language().map(|l| l.1);
        let (auto, all) = (Self::auto_label(guess), languages());
        let mut sent = self.layout.translate_sent.contains(&room);
        let (mut pick, mut send) = (None, None);
        let menu = egui::Id::unique("translate menu");
        let shown = egui::Popup::new(
            menu,
            ui.ctx().clone(),
            egui::PopupAnchor::Position(b.rect.left_bottom()),
            egui::LayerId::new(egui::Order::Foreground, menu),
        )
        .kind(egui::PopupKind::Menu)
        .layout(Layout::top_down_justified(Align::Min))
        .style(menu_style)
        .show(|ui| {
            // (Not a row of the menu: inset as the rows' text is.)
            ui.set_min_width(240.0);
            ui.horizontal(|ui| {
                ui.add_space(SPACE_3X);
                if ui
                    .checkbox(&mut sent, tr("Translate what I send too"))
                    .changed()
                {
                    send = Some(sent);
                }
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .show(ui, |ui| {
                    let from = on.as_deref();
                    if ui.selectable_label(from == Some(""), &auto).clicked() {
                        pick = Some(String::new());
                    }
                    for (code, name) in &all {
                        if ui
                            .selectable_label(from == Some(code.as_str()), *name)
                            .clicked()
                        {
                            pick = Some(code.clone());
                        }
                    }
                });
        });
        // Open while the pointer is over the button or the menu.
        let over = |r: Rect| ui.ctx().pointer_latest_pos().is_some_and(|p| r.contains(p));
        self.auto.menu = over(b.rect.expand(SPACE_1X))
            || shown.is_some_and(|s| over(s.response.rect.expand(SPACE_2X)));
        if let Some(sent) = send {
            self.layout.translate_sent.retain(|r| *r != room);
            if sent {
                self.layout.translate_sent.push(room);
                // (Which is of the language the room is read from: reading is on with it.)
                pick = pick.or(on.is_none().then(String::new));
            }
        }
        if let Some(code) = pick {
            self.translate_room(Some(&code));
        }
    }

    /// The languages to translate a message from (its menu's "Translate from"), where the menu
    /// was. Called before the message menu, so the click that opened this is over by the time
    /// it looks for one to close on.
    pub(crate) fn language_menu(&mut self, ctx: &egui::Context) {
        let Some((id, pos)) = self.auto.pick.clone() else {
            return;
        };
        let guess = self
            .items
            .iter()
            .find(|i| i.id == id)
            .and_then(|i| match &i.kind {
                Kind::Msg { body, .. } => detect(body, true).map(|l| l.1),
                _ => None,
            });
        let (mut open, mut pick) = (true, None);
        let menu = egui::Id::unique("language menu");
        egui::Popup::new(
            menu,
            ctx.clone(),
            egui::PopupAnchor::Position(pos),
            egui::LayerId::new(egui::Order::Foreground, menu),
        )
        .kind(egui::PopupKind::Menu)
        .layout(Layout::top_down_justified(Align::Min))
        .style(menu_style)
        .open_bool(&mut open)
        .show(|ui| {
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .show(ui, |ui| {
                    if ui.button(Self::auto_label(guess)).clicked() {
                        pick = Some(None);
                    }
                    for lang in languages() {
                        if ui.button(lang.1).clicked() {
                            pick = Some(Some(lang));
                        }
                    }
                });
        });
        if !open || pick.is_some() {
            self.auto.pick = None;
        }
        if let Some(from) = pick {
            self.translate_one(&id, from);
        }
    }
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(module = "/src/web/translate.js")]
extern "C" {
    fn translate(from: &str, to: &str, texts: js_sys::Array) -> js_sys::Promise;
}

/// `texts` from one language into another by the engine: each, or `None` where it could not.
#[cfg(target_arch = "wasm32")]
async fn engine(from: &str, to: &str, texts: &[String]) -> Vec<Option<String>> {
    let array = texts.iter().map(|t| wasm_bindgen::JsValue::from_str(t));
    let done = wasm_bindgen_futures::JsFuture::from(translate(from, to, array.collect()));
    let mut out: Vec<Option<String>> = match done.await {
        Ok(out) => js_sys::Array::from(&out)
            .iter()
            .map(|t| t.as_string())
            .collect(),
        Err(e) => {
            crate::note(&format!("translate {from} to {to}: {e:?}"));
            vec![]
        }
    };
    out.resize(texts.len(), None);
    out
}

#[cfg(not(any(target_arch = "wasm32", feature = "bergamot")))]
async fn engine(_: &str, _: &str, texts: &[String]) -> Vec<Option<String>> {
    vec![None; texts.len()]
}

/// The desktop build's engine: Bergamot linked in (bergamot.sh, src/bergamot.cpp), with the
/// models the web build uses, kept in `~/.maser/translate` once fetched.
#[cfg(feature = "bergamot")]
mod native {
    use std::{
        collections::HashMap,
        ffi::{CStr, CString, c_char, c_void},
        io::Read,
        path::{Path, PathBuf},
        sync::Mutex,
    };

    unsafe extern "C" {
        fn berg_model(yaml: *const c_char) -> *mut c_void;
        fn berg_translate(
            model: *mut c_void,
            pivot: *mut c_void,
            text: *const c_char,
        ) -> *mut c_char;
        fn berg_free(s: *mut c_char);
    }

    const BUCKET: &str =
        "https://storage.googleapis.com/moz-fx-translations-data--303e-prod-translations-data/";

    /// The models loaded, by pair ("nl-en"): held for as long as one is being translated with
    /// (the engine does one thing at a time).
    // ponytail: a model stays in memory (some 50 MB) once used; drop the least used if many are.
    static LOADED: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);
    /// Mozilla's list of the models there are.
    static REGISTRY: tokio::sync::OnceCell<serde_json::Value> = tokio::sync::OnceCell::const_new();

    async fn get(url: &str) -> Option<Vec<u8>> {
        let got = matrix_sdk::reqwest::get(url).await.ok()?;
        Some(got.error_for_status().ok()?.bytes().await.ok()?.to_vec())
    }

    /// Write `bytes` to `path` whole or not at all.
    fn write(path: &Path, bytes: &[u8]) -> Option<()> {
        let tmp = path.with_extension("part");
        std::fs::write(&tmp, bytes).ok()?;
        std::fs::rename(tmp, path).ok()
    }

    /// The list of models: fetched, or (offline) as it last was.
    async fn registry(dir: &Path) -> Option<&'static serde_json::Value> {
        let fetch = async {
            let kept = dir.join("models.json");
            let bytes = match get(&format!("{BUCKET}db/models.json")).await {
                Some(bytes) => {
                    write(&kept, &bytes);
                    bytes
                }
                None => std::fs::read(kept).map_err(drop)?,
            };
            serde_json::from_slice(&bytes).map_err(drop)
        };
        REGISTRY.get_or_try_init(|| fetch).await.ok()
    }

    /// The files of the released model for `pair`, as the engine's name for each and its path
    /// in the bucket.
    fn files(registry: &serde_json::Value, pair: &str) -> Option<Vec<(String, String)>> {
        let released = |m: &&serde_json::Value| {
            matches!(
                m["releaseStatus"].as_str(),
                Some("Release" | "Release Desktop")
            )
        };
        let model = registry["models"][pair].as_array()?.iter().find(released)?;
        let files = model["files"].as_object()?.iter();
        Some(
            files
                .filter_map(|(part, f)| Some((part.clone(), f["path"].as_str()?.to_owned())))
                .collect(),
        )
    }

    /// The engine's configuration for a model of these files (as Firefox has it).
    fn config(files: &HashMap<String, PathBuf>) -> Option<String> {
        let of = |part: &str| {
            files
                .get(part)
                .map(|p| format!("{:?}", p.to_string_lossy()))
        };
        let src = of("srcVocab").or_else(|| of("vocab"))?;
        let trg = of("trgVocab").or_else(|| of("vocab"))?;
        let shortlist = of("lexicalShortlist")
            .map(|l| format!("shortlist: [{l}, false]\n"))
            .unwrap_or_default();
        Some(format!(
            "models: [{}]\nvocabs: [{src}, {trg}]\n{shortlist}beam-size: 1\nnormalize: 1.0\n\
             word-penalty: 0\nmax-length-break: 128\nmini-batch-words: 1024\nworkspace: 128\n\
             max-length-factor: 2.0\nskip-cost: true\ncpu-threads: 0\nquiet: true\n\
             quiet-translation: true\ngemm-precision: int8shiftAlphaAll\nalignment: soft\n",
            of("model")?
        ))
    }

    /// The model for `pair`, loaded: its files fetched first if they never were (gunzipped,
    /// which checks them).
    async fn model(dir: &Path, pair: &str) -> Option<usize> {
        if let Some(model) = LOADED.lock().unwrap().get_or_insert_default().get(pair) {
            return Some(*model);
        }
        let dir = dir.join(pair);
        std::fs::create_dir_all(&dir).ok()?;
        let mut have = HashMap::new();
        for (part, path) in files(registry(dir.parent()?).await?, pair)? {
            let name = path.rsplit('/').next()?.trim_end_matches(".gz");
            let file = dir.join(name);
            if !file.exists() {
                crate::note(&format!("translate: fetching {name}"));
                let gz = get(&format!("{BUCKET}{path}")).await?;
                let mut bytes = vec![];
                flate2::read::GzDecoder::new(&gz[..])
                    .read_to_end(&mut bytes)
                    .ok()?;
                write(&file, &bytes)?;
            }
            have.insert(part, file);
        }
        let yaml = CString::new(config(&have)?).ok()?;
        // SAFETY: a NUL-terminated string, read before this returns.
        let load = move || unsafe { berg_model(yaml.as_ptr()) } as usize;
        let model = crate::spawn_blocking(load).await.ok()?;
        if model == 0 {
            // (Not to be stuck with files the engine cannot use.)
            let _ = std::fs::remove_dir_all(&dir);
            return None;
        }
        let mut loaded = LOADED.lock().unwrap();
        Some(
            *loaded
                .get_or_insert_default()
                .entry(pair.to_owned())
                .or_insert(model),
        )
    }

    pub(super) async fn engine(from: &str, to: &str, texts: &[String]) -> Vec<Option<String>> {
        let dir = crate::data_dir().join("translate");
        let none = vec![None; texts.len()];
        let direct = format!("{from}-{to}");
        let Some(known) = registry(&dir).await else {
            return none;
        };
        // (By way of English where there is no model for the pair.)
        let (first, pivot) = if files(known, &direct).is_some() {
            (model(&dir, &direct).await, Some(0))
        } else {
            let first = model(&dir, &format!("{from}-en")).await;
            (first, model(&dir, &format!("en-{to}")).await)
        };
        let (Some(first), Some(pivot)) = (first, pivot) else {
            crate::note(&format!("translate: no model for {from} to {to}"));
            return none;
        };
        let texts = texts.to_vec();
        let translate = move || {
            let _one_at_a_time = LOADED.lock().unwrap();
            let one = |text: &String| {
                let text = CString::new(text.as_str()).ok()?;
                // SAFETY: the models are never freed; the engine copies the text, and what it
                // gives back is ours until `berg_free`.
                unsafe {
                    let out = berg_translate(first as _, pivot as _, text.as_ptr());
                    (!out.is_null()).then(|| {
                        let got = CStr::from_ptr(out).to_string_lossy().into_owned();
                        berg_free(out);
                        got
                    })
                }
            };
            texts.iter().map(one).collect()
        };
        crate::spawn_blocking(translate).await.unwrap_or(none)
    }

    /// Needs the network the first time (some 20 MB): `cargo test --features bergamot -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn dutch_is_translated() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let out = engine("nl", "en", &["Goedemorgen, hoe gaat het?".into()]).await;
        assert!(
            out[0].as_deref().is_some_and(|t| t.contains("morning")),
            "{out:?}"
        );
    }
}
#[cfg(feature = "bergamot")]
use native::engine;

/// Where a translation is remembered in an account's store: by the languages and the text (its
/// FNV-1a hash), so an edited message is translated afresh and "ok" only once.
fn key(from: &str, to: &str, text: &str) -> Vec<u8> {
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x0100_0000_01b3)
    });
    format!("maser.translate.{from}.{to}.{hash:016x}").into_bytes()
}

/// `text` as the models would have it written: English's "I" as a capital (typed "i", as chat
/// is, they take it for a letter of the alphabet and leave it: "i type" comes out "i tape").
fn tidy(from: &str, text: &str) -> String {
    if from != "en" {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let word = |n: usize| {
        (n == 0 || chars[n - 1].is_whitespace())
            && chars
                .get(n + 1)
                .is_none_or(|c| c.is_whitespace() || "'’,?!".contains(*c))
    };
    let fix = |(n, c): (usize, &char)| if *c == 'i' && word(n) { 'I' } else { *c };
    chars.iter().enumerate().map(fix).collect()
}

#[test]
fn englishs_i_is_a_capital_for_the_models() {
    assert_eq!(
        tidy("en", "in this mode, i type; i'm, can i?"),
        "in this mode, I type; I'm, can I?"
    );
    assert_eq!(tidy("en", "i.e. this, taxi, hi"), "i.e. this, taxi, hi");
    assert_eq!(tidy("nl", "i type"), "i type");
}

/// `texts` from one language into another: those translated before from the account's store, the
/// rest by the engine (and remembered there). `None` for one that could not be.
pub(crate) async fn texts(
    client: Option<&matrix_sdk::Client>,
    from: &str,
    to: &str,
    texts: Vec<String>,
) -> Vec<Option<String>> {
    // (Remembered by the text as the model was given it.)
    let texts: Vec<String> = texts.iter().map(|t| tidy(from, t)).collect();
    let store = client.map(|c| c.state_store());
    let mut out = vec![None; texts.len()];
    for (n, text) in texts.iter().enumerate() {
        if let Some(store) = &store
            && let Ok(Some(known)) = store.get_custom_value(&key(from, to, text)).await
        {
            out[n] = String::from_utf8(known).ok();
        }
    }
    let new: Vec<usize> = (0..texts.len()).filter(|n| out[*n].is_none()).collect();
    if new.is_empty() {
        return out;
    }
    let asked: Vec<String> = new.iter().map(|n| texts[*n].clone()).collect();
    for (n, got) in new.into_iter().zip(engine(from, to, &asked).await) {
        if let (Some(store), Some(got)) = (&store, &got) {
            let value = got.clone().into_bytes();
            let _ = store
                .set_custom_value_no_read(&key(from, to, &texts[n]), value)
                .await;
        }
        out[n] = got;
    }
    out
}

/// Translate `jobs` (message id, its language, its text) into `to`, a language's worth at a time,
/// and give the view each result; what cannot be translated goes back to as it was.
pub(crate) async fn run(
    jobs: Vec<(String, String, String)>,
    to: String,
    ui: UiSender,
    client: Option<matrix_sdk::Client>,
) {
    let mut by: std::collections::BTreeMap<String, Vec<(String, String)>> = Default::default();
    for (id, from, text) in jobs {
        by.entry(from).or_default().push((id, text));
    }
    for (from, batch) in by {
        let (ids, bodies): (Vec<String>, Vec<String>) = batch.into_iter().unzip();
        let out = texts(client.as_ref(), &from, &to, bodies.clone()).await;
        // (What was in our language all along is not shown as translated.)
        let out = out.into_iter().zip(bodies);
        let out = out.map(|(got, body)| got.filter(|t| !same(t, &body)));
        ui.send(move |m| {
            for (id, got) in ids.into_iter().zip(out) {
                // (Put back as it was while this was awaited: it stays so.)
                match (got, m.translated.get_mut(&id)) {
                    (Some(t), Some(slot)) => slot.1 = Some(t),
                    _ => drop(m.translated.remove(&id)),
                }
            }
        });
    }
}

#[test]
fn a_translation_is_remembered_by_its_languages_and_text() {
    assert_eq!(key("nl", "en", "ok"), key("nl", "en", "ok"));
    assert_ne!(key("nl", "en", "ok"), key("de", "en", "ok"));
    assert_ne!(key("nl", "en", "ok"), key("nl", "en", "oké"));
    assert!(key("nl", "en", "ok").starts_with(b"maser.translate.nl.en."));
}
