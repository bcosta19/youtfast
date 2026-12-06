//! YouTube on TV's Lounge transport. This is independent of the InnerTube
//! account session: pairing identifiers and tokens live only in this worker.
//! Protocol references: ytcast/youtube/remote.go and casttube/YouTubeSession.py.
//! No browser data, cookies, response bodies or transport errors are exported.

use std::time::Duration;

use serde_json::Value;
use youtfast_youtube::backoff::{RequestGate, RequestIntent};

use super::{Control, Error, Sponsor};

const BASE: &str = "https://www.youtube.com/api/lounge";
const LIMIT: usize = 256 * 1024;

#[derive(Default)]
struct Status {
    video: Option<String>,
    state: Option<i64>,
    seconds: Option<f64>,
    volume: Option<f64>,
    ad: bool,
}

impl Status {
    fn playing(&self, video: &str) -> bool {
        self.video.as_deref() == Some(video) && self.state == Some(1)
    }

    fn sponsor_target(
        &self,
        video: &str,
        segments: &[youtfast_core::model::Segment],
        categories: &youtfast_core::model::SponsorCategories,
    ) -> Option<f64> {
        if self.video.as_deref() != Some(video) || self.state != Some(1) || self.ad {
            return None;
        }
        super::sponsor_target(self.seconds?, segments, categories)
    }
}

pub struct Session {
    /// [`BASE`]; tests point it at a local server.
    base: String,
    gate: RequestGate,
    client: reqwest::Client,
    screen: String,
    token: String,
    id: String,
    sid: String,
    gsid: String,
    rid: u64,
    offset: u64,
    aid: u64,
    status: Status,
}

impl Session {
    pub async fn connect(screen: &str, gate: &RequestGate) -> Result<Self, Error> {
        let client = youtfast_youtube::innertube::http()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(12))
            .build()
            .map_err(|_| Error::Unavailable)?;
        let mut session = Self {
            base: BASE.to_owned(),
            gate: gate.clone(),
            client,
            screen: screen.to_owned(),
            token: String::new(),
            id: format!("youtfast-{:016x}", rand::random::<u64>()),
            sid: String::new(),
            gsid: String::new(),
            rid: 1,
            offset: 0,
            aid: 0,
            status: Status::default(),
        };
        session.bind().await?;
        Ok(session)
    }

    /// A fresh token and channel for the same screen. An idle channel expires
    /// on YouTube's side; the TV keeps playing meanwhile.
    async fn bind(&mut self) -> Result<(), Error> {
        let data = fetch(
            &self.gate,
            self.client
                .post(format!("{}/pairing/get_lounge_token_batch", self.base))
                .form(&[("screen_ids", self.screen.as_str())]),
        )
        .await?;
        let value: Value = serde_json::from_slice(&data).map_err(|_| Error::InvalidResponse)?;
        self.token = value["screens"][0]["loungeToken"]
            .as_str()
            .filter(|token| !token.is_empty() && token.len() < 8192)
            .ok_or(Error::ConnectionExpired)?
            .to_owned();
        self.sid.clear();
        self.gsid.clear();
        self.rid = 1;
        self.offset = 0;
        self.aid = 0;
        let query = vec![
            ("CVER", "1".into()),
            ("RID", "1".into()),
            ("VER", "8".into()),
            ("app", "youtube-desktop".into()),
            ("device", "REMOTE_CONTROL".into()),
            ("id", self.id.clone()),
            ("name", "YouTFast".into()),
            ("loungeIdToken", self.token.clone()),
        ];
        let data = fetch(
            &self.gate,
            self.client
                .post(format!("{}/bc/bind", self.base))
                .query(&query)
                .header("Content-Length", "0"),
        )
        .await?;
        self.read(&data)?;
        if self.sid.is_empty() || self.gsid.is_empty() {
            return Err(Error::InvalidResponse);
        }
        Ok(())
    }

    fn query(&self) -> Vec<(&'static str, String)> {
        vec![
            ("app", "youtube-desktop".into()),
            ("device", "REMOTE_CONTROL".into()),
            ("id", self.id.clone()),
            ("name", "YouTFast".into()),
            ("CVER", "1".into()),
            ("RID", self.rid.to_string()),
            ("SID", self.sid.clone()),
            ("VER", "8".into()),
            ("gsessionid", self.gsid.clone()),
            ("loungeIdToken", self.token.clone()),
        ]
    }

    async fn command(&mut self, command: &str, values: &[(&str, String)]) -> Result<(), Error> {
        match self.send(command, values).await {
            Err(Error::ConnectionExpired) => {
                self.bind().await?;
                self.send(command, values).await
            }
            result => result,
        }
    }

    async fn send(&mut self, command: &str, values: &[(&str, String)]) -> Result<(), Error> {
        self.rid += 1;
        // Reserve the offset before awaiting: cancellation must not reuse it.
        self.offset += 1;
        let mut form = vec![
            ("count".into(), "1".into()),
            ("ofs".into(), self.offset.to_string()),
            ("req0__sc".into(), command.into()),
        ];
        form.extend(
            values
                .iter()
                .map(|(key, value)| (format!("req0_{key}"), value.clone())),
        );
        let data = fetch(
            &self.gate,
            self.client
                .post(format!("{}/bc/bind", self.base))
                .query(&self.query())
                .form(&form),
        )
        .await?;
        self.read(&data)
    }

    /// A long poll that ends without events is not an error.
    async fn poll(&mut self) -> Result<(), Error> {
        match self.poll_once().await {
            Err(Error::TimedOut) => Ok(()),
            Err(Error::ConnectionExpired) => self.bind().await,
            result => result,
        }
    }

    async fn poll_once(&mut self) -> Result<(), Error> {
        let mut query = self.query();
        query.retain(|(key, _)| *key != "RID");
        query.extend([
            ("RID", "rpc".into()),
            ("AID", self.aid.to_string()),
            ("CI", "1".into()),
            ("TYPE", "xmlhttp".into()),
            ("t", "1".into()),
            ("v", "2".into()),
        ]);
        let data = fetch(
            &self.gate,
            self.client
                .post(format!("{}/bc/bind", self.base))
                .query(&query)
                .header("Content-Length", "0")
                .timeout(Duration::from_secs(6)),
        )
        .await?;
        self.read(&data)
    }

    /// Polls until `ready` holds or `tries` polls pass.
    async fn wait(&mut self, tries: usize, ready: impl Fn(&Status) -> bool) -> Result<(), Error> {
        for _ in 0..tries {
            if ready(&self.status) {
                break;
            }
            self.poll().await?;
        }
        Ok(())
    }

    /// Confirmed only once the requested video plays: an ad, buffering or the
    /// TV's "Who's watching?" screen can come first, so this waits a minute.
    pub async fn play(&mut self, video: &str, seconds: u32) -> Result<(), Error> {
        self.status = Status::default();
        self.command(
            "setPlaylist",
            &[
                ("videoId", video.into()),
                ("videoIds", video.into()),
                ("currentTime", seconds.to_string()),
                ("currentIndex", "0".into()),
            ],
        )
        .await?;
        tokio::time::sleep(Duration::from_secs(1)).await;
        self.command("getNowPlaying", &[]).await?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        while tokio::time::Instant::now() < deadline {
            if self.status.playing(video) {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(750)).await;
            self.poll().await?;
        }
        Err(Error::Unconfirmed)
    }

    /// Always request fresh telemetry; a cached position must never trigger a seek.
    pub async fn skip_sponsor(
        &mut self,
        video: &str,
        segments: &[youtfast_core::model::Segment],
        categories: &youtfast_core::model::SponsorCategories,
        enabled: &std::sync::atomic::AtomicBool,
    ) -> Result<Sponsor, Error> {
        self.status.video = None;
        self.status.state = None;
        self.status.seconds = None;
        self.command("getNowPlaying", &[]).await?;
        self.wait(3, |status| {
            status.video.is_some() && status.state.is_some() && status.seconds.is_some()
        })
        .await?;
        let next_in = self
            .status
            .seconds
            .filter(|_| self.status.video.as_deref() == Some(video))
            .and_then(|at| super::next_segment_in(at, segments, categories));
        let Some(end) = self.status.sponsor_target(video, segments, categories) else {
            return Ok(Sponsor {
                skipped: None,
                next_in,
            });
        };
        if !enabled.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(Sponsor::default());
        }
        self.command("seekTo", &[("newTime", end.to_string())])
            .await?;
        // Do not reuse the pre-seek position while waiting for a TV event.
        self.status.seconds = None;
        Ok(Sponsor {
            skipped: Some(end),
            next_in: super::next_segment_in(end, segments, categories),
        })
    }

    pub async fn control(&mut self, control: Control) -> Result<(), Error> {
        match control {
            Control::Play => self.command("play", &[]).await,
            Control::Pause => self.command("pause", &[]).await,
            Control::Forward | Control::Rewind => {
                self.status.seconds = None;
                self.command("getNowPlaying", &[]).await?;
                self.wait(3, |status| status.seconds.is_some()).await?;
                let at = self.status.seconds.ok_or(Error::Unconfirmed)?;
                let target = (at
                    + if control == Control::Forward {
                        10.0
                    } else {
                        -10.0
                    })
                .max(0.0);
                self.command("seekTo", &[("newTime", target.to_string())])
                    .await
            }
            Control::VolumeUp | Control::VolumeDown => {
                // A TV whose sound goes to a receiver may not answer; the last
                // volume it reported is then the base.
                let known = self.status.volume.take();
                self.command("getVolume", &[]).await?;
                self.wait(3, |status| status.volume.is_some()).await?;
                let volume = self
                    .status
                    .volume
                    .or(known)
                    .ok_or(Error::VolumeUnavailable)?;
                let target = (volume
                    + if control == Control::VolumeUp {
                        10.0
                    } else {
                        -10.0
                    })
                .clamp(0.0, 100.0);
                self.command(
                    "setVolume",
                    &[("volume", target.to_string()), ("muted", "false".into())],
                )
                .await?;
                self.status.volume = Some(target);
                Ok(())
            }
            Control::Stop => self.command("stopVideo", &[]).await,
        }
    }

    fn read(&mut self, bytes: &[u8]) -> Result<(), Error> {
        for packet in packets(bytes)? {
            let rows = packet.as_array().ok_or(Error::InvalidResponse)?;
            for row in rows {
                if let Some(sequence) = row[0].as_u64() {
                    self.aid = self.aid.max(sequence);
                }
                let event = &row[1];
                let name = event[0].as_str().unwrap_or_default();
                let data = &event[1];
                #[cfg(test)]
                eprintln!(
                    "Lounge event: {}",
                    match name {
                        "c" | "S" => "session",
                        "nowPlaying" => "now-playing",
                        "onStateChange" => "state",
                        "onVolumeChanged" => "volume",
                        "noop" => "keepalive",
                        "loungeStatus" => "screen-list",
                        "playlistModified" => "playlist-updated",
                        "onAutoplayModeChanged" => "autoplay-setting",
                        "gracefulReconnect" => "reconnect",
                        "onPlaybackQualityChanged" => "quality",
                        "onAdStateChange" => "advertisement",
                        "onError" => "player-error",
                        _ => "other",
                    }
                );
                match name {
                    "c" => self.sid = data.as_str().unwrap_or_default().to_owned(),
                    "S" => self.gsid = data.as_str().unwrap_or_default().to_owned(),
                    "nowPlaying" | "onStateChange" => {
                        if let Some(video) = data["videoId"].as_str() {
                            if self.status.video.as_deref() != Some(video) {
                                self.status.seconds = None;
                                self.status.state = None;
                            }
                            self.status.video = Some(video.into());
                        }
                        if let Some(state) = number(&data["state"]) {
                            self.status.state = Some(state as i64);
                        }
                        if let Some(time) = number(&data["currentTime"]).filter(|v| *v >= 0.0) {
                            self.status.seconds = Some(time);
                        }
                    }
                    "adPlaying" | "onAdStateChange" => {
                        // Only an explicit end/skip event clears an observed ad.
                        self.status.ad =
                            !matches!(number(&data["adState"]), Some(-1.0 | 0.0 | 1082.0));
                    }
                    "onVolumeChanged" => {
                        if let Some(volume) =
                            number(&data["volume"]).filter(|v| (0.0..=100.0).contains(v))
                        {
                            self.status.volume = Some(volume);
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

/// Exchanges the code shown under the TV's "Link with TV code" for its screen
/// and name. Neither is saved; the code itself is used once.
pub async fn link(code: &str, gate: &RequestGate) -> Result<(String, String), Error> {
    let code: String = code
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    if code.len() != 12 || !code.bytes().all(|c| c.is_ascii_digit()) {
        return Err(Error::InvalidCode);
    }
    let client = youtfast_youtube::innertube::http()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|_| Error::Unavailable)?;
    let data = fetch(
        gate,
        client
            .post(format!("{BASE}/pairing/get_screen"))
            .form(&[("pairing_code", code.as_str())]),
    )
    .await
    .map_err(|error| match error {
        Error::ConnectionExpired => Error::InvalidCode,
        error => error,
    })?;
    screen(&data)
}

fn screen(data: &[u8]) -> Result<(String, String), Error> {
    let value: Value = serde_json::from_slice(data).map_err(|_| Error::InvalidResponse)?;
    let screen = value["screen"]["screenId"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 1024)
        .ok_or(Error::InvalidCode)?
        .to_owned();
    let name: String = value["screen"]["name"]
        .as_str()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect();
    let name = name.trim();
    Ok((
        screen,
        if name.is_empty() {
            "YouTube on TV".into()
        } else {
            name.into()
        },
    ))
}

fn number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|v| v.is_finite())
}

fn packets(mut bytes: &[u8]) -> Result<Vec<Value>, Error> {
    let mut packets = Vec::new();
    while !bytes.is_empty() {
        // BrowserChannel may return more than one length-prefixed JSON packet.
        let start = bytes.iter().position(|c| *c == b'[');
        let Some(start) = start else {
            if bytes.iter().all(u8::is_ascii_whitespace) {
                break;
            }
            return Err(Error::InvalidResponse);
        };
        if !bytes[..start]
            .iter()
            .all(|c| c.is_ascii_digit() || c.is_ascii_whitespace())
        {
            return Err(Error::InvalidResponse);
        }
        let mut values = serde_json::Deserializer::from_slice(&bytes[start..]).into_iter::<Value>();
        let value = values
            .next()
            .ok_or(Error::InvalidResponse)?
            .map_err(|_| Error::InvalidResponse)?;
        bytes = &bytes[start + values.byte_offset()..];
        packets.push(value);
        if packets.len() > 128 {
            return Err(Error::InvalidResponse);
        }
    }
    Ok(packets)
}

async fn fetch(gate: &RequestGate, request: reqwest::RequestBuilder) -> Result<Vec<u8>, Error> {
    let permit = gate
        .begin(RequestIntent::Background)
        .map_err(|_| Error::YouTubePaused)?;
    let mut response = request
        .header("Origin", "https://www.youtube.com")
        .header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/132.0.0.0 Safari/537.36")
        .send()
        .await
        .map_err(|error| {
            #[cfg(test)]
            eprintln!(
                "Lounge transport failure: connect={}, timeout={}, body={}",
                error.is_connect(),
                error.is_timeout(),
                error.is_body()
            );
            if error.is_timeout() { Error::TimedOut } else { Error::Failed }
        })?;
    #[cfg(test)]
    eprintln!("Lounge response status: {}", response.status().as_u16());
    if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        permit.limited_from_header(
            response
                .headers()
                .get("retry-after")
                .and_then(|value| value.to_str().ok()),
        );
        return Err(Error::YouTubePaused);
    }
    if matches!(response.status().as_u16(), 400 | 401 | 403 | 404) {
        return Err(Error::ConnectionExpired);
    }
    if !response.status().is_success() {
        return Err(Error::Failed);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| {
        if error.is_timeout() {
            Error::TimedOut
        } else {
            Error::Failed
        }
    })? {
        if bytes.len() + chunk.len() > LIMIT {
            return Err(Error::InvalidResponse);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lounge_429_honors_retry_after_and_subsequent_requests_do_not_connect() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use youtfast_youtube::backoff::Status as GateStatus;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let gate = RequestGate::default();
        let client = youtfast_youtube::innertube::http()
            .no_proxy()
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        let started = std::time::Instant::now();
        let serve = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut data = [0; 1024];
            assert_ne!(socket.read(&mut data).await.unwrap(), 0);
            socket.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 180\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
        };
        let (first, ()) = tokio::join!(fetch(&gate, client.post(&url)), serve);
        assert_eq!(first, Err(Error::YouTubePaused));
        assert!(
            matches!(gate.status(), GateStatus::PausedUntil(until) if until >= started + Duration::from_secs(180))
        );
        assert_eq!(
            fetch(&gate, client.post(&url)).await,
            Err(Error::YouTubePaused)
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(20), listener.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn tv_codes_are_checked_before_any_request() {
        for code in [
            "",
            "12345",
            "1234 5678 9012 3",
            "abcd efgh ijkl",
            "1234-5678-901x",
        ] {
            assert_eq!(
                link(code, &RequestGate::default()).await.err(),
                Some(Error::InvalidCode),
                "{code}"
            );
        }
    }

    #[test]
    fn a_linked_screen_needs_an_id_and_keeps_a_clean_name() {
        let (id, name) =
            screen(br#"{"screen":{"screenId":"synthetic-screen","name":"Living\nroom TV","loungeToken":"synthetic"}}"#)
                .unwrap();
        assert_eq!(id, "synthetic-screen");
        assert_eq!(name, "Livingroom TV");
        let (_, name) = screen(br#"{"screen":{"screenId":"synthetic-screen"}}"#).unwrap();
        assert_eq!(name, "YouTube on TV");
        assert_eq!(screen(br#"{"screen":{}}"#), Err(Error::InvalidCode));
        assert_eq!(screen(b"not json"), Err(Error::InvalidResponse));
    }

    #[test]
    fn browser_channel_reads_multiple_packets_and_rejects_non_protocol_data() {
        let values =
            packets(b"42\n[[0,[\"c\",\"synthetic-sid\"]]]\n15\n[[1,[\"S\",\"synthetic-gsid\"]]]\n")
                .unwrap();
        assert_eq!(values.len(), 2);
        assert_eq!(values[1][0][1][0], "S");
        assert!(packets(b"arbitrary error [private diagnostic]").is_err());
        assert!(packets(b"42\n[[broken").is_err());
    }

    #[test]
    fn sponsor_target_requires_content_playback_and_suppresses_advertisements() {
        let categories = youtfast_core::model::SponsorCategories::default();
        let segment = youtfast_core::model::Segment {
            category: "sponsor".into(),
            start: 10.0,
            end: 30.0,
            action: youtfast_core::model::SegmentAction::Skip,
        };
        let mut status = Status {
            video: Some("abcdefghijk".into()),
            state: Some(1),
            seconds: Some(12.0),
            ..Default::default()
        };
        assert_eq!(
            status.sponsor_target("abcdefghijk", std::slice::from_ref(&segment), &categories),
            Some(30.0)
        );
        for state in [-1, 0, 2, 3, 1081, 1082] {
            status.state = Some(state);
            assert_eq!(
                status.sponsor_target("abcdefghijk", std::slice::from_ref(&segment), &categories),
                None
            );
        }
        status.state = Some(1);
        status.ad = true;
        assert_eq!(
            status.sponsor_target("abcdefghijk", std::slice::from_ref(&segment), &categories),
            None
        );
        status.ad = false;
        assert_eq!(
            status.sponsor_target("another_one", std::slice::from_ref(&segment), &categories),
            None
        );
        status.seconds = None;
        assert_eq!(
            status.sponsor_target("abcdefghijk", &[segment], &categories),
            None
        );
    }

    #[test]
    fn playback_confirmation_requires_an_actual_tv_event_not_just_a_successful_post() {
        let client = youtfast_youtube::innertube::http().build().unwrap();
        let mut session = Session {
            base: BASE.to_owned(),
            gate: RequestGate::default(),
            client,
            screen: String::new(),
            token: String::new(),
            id: "synthetic".into(),
            sid: String::new(),
            gsid: String::new(),
            rid: 1,
            offset: 0,
            aid: 0,
            status: Status::default(),
        };
        session
            .read(b"[[0,[\"c\",\"synthetic\"]],[1,[\"S\",\"synthetic\"]],[2,[\"noop\"]]]")
            .unwrap();
        assert!(session.status.video.is_none());
        session.read(br#"[[3,["nowPlaying",{"videoId":"abcdefghijk","state":"1","currentTime":"12.5"}]],[4,["onVolumeChanged",{"volume":"65"}]]]"#).unwrap();
        assert_eq!(session.status.video.as_deref(), Some("abcdefghijk"));
        assert_eq!(session.status.state, Some(1));
        assert_eq!(session.status.seconds, Some(12.5));
        assert_eq!(session.status.volume, Some(65.0));
        session
            .read(br#"[[5,["adPlaying",{"adState":"1081","currentTime":"1"}]]]"#)
            .unwrap();
        assert!(session.status.ad);
        assert_eq!(session.status.seconds, Some(12.5));
        session
            .read(br#"[[6,["onAdStateChange",{"adState":"1082"}]]]"#)
            .unwrap();
        assert!(!session.status.ad);
        session
            .read(br#"[[7,["nowPlaying",{"videoId":"another_one"}]]]"#)
            .unwrap();
        assert!(session.status.seconds.is_none());
        assert!(session.status.state.is_none());
        assert_eq!(session.aid, 7);
        assert_eq!(number(&serde_json::json!("NaN")), None);
    }

    use crate::fake_http::{Request, Server, reply};

    const TOKEN: &str = r#"{"screens":[{"loungeToken":"synthetic-token"}]}"#;
    const CHANNEL: &str = r#"[[0,["c","synthetic-sid"]],[1,["S","synthetic-gsid"]]]"#;

    /// A session with an open channel, talking to `server`.
    fn session_at(server: &Server) -> Session {
        Session {
            base: server.url.clone(),
            gate: RequestGate::default(),
            client: youtfast_youtube::innertube::http()
                .no_proxy()
                .timeout(Duration::from_secs(2))
                .build()
                .unwrap(),
            screen: "synthetic-screen".into(),
            token: "old-token".into(),
            id: "synthetic".into(),
            sid: "old-sid".into(),
            gsid: "old-gsid".into(),
            rid: 5,
            offset: 3,
            aid: 0,
            status: Status::default(),
        }
    }

    /// The command each request sent (`req0__sc`), or its path for the rest.
    fn commands(requests: &[Request]) -> Vec<String> {
        requests
            .iter()
            .map(|request| request.field("req0__sc").unwrap_or(request.path.clone()))
            .collect()
    }

    #[tokio::test]
    async fn binding_takes_a_lounge_token_then_opens_a_channel_with_it() {
        let server = Server::start(vec![reply(200, TOKEN), reply(200, CHANNEL)]).await;
        let mut session = session_at(&server);
        assert_eq!(session.bind().await, Ok(()));
        assert_eq!(session.token, "synthetic-token");
        assert_eq!(session.sid, "synthetic-sid");
        assert_eq!(session.gsid, "synthetic-gsid");
        assert_eq!((session.rid, session.offset), (1, 0));
        let requests = server.requests();
        assert_eq!(requests[0].path, "/pairing/get_lounge_token_batch");
        assert_eq!(
            requests[0].field("screen_ids").as_deref(),
            Some("synthetic-screen")
        );
        assert_eq!(requests[1].path, "/bc/bind");
        assert_eq!(requests[1].param("RID"), Some("1"));
        assert_eq!(requests[1].param("loungeIdToken"), Some("synthetic-token"));
        assert_eq!(requests[1].param("device"), Some("REMOTE_CONTROL"));
        assert!(requests.iter().all(|request| request.method == "POST"
            && request.header("Origin") == Some("https://www.youtube.com")));
    }

    #[tokio::test]
    async fn binding_needs_a_token_and_both_session_ids() {
        let server = Server::start(vec![reply(200, r#"{"screens":[{}]}"#)]).await;
        assert_eq!(
            session_at(&server).bind().await,
            Err(Error::ConnectionExpired)
        );
        assert_eq!(server.requests().len(), 1);

        let server = Server::start(vec![
            reply(200, TOKEN),
            reply(200, r#"[[0,["c","synthetic-sid"]]]"#),
        ])
        .await;
        assert_eq!(
            session_at(&server).bind().await,
            Err(Error::InvalidResponse)
        );
    }

    #[tokio::test]
    async fn an_expired_channel_is_bound_again_and_the_command_sent_once_more() {
        let server = Server::start(vec![
            reply(404, ""),
            reply(200, TOKEN),
            reply(200, CHANNEL),
            reply(200, ""),
        ])
        .await;
        let mut session = session_at(&server);
        assert_eq!(session.control(Control::Pause).await, Ok(()));
        let requests = server.requests();
        assert_eq!(
            commands(&requests),
            [
                "pause",
                "/pairing/get_lounge_token_batch",
                "/bc/bind",
                "pause"
            ]
        );
        assert_eq!(requests[0].param("SID"), Some("old-sid"));
        assert_eq!(requests[0].field("ofs").as_deref(), Some("4"));
        assert_eq!(requests[3].param("SID"), Some("synthetic-sid"));
        assert_eq!(requests[3].param("gsessionid"), Some("synthetic-gsid"));
        assert_eq!(requests[3].param("RID"), Some("2"));
        assert_eq!(requests[3].field("ofs").as_deref(), Some("1"));
    }

    #[tokio::test]
    async fn a_server_error_is_a_failed_command_and_is_not_retried() {
        let server = Server::start(vec![reply(500, "")]).await;
        assert_eq!(
            session_at(&server).control(Control::Play).await,
            Err(Error::Failed)
        );
        assert_eq!(server.requests().len(), 1);
    }

    #[tokio::test]
    async fn volume_steps_by_ten_from_what_the_tv_reports_within_its_range() {
        for (control, reported, expected) in [
            (Control::VolumeUp, "95", "100"),
            (Control::VolumeDown, "5", "0"),
            (Control::VolumeUp, "40", "50"),
        ] {
            let report = format!(r#"[[1,["onVolumeChanged",{{"volume":"{reported}"}}]]]"#);
            let server = Server::start(vec![reply(200, report), reply(200, "")]).await;
            let mut session = session_at(&server);
            assert_eq!(session.control(control).await, Ok(()));
            let requests = server.requests();
            assert_eq!(commands(&requests), ["getVolume", "setVolume"]);
            assert_eq!(requests[1].field("req0_volume").as_deref(), Some(expected));
            assert_eq!(requests[1].field("req0_muted").as_deref(), Some("false"));
            assert_eq!(
                session.status.volume,
                Some(expected.parse::<f64>().unwrap())
            );
        }
    }

    #[tokio::test]
    async fn a_silent_tv_falls_back_to_the_last_volume_it_reported_or_none() {
        // getVolume, then three polls without events.
        let silent = || (0..4).map(|_| reply(200, "")).collect::<Vec<_>>();
        let server = Server::start(silent()).await;
        let mut session = session_at(&server);
        assert_eq!(
            session.control(Control::VolumeUp).await,
            Err(Error::VolumeUnavailable)
        );
        assert_eq!(server.requests().len(), 4);
        assert!(
            commands(&server.requests())
                .iter()
                .all(|command| command != "setVolume")
        );

        let server = Server::start(silent()).await;
        server.push(reply(200, ""));
        let mut session = session_at(&server);
        session.status.volume = Some(40.0);
        assert_eq!(session.control(Control::VolumeDown).await, Ok(()));
        let requests = server.requests();
        assert_eq!(requests.len(), 5);
        assert_eq!(requests[4].field("req0_volume").as_deref(), Some("30"));
    }

    #[tokio::test]
    async fn seeking_moves_ten_seconds_from_the_tv_position_but_not_before_the_start() {
        for (control, expected) in [(Control::Rewind, "0"), (Control::Forward, "14")] {
            let server = Server::start(vec![
                reply(
                    200,
                    r#"[[1,["nowPlaying",{"videoId":"abcdefghijk","state":"1","currentTime":"4"}]]]"#,
                ),
                reply(200, ""),
            ])
            .await;
            let mut session = session_at(&server);
            assert_eq!(session.control(control).await, Ok(()));
            let requests = server.requests();
            assert_eq!(commands(&requests), ["getNowPlaying", "seekTo"]);
            assert_eq!(requests[1].field("req0_newTime").as_deref(), Some(expected));
        }
    }

    #[tokio::test]
    async fn a_poll_asks_for_the_events_after_the_last_one_seen() {
        let server = Server::start(vec![reply(200, r#"[[8,["noop"]]]"#)]).await;
        let mut session = session_at(&server);
        session.aid = 7;
        assert_eq!(session.poll().await, Ok(()));
        let request = &server.requests()[0];
        assert_eq!(request.param("AID"), Some("7"));
        assert_eq!(request.param("RID"), Some("rpc"));
        assert_eq!(
            request.query.iter().filter(|(key, _)| key == "RID").count(),
            1
        );
        assert_eq!(request.param("TYPE"), Some("xmlhttp"));
        assert_eq!(session.aid, 8);
    }

    #[tokio::test]
    async fn play_is_confirmed_only_once_the_tv_reports_the_video_playing() {
        let server = Server::start(vec![
            reply(200, ""),
            reply(
                200,
                r#"[[1,["nowPlaying",{"videoId":"abcdefghijk","state":"3"}]]]"#,
            ),
            reply(
                200,
                r#"[[2,["onStateChange",{"videoId":"abcdefghijk","state":"1"}]]]"#,
            ),
        ])
        .await;
        let mut session = session_at(&server);
        assert_eq!(session.play("abcdefghijk", 30).await, Ok(()));
        let requests = server.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(commands(&requests[..2]), ["setPlaylist", "getNowPlaying"]);
        assert_eq!(
            requests[0].field("req0_videoId").as_deref(),
            Some("abcdefghijk")
        );
        assert_eq!(requests[0].field("req0_currentTime").as_deref(), Some("30"));
        assert_eq!(requests[2].param("RID"), Some("rpc"));
    }

    #[tokio::test]
    async fn a_sponsor_is_skipped_from_fresh_telemetry_only_while_skipping_is_enabled() {
        let categories = youtfast_core::model::SponsorCategories::default();
        let segments = [youtfast_core::model::Segment {
            category: "sponsor".into(),
            start: 10.0,
            end: 30.0,
            action: youtfast_core::model::SegmentAction::Skip,
        }];
        let playing =
            r#"[[1,["nowPlaying",{"videoId":"abcdefghijk","state":"1","currentTime":"12"}]]]"#;
        for enabled in [true, false] {
            let server = Server::start(vec![reply(200, playing), reply(200, "")]).await;
            let mut session = session_at(&server);
            // A stale position must not decide the skip.
            session.status.seconds = Some(50.0);
            let sponsor = session
                .skip_sponsor(
                    "abcdefghijk",
                    &segments,
                    &categories,
                    &std::sync::atomic::AtomicBool::new(enabled),
                )
                .await;
            let requests = server.requests();
            if enabled {
                assert_eq!(sponsor.unwrap().skipped, Some(30.0));
                assert_eq!(commands(&requests), ["getNowPlaying", "seekTo"]);
                assert_eq!(requests[1].field("req0_newTime").as_deref(), Some("30"));
                assert_eq!(session.status.seconds, None);
            } else {
                assert_eq!(sponsor, Ok(Sponsor::default()));
                assert_eq!(commands(&requests), ["getNowPlaying"]);
            }
        }
    }
}
