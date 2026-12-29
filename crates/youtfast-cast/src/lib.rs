//! Native TV casting over Google Cast v2, DIAL and YouTube's Lounge API.
//! No account cookies, raw transport errors or TV addresses are saved.
//! A lazy worker serializes commands outside the UI and YouTube session runtime.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::mpsc;
use std::time::Duration;

use youtfast_youtube::backoff::RequestGate;

const DEADLINE: Duration = Duration::from_secs(75);
/// A send also waits for ads and the TV's account picker before playback.
const START_DEADLINE: Duration = Duration::from_secs(150);

mod castv2;
mod dial;
#[cfg(test)]
mod fake_http;
pub mod lounge;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Protocol {
    GoogleCast,
    YouTube {
        endpoint: url::Url,
    },
    /// Linked with the code the TV's YouTube app shows. Reached through
    /// YouTube's servers, so it works across networks; `host` is unused.
    Linked {
        screen: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub host: IpAddr,
    pub name: String,
    pub protocol: Protocol,
}

impl Device {
    /// Builds a code-paired TV target from its saved Lounge screen ID and name.
    pub fn linked(screen: String, name: String) -> Self {
        Self {
            host: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            name,
            protocol: Protocol::Linked { screen },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Open,
    Scan,
    FindYouTube(String),
    Link(String),
    ForgetLinked(String),
    Start(Device),
    Control(Control),
    Disconnect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Play,
    Pause,
    Rewind,
    Forward,
    SeekTo(u32),
    SeekBy(i32),
    VolumeDown,
    VolumeUp,
    SetVolume(u8),
    SetMuted(bool),
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Unavailable,
    Failed,
    TimedOut,
    InvalidResponse,
    Unconfirmed,
    InvalidRequest,
    NoYouTube,
    ConnectionExpired,
    Unsupported,
    InvalidCode,
    VolumeUnavailable,
    YouTubePaused,
}

impl Error {
    pub fn message(self) -> &'static str {
        match self {
            Self::YouTubePaused => youtfast_core::privacy::YOUTUBE_RATE_LIMITED,
            Self::Unavailable => "Could not start the TV connection. Try again.",
            Self::Failed => "The TV command failed. Check the TV and your network, then retry.",
            Self::TimedOut => "The TV did not respond in time. Check the TV before retrying.",
            Self::InvalidResponse => "Could not read the TV response. Try again.",
            Self::Unconfirmed => "Playback on TV was not confirmed. Check the TV before retrying.",
            Self::InvalidRequest => "This video or device cannot be sent to the TV.",
            Self::NoYouTube => "No compatible YouTube app was found at this TV address.",
            Self::ConnectionExpired => {
                "The TV connection expired. Disconnect and send the video again."
            }
            Self::Unsupported => "This TV does not accept that command. Use the TV remote.",
            Self::InvalidCode => {
                "That TV code was not accepted. Check the code shown on the TV and try again."
            }
            Self::VolumeUnavailable => {
                "This TV does not report its volume. Use the TV remote for volume."
            }
        }
    }
}

pub enum Request {
    CheckSponsor {
        enabled: std::sync::Arc<std::sync::atomic::AtomicBool>,
        device: Device,
        video: String,
        segments: Vec<youtfast_core::model::Segment>,
        categories: youtfast_core::model::SponsorCategories,
    },
    Scan,
    Disconnect {
        video: Option<String>,
    },
    FindYouTube(IpAddr),
    Link(String),
    Start {
        device: Device,
        video: String,
        seconds: u32,
    },
    Control {
        device: Device,
        video: Option<String>,
        control: Control,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Playback {
    pub position: Option<f64>,
    pub paused: Option<bool>,
    pub volume: Option<f64>,
    pub muted: Option<bool>,
}

pub enum Reply {
    /// The segment end skipped to, and seconds until the next segment starts.
    SponsorChecked(Result<Sponsor, Error>),
    Disconnected {
        video: Option<String>,
        position: Option<f64>,
    },
    Devices(Result<Vec<Device>, Error>),
    Scanned(Result<Vec<Device>, Error>),
    Started {
        device: Device,
        video: String,
        result: Result<(), Error>,
        playback: Option<Playback>,
    },
    Controlled {
        control: Control,
        result: Result<(), Error>,
        playback: Option<Playback>,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sponsor {
    pub skipped: Option<f64>,
    pub next_in: Option<f64>,
    pub position: Option<f64>,
}

pub struct Worker {
    commands: tokio::sync::mpsc::Sender<Request>,
    replies: mpsc::Receiver<Reply>,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Worker {
    pub fn start(ctx: egui::Context, gate: RequestGate) -> Result<Self, Error> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| Error::Unavailable)?;
        let (commands, mut incoming) = tokio::sync::mpsc::channel(2);
        let (outgoing, replies) = mpsc::channel();
        let (shutdown, stopping) = tokio::sync::oneshot::channel();
        let thread = std::thread::Builder::new()
            .name("youtfast-cast".into())
            .spawn(move || {
                runtime.block_on(async move {
                    tokio::select! {
                        _ = stopping => {},
                        _ = async {
                            let mut active = None;
                            let mut next = None;
                            loop {
                                let request = match next.take() {
                                    Some(request) => request,
                                    None => match incoming.recv().await {
                                        Some(request) => request,
                                        None => break,
                                    },
                                };
                                let monitoring = matches!(request, Request::CheckSponsor { .. });
                                let reply = if monitoring {
                                    tokio::select! {
                                        biased;
                                        request = incoming.recv() => {
                                            let _ = outgoing.send(Reply::SponsorChecked(Ok(Sponsor::default())));
                                            ctx.request_repaint();
                                            let Some(request) = request else { break; };
                                            next = Some(request);
                                            continue;
                                        }
                                        reply = execute_with_session(request, &mut active, &gate) => reply,
                                    }
                                } else {
                                    execute_with_session(request, &mut active, &gate).await
                                };
                                if outgoing.send(reply).is_err() {
                                    break;
                                }
                                ctx.request_repaint();
                            }
                        } => {},
                    }
                });
            })
            .map_err(|_| Error::Unavailable)?;
        Ok(Self {
            commands,
            replies,
            shutdown: Some(shutdown),
            thread: Some(thread),
        })
    }

    pub fn send(&self, request: Request) -> Result<(), Error> {
        self.commands
            .try_send(request)
            .map_err(|_| Error::Unavailable)
    }

    pub fn poll(&self) -> impl Iterator<Item = Reply> + '_ {
        self.replies.try_iter()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        // Cancels pending commands cleanly on exit without stopping TV playback.
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct ActiveSession {
    device: Device,
    cast_session_id: Option<String>,
    /// The TV opened the Cast session for us, or our video played in it.
    ours: bool,
    lounge: Option<lounge::Session>,
}

impl ActiveSession {
    /// The Cast session that may be closed: never one only joined.
    fn owned_cast(&self) -> Option<&str> {
        let played = self.lounge.as_ref().is_some_and(lounge::Session::played);
        self.cast_session_id
            .as_deref()
            .filter(|_| self.ours || played)
    }
}

async fn execute_with_session(
    request: Request,
    active: &mut Option<ActiveSession>,
    gate: &RequestGate,
) -> Reply {
    match request {
        Request::CheckSponsor {
            enabled,
            device,
            video,
            segments,
            categories,
        } => {
            let result = tokio::time::timeout(Duration::from_secs(15), async {
                if !reachable(&device) || !valid_video_id(&video) {
                    return Err(Error::InvalidRequest);
                }
                let session = active
                    .as_mut()
                    .filter(|s| s.device == device)
                    .and_then(|s| s.lounge.as_mut())
                    .ok_or(Error::ConnectionExpired)?;
                session
                    .skip_sponsor(&video, &segments, &categories, &enabled)
                    .await
            })
            .await
            .unwrap_or(Err(Error::TimedOut));
            Reply::SponsorChecked(result)
        }
        Request::Disconnect { video } => {
            let position = if let (Some(id), Some(session)) = (
                video.as_deref(),
                active.as_mut().and_then(|s| s.lounge.as_mut()),
            ) {
                tokio::time::timeout(Duration::from_secs(2), session.current_position(id))
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
            *active = None;
            Reply::Disconnected { video, position }
        }
        Request::Scan => {
            let devices = tokio::time::timeout(DEADLINE, async {
                let (cast, dial) = dial::discover_all().await;
                merge_discovery(cast, dial)
            })
            .await
            .unwrap_or(Err(Error::TimedOut));
            Reply::Scanned(devices)
        }
        Request::FindYouTube(host) => {
            let devices = if !local_address(host) {
                Err(Error::InvalidRequest)
            } else {
                tokio::time::timeout(DEADLINE, async {
                    let (dial, cast_ok) = tokio::join!(dial::find(host), castv2::answers(host));
                    let dial = dial.map(|device| vec![device]);
                    let cast = if cast_ok {
                        Ok(vec![Device {
                            host,
                            name: "Google Cast".into(),
                            protocol: Protocol::GoogleCast,
                        }])
                    } else {
                        Err(Error::NoYouTube)
                    };
                    merge_discovery(cast, dial)
                })
                .await
                .unwrap_or(Err(Error::TimedOut))
            };
            Reply::Devices(devices)
        }
        Request::Link(code) => Reply::Devices(
            tokio::time::timeout(DEADLINE, lounge::link(&code, gate))
                .await
                .unwrap_or(Err(Error::TimedOut))
                .map(|(screen, name)| {
                    vec![Device {
                        host: IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
                        name,
                        protocol: Protocol::Linked { screen },
                    }]
                }),
        ),
        Request::Start {
            device,
            video,
            seconds,
        } => {
            let result = tokio::time::timeout(START_DEADLINE, async {
                if !reachable(&device) || !valid_video_id(&video) {
                    return Err(Error::InvalidRequest);
                }
                // Reuse the open Lounge session when switching videos on the
                // same TV so playback starts without relaunching the receiver.
                if let Some(session) = active
                    .as_mut()
                    .filter(|s| s.device == device)
                    .and_then(|s| s.lounge.as_mut())
                {
                    match session.play(&video, seconds).await {
                        Ok(()) => return Ok(()),
                        Err(Error::ConnectionExpired) => {}
                        Err(error) => return Err(error),
                    }
                }
                drop_lounge(active, &device);
                let session = start_lounge_session(&device, gate, active).await?;
                active
                    .insert(session)
                    .lounge
                    .as_mut()
                    .ok_or(Error::ConnectionExpired)?
                    .play(&video, seconds)
                    .await
            })
            .await
            .unwrap_or(Err(Error::TimedOut));
            let playback = if result.is_ok() {
                active
                    .as_ref()
                    .filter(|s| s.device == device)
                    .and_then(|s| s.lounge.as_ref())
                    .map(|session| session.playback(&video))
            } else {
                None
            };
            Reply::Started {
                device,
                video,
                result,
                playback,
            }
        }
        Request::Control {
            device,
            video,
            control,
        } => {
            let mut playback = None;
            let result = tokio::time::timeout(DEADLINE, async {
                if !reachable(&device) {
                    return Err(Error::InvalidRequest);
                }
                if control == Control::Stop {
                    if let (Some(id), Some(session)) = (
                        video.as_deref(),
                        active
                            .as_mut()
                            .filter(|s| s.device == device)
                            .and_then(|s| s.lounge.as_mut()),
                    ) {
                        let fresh = tokio::time::timeout(
                            Duration::from_secs(2),
                            session.current_position(id),
                        )
                        .await
                        .ok()
                        .flatten();
                        if fresh.is_some() {
                            playback = Some(Playback {
                                position: fresh,
                                ..Playback::default()
                            });
                        }
                    }
                    let expected_cast = active
                        .as_ref()
                        .filter(|s| s.device == device)
                        .and_then(ActiveSession::owned_cast);
                    let direct_error = match &device.protocol {
                        Protocol::GoogleCast => {
                            // No session known as ours: whatever the TV shows
                            // may be someone else's.
                            let Some(expected) = expected_cast else {
                                *active = None;
                                return Ok(());
                            };
                            match castv2::close_youtube(device.host, expected).await {
                                Ok(castv2::Closed::Ended | castv2::Closed::Replaced) => {
                                    *active = None;
                                    return Ok(());
                                }
                                // The receiver closed the channel. Keep our
                                // session ID so a retry cannot stop another's.
                                Err(Error::ConnectionExpired) => {
                                    return Err(Error::ConnectionExpired);
                                }
                                Err(error) => Some(error),
                            }
                        }
                        Protocol::YouTube { endpoint } => {
                            match dial::stop(endpoint, device.host).await {
                                Ok(()) => {
                                    *active = None;
                                    return Ok(());
                                }
                                Err(error) => Some(error),
                            }
                        }
                        Protocol::Linked { .. } => None,
                    };
                    if let Some(session) = active
                        .as_mut()
                        .filter(|s| s.device == device)
                        .and_then(|s| s.lounge.as_mut())
                    {
                        session.control(Control::Stop).await?;
                        *active = None;
                        return Ok(());
                    }
                    return Err(direct_error.unwrap_or(Error::ConnectionExpired));
                }
                if device.protocol == Protocol::GoogleCast {
                    match control {
                        Control::VolumeUp | Control::VolumeDown => {
                            let delta = if control == Control::VolumeUp {
                                0.1
                            } else {
                                -0.1
                            };
                            let level =
                                castv2::set_volume(device.host, castv2::Volume::Delta(delta))
                                    .await?;
                            playback = Some(Playback {
                                volume: level.map(|v| (v * 100.0).clamp(0.0, 100.0)),
                                muted: Some(false),
                                ..Playback::default()
                            });
                            return Ok(());
                        }
                        Control::SetVolume(percent) => {
                            let level = f64::from(percent.min(100)) / 100.0;
                            let confirmed =
                                castv2::set_volume(device.host, castv2::Volume::Level(level))
                                    .await?;
                            playback = Some(Playback {
                                volume: confirmed
                                    .map(|v| (v * 100.0).clamp(0.0, 100.0))
                                    .or(Some(f64::from(percent.min(100)))),
                                muted: Some(false),
                                ..Playback::default()
                            });
                            return Ok(());
                        }
                        Control::SetMuted(muted) => {
                            let _ = castv2::set_volume(device.host, castv2::Volume::Muted(muted))
                                .await?;
                            playback = Some(Playback {
                                muted: Some(muted),
                                ..Playback::default()
                            });
                            return Ok(());
                        }
                        _ => {}
                    }
                }
                let session = active
                    .as_mut()
                    .filter(|s| s.device == device)
                    .and_then(|s| s.lounge.as_mut())
                    .ok_or(Error::ConnectionExpired)?;
                session.control(control).await?;
                let id = video.as_deref().unwrap_or_default();
                let observed = session.playback(id);
                // Return only fields freshly changed or queried by this command
                // so stale Lounge timestamps never rewind the UI's progress.
                playback = Some(match control {
                    Control::Play => Playback {
                        paused: Some(false),
                        ..Playback::default()
                    },
                    Control::Pause => Playback {
                        paused: Some(true),
                        ..Playback::default()
                    },
                    Control::Forward | Control::Rewind | Control::SeekBy(_) => Playback {
                        position: observed.position,
                        ..Playback::default()
                    },
                    Control::SeekTo(seconds) => Playback {
                        position: Some(f64::from(seconds)),
                        ..Playback::default()
                    },
                    Control::VolumeUp | Control::VolumeDown | Control::SetVolume(_) => Playback {
                        volume: observed.volume,
                        muted: Some(false),
                        ..Playback::default()
                    },
                    Control::SetMuted(muted) => Playback {
                        volume: observed.volume,
                        muted: Some(muted),
                        ..Playback::default()
                    },
                    Control::Stop => Playback::default(),
                });
                Ok(())
            })
            .await
            .unwrap_or(Err(Error::TimedOut));
            Reply::Controlled {
                control,
                result,
                playback: if result.is_ok() { playback } else { None },
            }
        }
    }
}

/// Forgets the Lounge connection to `device`, or the session of another TV.
/// A Cast session of ours stays until a new one replaces it: starting again
/// may only go back to it, and Stop can still close it if that fails.
fn drop_lounge(active: &mut Option<ActiveSession>, device: &Device) {
    match active.as_mut().filter(|session| session.device == *device) {
        Some(session) => {
            session.cast_session_id = session.owned_cast().map(str::to_owned);
            session.ours = session.cast_session_id.is_some();
            session.lounge = None;
        }
        None => *active = None,
    }
}

/// Joins a YouTube app already on screen, so the TV keeps what it shows;
/// otherwise (or when that joined screen is explicitly expired) launches it fresh.
/// After a Cast session of ours, joins only that one: what took its place is
/// another sender's.
async fn start_lounge_session(
    device: &Device,
    gate: &RequestGate,
    active: &mut Option<ActiveSession>,
) -> Result<ActiveSession, Error> {
    let started = |lounge, cast_session_id, ours| ActiveSession {
        device: device.clone(),
        cast_session_id,
        ours,
        lounge: Some(lounge),
    };
    match &device.protocol {
        Protocol::Linked { screen } => Ok(started(
            lounge::Session::connect(screen, gate).await?,
            None,
            false,
        )),
        Protocol::YouTube { endpoint } => {
            if let Some(screen) = dial::running_screen(endpoint, device.host).await? {
                match lounge::Session::connect(&screen, gate).await {
                    Ok(session) => return Ok(started(session, None, false)),
                    Err(Error::ConnectionExpired) => {}
                    Err(error) => return Err(error),
                }
            }
            let screen = dial::launch(endpoint, device.host).await?;
            Ok(started(
                lounge::Session::connect(&screen, gate).await?,
                None,
                false,
            ))
        }
        Protocol::GoogleCast => {
            let ours = active
                .as_ref()
                .and_then(|session| session.cast_session_id.clone());
            let existing = ours
                .as_deref()
                .map_or(castv2::Existing::Join, castv2::Existing::Only);
            // Record a session we open at once, so Stop can close it if startup
            // fails midway. Any other becomes ours only when our video plays.
            let mut launched = |id: &str| {
                *active = Some(ActiveSession {
                    device: device.clone(),
                    cast_session_id: Some(id.to_owned()),
                    ours: true,
                    lounge: None,
                });
            };
            let screen = castv2::youtube_screen(device.host, existing, &mut launched).await?;
            match lounge::Session::connect(&screen.screen_id, gate).await {
                Ok(session) => {
                    let ours = screen.origin == castv2::ScreenOrigin::Launched
                        || ours.as_ref() == Some(&screen.session_id);
                    Ok(started(session, Some(screen.session_id), ours))
                }
                // The user asked for this TV and its screen no longer answers:
                // casting would replace what it shows either way.
                Err(Error::ConnectionExpired) if screen.origin == castv2::ScreenOrigin::Joined => {
                    let closed = castv2::close_youtube(device.host, &screen.session_id).await?;
                    if closed == castv2::Closed::Replaced {
                        return Err(Error::ConnectionExpired);
                    }
                    let fresh = castv2::youtube_screen(
                        device.host,
                        castv2::Existing::Refuse,
                        &mut launched,
                    )
                    .await?;
                    let session = lounge::Session::connect(&fresh.screen_id, gate).await?;
                    Ok(started(session, Some(fresh.session_id), true))
                }
                Err(error) => Err(error),
            }
        }
    }
}

/// Whether a segment should be auto-skipped on Cast: configured as `AutoSkip`
/// and using `SegmentAction::Skip` (mute-only segments cannot be muted on TV).
fn should_cast_auto_skip(
    segment: &youtfast_core::model::Segment,
    categories: &youtfast_core::model::SponsorCategories,
) -> bool {
    categories.behavior_for(&segment.category) == youtfast_core::model::SponsorBehavior::AutoSkip
        && segment.action == youtfast_core::model::SegmentAction::Skip
}

/// Seconds until the next skippable segment starts, to space out checks.
pub(crate) fn next_segment_in(
    position: f64,
    segments: &[youtfast_core::model::Segment],
    categories: &youtfast_core::model::SponsorCategories,
) -> Option<f64> {
    if !position.is_finite() || position < 0.0 {
        return None;
    }
    segments
        .iter()
        .filter(|segment| {
            should_cast_auto_skip(segment, categories)
                && segment.start.is_finite()
                && segment.start > position
        })
        .map(|segment| segment.start - position)
        .min_by(f64::total_cmp)
}

pub(crate) fn sponsor_target(
    position: f64,
    segments: &[youtfast_core::model::Segment],
    categories: &youtfast_core::model::SponsorCategories,
) -> Option<f64> {
    if !position.is_finite() || position < 0.0 {
        return None;
    }
    segments
        .iter()
        .filter(|segment| {
            should_cast_auto_skip(segment, categories)
                && segment.start.is_finite()
                && segment.end.is_finite()
                && segment.start >= 0.0
                && segment.end > segment.start
                && position >= segment.start
                && position + 2.0 < segment.end
        })
        .map(|segment| segment.end)
        .max_by(f64::total_cmp)
}

/// Keep both routes when a TV advertises DIAL and Cast: either service can
/// fail independently, and the user must be able to try the other one.
fn merge_discovery(
    cast: Result<Vec<Device>, Error>,
    dial: Result<Vec<Device>, Error>,
) -> Result<Vec<Device>, Error> {
    let cast_error = cast.as_ref().err().copied();
    let dial_error = dial.as_ref().err().copied();
    let mut found = dial.unwrap_or_default();
    for device in cast.unwrap_or_default() {
        if !found
            .iter()
            .any(|known| known.host == device.host && known.protocol == device.protocol)
        {
            found.push(device);
        }
    }
    let shared_hosts: Vec<_> = found
        .iter()
        .filter(|device| {
            found
                .iter()
                .any(|other| other.host == device.host && other.protocol != device.protocol)
        })
        .map(|device| device.host)
        .collect();
    for device in &mut found {
        if shared_hosts.contains(&device.host) {
            device.name.push_str(match device.protocol {
                Protocol::GoogleCast => " (Google Cast)",
                Protocol::YouTube { .. } => " (YouTube TV)",
                Protocol::Linked { .. } => " (TV code)",
            });
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name).then(a.host.cmp(&b.host)));
    if found.is_empty()
        && let Some(error) = dial_error.or(cast_error)
    {
        return Err(error);
    }
    Ok(found)
}

fn valid_video_id(video: &str) -> bool {
    video.len() == 11
        && video
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

/// Linked TVs are reached through YouTube; every other target must be local.
fn reachable(device: &Device) -> bool {
    matches!(device.protocol, Protocol::Linked { .. }) || local_address(device.host)
}

fn local_address(host: IpAddr) -> bool {
    match host {
        IpAddr::V4(host) => host.is_private() || host.is_link_local(),
        IpAddr::V6(host) => host.is_unique_local() || host.is_unicast_link_local(),
    }
}

#[cfg(test)]
mod tests;
