//! The `audiopus_sys` API that `audiopus` (via csfu-client) links against, served by opusic-sys,
//! which builds Opus from its bundled source with cmake and links it statically. The real
//! audiopus_sys needs autotools to bundle or a system libopus; neither is something a shipped
//! binary can rely on.
pub use opusic_sys::*;
