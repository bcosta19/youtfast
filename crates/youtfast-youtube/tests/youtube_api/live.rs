//! A manual round trip through YouTube's public endpoints.

use youtfast_youtube::innertube::{self, ChannelOrder};

#[tokio::test]
#[ignore = "manual public network check against YouTube"]
async fn live_public_endpoints_round_trip() {
    use youtfast_core::model::{ChannelTab, PageItems};

    let rp = innertube::Client::default_client().unwrap();

    // 1. Search (Videos)
    let (items, more) =
        innertube::search_filtered(&rp, "rust programming", innertube::SearchOptions::default())
            .await
            .expect("live search failed");
    let PageItems::Videos(videos) = items else {
        panic!("expected videos");
    };
    assert!(!videos.is_empty(), "search returned no videos");
    assert!(more.is_some(), "search returned no continuation");

    // 2. Channel RSS
    let rss_videos = innertube::rss::fetch(&rp, "UCYO_jab_esuFRV4b17AJtAw")
        .await
        .expect("live RSS fetch failed");
    assert!(!rss_videos.is_empty(), "RSS returned no videos");

    // 3. Channel Videos tab + Popular sort
    let (header, tab_videos, tab_more) = innertube::channel_tab(
        &rp,
        "UCYO_jab_esuFRV4b17AJtAw",
        &ChannelTab::Videos,
        ChannelOrder::Popular,
    )
    .await
    .expect("live channel_tab failed");
    assert_eq!(header.id, "UCYO_jab_esuFRV4b17AJtAw");
    assert!(!header.name.is_empty());
    assert!(header.subscribers.is_some());
    assert!(!tab_videos.is_empty());
    assert!(tab_more.is_some());

    // 4. Channel Playlists tab
    let (_, playlists, _) = innertube::channel_playlists_page(&rp, "UCYO_jab_esuFRV4b17AJtAw")
        .await
        .expect("live channel_playlists_page failed");
    assert!(!playlists.is_empty(), "channel playlists returned empty");

    // 5. Channel About tab
    let (_, about) = innertube::channel_about(&rp, "UCYO_jab_esuFRV4b17AJtAw", false)
        .await
        .expect("live channel_about failed");
    assert!(!about.description.is_empty());

    // 6. Watch details + Comments
    let details = innertube::details(&rp, "aircAruvnKk")
        .await
        .expect("live details failed");
    assert!(!details.title.is_empty());
    assert_eq!(details.channel.id, "UCYO_jab_esuFRV4b17AJtAw");
    assert!(!details.related.is_empty());
    let ctoken = details
        .comments_token
        .as_deref()
        .expect("missing comments_token");
    let (comments, _) =
        innertube::comments(&rp, ctoken, details.visitor_data.as_deref(), "aircAruvnKk")
            .await
            .expect("live comments failed");
    assert!(!comments.is_empty(), "comments returned empty");
}
