//! Active TV session tracking and optimistic playback estimation.

use std::time::Instant;

use youtfast_cast::{Control, Device, Playback};
use youtfast_core::model::Video;

#[derive(Clone, Copy)]
pub(super) struct ControlSnapshot {
    paused: bool,
    position: f64,
    position_at: Instant,
    volume: Option<f64>,
    muted: Option<bool>,
}

pub struct Session {
    pub device: Device,
    pub video: Video,
    pub confirmed: bool,
    pub paused: bool,
    pub position: f64,
    pub position_at: Instant,
    pub volume: Option<f64>,
    pub muted: Option<bool>,
    pub(super) generation: u64,
}

impl Session {
    pub fn estimated_position(&self, now: Instant, duration: f64) -> f64 {
        let base = if self.position.is_finite() {
            self.position.max(0.0)
        } else {
            0.0
        };
        if self.paused || self.video.live {
            return base;
        }
        let advanced = base
            + now
                .saturating_duration_since(self.position_at)
                .as_secs_f64();
        if duration.is_finite() && duration > 0.0 {
            advanced.min(duration)
        } else {
            advanced
        }
    }

    pub(super) fn snapshot(&self) -> ControlSnapshot {
        ControlSnapshot {
            paused: self.paused,
            position: self.position,
            position_at: self.position_at,
            volume: self.volume,
            muted: self.muted,
        }
    }

    pub(super) fn rollback(&mut self, control: Control, snapshot: ControlSnapshot) {
        match control {
            Control::Play | Control::Pause => {
                self.paused = snapshot.paused;
                self.position = snapshot.position;
                self.position_at = snapshot.position_at;
            }
            Control::SeekTo(_) | Control::SeekBy(_) | Control::Forward | Control::Rewind => {
                self.position = snapshot.position;
                self.position_at = snapshot.position_at;
            }
            Control::SetVolume(_) | Control::VolumeUp | Control::VolumeDown => {
                self.volume = snapshot.volume;
                self.muted = snapshot.muted;
            }
            Control::SetMuted(_) => {
                self.muted = snapshot.muted;
            }
            Control::Stop => {}
        }
    }

    fn clamp_position(&self, seconds: f64) -> f64 {
        let clamped = if seconds.is_finite() {
            seconds.max(0.0)
        } else {
            0.0
        };
        match self.video.duration {
            Some(duration) if duration.is_finite() && duration > 0.0 => clamped.min(duration),
            _ => clamped,
        }
    }

    pub(super) fn apply_optimistic(&mut self, control: Control, now: Instant) {
        let duration = self.video.duration.unwrap_or(0.0);
        let current = self.estimated_position(now, duration);
        match control {
            Control::Play => {
                self.position = current;
                self.position_at = now;
                self.paused = false;
            }
            Control::Pause => {
                self.position = current;
                self.position_at = now;
                self.paused = true;
            }
            Control::SeekTo(seconds) => {
                self.position = self.clamp_position(f64::from(seconds));
                self.position_at = now;
            }
            Control::SeekBy(delta) => {
                self.position = self.clamp_position(current + f64::from(delta));
                self.position_at = now;
            }
            Control::Forward => {
                self.position = self.clamp_position(current + 10.0);
                self.position_at = now;
            }
            Control::Rewind => {
                self.position = self.clamp_position(current - 10.0);
                self.position_at = now;
            }
            Control::SetVolume(percent) => {
                self.volume = Some(f64::from(percent.min(100)));
                self.muted = Some(false);
            }
            Control::SetMuted(muted) => {
                self.muted = Some(muted);
            }
            Control::VolumeUp => {
                if let Some(volume) = &mut self.volume {
                    *volume = (*volume + 10.0).min(100.0);
                    self.muted = Some(false);
                }
            }
            Control::VolumeDown => {
                if let Some(volume) = &mut self.volume {
                    *volume = (*volume - 10.0).max(0.0);
                    self.muted = Some(false);
                }
            }
            Control::Stop => {}
        }
    }

    pub(super) fn apply_playback(&mut self, playback: Playback, now: Instant) {
        if let Some(position) = playback.position.filter(|p| p.is_finite() && *p >= 0.0) {
            self.position = position;
            self.position_at = now;
        }
        if let Some(paused) = playback.paused {
            self.paused = paused;
        }
        if let Some(volume) = playback.volume.filter(|v| v.is_finite()) {
            self.volume = Some(volume.clamp(0.0, 100.0));
        }
        if let Some(muted) = playback.muted {
            self.muted = Some(muted);
        }
    }
}
