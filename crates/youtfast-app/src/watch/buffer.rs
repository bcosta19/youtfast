//! Demuxer limits sized to the stream: the selected buffer, adapted to the
//! measured bitrate until playback stalls.

use super::{Duration, Instant, Mpv, mpv};
use youtfast_storage::settings::PlaybackBuffer;

/// How often the stream's bitrate is sampled for the buffer limits.
const BUFFER_SAMPLE_EVERY: Duration = Duration::from_secs(10);
/// After a stall, which a seek past the buffer can cause too, the selected
/// limits stay until playback goes this long without buffering again.
const STALL_COOLDOWN: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(crate) struct BufferPolicy {
    source: Option<(mpv::LoadId, PlaybackBuffer)>,
    sampled: Option<Instant>,
    pub(super) limits: Option<(u32, u32)>,
    /// The latest buffering since a stall dropped the adapted limits.
    stalled_at: Option<Instant>,
}

/// What [`BufferPolicy`] does with the demuxer limits on one frame.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum BufferStep {
    Keep,
    /// Playback stalled under adapted limits: put the selected ones back.
    Restore,
    /// Measure the stream again and size the limits to it.
    Sample,
}

pub(super) fn stream_limits(
    mode: PlaybackBuffer,
    height: i64,
    bits_per_sec: Option<f64>,
) -> (u32, u32) {
    let (floor, back) = match height {
        ..=360 => (6, 2),
        361..=480 => (10, 4),
        481..=720 => (20, 6),
        721..=1080 => (32, 8),
        1081..=1440 => (64, 16),
        _ => (120, 24),
    };
    let (ahead_cap, back_cap) = match mode {
        PlaybackBuffer::Standard => (150, 50),
        PlaybackBuffer::Compact => (50, 20),
    };
    // Allow 25% headroom over the measured bitrate for variable-rate streams.
    let estimate = (bits_per_sec.unwrap_or_default() * f64::from(mode.cache_window().0) * 1.25
        / 8_388_608.)
        .ceil() as u32;
    (
        estimate.clamp(floor.min(ahead_cap), ahead_cap),
        back.min(back_cap),
    )
}

impl BufferPolicy {
    pub(super) fn update(&mut self, player: &Mpv, mode: PlaybackBuffer, now: Instant) {
        let source = Some((player.load_id(), mode));
        if self.source != source {
            *self = Self {
                source,
                ..Default::default()
            };
            apply_playback_buffer(player, mode);
        }
        let status = player.status();
        if !player.has_loaded_file() || status.video_height <= 0 {
            return;
        }
        match self.step(status.buffering, now) {
            BufferStep::Keep => {}
            BufferStep::Restore => apply_playback_buffer(player, mode),
            BufferStep::Sample => {
                let (ahead, back) =
                    stream_limits(mode, status.video_height, player.stream_bitrate());
                if self.limits != Some((ahead, back))
                    && player
                        .set_buffer_limits(&format!("{ahead}MiB"), &format!("{back}MiB"))
                        .is_ok()
                {
                    self.limits = Some((ahead, back));
                }
            }
        }
    }

    pub(super) fn step(&mut self, buffering: bool, now: Instant) -> BufferStep {
        if buffering {
            if self.limits.take().is_some() {
                self.stalled_at = Some(now);
                return BufferStep::Restore;
            }
            // Opening buffers too; only a stall that dropped limits waits.
            if self.stalled_at.is_some() {
                self.stalled_at = Some(now);
            }
            return BufferStep::Keep;
        }
        let within = |at: Option<Instant>, span| at.is_some_and(|at| now.duration_since(at) < span);
        if within(self.stalled_at, STALL_COOLDOWN) || within(self.sampled, BUFFER_SAMPLE_EVERY) {
            return BufferStep::Keep;
        }
        self.stalled_at = None;
        self.sampled = Some(now);
        BufferStep::Sample
    }
}

pub(crate) fn apply_playback_buffer(
    player: &Mpv,
    buffer: youtfast_storage::settings::PlaybackBuffer,
) {
    let (ahead, back) = buffer.limits();
    if let Err(error) = player.set_buffer_limits(ahead, back) {
        log::warn!("could not apply playback buffer limits: {error}");
    }
    let (cache_secs, hysteresis_secs) = buffer.cache_window();
    if let Err(error) = player.set_cache_window(cache_secs, hysteresis_secs) {
        log::warn!("could not apply playback cache window: {error}");
    }
}
