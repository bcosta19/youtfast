//! The device Watch later list.

use std::sync::Arc;

use super::{Library, take_first};
use youtfast_core::model::Video;

impl Library {
    /// Device Watch later list, most recently added first.
    pub fn watch_later(&self) -> &[Video] {
        &self.watch_later
    }

    /// Replaces the device Watch later list and updates its $O(1)$ index.
    pub fn set_watch_later(&mut self, videos: Vec<Video>) {
        self.watch_later = Arc::new(videos);
        self.reindex_watch_later();
    }

    /// Appends a video to Watch later and updates its $O(1)$ index.
    pub fn push_watch_later(&mut self, video: Video) {
        Arc::make_mut(&mut self.watch_later_ids).insert(video.id.clone());
        Arc::make_mut(&mut self.watch_later).push(video);
        self.touch_watch_later();
    }

    pub(super) fn reindex_watch_later(&mut self) {
        self.watch_later_ids = Arc::new(
            self.watch_later
                .iter()
                .map(|video| video.id.clone())
                .collect(),
        );
        self.touch_watch_later();
    }

    pub fn in_watch_later(&self, video_id: &str) -> bool {
        self.watch_later_ids.contains(video_id)
    }

    /// Adds to Watch later, or removes when already there. Returns whether
    /// the video is there now.
    pub fn toggle_watch_later(&mut self, video: Video) -> bool {
        let now = youtfast_core::util::now();
        let removed = if self.watch_later_ids.contains(&video.id) {
            take_first(Arc::make_mut(&mut self.watch_later), |known| {
                known.id == video.id
            })
        } else {
            None
        };
        if let Some(removed) = removed {
            Arc::make_mut(&mut self.watch_later_ids).remove(&removed.id);
            Arc::make_mut(&mut self.sync).mark_watch_later_removed(&removed.id, now);
            self.touch_watch_later();
            false
        } else {
            Arc::make_mut(&mut self.sync).mark_watch_later_added(&video.id, now);
            Arc::make_mut(&mut self.watch_later_ids).insert(video.id.clone());
            Arc::make_mut(&mut self.watch_later).insert(0, video);
            self.touch_watch_later();
            true
        }
    }
}
