use super::*;

fn device() -> Device {
    Device {
        protocol: Protocol::GoogleCast,
        host: "192.168.1.20".parse().unwrap(),
        name: "Living room TV".into(),
    }
}

fn sponsor() -> youtfast_core::model::Segment {
    youtfast_core::model::Segment {
        category: "sponsor".into(),
        start: 10.0,
        end: 30.25,
        action: youtfast_core::model::SegmentAction::Skip,
    }
}

#[test]
fn sponsor_target_respects_category_action_and_bounds() {
    let segments = [sponsor()];
    let categories = youtfast_core::model::SponsorCategories::default();
    assert_eq!(sponsor_target(12.0, &segments, &categories), Some(30.25));
    let mut segment = sponsor();
    segment.category = "intro".into();
    assert_eq!(
        sponsor_target(12.0, std::slice::from_ref(&segment), &categories),
        None
    );
    let mut custom = categories;
    custom.set(
        youtfast_core::model::SponsorCategory::Intro,
        youtfast_core::model::SponsorBehavior::AutoSkip,
    );
    assert_eq!(
        sponsor_target(12.0, std::slice::from_ref(&segment), &custom),
        Some(30.25)
    );
    let mut mute = sponsor();
    mute.action = youtfast_core::model::SegmentAction::Mute;
    assert_eq!(sponsor_target(12.0, &[mute], &categories), None);
    for position in [f64::NAN, f64::INFINITY, -1.0, 9.0, 29.0, 30.25] {
        assert_eq!(sponsor_target(position, &segments, &categories), None);
    }
    let mut invalid = sponsor();
    invalid.end = f64::INFINITY;
    assert_eq!(sponsor_target(12.0, &[invalid], &categories), None);
}

#[test]
fn both_routes_remain_selectable_for_a_tv_with_cast_and_dial() {
    let native = Device {
        host: "192.168.1.20".parse().unwrap(),
        name: "Living room TV".into(),
        protocol: Protocol::YouTube {
            endpoint: url::Url::parse("http://192.168.1.20:8008/apps/YouTube").unwrap(),
        },
    };
    let mut other = device();
    other.host = "192.168.1.30".parse().unwrap();
    let found =
        merge_discovery(Ok(vec![device(), other.clone()]), Ok(vec![native.clone()])).unwrap();
    assert_eq!(found.len(), 3);
    assert!(found.contains(&other));
    assert!(found.iter().any(|device| device.host == native.host
        && device.protocol == native.protocol
        && device.name == "Living room TV (YouTube TV)"));
    assert!(found.iter().any(|device| device.host == native.host
        && device.protocol == Protocol::GoogleCast
        && device.name == "Living room TV (Google Cast)"));
    assert_eq!(
        merge_discovery(Err(Error::Unavailable), Ok(vec![native.clone()])),
        Ok(vec![native])
    );
}

#[test]
fn failed_discovery_is_not_reported_as_an_empty_success() {
    assert_eq!(
        merge_discovery(Ok(Vec::new()), Err(Error::Unavailable)),
        Err(Error::Unavailable)
    );
    assert_eq!(
        merge_discovery(Err(Error::Unavailable), Ok(Vec::new())),
        Err(Error::Unavailable)
    );
    assert_eq!(
        merge_discovery(Ok(vec![device()]), Err(Error::Unavailable)),
        Ok(vec![device()])
    );
    assert_eq!(
        merge_discovery(Ok(Vec::new()), Ok(Vec::new())),
        Ok(Vec::new())
    );
}

#[test]
fn linked_tvs_are_reached_without_a_local_address_and_others_still_need_one() {
    let linked = Device {
        host: std::net::Ipv4Addr::UNSPECIFIED.into(),
        name: "TV".into(),
        protocol: Protocol::Linked {
            screen: "synthetic".into(),
        },
    };
    assert!(reachable(&linked));
    let mut public = device();
    public.host = "8.8.8.8".parse().unwrap();
    assert!(!reachable(&public));
    let mut loopback = device();
    loopback.host = "127.0.0.1".parse().unwrap();
    assert!(!reachable(&loopback));
}

#[test]
fn video_id_validation_accepts_canonical_ids_only() {
    assert!(valid_video_id("abcdefghijk"));
    assert!(valid_video_id("A1_b2-C3d4E"));
    for bad in [
        "",
        "short",
        "toolongvideo",
        "--help",
        "abcdefghij&",
        "../../file",
    ] {
        assert!(!valid_video_id(bad), "{bad}");
    }
}

#[test]
fn checks_are_spaced_by_the_time_to_the_next_segment() {
    let categories = youtfast_core::model::SponsorCategories::default();
    let mut later = sponsor();
    later.start = 100.0;
    later.end = 120.0;
    let segments = [sponsor(), later];
    assert_eq!(next_segment_in(0.0, &segments, &categories), Some(10.0));
    assert_eq!(next_segment_in(12.0, &segments, &categories), Some(88.0));
    assert_eq!(next_segment_in(130.0, &segments, &categories), None);
    assert_eq!(next_segment_in(f64::NAN, &segments, &categories), None);
}

#[tokio::test]
async fn find_and_start_reject_non_local_targets_and_invalid_video_ids() {
    let gate = RequestGate::default();
    let mut session = None;
    let Reply::Devices(res) = execute_with_session(
        Request::FindYouTube("8.8.8.8".parse().unwrap()),
        &mut session,
        &gate,
    )
    .await
    else {
        panic!("expected Devices reply");
    };
    assert_eq!(res, Err(Error::InvalidRequest));

    let Reply::Started { result, .. } = execute_with_session(
        Request::Start {
            device: device(),
            video: "../../bad".into(),
            seconds: 0,
        },
        &mut session,
        &gate,
    )
    .await
    else {
        panic!("expected Started reply");
    };
    assert_eq!(result, Err(Error::InvalidRequest));

    let mut public = device();
    public.host = "8.8.8.8".parse().unwrap();
    let Reply::Controlled { result, .. } = execute_with_session(
        Request::Control {
            device: public,
            video: None,
            control: Control::Pause,
        },
        &mut session,
        &gate,
    )
    .await
    else {
        panic!("expected Controlled reply");
    };
    assert_eq!(result, Err(Error::InvalidRequest));
}

#[tokio::test]
async fn stop_without_a_cast_session_of_ours_leaves_the_tv_alone() {
    // Starting failed before the TV named a session. No address is contacted:
    // what it shows now may be someone else's.
    let mut active = None;
    let gate = RequestGate::default();
    let reply = execute_with_session(
        Request::Control {
            device: device(),
            video: Some("abcdefghijk".into()),
            control: Control::Stop,
        },
        &mut active,
        &gate,
    );
    let reply = tokio::time::timeout(Duration::from_millis(200), reply).await;
    assert!(matches!(
        reply,
        Ok(Reply::Controlled {
            control: Control::Stop,
            result: Ok(()),
            playback: None,
        })
    ));
}

#[test]
fn starting_again_keeps_only_a_cast_session_of_ours() {
    let session = |ours| {
        Some(ActiveSession {
            device: device(),
            cast_session_id: Some("cast".into()),
            ours,
            lounge: None,
        })
    };
    let mut active = session(true);
    drop_lounge(&mut active, &device());
    let kept = active.as_ref().and_then(ActiveSession::owned_cast);
    assert_eq!(kept, Some("cast"));
    // One we joined without playing in it is neither closed nor returned to.
    let mut active = session(false);
    assert_eq!(active.as_ref().and_then(ActiveSession::owned_cast), None);
    drop_lounge(&mut active, &device());
    assert_eq!(active.and_then(|session| session.cast_session_id), None);
    let mut other = device();
    other.host = "192.168.1.21".parse().unwrap();
    let mut active = session(true);
    drop_lounge(&mut active, &other);
    assert!(active.is_none());
}
