use super::*;

#[test]
fn signed_in_device_fallback_is_retained_until_an_explicit_account_probe() {
    let mut state = State {
        account: AccountState::SignedIn(1),
        for_you: Listing::Ready(vec![Video::from_id("device-fallback".into())]),
        for_you_source: Some(Source::Device),
        ..State::default()
    };
    let mut preferences = state.settings.recommendations.clone();
    preferences.muted = "promo".into();
    assert!(state.recommendation_edit_is_ranking_only(&preferences));
    let mut generations = HashMap::from([(Slot::ForYou, 1)]);
    state.invalidate_local_for_you(&mut generations);
    assert!(matches!(state.for_you, Listing::Idle));
    assert!(!state.should_request_account_for_you(false));
    assert!(state.should_request_account_for_you(true));

    state.settings.recommendations.prefer_local = true;
    assert!(!state.should_request_account_for_you(true));
    state.settings.recommendations.prefer_local = false;
    state.for_you_source = None;
    assert!(state.should_request_account_for_you(false));
}

#[test]
fn filter_changes_reset_local_and_pending_for_you_with_their_generation() {
    let mut state = State {
        for_you: Listing::Ready(vec![Video::from_id("old-ranking".into())]),
        ..State::default()
    };
    let mut generations = HashMap::from([(Slot::ForYou, 1)]);
    state.invalidate_local_for_you(&mut generations);
    assert!(matches!(state.for_you, Listing::Idle));
    assert!(!generations.contains_key(&Slot::ForYou));

    state.for_you = Listing::Loading;
    state.for_you_source = Some(Source::Account); // the previous result was from the account
    generations.insert(Slot::ForYou, 2);
    state.invalidate_local_for_you(&mut generations);
    assert!(matches!(state.for_you, Listing::Idle));
    assert_eq!(state.for_you_source, Some(Source::Account));
    assert!(!generations.contains_key(&Slot::ForYou));
}

#[test]
fn accepted_import_preserves_account_pagination_but_invalidates_pending_local_loads() {
    let mut state = State {
        for_you: Listing::Ready(vec![Video::from_id("account".into())]),
        for_you_source: Some(Source::Account),
        for_you_more: Some(more("account-continuation")),
        for_you_more_state: Fetch::Loading,
        ..State::default()
    };
    let mut generations = HashMap::from([(Slot::ForYou, 1)]);
    let mut imported = Library::default();
    imported.record_watch(Video::from_id("imported".into()), 1);
    assert!(state.accept_import(imported.clone(), (0, 1, 0), 1, 1, &mut generations));
    assert_eq!(state.for_you.items()[0].id, "account");
    assert_eq!(
        state.for_you_more.as_ref().unwrap().ctoken,
        "account-continuation"
    );
    assert!(matches!(state.for_you_more_state, Fetch::Loading));
    assert_eq!(generations.get(&Slot::ForYou), Some(&1));

    state.for_you = Listing::Loading;
    state.for_you_source = Some(Source::Device);
    generations.insert(Slot::ForYou, 2);
    assert!(state.accept_import(imported, (0, 1, 0), 2, 2, &mut generations));
    assert!(matches!(state.for_you, Listing::Idle));
    assert!(!generations.contains_key(&Slot::ForYou));
}

#[test]
fn first_eligible_watch_invalidates_empty_cached_and_pending_local_results() {
    for listing in [
        Listing::Ready(Vec::new()),
        Listing::Ready(vec![Video::from_id("topic-result".into())]),
        Listing::Loading,
    ] {
        let mut state = State {
            for_you: listing,
            ..State::default()
        };
        let mut generations = HashMap::from([(Slot::ForYou, 1)]);
        let short = Video {
            short: true,
            ..Video::from_id("short000001".into())
        };
        state.record_watch_for_feed(short, 1, &mut generations);
        assert_eq!(generations.get(&Slot::ForYou), Some(&1));
        assert!(!matches!(state.for_you, Listing::Idle));

        state.record_watch_for_feed(Video::from_id("video000001".into()), 2, &mut generations);
        assert!(matches!(state.for_you, Listing::Idle));
        assert!(!generations.contains_key(&Slot::ForYou));

        generations.insert(Slot::ForYou, 2);
        state.for_you = Listing::Loading;
        state.record_watch_for_feed(Video::from_id("video000002".into()), 3, &mut generations);
        assert!(matches!(state.for_you, Listing::Loading));
        assert_eq!(generations.get(&Slot::ForYou), Some(&2));
    }
}

#[test]
fn topic_search_consent_tracks_both_eligible_history_transitions_offscreen() {
    let mut state = State {
        view: View::Watch,
        for_you: Listing::Loading,
        ..State::default()
    };
    let mut search = ForYouTopicSearch::default();
    let pending_month = search.grant(false);
    let mut generations = HashMap::from([(Slot::ForYou, 1)]);
    state.record_watch_for_feed(Video::from_id("first-watch".into()), 1, &mut generations);
    assert!(search.recheck_history(&state.library));
    assert!(!pending_month.is_current());

    let pending_with_history = search.grant(true);
    assert!(!search.recheck_history(&state.library));
    state.library.remove_history("first-watch");
    assert!(search.recheck_history(&state.library));
    assert!(!pending_with_history.is_current());
}

#[test]
fn recommendation_ranking_edits_do_not_change_candidate_requests() {
    use youtfast_storage::settings::{
        RecommendationDuration, RecommendationPriority, RecommendationTopic, Recommendations,
    };

    let state = State::default();
    let baseline = state.settings.recommendations.clone();
    assert!(state.recommendation_edit_is_ranking_only(&Recommendations {
        priority: RecommendationPriority::FewerViews,
        interests: "local boost".into(),
        muted: "promo".into(),
        ..baseline.clone()
    }));
    for edit in [
        Recommendations {
            prefer_local: true,
            ..baseline.clone()
        },
        Recommendations {
            duration: RecommendationDuration::Long,
            ..baseline.clone()
        },
        Recommendations {
            priority: RecommendationPriority::Recent,
            ..baseline.clone()
        },
        Recommendations {
            topics: vec![RecommendationTopic::Science],
            ..baseline.clone()
        },
        Recommendations {
            search_interests: true,
            interests: "public query".into(),
            ..baseline
        },
    ] {
        assert!(!state.recommendation_edit_is_ranking_only(&edit));
    }
}

#[test]
fn for_you_refresh_waits_for_a_pause_and_fires_once() {
    let mut refresh = ForYouRefresh::default();
    assert_eq!(refresh.remaining(0.0), None);
    refresh.schedule(0.0, false);
    assert_eq!(refresh.remaining(0.0), Some(ForYouRefresh::DELAY));
    refresh.schedule(0.4, true);
    assert!(refresh.remaining(0.6).is_some_and(|delay| !delay.is_zero()));
    assert!(refresh.pending());
    assert_eq!(refresh.remaining(1.0), Some(Duration::ZERO));
    assert!(!refresh.pending());
    assert_eq!(
        refresh.cache_only,
        Some(false),
        "explicit intent survives the debounce"
    );
    assert_eq!(refresh.remaining(2.0), None);
}

#[test]
fn shorts_only_history_does_not_count_as_local_for_you_input() {
    let mut state = State::default();
    assert!(!state.has_local_for_you_inputs());

    let mut short = Video::from_id("short000001".into());
    short.short = true;
    state.library.record_watch(short, 1);
    assert!(!state.has_local_for_you_inputs());

    state
        .library
        .record_watch(Video::from_id("video000001".into()), 2);
    assert!(state.has_local_for_you_inputs());

    state.library.clear_history();
    assert!(!state.has_local_for_you_inputs());

    state.settings.recommendations.interests = "rust".into();
    assert!(!state.has_local_for_you_inputs());
    state.settings.recommendations.search_interests = true;
    assert!(state.has_local_for_you_inputs());

    state.settings.recommendations.search_interests = false;
    assert!(!state.has_local_for_you_inputs());
    state
        .settings
        .recommendations
        .toggle_topic(youtfast_storage::settings::RecommendationTopic::Computing);
    assert!(state.has_local_for_you_inputs());
}

#[test]
fn late_remote_page_cannot_replace_device_playlist_rows() {
    let mut state = State {
        page: Some(Page::Playlist {
            id: "PLremote".into(),
            name: "Remote".into(),
        }),
        ..State::default()
    };
    assert!(state.accepts_loaded_slot(Slot::Page));

    state.page = Some(Page::Playlist {
        id: "local-1".into(),
        name: "Device".into(),
    });
    state.page_videos = Listing::Ready(vec![Video::from_id("device".into())]);
    if state.accepts_loaded_slot(Slot::Page) {
        state.page_videos = Listing::Ready(vec![Video::from_id("remote".into())]);
    }
    assert_eq!(state.page_videos.items()[0].id, "device");
    assert!(state.accepts_loaded_slot(Slot::Playlists));
}

fn more(token: &str) -> innertube::More {
    innertube::More {
        ctoken: token.into(),
        endpoint: innertube::ContinuationEndpoint::Search,
        visitor_data: None,
        authenticated: false,
        ours: false,
        owner: None,
    }
}

fn signed_in() -> State {
    State {
        account: AccountState::SignedIn(1),
        source: Source::Account,
        ..State::default()
    }
}

#[test]
fn background_history_refresh_respects_circuit_pause_and_throttle() {
    let mut state = signed_in();
    let now = 1_000_000;
    state.history_needs_refresh = true;

    // Circuit pause suppresses background refresh without clearing flags.
    assert!(!state.should_background_refresh_history(View::Home, now, false));
    assert!(state.history_needs_refresh);
    assert_eq!(state.history_refresh_at, None);

    // Once allowed again, refresh runs and respects HISTORY_AGE thereafter.
    assert!(state.should_background_refresh_history(View::Home, now, true));
    state.history_refresh_at = Some(now);
    assert!(!state.should_background_refresh_history(View::Home, now + 60, true));
    assert!(state.should_background_refresh_history(
        View::Home,
        now + requests::HISTORY_AGE + 1,
        true
    ));

    // In-flight refresh or History view skips the background trigger.
    state.history_refresh_at = None;
    state.history_refresh_in_flight = true;
    assert!(!state.should_background_refresh_history(View::Home, now, true));
    state.history_refresh_in_flight = false;
    assert!(!state.should_background_refresh_history(View::History, now, true));
}

#[test]
fn history_continuation_waits_for_the_background_refresh() {
    let mut state = State {
        view: View::History,
        history_more: Some(more("next")),
        history_refresh_in_flight: true,
        ..signed_in()
    };
    assert!(state.next_page(true).is_none());
    assert!(matches!(state.history_more_state, Fetch::Idle));

    state.history_refresh_in_flight = false;
    let (slot, request) = state.next_page(true).expect("the next history page");
    assert_eq!(slot, Slot::History);
    assert_eq!(token(&request), "next");
}

fn token(request: &Request) -> &str {
    match request {
        Request::More { more, .. }
        | Request::MoreFeed(more)
        | Request::MoreSubscriptions(more)
        | Request::MoreHistory(more)
        | Request::MoreVideos(more)
        | Request::MorePlaylists(more) => &more.ctoken,
        _ => panic!("not a continuation"),
    }
}
mod pages;
mod paging;
