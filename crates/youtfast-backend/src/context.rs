use crate::{
    Event, PendingWrite, Slot, downloads, recommendation_cache::RecommendationCache,
    recommendation_requests::RecommendationRequests, sync,
};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, mpsc};
use tokio::sync::{mpsc as async_mpsc, watch};
use youtfast_storage::{downloads::Downloads, library::Library, paths::Dirs, settings::Settings};
use youtfast_youtube::innertube::{self, Client};

/// What every task on the runtime shares.
#[derive(Clone)]
pub(super) struct Context {
    pub(super) rp: Client,
    pub(super) dirs: Dirs,
    pub(super) events: mpsc::Sender<(u64, Event)>,
    pub(super) epoch: u64,
    pub(super) waker: egui::Context,
    /// The running alerts timer, restarted when the interval changes.
    pub(super) alerts_timer: Arc<tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
    /// Periodic background release-check timer (every 12 hours when enabled).
    pub(super) update_timer: Arc<tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
    /// The newest library and settings to write; one writer each takes
    /// them in turn (see `persistence::writer`).
    pub(super) library_saves: Arc<watch::Sender<PendingWrite<Library>>>,
    pub(super) settings_saves: Arc<watch::Sender<PendingWrite<Settings>>>,
    pub(super) downloads_saves: Arc<watch::Sender<PendingWrite<Downloads>>>,
    pub(super) downloads_cmd: async_mpsc::UnboundedSender<downloads::ManagerCommand>,
    /// Held by each change to the account, so they reach YouTube in the
    /// order they were made.
    pub(super) account_writes: Arc<tokio::sync::Mutex<()>>,
    /// The `Load` running on each slot: a newer request aborts it, since
    /// its answer would be dropped on arrival anyway.
    pub(super) loads: Arc<std::sync::Mutex<HashMap<Slot, tokio::task::JoinHandle<()>>>>,
    /// Channel RSS answers kept a while (see `innertube::RssCache`).
    pub(super) rss: Arc<innertube::RssCache>,
    pub(super) recommendation_requests: Arc<RecommendationRequests>,
    pub(super) recommendation_cache: Arc<RecommendationCache>,
    /// Thumbnails being downloaded to the disk cache; a URL goes in while
    /// its fetch runs so it is not fetched twice at once.
    pub(super) thumb_pending: Arc<std::sync::Mutex<HashSet<String>>>,
    /// At most this many thumbnail downloads at a time.
    pub(super) thumb_sem: Arc<tokio::sync::Semaphore>,
    pub(super) thumb_youtube: Arc<youtfast_youtube::thumbs::YouTubeDownloads>,
    /// At most this many cache files are read at a time, so a page of
    /// thumbnails does not queue hundreds of blocking reads at once.
    pub(super) thumb_disk_sem: Arc<tokio::sync::Semaphore>,
    /// At most this many DeArrow branding lookups at a time.
    pub(super) dearrow_sem: Arc<tokio::sync::Semaphore>,
    /// Peer-to-peer device library sync listener, schedule, and client lock.
    pub(super) sync: sync::SyncManager,
}

/// How many thumbnails are read from the disk cache at once.
const THUMB_DISK_READS: usize = 8;
/// How many DeArrow branding lookups run concurrently.
pub(super) const DEARROW_LOOKUPS: usize = 8;

impl Context {
    pub(super) fn new(
        dirs: Dirs,
        events: mpsc::Sender<(u64, Event)>,
        waker: egui::Context,
        downloads_cmd: async_mpsc::UnboundedSender<downloads::ManagerCommand>,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            rp: innertube::client()?,
            dirs,
            events,
            epoch: 0,
            waker,
            alerts_timer: Arc::new(tokio::sync::Mutex::new(None)),
            update_timer: Arc::new(tokio::sync::Mutex::new(None)),
            library_saves: Arc::new(watch::Sender::new(PendingWrite::default())),
            settings_saves: Arc::new(watch::Sender::new(PendingWrite::default())),
            downloads_saves: Arc::new(watch::Sender::new(PendingWrite::default())),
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
        })
    }

    pub(super) fn send(&self, event: Event) {
        if self.events.send((self.epoch, event.sanitize())).is_ok() {
            self.waker.request_repaint();
        }
    }
}
