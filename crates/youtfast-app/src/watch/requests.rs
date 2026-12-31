//! Admitted playback requests: their probe deadline, how a load ends, and
//! what the watch page says when a video could not play.

use super::{App, Duration, Instant, Mpv, mpv};
use youtfast_youtube::backoff::{RequestIntent, RequestPermit};

pub(super) const PLAYBACK_PROBE_TIMEOUT: Duration = Duration::from_secs(45);

/// The second attempt a bot check led to, while it is still opening.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum BotCheckRetry {
    #[default]
    None,
    /// As YouTube's embedded player, signed out.
    Embedded,
    /// Through the configured browser session.
    Browser,
}

pub(crate) struct PlaybackRequest {
    pub(super) load: mpv::LoadId,
    permit: RequestPermit,
    pub(super) deadline: Option<Instant>,
    pub(super) enable_captions: bool,
    pub(crate) bot_check_retry: BotCheckRetry,
    /// The account this video was opened with is gone: its next attempt must
    /// not go through another account's browser session.
    browser_changed: bool,
}

impl PlaybackRequest {
    pub(crate) fn new(
        load: mpv::LoadId,
        permit: RequestPermit,
        now: Instant,
        ctx: &egui::Context,
    ) -> Self {
        let deadline = permit.is_probe().then(|| {
            ctx.request_repaint_after(PLAYBACK_PROBE_TIMEOUT);
            now + PLAYBACK_PROBE_TIMEOUT
        });
        Self {
            load,
            permit,
            deadline,
            enable_captions: false,
            bot_check_retry: BotCheckRetry::None,
            browser_changed: false,
        }
    }

    pub(super) fn cancel_if_expired(
        request: &mut Option<Self>,
        player: &mut Mpv,
        now: Instant,
    ) -> bool {
        let expired = request.as_ref().is_some_and(|request| {
            request.load == player.load_id()
                && request.deadline.is_some_and(|deadline| deadline <= now)
        });
        if expired {
            if let Err(error) = player.stop() {
                log::warn!("mpv: {error}");
            }
            *request = None;
        }
        expired
    }

    /// The account or browser session changed: neither confirm the previous
    /// one's recovery nor retry this video with the next one. The active load
    /// itself goes on.
    pub(super) fn forget_browser_session(&mut self) {
        self.browser_changed = true;
        if self.bot_check_retry == BotCheckRetry::Browser {
            self.bot_check_retry = BotCheckRetry::None;
        }
    }

    pub(super) fn may_use_browser_session(&self) -> bool {
        !self.browser_changed
    }

    /// Marks the admitted request successful when `load` matches and returns
    /// the bot-check retry that opened it.
    pub(super) fn loaded(&mut self, load: mpv::LoadId) -> BotCheckRetry {
        if self.load != load {
            return BotCheckRetry::None;
        }
        self.permit.mark_success();
        self.deadline = None;
        std::mem::take(&mut self.bot_check_retry)
    }

    /// What `failure` means for this attempt. When the embedded player cannot
    /// open the video either (its owner may not allow embedding), the bot
    /// check that led there is still the reason, not "unavailable".
    pub(super) fn cause(&self, failure: mpv::Failure) -> mpv::Failure {
        match failure {
            mpv::Failure::AgeRestricted
            | mpv::Failure::RateLimited
            | mpv::Failure::YtdlMissing
            | mpv::Failure::AudioOutput
            | mpv::Failure::VideoOutput => failure,
            _ if self.bot_check_retry == BotCheckRetry::Embedded => mpv::Failure::BotCheck,
            _ => failure,
        }
    }
    pub(super) fn failed(self, failure: mpv::Failure) -> RequestIntent {
        let intent = self.permit.intent();
        if playback_was_limited(failure) {
            self.permit.limited(None);
        } else if failure == mpv::Failure::AgeRestricted {
            self.permit.success();
        }
        intent
    }
}

impl App {
    pub(crate) fn reload_playback(&mut self, enable_captions: bool) {
        let (Some(player), Some(video)) = (&mut self.player, &self.state.watching) else {
            return;
        };
        let status = player.status();
        if status.idle {
            return;
        }
        let permit = match self.backend.begin_playback(enable_captions) {
            Ok(permit) => permit,
            Err(message) => {
                if enable_captions {
                    self.show_osd(message.to_owned());
                }
                return;
            }
        };
        self.active_streams = None;
        self.direct_fallback = None;
        self.playback_request = match player.reload(&video.url(), status.position, status.paused) {
            Ok(()) => {
                let mut request = PlaybackRequest::new(
                    player.load_id(),
                    permit,
                    Instant::now(),
                    self.backend.context(),
                );
                request.enable_captions = enable_captions;
                Some(request)
            }
            Err(error) => {
                log::warn!("mpv: {error}");
                if enable_captions {
                    self.show_osd(error.to_string());
                }
                None
            }
        };
    }
}

pub(super) fn playback_was_limited(failure: mpv::Failure) -> bool {
    matches!(failure, mpv::Failure::BotCheck | mpv::Failure::RateLimited)
}

/// What the watch page says when a video could not play, taking into account
/// whether the failed load already used the browser session.
pub(super) fn failure_message_for_load(failure: mpv::Failure, signed_in: bool) -> &'static str {
    if failure == mpv::Failure::BotCheck && signed_in {
        return "YouTube asked to confirm you are not a bot even with your browser session. Verify your session in the browser or try again later.";
    }
    failure_message(failure)
}

/// What the watch page says when a video could not play.
pub fn failure_message(failure: mpv::Failure) -> &'static str {
    match failure {
        mpv::Failure::BotCheck => {
            "YouTube asked to confirm you are not a bot for this connection. Sign in with a browser account or try again later."
        }
        mpv::Failure::AgeRestricted => "This video is age-restricted and needs signing in.",
        mpv::Failure::Unavailable => "This video is private or unavailable.",
        mpv::Failure::Forbidden => {
            "YouTube refused access to the stream (HTTP 403). The stream link may have expired or access may be restricted. Try reopening the video."
        }
        mpv::Failure::RateLimited => {
            "YouTube is limiting requests (HTTP 429). Wait a while before trying again."
        }
        mpv::Failure::Extraction => {
            "yt-dlp could not extract the stream signature. Try updating yt-dlp and reopening the video."
        }
        mpv::Failure::YtdlMissing => {
            "YouTFast could not start yt-dlp, which it needs to play videos. Install yt-dlp and Deno, then restart YouTFast (sign out and back in first if you just installed them)."
        }
        mpv::Failure::YtdlFailed => {
            "yt-dlp could not get this video's streams. Update yt-dlp, make sure Deno is installed, and try reopening the video."
        }
        mpv::Failure::Loading => {
            "mpv could not open the video stream. Check your connection and try reopening the video."
        }
        mpv::Failure::Interrupted => {
            "Playback was interrupted after the video loaded. The player did not identify the cause; the connection or stream link may no longer be valid. Try reopening the video."
        }
        mpv::Failure::AudioOutput => {
            "mpv could not initialize audio output. Check your audio device and try again."
        }
        mpv::Failure::VideoOutput => {
            "mpv could not initialize video output. Try restarting the app."
        }
        mpv::Failure::UnknownFormat => "mpv could not recognize the stream format.",
        mpv::Failure::Other => {
            "Could not play this video. The player did not identify the cause. Try reopening the video."
        }
    }
}
