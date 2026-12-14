use super::*;

#[test]
fn the_next_page_of_each_paged_list_is_asked_once_until_it_answers() {
    type Setup = fn(&mut State);
    type Expected = fn(&Request) -> bool;
    let cases: [(View, Setup, Slot, Expected); 8] = [
        (
            View::Subscriptions,
            |state| state.subscriptions_more = Some(more("next")),
            Slot::Subscriptions,
            |request| matches!(request, Request::MoreSubscriptions(_)),
        ),
        (
            View::History,
            |state| state.history_more = Some(more("next")),
            Slot::History,
            |request| matches!(request, Request::MoreHistory(_)),
        ),
        (
            View::WatchLater,
            |state| state.watch_later_more = Some(more("next")),
            Slot::WatchLater,
            |request| matches!(request, Request::MoreVideos(_)),
        ),
        (
            View::Liked,
            |state| state.liked_more = Some(more("next")),
            Slot::Liked,
            |request| matches!(request, Request::MoreVideos(_)),
        ),
        (
            View::Playlists,
            |state| state.playlists_more = Some(more("next")),
            Slot::Playlists,
            |request| matches!(request, Request::MorePlaylists(_)),
        ),
        (
            View::Playlist,
            |state| state.page_more = Some(more("next")),
            Slot::Page,
            |request| {
                matches!(
                    request,
                    Request::More {
                        playlists: false,
                        ..
                    }
                )
            },
        ),
        (
            View::Channel,
            |state| state.page_more = Some(more("next")),
            Slot::Page,
            |request| {
                matches!(
                    request,
                    Request::More {
                        playlists: false,
                        ..
                    }
                )
            },
        ),
        (
            View::Channel,
            |state| {
                state.channel_tab = ChannelTab::Playlists;
                state.page_more = Some(more("next"));
            },
            Slot::Page,
            |request| {
                matches!(
                    request,
                    Request::More {
                        playlists: true,
                        ..
                    }
                )
            },
        ),
    ];
    for (view, setup, slot, expected) in cases {
        let mut state = State {
            view,
            ..signed_in()
        };
        setup(&mut state);
        let (asked, request) = state.next_page(true).expect("a next page");
        assert_eq!(asked, slot, "{view:?}");
        assert!(expected(&request), "{view:?}");
        assert_eq!(token(&request), "next");
        // A second click while the page is on its way sends nothing.
        assert!(state.next_page(true).is_none(), "{view:?}");
    }
}

#[test]
fn device_history_and_watch_later_never_ask_youtube_for_a_next_page() {
    for view in [View::History, View::WatchLater] {
        let mut state = State {
            view,
            history_more: Some(more("account-only")),
            watch_later_more: Some(more("account-only")),
            ..State::default()
        };
        assert!(state.next_page(true).is_none(), "{view:?}");
        assert!(matches!(state.history_more_state, Fetch::Idle));
        assert!(matches!(state.watch_later_more_state, Fetch::Idle));
    }
}

#[test]
fn a_paused_youtube_gets_no_page_request_but_home_still_draws_the_rows_it_has() {
    let mut state = State {
        view: View::Subscriptions,
        subscriptions_more: Some(more("next")),
        ..signed_in()
    };
    assert!(state.next_page(false).is_none());
    assert!(matches!(state.subscriptions_more_state, Fetch::Idle));

    let rows = (0..100)
        .map(|n| Video::from_id(format!("video-{n:03}")))
        .collect();
    let mut state = State {
        view: View::Home,
        feed_filter: FeedFilter::All,
        feed: Listing::Ready(rows),
        feed_shown: 40,
        feed_more: Some(more("feed")),
        ..State::default()
    };
    assert!(state.next_page(false).is_none());
    assert_eq!(state.feed_shown, 80);
    assert!(state.next_page(false).is_none());
    assert_eq!(state.feed_shown, 120);
    // Every row is drawn; only now does Home ask for the next page.
    assert!(state.next_page(false).is_none());
    assert!(matches!(state.feed_more_state, Fetch::Idle));
    let (slot, request) = state.next_page(true).expect("the feed's next page");
    assert_eq!(slot, Slot::Feed);
    assert_eq!(token(&request), "feed");
    assert!(matches!(state.feed_more_state, Fetch::Loading));
    assert!(state.next_page(true).is_none());
}

#[test]
fn for_you_continues_through_its_own_slot() {
    let mut state = State {
        view: View::Home,
        feed_filter: FeedFilter::ForYou,
        for_you_more: Some(more("for-you")),
        feed_more: Some(more("feed")),
        ..State::default()
    };
    assert!(state.next_page(false).is_none());
    let (slot, request) = state.next_page(true).expect("For you's next page");
    assert_eq!(slot, Slot::ForYou);
    assert!(matches!(&request, Request::MoreVideos(more) if more.ctoken == "for-you"));
    assert!(state.next_page(true).is_none());
    assert!(matches!(state.feed_more_state, Fetch::Idle));
}

#[test]
fn a_first_page_request_drops_the_lists_continuation() {
    let mut state = State {
        subscriptions_more: Some(more("stale")),
        subscriptions_more_state: Fetch::Failed("offline".into()),
        history_more: Some(more("stale")),
        history_more_state: Fetch::Loading,
        page_more: Some(more("stale")),
        ..signed_in()
    };
    let generation = state.account_history_generation;
    state.begin_listing(Slot::Subscriptions);
    assert!(matches!(state.account_subscriptions, Listing::Loading));
    assert!(state.subscriptions_more.is_none());
    assert!(matches!(state.subscriptions_more_state, Fetch::Idle));
    state.begin_listing(Slot::History);
    assert!(matches!(state.account_history, Listing::Loading));
    assert!(state.history_more.is_none());
    assert!(matches!(state.history_more_state, Fetch::Idle));
    assert_eq!(state.account_history_generation, generation + 1);
    // Other lists keep their continuation.
    assert!(state.page_more.is_some());
    state.begin_listing(Slot::Feed);
    assert!(matches!(state.feed, Listing::Loading));
}
