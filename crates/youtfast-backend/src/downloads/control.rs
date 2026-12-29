//! Queue commands, cancellation and deferred deletion of active jobs.

use super::files::{delete_files, delete_partial};
use super::{ActiveJob, CancelKind, Deletion, DownloadRunner, ManagerCommand, ManagerState};
use crate::protocol::{DownloadControl, DownloadEvent, DownloadJob, Event};
use std::collections::{HashMap, HashSet};

impl ActiveJob {
    /// Stops the transfer, keeping its partial files. A cancel still under way
    /// wins: the app has already dropped that record.
    fn pause(&mut self) {
        if self.cancel_kind != Some(CancelKind::Cancel) {
            self.cancel_kind = Some(CancelKind::Pause);
        }
        self.requeue = None;
        let _ = self.cancel.send(true);
    }
}

impl<R, E> ManagerState<R, E>
where
    R: DownloadRunner,
    E: Fn(Event) + Send + Sync + Clone + 'static,
{
    pub(super) async fn handle_command(&mut self, command: ManagerCommand) {
        match command {
            ManagerCommand::AcknowledgeOutcome(id) => {
                self.completed_files.remove(&id);
            }
            ManagerCommand::Delete { id, files, partial } => {
                if self.deleting.contains_key(&id) {
                    return;
                }
                self.queue.retain(|job| job.id != id);
                self.waiting_emitted.remove(&id);
                let deletion = Deletion { files, partial };
                if let Some(active) = self.active.get_mut(&id) {
                    active.requeue = None;
                    let _ = active.cancel.send(true);
                    self.deleting.insert(id, deletion);
                } else {
                    self.finish_deletion(id, deletion).await;
                }
                self.maybe_start_jobs().await;
            }
            ManagerCommand::CheckTools => {
                let detected = self.runner.tools().await;
                self.tools = Some(detected);
                (self.emit)(Event::DownloadTools(detected));
            }
            ManagerCommand::Enqueue(job) => {
                let job = *job;
                if self.deleting.contains_key(&job.id) {
                    return;
                }
                if let Some(active) = self.active.get_mut(&job.id) {
                    if active.cancel_kind.is_some() {
                        active.requeue = Some(job);
                    }
                    return;
                }
                if self.queue.iter().any(|queued| queued.id == job.id) {
                    return;
                }
                self.queue.push_back(job);
                self.maybe_start_jobs().await;
            }
            ManagerCommand::Control(control) => match control {
                DownloadControl::SetParallel(count) => {
                    self.parallel = usize::from(count.clamp(1, 3));
                    self.maybe_start_jobs().await;
                }
                DownloadControl::SetSpeedLimit(limit) => {
                    self.speed_limit = limit;
                }
                DownloadControl::Reorder(order) => {
                    let mut remaining: Vec<Option<DownloadJob>> =
                        self.queue.drain(..).map(Some).collect();
                    let positions: HashMap<String, usize> = remaining
                        .iter()
                        .enumerate()
                        .filter_map(|(i, slot)| slot.as_ref().map(|j| (j.id.clone(), i)))
                        .collect();
                    for id in order {
                        if let Some(&idx) = positions.get(&id)
                            && let Some(job) = remaining[idx].take()
                        {
                            self.queue.push_back(job);
                        }
                    }
                    for job in remaining.into_iter().flatten() {
                        self.queue.push_back(job);
                    }
                }
                DownloadControl::Pause(id) => {
                    if let Some(active) = self.active.get_mut(&id) {
                        active.pause();
                    } else if let Some(pos) = self.queue.iter().position(|job| job.id == id) {
                        self.queue.remove(pos);
                        self.waiting_emitted.remove(&id);
                        (self.emit)(Event::Download(DownloadEvent::Paused { id }));
                    }
                }
                DownloadControl::Cancel(id) => {
                    if let Some(active) = self.active.get_mut(&id) {
                        active.cancel_kind = Some(CancelKind::Cancel);
                        active.requeue = None;
                        let _ = active.cancel.send(true);
                    } else {
                        if let Some(pos) = self.queue.iter().position(|job| job.id == id) {
                            self.queue.remove(pos);
                        }
                        self.waiting_emitted.remove(&id);
                        self.runner
                            .remove_partial(self.config.dirs.downloads_partial(&id))
                            .await;
                        (self.emit)(Event::Download(DownloadEvent::Cancelled { id }));
                    }
                }
                DownloadControl::PauseAll => {
                    let queued: Vec<_> = self.queue.drain(..).collect();
                    self.waiting_emitted.clear();
                    for job in queued {
                        (self.emit)(Event::Download(DownloadEvent::Paused { id: job.id }));
                    }
                    for active in self.active.values_mut() {
                        active.pause();
                    }
                }
                DownloadControl::RetryNow => {
                    self.retry_probe_pending = true;
                    self.next_start_at = None;
                    self.maybe_start_jobs().await;
                }
            },
        }
    }

    pub(super) async fn finish_deletion(&mut self, id: String, mut deletion: Deletion) {
        deletion
            .files
            .extend(self.completed_files.remove(&id).into_iter().flatten());
        let valid_id = youtfast_core::links::is_video_id(&id);
        if deletion.partial && valid_id {
            deletion.files.extend(
                self.runner
                    .find_thumbnail(&self.config.dirs.download_thumbnails(), &id),
            );
        }
        let mut seen = HashSet::new();
        deletion.files.retain(|path| seen.insert(path.clone()));
        let files_removed = delete_files(deletion.files.clone()).await.is_ok();
        let partial_removed = !deletion.partial
            || (valid_id && delete_partial(self.config.dirs.downloads_partial(&id)).await);
        let event = if files_removed && partial_removed {
            DownloadEvent::Deleted { id }
        } else {
            DownloadEvent::DeleteFailed {
                id,
                retry_files: deletion.files,
            }
        };
        (self.emit)(Event::Download(event));
    }
}
