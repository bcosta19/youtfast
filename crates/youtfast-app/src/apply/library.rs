//! Actions on what this computer keeps: device playlists, imports and exports.

use crate::{App, Command, Page, Video};

impl App {
    pub(super) fn create_playlist(&mut self, name: String) {
        if self.state.library.create_playlist(&name).is_some() {
            self.save_library();
        } else if !self.state.library.can_create_playlist() {
            self.state.notice = Some("No more device playlists can be created".into());
        }
    }

    pub(super) fn create_playlist_with_video(&mut self, name: String, video: Video) {
        if let Some(id) = self.state.library.create_playlist(&name) {
            self.state.library.add_to_playlist(&id, video);
            self.save_library();
            if matches!(&self.state.page, Some(Page::Playlist { id: open_id, .. }) if open_id == &id)
            {
                self.sync_local_playlist_page(&id);
            }
        } else if !self.state.library.can_create_playlist() {
            self.state.notice = Some("No more device playlists can be created".into());
        }
    }

    pub(super) fn rename_playlist(&mut self, id: String, name: String) {
        if self.state.library.rename_playlist(&id, &name) {
            self.save_library();
            if matches!(&self.state.page, Some(Page::Playlist { id: open_id, .. }) if open_id == &id)
            {
                self.sync_local_playlist_page(&id);
            }
        }
    }

    pub(super) fn delete_playlist(&mut self, id: String) {
        if self.state.library.delete_playlist(&id) {
            self.save_library();
            if matches!(&self.state.page, Some(Page::Playlist { id: open_id, .. }) if open_id == &id)
            {
                self.state.selection.clear();
                self.sync_local_playlist_page(&id);
            }
        }
    }

    pub(super) fn remove_playlist_video(&mut self, playlist: String, video_id: String) {
        if self
            .state
            .library
            .remove_from_playlist(&playlist, &video_id)
        {
            self.save_library();
            if matches!(&self.state.page, Some(Page::Playlist { id: open_id, .. }) if open_id == &playlist)
            {
                self.state.selection.clear();
                self.sync_local_playlist_page(&playlist);
            }
        }
    }

    pub(super) fn move_playlist_video(&mut self, playlist: String, from: usize, to: usize) {
        if self.state.library.move_playlist_video(&playlist, from, to) {
            self.save_library();
            if matches!(&self.state.page, Some(Page::Playlist { id: open_id, .. }) if open_id == &playlist)
            {
                self.state.selection.clear();
                self.sync_local_playlist_page(&playlist);
            }
        }
    }

    pub(super) fn import_takeout(&self) {
        let revision = self.library_revision.get();
        let picked = rfd::AsyncFileDialog::new()
            .set_title(youtfast_i18n::gettext(
                self.state.settings.language,
                "Import from Google Takeout",
            ))
            .add_filter(
                youtfast_i18n::gettext(
                    self.state.settings.language,
                    "Takeout subscriptions or history",
                ),
                &["csv", "json"],
            )
            .pick_file();
        self.backend.send(Command::ImportTakeout {
            picked: Box::pin(picked),
            revision,
        });
    }

    pub(super) fn export_library(&self) {
        let picked = rfd::AsyncFileDialog::new()
            .set_title(youtfast_i18n::gettext(
                self.state.settings.language,
                "Export library",
            ))
            .set_file_name("youtfast-library.json")
            .add_filter(
                youtfast_i18n::gettext(self.state.settings.language, "YouTFast library backup"),
                &["json"],
            )
            .save_file();
        self.backend.send(Command::ExportLibrary(
            Box::pin(picked),
            Box::new(self.state.library.clone()),
        ));
    }

    pub(super) fn export_opml(&self) {
        let picked = rfd::AsyncFileDialog::new()
            .set_title(youtfast_i18n::gettext(
                self.state.settings.language,
                "Export subscriptions",
            ))
            .set_file_name("youtfast-subscriptions.opml")
            .add_filter(
                youtfast_i18n::gettext(self.state.settings.language, "OPML subscriptions"),
                &["opml", "xml"],
            )
            .save_file();
        self.backend.send(Command::ExportOpml(
            Box::pin(picked),
            self.state.library.subscriptions().to_vec(),
        ));
    }

    pub(super) fn import_backup(&self) {
        let revision = self.library_revision.get();
        let picked = rfd::AsyncFileDialog::new()
            .set_title(youtfast_i18n::gettext(
                self.state.settings.language,
                "Import backup",
            ))
            .add_filter(
                youtfast_i18n::gettext(self.state.settings.language, "YouTFast library backup"),
                &["json"],
            )
            .pick_file();
        self.backend.send(Command::ImportBackup {
            picked: Box::pin(picked),
            revision,
        });
    }
}
