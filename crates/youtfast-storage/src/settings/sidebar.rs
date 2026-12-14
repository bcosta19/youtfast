//! The sidebar's buttons, their order and visibility.

use serde::{Deserialize, Serialize};

use super::on;

/// A button of the sidebar. `Unknown` stands for a name a newer version
/// saved; [`sanitize_sidebar`] drops it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidebarButton {
    Home,
    Subscriptions,
    History,
    WatchLater,
    Downloads,
    Liked,
    Playlists,
    Notifications,
    Account,
    Settings,
    #[serde(other)]
    Unknown,
}

impl SidebarButton {
    /// Every button, in the default order.
    pub const ALL: [Self; 10] = [
        Self::Home,
        Self::Subscriptions,
        Self::History,
        Self::WatchLater,
        Self::Downloads,
        Self::Liked,
        Self::Playlists,
        Self::Notifications,
        Self::Account,
        Self::Settings,
    ];

    /// Account and Settings stay shown: hiding Settings would leave no way
    /// back to this list.
    pub fn can_hide(self) -> bool {
        !matches!(self, Self::Account | Self::Settings)
    }
}

/// One sidebar button and whether it is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidebarEntry {
    pub button: SidebarButton,
    #[serde(default = "on")]
    pub visible: bool,
}

/// All buttons, shown, in the default order.
pub fn default_sidebar() -> Vec<SidebarEntry> {
    SidebarButton::ALL
        .into_iter()
        .map(|button| SidebarEntry {
            button,
            visible: true,
        })
        .collect()
}

/// Makes a saved list usable: unknown buttons and repeats are dropped (the
/// first stays), buttons it lacks are appended shown in the default order,
/// and Account and Settings are shown.
pub fn sanitize_sidebar(entries: Vec<SidebarEntry>) -> Vec<SidebarEntry> {
    let mut clean: Vec<SidebarEntry> = Vec::with_capacity(SidebarButton::ALL.len());
    for entry in entries {
        if entry.button != SidebarButton::Unknown && !clean.iter().any(|e| e.button == entry.button)
        {
            clean.push(entry);
        }
    }
    for button in SidebarButton::ALL {
        if !clean.iter().any(|e| e.button == button) {
            clean.push(SidebarEntry {
                button,
                visible: true,
            });
        }
    }
    for entry in &mut clean {
        entry.visible |= !entry.button.can_hide();
    }
    clean
}

/// Reads the list entry by entry: a malformed entry is skipped instead of
/// failing the whole settings file.
pub(super) fn read_sidebar<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<SidebarEntry>, D::Error> {
    let serde_json::Value::Array(values) = serde_json::Value::deserialize(deserializer)? else {
        return Ok(Vec::new());
    };
    Ok(sanitize_sidebar(
        values
            .into_iter()
            .filter_map(|value| serde_json::from_value(value).ok())
            .collect(),
    ))
}
