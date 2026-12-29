//! The stored form of `library.json` and how it becomes a normalized [`Library`].

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::Deserialize;

use super::{Account, DevicePlaylist, Library, Watched};
use crate::sync::SyncMetadata;
use youtfast_core::model::{AccountSource, Channel, Video};

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct RawLibrary {
    subscriptions: Vec<Channel>,
    history: Vec<Watched>,
    watch_later: Vec<Video>,
    accounts: Vec<Account>,
    last_account_id: u32,
    active_account: Option<u32>,
    alerts_seen_at: Option<i64>,
    alerts_notified_at: Option<i64>,
    alerts_seen_ids: Vec<String>,
    alerts_notified_ids: Vec<String>,
    hidden_videos: Vec<String>,
    blocked_channels: Vec<Channel>,
    sync: SyncMetadata,
    open_tabs: Vec<Video>,
    account: Option<AccountSource>,
    playlists: Vec<DevicePlaylist>,
}

impl From<RawLibrary> for Library {
    fn from(mut raw: RawLibrary) -> Self {
        super::bound_alert_ids(&mut raw.alerts_seen_ids);
        super::bound_alert_ids(&mut raw.alerts_notified_ids);
        let mut library = Self {
            subscriptions: Arc::new(raw.subscriptions),
            history: Arc::new(raw.history),
            watch_later: Arc::new(raw.watch_later),
            playlists: Arc::new(raw.playlists.into_iter().map(Arc::new).collect()),
            last_account_id: raw.last_account_id.max(
                raw.accounts
                    .iter()
                    .map(|account| account.id)
                    .max()
                    .unwrap_or(0),
            ),
            accounts: raw.accounts,
            active_account: raw.active_account,
            alerts_seen_at: raw.alerts_seen_at,
            alerts_notified_at: raw.alerts_notified_at,
            alerts_seen_ids: Arc::new(raw.alerts_seen_ids),
            alerts_notified_ids: Arc::new(raw.alerts_notified_ids),
            hidden_videos: Arc::new(raw.hidden_videos),
            blocked_channels: Arc::new(raw.blocked_channels),
            sync: Arc::new(raw.sync),
            open_tabs: Arc::new(super::normalize_open_tabs(raw.open_tabs)),
            migrated_playlist_ids: false,
            account: raw.account,
            watched_ids: Arc::new(HashMap::new()),
            history_stamp: 0,
            subscriptions_stamp: 0,
            watch_later_stamp: 0,
            playlists_stamp: 0,
            filters_stamp: 0,
            subscribed_ids: Arc::new(HashSet::new()),
            watch_later_ids: Arc::new(HashSet::new()),
            hidden_ids: Arc::new(HashSet::new()),
            blocked_ids: Arc::new(HashSet::new()),
        };
        library.reindex_subscriptions();
        library.reindex_watch_later();
        library.reindex_watched();
        library.reindex_filters();
        library.sanitize_playlists();
        library.migrate_playlist_ids();
        library
    }
}
