use super::super::fallback::{
    BOT_CHECK_SESSION_WINDOW, BotCheckRecovery, PlaybackCookiesChange, PlaybackSession,
    load_retry_playback, retry_bot_check, update_playback_cookies,
};
use super::super::open::load_in_session;
use super::super::preload::new_warm_player;
use super::*;
use youtfast_youtube::backoff::{RequestGate, RequestIntent, Status};

#[test]
fn a_load_after_a_tv_uses_the_browser_inside_the_bot_check_window() {
    let ctx = egui::Context::default();
    let mut player = Mpv::new(&ctx, 1080, 0.0, Vec::new()).unwrap();
    player.set_cookies_from_browser(Some("brave+gnomekeyring".into()));
    let gate = RequestGate::default();
    let now = Instant::now();
    let permit = gate.begin_at(RequestIntent::Background, now).unwrap();
    let mut recovery = BotCheckRecovery::default();
    for signed_in in [false, true] {
        if signed_in {
            recovery.mark_signed_in_required(now);
        }
        load_in_session(
            &mut player,
            &mut recovery,
            &permit,
            "synthetic",
            "memory://synthetic",
            Some(12.0),
            now,
        )
        .unwrap();
        assert_eq!(player.is_signed_in(), signed_in);
    }
}

#[test]
fn only_a_user_initiated_retry_for_the_bot_checked_video_uses_the_browser() {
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
fn a_bot_check_tries_the_embedded_player_then_the_browser_under_one_permit() {
    let ctx = egui::Context::default();
    let gate = RequestGate::default();
    let now = Instant::now();

    // Anonymous / signed-out user: the embedded player only, never a browser
    // session, and then the circuit pauses.
    let mut anon = Mpv::new(&ctx, 1080, 0.0, Vec::new()).unwrap();
    anon.load("memory://synthetic", None).unwrap();
    let permit = gate.begin_at(RequestIntent::UserInitiated, now).unwrap();
    let mut request = PlaybackRequest::new(anon.load_id(), permit, now, &ctx);
    assert_eq!(
        retry_bot_check(&mut anon, &mut request),
        BotCheckRetry::Embedded
    );
    assert_eq!(
        retry_bot_check(&mut anon, &mut request),
        BotCheckRetry::None
    );
    assert!(!anon.is_signed_in());
    request.failed(mpv::Failure::BotCheck);
    assert!(matches!(gate.status(), Status::PausedUntil(_)));

    // Browser-signed-in user on an admitted probe: each retry keeps the probe
    // and its deadline, runs only once, and closes the circuit on load.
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
    let deadline = request.deadline;
    assert!(deadline.is_some());

    assert_eq!(
        retry_bot_check(&mut player, &mut request),
        BotCheckRetry::Embedded
    );
    assert!(!player.is_signed_in());
    assert_ne!(player.load_id(), initial_load);
    assert_eq!(request.load, player.load_id());

    // Refused there too: only then the browser session, and its own failures
    // are no longer the earlier bot check.
    let embedded_load = player.load_id();
    assert_eq!(
        retry_bot_check(&mut player, &mut request),
        BotCheckRetry::Browser
    );
    assert!(player.is_signed_in());
    assert_eq!(
        request.cause(mpv::Failure::Unavailable),
        mpv::Failure::Unavailable
    );
    assert_eq!(request.deadline, deadline);
    assert!(matches!(gate.status(), Status::Probing { .. }));
    // Another BotCheck on the signed-in attempt must not loop.
    assert_eq!(
        retry_bot_check(&mut player, &mut request),
        BotCheckRetry::None
    );
    // Old load IDs do not confirm recovery; the matching one closes the probe
    // and confirms it once.
    assert_eq!(request.loaded(initial_load), BotCheckRetry::None);
    assert_eq!(request.loaded(embedded_load), BotCheckRetry::None);
    assert_eq!(request.loaded(player.load_id()), BotCheckRetry::Browser);
    assert_eq!(request.loaded(player.load_id()), BotCheckRetry::None);
    assert_eq!(gate.status(), Status::Ready);
}

#[test]
fn a_video_opened_before_an_account_switch_never_retries_with_the_next_account() {
    let ctx = egui::Context::default();
    let gate = RequestGate::default();
    let now = Instant::now();
    let mut browser = Some("brave+gnomekeyring:Profile 1".to_owned());
    let mut recovery = BotCheckRecovery::default();
    let mut player = Mpv::new(&ctx, 1080, 0.0, Vec::new()).unwrap();
    player.set_cookies_from_browser(browser.clone());
    player.load("memory://synthetic-a", None).unwrap();
    let permit = gate.begin_at(RequestIntent::UserInitiated, now).unwrap();
    let mut request = PlaybackRequest::new(player.load_id(), permit, now, &ctx);
    assert_eq!(
        retry_bot_check(&mut player, &mut request),
        BotCheckRetry::Embedded
    );

    for (next, change) in [
        (None, PlaybackCookiesChange::AccountChanged),
        (
            Some("firefox:account-b".to_owned()),
            PlaybackCookiesChange::SessionUpdate,
        ),
    ] {
        update_playback_cookies(
            &mut browser,
            &mut recovery,
            Some(&mut request),
            next.clone(),
            change,
        );
        player.set_cookies_from_browser(next);
    }

    assert!(!request.may_use_browser_session());
    assert_eq!(
        request.cause(mpv::Failure::Unavailable),
        mpv::Failure::BotCheck
    );
    assert_eq!(
        retry_bot_check(&mut player, &mut request),
        BotCheckRetry::None
    );
    assert!(!player.is_signed_in());
}

#[test]
fn a_video_opened_while_signed_out_never_retries_after_signing_in() {
    let ctx = egui::Context::default();
    let gate = RequestGate::default();
    let now = Instant::now();
    let mut browser = None;
    let mut recovery = BotCheckRecovery::default();
    let mut player = Mpv::new(&ctx, 1080, 0.0, Vec::new()).unwrap();
    player.load("memory://synthetic-signed-out", None).unwrap();
    let permit = gate.begin_at(RequestIntent::UserInitiated, now).unwrap();
    let mut request = PlaybackRequest::new(player.load_id(), permit, now, &ctx);
    assert_eq!(
        retry_bot_check(&mut player, &mut request),
        BotCheckRetry::Embedded
    );

    // Signing in from signed-out or a cookies.txt account begins with
    // `browser == None`, then resolves the newly chosen browser session.
    for (next, change) in [
        (None, PlaybackCookiesChange::AccountChanged),
        (
            Some("firefox:new-account".to_owned()),
            PlaybackCookiesChange::SessionUpdate,
        ),
    ] {
        update_playback_cookies(
            &mut browser,
            &mut recovery,
            Some(&mut request),
            next.clone(),
            change,
        );
        player.set_cookies_from_browser(next);
    }

    assert!(!request.may_use_browser_session());
    assert_eq!(
        retry_bot_check(&mut player, &mut request),
        BotCheckRetry::None
    );
    assert!(!player.is_signed_in());
}

#[test]
fn startup_session_restore_keeps_browser_retry_for_an_in_flight_load() {
    let ctx = egui::Context::default();
    let gate = RequestGate::default();
    let now = Instant::now();
    let mut browser = None;
    let mut recovery = BotCheckRecovery::default();
    let mut player = Mpv::new(&ctx, 1080, 0.0, Vec::new()).unwrap();
    player.load("memory://synthetic-startup", None).unwrap();
    let permit = gate.begin_at(RequestIntent::UserInitiated, now).unwrap();
    let mut request = PlaybackRequest::new(player.load_id(), permit, now, &ctx);
    assert_eq!(
        retry_bot_check(&mut player, &mut request),
        BotCheckRetry::Embedded
    );

    // Startup restoration confirms the already-active account (`SessionUpdate`)
    // and then delivers its browser cookies.
    for next in [None, Some("firefox:restored".to_owned())] {
        update_playback_cookies(
            &mut browser,
            &mut recovery,
            Some(&mut request),
            next.clone(),
            PlaybackCookiesChange::SessionUpdate,
        );
        player.set_cookies_from_browser(next);
    }

    assert!(request.may_use_browser_session());
    assert_eq!(
        retry_bot_check(&mut player, &mut request),
        BotCheckRetry::Browser
    );
    assert!(player.is_signed_in());
}

#[test]
fn an_embedded_player_that_cannot_open_the_video_still_reports_the_bot_check() {
    let ctx = egui::Context::default();
    let gate = RequestGate::default();
    let mut player = Mpv::new(&ctx, 1080, 0.0, Vec::new()).unwrap();
    player.load("memory://synthetic", None).unwrap();
    let permit = gate.begin(RequestIntent::UserInitiated).unwrap();
    let mut request = PlaybackRequest::new(player.load_id(), permit, Instant::now(), &ctx);
    assert_eq!(
        request.cause(mpv::Failure::Unavailable),
        mpv::Failure::Unavailable
    );
    assert_eq!(
        retry_bot_check(&mut player, &mut request),
        BotCheckRetry::Embedded
    );
    for own in [mpv::Failure::RateLimited, mpv::Failure::AgeRestricted] {
        assert_eq!(request.cause(own), own);
    }
    let failure = request.cause(mpv::Failure::Unavailable);
    assert_eq!(failure, mpv::Failure::BotCheck);
    assert_eq!(
        retry_bot_check(&mut player, &mut request),
        BotCheckRetry::None
    );
    request.failed(failure);
    assert!(matches!(gate.status(), Status::PausedUntil(_)));
}

#[test]
fn failures_after_the_embedded_player_opened_the_video_are_their_own() {
    let ctx = egui::Context::default();
    let gate = RequestGate::default();
    let mut player = Mpv::new(&ctx, 1080, 0.0, Vec::new()).unwrap();
    player.load("memory://synthetic", None).unwrap();
    let permit = gate.begin(RequestIntent::UserInitiated).unwrap();
    let mut request = PlaybackRequest::new(player.load_id(), permit, Instant::now(), &ctx);
    assert_eq!(
        retry_bot_check(&mut player, &mut request),
        BotCheckRetry::Embedded
    );
    assert_eq!(request.loaded(player.load_id()), BotCheckRetry::Embedded);
    assert_eq!(
        request.cause(mpv::Failure::Interrupted),
        mpv::Failure::Interrupted
    );
    assert_eq!(gate.status(), Status::Ready);
}

#[test]
fn bot_check_signed_in_window_reuses_browser_session_until_expiry_or_clear() {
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
        assert_eq!(
            retry_bot_check(&mut player, &mut request),
            BotCheckRetry::Embedded
        );
        assert_eq!(
            retry_bot_check(&mut player, &mut request),
            BotCheckRetry::Browser
        );
        let fallback_load = player.load_id();

        // Before `Loaded` arrives, the user switches to account B (`set_playback_cookies(None)`).
        update_playback_cookies(
            &mut playback_browser,
            &mut recovery,
            Some(&mut request),
            None,
            PlaybackCookiesChange::AccountChanged,
        );
        player.set_cookies_from_browser(None);

        let resolve_b = |playback_browser: &mut Option<String>,
                         recovery: &mut BotCheckRecovery,
                         request: &mut PlaybackRequest,
                         player: &mut Mpv| {
            let b = Some("firefox:account-b".to_owned());
            update_playback_cookies(
                playback_browser,
                recovery,
                Some(request),
                b.clone(),
                PlaybackCookiesChange::SessionUpdate,
            );
            player.set_cookies_from_browser(b);
        };

        if loaded_before_b_cookies {
            // Delayed `Loaded` from A arrives before `PlaybackCookies(B)`.
            if request.loaded(fallback_load) == BotCheckRetry::Browser {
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
            if request.loaded(fallback_load) == BotCheckRetry::Browser {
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
fn retry_playback_respects_anonymous_session_after_rate_limit_or_window_expiry() {
    let ctx = egui::Context::default();
    let gate = RequestGate::default();
    let now = Instant::now();
    let mut player = Mpv::new(&ctx, 1080, 0.0, Vec::new()).unwrap();
    player.set_cookies_from_browser(Some("brave+gnomekeyring".into()));

    // Scenario 1: BrowserWindow -> RateLimited -> clear_window -> Retry must run Anonymous.
    let mut recovery = BotCheckRecovery::default();
    recovery.mark_signed_in_required(now);
    let initial = gate.begin_at(RequestIntent::UserInitiated, now).unwrap();
    let session = recovery.select_session("synthetic", &initial, &player, now);
    assert_eq!(session, PlaybackSession::BrowserWindow);
    load_retry_playback(&mut player, "memory://synthetic", Some(12.0), session).unwrap();
    assert!(player.is_signed_in());

    // Simulate RateLimited on the signed-in load: clears window and opens cooldown.
    recovery.clear_window();
    PlaybackRequest::new(player.load_id(), initial, now, &ctx).failed(mpv::Failure::RateLimited);
    let Status::PausedUntil(after_cooldown) = gate.status() else {
        panic!("expected pause");
    };
    let retry_permit = gate
        .begin_at(RequestIntent::UserInitiated, after_cooldown)
        .unwrap();
    let retry_session =
        recovery.select_session("synthetic", &retry_permit, &player, after_cooldown);
    assert_eq!(retry_session, PlaybackSession::Anonymous);
    load_retry_playback(&mut player, "memory://synthetic", Some(12.0), retry_session).unwrap();
    assert!(!player.is_signed_in());
    retry_permit.success();

    // Scenario 2: BrowserWindow -> window expires before non-deferred Retry -> Anonymous.
    recovery.mark_signed_in_required(after_cooldown);
    let signed_in_permit = gate
        .begin_at(RequestIntent::UserInitiated, after_cooldown)
        .unwrap();
    let window_session =
        recovery.select_session("synthetic-2", &signed_in_permit, &player, after_cooldown);
    assert_eq!(window_session, PlaybackSession::BrowserWindow);
    load_retry_playback(
        &mut player,
        "memory://synthetic-2",
        Some(5.0),
        window_session,
    )
    .unwrap();
    assert!(player.is_signed_in());
    signed_in_permit.success();

    let expired = after_cooldown + BOT_CHECK_SESSION_WINDOW;
    let expired_permit = gate
        .begin_at(RequestIntent::UserInitiated, expired)
        .unwrap();
    let expired_session = recovery.select_session("synthetic-2", &expired_permit, &player, expired);
    assert_eq!(expired_session, PlaybackSession::Anonymous);
    load_retry_playback(
        &mut player,
        "memory://synthetic-2",
        Some(5.0),
        expired_session,
    )
    .unwrap();
    assert!(!player.is_signed_in());
}

#[test]
fn a_new_warm_player_can_retry_with_the_session_when_the_active_slot_is_empty() {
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
fn signed_in_bot_check_message_does_not_ask_to_sign_in_again() {
    use super::super::requests::failure_message_for_load;

    let signed_out = failure_message_for_load(mpv::Failure::BotCheck, false);
    let signed_in = failure_message_for_load(mpv::Failure::BotCheck, true);
    assert!(signed_out.contains("Sign in with a browser account"));
    assert!(!signed_in.contains("Sign in with a browser account"));
    assert!(signed_in.contains("browser session"));
    assert_eq!(
        failure_message_for_load(mpv::Failure::RateLimited, true),
        failure_message(mpv::Failure::RateLimited)
    );
}
