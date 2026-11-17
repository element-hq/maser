//! Machine translation of messages into the user's own language: an experiment, in the web build
//! only. Bergamot translates (Mozilla's engine, as its own wasm module in a worker: fetched when
//! first asked for, with a model per pair of languages, by `web/translate.js`); whatlang says what
//! language a message is in.
// ponytail: whatlang, not CLD2/3 (C++, and no build of either for this wasm target): swap `detect`
// if short messages are guessed badly. Models are fetched afresh each page load (the browser's
// HTTP cache aside): keep them in the Cache API if that costs.

use super::*;

/// Is there an engine in this build?
pub(crate) const AVAILABLE: bool = cfg!(target_arch = "wasm32");

/// Which of `msgs` (their bodies, in the timeline's order) to translate, and from what, when
/// the one at `at` is asked for: those not in `local`, sweeping out from it both ways until three
/// in a row are in `local`. `detect` says what language a text is in, if it can tell (asked of
/// the one at `at` with `true`: its best guess will do).
pub(crate) fn sweep(
    msgs: &[&str],
    at: usize,
    local: &str,
    detect: impl Fn(&str, bool) -> Option<String>,
) -> Vec<(usize, String)> {
    let mut out = vec![];
    let mut go = |range: &mut dyn Iterator<Item = usize>| {
        let mut ours = 0;
        for n in range {
            match detect(msgs[n], n == at) {
                Some(l) if l == local => {
                    ours += 1;
                    if ours == 3 {
                        break;
                    }
                }
                Some(l) => {
                    ours = 0;
                    out.push((n, l));
                }
                None => {}
            }
        }
    };
    go(&mut (at..msgs.len()));
    go(&mut (0..at).rev());
    out
}

#[test]
fn sweep_stops_at_three_of_ours_in_a_row() {
    // (The "language" of a text is its first word; "?" cannot be told.)
    let detect = |t: &str, _| t.split(' ').next().filter(|l| *l != "?").map(str::to_owned);
    let msgs = [
        "fr far", "en 1", "en 2", "en 3", "de a", "en x", "?", "en y", "fr b", "fr asked", "?",
        "en 4", "es c", "en 5", "en 6", "?", "en 7", "it far",
    ];
    let mut got = sweep(&msgs, 9, "en", detect);
    got.sort();
    // Out from "fr asked": back past two of ours (and one unknown) to "de a", then stopped by
    // three; on past one of ours to "es c", then stopped by three (an unknown among them).
    let want = [(4, "de"), (8, "fr"), (9, "fr"), (12, "es")];
    assert_eq!(got, want.map(|(n, l)| (n, l.to_owned())));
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
fn detect(_: &str, _: bool) -> Option<String> {
    None
}

/// The language of `text` (as two letters, for those there are models for), if whatlang is sure
/// of it or `guess` will do.
#[cfg(target_arch = "wasm32")]
fn detect(text: &str, guess: bool) -> Option<String> {
    use whatlang::Lang::*;
    let info = whatlang::detect(text)?;
    let code = match info.lang() {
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
        Afr => "af",
        Cat => "ca",
        Tgl => "tl",
        other => other.code(),
    };
    (guess || info.is_reliable()).then(|| code.to_owned())
}

impl Maser {
    /// Translate a message, and those about it that are not in our language either (see `sweep`).
    pub(crate) fn translate_from(&mut self, id: &str) {
        let texts: Vec<(&str, &str)> = self
            .items
            .iter()
            .filter_map(|i| match &i.kind {
                Kind::Msg {
                    body,
                    media: None,
                    loc: None,
                    removed: false,
                    ..
                } if i.id == id || !self.translated.contains_key(&i.id) => {
                    Some((i.id.as_str(), body.as_str()))
                }
                _ => None,
            })
            .collect();
        let Some(at) = texts.iter().position(|t| t.0 == id) else {
            return;
        };
        let (local, bodies): (_, Vec<&str>) = (locale(), texts.iter().map(|t| t.1).collect());
        let jobs: Vec<(String, String, String)> = sweep(&bodies, at, &local, detect)
            .into_iter()
            .map(|(n, from)| (texts[n].0.to_owned(), from, texts[n].1.to_owned()))
            .collect();
        for (id, ..) in &jobs {
            self.translated.insert(id.clone(), None);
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
                match out.get(n).cloned().flatten() {
                    Some(t) => m.translated.insert(id, Some(t)),
                    None => m.translated.remove(&id),
                };
            }
        });
    }
}
