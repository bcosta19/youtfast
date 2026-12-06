//! Channel pages: Videos, Shorts, Live, Playlists, Search and About tabs,
//! sort tokens (`YT-1`), tab parameters (`YT-3`), and header counts (`YT-5`).

use std::borrow::Cow;

use serde_json::{Value, json};

use super::More;
use super::client::{Client, ContinuationEndpoint, base64_urlencoded, proto_bytes, proto_varint};
use super::discovery::ChannelOrder;
use super::edit::{Lookup as _, collect, find, text};
use super::items::{collect_playlists_and_ctoken, collect_videos_and_ctoken, parse_count, widest};
use youtfast_core::model::{ChannelAbout, ChannelHeader, ChannelTab, PlaylistSummary, Video};

pub const TAB_VIDEOS_PARAMS: &str = "EgZ2aWRlb3PyBgQKAjoA";
pub const TAB_SHORTS_PARAMS: &str = "EgZzaG9ydHPyBgUKA5oBAA%3D%3D";
pub const TAB_LIVE_PARAMS: &str = "EgdzdHJlYW1z8gYECgJ6AA%3D%3D";
pub const TAB_PLAYLISTS_PARAMS: &str = "EglwbGF5bGlzdHPyBgoKCEIGCgIQaCIA";
pub const TAB_SEARCH_PARAMS: &str = "EgZzZWFyY2jyBgQKAloA";
pub const TAB_ABOUT_PARAMS: &str = "EgVhYm91dPIGBAoCEgA%3D";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelVideoTab {
    Videos,
    Shorts,
    Live,
}

impl ChannelVideoTab {
    pub fn params(self) -> &'static str {
        match self {
            Self::Videos => TAB_VIDEOS_PARAMS,
            Self::Shorts => TAB_SHORTS_PARAMS,
            Self::Live => TAB_LIVE_PARAMS,
        }
    }
}

/// The `params` values YouTFast sends for each channel tab (`YT-3`).
pub fn channel_tab_params() -> Vec<(&'static str, String)> {
    vec![
        ("videos", TAB_VIDEOS_PARAMS.to_owned()),
        ("shorts", TAB_SHORTS_PARAMS.to_owned()),
        ("live", TAB_LIVE_PARAMS.to_owned()),
        ("playlists", TAB_PLAYLISTS_PARAMS.to_owned()),
        ("search", TAB_SEARCH_PARAMS.to_owned()),
        ("about", TAB_ABOUT_PARAMS.to_owned()),
    ]
}

/// Builds a channel tab sort continuation token (`YT-1`).
pub fn channel_order_token(
    channel_id: &str,
    tab: ChannelVideoTab,
    order: ChannelOrder,
    target_id: &str,
) -> String {
    let (tab_field, envelope, order_val) = match tab {
        ChannelVideoTab::Videos => (
            15,
            8,
            match order {
                ChannelOrder::Latest => 4,
                ChannelOrder::Popular => 2,
                ChannelOrder::Oldest => 5,
            },
        ),
        ChannelVideoTab::Shorts => (
            10,
            7,
            match order {
                ChannelOrder::Latest => 4,
                ChannelOrder::Popular => 2,
                ChannelOrder::Oldest => 5,
            },
        ),
        ChannelVideoTab::Live => (
            14,
            8,
            match order {
                ChannelOrder::Latest => 12,
                ChannelOrder::Popular => 14,
                ChannelOrder::Oldest => 13,
            },
        ),
    };

    let mut sort_msg = Vec::new();
    proto_bytes(1, target_id.as_bytes(), &mut sort_msg);
    proto_varint(3, order_val, &mut sort_msg);

    let mut tab_msg = Vec::new();
    proto_bytes(envelope, &sort_msg, &mut tab_msg);

    let mut section_msg = Vec::new();
    proto_bytes(tab_field, &tab_msg, &mut section_msg);

    let mut inner_110 = Vec::new();
    proto_bytes(3, &section_msg, &mut inner_110);

    let mut inner_root = Vec::new();
    proto_bytes(110, &inner_110, &mut inner_root);

    let inner_b64 = base64_urlencoded(&inner_root);

    let mut outer_80226972 = Vec::new();
    proto_bytes(2, channel_id.as_bytes(), &mut outer_80226972);
    proto_bytes(3, inner_b64.as_bytes(), &mut outer_80226972);

    let mut outer_root = Vec::new();
    proto_bytes(80_226_972, &outer_80226972, &mut outer_root);

    base64_urlencoded(&outer_root)
}

/// Parses `(subscribers, videos)` from a channel header's `metadataRows` (`YT-5`).
pub fn channel_header_counts(metadata: &Value) -> (Option<u64>, Option<u64>) {
    let mut subscribers = None;
    let mut videos = None;
    if let Some(rows) = metadata.get("metadataRows").and_then(Value::as_array) {
        for row in rows {
            if let Some(parts) = row.get("metadataParts").and_then(Value::as_array) {
                for part in parts {
                    let Some(content) = part
                        .at("/text/content")
                        .or_else(|| part.get("simpleText"))
                        .and_then(Value::as_str)
                    else {
                        continue;
                    };
                    let lower = content.to_ascii_lowercase();
                    if subscribers.is_none()
                        && (lower.contains("subscriber") || lower.contains("inscrito"))
                    {
                        subscribers = parse_count(content);
                    } else if videos.is_none()
                        && (lower.contains("video") || lower.contains("vídeo"))
                    {
                        videos = parse_count(content);
                    }
                }
            }
        }
    }
    (subscribers, videos)
}

/// Extracts `ChannelHeader` from a channel `browse` response.
pub fn parse_channel_header(page: &Value, fallback_id: &str) -> ChannelHeader {
    let modern = page.at("/header/pageHeaderRenderer/content/pageHeaderViewModel");
    let c4 = page.at("/header/c4TabbedHeaderRenderer");
    let meta = page.at("/metadata/channelMetadataRenderer");

    let id = meta
        .and_then(|m| m.get("externalId"))
        .or_else(|| c4.and_then(|c| c.get("channelId")))
        .and_then(Value::as_str)
        .unwrap_or(fallback_id)
        .to_owned();

    let name = modern
        .and_then(|m| {
            m.at("/title/dynamicTextViewModel/text/content")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .or_else(|| {
            page.at("/header/pageHeaderRenderer/pageTitle")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .or_else(|| {
            c4.and_then(|c| c.get("title"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .or_else(|| {
            meta.and_then(|m| m.get("title"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default();

    let metadata_vm = modern.and_then(|m| m.at("/metadata/contentMetadataViewModel"));
    let (mut subscribers, mut videos) = metadata_vm
        .map(channel_header_counts)
        .unwrap_or((None, None));
    if subscribers.is_none() {
        subscribers = c4
            .and_then(|c| text(c.get("subscriberCountText")))
            .and_then(|s| parse_count(&s));
    }
    if videos.is_none() {
        videos = c4
            .and_then(|c| text(c.get("videosCountText")))
            .and_then(|v| parse_count(&v));
    }

    let handle = metadata_vm
        .and_then(|m| {
            m.at("/metadataRows/0/metadataParts/0/text/content")
                .and_then(Value::as_str)
                .filter(|s| s.starts_with('@'))
                .map(str::to_owned)
        })
        .or_else(|| {
            c4.and_then(|c| text(c.get("channelHandleText")))
                .filter(|s| s.starts_with('@'))
        })
        .or_else(|| {
            meta.and_then(|m| m.get("vanityChannelUrl"))
                .and_then(Value::as_str)
                .and_then(|url| url.rsplit('/').next())
                .filter(|s| s.starts_with('@'))
                .map(str::to_owned)
        });

    let avatar = widest(
        modern
            .and_then(|m| {
                m.at("/image/decoratedAvatarViewModel/avatar/avatarViewModel/image/sources")
                    .or_else(|| m.at("/image/contentPreviewImageViewModel/image/sources"))
            })
            .or_else(|| c4.and_then(|c| c.at("/avatar/thumbnails")))
            .or_else(|| meta.and_then(|m| m.at("/avatar/thumbnails"))),
    );

    let banner = widest(
        modern
            .and_then(|m| m.at("/banner/imageBannerViewModel/image/sources"))
            .or_else(|| c4.and_then(|c| c.at("/banner/thumbnails"))),
    );

    let (has_shorts, has_live) = detect_channel_tabs(page);

    ChannelHeader {
        id,
        name,
        handle,
        avatar,
        banner,
        subscribers,
        videos,
        has_shorts,
        has_live,
    }
}

fn detect_channel_tabs(page: &Value) -> (bool, bool) {
    let mut has_shorts = false;
    let mut has_live = false;
    if let Some(tabs) = page
        .at("/contents/twoColumnBrowseResultsRenderer/tabs")
        .and_then(Value::as_array)
    {
        for tab in tabs {
            let renderer = tab
                .get("tabRenderer")
                .or_else(|| tab.get("expandableTabRenderer"));
            let Some(renderer) = renderer else {
                continue;
            };
            let title = renderer
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_ascii_lowercase();
            let params = renderer
                .at("/endpoint/browseEndpoint/params")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if title == "shorts" || params == TAB_SHORTS_PARAMS {
                has_shorts = true;
            } else if title == "live" || params == TAB_LIVE_PARAMS {
                has_live = true;
            }
        }
    }
    (has_shorts, has_live)
}

/// Resolves a channel's `UC…` id from a handle or vanity path (`@handle`, `c/name`).
pub async fn resolve_channel_id<'a>(rp: &Client, id: &'a str) -> Result<Cow<'a, str>, String> {
    if id.starts_with("UC") {
        return Ok(Cow::Borrowed(id));
    }
    let url = format!("https://www.youtube.com/{}", id.trim_start_matches('/'));
    let resp = rp
        .post_raw(
            "navigation/resolve_url",
            &json!({ "url": url }),
            false,
            None,
        )
        .await
        .map_err(super::text)?;
    let resolved = resp
        .at("/endpoint/browseEndpoint/browseId")
        .and_then(Value::as_str)
        .filter(|b| b.starts_with("UC"))
        .ok_or_else(|| "Could not complete the YouTube request. Retry.".to_owned())?;
    Ok(Cow::Owned(resolved.to_owned()))
}

/// Fetches a channel's Videos, Shorts, Live or Search tab.
pub async fn channel_tab(
    rp: &Client,
    id: &str,
    tab: &ChannelTab,
    order: ChannelOrder,
) -> Result<(ChannelHeader, Vec<Video>, Option<More>), String> {
    let id = resolve_channel_id(rp, id).await?;
    let id = id.as_ref();

    let (body, video_tab) = match tab {
        ChannelTab::Search(query) => (
            json!({
                "browseId": id,
                "params": TAB_SEARCH_PARAMS,
                "query": query,
            }),
            None,
        ),
        ChannelTab::Videos => (
            json!({ "browseId": id, "params": ChannelVideoTab::Videos.params() }),
            Some(ChannelVideoTab::Videos),
        ),
        ChannelTab::Shorts => (
            json!({ "browseId": id, "params": ChannelVideoTab::Shorts.params() }),
            Some(ChannelVideoTab::Shorts),
        ),
        ChannelTab::Live => (
            json!({ "browseId": id, "params": ChannelVideoTab::Live.params() }),
            Some(ChannelVideoTab::Live),
        ),
        _ => unreachable!("channel_tab is for the video tabs"),
    };

    let page = rp
        .post_raw("browse", &body, false, None)
        .await
        .map_err(super::text)?;
    let header = parse_channel_header(&page, id);
    let visitor_data = page
        .at("/responseContext/visitorData")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let active_page = if order != ChannelOrder::Latest
        && let Some(vtab) = video_tab
    {
        let token = find_sort_chip_token(&page, order)
            .or_else(|| {
                find_target_uuid(&page).map(|target| channel_order_token(id, vtab, order, &target))
            })
            .ok_or_else(|| "Could not complete the YouTube request. Retry.".to_owned())?;
        rp.post_raw(
            "browse",
            &json!({ "continuation": token }),
            false,
            visitor_data.as_deref(),
        )
        .await
        .map_err(super::text)?
    } else {
        page
    };

    let (mut videos, ctoken) = collect_videos_and_ctoken(&active_page);
    let owner = super::Owner::of(&header);
    let shorts = *tab == ChannelTab::Shorts;
    for video in &mut videos {
        video.short |= shorts;
        owner.fill(video);
    }
    let more = ctoken.map(|ctoken| More {
        ctoken,
        endpoint: ContinuationEndpoint::Browse,
        visitor_data,
        authenticated: false,
        ours: false,
        owner: Some(Box::new(owner)),
    });
    Ok((header, videos, more))
}

fn find_sort_chip_token(page: &Value, order: ChannelOrder) -> Option<String> {
    let index = match order {
        ChannelOrder::Latest => 0,
        ChannelOrder::Popular => 1,
        ChannelOrder::Oldest => 2,
    };
    let mut chips = Vec::new();
    collect(page, &mut |value| {
        if let Some(token) = value
            .at("/chipViewModel/tapCommand/innertubeCommand/continuationCommand/token")
            .or_else(|| {
                value.at("/chipCloudChipRenderer/navigationEndpoint/continuationCommand/token")
            })
            .and_then(Value::as_str)
        {
            chips.push(token.to_owned());
        }
    });
    chips.get(index).cloned()
}

fn find_target_uuid(page: &Value) -> Option<String> {
    find(page, &|value| {
        value
            .get("targetId")
            .and_then(Value::as_str)
            .filter(|s| s.len() == 36 && s.chars().filter(|&c| c == '-').count() == 4)
            .map(str::to_owned)
    })
}

/// Fetches a channel's Playlists tab.
pub async fn channel_playlists_page(
    rp: &Client,
    id: &str,
) -> Result<(ChannelHeader, Vec<PlaylistSummary>, Option<More>), String> {
    let id = resolve_channel_id(rp, id).await?;
    let id = id.as_ref();
    let page = rp
        .post_raw(
            "browse",
            &json!({ "browseId": id, "params": TAB_PLAYLISTS_PARAMS }),
            false,
            None,
        )
        .await
        .map_err(super::text)?;
    let header = parse_channel_header(&page, id);
    let visitor_data = page
        .at("/responseContext/visitorData")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let (playlists, ctoken) = collect_playlists_and_ctoken(&page);
    let more = ctoken.map(|ctoken| More {
        ctoken,
        endpoint: ContinuationEndpoint::Browse,
        visitor_data,
        authenticated: false,
        ours: false,
        owner: None,
    });
    Ok((header, playlists, more))
}

/// Fetches a channel's About tab.
pub async fn channel_about(
    rp: &Client,
    id: &str,
    _needs_header: bool,
) -> Result<(Option<ChannelHeader>, ChannelAbout), String> {
    let id = resolve_channel_id(rp, id).await?;
    let id = id.as_ref();
    let page = rp
        .post_raw(
            "browse",
            &json!({ "browseId": id, "params": TAB_ABOUT_PARAMS }),
            false,
            None,
        )
        .await
        .map_err(super::text)?;
    let header = parse_channel_header(&page, id);
    let about = parse_channel_about(&page, &header);
    Ok((Some(header), about))
}

fn parse_channel_about(page: &Value, header: &ChannelHeader) -> ChannelAbout {
    let vm = find(page, &|v| v.get("aboutChannelViewModel"));
    let meta = page.at("/metadata/channelMetadataRenderer");

    let description = vm
        .and_then(|v| v.at("/description/content").and_then(Value::as_str))
        .or_else(|| meta.and_then(|m| m.get("description").and_then(Value::as_str)))
        .unwrap_or_default()
        .to_owned();

    let url = vm
        .and_then(|v| {
            v.at("/displayCanonicalChannelUrl/content")
                .or_else(|| v.at("/canonicalChannelUrl/content"))
                .and_then(Value::as_str)
        })
        .or_else(|| meta.and_then(|m| m.get("channelUrl").and_then(Value::as_str)))
        .map(|u| {
            if u.starts_with("http://") || u.starts_with("https://") {
                u.to_owned()
            } else {
                format!("https://{u}")
            }
        })
        .unwrap_or_default();

    let views = vm
        .and_then(|v| v.at("/viewCountText/content").and_then(Value::as_str))
        .and_then(parse_count);

    let subscribers = vm
        .and_then(|v| v.at("/subscriberCountText/content").and_then(Value::as_str))
        .and_then(parse_count)
        .or(header.subscribers);

    let videos = vm
        .and_then(|v| v.at("/videoCountText/content").and_then(Value::as_str))
        .and_then(parse_count)
        .or(header.videos);

    let country = vm
        .and_then(|v| v.at("/country/content").and_then(Value::as_str))
        .map(str::to_owned);

    let created = vm
        .and_then(|v| {
            text(v.get("joinedDateText")).or_else(|| {
                v.at("/joinedDateText/content")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
        })
        .and_then(|joined| parse_joined_date(&joined));

    let mut links = Vec::new();
    if let Some(link_items) = vm.and_then(|v| v.get("links")).and_then(Value::as_array) {
        for item in link_items {
            let link_vm = item.get("channelExternalLinkViewModel").unwrap_or(item);
            let title = link_vm
                .at("/title/content")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let raw_url = link_vm
                .at("/link/commandRuns/0/onTap/innertubeCommand/urlEndpoint/url")
                .or_else(|| link_vm.at("/link/content"))
                .and_then(Value::as_str);
            if let Some(raw_url) = raw_url {
                let clean = unwrap_about_url(raw_url);
                if !clean.is_empty() {
                    links.push((title, clean));
                }
            }
        }
    }

    ChannelAbout {
        description,
        views,
        subscribers,
        videos,
        country,
        created,
        url,
        links,
    }
}

fn unwrap_about_url(raw: &str) -> String {
    if let Ok(parsed) = url::Url::parse(raw)
        && parsed.path() == "/redirect"
        && let Some((_, q)) = parsed.query_pairs().find(|(k, _)| k == "q")
    {
        return q.into_owned();
    }
    if raw.starts_with("http://") || raw.starts_with("https://") {
        raw.to_owned()
    } else if !raw.is_empty() {
        format!("https://{raw}")
    } else {
        String::new()
    }
}

/// Parses `"Joined Oct 24, 2009"` into `"2009-10-24"`.
fn parse_joined_date(joined: &str) -> Option<String> {
    let text = joined.strip_prefix("Joined ").unwrap_or(joined).trim();
    let mut parts = text.split_whitespace();
    let month_str = parts.next()?;
    let day_str = parts.next()?.trim_end_matches(',');
    let year_str = parts.next()?;
    let lower = month_str.to_ascii_lowercase();
    let month = match lower.get(..3)? {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let day: u8 = day_str.parse().ok()?;
    let year: i32 = year_str.parse().ok()?;
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHANNEL: &str = "UCaaaaaaaaaaaaaaaaaaaaaa";

    fn modern_page() -> Value {
        json!({
            "metadata": { "channelMetadataRenderer": {
                "externalId": CHANNEL,
                "title": "Metadata title",
            }},
            "header": { "pageHeaderRenderer": {
                "pageTitle": "Page title",
                "content": { "pageHeaderViewModel": {
                    "title": { "dynamicTextViewModel": { "text": { "content": "Modern name" } } },
                    "metadata": { "contentMetadataViewModel": { "metadataRows": [
                        { "metadataParts": [ { "text": { "content": "@modern" } } ] },
                        { "metadataParts": [
                            { "text": { "content": "1.2M subscribers" } },
                            { "text": { "content": "345 videos" } },
                        ]},
                    ]}},
                    "image": { "decoratedAvatarViewModel": { "avatar": { "avatarViewModel": {
                        "image": { "sources": [
                            { "url": "//yt3.example/avatar-88", "width": 88 },
                            { "url": "//yt3.example/avatar-176", "width": 176 },
                        ]},
                    }}}},
                    "banner": { "imageBannerViewModel": { "image": { "sources": [
                        { "url": "https://yt3.example/banner-1060", "width": 1060 },
                        { "url": "https://yt3.example/banner-2560", "width": 2560 },
                        { "url": "https://yt3.example/banner-640", "width": 640 },
                    ]}}},
                }},
            }},
            "contents": { "twoColumnBrowseResultsRenderer": { "tabs": [
                { "tabRenderer": { "title": "Home" } },
                { "tabRenderer": { "title": "Shorts" } },
                { "tabRenderer": { "title": "Transmissões",
                    "endpoint": { "browseEndpoint": { "params": TAB_LIVE_PARAMS } } } },
            ]}},
        })
    }

    #[test]
    fn a_modern_header_reads_every_field_and_both_tabs() {
        let header = parse_channel_header(&modern_page(), "fallback");
        assert_eq!(header.id, CHANNEL);
        assert_eq!(header.name, "Modern name");
        assert_eq!(header.handle.as_deref(), Some("@modern"));
        assert_eq!(header.subscribers, Some(1_200_000));
        assert_eq!(header.videos, Some(345));
        assert_eq!(
            header.avatar.as_deref(),
            Some("https://yt3.example/avatar-176"),
            "the widest avatar, made absolute"
        );
        assert_eq!(
            header.banner.as_deref(),
            Some("https://yt3.example/banner-2560")
        );
        assert!(header.has_shorts, "found by its title");
        assert!(
            header.has_live,
            "found by its params when the title is translated"
        );
    }

    #[test]
    fn a_legacy_c4_header_reads_every_field() {
        let page = json!({
            "header": { "c4TabbedHeaderRenderer": {
                "channelId": CHANNEL,
                "title": "Legacy name",
                "subscriberCountText": { "simpleText": "572K subscribers" },
                "videosCountText": { "runs": [ { "text": "1,024" }, { "text": " videos" } ] },
                "channelHandleText": { "runs": [ { "text": "@legacy" } ] },
                "avatar": { "thumbnails": [ { "url": "https://yt3.example/c4-avatar", "width": 48 } ] },
                "banner": { "thumbnails": [ { "url": "https://yt3.example/c4-banner", "width": 1060 } ] },
            }},
            "contents": { "twoColumnBrowseResultsRenderer": { "tabs": [
                { "expandableTabRenderer": {
                    "endpoint": { "browseEndpoint": { "params": TAB_SHORTS_PARAMS } } } },
                { "tabRenderer": { "title": "live" } },
            ]}},
        });
        let header = parse_channel_header(&page, "fallback");
        assert_eq!(header.id, CHANNEL);
        assert_eq!(header.name, "Legacy name");
        assert_eq!(header.handle.as_deref(), Some("@legacy"));
        assert_eq!(header.subscribers, Some(572_000));
        assert_eq!(header.videos, Some(1024));
        assert_eq!(
            header.avatar.as_deref(),
            Some("https://yt3.example/c4-avatar")
        );
        assert_eq!(
            header.banner.as_deref(),
            Some("https://yt3.example/c4-banner")
        );
        assert!(header.has_shorts && header.has_live);
    }

    #[test]
    fn a_header_falls_back_to_the_page_title_metadata_and_the_requested_id() {
        let page = json!({
            "header": { "pageHeaderRenderer": { "pageTitle": "Only a page title" } },
        });
        let header = parse_channel_header(&page, "UCfallbackfallbackfallba");
        assert_eq!(header.id, "UCfallbackfallbackfallba");
        assert_eq!(header.name, "Only a page title");
        assert_eq!(header.handle, None);
        assert_eq!((header.subscribers, header.videos), (None, None));
        assert!(!header.has_shorts && !header.has_live);

        let page = json!({ "metadata": { "channelMetadataRenderer": {
            "title": "Metadata title",
            "vanityChannelUrl": "http://www.youtube.com/@vanity",
            "avatar": { "thumbnails": [ { "url": "https://yt3.example/meta", "width": 900 } ] },
        }}});
        let header = parse_channel_header(&page, "UCfallbackfallbackfallba");
        assert_eq!(header.name, "Metadata title");
        assert_eq!(header.handle.as_deref(), Some("@vanity"));
        assert_eq!(header.avatar.as_deref(), Some("https://yt3.example/meta"));
        assert_eq!(header.banner, None);
    }

    #[test]
    fn a_handle_must_start_with_an_at_sign() {
        let page = json!({
            "header": { "c4TabbedHeaderRenderer": {
                "title": "No handle",
                "channelHandleText": { "simpleText": "not-a-handle" },
            }},
            "metadata": { "channelMetadataRenderer": {
                "vanityChannelUrl": "http://www.youtube.com/c/OldCustomName",
            }},
        });
        assert_eq!(parse_channel_header(&page, CHANNEL).handle, None);
    }

    #[test]
    fn header_counts_read_portuguese_labels_and_keep_the_first_match() {
        let metadata = json!({ "metadataRows": [ { "metadataParts": [
            { "text": { "content": "2,5 mil inscritos" } },
            { "simpleText": "12 vídeos" },
            { "text": { "content": "99 videos" } },
        ]}]});
        let (subscribers, videos) = channel_header_counts(&metadata);
        assert!(subscribers.is_some());
        assert_eq!(videos, Some(12));
        assert_eq!(channel_header_counts(&json!({})), (None, None));
    }

    #[test]
    fn a_sort_chip_is_picked_by_its_position_in_either_format() {
        let page = json!({ "chips": [
            { "chipViewModel": { "tapCommand": { "innertubeCommand": {
                "continuationCommand": { "token": "latest" } } } } },
            { "chipCloudChipRenderer": { "navigationEndpoint": {
                "continuationCommand": { "token": "popular" } } } },
            { "chipViewModel": { "tapCommand": { "innertubeCommand": {
                "continuationCommand": { "token": "oldest" } } } } },
        ]});
        assert_eq!(
            find_sort_chip_token(&page, ChannelOrder::Latest).as_deref(),
            Some("latest")
        );
        assert_eq!(
            find_sort_chip_token(&page, ChannelOrder::Popular).as_deref(),
            Some("popular")
        );
        assert_eq!(
            find_sort_chip_token(&page, ChannelOrder::Oldest).as_deref(),
            Some("oldest")
        );
        let short = json!({ "chips": [ { "chipViewModel": { "tapCommand": {
            "innertubeCommand": { "continuationCommand": { "token": "latest" } } } } } ] });
        assert_eq!(find_sort_chip_token(&short, ChannelOrder::Oldest), None);
    }

    #[test]
    fn the_target_id_is_the_first_uuid_shaped_value() {
        let page = json!({ "a": { "targetId": "browse-feed-tab" }, "b": [
            { "targetId": "6b8fab71-0000-261f-96d9-14c14ef8d168" },
            { "targetId": "ffffffff-0000-0000-0000-000000000000" },
        ]});
        assert_eq!(
            find_target_uuid(&page).as_deref(),
            Some("6b8fab71-0000-261f-96d9-14c14ef8d168")
        );
        assert_eq!(find_target_uuid(&json!({ "targetId": "too-short" })), None);
    }

    fn header_with_counts() -> ChannelHeader {
        ChannelHeader {
            subscribers: Some(10),
            videos: Some(20),
            ..parse_channel_header(&json!({}), CHANNEL)
        }
    }

    #[test]
    fn the_about_view_model_reads_every_field_and_cleans_its_links() {
        let page = json!({ "onResponseReceivedEndpoints": [ { "appendContinuationItemsAction": {
            "continuationItems": [ { "aboutChannelRenderer": { "metadata": {
                "aboutChannelViewModel": {
                    "description": { "content": "About text" },
                    "displayCanonicalChannelUrl": { "content": "www.youtube.com/@about" },
                    "viewCountText": { "content": "1,234,567 views" },
                    "subscriberCountText": { "content": "3.4K subscribers" },
                    "videoCountText": { "content": "56 videos" },
                    "country": { "content": "Brazil" },
                    "joinedDateText": { "content": "Joined Oct 24, 2009" },
                    "links": [
                        { "channelExternalLinkViewModel": {
                            "title": { "content": "Site" },
                            "link": { "content": "example.com" },
                        }},
                        { "channelExternalLinkViewModel": {
                            "title": { "content": "Shop" },
                            "link": { "commandRuns": [ { "onTap": { "innertubeCommand": {
                                "urlEndpoint": { "url":
                                    "https://www.youtube.com/redirect?event=channel&q=https%3A%2F%2Fshop.example%2Fa%3Fb%3Dc" }
                            }}}]},
                        }},
                        { "channelExternalLinkViewModel": {
                            "title": { "content": "Empty" },
                            "link": { "content": "" },
                        }},
                    ],
                },
            }}}],
        }}]});
        let about = parse_channel_about(&page, &header_with_counts());
        assert_eq!(about.description, "About text");
        assert_eq!(about.url, "https://www.youtube.com/@about");
        assert_eq!(about.views, Some(1_234_567));
        assert_eq!(about.subscribers, Some(3_400));
        assert_eq!(about.videos, Some(56));
        assert_eq!(about.country.as_deref(), Some("Brazil"));
        assert_eq!(about.created.as_deref(), Some("2009-10-24"));
        assert_eq!(
            about.links,
            vec![
                ("Site".to_owned(), "https://example.com".to_owned()),
                ("Shop".to_owned(), "https://shop.example/a?b=c".to_owned()),
            ],
            "redirects are unwrapped and empty links dropped"
        );
    }

    #[test]
    fn the_about_tab_falls_back_to_the_metadata_and_the_header_counts() {
        let page = json!({ "metadata": { "channelMetadataRenderer": {
            "description": "Metadata description",
            "channelUrl": "https://www.youtube.com/channel/UCaaaaaaaaaaaaaaaaaaaaaa",
        }}});
        let about = parse_channel_about(&page, &header_with_counts());
        assert_eq!(about.description, "Metadata description");
        assert_eq!(
            about.url,
            "https://www.youtube.com/channel/UCaaaaaaaaaaaaaaaaaaaaaa"
        );
        assert_eq!((about.subscribers, about.videos), (Some(10), Some(20)));
        assert_eq!(
            (about.views, about.country, about.created),
            (None, None, None)
        );
        assert!(about.links.is_empty());

        let empty = parse_channel_about(&json!({}), &header_with_counts());
        assert_eq!(empty.description, "");
        assert_eq!(empty.url, "");
    }

    #[test]
    fn about_links_keep_schemes_and_unwrap_only_youtube_redirects() {
        assert_eq!(
            unwrap_about_url("http://plain.example"),
            "http://plain.example"
        );
        assert_eq!(unwrap_about_url("bare.example/x"), "https://bare.example/x");
        assert_eq!(unwrap_about_url(""), "");
        assert_eq!(
            unwrap_about_url("https://www.youtube.com/redirect?q=https%3A%2F%2Fa.example"),
            "https://a.example"
        );
        assert_eq!(
            unwrap_about_url("https://www.youtube.com/redirect?event=x"),
            "https://www.youtube.com/redirect?event=x",
            "a redirect without its target stays as it is"
        );
    }

    #[test]
    fn joined_dates_become_iso_dates_and_anything_else_is_dropped() {
        assert_eq!(
            parse_joined_date("Joined Oct 24, 2009").as_deref(),
            Some("2009-10-24")
        );
        assert_eq!(
            parse_joined_date("September 3, 2015").as_deref(),
            Some("2015-09-03")
        );
        assert_eq!(
            parse_joined_date("Joined Mai 3, 2015"),
            None,
            "an unknown month"
        );
        assert_eq!(parse_joined_date("Joined Oct, 2009"), None, "no day");
        assert_eq!(parse_joined_date("Joined Oct 24"), None, "no year");
        assert_eq!(parse_joined_date(""), None);
    }
}
