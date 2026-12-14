use super::{LoadId, ffi};
use std::ffi::c_int;

/// Something the app acts on after [`crate::Mpv::poll`].
#[derive(Debug, PartialEq)]
pub enum Event {
    /// The file loaded; playback may still be buffering.
    Loaded(LoadId),
    /// Decoding started or resumed after a seek.
    Started,
    /// The video reached its end.
    Finished,
    /// Playback finished unloading to idle after [`crate::Mpv::stop`].
    Idle,
    /// The video could not be opened or stopped with an error.
    Failed(LoadId, Failure),
}

/// Controlled categories from yt-dlp diagnostics and libmpv error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// YouTube asked to sign in to prove this is not a bot: it has
    /// rate-limited this address.
    BotCheck,
    /// The video is age-restricted and needs a signed-in session.
    AgeRestricted,
    /// Private, removed, or not available here.
    Unavailable,
    Forbidden,
    RateLimited,
    Extraction,
    /// yt-dlp could not be started: it is not installed, not on the `PATH`
    /// YouTFast was started with, or not allowed to run.
    YtdlMissing,
    /// yt-dlp ran but handed back no streams, for a reason not classified
    /// above. mpv then opens the watch page itself, which is no video.
    YtdlFailed,
    Loading,
    Interrupted,
    AudioOutput,
    VideoOutput,
    UnknownFormat,
    /// No more specific cause was reported.
    Other,
}

impl Failure {
    /// Reads a line mpv's ytdl hook logged: yt-dlp's own errors, or the
    /// hook's summary when yt-dlp handed back nothing (`youtube-dl failed:
    /// …`). `None` when it is not an error.
    pub(super) fn from_ytdl(line: &str) -> Option<Self> {
        if line.contains("youtube-dl failed: not found") {
            return Some(Self::YtdlMissing);
        }
        if !line.contains("ERROR:") && !line.contains("youtube-dl failed:") {
            return None;
        }
        Some(if line.contains("not a bot") {
            Self::BotCheck
        } else if line.contains("confirm your age") {
            Self::AgeRestricted
        } else if line.contains("Private video") || line.contains("Video unavailable") {
            Self::Unavailable
        } else if line.contains("HTTP Error 403") {
            Self::Forbidden
        } else if line.contains("HTTP Error 429") {
            Self::RateLimited
        } else if line.contains("nsig extraction failed")
            || line.contains("signature extraction failed")
        {
            Self::Extraction
        } else {
            Self::YtdlFailed
        })
    }

    /// The diagnosis after one more line from the ytdl hook. Its summary
    /// follows yt-dlp's own error, and a generic failure never replaces the
    /// specific one before it.
    pub(super) fn after_ytdl(previous: Option<Self>, line: &str) -> Option<Self> {
        match (previous, Self::from_ytdl(line)) {
            (Some(previous), Some(Self::YtdlFailed)) | (Some(previous), None) => Some(previous),
            (_, next) => next,
        }
    }

    pub(super) fn from_playback(code: c_int, loaded: bool, diagnostic: Option<Self>) -> Self {
        match diagnostic {
            // A file that loaded did not come from a failed yt-dlp run.
            Some(Self::YtdlFailed) if loaded => {}
            Some(failure) => return failure,
            None => {}
        }
        match code {
            ffi::MPV_ERROR_AO_INIT_FAILED => Self::AudioOutput,
            ffi::MPV_ERROR_VO_INIT_FAILED => Self::VideoOutput,
            ffi::MPV_ERROR_UNKNOWN_FORMAT => Self::UnknownFormat,
            _ if loaded => Self::Interrupted,
            ffi::MPV_ERROR_LOADING_FAILED => Self::Loading,
            _ => Self::Other,
        }
    }
}

/// Associates untagged loaded/restart events with their preceding start-file.
/// A replacement's playlist id is captured before consuming any queued events.
#[derive(Default)]
pub(super) struct PlaybackEvents {
    pub(super) expected: Option<i64>,
    pub(super) active: bool,
    pub(super) loaded: bool,
    pub(super) restarted: bool,
    pub(super) announced: bool,
}

impl PlaybackEvents {
    pub(super) fn start(&mut self, id: i64) {
        self.active = self.expected == Some(id);
        self.loaded = false;
        self.restarted = false;
        self.announced = false;
    }

    pub(super) fn loaded(&mut self) -> bool {
        self.loaded = self.active;
        self.loaded
    }

    pub(super) fn restart(&mut self) {
        self.restarted = self.active && self.loaded;
    }

    pub(super) fn started(&mut self, playing: bool) -> bool {
        let started = self.active && self.loaded && self.restarted && playing && !self.announced;
        self.announced |= started;
        started
    }

    pub(super) fn current(&self, id: i64) -> bool {
        self.active && self.expected == Some(id)
    }
}
