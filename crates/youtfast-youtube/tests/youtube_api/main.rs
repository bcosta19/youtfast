//! Regression tests for YouTube response formats.
//!
//! Tests pin entries of `docs/youtube-api-format.md` (`YT-n`) and behaviour
//! preserved when migrating to the in-tree client. The JSON below is trimmed
//! from response formats, with synthetic ids and URLs.

mod channel_tabs;
mod live;
mod lockups;
mod watch;

use serde_json::Value;
use youtfast_youtube::innertube;

fn parse_videos(json: &str) -> Vec<youtfast_core::model::Video> {
    let val: Value = serde_json::from_str(json).unwrap();
    innertube::items::collect_videos_and_ctoken(&val).0
}

fn parse_playlists(json: &str) -> Vec<youtfast_core::model::PlaylistSummary> {
    let val: Value = serde_json::from_str(json).unwrap();
    innertube::items::collect_playlists_and_ctoken(&val).0
}
