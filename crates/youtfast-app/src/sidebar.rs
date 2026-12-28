//! Which buttons the sidebar shows, for the views and the application alike.

use youtfast_core::model::View;
use youtfast_storage::settings::SidebarButton;

use super::{AccountState, State};

impl State {
    /// The buttons the sidebar draws, in the order the user chose (the number
    /// keys' order too): hidden ones are left out, and Liked videos needs a
    /// signed-in account whatever the setting says. The stored list is already
    /// sanitized (on load, by default and by `SetSidebar`).
    pub fn sidebar_buttons(&self) -> impl Iterator<Item = SidebarButton> + '_ {
        self.buttons_for(self.signed_in())
    }

    fn buttons_for(&self, account: bool) -> impl Iterator<Item = SidebarButton> + '_ {
        self.settings
            .sidebar
            .iter()
            .filter(|entry| entry.visible)
            .map(|entry| entry.button)
            .filter(move |button| match button {
                SidebarButton::Liked => account,
                SidebarButton::Downloads => self.settings.downloads.enabled,
                _ => true,
            })
    }

    /// The views of [`Self::sidebar_buttons`], for the number keys.
    pub fn sidebar_views(&self) -> impl Iterator<Item = View> + '_ {
        self.sidebar_buttons().filter_map(button_view)
    }

    /// The view to start on: Home, or the sidebar's first button when the
    /// user chose so. A session still being restored counts as signed in, so
    /// Liked videos can come first; if it fails, signing out leaves that page.
    pub(crate) fn start_view(&self) -> View {
        if !self.settings.start_on_first_button {
            return View::Home;
        }
        let account = self.signed_in() || self.account == AccountState::SigningIn;
        self.buttons_for(account)
            .find_map(button_view)
            .unwrap_or_default()
    }
}

/// The view a sidebar button opens.
fn button_view(button: SidebarButton) -> Option<View> {
    match button {
        SidebarButton::Home => Some(View::Home),
        SidebarButton::Subscriptions => Some(View::Subscriptions),
        SidebarButton::History => Some(View::History),
        SidebarButton::WatchLater => Some(View::WatchLater),
        SidebarButton::Downloads => Some(View::Downloads),
        SidebarButton::Liked => Some(View::Liked),
        SidebarButton::Playlists => Some(View::Playlists),
        SidebarButton::Notifications => Some(View::Notifications),
        SidebarButton::Account => Some(View::Account),
        SidebarButton::Settings => Some(View::Settings),
        SidebarButton::Unknown => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use youtfast_storage::settings::{SidebarEntry, sanitize_sidebar};

    /// A state whose sidebar starts with these buttons, each shown or hidden.
    fn starting_with(first: &[(SidebarButton, bool)]) -> State {
        let mut state = State::default();
        state.settings.start_on_first_button = true;
        state.settings.sidebar = sanitize_sidebar(
            first
                .iter()
                .map(|&(button, visible)| SidebarEntry { button, visible })
                .collect(),
        );
        state
    }

    #[test]
    fn the_app_starts_on_home_unless_told_to_follow_the_sidebar() {
        let mut state = starting_with(&[(SidebarButton::Subscriptions, true)]);
        assert_eq!(state.start_view(), View::Subscriptions);
        state.settings.start_on_first_button = false;
        assert_eq!(state.start_view(), View::Home);
        assert_eq!(starting_with(&[]).start_view(), View::Home);
    }

    #[test]
    fn the_start_view_skips_buttons_the_sidebar_does_not_show() {
        let mut state = starting_with(&[
            (SidebarButton::Home, false),
            (SidebarButton::Downloads, true),
            (SidebarButton::History, true),
        ]);
        state.settings.downloads.enabled = false;
        assert_eq!(state.start_view(), View::History);
        state.settings.downloads.enabled = true;
        assert_eq!(state.start_view(), View::Downloads);

        let hidden = SidebarButton::ALL.map(|button| (button, false));
        assert_eq!(starting_with(&hidden).start_view(), View::Account);
    }

    #[test]
    fn liked_videos_can_be_the_start_view_while_the_session_is_restored() {
        let mut state = starting_with(&[
            (SidebarButton::Liked, true),
            (SidebarButton::Playlists, true),
        ]);
        assert_eq!(state.start_view(), View::Playlists);
        state.account = AccountState::SigningIn;
        assert_eq!(state.start_view(), View::Liked);
        // The sidebar itself still waits for the account.
        assert_eq!(state.sidebar_views().next(), Some(View::Playlists));
    }
}
