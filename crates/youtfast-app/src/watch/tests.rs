use super::buffer::{BufferStep, stream_limits};
use super::fallback::{
    BOT_CHECK_SESSION_WINDOW, BotCheckRecovery, PlaybackSession, retry_bot_check_signed_in,
    update_playback_cookies,
};
use super::open::visible_videos;
use super::preload::new_warm_player;
use super::requests::{PLAYBACK_PROBE_TIMEOUT, playback_was_limited};
use super::*;
use youtfast_storage::settings::PlaybackBuffer;
use youtfast_youtube::backoff::RequestIntent;

#[test]
fn bitrate_headroom_respects_both_mode_caps() {
    assert_eq!(stream_limits(PlaybackBuffer::Standard, 720, None), (20, 6));
    assert_eq!(
        stream_limits(PlaybackBuffer::Standard, 1080, Some(8_388_608.)),
        (75, 8)
    );
    assert_eq!(
        stream_limits(PlaybackBuffer::Compact, 2160, Some(80_000_000.)),
        (50, 20)
    );
    assert_eq!(
        stream_limits(PlaybackBuffer::Standard, 2160, Some(80_000_000.)),
        (150, 24)
    );
}

#[test]
fn a_stall_keeps_the_selected_limits_until_playback_recovers() {
    let start = Instant::now();
    let at = |secs| start + Duration::from_secs(secs);
    let mut policy = BufferPolicy::default();
    // Opening buffers before any limit is adapted: nothing to restore.
    assert_eq!(policy.step(true, at(0)), BufferStep::Keep);
    assert_eq!(policy.step(false, at(1)), BufferStep::Sample);
    policy.limits = Some((20, 6));
    assert_eq!(policy.step(false, at(5)), BufferStep::Keep);
    assert_eq!(policy.step(false, at(11)), BufferStep::Sample);
    // A stall, or a seek past the buffer, restores the selected limits once.
    assert_eq!(policy.step(true, at(20)), BufferStep::Restore);
    assert_eq!(policy.step(true, at(25)), BufferStep::Keep);
    // A minute counts from the last buffering, then adaptation resumes.
    assert_eq!(policy.step(false, at(84)), BufferStep::Keep);
    assert_eq!(policy.step(false, at(85)), BufferStep::Sample);
}

#[test]
fn a_video_opened_from_a_playlist_plays_that_playlist_with_its_continuation() {
    let rows: Vec<Video> = (1..=3)
        .map(|n| Video::from_id(format!("0000000000{n}")))
        .collect();
    let mut state = State {
        view: View::Playlist,
        page: Some(Page::Playlist {
            id: "PLsynthetic".into(),
            name: "Synthetic".into(),
        }),
        page_videos: Listing::Ready(rows.clone()),
        page_more: Some(youtfast_youtube::innertube::More {
            ctoken: "more".into(),
            endpoint: youtfast_youtube::innertube::ContinuationEndpoint::Search,
            visitor_data: None,
            authenticated: false,
            ours: false,
            owner: None,
        }),
        playing_more_state: Fetch::Failed("old".into()),
        ..State::default()
    };
    state.play_from_list(&rows[0]);
    assert_eq!(state.playing_playlist.as_deref(), Some("PLsynthetic"));
    assert_eq!(
        state.playing_more.as_ref().map(|more| more.ctoken.as_str()),
        Some("more")
    );
    assert!(matches!(state.playing_more_state, Fetch::Idle));
    assert_eq!(state.up_next, rows);

    // The same rows on a channel page are not a playlist to continue.
    state.view = View::Channel;
    state.play_from_list(&rows[0]);
    assert_eq!(state.playing_playlist, None);
    assert!(state.playing_more.is_none());
    assert_eq!(state.up_next, rows);
}

#[test]
fn watching_a_video_takes_it_out_of_the_queue_and_forgets_the_last_ones_state() {
    let mut state = State {
        queue: vec![
            Video::from_id("00000000001".into()),
            Video::from_id("00000000002".into()),
        ],
        playback_loop: true,
        mini_closed: true,
        watch_scroll_to_video: false,
        ..State::default()
    };
    state.segments_loaded = true;
    state.skipped.insert(0);
    state.start_watching("00000000001");
    assert_eq!(
        state
            .queue
            .iter()
            .map(|video| video.id.as_str())
            .collect::<Vec<_>>(),
        ["00000000002"]
    );
    assert!(!state.playback_loop);
    assert!(!state.mini_closed);
    assert!(state.watch_scroll_to_video);
    assert!(!state.segments_loaded);
    assert!(state.skipped.is_empty());
    assert!(state.autoplay.is_none());
}

#[test]
fn playback_probe_timeout_cancels_its_load_without_resolving_a_newer_probe() {
    use youtfast_youtube::backoff::{RequestGate, RequestIntent, Status};

    let ctx = egui::Context::default();
    let mut player = Mpv::new(&ctx, 1080, 0.0, Vec::new()).unwrap();
    let gate = RequestGate::default();
    gate.begin(RequestIntent::Background).unwrap().limited(None);
    let pause = gate.status();
    let Status::PausedUntil(now) = pause else {
        panic!("expected pause")
    };
    let start_probe = |load, now| {
        let permit = gate.begin_at(RequestIntent::UserInitiated, now).unwrap();
        Some(PlaybackRequest::new(load, permit, now, &ctx))
    };
    let stale = player.load_id();
    let mut first = start_probe(stale, now);
    let deadline = now + PLAYBACK_PROBE_TIMEOUT;
    assert!(!PlaybackRequest::cancel_if_expired(
        &mut first,
        &mut player,
        now
    ));
    assert!(PlaybackRequest::cancel_if_expired(
        &mut first,
        &mut player,
        deadline
    ));
    assert_ne!(player.load_id(), stale);
    assert_eq!(gate.status(), pause);

    let current = player.load_id();
    let mut second = start_probe(current, deadline);
    second.as_mut().unwrap().loaded(stale);
    assert!(matches!(gate.status(), Status::Probing { .. }));
    second.as_mut().unwrap().loaded(current);
    assert_eq!(gate.status(), Status::Ready);
    assert!(!PlaybackRequest::cancel_if_expired(
        &mut second,
        &mut player,
        deadline + PLAYBACK_PROBE_TIMEOUT
    ));
}

#[test]
fn expired_cached_stream_retries_under_the_same_probe() {
    use youtfast_youtube::backoff::{RequestGate, Status};

    let ctx = egui::Context::default();
    let gate = RequestGate::default();
    gate.begin(RequestIntent::Background).unwrap().limited(None);
    let Status::PausedUntil(now) = gate.status() else {
        panic!("expected pause");
    };
    let permit = gate.begin_at(RequestIntent::UserInitiated, now).unwrap();
    let mut player = Mpv::new(&ctx, 1080, 0.0, Vec::new()).unwrap();
    let cached = player.load_id();
    let mut request = PlaybackRequest::new(cached, permit, now, &ctx);
    DirectFallback {
        load: cached,
        start: Some(12.0),
        paused: true,
    }
    .retry(&mut player, "memory://synthetic", &mut request)
    .unwrap();

    assert!(gate.begin_at(RequestIntent::UserInitiated, now).is_err());
    request.loaded(cached);
    assert!(matches!(gate.status(), Status::Probing { .. }));
    request.loaded(player.load_id());
    assert_eq!(gate.status(), Status::Ready);
}

#[test]
fn only_a_user_initiated_retry_for_the_bot_checked_video_uses_the_browser() {
    use youtfast_youtube::backoff::{RequestGate, Status};

    let ctx = egui::Context::default();
    let mut player = Mpv::new(&ctx, 1080, 0.0, Vec::new()).unwrap();
    let gate = RequestGate::default();
    let initial = gate.begin(RequestIntent::Background).unwrap();
    let mut recovery = BotCheckRecovery::default();
    recovery.record_bot_check("synthetic".to_owned());
    player.set_cookies_from_browser(Some("firefox:synthetic".into()));
    assert_eq!(
        recovery.select_session("synthetic", &initial, &player, Instant::now()),
        PlaybackSession::Anonymous
    );
    initial.limited(None);
    assert!(gate.begin(RequestIntent::UserInitiated).is_err());
    let Status::PausedUntil(now) = gate.status() else {
        panic!("expected pause")
    };
    let probe = gate.begin_at(RequestIntent::UserInitiated, now).unwrap();
    assert_eq!(
        recovery.select_session("unrelated", &probe, &player, now),
        PlaybackSession::Anonymous
    );
    player.set_cookies_from_browser(None);
    assert_eq!(
        recovery.select_session("synthetic", &probe, &player, now),
        PlaybackSession::Anonymous
    );
    player.set_cookies_from_browser(Some("firefox:synthetic".into()));
    assert_eq!(
        recovery.select_session("synthetic", &probe, &player, now),
        PlaybackSession::BrowserBotCheckRetry
    );
    assert_eq!(
        recovery.select_session("synthetic", &probe, &player, now),
        PlaybackSession::Anonymous
    );
}

#[test]
fn user_retry_keeps_browser_fallback_after_another_request_closes_the_circuit() {
    use youtfast_youtube::backoff::{RequestGate, Status};

    let ctx = egui::Context::default();
    let mut player = Mpv::new(&ctx, 1080, 0.0, Vec::new()).unwrap();
    player.set_cookies_from_browser(Some("brave+gnomekeyring".into()));
    let gate = RequestGate::default();
    gate.begin(RequestIntent::Background).unwrap().limited(None);
    let mut recovery = BotCheckRecovery::default();
    recovery.record_bot_check("synthetic".to_owned());

    // Simulate an InnerTube probe succeeding after the cooldown expires and
    // closing the circuit back to Ready before the user retries the video.
    let Status::PausedUntil(after_cooldown) = gate.status() else {
        panic!("expected pause")
    };
    gate.begin_at(RequestIntent::UserInitiated, after_cooldown)
        .unwrap()
        .success();
    assert_eq!(gate.status(), Status::Ready);

    let retry = gate
        .begin_at(RequestIntent::UserInitiated, after_cooldown)
        .unwrap();
    assert!(!retry.is_probe());
    assert_eq!(
        recovery.select_session("synthetic", &retry, &player, after_cooldown),
        PlaybackSession::BrowserBotCheckRetry
    );

    // Clearing recovery state (e.g. on sign-out) drops pending retries.
    recovery.record_bot_check("synthetic".to_owned());
    recovery.clear_all();
    assert_eq!(
        recovery.select_session("synthetic", &retry, &player, after_cooldown),
        PlaybackSession::Anonymous
    );
}

#[test]
fn immediate_bot_check_fallback_keeps_permit_runs_once_and_never_touches_anonymous_users() {
    use youtfast_youtube::backoff::{RequestGate, Status};

    let ctx = egui::Context::default();
    let gate = RequestGate::default();
    let now = Instant::now();

    // Anonymous / signed-out user: never retries with a browser session.
    let mut anon = Mpv::new(&ctx, 1080, 0.0, Vec::new()).unwrap();
    anon.load("memory://synthetic", None).unwrap();
    let permit = gate.begin_at(RequestIntent::UserInitiated, now).unwrap();
    let mut request = PlaybackRequest::new(anon.load_id(), permit, now, &ctx);
    assert!(!retry_bot_check_signed_in(&mut anon, &mut request));
    assert!(!anon.is_signed_in());
    request.failed(mpv::Failure::BotCheck);
    assert!(matches!(gate.status(), Status::PausedUntil(_)));

    // Browser-signed-in user on an admitted probe: immediate signed-in retry
    // keeps the probe open, runs only once, and closes the circuit on load.
    let Status::PausedUntil(after_cooldown) = gate.status() else {
        panic!("expected pause");
    };
    let mut player = Mpv::new(&ctx, 1080, 0.0, Vec::new()).unwrap();
    player.set_cookies_from_browser(Some("brave+gnomekeyring".into()));
    player.load("memory://synthetic", None).unwrap();
    let initial_load = player.load_id();
    let probe = gate
        .begin_at(RequestIntent::UserInitiated, after_cooldown)
        .unwrap();
    let mut request = PlaybackRequest::new(initial_load, probe, after_cooldown, &ctx);

    assert!(retry_bot_check_signed_in(&mut player, &mut request));
    assert!(player.is_signed_in());
    assert_ne!(player.load_id(), initial_load);
    assert!(matches!(gate.status(), Status::Probing { .. }));
    // A second BotCheck on the signed-in attempt must not loop.
    assert!(!retry_bot_check_signed_in(&mut player, &mut request));
    // Old load ID does not confirm recovery; matching load ID closes the probe
    // and confirms bot-check recovery once.
    assert!(!request.loaded(initial_load));
    assert!(request.loaded(player.load_id()));
    assert!(!request.loaded(player.load_id()));
    assert_eq!(gate.status(), Status::Ready);
}

#[test]
fn bot_check_signed_in_window_reuses_browser_session_until_expiry_or_clear() {
    use youtfast_youtube::backoff::RequestGate;

    let ctx = egui::Context::default();
    let mut player = Mpv::new(&ctx, 1080, 0.0, Vec::new()).unwrap();
    player.set_cookies_from_browser(Some("brave+gnomekeyring".into()));
    let gate = RequestGate::default();
    let now = Instant::now();
    let background = gate.begin_at(RequestIntent::Background, now).unwrap();
    let user = gate.begin_at(RequestIntent::UserInitiated, now).unwrap();

    let mut recovery = BotCheckRecovery::default();
    recovery.mark_signed_in_required(now);

    // Other videos reuse the browser session while the 30-minute window is active.
    assert_eq!(
        recovery.select_session("other-video", &user, &player, now),
        PlaybackSession::BrowserWindow
    );
    assert_eq!(
        recovery.select_session(
            "autoplay-video",
            &background,
            &player,
            now + BOT_CHECK_SESSION_WINDOW - Duration::from_secs(1)
        ),
        PlaybackSession::BrowserWindow
    );

    // Removing the browser session immediately returns to signed-out extraction.
    player.set_cookies_from_browser(None);
    assert_eq!(
        recovery.select_session("other-video", &user, &player, now),
        PlaybackSession::Anonymous
    );
    player.set_cookies_from_browser(Some("brave+gnomekeyring".into()));

    // Expiry returns playback to signed-out extraction so lifted IP blocks recover.
    assert_eq!(
        recovery.select_session(
            "after-window",
            &user,
            &player,
            now + BOT_CHECK_SESSION_WINDOW
        ),
        PlaybackSession::Anonymous
    );

    // Clearing the window (e.g. when signed-in also hits a limit) ends it early.
    recovery.mark_signed_in_required(now);
    recovery.clear_window();
    assert_eq!(
        recovery.select_session("other-video", &user, &player, now),
        PlaybackSession::Anonymous
    );
}

#[test]
fn late_loaded_after_account_switch_never_leaks_bot_check_window_to_next_account() {
    use youtfast_youtube::backoff::RequestGate;

    for loaded_before_b_cookies in [true, false] {
        let ctx = egui::Context::default();
        let gate = RequestGate::default();
        let now = Instant::now();
        let mut playback_browser = Some("brave+gnomekeyring:Profile 1".to_owned());
        let mut recovery = BotCheckRecovery::default();
        let mut player = Mpv::new(&ctx, 1080, 0.0, Vec::new()).unwrap();
        player.set_cookies_from_browser(playback_browser.clone());

        // Account A hits a bot check and starts an immediate signed-in fallback.
        player.load("memory://synthetic-a", None).unwrap();
        let permit = gate.begin_at(RequestIntent::UserInitiated, now).unwrap();
        let mut request = PlaybackRequest::new(player.load_id(), permit, now, &ctx);
        assert!(retry_bot_check_signed_in(&mut player, &mut request));
        let fallback_load = player.load_id();

        // Before `Loaded` arrives, the user switches to account B (`set_playback_cookies(None)`).
        update_playback_cookies(
            &mut playback_browser,
            &mut recovery,
            Some(&mut request),
            None,
        );
        player.set_cookies_from_browser(None);

        let resolve_b = |playback_browser: &mut Option<String>,
                         recovery: &mut BotCheckRecovery,
                         request: &mut PlaybackRequest,
                         player: &mut Mpv| {
            let b = Some("firefox:account-b".to_owned());
            update_playback_cookies(playback_browser, recovery, Some(request), b.clone());
            player.set_cookies_from_browser(b);
        };

        if loaded_before_b_cookies {
            // Delayed `Loaded` from A arrives before `PlaybackCookies(B)`.
            if request.loaded(fallback_load) {
                recovery.mark_signed_in_required(now);
            }
            resolve_b(
                &mut playback_browser,
                &mut recovery,
                &mut request,
                &mut player,
            );
        } else {
            // `PlaybackCookies(B)` arrives before delayed `Loaded` from A.
            resolve_b(
                &mut playback_browser,
                &mut recovery,
                &mut request,
                &mut player,
            );
            if request.loaded(fallback_load) {
                recovery.mark_signed_in_required(now);
            }
        }

        // Opening another video on account B must start Anonymous, not inherit A's 30-min window.
        let next = gate.begin_at(RequestIntent::UserInitiated, now).unwrap();
        assert_eq!(
            recovery.select_session("video-on-b", &next, &player, now),
            PlaybackSession::Anonymous,
            "loaded_before_b_cookies={loaded_before_b_cookies}"
        );
    }
}

#[test]
fn a_new_warm_player_can_retry_with_the_session_when_the_active_slot_is_empty() {
    use youtfast_youtube::backoff::{RequestGate, Status};

    let ctx = egui::Context::default();
    let player = new_warm_player(&ctx, &Settings::default(), Some("firefox:synthetic")).unwrap();
    let gate = RequestGate::default();
    gate.begin(RequestIntent::Background).unwrap().limited(None);
    let Status::PausedUntil(now) = gate.status() else {
        panic!("expected pause")
    };
    let permit = gate.begin_at(RequestIntent::UserInitiated, now).unwrap();
    let mut recovery = BotCheckRecovery::default();
    recovery.record_bot_check("synthetic".to_owned());
    assert_eq!(
        recovery.select_session("synthetic", &permit, &player, now),
        PlaybackSession::BrowserBotCheckRetry
    );
}

#[test]
fn age_restriction_completes_the_probe_and_carries_the_original_intent() {
    use youtfast_youtube::backoff::{RequestGate, Status};

    let ctx = egui::Context::default();
    let gate = RequestGate::default();
    gate.begin(RequestIntent::Background).unwrap().limited(None);
    let Status::PausedUntil(now) = gate.status() else {
        panic!("expected pause")
    };
    let probe = gate.begin_at(RequestIntent::UserInitiated, now).unwrap();
    let request = PlaybackRequest::new(mpv::LoadId::default(), probe, now, &ctx);
    let fallback_intent = request.failed(mpv::Failure::AgeRestricted);
    assert_eq!(fallback_intent, RequestIntent::UserInitiated);
    assert_eq!(gate.status(), Status::Ready);
    assert!(!gate.begin_at(fallback_intent, now).unwrap().is_probe());
    let background = gate.begin_at(RequestIntent::Background, now).unwrap();
    let request = PlaybackRequest::new(mpv::LoadId::default(), background, now, &ctx);
    assert_eq!(
        request.failed(mpv::Failure::AgeRestricted),
        RequestIntent::Background
    );
}

#[test]
fn only_manual_mute_follows_playback_to_the_next_tab() {
    let mut state = State {
        sponsor_muted: Some(0),
        ..State::default()
    };
    assert!(!state.carried_mute(true));
    state.sponsor_muted = None;
    assert!(state.carried_mute(true));
    assert!(!state.carried_mute(false));
}

#[test]
fn mpv_bot_check_and_429_are_connection_limits_not_generic_playback_failures() {
    assert!(playback_was_limited(mpv::Failure::BotCheck));
    assert!(playback_was_limited(mpv::Failure::RateLimited));
    assert!(!playback_was_limited(mpv::Failure::Forbidden));
    assert!(!playback_was_limited(mpv::Failure::AgeRestricted));
    assert!(!playback_was_limited(mpv::Failure::YtdlFailed));
}

#[test]
fn advancing_from_the_home_shorts_shelf_skips_filtered_shorts() {
    let short = |id: &str| Video {
        short: true,
        ..Video::from_id(id.into())
    };
    let first = short("first000001");
    let hidden = short("hidden00001");
    let watched = short("watched0001");
    let channel = Channel {
        id: "UC_blocked".into(),
        name: "Blocked".into(),
        avatar: None,
    };
    let blocked = Video {
        channel_id: Some(channel.id.clone()),
        ..short("blocked0001")
    };
    let next = short("next0000001");
    let mut state = State {
        view: View::Home,
        shorts: Listing::Ready(vec![
            first.clone(),
            hidden.clone(),
            blocked,
            watched.clone(),
            next.clone(),
        ]),
        ..State::default()
    };
    assert!(state.library.hide_video(hidden.id));
    assert!(state.library.block_channel(channel));
    state.library.record_watch(watched, 1);
    state.settings.hide_watched = true;

    let up_next = visible_videos(&state, &first);
    state.up_next = up_next;
    state.watching = Some(first.clone());
    assert_eq!(state.next_video(), Some(&next));
}

#[test]
fn a_tab_keeps_its_list_and_stopping_forgets_the_last_one() {
    let a = Video::from_id("aaaaaaaaaaa".into());
    let b = Video::from_id("bbbbbbbbbbb".into());
    let mut state = State {
        watching: Some(a.clone()),
        up_next: vec![a.clone(), b.clone()],
        playing_playlist: Some("PLfirst".into()),
        playing_waiting: Some(PlaylistAdvance::Autoplay),
        ..State::default()
    };
    let context = state.take_playing_context();
    assert!(state.up_next.is_empty() && state.playing_playlist.is_none());
    state.give_playing_context(context);
    assert_eq!(state.up_next, vec![a.clone(), b]);
    assert_eq!(state.playing_playlist.as_deref(), Some("PLfirst"));
    assert_eq!(state.playing_waiting, None);

    state.player_error = Some("failed".into());
    state.forget_playback();
    assert!(state.watching.is_none());
    assert!(state.up_next.is_empty());
    assert!(state.playing_playlist.is_none() && state.playing_more.is_none());
    assert!(state.player_error.is_none());
    // With nothing playing and no queue, the media keys find nothing.
    assert!(state.next_video().is_none());
}

#[test]
fn interruption_feedback_does_not_recommend_an_extractor_update() {
    let message = failure_message(mpv::Failure::Interrupted);
    assert!(message.contains("after the video loaded"));
    assert!(message.contains("did not identify the cause"));
    assert!(!message.contains("yt-dlp"));
    assert!(failure_message(mpv::Failure::Forbidden).contains("HTTP 403"));
    assert!(failure_message(mpv::Failure::Extraction).contains("updating yt-dlp"));
    assert!(failure_message(mpv::Failure::BotCheck).contains("not a bot"));
    assert!(failure_message(mpv::Failure::BotCheck).contains("browser account"));
}

fn comment(id: &str) -> CommentRow {
    CommentRow {
        id: id.into(),
        author: None,
        author_id: None,
        author_avatar: None,
        text: Vec::new(),
        image: None,
        published: String::new(),
        likes: None,
        replies: 0,
        replies_token: None,
        pinned: false,
        by_owner: false,
        hearted: false,
    }
}

#[test]
fn a_failed_alert_check_can_be_tried_again() {
    let mut state = State {
        alerts_checking: true,
        ..State::default()
    };
    state.alerts_failed("offline".into());
    assert!(!state.alerts_checking);
    assert!(state.notice.unwrap().contains("offline"));
}

#[test]
fn watch_snapshot_bounds_comments_drops_loading_replies_and_restores_ui_state() {
    let mut state = State::default();
    state.settings.sponsorblock = true;
    state.details = Fetch::Ready(Details {
        id: "vid00000001".into(),
        title: "Saved Tab".into(),
        ..Details::default()
    });
    let rows: Vec<CommentRow> = (0..(TAB_STASH_COMMENTS_MAX + 25))
        .map(|i| comment(&format!("c{i}")))
        .collect();
    state.comments = Fetch::Ready(rows);
    state.comments_next = Some("tail-token".into());
    state
        .replies
        .insert("c0".into(), Fetch::Ready(vec![comment("r0")]));
    state.replies.insert("c1".into(), Fetch::Loading);
    state.replies.insert(
        format!("c{}", TAB_STASH_COMMENTS_MAX + 5),
        Fetch::Ready(vec![comment("r_tail")]),
    );
    state.comments_open.insert("c0".into());
    state
        .comments_open
        .insert(format!("c{}", TAB_STASH_COMMENTS_MAX + 5));
    state.description_open = true;
    state.segments = vec![Segment {
        start: 10.0,
        end: 25.0,
        category: "sponsor".into(),
        action: SegmentAction::Skip,
    }];
    state.skipped.insert(0);
    state.segments_loaded = true;
    state.resolutions = vec![Resolution::from_size(1920, 1080, 60)];
    state.watch_scroll_offset = 420.0;

    let snapshot = state.take_watch_snapshot();
    assert_eq!(
        snapshot.comments.as_ref().map(Vec::len),
        Some(TAB_STASH_COMMENTS_MAX)
    );
    assert_eq!(snapshot.comments_next, None);
    assert!(snapshot.replies.contains_key("c0"));
    assert!(!snapshot.replies.contains_key("c1"));
    assert!(
        !snapshot
            .replies
            .contains_key(&format!("c{}", TAB_STASH_COMMENTS_MAX + 5))
    );
    assert_eq!(snapshot.comments_open.len(), 1);
    assert!(snapshot.comments_open.contains("c0"));

    let mut restored_state = State::default();
    restored_state.settings.sponsorblock = true;
    let restored = restored_state.restore_watch_snapshot(snapshot);
    assert!(restored.details && restored.comments && restored.segments);
    assert!(restored_state.description_open);
    assert_eq!(restored_state.watch_restore_scroll, Some(420.0));
    assert!(!restored_state.watch_scroll_to_video);
    assert_eq!(restored_state.segments.len(), 1);
    assert_eq!(restored_state.resolutions.len(), 1);
}

#[test]
fn tab_snapshot_account_clear_keeps_local_playback_state() {
    let mut snapshot = TabSnapshot {
        playing: PlayingContext {
            up_next: vec![Video::from_id("vid00000002".into())],
            playlist: Some("PLprivate".into()),
            more: None,
        },
        playback: PlaybackSnapshot {
            position: Some(12.5),
            paused: true,
            audio_only: true,
            manual_speed: Some(1.5),
        },
        watch: WatchSnapshot {
            details: Some(Details::default()),
            comments: Some(vec![comment("c0")]),
            comments_next: Some("tok".into()),
            comments_visitor_data: Some("vd".into()),
            scroll_offset: 300.0,
            ..WatchSnapshot::default()
        },
        cached_streams: Some(CachedStreams {
            streams: ytdlp::StreamUrls {
                primary_url: "https://rr1.example.invalid/video?expire=2000000000".into(),
                audio_url: None,
                user_agent: None,
                expires_at: 2_000_000_000,
            },
            quality: Quality::Max(1080),
            audio_only: false,
        }),
    };
    let cached = snapshot.cached_streams.as_ref().unwrap();
    assert!(cached.matches(Quality::Max(1080), false, 1_999_999_000));
    assert!(!cached.matches(Quality::Max(720), false, 1_999_999_000));
    assert!(!cached.matches(Quality::Max(1080), true, 1_999_999_000));
    assert!(!cached.matches(Quality::Max(1080), false, 1_999_999_950));

    snapshot.clear_account_data();
    assert!(snapshot.playing.playlist.is_none());
    assert!(snapshot.watch.details.is_none());
    assert!(snapshot.watch.comments.is_none());
    assert!(snapshot.watch.comments_next.is_none());
    assert!(snapshot.watch.comments_visitor_data.is_none());
    assert!(snapshot.cached_streams.is_none());
    assert_eq!(snapshot.playback.position, Some(12.5));
    assert!(snapshot.playback.paused);
    assert!(snapshot.playback.audio_only);
    assert_eq!(snapshot.playback.manual_speed, Some(1.5));
    assert_eq!(snapshot.watch.scroll_offset, 300.0);
}

mod panes;
