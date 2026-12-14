//! The watch page geometry: the video box and the Up next column.

use super::{State, Status, vec2};

/// The "Up next" pane's narrowest width beside the video in a wide window.
pub(super) const SIDEBAR_WIDTH: f32 = 380.0;
/// The widest the pane grows when the video is narrower than the column.
pub(super) const SIDEBAR_MAX: f32 = 600.0;
/// A floated sidebar width just over the minimum would otherwise flip the
/// rows to the large layout.
pub(super) const LARGE_ROWS_AFTER: f32 = SIDEBAR_WIDTH + 0.5;
/// The 16:9 box used for square, portrait and unknown videos.
pub(super) const DEFAULT_ASPECT: f64 = 16.0 / 9.0;
/// The widest the video is drawn, as YouTube caps it.
pub(super) const MAX_PLAYER_WIDTH: f32 = 1280.0;
/// Wider than any real video; a corrupt property falls back to 16:9 instead
/// of collapsing the player to a sliver.
pub(super) const MAX_ASPECT: f32 = 10.0;
/// The title line, the gap above it, and a 24 px bottom inset: what the
/// normal watch page keeps for metadata above the fold. The channel and
/// actions follow below the fold so the picture gets the rest.
pub(super) const METADATA_RESERVE: f32 = 72.0;
/// Theater keeps YouTube's whole metadata strip above the fold. YouTube sizes
/// its theater player to `100vh - 169px`: a 56 px masthead and 113 px for the
/// title, channel row and bottom inset. This page's content area already
/// excludes the masthead, so the player keeps the 113 px below it.
pub(super) const THEATER_METADATA_RESERVE: f32 = 113.0;
/// YouTube's short-window minimum for 16:9 and narrower videos.
pub(super) const MIN_VIDEO_HEIGHT: f32 = 360.0;
/// The shorter minimum for videos wider than 16:9.
pub(super) const MIN_WIDE_VIDEO_HEIGHT: f32 = 240.0;
/// The gap between the video column and Up next.
pub(super) const GAP: f32 = 24.0;
/// Narrower than this, the pane moves under the video.
pub(super) const WIDE: f32 = 860.0;

/// The normal watch page's video box, Up next width and the inset that
/// centres the pair when Up next has reached its widest.
#[derive(Debug)]
pub(super) struct WatchColumns {
    pub(super) video: egui::Vec2,
    pub(super) sidebar: f32,
    pub(super) indent: f32,
    pub(super) large: bool,
}

/// The largest box of `aspect` (width/height) that fits `available`.
/// Square and portrait videos use YouTube's 16:9 box instead. The short-window
/// target is 360 px for 16:9 and narrower, 240 px for wider; a narrower column
/// sets the size instead. On a short window the box may deliberately be taller
/// than `available.y`.
pub(super) fn video_box(available: egui::Vec2, aspect: f64) -> egui::Vec2 {
    let aspect = aspect as f32;
    let aspect = if aspect.is_finite() && aspect > 0.0 && aspect <= MAX_ASPECT {
        aspect
    } else {
        DEFAULT_ASPECT as f32
    };
    let ratio = if aspect > 1.0 {
        aspect
    } else {
        DEFAULT_ASPECT as f32
    };
    let minimum = if aspect > DEFAULT_ASPECT as f32 {
        MIN_WIDE_VIDEO_HEIGHT
    } else {
        MIN_VIDEO_HEIGHT
    };
    let height = available.y.max(minimum);
    let width = available.x.min(height * ratio).max(0.0);
    vec2(width, width / ratio)
}

/// YouTube's normal watch layout: a 1280 px player cap, 72 px kept for the
/// title and its bottom inset, and an Up next column between 380 and 600 px
/// wide. The pair is centred once that column cannot grow further.
pub(super) fn watch_columns(available: egui::Vec2, aspect: f64) -> WatchColumns {
    let height = (available.y - METADATA_RESERVE).max(1.0);
    let main = (available.x - SIDEBAR_WIDTH - GAP).clamp(1.0, MAX_PLAYER_WIDTH);
    let video = video_box(vec2(main, height), aspect);
    let sidebar = (available.x - GAP - video.x).clamp(SIDEBAR_WIDTH, SIDEBAR_MAX);
    let indent = ((available.x - video.x - GAP - sidebar) / 2.0).max(0.0);
    WatchColumns {
        video,
        sidebar,
        indent,
        large: sidebar > LARGE_ROWS_AFTER,
    }
}

/// YouTube's theater layout: the player across the content width, with the
/// title and channel row still above the fold. The metadata and Up next keep
/// their normal columns below it.
pub(super) fn theater_columns(available: egui::Vec2) -> WatchColumns {
    WatchColumns {
        video: vec2(
            available.x.max(1.0),
            (available.y - THEATER_METADATA_RESERVE).max(1.0),
        ),
        sidebar: SIDEBAR_WIDTH,
        indent: 0.0,
        large: false,
    }
}

/// The aspect the watch page should draw the picture at. Audio-only's
/// thumbnail is 16:9, and an idle player or a missing/invalid aspect falls
/// back to the default box.
pub(super) fn watch_aspect(state: &State, status: Option<&Status>) -> f64 {
    if state.audio_only {
        return DEFAULT_ASPECT;
    }
    status.map_or(DEFAULT_ASPECT, |status| {
        if status.idle || !status.video_aspect.is_finite() || status.video_aspect <= 0.0 {
            DEFAULT_ASPECT
        } else {
            status.video_aspect
        }
    })
}
