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
