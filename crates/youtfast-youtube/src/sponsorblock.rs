//! SponsorBlock (sponsor.ajay.app): the parts of a video its users marked
//! as sponsored, self-promotion, intro and so on.
//!
//! The request names only the first four hex digits of the id's SHA-256,
//! so the service learns a bucket of thousands of videos, not which one
//! plays; the answer is filtered here. Off unless the settings turn it on.

use std::sync::LazyLock;
use std::time::Duration;

use sha2::{Digest, Sha256};

use youtfast_core::model::{Segment, SegmentAction};

const DEFAULT_API_BASE: &str = "https://sponsor.ajay.app";
const MAX_RESPONSE_BYTES: u64 = 2 * 1024 * 1024;

/// What the request asks for: every category YouTFast names, skip and mute
/// segments (not the "full video is a sponsor" labels), pre-encoded for query strings.
const CATEGORIES_PARAM: &str = "%5B%22sponsor%22%2C%22selfpromo%22%2C%22interaction%22%2C%22intro%22%2C%22outro%22%2C%22preview%22%2C%22music_offtopic%22%2C%22filler%22%5D";
const ACTION_TYPES_PARAM: &str = "%5B%22skip%22%2C%22mute%22%5D";

static AGENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .into()
});

/// The segments of `id`, in time order. None
/// known is an empty list, not an error.
pub fn segments(id: &str) -> Result<Vec<Segment>, String> {
    segments_from(DEFAULT_API_BASE, id)
}

fn segments_from(base: &str, id: &str) -> Result<Vec<Segment>, String> {
    let url = format!(
        "{}/api/skipSegments/{}?categories={}&actionTypes={}",
        base.trim_end_matches('/'),
        prefix(id),
        CATEGORIES_PARAM,
        ACTION_TYPES_PARAM,
    );
    let mut response = AGENT
        .get(url)
        .call()
        .map_err(|_| "SponsorBlock could not be reached".to_owned())?;
    match response.status().as_u16() {
        200 => {
            let body = response
                .body_mut()
                .with_config()
                .limit(MAX_RESPONSE_BYTES)
                .read_to_vec()
                .map_err(|_| "SponsorBlock could not be reached".to_owned())?;
            Ok(parse_bytes(&body, id))
        }
        // No video in the bucket has segments.
        404 => Ok(Vec::new()),
        status => Err(format!("SponsorBlock answered {status}")),
    }
}

/// The hash prefix the request names.
fn prefix(id: &str) -> String {
    let digest = Sha256::digest(id.as_bytes());
    format!("{:02x}{:02x}", digest[0], digest[1])
}

/// The bucket's answer, down to `id`'s segments in time order.
fn parse_bytes(bytes: &[u8], id: &str) -> Vec<Segment> {
    let Ok(serde_json::Value::Array(videos)) = serde_json::from_slice(bytes) else {
        return Vec::new();
    };
    let mut segments: Vec<Segment> = videos
        .iter()
        .filter(|video| video["videoID"] == id)
        .flat_map(|video| video["segments"].as_array().cloned().unwrap_or_default())
        .filter_map(|segment| {
            let times = segment["segment"].as_array()?;
            let start = times.first()?.as_f64()?;
            let end = times.get(1)?.as_f64()?;
            let category = segment["category"].as_str()?.to_owned();
            let action = match segment.get("actionType") {
                None => SegmentAction::Skip,
                Some(value) => match value.as_str() {
                    Some("skip") => SegmentAction::Skip,
                    Some("mute") => SegmentAction::Mute,
                    _ => return None,
                },
            };
            (end > start).then_some(Segment {
                category,
                start,
                end,
                action,
            })
        })
        .collect();
    segments.sort_by(|a, b| a.start.total_cmp(&b.start));
    segments
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_names_only_a_hash_prefix() {
        // SHA-256 of "dQw4w9WgXcQ" starts 5f6b.
        assert_eq!(prefix("dQw4w9WgXcQ"), "5f6b");
        assert_eq!(ACTION_TYPES_PARAM, "%5B%22skip%22%2C%22mute%22%5D");
    }

    #[test]
    fn only_the_videos_segments_are_kept_in_time_order() {
        let json = r#"[
            {"videoID": "other", "segments": [
                {"category": "sponsor", "segment": [1.0, 2.0]}
            ]},
            {"videoID": "abc", "segments": [
                {"category": "outro", "segment": [90.0, 100.0], "actionType": "skip"},
                {"category": "sponsor", "segment": [10.5, 30.0]},
                {"category": "selfpromo", "segment": [40.0, 50.0], "actionType": "mute"},
                {"category": "sponsor", "segment": [0.0, 0.0], "actionType": "full"},
                {"category": "sponsor", "segment": [55.0, 65.0], "actionType": "poi"},
                {"category": "intro", "segment": [5.0, 5.0]}
            ]}
        ]"#;
        let segments = parse_bytes(json.as_bytes(), "abc");
        assert_eq!(
            segments,
            vec![
                Segment {
                    category: "sponsor".to_owned(),
                    start: 10.5,
                    end: 30.0,
                    action: SegmentAction::Skip,
                },
                Segment {
                    category: "selfpromo".to_owned(),
                    start: 40.0,
                    end: 50.0,
                    action: SegmentAction::Mute,
                },
                Segment {
                    category: "outro".to_owned(),
                    start: 90.0,
                    end: 100.0,
                    action: SegmentAction::Skip,
                },
            ]
        );
        assert!(parse_bytes(b"oops", "abc").is_empty());
    }

    #[test]
    fn sponsorblock_requests_reuse_a_pooled_http_connection() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            let first =
                r#"[{"videoID":"abc","segments":[{"category":"sponsor","segment":[1.0,2.0]}]}]"#;
            let second = "[]";
            for body in [first, second] {
                line.clear();
                while reader.read_line(&mut line).unwrap() > 0 {
                    if line == "\r\n" {
                        break;
                    }
                    line.clear();
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
                stream.flush().unwrap();
            }
        });
        let base = format!("http://{addr}");
        assert_eq!(segments_from(&base, "abc").unwrap().len(), 1);
        assert!(segments_from(&base, "def").unwrap().is_empty());
        server.join().unwrap();
    }
}
