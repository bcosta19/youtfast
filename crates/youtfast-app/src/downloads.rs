//! Device-local download state, queue actions, and offline playback helpers.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use youtfast_backend::{Command, DownloadControl, DownloadEvent, DownloadJob};
use youtfast_core::download::{DownloadProgress, DownloadQuality, DownloadSpeedLimit};
use youtfast_core::links::is_video_id;
use youtfast_core::model::{Channel, Details, Span, Video, View};
use youtfast_core::util;
use youtfast_storage::downloads::{DownloadRecord, DownloadState};

use crate::{Action, App, State};

/// Maximum number of videos queued from a single "Download all" action.
pub const MAX_BATCH_DOWNLOAD: usize = 200;

/// Transient runtime status for a download in flight or waiting on YouTube.
#[derive(Clone, Debug, PartialEq)]
pub enum DownloadStatus {
    Waiting,
    Downloading(DownloadProgress),
    Merging,
}

/// Summary of a video's download state for watch buttons and card menus.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DownloadButtonState {
    None,
    Queued,
    Waiting,
    Downloading(Option<f32>),
    Merging,
    Paused,
    Finished,
    Failed,
}

/// A pending "Download all" batch awaiting user confirmation.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingDownloadAll {
    pub videos: Vec<Video>,
    pub quality: DownloadQuality,
}

impl State {
    /// Resolves the quality for a new download, falling back to single-file
    /// when no quality was requested explicitly and ffmpeg is absent.
    pub fn effective_download_quality(
        &self,
        requested: Option<DownloadQuality>,
    ) -> DownloadQuality {
        let quality = requested
            .unwrap_or(self.settings.downloads.quality)
            .supported();
        if requested.is_none()
            && quality.needs_ffmpeg()
            && self.download_tools.is_some_and(|tools| !tools.ffmpeg)
        {
            DownloadQuality::Single
        } else {
            quality
        }
    }

    /// Deduplicates `videos`, drops items already downloaded or queued/paused,
    /// and bounds the batch to [`MAX_BATCH_DOWNLOAD`].
    pub fn prepare_download_batch(
        &self,
        videos: Vec<Video>,
        quality: Option<DownloadQuality>,
    ) -> PendingDownloadAll {
        let quality = self.effective_download_quality(quality);
        let mut seen = HashSet::new();
        let mut filtered = Vec::new();
        for video in videos {
            if filtered.len() >= MAX_BATCH_DOWNLOAD {
                break;
            }
            if !is_video_id(&video.id) || !seen.insert(video.id.clone()) {
                continue;
            }
            if let Some(existing) = self.downloads.get(&video.id)
                && !matches!(existing.state, DownloadState::Failed { .. })
            {
                continue;
            }
            filtered.push(video);
        }
        PendingDownloadAll {
            videos: filtered,
            quality,
        }
    }

    /// Returns the finished local media path when it still exists on disk.
    pub fn local_download_file(&self, id: &str) -> Option<PathBuf> {
        self.downloads
            .finished(id)
            .filter(|path| path.is_file())
            .map(Path::to_path_buf)
    }

    /// Returns existing sidecar subtitle file paths recorded for a downloaded video.
    pub fn local_download_subtitles(&self, id: &str) -> Vec<String> {
        self.downloads
            .get(id)
            .map(|record| {
                record
                    .subtitles
                    .iter()
                    .filter(|path| path.is_file())
                    .map(|path| path.to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Builds watch-page [`Details`] from saved download metadata for offline use.
    pub fn offline_details_for(&self, id: &str) -> Option<Details> {
        let record = self.downloads.get(id)?;
        if !matches!(record.state, DownloadState::Finished { .. }) && record.meta.is_none() {
            return None;
        }
        let meta = record.meta.as_ref();
        let channel_id = meta
            .and_then(|m| m.channel_id.clone())
            .or_else(|| record.video.channel_id.clone())
            .unwrap_or_default();
        let channel_name = record.video.channel.clone().unwrap_or_default();
        let description = meta
            .map(|m| m.description.as_str())
            .filter(|text| !text.is_empty())
            .map(|text| vec![Span::Text(text.to_owned())])
            .unwrap_or_default();
        Some(Details {
            id: record.id.clone(),
            title: record.video.title.clone(),
            channel: Channel {
                id: channel_id,
                name: channel_name,
                avatar: record.video.channel_avatar.clone(),
            },
            subscribers: None,
            views: meta
                .and_then(|m| m.views)
                .or(record.video.views)
                .unwrap_or(0),
            likes: None,
            published: meta
                .and_then(|m| m.upload_date.clone())
                .or_else(|| record.video.published.clone()),
            published_date: meta.and_then(|m| m.upload_date.clone()),
            live: false,
            members_only: record.video.members_only,
            description,
            chapters: meta.map(|m| m.chapters.clone()).unwrap_or_default(),
            related: Vec::new(),
            comments_token: None,
            comment_count: None,
            visitor_data: None,
        })
    }

    /// Classifies a video's current download state for buttons and context menus.
    pub fn download_button_state(&self, id: &str) -> DownloadButtonState {
        if let Some(status) = self.download_status.get(id) {
            return match status {
                DownloadStatus::Waiting => DownloadButtonState::Waiting,
                DownloadStatus::Downloading(progress) => {
                    DownloadButtonState::Downloading(progress.fraction)
                }
                DownloadStatus::Merging => DownloadButtonState::Merging,
            };
        }
        match self.downloads.get(id).map(|record| &record.state) {
            Some(DownloadState::Queued) => DownloadButtonState::Queued,
            Some(DownloadState::Paused) => DownloadButtonState::Paused,
            Some(DownloadState::Finished { .. }) => DownloadButtonState::Finished,
            Some(DownloadState::Failed { .. }) => DownloadButtonState::Failed,
            None => DownloadButtonState::None,
        }
    }

    /// Number of downloads currently transferring or merging.
    pub fn active_downloads_count(&self) -> usize {
        self.download_status
            .values()
            .filter(|status| {
                matches!(
                    status,
                    DownloadStatus::Downloading(_) | DownloadStatus::Merging
                )
            })
            .count()
    }

    /// Whether any download is paused waiting on YouTube's request circuit.
    pub fn downloads_waiting(&self) -> bool {
        self.download_status
            .values()
            .any(|status| matches!(status, DownloadStatus::Waiting))
    }

    /// Aggregate progress fraction (0..1) and maximum remaining ETA across active jobs.
    pub fn aggregate_download_progress(&self) -> Option<(f32, Option<u64>)> {
        let mut count = 0usize;
        let mut sum = 0.0f32;
        let mut max_eta: Option<u64> = None;
        for status in self.download_status.values() {
            match status {
                DownloadStatus::Downloading(progress) => {
                    count += 1;
                    sum += progress.fraction.unwrap_or(0.0);
                    if let Some(eta) = progress.eta {
                        max_eta = Some(max_eta.map_or(eta, |cur| cur.max(eta)));
                    }
                }
                DownloadStatus::Merging => {
                    count += 1;
                    sum += 0.99;
                }
                DownloadStatus::Waiting => {}
            }
        }
        (count > 0).then(|| ((sum / count as f32).clamp(0.0, 1.0), max_eta))
    }

    /// Whether there are any active or queued downloads that can be paused.
    pub fn has_pausable_downloads(&self) -> bool {
        !self.download_status.is_empty()
            || self
                .downloads
                .items
                .iter()
                .any(|item| matches!(item.state, DownloadState::Queued))
    }

    /// Whether there are any paused downloads that can be resumed.
    pub fn has_resumable_downloads(&self) -> bool {
        self.downloads
            .items
            .iter()
            .any(|item| matches!(item.state, DownloadState::Paused))
    }

    /// Whether any finished downloads exist to clear.
    pub fn has_finished_downloads(&self) -> bool {
        self.downloads
            .items
            .iter()
            .any(|item| matches!(item.state, DownloadState::Finished { .. }))
    }

    /// Jobs to re-enqueue at startup (or when enabling downloads): only `Queued` records.
    pub fn queued_downloads_to_start(&self) -> Vec<DownloadJob> {
        if !self.settings.downloads.enabled {
            return Vec::new();
        }
        self.downloads
            .items
            .iter()
            .filter(|record| matches!(record.state, DownloadState::Queued))
            .map(|record| self.make_download_job(record))
            .collect()
    }

    /// Reorders a queued download record to position `to` among pending queued
    /// records (leaving active/paused/finished/failed records in place).
    /// Returns the new queued ID order if anything moved.
    pub fn move_download(&mut self, id: &str, to: usize) -> Option<Vec<String>> {
        let active = &self.download_status;
        self.downloads.reorder_queued(id, to, |record| {
            matches!(record.state, DownloadState::Queued) && !active.contains_key(&record.id)
        })
    }

    pub(crate) fn make_download_job(&self, record: &DownloadRecord) -> DownloadJob {
        let subtitle_languages = if self.settings.downloads.save_subtitles {
            crate::player::caption_languages(&self.settings)
        } else {
            Vec::new()
        };
        DownloadJob {
            id: record.id.clone(),
            video: record.video.clone(),
            quality: record.quality,
            folder: self.settings.downloads.folder(),
            notify: self.settings.downloads.notify,
            language: self.settings.language,
            subtitles: self.settings.downloads.save_subtitles,
            subtitle_languages,
        }
    }
}
