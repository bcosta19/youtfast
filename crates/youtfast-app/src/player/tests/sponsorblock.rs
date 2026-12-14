use super::*;

#[test]
fn late_segments_are_ignored_after_sponsorblock_is_disabled() {
    let mut state = State {
        watching: Some(video("current")),
        ..Default::default()
    };
    let segment = Segment {
        category: "sponsor".into(),
        start: 1.0,
        end: 3.0,
        action: SegmentAction::Skip,
    };
    state.settings.sponsorblock = false;
    state.accept_segments("current", vec![segment.clone()]);
    assert!(state.segments.is_empty());
    state.settings.sponsorblock = true;
    state.accept_segments("other", vec![segment.clone()]);
    assert!(state.segments.is_empty());
    state.accept_segments("current", vec![segment.clone()]);
    assert_eq!(state.segments, vec![segment]);
}

#[test]
fn sponsorblock_refresh_keeps_mute_ownership_until_exit() {
    let mut state = State {
        watching: Some(video("current")),
        ..Default::default()
    };
    state.settings.sponsorblock = true;
    let mute = Segment {
        category: "sponsor".into(),
        start: 10.0,
        end: 20.0,
        action: SegmentAction::Mute,
    };
    assert!(!state.accept_segments("current", vec![mute.clone()]));
    assert_eq!(
        state.tick_sponsorblock(false, true, false, 12.0).set_muted,
        Some(true)
    );
    assert!(!state.accept_segments("current", vec![mute.clone()]));
    assert_eq!(
        state.tick_sponsorblock(false, true, true, 20.0).set_muted,
        Some(false)
    );
    assert_eq!(
        state.tick_sponsorblock(false, true, false, 12.0).set_muted,
        Some(true)
    );
    let mut earlier = mute.clone();
    earlier.start = 1.0;
    earlier.end = 2.0;
    assert!(!state.accept_segments("current", vec![earlier, mute]));
    assert_eq!(state.sponsor_muted, Some(1));
    assert!(state.accept_segments("current", vec![]));
}

fn sponsor_segment(category: &str, start: f64, end: f64, action: SegmentAction) -> Segment {
    Segment {
        category: category.to_owned(),
        start,
        end,
        action,
    }
}

#[test]
fn turning_sponsorblock_off_forgets_its_segments_and_unmutes_the_player() {
    let mut state = State::default();
    state.settings.sponsorblock = true;
    state.watching = Some(Video::from_id("abcdefghijk".into()));
    state.segments = vec![sponsor_segment("sponsor", 10.0, 20.0, SegmentAction::Mute)];
    state.segments_loaded = true;
    state.skipped.insert(0);
    state.sponsor_muted = Some(0);
    assert_eq!(state.set_sponsorblock(false), (true, Vec::new()));
    assert!(!state.settings.sponsorblock);
    assert!(state.segments.is_empty());
    assert!(!state.segments_loaded);
    assert!(state.skipped.is_empty());
    assert_eq!(state.sponsor_muted, None);
    // Nothing was muted: nothing to unmute.
    assert_eq!(state.set_sponsorblock(false), (false, Vec::new()));
}

#[test]
fn turning_sponsorblock_on_loads_the_segments_of_the_video_playing_unless_it_is_live() {
    let mut state = State::default();
    assert_eq!(state.set_sponsorblock(true), (false, Vec::new()));
    state.watching = Some(Video::from_id("abcdefghijk".into()));
    assert_eq!(
        state.set_sponsorblock(true),
        (false, vec!["abcdefghijk".to_owned()])
    );
    assert!(state.settings.sponsorblock);
    state.watching.as_mut().unwrap().live = true;
    assert_eq!(state.set_sponsorblock(true), (false, Vec::new()));
}

#[test]
fn a_category_that_stops_auto_skipping_releases_only_its_own_mute() {
    let mut state = State::default();
    state.settings.sponsorblock = true;
    state.segments = vec![sponsor_segment("sponsor", 10.0, 20.0, SegmentAction::Mute)];
    state.sponsor_muted = Some(0);
    // Another category, or the muting one kept on auto-skip: still muted.
    assert!(!state.set_sponsor_category(SponsorCategory::Intro, SponsorBehavior::Ignore));
    assert!(!state.set_sponsor_category(SponsorCategory::Sponsor, SponsorBehavior::AutoSkip));
    assert_eq!(state.sponsor_muted, Some(0));
    assert!(state.set_sponsor_category(SponsorCategory::Sponsor, SponsorBehavior::SeekBarOnly));
    assert_eq!(state.sponsor_muted, None);
    assert_eq!(
        state
            .settings
            .sponsorblock_categories
            .behavior_for("sponsor"),
        SponsorBehavior::SeekBarOnly
    );
}

#[test]
fn the_skip_button_seeks_past_the_segment_and_keeps_a_mute_that_reaches_past_it() {
    let mut state = State::default();
    state.settings.sponsorblock = true;
    state.segments = vec![
        sponsor_segment("sponsor", 10.0, 20.0, SegmentAction::Skip),
        sponsor_segment("intro", 30.0, 40.0, SegmentAction::Skip),
        sponsor_segment("selfpromo", 5.0, 60.0, SegmentAction::Mute),
    ];
    // The long segment only holds the mute here; the button skips the others.
    state
        .settings
        .sponsorblock_categories
        .set(SponsorCategory::Selfpromo, SponsorBehavior::SeekBarOnly);
    // Outside any skippable segment, or in its last 0.3 s: nothing to skip.
    assert_eq!(state.skip_segment_at(25.0), None);
    assert_eq!(state.skip_segment_at(19.8), None);
    // A mute covering the skip target stays.
    state.sponsor_muted = Some(2);
    assert_eq!(state.skip_segment_at(12.0), Some((20.0, false)));
    assert!(state.skipped.contains(&0));
    assert_eq!(state.sponsor_muted, Some(2));
    // A mute that ends before the skip target is released.
    state.segments[2].end = 35.0;
    assert_eq!(state.skip_segment_at(31.0), Some((40.0, true)));
    assert!(state.skipped.contains(&1));
    assert_eq!(state.sponsor_muted, None);
    // Skipping the segment that mutes releases it.
    state.sponsor_muted = Some(0);
    assert_eq!(state.skip_segment_at(11.0), Some((20.0, true)));
}

#[test]
fn sponsorblock_categories_drive_skip_mute_manual_seekbar_and_ignore() {
    let make_seg = |category: &str, start: f64, end: f64, action: SegmentAction| Segment {
        category: category.to_owned(),
        start,
        end,
        action,
    };

    // Default behaviors: sponsor/selfpromo/interaction AutoSkip;
    // intro/outro/preview/music_offtopic/filler ManualSkip.
    let mut state = State::default();
    state.settings.sponsorblock = true;
    state.segments = vec![
        make_seg("sponsor", 10.0, 20.0, SegmentAction::Skip),
        make_seg("intro", 30.0, 40.0, SegmentAction::Skip),
    ];

    // AutoSkip + Skip triggers seek + OSD; ManualSkip does not auto-skip.
    let tick = state.tick_sponsorblock(false, true, false, 12.0);
    assert_eq!(
        tick,
        SponsorTick {
            set_muted: None,
            seek_to: Some(20.0),
            osd: Some("Sponsor skipped"),
        }
    );
    assert!(state.skipped.contains(&0));
    // Seeking back into an already-skipped AutoSkip segment does not re-skip.
    assert_eq!(
        state.tick_sponsorblock(false, true, false, 15.0),
        SponsorTick::default()
    );
    // Playing inside ManualSkip intro does not auto-skip, but is skippable by button.
    assert_eq!(
        state.tick_sponsorblock(false, true, false, 32.0),
        SponsorTick::default()
    );
    assert_eq!(state.current_skippable_segment(32.0), Some(1));

    // Configuring intro to AutoSkip skips it and shows "Intro skipped".
    state
        .settings
        .sponsorblock_categories
        .set(SponsorCategory::Intro, SponsorBehavior::AutoSkip);
    assert_eq!(
        state.tick_sponsorblock(false, true, false, 32.0),
        SponsorTick {
            set_muted: None,
            seek_to: Some(40.0),
            osd: Some("Intro skipped"),
        }
    );

    // SeekBarOnly and Ignore never auto-skip and are never skippable by button.
    state
        .settings
        .sponsorblock_categories
        .set(SponsorCategory::Outro, SponsorBehavior::SeekBarOnly);
    state
        .settings
        .sponsorblock_categories
        .set(SponsorCategory::Filler, SponsorBehavior::Ignore);
    state.segments = vec![
        make_seg("outro", 50.0, 60.0, SegmentAction::Skip),
        make_seg("filler", 70.0, 80.0, SegmentAction::Mute),
    ];
    assert_eq!(
        state.tick_sponsorblock(false, true, false, 52.0),
        SponsorTick::default()
    );
    assert_eq!(state.current_skippable_segment(52.0), None);
    assert_eq!(
        state.tick_sponsorblock(false, true, false, 72.0),
        SponsorTick::default()
    );
    assert_eq!(state.current_skippable_segment(72.0), None);
}

#[test]
fn sponsorblock_mutes_short_intervals_from_start_to_end() {
    let mut state = State {
        segments: vec![Segment {
            category: "sponsor".into(),
            start: 10.0,
            end: 10.2,
            action: SegmentAction::Mute,
        }],
        ..Default::default()
    };
    state.settings.sponsorblock = true;
    assert_eq!(
        state.tick_sponsorblock(false, true, false, 9.99).set_muted,
        None
    );
    assert_eq!(
        state.tick_sponsorblock(false, true, false, 10.0).set_muted,
        Some(true)
    );
    assert_eq!(
        state.tick_sponsorblock(false, true, true, 10.19).set_muted,
        None
    );
    assert_eq!(
        state.tick_sponsorblock(false, true, true, 10.2).set_muted,
        Some(false)
    );
}

#[test]
fn sponsorblock_auto_mute_lifecycle_handles_entry_exit_and_user_mute() {
    let mut state = State::default();
    state.settings.sponsorblock = true;
    state.segments = vec![
        Segment {
            category: "sponsor".into(),
            start: 10.0,
            end: 20.0,
            action: SegmentAction::Mute,
        },
        Segment {
            category: "selfpromo".into(),
            start: 30.0,
            end: 40.0,
            action: SegmentAction::Mute,
        },
    ];

    // Entering unmuted mutes mpv and records sponsor_muted.
    let tick = state.tick_sponsorblock(false, true, false, 11.0);
    assert_eq!(
        tick,
        SponsorTick {
            set_muted: Some(true),
            seek_to: None,
            osd: Some("Sponsor muted"),
        }
    );
    assert_eq!(state.sponsor_muted, Some(0));

    // While staying inside, no repeated mute/OSD.
    assert_eq!(
        state.tick_sponsorblock(false, true, true, 19.95),
        SponsorTick::default()
    );

    // Leaving segment unmutes mpv automatically.
    assert_eq!(
        state.tick_sponsorblock(false, true, true, 20.0),
        SponsorTick {
            set_muted: Some(false),
            seek_to: None,
            osd: None,
        }
    );
    assert_eq!(state.sponsor_muted, None);

    // If already muted before entering segment 1, SponsorBlock leaves mute untouched
    // on entry and on exit.
    assert_eq!(
        state.tick_sponsorblock(false, true, true, 32.0),
        SponsorTick::default()
    );
    assert_eq!(state.sponsor_muted, None);
    assert_eq!(
        state.tick_sponsorblock(false, true, true, 41.0),
        SponsorTick::default()
    );
}

#[test]
fn sponsorblock_manual_unmute_overrides_stale_status_and_all_overlapping_mutes() {
    let mut state = State {
        segments: vec![
            Segment {
                category: "sponsor".into(),
                start: 10.0,
                end: 20.0,
                action: SegmentAction::Mute,
            },
            Segment {
                category: "selfpromo".into(),
                start: 15.0,
                end: 25.0,
                action: SegmentAction::Mute,
            },
        ],
        ..Default::default()
    };
    state.settings.sponsorblock = true;
    assert_eq!(
        state.tick_sponsorblock(false, true, false, 16.0).set_muted,
        Some(true)
    );
    // The toggle and volume action both use this decision before writing to mpv.
    assert!(state.prepare_manual_unmute(16.0, false));
    assert_eq!(
        state.tick_sponsorblock(false, true, false, 17.0),
        SponsorTick::default()
    );
    assert_eq!(
        state.tick_sponsorblock(false, true, false, 21.0),
        SponsorTick::default()
    );
}

#[test]
fn sponsorblock_disabling_while_paused_restores_audio() {
    let mut state = State {
        segments: vec![Segment {
            category: "sponsor".into(),
            start: 10.0,
            end: 20.0,
            action: SegmentAction::Mute,
        }],
        ..Default::default()
    };
    state.settings.sponsorblock = true;

    assert_eq!(
        state.tick_sponsorblock(false, true, false, 12.0).set_muted,
        Some(true)
    );
    state.settings.sponsorblock = false;
    assert_eq!(
        state.tick_sponsorblock(true, true, true, 12.5),
        SponsorTick {
            set_muted: Some(false),
            seek_to: None,
            osd: None,
        }
    );
}

#[test]
fn every_category_has_distinct_skipped_and_muted_osd_text() {
    for cat in SponsorCategory::ALL {
        assert_eq!(skipped_osd(cat.as_str()), cat.skipped_osd());
        assert_eq!(muted_osd(cat.as_str()), cat.muted_osd());
        assert!(cat.skipped_osd().ends_with(" skipped"));
        assert!(cat.muted_osd().ends_with(" muted"));
    }
    assert_eq!(skipped_osd("unknown"), "Segment skipped");
    assert_eq!(muted_osd("unknown"), "Segment muted");
}
