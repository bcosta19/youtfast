//! Playlist items: `lockupViewModel` playlists and podcasts and the older
//! `playlistRenderer` family.

use std::collections::HashSet;

use serde_json::Value;

use super::super::edit::{Lookup as _, collect_listed, find, text};
use super::{UnrecognisedItems, extract_ctoken, parse_count, widest};
use youtfast_core::model::PlaylistSummary;

/// Reads a `PlaylistSummary` from either a `lockupViewModel` (`YT-4`: playlist
/// or podcast) or an older `playlistRenderer` / `gridPlaylistRenderer`.
pub fn playlist_from_value(value: &Value) -> Option<PlaylistSummary> {
    if let Some(lockup) = value.get("lockupViewModel") {
        playlist_from_lockup(lockup)
    } else if let Some(renderer) = value
        .get("playlistRenderer")
        .or_else(|| value.get("gridPlaylistRenderer"))
        .or_else(|| value.get("compactPlaylistRenderer"))
    {
        playlist_from_renderer(renderer)
    } else {
        None
    }
}

pub fn playlist_from_lockup(lockup: &Value) -> Option<PlaylistSummary> {
    // YT-4: podcasts on the Playlists tab use LOCKUP_CONTENT_TYPE_PODCAST.
    let content_type = lockup.get("contentType")?.as_str()?;
    if !matches!(
        content_type,
        "LOCKUP_CONTENT_TYPE_PLAYLIST" | "LOCKUP_CONTENT_TYPE_PODCAST"
    ) {
        return None;
    }
    let id = lockup.get("contentId")?.as_str()?.to_owned();
    let metadata = lockup.at("/metadata/lockupMetadataViewModel")?;
    let name = metadata
        .at("/title/content")
        .and_then(Value::as_str)?
        .to_owned();
    let thumbnail = widest(
        lockup
            .at(
                "/contentImage/collectionThumbnailViewModel/primaryThumbnail/thumbnailViewModel/image/sources",
            )
            .or_else(|| lockup.at("/contentImage/thumbnailViewModel/image/sources")),
    );
    let badge = lockup.get("contentImage").and_then(|image| {
        find(image, &|v| {
            v.at("/thumbnailBadgeViewModel/text")
                .and_then(Value::as_str)
        })
    });
    let videos = badge.and_then(parse_count);
    let first_part = metadata
        .at("/metadata/contentMetadataViewModel/metadataRows/0/metadataParts/0/text/content")
        .and_then(Value::as_str)
        .filter(|part| {
            let lower = part.to_ascii_lowercase();
            !lower.contains("view full playlist")
                && !lower.contains("playlist")
                && !lower.contains("podcast")
                && !lower.contains("video")
                && !lower.contains("episode")
        })
        .map(str::to_owned);
    Some(PlaylistSummary {
        id,
        name,
        thumbnail,
        channel: first_part,
        videos,
    })
}

pub fn playlist_from_renderer(renderer: &Value) -> Option<PlaylistSummary> {
    let id = renderer.get("playlistId")?.as_str()?.to_owned();
    let name = text(renderer.get("title")).unwrap_or_default();
    let thumbnail = widest(
        renderer
            .at("/thumbnails/0/thumbnails")
            .or_else(|| renderer.at("/thumbnail/thumbnails"))
            .or_else(|| renderer.at("/playlistVideoThumbnailRenderer/thumbnail/thumbnails")),
    );
    let channel =
        text(renderer.get("shortBylineText")).or_else(|| text(renderer.get("longBylineText")));
    let videos = text(renderer.get("videoCountText"))
        .or_else(|| text(renderer.get("videoCountShortText")))
        .or_else(|| {
            renderer
                .get("videoCount")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .and_then(|count| parse_count(&count));
    Some(PlaylistSummary {
        id,
        name,
        thumbnail,
        channel,
        videos,
    })
}

pub fn collect_playlists_and_ctoken(page: &Value) -> (Vec<PlaylistSummary>, Option<String>) {
    let mut playlists: Vec<PlaylistSummary> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut ctoken = None;
    let mut unknown = UnrecognisedItems::default();
    collect_listed(page, &mut |value, listed| {
        unknown.note(value, listed);
        if let Some(pl) = playlist_from_value(value) {
            if seen.insert(pl.id.clone()) {
                playlists.push(pl);
            }
        } else if ctoken.is_none() {
            ctoken = extract_ctoken(value);
        }
    });
    unknown.report("playlists", playlists.len());
    (playlists, ctoken)
}
