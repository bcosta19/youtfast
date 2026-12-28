//! Starting the application, and saving what it keeps.

use std::sync::Arc;

use anyhow::Context as _;
#[cfg(not(target_os = "macos"))]
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};

#[cfg(not(target_os = "macos"))]
use super::NativeDisplay;
use super::{
    AccountState, Action, App, Backend, Command, Dirs, Downloads, HashMap, Instant, Library, Mpv,
    Quality, Settings, State, VideoSurface, View, Views, WarmPool, device_sync, history_sync,
    images, instance, loading, mpv, now_playing, player, theme, themes, util, watch,
};

/// Where the chosen quality was kept in eframe's storage before the
/// settings file; read once to bring it over.
const QUALITY_KEY: &str = "quality";

/// How many watch pages' details are kept: some 15 to 30 KB each.
pub(crate) const DETAILS_KEPT: usize = 50;
/// How many videos' ratings are kept (see [`RATING_FRESH`]).
pub(crate) const RATINGS_KEPT: usize = 200;

impl App {
    /// `open` is the command line's link or search, if any.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        open: Option<String>,
        guard: std::sync::Arc<instance::Guard>,
        fonts: theme::SystemFonts,
        views: Views,
    ) -> anyhow::Result<Self> {
        let ctx = &cc.egui_ctx;
        guard.set_context(ctx);
        clear_startup_fullscreen_command(ctx);
        let fonts = (!fonts.install(ctx)).then_some(fonts);
        egui_extras::install_image_loaders(ctx);
        images::install_static_loader(ctx);
        images::install_animation_loader(ctx);
        youtfast_appearance::icon_loader::install(ctx);
        youtfast_appearance::coverage::install_colour_emoji(ctx);
        let dirs = Dirs::new().context("could not make the data folders")?;
        images::init(dirs.cache.join("thumbnails"));
        let backend = Backend::start(ctx.clone(), dirs.clone(), mpv::memory_pressure)
            .context("could not start the backend")?;

        let mut settings =
            Settings::load(&dirs.settings()).context("could not safely load the settings")?;
        settings.device_sync = settings.device_sync.clone().sanitized();
        settings.recommendations = settings.recommendations.clone().sanitized();
        // The quality eframe's storage kept before the settings file
        // existed moves over once.
        if !dirs.settings().exists()
            && let Some(quality) = cc
                .storage
                .and_then(|storage| eframe::get_value::<Quality>(storage, QUALITY_KEY))
        {
            settings.quality = quality;
        }
        let mut custom_themes = theme::Catalog::default();
        theme::enable_desktop_themes(&mut custom_themes);
        let theme_ctx = ctx.clone();
        let wake_ctx = ctx.clone();
        custom_themes.start(
            dirs.config.join("themes"),
            themes::selected_theme(&settings),
            move || wake_ctx.request_repaint(),
        );
        let palette = settings.palette();
        let applied_style = settings.interface_style;
        theme::apply_style(ctx, &palette, applied_style);
        let mut state = State {
            library: Library::load(&dirs.library()).context("could not safely load the library")?,
            downloads: Downloads::load(&dirs.downloads())
                .context("could not safely load the downloads")?,
            themes_dir: dirs.config.join("themes").display().to_string(),
            palette,
            applied_interface_style: applied_style,
            sync_port_draft: settings.device_sync.port.to_string(),
            settings,
            browser: "chromium".to_owned(),
            browser_profiles: Vec::new(),
            browsers: Vec::new(),
            ..State::default()
        };
        restore_open_tabs(&mut state);
        state.cast.sync_linked_tvs(&state.settings.linked_tvs);
        state.refresh_sync_addresses();
        #[cfg(not(target_os = "macos"))]
        let gl_proc_address = cc.get_proc_address.clone();
        #[cfg(not(target_os = "macos"))]
        let native_display = native_display(cc);
        #[cfg(target_os = "macos")]
        let wgpu_target_format = cc
            .wgpu_render_state
            .as_ref()
            .map(|state| state.target_format);
        let mut app = Self {
            state,
            backend,
            dirs,
            player: None,
            warm_pool: WarmPool::new(watch::MAX_WARM_SLOTS),
            playback_browser: None,
            started_at: Instant::now(),
            #[cfg(not(target_os = "macos"))]
            gl_proc_address,
            #[cfg(not(target_os = "macos"))]
            native_display,
            #[cfg(target_os = "macos")]
            wgpu_target_format,
            surface: None,
            generation: 0,
            cast_worker: None,
            cast_local_skipped: false,
            tv_volume_pending: None,
            local_playback_generation: 0,
            generations: HashMap::new(),
            topic_search: loading::ForYouTopicSearch::default(),
            for_you_refresh: loading::ForYouRefresh::default(),
            details_generation: 0,
            playing_generation: 0,
            playback_request: None,
            active_streams: None,
            direct_fallback: None,
            pending_local_playback: None,
            playback_deferred: false,
            bot_check: watch::BotCheckRecovery::default(),
            playback_report: history_sync::PlaybackReport::default(),
            playback_tick: Instant::now(),
            buffer_policy: Default::default(),
            details_cache: util::Recent::new(DETAILS_KEPT),
            ratings: util::Recent::new(RATINGS_KEPT),
            more_comments_token: None,
            library_revision: std::cell::Cell::new(0),
            open_channel: None,
            shelf_asked: false,
            back: Vec::new(),
            forward: Vec::new(),
            custom_themes,
            theme_ctx,
            theme_transition: fastframe_theme::Transition::default(),
            cursor_key: (View::default(), 0),
            volume_changed: None,
            suggested: String::new(),
            query_changed: None,
            captions_pending: false,
            speed_manual: false,
            applied_speed_live: false,
            speed_channel_applied: false,
            remote: guard.commands(),
            media: now_playing::MediaControls::start(ctx),
            fonts,
            _instance: guard,
            pending_update: None,
            relaunch_after_exit: false,
            update_dispatched: false,
            sync_dirty_since: None,
            device_sync_generation: 0,
            views,
        };
        let open = open.filter(|text| !text.trim().is_empty());
        // Start session restoration or the first view's load before libmpv
        // and secondary background services so network/cache work overlaps
        // with player initialization.
        if let Some(active) = app.state.library.active_account
            && let Some(account) = app.state.library.account(active).cloned()
        {
            app.state.account = AccountState::SigningIn;
            app.backend.send(Command::Switch(account));
        }
        if open.is_none() {
            app.enter_view(app.state.start_view());
        }
        app.init_player(ctx);
        if app.state.settings.device_sync.enabled {
            app.backend.send(Command::SyncLibrarySnapshot(Box::new(
                app.state.library.clone(),
            )));
        }
        app.configure_device_sync();
        if app.state.settings.device_sync.enabled {
            app.sync_devices_now(false);
        }
        app.backend.send(Command::LoadBrowserProfiles);
        app.set_alerts_timer();
        app.refresh_theme_list();
        if let (Some(version), Some(changelog)) = (
            &app.state.settings.last_updated_version,
            &app.state.settings.last_updated_changelog,
        ) && !changelog.is_empty()
            && youtfast_desktop::updater::Version::parse(version)
                >= youtfast_desktop::updater::Version::parse(
                    youtfast_desktop::updater::CURRENT_VERSION,
                )
        {
            app.state.full_changelog_open = true;
        }
        let schedule_updates =
            app.state.settings.update_notifications || app.state.settings.auto_update;
        app.backend
            .send(Command::SetUpdateSchedule(schedule_updates));
        if schedule_updates {
            app.state.update = youtfast_desktop::updater::UpdateState::Checking;
            app.backend.send(Command::CheckForUpdates { manual: false });
        }
        app.startup_downloads();
        if let Some(open) = open {
            app.state.query = open.clone();
            app.apply(ctx, Action::Search(open));
        }
        Ok(app)
    }

    pub(crate) fn create_surface(
        &self,
        handle: Arc<mpv::Handle>,
        ctx: &egui::Context,
    ) -> Option<VideoSurface> {
        #[cfg(not(target_os = "macos"))]
        {
            self.gl_proc_address.clone().map(|get_proc_address| {
                VideoSurface::new(handle, get_proc_address, self.native_display, ctx.clone())
            })
        }
        #[cfg(target_os = "macos")]
        {
            self.wgpu_target_format
                .map(|target_format| VideoSurface::new(handle, target_format, ctx.clone()))
        }
    }

    fn init_player(&mut self, ctx: &egui::Context) {
        match Mpv::new(
            ctx,
            self.state.settings.quality.limit(),
            self.state.settings.volume,
            player::caption_languages(&self.state.settings),
        ) {
            Ok(player) => {
                watch::apply_playback_buffer(&player, self.state.settings.playback_buffer);
                let surface = self.create_surface(player.handle(), ctx);
                if surface.is_none() {
                    #[cfg(not(target_os = "macos"))]
                    let message = "This window has no OpenGL context for video";
                    #[cfg(target_os = "macos")]
                    let message = "This window has no Metal context for video";
                    self.state.player_error = Some(message.into());
                }
                self.player = Some(player);
                self.surface = surface;
            }
            Err(error) => {
                log::error!("could not start mpv: {error}");
                self.state.player_error = Some(format!("Could not start mpv ({error})"));
            }
        }
    }

    /// Saves the library locally through the backend's `SaveGate` without
    /// marking device-sync dirty (used for device-only state like `open_tabs`).
    pub(crate) fn save_local_library(&self) {
        self.backend
            .send(Command::SaveLibrary(Box::new(self.state.library.clone())));
    }

    /// Mirrors open video tabs into the device-local library; returns `true`
    /// when the persisted list changed.
    pub(crate) fn sync_open_tabs(&mut self) -> bool {
        let limit = youtfast_storage::library::OPEN_TABS_LIMIT;
        if self
            .state
            .video_tabs
            .videos()
            .take(limit)
            .eq(self.state.library.open_tabs().iter())
        {
            return false;
        }
        let tabs: Vec<_> = self
            .state
            .video_tabs
            .videos()
            .take(limit)
            .cloned()
            .collect();
        self.state.library.set_open_tabs(tabs)
    }

    pub(crate) fn save_library(&mut self) {
        self.library_revision.set(self.library_revision.get() + 1);
        self.backend
            .send(Command::SaveLibrary(Box::new(self.state.library.clone())));
        if self.state.settings.device_sync.enabled {
            self.sync_dirty_since = Some(Instant::now());
            self.backend
                .context()
                .request_repaint_after(device_sync::SYNC_DEBOUNCE);
        }
    }

    pub(crate) fn save_settings(&self) {
        self.backend
            .send(Command::SaveSettings(Box::new(self.state.settings.clone())));
    }
}

/// Clears any persisted fullscreen that eframe's `apply_window_settings`
/// restores after `window_builder` runs, without touching user fullscreen later.
fn clear_startup_fullscreen_command(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
}

/// Reopens remembered tabs in the background without selecting or playing any.
fn restore_open_tabs(state: &mut State) {
    for video in state.library.open_tabs() {
        state.video_tabs.add(video.clone());
    }
}

/// The display mpv needs to share hardware-decoded frames with OpenGL.
#[cfg(not(target_os = "macos"))]
fn native_display(cc: &eframe::CreationContext<'_>) -> NativeDisplay {
    match cc.display_handle().map(|handle| handle.as_raw()) {
        Ok(RawDisplayHandle::Wayland(handle)) => NativeDisplay::Wayland(handle.display.as_ptr()),
        Ok(RawDisplayHandle::Xlib(handle)) => {
            handle.display.map_or(NativeDisplay::None, |display| {
                NativeDisplay::X11(display.as_ptr())
            })
        }
        _ => NativeDisplay::None,
    }
}

#[cfg(test)]
mod tests {
    use super::{State, clear_startup_fullscreen_command, restore_open_tabs};
    use youtfast_core::model::Video;

    #[test]
    fn startup_queues_exit_fullscreen_command_on_root_viewport() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            clear_startup_fullscreen_command(ui.ctx());
        });
        output.textures_delta.clear();
        let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
        assert!(
            commands.contains(&egui::ViewportCommand::Fullscreen(false)),
            "expected Fullscreen(false), got {commands:?}"
        );
    }

    #[test]
    fn restore_open_tabs_reopens_in_background_without_selecting() {
        let mut state = State::default();
        state
            .library
            .set_open_tabs(vec![Video::from_id("a".into()), Video::from_id("b".into())]);
        restore_open_tabs(&mut state);
        let ids: Vec<&str> = state
            .video_tabs
            .videos()
            .map(|video| video.id.as_str())
            .collect();
        assert_eq!(ids, vec!["a", "b"]);
        assert_eq!(state.video_tabs.active(), None);
    }
}
