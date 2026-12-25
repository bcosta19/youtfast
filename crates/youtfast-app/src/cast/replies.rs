//! Applying Cast worker replies onto `cast::State`.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use youtfast_cast::{Control, Device, Error, Protocol, Reply};

use super::{Outcome, Pending, Restore, Session, State};

impl State {
    /// Applies a worker reply and returns any follow-up handoff, failure
    /// recovery, persistence or local position restore for `App`.
    pub fn finish(&mut self, reply: Reply) -> Outcome {
        let now = Instant::now();
        let mut outcome = Outcome::default();
        if let Reply::SponsorChecked(result) = reply {
            let Some(check) = self.sponsor_pending.take() else {
                return outcome;
            };
            if !check.enabled.load(Ordering::Relaxed) {
                return outcome;
            }
            match result {
                Ok(sponsor) => {
                    if let Some(end) = sponsor.skipped {
                        self.sponsor_skipped.push(end);
                    }
                    if let (Some(position), Some(session)) = (sponsor.position, &mut self.session)
                        && position.is_finite()
                        && position >= 0.0
                    {
                        session.position = position;
                        session.position_at = now;
                    }
                    if let Some(next_in) = sponsor.next_in {
                        self.sponsor_check_at = Some(
                            check.requested_at
                                + Duration::from_secs_f64((next_in - 1.0).clamp(2.0, 10.0)),
                        );
                    }
                }
                Err(error) => self.error = Some(error),
            }
            return outcome;
        }
        let pending = self.pending.take();
        match (pending, reply) {
            (
                Some(Pending::Disconnect {
                    video: pending_video,
                    generation,
                    restore_eligible,
                    fallback_position,
                    ..
                }),
                Reply::Disconnected { video, position },
            ) => {
                if restore_eligible
                    && let (Some(id), Some(pos)) = (
                        video.or(pending_video),
                        position
                            .filter(|p| p.is_finite() && *p >= 0.0)
                            .or(fallback_position),
                    )
                {
                    outcome.restore = Some(Restore {
                        video: id,
                        position: pos,
                        generation,
                    });
                }
            }
            (Some(Pending::Find), Reply::Devices(result)) => match result {
                Ok(devices) => {
                    for device in devices {
                        if !self.devices.contains(&device) {
                            self.devices.push(device);
                        }
                    }
                    self.searched = true;
                }
                Err(error) => self.error = Some(error),
            },
            (Some(Pending::Link), Reply::Devices(result)) => match result {
                Ok(devices) => {
                    for device in devices {
                        if let Protocol::Linked { screen } = &device.protocol {
                            self.devices.retain(|known| {
                                !matches!(&known.protocol, Protocol::Linked { screen: id } if id == screen)
                            });
                            outcome.linked.push((screen.clone(), device.name.clone()));
                        }
                        if !self.devices.contains(&device) {
                            self.devices.push(device);
                        }
                    }
                    self.searched = true;
                }
                Err(error) => self.error = Some(error),
            },
            (Some(Pending::Scan), Reply::Scanned(devices)) => {
                self.searched = true;
                let linked: Vec<Device> = self
                    .devices
                    .iter()
                    .filter(|device| matches!(device.protocol, Protocol::Linked { .. }))
                    .cloned()
                    .collect();
                match devices {
                    Ok(mut found) => {
                        for device in linked {
                            if !found.contains(&device) {
                                found.push(device);
                            }
                        }
                        self.devices = found;
                    }
                    Err(error) => {
                        self.devices = linked;
                        self.error = Some(error);
                    }
                }
            }
            (
                Some(Pending::Start {
                    video,
                    generation,
                    start,
                    direct_open,
                }),
                Reply::Started {
                    device,
                    video: id,
                    result,
                    playback,
                },
            ) if id == video.id => {
                let confirmed = result.is_ok();
                self.error = result.err();
                if confirmed {
                    let existing = self.session.as_ref().filter(|s| s.device == device);
                    let mut session = Session {
                        device,
                        video: *video,
                        confirmed: true,
                        paused: false,
                        position: start,
                        position_at: now,
                        volume: existing.and_then(|s| s.volume),
                        muted: existing.and_then(|s| s.muted),
                        generation,
                    };
                    if let Some(playback) = playback {
                        session.apply_playback(playback, now);
                    }
                    self.session = Some(session);
                    if self.queued_start.is_none() {
                        outcome.handoff = Some((id, generation));
                    }
                } else if direct_open {
                    if self.queued_start.is_none() {
                        outcome.start_failed = Some((id, generation));
                    }
                } else if !matches!(self.error, Some(Error::Unavailable | Error::InvalidRequest)) {
                    // A timeout/error on initial Cast may happen after the TV starts.
                    // Retain the target so Stop is available; never claim confirmed playback.
                    self.session = Some(Session {
                        device,
                        video: *video,
                        confirmed: false,
                        paused: false,
                        position: start,
                        position_at: now,
                        volume: None,
                        muted: None,
                        generation,
                    });
                }
            }
            (
                Some(Pending::Control {
                    control: pending_control,
                    video,
                    generation,
                    restore_eligible,
                    fallback_position,
                    rollback,
                }),
                Reply::Controlled {
                    control,
                    result,
                    playback,
                },
            ) => match result {
                Ok(()) => {
                    self.command_sent = true;
                    if control == Control::Stop {
                        self.session = None;
                        self.queued_start = None;
                        self.queued_controls.clear();
                        self.pending_disconnect = false;
                        if restore_eligible
                            && let (Some(id), Some(pos)) = (
                                video,
                                playback
                                    .and_then(|p| p.position)
                                    .filter(|p| p.is_finite() && *p >= 0.0)
                                    .or(fallback_position),
                            )
                        {
                            outcome.restore = Some(Restore {
                                video: id,
                                position: pos,
                                generation,
                            });
                        }
                    } else if let (Some(playback), Some(session)) = (playback, &mut self.session) {
                        session.apply_playback(playback, now);
                    }
                }
                Err(error) => {
                    if let (Some(snapshot), Some(session)) = (rollback, &mut self.session) {
                        session.rollback(pending_control, snapshot);
                    }
                    self.error = Some(error);
                }
            },
            _ => {}
        }
        outcome
    }
}
