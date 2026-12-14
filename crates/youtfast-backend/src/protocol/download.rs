//! The download queue's half of the protocol: jobs, controls and the
//! progress events the download manager reports.

use std::path::PathBuf;

use youtfast_core::download::{
    DownloadError, DownloadProgress, DownloadQuality, DownloadSpeedLimit,
};
use youtfast_core::model::Video;
use youtfast_storage::downloads::OfflineMeta;

/// One queued or active signed-out media download.
#[derive(Clone, Debug)]
pub struct DownloadJob {
    pub id: String,
    pub video: Video,
    pub quality: DownloadQuality,
    pub folder: PathBuf,
    pub notify: bool,
    pub language: youtfast_i18n::Locale,
    /// Whether to save subtitles (embedded with ffmpeg, else sidecar `.vtt`).
    pub subtitles: bool,
    /// Preferred caption base language codes; original track is always included.
    pub subtitle_languages: Vec<String>,
}

/// Queue and transfer controls handled by the backend download manager.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadControl {
    Pause(String),
    Cancel(String),
    RetryNow,
    SetParallel(u8),
    SetSpeedLimit(DownloadSpeedLimit),
    Reorder(Vec<String>),
    PauseAll,
}

/// Lifecycle and progress updates for device-local downloads.
#[derive(Clone, Debug, PartialEq)]
pub enum DownloadEvent {
    Waiting {
        id: String,
    },
    /// A job that was waiting for YouTube is queued again, without a
    /// transient status, because the request circuit reopened.
    Queued {
        id: String,
    },
    Started {
        id: String,
    },
    Meta {
        id: String,
        meta: Box<OfflineMeta>,
        title: Option<String>,
        channel: Option<String>,
        duration: Option<f64>,
        thumbnail: Option<PathBuf>,
    },
    Progress {
        id: String,
        progress: DownloadProgress,
    },
    Merging {
        id: String,
    },
    Finished {
        id: String,
        path: PathBuf,
        bytes: u64,
        thumbnail: Option<PathBuf>,
        subtitles: Vec<PathBuf>,
    },
    Failed {
        id: String,
        error: DownloadError,
        files: Vec<PathBuf>,
    },
    Paused {
        id: String,
    },
    Cancelled {
        id: String,
    },
    /// The download manager removed all requested files.
    Deleted {
        id: String,
    },
    /// Cleanup failed. Keep the reported paths for a subsequent attempt.
    DeleteFailed {
        id: String,
        retry_files: Vec<PathBuf>,
    },
}
