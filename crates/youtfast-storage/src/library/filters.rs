//! Hidden videos ("Not interested") and blocked channels.

use std::collections::HashSet;
use std::sync::Arc;

use super::{BLOCKED_CHANNELS_LIMIT, HIDDEN_VIDEOS_LIMIT, Library};
use youtfast_core::model::{Channel, Video};

impl Library {
    /// Individually hidden video IDs, in order from oldest to newest.
    pub fn hidden_videos(&self) -> &[String] {
        &self.hidden_videos
    }

    /// Blocked channels, in order from oldest to newest.
    pub fn blocked_channels(&self) -> &[Channel] {
        &self.blocked_channels
    }

    /// Marks a video as "Not interested" on this device, keeping at most
    /// [`HIDDEN_VIDEOS_LIMIT`] entries (dropping the oldest).
    pub fn hide_video(&mut self, id: String) -> bool {
        if id.is_empty() || self.hidden_ids.contains(&id) {
            return false;
        }
        Arc::make_mut(&mut self.hidden_ids).insert(id.clone());
        Arc::make_mut(&mut self.sync).mark_hidden(&id, youtfast_core::util::now());
        let hidden = Arc::make_mut(&mut self.hidden_videos);
        hidden.push(id);
        if hidden.len() > HIDDEN_VIDEOS_LIMIT {
            let excess = hidden.len() - HIDDEN_VIDEOS_LIMIT;
            let hidden_ids = Arc::make_mut(&mut self.hidden_ids);
            let sync = Arc::make_mut(&mut self.sync);
            for dropped in hidden.drain(..excess) {
                hidden_ids.remove(&dropped);
                sync.hidden_at.remove(&dropped);
            }
        }
        self.touch_filters();
        true
    }

    pub fn is_video_hidden(&self, id: &str) -> bool {
        self.hidden_ids.contains(id)
    }

    /// Clears all hidden videos. Returns whether any were present.
    pub fn clear_hidden_videos(&mut self) -> bool {
        if self.hidden_videos.is_empty() && self.hidden_ids.is_empty() {
            return false;
        }
        Arc::make_mut(&mut self.sync).bump_hidden_cleared(youtfast_core::util::now());
        Arc::make_mut(&mut self.hidden_videos).clear();
        Arc::make_mut(&mut self.hidden_ids).clear();
        self.touch_filters();
        true
    }

    /// Blocks a channel from Home, Subscriptions, and local recommendations,
    /// keeping at most [`BLOCKED_CHANNELS_LIMIT`] entries (dropping the oldest).
    pub fn block_channel(&mut self, channel: Channel) -> bool {
        if channel.id.is_empty() || self.blocked_ids.contains(&channel.id) {
            return false;
        }
        Arc::make_mut(&mut self.blocked_ids).insert(channel.id.clone());
        Arc::make_mut(&mut self.sync).mark_blocked(&channel.id, youtfast_core::util::now());
        let blocked = Arc::make_mut(&mut self.blocked_channels);
        blocked.push(channel);
        if blocked.len() > BLOCKED_CHANNELS_LIMIT {
            let excess = blocked.len() - BLOCKED_CHANNELS_LIMIT;
            let blocked_ids = Arc::make_mut(&mut self.blocked_ids);
            let sync = Arc::make_mut(&mut self.sync);
            for dropped in blocked.drain(..excess) {
                blocked_ids.remove(&dropped.id);
                sync.blocked_at.remove(&dropped.id);
            }
        }
        self.touch_filters();
        true
    }

    /// Unblocks a channel by id. Returns whether the channel was blocked.
    pub fn unblock_channel(&mut self, channel_id: &str) -> bool {
        if !self.blocked_ids.contains(channel_id) {
            return false;
        }
        Arc::make_mut(&mut self.blocked_ids).remove(channel_id);
        Arc::make_mut(&mut self.sync).mark_unblocked(channel_id, youtfast_core::util::now());
        Arc::make_mut(&mut self.blocked_channels).retain(|channel| channel.id != channel_id);
        self.touch_filters();
        true
    }

    pub fn is_channel_blocked(&self, channel_id: &str) -> bool {
        self.blocked_ids.contains(channel_id)
    }

    /// Whether a video is hidden either individually or via its blocked channel.
    pub fn is_hidden(&self, video: &Video) -> bool {
        self.is_video_hidden(&video.id)
            || video
                .channel_id
                .as_deref()
                .is_some_and(|id| self.is_channel_blocked(id))
    }

    /// Rebuilds the in-memory `hidden_ids` and `blocked_ids` indexes and
    /// enforces deduplication and size bounds after deserialization.
    pub(super) fn reindex_filters(&mut self) {
        let hidden = Arc::make_mut(&mut self.hidden_videos);
        let capacity = hidden.len().min(HIDDEN_VIDEOS_LIMIT);
        let mut hidden_ids = HashSet::with_capacity(capacity);
        let mut clean_hidden = Vec::with_capacity(capacity);
        for id in hidden.drain(..).rev() {
            if !id.is_empty() && hidden_ids.insert(id.clone()) {
                clean_hidden.push(id);
                if clean_hidden.len() == HIDDEN_VIDEOS_LIMIT {
                    break;
                }
            }
        }
        clean_hidden.reverse();
        *hidden = clean_hidden;
        self.hidden_ids = Arc::new(hidden_ids);

        let blocked = Arc::make_mut(&mut self.blocked_channels);
        let capacity = blocked.len().min(BLOCKED_CHANNELS_LIMIT);
        let mut blocked_ids = HashSet::with_capacity(capacity);
        let mut clean_blocked = Vec::with_capacity(capacity);
        for channel in blocked.drain(..).rev() {
            if !channel.id.is_empty() && blocked_ids.insert(channel.id.clone()) {
                clean_blocked.push(channel);
                if clean_blocked.len() == BLOCKED_CHANNELS_LIMIT {
                    break;
                }
            }
        }
        clean_blocked.reverse();
        *blocked = clean_blocked;
        self.blocked_ids = Arc::new(blocked_ids);
        self.touch_filters();
    }
}
