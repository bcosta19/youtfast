//! The interface's handle to a tokio runtime on its own thread.
//!
//! As in Spotifast and ZapFast, the two sides talk only through [`Command`]
//! (interface to runtime) and [`Event`] (runtime to interface), and every
//! event wakes the window. Normal saves run in the background. Account ID
//! reservations and final saves complete before the interface continues.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use tokio::sync::mpsc as async_mpsc;
use tokio::sync::watch;
use tokio::time::Instant;

use youtfast_core::model::{AccountSource, PageItems, Video};
use youtfast_storage::downloads::Downloads;
use youtfast_storage::library::Account;
use youtfast_storage::library::Library;
use youtfast_storage::paths::Dirs;
use youtfast_storage::settings::Settings;
use youtfast_storage::{account, backup, paths, takeout};
use youtfast_youtube::backoff::{RequestGate, RequestIntent, RequestPermit};
use youtfast_youtube::innertube::{self, Client};

mod downloads;
mod protocol;
mod recommendation_cache;
mod recommendation_requests;
mod sync;
#[cfg(test)]
pub(crate) mod test_support;

pub use protocol::{
    Command, CommentsKey, DeArrowConsent, DownloadControl, DownloadEvent, DownloadJob, Event,
    ForYouRequest, Payload, RecommendationCacheMode, Request, SignInMethod, Slot,
    ThumbnailInterest, ThumbnailRequest, TopicSearchConsent,
};
use recommendation_cache::{CandidateKey, RecommendationCache};
use recommendation_requests::RecommendationRequests;
pub use youtfast_youtube::backoff::Status as YouTubeRequestStatus;

/// Controlled notice for a failed download cleanup.
pub const DOWNLOAD_DELETE_ERROR: &str = "Could not delete the downloaded file.";

#[derive(Default)]
struct SaveGate(std::sync::Mutex<bool>);

impl SaveGate {
    fn lock(&self) -> std::sync::MutexGuard<'_, bool> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write(
        &self,
        final_save: bool,
        save: impl FnOnce() -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let mut closed = self.lock();
        if *closed {
            return Ok(());
        }
        *closed = final_save;
        save()
    }
}

/// Snapshot published over a watch channel to a [`writer`] task. `save_seq`
/// increments only on mutations that require disk persistence, so
/// [`Command::SyncLibrarySnapshot`] can update the live in-memory snapshot for
/// device sync without scheduling a redundant JSON write.
#[derive(Clone)]
pub(crate) struct PendingWrite<T> {
    pub(crate) save_seq: u64,
    pub(crate) value: Option<T>,
}

impl<T> Default for PendingWrite<T> {
    fn default() -> Self {
        Self {
            save_seq: 0,
            value: None,
        }
    }
}

pub struct Backend {
    commands: async_mpsc::UnboundedSender<(u64, Command)>,
    events: mpsc::Receiver<(u64, Event)>,
    epoch: std::cell::Cell<u64>,
    youtube_gate: RequestGate,
    waker: egui::Context,
    /// Set by the runtime's memory monitor, read by the interface each frame.
    low_memory: Arc<AtomicBool>,
    library_saves: Arc<watch::Sender<PendingWrite<Library>>>,
    settings_saves: Arc<watch::Sender<PendingWrite<Settings>>>,
    downloads_saves: Arc<watch::Sender<PendingWrite<Downloads>>>,
    library_gate: Arc<SaveGate>,
    settings_gate: Arc<SaveGate>,
    downloads_gate: Arc<SaveGate>,
}

/// What every task on the runtime shares.
#[derive(Clone)]
struct Context {
    rp: Client,
    dirs: Dirs,
    events: mpsc::Sender<(u64, Event)>,
    epoch: u64,
    waker: egui::Context,
    /// The running alerts timer, restarted when the interval changes.
    alerts_timer: Arc<tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
    /// Periodic background release-check timer (every 12 hours when enabled).
    update_timer: Arc<tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
    /// The newest library and settings to write; one writer each takes
    /// them in turn (see [`writer`]).
    library_saves: Arc<watch::Sender<PendingWrite<Library>>>,
    settings_saves: Arc<watch::Sender<PendingWrite<Settings>>>,
    downloads_saves: Arc<watch::Sender<PendingWrite<Downloads>>>,
    downloads_cmd: async_mpsc::UnboundedSender<downloads::ManagerCommand>,
    /// Held by each change to the account, so they reach YouTube in the
    /// order they were made.
    account_writes: Arc<tokio::sync::Mutex<()>>,
    /// The `Load` running on each slot: a newer request aborts it, since
    /// its answer would be dropped on arrival anyway.
    loads: Arc<std::sync::Mutex<HashMap<Slot, tokio::task::JoinHandle<()>>>>,
    /// Channel RSS answers kept a while (see `innertube::RssCache`).
    rss: Arc<innertube::RssCache>,
    recommendation_requests: Arc<RecommendationRequests>,
    recommendation_cache: Arc<RecommendationCache>,
    /// Thumbnails being downloaded to the disk cache; a URL goes in while
    /// its fetch runs so it is not fetched twice at once.
    thumb_pending: Arc<std::sync::Mutex<HashSet<String>>>,
    /// At most this many thumbnail downloads at a time.
    thumb_sem: Arc<tokio::sync::Semaphore>,
    thumb_youtube: Arc<youtfast_youtube::thumbs::YouTubeDownloads>,
    /// At most this many cache files are read at a time, so a page of
    /// thumbnails does not queue hundreds of blocking reads at once.
    thumb_disk_sem: Arc<tokio::sync::Semaphore>,
    /// At most this many DeArrow branding lookups at a time.
    dearrow_sem: Arc<tokio::sync::Semaphore>,
    /// Peer-to-peer device library sync listener, schedule, and client lock.
    sync: sync::SyncManager,
}

/// How many thumbnails are read from the disk cache at once.
const THUMB_DISK_READS: usize = 8;
/// How many DeArrow branding lookups run concurrently.
const DEARROW_LOOKUPS: usize = 8;

impl Context {
    fn send(&self, event: Event) {
        if self.events.send((self.epoch, event.sanitize())).is_ok() {
            self.waker.request_repaint();
        }
    }
}

/// Samples `memory_pressure` every ten seconds, handing it the previous
/// answer so the platform check can hold pressure until memory recovers.
async fn monitor_memory(
    ctx: egui::Context,
    low_memory: Arc<AtomicBool>,
    memory_pressure: fn(bool) -> bool,
) {
    let mut previous = false;
    loop {
        let low = tokio::task::spawn_blocking(move || memory_pressure(previous))
            .await
            .unwrap_or(previous);
        if low != previous {
            low_memory.store(low, Ordering::Relaxed);
            ctx.request_repaint();
            previous = low;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}

impl Backend {
    /// The latest memory-pressure sample.
    pub fn memory_pressure(&self) -> bool {
        self.low_memory.load(Ordering::Relaxed)
    }
    /// Starts the runtime. It stops when the Backend is dropped.
    pub fn start(
        waker: egui::Context,
        dirs: Dirs,
        memory_pressure: fn(bool) -> bool,
    ) -> anyhow::Result<Self> {
        let (commands, mut incoming) = async_mpsc::unbounded_channel::<(u64, Command)>();
        let (outgoing, events) = mpsc::channel();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("youtfast-worker")
            .enable_all()
            .build()?;
        let (library_saves, library_snapshots) = watch::channel(PendingWrite::default());
        let (settings_saves, settings_snapshots) = watch::channel(PendingWrite::default());
        let (downloads_saves, downloads_snapshots) = watch::channel(PendingWrite::default());
        let (downloads_cmd, downloads_rx) = async_mpsc::unbounded_channel();
        let library_gate = Arc::new(SaveGate::default());
        let settings_gate = Arc::new(SaveGate::default());
        let downloads_gate = Arc::new(SaveGate::default());
        let writer_library_gate = library_gate.clone();
        let writer_settings_gate = settings_gate.clone();
        let writer_downloads_gate = downloads_gate.clone();
        let mut context = Context {
            rp: innertube::client()?,
            dirs,
            events: outgoing,
            epoch: 0,
            waker,
            alerts_timer: Arc::new(tokio::sync::Mutex::new(None)),
            update_timer: Arc::new(tokio::sync::Mutex::new(None)),
            library_saves: Arc::new(library_saves),
            settings_saves: Arc::new(settings_saves),
            downloads_saves: Arc::new(downloads_saves),
            downloads_cmd,
            account_writes: Arc::new(tokio::sync::Mutex::new(())),
            loads: Arc::new(std::sync::Mutex::new(HashMap::new())),
            rss: Arc::new(std::sync::Mutex::new(HashMap::new())),
            recommendation_requests: Arc::default(),
            recommendation_cache: Arc::default(),
            thumb_pending: Arc::new(std::sync::Mutex::new(HashSet::new())),
            thumb_sem: Arc::new(tokio::sync::Semaphore::new(
                youtfast_youtube::thumbs::DOWNLOADS,
            )),
            thumb_youtube: Arc::default(),
            thumb_disk_sem: Arc::new(tokio::sync::Semaphore::new(THUMB_DISK_READS)),
            dearrow_sem: Arc::new(tokio::sync::Semaphore::new(DEARROW_LOOKUPS)),
            sync: sync::SyncManager::default(),
        };
        let backend = Self {
            commands,
            events,
            epoch: std::cell::Cell::new(0),
            youtube_gate: context.rp.gate().clone(),
            waker: context.waker.clone(),
            low_memory: Arc::default(),
            library_saves: context.library_saves.clone(),
            settings_saves: context.settings_saves.clone(),
            downloads_saves: context.downloads_saves.clone(),
            library_gate,
            settings_gate,
            downloads_gate,
        };
        let low_memory = backend.low_memory.clone();
        std::thread::Builder::new()
            .name("youtfast-backend".into())
            .spawn(move || {
                runtime.block_on(async move {
                    tokio::spawn(monitor_memory(
                        context.waker.clone(),
                        low_memory,
                        memory_pressure,
                    ));
                    {
                        // The thumbnail cache is bounded once per run; stale
                        // update folders from interrupted runs are pruned too.
                        let dir = context.dirs.cache.join("thumbnails");
                        let cache_dir = context.dirs.cache.clone();
                        tokio::task::spawn_blocking(move || {
                            let _ = std::fs::create_dir_all(&dir);
                            youtfast_youtube::thumbs::prune(&dir);
                            youtfast_desktop::updater::cleanup_stale_staging(
                                &cache_dir,
                                youtfast_desktop::updater::CURRENT_VERSION,
                            );
                        });
                    }
                    tokio::spawn(writer(
                        context.clone(),
                        "library",
                        context.dirs.library(),
                        library_snapshots,
                        writer_library_gate,
                        Library::save,
                    ));
                    tokio::spawn(writer(
                        context.clone(),
                        "settings",
                        context.dirs.settings(),
                        settings_snapshots,
                        writer_settings_gate,
                        Settings::save,
                    ));
                    tokio::spawn(writer(
                        context.clone(),
                        "downloads",
                        context.dirs.downloads(),
                        downloads_snapshots,
                        writer_downloads_gate,
                        Downloads::save,
                    ));
                    {
                        let dl_context = context.clone();
                        let dl_config = downloads::ManagerConfig::production(
                            context.dirs.clone(),
                            context.rp.gate().clone(),
                        );
                        tokio::spawn(downloads::run_manager(
                            downloads_rx,
                            dl_config,
                            Arc::new(downloads::RealRunner),
                            move |event| dl_context.send(event),
                        ));
                    }
                    let mut youtube_status = context.rp.gate().subscribe();
                    let youtube_context = context.clone();
                    tokio::spawn(async move {
                        loop {
                            let status = *youtube_status.borrow_and_update();
                            youtube_context.send(Event::YouTubeRequests(status));
                            if youtube_status.changed().await.is_err() {
                                break;
                            }
                        }
                    });
                    {
                        // Load persisted public recommendation candidates before
                        // serving the first startup command so local For you can
                        // hit cache immediately without blocking the UI thread.
                        let rec_cache = context.recommendation_cache.clone();
                        let rec_path = context.dirs.recommendations_cache();
                        let _ = tokio::task::spawn_blocking(move || {
                            rec_cache.load_from_disk(&rec_path);
                        })
                        .await;
                    }
                    let mut writes = AccountWrites::default();
                    while let Some((epoch, command)) = incoming.recv().await {
                        if command.changes_session() || matches!(command, Command::RemoveAccount(_))
                        {
                            writes.wait().await;
                        }
                        if command.changes_session() {
                            context.epoch = epoch;
                            for (_, task) in context.loads.lock().unwrap().drain() {
                                task.abort();
                            }
                            match context.rp.fresh_session() {
                                Ok(client) => context.rp = client,
                                Err(_) => {
                                    innertube::sign_out(&context.rp).await;
                                    if matches!(command, Command::ResetSession) {
                                        continue;
                                    }
                                    context.send(match &command {
                                        Command::SignOut => Event::SignedOut,
                                        Command::Switch(account) => Event::SessionUnavailable {
                                            id: account.id,
                                            error: "Could not start the YouTube session.".into(),
                                        },
                                        _ => Event::SignInFailed(
                                            "Could not start the YouTube session.".into(),
                                        ),
                                    });
                                    continue;
                                }
                            }
                        }
                        if command.account_write() {
                            writes.push(handle(command, context.clone()));
                        } else {
                            dispatch(command.ordered(), handle(command, context.clone())).await;
                        }
                    }
                });
            })?;
        Ok(backend)
    }

    pub fn session_epoch(&self) -> u64 {
        self.epoch.get()
    }

    /// mpv starts on the interface thread; admission must be synchronous
    /// with the other transports, without waiting for the runtime.
    pub fn begin_playback(&self, allow_probe: bool) -> Result<RequestPermit, &'static str> {
        let intent = if allow_probe {
            RequestIntent::UserInitiated
        } else {
            RequestIntent::Background
        };
        self.youtube_gate
            .begin(intent)
            .map_err(|_| youtfast_core::privacy::YOUTUBE_RATE_LIMITED)
    }

    pub fn youtube_gate(&self) -> &RequestGate {
        &self.youtube_gate
    }

    pub fn context(&self) -> &egui::Context {
        &self.waker
    }

    pub fn save_final(&self, library: &Library, settings: &Settings, dirs: &Dirs) {
        if let Err(error) = self
            .library_gate
            .write(true, || library.save(&dirs.library()))
        {
            log::error!("could not save the library: {error}");
        }
        if let Err(error) = self
            .settings_gate
            .write(true, || settings.save(&dirs.settings()))
        {
            log::error!("could not save the settings: {error}");
        }
    }

    /// Persists the library's new account id before any credential can use it.
    ///
    /// # Errors
    ///
    /// Returns a write error if the reservation cannot be saved or the library is closed.
    pub fn save_account_reservation(&self, library: &Library, dirs: &Dirs) -> std::io::Result<()> {
        let closed = self.library_gate.lock();
        if *closed {
            return Err(std::io::Error::other("library is closed"));
        }
        library.save(&dirs.library())?;
        self.library_saves.send_modify(|slot| {
            slot.save_seq = slot.save_seq.wrapping_add(1);
            slot.value = Some(library.clone());
        });
        Ok(())
    }

    pub fn save_downloads_final(&self, downloads: &Downloads, dirs: &Dirs) {
        if let Err(error) = self
            .downloads_gate
            .write(true, || downloads.save(&dirs.downloads()))
        {
            log::error!("could not save the downloads: {error}");
        }
    }

    pub fn send(&self, command: Command) {
        let command = match command {
            Command::SaveLibrary(library) => {
                self.library_saves.send_modify(|slot| {
                    slot.save_seq = slot.save_seq.wrapping_add(1);
                    slot.value = Some(*library);
                });
                return;
            }
            Command::SyncLibrarySnapshot(library) => {
                self.library_saves.send_modify(|slot| {
                    slot.value = Some(*library);
                });
                return;
            }
            Command::SaveSettings(settings) => {
                self.settings_saves.send_modify(|slot| {
                    slot.save_seq = slot.save_seq.wrapping_add(1);
                    slot.value = Some(*settings);
                });
                return;
            }
            Command::SaveDownloads(downloads) => {
                self.downloads_saves.send_modify(|slot| {
                    slot.save_seq = slot.save_seq.wrapping_add(1);
                    slot.value = Some(*downloads);
                });
                return;
            }
            command => command,
        };
        if command.changes_session() {
            self.epoch.set(self.epoch.get() + 1);
        }
        if self.commands.send((self.epoch.get(), command)).is_err() {
            log::error!("the backend has stopped");
        }
    }

    /// Every event that arrived since the last call.
    pub fn poll(&self) -> Vec<Event> {
        let events: Vec<_> = self
            .events
            .try_iter()
            .filter_map(|(epoch, event)| {
                if !event.current(epoch, self.epoch.get()) {
                    return None;
                }
                let epoch = if matches!(&event, Event::SessionUnavailable { .. }) {
                    // The attempted session is already signed out. Invalidate
                    // the whole pending batch without issuing a user sign-out,
                    // which would also forget the selected account.
                    self.send(Command::ResetSession);
                    self.epoch.get()
                } else if matches!(&event, Event::SignInFailed(_) | Event::SessionExpired(_)) {
                    self.send(Command::SignOut);
                    self.epoch.get()
                } else {
                    epoch
                };
                Some((epoch, event))
            })
            .collect();
        events
            .into_iter()
            .filter_map(|(epoch, event)| event.current(epoch, self.epoch.get()).then_some(event))
            .collect()
    }
}

/// Serialize account mutations without holding up unrelated commands. Session
/// changes wait for the tail before replacing the authenticated client.
#[derive(Default)]
struct AccountWrites {
    tail: Option<tokio::task::JoinHandle<()>>,
}

impl AccountWrites {
    fn push(&mut self, task: impl Future<Output = ()> + Send + 'static) {
        let previous = self.tail.take();
        self.tail = Some(tokio::spawn(async move {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            task.await;
        }));
    }

    async fn wait(&mut self) {
        if let Some(tail) = self.tail.take() {
            let _ = tail.await;
        }
    }
}

async fn dispatch(ordered: bool, task: impl Future<Output = ()> + Send + 'static) {
    if ordered {
        task.await;
    } else {
        tokio::spawn(task);
    }
}

/// A load may not outlive this: a request that never answers shows the
/// listing as failed, with a fixed message, rather than a spinner forever.
const LOAD_DEADLINE: Duration = Duration::from_secs(60);
/// Leave time to rank and deliver the completed candidate batches.
const RECOMMENDATION_RANK_BUDGET: Duration = Duration::from_secs(1);
/// Emit one early local recommendation batch once this many non-empty
/// candidate pages have arrived (matching the first wave of `MAX_IN_FLIGHT`)
/// while slower lookups are still running.
const PARTIAL_READY_BATCHES: usize = 3;

/// The deadline of a load. The feed has none: it reads the RSS of every device
/// subscription, eight at a time, so a cold cache of a large Takeout outgrows
/// any fixed minute, and each channel already answers its own failure.
fn deadline_of(request: &Request) -> Option<Duration> {
    match request {
        Request::Feed { .. } => None,
        _ => Some(LOAD_DEADLINE),
    }
}

/// Fixed failure texts: they never echo the payload, which a panic message of
/// a dependency can carry.
const LOAD_NO_ANSWER: &str = "the listing's task stopped before an answer";
const LOAD_OVERDUE: &str = "the listing's task outlived its minute";

/// Aborts the load it watches when dropped. Dropping the watcher (the slot's
/// request was superseded and its task aborted) is what stops the load.
struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Runs `future` in its own task and answers its result, a panic (an
/// `unwrap` on a missing line in a response, say) or an overdue load with a
/// failure whose text carries no payload. Every ending sends the
/// `Event::Loaded`: the interface is never left loading forever.
///
/// Only builds that unwind (development builds and tests) ever see the
/// panic arm: the release build sets `panic = "abort"`, so there a panic
/// ends the process before the task can report it. What a release build
/// gets from this is the deadline.
///
/// The outcome of the inner task is only inspected after a completion: the
/// watcher aborts what still runs when it itself is dropped (also on the
/// deadline), so a superseded slot's load stops with its watcher's abort.
async fn watched<R: Send + 'static>(
    future: impl Future<Output = Result<R, String>> + Send + 'static,
    deadline: Option<Instant>,
) -> Result<R, String> {
    let load_task = tokio::spawn(future);
    // A named `let` keeps it alive to the end of the scope, when the abort of
    // an unfinished load (also one stopped by the deadline) is asked for.
    let _watcher = AbortOnDrop(load_task.abort_handle());
    let outcome = match deadline {
        Some(deadline) => tokio::time::timeout_at(deadline, load_task).await,
        None => Ok(load_task.await),
    };
    match outcome {
        // The load's own failure keeps its controlled text.
        Ok(Ok(Ok(answer))) => Ok(answer),
        Ok(Ok(Err(error))) => Err(error),
        Ok(Err(_)) => {
            log::error!("a load task panicked; its payload stays hidden");
            Err(LOAD_NO_ANSWER.to_owned())
        }
        Err(_) => {
            log::warn!("a load task outlived its deadline");
            Err(LOAD_OVERDUE.to_owned())
        }
    }
}

/// Waiting for a semaphore or a blocking worker does not authorize a request:
/// consent is checked again once `turn` is granted.
async fn dearrow_request<T: Send + 'static>(
    turn: Result<tokio::sync::SemaphorePermit<'_>, tokio::sync::AcquireError>,
    consent: &DeArrowConsent,
    request: impl FnOnce() -> T + Send + 'static,
) -> Option<Result<T, tokio::task::JoinError>> {
    let _turn = turn.ok()?;
    if !consent.is_current() {
        return None;
    }
    let consent = consent.clone();
    tokio::task::spawn_blocking(move || consent.is_current().then(request))
        .await
        .transpose()
}

async fn remove_account(
    context: &Context,
    id: u32,
    delete_session: impl AsyncFnOnce(u32) -> Result<(), String>,
) {
    match delete_session(id).await {
        Ok(()) => context.send(Event::AccountRemoved(id)),
        Err(message) => context.send(Event::AccountRemovalFailed(id, message)),
    }
}

async fn handle(command: Command, context: Context) {
    match command {
        Command::MarkWatched { id, session } => {
            if session != context.epoch {
                return;
            }
            let _turn = context.account_writes.lock().await;
            match tokio::time::timeout(
                std::time::Duration::from_secs(20),
                innertube::mark_watched(&context.rp, &id),
            )
            .await
            {
                Ok(Ok(())) => context.send(Event::HistoryMarked),
                _ => log::warn!("history: playback report failed"),
            }
        }
        Command::Load {
            slot,
            generation,
            request,
            allow_probe,
        } => {
            let worker = context.clone();
            let mut loader = context.clone();
            if allow_probe {
                loader.rp = loader.rp.for_user_request();
            }
            log::debug!("loading {slot:?} started");
            let deadline = deadline_of(&request).map(|duration| Instant::now() + duration);
            let task = tokio::spawn(async move {
                // Watched: a load that never answers still answers the
                // interface, and so does a panic where builds unwind
                // (`watched`).
                let partial_worker = worker.clone();
                let result = watched(
                    async move {
                        load(
                            &loader,
                            request,
                            deadline,
                            &partial_worker,
                            slot,
                            generation,
                        )
                        .await
                    },
                    deadline,
                )
                .await;
                if let Err(error) = &result {
                    log::warn!("loading {slot:?} failed: {error}");
                }
                worker.send(Event::Loaded {
                    slot,
                    generation,
                    result,
                });
            });
            // The slot's older request still on its way is now useless.
            if let Some(previous) = context.loads.lock().unwrap().insert(slot, task) {
                previous.abort();
            }
        }
        Command::LoadPlaylistMore {
            generation,
            id,
            more,
        } => {
            let result = innertube::more_videos(&context.rp, &more).await;
            context.send(Event::PlayingPlaylist {
                generation,
                id,
                result,
            });
        }
        Command::LoadDetails {
            generation,
            id,
            allow_probe,
        } => {
            let rp = if allow_probe {
                context.rp.for_user_request()
            } else {
                context.rp.clone()
            };
            let result = innertube::details(&rp, &id).await;
            if let Err(error) = &result {
                log::warn!("loading the details of {id} failed: {error}");
            }
            context.send(Event::Details {
                generation,
                result: Box::new(result),
            });
        }
        Command::LoadExtras {
            generation,
            id,
            language,
        } => {
            let result = youtfast_youtube::extras::load(&context.rp, &id, &language).await;
            context.send(Event::Extras { generation, result });
        }
        Command::LoadComments {
            generation,
            key,
            video_id,
            token,
            allow_probe,
            visitor_data,
        } => {
            let rp = if allow_probe {
                context.rp.for_user_request()
            } else {
                context.rp.clone()
            };
            let result = innertube::comments(&rp, &token, visitor_data.as_deref(), &video_id).await;
            if let Err(error) = &result {
                log::warn!("loading comments failed: {error}");
            }
            context.send(Event::Comments {
                generation,
                key,
                token,
                result,
            });
        }
        Command::Suggest(query) => match innertube::suggestions(&context.rp, &query).await {
            Ok(items) => context.send(Event::Suggestions { query, items }),
            Err(error) => log::warn!("search suggestions failed: {error}"),
        },
        Command::LoadSegments(id) => {
            let lookup = id.clone();
            match tokio::task::spawn_blocking(move || {
                youtfast_youtube::sponsorblock::segments(&lookup)
            })
            .await
            {
                Ok(Ok(segments)) => context.send(Event::Segments { id, segments }),
                Ok(Err(error)) => log::warn!("{error}"),
                Err(error) => log::warn!("the SponsorBlock lookup stopped: {error}"),
            }
        }
        Command::DeArrow { video_id, consent } => {
            tokio::spawn(async move {
                let lookup = video_id.clone();
                let turn = context.dearrow_sem.acquire().await;
                let Some(result) = dearrow_request(turn, &consent, move || {
                    youtfast_youtube::dearrow::branding(&lookup)
                })
                .await
                else {
                    return;
                };
                let branding = match result {
                    Ok(Ok(branding)) => Some(branding),
                    Ok(Err(error)) => {
                        log::warn!("{error}");
                        None
                    }
                    Err(error) => {
                        log::warn!("the DeArrow lookup stopped: {error}");
                        None
                    }
                };
                if !consent.is_current() {
                    return;
                }
                context.send(Event::DeArrow {
                    video_id,
                    consent,
                    branding,
                });
            });
        }
        Command::LoadRating(id) => {
            let result = innertube::rating(&context.rp, &id).await;
            if let Err(error) = &result {
                log::warn!("loading the rating of {id} failed: {error}");
            }
            context.send(Event::Rating { id, result });
        }
        Command::Rate {
            id,
            rating,
            previous,
        } => {
            // One change at a time, in the order clicked.
            let _turn = context.account_writes.lock().await;
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(20),
                innertube::rate(&context.rp, &id, rating),
            )
            .await
            .unwrap_or_else(|_| Err("YouTube did not answer in time.".to_owned()));
            match result {
                Ok(()) => context.send(Event::RateSucceeded { id, rating }),
                Err(error) => {
                    log::warn!("rating {id} failed: {error}");
                    context.send(Event::RateFailed {
                        id,
                        previous,
                        error,
                    });
                }
            }
        }
        Command::LoadSaveTargets(id) => {
            let result = innertube::save_targets(&context.rp, &id).await;
            if let Err(error) = &result {
                log::warn!("loading the save menu of {id} failed: {error}");
            }
            context.send(Event::SaveTargets { id, result });
        }
        Command::SetSaved {
            id,
            playlist,
            saved,
        } => {
            let _turn = context.account_writes.lock().await;
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(20),
                innertube::set_saved(&context.rp, &id, &playlist, saved),
            )
            .await
            .unwrap_or_else(|_| Err("YouTube did not answer in time.".to_owned()));
            match result {
                Ok(()) => context.send(Event::SaveSucceeded {
                    id,
                    playlist,
                    saved,
                }),
                Err(error) => {
                    log::warn!("saving {id} to {playlist} failed: {error}");
                    context.send(Event::SaveFailed {
                        id,
                        playlist,
                        saved,
                        error,
                    });
                }
            }
        }
        Command::ImportTakeout { picked, revision } => {
            let Some(file) = picked.await else {
                return;
            };
            let path = file.path().to_owned();
            let import = tokio::task::spawn_blocking(move || {
                match std::fs::File::open(path) {
                    Ok(file) => takeout::parse_reader(std::io::BufReader::new(file)),
                    // An inaccessible file is not read without a size limit.
                    Err(_) => Err("Could not open this Takeout file.".into()),
                }
            })
            .await
            .unwrap_or_else(|_| Err("Could not import this Takeout file.".into()));
            context.send(Event::Imported {
                result: Box::new(import),
                revision,
            });
        }
        Command::ExportLibrary(picked, library) => {
            let Some(file) = picked.await else {
                return;
            };
            let path = file.path().to_owned();
            let dirs = context.dirs.clone();
            let result = tokio::task::spawn_blocking(move || {
                let path = dirs.export_path(&path)?;
                let json = backup::to_json(&library)?;
                paths::write_atomic(&path, json.as_bytes())
                    .map_err(|_| "Could not export the library.".to_owned())
            })
            .await
            .unwrap_or_else(|_| Err("Could not export the library.".to_owned()));
            context.send(Event::Notice(match result {
                Ok(()) => "Library exported.".to_owned(),
                Err(error) => error,
            }));
        }
        Command::ExportOpml(picked, subscriptions) => {
            let Some(file) = picked.await else {
                return;
            };
            let path = file.path().to_owned();
            let dirs = context.dirs.clone();
            let result = tokio::task::spawn_blocking(move || {
                let path = dirs.export_path(&path)?;
                let xml = backup::to_opml(&subscriptions);
                paths::write_atomic(&path, xml.as_bytes())
                    .map_err(|_| "Could not export subscriptions as OPML.".to_owned())
            })
            .await
            .unwrap_or_else(|_| Err("Could not export subscriptions as OPML.".to_owned()));
            context.send(Event::Notice(match result {
                Ok(()) => "Subscriptions exported as OPML.".to_owned(),
                Err(error) => error,
            }));
        }
        Command::ImportBackup { picked, revision } => {
            let Some(file) = picked.await else {
                return;
            };
            let path = file.path().to_owned();
            let import = tokio::task::spawn_blocking(move || match std::fs::File::open(path) {
                Ok(file) => backup::parse_reader(std::io::BufReader::new(file)),
                Err(_) => Err("Could not open this backup file.".into()),
            })
            .await
            .unwrap_or_else(|_| Err("Could not import this backup file.".into()));
            context.send(Event::Imported {
                result: Box::new(import),
                revision,
            });
        }
        Command::MergeImport {
            mut library,
            import,
            revision,
        } => {
            match tokio::task::spawn_blocking(move || {
                let counts = library.merge_with_watch_later(*import);
                Event::ImportMerged {
                    library,
                    counts,
                    revision,
                }
            })
            .await
            {
                Ok(event) => context.send(event),
                Err(_) => context.send(Event::Notice("Could not merge this Takeout file.".into())),
            }
        }
        Command::AddAccount { account, method } => {
            let sessions = Live(context.rp.clone());
            context.send(Event::SigningIn);
            let result = match method {
                SignInMethod::File(picked) => match picked.await {
                    Some(file) => {
                        let text = String::from_utf8_lossy(&file.read().await).into_owned();
                        match account::cookie_header(&text) {
                            Ok(cookie) => start_session(&sessions, cookie, account.id).await,
                            Err(error) => Err(error),
                        }
                    }
                    None => {
                        context.send(Event::SignedOut);
                        return;
                    }
                },
                SignInMethod::Browser => {
                    let AccountSource::Browser(spec) = &account.source else {
                        return;
                    };
                    session_from_browser(&sessions, spec, account.id).await
                }
            };
            finish_sign_in(&context, &sessions, account, result);
        }
        Command::Switch(account) => {
            // Leave the current session first so the store only ever
            // holds one live one.
            innertube::sign_out(&context.rp).await;
            restore(&context, &Live(context.rp.clone()), &account).await;
        }
        Command::SignOut => {
            innertube::sign_out(&context.rp).await;
            context.send(Event::SignedOut);
        }
        Command::ResetSession => {
            innertube::sign_out(&context.rp).await;
        }
        Command::RemoveAccount(id) => {
            remove_account(&context, id, account::delete_session).await;
        }
        Command::SetAlertsEvery(minutes) => {
            // Replace the timer: an abort is safe for a task that only
            // sleeps and sends.
            let mut guard = context.alerts_timer.lock().await;
            if let Some(timer) = guard.take() {
                timer.abort();
            }
            if minutes > 0 {
                let context = context.clone();
                *guard = Some(tokio::spawn(async move {
                    // The first check comes soon after start, not only
                    // after a full interval.
                    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                    context.send(Event::CheckAlerts);
                    loop {
                        tokio::time::sleep(std::time::Duration::from_secs(u64::from(minutes) * 60))
                            .await;
                        context.send(Event::CheckAlerts);
                    }
                }));
            }
        }
        Command::Notify { videos, language } => {
            // notify-rust's zbus backend blocks on D-Bus; off the runtime.
            tokio::task::spawn_blocking(move || {
                let (summary, body) = youtfast_logic::alerts::notify_text(&videos, language);
                if let Err(error) = notify_rust::Notification::new()
                    .appname("YouTFast")
                    .summary(&summary)
                    .body(&body)
                    .icon("youtfast")
                    .show()
                {
                    log::warn!("the desktop notification failed: {error}");
                }
            });
        }
        Command::ConfigureDeviceSync {
            settings,
            generation,
        } => {
            sync::configure(&context, settings, generation).await;
        }
        Command::SyncDevices { manual, generation } => {
            sync::sync_now(&context, manual, generation).await;
        }
        Command::SaveLibrary(library) => {
            context.library_saves.send_modify(|slot| {
                slot.save_seq = slot.save_seq.wrapping_add(1);
                slot.value = Some(*library);
            });
        }
        Command::SyncLibrarySnapshot(library) => {
            context.library_saves.send_modify(|slot| {
                slot.value = Some(*library);
            });
        }
        Command::SaveSettings(settings) => {
            context.settings_saves.send_modify(|slot| {
                slot.save_seq = slot.save_seq.wrapping_add(1);
                slot.value = Some(*settings);
            });
        }
        Command::SaveDownloads(downloads) => {
            context.downloads_saves.send_modify(|slot| {
                slot.save_seq = slot.save_seq.wrapping_add(1);
                slot.value = Some(*downloads);
            });
        }
        Command::Download(job) => {
            let _ = context
                .downloads_cmd
                .send(downloads::ManagerCommand::Enqueue(job));
        }
        Command::DownloadControl(control) => {
            let _ = context
                .downloads_cmd
                .send(downloads::ManagerCommand::Control(control));
        }
        Command::CheckDownloadTools => {
            let _ = context
                .downloads_cmd
                .send(downloads::ManagerCommand::CheckTools);
        }
        Command::DeleteDownload { id, files, partial } => {
            let _ = context
                .downloads_cmd
                .send(downloads::ManagerCommand::Delete { id, files, partial });
        }
        Command::AcknowledgeDownloadOutcome(id) => {
            let _ = context
                .downloads_cmd
                .send(downloads::ManagerCommand::AcknowledgeOutcome(id));
        }
        Command::ShowInFolder(path) => {
            let result = tokio::task::spawn_blocking(move || downloads::open_in_folder(&path))
                .await
                .unwrap_or(Err("Could not open the download folder."));
            if let Err(message) = result {
                log::warn!("could not open the download folder");
                context.send(Event::Notice(message.to_owned()));
            }
        }
        Command::PickDownloadFolder(picked) => {
            if let Some(handle) = picked.await {
                context.send(Event::DownloadFolderPicked(handle.path().to_path_buf()));
            }
        }
        Command::LoadBrowserProfiles => {
            let (browsers, profiles) = tokio::task::spawn_blocking(account::discover_browsers)
                .await
                .unwrap_or_default();
            context.send(Event::BrowserProfiles { browsers, profiles });
        }
        Command::CheckForUpdates { manual } => {
            let result = tokio::task::spawn_blocking(youtfast_desktop::updater::check_latest)
                .await
                .unwrap_or_else(|_| Err("Could not check for updates. Retry later.".to_owned()));
            if result.is_err() {
                log::warn!("update check failed");
            }
            context.send(Event::UpdateChecked {
                result: result.map(|release| release.map(Box::new)),
                manual,
            });
        }
        Command::SetUpdateSchedule(enabled) => {
            let mut guard = context.update_timer.lock().await;
            if let Some(timer) = guard.take() {
                timer.abort();
            }
            if enabled {
                let context = context.clone();
                *guard = Some(tokio::spawn(async move {
                    const CHECK_EVERY: std::time::Duration =
                        std::time::Duration::from_secs(12 * 60 * 60);
                    loop {
                        tokio::time::sleep(CHECK_EVERY).await;
                        context.send(Event::CheckUpdates);
                    }
                }));
            }
        }
        Command::InstallUpdate { release, auto } => {
            let cache_dir = context.dirs.cache.clone();
            let to_install = (*release).clone();
            let result = tokio::task::spawn_blocking(move || {
                youtfast_desktop::updater::install_release(&to_install, &cache_dir)
            })
            .await
            .unwrap_or_else(|_| Err("Could not install the update on this system.".to_owned()));
            if result.is_err() {
                log::warn!("update installation failed");
            } else {
                log::info!("updated youtfast");
            }
            context.send(Event::UpdateInstalled {
                release,
                auto,
                result,
            });
        }
        Command::NotifyUpdate {
            version,
            kind,
            auto_installed,
            language,
        } => {
            tokio::task::spawn_blocking(move || {
                let (summary, body) = youtfast_desktop::updater::notify_update_text(
                    &version,
                    kind,
                    auto_installed,
                    language,
                );
                if let Err(error) = notify_rust::Notification::new()
                    .appname("YouTFast")
                    .summary(&summary)
                    .body(&body)
                    .icon("youtfast")
                    .show()
                {
                    log::warn!("the desktop notification failed: {error}");
                }
            });
        }
        Command::DeArrowThumbnails { urls, consent } => {
            for (url, _, mut interest) in urls {
                let task = url.clone();
                let context = context.clone();
                let consent = consent.clone();
                tokio::spawn(async move {
                    // As with ordinary thumbnails, an image scrolled away
                    // leaves the queue; a transfer under way completes.
                    let turn = tokio::select! {
                        biased;
                        _ = interest.changed() => {
                            context.send(Event::ThumbnailCancelled(url));
                            return;
                        }
                        turn = context.thumb_sem.acquire() => turn,
                    };
                    let Some(result) = dearrow_request(turn, &consent, move || {
                        youtfast_youtube::thumbs::fetch_in_memory(&task)
                    })
                    .await
                    else {
                        return;
                    };
                    if !consent.is_current() {
                        return;
                    }
                    let result = result.unwrap_or(Err(youtfast_youtube::thumbs::Failure::Network));
                    if let Err(reason) = &result {
                        log::warn!("{}", reason.code());
                    }
                    context.send(Event::DeArrowThumbnail {
                        url,
                        consent,
                        result,
                    });
                });
            }
        }
        Command::CacheThumbnails(urls) => {
            let dir = context.dirs.cache.join("thumbnails");
            for (url, refresh, mut interest) in urls {
                if youtfast_youtube::thumbs::is_memory_only(&url) {
                    continue;
                }
                if !context.thumb_pending.lock().unwrap().insert(url.clone()) {
                    continue;
                }
                let path = youtfast_youtube::thumbs::path(&dir, &url);
                let context = context.clone();
                tokio::spawn(async move {
                    let cancelled = || {
                        context.thumb_pending.lock().unwrap().remove(&url);
                        context.send(Event::ThumbnailCancelled(url.clone()));
                    };
                    // A kept file answers at once: only downloads wait for
                    // a turn, so a page's cached thumbnails never queue
                    // behind its new ones.
                    let download_thumbs = context.dirs.download_thumbnails();
                    let lookup = if refresh {
                        youtfast_youtube::thumbs::CacheLookup::Miss
                    } else {
                        let path = path.clone();
                        let url_for_saved = url.clone();
                        let saved_dir = download_thumbs.clone();
                        let _turn = tokio::select! {
                            biased;
                            _ = interest.changed() => return cancelled(),
                            turn = context.thumb_disk_sem.acquire() => turn,
                        };
                        tokio::task::spawn_blocking(move || {
                            match youtfast_youtube::thumbs::lookup_cached(&path) {
                                hit @ youtfast_youtube::thumbs::CacheLookup::Hit(_) => hit,
                                other => match downloads::lookup_saved_thumbnail(
                                    &saved_dir,
                                    &url_for_saved,
                                ) {
                                    hit @ youtfast_youtube::thumbs::CacheLookup::Hit(_) => hit,
                                    _ => other,
                                },
                            }
                        })
                        .await
                        .unwrap_or(youtfast_youtube::thumbs::CacheLookup::Miss)
                    };
                    let result = match lookup {
                        youtfast_youtube::thumbs::CacheLookup::Hit(bytes) => Ok(bytes),
                        lookup @ (youtfast_youtube::thumbs::CacheLookup::Miss
                        | youtfast_youtube::thumbs::CacheLookup::Corrupt) => {
                            let _permit = tokio::select! {
                                biased;
                                _ = interest.changed() => return cancelled(),
                                turn = context.thumb_sem.acquire() => turn,
                            };
                            let task = url.clone();
                            let gate = context.rp.gate().clone();
                            let thumb_youtube = context.thumb_youtube.clone();
                            let needs_repair = refresh
                                || matches!(lookup, youtfast_youtube::thumbs::CacheLookup::Corrupt);
                            let fetched = tokio::task::spawn_blocking(move || {
                                thumb_youtube.fetch(&gate, &task, || {
                                    if needs_repair {
                                        youtfast_youtube::thumbs::load_or_fetch(
                                            &task, &path, refresh,
                                        )
                                    } else {
                                        youtfast_youtube::thumbs::fetch(&task, &path)
                                    }
                                })
                            })
                            .await
                            .unwrap_or(Err(youtfast_youtube::thumbs::Failure::Network));
                            if fetched.is_err() {
                                let url_for_saved = url.clone();
                                let saved = tokio::task::spawn_blocking(move || {
                                    downloads::lookup_saved_thumbnail(
                                        &download_thumbs,
                                        &url_for_saved,
                                    )
                                })
                                .await
                                .unwrap_or(youtfast_youtube::thumbs::CacheLookup::Miss);
                                match saved {
                                    youtfast_youtube::thumbs::CacheLookup::Hit(bytes) => Ok(bytes),
                                    _ => fetched,
                                }
                            } else {
                                fetched
                            }
                        }
                    };
                    if let Err(reason) = &result {
                        log::warn!("{}", reason.code());
                    }
                    context.thumb_pending.lock().unwrap().remove(&url);
                    context.send(Event::Thumbnail { url, result });
                });
            }
        }
    }
}

/// How long a save waits for more saves to pile up behind it: a burst —
/// a video's open, its details and its finish can be seconds apart —
/// writes once, not once each. `on_exit` saves directly, so this delay
/// never puts the last state at risk.
const SAVE_DEBOUNCE: std::time::Duration = std::time::Duration::from_secs(1);

/// Writes the newest snapshot of one file, one write at a time: saves sent
/// during a write collapse into the next, and an older snapshot never
/// lands after a newer one. `what` names the file ("library"); a failed
/// write is logged and shown.
async fn writer<T: Clone + Send + Sync + 'static>(
    context: Context,
    what: &'static str,
    path: PathBuf,
    mut snapshots: watch::Receiver<PendingWrite<T>>,
    gate: Arc<SaveGate>,
    save: fn(&T, &Path) -> std::io::Result<()>,
) {
    let mut written_seq = 0u64;
    while snapshots.changed().await.is_ok() {
        if snapshots.borrow_and_update().save_seq == written_seq {
            continue;
        }
        tokio::time::sleep(SAVE_DEBOUNCE).await;
        let (seq, value) = {
            let guard = snapshots.borrow_and_update();
            (guard.save_seq, guard.value.clone())
        };
        if seq == written_seq {
            continue;
        }
        written_seq = seq;
        let Some(value) = value else {
            continue;
        };
        let path = path.clone();
        let gate = gate.clone();
        let latest = snapshots.clone();
        match tokio::task::spawn_blocking(move || {
            gate.write(false, || {
                // A synchronous account reservation may already have saved a newer snapshot.
                if latest.borrow().save_seq == seq {
                    save(&value, &path)?;
                }
                Ok(())
            })
        })
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                log::error!("could not save the {what}: {error}");
                context.send(Event::Notice(format!("Could not save the {what}: {error}")));
            }
            Err(error) => log::error!("saving the {what} failed: {error}"),
        }
    }
}

/// Maps local recommendation duration and priority preferences onto YouTube
/// search options so topic discovery fetches matching candidates directly.
fn topic_search_options(
    preferences: &youtfast_storage::settings::Recommendations,
) -> innertube::SearchOptions {
    use youtfast_storage::settings::{RecommendationDuration, RecommendationPriority};
    let length = match preferences.duration {
        RecommendationDuration::Any => innertube::SearchLength::Any,
        RecommendationDuration::Short => innertube::SearchLength::Short,
        RecommendationDuration::Medium => innertube::SearchLength::Medium,
        RecommendationDuration::Long => innertube::SearchLength::Long,
    };
    let date = match preferences.priority {
        RecommendationPriority::Recent => innertube::SearchDate::Month,
        RecommendationPriority::Balanced | RecommendationPriority::FewerViews => {
            innertube::SearchDate::Any
        }
    };
    innertube::SearchOptions {
        kind: innertube::SearchKind::Videos,
        order: innertube::SearchOrder::Relevance,
        date,
        length,
        live: false,
    }
}

/// Drops a strict upload-date filter when a narrow topic query returns no usable candidates,
/// keeping the chosen duration constraint intact.
fn relaxed_topic_search_options(
    options: innertube::SearchOptions,
) -> Option<innertube::SearchOptions> {
    (options.date != innertube::SearchDate::Any).then_some(innertube::SearchOptions {
        date: innertube::SearchDate::Any,
        ..options
    })
}

async fn fetch_recommendation_candidate(
    public: Client,
    requests: Arc<RecommendationRequests>,
    consent: TopicSearchConsent,
    key: CandidateKey,
    latest_start: Instant,
) -> Result<Vec<Video>, String> {
    match key {
        // Seed lookups always use the signed-out client so cached candidate
        // pages stay public and independent of the active account session.
        CandidateKey::Seed { id } => requests
            .fetch(latest_start, innertube::details(&public, &id))
            .await
            .map(|details| details.related),
        CandidateKey::Topic { query, options } => {
            // Presets and opted-in interests always use a signed-out client derived from the
            // shared YouTube request gate.
            let (items, _) = requests
                .fetch(latest_start, async {
                    // Waiting for the limiter does not authorize a search.
                    if !consent.is_current() {
                        return Err("Topic search authorization was revoked".to_owned());
                    }
                    innertube::search_filtered(&public, &query, options).await
                })
                .await?;
            Ok(match items {
                PageItems::Videos(mut videos) => {
                    videos.truncate(25);
                    videos
                }
                _ => Vec::new(),
            })
        }
    }
}

#[derive(Clone, Default)]
struct CandidateLookup {
    cache: Arc<RecommendationCache>,
    cache_mode: RecommendationCacheMode,
    fetched_any: Arc<AtomicBool>,
}

impl CandidateLookup {
    async fn get_or_fetch<F: Future<Output = Result<Vec<Video>, String>>>(
        &self,
        key: CandidateKey,
        fetch: impl FnOnce(CandidateKey) -> F,
    ) -> Result<Arc<[Video]>, String> {
        if self.cache_mode != RecommendationCacheMode::Refresh {
            if let Some(videos) = self.cache.get(&key) {
                return Ok(videos);
            }
            if self.cache_mode == RecommendationCacheMode::CacheOnly {
                return Ok(self.cache.get_stale(&key).unwrap_or_else(|| Arc::from([])));
            }
        }
        let videos: Arc<[Video]> = fetch(key.clone()).await?.into();
        self.cache.store(key, Arc::clone(&videos));
        self.fetched_any.store(true, Ordering::Relaxed);
        Ok(videos)
    }

    fn cached_preview(
        &self,
        seeds: &[youtfast_logic::recommend::Seed],
        topic_work: &[(usize, String)],
        options: innertube::SearchOptions,
        ranking: &RankingContext<'_>,
    ) -> Option<Vec<Video>> {
        let mut history_related = Vec::new();
        for seed in seeds {
            let key = CandidateKey::Seed {
                id: seed.id.clone(),
            };
            if let Some(videos) = self.cache.get_stale(&key) {
                history_related.push((seed.weight, videos));
            }
        }
        let mut topic_batches = Vec::new();
        if ranking.topic_search_consent.is_current() {
            for (index, query) in topic_work {
                let primary_key = CandidateKey::Topic {
                    query: query.clone(),
                    options,
                };
                let mut chosen = self.cache.get_stale(&primary_key);
                if let Some(fallback_options) = relaxed_topic_search_options(options)
                    && !chosen.as_deref().is_some_and(|videos| {
                        youtfast_logic::recommend::has_eligible_candidates(
                            videos,
                            ranking.taste,
                            ranking.preferences,
                        )
                    })
                    && let Some(fallback) = self.cache.get_stale(&CandidateKey::Topic {
                        query: query.clone(),
                        options: fallback_options,
                    })
                {
                    chosen = Some(fallback);
                }
                if let Some(videos) = chosen {
                    topic_batches.push((*index, videos));
                }
            }
        }
        if history_related.is_empty() && topic_batches.is_empty() {
            return None;
        }
        let videos = rank_snapshot(&history_related, &topic_batches, ranking);
        (!videos.is_empty()).then_some(videos)
    }
}

async fn search_topic_pages<F: Future<Output = Result<Vec<Video>, String>>>(
    candidates: &CandidateLookup,
    query: &str,
    options: innertube::SearchOptions,
    consent: &TopicSearchConsent,
    has_eligible: impl Fn(&[Video]) -> bool,
    fetch: impl Fn(CandidateKey) -> F,
) -> Result<Arc<[Video]>, String> {
    let key = |options| CandidateKey::Topic {
        query: query.to_owned(),
        options,
    };
    let request = async |options| {
        tokio::select! {
            biased;
            () = consent.revoked() => Ok(Arc::from([])),
            result = candidates.get_or_fetch(key(options), &fetch) => result,
        }
    };
    let videos = request(options).await?;
    if let Some(fallback) = relaxed_topic_search_options(options)
        && !has_eligible(&videos)
    {
        return request(fallback).await;
    }
    Ok(videos)
}

enum LocalCandidateBatch {
    History(f64, Result<Arc<[Video]>, String>),
    Topic(usize, Result<Arc<[Video]>, String>),
}

/// The seeds' related videos and any active topic searches share a paced request
/// budget. A failing source is skipped if any usable videos remain.
#[cfg(test)]
async fn local_recommendations<F, Fut>(
    candidates: &CandidateLookup,
    seeds: Vec<youtfast_logic::recommend::Seed>,
    taste: youtfast_logic::recommend::Taste,
    preferences: &youtfast_storage::settings::Recommendations,
    topic_search_consent: &TopicSearchConsent,
    deadline: Instant,
    fetch: F,
) -> Result<Vec<Video>, String>
where
    F: Fn(CandidateKey) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Vec<Video>, String>> + Send,
{
    local_recommendations_gated(
        None,
        candidates,
        seeds,
        taste,
        preferences,
        topic_search_consent,
        deadline,
        |_| {},
        fetch,
    )
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper separating optional YouTube circuit probing and partial streaming from unit-tested recommendation ranking"
)]
async fn local_recommendations_gated<F, Fut>(
    rp: Option<&Client>,
    candidates: &CandidateLookup,
    seeds: Vec<youtfast_logic::recommend::Seed>,
    taste: youtfast_logic::recommend::Taste,
    preferences: &youtfast_storage::settings::Recommendations,
    topic_search_consent: &TopicSearchConsent,
    deadline: Instant,
    mut on_partial: impl FnMut(Vec<Video>),
    fetch: F,
) -> Result<Vec<Video>, String>
where
    F: Fn(CandidateKey) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Vec<Video>, String>> + Send,
{
    let now = youtfast_core::util::now();
    let queries: Vec<String> = preferences
        .topic_queries(!seeds.is_empty())
        .into_iter()
        .map(str::to_owned)
        .collect();
    if seeds.is_empty() && queries.is_empty() {
        return Ok(Vec::new());
    }
    let options = topic_search_options(preferences);
    let taste = Arc::new(taste);
    let fetch = Arc::new(fetch);

    let mut topic_work: Vec<(usize, String)> = queries.into_iter().enumerate().collect();
    let mut seed_work = seeds;
    let mut precollected = Vec::new();

    let ranking = RankingContext {
        taste: &taste,
        preferences,
        now,
        topic_search_consent,
    };

    let topic_needs_network = |query: &str| {
        if !ranking.topic_search_consent.is_current() {
            return false;
        }
        if candidates.cache_mode == RecommendationCacheMode::Refresh {
            return true;
        }
        let Some(primary) = candidates.cache.get(&CandidateKey::Topic {
            query: query.to_owned(),
            options,
        }) else {
            return true;
        };
        if let Some(fallback) = relaxed_topic_search_options(options)
            && !youtfast_logic::recommend::has_eligible_candidates(
                &primary,
                ranking.taste,
                ranking.preferences,
            )
        {
            return candidates
                .cache
                .get(&CandidateKey::Topic {
                    query: query.to_owned(),
                    options: fallback,
                })
                .is_none();
        }
        false
    };
    let seed_needs_network = |id: &str| {
        candidates.cache_mode == RecommendationCacheMode::Refresh
            || candidates
                .cache
                .get(&CandidateKey::Seed { id: id.to_owned() })
                .is_none()
    };

    let needs_network = match candidates.cache_mode {
        RecommendationCacheMode::CacheOnly => false,
        RecommendationCacheMode::Refresh | RecommendationCacheMode::PreferCache => {
            topic_work
                .iter()
                .any(|(_, query)| topic_needs_network(query))
                || seed_work.iter().any(|seed| seed_needs_network(&seed.id))
        }
    };

    let mut preview_emitted = false;
    if candidates.cache_mode == RecommendationCacheMode::PreferCache
        && needs_network
        && let Some(preview) = candidates.cached_preview(&seed_work, &topic_work, options, &ranking)
    {
        on_partial(preview);
        preview_emitted = true;
    }

    if needs_network && let Some(rp) = rp {
        rp.check_paused().map_err(innertube::text)?;
        // When the circuit is half-open, probe with one uncached candidate
        // first and fan out the rest only if the probe succeeds.
        if rp.gate().status() != YouTubeRequestStatus::Ready {
            if let Some(pos) = topic_work
                .iter()
                .position(|(_, query)| topic_needs_network(query))
            {
                let (index, query) = topic_work.remove(pos);
                let videos = search_topic_pages(
                    candidates,
                    &query,
                    options,
                    topic_search_consent,
                    |videos| {
                        youtfast_logic::recommend::has_eligible_candidates(
                            videos,
                            &taste,
                            preferences,
                        )
                    },
                    |key| fetch(key),
                )
                .await;
                rp.check_paused().map_err(innertube::text)?;
                precollected.push(LocalCandidateBatch::Topic(index, videos));
            } else if let Some(pos) = seed_work
                .iter()
                .position(|seed| seed_needs_network(&seed.id))
            {
                let seed = seed_work.remove(pos);
                let key = CandidateKey::Seed { id: seed.id };
                let related = candidates.get_or_fetch(key, |key| fetch(key)).await;
                rp.check_paused().map_err(innertube::text)?;
                precollected.push(LocalCandidateBatch::History(seed.weight, related));
            }
        }
    }

    let mut tasks = tokio::task::JoinSet::new();
    for batch in precollected {
        tasks.spawn(std::future::ready(batch));
    }
    for (index, query) in topic_work {
        let candidates = candidates.clone();
        let fetch = fetch.clone();
        let consent = topic_search_consent.clone();
        let taste = taste.clone();
        let preferences = preferences.clone();
        tasks.spawn(async move {
            let videos = search_topic_pages(
                &candidates,
                &query,
                options,
                &consent,
                |videos| {
                    youtfast_logic::recommend::has_eligible_candidates(videos, &taste, &preferences)
                },
                |key| fetch(key),
            )
            .await;
            LocalCandidateBatch::Topic(index, videos)
        });
    }
    for seed in seed_work {
        let candidates = candidates.clone();
        let fetch = fetch.clone();
        tasks.spawn(async move {
            let key = CandidateKey::Seed { id: seed.id };
            let related = candidates.get_or_fetch(key, |key| fetch(key)).await;
            LocalCandidateBatch::History(seed.weight, related)
        });
    }

    rank_local_candidates_with_partial(tasks, &ranking, deadline, preview_emitted, on_partial).await
}

struct RankingContext<'a> {
    taste: &'a youtfast_logic::recommend::Taste,
    preferences: &'a youtfast_storage::settings::Recommendations,
    now: i64,
    topic_search_consent: &'a TopicSearchConsent,
}

fn rank_snapshot(
    history_related: &[(f64, Arc<[Video]>)],
    topic_batches: &[(usize, Arc<[Video]>)],
    ranking: &RankingContext<'_>,
) -> Vec<Video> {
    let mut history_sorted = history_related.to_vec();
    history_sorted.sort_by(|a, b| b.0.total_cmp(&a.0));
    let topics: Vec<Arc<[Video]>> = if ranking.topic_search_consent.is_current() {
        let mut sorted = topic_batches.to_vec();
        sorted.sort_by_key(|(index, _)| *index);
        sorted.into_iter().map(|(_, videos)| videos).collect()
    } else {
        Vec::new()
    };
    youtfast_logic::recommend::rank_combined(
        &history_sorted,
        &topics,
        ranking.taste,
        ranking.preferences,
        ranking.now,
    )
}

#[cfg(test)]
async fn rank_local_candidates(
    tasks: tokio::task::JoinSet<LocalCandidateBatch>,
    taste: &youtfast_logic::recommend::Taste,
    preferences: &youtfast_storage::settings::Recommendations,
    now: i64,
    topic_search_consent: &TopicSearchConsent,
    deadline: Instant,
) -> Result<Vec<Video>, String> {
    let ranking = RankingContext {
        taste,
        preferences,
        now,
        topic_search_consent,
    };
    rank_local_candidates_with_partial(tasks, &ranking, deadline, false, |_| {}).await
}

async fn rank_local_candidates_with_partial(
    mut tasks: tokio::task::JoinSet<LocalCandidateBatch>,
    ranking: &RankingContext<'_>,
    deadline: Instant,
    mut emitted_partial: bool,
    mut on_partial: impl FnMut(Vec<Video>),
) -> Result<Vec<Video>, String> {
    let mut failure = None;
    let mut topic_failure = None;
    let mut history_related = Vec::new();
    let mut topic_batches = Vec::new();
    let mut non_empty_batches = 0usize;
    loop {
        let done = match tokio::time::timeout_at(deadline, tasks.join_next()).await {
            Ok(Some(done)) => done,
            Ok(None) => break,
            Err(_) => {
                failure.get_or_insert_with(|| LOAD_OVERDUE.to_owned());
                break;
            }
        };
        match done {
            Ok(LocalCandidateBatch::History(weight, Ok(videos))) => {
                if !videos.is_empty() {
                    non_empty_batches += 1;
                }
                history_related.push((weight, videos));
            }
            Ok(LocalCandidateBatch::History(_, Err(error))) => {
                log::warn!("a seed's related videos failed: {error}");
                failure = Some(error);
            }
            Ok(LocalCandidateBatch::Topic(index, Ok(videos))) => {
                if !videos.is_empty() {
                    non_empty_batches += 1;
                }
                topic_batches.push((index, videos));
            }
            Ok(LocalCandidateBatch::Topic(_, Err(error))) => {
                topic_failure = Some(error);
            }
            Err(error) => log::warn!("a seed's lookup stopped: {error}"),
        }
        if !emitted_partial && !tasks.is_empty() && non_empty_batches >= PARTIAL_READY_BATCHES {
            let partial = rank_snapshot(&history_related, &topic_batches, ranking);
            if !partial.is_empty() {
                on_partial(partial);
                emitted_partial = true;
            }
        }
    }
    // The order the answers came in is not the seeds' or topics': keep both stable.
    history_related.sort_by(|a, b| b.0.total_cmp(&a.0));
    topic_batches.sort_by_key(|(index, _)| *index);
    let topics: Vec<Arc<[Video]>> = if !ranking.topic_search_consent.is_current() {
        Vec::new()
    } else {
        if topic_failure.is_some() {
            failure = topic_failure;
        }
        topic_batches
            .into_iter()
            .map(|(_, videos)| videos)
            .collect()
    };
    let videos = youtfast_logic::recommend::rank_combined(
        &history_related,
        &topics,
        ranking.taste,
        ranking.preferences,
        ranking.now,
    );
    if videos.is_empty()
        && let Some(error) = failure
    {
        return Err(error);
    }
    Ok(videos)
}

async fn load(
    context: &Context,
    request: Request,
    deadline: Option<Instant>,
    worker: &Context,
    slot: Slot,
    generation: u64,
) -> Result<Payload, String> {
    let rp = &context.rp;
    let text = innertube::text;
    Ok(match request {
        Request::Search { query, options } => {
            let (items, channel_meta, more) =
                innertube::search_filtered_with_meta(rp, &query, options).await?;
            Payload::Search {
                items,
                channel_meta,
                more,
            }
        }
        Request::MoreSearch { more, kind } => {
            let (items, channel_meta, more) = match kind {
                innertube::SearchKind::Videos => {
                    let (items, more) = innertube::more_videos(rp, &more).await?;
                    (PageItems::Videos(items), Vec::new(), more)
                }
                innertube::SearchKind::Channels => {
                    let (items, meta, more) = innertube::more_channels_with_meta(rp, &more).await?;
                    (PageItems::Channels(items), meta, more)
                }
                innertube::SearchKind::Playlists => {
                    let (items, more) = innertube::more_playlists(rp, &more).await?;
                    (PageItems::Playlists(items), Vec::new(), more)
                }
            };
            Payload::More {
                items,
                channel_meta,
                more,
            }
        }
        Request::Feed { channels, account } => {
            let (videos, more) = innertube::feed(rp, channels, account, &context.rss).await?;
            Payload::Feed { videos, more }
        }
        Request::ForYou(request) => {
            let ForYouRequest {
                account,
                cache_mode,
                seeds,
                taste,
                preferences,
                topic_search_consent,
            } = *request;
            if account {
                match innertube::recommended(rp).await {
                    Ok((videos, more)) if !videos.is_empty() => {
                        return Ok(Payload::ForYou {
                            videos,
                            more,
                            from_account: true,
                            partial: false,
                        });
                    }
                    Ok(_) => log::info!("the account has no recommendations; making some here"),
                    Err(error) if error == youtfast_core::privacy::YOUTUBE_RATE_LIMITED => {
                        return Err(error);
                    }
                    Err(error) => log::warn!("the account's recommendations failed: {error}"),
                }
            }
            let rp = rp.clone();
            let public = rp.public_client();
            let requests = context.recommendation_requests.clone();
            let consent = topic_search_consent.clone();
            let candidate_deadline =
                deadline.expect("For you has a deadline") - RECOMMENDATION_RANK_BUDGET;
            let latest_start = candidate_deadline - innertube::client::REQUEST_TIMEOUT;
            let partial_worker = worker.clone();
            let lookup = CandidateLookup {
                cache: context.recommendation_cache.clone(),
                cache_mode,
                fetched_any: Arc::new(AtomicBool::new(false)),
            };
            let videos = local_recommendations_gated(
                Some(&rp),
                &lookup,
                seeds,
                taste,
                &preferences,
                &topic_search_consent,
                candidate_deadline,
                move |videos| {
                    partial_worker.send(Event::Loaded {
                        slot,
                        generation,
                        result: Ok(Payload::ForYou {
                            videos,
                            more: None,
                            from_account: false,
                            partial: true,
                        }),
                    });
                },
                move |key| {
                    fetch_recommendation_candidate(
                        public.clone(),
                        requests.clone(),
                        consent.clone(),
                        key,
                        latest_start,
                    )
                },
            )
            .await?;
            if lookup.fetched_any.load(Ordering::Relaxed) {
                let cache = context.recommendation_cache.clone();
                let path = context.dirs.recommendations_cache();
                tokio::task::spawn_blocking(move || {
                    cache.save_to_disk(&path);
                });
            }
            Payload::ForYou {
                videos,
                more: None,
                from_account: false,
                partial: false,
            }
        }
        Request::MoreFeed(more)
        | Request::MoreVideos(more)
        | Request::More {
            more,
            playlists: false,
        } => {
            let (videos, next) = innertube::more_videos(rp, &more).await?;
            Payload::More {
                items: PageItems::Videos(videos),
                channel_meta: Vec::new(),
                more: next,
            }
        }
        Request::Shorts { channels } => {
            rp.check_paused().map_err(text)?;
            Payload::Videos(innertube::channel_shorts(rp, channels, 6).await)
        }
        Request::Alerts { channels, account } => {
            let (videos, _) = innertube::feed(rp, channels, account, &context.rss).await?;
            Payload::Feed { videos, more: None }
        }
        Request::Subscriptions => {
            let (items, channel_meta, more) =
                innertube::subscriptions_with_meta(rp).await.map_err(text)?;
            Payload::Channels {
                items,
                channel_meta,
                more,
            }
        }
        Request::MoreSubscriptions(more) => {
            let (items, channel_meta, next) = innertube::more_channels_with_meta(rp, &more).await?;
            Payload::More {
                items: PageItems::Channels(items),
                channel_meta,
                more: next,
            }
        }
        Request::History => {
            let (items, more) = innertube::history(rp).await.map_err(text)?;
            Payload::History { items, more }
        }
        Request::MoreHistory(more) => {
            let (items, next) = innertube::more_history(rp, &more).await?;
            Payload::More {
                items: PageItems::History(items),
                channel_meta: Vec::new(),
                more: next,
            }
        }
        Request::WatchLater => {
            let (items, more) = innertube::watch_later(rp).await.map_err(text)?;
            Payload::VideoList { items, more }
        }
        Request::Liked => {
            let (items, more) = innertube::liked(rp).await.map_err(text)?;
            Payload::VideoList { items, more }
        }
        Request::Playlists => {
            let (items, more) = innertube::playlists(rp).await.map_err(text)?;
            Payload::Playlists { items, more }
        }
        Request::Playlist(id) => {
            let (details, items, more) = innertube::playlist_details(rp, &id).await?;
            Payload::PlaylistPage {
                details: Box::new(details),
                items,
                more,
            }
        }
        Request::ChannelTab { id, tab, order } => match tab {
            youtfast_core::model::ChannelTab::Playlists => {
                let (header, items, more) = innertube::channel_playlists_page(rp, &id).await?;
                Payload::ChannelPage {
                    header: Box::new(header),
                    items: PageItems::Playlists(items),
                    more,
                }
            }
            _ => {
                let (header, items, more) = innertube::channel_tab(rp, &id, &tab, order).await?;
                Payload::ChannelPage {
                    header: Box::new(header),
                    items: PageItems::Videos(items),
                    more,
                }
            }
        },
        Request::ChannelAbout { id, needs_header } => {
            let (header, about) = innertube::channel_about(rp, &id, needs_header).await?;
            Payload::About {
                header: header.map(Box::new),
                about: Box::new(about),
            }
        }
        Request::More {
            more,
            playlists: true,
        }
        | Request::MorePlaylists(more) => {
            let (items, next) = innertube::more_playlists(rp, &more).await?;
            Payload::More {
                items: PageItems::Playlists(items),
                channel_meta: Vec::new(),
                more: next,
            }
        }
    })
}

/// What signing in reaches outside the backend: YouTube's session, the
/// credential store and the browsers. [`Live`] is the real one; tests give
/// their own, so that none of them touches a keyring, a browser or YouTube.
trait Sessions: Clone + Send + Sync + 'static {
    fn sign_in(&self, cookie: String) -> impl Future<Output = Result<(), innertube::Error>> + Send;
    fn sign_out(&self) -> impl Future<Output = ()> + Send;
    fn load(&self, id: u32) -> impl Future<Output = Result<Option<String>, String>> + Send;
    fn migrate_legacy(&self) -> impl Future<Output = Result<Option<String>, String>> + Send;
    fn save(&self, id: u32, cookie: String) -> impl Future<Output = Result<(), String>> + Send;
    fn browser_cookies(&self, spec: &str) -> impl Future<Output = Result<String, String>> + Send;
    fn ytdl_browser(&self, spec: &str) -> impl Future<Output = Result<String, String>> + Send;
}

/// The sessions of the InnerTube client `0`, kept in the system keyring.
#[derive(Clone)]
struct Live(innertube::Client);

impl Sessions for Live {
    async fn sign_in(&self, cookie: String) -> Result<(), innertube::Error> {
        innertube::sign_in(&self.0, cookie).await
    }

    async fn sign_out(&self) {
        innertube::sign_out(&self.0).await;
    }

    async fn load(&self, id: u32) -> Result<Option<String>, String> {
        account::load_session(id).await
    }

    async fn migrate_legacy(&self) -> Result<Option<String>, String> {
        account::migrate_legacy_session().await
    }

    async fn save(&self, id: u32, cookie: String) -> Result<(), String> {
        account::save_session(id, cookie).await
    }

    async fn browser_cookies(&self, spec: &str) -> Result<String, String> {
        account::cookies_from_browser(spec).await
    }

    async fn ytdl_browser(&self, spec: &str) -> Result<String, String> {
        account::ytdl_browser(spec).await
    }
}

/// Checks the session with YouTube, then keeps it in the credential store.
async fn start_session(sessions: &impl Sessions, cookie: String, id: u32) -> Result<(), String> {
    start_session_classified(sessions, cookie, id)
        .await
        .map_err(RestoreFailure::message)
}

async fn start_session_classified(
    sessions: &impl Sessions,
    cookie: String,
    id: u32,
) -> Result<(), RestoreFailure> {
    sign_in(
        sessions,
        cookie.clone(),
        "YouTube did not accept this session. Sign in again on youtube.com and retry.",
    )
    .await?;
    let result = sessions.save(id, cookie).await;
    if result.is_err() {
        sessions.sign_out().await;
    }
    result.map_err(RestoreFailure::Unavailable)
}

/// Reads a browser's session and starts it as account `id`.
async fn session_from_browser(sessions: &impl Sessions, spec: &str, id: u32) -> Result<(), String> {
    let cookie = sessions.browser_cookies(spec).await?;
    start_session(sessions, cookie, id).await
}

/// Starts using a session; `rejected` is what to say when YouTube does
/// not accept it.
#[derive(Debug, PartialEq, Eq)]
enum RestoreFailure {
    Expired(String),
    Unavailable(String),
}

impl RestoreFailure {
    fn message(self) -> String {
        match self {
            Self::Expired(message) | Self::Unavailable(message) => message,
        }
    }
}

fn sign_in_failure(error: innertube::Error, rejected: &str) -> RestoreFailure {
    if innertube::is_signed_out(&error) {
        RestoreFailure::Expired(rejected.to_owned())
    } else {
        RestoreFailure::Unavailable(innertube::text(error))
    }
}

async fn sign_in(
    sessions: &impl Sessions,
    cookie: String,
    rejected: &str,
) -> Result<(), RestoreFailure> {
    let result = sessions.sign_in(cookie).await;
    if result.is_err() {
        sessions.sign_out().await;
    }
    result.map_err(|error| sign_in_failure(error, rejected))
}

fn finish_sign_in(
    context: &Context,
    sessions: &impl Sessions,
    account: Account,
    result: Result<(), String>,
) {
    match result {
        Ok(()) => {
            log::info!("signed in");
            context.send(Event::AccountAdded(account.clone()));
            signed_in(context, sessions, &account);
        }
        Err(error) => {
            log::warn!("sign-in failed: {error}");
            context.send(Event::SignInFailed(error));
        }
    }
}

/// Signs in with the kept session. A session from a browser that YouTube
/// has since rotated is read from the browser again, once.
async fn restore(context: &Context, sessions: &impl Sessions, account: &Account) {
    // The account older files kept as the single `account` has its
    // session under the unnumbered key; move it on the way in.
    let stored = if account.id == 1 {
        sessions.migrate_legacy().await
    } else {
        sessions.load(account.id).await
    };
    let kept = match stored {
        Ok(Some(cookie)) => sign_in(sessions, cookie, "Your YouTube session has expired.").await,
        Ok(None) => Err(RestoreFailure::Expired(
            "No session is kept on this computer any more.".to_owned(),
        )),
        Err(error) => Err(RestoreFailure::Unavailable(error)),
    };
    let error = match kept {
        Ok(()) => {
            signed_in(context, sessions, account);
            return;
        }
        Err(error) => error,
    };
    if matches!(error, RestoreFailure::Expired(_))
        && let AccountSource::Browser(browser) = &account.source
    {
        log::info!("renewing the session");
        let renewed = match sessions.browser_cookies(browser).await {
            Ok(cookie) => start_session_classified(sessions, cookie, account.id).await,
            Err(error) => Err(RestoreFailure::Unavailable(error)),
        };
        match renewed {
            Ok(()) => {
                signed_in(context, sessions, account);
                return;
            }
            Err(RestoreFailure::Unavailable(error)) => {
                context.send(Event::SessionUnavailable {
                    id: account.id,
                    error,
                });
                return;
            }
            Err(RestoreFailure::Expired(error)) => {
                context.send(Event::SessionExpired(error));
                return;
            }
        }
    }
    match error {
        RestoreFailure::Expired(error) => context.send(Event::SessionExpired(error)),
        RestoreFailure::Unavailable(error) => context.send(Event::SessionUnavailable {
            id: account.id,
            error,
        }),
    }
}

/// Says who signed in; for a browser's account, then finds how yt-dlp
/// opens that browser, for playback.
fn signed_in(context: &Context, sessions: &impl Sessions, account: &Account) {
    context.send(Event::SignedIn(account.id));
    let AccountSource::Browser(spec) = &account.source else {
        return;
    };
    let (context, sessions, spec, id) =
        (context.clone(), sessions.clone(), spec.clone(), account.id);
    tokio::spawn(async move {
        match sessions.ytdl_browser(&spec).await {
            Ok(browser) => context.send(Event::PlaybackCookies {
                account: id,
                browser,
            }),
            Err(error) => log::warn!("videos will play signed out: {error}"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use youtfast_core::model::{Channel, Rating};

    #[tokio::test]
    async fn a_load_that_panics_still_answers_with_a_controlled_failure() {
        let answer: Result<(), String> = watched(
            async { panic!("a synthetic panic") },
            Some(Instant::now() + Duration::from_secs(1)),
        )
        .await;
        assert_eq!(answer.unwrap_err(), LOAD_NO_ANSWER);
    }

    #[tokio::test]
    async fn an_overdue_load_answers_with_the_deadline_failure() {
        let answer = watched(
            std::future::pending::<Result<(), String>>(),
            Some(Instant::now() + Duration::from_millis(5)),
        )
        .await;
        assert_eq!(answer.unwrap_err(), LOAD_OVERDUE);
    }

    #[tokio::test]
    async fn a_normal_load_passes_its_answer_through() {
        let answer = watched(
            async { Ok::<u8, String>(7) },
            Some(Instant::now() + Duration::from_secs(1)),
        )
        .await;
        assert_eq!(answer, Ok(7));
    }

    #[tokio::test]
    async fn a_failing_load_keeps_its_own_controlled_text() {
        let answer = watched(
            async { Err::<u8, String>("the feed is gone".into()) },
            Some(Instant::now() + Duration::from_secs(1)),
        )
        .await;
        assert_eq!(answer.unwrap_err(), "the feed is gone");
    }

    #[tokio::test]
    async fn a_load_without_deadline_still_answers_a_panic() {
        let answer: Result<(), String> = watched(async { panic!("a synthetic panic") }, None).await;
        assert_eq!(answer.unwrap_err(), LOAD_NO_ANSWER);
    }

    #[test]
    fn only_the_feed_loads_without_deadline() {
        let feed = Request::Feed {
            channels: Vec::new(),
            account: false,
        };
        assert_eq!(deadline_of(&feed), None);
        assert_eq!(deadline_of(&Request::Subscriptions), Some(LOAD_DEADLINE));
    }

    #[tokio::test]
    async fn dropping_the_watcher_stops_the_load_it_watches() {
        let task = tokio::spawn(std::future::pending::<()>());
        let watcher = AbortOnDrop(task.abort_handle());
        drop(watcher);
        // A task of `pending` can only end aborted.
        assert!(task.await.is_err());
    }

    #[test]
    fn search_requests_keep_filters_kind_generation_and_session_epoch() {
        let (backend, _outgoing, mut incoming) = scoped_backend(7);
        for &kind in innertube::SearchKind::ALL {
            let options = innertube::SearchOptions {
                kind,
                order: innertube::SearchOrder::Date,
                date: innertube::SearchDate::Day,
                length: innertube::SearchLength::Medium,
                live: true,
            };
            backend.send(Command::Load {
                slot: Slot::Search,
                generation: 42,
                allow_probe: true,
                request: Request::Search {
                    query: "Consulta sintética".into(),
                    options,
                },
            });
            let Ok((
                epoch,
                Command::Load {
                    slot,
                    generation,
                    allow_probe: true,
                    request:
                        Request::Search {
                            query,
                            options: received,
                        },
                },
            )) = incoming.try_recv()
            else {
                panic!("search request lost")
            };
            assert_eq!((epoch, slot, generation), (7, Slot::Search, 42));
            assert_eq!(query, "Consulta sintética");
            assert_eq!(received, options);
        }
    }

    #[test]
    fn account_changes_drop_search_results_and_playing_playlist_pages_from_old_sessions() {
        let (backend, outgoing, _incoming) = scoped_backend(2);
        for epoch in [1, 2] {
            for &kind in innertube::SearchKind::ALL {
                let items = match kind {
                    innertube::SearchKind::Videos => {
                        PageItems::Videos(vec![Video::from_id("synthetic".into())])
                    }
                    innertube::SearchKind::Channels => {
                        PageItems::Channels(vec![Channel::default()])
                    }
                    innertube::SearchKind::Playlists => PageItems::Playlists(vec![]),
                };
                outgoing
                    .send((
                        epoch,
                        Event::Loaded {
                            slot: Slot::Search,
                            generation: epoch,
                            result: Ok(Payload::Search {
                                items,
                                channel_meta: Vec::new(),
                                more: None,
                            }),
                        },
                    ))
                    .unwrap();
            }
            outgoing
                .send((
                    epoch,
                    Event::PlayingPlaylist {
                        generation: 1,
                        id: "playlist".into(),
                        result: Ok((vec![Video::from_id("synthetic".into())], None)),
                    },
                ))
                .unwrap();
        }
        let events = backend.poll();
        assert_eq!(events.len(), 4);
        assert!(
            events
                .iter()
                .filter_map(|event| match event {
                    Event::Loaded { generation, .. } => Some(*generation),
                    _ => None,
                })
                .all(|generation| generation == 2)
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, Event::PlayingPlaylist { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn authentication_failure_invalidates_the_entire_search_and_playlist_batch() {
        let (backend, outgoing, mut incoming) = scoped_backend(3);
        outgoing
            .send((
                3,
                Event::Loaded {
                    slot: Slot::Search,
                    generation: 1,
                    result: Ok(Payload::Search {
                        items: PageItems::Channels(vec![Channel::default()]),
                        channel_meta: Vec::new(),
                        more: None,
                    }),
                },
            ))
            .unwrap();
        outgoing
            .send((3, Event::SessionExpired("Sessão expirada".into())))
            .unwrap();
        outgoing
            .send((
                3,
                Event::PlayingPlaylist {
                    generation: 1,
                    id: "playlist".into(),
                    result: Ok((Vec::new(), None)),
                },
            ))
            .unwrap();
        let events = backend.poll();
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0], Event::SessionExpired(_)));
        assert!(matches!(incoming.try_recv(), Ok((4, Command::SignOut))));
    }

    #[test]
    fn sync_library_snapshot_updates_memory_without_dirtying_disk_writer() {
        let (backend, _, _) = scoped_backend(0);
        let mut rx = backend.library_saves.subscribe();
        backend.send(Command::SyncLibrarySnapshot(Box::default()));
        {
            let guard = rx.borrow_and_update();
            assert_eq!(guard.save_seq, 0);
            assert!(guard.value.is_some());
        }
        backend.send(Command::SaveLibrary(Box::default()));
        let guard = rx.borrow_and_update();
        assert_eq!(guard.save_seq, 1);
    }

    #[test]
    fn search_and_playing_playlist_failures_are_controlled_before_the_interface() {
        let error = "Cookie: SAPISID=synthetic-secret https://youtube.com/private";
        let events = [
            Event::Loaded {
                slot: Slot::Search,
                generation: 1,
                result: Err(error.into()),
            },
            Event::PlayingPlaylist {
                generation: 1,
                id: "playlist".into(),
                result: Err(error.into()),
            },
        ];
        for event in events {
            let message = match event.sanitize() {
                Event::Loaded {
                    result: Err(error), ..
                }
                | Event::PlayingPlaylist {
                    result: Err(error), ..
                } => error,
                _ => panic!("expected a controlled failure"),
            };
            assert!(!message.contains("synthetic-secret") && !message.contains("https://"));
        }
    }

    type ScopedBackend = (
        Backend,
        mpsc::Sender<(u64, Event)>,
        async_mpsc::UnboundedReceiver<(u64, Command)>,
    );

    fn scoped_backend(epoch: u64) -> ScopedBackend {
        let (commands, incoming) = async_mpsc::unbounded_channel();
        let (outgoing, events) = mpsc::channel();
        (
            Backend {
                commands,
                events,
                epoch: std::cell::Cell::new(epoch),
                youtube_gate: RequestGate::default(),
                waker: egui::Context::default(),
                low_memory: Arc::default(),
                library_saves: Arc::new(watch::channel(PendingWrite::default()).0),
                settings_saves: Arc::new(watch::channel(PendingWrite::default()).0),
                downloads_saves: Arc::new(watch::channel(PendingWrite::default()).0),
                library_gate: Arc::new(SaveGate::default()),
                settings_gate: Arc::new(SaveGate::default()),
                downloads_gate: Arc::new(SaveGate::default()),
            },
            outgoing,
            incoming,
        )
    }

    #[test]
    fn a_playback_limit_pauses_inner_tube_even_across_session_epochs() {
        let (backend, outgoing, _) = scoped_backend(7);
        let rp = Client::with_gate(innertube::http(), backend.youtube_gate.clone()).unwrap();
        backend.begin_playback(true).unwrap().limited(None);
        let status = backend.youtube_gate.status();
        outgoing.send((6, Event::YouTubeRequests(status))).unwrap();
        assert!(matches!(
            backend.poll().as_slice(),
            [Event::YouTubeRequests(YouTubeRequestStatus::PausedUntil(_))]
        ));
        assert!(backend.begin_playback(true).is_err());
        assert_eq!(rp.check_paused(), Err(innertube::Error::RateLimited));
    }

    #[test]
    fn failed_authentication_invalidates_private_responses_before_and_after_it_in_the_batch() {
        for failure in [
            Event::SessionExpired("expired".into()),
            Event::SignInFailed("failed".into()),
        ] {
            let (backend, outgoing, mut incoming) = scoped_backend(1);
            outgoing
                .send((
                    1,
                    Event::Rating {
                        id: "before-failure".into(),
                        result: Ok(Rating::Like),
                    },
                ))
                .unwrap();
            outgoing.send((1, failure)).unwrap();
            outgoing
                .send((
                    1,
                    Event::Rating {
                        id: "same-video".into(),
                        result: Ok(Rating::Like),
                    },
                ))
                .unwrap();
            outgoing
                .send((
                    1,
                    Event::SaveTargets {
                        id: "same-video".into(),
                        result: Ok(Vec::new()),
                    },
                ))
                .unwrap();
            outgoing.send((0, Event::CheckAlerts)).unwrap();
            assert_eq!(backend.poll().len(), 2);
            assert!(matches!(incoming.try_recv(), Ok((2, Command::SignOut))));
        }
    }

    #[test]
    fn temporary_restore_failure_invalidates_batch_without_forgetting_selection() {
        let (backend, outgoing, mut incoming) = scoped_backend(1);
        outgoing
            .send((
                1,
                Event::Rating {
                    id: "stale".into(),
                    result: Ok(Rating::Like),
                },
            ))
            .unwrap();
        outgoing
            .send((
                1,
                Event::SessionUnavailable {
                    id: 7,
                    error: "offline".into(),
                },
            ))
            .unwrap();
        outgoing
            .send((
                1,
                Event::Rating {
                    id: "stale".into(),
                    result: Ok(Rating::Like),
                },
            ))
            .unwrap();
        let events = backend.poll();
        assert!(matches!(
            events.as_slice(),
            [Event::SessionUnavailable { id: 7, .. }]
        ));
        assert!(matches!(
            incoming.try_recv(),
            Ok((2, Command::ResetSession))
        ));
        assert!(Command::ResetSession.changes_session());
    }

    #[test]
    fn restore_distinguishes_rejected_sessions_from_network_failures() {
        use innertube::Error;
        assert_eq!(
            sign_in_failure(Error::HttpStatus(401, "unauthorized".into()), "expired"),
            RestoreFailure::Expired("expired".into())
        );
        assert!(matches!(
            sign_in_failure(Error::Http("offline".into()), "expired"),
            RestoreFailure::Unavailable(_)
        ));
        assert!(matches!(
            sign_in_failure(Error::HttpStatus(403, "rate limited".into()), "expired"),
            RestoreFailure::Unavailable(_)
        ));
    }

    /// Sessions that touch no keyring, browser or YouTube. YouTube accepts
    /// every cookie but `stale` (rejected) and `offline` (unreachable).
    #[derive(Clone)]
    struct FakeSessions {
        kept: Result<Option<String>, String>,
        browser: Result<String, String>,
        save: Result<(), String>,
        calls: Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl FakeSessions {
        fn keeping(kept: Result<Option<&str>, &str>) -> Self {
            Self {
                kept: kept
                    .map(|cookie| cookie.map(str::to_owned))
                    .map_err(str::to_owned),
                browser: Err(NO_BROWSER.into()),
                save: Ok(()),
                calls: Arc::default(),
            }
        }

        fn log(&self, call: String) {
            self.calls.lock().unwrap().push(call);
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Sessions for FakeSessions {
        async fn sign_in(&self, cookie: String) -> Result<(), innertube::Error> {
            self.log(format!("sign in {cookie}"));
            match cookie.as_str() {
                "stale" => Err(innertube::Error::HttpStatus(401, "unauthorized".into())),
                "offline" => Err(innertube::Error::Http("offline".into())),
                _ => Ok(()),
            }
        }

        async fn sign_out(&self) {
            self.log("sign out".into());
        }

        async fn load(&self, id: u32) -> Result<Option<String>, String> {
            self.log(format!("load {id}"));
            self.kept.clone()
        }

        async fn migrate_legacy(&self) -> Result<Option<String>, String> {
            self.log("migrate".into());
            self.kept.clone()
        }

        async fn save(&self, id: u32, cookie: String) -> Result<(), String> {
            self.log(format!("save {id} {cookie}"));
            self.save.clone()
        }

        async fn browser_cookies(&self, spec: &str) -> Result<String, String> {
            self.log(format!("browser {spec}"));
            self.browser.clone()
        }

        async fn ytdl_browser(&self, spec: &str) -> Result<String, String> {
            self.log(format!("ytdl {spec}"));
            Ok(format!("{spec}+synthetic-keyring"))
        }
    }

    /// Fixed texts that reach the interface unchanged (`safe_error`).
    const NO_BROWSER: &str = "yt-dlp is not installed for Python, so the browser cannot be read.";
    const LOCKED: &str = "The system keyring is locked. Unlock it to stay signed in.";
    /// What every rejected or missing session reads as in the interface.
    const SIGN_IN_AGAIN: &str = "YouTube needs a valid session. Sign in again.";

    fn file_account(id: u32) -> Account {
        Account {
            id,
            name: "Synthetic".into(),
            source: AccountSource::File,
        }
    }

    fn browser_account(id: u32) -> Account {
        Account {
            source: AccountSource::Browser("chromium".into()),
            ..file_account(id)
        }
    }

    fn sent(events: &mpsc::Receiver<(u64, Event)>) -> Vec<Event> {
        events.try_iter().map(|(_, event)| event).collect()
    }

    #[tokio::test]
    async fn restore_signs_in_with_the_kept_session_of_that_account() {
        let (context, events, _fixture) = test_support::test_context(Library::default());
        let sessions = FakeSessions::keeping(Ok(Some("kept")));
        restore(&context, &sessions, &file_account(7)).await;
        assert!(matches!(sent(&events)[..], [Event::SignedIn(7)]));
        assert_eq!(sessions.calls(), ["load 7", "sign in kept"]);
    }

    #[tokio::test]
    async fn the_first_account_is_restored_through_the_legacy_key_migration() {
        let (context, events, _fixture) = test_support::test_context(Library::default());
        let sessions = FakeSessions::keeping(Ok(Some("kept")));
        restore(&context, &sessions, &file_account(1)).await;
        assert!(matches!(sent(&events)[..], [Event::SignedIn(1)]));
        assert_eq!(sessions.calls(), ["migrate", "sign in kept"]);
    }

    #[tokio::test]
    async fn a_missing_or_rejected_session_of_a_file_account_expires_without_renewal() {
        for (kept, calls) in [
            (None, &["load 7"][..]),
            (Some("stale"), &["load 7", "sign in stale", "sign out"][..]),
        ] {
            let (context, events, _fixture) = test_support::test_context(Library::default());
            let sessions = FakeSessions::keeping(Ok(kept));
            restore(&context, &sessions, &file_account(7)).await;
            assert!(
                matches!(&sent(&events)[..], [Event::SessionExpired(text)] if text == SIGN_IN_AGAIN),
                "{kept:?}"
            );
            assert_eq!(sessions.calls(), calls);
        }
    }

    #[tokio::test]
    async fn a_keyring_or_network_failure_is_unavailable_and_never_reads_the_browser() {
        for (kept, calls) in [
            (Err(LOCKED), &["load 7"][..]),
            (
                Ok(Some("offline")),
                &["load 7", "sign in offline", "sign out"][..],
            ),
        ] {
            let (context, events, _fixture) = test_support::test_context(Library::default());
            let sessions = FakeSessions::keeping(kept);
            restore(&context, &sessions, &browser_account(7)).await;
            assert!(
                matches!(
                    &sent(&events)[..],
                    [Event::SessionUnavailable { id: 7, .. }]
                ),
                "{kept:?}"
            );
            assert_eq!(sessions.calls(), calls);
        }
    }

    #[tokio::test]
    async fn an_expired_browser_session_is_read_again_once_kept_and_used_for_playback() {
        let (context, events, _fixture) = test_support::test_context(Library::default());
        let mut sessions = FakeSessions::keeping(Ok(Some("stale")));
        sessions.browser = Ok("fresh".into());
        restore(&context, &sessions, &browser_account(7)).await;
        // The playback lookup runs on its own task.
        let mut got = Vec::new();
        for _ in 0..500 {
            got.extend(sent(&events));
            if got.len() >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(matches!(
            &got[..],
            [
                Event::SignedIn(7),
                Event::PlaybackCookies { account: 7, browser },
            ] if browser == "chromium+synthetic-keyring"
        ));
        assert_eq!(
            sessions.calls(),
            [
                "load 7",
                "sign in stale",
                "sign out",
                "browser chromium",
                "sign in fresh",
                "save 7 fresh",
                "ytdl chromium",
            ]
        );
    }

    #[tokio::test]
    async fn a_renewed_session_youtube_rejects_expires_and_is_not_kept() {
        let (context, events, _fixture) = test_support::test_context(Library::default());
        let mut sessions = FakeSessions::keeping(Ok(Some("stale")));
        sessions.browser = Ok("stale".into());
        restore(&context, &sessions, &browser_account(7)).await;
        assert!(matches!(
            &sent(&events)[..],
            [Event::SessionExpired(text)] if text == SIGN_IN_AGAIN
        ));
        assert!(!sessions.calls().iter().any(|call| call.starts_with("save")));
    }

    #[tokio::test]
    async fn a_renewed_session_the_keyring_cannot_keep_is_signed_out_and_unavailable() {
        let (context, events, _fixture) = test_support::test_context(Library::default());
        let mut sessions = FakeSessions::keeping(Ok(Some("stale")));
        sessions.browser = Ok("fresh".into());
        sessions.save = Err(LOCKED.into());
        restore(&context, &sessions, &browser_account(7)).await;
        assert!(matches!(
            &sent(&events)[..],
            [Event::SessionUnavailable { id: 7, error }] if error == LOCKED
        ));
        assert_eq!(
            sessions.calls().last().map(String::as_str),
            Some("sign out")
        );
    }

    #[tokio::test]
    async fn a_browser_that_cannot_be_read_leaves_the_session_unavailable() {
        let (context, events, _fixture) = test_support::test_context(Library::default());
        let sessions = FakeSessions::keeping(Ok(None));
        restore(&context, &sessions, &browser_account(7)).await;
        assert!(matches!(
            &sent(&events)[..],
            [Event::SessionUnavailable { id: 7, error }] if error == NO_BROWSER
        ));
        assert_eq!(sessions.calls(), ["load 7", "browser chromium"]);
    }

    #[tokio::test]
    async fn a_new_session_is_kept_only_after_youtube_accepts_it() {
        let sessions = FakeSessions::keeping(Ok(None));
        assert_eq!(
            start_session(&sessions, "stale".into(), 7).await,
            Err(
                "YouTube did not accept this session. Sign in again on youtube.com and retry."
                    .into()
            )
        );
        assert_eq!(sessions.calls(), ["sign in stale", "sign out"]);

        let mut sessions = FakeSessions::keeping(Ok(None));
        sessions.save = Err(LOCKED.into());
        assert_eq!(
            start_session(&sessions, "fresh".into(), 7).await,
            Err(LOCKED.into())
        );
        assert_eq!(
            sessions.calls(),
            ["sign in fresh", "save 7 fresh", "sign out"]
        );

        let mut sessions = FakeSessions::keeping(Ok(None));
        sessions.browser = Ok("fresh".into());
        assert_eq!(session_from_browser(&sessions, "chromium", 7).await, Ok(()));
        assert_eq!(
            sessions.calls(),
            ["browser chromium", "sign in fresh", "save 7 fresh"]
        );
    }

    #[tokio::test]
    async fn a_finished_sign_in_adds_the_account_only_when_it_succeeded() {
        let (context, events, _fixture) = test_support::test_context(Library::default());
        let sessions = FakeSessions::keeping(Ok(None));
        finish_sign_in(&context, &sessions, file_account(7), Ok(()));
        assert!(matches!(
            &sent(&events)[..],
            [Event::AccountAdded(account), Event::SignedIn(7)] if account.id == 7
        ));
        finish_sign_in(&context, &sessions, file_account(8), Err(NO_BROWSER.into()));
        assert!(matches!(
            &sent(&events)[..],
            [Event::SignInFailed(text)] if text == NO_BROWSER
        ));
        // A file account needs no browser for playback.
        assert!(sessions.calls().is_empty());
    }

    #[test]
    fn a_reserved_id_is_on_disk_before_sign_in_and_rejected_if_the_library_cannot_be_saved() {
        let (backend, _, mut incoming) = scoped_backend(0);
        let fixture = test_support::Fixture::new("account-reservation");
        let dirs = fixture.dirs();
        let mut library = Library::default();
        assert_eq!(library.reserve_account_id(), Some(1));
        std::fs::create_dir_all(dirs.library()).unwrap();
        assert!(backend.save_account_reservation(&library, &dirs).is_err());
        assert!(backend.library_saves.borrow().value.is_none());
        assert!(incoming.try_recv().is_err());
        std::fs::remove_dir(dirs.library()).unwrap();
        assert_eq!(library.reserve_account_id(), Some(2));
        backend.save_account_reservation(&library, &dirs).unwrap();
        assert_eq!(
            Library::load(&dirs.library()).unwrap().reserve_account_id(),
            Some(3)
        );

        backend.save_final(&library, &Settings::default(), &dirs);
        assert_eq!(library.reserve_account_id(), Some(3));
        assert!(backend.save_account_reservation(&library, &dirs).is_err());
        assert_eq!(
            Library::load(&dirs.library()).unwrap().reserve_account_id(),
            Some(3)
        );
    }

    #[tokio::test]
    async fn removal_results_cross_session_epochs_and_keep_their_account_id() {
        let (mut context, events, _fixture) = test_support::test_context(Library::default());
        context.epoch = 2;
        let message = "The system keyring is locked. Unlock it to stay signed in.";
        remove_account(&context, 4, async |id| {
            assert_eq!(id, 4);
            Err(message.into())
        })
        .await;
        remove_account(&context, 4, async |id| {
            assert_eq!(id, 4);
            Ok(())
        })
        .await;

        let (epoch, failed) = events.try_recv().unwrap();
        assert!(failed.current(epoch, 3));
        assert!(matches!(failed, Event::AccountRemovalFailed(4, text) if text == message));
        let (epoch, removed) = events.try_recv().unwrap();
        assert!(removed.current(epoch, 3));
        assert!(matches!(removed, Event::AccountRemoved(4)));
        assert!(!Event::SignedIn(4).current(epoch, 3));
        assert!(Command::RemoveAccount(4).ordered());
    }

    #[test]
    fn private_external_errors_are_sanitized_before_reaching_the_interface() {
        let error = "https://youtube.com/private Cookie: SAPISID=synthetic-secret";
        let events = [
            Event::Loaded {
                slot: Slot::History,
                generation: 1,
                result: Err(error.into()),
            },
            Event::Details {
                generation: 1,
                result: Box::new(Err(error.into())),
            },
            Event::RateFailed {
                id: "video".into(),
                previous: Rating::None,
                error: error.into(),
            },
            Event::SignInFailed(error.into()),
        ];
        for event in events {
            let event = event.sanitize();
            let error = match event {
                Event::Loaded {
                    result: Err(error), ..
                }
                | Event::RateFailed { error, .. }
                | Event::SignInFailed(error) => error,
                Event::Details { result, .. } => result.unwrap_err(),
                _ => panic!("unexpected event"),
            };
            assert!(!error.contains("synthetic-secret") && !error.contains("https://"));
        }
    }

    #[test]
    fn the_final_save_waits_for_an_old_write_and_rejects_later_old_snapshots() {
        let gate = Arc::new(SaveGate::default());
        let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
            .join("target")
            .join(format!(
                "final-save-{}-{}.json",
                std::process::id(),
                youtfast_core::util::now()
            ));
        let (started, ready) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let old_gate = gate.clone();
        let old_path = path.clone();
        let old = std::thread::spawn(move || {
            old_gate.write(false, || {
                started.send(()).unwrap();
                wait.recv().unwrap();
                youtfast_storage::paths::write_atomic(&old_path, b"old")
            })
        });
        ready
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        let final_gate = gate.clone();
        let final_path = path.clone();
        let final_write = std::thread::spawn(move || {
            final_gate.write(true, || {
                youtfast_storage::paths::write_atomic(&final_path, b"final")
            })
        });
        release.send(()).unwrap();
        old.join().unwrap().unwrap();
        final_write.join().unwrap().unwrap();
        gate.write(false, || {
            youtfast_storage::paths::write_atomic(&path, b"queued-old")
        })
        .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"final");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn changing_accounts_drops_old_private_responses_even_for_the_same_video() {
        let (backend, outgoing, _incoming) = scoped_backend(2);
        for epoch in [1, 2] {
            outgoing
                .send((
                    epoch,
                    Event::Rating {
                        id: "same-video".into(),
                        result: Ok(Rating::Like),
                    },
                ))
                .unwrap();
            outgoing
                .send((
                    epoch,
                    Event::SaveTargets {
                        id: "same-video".into(),
                        result: Ok(Vec::new()),
                    },
                ))
                .unwrap();
            outgoing
                .send((epoch, Event::SignedIn(epoch as u32)))
                .unwrap();
            outgoing
                .send((
                    epoch,
                    Event::Loaded {
                        slot: Slot::History,
                        generation: 1,
                        result: Ok(Payload::Videos(Vec::new())),
                    },
                ))
                .unwrap();
        }
        outgoing.send((0, Event::CheckAlerts)).unwrap();
        assert_eq!(backend.poll().len(), 5);
    }

    #[tokio::test]
    async fn account_writes_are_ordered_without_blocking_independent_work() {
        let steps = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (release, wait) = tokio::sync::oneshot::channel();
        let (started, ready) = tokio::sync::oneshot::channel();
        let mut writes = AccountWrites::default();
        let history = steps.clone();
        writes.push(async move {
            history.lock().unwrap().push("write-A");
            started.send(()).unwrap();
            wait.await.unwrap();
            history.lock().unwrap().push("finished-A");
        });
        ready.await.unwrap();
        let second = steps.clone();
        writes.push(async move { second.lock().unwrap().push("write-B") });
        let independent = steps.clone();
        dispatch(
            true,
            async move { independent.lock().unwrap().push("load") },
        )
        .await;
        assert_eq!(*steps.lock().unwrap(), ["write-A", "load"]);
        release.send(()).unwrap();
        writes.wait().await;
        steps.lock().unwrap().push("switch-B");
        assert_eq!(
            *steps.lock().unwrap(),
            ["write-A", "load", "finished-A", "write-B", "switch-B"]
        );
        assert!(
            Command::Rate {
                id: "x".into(),
                rating: Rating::Like,
                previous: Rating::None
            }
            .account_write()
        );
        assert!(
            Command::SetSaved {
                id: "x".into(),
                playlist: "p".into(),
                saved: true
            }
            .account_write()
        );
        assert!(
            Command::MarkWatched {
                id: "synthetic".into(),
                session: 1
            }
            .account_write()
        );
        assert!(!Event::HistoryMarked.current(1, 2));
        assert!(Event::HistoryMarked.current(2, 2));
        assert!(Command::SignOut.ordered());
        assert!(
            Command::Switch(Account {
                id: 2,
                name: "B".into(),
                source: AccountSource::File
            })
            .ordered()
        );
    }

    #[test]
    fn download_manager_commands_keep_their_send_order() {
        let job = DownloadJob {
            id: "00000000001".into(),
            video: Video::from_id("00000000001".into()),
            quality: youtfast_core::download::DownloadQuality::Audio,
            folder: PathBuf::from("/downloads"),
            notify: false,
            language: youtfast_i18n::Locale::default(),
            subtitles: false,
            subtitle_languages: Vec::new(),
        };
        assert!(Command::Download(Box::new(job)).ordered());
        assert!(Command::DownloadControl(DownloadControl::Cancel("00000000001".into())).ordered());
        assert!(Command::DownloadControl(DownloadControl::SetParallel(2)).ordered());
        assert!(Command::CheckDownloadTools.ordered());
    }

    #[tokio::test]
    async fn revoking_dearrow_consent_prevents_queued_http_requests() {
        use std::io::{ErrorKind, Write as _};
        use std::net::{TcpListener, TcpStream};

        for (turns, path) in [
            (DEARROW_LOOKUPS, "/api/branding/abcd"),
            (
                youtfast_youtube::thumbs::DOWNLOADS,
                "/api/v1/getThumbnail?videoID=synthetic",
            ),
        ] {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            server.set_nonblocking(true).unwrap();
            let address = server.local_addr().unwrap();
            let permits = tokio::sync::Semaphore::new(turns);
            let held = permits.acquire_many(turns as u32).await.unwrap();
            let consent = DeArrowConsent::granted();
            let cancel = consent.clone();
            let request = async {
                dearrow_request(permits.acquire().await, &consent, move || {
                    write!(TcpStream::connect(address)?, "GET {path} HTTP/1.0\r\n\r\n")
                })
                .await
            };
            tokio::pin!(request);
            tokio::select! {
                biased;
                _ = &mut request => panic!("request did not wait for a permit: {path}"),
                () = tokio::task::yield_now() => {}
            }
            cancel.revoke();
            drop(held);
            assert!(request.await.is_none(), "revoked {path} ran");
            assert_eq!(server.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
        }
    }

    #[tokio::test]
    async fn kept_thumbnails_answer_during_a_pause_while_downloads_hold_every_turn() {
        let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
            .join("target")
            .join(format!("kept-thumbnail-turns-{}", std::process::id()));
        let dirs = Dirs {
            data: root.join("data"),
            config: root.join("config"),
            cache: root.join("cache"),
        };
        let url = "https://i.ytimg.com/vi/synthetic/mqdefault.jpg".to_owned();
        let kept = youtfast_youtube::thumbs::path(&dirs.cache.join("thumbnails"), &url);
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        let mut png = Vec::new();
        image::ImageEncoder::write_image(
            image::codecs::png::PngEncoder::new(&mut png),
            &[0, 0, 0, 255],
            1,
            1,
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
        std::fs::write(&kept, &png).unwrap();
        let (outgoing, events) = mpsc::channel();
        let context = Context {
            rp: innertube::client().unwrap(),
            dirs,
            events: outgoing,
            epoch: 0,
            waker: egui::Context::default(),
            alerts_timer: Arc::default(),
            update_timer: Arc::default(),
            library_saves: Arc::new(watch::channel(PendingWrite::default()).0),
            settings_saves: Arc::new(watch::channel(PendingWrite::default()).0),
            downloads_saves: Arc::new(watch::channel(PendingWrite::default()).0),
            downloads_cmd: async_mpsc::unbounded_channel().0,
            account_writes: Arc::default(),
            loads: Arc::default(),
            rss: Arc::default(),
            recommendation_requests: Arc::default(),
            recommendation_cache: Arc::default(),
            thumb_pending: Arc::default(),
            thumb_sem: Arc::new(tokio::sync::Semaphore::new(
                youtfast_youtube::thumbs::DOWNLOADS,
            )),
            thumb_youtube: Arc::default(),
            thumb_disk_sem: Arc::new(tokio::sync::Semaphore::new(THUMB_DISK_READS)),
            dearrow_sem: Arc::new(tokio::sync::Semaphore::new(DEARROW_LOOKUPS)),
            sync: sync::SyncManager::default(),
        };
        context
            .rp
            .gate()
            .begin(RequestIntent::Background)
            .unwrap()
            .limited(None);
        // Slow downloads hold every turn.
        let _turns = context
            .thumb_sem
            .clone()
            .acquire_many_owned(youtfast_youtube::thumbs::DOWNLOADS as u32)
            .await
            .unwrap();
        async fn next_event(events: &mpsc::Receiver<(u64, Event)>) -> Event {
            loop {
                if let Ok((_, event)) = events.try_recv() {
                    break event;
                }
                tokio::task::yield_now().await;
            }
        }
        let (owner, cancelled) = ThumbnailInterest::pair();
        owner.cancel();
        let obsolete = "https://i.ytimg.com/vi/old/obsolete.jpg";
        handle(
            Command::CacheThumbnails(vec![(obsolete.into(), true, cancelled)]),
            context.clone(),
        )
        .await;
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), next_event(&events))
            .await
            .expect("obsolete download should not wait behind held turns");
        assert!(matches!(event,Event::ThumbnailCancelled(id) if id == obsolete));
        assert!(!context.thumb_pending.lock().unwrap().contains(obsolete));
        // A forgotten community thumbnail leaves the same queue.
        let (owner, forgotten) = ThumbnailInterest::pair();
        drop(owner);
        let community = "https://dearrow-thumb.ajay.app/api/v1/getThumbnail?videoID=synthetic";
        handle(
            Command::DeArrowThumbnails {
                urls: vec![(community.into(), false, forgotten)],
                consent: DeArrowConsent::granted(),
            },
            context.clone(),
        )
        .await;
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), next_event(&events))
            .await
            .expect("an obsolete community thumbnail should not wait behind held turns");
        assert!(matches!(event, Event::ThumbnailCancelled(id) if id == community));
        let (_owner, interest) = ThumbnailInterest::pair();
        handle(
            Command::CacheThumbnails(vec![(url.clone(), false, interest)]),
            context,
        )
        .await;
        let answer = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Ok((_, event)) = events.try_recv() {
                    break event;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("a kept thumbnail answers without a download turn");
        assert!(matches!(
            answer,
            Event::Thumbnail { url: answered, result: Ok(bytes) }
                if answered == url && bytes.as_ref() == png.as_slice()
        ));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn failed_topic_is_retryable_unless_some_candidates_can_be_ranked() {
        use youtfast_logic::recommend::Taste;
        use youtfast_storage::settings::Recommendations;

        const ERROR: &str = "YouTube is limiting requests. Retry later.";
        let taste = Taste::default();
        let preferences = Recommendations {
            muted: "promo".into(),
            ..Recommendations::default()
        };
        let mut muted = Video::from_id("muted".into());
        muted.title = "Promo".into();
        for videos in [vec![], vec![muted], vec![Video::from_id("usable".into())]] {
            let usable = videos.iter().any(|video| video.id == "usable");
            let mut tasks = tokio::task::JoinSet::new();
            tasks.spawn(async { LocalCandidateBatch::Topic(0, Err(ERROR.into())) });
            tasks.spawn(async { LocalCandidateBatch::Topic(1, Ok(videos.into())) });
            let result = rank_local_candidates(
                tasks,
                &taste,
                &preferences,
                0,
                &TopicSearchConsent::granted(),
                Instant::now() + LOAD_DEADLINE,
            )
            .await;
            if usable {
                assert_eq!(result.unwrap()[0].id, "usable");
            } else {
                assert_eq!(result.unwrap_err(), ERROR);
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn local_recommendations_rank_the_fast_topic_when_seeds_use_the_budget() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use youtfast_logic::recommend::{Seed, Taste};
        use youtfast_storage::settings::{RecommendationTopic, Recommendations};

        for usable in [true, false] {
            let deadline = Instant::now() + LOAD_DEADLINE;
            let candidate_deadline = deadline - RECOMMENDATION_RANK_BUDGET;
            let latest_start = candidate_deadline - innertube::client::REQUEST_TIMEOUT;
            let requests = Arc::new(RecommendationRequests::default());
            let topic_done = Arc::new(tokio::sync::Semaphore::new(0));
            let seed_starts = Arc::new(AtomicUsize::new(0));
            let starts = seed_starts.clone();
            let seeds = (0..8)
                .map(|id| Seed {
                    id: id.to_string(),
                    weight: 1.0,
                })
                .collect();
            let result = watched(
                async move {
                    local_recommendations(
                        &CandidateLookup::default(),
                        seeds,
                        Taste::default(),
                        &Recommendations {
                            topics: vec![RecommendationTopic::Science],
                            ..Recommendations::default()
                        },
                        &TopicSearchConsent::granted(),
                        candidate_deadline,
                        move |key| {
                            let (requests, topic_done, seed_starts) =
                                (requests.clone(), topic_done.clone(), starts.clone());
                            async move {
                                if matches!(key, CandidateKey::Topic { .. }) {
                                    return requests
                                        .fetch(latest_start, async {
                                            topic_done.add_permits(8);
                                            Ok(if usable {
                                                vec![Video::from_id("fast-topic".into())]
                                            } else {
                                                Vec::new()
                                            })
                                        })
                                        .await;
                                }
                                topic_done.acquire().await.unwrap().forget();
                                requests
                                    .fetch(latest_start, async {
                                        seed_starts.fetch_add(1, Ordering::SeqCst);
                                        std::future::pending().await
                                    })
                                    .await
                            }
                        },
                    )
                    .await
                },
                Some(deadline),
            )
            .await;
            assert!(
                Instant::now() < deadline,
                "must finish before the outer watchdog"
            );
            assert_eq!(
                seed_starts.load(Ordering::SeqCst),
                3,
                "no queued seed may start late"
            );
            if usable {
                assert_eq!(result.unwrap()[0].id, "fast-topic");
            } else {
                assert_eq!(result.unwrap_err(), LOAD_OVERDUE);
            }
        }
    }

    #[tokio::test]
    async fn revoked_topic_search_cannot_retry_a_pending_month_request() {
        use innertube::{SearchDate, SearchOptions};
        let consent = TopicSearchConsent::granted();
        let revoke = consent.clone();
        let options = SearchOptions {
            date: SearchDate::Month,
            ..SearchOptions::default()
        };
        let (started, ready) = tokio::sync::oneshot::channel();
        let (finish, answer) = tokio::sync::oneshot::channel();
        let started = std::cell::RefCell::new(Some((started, answer)));
        let candidates = CandidateLookup::default();
        let request = search_topic_pages(
            &candidates,
            "synthetic",
            options,
            &consent,
            |videos| !videos.is_empty(),
            |key| {
                let CandidateKey::Topic { options, .. } = key else {
                    unreachable!()
                };
                assert_eq!(options.date, SearchDate::Month, "revoked search retried");
                let (started, answer) = started.borrow_mut().take().unwrap();
                async move {
                    started.send(()).unwrap();
                    answer.await.unwrap();
                    Ok(Vec::new())
                }
            },
        );
        let (videos, ()) = tokio::join!(request, async {
            ready.await.unwrap();
            revoke.revoke();
            finish.send(()).unwrap();
        });
        assert!(videos.unwrap().is_empty());
    }

    #[tokio::test]
    async fn recent_topic_search_retries_when_a_nonempty_page_has_no_eligible_candidates() {
        use innertube::{SearchDate, SearchLength, SearchOptions};
        use youtfast_logic::recommend::{Taste, has_eligible_candidates};
        use youtfast_storage::settings::{RecommendationDuration, Recommendations};

        let consent = TopicSearchConsent::granted();
        let options = SearchOptions {
            date: SearchDate::Month,
            length: SearchLength::Medium,
            ..SearchOptions::default()
        };
        let taste = Taste::default();
        let preferences = Recommendations {
            duration: RecommendationDuration::Medium,
            muted: "promo".into(),
            ..Recommendations::default()
        };
        let searches = std::cell::RefCell::new(Vec::new());
        let videos = search_topic_pages(
            &CandidateLookup::default(),
            "synthetic",
            options,
            &consent,
            |videos| has_eligible_candidates(videos, &taste, &preferences),
            |key| {
                let CandidateKey::Topic { options, .. } = key else {
                    unreachable!()
                };
                searches.borrow_mut().push(options);
                let mut video = Video::from_id("synthetic".into());
                video.duration = Some(270.0);
                video.title = if options.date == SearchDate::Month {
                    "Muted promo".into()
                } else {
                    "Useful video".into()
                };
                std::future::ready(Ok(vec![video]))
            },
        )
        .await
        .unwrap();
        assert_eq!(videos[0].title, "Useful video");
        assert_eq!(
            searches.into_inner(),
            [
                options,
                SearchOptions {
                    date: SearchDate::Any,
                    ..options
                }
            ]
        );
    }

    #[tokio::test]
    async fn local_recommendations_rerank_seed_and_topic_cache_without_fetching() {
        use youtfast_logic::recommend::{Seed, Taste};
        use youtfast_storage::settings::{
            RecommendationChannels, RecommendationPriority, RecommendationTopic, Recommendations,
        };

        let candidates = CandidateLookup::default();
        let seeds = vec![Seed {
            id: "seed".into(),
            weight: 1.0,
        }];
        let mut preferences = Recommendations {
            topics: vec![RecommendationTopic::Science],
            ..Recommendations::default()
        };
        let fetches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let fetch = {
            let count = fetches.clone();
            move |key| {
                count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let mut video = match key {
                    CandidateKey::Seed { .. } => Video::from_id("related".into()),
                    CandidateKey::Topic { .. } => Video::from_id("topic".into()),
                };
                video.title = if video.id == "topic" {
                    "Promo"
                } else {
                    "Useful"
                }
                .into();
                std::future::ready(Ok(vec![video]))
            }
        };
        let videos = local_recommendations(
            &candidates,
            seeds.clone(),
            Taste::default(),
            &preferences,
            &TopicSearchConsent::granted(),
            Instant::now() + LOAD_DEADLINE,
            fetch.clone(),
        )
        .await
        .unwrap();
        assert_eq!(fetches.load(std::sync::atomic::Ordering::Relaxed), 2);
        assert_eq!(videos.len(), 2);
        let candidates = CandidateLookup {
            cache_mode: RecommendationCacheMode::CacheOnly,
            ..candidates
        };
        preferences.channels = RecommendationChannels::Discover;
        preferences.priority = RecommendationPriority::FewerViews;
        preferences.interests = "useful".into(); // Local boost only; search is not opted in.
        preferences.muted = "promo".into();
        let videos = local_recommendations(
            &candidates,
            seeds,
            Taste::default(),
            &preferences,
            &TopicSearchConsent::granted(),
            Instant::now() + LOAD_DEADLINE,
            fetch,
        )
        .await
        .unwrap();
        assert_eq!(
            fetches.load(std::sync::atomic::Ordering::Relaxed),
            2,
            "local ranking must not fetch candidates"
        );
        assert_eq!(
            videos
                .iter()
                .map(|video| video.id.as_str())
                .collect::<Vec<_>>(),
            ["related"]
        );
    }

    #[tokio::test]
    async fn local_recommendations_fetch_only_new_topics_and_ignore_deselected_pages() {
        use youtfast_logic::recommend::Taste;
        use youtfast_storage::settings::{RecommendationTopic, Recommendations};

        let candidates = CandidateLookup::default();
        let mut preferences = Recommendations {
            topics: vec![RecommendationTopic::Science, RecommendationTopic::Music],
            ..Recommendations::default()
        };
        let fetched_queries = Arc::new(std::sync::Mutex::new(Vec::new()));
        let fetch = {
            let fetched_queries = fetched_queries.clone();
            move |key| {
                let CandidateKey::Topic { query, .. } = key else {
                    unreachable!()
                };
                fetched_queries.lock().unwrap().push(query.clone());
                std::future::ready(Ok(vec![Video::from_id(query)]))
            }
        };
        let initial = local_recommendations(
            &candidates,
            Vec::new(),
            Taste::default(),
            &preferences,
            &TopicSearchConsent::granted(),
            Instant::now() + LOAD_DEADLINE,
            fetch.clone(),
        )
        .await
        .unwrap();
        assert_eq!(initial.len(), 2);
        fetched_queries.lock().unwrap().clear();
        preferences.topics = vec![RecommendationTopic::Music, RecommendationTopic::Gaming];
        let updated = local_recommendations(
            &candidates,
            Vec::new(),
            Taste::default(),
            &preferences,
            &TopicSearchConsent::granted(),
            Instant::now() + LOAD_DEADLINE,
            fetch.clone(),
        )
        .await
        .unwrap();
        assert_eq!(
            *fetched_queries.lock().unwrap(),
            [RecommendationTopic::Gaming.search_query()]
        );
        assert_eq!(updated.len(), 2);
        assert!(
            updated
                .iter()
                .any(|video| video.id == RecommendationTopic::Gaming.search_query())
        );
        assert!(
            updated
                .iter()
                .any(|video| video.id == RecommendationTopic::Music.search_query())
        );
        assert!(
            updated
                .iter()
                .all(|video| video.id != RecommendationTopic::Science.search_query())
        );

        preferences.topics.push(RecommendationTopic::History);
        fetched_queries.lock().unwrap().clear();
        let revoked = TopicSearchConsent::granted();
        revoked.clone().revoke();
        let videos = local_recommendations(
            &candidates,
            Vec::new(),
            Taste::default(),
            &preferences,
            &revoked,
            Instant::now() + LOAD_DEADLINE,
            fetch,
        )
        .await
        .unwrap();
        assert!(videos.is_empty(), "revoked topic must not use cached pages");
        assert!(
            fetched_queries.lock().unwrap().is_empty(),
            "revoked topic must not fetch"
        );
    }

    #[tokio::test]
    async fn candidate_lookup_does_not_store_errors() {
        let candidates = CandidateLookup::default();
        let key = CandidateKey::Seed { id: "seed".into() };
        let result = candidates
            .get_or_fetch(key.clone(), |_| std::future::ready(Err("failed".into())))
            .await;
        assert_eq!(result.unwrap_err(), "failed");
        assert!(candidates.cache.get(&key).is_none());
    }

    #[tokio::test]
    async fn explicit_retry_fetches_an_uncached_fallback_after_it_failed() {
        use innertube::{SearchDate, SearchOptions};

        let candidates = CandidateLookup::default();
        let consent = TopicSearchConsent::granted();
        let month = SearchOptions {
            date: SearchDate::Month,
            ..SearchOptions::default()
        };
        let starts = std::cell::RefCell::new(Vec::new());
        let fetch = |key| {
            let CandidateKey::Topic { options, .. } = key else {
                unreachable!()
            };
            let mut starts = starts.borrow_mut();
            starts.push(options.date);
            std::future::ready(match (options.date, starts.len()) {
                (SearchDate::Month, 1) => Ok(vec![Video::from_id("unusable".into())]),
                (SearchDate::Any, 2) => Err("Could not load search results".into()),
                (SearchDate::Any, 3) => Ok(vec![Video::from_id("usable".into())]),
                other => panic!("unexpected request: {other:?}"),
            })
        };
        let load = || {
            search_topic_pages(
                &candidates,
                "synthetic",
                month,
                &consent,
                |videos| videos.iter().any(|video| video.id == "usable"),
                fetch,
            )
        };
        assert_eq!(load().await.unwrap_err(), "Could not load search results");
        assert_eq!(load().await.unwrap()[0].id, "usable");
        assert_eq!(
            starts.into_inner(),
            [SearchDate::Month, SearchDate::Any, SearchDate::Any]
        );
    }

    #[tokio::test]
    async fn cached_month_page_uses_only_cached_fallback_after_ranking_change() {
        use youtfast_logic::recommend::Taste;
        use youtfast_storage::settings::{
            RecommendationPriority, RecommendationTopic, Recommendations,
        };

        let candidates = CandidateLookup::default();
        let mut preferences = Recommendations {
            topics: vec![RecommendationTopic::Science],
            priority: RecommendationPriority::Recent,
            ..Recommendations::default()
        };
        let consent = TopicSearchConsent::granted();
        let initial = local_recommendations(
            &candidates, Vec::new(), Taste::default(), &preferences, &consent, Instant::now() + LOAD_DEADLINE, |key| {
                assert!(matches!(key, CandidateKey::Topic { options, .. } if options.date == innertube::SearchDate::Month));
                let mut promo = Video::from_id("promo".into());
                promo.title = "Promo".into();
                std::future::ready(Ok(vec![promo]))
            },
        ).await.unwrap();
        assert_eq!(initial[0].id, "promo");

        preferences.muted = "promo".into();
        let candidates = CandidateLookup {
            cache_mode: RecommendationCacheMode::CacheOnly,
            ..candidates
        };
        let ranking_only =
            |_| std::future::ready(Err("cached Month page must not fetch an Any page".into()));
        let reranked = local_recommendations(
            &candidates,
            Vec::new(),
            Taste::default(),
            &preferences,
            &consent,
            Instant::now() + LOAD_DEADLINE,
            ranking_only,
        )
        .await
        .unwrap();
        assert!(reranked.is_empty());

        let fallback = CandidateKey::Topic {
            query: RecommendationTopic::Science.search_query().into(),
            options: relaxed_topic_search_options(topic_search_options(&preferences)).unwrap(),
        };
        candidates
            .cache
            .store(fallback, Arc::from([Video::from_id("cached_any".into())]));
        let reranked = local_recommendations(
            &candidates,
            Vec::new(),
            Taste::default(),
            &preferences,
            &consent,
            Instant::now() + LOAD_DEADLINE,
            ranking_only,
        )
        .await
        .unwrap();
        assert_eq!(reranked[0].id, "cached_any");
    }

    #[test]
    fn topic_search_options_forward_duration_and_recency_to_youtube() {
        use youtfast_storage::settings::{
            RecommendationDuration, RecommendationPriority, Recommendations,
        };

        let defaults = topic_search_options(&Recommendations::default());
        assert_eq!(defaults.kind, innertube::SearchKind::Videos);
        assert_eq!(defaults.length, innertube::SearchLength::Any);
        assert_eq!(defaults.date, innertube::SearchDate::Any);
        assert_eq!(defaults.order, innertube::SearchOrder::Relevance);

        let long_recent = topic_search_options(&Recommendations {
            duration: RecommendationDuration::Long,
            priority: RecommendationPriority::Recent,
            ..Recommendations::default()
        });
        assert_eq!(long_recent.length, innertube::SearchLength::Long);
        assert_eq!(long_recent.date, innertube::SearchDate::Month);
        assert_eq!(long_recent.order, innertube::SearchOrder::Relevance);
        let relaxed = relaxed_topic_search_options(long_recent).expect("recent date relaxes");
        assert_eq!(relaxed.length, innertube::SearchLength::Long);
        assert_eq!(relaxed.date, innertube::SearchDate::Any);
        assert_eq!(relaxed_topic_search_options(defaults), None);

        let short = topic_search_options(&Recommendations {
            duration: RecommendationDuration::Short,
            ..Recommendations::default()
        });
        assert_eq!(short.length, innertube::SearchLength::Short);
    }

    #[tokio::test]
    async fn partial_local_recommendations_emit_before_slow_seeds_finish() {
        use youtfast_logic::recommend::{Seed, Taste};
        use youtfast_storage::settings::Recommendations;

        let (release_slow, slow_gate) = tokio::sync::oneshot::channel::<()>();
        let slow_gate = Arc::new(tokio::sync::Mutex::new(Some(slow_gate)));
        let (partial_tx, mut partial_rx) = tokio::sync::mpsc::unbounded_channel();
        let seeds: Vec<Seed> = (0..4)
            .map(|i| Seed {
                id: format!("seed-{i}"),
                weight: 1.0 / (1.0 + i as f64),
            })
            .collect();
        let task = tokio::spawn(async move {
            local_recommendations_gated(
                None,
                &CandidateLookup::default(),
                seeds,
                Taste::default(),
                &Recommendations::default(),
                &TopicSearchConsent::granted(),
                Instant::now() + LOAD_DEADLINE,
                move |videos| {
                    let _ = partial_tx.send(videos);
                },
                move |key| {
                    let slow_gate = slow_gate.clone();
                    async move {
                        let CandidateKey::Seed { id, .. } = key else {
                            unreachable!()
                        };
                        if id == "seed-3"
                            && let Some(gate) = slow_gate.lock().await.take()
                        {
                            let _ = gate.await;
                        }
                        Ok(vec![Video::from_id(format!("vid-{id}"))])
                    }
                },
            )
            .await
        });

        let partial = tokio::time::timeout(Duration::from_secs(2), partial_rx.recv())
            .await
            .expect("partial batch should arrive before slow seed finishes")
            .expect("partial videos should be emitted");
        assert_eq!(partial.len(), 3);
        assert!(partial.iter().all(|v| v.id != "vid-seed-3"));

        release_slow.send(()).unwrap();
        let final_videos = task.await.unwrap().unwrap();
        assert_eq!(final_videos.len(), 4);
        assert!(final_videos.iter().any(|v| v.id == "vid-seed-3"));
        assert!(
            partial_rx.try_recv().is_err(),
            "at most one partial batch should be emitted"
        );
    }

    #[tokio::test]
    async fn stale_persisted_cache_serves_immediate_preview_while_refreshing() {
        use youtfast_logic::recommend::{Seed, Taste};
        use youtfast_storage::recommendations::{
            CachedCandidateKey, CachedCandidatePage, RecommendationCacheSnapshot, VERSION,
        };
        use youtfast_storage::settings::Recommendations;

        let dir = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
            .join("target")
            .join(format!("rec-stale-swr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("recommendations.json");
        let stale_snapshot = RecommendationCacheSnapshot {
            version: VERSION,
            pages: vec![CachedCandidatePage {
                key: CachedCandidateKey::Seed {
                    id: "seed-0".into(),
                },
                videos: vec![Video::from_id("stale-video".into())],
                stored_at: youtfast_core::util::now() - 2 * 60 * 60,
            }],
        };
        youtfast_storage::recommendations::save(&path, &stale_snapshot).unwrap();

        let cache = Arc::new(RecommendationCache::default());
        cache.load_from_disk(&path);
        // CacheOnly ranking edits must still see stale cached candidates
        // instead of blanking For you.
        let cache_only_lookup = CandidateLookup {
            cache: cache.clone(),
            cache_mode: RecommendationCacheMode::CacheOnly,
            fetched_any: Arc::new(AtomicBool::new(false)),
        };
        let reranked = local_recommendations(
            &cache_only_lookup,
            vec![Seed {
                id: "seed-0".into(),
                weight: 1.0,
            }],
            Taste::default(),
            &Recommendations::default(),
            &TopicSearchConsent::granted(),
            Instant::now() + LOAD_DEADLINE,
            |_| std::future::ready(Err("CacheOnly must not fetch".into())),
        )
        .await
        .unwrap();
        assert_eq!(reranked[0].id, "stale-video");

        let candidates = CandidateLookup {
            cache: cache.clone(),
            cache_mode: RecommendationCacheMode::PreferCache,
            fetched_any: Arc::new(AtomicBool::new(false)),
        };

        let (release_fetch, fetch_gate) = tokio::sync::oneshot::channel::<()>();
        let fetch_gate = Arc::new(tokio::sync::Mutex::new(Some(fetch_gate)));
        let (partial_tx, mut partial_rx) = tokio::sync::mpsc::unbounded_channel();
        let seeds = vec![Seed {
            id: "seed-0".into(),
            weight: 1.0,
        }];
        let lookup_for_task = candidates.clone();
        let task = tokio::spawn(async move {
            local_recommendations_gated(
                None,
                &lookup_for_task,
                seeds,
                Taste::default(),
                &Recommendations::default(),
                &TopicSearchConsent::granted(),
                Instant::now() + LOAD_DEADLINE,
                move |videos| {
                    let _ = partial_tx.send(videos);
                },
                move |_| {
                    let fetch_gate = fetch_gate.clone();
                    async move {
                        if let Some(gate) = fetch_gate.lock().await.take() {
                            let _ = gate.await;
                        }
                        Ok(vec![Video::from_id("fresh-video".into())])
                    }
                },
            )
            .await
        });

        let preview = tokio::time::timeout(Duration::from_secs(2), partial_rx.recv())
            .await
            .expect("stale preview should arrive before network completes")
            .expect("stale preview should be emitted");
        assert_eq!(preview[0].id, "stale-video");

        release_fetch.send(()).unwrap();
        let final_videos = task.await.unwrap().unwrap();
        assert_eq!(final_videos[0].id, "fresh-video");
        assert!(candidates.fetched_any.load(Ordering::Relaxed));

        // Explicit Refresh bypasses the now-fresh cache entry.
        let refresh_lookup = CandidateLookup {
            cache,
            cache_mode: RecommendationCacheMode::Refresh,
            fetched_any: Arc::new(AtomicBool::new(false)),
        };
        let refreshed = local_recommendations_gated(
            None,
            &refresh_lookup,
            vec![Seed {
                id: "seed-0".into(),
                weight: 1.0,
            }],
            Taste::default(),
            &Recommendations::default(),
            &TopicSearchConsent::granted(),
            Instant::now() + LOAD_DEADLINE,
            |_| {},
            |_| std::future::ready(Ok(vec![Video::from_id("refreshed-video".into())])),
        )
        .await
        .unwrap();
        assert_eq!(refreshed[0].id, "refreshed-video");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn revoked_topic_consent_does_not_trigger_network_or_paused_error() {
        use youtfast_logic::recommend::{Seed, Taste};
        use youtfast_storage::settings::{RecommendationTopic, Recommendations};
        use youtfast_youtube::backoff::{RequestGate, RequestIntent};

        let gate = RequestGate::default();
        gate.begin(RequestIntent::Background)
            .unwrap()
            .limited(Some(Duration::from_secs(120)));
        let paused_client =
            innertube::Client::with_gate(innertube::http(), gate).expect("paused client");

        let cache = Arc::new(RecommendationCache::default());
        cache.store(
            CandidateKey::Seed {
                id: "seed-0".into(),
            },
            Arc::from([Video::from_id("cached-seed".into())]),
        );
        let revoked = TopicSearchConsent::granted();
        revoked.clone().revoke();
        let lookup = CandidateLookup {
            cache,
            cache_mode: RecommendationCacheMode::PreferCache,
            fetched_any: Arc::new(AtomicBool::new(false)),
        };
        let videos = local_recommendations_gated(
            Some(&paused_client),
            &lookup,
            vec![Seed {
                id: "seed-0".into(),
                weight: 1.0,
            }],
            Taste::default(),
            &Recommendations {
                topics: vec![RecommendationTopic::Science],
                ..Recommendations::default()
            },
            &revoked,
            Instant::now() + LOAD_DEADLINE,
            |_| {},
            |_| std::future::ready(Err("revoked topic must not trigger network".into())),
        )
        .await
        .unwrap();
        assert_eq!(videos[0].id, "cached-seed");
    }

    #[test]
    fn protocol_enums_stay_compact() {
        // The same bounds hold on Windows, where `PathBuf` is 8 bytes wider:
        // box a variant that carries paths rather than raise them.
        let req = std::mem::size_of::<Request>();
        let pay = std::mem::size_of::<Payload>();
        let cmd = std::mem::size_of::<Command>();
        let evt = std::mem::size_of::<Event>();
        assert!(req <= 128, "Request is {req}B");
        assert!(pay <= 128, "Payload is {pay}B");
        assert!(cmd <= 160, "Command is {cmd}B");
        assert!(evt <= 176, "Event is {evt}B");
    }
}
