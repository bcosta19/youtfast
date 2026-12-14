//! TV controls are separate from libmpv, the queue and account history sync.
//! A pending handoff never pauses a different or newly opened local playback.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use youtfast_cast::{Action, Control, Device, Error, Reply, Request, Worker};
use youtfast_core::model::{Segment, SegmentAction, SponsorBehavior, SponsorCategories, Video};

#[derive(Default)]
pub struct State {
    pub open: bool,
    pub devices: Vec<Device>,
    pub searched: bool,
    pub address: String,
    pub code: String,
    pub error: Option<Error>,
    /// The Google Cast helper was missing at the last search: guidance for
    /// the picker, never a search error on its own.
    pub helper_missing: bool,
    pub session: Option<Session>,
    pub command_sent: bool,
    pending: Option<Pending>,
    local_handoff: Option<u64>,
    sponsor_pending: Option<PendingSponsorCheck>,
    sponsor_check_at: Option<Instant>,
    sponsor_segments: Vec<Segment>,
    sponsor_skipped: Vec<f64>,
}

struct PendingSponsorCheck {
    enabled: Arc<AtomicBool>,
    requested_at: Instant,
}

pub struct Session {
    pub device: Device,
    pub video: Video,
    pub confirmed: bool,
}

enum Pending {
    Scan,
    Find,
    Disconnect,
    Start { video: Box<Video>, generation: u64 },
    Control,
}

impl State {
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

    fn sponsor_request(
        &mut self,
        enabled: bool,
        categories: SponsorCategories,
        now: Instant,
    ) -> Option<Request> {
        if !enabled
            || self.busy()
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
        matches!(self.pending, Some(Pending::Scan | Pending::Find))
    }

    /// Pure transition shared by the app and the isolated UI harness.
    pub fn prepare(
        &mut self,
        action: Action,
        watching: Option<&Video>,
        position: f64,
        generation: u64,
    ) -> Option<Request> {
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
        let (request, pending) = match action {
            Action::Open | Action::Scan => (Request::Scan, Pending::Scan),
            Action::FindYouTube(address) if self.session.is_none() => {
                let Ok(host) = address.trim().parse() else {
                    self.error = Some(Error::InvalidRequest);
                    return None;
                };
                (Request::FindYouTube(host), Pending::Find)
            }
            Action::Link(code) if self.session.is_none() => (Request::Link(code), Pending::Find),
            Action::Start(device) if self.session.is_none() => {
                self.sponsor_segments.clear();
                self.sponsor_skipped.clear();
                let video = watching?.clone();
                // Only targets returned by this run's explicit discovery.
                if !self.devices.contains(&device) {
                    return None;
                }
                let seconds = if video.live || !position.is_finite() {
                    0
                } else {
                    position.max(0.0).floor() as u32
                };
                (
                    Request::Start {
                        device,
                        video: video.id.clone(),
                        seconds,
                    },
                    Pending::Start {
                        video: Box::new(video),
                        generation,
                    },
                )
            }
            Action::Control(control) => (
                Request::Control {
                    device: self.session.as_ref()?.device.clone(),
                    control,
                },
                Pending::Control,
            ),
            Action::Disconnect => {
                self.session = None;
                self.error = None;
                self.command_sent = false;
                (Request::Disconnect, Pending::Disconnect)
            }
            Action::Start(_) | Action::FindYouTube(_) | Action::Link(_) => return None,
        };
        self.pending = Some(pending);
        self.error = None;
        self.command_sent = false;
        Some(request)
    }

    pub fn failed_to_send(&mut self, error: Error) {
        self.pending = None;
        self.error = Some(error);
    }

    /// Returns the local playback to pause only after the TV confirms it.
    pub fn finish(&mut self, reply: Reply) -> Option<(String, u64)> {
        if let Reply::SponsorChecked(result) = reply {
            // Ignore an invalidated check's result and polling advice.
            let check = self.sponsor_pending.take()?;
            if !check.enabled.load(Ordering::Relaxed) {
                return None;
            }
            match result {
                Ok(sponsor) => {
                    if let Some(end) = sponsor.skipped {
                        self.sponsor_skipped.push(end);
                    }
                    // Far from the next segment, check less often (at most
                    // every ten seconds, so a seek on the TV is still caught).
                    if let Some(next_in) = sponsor.next_in {
                        self.sponsor_check_at = Some(
                            check.requested_at
                                + Duration::from_secs_f64((next_in - 1.0).clamp(2.0, 10.0)),
                        );
                    }
                }
                Err(error) => self.error = Some(error),
            }
            return None;
        }
        let pending = self.pending.take();
        match (pending, reply) {
            (Some(Pending::Disconnect), Reply::Disconnected) => {}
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
            (
                Some(Pending::Scan),
                Reply::Scanned {
                    devices,
                    helper_missing,
                },
            ) => {
                self.searched = true;
                self.helper_missing = helper_missing;
                match devices {
                    Ok(devices) => self.devices = devices,
                    Err(error) => {
                        self.devices.clear();
                        self.error = Some(error);
                    }
                }
            }
            (
                Some(Pending::Start { video, generation }),
                Reply::Started {
                    device,
                    video: id,
                    result,
                },
            ) if id == video.id => {
                let confirmed = result.is_ok();
                self.error = result.err();
                // A timeout/error may happen after the TV starts. Retain the
                // target so Stop is available; never claim confirmed playback.
                if !matches!(
                    self.error,
                    Some(Error::MissingHelper | Error::Unavailable | Error::InvalidRequest)
                ) {
                    self.session = Some(Session {
                        device,
                        video: *video,
                        confirmed,
                    });
                }
                if confirmed {
                    return Some((id, generation));
                }
            }
            (Some(Pending::Control), Reply::Controlled { control, result }) => match result {
                Ok(()) => {
                    self.command_sent = true;
                    if control == Control::Stop {
                        self.session = None;
                    }
                }
                Err(error) => self.error = Some(error),
            },
            _ => {}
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

impl super::App {
    pub(super) fn cast_action(&mut self, ctx: &egui::Context, action: Action) {
        let position = self.player.as_ref().map_or(0.0, |p| p.status().position);
        let Some(request) = self.state.cast.prepare(
            action,
            self.state.watching.as_ref(),
            position,
            self.local_playback_generation,
        ) else {
            return;
        };
        if self.cast_worker.is_none() {
            match Worker::start(ctx.clone(), self.backend.youtube_gate().clone()) {
                Ok(worker) => self.cast_worker = Some(worker),
                Err(error) => {
                    self.state.cast.failed_to_send(error);
                    return;
                }
            }
        }
        if let Err(error) = self.cast_worker.as_ref().unwrap().send(request) {
            self.state.cast.failed_to_send(error);
        }
    }

    pub(super) fn poll_cast(&mut self, ctx: &egui::Context) {
        let replies: Vec<_> = self
            .cast_worker
            .iter()
            .flat_map(|worker| worker.poll())
            .collect();
        for reply in replies {
            let handoff = self.state.cast.finish(reply);
            if let Some((id, _)) = &handoff
                && self.state.settings.sponsorblock
            {
                if self
                    .state
                    .watching
                    .as_ref()
                    .is_some_and(|video| video.id == *id)
                {
                    self.state.cast.receive_segments(id, &self.state.segments);
                }
                self.backend
                    .send(youtfast_backend::Command::LoadSegments(id.clone()));
            }
            if let Some((id, generation)) = handoff
                && self
                    .state
                    .accept_cast_handoff(&id, generation, self.local_playback_generation)
                && let Some(player) = &self.player
                && player.set_paused(true).is_err()
            {
                self.state.notice =
                    Some("The TV is playing, but local playback could not be paused.".into());
            }
        }
        let enabled = self.state.settings.sponsorblock
            && !self.state.cast.busy()
            && self
                .state
                .cast
                .session
                .as_ref()
                .is_some_and(|session| session.confirmed && !session.video.live);
        if enabled {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        if let Some(request) = self.state.cast.sponsor_request(
            self.state.settings.sponsorblock,
            self.state.settings.sponsorblock_categories,
            Instant::now(),
        ) && let Some(worker) = &self.cast_worker
            && let Err(error) = worker.send(request)
        {
            self.state.cast.sponsor_pending = None;
            self.state.cast.error = Some(error);
        }
    }
}

#[cfg(test)]
mod tests;
