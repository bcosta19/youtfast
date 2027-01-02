//! What mpv has to say: loads, failures, the end of a video and yt-dlp's
//! answer.

use super::fallback::retry_bot_check;
use super::requests::{failure_message_for_load, playback_was_limited};
use super::{
    App, BotCheckRetry, CachedStreams, Command, Instant, Mpv, PlaybackRequest, PlaylistAdvance,
    VideoSurface, failure_message, mpv, ytdlp,
};

/// A saved file or resumed warm player may have no outstanding request.
pub(super) fn current_local_failure(
    cast_local_skipped: bool,
    current: Option<mpv::LoadId>,
    failed: mpv::LoadId,
) -> bool {
    !cast_local_skipped && current == Some(failed)
}

impl App {
    /// Takes in what mpv has to say.
    pub(crate) fn poll_player(&mut self) {
        self.poll_warm_pool();
        let Some(player) = &mut self.player else {
            return;
        };
        if self.pending_local_playback.is_some()
            && !self.state.audio_only
            && self
                .surface
                .as_ref()
                .is_some_and(VideoSurface::renderer_pending)
        {
            return;
        }
        let on_tv = self
            .state
            .cast
            .holds_local_playback(self.local_playback_generation);
        if let Some(local) = self.pending_local_playback.take() {
            self.state.player_error = player
                .load_direct(&mpv::DirectLoad {
                    primary_url: &local.path.to_string_lossy(),
                    audio_url: None,
                    user_agent: None,
                    sub_files: &local.subtitles,
                    start: local.start,
                    paused: local.paused,
                })
                .err()
                .map(|error| error.to_string());
            self.state.playing_local = self.state.player_error.is_none();
        }
        let now = Instant::now();
        if PlaybackRequest::cancel_if_expired(&mut self.playback_request, player, now) {
            self.direct_fallback = None;
            self.playback_deferred = true;
            self.playback_report.cancel();
            self.state.player_error = Some("The request timed out. Retry.".into());
            if let Some(surface) = &self.surface {
                surface.forget();
            }
        } else if let Some(deadline) = self
            .playback_request
            .as_ref()
            .and_then(|request| request.deadline)
        {
            self.backend
                .context()
                .request_repaint_after(deadline.saturating_duration_since(now));
        }
        let elapsed = now.saturating_duration_since(self.playback_tick);
        self.playback_tick = now;
        let events = player.poll();
        if !self.state.playing_local {
            self.buffer_policy
                .update(player, self.state.settings.playback_buffer, now);
        }
        // yt-dlp's answer is there once a video has loaded.
        let json = events.iter().find_map(|event| match event {
            mpv::Event::Loaded(load) => player.take_ytdl_json(*load),
            _ => None,
        });
        for event in events {
            match event {
                mpv::Event::Started => {
                    self.playback_report.started(
                        self.backend.session_epoch(),
                        self.state.signed_in(),
                        self.state.settings.history_sync,
                    );
                }
                mpv::Event::Loaded(load) => {
                    if let Some(request) = &mut self.playback_request {
                        match request.loaded(load) {
                            BotCheckRetry::None => {}
                            BotCheckRetry::Embedded => {
                                log::info!("the embedded player opened the video");
                            }
                            BotCheckRetry::Browser => self.bot_check.mark_signed_in_required(now),
                        }
                    }
                    let _ = self
                        .direct_fallback
                        .take_if(|fallback| fallback.load == load);
                    self.state.player_error = None;
                    self.captions_pending = self.state.settings.captions.is_some();
                    if self.playback_request.as_mut().is_some_and(|request| {
                        request.load == load && std::mem::take(&mut request.enable_captions)
                    }) {
                        if let Some(player) = &mut self.player {
                            player.refresh_subtitles();
                        }
                        self.enable_loaded_captions();
                    }
                    if !self.state.audio_only
                        && let Some(surface) = &self.surface
                    {
                        surface.allow_frames();
                    }
                }
                mpv::Event::Failed(load, failure) => {
                    if !current_local_failure(
                        self.cast_local_skipped,
                        self.player.as_ref().map(Mpv::load_id),
                        load,
                    ) {
                        continue;
                    }
                    let request = self
                        .playback_request
                        .take_if(|request| request.load == load);
                    let failure = if let Some(request) = &request {
                        if request.bot_check_retry == BotCheckRetry::Embedded {
                            log::info!("the embedded player could not open the video");
                        }
                        request.cause(failure)
                    } else {
                        failure
                    };
                    if on_tv {
                        // No local fallback, prompt or automatic retry while
                        // the TV plays. Reload paused on return instead.
                        if let Some(request) = request {
                            request.failed(failure);
                        }
                        self.direct_fallback = None;
                        self.active_streams = None;
                        self.playback_report.cancel();
                        self.cast_local_skipped = true;
                        continue;
                    }
                    let Some(mut request) = request else {
                        self.playback_report.cancel();
                        self.state.player_error = Some(failure_message(failure).into());
                        continue;
                    };
                    if let Some(fallback) = self
                        .direct_fallback
                        .take_if(|fallback| fallback.load == load)
                    {
                        self.active_streams = None;
                        if !playback_was_limited(failure)
                            && let (Some(player), Some(video)) =
                                (&mut self.player, &self.state.watching)
                        {
                            match fallback.retry(player, &video.url(), &mut request) {
                                Ok(()) => {
                                    self.playback_request = Some(request);
                                    log::info!(
                                        "cached stream failed ({failure:?}); falling back to yt-dlp"
                                    );
                                    continue;
                                }
                                Err(error) => log::warn!("mpv: {error}"),
                            }
                        }
                    }
                    if failure == mpv::Failure::BotCheck
                        && let Some(player) = &mut self.player
                    {
                        let retry = retry_bot_check(player, &mut request);
                        match retry {
                            BotCheckRetry::None => {}
                            BotCheckRetry::Embedded => {
                                log::info!("bot check; trying the embedded player");
                            }
                            BotCheckRetry::Browser => {
                                log::info!("refused signed out ({failure:?}); trying signed in");
                            }
                        }
                        if retry != BotCheckRetry::None {
                            self.playback_request = Some(request);
                            continue;
                        }
                    }
                    let was_signed_in = self.player.as_ref().is_some_and(Mpv::is_signed_in);
                    if playback_was_limited(failure) && was_signed_in {
                        self.bot_check.clear_window();
                    }
                    let enable_captions = request.enable_captions;
                    let same_browser = request.may_use_browser_session();
                    let intent = request.failed(failure);
                    if failure == mpv::Failure::BotCheck
                        && let Some(video) = &self.state.watching
                    {
                        self.bot_check.record_bot_check(video.id.clone());
                    }
                    // An age restriction or unavailable video already proved
                    // YouTube answered this load; try the browser session once.
                    let retried = same_browser
                        && matches!(
                            failure,
                            mpv::Failure::AgeRestricted | mpv::Failure::Unavailable
                        )
                        && self.retry_signed_in_playback(intent, enable_captions);
                    if retried {
                        log::info!("refused signed out ({failure:?}); trying signed in");
                    } else {
                        self.playback_report.cancel();
                        self.state.player_error =
                            Some(failure_message_for_load(failure, was_signed_in).into());
                    }
                }
                mpv::Event::Idle => {
                    if (self.state.watching.is_none() || self.playback_deferred)
                        && let Some(surface) = &self.surface
                    {
                        surface.release_renderer();
                    }
                }
                mpv::Event::Finished => {
                    self.clear_sponsor_mute();
                    if let Some(video) = &self.state.watching {
                        self.state.library.mark_finished(&video.id);
                        self.save_library();
                    }
                    if self
                        .state
                        .cast
                        .allows_local_autoplay(self.local_playback_generation)
                        && (self.state.settings.autoplay || !self.state.queue.is_empty())
                        && !self.await_playlist_page(PlaylistAdvance::Autoplay)
                    {
                        self.start_autoplay();
                    }
                }
            }
        }
        // Immediate file-load errors and probe timeouts have no Failed event.
        if on_tv && self.state.player_error.take().is_some() {
            self.cast_local_skipped = true;
        }
        if let Some(player) = &self.player {
            let playing = player.is_playing() && self.state.player_error.is_none();
            if self.playback_report.advance(
                self.backend.session_epoch(),
                self.state.signed_in(),
                self.state.settings.history_sync,
                playing,
                elapsed,
            ) && let Some(video) = &self.state.watching
            {
                self.backend.send(Command::MarkWatched {
                    id: video.id.clone(),
                    session: self.backend.session_epoch(),
                });
            }
        }
        if let Some(json) = json {
            // Kept from before a quality change until there is news.
            let loaded = ytdlp::ytdl_loaded(&json);
            self.state.resolutions = loaded.resolutions;
            let signed_in = self.player.as_ref().is_some_and(Mpv::is_signed_in);
            let same_video = loaded
                .video
                .as_ref()
                .zip(self.state.watching.as_ref())
                .is_some_and(|(details, watching)| details.id == watching.id);
            if let (Some(details), Some(watching)) = (loaded.video, self.state.watching.as_mut())
                && details.id == watching.id
            {
                watching.complete_from(&details);
                // Whether it is live now: a list may still call a finished
                // stream live.
                watching.live = details.live;
                let watching = watching.clone();
                self.state.video_tabs.update(&watching);
                self.state.library.update_video(&watching);
                self.recheck_topic_search_history();
                self.save_library();
                self.sync_started_video_speed();
            }
            if same_video && !signed_in && !self.state.watching_live() {
                self.active_streams = loaded.streams.map(|streams| CachedStreams {
                    streams,
                    quality: self.state.settings.quality,
                    audio_only: self.state.audio_only,
                });
            }
        }
    }
}
