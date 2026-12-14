//! Actions on the settings: language, fonts, updates, device sync.

use crate::{Action, App, Command, DevicePlaylist, Page, theme};

impl App {
    pub(super) fn set_language(&mut self, ctx: &egui::Context, language: youtfast_i18n::Locale) {
        self.state.settings.language = language;
        self.state.osd = None;
        self.state.notice = None;
        if let Some(Page::Playlist { id, .. }) = &self.state.page
            && DevicePlaylist::is_local_id(id)
        {
            let id = id.clone();
            self.sync_local_playlist_page(&id);
        }
        self.save_settings();
        ctx.request_repaint();
    }

    pub(super) fn set_interface_font(&mut self, ctx: &egui::Context, choice: theme::InterfaceFont) {
        self.state.settings.interface_font = choice.clone();
        self.save_settings();
        // The search for other scripts' faces runs again; once the
        // first has finished it answers at once.
        let fonts = theme::SystemFonts::find(choice);
        self.fonts = (!fonts.install(ctx)).then_some(fonts);
        self.state.interface_font_missing = theme::face_missing();
        ctx.request_repaint();
    }

    pub(super) fn check_for_updates(&mut self) {
        if !matches!(
            self.state.update,
            youtfast_desktop::updater::UpdateState::Checking
                | youtfast_desktop::updater::UpdateState::Installing(_)
                | youtfast_desktop::updater::UpdateState::Installed { .. }
        ) {
            self.state.update = youtfast_desktop::updater::UpdateState::Checking;
            self.backend.send(Command::CheckForUpdates { manual: true });
        }
    }

    pub(super) fn install_update(&mut self, ctx: &egui::Context) {
        if let youtfast_desktop::updater::UpdateState::Available(release) =
            self.state.update.clone()
        {
            if release.can_self_update() {
                self.state.update =
                    youtfast_desktop::updater::UpdateState::Installing(release.clone());
                self.backend.send(Command::InstallUpdate {
                    release: Box::new(release),
                    auto: false,
                });
            } else {
                self.apply(ctx, Action::OpenUrl(release.html_url));
            }
        }
    }

    pub(super) fn set_update_notifications(&mut self, on: bool) {
        self.state.settings.update_notifications = on;
        self.save_settings();
        self.backend.send(Command::SetUpdateSchedule(
            self.state.settings.update_notifications || self.state.settings.auto_update,
        ));
        if on
            && matches!(
                self.state.update,
                youtfast_desktop::updater::UpdateState::Idle
            )
        {
            self.state.update = youtfast_desktop::updater::UpdateState::Checking;
            self.backend
                .send(Command::CheckForUpdates { manual: false });
        }
    }

    pub(super) fn set_auto_update(&mut self, on: bool) {
        self.state.settings.auto_update = on;
        self.save_settings();
        self.backend.send(Command::SetUpdateSchedule(
            self.state.settings.update_notifications || self.state.settings.auto_update,
        ));
        if on {
            if let youtfast_desktop::updater::UpdateState::Available(release) =
                self.state.update.clone()
                && youtfast_desktop::updater::should_auto_install(true, &release)
            {
                self.state.update =
                    youtfast_desktop::updater::UpdateState::Installing(release.clone());
                self.backend.send(Command::InstallUpdate {
                    release: Box::new(release),
                    auto: true,
                });
            } else if matches!(
                self.state.update,
                youtfast_desktop::updater::UpdateState::Idle
            ) {
                self.state.update = youtfast_desktop::updater::UpdateState::Checking;
                self.backend
                    .send(Command::CheckForUpdates { manual: false });
            }
        }
    }

    pub(super) fn copy_sync_key(&mut self, ctx: &egui::Context) {
        let key = self.state.settings.device_sync.pairing_key.trim();
        if !key.is_empty() {
            ctx.copy_text(key.to_owned());
            self.state.notice = Some("Pairing key copied".to_owned());
        }
    }
}

pub(super) fn report_interface_font(ctx: &egui::Context) {
    // fc-match runs off the interface thread; nothing is sent,
    // the browser opens at a form the user submits or closes.
    let ctx = ctx.clone();
    let _ = std::thread::Builder::new()
        .name("youtfast-font-report".into())
        .spawn(move || {
            let url = youtfast_appearance::font_report::Report::gather().issue_url();
            ctx.open_url(egui::OpenUrl::new_tab(url));
            ctx.request_repaint();
        });
}
