//! Second attempts at a refused play: a cached stream falls back once to
//! yt-dlp, and a video YouTube refuses signed out retries with the browser's
//! session.

use super::{App, HashSet, Instant, Mpv, PlaybackRequest, mpv};
use youtfast_youtube::backoff::{RequestIntent, RequestPermit};

/// How an admitted playback load should authenticate with yt-dlp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PlaybackSession {
    /// Extract signed out (the default for all playback).
    SignedOut,
    /// One-shot user-initiated retry of a video that previously hit a bot check.
    SignedInBotCheckRetry,
}

impl PlaybackSession {
    pub(crate) fn uses_browser_session(self) -> bool {
        !matches!(self, Self::SignedOut)
    }
}

/// In-memory tracking of signed-out playback bot checks for the active account.
///
/// Cleared whenever the browser session is removed or changed (sign-out or
/// account switch) and never persisted to disk.
#[derive(Default)]
pub(crate) struct BotCheckRecovery {
    checked_videos: HashSet<String>,
}

impl BotCheckRecovery {
    pub(crate) fn record_bot_check(&mut self, video_id: String) {
        self.checked_videos.insert(video_id);
    }

    pub(crate) fn clear_all(&mut self) {
        self.checked_videos.clear();
    }

    /// Chooses whether an admitted load should use the configured browser
    /// session. Always returns [`PlaybackSession::SignedOut`] when no browser
    /// session is configured (signed-out or `cookies.txt` usage).
    pub(crate) fn select_session(
        &mut self,
        video: &str,
        permit: &RequestPermit,
        player: &Mpv,
    ) -> PlaybackSession {
        if !player.has_browser_session() {
            return PlaybackSession::SignedOut;
        }
        if permit.intent() == RequestIntent::UserInitiated && self.checked_videos.remove(video) {
            return PlaybackSession::SignedInBotCheckRetry;
        }
        PlaybackSession::SignedOut
    }
}

/// Parameters kept while a cached direct stream load is opening so a stale or
/// refused stream URL can fall back once to fresh yt-dlp extraction.
pub(crate) struct DirectFallback {
    pub(super) load: mpv::LoadId,
    pub(super) start: Option<f64>,
    pub(super) paused: bool,
}

impl DirectFallback {
    pub(super) fn retry(
        self,
        player: &mut Mpv,
        url: &str,
        request: &mut PlaybackRequest,
    ) -> Result<(), mpv::Error> {
        player.load_with_browser_session(url, self.start, false)?;
        if self.paused
            && let Err(error) = player.set_paused(true)
        {
            log::warn!("mpv: {error}");
        }
        // It's the same admitted play attempt. Keep its permit and deadline.
        request.load = player.load_id();
        Ok(())
    }
}

impl App {
    /// Which browser's session mpv's yt-dlp falls back on for a video
    /// YouTube refuses signed out; `None` forgets it.
    pub(crate) fn set_playback_cookies(&mut self, browser: Option<String>) {
        if browser.is_some() {
            log::debug!("signed-in playback retry enabled");
        }
        if browser.is_none()
            || self
                .playback_browser
                .as_ref()
                .is_some_and(|previous| Some(previous) != browser.as_ref())
        {
            self.bot_check.clear_all();
        }
        if let Some(player) = &mut self.player {
            player.set_cookies_from_browser(browser.clone());
        }
        for (_, slot) in self.warm_pool.slots_mut() {
            slot.player.set_cookies_from_browser(browser.clone());
        }
        self.playback_browser = browser;
    }

    pub(super) fn retry_signed_in_playback(
        &mut self,
        intent: RequestIntent,
        enable_captions: bool,
    ) -> bool {
        let Ok(request) = self
            .backend
            .begin_playback(intent == RequestIntent::UserInitiated)
        else {
            return false;
        };
        let Some(player) = &mut self.player else {
            return false;
        };
        let paused = player.status().paused;
        let retried = player.retry_signed_in().unwrap_or_else(|error| {
            log::warn!("mpv: {error}");
            false
        });
        if retried
            && paused
            && let Err(error) = player.set_paused(true)
        {
            log::warn!("mpv: {error}");
        }
        self.playback_request = retried.then(|| {
            let mut request = PlaybackRequest::new(
                player.load_id(),
                request,
                Instant::now(),
                self.backend.context(),
            );
            request.enable_captions = enable_captions;
            request
        });
        retried
    }
}
