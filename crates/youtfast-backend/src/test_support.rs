//! Isolated filesystem fixtures and backend contexts for tests.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

pub(crate) struct Fixture(PathBuf);

impl Fixture {
    pub(crate) fn new(name: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!(
                "backend-{name}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
        std::fs::create_dir_all(&root).expect("create isolated backend fixture");
        Self(root)
    }

    pub(crate) fn dirs(&self) -> Dirs {
        Dirs {
            data: self.0.join("data"),
            config: self.0.join("config"),
            cache: self.0.join("cache"),
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn test_context(library: Library) -> (Context, mpsc::Receiver<(u64, Event)>, Fixture) {
    let fixture = Fixture::new("context");
    let dirs = fixture.dirs();
    let (outgoing, events) = mpsc::channel();
    let ctx = Context {
        rp: innertube::client().unwrap(),
        dirs,
        events: outgoing,
        epoch: 0,
        waker: egui::Context::default(),
        alerts_timer: Arc::default(),
        update_timer: Arc::default(),
        library_saves: Arc::new(
            watch::channel(crate::PendingWrite {
                save_seq: 0,
                value: Some(library),
            })
            .0,
        ),
        settings_saves: Arc::new(watch::channel(crate::PendingWrite::default()).0),
        downloads_saves: Arc::new(watch::channel(crate::PendingWrite::default()).0),
        downloads_cmd: tokio::sync::mpsc::unbounded_channel().0,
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
        sync: crate::sync::SyncManager::default(),
    };
    (ctx, events, fixture)
}
