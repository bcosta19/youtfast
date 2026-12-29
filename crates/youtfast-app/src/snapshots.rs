//! What a video tab keeps while another tab plays.

use super::{
    CommentRow, Details, Fetch, HashMap, HashSet, Quality, Resolution, Segment, Video, innertube,
    ytdlp,
};

/// Maximum number of top-level comments kept in an inactive tab snapshot so
/// stashed watch pages stay bounded in memory.
pub(crate) const TAB_STASH_COMMENTS_MAX: usize = 100;

/// What a video tab plays from: its list (Up next) and, from a playlist, the
/// playlist and its next page. Kept by the tab while another tab plays.
#[derive(Debug, Default)]
pub struct PlayingContext {
    pub(crate) up_next: Vec<Video>,
    pub(crate) playlist: Option<String>,
    pub(crate) more: Option<innertube::More>,
}

/// Playback position and local controls remembered for an inactive video tab.
#[derive(Debug, Default)]
pub struct PlaybackSnapshot {
    pub(crate) position: Option<f64>,
    pub(crate) paused: bool,
    pub(crate) audio_only: bool,
    pub(crate) manual_speed: Option<f64>,
}

/// Watch-page panes and UI state kept for an inactive video tab.
#[derive(Debug, Default)]
pub struct WatchSnapshot {
    pub(crate) details: Option<Details>,
    pub(crate) comments: Option<Vec<CommentRow>>,
    pub(crate) comments_next: Option<String>,
    pub(crate) comments_visitor_data: Option<String>,
    pub(crate) comment_pages: HashMap<String, String>,
    pub(crate) replies: HashMap<String, Fetch<Vec<CommentRow>>>,
    pub(crate) description_open: bool,
    pub(crate) comments_open: HashSet<String>,
    pub(crate) segments: Vec<Segment>,
    pub(crate) skipped: HashSet<usize>,
    pub(crate) segments_loaded: bool,
    pub(crate) resolutions: Vec<Resolution>,
    pub(crate) scroll_offset: f32,
}

/// In-memory extracted stream URLs scoped to the quality and mode they were
/// fetched for. Dropped when the tab closes, the account changes, or playback
/// falls back to yt-dlp.
#[derive(Clone, Debug)]
pub struct CachedStreams {
    pub(crate) streams: ytdlp::StreamUrls,
    pub(crate) quality: Quality,
    pub(crate) audio_only: bool,
}

impl CachedStreams {
    /// Whether these cached streams match the requested playback mode and have
    /// enough lifetime left before YouTube's signed expiry.
    pub(crate) fn matches(&self, quality: Quality, audio_only: bool, now: i64) -> bool {
        self.audio_only == audio_only
            && (audio_only || self.quality == quality)
            && self.streams.is_fresh(now)
    }
}

/// State stashed by a video tab while another tab plays.
#[derive(Debug, Default)]
pub struct TabSnapshot {
    pub(crate) playing: PlayingContext,
    pub(crate) playback: PlaybackSnapshot,
    pub(crate) watch: WatchSnapshot,
    pub(crate) cached_streams: Option<CachedStreams>,
}

impl TabSnapshot {
    /// Drops account-scoped fields when the active YouTube session changes
    /// while preserving device-local playback position and scroll state.
    pub(crate) fn clear_account_data(&mut self) {
        self.playing.up_next.clear();
        self.playing.playlist = None;
        self.playing.more = None;
        self.watch.details = None;
        self.watch.comments = None;
        self.watch.comments_next = None;
        self.watch.comments_visitor_data = None;
        self.watch.comment_pages.clear();
        self.watch.replies.clear();
        self.watch.comments_open.clear();
        self.cached_streams = None;
    }
}
