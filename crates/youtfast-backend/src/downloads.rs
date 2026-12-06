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
                    state.waiting_emitted.clear();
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
    tasks: JoinSet<JobOutcome>,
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
        let deadline = self.next_start_at?;
        (deadline > Instant::now()).then_some(deadline)
    }

    async fn handle_command(&mut self, command: ManagerCommand) {
        match command {
            ManagerCommand::CheckTools => {
                let detected = self.runner.tools().await;
                self.tools = Some(detected);
                (self.emit)(Event::DownloadTools(detected));
            }
            ManagerCommand::Enqueue(job) => {
                let job = *job;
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
}
