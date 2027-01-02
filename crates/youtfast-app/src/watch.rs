//! The watch page: the video playing, its details and its comments.

use super::*;

mod buffer;
mod controls;
mod events;
mod fallback;
mod local;
mod open;
mod panes;
mod preload;
mod requests;
mod tabs;

pub(super) use buffer::{BufferPolicy, apply_playback_buffer};
pub(super) use fallback::{
    BotCheckRecovery, DirectFallback, PlaybackCookiesChange, load_retry_playback,
};
pub(super) use local::LocalPlayback;
pub(super) use open::OpenOrigin;
pub(super) use preload::WarmSlot;
pub use requests::failure_message;
pub(super) use requests::{BotCheckRetry, PlaybackRequest};

/// Number of inactive warm player slots held alongside the active player
/// (`K = 1 + MAX_WARM_SLOTS = 3` total).
pub(super) const MAX_WARM_SLOTS: usize = 2;
/// Shrunk demuxer budget applied while a player slot is paused in the warm pool.
pub(super) const WARM_BUFFER_AHEAD: &str = "8MiB";
pub(super) const WARM_BUFFER_BACK: &str = "2MiB";

#[cfg(test)]
mod tests;
