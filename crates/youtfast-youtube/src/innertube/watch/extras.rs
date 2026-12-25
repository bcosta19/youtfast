//! Player extras: storyboards and caption tracks from `/youtubei/v1/player`.

use serde_json::Value;

use super::super::client::{Client, Error};
use super::super::edit::{Lookup as _, text};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoryboardSpec {
    pub url_template: String,
    pub frame_width: u32,
    pub frame_height: u32,
    pub frames_per_page_x: u32,
    pub frames_per_page_y: u32,
    pub total_count: u32,
    pub duration_per_frame: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptionTrack {
    pub url: String,
    pub lang: String,
    pub lang_name: String,
    pub auto_generated: bool,
}

/// Fetches unauthenticated storyboard and caption metadata from `/youtubei/v1/player`.
pub async fn player_extras(
    rp: &Client,
    id: &str,
) -> Result<(Vec<StoryboardSpec>, Vec<CaptionTrack>), Error> {
    let player = rp.post_player_unauthenticated(id).await?;
    let storyboards = player
        .at("/storyboards/playerStoryboardSpecRenderer/spec")
        .or_else(|| player.at("/storyboards/playerLiveStoryboardSpecRenderer/spec"))
        .and_then(Value::as_str)
        .map(parse_storyboard_spec)
        .unwrap_or_default();
    let captions = parse_caption_tracks(&player);
    Ok((storyboards, captions))
}

pub fn parse_storyboard_spec(spec: &str) -> Vec<StoryboardSpec> {
    let mut parts = spec.split('|');
    let Some(base_url) = parts.next() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (level, entry) in parts.enumerate() {
        let fields: Vec<&str> = entry.split('#').collect();
        if fields.len() < 8 {
            continue;
        }
        let Ok(frame_width) = fields[0].parse::<u32>() else {
            continue;
        };
        let Ok(frame_height) = fields[1].parse::<u32>() else {
            continue;
        };
        let Ok(total_count) = fields[2].parse::<u32>() else {
            continue;
        };
        let Ok(frames_per_page_x) = fields[3].parse::<u32>() else {
            continue;
        };
        let Ok(frames_per_page_y) = fields[4].parse::<u32>() else {
            continue;
        };
        let Ok(duration_per_frame) = fields[5].parse::<u32>() else {
            continue;
        };
        let name = fields[6];
        let sigh = fields[7];
        let sep = if base_url.contains('?') { '&' } else { '?' };
        let url_template = format!(
            "{}{sep}sigh={sigh}",
            base_url
                .replace("$L", &level.to_string())
                .replace("$N", name)
        );
        out.push(StoryboardSpec {
            url_template,
            frame_width,
            frame_height,
            frames_per_page_x,
            frames_per_page_y,
            total_count,
            duration_per_frame,
        });
    }
    out
}

pub(super) fn parse_caption_tracks(player: &Value) -> Vec<CaptionTrack> {
    let Some(tracks) = player
        .at("/captions/playerCaptionsTracklistRenderer/captionTracks")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    tracks
        .iter()
        .filter_map(|track| {
            let url = track.get("baseUrl")?.as_str()?.to_owned();
            let lang = track.get("languageCode")?.as_str()?.to_owned();
            let lang_name = text(track.get("name")).unwrap_or_else(|| lang.clone());
            let auto_generated = track.get("kind").and_then(Value::as_str) == Some("asr");
            Some(CaptionTrack {
                url,
                lang,
                lang_name,
                auto_generated,
            })
        })
        .collect()
}
