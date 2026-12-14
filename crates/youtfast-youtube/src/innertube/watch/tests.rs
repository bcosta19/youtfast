use super::*;

#[test]
fn a_storyboard_spec_has_one_level_per_entry_with_its_signature() {
    let spec = "https://i.ytimg.com/sb/vvvvvvvvvvv/storyboard3_L$L/$N.jpg?sqp=abc|\
                48#27#100#10#10#0#default#rs$AAA|\
                80#45#100#10#10#2000#M$M#rs$BBB";
    let levels = parse_storyboard_spec(spec);
    assert_eq!(
        levels,
        vec![
            StoryboardSpec {
                url_template:
                    "https://i.ytimg.com/sb/vvvvvvvvvvv/storyboard3_L0/default.jpg?sqp=abc&sigh=rs$AAA"
                        .into(),
                frame_width: 48,
                frame_height: 27,
                frames_per_page_x: 10,
                frames_per_page_y: 10,
                total_count: 100,
                duration_per_frame: 0,
            },
            StoryboardSpec {
                url_template:
                    "https://i.ytimg.com/sb/vvvvvvvvvvv/storyboard3_L1/M$M.jpg?sqp=abc&sigh=rs$BBB"
                        .into(),
                frame_width: 80,
                frame_height: 45,
                frames_per_page_x: 10,
                frames_per_page_y: 10,
                total_count: 100,
                duration_per_frame: 2000,
            },
        ]
    );
}

#[test]
fn a_storyboard_url_without_a_query_gets_one_and_broken_levels_are_skipped() {
    let spec = "https://example.test/$L/$N.jpg|\
                short#entry|\
                x#27#100#10#10#0#bad#s|\
                48#27#100#10#10#0#good#sig";
    let levels = parse_storyboard_spec(spec);
    assert_eq!(levels.len(), 1, "only the complete, numeric level is kept");
    assert_eq!(
        levels[0].url_template, "https://example.test/2/good.jpg?sigh=sig",
        "the level number is the entry's position, counting the skipped ones"
    );
    assert!(parse_storyboard_spec("").is_empty());
    assert!(parse_storyboard_spec("https://example.test/only-a-base").is_empty());
}

#[test]
fn caption_tracks_keep_their_language_name_and_mark_automatic_ones() {
    let player = json!({ "captions": { "playerCaptionsTracklistRenderer": { "captionTracks": [
        { "baseUrl": "https://example.test/en", "languageCode": "en",
          "name": { "simpleText": "English" } },
        { "baseUrl": "https://example.test/pt", "languageCode": "pt",
          "name": { "runs": [ { "text": "Portuguese" }, { "text": " (auto-generated)" } ] },
          "kind": "asr" },
        { "baseUrl": "https://example.test/xx", "languageCode": "xx" },
        { "languageCode": "no-url" },
        { "baseUrl": "https://example.test/no-language" },
    ]}}});
    assert_eq!(
        parse_caption_tracks(&player),
        vec![
            CaptionTrack {
                url: "https://example.test/en".into(),
                lang: "en".into(),
                lang_name: "English".into(),
                auto_generated: false,
            },
            CaptionTrack {
                url: "https://example.test/pt".into(),
                lang: "pt".into(),
                lang_name: "Portuguese (auto-generated)".into(),
                auto_generated: true,
            },
            CaptionTrack {
                url: "https://example.test/xx".into(),
                lang: "xx".into(),
                lang_name: "xx".into(),
                auto_generated: false,
            },
        ],
        "a track without a name uses its code; one without a URL or code is dropped"
    );
    assert!(parse_caption_tracks(&json!({})).is_empty());
}

#[test]
fn publish_dates_drop_premiere_and_stream_prefixes() {
    assert_eq!(
        parse_date_text("Mar 5, 2024").as_deref(),
        Some("2024-03-05")
    );
    assert_eq!(
        parse_date_text("  Premiered Dec 31, 2023 ").as_deref(),
        Some("2023-12-31")
    );
    assert_eq!(
        parse_date_text("Streamed live on June 1, 2022").as_deref(),
        Some("2022-06-01")
    );
    assert_eq!(
        parse_date_text("Started streaming on Feb 29, 2024").as_deref(),
        Some("2024-02-29")
    );
    assert_eq!(parse_date_text("3 hours ago"), None);
    assert_eq!(
        parse_date_text("5 de mar. de 2024"),
        None,
        "a date in another language"
    );
    assert_eq!(parse_date_text("Mar 5"), None);
    assert_eq!(parse_date_text(""), None);
}
