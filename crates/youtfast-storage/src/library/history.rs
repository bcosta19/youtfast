//! Watch history and where each video was left.

use std::collections::HashMap;
use std::sync::Arc;

use super::{HISTORY_LIMIT, Library, Watched, take_first};
use youtfast_core::model::{RESUME_MARGIN, Video};

impl Library {
    /// Device watch history, most recent first.
    pub fn history(&self) -> &[Watched] {
        &self.history
    }

    /// Replaces the device watch history and updates its $O(1)$ index.
    pub fn set_history(&mut self, history: Vec<Watched>) {
        self.history = Arc::new(history);
        self.reindex_watched();
    }

    /// Appends a watch entry directly (used by tests and offline fixtures).
    pub fn push_history(&mut self, watched: Watched) {
        Arc::make_mut(&mut self.history).push(watched);
        self.reindex_watched();
    }

    pub fn set_history_video_members_only(&mut self, index: usize, members_only: Option<bool>) {
        if let Some(watched) = Arc::make_mut(&mut self.history).get_mut(index) {
            watched.video.members_only = members_only;
            self.touch_history();
        }
    }

    /// Rebuilds the video-id index `watched` reads after the history
    /// changed (load, a recorded watch, a Takeout merge, a remove, a clear).
    pub(super) fn reindex_watched(&mut self) {
        // The first entry of an id is the one `watched_entry` and `resume_position` read.
        let mut ids = HashMap::with_capacity(self.history.len());
        for (index, watched) in self.history.iter().enumerate() {
            ids.entry(watched.video.id.clone()).or_insert(index);
        }
        Arc::make_mut(&mut self.sync)
            .position_at
            .retain(|id, _| ids.contains_key(id));
        self.watched_ids = Arc::new(ids);
        self.touch_history();
    }

    /// Puts the video at the top of the history, keeping where it was left.
    pub fn record_watch(&mut self, video: Video, now: i64) {
        let sync = Arc::make_mut(&mut self.sync);
        let at = sync.record_watch_timestamp(&video.id, now);
        sync.removed_history.remove(&video.id);
        let history = Arc::make_mut(&mut self.history);
        let (position, finished) = take_first(history, |watched| watched.video.id == video.id)
            .map_or((0.0, false), |watched| (watched.position, watched.finished));
        history.insert(
            0,
            Watched {
                video,
                at,
                position,
                finished,
            },
        );
        history.truncate(HISTORY_LIMIT);
        self.reindex_watched();
    }

    /// Whether the video is in the history.
    pub fn watched(&self, video_id: &str) -> bool {
        self.watched_ids.contains_key(video_id)
    }

    /// The newest device history entry for `video_id`, if any.
    pub fn watched_entry(&self, video_id: &str) -> Option<&Watched> {
        let index = *self.watched_ids.get(video_id)?;
        self.history.get(index)
    }

    /// Saved unfinished watch progress in seconds, without the resume minimum.
    pub fn watch_progress(&self, video_id: &str) -> Option<f64> {
        let watched = self.watched_entry(video_id)?;
        (!watched.finished && watched.position.is_finite() && watched.position > 0.0)
            .then_some(watched.position)
    }

    /// Where to start the video: where it was left, unless that was right at
    /// its start or end.
    pub fn resume_position(&self, video_id: &str) -> Option<f64> {
        self.watch_progress(video_id)
            .filter(|&position| position >= RESUME_MARGIN)
    }

    /// Remembers where the video was left. Near its end counts as finished,
    /// so it starts over next time.
    pub fn set_position(&mut self, video_id: &str, position: f64, duration: f64) {
        let Some(&index) = self.watched_ids.get(video_id) else {
            return;
        };
        let Some(watched) = Arc::make_mut(&mut self.history).get_mut(index) else {
            return;
        };
        let finished = duration > 0.0 && position >= duration - RESUME_MARGIN;
        if finished {
            watched.position = 0.0;
            watched.finished = true;
        } else if position.is_finite() && position > 0.0 {
            watched.position = position;
            watched.finished = false;
        } else {
            watched.position = 0.0;
            watched.finished = false;
        }
        let watched_at = watched.at;
        Arc::make_mut(&mut self.sync).touch_position(
            video_id,
            watched_at,
            youtfast_core::util::now(),
        );
    }

    /// The video was watched to its end: next time it starts over.
    pub fn mark_finished(&mut self, video_id: &str) {
        let Some(&index) = self.watched_ids.get(video_id) else {
            return;
        };
        if let Some(watched) = Arc::make_mut(&mut self.history).get_mut(index) {
            watched.position = 0.0;
            watched.finished = true;
            let watched_at = watched.at;
            Arc::make_mut(&mut self.sync).touch_position(
                video_id,
                watched_at,
                youtfast_core::util::now(),
            );
        }
    }

    pub fn clear_history(&mut self) {
        let max_at = self.history.iter().map(|w| w.at).max();
        Arc::make_mut(&mut self.sync).bump_history_cleared(max_at, youtfast_core::util::now());
        Arc::make_mut(&mut self.history).clear();
        Arc::make_mut(&mut self.watched_ids).clear();
        self.touch_history();
    }

    /// Removes this video's watch and resume position while keeping the index in sync.
    pub fn remove_history(&mut self, id: &str) -> bool {
        let Some(watched_at) = self.watched_entry(id).map(|watched| watched.at) else {
            self.touch_history();
            return false;
        };
        let history = Arc::make_mut(&mut self.history);
        let before = history.len();
        history.retain(|watched| watched.video.id != id);
        if before != history.len() {
            Arc::make_mut(&mut self.sync).mark_history_removed(
                id,
                Some(watched_at),
                youtfast_core::util::now(),
            );
            self.reindex_watched();
            true
        } else {
            self.touch_history();
            false
        }
    }

    /// A local search by title or channel; never sends watch history to YouTube.
    pub fn history_matching<'a>(&'a self, query: &str) -> impl Iterator<Item = &'a Watched> {
        let query = query.trim().to_lowercase();
        self.history.iter().filter(move |watched| {
            query.is_empty()
                || watched.video.title.to_lowercase().contains(&query)
                || watched
                    .video
                    .channel
                    .as_ref()
                    .is_some_and(|name| name.to_lowercase().contains(&query))
        })
    }
}
