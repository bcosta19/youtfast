//! The library's device sync snapshot and its Last-Write-Wins merge.

use std::sync::Arc;

use super::merge::{
    merge_channel_set, merge_hidden_set, merge_history_set, merge_playlist_set,
    merge_watch_later_set,
};
use super::{BLOCKED_CHANNELS_LIMIT, DevicePlaylist, Library, Watched};
use crate::sync::{SYNC_VERSION, SyncOutcome, SyncSnapshot};
use youtfast_core::model::Channel;

impl Library {
    /// Exports a portable device snapshot for P2P sync, omitting accounts,
    /// sessions, alert timestamps, and avatar URLs.
    pub fn sync_snapshot(&self, listen_port: u16) -> SyncSnapshot {
        let subscriptions = self
            .subscriptions
            .iter()
            .map(|channel| Channel {
                id: channel.id.clone(),
                name: channel.name.clone(),
                avatar: None,
            })
            .collect();
        let history = self
            .history
            .iter()
            .map(|watched| {
                let mut video = watched.video.clone();
                video.channel_avatar = None;
                Watched {
                    video,
                    at: watched.at,
                    position: watched.position,
                    finished: watched.finished,
                }
            })
            .collect();
        let watch_later = self
            .watch_later
            .iter()
            .map(|video| {
                let mut video = video.clone();
                video.channel_avatar = None;
                video
            })
            .collect();
        let playlists = self
            .playlists()
            .map(|playlist| DevicePlaylist {
                id: playlist.id.clone(),
                name: playlist.name.clone(),
                videos: playlist
                    .videos
                    .iter()
                    .map(|video| {
                        let mut video = video.clone();
                        video.channel_avatar = None;
                        video
                    })
                    .collect(),
                video_ids: playlist.video_ids.clone(),
            })
            .collect();
        let blocked_channels = self
            .blocked_channels
            .iter()
            .map(|channel| Channel {
                id: channel.id.clone(),
                name: channel.name.clone(),
                avatar: None,
            })
            .collect();
        SyncSnapshot {
            version: SYNC_VERSION,
            listen_port,
            peers: Vec::new(),
            subscriptions,
            history,
            watch_later,
            playlists,
            hidden_videos: (*self.hidden_videos).clone(),
            blocked_channels,
            sync: (*self.sync).clone(),
        }
        .sanitized()
    }

    /// Last-Write-Wins merge of an incoming device snapshot. Devices converge
    /// on the same items, while each keeps its own playlist order.
    pub fn merge_sync(&mut self, incoming: SyncSnapshot) -> SyncOutcome {
        let incoming = incoming.sanitized();

        let old_subs = Arc::clone(&self.subscriptions);
        let old_hist = Arc::clone(&self.history);
        let old_wl = Arc::clone(&self.watch_later);
        let old_hidden = Arc::clone(&self.hidden_videos);
        let old_blocked = Arc::clone(&self.blocked_channels);
        let old_playlists: Vec<DevicePlaylist> = self.playlists().cloned().collect();
        let old_sync = Arc::clone(&self.sync);

        // 1. Subscriptions
        let (new_subs, new_sub_at, new_unsub_at) = merge_channel_set(
            &old_subs,
            &old_sync.subscribed_at,
            &old_sync.unsubscribed_at,
            &incoming.subscriptions,
            &incoming.sync.subscribed_at,
            &incoming.sync.unsubscribed_at,
            true,
            crate::backup::SUBSCRIPTIONS_LIMIT,
        );
        // 2. Watch later
        let (new_wl, new_wl_at, new_wl_rem) = merge_watch_later_set(
            &old_wl,
            &old_sync.watch_later_at,
            &old_sync.removed_watch_later,
            &incoming.watch_later,
            &incoming.sync.watch_later_at,
            &incoming.sync.removed_watch_later,
        );
        // 3. History & resume positions
        let merged_history =
            merge_history_set(&old_hist, &old_sync, &incoming.history, &incoming.sync);
        // 4. Device-local playlists
        let merged_playlists = merge_playlist_set(
            self.playlists(),
            &old_sync,
            &incoming.playlists,
            &incoming.sync,
        );
        // 5. Hidden videos
        let (new_hidden, new_hidden_at, new_hidden_cleared) = merge_hidden_set(
            &old_hidden,
            &old_sync.hidden_at,
            old_sync.hidden_cleared_at,
            &incoming.hidden_videos,
            &incoming.sync.hidden_at,
            incoming.sync.hidden_cleared_at,
        );
        // 6. Blocked channels
        let (new_blocked, new_blocked_at, new_unblocked_at) = merge_channel_set(
            &old_blocked,
            &old_sync.blocked_at,
            &old_sync.unblocked_at,
            &incoming.blocked_channels,
            &incoming.sync.blocked_at,
            &incoming.sync.unblocked_at,
            false,
            BLOCKED_CHANNELS_LIMIT,
        );

        let subscriptions_changed = new_subs != *old_subs;
        let history_changed = merged_history.history != *old_hist;
        let watch_later_changed = new_wl != *old_wl;
        let filters_changed = new_hidden != *old_hidden || new_blocked != *old_blocked;
        let playlists_changed = merged_playlists.playlists.len() != old_playlists.len()
            || merged_playlists
                .playlists
                .iter()
                .zip(old_playlists.iter())
                .any(|(a, b)| a != b);

        self.subscriptions = Arc::new(new_subs);
        self.watch_later = Arc::new(new_wl);
        self.history = Arc::new(merged_history.history);
        self.playlists = Arc::new(
            merged_playlists
                .playlists
                .into_iter()
                .map(|mut pl| {
                    pl.reindex_videos();
                    Arc::new(pl)
                })
                .collect(),
        );
        self.hidden_videos = Arc::new(new_hidden);
        self.blocked_channels = Arc::new(new_blocked);

        let sync = Arc::make_mut(&mut self.sync);
        sync.subscribed_at = new_sub_at;
        sync.unsubscribed_at = new_unsub_at;
        sync.watch_later_at = new_wl_at;
        sync.removed_watch_later = new_wl_rem;
        sync.position_at = merged_history.position_at;
        sync.removed_history = merged_history.removed;
        sync.history_cleared_at = merged_history.cleared_at;
        sync.playlists_at = merged_playlists.updated_at;
        sync.deleted_playlists = merged_playlists.deleted;
        sync.hidden_at = new_hidden_at;
        sync.hidden_cleared_at = new_hidden_cleared;
        sync.blocked_at = new_blocked_at;
        sync.unblocked_at = new_unblocked_at;

        if subscriptions_changed {
            self.reindex_subscriptions();
        }
        if watch_later_changed {
            self.reindex_watch_later();
        }
        if history_changed {
            self.reindex_watched();
        }
        if filters_changed {
            self.hidden_ids = Arc::new(self.hidden_videos.iter().cloned().collect());
            self.blocked_ids =
                Arc::new(self.blocked_channels.iter().map(|c| c.id.clone()).collect());
            self.touch_filters();
        }
        if playlists_changed {
            self.touch_playlists();
        }

        let changed = subscriptions_changed
            || history_changed
            || watch_later_changed
            || playlists_changed
            || filters_changed
            || *self.sync != *old_sync;

        SyncOutcome {
            changed,
            history_changed,
            subscriptions_changed,
            filters_changed,
            playlists_changed,
        }
    }
}
