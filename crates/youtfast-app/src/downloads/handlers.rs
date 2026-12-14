//! App-side download commands, backend events and download settings.
use youtfast_backend::{Command, DownloadControl, DownloadEvent};
use youtfast_core::download::{DownloadProgress, DownloadQuality, DownloadSpeedLimit};
use youtfast_core::links::is_video_id;
use youtfast_core::model::{Video, View};
use youtfast_core::util;
use youtfast_storage::downloads::{DownloadRecord, DownloadState};

use super::{DownloadStatus, Removal};
use crate::{Action, App};

impl App {
    /// Checks download tools, applies concurrency and speed limit, and resumes queued jobs at startup.
    pub(crate) fn startup_downloads(&mut self) {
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
    pub(crate) fn check_download_tools(&mut self) {
        if !std::mem::replace(&mut self.state.download_tools_requested, true) {
            self.backend.send(Command::CheckDownloadTools);
        }
    }

    pub(crate) fn save_downloads(&self) {
        self.backend.send(Command::SaveDownloads(Box::new(
            self.state.downloads.clone(),
        )));
    }

    fn enqueue_download(&mut self, video: Video, quality: DownloadQuality) -> bool {
        if !self.state.settings.downloads.enabled
            || !is_video_id(&video.id)
            || !self.state.can_enqueue(&video.id)
        {
            return false;
        }
        let retry_files = self
            .state
            .downloads
            .remove(&video.id)
            .map(|record| record.deletion_retry_files)
            .unwrap_or_default();
        let record = DownloadRecord {
            id: video.id.clone(),
            video,
            quality: quality.supported(),
            added_at: util::now(),
            state: DownloadState::Queued,
            meta: None,
            thumbnail: None,
            subtitles: Vec::new(),
            deletion_retry_files: retry_files,
        };
        let job = self.state.make_download_job(&record);
        if !self
            .state
            .downloads
            .insert_protecting(record, |item| self.state.deleting.contains(&item.id))
        {
            return false;
        }
        if let Some(pending) = &mut self.state.pending_clear_finished {
            pending.ids.retain(|id| self.state.downloads.contains(id));
        }
        self.backend.send(Command::Download(Box::new(job)));
        true
    }

    pub(crate) fn handle_download_event(&mut self, event: DownloadEvent) {
        match event {
            DownloadEvent::Waiting { id } => {
                if !self.state.deleting.contains(&id) && self.state.downloads.contains(&id) {
                    self.state
                        .download_status
                        .insert(id, DownloadStatus::Waiting);
                }
            }
            DownloadEvent::Queued { id } => self.state.release_waiting_download(&id),
            DownloadEvent::Started { id } => {
                if !self.state.deleting.contains(&id) && self.state.downloads.contains(&id) {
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
                if !self.state.deleting.contains(&id) && self.state.downloads.contains(&id) {
                    self.state
                        .download_status
                        .insert(id, DownloadStatus::Downloading(progress));
                }
            }
            DownloadEvent::Merging { id } => {
                if !self.state.deleting.contains(&id) && self.state.downloads.contains(&id) {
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
                self.backend
                    .send(Command::AcknowledgeDownloadOutcome(id.clone()));
                self.state.download_status.remove(&id);
                if !self.state.deleting.contains(&id)
                    && let Some(record) = self.state.downloads.get_mut(&id)
                {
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
            DownloadEvent::Failed { id, error, files } => {
                self.backend
                    .send(Command::AcknowledgeDownloadOutcome(id.clone()));
                self.state.download_status.remove(&id);
                if !self.state.deleting.contains(&id)
                    && let Some(record) = self.state.downloads.get_mut(&id)
                {
                    record.state = DownloadState::Failed { error };
                    record.deletion_retry_files.extend(files);
                    self.save_downloads();
                }
            }
            DownloadEvent::Paused { id } => {
                self.state.download_status.remove(&id);
                if !self.state.deleting.contains(&id)
                    && let Some(record) = self.state.downloads.get_mut(&id)
                    && !record.state.terminal()
                {
                    record.state = DownloadState::Paused;
                    self.save_downloads();
                }
            }
            // The action already removed the old record. A new download can
            // have been queued before this acknowledgement reaches the app.
            DownloadEvent::Cancelled { .. } => {}
            DownloadEvent::Deleted { id } => {
                if self.state.download_deleted(&id) {
                    self.save_downloads();
                }
            }
            DownloadEvent::DeleteFailed { id, retry_files } => {
                if self.state.download_delete_failed(&id, retry_files) {
                    self.state.notice = Some(youtfast_backend::DOWNLOAD_DELETE_ERROR.to_owned());
                    self.save_downloads();
                }
            }
        }
    }

    pub(crate) fn download_single(&mut self, video: Video, quality: Option<DownloadQuality>) {
        let quality = self.state.effective_download_quality(quality);
        if self.enqueue_download(video, quality) {
            self.save_downloads();
        }
    }

    pub(crate) fn request_download_all(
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

    pub(crate) fn confirm_download_all(&mut self) {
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

    pub(crate) fn pause_download(&mut self, id: String) {
        if self.state.deleting.contains(&id) {
            return;
        }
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

    pub(crate) fn resume_download(&mut self, id: String) {
        if !self.state.settings.downloads.enabled || self.state.deleting.contains(&id) {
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

    pub(crate) fn cancel_download(&mut self, id: String) {
        let Some(removed) = self.state.cancel_download(&id) else {
            return;
        };
        self.backend
            .send(Command::DownloadControl(DownloadControl::Cancel(id)));
        if removed {
            self.save_downloads();
        }
    }

    pub(crate) fn retry_download(&mut self, id: String) {
        if !self.state.settings.downloads.enabled || self.state.deleting.contains(&id) {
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

    pub(crate) fn remove_download(&mut self, id: String, delete_file: bool) {
        match self.state.remove_download(id, delete_file) {
            Some(Removal::Forget) => self.save_downloads(),
            Some(Removal::Delete(command)) => self.backend.send(command),
            None => {}
        }
    }

    pub(crate) fn move_download(&mut self, id: String, to: usize) {
        if let Some(order) = self.state.move_download(&id, to) {
            self.save_downloads();
            self.backend
                .send(Command::DownloadControl(DownloadControl::Reorder(order)));
        }
    }

    pub(crate) fn pause_all_downloads(&mut self) {
        self.backend
            .send(Command::DownloadControl(DownloadControl::PauseAll));
        let mut changed = false;
        for record in &mut self.state.downloads.items {
            if matches!(record.state, DownloadState::Queued)
                && !self.state.download_status.contains_key(&record.id)
                && !self.state.deleting.contains(&record.id)
            {
                record.state = DownloadState::Paused;
                changed = true;
            }
        }
        if changed {
            self.save_downloads();
        }
    }

    pub(crate) fn resume_all_downloads(&mut self) {
        if !self.state.settings.downloads.enabled {
            return;
        }
        let mut to_send = Vec::new();
        for record in &mut self.state.downloads.items {
            if matches!(record.state, DownloadState::Paused)
                && !self.state.deleting.contains(&record.id)
            {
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

    pub(crate) fn clear_finished_downloads(&mut self) {
        for command in self.state.confirm_clear_finished_downloads() {
            self.backend.send(command);
        }
    }

    pub(crate) fn play_download(&mut self, id: &str) {
        if self.state.deleting.contains(id) {
            return;
        }
        if let Some(video) = self
            .state
            .downloads
            .get(id)
            .map(|record| record.video.clone())
        {
            self.open(video);
        }
    }

    pub(crate) fn show_download_in_folder(&self, id: &str) {
        if !self.state.deleting.contains(id)
            && let Some(path) = self.state.downloads.finished(id)
        {
            self.backend.send(Command::ShowInFolder(path.to_path_buf()));
        }
    }

    pub(crate) fn open_downloads_folder(&self) {
        self.backend.send(Command::ShowInFolder(
            self.state.settings.downloads.folder(),
        ));
    }

    pub(crate) fn set_downloads_enabled(&mut self, enabled: bool) {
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

    pub(crate) fn accept_downloads_notice(&mut self) {
        self.state.settings.downloads.notice_accepted = true;
        self.state.settings.downloads.enabled = true;
        self.state.downloads_notice_open = false;
        self.save_settings();
        self.startup_downloads();
    }

    pub(crate) fn pick_download_folder(&self) {
        let current = self.state.settings.downloads.folder();
        let mut dialog = rfd::AsyncFileDialog::new();
        if current.is_dir() {
            dialog = dialog.set_directory(&current);
        }
        let picked = Box::pin(dialog.pick_folder());
        self.backend.send(Command::PickDownloadFolder(picked));
    }

    pub(crate) fn set_download_quality(&mut self, quality: DownloadQuality) {
        self.state.settings.downloads.quality = quality.supported();
        self.save_settings();
    }

    pub(crate) fn set_download_parallel(&mut self, count: u8) {
        let clamped = count.clamp(1, 3);
        self.state.settings.downloads.parallel = clamped;
        self.save_settings();
        self.backend
            .send(Command::DownloadControl(DownloadControl::SetParallel(
                clamped,
            )));
    }

    pub(crate) fn set_download_notify(&mut self, notify: bool) {
        self.state.settings.downloads.notify = notify;
        self.save_settings();
    }

    pub(crate) fn set_download_subtitles(&mut self, save: bool) {
        self.state.settings.downloads.save_subtitles = save;
        self.save_settings();
    }

    pub(crate) fn set_download_speed_limit(&mut self, limit: DownloadSpeedLimit) {
        self.state.settings.downloads.speed_limit = limit;
        self.save_settings();
        self.backend
            .send(Command::DownloadControl(DownloadControl::SetSpeedLimit(
                limit,
            )));
    }

    pub(crate) fn visit_downloads(&mut self, ctx: &egui::Context) {
        self.state.downloads_unseen = false;
        self.state.downloads_popup_open = false;
        self.apply(ctx, Action::Navigate(View::Downloads));
    }
}
