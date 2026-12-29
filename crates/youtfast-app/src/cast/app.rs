//! App-level Cast integration: status projection, worker dispatch and recovery.

use std::borrow::Cow;
use std::time::{Duration, Instant};

use youtfast_cast::{Action, Control, Error, Protocol, Request, Worker};
use youtfast_core::model::Video;
use youtfast_mpv as mpv;

use super::{Outcome, Restore, TV_VOLUME_DEBOUNCE};

/// Returns the TV's live status while casting the watched video, or mpv's
/// status without allocating when playing locally.
pub(crate) fn effective_status<'a>(
    state: &crate::State,
    player: Option<&'a mpv::Mpv>,
    cast_local_skipped: bool,
) -> Option<Cow<'a, mpv::Status>> {
    if let (Some(video), Some(session)) = (&state.watching, &state.cast.session)
        && session.confirmed
        && session.video.id == video.id
        && !state.cast.is_tearing_down()
    {
        let duration = video
            .duration
            .or_else(|| {
                (!cast_local_skipped)
                    .then_some(player)
                    .flatten()
                    .map(|player| player.status().duration)
                    .filter(|d| *d > 0.0)
            })
            .unwrap_or(0.0);
        let position = session.estimated_position(Instant::now(), duration);
        return Some(Cow::Owned(mpv::Status {
            position,
            duration,
            paused: session.paused,
            idle: false,
            seekable: !video.live && duration > 0.0,
            volume: session.volume.unwrap_or(state.settings.volume),
            muted: session.muted.unwrap_or(false),
            buffering: state.cast.busy(),
            speed: 1.0,
            ..mpv::Status::default()
        }));
    }
    if cast_local_skipped {
        return None;
    }
    player.map(|player| Cow::Borrowed(player.status()))
}

impl crate::App {
    pub(crate) fn effective_status(&self) -> Option<Cow<'_, mpv::Status>> {
        effective_status(&self.state, self.player.as_ref(), self.cast_local_skipped)
    }

    pub(crate) fn controls_watching_tv(&self) -> bool {
        self.state
            .cast
            .controls_watching(self.state.watching.as_ref().map(|v| v.id.as_str()))
    }

    pub(crate) fn clamp_tv_seek(&self, seconds: f64) -> f64 {
        let clamped = if seconds.is_finite() {
            seconds.max(0.0)
        } else {
            0.0
        };
        let duration = self
            .effective_status()
            .map(|status| status.duration)
            .filter(|duration| duration.is_finite() && *duration > 0.0);
        match duration {
            Some(duration) => clamped.min(duration),
            None => clamped,
        }
    }

    pub(crate) fn send_cast_request(&mut self, ctx: &egui::Context, request: Request) {
        if self.cast_worker.is_none() {
            match Worker::start(ctx.clone(), self.backend.youtube_gate().clone()) {
                Ok(worker) => self.cast_worker = Some(worker),
                Err(error) => {
                    let outcome = self.state.cast.failed_to_send(error);
                    self.handle_cast_outcome(outcome);
                    return;
                }
            }
        }
        if let Err(error) = self.cast_worker.as_ref().unwrap().send(request) {
            let outcome = self.state.cast.failed_to_send(error);
            self.handle_cast_outcome(outcome);
        }
    }

    pub(crate) fn cast_action(&mut self, ctx: &egui::Context, action: Action) {
        if let Action::ForgetLinked(ref screen) = action {
            let active_match = self.state.cast.session.as_ref().is_some_and(|session| {
                matches!(&session.device.protocol, Protocol::Linked { screen: id } if id == screen)
            });
            if active_match {
                self.tv_volume_pending = None;
            }
            if self.state.settings.forget_linked_tv(screen) {
                self.save_settings();
            }
            self.state
                .cast
                .sync_linked_tvs(&self.state.settings.linked_tvs);
        }
        if matches!(action, Action::Disconnect | Action::Control(Control::Stop)) {
            self.tv_volume_pending = None;
        }
        let position = self
            .effective_status()
            .map_or(0.0, |status| status.position);
        let Some(request) = self.state.cast.prepare(
            action,
            self.state.watching.as_ref(),
            position,
            self.local_playback_generation,
        ) else {
            return;
        };
        self.send_cast_request(ctx, request);
    }

    pub(crate) fn cast_control(&mut self, ctx: &egui::Context, control: Control) {
        if let Some(request) = self.state.cast.forward_control(control) {
            self.send_cast_request(ctx, request);
        }
    }

    pub(crate) fn queue_tv_volume(&mut self, ctx: &egui::Context, volume: f64) {
        let clamped = volume.clamp(0.0, 100.0);
        if let Some(session) = self.state.cast.session.as_mut().filter(|s| s.confirmed) {
            session.volume = Some(clamped);
            session.muted = Some(false);
        }
        self.tv_volume_pending = Some((clamped.round() as u8, Instant::now()));
        ctx.request_repaint_after(TV_VOLUME_DEBOUNCE);
    }

    pub(crate) fn flush_tv_volume(&mut self, ctx: &egui::Context) {
        if let Some((volume, _)) = self.tv_volume_pending.take() {
            self.cast_control(ctx, Control::SetVolume(volume));
        }
    }

    pub(crate) fn open_video_on_tv(
        &mut self,
        ctx: Option<&egui::Context>,
        video: &Video,
        position: f64,
    ) {
        self.tv_volume_pending = None;
        if let Some(request) =
            self.state
                .cast
                .open_on_connected_tv(video, position, self.local_playback_generation)
        {
            if let Some(ctx) = ctx {
                self.send_cast_request(ctx, request);
            } else if let Some(worker) = &self.cast_worker {
                if let Err(error) = worker.send(request) {
                    let outcome = self.state.cast.failed_to_send(error);
                    self.handle_cast_outcome(outcome);
                }
            } else {
                let outcome = self.state.cast.failed_to_send(Error::Unavailable);
                self.handle_cast_outcome(outcome);
            }
        }
    }

    fn handle_cast_outcome(&mut self, outcome: Outcome) {
        if !outcome.linked.is_empty() {
            let mut changed = false;
            for (screen, name) in outcome.linked {
                changed |= self.state.settings.remember_linked_tv(screen, name);
            }
            self.state
                .cast
                .sync_linked_tvs(&self.state.settings.linked_tvs);
            if changed {
                self.save_settings();
            }
        }
        if let Some((id, generation)) = outcome.start_failed
            && generation == self.local_playback_generation
            && self.cast_local_skipped
            && let Some(video) = self
                .state
                .watching
                .as_ref()
                .filter(|video| video.id == id)
                .cloned()
        {
            self.cast_local_skipped = false;
            let start = (!video.live)
                .then(|| self.state.resume_position(&video.id))
                .flatten();
            self.load_watching_local_paused(&video, start);
        }
        if let Some((id, _)) = &outcome.handoff
            && self.state.settings.sponsorblock
        {
            if self
                .state
                .watching
                .as_ref()
                .is_some_and(|video| video.id == *id)
            {
                self.state.cast.receive_segments(id, &self.state.segments);
            }
            self.backend
                .send(youtfast_backend::Command::LoadSegments(id.clone()));
        }
        if let Some((id, generation)) = outcome.handoff
            && self
                .state
                .accept_cast_handoff(&id, generation, self.local_playback_generation)
            && !self.cast_local_skipped
            && let Some(player) = &self.player
        {
            if player.set_paused(true).is_err() {
                self.state.notice =
                    Some("The TV is playing, but local playback could not be paused.".into());
            }
            // A failure can arrive in the same frame, before the TV confirms.
            if self.state.player_error.take().is_some() {
                self.cast_local_skipped = true;
            }
        }
        if let Some(restore) = outcome.restore {
            self.restore_tv_position(restore);
        } else if self.cast_local_skipped
            && self.state.cast.local_handoff == Some(self.local_playback_generation)
            && self.state.cast.session.is_none()
            && !self.state.cast.is_tearing_down()
            && let Some(video) = self.state.watching.as_ref().filter(|v| v.live).cloned()
        {
            // A live stream has no saved position or Restore message.
            self.cast_local_skipped = false;
            self.load_watching_local_paused(&video, None);
        }
    }

    fn restore_tv_position(&mut self, restore: Restore) {
        if !restore.position.is_finite() || restore.position < 0.0 {
            return;
        }
        let matches_generation = restore
            .generation
            .is_none_or(|generation| generation == self.local_playback_generation);
        let matching_watch = matches_generation
            .then(|| {
                self.state
                    .watching
                    .as_ref()
                    .filter(|video| video.id == restore.video)
                    .cloned()
            })
            .flatten();
        if let Some(video) = &matching_watch {
            if video.live {
                return;
            }
            let duration = video
                .duration
                .or_else(|| {
                    (!self.cast_local_skipped)
                        .then_some(self.player.as_ref())
                        .flatten()
                        .map(|p| p.status().duration)
                        .filter(|d| *d > 0.0)
                })
                .unwrap_or(0.0);
            self.state
                .library
                .set_position(&restore.video, restore.position, duration);
            self.save_library();
            if self.cast_local_skipped {
                self.cast_local_skipped = false;
                self.load_watching_local_paused(video, Some(restore.position));
            } else if let Some(player) = &self.player {
                if player.status().seekable
                    && let Err(error) = player.seek_to(restore.position, true)
                {
                    log::warn!("mpv: {error}");
                }
                if let Err(error) = player.set_paused(true) {
                    log::warn!("mpv: {error}");
                }
            }
            self.media.seeked(restore.position);
        } else {
            self.state
                .library
                .set_position(&restore.video, restore.position, 0.0);
            self.save_library();
        }
    }

    pub(crate) fn poll_cast(&mut self, ctx: &egui::Context) {
        let replies: Vec<_> = self
            .cast_worker
            .iter()
            .flat_map(|worker| worker.poll())
            .collect();
        for reply in replies {
            let outcome = self.state.cast.finish(reply);
            self.handle_cast_outcome(outcome);
        }
        if let Some((volume, at)) = self.tv_volume_pending {
            if !self.controls_watching_tv() {
                self.tv_volume_pending = None;
            } else {
                let elapsed = at.elapsed();
                if elapsed >= TV_VOLUME_DEBOUNCE {
                    self.tv_volume_pending = None;
                    self.cast_control(ctx, Control::SetVolume(volume));
                } else {
                    ctx.request_repaint_after(TV_VOLUME_DEBOUNCE.saturating_sub(elapsed));
                }
            }
        }
        if let Some(request) = self.state.cast.take_queued() {
            self.send_cast_request(ctx, request);
        }
        let active_playing = self.state.cast.session.as_ref().is_some_and(|session| {
            session.confirmed
                && !session.paused
                && !session.video.live
                && !self.state.cast.is_tearing_down()
        });
        let sponsor_active = self.state.settings.sponsorblock
            && !self.state.cast.busy()
            && !self.state.cast.is_tearing_down()
            && self
                .state
                .cast
                .session
                .as_ref()
                .is_some_and(|session| session.confirmed && !session.video.live);
        if active_playing || sponsor_active {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        if let Some(request) = self.state.cast.sponsor_request(
            self.state.settings.sponsorblock,
            self.state.settings.sponsorblock_categories,
            Instant::now(),
        ) && let Some(worker) = &self.cast_worker
            && let Err(error) = worker.send(request)
        {
            self.state.cast.sponsor_pending = None;
            self.state.cast.error = Some(error);
        }
    }
}
