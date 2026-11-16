//! The web build's calls: none yet. The SFU client speaks WebTransport over quinn, and the
//! codecs, microphone and camera are native libraries (rtc.rs); a browser has its own for all
//! four. What the rest of the app names is here, so that it need not know.

use std::sync::Arc;

pub(crate) const SFU: &str = "";

#[derive(Clone, Default, PartialEq)]
pub struct CallState {
    pub status: String,
    pub participants: Vec<String>,
    pub muted: bool,
    pub video_muted: bool,
    pub ended: bool,
}

#[allow(dead_code)]
pub enum Up {
    State(CallState),
    Devices(Vec<String>, Vec<String>),
    Frame(String, Option<Arc<egui::ColorImage>>),
}

pub struct Call;

pub type Devices = (Option<String>, Option<String>);

impl Call {
    pub async fn hangup(self) {}
    pub fn set_muted(&self, _: bool) {}
    pub fn set_tile(&self, _: String, _: u32, _: u32) {}
    pub fn set_devices(&self, _: Devices) {}
    pub fn set_video_muted(&self, _: bool) {}
}
