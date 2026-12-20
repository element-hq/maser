//! Calls, as the rest of maser has them: what a call in progress shows, and the handle on one.
//! What makes a call is not in this crate. A build that has calls is a binary of its own, which
//! hands its implementation to `install` and then calls `maser::run`; with none installed there
//! is no call button, and nothing rings.

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use matrix_sdk_common::{SendOutsideWasm, SyncOutsideWasm};

/// What the UI shows for the call in progress.
#[derive(Clone, Default, PartialEq)]
pub struct CallState {
    pub status: String,
    /// Display names of everyone in the call, ourselves first.
    pub participants: Vec<String>,
    pub muted: bool,
    pub video_muted: bool,
    pub ended: bool,
}

/// What the call sends the UI: its state, or a video frame for a tile (`"you"` is the preview;
/// `None` clears the tile).
pub enum Up {
    State(CallState),
    /// The microphones and cameras there are to choose from, by name.
    Devices(Vec<String>, Vec<String>),
    Frame(String, Option<Arc<egui::ColorImage>>),
}

/// Where a call sends those.
#[cfg(not(target_arch = "wasm32"))]
pub type Ui = Arc<dyn Fn(Up) + Send + Sync>;
#[cfg(target_arch = "wasm32")]
pub type Ui = Arc<dyn Fn(Up)>;

/// The microphone and camera to capture from, by name (`None`: the system's default).
pub type Devices = (Option<String>, Option<String>);

/// A room's call to join.
pub struct Join {
    pub client: matrix_sdk::Client,
    pub room_id: String,
    /// Where our side of it publishes (host:port).
    pub sfu: String,
    /// The room is a chat with one person: starting a call there rings them.
    pub direct: bool,
    /// Nobody is in the call yet: joining it tells the room.
    pub starting: bool,
    pub devices: Devices,
    pub ui: Ui,
}

/// A call we are in; dropping it hangs up.
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
pub trait CallHandle: SendOutsideWasm + SyncOutsideWasm {
    /// Hang up and wait (bounded) for the teardown.
    async fn hangup(self: Box<Self>);
    fn set_muted(&self, muted: bool);
    /// The size a member's tile is drawn at, in physical pixels.
    fn set_tile(&self, member_id: String, width: u32, height: u32);
    fn set_devices(&self, devices: Devices);
    fn set_video_muted(&self, muted: bool);
}

pub type Call = Box<dyn CallHandle>;

/// What makes calls, for `install`.
pub struct Calls {
    /// Where calls publish unless the settings name another place (host:port).
    pub sfu: &'static str,
    pub join: fn(Join) -> Call,
    /// In a browser a call's videos are elements of the page, laid over the canvas: put one
    /// where its tile is drawn, and hide them all (while something covers the tiles).
    #[cfg(target_arch = "wasm32")]
    pub place_tile: fn(&str, egui::Rect, f32),
    #[cfg(target_arch = "wasm32")]
    pub hide_tiles: fn(),
}

static CALLS: OnceLock<Calls> = OnceLock::new();

/// Give this build calls. Before `run`; the first one installed stays.
pub fn install(calls: Calls) {
    let _ = CALLS.set(calls);
}

/// What makes calls in this build, if anything does.
pub(crate) fn calls() -> Option<&'static Calls> {
    CALLS.get()
}
