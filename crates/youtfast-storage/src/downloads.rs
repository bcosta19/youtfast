//! Device-local download records. In-flight work is persisted as queued.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use youtfast_core::download::{DownloadError, DownloadQuality};
use youtfast_core::links::is_video_id;
use youtfast_core::model::{Chapter, Video};

/// Maximum number of records, including completed and failed downloads.
pub const MAX_DOWNLOADS: usize = 500;

/// The device's download history and restartable queue, oldest queued first.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Downloads {
    #[serde(default)]
    pub items: Vec<DownloadRecord>,
}

/// A video snapshot and local state, independent of the current account.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DownloadRecord {
    pub id: String,
    pub video: Video,
    #[serde(default)]
    pub quality: DownloadQuality,
    #[serde(default)]
    pub added_at: i64,
    #[serde(default)]
    pub state: DownloadState,
    #[serde(default)]
    pub meta: Option<OfflineMeta>,
    #[serde(default)]
    pub thumbnail: Option<PathBuf>,
    /// Sidecar subtitle files written next to the video when ffmpeg is unavailable.
    #[serde(default)]
    pub subtitles: Vec<PathBuf>,
    /// Files discovered during a removal whose cleanup could not finish.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deletion_retry_files: Vec<PathBuf>,
}

/// Durable states; live progress and waiting for YouTube are transient.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadState {
    Paused,
    Finished {
        path: PathBuf,
        bytes: u64,
        finished_at: i64,
    },
    Failed {
        error: DownloadError,
    },
    #[serde(other)]
    #[default]
    Queued,
}

impl DownloadState {
    /// Whether this record can be pruned to make room for more downloads.
    pub fn terminal(&self) -> bool {
        matches!(self, Self::Finished { .. } | Self::Failed { .. })
    }
}

/// Watch page data captured at download time for offline use.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OfflineMeta {
    pub description: String,
    pub chapters: Vec<Chapter>,
    pub upload_date: Option<String>,
    pub views: Option<u64>,
    pub channel_id: Option<String>,
}

impl Downloads {
    /// Reads the queue, preserving invalid JSON before defaults are writable.
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let mut downloads: Self = crate::paths::load_json(path, "downloads")?;
        let mut seen = HashSet::new();
        downloads.items.retain(|item| {
            is_video_id(&item.id) && item.id == item.video.id && seen.insert(item.id.clone())
        });
        for item in &mut downloads.items {
            item.quality = item.quality.supported();
        }
        while downloads.items.len() > MAX_DOWNLOADS && downloads.prune_oldest(|_| false) {}
        Ok(downloads)
    }

    /// Atomically replaces the queue snapshot.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        crate::paths::save_json(path, self)
    }

    /// Finds the record for a video.
    pub fn get(&self, id: &str) -> Option<&DownloadRecord> {
        self.items.iter().find(|item| item.id == id)
    }

    /// Finds the record to update for a video.
    pub fn get_mut(&mut self, id: &str) -> Option<&mut DownloadRecord> {
        self.items.iter_mut().find(|item| item.id == id)
    }

    /// Returns the recorded media path without touching the filesystem.
    pub fn finished(&self, id: &str) -> Option<&Path> {
        match &self.get(id)?.state {
            DownloadState::Finished { path, .. } => Some(path),
            _ => None,
        }
    }

    /// Whether the video is already in the list, independent of quality.
    pub fn contains(&self, id: &str) -> bool {
        self.get(id).is_some()
    }

    /// Adds a uniquely identified record without evicting unfinished work.
    pub fn insert(&mut self, item: DownloadRecord) -> bool {
        self.insert_protecting(item, |_| false)
    }

    /// Inserts a record while keeping terminal records involved in an active operation.
    pub fn insert_protecting(
        &mut self,
        mut item: DownloadRecord,
        protected: impl Fn(&DownloadRecord) -> bool,
    ) -> bool {
        if !is_video_id(&item.id) || item.id != item.video.id || self.contains(&item.id) {
            return false;
        }
        item.quality = item.quality.supported();
        if self.items.len() >= MAX_DOWNLOADS
            && (self.items.len() > MAX_DOWNLOADS || !self.prune_oldest(protected))
        {
            return false;
        }
        self.items.push(item);
        true
    }

    /// Removes the record for `id`, returning it when present.
    pub fn remove(&mut self, id: &str) -> Option<DownloadRecord> {
        let index = self.items.iter().position(|item| item.id == id)?;
        Some(self.items.remove(index))
    }

    /// Removes every finished record, leaving active, queued, paused, and failed ones.
    pub fn clear_finished(&mut self) -> usize {
        let before = self.items.len();
        self.items
            .retain(|item| !matches!(item.state, DownloadState::Finished { .. }));
        before - self.items.len()
    }

    /// Moves a queued record `id` to position `to` among the records selected by
    /// `is_queued`, keeping all other records in place. Returns the updated queued
    /// ID order if the order changed.
    pub fn reorder_queued(
        &mut self,
        id: &str,
        to: usize,
        mut is_queued: impl FnMut(&DownloadRecord) -> bool,
    ) -> Option<Vec<String>> {
        let slots: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| is_queued(item).then_some(idx))
            .collect();
        let from_slot = slots.iter().position(|&idx| self.items[idx].id == id)?;
        let to_slot = to.min(slots.len().saturating_sub(1));
        if from_slot == to_slot {
            return None;
        }
        if from_slot < to_slot {
            for pos in from_slot..to_slot {
                self.items.swap(slots[pos], slots[pos + 1]);
            }
        } else {
            for pos in (to_slot..from_slot).rev() {
                self.items.swap(slots[pos], slots[pos + 1]);
            }
        }
        Some(
            slots
                .into_iter()
                .map(|idx| self.items[idx].id.clone())
                .collect(),
        )
    }

    fn prune_oldest(&mut self, protected: impl Fn(&DownloadRecord) -> bool) -> bool {
        let Some(index) = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.state.terminal() && !protected(item))
            .min_by_key(|(_, item)| item.added_at)
            .map(|(index, _)| index)
        else {
            return false;
        };
        self.items.remove(index);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn record(n: usize, state: DownloadState) -> DownloadRecord {
        let id = format!("{n:011}");
        DownloadRecord {
            video: Video::from_id(id.clone()),
            id,
            quality: DownloadQuality::Audio,
            added_at: n as i64,
            state,
            meta: None,
            thumbnail: None,
            subtitles: Vec::new(),
            deletion_retry_files: Vec::new(),
        }
    }

    fn test_dir() -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!(
                "download-storage-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn preserves_progressable_and_finished_records_across_restart() {
        let dir = test_dir();
        let path = dir.join("downloads.json");
        let mut finished = record(
            3,
            DownloadState::Finished {
                path: dir.join("recorded title with spaces.mp4"),
                bytes: 4096,
                finished_at: 24,
            },
        );
        finished.meta = Some(OfflineMeta {
            description: "A saved description".into(),
            ..OfflineMeta::default()
        });
        let downloads = Downloads {
            items: vec![
                record(1, DownloadState::Queued),
                record(2, DownloadState::Paused),
                finished,
            ],
        };
        downloads.save(&path).unwrap();
        assert_eq!(Downloads::load(&path).unwrap(), downloads);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn capacity_evicts_oldest_terminal_and_refuses_to_drop_active() {
        let mut downloads = Downloads::default();
        let failed = DownloadState::Failed {
            error: DownloadError::Other,
        };
        for n in 0..MAX_DOWNLOADS {
            let state = if n == 1 || n == 2 {
                failed.clone()
            } else {
                DownloadState::Queued
            };
            assert!(downloads.insert(record(n, state)));
        }
        let new = record(MAX_DOWNLOADS, DownloadState::Queued);
        assert!(downloads.insert(new.clone()));
        assert!(downloads.contains("00000000000"));
        assert!(!downloads.contains("00000000001"));
        assert!(downloads.contains("00000000002"));
        assert!(!downloads.insert(new));
        assert!(downloads.insert(record(MAX_DOWNLOADS + 1, DownloadState::Paused)));
        assert!(!downloads.insert(record(MAX_DOWNLOADS + 2, DownloadState::Queued)));
    }

    #[test]
    fn invalid_json_is_saved_before_defaults_can_overwrite_it() {
        let dir = test_dir();
        let path = dir.join("downloads.json");
        fs::write(&path, b"invalid JSON").unwrap();
        assert!(Downloads::load(&path).unwrap().items.is_empty());
        Downloads::default().save(&path).unwrap();
        assert!(
            fs::read_dir(&dir)
                .unwrap()
                .any(|entry| { fs::read(entry.unwrap().path()).unwrap() == b"invalid JSON" })
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unknown_state_loads_as_queued_and_clear_finished_keeps_others() {
        let state: DownloadState = serde_json::from_str("\"downloading\"").unwrap();
        assert_eq!(state, DownloadState::Queued);

        let mut downloads = Downloads {
            items: vec![
                record(1, DownloadState::Queued),
                record(
                    2,
                    DownloadState::Finished {
                        path: PathBuf::from("a.mp4"),
                        bytes: 100,
                        finished_at: 10,
                    },
                ),
                record(
                    3,
                    DownloadState::Failed {
                        error: DownloadError::Network,
                    },
                ),
            ],
        };
        assert_eq!(downloads.clear_finished(), 1);
        assert_eq!(downloads.items.len(), 2);
        assert!(downloads.remove("00000000001").is_some());
        assert_eq!(downloads.items.len(), 1);
    }

    #[test]
    fn old_downloads_json_without_subtitles_deserializes_with_empty_subtitles() {
        let legacy = r#"{
            "items": [{
                "id": "dQw4w9WgXcQ",
                "video": { "id": "dQw4w9WgXcQ", "title": "Legacy", "channel": null, "channel_id": null, "channel_avatar": null, "duration": 60.0, "views": null, "published": null, "published_at": null, "live": false, "short": false, "members_only": null },
                "quality": "single",
                "added_at": 100,
                "state": { "finished": { "path": "/videos/Legacy [dQw4w9WgXcQ].mp4", "bytes": 1234, "finished_at": 120 } },
                "meta": null,
                "thumbnail": null
            }]
        }"#;
        let parsed: Downloads = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.items.len(), 1);
        assert!(parsed.items[0].subtitles.is_empty());
    }

    #[test]
    fn reorder_queued_moves_records_without_disturbing_other_states() {
        let mut downloads = Downloads {
            items: vec![
                record(
                    0,
                    DownloadState::Finished {
                        path: PathBuf::from("done.mp4"),
                        bytes: 10,
                        finished_at: 1,
                    },
                ),
                record(1, DownloadState::Queued),
                record(2, DownloadState::Paused),
                record(3, DownloadState::Queued),
                record(4, DownloadState::Queued),
            ],
        };
        let is_queued = |r: &DownloadRecord| matches!(r.state, DownloadState::Queued);

        // Move last queued item (4) to top (0).
        let order = downloads
            .reorder_queued("00000000004", 0, is_queued)
            .unwrap();
        assert_eq!(order, ["00000000004", "00000000001", "00000000003"]);
        assert_eq!(downloads.items[0].id, "00000000000");
        assert_eq!(downloads.items[2].id, "00000000002");

        // Move down: 4 from 0 to 1.
        let order = downloads
            .reorder_queued("00000000004", 1, is_queued)
            .unwrap();
        assert_eq!(order, ["00000000001", "00000000004", "00000000003"]);

        // Move up: 3 from 2 to 1.
        let order = downloads
            .reorder_queued("00000000003", 1, is_queued)
            .unwrap();
        assert_eq!(order, ["00000000001", "00000000003", "00000000004"]);

        // Non-queued or no-op returns None.
        assert_eq!(downloads.reorder_queued("00000000002", 0, is_queued), None);
        assert_eq!(downloads.reorder_queued("00000000001", 0, is_queued), None);
    }
}
