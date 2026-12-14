use super::files::delete_files;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use tokio::sync::watch;
use youtfast_core::download::{DownloadError, DownloadTools};
use youtfast_youtube::download::{DownloadArgs, DownloadOutput, Line};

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
