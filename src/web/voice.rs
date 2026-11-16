//! Voice messages' sound in a browser (voice.rs has the rest): the microphone and the speaker
//! through WebAudio, Opus through the browser's encoder, and a message's file decoded by it
//! whole (voice.js).

use std::{cell::RefCell, rc::Rc};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "/src/web/voice.js")]
extern "C" {
    #[wasm_bindgen(catch, js_name = encode)]
    async fn js_encode(pcm: Vec<i16>) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(catch, js_name = decode)]
    async fn js_decode(bytes: Vec<u8>) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = micStart)]
    fn mic_start(
        device: Option<String>,
        heard: &Closure<dyn FnMut(Vec<f32>)>,
        error: &Closure<dyn FnMut(String)>,
    ) -> JsValue;
    #[wasm_bindgen(js_name = speakerStart)]
    fn speaker_start(pull: &Closure<dyn FnMut(u32) -> Vec<f32>>) -> JsValue;
    fn stop(handle: &JsValue);
}

fn said(e: JsValue) -> String {
    e.as_string().unwrap_or_else(|| format!("{e:?}"))
}

fn sample(s: f32) -> i16 {
    (s.clamp(-1.0, 1.0) * 32767.0) as i16
}

/// 48 kHz mono, a whole number of 20 ms frames: the Opus packet of each.
pub(super) async fn encode(pcm: Vec<i16>) -> Result<Vec<Vec<u8>>, String> {
    let packets = js_encode(pcm).await.map_err(said)?;
    let bytes = |p: JsValue| js_sys::Uint8Array::new(&p).to_vec();
    Ok(js_sys::Array::from(&packets).iter().map(bytes).collect())
}

/// The sound of an audio file (whatever the browser plays), as 48 kHz mono.
pub(super) async fn decode(bytes: Vec<u8>) -> Result<Vec<i16>, String> {
    let pcm = js_decode(bytes).await.map_err(said)?;
    let pcm = js_sys::Float32Array::new(&pcm).to_vec();
    Ok(pcm.into_iter().map(sample).collect())
}

/// An open microphone; it is let go when dropped.
pub(crate) struct Mic {
    handle: JsValue,
    error: Rc<RefCell<Option<String>>>,
    _heard: Closure<dyn FnMut(Vec<f32>)>,
    _error: Closure<dyn FnMut(String)>,
}

/// The microphone of that name (else the default): `sink` gets what it hears as 48 kHz mono.
/// (The browser asks the user first: a refusal is `mic_error`'s to say, later.)
pub(super) fn microphone(
    device: Option<&str>,
    mut sink: impl FnMut(Vec<i16>) + 'static,
) -> Result<Mic, String> {
    let error = Rc::new(RefCell::new(None));
    let heard = Closure::<dyn FnMut(Vec<f32>)>::new(move |pcm: Vec<f32>| {
        sink(pcm.into_iter().map(sample).collect())
    });
    let failed = error.clone();
    let on_error = Closure::<dyn FnMut(String)>::new(move |e| *failed.borrow_mut() = Some(e));
    Ok(Mic {
        handle: mic_start(device.map(str::to_owned), &heard, &on_error),
        error,
        _heard: heard,
        _error: on_error,
    })
}

pub(super) fn mic_error(mic: &Mic) -> Option<String> {
    mic.error.borrow().clone()
}

impl Drop for Mic {
    fn drop(&mut self) {
        stop(&self.handle);
    }
}

/// Sound playing; it stops when dropped.
pub(crate) struct Speaker {
    handle: JsValue,
    _pull: Closure<dyn FnMut(u32) -> Vec<f32>>,
}

/// The speaker, which `source` fills (48 kHz mono).
pub(super) fn speaker(mut source: impl FnMut(&mut [f32]) + 'static) -> Result<Speaker, String> {
    let pull = Closure::<dyn FnMut(u32) -> Vec<f32>>::new(move |n: u32| {
        let mut out = vec![0.0; n as usize];
        source(&mut out);
        out
    });
    Ok(Speaker {
        handle: speaker_start(&pull),
        _pull: pull,
    })
}

impl Drop for Speaker {
    fn drop(&mut self) {
        stop(&self.handle);
    }
}

/// (What `Drop` does here: natively a stream is paused first.)
pub(super) fn close<T>(_: &T) {}
