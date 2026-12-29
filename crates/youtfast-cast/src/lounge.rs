//! YouTube on TV's Lounge transport. This is independent of the InnerTube
//! account session: tokens live only in this worker, while the app persists the
//! screen IDs and names of code-paired TVs.
//! Protocol references: ytcast/youtube/remote.go and casttube/YouTubeSession.py.
//! No browser data, cookies, response bodies or transport errors are exported.

use std::time::Duration;

use serde_json::Value;
use youtfast_youtube::backoff::{RequestGate, RequestIntent};

use super::{Control, Error, Playback, Sponsor};

const BASE: &str = "https://www.youtube.com/api/lounge";
const LIMIT: usize = 256 * 1024;

#[derive(Default)]
struct Status {
    video: Option<String>,
    state: Option<i64>,
    seconds: Option<f64>,
    volume: Option<f64>,
    muted: Option<bool>,
    ad: bool,
}

impl Status {
    fn playing(&self, video: &str) -> bool {
        self.video.as_deref() == Some(video) && self.state == Some(1) && !self.ad
    }

    fn sponsor_target(
        &self,
        video: &str,
        segments: &[youtfast_core::model::Segment],
        categories: &youtfast_core::model::SponsorCategories,
    ) -> Option<f64> {
        if !self.playing(video) {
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
    played: bool,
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
            played: false,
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
                self.played = true;
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(750)).await;
            self.poll().await?;
        }
        Err(Error::Unconfirmed)
    }

    /// Whether the TV has confirmed playback of any video we requested
    /// during this session. A successful setPlaylist alone is not enough.
    pub fn played(&self) -> bool {
        self.played
    }

    pub fn playback(&self, video: &str) -> Playback {
        let same = self.status.video.as_deref() == Some(video);
        Playback {
            position: same.then_some(self.status.seconds).flatten(),
            paused: same
                .then_some(self.status.state)
                .flatten()
                .and_then(|s| match s {
                    1 => Some(false),
                    2 => Some(true),
                    _ => None,
                }),
            volume: self.status.volume,
            muted: self.status.muted,
        }
    }

    /// Queries the TV for a fresh playback position of `video` without
    /// discarding any previously observed position if the query is cancelled.
    pub async fn current_position(&mut self, video: &str) -> Option<f64> {
        let prev_aid = self.aid;
        if self.command("getNowPlaying", &[]).await.is_ok() {
            for _ in 0..2 {
                if self.aid > prev_aid
                    && self.status.video.as_deref() == Some(video)
                    && self.status.seconds.is_some()
                {
                    break;
                }
                if self.poll().await.is_err() {
                    break;
                }
            }
        }
        (self.aid > prev_aid)
            .then(|| self.playback(video).position)
            .flatten()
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
        let position = self
            .status
            .seconds
            .filter(|_| self.status.video.as_deref() == Some(video));
        let next_in = position.and_then(|at| super::next_segment_in(at, segments, categories));
        let Some(end) = self.status.sponsor_target(video, segments, categories) else {
            return Ok(Sponsor {
                skipped: None,
                next_in,
                position,
            });
        };
        if !enabled.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(Sponsor {
                position,
                ..Sponsor::default()
            });
        }
        self.command("seekTo", &[("newTime", end.to_string())])
            .await?;
        // Do not reuse the pre-seek position while waiting for a TV event.
        self.status.seconds = None;
        Ok(Sponsor {
            skipped: Some(end),
            next_in: super::next_segment_in(end, segments, categories),
            position: Some(end),
        })
    }

    async fn seek_relative(&mut self, delta: f64) -> Result<(), Error> {
        self.status.seconds = None;
        self.command("getNowPlaying", &[]).await?;
        self.wait(3, |status| status.seconds.is_some()).await?;
        let at = self.status.seconds.ok_or(Error::Unconfirmed)?;
        let target = (at + delta).max(0.0);
        self.command("seekTo", &[("newTime", target.to_string())])
            .await?;
        self.status.seconds = Some(target);
        Ok(())
    }

    async fn current_volume(&mut self) -> Result<f64, Error> {
        // A TV whose sound goes to a receiver may not answer; the last
        // volume it reported is then the base.
        let known = self.status.volume.take();
        self.command("getVolume", &[]).await?;
        self.wait(3, |status| status.volume.is_some()).await?;
        self.status.volume.or(known).ok_or(Error::VolumeUnavailable)
    }

    pub async fn control(&mut self, control: Control) -> Result<(), Error> {
        match control {
            Control::Play => {
                self.command("play", &[]).await?;
                self.status.state = Some(1);
                Ok(())
            }
            Control::Pause => {
                self.command("pause", &[]).await?;
                self.status.state = Some(2);
                Ok(())
            }
            Control::Forward => self.seek_relative(10.0).await,
            Control::Rewind => self.seek_relative(-10.0).await,
            Control::SeekBy(delta) => self.seek_relative(f64::from(delta)).await,
            Control::SeekTo(seconds) => {
                let target = f64::from(seconds);
                self.command("seekTo", &[("newTime", seconds.to_string())])
                    .await?;
                self.status.seconds = Some(target);
                Ok(())
            }
            Control::VolumeUp | Control::VolumeDown => {
                let volume = self.current_volume().await?;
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
                self.status.muted = Some(false);
                Ok(())
            }
            Control::SetVolume(percent) => {
                let target = f64::from(percent.min(100));
                self.command(
                    "setVolume",
                    &[("volume", target.to_string()), ("muted", "false".into())],
                )
                .await?;
                self.status.volume = Some(target);
                self.status.muted = Some(false);
                Ok(())
            }
            Control::SetMuted(muted) => {
                let volume = self.current_volume().await?;
                self.command(
                    "setVolume",
                    &[
                        ("volume", volume.to_string()),
                        ("muted", if muted { "true" } else { "false" }.into()),
                    ],
                )
                .await?;
                self.status.volume = Some(volume);
                self.status.muted = Some(muted);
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
                        if let Some(muted) = data["muted"].as_bool().or_else(|| match data["muted"]
                            .as_str()
                        {
                            Some("true") => Some(true),
                            Some("false") => Some(false),
                            _ => None,
                        }) {
                            self.status.muted = Some(muted);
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
/// and name. The app saves both in `Settings::linked_tvs`; the code itself is
/// used once and not kept.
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
mod tests;
