//! Native Google Cast v2 transport over TLS on port 8009.
//!
//! Only local Cast device control lives here: probing port 8009, launching or
//! joining the YouTube receiver (`233637DE`) to read its Lounge `screenId`,
//! closing YouTube, and adjusting receiver volume. Playback, seeking and queue
//! management stay on YouTube's Lounge transport (`lounge.rs`).
//!
//! No account cookies, credentials or Lounge tokens ever cross this channel.
//! Every TCP/TLS connection is gated on [`local_address`].

use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::Instant;
use tokio_rustls::{TlsConnector, client::TlsStream};

use super::{Error, local_address};
use wire::{Message, decode_message, encode_message};

mod wire;

pub(super) const PORT: u16 = 8009;
const MAX_FRAME: usize = 256 * 1024;
const MAX_MESSAGES: usize = 128;
const MAX_SCREEN_ID: usize = 1024;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(4);
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const IO_TIMEOUT: Duration = Duration::from_secs(6);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);
const MDX_TIMEOUT: Duration = Duration::from_secs(30);
const MDX_POLL_STEP: Duration = Duration::from_secs(2);
const MDX_RETRY_WAIT: Duration = Duration::from_millis(750);

const SENDER_ID: &str = "sender-0";
const RECEIVER_ID: &str = "receiver-0";
const YOUTUBE_APP_ID: &str = "233637DE";

const NS_CONNECTION: &str = "urn:x-cast:com.google.cast.tp.connection";
const NS_HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
const NS_RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
const NS_MDX: &str = "urn:x-cast:com.google.youtube.mdx";

/// Capability bit in Cast mDNS `ca` TXT records indicating video output.
const CAP_VIDEO_OUT: u64 = 1 << 0;
/// Capability bit in Cast mDNS `ca` TXT records indicating a speaker group.
const CAP_MULTIZONE_GROUP: u64 = 1 << 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ScreenOrigin {
    Joined,
    Launched,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct YouTubeScreen {
    pub screen_id: String,
    pub session_id: String,
    pub origin: ScreenOrigin,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Volume {
    Delta(f64),
}

/// Google Cast receivers present self-signed device certificates whose subject
/// does not match the LAN IP address. This verifier stays confined to this
/// module, and every connection using it is gated on [`local_address`].
#[derive(Debug)]
struct SelfSigned(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for SelfSigned {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

static TLS: LazyLock<Option<TlsConnector>> = LazyLock::new(|| {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .ok()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(SelfSigned(provider)))
        .with_no_client_auth();
    Some(TlsConnector::from(Arc::new(config)))
});

/// Whether a discovered Google Cast service can display video.
pub(super) fn is_video_receiver(capabilities: Option<&str>, model: Option<&str>) -> bool {
    if let Some(caps) = capabilities.and_then(|raw| raw.trim().parse::<u64>().ok())
        && (caps & CAP_VIDEO_OUT == 0 || caps & CAP_MULTIZONE_GROUP != 0)
    {
        return false;
    }
    !audio_only_model(model)
}

/// Fallback speaker filter when an mDNS advert omits the `ca` capability mask.
fn audio_only_model(model: Option<&str>) -> bool {
    model.is_some_and(|model| {
        // Exact names: "Google Home Hub" (Nest Hub) has a screen.
        [
            "google home",
            "google home mini",
            "google home max",
            "google nest mini",
            "nest audio",
            "google nest audio",
            "chromecast audio",
            "google nest wifi point",
        ]
        .contains(&model.trim().to_ascii_lowercase().as_str())
    })
}

/// Sanitizes a discovered friendly name for UI display.
pub(super) fn clean_name(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).take(100).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "Google Cast".into()
    } else {
        trimmed.into()
    }
}

/// Probes whether `host` answers Google Cast v2 receiver status on port 8009.
pub(super) async fn answers(host: IpAddr) -> bool {
    if !local_address(host) {
        return false;
    }
    let deadline = Instant::now() + PROBE_TIMEOUT;
    matches!(
        tokio::time::timeout_at(deadline, async {
            let mut channel = connect_until(host, deadline).await?;
            channel.probe(deadline).await
        })
        .await,
        Ok(Ok(()))
    )
}

/// Launches or joins the YouTube Cast app (`233637DE`) and returns its Lounge
/// `screenId`, Cast `sessionId` and whether an existing session was joined.
pub(super) async fn youtube_screen(host: IpAddr) -> Result<YouTubeScreen, Error> {
    let mut channel = connect_until(host, Instant::now() + CONNECT_TIMEOUT).await?;
    channel.youtube_screen().await
}

/// Stops the YouTube app on `host` if it is running. When `expected_session`
/// is provided, refuses to stop a different session owned by another sender.
pub(super) async fn close_youtube(
    host: IpAddr,
    expected_session: Option<&str>,
) -> Result<(), Error> {
    let mut channel = connect_until(host, Instant::now() + CONNECT_TIMEOUT).await?;
    channel.close_youtube(expected_session).await
}

/// Adjusts the Cast receiver's volume.
pub(super) async fn set_volume(host: IpAddr, change: Volume) -> Result<(), Error> {
    let mut channel = connect_until(host, Instant::now() + CONNECT_TIMEOUT).await?;
    channel.set_volume(change).await
}

async fn connect_until(
    host: IpAddr,
    deadline: Instant,
) -> Result<Channel<TlsStream<TcpStream>>, Error> {
    if !local_address(host) {
        return Err(Error::InvalidRequest);
    }
    let connector = TLS.clone().ok_or(Error::Unavailable)?;
    let addr = SocketAddr::new(host, PORT);
    let stream = tokio::time::timeout_at(deadline, async {
        let tcp = TcpStream::connect(addr).await.map_err(|_| Error::Failed)?;
        let _ = tcp.set_nodelay(true);
        connector
            .connect(ServerName::IpAddress(host.into()), tcp)
            .await
            .map_err(|_| Error::Failed)
    })
    .await
    .map_err(|_| Error::TimedOut)??;
    let mut channel = Channel::new(stream);
    channel.connect_destination(RECEIVER_ID, deadline).await?;
    Ok(channel)
}

#[derive(Debug, PartialEq, Eq)]
struct YouTubeApp {
    session_id: String,
    transport_id: String,
}

#[derive(Debug, PartialEq, Eq)]
enum YouTubeState {
    Absent,
    Initializing,
    Ready(YouTubeApp),
}

#[derive(Debug, PartialEq)]
struct ReceiverVolume {
    level: Option<f64>,
    fixed: bool,
}

#[derive(Debug, PartialEq)]
struct ReceiverStatus {
    youtube: YouTubeState,
    volume: Option<ReceiverVolume>,
}

enum RecvOutcome<T> {
    Matched(T),
    Deadline,
}

enum MdxStatus {
    Ignored,
    Pending,
    Ready(String),
}

enum RequestId {
    Matches,
    Broadcast,
    Other,
    Invalid,
}

fn check_request_id(json: &Value, expected: u64) -> RequestId {
    match json.get("requestId") {
        None => RequestId::Broadcast,
        Some(value) => match value.as_u64() {
            Some(id) if id == expected => RequestId::Matches,
            Some(0) => RequestId::Broadcast,
            Some(_) => RequestId::Other,
            None => RequestId::Invalid,
        },
    }
}

struct Channel<S> {
    stream: S,
    read_buf: Vec<u8>,
    next_id: u64,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Channel<S> {
    fn new(stream: S) -> Self {
        Self {
            stream,
            read_buf: Vec::new(),
            next_id: 1,
        }
    }

    fn next_request_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    async fn connect_destination(
        &mut self,
        destination: &str,
        deadline: Instant,
    ) -> Result<(), Error> {
        self.send_json(
            destination,
            NS_CONNECTION,
            &json!({ "type": "CONNECT" }),
            deadline,
        )
        .await
    }

    async fn send_json(
        &mut self,
        destination: &str,
        namespace: &str,
        payload: &Value,
        deadline: Instant,
    ) -> Result<(), Error> {
        let text = serde_json::to_string(payload).map_err(|_| Error::InvalidRequest)?;
        let frame = encode_message(SENDER_ID, destination, namespace, &text)?;
        let header = u32::try_from(frame.len())
            .map_err(|_| Error::InvalidRequest)?
            .to_be_bytes();
        let write_deadline = (Instant::now() + IO_TIMEOUT).min(deadline);
        tokio::time::timeout_at(write_deadline, async {
            self.stream
                .write_all(&header)
                .await
                .map_err(|_| Error::Failed)?;
            self.stream
                .write_all(&frame)
                .await
                .map_err(|_| Error::Failed)?;
            self.stream.flush().await.map_err(|_| Error::Failed)
        })
        .await
        .map_err(|_| Error::TimedOut)?
    }

    /// Cancel-safe frame read: partial bytes stay in `self.read_buf` if a
    /// surrounding timeout cancels this future.
    async fn read_frame(&mut self) -> Result<Message, Error> {
        let mut scratch = [0u8; 4096];
        loop {
            let max_read = if self.read_buf.len() >= 4 {
                let len = u32::from_be_bytes([
                    self.read_buf[0],
                    self.read_buf[1],
                    self.read_buf[2],
                    self.read_buf[3],
                ]) as usize;
                if len == 0 || len > MAX_FRAME {
                    return Err(Error::InvalidResponse);
                }
                let total = 4 + len;
                if self.read_buf.len() >= total {
                    let message = decode_message(&self.read_buf[4..total]);
                    self.read_buf.drain(..total);
                    return message;
                }
                (total - self.read_buf.len()).min(scratch.len())
            } else {
                4 - self.read_buf.len()
            };
            let n = self
                .stream
                .read(&mut scratch[..max_read])
                .await
                .map_err(|_| Error::Failed)?;
            if n == 0 {
                return Err(Error::Failed);
            }
            self.read_buf.extend_from_slice(&scratch[..n]);
        }
    }

    /// Reads until `accept` matches or `deadline` expires. Distinguishes a
    /// clean receive deadline (`RecvOutcome::Deadline`, safe to keep reading
    /// on the channel) from transport or write errors (`Err`, must drop the
    /// channel).
    async fn recv_until_outcome<T>(
        &mut self,
        deadline: Instant,
        mut accept: impl FnMut(&Message, &Value) -> Result<Option<T>, Error>,
    ) -> Result<RecvOutcome<T>, Error> {
        for _ in 0..MAX_MESSAGES {
            if Instant::now() >= deadline {
                return Ok(RecvOutcome::Deadline);
            }
            let message = match tokio::time::timeout_at(deadline, self.read_frame()).await {
                Ok(result) => result?,
                Err(_) => return Ok(RecvOutcome::Deadline),
            };
            let Some(payload) = &message.payload else {
                continue;
            };
            let json: Value = serde_json::from_str(payload).map_err(|_| Error::InvalidResponse)?;
            if message.namespace == NS_HEARTBEAT {
                if json["type"] == "PING" {
                    self.send_json(
                        &message.source,
                        NS_HEARTBEAT,
                        &json!({ "type": "PONG" }),
                        deadline,
                    )
                    .await?;
                }
                continue;
            }
            if message.source == RECEIVER_ID
                && message.namespace == NS_CONNECTION
                && json["type"] == "CLOSE"
            {
                return Err(Error::ConnectionExpired);
            }
            if let Some(result) = accept(&message, &json)? {
                return Ok(RecvOutcome::Matched(result));
            }
        }
        Err(Error::InvalidResponse)
    }

    async fn recv_until<T>(
        &mut self,
        deadline: Instant,
        accept: impl FnMut(&Message, &Value) -> Result<Option<T>, Error>,
    ) -> Result<T, Error> {
        match self.recv_until_outcome(deadline, accept).await? {
            RecvOutcome::Matched(value) => Ok(value),
            RecvOutcome::Deadline => Err(Error::TimedOut),
        }
    }

    async fn receiver_status(&mut self, deadline: Instant) -> Result<ReceiverStatus, Error> {
        let rid = self.next_request_id();
        self.send_json(
            RECEIVER_ID,
            NS_RECEIVER,
            &json!({ "type": "GET_STATUS", "requestId": rid }),
            deadline,
        )
        .await?;
        self.recv_until(deadline, |msg, json| {
            if msg.source == RECEIVER_ID && msg.namespace == NS_RECEIVER {
                match json["type"].as_str() {
                    Some("RECEIVER_STATUS") => match check_request_id(json, rid) {
                        RequestId::Matches => return Ok(Some(parse_receiver_status(json)?)),
                        RequestId::Invalid => return Err(Error::InvalidResponse),
                        RequestId::Broadcast | RequestId::Other => {}
                    },
                    Some("INVALID_REQUEST") => match check_request_id(json, rid) {
                        RequestId::Matches => return Err(Error::Failed),
                        RequestId::Invalid => return Err(Error::InvalidResponse),
                        RequestId::Broadcast | RequestId::Other => {}
                    },
                    _ => {}
                }
            }
            Ok(None)
        })
        .await
    }

    async fn probe(&mut self, deadline: Instant) -> Result<(), Error> {
        self.receiver_status(deadline).await?;
        Ok(())
    }

    async fn youtube_screen(&mut self) -> Result<YouTubeScreen, Error> {
        let status = self.receiver_status(Instant::now() + IO_TIMEOUT).await?;
        let (app, origin) = match status.youtube {
            YouTubeState::Ready(app) => (app, ScreenOrigin::Joined),
            YouTubeState::Initializing => {
                let app = self
                    .wait_for_youtube_ready(None, Instant::now() + LAUNCH_TIMEOUT)
                    .await?;
                (app, ScreenOrigin::Joined)
            }
            YouTubeState::Absent => {
                let deadline = Instant::now() + LAUNCH_TIMEOUT;
                let rid = self.next_request_id();
                self.send_json(
                    RECEIVER_ID,
                    NS_RECEIVER,
                    &json!({
                        "type": "LAUNCH",
                        "appId": YOUTUBE_APP_ID,
                        "requestId": rid,
                    }),
                    deadline,
                )
                .await?;
                let app = self.wait_for_youtube_ready(Some(rid), deadline).await?;
                (app, ScreenOrigin::Launched)
            }
        };
        let mdx_deadline = Instant::now() + MDX_TIMEOUT;
        self.connect_destination(&app.transport_id, mdx_deadline)
            .await?;
        let screen_id = self
            .fetch_mdx_screen(&app.transport_id, mdx_deadline)
            .await?;
        Ok(YouTubeScreen {
            screen_id,
            session_id: app.session_id,
            origin,
        })
    }

    async fn wait_for_youtube_ready(
        &mut self,
        launch_rid: Option<u64>,
        deadline: Instant,
    ) -> Result<YouTubeApp, Error> {
        self.recv_until(deadline, |msg, json| {
            if msg.source == RECEIVER_ID && msg.namespace == NS_RECEIVER {
                match json["type"].as_str() {
                    Some("LAUNCH_ERROR") => {
                        if let Some(rid) = launch_rid {
                            match check_request_id(json, rid) {
                                RequestId::Matches | RequestId::Broadcast => {
                                    return Err(Error::Failed);
                                }
                                RequestId::Invalid => return Err(Error::InvalidResponse),
                                RequestId::Other => {}
                            }
                        }
                    }
                    Some("RECEIVER_STATUS") => {
                        if let Some(rid) = launch_rid
                            && matches!(check_request_id(json, rid), RequestId::Invalid)
                        {
                            return Err(Error::InvalidResponse);
                        }
                        if let YouTubeState::Ready(app) = parse_receiver_status(json)?.youtube {
                            return Ok(Some(app));
                        }
                    }
                    _ => {}
                }
            }
            Ok(None)
        })
        .await
        .map_err(|error| match error {
            Error::TimedOut => Error::Unconfirmed,
            error => error,
        })
    }

    async fn fetch_mdx_screen(
        &mut self,
        transport_id: &str,
        deadline: Instant,
    ) -> Result<String, Error> {
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(Error::Unconfirmed);
            }
            self.send_json(
                transport_id,
                NS_MDX,
                &json!({ "type": "getMdxSessionStatus" }),
                deadline,
            )
            .await?;
            let step_deadline = (now + MDX_POLL_STEP).min(deadline);
            match self
                .recv_until_outcome(step_deadline, |msg, json| {
                    match mdx_message(msg, json, transport_id)? {
                        MdxStatus::Ignored => Ok(None),
                        MdxStatus::Pending => Ok(Some(None)),
                        MdxStatus::Ready(screen) => Ok(Some(Some(screen))),
                    }
                })
                .await?
            {
                RecvOutcome::Matched(Some(screen)) => return Ok(screen),
                RecvOutcome::Matched(None) => {
                    let wait_until = (Instant::now() + MDX_RETRY_WAIT).min(deadline);
                    match self
                        .recv_until_outcome(wait_until, |msg, json| {
                            match mdx_message(msg, json, transport_id)? {
                                MdxStatus::Ready(screen) => Ok(Some(screen)),
                                MdxStatus::Ignored | MdxStatus::Pending => Ok(None),
                            }
                        })
                        .await?
                    {
                        RecvOutcome::Matched(screen) => return Ok(screen),
                        RecvOutcome::Deadline => continue,
                    }
                }
                RecvOutcome::Deadline => continue,
            }
        }
    }

    async fn close_youtube(&mut self, expected_session: Option<&str>) -> Result<(), Error> {
        let status = self.receiver_status(Instant::now() + IO_TIMEOUT).await?;
        let app = match status.youtube {
            YouTubeState::Absent => return Ok(()),
            YouTubeState::Initializing => return Err(Error::Failed),
            YouTubeState::Ready(app) => app,
        };
        if let Some(expected) = expected_session
            && app.session_id != expected
        {
            return Err(Error::ConnectionExpired);
        }
        let target_session = app.session_id;
        let deadline = Instant::now() + IO_TIMEOUT;
        let rid = self.next_request_id();
        self.send_json(
            RECEIVER_ID,
            NS_RECEIVER,
            &json!({
                "type": "STOP",
                "sessionId": target_session,
                "requestId": rid,
            }),
            deadline,
        )
        .await?;
        self.recv_until(deadline, |msg, json| {
            if msg.source == RECEIVER_ID && msg.namespace == NS_RECEIVER {
                match json["type"].as_str() {
                    Some("INVALID_REQUEST") => match check_request_id(json, rid) {
                        RequestId::Matches => return Err(Error::Failed),
                        RequestId::Invalid => return Err(Error::InvalidResponse),
                        RequestId::Broadcast | RequestId::Other => {}
                    },
                    Some("RECEIVER_STATUS") => match check_request_id(json, rid) {
                        RequestId::Invalid => return Err(Error::InvalidResponse),
                        RequestId::Matches | RequestId::Broadcast => {
                            let parsed = parse_receiver_status(json)?;
                            let still_ours = matches!(
                                parsed.youtube,
                                YouTubeState::Ready(ref active)
                                    if active.session_id == target_session
                            );
                            if !still_ours {
                                return Ok(Some(()));
                            }
                        }
                        RequestId::Other => {}
                    },
                    _ => {}
                }
            }
            Ok(None)
        })
        .await
    }

    async fn set_volume(&mut self, change: Volume) -> Result<(), Error> {
        let status = self.receiver_status(Instant::now() + IO_TIMEOUT).await?;
        let volume = status.volume.ok_or(Error::VolumeUnavailable)?;
        if volume.fixed {
            return Err(Error::VolumeUnavailable);
        }
        let target = match change {
            Volume::Delta(delta) => {
                if !delta.is_finite() {
                    return Err(Error::InvalidRequest);
                }
                let current = volume.level.ok_or(Error::VolumeUnavailable)?;
                (current + delta).clamp(0.0, 1.0)
            }
        };
        let deadline = Instant::now() + IO_TIMEOUT;
        let rid = self.next_request_id();
        self.send_json(
            RECEIVER_ID,
            NS_RECEIVER,
            &json!({
                "type": "SET_VOLUME",
                "volume": { "level": target, "muted": false },
                "requestId": rid,
            }),
            deadline,
        )
        .await?;
        self.recv_until(deadline, |msg, json| {
            if msg.source == RECEIVER_ID && msg.namespace == NS_RECEIVER {
                match json["type"].as_str() {
                    Some("INVALID_REQUEST") => match check_request_id(json, rid) {
                        RequestId::Matches => return Err(Error::VolumeUnavailable),
                        RequestId::Invalid => return Err(Error::InvalidResponse),
                        RequestId::Broadcast | RequestId::Other => {}
                    },
                    Some("RECEIVER_STATUS") => match check_request_id(json, rid) {
                        RequestId::Invalid => return Err(Error::InvalidResponse),
                        RequestId::Matches => {
                            let _ = parse_receiver_status(json)?;
                            return Ok(Some(()));
                        }
                        RequestId::Broadcast => {
                            let parsed = parse_receiver_status(json)?;
                            if parsed
                                .volume
                                .and_then(|vol| vol.level)
                                .is_some_and(|level| (level - target).abs() <= 0.02)
                            {
                                return Ok(Some(()));
                            }
                        }
                        RequestId::Other => {}
                    },
                    _ => {}
                }
            }
            Ok(None)
        })
        .await
    }
}

fn mdx_message(msg: &Message, json: &Value, transport_id: &str) -> Result<MdxStatus, Error> {
    if msg.source != transport_id {
        return Ok(MdxStatus::Ignored);
    }
    if msg.namespace == NS_CONNECTION && json["type"] == "CLOSE" {
        return Err(Error::ConnectionExpired);
    }
    if msg.namespace == NS_MDX && json["type"] == "mdxSessionStatus" {
        if let Some(screen) = json["data"]["screenId"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= MAX_SCREEN_ID)
        {
            return Ok(MdxStatus::Ready(screen.to_owned()));
        }
        return Ok(MdxStatus::Pending);
    }
    Ok(MdxStatus::Ignored)
}

fn parse_receiver_status(json: &Value) -> Result<ReceiverStatus, Error> {
    let status = json
        .get("status")
        .and_then(Value::as_object)
        .ok_or(Error::InvalidResponse)?;
    let youtube = match status.get("applications") {
        None | Some(Value::Null) => YouTubeState::Absent,
        Some(Value::Array(apps)) => {
            let mut found = YouTubeState::Absent;
            for app in apps {
                let obj = app.as_object().ok_or(Error::InvalidResponse)?;
                if obj.get("appId").and_then(Value::as_str) != Some(YOUTUBE_APP_ID) {
                    continue;
                }
                let session_id = obj
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                let transport_id = obj
                    .get("transportId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                found = match (session_id, transport_id) {
                    (Some(session_id), Some(transport_id)) => YouTubeState::Ready(YouTubeApp {
                        session_id: session_id.to_owned(),
                        transport_id: transport_id.to_owned(),
                    }),
                    _ => YouTubeState::Initializing,
                };
                break;
            }
            found
        }
        Some(_) => return Err(Error::InvalidResponse),
    };
    let volume = match status.get("volume") {
        None | Some(Value::Null) => None,
        Some(Value::Object(vol)) => Some(ReceiverVolume {
            level: vol
                .get("level")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && (0.0..=1.0).contains(v)),
            fixed: vol.get("controlType").and_then(Value::as_str) == Some("fixed"),
        }),
        Some(_) => return Err(Error::InvalidResponse),
    };
    Ok(ReceiverStatus { youtube, volume })
}

#[cfg(test)]
mod tests;
