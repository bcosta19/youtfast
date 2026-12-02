//! Talking to YouTube through yt-dlp, the most closely maintained
//! extractor there is: playback hands the watch link to mpv, whose ytdl
//! hook runs yt-dlp for the streams (its answer comes back here through
//! [`ytdl_loaded`]). When YouTube changes something, updating yt-dlp
//! fixes YouTFast without a release. Search and everything else go
//! through InnerTube instead (`src/innertube.rs`).

use std::cmp::Reverse;
use std::collections::HashMap;
use std::fmt;

use serde::Deserialize;

use youtfast_core::model::{Resolution, Video};

/// Safety margin before YouTube's signed stream expiry to avoid mid-load 403s.
const EXPIRY_MARGIN_SECS: i64 = 120;

/// Direct HTTPS media stream URLs extracted by yt-dlp for fast in-memory reuse
/// when switching back to an inactive video tab. Never persisted or logged.
#[derive(Clone, PartialEq, Eq)]
pub struct StreamUrls {
    /// Primary media URL (combined, video-only DASH, or audio-only).
    pub primary_url: String,
    /// Separate audio stream URL when DASH splits video and audio.
    pub audio_url: Option<String>,
    /// Optional HTTP `User-Agent` header yt-dlp attached to the streams.
    pub user_agent: Option<String>,
    /// Earliest Unix timestamp (seconds) when any stream URL expires.
    pub expires_at: i64,
}

impl StreamUrls {
    /// Whether these URLs still have enough lifetime left to open reliably.
    #[must_use]
    pub fn is_fresh(&self, now: i64) -> bool {
        self.expires_at.saturating_sub(now) > EXPIRY_MARGIN_SECS
    }
}

impl fmt::Debug for StreamUrls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamUrls")
            .field("has_audio", &self.audio_url.is_some())
            .field("has_user_agent", &self.user_agent.is_some())
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Everything the watch page takes from yt-dlp's answer, in one parse.
#[derive(Debug, Default)]
pub struct YtdlLoaded {
    pub video: Option<Video>,
    pub resolutions: Vec<Resolution>,
    pub streams: Option<StreamUrls>,
}

#[derive(Deserialize)]
struct Entry {
    id: Option<String>,
    title: Option<String>,
    channel: Option<String>,
    channel_id: Option<String>,
    uploader: Option<String>,
    duration: Option<f64>,
    view_count: Option<u64>,
    live_status: Option<String>,
    /// Unix seconds; only in a full (not flat) answer.
    timestamp: Option<i64>,
    url: Option<String>,
    protocol: Option<String>,
    #[serde(default)]
    http_headers: HashMap<String, String>,
    #[serde(default)]
    requested_formats: Vec<RequestedFormat>,
    /// The offered streams; only in a full (not flat) answer.
    #[serde(default)]
    formats: Vec<Format>,
}

#[derive(Deserialize)]
struct RequestedFormat {
    url: Option<String>,
    protocol: Option<String>,
    vcodec: Option<String>,
    acodec: Option<String>,
    #[serde(default)]
    http_headers: HashMap<String, String>,
}

impl Entry {
    /// The video this entry describes, when it is one.
    fn into_video(self) -> Option<Video> {
        let id = self.id.filter(|id| youtfast_core::links::is_video_id(id))?;
        Some(Video {
            id,
            title: self.title.unwrap_or_default(),
            channel: self.channel.or(self.uploader),
            channel_avatar: None,
            channel_id: self.channel_id.filter(|id| id.starts_with("UC")),
            duration: self.duration,
            views: self.view_count,
            live: self.live_status.as_deref() == Some("is_live"),
            members_only: None,
            published_at: self.timestamp,
            published: None,
            short: false,
        })
    }
}

/// Everything the watch page takes from yt-dlp's answer, in one parse of
/// it: the video's details (what a video opened from a link lacks until it
/// loads), the resolutions it offers, and the direct HTTPS stream URLs when
/// suitable for in-memory reuse. The JSON can be megabytes; reading it twice
/// on the interface's thread would hitch a frame.
pub fn ytdl_loaded(json: &str) -> YtdlLoaded {
    let mut entry: Entry = match serde_json::from_str(json) {
        Ok(entry) => entry,
        Err(error) => {
            log::warn!("could not read yt-dlp's answer: {error}");
            return YtdlLoaded::default();
        }
    };
    let resolutions = resolutions_from(std::mem::take(&mut entry.formats));
    let streams = streams_from(&entry);
    YtdlLoaded {
        video: entry.into_video(),
        resolutions,
        streams,
    }
}

fn streams_from(entry: &Entry) -> Option<StreamUrls> {
    if entry.live_status.as_deref() == Some("is_live") {
        return None;
    }
    if !entry.requested_formats.is_empty() {
        return match entry.requested_formats.as_slice() {
            [single] => direct_https_stream(
                single.url.as_deref(),
                single.protocol.as_deref(),
                &single.http_headers,
                &entry.http_headers,
            ),
            [first, second] => {
                let first_video = has_codec(first.vcodec.as_deref());
                let second_video = has_codec(second.vcodec.as_deref());
                let first_audio = has_codec(first.acodec.as_deref());
                let second_audio = has_codec(second.acodec.as_deref());
                let (primary, audio) = if first_video && !second_video && second_audio {
                    (first, second)
                } else if second_video && !first_video && first_audio {
                    (second, first)
                } else {
                    return None;
                };
                let primary_stream = direct_https_stream(
                    primary.url.as_deref(),
                    primary.protocol.as_deref(),
                    &primary.http_headers,
                    &entry.http_headers,
                )?;
                let audio_stream = direct_https_stream(
                    audio.url.as_deref(),
                    audio.protocol.as_deref(),
                    &audio.http_headers,
                    &entry.http_headers,
                )?;
                Some(StreamUrls {
                    primary_url: primary_stream.primary_url,
                    audio_url: Some(audio_stream.primary_url),
                    user_agent: primary_stream.user_agent.or(audio_stream.user_agent),
                    expires_at: primary_stream.expires_at.min(audio_stream.expires_at),
                })
            }
            _ => None,
        };
    }
    direct_https_stream(
        entry.url.as_deref(),
        entry.protocol.as_deref(),
        &entry.http_headers,
        &entry.http_headers,
    )
}

fn has_codec(codec: Option<&str>) -> bool {
    codec.is_some_and(|value| !value.is_empty() && value != "none")
}

fn direct_https_stream(
    url: Option<&str>,
    protocol: Option<&str>,
    headers: &HashMap<String, String>,
    fallback_headers: &HashMap<String, String>,
) -> Option<StreamUrls> {
    if protocol != Some("https") {
        return None;
    }
    let url = url.filter(|url| url.starts_with("https://"))?;
    let expires_at = parse_url_expire(url)?;
    let user_agent = find_user_agent(headers).or_else(|| find_user_agent(fallback_headers));
    Some(StreamUrls {
        primary_url: url.to_owned(),
        audio_url: None,
        user_agent,
        expires_at,
    })
}

fn find_user_agent(headers: &HashMap<String, String>) -> Option<String> {
    headers
        .iter()
        .find(|(key, value)| key.eq_ignore_ascii_case("user-agent") && !value.is_empty())
        .map(|(_, value)| value.clone())
}

/// Parses YouTube's signed `expire=<unix_seconds>` parameter from either the
/// query string (`?expire=...`) or a path segment (`/expire/<unix_seconds>`).
fn parse_url_expire(url: &str) -> Option<i64> {
    if let Some((_, query)) = url.split_once('?') {
        let query = query.split('#').next().unwrap_or(query);
        for pair in query.split('&') {
            if let Some(value) = pair.strip_prefix("expire=")
                && let Ok(ts) = value.parse::<i64>()
                && ts > 0
            {
                return Some(ts);
            }
        }
    }
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let mut segments = path.split('/');
    while let Some(segment) = segments.next() {
        if segment == "expire"
            && let Some(value) = segments.next()
            && let Ok(ts) = value.parse::<i64>()
            && ts > 0
        {
            return Some(ts);
        }
    }
    None
}

#[derive(Deserialize)]
struct Format {
    width: Option<u32>,
    height: Option<u32>,
    fps: Option<f64>,
    vcodec: Option<String>,
}

/// The resolutions a video offers, highest first, each with its best frame
/// rate. Audio-only formats and storyboards (`vcodec` "none") are left out.
fn resolutions_from(formats: Vec<Format>) -> Vec<Resolution> {
    let mut resolutions: Vec<Resolution> = Vec::new();
    for format in formats {
        if format.vcodec.as_deref().is_none_or(|codec| codec == "none") {
            continue;
        }
        let Some(height) = format.height else {
            continue;
        };
        let fps = format.fps.unwrap_or(0.0).round() as u32;
        let resolution = Resolution::from_size(format.width.unwrap_or(height), height, fps);
        match resolutions
            .iter_mut()
            .find(|known| known.lines == resolution.lines)
        {
            Some(known) => known.fps = known.fps.max(resolution.fps),
            None => resolutions.push(resolution),
        }
    }
    resolutions.sort_by_key(|resolution| Reverse(resolution.lines));
    resolutions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolutions_from_formats() {
        let json = r#"{"id": "dQw4w9WgXcQ", "formats": [
            {"format_id": "sb0", "vcodec": "none", "acodec": "none", "width": 160, "height": 90},
            {"format_id": "251", "vcodec": "none", "acodec": "opus"},
            {"format_id": "134", "vcodec": "avc1", "width": 640, "height": 360, "fps": 30},
            {"format_id": "247", "vcodec": "vp9", "width": 1280, "height": 720, "fps": 30},
            {"format_id": "302", "vcodec": "vp9", "width": 1280, "height": 720, "fps": 60},
            {"format_id": "303", "vcodec": "vp9", "width": 1920, "height": 1080, "fps": 59.94},
            {"format_id": "18", "vcodec": "avc1", "acodec": "mp4a", "width": 640, "height": 360}
        ]}"#;
        let labels: Vec<String> = ytdl_loaded(json)
            .resolutions
            .into_iter()
            .map(Resolution::label)
            .collect();
        assert_eq!(labels, ["1080p60", "720p60", "360p"]);
    }

    #[test]
    fn details_of_a_linked_video() {
        let json = r#"{"id": "dQw4w9WgXcQ", "title": "Never Gonna Give You Up",
                       "channel": "Rick Astley", "channel_id": "UCuAXFkgsw1L7xaCfnd5JJOw",
                       "duration": 213, "view_count": 1700000000, "timestamp": 1256453463,
                       "live_status": "not_live", "formats": []}"#;
        let video = ytdl_loaded(json).video.unwrap();
        assert_eq!(video.title, "Never Gonna Give You Up");
        assert_eq!(
            video.channel_id.as_deref(),
            Some("UCuAXFkgsw1L7xaCfnd5JJOw")
        );
        assert_eq!(video.duration, Some(213.0));
        assert_eq!(video.published_at, Some(1_256_453_463));
        assert_eq!(ytdl_loaded("{}").video, None);
    }

    #[test]
    fn vertical_videos_by_their_smaller_side() {
        let json = r#"{"formats": [
            {"vcodec": "vp9", "width": 1080, "height": 1920, "fps": 30},
            {"vcodec": "vp9", "width": 720, "height": 1280, "fps": 30}
        ]}"#;
        let lines: Vec<u32> = ytdl_loaded(json)
            .resolutions
            .iter()
            .map(|r| r.lines)
            .collect();
        assert_eq!(lines, [1080, 720]);
        assert!(ytdl_loaded("not json").resolutions.is_empty());
    }

    #[test]
    fn extracts_split_dash_https_streams_with_earliest_expiry_and_redacted_debug() {
        let json = r#"{
            "id": "dQw4w9WgXcQ",
            "live_status": "not_live",
            "requested_formats": [
                {
                    "url": "https://rr1.example.invalid/videoplayback?expire=1800000500&itag=248",
                    "protocol": "https",
                    "vcodec": "vp9",
                    "acodec": "none",
                    "http_headers": {"User-Agent": "TestUA/1.0"}
                },
                {
                    "url": "https://rr2.example.invalid/videoplayback/expire/1800000200/itag/251",
                    "protocol": "https",
                    "vcodec": "none",
                    "acodec": "opus"
                }
            ]
        }"#;
        let streams = ytdl_loaded(json).streams.expect("split streams");
        assert_eq!(
            streams.primary_url,
            "https://rr1.example.invalid/videoplayback?expire=1800000500&itag=248"
        );
        assert_eq!(
            streams.audio_url.as_deref(),
            Some("https://rr2.example.invalid/videoplayback/expire/1800000200/itag/251")
        );
        assert_eq!(streams.user_agent.as_deref(), Some("TestUA/1.0"));
        assert_eq!(streams.expires_at, 1_800_000_200);
        assert!(streams.is_fresh(1_800_000_000));
        assert!(!streams.is_fresh(1_800_000_100));

        let debug = format!("{streams:?}");
        assert!(!debug.contains("example.invalid"));
        assert!(!debug.contains("TestUA"));
    }

    #[test]
    fn skips_live_non_https_and_missing_expiry_streams() {
        let live = r#"{
            "live_status": "is_live",
            "url": "https://rr1.example.invalid/videoplayback?expire=1800000500",
            "protocol": "https"
        }"#;
        assert!(ytdl_loaded(live).streams.is_none());

        let hls = r#"{
            "live_status": "not_live",
            "url": "https://manifest.example.invalid/index.m3u8?expire=1800000500",
            "protocol": "m3u8_native"
        }"#;
        assert!(ytdl_loaded(hls).streams.is_none());

        let no_expire = r#"{
            "live_status": "not_live",
            "url": "https://rr1.example.invalid/videoplayback?itag=18",
            "protocol": "https"
        }"#;
        assert!(ytdl_loaded(no_expire).streams.is_none());
    }
}
