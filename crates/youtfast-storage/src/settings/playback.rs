//! Playback speeds (global and per channel) and mpv's buffer size.

use serde::{Deserialize, Serialize};

/// Maximum number of per-channel playback speeds remembered.
pub const MAX_CHANNEL_SPEEDS: usize = 500;
/// Minimum and maximum supported playback speeds.
pub const MIN_SPEED: f64 = 0.25;
pub const MAX_SPEED: f64 = 2.0;

pub(super) fn default_playback_speed() -> f64 {
    1.0
}

/// Clamps finite playback speeds to mpv's supported range; non-finite
/// values fall back to normal speed.
pub fn sanitize_speed(speed: f64) -> f64 {
    if speed.is_finite() {
        speed.clamp(MIN_SPEED, MAX_SPEED)
    } else {
        1.0
    }
}

/// A remembered playback speed for one channel, serialized in recency order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChannelSpeed {
    pub channel_id: String,
    pub speed: f64,
}

/// How much video mpv buffers in memory around the playback point.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackBuffer {
    /// Up to 60s ahead (refilling below 30s), capped at 150 MiB ahead and 50 MiB behind.
    #[default]
    Standard,
    /// Up to 30s ahead (refilling below 15s), capped at 50 MiB ahead and 20 MiB behind.
    Compact,
}

impl PlaybackBuffer {
    /// `demuxer-max-bytes` and `demuxer-max-back-bytes` for mpv.
    pub fn limits(self) -> (&'static str, &'static str) {
        match self {
            Self::Standard => ("150MiB", "50MiB"),
            Self::Compact => ("50MiB", "20MiB"),
        }
    }

    /// `(cache-secs, demuxer-hysteresis-secs)` for mpv.
    ///
    /// Bounds forward prefetch by time alongside [`Self::limits`] so ordinary
    /// bitrates do not immediately fill the byte cap, while hysteresis keeps
    /// refilling in bursts above a safe remaining-buffer floor.
    pub fn cache_window(self) -> (u32, u32) {
        match self {
            Self::Standard => (60, 30),
            Self::Compact => (30, 15),
        }
    }
}

pub(super) fn read_playback_speed<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<f64, D::Error> {
    let speed = f64::deserialize(deserializer)?;
    Ok(sanitize_speed(speed))
}

pub(super) fn read_channel_speeds<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<ChannelSpeed>, D::Error> {
    let serde_json::Value::Array(values) = serde_json::Value::deserialize(deserializer)? else {
        return Ok(Vec::new());
    };
    let mut clean: Vec<ChannelSpeed> = Vec::new();
    for value in values {
        if let Ok(entry) = serde_json::from_value::<ChannelSpeed>(value)
            && !entry.channel_id.is_empty()
        {
            let speed = sanitize_speed(entry.speed);
            clean.retain(|existing| existing.channel_id != entry.channel_id);
            clean.push(ChannelSpeed {
                channel_id: entry.channel_id,
                speed,
            });
        }
    }
    if clean.len() > MAX_CHANNEL_SPEEDS {
        let excess = clean.len() - MAX_CHANNEL_SPEEDS;
        clean.drain(..excess);
    }
    Ok(clean)
}
