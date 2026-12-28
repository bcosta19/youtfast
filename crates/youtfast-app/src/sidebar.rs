//! Which buttons the sidebar shows, for the views and the application alike.

use youtfast_core::model::View;
use youtfast_storage::settings::SidebarButton;

use super::State;

impl State {
    /// The buttons the sidebar draws, in the order the user chose (the number
    /// keys' order too): hidden ones are left out, and Liked videos needs a
    /// signed-in account whatever the setting says. The stored list is already
    /// sanitized (on load, by default and by `SetSidebar`).
    pub fn sidebar_buttons(&self) -> impl Iterator<Item = SidebarButton> + '_ {
        self.settings
            .sidebar
            .iter()
            .filter(|entry| entry.visible)
            .map(|entry| entry.button)
            .filter(|button| match button {
                SidebarButton::Liked => self.signed_in(),
                SidebarButton::Downloads => self.settings.downloads.enabled,
                _ => true,
            })
    }

    /// The views of [`Self::sidebar_buttons`], for the number keys.
    pub fn sidebar_views(&self) -> impl Iterator<Item = View> + '_ {
        self.sidebar_buttons().filter_map(button_view)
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
