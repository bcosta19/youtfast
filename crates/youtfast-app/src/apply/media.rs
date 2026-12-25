//! Actions on the video playing: pause, seek, volume, chapters, the mini player.

use crate::{Action, App, Instant, VOLUME_SAVE_AFTER, View, navigation, util, watch};

impl App {
    pub(super) fn toggle_transcript(&mut self) {
        self.state.transcript_open = !self.state.transcript_open;
        self.state.transcript_follow = true;
        if self.state.transcript_open {
            self.load_extras();
        }
    }

    pub(super) fn seek_chapter(&mut self, ctx: &egui::Context, forward: bool) {
        let position = self.effective_status().map(|status| status.position);
        if let (Some(position), Some(details)) = (position, self.state.details.ready())
            && let Some(seconds) = navigation::chapter_target(&details.chapters, position, forward)
        {
            self.apply(
                ctx,
                Action::SeekTo {
                    seconds,
                    exact: true,
                },
            );
        }
    }

    pub(super) fn toggle_mini_player(&mut self, ctx: &egui::Context) {
        if self.state.pip_open {
            self.close_pip(ctx, false);
        }
        if self.state.view == View::Watch {
            self.leave_watch(ctx);
        } else {
            self.return_to_watch();
        }
    }

    pub(super) fn set_playback_buffer(
        &mut self,
        buffer: youtfast_storage::settings::PlaybackBuffer,
    ) {
        self.state.settings.playback_buffer = buffer;
        if let Some(player) = &self.player {
            watch::apply_playback_buffer(player, buffer);
        }
        self.save_settings();
    }

    pub(super) fn toggle_pause(&mut self, ctx: &egui::Context) {
        if self.controls_watching_tv()
            && let Some(session) = self.state.cast.session.as_ref()
        {
            let control = if session.paused {
                youtfast_cast::Control::Play
            } else {
                youtfast_cast::Control::Pause
            };
            self.cast_control(ctx, control);
            return;
        }
        if let Some(paused) = self.player.as_ref().map(|player| player.status().paused) {
            // Unpausing shows the video: in the mini player, or back
            // on its page once that was closed.
            if paused {
                self.state.cast.resume_local_playback();
                self.show_playing();
            } else {
                self.remember_position();
            }
            self.with_player(|player| player.set_paused(!paused));
        }
    }

    pub(super) fn set_paused(&mut self, ctx: &egui::Context, paused: bool) {
        if self.controls_watching_tv() {
            let control = if paused {
                youtfast_cast::Control::Pause
            } else {
                youtfast_cast::Control::Play
            };
            self.cast_control(ctx, control);
            return;
        }
        if paused {
            self.remember_position();
        } else {
            self.state.cast.resume_local_playback();
            self.show_playing();
        }
        self.with_player(|player| player.set_paused(paused));
    }

    pub(super) fn seek_by(&mut self, ctx: &egui::Context, seconds: f64) {
        if self.controls_watching_tv() {
            if self.state.watching_live() {
                return;
            }
            self.show_osd(if seconds < 0.0 {
                format!("−{:.0} s", -seconds)
            } else {
                format!("+{seconds:.0} s")
            });
            let target = self
                .effective_status()
                .map_or(seconds, |status| status.position + seconds);
            let at = self.clamp_tv_seek(target);
            self.cast_control(ctx, youtfast_cast::Control::SeekBy(seconds.round() as i32));
            self.media.seeked(at);
            return;
        }
        self.show_osd(if seconds < 0.0 {
            format!("−{:.0} s", -seconds)
        } else {
            format!("+{seconds:.0} s")
        });
        self.with_player(|player| player.seek_by(seconds));
        let at = self
            .player
            .as_ref()
            .map_or(seconds, |player| player.status().position + seconds);
        self.media.seeked(at);
    }

    pub(super) fn set_volume(&mut self, ctx: &egui::Context, volume: f64) {
        if self.controls_watching_tv() {
            self.queue_tv_volume(ctx, volume);
            return;
        }
        self.state.settings.volume = volume;
        if let Some(status) = self.player.as_ref().map(|player| player.status())
            && self
                .state
                .prepare_manual_unmute(status.position, status.muted)
        {
            self.with_player(|player| player.set_muted(false));
        }
        self.with_player(|player| player.set_volume(volume));
        self.volume_changed = Some(Instant::now());
        ctx.request_repaint_after(VOLUME_SAVE_AFTER);
    }

    pub(super) fn copy_link_at_current_time(&mut self, ctx: &egui::Context) {
        if let (Some(video), Some(status)) = (&self.state.watching, self.effective_status()) {
            let position = status.position;
            let seconds = if position.is_finite() {
                position.max(0.0) as u64
            } else {
                0
            };
            let url = util::video_link(&video.id, Some(seconds));
            self.apply(ctx, Action::CopyLink(url));
        }
    }
}
