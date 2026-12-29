//! TV casting state machine and worker coordination.
//!
//! When connected to a TV, opening videos routes directly to the TV and player,
//! miniplayer and desktop media controls forward to it. Disconnecting restores
//! the TV's playback position locally without auto-playing on this computer.

use std::collections::VecDeque;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use youtfast_cast::{Action, Control, Device, Error, Protocol, Request};
use youtfast_core::model::{Segment, SegmentAction, SponsorBehavior, SponsorCategories, Video};
use youtfast_storage::settings::LinkedTv;

mod app;
mod replies;
mod session;

pub(crate) use app::effective_status;
use session::ControlSnapshot;
pub use session::Session;

const TV_VOLUME_DEBOUNCE: Duration = Duration::from_millis(250);
const MAX_QUEUED_CONTROLS: usize = 8;

#[derive(Default)]
pub struct State {
    pub open: bool,
    pub devices: Vec<Device>,
    pub searched: bool,
    pub address: String,
    pub code: String,
    pub error: Option<Error>,
    pub session: Option<Session>,
    pub command_sent: bool,
    pending: Option<Pending>,
    local_handoff: Option<u64>,
    queued_start: Option<QueuedStart>,
    queued_controls: VecDeque<Control>,
    pending_disconnect: bool,
    sponsor_pending: Option<PendingSponsorCheck>,
    sponsor_check_at: Option<Instant>,
    sponsor_segments: Vec<Segment>,
    sponsor_skipped: Vec<f64>,
}

struct PendingSponsorCheck {
    enabled: Arc<AtomicBool>,
    requested_at: Instant,
}

struct QueuedStart {
    device: Device,
    video: Video,
    seconds: u32,
    generation: u64,
}

enum Pending {
    Scan,
    Find,
    Link,
    Disconnect {
        video: Option<String>,
        generation: Option<u64>,
        restore_eligible: bool,
        fallback_position: Option<f64>,
        duration: f64,
    },
    Start {
        video: Box<Video>,
        generation: u64,
        start: f64,
        direct_open: bool,
    },
    Control {
        control: Control,
        video: Option<String>,
        generation: Option<u64>,
        restore_eligible: bool,
        fallback_position: Option<f64>,
        rollback: Option<ControlSnapshot>,
    },
}

#[derive(Debug, PartialEq)]
pub struct Restore {
    pub video: String,
    pub position: f64,
    pub generation: Option<u64>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Outcome {
    /// Confirmed TV handoff `(video_id, local_playback_generation)`.
    pub handoff: Option<(String, u64)>,
    /// Direct TV open that failed before confirmation `(video_id, generation)`.
    pub start_failed: Option<(String, u64)>,
    /// Newly code-paired `(screen, name)` entries to persist in settings.
    pub linked: Vec<(String, String)>,
    /// Local position restore after Disconnect or Stop.
    pub restore: Option<Restore>,
}

impl State {
    /// Keeps the picker's code-paired TVs aligned with persisted settings.
    pub fn sync_linked_tvs(&mut self, linked: &[LinkedTv]) {
        self.devices
            .retain(|device| !matches!(device.protocol, Protocol::Linked { .. }));
        for entry in linked {
            self.devices
                .push(Device::linked(entry.screen.clone(), entry.name.clone()));
        }
    }

    pub fn is_tearing_down(&self) -> bool {
        self.pending_disconnect
            || matches!(
                self.pending,
                Some(
                    Pending::Disconnect { .. }
                        | Pending::Control {
                            control: Control::Stop,
                            ..
                        }
                )
            )
    }

    pub fn is_controlling_tv(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.confirmed)
            && !self.is_tearing_down()
    }

    pub fn can_open_on_tv(&self) -> bool {
        self.is_controlling_tv()
    }

    pub fn controls_watching(&self, video_id: Option<&str>) -> bool {
        self.session.as_ref().is_some_and(|session| {
            session.confirmed && video_id.is_none_or(|id| session.video.id == id)
        }) && !self.is_tearing_down()
    }

    pub fn active_device_name_for(&self, video_id: &str) -> Option<&str> {
        self.session
            .as_ref()
            .filter(|session| {
                session.confirmed && session.video.id == video_id && !self.is_tearing_down()
            })
            .map(|session| session.device.name.as_str())
    }

    /// Position to persist if the app exits while casting or disconnecting.
    pub fn exit_position(&self) -> Option<(String, f64, f64)> {
        if let Some(session) = self
            .session
            .as_ref()
            .filter(|session| session.confirmed && !session.video.live)
        {
            let duration = session.video.duration.unwrap_or(0.0);
            let position = session.estimated_position(Instant::now(), duration);
            return Some((session.video.id.clone(), position, duration));
        }
        if let Some(Pending::Disconnect {
            video: Some(id),
            restore_eligible: true,
            fallback_position: Some(position),
            duration,
            ..
        }) = &self.pending
        {
            return Some((id.clone(), *position, *duration));
        }
        None
    }

    pub(super) fn receive_segments(&mut self, id: &str, segments: &[Segment]) {
        if self
            .session
            .as_ref()
            .is_some_and(|session| session.video.id == id)
        {
            self.sponsor_segments = segments.to_vec();
        }
    }

    fn cancel_pending_sponsor_check(&self) {
        if let Some(check) = &self.sponsor_pending {
            check.enabled.store(false, Ordering::Relaxed);
        }
    }

    /// Disarms the current request without freeing its slot before the reply arrives.
    pub(super) fn sponsor_policy_changed(&mut self) {
        self.cancel_pending_sponsor_check();
        self.sponsor_check_at = None;
    }

    pub(super) fn sponsor_request(
        &mut self,
        enabled: bool,
        categories: SponsorCategories,
        now: Instant,
    ) -> Option<Request> {
        if !enabled
            || self.busy()
            || self.pending_disconnect
            || self.sponsor_pending.is_some()
            || self.sponsor_check_at.is_some_and(|at| now < at)
        {
            return None;
        }
        let session = self
            .session
            .as_ref()
            .filter(|session| session.confirmed && !session.video.live)?;
        let segments: Vec<_> = self
            .sponsor_segments
            .iter()
            .filter(|segment| {
                categories.behavior_for(&segment.category) == SponsorBehavior::AutoSkip
                    && segment.action == SegmentAction::Skip
                    && !self.sponsor_skipped.contains(&segment.end)
            })
            .cloned()
            .collect();
        if segments.is_empty() {
            return None;
        }
        let enabled = Arc::new(AtomicBool::new(true));
        self.sponsor_pending = Some(PendingSponsorCheck {
            enabled: Arc::clone(&enabled),
            requested_at: now,
        });
        self.sponsor_check_at = Some(now + Duration::from_secs(2));
        Some(Request::CheckSponsor {
            enabled,
            device: session.device.clone(),
            video: session.video.id.clone(),
            segments,
            categories,
        })
    }

    /// Disconnect takes the session before the TV returns its position.
    /// Unlike autoplay suppression, this ends when local playback is restored.
    pub(super) fn holds_local_playback(&self, generation: u64) -> bool {
        self.local_handoff == Some(generation)
            && (self
                .session
                .as_ref()
                .is_some_and(|s| s.confirmed && s.generation == generation)
                || matches!(
                    self.pending,
                    Some(Pending::Disconnect { generation: Some(g), .. }) if g == generation
                ))
    }

    pub fn allows_local_autoplay(&self, generation: u64) -> bool {
        self.local_handoff != Some(generation)
    }

    pub fn resume_local_playback(&mut self) {
        self.local_handoff = None;
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn starting(&self) -> bool {
        matches!(self.pending, Some(Pending::Start { .. }))
    }

    pub fn scanning(&self) -> bool {
        matches!(
            self.pending,
            Some(Pending::Scan | Pending::Find | Pending::Link)
        )
    }

    /// Opens `video` directly on the currently connected TV. Does not mutate
    /// the confirmed session until the TV confirms the new video.
    pub fn open_on_connected_tv(
        &mut self,
        video: &Video,
        position: f64,
        generation: u64,
    ) -> Option<Request> {
        if !self.can_open_on_tv() {
            return None;
        }
        let device = {
            let session = self.session.as_ref()?;
            let switching =
                self.queued_start.is_some() || matches!(self.pending, Some(Pending::Start { .. }));
            if !switching && session.video.id == video.id {
                return None;
            }
            session.device.clone()
        };
        let start = if video.live || !position.is_finite() {
            0.0
        } else {
            position.max(0.0)
        };
        let seconds = start.floor() as u32;
        self.cancel_pending_sponsor_check();
        self.sponsor_segments.clear();
        self.sponsor_skipped.clear();
        self.queued_controls.clear();
        if self.busy() {
            self.queued_start = Some(QueuedStart {
                device,
                video: video.clone(),
                seconds,
                generation,
            });
            return None;
        }
        self.pending = Some(Pending::Start {
            video: Box::new(video.clone()),
            generation,
            start,
            direct_open: true,
        });
        self.error = None;
        self.command_sent = false;
        Some(Request::Start {
            device,
            video: video.id.clone(),
            seconds,
        })
    }

    fn enqueue_control(&mut self, control: Control) {
        match control {
            Control::Stop => {
                self.queued_controls.clear();
                self.queued_controls.push_back(Control::Stop);
                return;
            }
            Control::Play | Control::Pause => {
                self.queued_controls
                    .retain(|queued| !matches!(queued, Control::Play | Control::Pause));
            }
            Control::SetVolume(_) => {
                self.queued_controls.retain(|queued| {
                    !matches!(
                        queued,
                        Control::SetVolume(_) | Control::VolumeUp | Control::VolumeDown
                    )
                });
            }
            Control::SetMuted(_) => {
                self.queued_controls
                    .retain(|queued| !matches!(queued, Control::SetMuted(_)));
            }
            Control::SeekTo(_) => {
                self.queued_controls.retain(|queued| {
                    !matches!(
                        queued,
                        Control::SeekTo(_)
                            | Control::SeekBy(_)
                            | Control::Forward
                            | Control::Rewind
                    )
                });
            }
            Control::SeekBy(delta) => {
                if let Some(Control::SeekBy(existing)) = self.queued_controls.back_mut() {
                    let sum = existing.saturating_add(delta);
                    if sum == 0 {
                        self.queued_controls.pop_back();
                    } else {
                        *existing = sum;
                    }
                    return;
                }
            }
            Control::Forward | Control::Rewind | Control::VolumeUp | Control::VolumeDown => {}
        }
        if self.queued_controls.len() >= MAX_QUEUED_CONTROLS {
            self.queued_controls.pop_front();
        }
        self.queued_controls.push_back(control);
    }

    fn dispatch_control(&mut self, control: Control) -> Option<Request> {
        let now = Instant::now();
        let session = self.session.as_mut()?;
        if !session.confirmed && control != Control::Stop {
            return None;
        }
        let duration = session.video.duration.unwrap_or(0.0);
        let current = session.estimated_position(now, duration);
        let restore_eligible = session.confirmed && !session.video.live;
        let fallback_position = restore_eligible.then_some(current);
        let generation = Some(session.generation);
        let video = Some(session.video.id.clone());
        let device = session.device.clone();
        let rollback = (control != Control::Stop).then(|| session.snapshot());
        session.apply_optimistic(control, now);
        self.pending = Some(Pending::Control {
            control,
            video: video.clone(),
            generation,
            restore_eligible,
            fallback_position,
            rollback,
        });
        self.error = None;
        self.command_sent = false;
        Some(Request::Control {
            device,
            video,
            control,
        })
    }

    /// Forwards a player, miniplayer or media-key control to the active TV.
    /// Queues and semantically coalesces controls while a request is in flight.
    pub fn forward_control(&mut self, control: Control) -> Option<Request> {
        if !self.is_controlling_tv() {
            return None;
        }
        self.cancel_pending_sponsor_check();
        if self.busy() {
            if let Some(session) = self.session.as_mut() {
                session.apply_optimistic(control, Instant::now());
            }
            self.enqueue_control(control);
            return None;
        }
        self.dispatch_control(control)
    }

    /// Removes a code-paired TV from the picker list. If it is the active
    /// session, initiates a disconnect now or as soon as the current request ends.
    pub fn forget_linked(&mut self, screen: &str) -> Option<Request> {
        self.devices.retain(
            |device| !matches!(&device.protocol, Protocol::Linked { screen: id } if id == screen),
        );
        let active_match = self.session.as_ref().is_some_and(|session| {
            matches!(&session.device.protocol, Protocol::Linked { screen: id } if id == screen)
        });
        if !active_match {
            return None;
        }
        if self.busy() {
            self.pending_disconnect = true;
            self.queued_start = None;
            self.queued_controls.clear();
            self.cancel_pending_sponsor_check();
            None
        } else {
            self.prepare(Action::Disconnect, None, 0.0, 0)
        }
    }

    /// Pure transition shared by the app and the isolated UI harness.
    pub fn prepare(
        &mut self,
        action: Action,
        watching: Option<&Video>,
        position: f64,
        generation: u64,
    ) -> Option<Request> {
        if let Action::ForgetLinked(screen) = action {
            return self.forget_linked(&screen);
        }
        if matches!(
            action,
            Action::Disconnect | Action::Control(_) | Action::Start(_)
        ) {
            self.cancel_pending_sponsor_check();
        }
        if action == Action::Open {
            self.open = true;
            if self.searched || self.busy() || self.session.is_some() {
                return None;
            }
        } else if self.busy() {
            return None;
        }
        let now = Instant::now();
        let (request, pending) = match action {
            Action::Open | Action::Scan => (Request::Scan, Pending::Scan),
            Action::FindYouTube(address) if self.session.is_none() => {
                let Ok(host) = address.trim().parse() else {
                    self.error = Some(Error::InvalidRequest);
                    return None;
                };
                (Request::FindYouTube(host), Pending::Find)
            }
            Action::Link(code) if self.session.is_none() => (Request::Link(code), Pending::Link),
            Action::Start(device) if self.session.is_none() => {
                self.sponsor_segments.clear();
                self.sponsor_skipped.clear();
                let video = watching?.clone();
                // Only targets returned by discovery, IP lookup or saved TV codes.
                if !self.devices.contains(&device) {
                    return None;
                }
                let start = if video.live || !position.is_finite() {
                    0.0
                } else {
                    position.max(0.0)
                };
                let seconds = start.floor() as u32;
                (
                    Request::Start {
                        device,
                        video: video.id.clone(),
                        seconds,
                    },
                    Pending::Start {
                        video: Box::new(video),
                        generation,
                        start,
                        direct_open: false,
                    },
                )
            }
            Action::Control(control) => {
                if control != Control::Stop {
                    return self.forward_control(control);
                }
                return self.dispatch_control(Control::Stop);
            }
            Action::Disconnect => {
                let session = self.session.take();
                let video = session.as_ref().map(|s| s.video.id.clone());
                let generation = session.as_ref().map(|s| s.generation);
                let restore_eligible = session
                    .as_ref()
                    .is_some_and(|s| s.confirmed && !s.video.live);
                let duration = session
                    .as_ref()
                    .and_then(|s| s.video.duration)
                    .unwrap_or(0.0);
                let fallback_position = session
                    .as_ref()
                    .filter(|_| restore_eligible)
                    .map(|s| s.estimated_position(now, duration));
                self.queued_start = None;
                self.queued_controls.clear();
                self.pending_disconnect = false;
                self.error = None;
                self.command_sent = false;
                (
                    Request::Disconnect {
                        video: video.clone(),
                    },
                    Pending::Disconnect {
                        video,
                        generation,
                        restore_eligible,
                        fallback_position,
                        duration,
                    },
                )
            }
            Action::Start(_)
            | Action::FindYouTube(_)
            | Action::Link(_)
            | Action::ForgetLinked(_) => return None,
        };
        self.pending = Some(pending);
        self.error = None;
        self.command_sent = false;
        Some(request)
    }

    pub fn failed_to_send(&mut self, error: Error) -> Outcome {
        let mut outcome = Outcome::default();
        if let Some(pending) = self.pending.take() {
            match pending {
                Pending::Start {
                    video,
                    generation,
                    direct_open: true,
                    ..
                } => {
                    outcome.start_failed = Some((video.id, generation));
                }
                Pending::Disconnect {
                    video: Some(video),
                    generation,
                    restore_eligible: true,
                    fallback_position: Some(position),
                    ..
                } => {
                    outcome.restore = Some(Restore {
                        video,
                        position,
                        generation,
                    });
                }
                Pending::Control {
                    control,
                    rollback: Some(snapshot),
                    ..
                } => {
                    if let Some(session) = &mut self.session {
                        session.rollback(control, snapshot);
                    }
                }
                _ => {}
            }
        }
        self.error = Some(error);
        outcome
    }

    /// Drains any pending disconnect, queued TV video switch or control once idle.
    pub fn take_queued(&mut self) -> Option<Request> {
        if self.busy() {
            return None;
        }
        if self.pending_disconnect {
            self.pending_disconnect = false;
            if self.session.is_some() {
                return self.prepare(Action::Disconnect, None, 0.0, 0);
            }
            return None;
        }
        if !self.is_controlling_tv() {
            return None;
        }
        if let Some(queued) = self.queued_start.take() {
            let start = f64::from(queued.seconds);
            self.pending = Some(Pending::Start {
                video: Box::new(queued.video.clone()),
                generation: queued.generation,
                start,
                direct_open: true,
            });
            self.error = None;
            self.command_sent = false;
            return Some(Request::Start {
                device: queued.device,
                video: queued.video.id,
                seconds: queued.seconds,
            });
        }
        if let Some(control) = self.queued_controls.pop_front() {
            return self.dispatch_control(control);
        }
        None
    }
}

impl super::State {
    /// EOF and playlist replies may already be queued when Cast confirms.
    /// Cancel existing advancement and keep that playback from scheduling more.
    pub(super) fn accept_cast_handoff(
        &mut self,
        id: &str,
        generation: u64,
        current_generation: u64,
    ) -> bool {
        if generation != current_generation
            || !self.watching.as_ref().is_some_and(|video| video.id == id)
        {
            return false;
        }
        self.autoplay = None;
        self.playing_waiting = None;
        self.cast.local_handoff = Some(generation);
        true
    }
}

#[cfg(test)]
mod tests;
