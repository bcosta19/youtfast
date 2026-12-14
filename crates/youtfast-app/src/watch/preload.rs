//! The warm pool: paused players kept loaded for inactive video tabs.

use super::{
    App, Duration, Mpv, Settings, SlotKind, VideoSurface, WARM_BUFFER_AHEAD, WARM_BUFFER_BACK,
    apply_playback_buffer, glow, mpv, player,
};

/// How long an untouched warm tab stays loaded before hibernating to COLD.
const WARM_IDLE_TTL_SECS: u64 = 300;

/// Inactive `(Mpv, VideoSurface)` pair owned by [`App::warm_pool`].
pub(crate) struct WarmSlot {
    pub(super) player: Mpv,
    pub(super) surface: Option<VideoSurface>,
    pub(super) playing_local: bool,
}

impl WarmSlot {
    /// Stops playback and marks the surface for idle GL/texture cleanup.
    pub(crate) fn stop(&mut self) {
        if let Some(surface) = &self.surface {
            surface.set_viewport(None);
            surface.forget();
        }
        if let Err(error) = self.player.set_background(true) {
            log::warn!("mpv: {error}");
        }
        if let Err(error) = self.player.stop() {
            log::warn!("mpv: {error}");
        }
    }

    /// Runs idle FBO and `vo_libmpv` texture teardown on the GL thread when stopped.
    pub(crate) fn release_if_idle(&self, ui: &egui::Ui) {
        if let Some(surface) = &self.surface {
            surface.release_if_idle(ui);
        }
    }

    /// Releases only the offscreen RGBA8 target while the paused player waits
    /// in the warm pool, keeping `RenderContext` ready for instant promotion.
    pub(crate) fn release_target(&self, ui: &egui::Ui) {
        if let Some(surface) = &self.surface {
            surface.release_target(ui);
        }
    }

    /// Destroys the OpenGL render context before dropping `Mpv` during `on_exit`.
    pub(crate) fn destroy(mut self, gl: Option<&glow::Context>) {
        if let (Some(surface), Some(gl)) = (self.surface.take(), gl) {
            surface.destroy(gl);
        }
        drop(self.player);
    }
}

pub(super) fn prepare_slot_for_warm(player: &mut Mpv, surface: Option<&VideoSurface>) {
    if let Some(surface) = surface {
        surface.set_viewport(None);
    }
    if let Err(error) = player.set_background(true) {
        log::warn!("mpv: {error}");
    }
    if let Err(error) = player.set_paused(true) {
        log::warn!("mpv: {error}");
    }
    if let Err(error) = player.set_buffer_limits(WARM_BUFFER_AHEAD, WARM_BUFFER_BACK) {
        log::warn!("mpv: {error}");
    }
}

impl App {
    pub(super) fn warm_clock_secs(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }

    /// Drains mpv events on every warm/idle slot and hibernates warm tabs that
    /// have stayed untouched past [`WARM_IDLE_TTL_SECS`].
    pub(super) fn poll_warm_pool(&mut self) {
        if self.backend.memory_pressure() && self.warm_pool.warm_len() > 0 {
            self.evict_all_warm_slots();
        }
        for (kind, slot) in self.warm_pool.slots_mut() {
            let events = slot.player.poll();
            if matches!(kind, SlotKind::Idle)
                && events.contains(&mpv::Event::Idle)
                && let Some(surface) = &slot.surface
            {
                surface.release_renderer();
            }
        }
        let now_secs = self.warm_clock_secs();
        let mut expired_any = false;
        self.warm_pool
            .expire_idle(now_secs, WARM_IDLE_TTL_SECS, |_id, slot| {
                slot.stop();
                expired_any = true;
            });
        if expired_any {
            self.backend.context().request_repaint();
        }
        if let Some(expiry) = self.warm_pool.next_expiry(WARM_IDLE_TTL_SECS) {
            let wait = expiry.saturating_sub(now_secs).max(1);
            self.backend
                .context()
                .request_repaint_after(Duration::from_secs(wait));
        }
    }

    /// Stops every warm slot and marks it idle so RAM and GPU textures are freed.
    pub(crate) fn evict_all_warm_slots(&mut self) {
        self.warm_pool.evict_all(|_id, slot| slot.stop());
    }

    /// Lazily spawns an additional `(Mpv, VideoSurface)` slot up to `K = 3`.
    pub(super) fn spawn_player_slot(&self) -> Result<(Mpv, Option<VideoSurface>), mpv::Error> {
        let ctx = self.backend.context();
        let player = new_warm_player(ctx, &self.state.settings, self.playback_browser.as_deref())?;
        let surface = self.gl_proc_address.clone().map(|get_proc_address| {
            VideoSurface::new(
                player.handle(),
                get_proc_address,
                self.native_display,
                ctx.clone(),
            )
        });
        Ok((player, surface))
    }
}

pub(super) fn new_warm_player(
    ctx: &egui::Context,
    settings: &Settings,
    browser: Option<&str>,
) -> Result<Mpv, mpv::Error> {
    let mut player = Mpv::new(
        ctx,
        settings.quality.limit(),
        settings.volume,
        player::caption_languages(settings),
    )?;
    apply_playback_buffer(&player, settings.playback_buffer);
    player.set_cookies_from_browser(browser.map(str::to_owned));
    Ok(player)
}
