//! The web build's updates: none of its own (a reload fetches whatever is served).

use super::*;

pub(crate) const VERSION: &str = match option_env!("MASER_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

#[derive(Clone)]
pub(crate) struct Update {
    pub(crate) version: String,
    pub(crate) notes_url: String,
    pub(crate) state: Option<Result<String, String>>,
}

pub(crate) fn source() -> Option<String> {
    None
}

pub(crate) fn check() {}

impl Maser {
    pub(crate) fn update_modal(&mut self, _: &egui::Context) {}
}

pub(crate) fn watch(_: UiSender) {}

pub(crate) async fn apply(_: Update, _: UiSender) -> Result<(), String> {
    Ok(())
}
