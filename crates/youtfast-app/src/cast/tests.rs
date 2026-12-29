use super::*;
use youtfast_cast::{Playback, Reply, Sponsor};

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
        playback: None,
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
        playback: None,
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
        position: Some(30.0),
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
    state.finish(Reply::Disconnected {
        video: None,
        position: None,
    });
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
        position: None,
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
fn a_tv_code_links_persists_survives_scan_and_can_be_forgotten() {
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
    let outcome = state.finish(Reply::Devices(Ok(vec![linked.clone()])));
    assert_eq!(
        outcome.linked,
        vec![("synthetic".into(), "Living room".into())]
    );
    assert_eq!(state.devices, std::slice::from_ref(&linked));

    // LAN scan keeps previously linked TVs alongside discovered LAN TVs.
    assert!(matches!(
        state.prepare(Action::Scan, None, 0.0, 0),
        Some(Request::Scan)
    ));
    state.finish(Reply::Scanned(Ok(vec![device()])));
    assert_eq!(state.devices, [device(), linked]);

    // Forget removes only the forgotten linked TV.
    assert!(
        state
            .prepare(Action::ForgetLinked("synthetic".into()), None, 0.0, 0)
            .is_none()
    );
    assert_eq!(state.devices, [device()]);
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
        position: None,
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
        position: None,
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
    state.finish(Reply::Scanned(Ok(vec![device()])));
    assert!(!state.busy());
    assert!(state.prepare(Action::Open, None, 0.0, 1).is_none());
    assert!(matches!(
        state.prepare(Action::Scan, None, 0.0, 1),
        Some(Request::Scan)
    ));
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
    let outcome = state.finish(Reply::Started {
        device: device(),
        video: video.id.clone(),
        result: Ok(()),
        playback: None,
    });
    assert_eq!(outcome.handoff, Some((video.id, 41)));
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
                result: Err(Error::TimedOut),
                playback: None,
            })
            .handoff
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
        playback: None,
    });
    assert!(state.session.is_some());
    state.prepare(Action::Control(Control::Stop), None, 0.0, 2);
    state.finish(Reply::Controlled {
        control: Control::Stop,
        result: Ok(()),
        playback: None,
    });
    assert!(state.session.is_none());
}

#[test]
fn stop_after_another_sender_took_the_tv_leaves_cast_and_restores_locally() {
    let mut state = monitoring();
    state.prepare(Action::Control(Control::Stop), None, 0.0, 1);
    // The worker reports success with no fresh position: ours already ended.
    let outcome = state.finish(Reply::Controlled {
        control: Control::Stop,
        result: Ok(()),
        playback: None,
    });
    assert!(state.session.is_none());
    assert!(
        outcome
            .restore
            .is_some_and(|restore| restore.video == "abcdefghijk")
    );
    assert!(state.take_queued().is_none());
}

#[test]
fn live_starts_at_the_edge_and_unavailable_keeps_local_playback_and_retry_available() {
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
                result: Err(Error::Unavailable),
                playback: None,
            })
            .handoff
            .is_none()
    );
    assert!(state.session.is_none());
    assert!(!state.busy());
    assert_eq!(state.error, Some(Error::Unavailable));
    assert!(matches!(
        state.prepare(Action::Scan, None, 0.0, 2),
        Some(Request::Scan)
    ));
}

#[test]
fn disconnect_returns_tv_position_for_local_restore_without_stopping_tv() {
    let mut state = ready();
    let video = Video::from_id("abcdefghijk".into());
    state.prepare(Action::Start(device()), Some(&video), 10.0, 1);
    state.finish(Reply::Started {
        device: device(),
        video: video.id.clone(),
        result: Ok(()),
        playback: None,
    });
    assert!(matches!(
        state.prepare(Action::Disconnect, None, 0.0, 2),
        Some(Request::Disconnect { video: Some(ref id) }) if id == "abcdefghijk"
    ));
    let outcome = state.finish(Reply::Disconnected {
        video: Some("abcdefghijk".into()),
        position: Some(142.5),
    });
    assert!(!state.busy());
    assert!(state.session.is_none());
    assert_eq!(
        outcome.restore,
        Some(Restore {
            video: "abcdefghijk".into(),
            position: 142.5,
            generation: Some(1),
        })
    );
}

#[test]
fn connected_tv_opens_new_videos_directly_and_forwards_coalesced_controls() {
    let mut state = monitoring();
    let same = Video::from_id("abcdefghijk".into());
    assert!(state.open_on_connected_tv(&same, 0.0, 2).is_none());

    let next = Video::from_id("zzzzzzzzzzz".into());
    assert!(matches!(
        state.open_on_connected_tv(&next, 45.2, 3),
        Some(Request::Start { ref video, seconds: 45, .. }) if video == "zzzzzzzzzzz"
    ));
    // Session keeps the confirmed video until Start confirms the new one.
    assert_eq!(state.session.as_ref().unwrap().video.id, "abcdefghijk");
    // Controls queued while switching videos preserve independent commands and coalesce SeekBy.
    assert!(state.forward_control(Control::Pause).is_none());
    assert!(state.forward_control(Control::SetVolume(55)).is_none());
    assert!(state.forward_control(Control::SeekBy(5)).is_none());
    assert!(state.forward_control(Control::SeekBy(5)).is_none());
    assert!(state.forward_control(Control::SeekBy(5)).is_none());
    assert!(state.session.as_ref().unwrap().paused);
    let outcome = state.finish(Reply::Started {
        device: device(),
        video: "zzzzzzzzzzz".into(),
        result: Ok(()),
        playback: None,
    });
    assert_eq!(outcome.handoff, Some(("zzzzzzzzzzz".into(), 3)));
    assert_eq!(state.session.as_ref().unwrap().video.id, "zzzzzzzzzzz");

    assert!(matches!(
        state.take_queued(),
        Some(Request::Control {
            control: Control::Pause,
            ..
        })
    ));
    state.finish(Reply::Controlled {
        control: Control::Pause,
        result: Ok(()),
        playback: None,
    });
    assert!(matches!(
        state.take_queued(),
        Some(Request::Control {
            control: Control::SetVolume(55),
            ..
        })
    ));
    state.finish(Reply::Controlled {
        control: Control::SetVolume(55),
        result: Ok(()),
        playback: None,
    });
    assert!(matches!(
        state.take_queued(),
        Some(Request::Control {
            control: Control::SeekBy(15),
            ..
        })
    ));
    state.finish(Reply::Controlled {
        control: Control::SeekBy(15),
        result: Ok(()),
        playback: None,
    });
    assert!(state.take_queued().is_none());
}

#[test]
fn direct_tv_open_failure_signals_local_recovery_without_corrupting_confirmed_session() {
    let mut state = monitoring();
    let next = Video::from_id("zzzzzzzzzzz".into());
    assert!(state.open_on_connected_tv(&next, 12.0, 5).is_some());
    let outcome = state.finish(Reply::Started {
        device: device(),
        video: "zzzzzzzzzzz".into(),
        result: Err(Error::TimedOut),
        playback: None,
    });
    assert_eq!(outcome.start_failed, Some(("zzzzzzzzzzz".into(), 5)));
    assert!(outcome.handoff.is_none());
    assert_eq!(state.session.as_ref().unwrap().video.id, "abcdefghijk");
}

#[test]
fn rapid_tv_switches_skip_intermediate_handoff_and_send_latest() {
    let mut state = monitoring();
    let second = Video::from_id("bbbbbbbbbbb".into());
    let third = Video::from_id("ccccccccccc".into());
    assert!(state.open_on_connected_tv(&second, 0.0, 2).is_some());
    assert!(state.open_on_connected_tv(&third, 30.0, 3).is_none());

    let intermediate = state.finish(Reply::Started {
        device: device(),
        video: "bbbbbbbbbbb".into(),
        result: Ok(()),
        playback: None,
    });
    assert!(intermediate.handoff.is_none());
    assert!(matches!(
        state.take_queued(),
        Some(Request::Start { ref video, seconds: 30, .. }) if video == "ccccccccccc"
    ));
    let final_outcome = state.finish(Reply::Started {
        device: device(),
        video: "ccccccccccc".into(),
        result: Ok(()),
        playback: None,
    });
    assert_eq!(final_outcome.handoff, Some(("ccccccccccc".into(), 3)));
    assert_eq!(state.session.as_ref().unwrap().video.id, "ccccccccccc");
}

#[test]
fn opening_during_stop_or_disconnect_and_unconfirmed_or_live_never_restore_wrongly() {
    let mut state = monitoring();
    assert!(matches!(
        state.prepare(Action::Control(Control::Stop), None, 0.0, 1),
        Some(Request::Control {
            control: Control::Stop,
            ..
        })
    ));
    assert!(!state.can_open_on_tv());
    assert!(!state.is_controlling_tv());
    assert!(
        state
            .open_on_connected_tv(&Video::from_id("bbbbbbbbbbb".into()), 0.0, 2)
            .is_none()
    );

    // Live sessions never emit local restore outcomes on disconnect or stop.
    let mut live_state = ready();
    let mut live = Video::from_id("liveliveliv".into());
    live.live = true;
    live_state.prepare(Action::Start(device()), Some(&live), 0.0, 1);
    live_state.finish(Reply::Started {
        device: device(),
        video: live.id.clone(),
        result: Ok(()),
        playback: None,
    });
    live_state.prepare(Action::Disconnect, None, 0.0, 1);
    let outcome = live_state.finish(Reply::Disconnected {
        video: Some(live.id),
        position: Some(99.0),
    });
    assert!(outcome.restore.is_none());

    // Unconfirmed sessions never emit local restore outcomes on Stop.
    let mut unconfirmed = ready();
    let video = Video::from_id("abcdefghijk".into());
    unconfirmed.prepare(Action::Start(device()), Some(&video), 40.0, 1);
    unconfirmed.finish(Reply::Started {
        device: device(),
        video: video.id.clone(),
        result: Err(Error::TimedOut),
        playback: None,
    });
    unconfirmed.prepare(Action::Control(Control::Stop), None, 0.0, 1);
    let stop_outcome = unconfirmed.finish(Reply::Controlled {
        control: Control::Stop,
        result: Ok(()),
        playback: Some(Playback {
            position: Some(45.0),
            ..Default::default()
        }),
    });
    assert!(stop_outcome.restore.is_none());
}

#[test]
fn failed_control_rolls_back_optimistic_state_and_busy_forget_disconnects_when_idle() {
    let mut state = State::default();
    let linked = Device {
        host: std::net::Ipv4Addr::UNSPECIFIED.into(),
        name: "Living room".into(),
        protocol: youtfast_cast::Protocol::Linked {
            screen: "scr-1".into(),
        },
    };
    state.devices.push(linked.clone());
    let video = Video::from_id("abcdefghijk".into());
    state.prepare(Action::Start(linked.clone()), Some(&video), 10.0, 1);
    state.finish(Reply::Started {
        device: linked,
        video: video.id,
        result: Ok(()),
        playback: None,
    });

    assert!(state.forward_control(Control::Pause).is_some());
    assert!(state.session.as_ref().unwrap().paused);
    // Forget while busy schedules disconnect as soon as the in-flight control ends.
    assert!(state.forget_linked("scr-1").is_none());
    assert!(state.devices.is_empty());
    assert!(!state.is_controlling_tv());

    state.finish(Reply::Controlled {
        control: Control::Pause,
        result: Err(Error::Failed),
        playback: None,
    });
    assert!(!state.session.as_ref().unwrap().paused);
    assert!(matches!(
        state.take_queued(),
        Some(Request::Disconnect { .. })
    ));
}

#[test]
fn local_failures_are_deferred_only_until_the_matching_tv_returns_control() {
    for action in [Action::Disconnect, Action::Control(Control::Stop)] {
        let mut state = super::super::State {
            watching: Some(Video::from_id("abcdefghijk".into())),
            cast: monitoring(),
            ..Default::default()
        };
        assert!(!state.cast.holds_local_playback(1));
        assert!(state.accept_cast_handoff("abcdefghijk", 1, 1));
        assert!(state.cast.holds_local_playback(1));
        assert!(!state.cast.holds_local_playback(2));
        let reply = match state.cast.prepare(action, None, 0.0, 1) {
            Some(Request::Disconnect { video }) => Reply::Disconnected {
                video,
                position: Some(42.0),
            },
            Some(Request::Control { control, .. }) => Reply::Controlled {
                control,
                result: Ok(()),
                playback: Some(Playback {
                    position: Some(42.0),
                    ..Default::default()
                }),
            },
            _ => panic!("missing teardown request"),
        };
        assert!(state.cast.holds_local_playback(1));
        assert_eq!(state.cast.finish(reply).restore.unwrap().position, 42.0);
        assert!(!state.cast.holds_local_playback(1));
        assert!(!state.cast.allows_local_autoplay(1));
    }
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
