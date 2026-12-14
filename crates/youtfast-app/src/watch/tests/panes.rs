use std::path::PathBuf;

use super::*;

#[test]
fn failed_details_fall_back_to_a_downloaded_videos_saved_details() {
    let mut state = State::default();
    state.details_failed("offline".into());
    assert!(matches!(&state.details, Fetch::Failed(error) if error == "offline"));
    assert!(!state.offline_details);

    let video = Video::from_id("00000000007".into());
    state
        .downloads
        .insert(youtfast_storage::downloads::DownloadRecord {
            id: video.id.clone(),
            video: video.clone(),
            quality: youtfast_core::download::DownloadQuality::Audio,
            added_at: 0,
            state: youtfast_storage::downloads::DownloadState::Finished {
                path: PathBuf::from("synthetic.m4a"),
                bytes: 1,
                finished_at: 0,
            },
            meta: None,
            thumbnail: None,
            subtitles: Vec::new(),
            deletion_retry_files: Vec::new(),
        });
    state.watching = Some(video);
    state.details_failed("offline".into());
    assert!(matches!(&state.details, Fetch::Ready(details) if details.id == "00000000007"));
    assert!(state.offline_details);
}

#[test]
fn comment_pages_are_remembered_for_their_attachments_and_report_the_top_list() {
    let mut state = State::default();
    let mut pictured = comment("pictured");
    pictured.image = Some("https://example.test/old.jpg".into());
    let page = || Ok((vec![pictured.clone(), comment("plain")], None));
    assert!(state.accept_comments(CommentsKey::Top, "page-1".into(), page()));
    assert_eq!(
        state.comment_pages.get("pictured").map(String::as_str),
        Some("page-1")
    );
    assert!(!state.comment_pages.contains_key("plain"));
    // An image refresh leaves the page that holds the comment as it was.
    assert!(!state.accept_comments(
        CommentsKey::ImageRefresh {
            comment: "pictured".into(),
            old_url: "https://example.test/old.jpg".into(),
        },
        "page-2".into(),
        page(),
    ));
    assert_eq!(
        state.comment_pages.get("pictured").map(String::as_str),
        Some("page-1")
    );
    assert!(!state.accept_comments(CommentsKey::Top, "page-3".into(), Err("offline".into())));
}

#[test]
fn an_expired_attachment_is_renewed_from_its_page_once_unless_asked_again() {
    let mut state = State::default();
    let mut pictured = comment("pictured");
    pictured.image = Some("https://example.test/old.jpg".into());
    state.accept_comments(
        CommentsKey::Top,
        "page-1".into(),
        Ok((vec![pictured], None)),
    );
    assert_eq!(
        state.comment_image_request("https://example.test/old.jpg", false),
        Some(("pictured".to_owned(), "page-1".to_owned()))
    );
    assert_eq!(
        state.comment_image_request("https://example.test/old.jpg", false),
        None
    );
    assert_eq!(
        state.comment_image_request("https://example.test/old.jpg", true),
        Some(("pictured".to_owned(), "page-1".to_owned()))
    );
    assert_eq!(
        state.comment_image_request("https://example.test/unknown.jpg", true),
        None
    );
}

#[test]
fn the_next_comments_page_is_asked_once_and_again_only_after_a_retry() {
    let mut state = State {
        comments_next: Some("next".into()),
        ..State::default()
    };
    let mut kept = None;
    assert_eq!(state.next_comments_page(&mut kept), Some("next".into()));
    assert_eq!(kept.as_deref(), Some("next"));
    assert!(matches!(state.comments_more, Fetch::Loading));
    assert_eq!(state.next_comments_page(&mut kept), None);
    // The page failed: a retry asks for the same page.
    state.comments_more = Fetch::Failed("offline".into());
    assert_eq!(state.next_comments_page(&mut kept), Some("next".into()));
    let mut nothing = None;
    state.comments_more = Fetch::Idle;
    assert_eq!(State::default().next_comments_page(&mut nothing), None);
}

#[test]
fn replies_open_with_their_token_close_on_a_second_click_and_fail_without_one() {
    let mut with_replies = comment("thread");
    with_replies.replies_token = Some("replies".into());
    let mut state = State {
        comments: Fetch::Ready(vec![with_replies, comment("alone")]),
        ..State::default()
    };
    assert_eq!(state.toggle_replies("thread"), Some("replies".into()));
    assert!(matches!(state.replies.get("thread"), Some(Fetch::Loading)));
    assert_eq!(state.toggle_replies("thread"), None);
    assert!(!state.replies.contains_key("thread"));
    assert_eq!(state.toggle_replies("alone"), None);
    assert!(matches!(state.replies.get("alone"), Some(Fetch::Failed(_))));
}

#[test]
fn comment_continuations_finish_loading_preserve_rows_on_failure_and_retry() {
    let mut state = State::default();
    for page in 0..3 {
        state.comments_more = Fetch::Loading;
        state.fill_comments(
            CommentsKey::Top,
            Ok((
                vec![comment(&page.to_string())],
                Some(format!("page-{}", page + 1)),
            )),
        );
        assert_eq!(state.comments.ready().unwrap().len(), page + 1);
        assert!(matches!(state.comments_more, Fetch::Idle));
    }
    state.comments_more = Fetch::Loading;
    state.fill_comments(CommentsKey::Top, Err("offline".into()));
    assert_eq!(state.comments.ready().unwrap().len(), 3);
    assert!(matches!(state.comments_more, Fetch::Failed(_)));
    state.comments_more = Fetch::Loading;
    state.fill_comments(
        CommentsKey::Top,
        Ok((vec![comment("2"), comment("3")], None)),
    );
    assert_eq!(state.comments.ready().unwrap().len(), 4);
    assert!(matches!(state.comments_more, Fetch::Idle));
    assert!(state.comments_next.is_none());
}

#[test]
fn refreshing_an_attachment_preserves_text_paging_and_newer_sources() {
    let mut original = comment("top");
    original.image = Some("expired".into());
    let mut reply = comment("reply");
    reply.image = Some("already-new".into());
    let mut state = State {
        comments: Fetch::Ready(vec![original]),
        comments_next: Some("next-page".into()),
        ..Default::default()
    };
    state
        .replies
        .insert("top".into(), Fetch::Ready(vec![reply]));
    let mut fresh = comment("top");
    fresh.image = Some("renewed".into());
    fresh.author = Some("must not replace author".into());
    state.fill_comments(
        CommentsKey::ImageRefresh {
            comment: "top".into(),
            old_url: "expired".into(),
        },
        Ok((vec![fresh], None)),
    );
    assert_eq!(
        state.comments.ready().unwrap()[0].image.as_deref(),
        Some("renewed")
    );
    assert_ne!(
        state.comments.ready().unwrap()[0].author.as_deref(),
        Some("must not replace author")
    );
    assert_eq!(state.comments_next.as_deref(), Some("next-page"));
    let mut old = comment("reply");
    old.image = Some("stale".into());
    state.fill_comments(
        CommentsKey::ImageRefresh {
            comment: "reply".into(),
            old_url: "expired".into(),
        },
        Ok((vec![old], None)),
    );
    assert_eq!(
        state.replies["top"].ready().unwrap()[0].image.as_deref(),
        Some("already-new")
    );
    state.fill_comments(
        CommentsKey::ImageRefresh {
            comment: "top".into(),
            old_url: "renewed".into(),
        },
        Err("offline".into()),
    );
    assert_eq!(
        state.comments.ready().unwrap()[0].image.as_deref(),
        Some("renewed")
    );
}

#[test]
fn renewed_urls_cannot_create_an_automatic_refresh_loop() {
    let mut state = State::default();
    assert!(state.renew_comment_image("comment", false));
    assert!(!state.renew_comment_image("comment", false));
    assert!(state.renew_comment_image("comment", true));
    assert!(!state.renew_comment_image("comment", false));
    assert!(state.renew_comment_image("other", false));
}

#[test]
fn stale_members_only_flag_clears_when_watch_details_or_public_card_arrives() {
    let mut stale = Video::from_id("early000001".into());
    stale.title = "Early Access".into();
    stale.members_only = Some(true);

    let mut state = State::default();
    state.library.record_watch(stale.clone(), 100);
    state.library.push_watch_later(stale.clone());

    // Opening by link restores the historical flag until watch details arrive.
    let mut by_link = Video::from_id("early000001".into());
    state.complete_from_history(&mut by_link);
    assert_eq!(by_link.members_only, Some(true));
    state.video_tabs.open(by_link.clone());
    state.watching = Some(by_link);

    // Missing primary watch metadata (`None`) keeps the stored flag.
    let unknown_details = Details {
        id: "early000001".into(),
        title: "Early Access".into(),
        members_only: None,
        ..Details::default()
    };
    assert!(state.apply_watching_details(&unknown_details));
    assert_eq!(
        state.watching.as_ref().and_then(|v| v.members_only),
        Some(true)
    );

    // Fresh watch details confirming public (`Some(false)`) clear watching,
    // tabs, history, and Watch later.
    let public_details = Details {
        id: "early000001".into(),
        title: "Early Access".into(),
        members_only: Some(false),
        ..Details::default()
    };
    assert!(state.apply_watching_details(&public_details));
    assert_eq!(
        state.watching.as_ref().and_then(|v| v.members_only),
        Some(false)
    );
    assert_eq!(state.library.history()[0].video.members_only, Some(false));
    assert_eq!(state.library.watch_later()[0].members_only, Some(false));
    assert_eq!(
        state
            .video_tabs
            .videos()
            .next()
            .and_then(|v| v.members_only),
        Some(false)
    );

    // Opening a confirmed-public card directly does not re-taint it from stale history.
    state.library.set_history_video_members_only(0, Some(true));
    let mut fresh_public_card = Video::from_id("early000001".into());
    fresh_public_card.members_only = Some(false);
    state.complete_from_history(&mut fresh_public_card);
    assert_eq!(fresh_public_card.members_only, Some(false));
}
