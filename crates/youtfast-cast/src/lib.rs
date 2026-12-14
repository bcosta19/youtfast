//! Optional Google Cast adapter. `catt` owns discovery and the YouTube TV
//! protocol; no account cookies, raw helper output or TV addresses are saved.
//! A lazy worker serializes commands outside the UI and YouTube session runtime.

use std::net::IpAddr;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

const DEADLINE: Duration = Duration::from_secs(75);
/// A send also waits for ads and the TV's account picker before playback.
const START_DEADLINE: Duration = Duration::from_secs(150);
const CONFIRM_WAIT: Duration = Duration::from_secs(60);

use youtfast_youtube::backoff::RequestGate;

use catt::{confirmed, control_args, devices, run, start_args, target_args};

mod catt;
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Open,
    Scan,
    FindYouTube(String),
    Link(String),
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
    VolumeDown,
    VolumeUp,
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    MissingHelper,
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
            Self::MissingHelper => "Install catt to use Google Cast, then search again.",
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
    Disconnect,
    FindYouTube(IpAddr),
    Link(String),
    Start {
        device: Device,
        video: String,
        seconds: u32,
    },
    Control {
        device: Device,
        control: Control,
    },
}

pub enum Reply {
    /// The segment end skipped to, and seconds until the next segment starts.
    SponsorChecked(Result<Sponsor, Error>),
    Disconnected,
    Devices(Result<Vec<Device>, Error>),
    /// A search's merged list, with whether the Google Cast helper was
    /// missing: guidance beside the results, never the search's error.
    Scanned {
        devices: Result<Vec<Device>, Error>,
        helper_missing: bool,
    },
    Started {
        device: Device,
        video: String,
        result: Result<(), Error>,
    },
    Controlled {
        control: Control,
        result: Result<(), Error>,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sponsor {
    pub skipped: Option<f64>,
    pub next_in: Option<f64>,
}

pub struct Worker {
    commands: tokio::sync::mpsc::Sender<Request>,
    replies: mpsc::Receiver<Reply>,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Worker {
    pub fn start(ctx: egui::Context, gate: RequestGate) -> Result<Self, Error> {
        Self::start_program(ctx, "catt".into(), true, gate)
    }

    fn start_program(
        ctx: egui::Context,
        program: std::path::PathBuf,
        native_discovery: bool,
        gate: RequestGate,
    ) -> Result<Self, Error> {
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
                            let mut lounge = None;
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
                                        reply = execute_with_session(&program, request, &mut lounge, native_discovery, &gate) => reply,
                                    }
                                } else {
                                    execute_with_session(&program, request, &mut lounge, native_discovery, &gate).await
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
        // Do not let process exit race the runtime's cancellation of a helper.
        // This cancels pending commands; it never stops playback on the TV.
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Each operation has one deadline, including send plus confirmation. Dropping
/// a timed-out/cancelled future kills its helper through `kill_on_drop`.
#[cfg(test)]
async fn execute(program: &Path, request: Request) -> Reply {
    execute_with_session(program, request, &mut None, false, &RequestGate::default()).await
}

async fn execute_with_session(
    program: &Path,
    request: Request,
    lounge: &mut Option<(Device, lounge::Session)>,
    native_discovery: bool,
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
                if !reachable(&device) || start_args(&device, &video, 0).is_err() {
                    return Err(Error::InvalidRequest);
                }
                if !matches!(device.protocol, Protocol::GoogleCast) {
                    let (_, session) = lounge
                        .as_mut()
                        .filter(|(target, _)| target == &device)
                        .ok_or(Error::ConnectionExpired)?;
                    return session
                        .skip_sponsor(&video, &segments, &categories, &enabled)
                        .await;
                }
                let info = run(program, &target_args(&device, &["info", "--json-output"])).await?;
                let next_in = cast_position(&info, &video)?
                    .and_then(|position| next_segment_in(position, &segments, &categories));
                let Some(end) = cast_sponsor_target(&info, &video, &segments, &categories)? else {
                    return Ok(Sponsor {
                        skipped: None,
                        next_in,
                    });
                };
                if !enabled.load(std::sync::atomic::Ordering::Relaxed) {
                    return Ok(Sponsor::default());
                }
                let mut args = target_args(&device, &["seek"]);
                args.push(end.ceil().to_string());
                run(program, &args).await?;
                Ok(Sponsor {
                    skipped: Some(end),
                    next_in: next_segment_in(end, &segments, &categories),
                })
            })
            .await
            .unwrap_or(Err(Error::TimedOut));
            Reply::SponsorChecked(result)
        }
        Request::Disconnect => {
            *lounge = None;
            Reply::Disconnected
        }
        Request::Scan => {
            let merged = tokio::time::timeout(DEADLINE, async {
                let (cast, native) = tokio::join!(
                    async {
                        tokio::time::timeout(Duration::from_secs(20), async {
                            devices(&run(program, &["scan".into(), "--json-output".into()]).await?)
                        })
                        .await
                        .unwrap_or(Err(Error::TimedOut))
                    },
                    async {
                        if native_discovery {
                            dial::discover().await
                        } else {
                            Ok(Vec::new())
                        }
                    },
                );
                merge_discovery(cast, native)
            })
            .await;
            // A search that ran out of time never learned whether the
            // helper exists.
            let (devices, helper_missing) = merged.unwrap_or((Err(Error::TimedOut), false));
            Reply::Scanned {
                devices,
                helper_missing,
            }
        }
        Request::FindYouTube(host) => {
            Reply::Devices(dial::find(host).await.map(|device| vec![device]))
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
                let args = start_args(&device, &video, seconds)?;
                if !matches!(device.protocol, Protocol::GoogleCast) {
                    *lounge = None;
                    let session = lounge_session(&device, gate).await?;
                    *lounge = Some((device.clone(), session));
                    return lounge.as_mut().unwrap().1.play(&video, seconds).await;
                }
                run(program, &args).await?;
                // A successful `catt cast` alone is not evidence of playback.
                // Confirm the requested video, never an older TV session. Ads
                // and the TV's account picker can come first.
                let deadline = tokio::time::Instant::now() + CONFIRM_WAIT;
                while tokio::time::Instant::now() < deadline {
                    let info =
                        run(program, &target_args(&device, &["info", "--json-output"])).await?;
                    if confirmed(&info, &video)? {
                        return Ok(());
                    }
                    tokio::time::sleep(Duration::from_millis(750)).await;
                }
                Err(Error::Unconfirmed)
            })
            .await
            .unwrap_or(Err(Error::TimedOut));
            Reply::Started {
                device,
                video,
                result,
            }
        }
        Request::Control { device, control } => {
            let result = tokio::time::timeout(DEADLINE, async {
                if !reachable(&device) {
                    return Err(Error::InvalidRequest);
                }
                if !matches!(device.protocol, Protocol::GoogleCast) {
                    if control == Control::Stop {
                        // DIAL closes the app; without a stop link, or for a
                        // linked TV, the Lounge stops the video instead.
                        if let Protocol::YouTube { endpoint } = &device.protocol
                            && dial::stop(endpoint, device.host).await.is_ok()
                        {
                            *lounge = None;
                            return Ok(());
                        }
                        let (_, session) = lounge
                            .as_mut()
                            .filter(|(target, _)| target == &device)
                            .ok_or(Error::ConnectionExpired)?;
                        session.control(Control::Stop).await?;
                        *lounge = None;
                        return Ok(());
                    }
                    let (_, session) = lounge
                        .as_mut()
                        .filter(|(target, _)| target == &device)
                        .ok_or(Error::ConnectionExpired)?;
                    return session.control(control).await;
                }
                run(program, &control_args(&device, control)).await?;
                Ok(())
            })
            .await
            .unwrap_or(Err(Error::TimedOut));
            Reply::Controlled { control, result }
        }
    }
}

/// Joins a YouTube app already on screen, so the TV keeps what it shows;
/// otherwise (or when that screen refuses a session) launches it fresh.
async fn lounge_session(device: &Device, gate: &RequestGate) -> Result<lounge::Session, Error> {
    let endpoint = match &device.protocol {
        Protocol::Linked { screen } => {
            return lounge::Session::connect(screen, gate).await;
        }
        Protocol::YouTube { endpoint } => endpoint,
        Protocol::GoogleCast => return Err(Error::InvalidRequest),
    };
    if let Some(screen) = dial::running_screen(endpoint, device.host).await? {
        match lounge::Session::connect(&screen, gate).await {
            Ok(session) => return Ok(session),
            Err(Error::YouTubePaused) => return Err(Error::YouTubePaused),
            Err(_) => (),
        }
    }
    let screen = dial::launch(endpoint, device.host).await?;
    lounge::Session::connect(&screen, gate).await
}

/// The playing position of the requested video, if the TV reports one.
fn cast_position(json: &[u8], video: &str) -> Result<Option<f64>, Error> {
    let info: serde_json::Value =
        serde_json::from_slice(json).map_err(|_| Error::InvalidResponse)?;
    Ok(confirmed(json, video)?
        .then(|| info["current_time"].as_f64())
        .flatten())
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

/// Fail closed on another video, live streams, pause or missing seek telemetry.
/// catt does not expose a reliable separate advertisement flag.
fn cast_sponsor_target(
    json: &[u8],
    video: &str,
    segments: &[youtfast_core::model::Segment],
    categories: &youtfast_core::model::SponsorCategories,
) -> Result<Option<f64>, Error> {
    let info: serde_json::Value =
        serde_json::from_slice(json).map_err(|_| Error::InvalidResponse)?;
    if !confirmed(json, video)?
        || info["stream_type"] != "BUFFERED"
        || info["supported_media_commands"]
            .as_u64()
            .is_none_or(|commands| commands & 2 == 0)
    {
        return Ok(None);
    }
    Ok(info["current_time"]
        .as_f64()
        .and_then(|position| sponsor_target(position, segments, categories)))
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
/// A missing Google Cast helper is never the search's error: it explains
/// the missing Cast devices as guidance beside the list, and a native
/// discovery failure stays visible instead of being blamed on the helper.
/// Returns the merged list and whether the helper was missing.
fn merge_discovery(
    cast: Result<Vec<Device>, Error>,
    native: Result<Vec<Device>, Error>,
) -> (Result<Vec<Device>, Error>, bool) {
    let cast_error = cast.as_ref().err().copied();
    let native_error = native.as_ref().err().copied();
    let helper_missing = cast_error == Some(Error::MissingHelper);
    let mut found = native.unwrap_or_default();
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
    let error = if found.is_empty() {
        if helper_missing {
            native_error
        } else {
            cast_error.or(native_error)
        }
    } else {
        None
    };
    let devices = match error {
        Some(error) => Err(error),
        None => Ok(found),
    };
    (devices, helper_missing)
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
