//! Isolated filesystem fixtures and backend contexts for tests.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::{Context, Event};
use std::sync::mpsc;
use youtfast_storage::{library::Library, paths::Dirs};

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
    let ctx = Context::new(
        dirs,
        outgoing,
        egui::Context::default(),
        tokio::sync::mpsc::unbounded_channel().0,
    )
    .unwrap();
    ctx.library_saves
        .send_modify(|slot| slot.value = Some(library));
    (ctx, events, fixture)
}
