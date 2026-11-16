//! The web build's voice messages: none yet (voice.rs records and plays through cpal and
//! libopus). One in the timeline is the file card it would be without its waveform.

use super::*;

pub(crate) const BARS: usize = 100;

pub(crate) fn encode(_: &[i16]) -> Result<Vec<u8>, String> {
    Err("no voice messages in the web build".into())
}

pub(crate) fn decode(_: &[u8]) -> Result<Vec<i16>, String> {
    Err("no voice messages in the web build".into())
}

pub(crate) fn waveform(_: &[i16], _: usize) -> Vec<f32> {
    Vec::new()
}

#[derive(Default)]
pub(crate) struct Voice;

impl Maser {
    pub(crate) fn record_voice(&mut self) {}
    pub(crate) fn recorded_voice(&mut self, _: Vec<i16>) {}
    pub(crate) fn send_voice(&mut self) {}
    pub(crate) fn voice_row(&mut self, _: &mut egui::Ui, _: f32) -> bool {
        false
    }
    pub(crate) fn voice_tile(&mut self, ui: &mut egui::Ui, m: &Media) -> Rect {
        self.file_card(ui, m)
    }
    pub(crate) fn voice_ready(&mut self, _: String, _: Result<Vec<i16>, String>) {}
    pub(crate) fn voice_toggle(&mut self) {}
}
