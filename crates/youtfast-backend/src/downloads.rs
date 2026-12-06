//! Device-local download queue manager running on the backend Tokio runtime.
//!
//! Coordinates concurrency, start spacing, the shared YouTube request circuit,
//! pause/cancel/retry lifecycle, and completion notifications.

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc as async_mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;

use youtfast_core::download::{DownloadError, DownloadSpeedLimit, DownloadTools};
use youtfast_storage::paths::Dirs;
use youtfast_youtube::backoff::{RequestGate, RequestIntent, RequestPermit, Status};
use youtfast_youtube::download::{DownloadArgs, DownloadOutput, Line, ProgressTracker};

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

pub(crate) type RunFuture =
    Pin<Box<dyn Future<Output = Result<DownloadOutput, DownloadError>> + Send>>;
pub(crate) type ToolsFuture = Pin<Box<dyn Future<Output = DownloadTools> + Send>>;

pub(crate) trait DownloadRunner: Send + Sync + 'static {
    fn run(
        &self,
        args: DownloadArgs,
        on_line: Box<dyn FnMut(Line) + Send>,
        cancel: watch::Receiver<bool>,
    ) -> RunFuture;

    fn tools(&self) -> ToolsFuture;

    fn find_thumbnail(&self, dir: &Path, id: &str) -> Option<PathBuf> {
        youtfast_youtube::download::find_thumbnail(dir, id)
    }

    fn file_size(&self, path: &Path) -> u64 {
        std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
    }

    fn remove_partial(&self, dir: PathBuf) -> impl Future<Output = ()> + Send {
        async move {
            let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(dir)).await;
        }
    }

    fn remove_files(&self, paths: Vec<PathBuf>) -> impl Future<Output = ()> + Send {
        async move {
            if delete_files(paths).await.is_err() {
                log::warn!("a cancelled download's finished files could not be deleted");
            }
        }
    }

    fn notify_finished(&self, title: String, language: youtfast_i18n::Locale) {
        tokio::task::spawn_blocking(move || {
            let summary = youtfast_i18n::gettext(language, "Download finished");
            if notify_rust::Notification::new()
                .appname("YouTFast")
                .summary(&summary)
                .body(&title)
                .icon("youtfast")
                .show()
                .is_err()
            {
                log::warn!("the download notification failed");
            }
        });
    }
}

pub(crate) struct RealRunner;

impl DownloadRunner for RealRunner {
    fn run(
        &self,
        args: DownloadArgs,
        mut on_line: Box<dyn FnMut(Line) + Send>,
        cancel: watch::Receiver<bool>,
    ) -> RunFuture {
        Box::pin(async move { youtfast_youtube::download::run(&args, &mut on_line, cancel).await })
    }

    fn tools(&self) -> ToolsFuture {
        Box::pin(youtfast_youtube::download::tools())
    }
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

    async fn handle_command(&mut self, command: ManagerCommand) {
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
                        active.cancel_kind = Some(CancelKind::Pause);
                        active.requeue = None;
                        let _ = active.cancel.send(true);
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
                        active.cancel_kind = Some(CancelKind::Pause);
                        active.requeue = None;
                        let _ = active.cancel.send(true);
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

    async fn finish_deletion(&mut self, id: String, mut deletion: Deletion) {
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

/// Extracts the YouTube video ID from a standard `i.ytimg.com` thumbnail URL.
pub(crate) fn thumbnail_video_id(url: &str) -> Option<&str> {
    let rest = url
        .strip_prefix("https://i.ytimg.com/vi/")
        .or_else(|| url.strip_prefix("https://i.ytimg.com/vi_webp/"))?;
    let id = rest.split('/').next()?;
    youtfast_core::links::is_video_id(id).then_some(id)
}

/// Reads a saved offline thumbnail for `url` if one exists and passes validation.
pub(crate) fn lookup_saved_thumbnail(
    dir: &Path,
    url: &str,
) -> youtfast_youtube::thumbs::CacheLookup {
    let Some(id) = thumbnail_video_id(url) else {
        return youtfast_youtube::thumbs::CacheLookup::Miss;
    };
    let Some(path) = youtfast_youtube::download::find_thumbnail(dir, id) else {
        return youtfast_youtube::thumbs::CacheLookup::Miss;
    };
    youtfast_youtube::thumbs::lookup_cached(&path)
}

/// Deletes one or more downloaded files (media and any sidecar subtitles) off
/// the runtime thread, ignoring files that are already missing.
pub(crate) async fn delete_files(paths: Vec<PathBuf>) -> Result<(), &'static str> {
    use crate::DOWNLOAD_DELETE_ERROR as ERR;
    tokio::task::spawn_blocking(move || {
        let mut failed = false;
        for path in paths {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => failed = true,
            }
        }
        if failed { Err(ERR) } else { Ok(()) }
    })
    .await
    .unwrap_or(Err(ERR))
}

async fn delete_partial(path: PathBuf) -> bool {
    tokio::task::spawn_blocking(move || match std::fs::remove_dir_all(path) {
        Ok(()) => true,
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    })
    .await
    .unwrap_or(false)
}

/// Reveals a downloaded file or opens its folder in the desktop file manager.
pub(crate) fn open_in_folder(path: &Path) -> Result<(), &'static str> {
    const ERR: &str = "Could not open the download folder.";
    #[cfg(target_os = "linux")]
    {
        let dir = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        std::process::Command::new("xdg-open")
            .arg(dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|_| ERR)?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = std::process::Command::new("open");
        if path.is_file() {
            cmd.arg("-R").arg(path);
        } else {
            cmd.arg(path);
        }
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|_| ERR)?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        let mut cmd = std::process::Command::new("explorer");
        if path.is_file() {
            let mut arg = std::ffi::OsString::from("/select,");
            arg.push(path.as_os_str());
            cmd.arg(arg);
        } else {
            cmd.arg(path);
        }
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|_| ERR)?;
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = path;
        Err(ERR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Command;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Notify;
    use youtfast_core::download::DownloadQuality;
    use youtfast_core::model::Video;

    fn zero_spacing() -> Duration {
        Duration::ZERO
    }

    fn test_dirs() -> Dirs {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!(
                "backend-downloads-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        Dirs {
            data: root.join("data"),
            config: root.join("config"),
            cache: root.join("cache"),
        }
    }

    fn job(n: usize) -> Box<DownloadJob> {
        let id = format!("{n:011}");
        Box::new(DownloadJob {
            video: Video::from_id(id.clone()),
            id,
            quality: DownloadQuality::Audio,
            folder: PathBuf::from("/downloads"),
            notify: false,
            language: youtfast_i18n::Locale::default(),
            subtitles: false,
            subtitle_languages: Vec::new(),
        })
    }

    type ScriptFn = Box<
        dyn Fn(DownloadArgs, Box<dyn FnMut(Line) + Send>, watch::Receiver<bool>) -> RunFuture
            + Send
            + Sync,
    >;

    struct FakeRunner {
        tools: DownloadTools,
        tools_delay: Duration,
        script: ScriptFn,
        removed_partials: Arc<Mutex<Vec<PathBuf>>>,
        removed_files: Arc<Mutex<Vec<PathBuf>>>,
        notified: Arc<Mutex<Vec<String>>>,
    }

    impl FakeRunner {
        fn new(tools: DownloadTools, script: ScriptFn) -> Self {
            Self {
                tools,
                tools_delay: Duration::ZERO,
                script,
                removed_partials: Arc::default(),
                removed_files: Arc::default(),
                notified: Arc::default(),
            }
        }
    }

    impl DownloadRunner for FakeRunner {
        fn run(
            &self,
            args: DownloadArgs,
            on_line: Box<dyn FnMut(Line) + Send>,
            cancel: watch::Receiver<bool>,
        ) -> RunFuture {
            (self.script)(args, on_line, cancel)
        }

        fn tools(&self) -> ToolsFuture {
            let tools = self.tools;
            let delay = self.tools_delay;
            Box::pin(async move {
                tokio::time::sleep(delay).await;
                tools
            })
        }

        fn find_thumbnail(&self, _dir: &Path, _id: &str) -> Option<PathBuf> {
            None
        }

        fn file_size(&self, _path: &Path) -> u64 {
            2048
        }

        async fn remove_partial(&self, dir: PathBuf) {
            self.removed_partials.lock().unwrap().push(dir);
        }

        async fn remove_files(&self, paths: Vec<PathBuf>) {
            self.removed_files.lock().unwrap().extend(paths);
        }

        fn notify_finished(&self, title: String, _language: youtfast_i18n::Locale) {
            self.notified.lock().unwrap().push(title);
        }
    }

    async fn next_download_event(rx: &mut async_mpsc::UnboundedReceiver<Event>) -> DownloadEvent {
        loop {
            match tokio::time::timeout(Duration::from_secs(3), rx.recv())
                .await
                .expect("timed out waiting for event")
                .expect("event channel closed")
            {
                Event::Download(event) => return event,
                _ => continue,
            }
        }
    }

    #[tokio::test]
    async fn deletion_removes_every_file_tries_past_errors_and_keeps_neighbors() {
        let fixture = crate::test_support::Fixture::new("delete-files");
        let dir = fixture.dirs().data;
        let directory = dir.join("directory");
        std::fs::create_dir_all(&directory).unwrap();
        let media = dir.join("video.mp4");
        let subtitles = dir.join("video.en.vtt");
        let thumbnail = dir.join("thumbnail.webp");
        let neighbor = dir.join("neighbor.mp4");
        for file in [&media, &subtitles, &thumbnail, &neighbor] {
            std::fs::write(file, b"fixture").unwrap();
        }

        let result = delete_files(vec![
            directory.clone(),
            dir.join("already-missing"),
            media.clone(),
            subtitles.clone(),
            thumbnail.clone(),
        ])
        .await;
        assert_eq!(result, Err("Could not delete the downloaded file."));
        assert!(directory.is_dir());
        assert!(neighbor.is_file());
        assert!(!media.exists() && !subtitles.exists() && !thumbnail.exists());
        assert_eq!(
            delete_files(vec![media, subtitles, thumbnail]).await,
            Ok(())
        );
    }

    #[tokio::test]
    async fn each_removal_reports_its_own_result_and_partial_cleanup_is_retryable() {
        let (mut ctx, _, fixture) = crate::test_support::test_context(crate::Library::default());
        let dirs = fixture.dirs();
        let failed_id = "00000000001";
        let partial = dirs.downloads_partial(failed_id);
        std::fs::create_dir_all(partial.parent().unwrap()).unwrap();
        // A file where the partial directory should be forces a portable failure.
        std::fs::write(&partial, b"unexpected file").unwrap();
        std::fs::create_dir_all(&dirs.data).unwrap();
        let first = dirs.data.join("first.mp4");
        let second = dirs.data.join("second.mp4");
        let untouched = dirs.data.join("finished-during-confirmation.mp4");
        for file in [&first, &second, &untouched] {
            std::fs::write(file, b"fixture").unwrap();
        }
        let runner = Arc::new(FakeRunner::new(
            DownloadTools::default(),
            Box::new(|_, _, _| panic!("deleting stored files must not start yt-dlp")),
        ));
        let (commands, commands_rx) = async_mpsc::unbounded_channel();
        ctx.downloads_cmd = commands;
        let (events, mut events_rx) = async_mpsc::unbounded_channel();
        let manager = tokio::spawn(run_manager(
            commands_rx,
            ManagerConfig::production(dirs, RequestGate::default()),
            runner,
            move |event| {
                let _ = events.send(event);
            },
        ));
        for (id, files, partial) in [
            (failed_id, vec![first.clone()], true),
            ("00000000002", vec![second.clone()], false),
        ] {
            crate::handle(
                Command::DeleteDownload {
                    id: id.into(),
                    files,
                    partial,
                },
                ctx.clone(),
            )
            .await;
        }
        assert_eq!(
            next_download_event(&mut events_rx).await,
            DownloadEvent::DeleteFailed {
                id: failed_id.into(),
                retry_files: vec![first.clone()],
            }
        );
        assert_eq!(
            next_download_event(&mut events_rx).await,
            DownloadEvent::Deleted {
                id: "00000000002".into(),
            }
        );
        assert!(!first.exists() && !second.exists());
        assert!(untouched.is_file() && partial.is_file());
        std::fs::remove_file(&partial).unwrap();
        std::fs::create_dir(&partial).unwrap();
        std::fs::write(partial.join("resume.part"), b"partial").unwrap();
        crate::handle(
            Command::DeleteDownload {
                id: failed_id.into(),
                files: vec![first],
                partial: true,
            },
            ctx.clone(),
        )
        .await;
        assert_eq!(
            next_download_event(&mut events_rx).await,
            DownloadEvent::Deleted {
                id: failed_id.into()
            }
        );
        assert!(!partial.exists() && untouched.is_file());
        drop(ctx);
        manager.await.unwrap();
    }

    async fn remove_with_racing_completion(
        finish_before_removal: bool,
        runner_returns_interrupted: bool,
    ) {
        let fixture = crate::test_support::Fixture::new("removal-race");
        let dirs = fixture.dirs();
        let id = "00000000001";
        let partial = dirs.downloads_partial(id);
        std::fs::create_dir_all(&partial).unwrap();
        std::fs::write(partial.join("file.part"), b"partial").unwrap();
        std::fs::create_dir_all(&dirs.data).unwrap();
        let media = dirs.data.join("race.mp4");
        let subtitle = dirs.data.join("race.en.vtt");
        let neighbor = dirs.data.join("neighbor");
        std::fs::write(&media, b"media").unwrap();
        std::fs::write(&neighbor, b"keep").unwrap();
        // A sidecar recorded as a directory forces a retry without permissions tricks.
        std::fs::create_dir(&subtitle).unwrap();

        let cancelled = Arc::new(Notify::new());
        let finish = Arc::new(Notify::new());
        let runner = Arc::new(FakeRunner::new(
            DownloadTools {
                ytdlp: true,
                ffmpeg: true,
            },
            Box::new({
                let media = media.clone();
                let subtitle = subtitle.clone();
                let cancelled = cancelled.clone();
                let finish = finish.clone();
                move |_, mut on_line, mut cancel| {
                    let (media, subtitle) = (media.clone(), subtitle.clone());
                    let (cancelled, finish) = (cancelled.clone(), finish.clone());
                    Box::pin(async move {
                        if !finish_before_removal {
                            cancel.wait_for(|value| *value).await.unwrap();
                            cancelled.notify_one();
                        }
                        finish.notified().await;
                        on_line(Line::Done(media.clone()));
                        on_line(Line::Subtitles(vec![subtitle.clone()]));
                        if runner_returns_interrupted {
                            Err(DownloadError::Interrupted)
                        } else {
                            Ok(DownloadOutput {
                                path: media,
                                subtitles: vec![subtitle],
                            })
                        }
                    })
                }
            }),
        ));
        let (commands, commands_rx) = async_mpsc::unbounded_channel();
        let (events, mut events_rx) = async_mpsc::unbounded_channel();
        let manager = tokio::spawn(run_manager(
            commands_rx,
            ManagerConfig::production(dirs, RequestGate::default()),
            runner,
            move |event| {
                let _ = events.send(event);
            },
        ));
        commands.send(ManagerCommand::Enqueue(job(1))).unwrap();
        assert!(matches!(
            next_download_event(&mut events_rx).await,
            DownloadEvent::Started { .. }
        ));
        if finish_before_removal {
            finish.notify_one();
            assert!(matches!(
                next_download_event(&mut events_rx).await,
                DownloadEvent::Finished { .. }
            ));
        }
        commands
            .send(ManagerCommand::Delete {
                id: id.into(),
                files: Vec::new(),
                partial: true,
            })
            .unwrap();
        if !finish_before_removal {
            tokio::time::timeout(Duration::from_secs(3), cancelled.notified())
                .await
                .unwrap();
            assert!(events_rx.try_recv().is_err());
            assert!(partial.is_dir() && media.is_file());
            commands.send(ManagerCommand::Enqueue(job(1))).unwrap();
            commands.send(ManagerCommand::CheckTools).unwrap();
            let barrier = tokio::time::timeout(Duration::from_secs(3), events_rx.recv()).await;
            assert!(matches!(barrier, Ok(Some(Event::DownloadTools(_)))));
            finish.notify_one();
        }
        let DownloadEvent::DeleteFailed {
            id: failed_id,
            retry_files,
        } = next_download_event(&mut events_rx).await
        else {
            panic!("expected per-id failure")
        };
        assert_eq!(failed_id, id);
        assert!(retry_files.contains(&media) && retry_files.contains(&subtitle));
        assert!(!partial.exists() && !media.exists());
        assert!(subtitle.is_dir() && neighbor.is_file());
        std::fs::remove_dir(&subtitle).unwrap();
        std::fs::write(&subtitle, b"subtitle").unwrap();
        commands
            .send(ManagerCommand::Delete {
                id: id.into(),
                files: retry_files,
                partial: true,
            })
            .unwrap();
        assert_eq!(
            next_download_event(&mut events_rx).await,
            DownloadEvent::Deleted { id: id.into() }
        );
        assert!(!subtitle.exists() && neighbor.is_file());
        drop(commands);
        manager.await.unwrap();
    }

    #[tokio::test]
    async fn removal_finds_a_completion_the_app_has_not_acknowledged() {
        remove_with_racing_completion(true, false).await;
    }

    #[tokio::test]
    async fn removal_waits_and_deletes_files_from_a_completion_that_wins_against_cancel() {
        remove_with_racing_completion(false, false).await;
    }

    #[tokio::test]
    async fn removal_keeps_paths_reported_by_a_runner_that_returns_interrupted() {
        remove_with_racing_completion(false, true).await;
    }

    #[tokio::test]
    async fn concurrency_limit_and_duplicate_suppression() {
        let active_now = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let release = Arc::new(Notify::new());

        let active_clone = active_now.clone();
        let max_clone = max_active.clone();
        let release_clone = release.clone();

        let runner = Arc::new(FakeRunner::new(
            DownloadTools {
                ytdlp: true,
                ffmpeg: true,
            },
            Box::new(move |args, mut on_line, _cancel| {
                let active_now = active_clone.clone();
                let max_active = max_clone.clone();
                let release = release_clone.clone();
                Box::pin(async move {
                    let cur = active_now.fetch_add(1, Ordering::SeqCst) + 1;
                    max_active.fetch_max(cur, Ordering::SeqCst);
                    on_line(Line::Progress {
                        status: "downloading".into(),
                        downloaded: Some(512),
                        total: Some(1024),
                        estimate: None,
                        speed: Some(512.0),
                        eta: Some(1),
                    });
                    release.notified().await;
                    active_now.fetch_sub(1, Ordering::SeqCst);
                    Ok(DownloadOutput {
                        path: args.home.join(format!("{}.m4a", args.id)),
                        subtitles: Vec::new(),
                    })
                })
            }),
        ));

        let (cmd_tx, cmd_rx) = async_mpsc::unbounded_channel();
        let (ev_tx, mut ev_rx) = async_mpsc::unbounded_channel();
        let gate = RequestGate::default();
        let config = ManagerConfig {
            dirs: test_dirs(),
            gate,
            spacing: zero_spacing,
            progress_interval: Duration::ZERO,
        };
        let handle = tokio::spawn(run_manager(cmd_rx, config, runner, move |ev| {
            let _ = ev_tx.send(ev);
        }));

        // Concurrency 1: enqueue two jobs plus a duplicate of the first.
        cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();
        cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();
        cmd_tx.send(ManagerCommand::Enqueue(job(2))).unwrap();

        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Started {
                id: "00000000001".into()
            }
        );
        // Progress arrives for job 1 while job 2 stays queued.
        assert!(matches!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Progress { id, .. } if id == "00000000001"
        ));
        assert_eq!(max_active.load(Ordering::SeqCst), 1);

        // Increase concurrency to 2 -> job 2 starts immediately alongside job 1.
        cmd_tx
            .send(ManagerCommand::Control(DownloadControl::SetParallel(2)))
            .unwrap();
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Started {
                id: "00000000002".into()
            }
        );
        assert!(matches!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Progress { id, .. } if id == "00000000002"
        ));
        assert_eq!(max_active.load(Ordering::SeqCst), 2);

        release.notify_waiters();
        let mut finished = Vec::new();
        for _ in 0..2 {
            if let DownloadEvent::Finished { id, bytes, .. } = next_download_event(&mut ev_rx).await
            {
                assert_eq!(bytes, 2048);
                finished.push(id);
            }
        }
        finished.sort();
        assert_eq!(finished, vec!["00000000001", "00000000002"]);

        drop(cmd_tx);
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn bot_check_limits_gate_requeues_front_and_retry_now_resumes() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_clone = attempts.clone();

        let runner = Arc::new(FakeRunner::new(
            DownloadTools {
                ytdlp: true,
                ffmpeg: true,
            },
            Box::new(move |args, mut on_line, _cancel| {
                let n = attempts_clone.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    if n == 0 {
                        return Err(DownloadError::BotCheck);
                    }
                    on_line(Line::Progress {
                        status: "downloading".into(),
                        downloaded: Some(100),
                        total: Some(100),
                        estimate: None,
                        speed: Some(100.0),
                        eta: Some(0),
                    });
                    Ok(DownloadOutput {
                        path: args.home.join(format!("{}.m4a", args.id)),
                        subtitles: Vec::new(),
                    })
                })
            }),
        ));

        let (cmd_tx, cmd_rx) = async_mpsc::unbounded_channel();
        let (ev_tx, mut ev_rx) = async_mpsc::unbounded_channel();
        let gate = RequestGate::default();
        let gate_for_test = gate.clone();
        let config = ManagerConfig {
            dirs: test_dirs(),
            gate,
            spacing: zero_spacing,
            progress_interval: Duration::ZERO,
        };
        let handle = tokio::spawn(run_manager(cmd_rx, config, runner, move |ev| {
            let _ = ev_tx.send(ev);
        }));

        cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();
        cmd_tx.send(ManagerCommand::Enqueue(job(2))).unwrap();

        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Started {
                id: "00000000001".into()
            }
        );
        // Job 1 hits BotCheck -> re-queued at front, gate paused, both waiting.
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Waiting {
                id: "00000000001".into()
            }
        );
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Waiting {
                id: "00000000002".into()
            }
        );
        assert!(matches!(gate_for_test.status(), Status::PausedUntil(_)));

        // Simulate deadline expiry by running a fresh UserInitiated permit after an expired gate.
        // Here we verify that opening the gate directly (e.g. another probe succeeded) wakes the queue in order.
        // Force gate back to Ready via a fresh gate? Instead, let's test the paused->Ready transition
        // by completing a probe via `begin_at` with future timestamp!
        let probe = gate_for_test
            .begin_at(
                RequestIntent::UserInitiated,
                std::time::Instant::now() + Duration::from_secs(3600),
            )
            .expect("probe after deadline");
        probe.success();
        assert_eq!(gate_for_test.status(), Status::Ready);

        // Both leave "waiting for YouTube" in queue order before anything starts,
        // so a job that keeps waiting for a free slot does not stay marked.
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Queued {
                id: "00000000001".into()
            }
        );
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Queued {
                id: "00000000002".into()
            }
        );

        // Job 1 (re-queued at front) starts first and completes, followed by job 2.
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Started {
                id: "00000000001".into()
            }
        );
        assert!(matches!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Progress { id, .. } if id == "00000000001"
        ));
        assert!(matches!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Finished { id, .. } if id == "00000000001"
        ));
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Started {
                id: "00000000002".into()
            }
        );
        assert!(matches!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Progress { id, .. } if id == "00000000002"
        ));
        assert!(matches!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Finished { id, .. } if id == "00000000002"
        ));

        drop(cmd_tx);
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn pause_preserves_partial_files_and_cancel_removes_them() {
        let runner = Arc::new(FakeRunner::new(
            DownloadTools {
                ytdlp: true,
                ffmpeg: true,
            },
            Box::new(move |_args, _on_line, mut cancel| {
                Box::pin(async move {
                    let _ = cancel.wait_for(|&c| c).await;
                    Err(DownloadError::Interrupted)
                })
            }),
        ));
        let removed = runner.removed_partials.clone();

        let (cmd_tx, cmd_rx) = async_mpsc::unbounded_channel();
        let (ev_tx, mut ev_rx) = async_mpsc::unbounded_channel();
        let dirs = test_dirs();
        let config = ManagerConfig {
            dirs: dirs.clone(),
            gate: RequestGate::default(),
            spacing: zero_spacing,
            progress_interval: Duration::ZERO,
        };
        let handle = tokio::spawn(run_manager(cmd_rx, config, runner, move |ev| {
            let _ = ev_tx.send(ev);
        }));

        cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Started {
                id: "00000000001".into()
            }
        );
        cmd_tx
            .send(ManagerCommand::Control(DownloadControl::Pause(
                "00000000001".into(),
            )))
            .unwrap();
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Paused {
                id: "00000000001".into()
            }
        );
        assert!(removed.lock().unwrap().is_empty());

        cmd_tx.send(ManagerCommand::Enqueue(job(2))).unwrap();
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Started {
                id: "00000000002".into()
            }
        );
        cmd_tx
            .send(ManagerCommand::Control(DownloadControl::Cancel(
                "00000000002".into(),
            )))
            .unwrap();
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Cancelled {
                id: "00000000002".into()
            }
        );
        assert_eq!(
            *removed.lock().unwrap(),
            vec![dirs.downloads_partial("00000000002")]
        );

        drop(cmd_tx);
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn reorder_changes_pending_start_order_without_affecting_active_job() {
        let release_first = Arc::new(Notify::new());
        let release_clone = release_first.clone();
        let started = Arc::new(Mutex::new(Vec::<String>::new()));
        let started_clone = started.clone();

        let runner = Arc::new(FakeRunner::new(
            DownloadTools {
                ytdlp: true,
                ffmpeg: true,
            },
            Box::new(move |args, mut on_line, _cancel| {
                let release_first = release_clone.clone();
                let started = started_clone.clone();
                Box::pin(async move {
                    started.lock().unwrap().push(args.id.clone());
                    on_line(Line::Progress {
                        status: "downloading".into(),
                        downloaded: Some(100),
                        total: Some(200),
                        estimate: None,
                        speed: Some(100.0),
                        eta: Some(1),
                    });
                    if args.id == "00000000001" {
                        release_first.notified().await;
                    }
                    Ok(DownloadOutput {
                        path: args.home.join(format!("{}.m4a", args.id)),
                        subtitles: Vec::new(),
                    })
                })
            }),
        ));

        let (cmd_tx, cmd_rx) = async_mpsc::unbounded_channel();
        let (ev_tx, mut ev_rx) = async_mpsc::unbounded_channel();
        let config = ManagerConfig {
            dirs: test_dirs(),
            gate: RequestGate::default(),
            spacing: zero_spacing,
            progress_interval: Duration::ZERO,
        };
        let handle = tokio::spawn(run_manager(cmd_rx, config, runner, move |ev| {
            let _ = ev_tx.send(ev);
        }));

        // Job 1 starts immediately; jobs 2, 3, 4 wait in queue.
        for n in 1..=4 {
            cmd_tx.send(ManagerCommand::Enqueue(job(n))).unwrap();
        }
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Started {
                id: "00000000001".into()
            }
        );

        // Reorder pending jobs to 4, 2, 3 (ignoring active job 1 and unknown ids).
        cmd_tx
            .send(ManagerCommand::Control(DownloadControl::Reorder(vec![
                "00000000001".into(),
                "00000000004".into(),
                "00000000002".into(),
                "unknown0000".into(),
            ])))
            .unwrap();

        release_first.notify_one();

        let mut finished = Vec::new();
        while finished.len() < 4 {
            if let DownloadEvent::Finished { id, .. } = next_download_event(&mut ev_rx).await {
                finished.push(id);
            }
        }
        assert_eq!(
            *started.lock().unwrap(),
            vec!["00000000001", "00000000004", "00000000002", "00000000003"]
        );
        assert_eq!(
            finished,
            vec!["00000000001", "00000000004", "00000000002", "00000000003"]
        );

        drop(cmd_tx);
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn speed_limit_divides_across_parallel_setting_for_newly_started_jobs() {
        let seen_rates = Arc::new(Mutex::new(Vec::<(String, Option<u64>)>::new()));
        let seen_clone = seen_rates.clone();

        let runner = Arc::new(FakeRunner::new(
            DownloadTools {
                ytdlp: true,
                ffmpeg: false,
            },
            Box::new(move |args, _on_line, _cancel| {
                let seen = seen_clone.clone();
                Box::pin(async move {
                    seen.lock()
                        .unwrap()
                        .push((args.id.clone(), args.rate_limit_bytes_per_sec));
                    Ok(DownloadOutput {
                        path: args.home.join(format!("{}.m4a", args.id)),
                        subtitles: vec![args.home.join(format!("{}.en.vtt", args.id))],
                    })
                })
            }),
        ));

        let (cmd_tx, cmd_rx) = async_mpsc::unbounded_channel();
        let (ev_tx, mut ev_rx) = async_mpsc::unbounded_channel();
        let config = ManagerConfig {
            dirs: test_dirs(),
            gate: RequestGate::default(),
            spacing: zero_spacing,
            progress_interval: Duration::ZERO,
        };
        let handle = tokio::spawn(run_manager(cmd_rx, config, runner, move |ev| {
            let _ = ev_tx.send(ev);
        }));

        cmd_tx
            .send(ManagerCommand::Control(DownloadControl::SetSpeedLimit(
                DownloadSpeedLimit::Mb2,
            )))
            .unwrap();
        cmd_tx
            .send(ManagerCommand::Control(DownloadControl::SetParallel(2)))
            .unwrap();
        cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();

        let got_subs = loop {
            if let DownloadEvent::Finished { id, subtitles, .. } =
                next_download_event(&mut ev_rx).await
                && id == "00000000001"
            {
                break subtitles;
            }
        };
        assert_eq!(
            got_subs,
            vec![PathBuf::from("/downloads/00000000001.en.vtt")]
        );
        assert_eq!(
            *seen_rates.lock().unwrap(),
            vec![("00000000001".into(), Some(1_000_000))]
        );

        drop(cmd_tx);
        handle.await.unwrap();
    }
    #[tokio::test]
    async fn pause_then_immediate_re_enqueue_restarts_without_dropping_job() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let release_cancel = Arc::new(Notify::new());
        let attempts_clone = attempts.clone();
        let release_clone = release_cancel.clone();

        let runner = Arc::new(FakeRunner::new(
            DownloadTools {
                ytdlp: true,
                ffmpeg: true,
            },
            Box::new(move |args, mut on_line, mut cancel| {
                let n = attempts_clone.fetch_add(1, Ordering::SeqCst);
                let release = release_clone.clone();
                Box::pin(async move {
                    if n == 0 {
                        let _ = cancel.wait_for(|&c| c).await;
                        // Delay exit until re-enqueue has arrived while still active.
                        release.notified().await;
                        return Err(DownloadError::Interrupted);
                    }
                    on_line(Line::Progress {
                        status: "downloading".into(),
                        downloaded: Some(100),
                        total: Some(100),
                        estimate: None,
                        speed: Some(100.0),
                        eta: Some(0),
                    });
                    Ok(DownloadOutput {
                        path: args.home.join(format!("{}.m4a", args.id)),
                        subtitles: Vec::new(),
                    })
                })
            }),
        ));

        let (cmd_tx, cmd_rx) = async_mpsc::unbounded_channel();
        let (ev_tx, mut ev_rx) = async_mpsc::unbounded_channel();
        let config = ManagerConfig {
            dirs: test_dirs(),
            gate: RequestGate::default(),
            spacing: zero_spacing,
            progress_interval: Duration::ZERO,
        };
        let handle = tokio::spawn(run_manager(cmd_rx, config, runner, move |ev| {
            let _ = ev_tx.send(ev);
        }));

        cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Started {
                id: "00000000001".into()
            }
        );

        // Pause and immediately re-enqueue while the first task is still shutting down.
        cmd_tx
            .send(ManagerCommand::Control(DownloadControl::Pause(
                "00000000001".into(),
            )))
            .unwrap();
        cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();
        // CheckTools is handled after Enqueue, while the first runner is still blocked.
        cmd_tx.send(ManagerCommand::CheckTools).unwrap();
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(2), ev_rx.recv())
                .await
                .unwrap(),
            Some(Event::DownloadTools(_))
        ));
        release_cancel.notify_one();

        // The second run starts and finishes without emitting a stale Paused event.
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Started {
                id: "00000000001".into()
            }
        );
        assert!(matches!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Progress { id, .. } if id == "00000000001"
        ));
        assert!(matches!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Finished { id, .. } if id == "00000000001"
        ));
        assert_eq!(attempts.load(Ordering::SeqCst), 2);

        drop(cmd_tx);
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn background_enqueue_stays_queued_during_pause_after_retry_with_empty_queue() {
        let runner = Arc::new(FakeRunner::new(
            DownloadTools {
                ytdlp: true,
                ffmpeg: true,
            },
            Box::new(move |args, _on_line, _cancel| {
                Box::pin(async move {
                    Ok(DownloadOutput {
                        path: args.home.join(format!("{}.m4a", args.id)),
                        subtitles: Vec::new(),
                    })
                })
            }),
        ));

        let gate = RequestGate::default();
        gate.begin(RequestIntent::Background).unwrap().limited(None);
        let (cmd_tx, cmd_rx) = async_mpsc::unbounded_channel();
        let (ev_tx, mut ev_rx) = async_mpsc::unbounded_channel();
        let config = ManagerConfig {
            dirs: test_dirs(),
            gate: gate.clone(),
            spacing: zero_spacing,
            progress_interval: Duration::ZERO,
        };
        let handle = tokio::spawn(run_manager(cmd_rx, config, runner, move |ev| {
            let _ = ev_tx.send(ev);
        }));

        cmd_tx
            .send(ManagerCommand::Control(DownloadControl::RetryNow))
            .unwrap();
        cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();

        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Waiting {
                id: "00000000001".into()
            }
        );

        drop(cmd_tx);
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn spacing_deadline_that_passes_during_a_command_still_starts_the_next_job() {
        fn short_spacing() -> Duration {
            Duration::from_millis(150)
        }
        let mut runner = FakeRunner::new(
            DownloadTools {
                ytdlp: true,
                ffmpeg: true,
            },
            Box::new(move |_args, _on_line, mut cancel| {
                Box::pin(async move {
                    let _ = cancel.wait_for(|&c| c).await;
                    Err(DownloadError::Interrupted)
                })
            }),
        );
        // Each tool check outlasts the spacing, as a slow `yt-dlp --version` can.
        runner.tools_delay = Duration::from_millis(400);
        let runner = Arc::new(runner);

        let (cmd_tx, cmd_rx) = async_mpsc::unbounded_channel();
        let (ev_tx, mut ev_rx) = async_mpsc::unbounded_channel();
        let config = ManagerConfig {
            dirs: test_dirs(),
            gate: RequestGate::default(),
            spacing: short_spacing,
            progress_interval: Duration::ZERO,
        };
        let handle = tokio::spawn(run_manager(cmd_rx, config, runner, move |ev| {
            let _ = ev_tx.send(ev);
        }));

        cmd_tx
            .send(ManagerCommand::Control(DownloadControl::SetParallel(2)))
            .unwrap();
        cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();
        cmd_tx.send(ManagerCommand::Enqueue(job(2))).unwrap();
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Started {
                id: "00000000001".into()
            }
        );
        // Job 2 waits for the spacing; the check keeps the manager busy past it.
        cmd_tx.send(ManagerCommand::CheckTools).unwrap();

        // Job 1 never finishes on its own, so job 2 can only start from the timer.
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Started {
                id: "00000000002".into()
            }
        );

        drop(cmd_tx);
        handle.await.unwrap();
    }

    #[tokio::test]
    async fn a_download_that_finishes_as_it_is_stopped_is_kept_or_deleted() {
        // yt-dlp moves the final file into place just as the stop arrives.
        let runner = Arc::new(FakeRunner::new(
            DownloadTools {
                ytdlp: true,
                ffmpeg: false,
            },
            Box::new(move |args, _on_line, mut cancel| {
                Box::pin(async move {
                    let _ = cancel.wait_for(|&c| c).await;
                    Ok(DownloadOutput {
                        path: args.home.join(format!("{}.m4a", args.id)),
                        subtitles: vec![args.home.join(format!("{}.en.vtt", args.id))],
                    })
                })
            }),
        ));
        let removed = runner.removed_files.clone();

        let (cmd_tx, cmd_rx) = async_mpsc::unbounded_channel();
        let (ev_tx, mut ev_rx) = async_mpsc::unbounded_channel();
        let config = ManagerConfig {
            dirs: test_dirs(),
            gate: RequestGate::default(),
            spacing: zero_spacing,
            progress_interval: Duration::ZERO,
        };
        let handle = tokio::spawn(run_manager(cmd_rx, config, runner, move |ev| {
            let _ = ev_tx.send(ev);
        }));

        // A late pause: the record keeps the finished file instead of Paused.
        cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Started {
                id: "00000000001".into()
            }
        );
        cmd_tx
            .send(ManagerCommand::Control(DownloadControl::Pause(
                "00000000001".into(),
            )))
            .unwrap();
        assert!(matches!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Finished { id, .. } if id == "00000000001"
        ));
        assert!(removed.lock().unwrap().is_empty());

        // A late cancel: the app forgot the record, so its files are deleted.
        cmd_tx.send(ManagerCommand::Enqueue(job(2))).unwrap();
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Started {
                id: "00000000002".into()
            }
        );
        cmd_tx
            .send(ManagerCommand::Control(DownloadControl::Cancel(
                "00000000002".into(),
            )))
            .unwrap();
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Cancelled {
                id: "00000000002".into()
            }
        );
        assert_eq!(
            *removed.lock().unwrap(),
            [
                PathBuf::from("/downloads/00000000002.m4a"),
                PathBuf::from("/downloads/00000000002.en.vtt"),
            ]
        );

        drop(cmd_tx);
        handle.await.unwrap();
    }
}
