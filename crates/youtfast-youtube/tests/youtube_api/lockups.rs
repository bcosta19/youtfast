//! Video items: Shorts (`YT-2`), video lockups (`YT-6`, `YT-7`) and
//! members-only badges (`YT-10`).

use youtfast_youtube::innertube;

use super::parse_videos;

// ---------------------------------------------------------------------------
// YT-2: Shorts items without `thumbnail`
// ---------------------------------------------------------------------------

#[test]
fn yt2_a_short_with_only_a_thumbnail_view_model_is_kept() {
    // The Shorts tab since 2026-10: no `thumbnail` field at all.
    let json = r#"[
      { "richItemRenderer": { "content": { "shortsLockupViewModel": {
          "entityId": "shorts-shelf-item-aaaaaaaaaaa",
          "accessibilityText": "A short, 63 million views - play Short",
          "thumbnailViewModel": { "thumbnailViewModel": { "image": { "sources": [
              { "url": "https://i.ytimg.com/vi/aaaaaaaaaaa/sardefault.jpg", "width": 405, "height": 720 }
          ] } } },
          "overlayMetadata": {
              "primaryText": { "content": "A short" },
              "secondaryText": { "content": "63M views" }
          }
      } } } }
    ]"#;
    let items = parse_videos(json);
    assert_eq!(items.len(), 1, "the short was dropped");
    let short = &items[0];
    assert_eq!(short.id, "aaaaaaaaaaa");
    assert_eq!(short.title, "A short");
    assert_eq!(short.views, Some(63_000_000));
    assert!(short.short);
}

#[test]
fn yt2_a_short_with_the_older_thumbnail_is_still_kept() {
    let json = r#"[
      { "shortsLockupViewModel": {
          "entityId": "shorts-shelf-item-bbbbbbbbbbb",
          "thumbnail": { "sources": [
              { "url": "https://i.ytimg.com/vi/bbbbbbbbbbb/frame0.jpg", "width": 1080, "height": 1920 }
          ] },
          "overlayMetadata": { "primaryText": { "content": "Another short" } }
      } }
    ]"#;
    let items = parse_videos(json);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, "bbbbbbbbbbb");
    assert_eq!(items[0].title, "Another short");
    assert!(items[0].short);
}

#[test]
fn account_feed_shorts_preserve_known_owners_for_channel_blocks() {
    use youtfast_core::model::Channel;
    use youtfast_storage::library::Library;
    use youtfast_youtube::innertube::items::collect_videos_and_ctoken;

    let page = serde_json::json!({
        "contents": [{"richShelfRenderer": {"contents": [
            {"shortsLockupViewModel": {
                "entityId": "shorts-shelf-item-aaaaaaaaaaa",
                "channelId": "UC_blocked",
                "thumbnail": {"sources": [{}]}
            }},
            {"shortsLockupViewModel": {
                "entityId": "shorts-shelf-item-bbbbbbbbbbb",
                "thumbnail": {"sources": [{}]}
            }},
            {"shortsLockupViewModel": {
                "entityId": "shorts-shelf-item-ccccccccccc",
                "thumbnail": {"sources": [{}]}
            }},
            {"shortsLockupViewModel": {
                "onTap": {"innertubeCommand": {"reelWatchEndpoint": {
                    "videoId": "bbbbbbbbbbb",
                    "channelId": "UC_blocked"
                }}},
                "thumbnail": {"sources": [{}]}
            }}
        ]}}]
    });
    let (videos, _) = collect_videos_and_ctoken(&page);
    assert_eq!(videos.len(), 3);
    let mut library = Library::default();
    assert!(library.block_channel(Channel {
        id: "UC_blocked".into(),
        name: "Blocked".into(),
        avatar: None,
    }));
    let visible_shorts: Vec<_> = videos
        .iter()
        .filter(|video| video.short && !library.is_hidden(video))
        .map(|video| video.id.as_str())
        .collect();
    assert_eq!(visible_shorts, ["ccccccccccc"]);
}

// ---------------------------------------------------------------------------
// YT-6: the channel's avatar on a video lockup
// ---------------------------------------------------------------------------

fn video_lockup(image: &str) -> String {
    format!(
        r#"[{{ "lockupViewModel": {{
          "contentId": "aaaaaaaaaaa",
          "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
          "contentImage": {{ "thumbnailViewModel": {{
              "image": {{ "sources": [ {{ "url": "https://i.ytimg.com/vi/aaaaaaaaaaa/hq720.jpg", "width": 720, "height": 404 }} ] }},
              "overlays": [ {{ "thumbnailOverlayBadgeViewModel": {{ "thumbnailBadges": [
                  {{ "thumbnailBadgeViewModel": {{ "text": "12:34" }} }}
              ] }} }} ]
          }} }},
          "metadata": {{ "lockupMetadataViewModel": {{
              "title": {{ "content": "A video" }},
              {image}
              "metadata": {{ "contentMetadataViewModel": {{ "metadataRows": [
                  {{ "metadataParts": [ {{ "text": {{ "content": "A channel",
                      "commandRuns": [ {{ "startIndex": 0, "length": 9, "onTap": {{ "innertubeCommand": {{
                          "commandMetadata": {{ "webCommandMetadata": {{ "webPageType": "WEB_PAGE_TYPE_CHANNEL" }} }},
                          "browseEndpoint": {{ "browseId": "UCaaaaaaaaaaaaaaaaaaaaaa" }} }} }} }} ] }} }} ] }},
                  {{ "metadataParts": [
                      {{ "text": {{ "content": "1.2K views" }} }},
                      {{ "text": {{ "content": "2 days ago" }} }}
                  ] }}
              ] }} }}
          }} }}
      }} }}]"#
    )
}

#[test]
fn yt6_a_video_lockup_keeps_its_channels_avatar() {
    // Home, subscriptions and related lists since 2026-10: the avatar sits
    // beside the title, not on the channel's row.
    let json = video_lockup(
        r#""image": { "decoratedAvatarViewModel": { "avatar": { "avatarViewModel": {
            "image": { "sources": [
                { "url": "https://yt3.ggpht.com/avatar=s68", "width": 68, "height": 68 }
            ] } } } } },"#,
    );
    let items = parse_videos(&json);
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0].channel_id.as_deref(),
        Some("UCaaaaaaaaaaaaaaaaaaaaaa"),
        "the channel was dropped"
    );
    assert_eq!(
        items[0].channel_avatar.as_deref(),
        Some("https://yt3.ggpht.com/avatar=s68"),
        "the avatar was dropped"
    );
}

#[test]
fn yt6_a_video_lockup_with_another_image_is_still_read() {
    // An image of another shape leaves the avatar out, not the video.
    let json = video_lockup(r#""image": { "somethingElse": {} },"#);
    let items = parse_videos(&json);
    assert_eq!(items.len(), 1, "the video was dropped");
    assert_eq!(
        items[0].channel_id.as_deref(),
        Some("UCaaaaaaaaaaaaaaaaaaaaaa")
    );
    assert!(items[0].channel_avatar.is_none());
}

// ---------------------------------------------------------------------------
// YT-7: video lockups on a channel's own tabs
// ---------------------------------------------------------------------------

/// A video of a channel's Videos tab as YouTube sent it on 2026-11-10: one
/// metadata row, no channel row; the length in a bottom overlay, beside other
/// overlays.
const CHANNEL_TAB_LOCKUP: &str = r#"[{ "richItemRenderer": { "content": { "lockupViewModel": {
    "contentId": "bbbbbbbbbbb",
    "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
    "contentImage": { "thumbnailViewModel": {
        "image": { "sources": [ { "url": "https://i.ytimg.com/vi/bbbbbbbbbbb/hq720.jpg", "width": 720, "height": 404 } ] },
        "overlays": [
            { "thumbnailBottomOverlayViewModel": { "badges": [
                { "thumbnailBadgeViewModel": { "text": "19:25", "badgeStyle": "THUMBNAIL_OVERLAY_BADGE_STYLE_DEFAULT" } }
            ] } },
            { "animatedThumbnailOverlayViewModel": { "thumbnail": {} } }
        ]
    } },
    "metadata": { "lockupMetadataViewModel": {
        "title": { "content": "A video" },
        "metadata": { "contentMetadataViewModel": { "delimiter": " • ", "metadataRows": [
            { "metadataParts": [
                { "text": { "content": "105K views" } },
                { "accessibilityLabel": "4 hours ago", "text": { "content": "4 hours ago" } }
            ] }
        ] } }
    } }
} } } }]"#;

#[test]
fn yt7_a_lone_metadata_row_is_read_as_views_and_age() {
    // Read as the channel's row, it lost views and age, and nothing was left
    // for the second row the code expected.
    let items = parse_videos(CHANNEL_TAB_LOCKUP);
    assert_eq!(items.len(), 1);
    let video = &items[0];
    assert_eq!(video.views, Some(105_000));
    assert_eq!(video.published.as_deref(), Some("4 hours ago"));
    assert!(video.published_at.is_some());
}

#[test]
fn yt7_the_length_in_a_bottom_overlay_is_read() {
    let items = parse_videos(CHANNEL_TAB_LOCKUP);
    assert_eq!(items[0].duration, Some(f64::from(19 * 60 + 25)));
}

#[test]
fn yt7_a_lockup_with_a_channel_row_keeps_every_field() {
    // Home, search and related lists still send the channel's row first.
    let items = parse_videos(&video_lockup(""));
    let video = &items[0];
    assert_eq!(
        video.channel_id.as_deref(),
        Some("UCaaaaaaaaaaaaaaaaaaaaaa")
    );
    assert_eq!(video.views, Some(1_200));
    assert_eq!(video.published.as_deref(), Some("2 days ago"));
    assert_eq!(video.duration, Some(f64::from(12 * 60 + 34)));
}

// ---------------------------------------------------------------------------
// Members-only badges
// ---------------------------------------------------------------------------

/// A channel-tab video with YouTube's "Members only" badge and age sharing a
/// metadata row, as @SamayRainaOfficial's Videos tab sent on 2026-11-16: the
/// channel row, then `[age] + badges`, with no view count.
const MEMBERS_ONLY_LOCKUP: &str = r#"[{ "richItemRenderer": { "content": { "lockupViewModel": {
    "contentId": "ccccccccccc",
    "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
    "contentImage": { "thumbnailViewModel": {
        "image": { "sources": [ { "url": "https://i.ytimg.com/vi/ccccccccccc/hq720.jpg", "width": 720, "height": 404 } ] }
    } },
    "metadata": { "lockupMetadataViewModel": {
        "title": { "content": "A members-only video" },
        "metadata": { "contentMetadataViewModel": { "metadataRows": [
            { "metadataParts": [ { "text": { "content": "Samay Raina",
                "commandRuns": [ { "onTap": { "innertubeCommand":
                    { "browseEndpoint": { "browseId": "UCAov2BBv1ZJav0c_yHEciAw" } } } } ] } } ] },
            { "metadataParts": [ { "text": { "content": "2 months ago" } } ],
                "badges": [ { "badgeViewModel": {
                    "badgeText": "Members only",
                    "badgeStyle": "BADGE_MEMBERS_ONLY",
                    "iconName": "SPONSORSHIP_STAR"
                } } ] }
        ] } }
    } }
} } } }]"#;

#[test]
fn a_channel_lockup_keeps_the_members_only_badge() {
    let items = parse_videos(MEMBERS_ONLY_LOCKUP);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].members_only, Some(true));
    assert!(items[0].is_members_only());
}

// YT-10: the badge shares the age's metadata row and the card has no view
// count, so the age must not be read as views.
#[test]
fn yt10_a_members_only_channel_lockup_keeps_its_age() {
    let items = parse_videos(MEMBERS_ONLY_LOCKUP);
    let video = &items[0];
    assert_eq!(video.channel.as_deref(), Some("Samay Raina"));
    assert_eq!(
        video.channel_id.as_deref(),
        Some("UCAov2BBv1ZJav0c_yHEciAw")
    );
    assert_eq!(video.views, None);
    assert_eq!(video.published.as_deref(), Some("2 months ago"));
    assert!(video.published_at.is_some());
}

#[test]
fn yt10_a_scheduled_card_keeps_its_date_and_views() {
    let json = r#"[{ "richItemRenderer": { "content": { "lockupViewModel": {
        "contentId": "eeeeeeeeeee",
        "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
        "metadata": { "lockupMetadataViewModel": {
            "title": { "content": "A scheduled premiere" },
            "metadata": { "contentMetadataViewModel": { "metadataRows": [
                { "metadataParts": [
                    { "text": { "content": "105K views" } },
                    { "text": { "content": "Scheduled for Nov 23, 2026" } }
                ] }
            ] } }
        } }
    } } } }]"#;
    let items = parse_videos(json);
    let video = &items[0];
    assert_eq!(video.views, Some(105_000));
    assert_eq!(
        video.published.as_deref(),
        Some("Scheduled for Nov 23, 2026")
    );
}

#[test]
fn yt10_an_unlinked_channel_name_is_not_read_as_a_view_count() {
    let json = r#"[{ "richItemRenderer": { "content": { "lockupViewModel": {
        "contentId": "fffffffffff",
        "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
        "metadata": { "lockupMetadataViewModel": {
            "title": { "content": "A members-only video" },
            "metadata": { "contentMetadataViewModel": { "metadataRows": [
                { "metadataParts": [ { "text": { "content": "50 Cent" } } ] },
                { "metadataParts": [ { "text": { "content": "2 months ago" } } ],
                    "badges": [ { "badgeViewModel": {
                        "badgeStyle": "BADGE_MEMBERS_ONLY"
                    } } ] }
            ] } }
        } }
    } } } }]"#;
    let items = parse_videos(json);
    let video = &items[0];
    assert_eq!(video.channel.as_deref(), Some("50 Cent"));
    assert_eq!(video.channel_id, None);
    assert_eq!(video.views, None);
    assert_eq!(video.published.as_deref(), Some("2 months ago"));
    assert!(video.is_members_only());
}

#[test]
fn yt10_unlinked_channel_names_like_premier_league_and_tech_reviews_are_preserved() {
    for (channel_name, stats_parts) in [
        ("Premier League", r#"["105K views", "4 hours ago"]"#),
        ("Tech Reviews", r#"["105K views", "4 hours ago"]"#),
        ("Bird Watching", r#"["2 months ago"]"#),
        ("Will Smith", r#"["2 months ago"]"#),
        ("5 Minute Crafts", r#"["10K views", "1 day ago"]"#),
    ] {
        let parts: Vec<String> = serde_json::from_str(stats_parts).unwrap();
        let stats_json: Vec<serde_json::Value> = parts
            .iter()
            .map(|text| serde_json::json!({ "text": { "content": text } }))
            .collect();
        let json = serde_json::json!([{ "richItemRenderer": { "content": { "lockupViewModel": {
            "contentId": "ggggggggggg",
            "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
            "metadata": { "lockupMetadataViewModel": {
                "title": { "content": "A video" },
                "metadata": { "contentMetadataViewModel": { "metadataRows": [
                    { "metadataParts": [ { "text": { "content": channel_name } } ] },
                    { "metadataParts": stats_json }
                ] } }
            } }
        } } } }])
        .to_string();
        let items = parse_videos(&json);
        let video = &items[0];
        assert_eq!(
            video.channel.as_deref(),
            Some(channel_name),
            "lost unlinked channel name {channel_name}"
        );
        assert!(video.published.is_some());
    }
}

#[test]
fn yt10_oversized_relative_age_does_not_overflow() {
    assert_eq!(
        innertube::items::parse_relative_age("999999999999999999 years ago"),
        None
    );
    assert_eq!(innertube::items::parse_relative_age("-5 days ago"), None);
    assert_eq!(
        innertube::items::parse_relative_age("5 Minute Crafts"),
        None
    );
    assert!(innertube::items::parse_relative_age("Streamed 2 days ago").is_some());

    let json = r#"[{ "richItemRenderer": { "content": { "lockupViewModel": {
        "contentId": "hhhhhhhhhhh",
        "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
        "metadata": { "lockupMetadataViewModel": {
            "title": { "content": "An oversized age" },
            "metadata": { "contentMetadataViewModel": { "metadataRows": [
                { "metadataParts": [ { "text": { "content": "999999999999999999 years ago" } } ] }
            ] } }
        } }
    } } } }]"#;
    let items = parse_videos(json);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].published_at, None);
    assert_eq!(
        items[0].published.as_deref(),
        Some("999999999999999999 years ago")
    );
}

#[test]
fn a_stored_video_without_members_only_still_loads() {
    let video: youtfast_core::model::Video =
        serde_json::from_str(r#"{"id":"aaaaaaaaaaa","title":"Old card"}"#).unwrap();
    assert_eq!(video.members_only, None);
    assert!(!video.is_members_only());
}

#[test]
fn an_ordinary_channel_lockup_is_not_members_only() {
    let items = parse_videos(CHANNEL_TAB_LOCKUP);
    assert_eq!(items[0].members_only, Some(false));
    assert!(!items[0].is_members_only());
}

#[test]
fn an_older_video_renderer_keeps_the_members_only_badge() {
    let json = r#"[{ "videoRenderer": {
        "videoId": "ddddddddddd",
        "title": { "simpleText": "A members-only video" },
        "badges": [ { "metadataBadgeRenderer": {
            "style": "BADGE_STYLE_TYPE_MEMBERS_ONLY",
            "label": "Members only"
        } } ]
    } }]"#;
    let items = parse_videos(json);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].members_only, Some(true));
    assert!(items[0].is_members_only());
}
