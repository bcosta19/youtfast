use super::*;
use youtfast_cast::Sponsor;

fn device() -> Device {
    Device {
        protocol: youtfast_cast::Protocol::GoogleCast,
        host: "192.168.1.20".parse().unwrap(),
        name: "Living room".into(),
    }
}

fn ready() -> State {
    State {
        devices: vec![device()],
        searched: true,
        ..Default::default()
    }
}

fn monitoring() -> State {
    let mut state = ready();
    let video = Video::from_id("abcdefghijk".into());
    state.prepare(Action::Start(device()), Some(&video), 0.0, 1);
    state.finish(Reply::Started {
        device: device(),
        video: video.id.clone(),
        result: Ok(()),
    });
    state.receive_segments(
        &video.id,
        &[Segment {
            category: "sponsor".into(),
            start: 10.0,
            end: 30.0,
            action: SegmentAction::Skip,
        }],
    );
    state
}

#[test]
fn sponsor_checks_are_opt_in_bounded_and_do_not_consume_remote_replies() {
    let mut state = monitoring();
    let categories = SponsorCategories::default();
    let now = Instant::now();
    assert!(state.sponsor_request(false, categories, now).is_none());
    assert!(matches!(
        state.sponsor_request(true, categories, now),
        Some(Request::CheckSponsor { .. })
    ));
    assert!(!state.busy());
    assert!(
        state
            .sponsor_request(true, categories, now + Duration::from_secs(3))
            .is_none()
    );
    assert!(matches!(
        state.prepare(Action::Control(Control::Pause), None, 0.0, 1),
        Some(Request::Control { .. })
    ));
    state.finish(Reply::SponsorChecked(Ok(Sponsor::default())));
    assert!(state.busy());
    state.finish(Reply::Controlled {
        control: Control::Pause,
        result: Ok(()),
    });
    assert!(!state.busy());
    assert!(
        state
            .sponsor_request(true, categories, now + Duration::from_secs(1))
            .is_none()
    );
    assert!(
        state
            .sponsor_request(true, categories, now + Duration::from_secs(3))
            .is_some()
    );
    state.finish(Reply::SponsorChecked(Ok(Sponsor {
        skipped: Some(30.0),
        next_in: None,
    })));
    assert!(
        state
            .sponsor_request(true, categories, now + Duration::from_secs(10))
            .is_none()
    );
}

#[test]
fn monitoring_ignores_other_videos_live_unconfirmed_and_disconnected_sessions() {
    let now = Instant::now();
    let categories = SponsorCategories::default();
    let mut state = monitoring();
    state.receive_segments("another_one", &[]);
    assert_eq!(state.sponsor_segments.len(), 1);
    state.session.as_mut().unwrap().confirmed = false;
    assert!(state.sponsor_request(true, categories, now).is_none());
    state.session.as_mut().unwrap().confirmed = true;
    state.session.as_mut().unwrap().video.live = true;
    assert!(state.sponsor_request(true, categories, now).is_none());
    state.session.as_mut().unwrap().video.live = false;
    state.prepare(Action::Disconnect, None, 0.0, 1);
    assert!(state.sponsor_request(true, categories, now).is_none());
    state.finish(Reply::Disconnected);
    assert!(state.sponsor_request(true, categories, now).is_none());
}

#[test]
fn cast_policy_change_cancels_pending_check_and_resets_schedule() {
    use youtfast_core::model::SponsorCategory;
    let mut state = monitoring();
    let mut categories = SponsorCategories::default();
    let now = Instant::now();
    let request = state.sponsor_request(true, categories, now);
    let Some(Request::CheckSponsor { enabled, .. }) = request else {
        panic!("missing initial SponsorBlock check");
    };
    categories.set(SponsorCategory::Sponsor, SponsorBehavior::Ignore);
    state.sponsor_policy_changed();
    assert!(!enabled.load(Ordering::Relaxed));
    assert!(state.sponsor_request(true, categories, now).is_none());
    state.finish(Reply::SponsorChecked(Ok(Sponsor {
        skipped: None,
        next_in: Some(60.0),
    })));
    assert!(state.sponsor_check_at.is_none());
    assert!(state.sponsor_request(true, categories, now).is_none());

    categories.set(SponsorCategory::Sponsor, SponsorBehavior::AutoSkip);
    state.sponsor_policy_changed();
    let Some(Request::CheckSponsor {
        enabled: new_enabled,
        ..
    }) = state.sponsor_request(true, categories, now)
    else {
        panic!("policy change should allow an immediate fresh check");
    };
    assert!(new_enabled.load(Ordering::Relaxed));
    assert!(!enabled.load(Ordering::Relaxed));
}

#[test]
fn cast_skips_only_auto_skip_skip_segments() {
    use youtfast_core::model::SponsorCategory;
    let mut state = monitoring();
    state.receive_segments(
        "abcdefghijk",
        &[
            Segment {
                category: "sponsor".into(),
                start: 5.0,
                end: 10.0,
                action: SegmentAction::Mute,
            },
            Segment {
                category: "intro".into(),
                start: 15.0,
                end: 25.0,
                action: SegmentAction::Skip,
            },
        ],
    );
    let now = Instant::now();
    let defaults = SponsorCategories::default();
    assert!(state.sponsor_request(true, defaults, now).is_none());

    let mut custom = defaults;
    custom.set(SponsorCategory::Intro, SponsorBehavior::AutoSkip);
    assert!(matches!(
        state.sponsor_request(true, custom, now),
        Some(Request::CheckSponsor { ref segments, .. }) if segments.len() == 1 && segments[0].category == "intro"
    ));
}

#[test]
fn a_tv_code_links_like_a_search_and_adds_the_linked_tv() {
    let mut state = State::default();
    assert!(matches!(
        state.prepare(Action::Link("123456789012".into()), None, 0.0, 0),
        Some(Request::Link(code)) if code == "123456789012"
    ));
    assert!(state.scanning());
    let linked = Device {
        host: std::net::Ipv4Addr::UNSPECIFIED.into(),
        name: "Living room".into(),
        protocol: youtfast_cast::Protocol::Linked {
            screen: "synthetic".into(),
        },
    };
    state.finish(Reply::Devices(Ok(vec![linked.clone()])));
    assert_eq!(state.devices, [linked]);
}

#[test]
fn sponsor_checks_wait_longer_when_the_next_segment_is_far() {
    let mut state = monitoring();
    let categories = SponsorCategories::default();
    let now = Instant::now();
    assert!(state.sponsor_request(true, categories, now).is_some());
    state.finish(Reply::SponsorChecked(Ok(Sponsor {
        skipped: None,
        next_in: Some(60.0),
    })));
    assert!(
        state
            .sponsor_request(true, categories, now + Duration::from_secs(9))
            .is_none()
    );
    assert!(
        state
            .sponsor_request(true, categories, now + Duration::from_secs(10))
            .is_some()
    );
    state.finish(Reply::SponsorChecked(Ok(Sponsor {
        skipped: None,
        next_in: Some(0.5),
    })));
    let at = now + Duration::from_secs(10);
    assert!(
        state
            .sponsor_request(true, categories, at + Duration::from_secs(1))
            .is_none()
    );
    assert!(
        state
            .sponsor_request(true, categories, at + Duration::from_secs(2))
            .is_some()
    );
}

#[test]
fn discovery_starts_only_on_request_and_cannot_be_queued_repeatedly() {
    let mut state = State::default();
    assert!(!state.busy());
    assert!(matches!(
        state.prepare(Action::Open, None, 0.0, 1),
        Some(Request::Scan)
    ));
    assert!(state.open && state.scanning());
    assert!(state.prepare(Action::Scan, None, 0.0, 1).is_none());
    state.finish(Reply::Scanned {
        devices: Ok(vec![device()]),
        helper_missing: false,
    });
    assert!(!state.busy());
    assert!(state.prepare(Action::Open, None, 0.0, 1).is_none());
    assert!(matches!(
        state.prepare(Action::Scan, None, 0.0, 1),
        Some(Request::Scan)
    ));
}

#[test]
fn a_missing_cast_helper_is_recorded_as_guidance_and_cleared_when_found() {
    let mut state = State::default();
    assert!(matches!(
        state.prepare(Action::Scan, None, 0.0, 0),
        Some(Request::Scan)
    ));
    state.finish(Reply::Scanned {
        devices: Ok(Vec::new()),
        helper_missing: true,
    });
    assert!(state.searched);
    assert!(state.helper_missing);
    assert_eq!(state.error, None);
    assert!(matches!(
        state.prepare(Action::Scan, None, 0.0, 0),
        Some(Request::Scan)
    ));
    state.finish(Reply::Scanned {
        devices: Ok(vec![device()]),
        helper_missing: false,
    });
    assert!(!state.helper_missing);
}

#[test]
fn sending_requires_a_video_and_a_discovered_device_and_deduplicates_clicks() {
    let mut state = ready();
    assert!(
        state
            .prepare(Action::Start(device()), None, 12.0, 2)
            .is_none()
    );
    let video = Video::from_id("abcdefghijk".into());
    let mut other = device();
    other.host = "192.168.1.21".parse().unwrap();
    assert!(
        state
            .prepare(Action::Start(other), Some(&video), 12.0, 2)
            .is_none()
    );
    assert!(matches!(
        state.prepare(Action::Start(device()), Some(&video), 84.9, 2),
        Some(Request::Start { seconds: 84, .. })
    ));
    assert!(
        state
            .prepare(Action::Start(device()), Some(&video), 12.0, 2)
            .is_none()
    );
    assert!(state.session.is_none());
}

#[test]
fn only_confirmation_returns_the_original_playback_generation_for_local_pause() {
    let mut state = ready();
    let video = Video::from_id("abcdefghijk".into());
    state.prepare(Action::Start(device()), Some(&video), 84.0, 41);
    // The caller compares both id and generation, even after reopening
    // this same id. The currently open video is never substituted here.
    let pause = state.finish(Reply::Started {
        device: device(),
        video: video.id.clone(),
        result: Ok(()),
    });
    assert_eq!(pause, Some((video.id, 41)));
    assert!(state.session.as_ref().unwrap().confirmed);
}

#[test]
fn failed_confirmation_keeps_stop_available_without_pausing_local_playback() {
    let mut state = ready();
    let video = Video::from_id("abcdefghijk".into());
    state.prepare(Action::Start(device()), Some(&video), 0.0, 1);
    assert!(
        state
            .finish(Reply::Started {
                device: device(),
                video: video.id,
                result: Err(Error::TimedOut)
            })
            .is_none()
    );
    assert!(!state.session.as_ref().unwrap().confirmed);
    assert!(matches!(
        state.prepare(Action::Control(Control::Stop), None, 0.0, 2),
        Some(Request::Control {
            control: Control::Stop,
            ..
        })
    ));
    state.finish(Reply::Controlled {
        control: Control::Stop,
        result: Err(Error::Failed),
    });
    assert!(state.session.is_some());
    state.prepare(Action::Control(Control::Stop), None, 0.0, 2);
    state.finish(Reply::Controlled {
        control: Control::Stop,
        result: Ok(()),
    });
    assert!(state.session.is_none());
}

#[test]
fn live_starts_at_the_edge_and_missing_helper_keeps_local_playback_and_retry_available() {
    let mut state = ready();
    let mut video = Video::from_id("abcdefghijk".into());
    video.live = true;
    assert!(matches!(
        state.prepare(Action::Start(device()), Some(&video), 5000.0, 1),
        Some(Request::Start { seconds: 0, .. })
    ));
    assert!(
        state
            .finish(Reply::Started {
                device: device(),
                video: video.id,
                result: Err(Error::MissingHelper)
            })
            .is_none()
    );
    assert!(state.session.is_none());
    assert!(!state.busy());
    assert_eq!(state.error, Some(Error::MissingHelper));
    assert!(matches!(
        state.prepare(Action::Scan, None, 0.0, 2),
        Some(Request::Scan)
    ));
}

#[test]
fn disconnect_is_local_and_never_sends_a_stop_command() {
    let mut state = ready();
    let video = Video::from_id("abcdefghijk".into());
    state.prepare(Action::Start(device()), Some(&video), 0.0, 1);
    state.finish(Reply::Started {
        device: device(),
        video: video.id,
        result: Ok(()),
    });
    assert!(matches!(
        state.prepare(Action::Disconnect, None, 0.0, 2),
        Some(Request::Disconnect)
    ));
    state.finish(Reply::Disconnected);
    assert!(!state.busy());
    assert!(state.session.is_none());
}

#[test]
fn confirmed_handoff_cancels_countdown_and_blocks_same_frame_or_late_eof() {
    let video = Video::from_id("abcdefghijk".into());
    let mut state = super::super::State {
        watching: Some(video.clone()),
        autoplay: Some((
            Video::from_id("another_one".into()),
            std::time::Instant::now(),
        )),
        playing_waiting: Some(super::super::PlaylistAdvance::Autoplay),
        ..Default::default()
    };
    state.settings.autoplay = true;
    assert!(state.accept_cast_handoff(&video.id, 7, 7));
    assert!(state.autoplay.is_none());
    assert!(state.playing_waiting.is_none());
    // Both the EOF handler and start_autoplay use this gate, including
    // delayed playlist replies. Stopping/disconnecting the TV does not
    // silently resume this computer's playback or autoplay.
    assert!(!state.cast.allows_local_autoplay(7));
    state.cast.prepare(Action::Disconnect, None, 0.0, 7);
    assert!(!state.cast.allows_local_autoplay(7));
    assert!(state.settings.autoplay);
    assert!(state.cast.allows_local_autoplay(8));
    state.cast.resume_local_playback();
    assert!(state.cast.allows_local_autoplay(7));
}

#[test]
fn stale_handoff_preserves_a_new_playback_and_its_countdown_even_for_the_same_id() {
    let video = Video::from_id("abcdefghijk".into());
    let mut state = super::super::State {
        watching: Some(video.clone()),
        autoplay: Some((
            Video::from_id("another_one".into()),
            std::time::Instant::now(),
        )),
        ..Default::default()
    };
    assert!(!state.accept_cast_handoff(&video.id, 7, 8));
    assert!(state.autoplay.is_some());
    assert!(state.cast.allows_local_autoplay(8));
    assert!(!state.accept_cast_handoff("differentid", 8, 8));
    assert!(state.autoplay.is_some());
}
