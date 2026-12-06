//! Shared download quality choices, progress, and controlled failures.

use serde::{Deserialize, Serialize};

/// Format requested for a local copy of a video.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadQuality {
    Video(u32),
    Single,
    Audio,
}

impl Default for DownloadQuality {
    fn default() -> Self {
        Self::Video(1080)
    }
}

impl DownloadQuality {
    /// The selectable formats, in display order.
    pub const CHOICES: [Self; 5] = [
        Self::Video(1080),
        Self::Video(720),
        Self::Video(480),
        Self::Single,
        Self::Audio,
    ];

    /// Whether the format can require merging two streams.
    pub fn needs_ffmpeg(self) -> bool {
        matches!(self, Self::Video(_))
    }

    /// English source label for the interface catalog.
    pub fn label(self) -> &'static str {
        match self {
            Self::Video(720) => "Best up to 720p",
            Self::Video(480) => "Best up to 480p",
            Self::Video(_) => "Best up to 1080p",
            Self::Single => "360p (single file)",
            Self::Audio => "Audio only",
        }
    }

    /// Older or hand-edited settings may name an unsupported resolution.
    pub fn supported(self) -> Self {
        if Self::CHOICES.contains(&self) {
            self
        } else {
            Self::default()
        }
    }
}

/// A download failure, without tool output or user data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadError {
    YtdlpMissing,
    FfmpegMissing,
    BotCheck,
    RateLimited,
    SignInRequired,
    Unavailable,
    Forbidden,
    Extraction,
    DiskFull,
    FolderUnwritable,
    Network,
    Interrupted,
    Other,
}

impl DownloadError {
    /// English source message for the interface catalog.
    pub fn message(self) -> &'static str {
        match self {
            Self::YtdlpMissing => "Install yt-dlp to download videos.",
            Self::FfmpegMissing => "Install ffmpeg to merge video and audio.",
            Self::BotCheck => "YouTube asked to verify that you are not a bot.",
            Self::RateLimited => "YouTube is limiting requests.",
            Self::SignInRequired => "This video is not available signed out.",
            Self::Unavailable => "This video is unavailable.",
            Self::Forbidden => "YouTube refused the download.",
            Self::Extraction => "Could not get the media streams. Try updating yt-dlp.",
            Self::DiskFull => "There is not enough free disk space.",
            Self::FolderUnwritable => "Could not write to the download folder.",
            Self::Network => "The connection failed during the download.",
            Self::Interrupted => "The download was interrupted.",
            Self::Other => "Could not download this video.",
        }
    }
}

impl std::fmt::Display for DownloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for DownloadError {}

/// A snapshot of transfer progress across all streams of one download.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
    pub speed: Option<f64>,
    pub eta: Option<u64>,
    pub fraction: Option<f32>,
}

/// Availability of the command-line tools used for downloads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DownloadTools {
    pub ytdlp: bool,
    pub ffmpeg: bool,
}

/// Total bandwidth limit across simultaneous downloads, in megabytes per second.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadSpeedLimit {
    #[serde(rename = "1")]
    Mb1,
    #[serde(rename = "2")]
    Mb2,
    #[serde(rename = "5")]
    Mb5,
    #[serde(rename = "10")]
    Mb10,
    #[default]
    #[serde(other)]
    Off,
}

impl DownloadSpeedLimit {
    /// Selectable bandwidth limits in display order.
    pub const CHOICES: [Self; 5] = [Self::Off, Self::Mb1, Self::Mb2, Self::Mb5, Self::Mb10];

    /// Total cap in megabytes per second, or `None` when unlimited.
    #[must_use]
    pub fn megabytes_per_sec(self) -> Option<u64> {
        match self {
            Self::Off => None,
            Self::Mb1 => Some(1),
            Self::Mb2 => Some(2),
            Self::Mb5 => Some(5),
            Self::Mb10 => Some(10),
        }
    }

    /// Per-job yt-dlp `-r` byte-per-second cap divided across `parallel` (1..=3) jobs.
    #[must_use]
    pub fn per_job_bytes_per_sec(self, parallel: u8) -> Option<u64> {
        let mb = self.megabytes_per_sec()?;
        let jobs = u64::from(parallel.clamp(1, 3));
        Some((mb * 1_000_000) / jobs)
    }

    /// English source label for the interface catalog.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Mb1 => "1 MB/s",
            Self::Mb2 => "2 MB/s",
            Self::Mb5 => "5 MB/s",
            Self::Mb10 => "10 MB/s",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_limit_divides_evenly_across_parallel_jobs() {
        assert_eq!(DownloadSpeedLimit::Off.per_job_bytes_per_sec(1), None);
        assert_eq!(
            DownloadSpeedLimit::Mb1.per_job_bytes_per_sec(1),
            Some(1_000_000)
        );
        assert_eq!(
            DownloadSpeedLimit::Mb1.per_job_bytes_per_sec(2),
            Some(500_000)
        );
        assert_eq!(
            DownloadSpeedLimit::Mb1.per_job_bytes_per_sec(3),
            Some(333_333)
        );
        assert_eq!(
            DownloadSpeedLimit::Mb10.per_job_bytes_per_sec(2),
            Some(5_000_000)
        );
        // Out-of-range parallel values clamp to 1..=3.
        assert_eq!(
            DownloadSpeedLimit::Mb2.per_job_bytes_per_sec(0),
            Some(2_000_000)
        );
        assert_eq!(
            DownloadSpeedLimit::Mb2.per_job_bytes_per_sec(9),
            Some(666_666)
        );
    }
}
