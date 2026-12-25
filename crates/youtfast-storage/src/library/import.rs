//! Merging what a Google Takeout or library backup file brought.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::{
    DevicePlaylist, HISTORY_LIMIT, Import, LOCAL_PLAYLIST_PREFIX, Library, PLAYLIST_VIDEOS_LIMIT,
    PLAYLISTS_LIMIT, Watched,
};

impl Library {
    /// Adds what a Takeout or backup file brought. Returns how many
    /// subscriptions and history entries were new.
    pub fn merge(&mut self, import: Import) -> (usize, usize) {
        let (subscriptions, history, _) = self.merge_with_watch_later(import);
        (subscriptions, history)
    }

    /// Adds what a Takeout or backup file brought. Returns how many
    /// subscriptions, history entries, and Watch later videos were new.
    pub fn merge_with_watch_later(&mut self, import: Import) -> (usize, usize, usize) {
        let now = youtfast_core::util::now();
        let mut known_channels: HashSet<String> = self
            .subscriptions
            .iter()
            .map(|channel| channel.id.clone())
            .collect();
        let mut new_subscriptions = 0;
        let subscriptions = Arc::make_mut(&mut self.subscriptions);
        let sync = Arc::make_mut(&mut self.sync);
        for channel in import.subscriptions {
            if !channel.id.trim().is_empty() && known_channels.insert(channel.id.clone()) {
                sync.mark_subscribed(&channel.id, now);
                subscriptions.push(channel);
                new_subscriptions += 1;
            }
        }
        subscriptions.sort_by_cached_key(|channel| channel.name.to_lowercase());
        if new_subscriptions > 0 {
            self.reindex_subscriptions();
        }

        let history = Arc::make_mut(&mut self.history);
        let sync = Arc::make_mut(&mut self.sync);
        let mut known_videos: HashMap<String, usize> = history
            .iter()
            .enumerate()
            .map(|(index, watched)| (watched.video.id.clone(), index))
            .collect();
        let original_len = history.len();
        for watched in import.history {
            if watched.video.id.trim().is_empty() {
                continue;
            }
            if sync
                .removed_history
                .get(&watched.video.id)
                .is_some_and(|&removed| watched.at > removed)
            {
                sync.removed_history.remove(&watched.video.id);
            }
            let position = watched
                .position
                .filter(|position| position.is_finite() && *position >= 0.0);
            match known_videos.entry(watched.video.id.clone()) {
                std::collections::hash_map::Entry::Occupied(entry) => {
                    let known = &mut history[*entry.get()];
                    if watched.at > known.at
                        && let Some(position) = position
                    {
                        known.position = position;
                        known.finished = position == 0.0;
                        sync.touch_position(&known.video.id, watched.at, now);
                    }
                    known.at = known.at.max(watched.at);
                }
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(history.len());
                    if let Some(pos) = position
                        && pos > 0.0
                    {
                        sync.touch_position(&watched.video.id, watched.at, watched.at);
                    }
                    history.push(Watched {
                        video: watched.video,
                        at: watched.at,
                        position: position.unwrap_or_default(),
                        finished: position == Some(0.0),
                    });
                }
            }
        }
        history.sort_by_key(|watched| Reverse(watched.at));
        history.truncate(HISTORY_LIMIT);
        let new_history = history
            .iter()
            .filter(|watched| known_videos[&watched.video.id] >= original_len)
            .count();
        self.reindex_watched();

        let watch_later = Arc::make_mut(&mut self.watch_later);
        let sync = Arc::make_mut(&mut self.sync);
        let mut known_watch_later: HashSet<String> =
            watch_later.iter().map(|video| video.id.clone()).collect();
        let mut new_watch_later = 0;
        for video in import.watch_later {
            if watch_later.len() >= crate::backup::WATCH_LATER_LIMIT {
                break;
            }
            if !video.id.trim().is_empty() && known_watch_later.insert(video.id.clone()) {
                sync.mark_watch_later_added(&video.id, now);
                watch_later.push(video);
                new_watch_later += 1;
            }
        }
        if new_watch_later > 0 {
            self.reindex_watch_later();
        }

        let mut playlists_changed = false;
        for playlist in import.playlists {
            if !DevicePlaylist::is_local_id(&playlist.id)
                || playlist.id.len() <= LOCAL_PLAYLIST_PREFIX.len()
            {
                continue;
            }
            let name = playlist.name.trim();
            if name.is_empty() {
                continue;
            }
            if let Some(index) = self.playlist_index(&playlist.id) {
                let mut added_any = false;
                for video in playlist.videos {
                    if self.playlists[index].is_full() {
                        break;
                    }
                    if !video.id.is_empty() && !self.playlists[index].contains_video(&video.id) {
                        let pl = self.playlist_mut(index);
                        pl.video_ids.insert(video.id.clone());
                        pl.videos.push(video);
                        added_any = true;
                    }
                }
                if added_any {
                    Arc::make_mut(&mut self.sync).touch_playlist(&playlist.id, now);
                    playlists_changed = true;
                }
            } else if self.playlists.len() < PLAYLISTS_LIMIT {
                let mut seen = HashSet::new();
                let mut videos = Vec::new();
                for video in playlist.videos {
                    if videos.len() >= PLAYLIST_VIDEOS_LIMIT {
                        break;
                    }
                    if !video.id.is_empty() && seen.insert(video.id.clone()) {
                        videos.push(video);
                    }
                }
                let id = if DevicePlaylist::is_sync_id(&playlist.id) {
                    playlist.id
                } else {
                    DevicePlaylist::new_id()
                };
                Arc::make_mut(&mut self.sync).touch_playlist(&id, now);
                Arc::make_mut(&mut self.playlists).push(Arc::new(DevicePlaylist::new(
                    id,
                    name.to_owned(),
                    videos,
                )));
                playlists_changed = true;
            }
        }
        if playlists_changed {
            self.touch_playlists();
        }

        (new_subscriptions, new_history, new_watch_later)
    }
}
