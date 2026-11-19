//! Machine translation of messages into the user's own language: an experiment, in the web build
//! only. Bergamot translates (Mozilla's engine, as its own wasm module in a worker: fetched when
//! first asked for, with a model per pair of languages, by `web/translate.js`); whatlang says what
//! language a message is in. A message's button translates it; the room header's, everything
//! in view of the room for as long as it is on. Either guesses the language, or is told it.
// ponytail: whatlang, not CLD2/3 (C++, and no build of either for this wasm target): swap `detect`
// if short messages are guessed badly. Models are fetched afresh each page load (the browser's
// HTTP cache aside): keep them in the Cache API if that costs.

use super::*;

/// Is there an engine in this build?
pub(crate) const AVAILABLE: bool = cfg!(target_arch = "wasm32");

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
    most: Option<((Option<OwnedRoomId>, usize), Option<&'static str>)>,
    /// A message's "Translate from" is open: its id, and where.
    pub(crate) pick: Option<(String, egui::Pos2)>,
}

/// The user's language, as the two letters the models are named by.
fn locale() -> String {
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

#[cfg(not(target_arch = "wasm32"))]
fn detect(_: &str, _: bool) -> Option<Language> {
    None
}

/// The languages to choose from, by name.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn languages() -> Vec<Language> {
    vec![]
}

/// The languages whatlang tells apart, as the models name them.
#[cfg(target_arch = "wasm32")]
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

#[cfg(target_arch = "wasm32")]
pub(crate) fn languages() -> Vec<Language> {
    let mut all: Vec<Language> = LANGS
        .iter()
        .map(|(lang, code)| ((*code).to_owned(), lang.eng_name()))
        .collect();
    all.sort_by_key(|l| l.1);
    all
}

/// The language of `text`, if whatlang is sure of it, it is a sentence, or `guess` will do.
#[cfg(target_arch = "wasm32")]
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
    pub(crate) fn room_language(&mut self) -> Option<&'static str> {
        let key = (self.selected.clone(), self.items.len());
        if self.auto.most.as_ref().is_none_or(|m| m.0 != key) {
            let local = locale();
            let mut count: HashMap<&str, usize> = HashMap::new();
            for i in &self.items {
                if let Kind::Msg { body, .. } = &i.kind
                    && let Some((_, name)) = detect(body, false).filter(|l| l.0 != local)
                {
                    *count.entry(name).or_default() += 1;
                }
            }
            let most = count.into_iter().max_by_key(|c| c.1).map(|c| c.0);
            self.auto.most = Some((key, most));
        }
        self.auto.most.as_ref().and_then(|m| m.1)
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
    /// that is clearly in ours, or with no `from` not clearly in any, is left.
    fn translate(&mut self, ids: &[String], guess: bool, from: Option<Language>) {
        let local = locale();
        let mut jobs = vec![];
        for i in self.items.iter().filter(|i| ids.contains(&i.id)) {
            let Kind::Msg { body, .. } = &i.kind else {
                continue;
            };
            let lang = match (&from, detect(body, guess)) {
                (Some(_), Some(l)) if l.0 == local && !guess => None,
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

    /// The room header's translate button, and while it is on the language it translates from
    /// (a list to choose from: at first whatever each message is most like).
    pub(crate) fn translate_button(&mut self, ui: &mut egui::Ui) {
        let on = self.translating_room().cloned();
        let b = self.icon_button(ui, "translate").on_hover_text(match on {
            Some(_) => tr("Stop translating this room"),
            None => tr("Translate this room"),
        });
        if b.clicked() {
            self.translate_room(on.is_none().then_some(""));
        }
        let Some(from) = on else {
            return;
        };
        ui.painter()
            .circle_stroke(b.rect.center(), 15.0, Stroke::new(2.0, c(ACCENT)));
        let (auto, all) = (Self::auto_label(self.room_language()), languages());
        let shown = all
            .iter()
            .find(|l| l.0 == from)
            .map_or(auto.as_str(), |l| l.1);
        let mut pick = None;
        egui::ComboBox::from_id_salt("translate from")
            .selected_text(shown)
            .show_ui(ui, |ui| {
                if ui.selectable_label(from.is_empty(), &auto).clicked() {
                    pick = Some(String::new());
                }
                for (code, name) in &all {
                    if ui.selectable_label(*code == from, *name).clicked() {
                        pick = Some(code.clone());
                    }
                }
            });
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

/// Translate `jobs` (message id, its language, its text) into `to`, a language's worth at a time,
/// and give the view each result; what cannot be translated goes back to as it was.
#[cfg(target_arch = "wasm32")]
pub(crate) async fn run(jobs: Vec<(String, String, String)>, to: String, ui: UiSender) {
    let mut by: std::collections::BTreeMap<String, Vec<(String, String)>> = Default::default();
    for (id, from, text) in jobs {
        by.entry(from).or_default().push((id, text));
    }
    for (from, batch) in by {
        let texts = batch
            .iter()
            .map(|(_, t)| wasm_bindgen::JsValue::from_str(t));
        let done = wasm_bindgen_futures::JsFuture::from(translate(&from, &to, texts.collect()));
        let out = match done.await {
            Ok(out) => js_sys::Array::from(&out)
                .iter()
                .map(|t| t.as_string())
                .collect(),
            Err(e) => {
                crate::note(&format!("translate {from} to {to}: {e:?}"));
                vec![]
            }
        };
        ui.send(move |m| {
            for (n, (id, _)) in batch.into_iter().enumerate() {
                // (Put back as it was while this was awaited: it stays so.)
                match (out.get(n).cloned().flatten(), m.translated.get_mut(&id)) {
                    (Some(t), Some(slot)) => slot.1 = Some(t),
                    _ => drop(m.translated.remove(&id)),
                }
            }
        });
    }
}
