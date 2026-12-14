//! History sync, device sync and the new-upload check interval.

use serde::{Deserialize, Serialize};

use super::truncate_chars;

/// How signed-in history relates to this device's history.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistorySync {
    /// Keep the account and device lists separate, without reporting plays.
    #[default]
    Separate,
    /// Combine the lists only in YouTFast.
    Merged,
    /// Combine the lists and report started playback to the active account.
    SendToYoutube,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceSync {
    pub enabled: bool,
    pub port: u16,
    pub peer_address: String,
    pub pairing_key: String,
    pub every_minutes: u32,
}

impl std::fmt::Debug for DeviceSync {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceSync")
            .field("enabled", &self.enabled)
            .field("port", &self.port)
            .field("every_minutes", &self.every_minutes)
            .finish_non_exhaustive()
    }
}

impl Default for DeviceSync {
    fn default() -> Self {
        Self {
            enabled: false,
            port: crate::sync::DEFAULT_SYNC_PORT,
            peer_address: String::new(),
            pairing_key: String::new(),
            every_minutes: 15,
        }
    }
}

impl DeviceSync {
    pub fn sanitized(mut self) -> Self {
        if self.port < crate::sync::MIN_SYNC_PORT {
            self.port = crate::sync::DEFAULT_SYNC_PORT;
        }
        self.peer_address = truncate_chars(
            self.peer_address.trim(),
            crate::sync::MAX_PEER_ADDRESS_CHARS,
        )
        .to_owned();
        self.pairing_key =
            truncate_chars(self.pairing_key.trim(), crate::sync::MAX_PAIRING_KEY_CHARS).to_owned();
        self.every_minutes = clamp_alerts_every(self.every_minutes);
        self
    }
}

pub(super) fn default_alerts_every() -> u32 {
    15
}

/// The allowed check intervals; any other value clamps to the nearest.
pub fn clamp_alerts_every(minutes: u32) -> u32 {
    const CHOICES: [u32; 4] = [5, 15, 30, 60];
    CHOICES
        .iter()
        .min_by_key(|choice| (choice.abs_diff(minutes), std::cmp::Reverse(**choice)))
        .copied()
        .unwrap_or(15)
}
