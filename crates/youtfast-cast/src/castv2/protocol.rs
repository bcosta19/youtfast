//! Cast v2 receiver discovery filters and JSON payload parsers.

use serde_json::Value;

use super::wire::Message;
use super::{Error, MAX_SCREEN_ID, NS_CONNECTION, NS_MDX, YOUTUBE_APP_ID};

/// Capability bit in Cast mDNS `ca` TXT records indicating video output.
const CAP_VIDEO_OUT: u64 = 1 << 0;
/// Capability bit in Cast mDNS `ca` TXT records indicating a speaker group.
const CAP_MULTIZONE_GROUP: u64 = 1 << 5;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct YouTubeApp {
    pub(super) session_id: String,
    pub(super) transport_id: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum YouTubeState {
    Absent,
    Initializing(Option<String>),
    Ready(YouTubeApp),
}

#[derive(Debug, PartialEq)]
pub(super) struct ReceiverVolume {
    pub(super) level: Option<f64>,
    pub(super) muted: Option<bool>,
    pub(super) fixed: bool,
}

#[derive(Debug, PartialEq)]
pub(super) struct ReceiverStatus {
    pub(super) youtube: YouTubeState,
    pub(super) volume: Option<ReceiverVolume>,
}

pub(super) enum MdxStatus {
    Ignored,
    Pending,
    Ready(String),
}

pub(super) enum RequestId {
    Matches,
    Broadcast,
    Other,
    Invalid,
}

pub(super) fn check_request_id(json: &Value, expected: u64) -> RequestId {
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

/// Whether a discovered Google Cast service can display video.
pub(crate) fn is_video_receiver(capabilities: Option<&str>, model: Option<&str>) -> bool {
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
pub(crate) fn clean_name(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).take(100).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "Google Cast".into()
    } else {
        trimmed.into()
    }
}

pub(super) fn mdx_message(
    msg: &Message,
    json: &Value,
    transport_id: &str,
) -> Result<MdxStatus, Error> {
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

pub(super) fn parse_receiver_status(json: &Value) -> Result<ReceiverStatus, Error> {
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
                    _ => YouTubeState::Initializing(session_id.map(str::to_owned)),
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
            muted: vol.get("muted").and_then(Value::as_bool),
            fixed: vol.get("controlType").and_then(Value::as_str) == Some("fixed"),
        }),
        Some(_) => return Err(Error::InvalidResponse),
    };
    Ok(ReceiverStatus { youtube, volume })
}
