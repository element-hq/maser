//! Machine translation of messages into the user's own language: an experiment, in the web build
//! only. Bergamot translates (Mozilla's engine, as its own wasm module in a worker: fetched when
//! first asked for, with a model per pair of languages, by `web/translate.js`); whatlang says what
//! language a message is in. A message's button translates it; the room header's, everything
//! in view of the room for as long as it is on.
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
}

/// The user's language, as the two letters the models are named by.
fn locale() -> String {
    crate::env::var("MASER_LOCALE")
        .ok()
        .or_else(sys_locale::get_locale)
        .and_then(|l| l.get(..2).map(str::to_lowercase))
        .unwrap_or_else(|| "en".into())
}

#[cfg(not(target_arch = "wasm32"))]
fn detect(_: &str, _: bool) -> Option<(String, &'static str)> {
    None
}

/// The language of `text` (as two letters, for those there are models for, and its name in
/// English), if whatlang is sure of it, it is a sentence, or `guess` will do.
// ponytail: the name is English whatever our language; a table per language if that grates.
#[cfg(target_arch = "wasm32")]
fn detect(text: &str, guess: bool) -> Option<(String, &'static str)> {
    use whatlang::Lang::*;
    let info = whatlang::detect(text)?;
    // (Dutch is often taken for Afrikaans, which there is no model for: Dutch's does for both.)
    let lang = match info.lang() {
        Afr => Nld,
        lang => lang,
    };
    let code = match lang {
        Eng => "en",
        Fra => "fr",
        Deu => "de",
        Spa => "es",
        Ita => "it",
        Por => "pt",
        Nld => "nl",
        Pol => "pl",
        Rus => "ru",
        Ukr => "uk",
        Ces => "cs",
        Bul => "bg",
        Est => "et",
        Pes => "fa",
        Nob => "nb",
        Cmn => "zh",
        Ara => "ar",
        Hin => "hi",
        Jpn => "ja",
        Kor => "ko",
        Heb => "he",
        Ben => "bn",
        Dan => "da",
        Swe => "sv",
        Fin => "fi",
        Tur => "tr",
        Hun => "hu",
        Ell => "el",
        Bel => "be",
        Mar => "mr",
        Kan => "kn",
        Ron => "ro",
        Slv => "sl",
        Slk => "sk",
        Lit => "lt",
        Lav => "lv",
        Tam => "ta",
        Tel => "te",
        Mal => "ml",
        Guj => "gu",
        Vie => "vi",
        Urd => "ur",
        Tha => "th",
        Aze => "az",
        Ind => "id",
        Cat => "ca",
        Tgl => "tl",
        other => other.code(),
    };
    // (whatlang is seldom "reliable" between close languages, Dutch and Afrikaans say, however
    // long the text: a sentence's best guess is taken too.)
    // ponytail: five words; a short English line taken for something else comes out as
    // nonsense marked "(translated)", which a click on the mark puts back.
    (guess || info.is_reliable() || text.split_whitespace().count() >= 5)
        .then(|| (code.to_owned(), lang.eng_name()))
}

impl Maser {
    /// Translate a message (its button): from whatever language it is most like.
    pub(crate) fn translate_one(&mut self, id: &str) {
        self.translate(&[id.to_owned()], true);
    }

    /// Is the room header's button on in the room that is open?
    pub(crate) fn translating_room(&self) -> bool {
        let on = |r: &OwnedRoomId| self.layout.translate.iter().any(|t| t == r.as_str());
        self.selected.as_ref().is_some_and(on)
    }

    /// The room header's button: translate what is in view of this room, and what comes into
    /// view, or put it all back as it was written.
    pub(crate) fn translate_room(&mut self) {
        let Some(room) = self.selected.as_ref().map(|r| r.to_string()) else {
            return;
        };
        let on = &mut self.layout.translate;
        if !on.contains(&room) {
            on.push(room);
        } else {
            on.retain(|r| *r != room);
            for i in &self.items {
                self.translated.remove(&i.id);
            }
            self.auto.seen.clear();
        }
    }

    /// After a frame's timeline: the messages it showed untranslated, where the room's button is
    /// on, go to be translated (those whose language is clear, and not ours).
    pub(crate) fn translate_seen(&mut self) {
        let mut want = std::mem::take(&mut self.auto.want);
        want.retain(|id| self.auto.seen.insert(id.clone()));
        if !want.is_empty() {
            self.translate(&want, false);
        }
    }

    /// Send the messages `ids` that are in another language (a `guess` at which will do, or not)
    /// off to be translated into ours.
    fn translate(&mut self, ids: &[String], guess: bool) {
        let local = locale();
        let mut jobs = vec![];
        for i in self.items.iter().filter(|i| ids.contains(&i.id)) {
            if let Kind::Msg { body, .. } = &i.kind
                && let Some((from, name)) = detect(body, guess).filter(|l| l.0 != local)
            {
                self.translated.insert(i.id.clone(), (name, None));
                jobs.push((i.id.clone(), from, body.clone()));
            }
        }
        if !jobs.is_empty() {
            self.send(Cmd::Translate(jobs, local));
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
