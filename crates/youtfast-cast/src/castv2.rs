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
use protocol::{
    MdxStatus, ReceiverStatus, RequestId, YouTubeApp, YouTubeState, check_request_id, mdx_message,
    parse_receiver_status,
};
pub(super) use protocol::{clean_name, is_video_receiver};
use wire::{Message, decode_message, encode_message};

mod protocol;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ScreenOrigin {
    Joined,
    /// The TV answered our launch with it: the session is ours.
    Launched,
    /// It appeared after our launch without answering it: another sender may
    /// have opened it.
    Unclaimed,
}

/// Which YouTube session already on the TV may be used. Any other is another
/// sender's and is left alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Existing<'a> {
    /// The user chose this TV now, whatever it shows.
    Join,
    /// Reconnecting to the session that was ours.
    Only(&'a str),
    Refuse,
}

impl Existing<'_> {
    fn allows(self, session: &str) -> bool {
        match self {
            Self::Join => true,
            Self::Only(ours) => session == ours,
            Self::Refuse => false,
        }
    }
}

/// How a session asked to close is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Closed {
    Ended,
    /// Another sender's session took its place and keeps running.
    Replaced,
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
    Level(f64),
    Muted(bool),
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
/// `launched` gets the ID of the session the TV opened for this call as soon as
/// it exists, so it can still be closed when a later step fails.
pub(super) async fn youtube_screen(
    host: IpAddr,
    existing: Existing<'_>,
    launched: impl FnMut(&str),
) -> Result<YouTubeScreen, Error> {
    let mut channel = connect_until(host, Instant::now() + CONNECT_TIMEOUT).await?;
    channel.youtube_screen(existing, launched).await
}

/// Stops the YouTube session `expected` on `host`. A different one belongs to
/// another sender and is left running: STOP is not sent.
pub(super) async fn close_youtube(host: IpAddr, expected: &str) -> Result<Closed, Error> {
    let mut channel = connect_until(host, Instant::now() + CONNECT_TIMEOUT).await?;
    channel.close_youtube(expected).await
}

/// Adjusts or sets the Cast receiver's volume or mute state, returning the
/// receiver's confirmed volume level (`0.0..=1.0`) when reported.
pub(super) async fn set_volume(host: IpAddr, change: Volume) -> Result<Option<f64>, Error> {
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

enum RecvOutcome<T> {
    Matched(T),
    Deadline,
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

    async fn youtube_screen(
        &mut self,
        existing: Existing<'_>,
        mut launched: impl FnMut(&str),
    ) -> Result<YouTubeScreen, Error> {
        let status = self.receiver_status(Instant::now() + IO_TIMEOUT).await?;
        let (app, origin) = match status.youtube {
            YouTubeState::Ready(app) => (app, ScreenOrigin::Joined),
            YouTubeState::Initializing(_) => {
                let (app, _) = self
                    .wait_for_youtube_ready(None, false, Instant::now() + LAUNCH_TIMEOUT)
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
                // Only a new cast may go on with a session that is not the
                // answer; it stays unclaimed until our video plays in it.
                let answer_only = existing != Existing::Join;
                let (app, answered) = self
                    .wait_for_youtube_ready(Some(rid), answer_only, deadline)
                    .await?;
                if answered {
                    launched(&app.session_id);
                    (app, ScreenOrigin::Launched)
                } else {
                    (app, ScreenOrigin::Unclaimed)
                }
            }
        };
        if origin == ScreenOrigin::Joined && !existing.allows(&app.session_id) {
            return Err(Error::ConnectionExpired);
        }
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

    /// Waits for a YouTube session, and says whether it answers `launch_rid`.
    /// With `answer_only`, others are ignored.
    async fn wait_for_youtube_ready(
        &mut self,
        launch_rid: Option<u64>,
        answer_only: bool,
        deadline: Instant,
    ) -> Result<(YouTubeApp, bool), Error> {
        // Some receivers answer LAUNCH before the transport is ready, then
        // supply it in a broadcast. Only the answered session can complete it.
        let mut initializing = None;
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
                        let answered = match launch_rid.map(|rid| check_request_id(json, rid)) {
                            Some(RequestId::Invalid) => return Err(Error::InvalidResponse),
                            Some(RequestId::Matches) => true,
                            Some(RequestId::Broadcast) if initializing.is_some() => {
                                if let YouTubeState::Ready(app) =
                                    parse_receiver_status(json)?.youtube
                                    && initializing.as_ref() == Some(&app.session_id)
                                {
                                    return Ok(Some((app, true)));
                                }
                                return Ok(None);
                            }
                            _ if answer_only || initializing.is_some() => return Ok(None),
                            _ => false,
                        };
                        match parse_receiver_status(json)?.youtube {
                            YouTubeState::Initializing(id) if answered => initializing = id,
                            YouTubeState::Ready(app) => return Ok(Some((app, answered))),
                            _ => {}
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

    async fn close_youtube(&mut self, expected: &str) -> Result<Closed, Error> {
        let status = self.receiver_status(Instant::now() + IO_TIMEOUT).await?;
        let app = match status.youtube {
            YouTubeState::Absent => return Ok(Closed::Ended),
            YouTubeState::Initializing(_) => return Err(Error::Failed),
            YouTubeState::Ready(app) => app,
        };
        if app.session_id != expected {
            return Ok(Closed::Replaced);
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
                                return Ok(Some(Closed::Ended));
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

    async fn set_volume(&mut self, change: Volume) -> Result<Option<f64>, Error> {
        let status = self.receiver_status(Instant::now() + IO_TIMEOUT).await?;
        let volume = status.volume.ok_or(Error::VolumeUnavailable)?;
        if volume.fixed {
            return Err(Error::VolumeUnavailable);
        }
        let (body, expected_level, expected_muted) = match change {
            Volume::Delta(delta) => {
                if !delta.is_finite() {
                    return Err(Error::InvalidRequest);
                }
                let current = volume.level.ok_or(Error::VolumeUnavailable)?;
                let target = (current + delta).clamp(0.0, 1.0);
                (
                    json!({ "level": target, "muted": false }),
                    Some(target),
                    None,
                )
            }
            Volume::Level(level) => {
                if !level.is_finite() {
                    return Err(Error::InvalidRequest);
                }
                let target = level.clamp(0.0, 1.0);
                (
                    json!({ "level": target, "muted": false }),
                    Some(target),
                    None,
                )
            }
            Volume::Muted(muted) => (json!({ "muted": muted }), None, Some(muted)),
        };
        let deadline = Instant::now() + IO_TIMEOUT;
        let rid = self.next_request_id();
        self.send_json(
            RECEIVER_ID,
            NS_RECEIVER,
            &json!({ "type": "SET_VOLUME", "volume": body, "requestId": rid }),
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
                            let parsed = parse_receiver_status(json)?;
                            return Ok(Some(
                                parsed.volume.and_then(|v| v.level).or(expected_level),
                            ));
                        }
                        RequestId::Broadcast => {
                            let parsed = parse_receiver_status(json)?;
                            if let Some(vol) = parsed.volume {
                                let level_ok = expected_level.is_none_or(|target| {
                                    vol.level
                                        .is_some_and(|level| (level - target).abs() <= 0.02)
                                });
                                let muted_ok =
                                    expected_muted.is_none_or(|muted| vol.muted == Some(muted));
                                if level_ok && muted_ok {
                                    return Ok(Some(vol.level.or(expected_level)));
                                }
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

#[cfg(test)]
mod tests;
