//! Playing a downloaded file instead of a stream.

use std::path::PathBuf;

use super::App;

pub(crate) struct LocalPlayback {
    pub(super) path: PathBuf,
    pub(super) subtitles: Vec<String>,
    pub(super) start: Option<f64>,
    pub(super) paused: bool,
}

impl App {
    pub(crate) fn queue_local_playback(
        &mut self,
        video_id: &str,
        path: PathBuf,
        start: Option<f64>,
        paused: bool,
    ) {
        self.pending_local_playback = Some(LocalPlayback {
            path,
            subtitles: self.state.local_download_subtitles(video_id),
            start,
            paused,
        });
        self.playback_request = None;
        self.active_streams = None;
        self.direct_fallback = None;
        self.state.player_error = None;
        self.state.playing_local = true;
        self.backend.context().request_repaint();
    }
}
