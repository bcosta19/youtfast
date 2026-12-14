//! Device-local playlists: their storage bounds, identities and edits.

use std::collections::HashSet;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::{LOCAL_PLAYLIST_PREFIX, Library, PLAYLIST_VIDEOS_LIMIT, PLAYLISTS_LIMIT};
use youtfast_core::model::Video;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(from = "RawDevicePlaylist")]
pub struct DevicePlaylist {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub videos: Vec<Video>,
    #[serde(skip)]
    pub(super) video_ids: HashSet<String>,
}

impl PartialEq for DevicePlaylist {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.name == other.name && self.videos == other.videos
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawDevicePlaylist {
    id: String,
    name: String,
    videos: Vec<Video>,
}

impl From<RawDevicePlaylist> for DevicePlaylist {
    fn from(raw: RawDevicePlaylist) -> Self {
        Self::new(raw.id, raw.name, raw.videos)
    }
}

impl DevicePlaylist {
    /// Builds a [`DevicePlaylist`] and populates its $O(1)$ `video_ids` index.
    pub fn new(id: String, name: String, videos: Vec<Video>) -> Self {
        let mut playlist = Self {
            id,
            name,
            videos,
            video_ids: HashSet::new(),
        };
        playlist.reindex_videos();
        playlist
    }

    /// Whether `video_id` is in this playlist ($O(1)$ lookup).
    pub fn contains_video(&self, video_id: &str) -> bool {
        self.video_ids.contains(video_id)
    }

    pub(super) fn reindex_videos(&mut self) {
        self.video_ids = self.videos.iter().map(|video| video.id.clone()).collect();
    }

    /// Whether `id` names a playlist stored on this computer rather than on YouTube.
    pub fn is_local_id(id: &str) -> bool {
        id.starts_with(LOCAL_PLAYLIST_PREFIX)
    }

    /// Whether additional videos no longer fit in this playlist.
    pub fn is_full(&self) -> bool {
        self.videos.len() >= PLAYLIST_VIDEOS_LIMIT
    }

    /// Only globally unique playlist IDs are accepted on the sync wire.
    pub(crate) fn is_sync_id(id: &str) -> bool {
        id.strip_prefix("local-u").is_some_and(|suffix| {
            suffix.len() == 32
                && suffix
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
    }

    pub(super) fn new_id() -> String {
        format!("{LOCAL_PLAYLIST_PREFIX}u{:032x}", rand::random::<u128>())
    }
}

impl Library {
    /// Drops malformed or duplicate playlist entries and clamps to storage bounds.
    pub(super) fn sanitize_playlists(&mut self) {
        let mut seen_ids = HashSet::new();
        let mut kept = 0;
        Arc::make_mut(&mut self.playlists).retain_mut(|playlist| {
            if kept >= PLAYLISTS_LIMIT
                || !DevicePlaylist::is_local_id(&playlist.id)
                || playlist.id.len() <= LOCAL_PLAYLIST_PREFIX.len()
            {
                return false;
            }
            let name = playlist.name.trim();
            if name.is_empty() || !seen_ids.insert(playlist.id.clone()) {
                return false;
            }
            let trimmed_name = (name.len() != playlist.name.len()).then(|| name.to_owned());
            let playlist = Arc::make_mut(playlist);
            if let Some(name) = trimmed_name {
                playlist.name = name;
            }
            let mut seen_videos = HashSet::new();
            playlist
                .videos
                .retain(|video| !video.id.is_empty() && seen_videos.insert(video.id.clone()));
            playlist.videos.truncate(PLAYLIST_VIDEOS_LIMIT);
            playlist.reindex_videos();
            kept += 1;
            true
        });
        self.touch_playlists();
    }

    /// Older IDs were unique only on the device that allocated them. Re-key
    /// each retained playlist without treating a number from another device
    /// as the same playlist. Legacy tombstones cannot name any wire ID.
    pub(super) fn migrate_playlist_ids(&mut self) {
        let sync = Arc::make_mut(&mut self.sync);
        for playlist in Arc::make_mut(&mut self.playlists) {
            if !DevicePlaylist::is_sync_id(&playlist.id) {
                let playlist = Arc::make_mut(playlist);
                let old_id = std::mem::replace(&mut playlist.id, DevicePlaylist::new_id());
                self.migrated_playlist_ids = true;
                if let Some(at) = sync.playlists_at.remove(&old_id) {
                    sync.playlists_at.insert(playlist.id.clone(), at);
                }
            }
        }
        sync.playlists_at
            .retain(|id, _| DevicePlaylist::is_sync_id(id));
        sync.deleted_playlists
            .retain(|id, _| DevicePlaylist::is_sync_id(id));
    }

    /// Whether another device playlist can be allocated.
    pub fn can_create_playlist(&self) -> bool {
        self.playlists.len() < PLAYLISTS_LIMIT
    }

    /// Creates a new device-local playlist and returns its `local-` ID.
    pub fn create_playlist(&mut self, name: &str) -> Option<String> {
        let name = name.trim();
        if name.is_empty() || self.playlists.len() >= PLAYLISTS_LIMIT {
            return None;
        }
        let id = DevicePlaylist::new_id();
        Arc::make_mut(&mut self.sync).touch_playlist(&id, youtfast_core::util::now());
        Arc::make_mut(&mut self.playlists).push(Arc::new(DevicePlaylist::new(
            id.clone(),
            name.to_owned(),
            Vec::new(),
        )));
        self.touch_playlists();
        Some(id)
    }

    /// Renames a device-local playlist. Returns `false` if missing or blank.
    pub fn rename_playlist(&mut self, id: &str, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        let Some(index) = self.playlist_index(id) else {
            return false;
        };
        self.playlist_mut(index).name = name.to_owned();
        Arc::make_mut(&mut self.sync).touch_playlist(id, youtfast_core::util::now());
        self.touch_playlists();
        true
    }

    /// Removes a device-local playlist by ID.
    pub fn delete_playlist(&mut self, id: &str) -> bool {
        let Some(index) = self.playlist_index(id) else {
            return false;
        };
        Arc::make_mut(&mut self.playlists).remove(index);
        // Legacy libraries may not yet have a high-water mark.
        Arc::make_mut(&mut self.sync).mark_playlist_deleted(id, youtfast_core::util::now());
        self.touch_playlists();
        true
    }

    /// Iterates over device-only playlists in creation order.
    pub fn playlists(&self) -> impl ExactSizeIterator<Item = &DevicePlaylist> {
        self.playlists.iter().map(Arc::as_ref)
    }

    /// Returns a device-local playlist by ID.
    pub fn playlist(&self, id: &str) -> Option<&DevicePlaylist> {
        self.playlists().find(|playlist| playlist.id == id)
    }

    pub(super) fn playlist_index(&self, id: &str) -> Option<usize> {
        self.playlists().position(|playlist| playlist.id == id)
    }

    pub(super) fn playlist_mut(&mut self, index: usize) -> &mut DevicePlaylist {
        Arc::make_mut(&mut Arc::make_mut(&mut self.playlists)[index])
    }

    /// Whether `video_id` is in the device-local playlist `playlist_id`.
    pub fn in_playlist(&self, playlist_id: &str, video_id: &str) -> bool {
        self.playlist(playlist_id)
            .is_some_and(|playlist| playlist.contains_video(video_id))
    }

    /// Whether `video_id` appears in any device-local playlist ($O(P)$).
    pub fn in_any_playlist(&self, video_id: &str) -> bool {
        self.playlists()
            .any(|playlist| playlist.contains_video(video_id))
    }

    /// Appends `video` to `playlist_id`, deduplicating by `video.id` and respecting bounds.
    pub fn add_to_playlist(&mut self, playlist_id: &str, video: Video) -> bool {
        if video.id.is_empty() {
            return false;
        }
        let Some(index) = self.playlist_index(playlist_id) else {
            return false;
        };
        let playlist = &self.playlists[index];
        if playlist.is_full() || playlist.contains_video(&video.id) {
            return false;
        }
        let playlist = self.playlist_mut(index);
        playlist.video_ids.insert(video.id.clone());
        playlist.videos.push(video);
        Arc::make_mut(&mut self.sync).touch_playlist(playlist_id, youtfast_core::util::now());
        self.touch_playlists();
        true
    }

    /// Removes `video_id` from `playlist_id`.
    pub fn remove_from_playlist(&mut self, playlist_id: &str, video_id: &str) -> bool {
        let Some(index) = self.playlist_index(playlist_id) else {
            return false;
        };
        if !self.playlists[index].contains_video(video_id) {
            return false;
        }
        let Some(row) = self.playlists[index]
            .videos
            .iter()
            .position(|video| video.id == video_id)
        else {
            return false;
        };
        let playlist = self.playlist_mut(index);
        playlist.videos.remove(row);
        playlist.video_ids.remove(video_id);
        Arc::make_mut(&mut self.sync).touch_playlist(playlist_id, youtfast_core::util::now());
        self.touch_playlists();
        true
    }

    /// Ensures `video` is present (`saved = true`) or absent (`saved = false`) in `playlist_id`.
    pub fn set_in_playlist(&mut self, playlist_id: &str, video: Video, saved: bool) -> bool {
        if saved {
            self.add_to_playlist(playlist_id, video)
        } else {
            self.remove_from_playlist(playlist_id, &video.id)
        }
    }

    /// Reorders a video within `playlist_id` from index `from` to `to`.
    pub fn move_playlist_video(&mut self, playlist_id: &str, from: usize, to: usize) -> bool {
        let Some(index) = self.playlist_index(playlist_id) else {
            return false;
        };
        let len = self.playlists[index].videos.len();
        if from < len && to < len && from != to {
            let videos = &mut self.playlist_mut(index).videos;
            let video = videos.remove(from);
            videos.insert(to, video);
            Arc::make_mut(&mut self.sync).touch_playlist(playlist_id, youtfast_core::util::now());
            self.touch_playlists();
            true
        } else {
            false
        }
    }
}
