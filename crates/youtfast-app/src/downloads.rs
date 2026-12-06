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

    /// Whether a batch (Download all, the selection bar) may queue `video`:
    /// a real video id, not a live or upcoming stream, and not already queued
    /// or saved (a failed download can be retried).
    pub fn batch_download_eligible(&self, video: &Video) -> bool {
        is_video_id(&video.id)
            && !video.live
            && self
                .downloads
                .get(&video.id)
                .is_none_or(|existing| matches!(existing.state, DownloadState::Failed { .. }))
    }

    /// Deduplicates `videos`, drops the ones [`Self::batch_download_eligible`]
    /// rejects, and bounds the batch to [`MAX_BATCH_DOWNLOAD`].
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
            if !self.batch_download_eligible(&video) || !seen.insert(video.id.clone()) {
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

    /// Drops the "waiting for YouTube" status of a job the manager queued
    /// again; any other transient status is newer and stays.
    pub fn release_waiting_download(&mut self, id: &str) {
        if matches!(self.download_status.get(id), Some(DownloadStatus::Waiting)) {
            self.download_status.remove(id);
        }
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

impl App {
    /// Checks download tools, applies concurrency and speed limit, and resumes queued jobs at startup.
    pub(super) fn startup_downloads(&mut self) {
        // Looking for the tools runs `yt-dlp --version` and `ffmpeg -version`;
        // with downloads off, wait until the Downloads settings ask for them.
        if self.state.settings.downloads.enabled {
            self.check_download_tools();
        }
        self.backend
            .send(Command::DownloadControl(DownloadControl::SetParallel(
                self.state.settings.downloads.parallel,
            )));
        self.backend
            .send(Command::DownloadControl(DownloadControl::SetSpeedLimit(
                self.state.settings.downloads.speed_limit,
            )));
        for job in self.state.queued_downloads_to_start() {
            self.backend.send(Command::Download(Box::new(job)));
        }
    }

    /// Asks the backend to look for `yt-dlp` and `ffmpeg`, once per run.
    pub(super) fn check_download_tools(&mut self) {
        if !std::mem::replace(&mut self.state.download_tools_requested, true) {
            self.backend.send(Command::CheckDownloadTools);
        }
    }

    pub(super) fn save_downloads(&self) {
        self.backend.send(Command::SaveDownloads(Box::new(
            self.state.downloads.clone(),
        )));
    }

    fn enqueue_download(&mut self, video: Video, quality: DownloadQuality) -> bool {
        if !self.state.settings.downloads.enabled || !is_video_id(&video.id) {
            return false;
        }
        if let Some(existing) = self.state.downloads.get(&video.id) {
            if matches!(existing.state, DownloadState::Failed { .. }) {
                self.state.downloads.remove(&video.id);
            } else {
                return false;
            }
        }
        let record = DownloadRecord {
            id: video.id.clone(),
            video,
            quality: quality.supported(),
            added_at: util::now(),
            state: DownloadState::Queued,
            meta: None,
            thumbnail: None,
            subtitles: Vec::new(),
        };
        let job = self.state.make_download_job(&record);
        if !self.state.downloads.insert(record) {
            return false;
        }
        self.backend.send(Command::Download(Box::new(job)));
        true
    }

    pub(super) fn handle_download_event(&mut self, event: DownloadEvent) {
        match event {
            DownloadEvent::Waiting { id } => {
                if self.state.downloads.contains(&id) {
                    self.state
                        .download_status
                        .insert(id, DownloadStatus::Waiting);
                }
            }
            DownloadEvent::Queued { id } => self.state.release_waiting_download(&id),
            DownloadEvent::Started { id } => {
                if self.state.downloads.contains(&id) {
                    self.state
                        .download_status
                        .insert(id, DownloadStatus::Downloading(DownloadProgress::default()));
                }
            }
            DownloadEvent::Meta {
                id,
                meta,
                title,
                channel,
                duration,
                thumbnail,
            } => {
                if let Some(record) = self.state.downloads.get_mut(&id) {
                    if record.video.title.is_empty()
                        && let Some(title) = title.filter(|t| !t.is_empty())
                    {
                        record.video.title = title;
                    }
                    if record.video.channel.is_none()
                        && let Some(channel) = channel.filter(|c| !c.is_empty())
                    {
                        record.video.channel = Some(channel);
                    }
                    if record.video.channel_id.is_none() {
                        record.video.channel_id = meta.channel_id.clone();
                    }
                    if record.video.duration.is_none() {
                        record.video.duration = duration;
                    }
                    if record.video.views.is_none() {
                        record.video.views = meta.views;
                    }
                    record.meta = Some(*meta);
                    if let Some(thumbnail) = thumbnail {
                        record.thumbnail = Some(thumbnail);
                    }
                    self.save_downloads();
                }
            }
            DownloadEvent::Progress { id, progress } => {
                if self.state.downloads.contains(&id) {
                    self.state
                        .download_status
                        .insert(id, DownloadStatus::Downloading(progress));
                }
            }
            DownloadEvent::Merging { id } => {
                if self.state.downloads.contains(&id) {
                    self.state
                        .download_status
                        .insert(id, DownloadStatus::Merging);
                }
            }
            DownloadEvent::Finished {
                id,
                path,
                bytes,
                thumbnail,
                subtitles,
            } => {
                self.state.download_status.remove(&id);
                if let Some(record) = self.state.downloads.get_mut(&id) {
                    record.state = DownloadState::Finished {
                        path,
                        bytes,
                        finished_at: util::now(),
                    };
                    if let Some(thumbnail) = thumbnail {
                        record.thumbnail = Some(thumbnail);
                    }
                    record.subtitles = subtitles;
                    if self.state.view != View::Downloads {
                        self.state.downloads_unseen = true;
                    }
                    self.save_downloads();
                }
            }
            DownloadEvent::Failed { id, error } => {
                self.state.download_status.remove(&id);
                if let Some(record) = self.state.downloads.get_mut(&id) {
                    record.state = DownloadState::Failed { error };
                    self.save_downloads();
                }
            }
            DownloadEvent::Paused { id } => {
                self.state.download_status.remove(&id);
                if let Some(record) = self.state.downloads.get_mut(&id)
                    && !record.state.terminal()
                {
                    record.state = DownloadState::Paused;
                    self.save_downloads();
                }
            }
            // The action already removed the old record. A new download can
            // have been queued before this acknowledgement reaches the app.
            DownloadEvent::Cancelled { .. } => {}
        }
    }

    pub(super) fn download_single(&mut self, video: Video, quality: Option<DownloadQuality>) {
        let quality = self.state.effective_download_quality(quality);
        if self.enqueue_download(video, quality) {
            self.save_downloads();
        }
    }

    pub(super) fn request_download_all(
        &mut self,
        videos: Vec<Video>,
        quality: Option<DownloadQuality>,
    ) {
        if !self.state.settings.downloads.enabled {
            return;
        }
        let batch = self.state.prepare_download_batch(videos, quality);
        if batch.videos.is_empty() {
            return;
        }
        self.state.pending_download_all = Some(batch);
    }

    pub(super) fn confirm_download_all(&mut self) {
        let Some(batch) = self.state.pending_download_all.take() else {
            return;
        };
        let mut added = false;
        for video in batch.videos {
            added |= self.enqueue_download(video, batch.quality);
        }
        if added {
            self.save_downloads();
        }
        self.state.selection.clear();
    }

    pub(super) fn pause_download(&mut self, id: String) {
        self.backend
            .send(Command::DownloadControl(DownloadControl::Pause(id.clone())));
        if !self.state.download_status.contains_key(&id)
            && let Some(record) = self.state.downloads.get_mut(&id)
            && matches!(record.state, DownloadState::Queued)
        {
            record.state = DownloadState::Paused;
            self.save_downloads();
        }
    }

    pub(super) fn resume_download(&mut self, id: String) {
        if !self.state.settings.downloads.enabled {
            return;
        }
        let Some(record) = self.state.downloads.get_mut(&id) else {
            return;
        };
        if !matches!(record.state, DownloadState::Paused) {
            return;
        }
        record.state = DownloadState::Queued;
        let snapshot = record.clone();
        let job = self.state.make_download_job(&snapshot);
        self.backend.send(Command::Download(Box::new(job)));
        self.save_downloads();
    }

    pub(super) fn cancel_download(&mut self, id: String) {
        self.state.download_status.remove(&id);
        let removed = self.state.downloads.remove(&id).is_some();
        self.backend
            .send(Command::DownloadControl(DownloadControl::Cancel(id)));
        if removed {
            self.save_downloads();
        }
    }

    pub(super) fn retry_download(&mut self, id: String) {
        if !self.state.settings.downloads.enabled {
            return;
        }
        let Some(record) = self.state.downloads.get_mut(&id) else {
            return;
        };
        if !matches!(record.state, DownloadState::Failed { .. }) {
            return;
        }
        record.state = DownloadState::Queued;
        let snapshot = record.clone();
        let job = self.state.make_download_job(&snapshot);
        self.backend.send(Command::Download(Box::new(job)));
        self.save_downloads();
    }

    pub(super) fn remove_download(&mut self, id: String, delete_file: bool) {
        let was_active = self.state.download_status.remove(&id).is_some();
        let Some(record) = self.state.downloads.remove(&id) else {
            return;
        };
        if was_active || matches!(record.state, DownloadState::Queued | DownloadState::Paused) {
            self.backend
                .send(Command::DownloadControl(DownloadControl::Cancel(id)));
        }
        if delete_file {
            let mut files = Vec::new();
            if let DownloadState::Finished { path, .. } = record.state {
                files.push(path);
            }
            files.extend(record.subtitles);
            if let Some(thumb) = record.thumbnail {
                files.push(thumb);
            }
            if !files.is_empty() {
                self.backend.send(Command::DeleteDownloadFiles(files));
            }
        }
        self.save_downloads();
    }

    pub(super) fn move_download(&mut self, id: String, to: usize) {
        if let Some(order) = self.state.move_download(&id, to) {
            self.save_downloads();
            self.backend
                .send(Command::DownloadControl(DownloadControl::Reorder(order)));
        }
    }

    pub(super) fn pause_all_downloads(&mut self) {
        self.backend
            .send(Command::DownloadControl(DownloadControl::PauseAll));
        let mut changed = false;
        for record in &mut self.state.downloads.items {
            if matches!(record.state, DownloadState::Queued)
                && !self.state.download_status.contains_key(&record.id)
            {
                record.state = DownloadState::Paused;
                changed = true;
            }
        }
        if changed {
            self.save_downloads();
        }
    }

    pub(super) fn resume_all_downloads(&mut self) {
        if !self.state.settings.downloads.enabled {
            return;
        }
        let mut to_send = Vec::new();
        for record in &mut self.state.downloads.items {
            if matches!(record.state, DownloadState::Paused) {
                record.state = DownloadState::Queued;
                to_send.push(record.clone());
            }
        }
        if !to_send.is_empty() {
            for record in to_send {
                let job = self.state.make_download_job(&record);
                self.backend.send(Command::Download(Box::new(job)));
            }
            self.save_downloads();
        }
    }

    pub(super) fn clear_finished_downloads(&mut self) {
        if self.state.downloads.clear_finished() > 0 {
            self.save_downloads();
        }
    }

    pub(super) fn play_download(&mut self, id: &str) {
        if let Some(video) = self
            .state
            .downloads
            .get(id)
            .map(|record| record.video.clone())
        {
            self.open(video);
        }
    }

    pub(super) fn show_download_in_folder(&self, id: &str) {
        if let Some(path) = self.state.downloads.finished(id) {
            self.backend.send(Command::ShowInFolder(path.to_path_buf()));
        }
    }

    pub(super) fn open_downloads_folder(&self) {
        self.backend.send(Command::ShowInFolder(
            self.state.settings.downloads.folder(),
        ));
    }

    pub(super) fn set_downloads_enabled(&mut self, enabled: bool) {
        if enabled {
            if !self.state.settings.downloads.notice_accepted {
                self.state.downloads_notice_open = true;
                return;
            }
            self.state.settings.downloads.enabled = true;
            self.save_settings();
            self.startup_downloads();
        } else {
            self.state.settings.downloads.enabled = false;
            self.state.downloads_notice_open = false;
            self.state.pending_download_all = None;
            self.save_settings();
            self.pause_all_downloads();
        }
    }

    pub(super) fn accept_downloads_notice(&mut self) {
        self.state.settings.downloads.notice_accepted = true;
        self.state.settings.downloads.enabled = true;
        self.state.downloads_notice_open = false;
        self.save_settings();
        self.startup_downloads();
    }

    pub(super) fn pick_download_folder(&self) {
        let current = self.state.settings.downloads.folder();
        let mut dialog = rfd::AsyncFileDialog::new();
        if current.is_dir() {
            dialog = dialog.set_directory(&current);
        }
        let picked = Box::pin(dialog.pick_folder());
        self.backend.send(Command::PickDownloadFolder(picked));
    }

    pub(super) fn set_download_quality(&mut self, quality: DownloadQuality) {
        self.state.settings.downloads.quality = quality.supported();
        self.save_settings();
    }

    pub(super) fn set_download_parallel(&mut self, count: u8) {
        let clamped = count.clamp(1, 3);
        self.state.settings.downloads.parallel = clamped;
        self.save_settings();
        self.backend
            .send(Command::DownloadControl(DownloadControl::SetParallel(
                clamped,
            )));
    }

    pub(super) fn set_download_notify(&mut self, notify: bool) {
        self.state.settings.downloads.notify = notify;
        self.save_settings();
    }

    pub(super) fn set_download_subtitles(&mut self, save: bool) {
        self.state.settings.downloads.save_subtitles = save;
        self.save_settings();
    }

    pub(super) fn set_download_speed_limit(&mut self, limit: DownloadSpeedLimit) {
        self.state.settings.downloads.speed_limit = limit;
        self.save_settings();
        self.backend
            .send(Command::DownloadControl(DownloadControl::SetSpeedLimit(
                limit,
            )));
    }

    pub(super) fn visit_downloads(&mut self, ctx: &egui::Context) {
        self.state.downloads_unseen = false;
        self.state.downloads_popup_open = false;
        self.apply(ctx, Action::Navigate(View::Downloads));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use youtfast_core::download::{DownloadError, DownloadTools};
    use youtfast_core::model::Chapter;
    use youtfast_storage::downloads::OfflineMeta;

    fn video(n: usize) -> Video {
        let id = format!("{n:011}");
        let mut v = Video::from_id(id);
        v.title = format!("Video {n}");
        v.channel = Some("Channel".into());
        v
    }

    fn record(n: usize, state: DownloadState) -> DownloadRecord {
        let v = video(n);
        DownloadRecord {
            id: v.id.clone(),
            video: v,
            quality: DownloadQuality::Audio,
            added_at: n as i64,
            state,
            meta: None,
            thumbnail: None,
            subtitles: Vec::new(),
        }
    }

    #[test]
    fn download_all_dedupes_skips_existing_and_caps_at_200() {
        let mut state = State::default();
        state.downloads.insert(record(
            0,
            DownloadState::Finished {
                path: PathBuf::from("done.m4a"),
                bytes: 100,
                finished_at: 1,
            },
        ));
        state.downloads.insert(record(1, DownloadState::Queued));
        state.downloads.insert(record(2, DownloadState::Paused));
        state.downloads.insert(record(
            3,
            DownloadState::Failed {
                error: DownloadError::Network,
            },
        ));

        let mut input = vec![video(0), video(1), video(2), video(3), video(3)];
        for n in 4..260 {
            input.push(video(n));
        }

        let batch = state.prepare_download_batch(input, Some(DownloadQuality::Video(720)));
        assert_eq!(batch.quality, DownloadQuality::Video(720));
        assert_eq!(batch.videos.len(), MAX_BATCH_DOWNLOAD);
        assert_eq!(batch.videos[0].id, "00000000003");
        assert!(!batch.videos.iter().any(|v| v.id == "00000000000"));
        assert!(!batch.videos.iter().any(|v| v.id == "00000000001"));
        assert!(!batch.videos.iter().any(|v| v.id == "00000000002"));
    }

    #[test]
    fn batches_skip_live_and_upcoming_streams() {
        let state = State::default();
        let mut live = video(1);
        live.live = true;
        let batch = state.prepare_download_batch(vec![video(0), live, video(2)], None);
        let ids: Vec<&str> = batch.videos.iter().map(|v| v.id.as_str()).collect();
        assert_eq!(ids, ["00000000000", "00000000002"]);
    }

    #[test]
    fn requeued_job_leaves_waiting_but_keeps_a_newer_status() {
        let mut state = State::default();
        state.downloads.insert(record(1, DownloadState::Queued));
        state.downloads.insert(record(2, DownloadState::Queued));
        state
            .download_status
            .insert("00000000001".into(), DownloadStatus::Waiting);
        state.download_status.insert(
            "00000000002".into(),
            DownloadStatus::Downloading(DownloadProgress::default()),
        );
        assert!(state.downloads_waiting());

        state.release_waiting_download("00000000001");
        state.release_waiting_download("00000000002");

        assert!(!state.downloads_waiting());
        assert_eq!(
            state.download_button_state("00000000001"),
            DownloadButtonState::Queued
        );
        assert!(matches!(
            state.download_button_state("00000000002"),
            DownloadButtonState::Downloading(_)
        ));
    }

    #[test]
    fn startup_requeues_only_queued_records_when_enabled() {
        let mut state = State::default();
        state.downloads.insert(record(1, DownloadState::Queued));
        state.downloads.insert(record(2, DownloadState::Paused));
        state.downloads.insert(record(
            3,
            DownloadState::Finished {
                path: PathBuf::from("ok.mp4"),
                bytes: 500,
                finished_at: 5,
            },
        ));
        state.downloads.insert(record(
            4,
            DownloadState::Failed {
                error: DownloadError::Other,
            },
        ));

        // Disabled by default -> nothing starts.
        assert!(state.queued_downloads_to_start().is_empty());

        state.settings.downloads.notice_accepted = true;
        state.settings.downloads.enabled = true;
        let jobs = state.queued_downloads_to_start();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].id, "00000000001");
    }

    #[test]
    fn offline_details_and_local_file_resolution_work_without_network() {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!(
                "app-offline-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.mp4");
        std::fs::write(&file, b"mp4").unwrap();

        let mut rec = record(
            7,
            DownloadState::Finished {
                path: file.clone(),
                bytes: 3,
                finished_at: 99,
            },
        );
        rec.meta = Some(OfflineMeta {
            description: "Saved offline text".into(),
            chapters: vec![Chapter {
                name: "Start".into(),
                seconds: 0,
            }],
            upload_date: Some("2025-01-10".into()),
            views: Some(4200),
            channel_id: Some("UCtest123".into()),
        });

        let mut state = State::default();
        state.downloads.insert(rec);
        assert_eq!(state.local_download_file("00000000007"), Some(file.clone()));

        let details = state.offline_details_for("00000000007").unwrap();
        assert_eq!(details.title, "Video 7");
        assert_eq!(details.views, 4200);
        assert_eq!(details.published_date.as_deref(), Some("2025-01-10"));
        assert_eq!(details.channel.id, "UCtest123");
        assert_eq!(details.chapters.len(), 1);
        assert_eq!(
            details.description,
            vec![Span::Text("Saved offline text".into())]
        );

        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(state.local_download_file("00000000007"), None);
    }

    #[test]
    fn effective_quality_falls_back_to_single_without_ffmpeg() {
        let mut state = State::default();
        state.settings.downloads.quality = DownloadQuality::Video(1080);
        state.download_tools = Some(DownloadTools {
            ytdlp: true,
            ffmpeg: false,
        });
        assert_eq!(
            state.effective_download_quality(None),
            DownloadQuality::Single
        );
        assert_eq!(
            state.effective_download_quality(Some(DownloadQuality::Audio)),
            DownloadQuality::Audio
        );
    }

    #[test]
    fn move_download_reorders_pending_queue_without_touching_active_jobs() {
        let mut state = State::default();
        for n in 1..=4 {
            state.downloads.insert(record(n, DownloadState::Queued));
        }
        // Mark job 1 as active (Downloading).
        state.download_status.insert(
            "00000000001".into(),
            DownloadStatus::Downloading(DownloadProgress::default()),
        );

        // Moving an active job is a no-op.
        assert_eq!(state.move_download("00000000001", 2), None);

        // Move job 4 (queued index 2) to top of pending queue (index 0).
        let order = state.move_download("00000000004", 0).unwrap();
        assert_eq!(order, ["00000000004", "00000000002", "00000000003"]);
        assert_eq!(state.downloads.items[0].id, "00000000001");

        // Move job 4 down to index 1.
        let order = state.move_download("00000000004", 1).unwrap();
        assert_eq!(order, ["00000000002", "00000000004", "00000000003"]);

        // Move job 3 up to index 1.
        let order = state.move_download("00000000003", 1).unwrap();
        assert_eq!(order, ["00000000002", "00000000003", "00000000004"]);
    }

    #[test]
    fn make_download_job_carries_subtitle_preferences_and_local_subtitles_filter_existing_files() {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!(
                "app-subs-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        std::fs::create_dir_all(&dir).unwrap();
        let existing = dir.join("clip.en.vtt");
        let missing = dir.join("clip.fr.vtt");
        std::fs::write(&existing, b"WEBVTT\n").unwrap();

        let mut state = State::default();
        state.settings.captions = Some("pt-BR".into());
        let mut rec = record(9, DownloadState::Queued);
        rec.subtitles = vec![existing.clone(), missing];
        state.downloads.insert(rec.clone());

        let off_job = state.make_download_job(&rec);
        assert!(!off_job.subtitles);
        assert!(off_job.subtitle_languages.is_empty());

        state.settings.downloads.save_subtitles = true;
        let on_job = state.make_download_job(&rec);
        assert!(on_job.subtitles);
        assert!(on_job.subtitle_languages.contains(&"pt".to_owned()));
        assert!(on_job.subtitle_languages.contains(&"en".to_owned()));

        assert_eq!(
            state.local_download_subtitles("00000000009"),
            vec![existing.to_string_lossy().into_owned()]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
