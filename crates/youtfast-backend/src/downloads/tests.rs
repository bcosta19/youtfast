use super::runner::{RunFuture, ToolsFuture};
use super::*;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;
use youtfast_core::download::DownloadQuality;
use youtfast_core::model::Video;
use youtfast_youtube::download::DownloadOutput;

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

mod controls;
mod deletion;
mod scheduling;
