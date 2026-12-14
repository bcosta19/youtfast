//! Device-local options for saving media.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use youtfast_core::download::{DownloadQuality, DownloadSpeedLimit};

/// Device-local options for saving media.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DownloadSettings {
    pub enabled: bool,
    pub notice_accepted: bool,
    pub folder: Option<PathBuf>,
    pub quality: DownloadQuality,
    pub parallel: u8,
    pub notify: bool,
    /// Save subtitles alongside (without ffmpeg) or embedded in (with ffmpeg) the video.
    pub save_subtitles: bool,
    /// Total download bandwidth limit across simultaneous jobs.
    pub speed_limit: DownloadSpeedLimit,
}

impl Default for DownloadSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            notice_accepted: false,
            folder: None,
            quality: DownloadQuality::default(),
            parallel: 1,
            notify: true,
            save_subtitles: false,
            speed_limit: DownloadSpeedLimit::Off,
        }
    }
}

impl DownloadSettings {
    /// Resolves the configured folder, or the user's platform Videos folder.
    pub fn folder(&self) -> PathBuf {
        if let Some(folder) = &self.folder {
            return folder.clone();
        }
        let videos = directories::UserDirs::new().map_or_else(
            || PathBuf::from("Videos"),
            |dirs| {
                dirs.video_dir()
                    .map_or_else(|| dirs.home_dir().join("Videos"), Path::to_owned)
            },
        );
        videos.join("YouTFast")
    }

    pub(super) fn sanitize(&mut self) {
        self.enabled &= self.notice_accepted;
        self.parallel = self.parallel.clamp(1, 3);
        self.quality = self.quality.supported();
    }
}
