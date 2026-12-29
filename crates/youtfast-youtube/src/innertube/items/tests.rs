use super::*;
use youtfast_core::model::{ChannelMeta, Span};

#[test]
fn snapping_a_run_start_keeps_its_original_end() {
    let value = serde_json::json!({
        "content": "🤣ab",
        "commandRuns": [{ "startIndex": 1, "length": 2, "onTap": {
            "innertubeCommand": { "browseEndpoint": { "browseId": "UCsomeone" } }
        } }]
    });
    assert_eq!(
        spans_from_value(Some(&value), "aaaaaaaaaaa"),
        vec![
            Span::Channel {
                text: "🤣a".into(),
                id: "UCsomeone".into()
            },
            Span::Text("b".into()),
        ]
    );
}

#[test]
fn a_run_between_the_halves_of_an_emoji_keeps_every_character() {
    // "🤣 @someone 👍": 🤣 and 👍 are two UTF-16 units each. Runs that
    // start or end inside them lose no text.
    let text = |spans: &[Span]| spans.iter().map(Span::text).collect::<String>();
    let content = "🤣 @someone 👍";
    for (start, length) in [(3, 8), (1, 10), (3, 10), (12, 1), (0, 1)] {
        let value = serde_json::json!({
            "content": content,
            "commandRuns": [{
                "startIndex": start,
                "length": length,
                "onTap": { "innertubeCommand": {
                    "browseEndpoint": { "browseId": "UCsomeone" }
                } }
            }]
        });
        let spans = spans_from_value(Some(&value), "aaaaaaaaaaa");
        assert_eq!(text(&spans), content, "run at {start}+{length}: {spans:?}");
    }
    // A run on whole characters is cut exactly there.
    let value = serde_json::json!({
        "content": content,
        "commandRuns": [{ "startIndex": 3, "length": 8, "onTap": { "innertubeCommand": {
            "browseEndpoint": { "browseId": "UCsomeone" }
        } } }]
    });
    assert_eq!(
        spans_from_value(Some(&value), "aaaaaaaaaaa"),
        vec![
            Span::Text("🤣 ".into()),
            Span::Channel {
                text: "@someone".into(),
                id: "UCsomeone".into()
            },
            Span::Text(" 👍".into()),
        ]
    );
}

#[test]
fn only_unrecognised_renderers_in_item_lists_are_reported() {
    let page = serde_json::json!({
        "contents": [
            { "videoRenderer": {
                "videoId": "aaaaaaaaaaa",
                // Nested inside a known item: not a dropped list entry.
                "someNewOverlayRenderer": {}
            } },
            { "brandNewVideoRenderer": { "videoId": "bbbbbbbbbbb" } },
            { "continuationItemRenderer": {} }
        ],
        // Outside any item list: not reported either.
        "header": { "someNewHeaderRenderer": {} }
    });
    let mut unknown = UnrecognisedItems::default();
    collect_listed(&page, &mut |value, listed| unknown.note(value, listed));
    assert_eq!(
        unknown.0.into_iter().collect::<Vec<_>>(),
        vec!["brandNewVideoRenderer".to_owned()]
    );
}

#[test]
fn ascii_case_helpers_handle_multibyte_utf8_without_panicking() {
    // Byte length 20 with 'ç' at bytes 15..17 so `len - " ago".len() == 16`
    // lands inside the multibyte character.
    let text = "123456789012345çabc";
    assert_eq!(text.len(), 20);
    assert!(!ends_with_ascii_case(text, " ago"));
    assert!(ends_with_ascii_case("123456789012345ç AGO", " ago"));
    assert_eq!(strip_prefix_ascii_case("çabc", "a"), None);

    let lockup = serde_json::json!({
        "contentId": "aaaaaaaaaaa",
        "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
        "metadata": { "lockupMetadataViewModel": {
            "title": { "content": "Video" },
            "metadata": { "contentMetadataViewModel": { "metadataRows": [
                { "metadataParts": [ { "text": { "content": text } } ] },
                { "metadataParts": [
                    { "text": { "content": "1.234 visualizações" } },
                    { "text": { "content": "há 2 dias" } }
                ] }
            ] } }
        } }
    });
    let video = from_lockup(&lockup).expect("lockup parsed");
    assert_eq!(video.channel.as_deref(), Some(text));
}

#[test]
fn channel_renderers_extract_handle_counts_bio_and_verified_badge() {
    let page = serde_json::json!({
        "contents": [
            {
                "channelRenderer": {
                    "channelId": "UC_modern",
                    "title": { "simpleText": "Computerphile" },
                    "navigationEndpoint": {
                        "browseEndpoint": { "canonicalBaseUrl": "/@Computerphile" }
                    },
                    "thumbnail": { "thumbnails": [{ "url": "https://img/a.jpg", "width": 176 }] },
                    "subscriberCountText": { "simpleText": "@Computerphile" },
                    "videoCountText": { "simpleText": "2.64M subscribers" },
                    "descriptionSnippet": { "runs": [{ "text": "Videos all about\n  computers." }] },
                    "ownerBadges": [{
                        "metadataBadgeRenderer": {
                            "icon": { "iconType": "CHECK_CIRCLE_THICK" },
                            "style": "BADGE_STYLE_TYPE_VERIFIED"
                        }
                    }]
                }
            },
            {
                "gridChannelRenderer": {
                    "channelId": "UC_grid",
                    "title": { "simpleText": "Grid Channel" },
                    "navigationEndpoint": {
                        "browseEndpoint": { "canonicalBaseUrl": "/@GridChan" }
                    },
                    "subscriberCountText": { "simpleText": "120K subscribers" },
                    "videoCountText": { "simpleText": "340 videos" }
                }
            }
        ]
    });
    let (channels, metas, ctoken) = collect_channels_with_meta_and_ctoken(&page);
    assert!(ctoken.is_none());
    assert_eq!(channels.len(), 2);
    assert_eq!(
        metas,
        vec![
            (
                "UC_modern".to_owned(),
                ChannelMeta {
                    handle: Some("@Computerphile".to_owned()),
                    subscribers: Some(2_640_000),
                    videos: None,
                    description: Some("Videos all about computers.".to_owned()),
                    verified: true,
                }
            ),
            (
                "UC_grid".to_owned(),
                ChannelMeta {
                    handle: Some("@GridChan".to_owned()),
                    subscribers: Some(120_000),
                    videos: Some(340),
                    description: None,
                    verified: false,
                }
            ),
        ]
    );
}

#[test]
fn parse_count_and_ascii_attributed_spans_preserve_exact_output() {
    assert_eq!(parse_count("1,234,567 views"), Some(1_234_567));
    assert_eq!(parse_count("1.5M subscribers"), Some(1_500_000));
    assert_eq!(parse_count("35K watching"), Some(35_000));
    assert_eq!(parse_count("No views"), None);
    assert_eq!(parse_length("LIVE"), None);
    assert_eq!(parse_length("0:59"), Some(59.0));
    assert_eq!(parse_count(" "), None);

    let ascii = serde_json::json!({
        "content": "See 0:15 here and visit",
        "commandRuns": [{
            "startIndex": 4,
            "length": 4,
            "onTap": { "innertubeCommand": { "watchEndpoint": { "videoId": "aaaaaaaaaaa", "startTimeSeconds": 15 } } }
        }]
    });
    assert_eq!(
        spans_from_value(Some(&ascii), "aaaaaaaaaaa"),
        vec![
            Span::Text("See ".into()),
            Span::Seek {
                text: "0:15".into(),
                seconds: 15,
            },
            Span::Text(" here and visit".into()),
        ]
    );
}

#[test]
fn an_empty_owner_does_not_hide_the_byline_that_names_the_channel() {
    for empty in [
        serde_json::json!({}),
        serde_json::json!(null),
        serde_json::json!({ "runs": [] }),
    ] {
        let video = super::from_renderer(&serde_json::json!({
            "videoId": "aaaaaaaaaaa",
            "ownerText": empty,
            "shortBylineText": { "runs": [{
                "text": "Author",
                "navigationEndpoint": { "browseEndpoint": { "browseId": "UCsynthetic" } }
            }] }
        }))
        .unwrap();
        assert_eq!(video.channel.as_deref(), Some("Author"));
        assert_eq!(video.channel_id.as_deref(), Some("UCsynthetic"));
    }
    // Blocking a channel needs its id even when no text names it.
    let unnamed = super::from_renderer(&serde_json::json!({
        "videoId": "aaaaaaaaaaa",
        "ownerText": { "runs": [{
            "text": "",
            "navigationEndpoint": { "browseEndpoint": { "browseId": "UCsynthetic" } }
        }] }
    }))
    .unwrap();
    assert_eq!(unnamed.channel_id.as_deref(), Some("UCsynthetic"));
}

#[test]
fn history_rows_parse_account_watch_progress() {
    let item = |id: &str, extra: serde_json::Value| {
        let mut renderer = serde_json::json!({
            "videoId": id,
            "title": { "runs": [{ "text": id }] },
            "lengthText": { "simpleText": "10:00" }
        });
        for (key, value) in extra.as_object().unwrap() {
            renderer[key] = value.clone();
        }
        serde_json::json!({ "videoRenderer": renderer })
    };
    let bar = |percent: f64| serde_json::json!([{ "thumbnailOverlayResumePlaybackRenderer": { "percentDurationWatched": percent } }]);
    let page = serde_json::json!({ "contents": [{ "itemSectionRenderer": {
        "header": { "itemSectionHeaderRenderer": { "title": { "simpleText": "Today" } } },
        "contents": [
            item("aaaaaaaaaaa", serde_json::json!({ "thumbnailOverlays": bar(50.0) })),
            item("bbbbbbbbbbb", serde_json::json!({
                "thumbnailOverlays": bar(50.0),
                "navigationEndpoint": { "watchEndpoint": { "startTimeSeconds": 123 } }
            })),
            item("ccccccccccc", serde_json::json!({
                "thumbnailOverlays": [{ "thumbnailOverlayProgressBarViewModel": { "startPercent": 25.0 } }]
            })),
            item("ddddddddddd", serde_json::json!({ "thumbnailOverlays": bar(99.5) })),
            item("eeeeeeeeeee", serde_json::json!({
                "navigationEndpoint": { "watchEndpoint": { "startTimeSeconds": 590 } }
            })),
            item("fffffffffff", serde_json::json!({})),
            {
                "videoRenderer": {
                    "videoId": "ggggggggggg",
                    "title": { "runs": [{ "text": "live" }] },
                    "badges": [{ "metadataBadgeRenderer": { "style": "BADGE_STYLE_TYPE_LIVE_NOW", "label": "LIVE" } }],
                    "thumbnailOverlays": bar(40.0),
                    "navigationEndpoint": { "watchEndpoint": { "startTimeSeconds": 90 } }
                }
            }
        ]
    } }] });
    let (rows, _) = collect_history_and_ctoken(&page);
    let left: Vec<(&str, Option<f64>)> = rows
        .iter()
        .map(|row| (row.video.id.as_str(), row.left))
        .collect();
    assert_eq!(
        left,
        vec![
            ("aaaaaaaaaaa", Some(300.0)),
            ("bbbbbbbbbbb", Some(123.0)),
            ("ccccccccccc", Some(150.0)),
            ("ddddddddddd", Some(0.0)),
            ("eeeeeeeeeee", Some(0.0)),
            ("fffffffffff", None),
            ("ggggggggggg", None),
        ]
    );

    // Explicit startTimeSeconds takes precedence over percentDurationWatched on
    // long videos (where 99.5% leaves more than RESUME_MARGIN seconds).
    let long_item = |extra: serde_json::Value| {
        let mut renderer = serde_json::json!({
            "videoId": "longvideo01",
            "title": { "runs": [{ "text": "Long" }] },
            "lengthText": { "simpleText": "2:00:00" }
        });
        for (key, value) in extra.as_object().unwrap() {
            renderer[key] = value.clone();
        }
        serde_json::json!({ "videoRenderer": renderer })
    };
    let long_page = serde_json::json!({ "contents": [{ "itemSectionRenderer": {
        "contents": [
            long_item(serde_json::json!({
                "thumbnailOverlays": bar(99.5),
                "navigationEndpoint": { "watchEndpoint": { "startTimeSeconds": 7164 } }
            })),
        ]
    } }] });
    let (rows, _) = collect_history_and_ctoken(&long_page);
    assert_eq!(rows[0].left, Some(7164.0));

    let long_done_page = serde_json::json!({ "contents": [{ "itemSectionRenderer": {
        "contents": [
            long_item(serde_json::json!({
                "thumbnailOverlays": bar(99.5),
                "navigationEndpoint": { "watchEndpoint": { "startTimeSeconds": 7190 } }
            })),
        ]
    } }] });
    let (rows, _) = collect_history_and_ctoken(&long_done_page);
    assert_eq!(rows[0].left, Some(0.0));

    // Zero percent without startTimeSeconds means no progress, not finished.
    let zero_pct_page = serde_json::json!({ "contents": [{ "itemSectionRenderer": {
        "contents": [
            item("zzzzzzzzzzz", serde_json::json!({ "thumbnailOverlays": bar(0.0) })),
        ]
    } }] });
    let (rows, _) = collect_history_and_ctoken(&zero_pct_page);
    assert_eq!(rows[0].left, None);

    // Flat continuation responses preserve progress and continuation tokens.
    let flat_page = serde_json::json!({
        "onResponseReceivedActions": [{
            "appendContinuationItemsAction": {
                "continuationItems": [
                    item("flat0000001", serde_json::json!({
                        "navigationEndpoint": { "watchEndpoint": { "startTimeSeconds": 210 } }
                    })),
                    item("flat0000002", serde_json::json!({
                        "thumbnailOverlays": bar(25.0)
                    })),
                    { "continuationItemRenderer": {
                        "continuationEndpoint": {
                            "continuationCommand": { "token": "next-flat-token" }
                        }
                    }}
                ]
            }
        }]
    });
    let (rows, ctoken) = collect_history_and_ctoken(&flat_page);
    assert_eq!(ctoken.as_deref(), Some("next-flat-token"));
    assert_eq!(
        rows.iter()
            .map(|r| (r.video.id.as_str(), r.when.as_deref(), r.left))
            .collect::<Vec<_>>(),
        vec![
            ("flat0000001", None, Some(210.0)),
            ("flat0000002", None, Some(150.0)),
        ]
    );
}
