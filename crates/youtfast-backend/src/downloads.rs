//! Device-local download queue manager running on the backend Tokio runtime.
//!
//! Coordinates concurrency, start spacing, the shared YouTube request circuit,
//! pause/cancel/retry lifecycle, and completion notifications.

mod control;
mod files;
mod runner;
#[cfg(test)]
mod tests;

pub(crate) use files::{lookup_saved_thumbnail, open_in_folder};
use runner::DownloadRunner;
pub(crate) use runner::RealRunner;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc as async_mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;

use youtfast_core::download::{DownloadError, DownloadSpeedLimit, DownloadTools};
use youtfast_storage::paths::Dirs;
use youtfast_youtube::backoff::{RequestGate, RequestIntent, RequestPermit, Status};
use youtfast_youtube::download::{DownloadArgs, Line, ProgressTracker};

use crate::protocol::{DownloadControl, DownloadEvent, DownloadJob, Event};

const PROGRESS_THROTTLE: Duration = Duration::from_millis(250);

pub(crate) enum ManagerCommand {
    Enqueue(Box<DownloadJob>),
    Control(DownloadControl),
    CheckTools,
    Delete {
        id: String,
        files: Vec<PathBuf>,
        partial: bool,
    },
    AcknowledgeOutcome(String),
}

struct Deletion {
    files: Vec<PathBuf>,
    partial: bool,
}

pub(crate) struct ManagerConfig {
    pub(crate) dirs: Dirs,
    pub(crate) gate: RequestGate,
    pub(crate) spacing: fn() -> Duration,
    pub(crate) progress_interval: Duration,
}

impl ManagerConfig {
    pub(crate) fn production(dirs: Dirs, gate: RequestGate) -> Self {
        Self {
            dirs,
            gate,
            spacing: youtfast_youtube::download::random_start_spacing,
            progress_interval: PROGRESS_THROTTLE,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CancelKind {
    Pause,
    Cancel,
}

struct ActiveJob {
    job: DownloadJob,
    cancel: watch::Sender<bool>,
    cancel_kind: Option<CancelKind>,
    requeue: Option<DownloadJob>,
}

enum JobOutcome {
    Finished {
        id: String,
        path: PathBuf,
        bytes: u64,
        thumbnail: Option<PathBuf>,
        subtitles: Vec<PathBuf>,
    },
    RateLimited {
        id: String,
    },
    Failed {
        id: String,
        error: DownloadError,
    },
}

/// Runs the download queue loop until the command channel closes.
pub(crate) async fn run_manager<R, E>(
    mut commands: async_mpsc::UnboundedReceiver<ManagerCommand>,
    config: ManagerConfig,
    runner: Arc<R>,
    emit: E,
) where
    R: DownloadRunner,
    E: Fn(Event) + Send + Sync + Clone + 'static,
{
    let mut state = ManagerState {
        config,
        runner,
        emit,
        queue: VecDeque::new(),
        active: HashMap::new(),
        deleting: HashMap::new(),
        completed_files: HashMap::new(),
        tasks: JoinSet::new(),
        parallel: 1,
        speed_limit: DownloadSpeedLimit::Off,
        tools: None,
        next_start_at: None,
        waiting_emitted: HashSet::new(),
        retry_probe_pending: false,
    };
    let mut gate_status = state.config.gate.subscribe();

    loop {
        let spacing_deadline = state.pending_spacing_deadline();
        tokio::select! {
            command = commands.recv() => {
                let Some(command) = command else {
                    break;
                };
                state.handle_command(command).await;
            }
            Some(joined) = state.tasks.join_next(), if !state.tasks.is_empty() => {
                if let Ok(outcome) = joined {
                    state.handle_outcome(outcome).await;
                }
            }
            changed = gate_status.changed() => {
                if changed.is_err() {
                    break;
                }
                let status = *gate_status.borrow_and_update();
                if status == Status::Ready {
                    state.release_waiting();
                    state.maybe_start_jobs().await;
                }
            }
            _ = async {
                if let Some(deadline) = spacing_deadline {
                    tokio::time::sleep_until(deadline).await;
                }
            }, if spacing_deadline.is_some() => {
                state.next_start_at = None;
                state.maybe_start_jobs().await;
            }
        }
    }

    for (_, active) in state.active.drain() {
        let _ = active.cancel.send(true);
    }
    state.tasks.abort_all();
}

struct ManagerState<R, E> {
    config: ManagerConfig,
    runner: Arc<R>,
    emit: E,
    queue: VecDeque<DownloadJob>,
    active: HashMap<String, ActiveJob>,
    deleting: HashMap<String, Deletion>,
    // Until the app consumes the outcome, its removal request may predate it.
    completed_files: HashMap<String, Vec<PathBuf>>,
    tasks: JoinSet<(JobOutcome, Vec<PathBuf>)>,
    parallel: usize,
    speed_limit: DownloadSpeedLimit,
    tools: Option<DownloadTools>,
    next_start_at: Option<Instant>,
    waiting_emitted: HashSet<String>,
    retry_probe_pending: bool,
}

impl<R, E> ManagerState<R, E>
where
    R: DownloadRunner,
    E: Fn(Event) + Send + Sync + Clone + 'static,
{
    fn pending_spacing_deadline(&self) -> Option<Instant> {
        if self.active.len() >= self.parallel || self.queue.is_empty() {
            return None;
        }
        // A deadline that passed while a command was being handled still
        // counts: `sleep_until` fires at once and the next job starts, instead
        // of the loop waiting with no timer until an unrelated event.
        self.next_start_at
    }

    /// Tells the app that jobs shown as waiting for YouTube are plain queued
    /// again, in queue order, once the request circuit reopens.
    fn release_waiting(&mut self) {
        if self.waiting_emitted.is_empty() {
            return;
        }
        for queued in &self.queue {
            if self.waiting_emitted.contains(&queued.id) {
                (self.emit)(Event::Download(DownloadEvent::Queued {
                    id: queued.id.clone(),
                }));
            }
        }
        self.waiting_emitted.clear();
    }

    async fn handle_outcome(&mut self, (outcome, discovered_files): (JobOutcome, Vec<PathBuf>)) {
        let id = match &outcome {
            JobOutcome::Finished { id, .. }
            | JobOutcome::RateLimited { id }
            | JobOutcome::Failed { id, .. } => id.clone(),
        };
        let Some(active) = self.active.remove(&id) else {
            return;
        };
        if let Some(mut deletion) = self.deleting.remove(&id) {
            deletion.files.extend(discovered_files);
            if let JobOutcome::Finished {
                path,
                thumbnail,
                subtitles,
                ..
            } = outcome
            {
                deletion.files.push(path);
                deletion.files.extend(thumbnail);
                deletion.files.extend(subtitles);
            }
            self.finish_deletion(id, deletion).await;
            self.maybe_start_jobs().await;
            return;
        }
        match (outcome, active.cancel_kind, active.requeue) {
            // yt-dlp finished before the cancel reached it. The app already
            // dropped the record, so the saved files would stay untracked.
            (
                JobOutcome::Finished {
                    path,
                    thumbnail,
                    subtitles,
                    ..
                },
                Some(CancelKind::Cancel),
                None,
            ) => {
                self.runner
                    .remove_partial(self.config.dirs.downloads_partial(&id))
                    .await;
                let mut files = vec![path];
                files.extend(subtitles);
                files.extend(thumbnail);
                self.runner.remove_files(files).await;
                (self.emit)(Event::Download(DownloadEvent::Cancelled { id }));
            }
            // A finished download wins over a pause that came too late, and
            // over a cancel followed by a new download of the same video.
            (
                JobOutcome::Finished {
                    id,
                    path,
                    bytes,
                    thumbnail,
                    subtitles,
                },
                _,
                _,
            ) => {
                self.runner
                    .remove_partial(self.config.dirs.downloads_partial(&id))
                    .await;
                let title = active.job.video.title.clone();
                let notify = active.job.notify;
                let language = active.job.language;
                let files = std::iter::once(path.clone())
                    .chain(thumbnail.iter().cloned())
                    .chain(subtitles.iter().cloned())
                    .collect();
                self.completed_files.insert(id.clone(), files);
                (self.emit)(Event::Download(DownloadEvent::Finished {
                    id,
                    path,
                    bytes,
                    thumbnail,
                    subtitles,
                }));
                if notify {
                    self.runner.notify_finished(title, language);
                }
            }
            (_, Some(CancelKind::Cancel), Some(requeued)) => {
                self.runner
                    .remove_partial(self.config.dirs.downloads_partial(&id))
                    .await;
                self.queue.push_back(requeued);
            }
            (_, Some(CancelKind::Pause), Some(requeued)) => {
                self.queue.push_back(requeued);
            }
            (_, Some(CancelKind::Pause), None) => {
                (self.emit)(Event::Download(DownloadEvent::Paused { id }));
            }
            (_, Some(CancelKind::Cancel), None) => {
                self.runner
                    .remove_partial(self.config.dirs.downloads_partial(&id))
                    .await;
                (self.emit)(Event::Download(DownloadEvent::Cancelled { id }));
            }
            (JobOutcome::RateLimited { id }, None, _) => {
                self.queue.push_front(active.job);
                self.waiting_emitted.insert(id.clone());
                (self.emit)(Event::Download(DownloadEvent::Waiting { id }));
            }
            (JobOutcome::Failed { id, error }, None, _) => {
                self.completed_files
                    .insert(id.clone(), discovered_files.clone());
                (self.emit)(Event::Download(DownloadEvent::Failed {
                    id,
                    error,
                    files: discovered_files,
                }));
            }
        }
        self.maybe_start_jobs().await;
    }

    async fn maybe_start_jobs(&mut self) {
        while self.active.len() < self.parallel && !self.queue.is_empty() {
            if let Some(deadline) = self.next_start_at
                && Instant::now() < deadline
            {
                break;
            }
            self.next_start_at = None;

            if self.tools.is_none() {
                let detected = self.runner.tools().await;
                self.tools = Some(detected);
                (self.emit)(Event::DownloadTools(detected));
            }
            let tools = self.tools.unwrap_or_default();

            // Fail tool-missing jobs immediately without consuming a circuit permit.
            if let Some(front) = self.queue.front() {
                if !tools.ytdlp {
                    let job = self.queue.pop_front().expect("checked non-empty");
                    self.waiting_emitted.remove(&job.id);
                    (self.emit)(Event::Download(DownloadEvent::Failed {
                        id: job.id,
                        error: DownloadError::YtdlpMissing,
                        files: Vec::new(),
                    }));
                    continue;
                }
                if front.quality.needs_ffmpeg() && !tools.ffmpeg {
                    let job = self.queue.pop_front().expect("checked non-empty");
                    self.waiting_emitted.remove(&job.id);
                    (self.emit)(Event::Download(DownloadEvent::Failed {
                        id: job.id,
                        error: DownloadError::FfmpegMissing,
                        files: Vec::new(),
                    }));
                    continue;
                }
            }

            let intent = if std::mem::take(&mut self.retry_probe_pending) {
                RequestIntent::UserInitiated
            } else {
                RequestIntent::Background
            };
            let permit = match self.config.gate.begin(intent) {
                Ok(permit) => permit,
                Err(_) => {
                    for queued in &self.queue {
                        if self.waiting_emitted.insert(queued.id.clone()) {
                            (self.emit)(Event::Download(DownloadEvent::Waiting {
                                id: queued.id.clone(),
                            }));
                        }
                    }
                    break;
                }
            };

            let job = self.queue.pop_front().expect("checked non-empty");
            self.waiting_emitted.remove(&job.id);
            self.spawn_job(job, tools.ffmpeg, permit);

            let spacing = (self.config.spacing)();
            if !spacing.is_zero() {
                self.next_start_at = Some(Instant::now() + spacing);
            }
        }
        // Never carry a manual RetryNow probe flag over to future background enqueues.
        self.retry_probe_pending = false;
    }

    fn spawn_job(&mut self, job: DownloadJob, ffmpeg: bool, permit: RequestPermit) {
        let id = job.id.clone();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let temp = self.config.dirs.downloads_partial(&id);
        let thumbnails = self.config.dirs.download_thumbnails();
        let args = DownloadArgs {
            id: id.clone(),
            quality: job.quality,
            ffmpeg,
            home: job.folder.clone(),
            temp,
            thumbnails: thumbnails.clone(),
            subtitles: job.subtitles,
            subtitle_languages: job.subtitle_languages.clone(),
            rate_limit_bytes_per_sec: self.speed_limit.per_job_bytes_per_sec(self.parallel as u8),
        };

        self.active.insert(
            id.clone(),
            ActiveJob {
                job,
                cancel: cancel_tx,
                cancel_kind: None,
                requeue: None,
            },
        );
        (self.emit)(Event::Download(DownloadEvent::Started { id: id.clone() }));

        let runner = self.runner.clone();
        let emit = self.emit.clone();
        let progress_interval = self.config.progress_interval;

        self.tasks.spawn(async move {
            let permit = Arc::new(Mutex::new(Some(permit)));
            let permit_for_lines = permit.clone();
            let runner_for_lines = runner.clone();
            let emit_for_lines = emit.clone();
            let id_for_lines = id.clone();
            let thumbs_for_lines = thumbnails.clone();
            let mut tracker = ProgressTracker::default();
            let mut last_progress: Option<Instant> = None;
            let mut marked_success = false;

            let discovered = Arc::new(Mutex::new(Vec::new()));
            let paths_for_lines = discovered.clone();
            let on_line: Box<dyn FnMut(Line) + Send> = Box::new(move |line| match line {
                Line::Meta(raw) => {
                    tracker.set_expected_total(raw.filesize_approx);
                    let meta = Box::new(raw.to_offline_meta());
                    let thumbnail =
                        runner_for_lines.find_thumbnail(&thumbs_for_lines, &id_for_lines);
                    emit_for_lines(Event::Download(DownloadEvent::Meta {
                        id: id_for_lines.clone(),
                        meta,
                        title: raw.title,
                        channel: raw.channel,
                        duration: raw.duration,
                        thumbnail,
                    }));
                }
                Line::Progress {
                    status,
                    downloaded,
                    total,
                    estimate,
                    speed,
                    eta,
                } => {
                    if !marked_success && status == "downloading" {
                        marked_success = true;
                        if let Some(guard) = permit_for_lines.lock().unwrap().as_mut() {
                            guard.mark_success();
                        }
                    }
                    let progress = tracker.update(&status, downloaded, total, estimate, speed, eta);
                    let now = Instant::now();
                    let due = status == "finished"
                        || last_progress.is_none_or(|prev| {
                            now.saturating_duration_since(prev) >= progress_interval
                        });
                    if due {
                        last_progress = Some(now);
                        emit_for_lines(Event::Download(DownloadEvent::Progress {
                            id: id_for_lines.clone(),
                            progress,
                        }));
                    }
                }
                Line::Merging => {
                    emit_for_lines(Event::Download(DownloadEvent::Merging {
                        id: id_for_lines.clone(),
                    }));
                }
                Line::Done(path) => paths_for_lines.lock().unwrap().push(path),
                Line::Subtitles(paths) => paths_for_lines.lock().unwrap().extend(paths),
                Line::Error(_) => {}
            });

            let result = runner.run(args, on_line, cancel_rx).await;
            let held_permit = permit.lock().unwrap().take();

            let outcome = match result {
                Ok(output) => {
                    let runner_for_meta = runner.clone();
                    let path_for_meta = output.path.clone();
                    let thumbs_for_meta = thumbnails;
                    let id_for_meta = id.clone();
                    let (bytes, thumbnail) = tokio::task::spawn_blocking(move || {
                        (
                            runner_for_meta.file_size(&path_for_meta),
                            runner_for_meta.find_thumbnail(&thumbs_for_meta, &id_for_meta),
                        )
                    })
                    .await
                    .unwrap_or((0, None));
                    JobOutcome::Finished {
                        id,
                        path: output.path,
                        bytes,
                        thumbnail,
                        subtitles: output.subtitles,
                    }
                }
                Err(DownloadError::BotCheck | DownloadError::RateLimited) => {
                    if let Some(permit) = held_permit {
                        permit.limited(None);
                    }
                    JobOutcome::RateLimited { id }
                }
                Err(error) => JobOutcome::Failed { id, error },
            };
            let discovered = std::mem::take(&mut *discovered.lock().unwrap());
            (outcome, discovered)
        });
    }
}
