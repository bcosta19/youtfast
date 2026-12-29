use super::*;

fn video(id: &str, channel: &str) -> Video {
    let mut video = Video::from_id(id.to_owned());
    video.channel_id = Some(channel.to_owned());
    video
}

fn watched(id: &str, channel: &str, position: f64) -> Watched {
    let mut watched_video = video(id, channel);
    watched_video.duration = Some(100.0);
    Watched {
        video: watched_video,
        at: 0,
        position,
        finished: false,
    }
}

#[test]
fn recent_and_finished_videos_seed_the_most() {
    let mut short = watched("s", "UCa", 0.0);
    short.video.short = true;
    let history = [
        watched("a", "UCa", 0.0),
        short,
        watched("b", "UCb", 10.0),
        watched("a", "UCa", 0.0),
        watched("c", "UCc", 0.0),
    ];
    let seeds = seeds(&history);
    let ids: Vec<&str> = seeds.iter().map(|seed| seed.id.as_str()).collect();
    assert_eq!(ids, ["a", "b", "c"]);
    // Barely watched counts less than finished, later as well.
    assert!(seeds[0].weight > seeds[1].weight);
    assert!(seeds[2].weight > seeds[1].weight);
}

#[test]
fn a_finished_video_seeds_more_than_one_almost_finished() {
    let mut finished = watched("a", "UCa", 0.0);
    finished.finished = true;
    let almost = watched("a", "UCa", 90.0);
    assert!(seeds(&[finished])[0].weight > seeds(&[almost])[0].weight);
}

#[test]
fn related_videos_rank_by_place_agreement_and_channel() {
    let taste = Taste {
        watched: HashSet::from(["seen".to_owned()]),
        channels: HashMap::from([("UCliked".to_owned(), 1.0)]),
        ..Taste::default()
    };
    let related = [
        (
            1.0,
            vec![
                video("seen", "UCx"),
                video("first", "UCx"),
                video("both", "UCy"),
                video("liked", "UCliked"),
            ],
        ),
        (1.0, vec![video("both", "UCy")]),
    ];
    let ranked: Vec<String> = rank(&related, &taste)
        .into_iter()
        .map(|video| video.id)
        .collect();
    // Listed twice beats first place; a liked channel beats its place.
    assert_eq!(ranked, ["both", "liked", "first"]);
}

#[test]
fn no_channel_takes_over_the_top() {
    let related = [(
        1.0,
        vec![
            video("a1", "UCa"),
            video("a2", "UCa"),
            video("a3", "UCa"),
            video("b1", "UCb"),
        ],
    )];
    let ranked: Vec<String> = rank(&related, &Taste::default())
        .into_iter()
        .map(|video| video.id)
        .collect();
    assert_eq!(ranked, ["a1", "a2", "b1", "a3"]);
    // Unknown channels are not one channel.
    let unknown = |id: &str| {
        let mut video = video(id, "");
        video.channel_id = None;
        video
    };
    let related = [(1.0, vec![unknown("x1"), unknown("x2"), unknown("x3")])];
    let ranked: Vec<String> = rank(&related, &Taste::default())
        .into_iter()
        .map(|video| video.id)
        .collect();
    assert_eq!(ranked, ["x1", "x2", "x3"]);
}

#[test]
fn duration_and_muted_title_filter_before_ranking() {
    let make = |id: &str, title: &str, duration| Video {
        title: title.into(),
        duration,
        ..video(id, "UCa")
    };
    let related = [(
        1.0,
        vec![
            make("muted", "ÁUDIO promocional", Some(600.0)),
            make("unknown", "Unknown", None),
            make("short", "Short", Some(239.0)),
            make("four", "Four", Some(240.0)),
            make("four-thirty", "Four thirty", Some(270.0)),
            make("twenty", "Twenty", Some(1200.0)),
            make("long", "Long", Some(1201.0)),
        ],
    )];
    let preferences = Recommendations {
        duration: RecommendationDuration::Medium,
        muted: " , áudio , ".into(),
        ..Recommendations::default()
    };
    let ids: Vec<_> = rank_with(&related, &Taste::default(), &preferences, 0)
        .into_iter()
        .map(|video| video.id)
        .collect();
    assert_eq!(ids, ["four", "four-thirty", "twenty"]);
    let short = Recommendations {
        duration: RecommendationDuration::Short,
        ..preferences
    };
    let ids: Vec<_> = rank_with(&related, &Taste::default(), &short, 0)
        .into_iter()
        .map(|video| video.id)
        .collect();
    assert_eq!(ids, ["short"]);
}

#[test]
fn topic_lanes_boost_presets_beyond_the_search_limit() {
    let mut preferences = Recommendations {
        topics: vec![
            RecommendationTopic::Computing,
            RecommendationTopic::Science,
            RecommendationTopic::Gaming,
            RecommendationTopic::Music,
        ],
        ..Recommendations::default()
    };
    let candidates = [vec![
        Video {
            title: "Unrelated".into(),
            ..video("unrelated", "UCa")
        },
        Video {
            title: "Ancient civilization".into(),
            ..video("history", "UCb")
        },
    ]];
    let queries = preferences
        .topic_queries(false)
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let taste = Taste::default();
    assert_eq!(
        rank_combined(
            &[] as &[(f64, Vec<Video>)],
            &candidates,
            &taste,
            &preferences,
            0
        )[0]
        .id,
        "unrelated"
    );

    preferences.topics.push(RecommendationTopic::History);
    assert_eq!(preferences.topic_queries(false), queries);
    assert_eq!(
        rank_combined(
            &[] as &[(f64, Vec<Video>)],
            &candidates,
            &taste,
            &preferences,
            0
        )[0]
        .id,
        "history"
    );
}

#[test]
fn discovery_and_familiarity_choose_different_channels() {
    let related = [(
        1.0,
        vec![
            video("known", "UCa"),
            video("new1", "UCb"),
            video("new2", "UCb"),
        ],
    )];
    let taste = Taste {
        channels: HashMap::from([("UCa".into(), 1.0)]),
        ..Taste::default()
    };
    let mut preferences = Recommendations {
        channels: RecommendationChannels::Discover,
        ..Recommendations::default()
    };
    let ids: Vec<_> = rank_with(&related, &taste, &preferences, 0)
        .into_iter()
        .map(|video| video.id)
        .collect();
    assert_eq!(ids, ["new1", "known"]);
    preferences.channels = RecommendationChannels::Familiar;
    assert_eq!(rank_with(&related, &taste, &preferences, 0)[0].id, "known");
}

#[test]
fn interest_recency_and_low_view_bonuses_do_not_reward_missing_metadata() {
    let now = 30 * 86_400;
    let mut chosen = video("chosen", "UCb");
    chosen.channel = Some("Tudo sobre CIÊNCIA".into());
    chosen.published_at = Some(now - 86_400);
    chosen.views = Some(200);
    let related = [(1.0, vec![video("missing", "UCa"), chosen])];
    for preferences in [
        Recommendations {
            interests: "ciência".into(),
            ..Recommendations::default()
        },
        Recommendations {
            priority: RecommendationPriority::Recent,
            ..Recommendations::default()
        },
        Recommendations {
            priority: RecommendationPriority::FewerViews,
            ..Recommendations::default()
        },
    ] {
        assert_eq!(
            rank_with(&related, &Taste::default(), &preferences, now)[0].id,
            "chosen"
        );
    }
}

#[test]
fn subscriptions_count_fully_in_the_taste() {
    let history = [
        watched("a", "UCa", 0.0),
        watched("b", "UCa", 0.0),
        watched("c", "UCc", 0.0),
    ];
    let subscriptions = [Channel {
        id: "UCs".to_owned(),
        name: "S".to_owned(),
        avatar: None,
    }];
    let taste = taste(&history, &subscriptions);
    assert_eq!(taste.channels["UCa"], 1.0);
    assert_eq!(taste.channels["UCc"], 0.5);
    assert_eq!(taste.channels["UCs"], 1.0);
    assert!(taste.watched.contains("b"));
}

#[test]
fn hidden_videos_and_blocked_channels_are_excluded_from_seeds_and_rank() {
    let mut library = Library::default();
    let v_hidden = video("hidden00001", "UCok");
    let v_blocked = video("from_block1", "UCbad");
    let v_ok = video("ok000000001", "UCok");
    library.record_watch(v_ok.clone(), 1);
    library.record_watch(v_blocked.clone(), 2);
    library.record_watch(v_hidden.clone(), 3);
    library.hide_video("hidden00001".into());
    library.hide_video("unwatched01".into());
    library.block_channel(Channel {
        id: "UCbad".into(),
        name: "Bad Channel".into(),
        avatar: None,
    });

    let seeds = seeds_for_library(&library);
    let seed_ids: Vec<&str> = seeds.iter().map(|seed| seed.id.as_str()).collect();
    assert_eq!(seed_ids, ["ok000000001"]);

    let taste = taste_for_library(&library);
    assert!(!taste.channels.contains_key("UCbad"));
    let related = [(
        1.0,
        vec![
            video("hidden00001", "UCok"),
            video("unwatched01", "UCok"),
            video("from_block1", "UCbad"),
            video("other_bad01", "UCbad"),
            video("fresh_good1", "UCgood"),
        ],
    )];
    let ranked: Vec<String> = rank(&related, &taste)
        .into_iter()
        .map(|video| video.id)
        .collect();
    assert_eq!(ranked, ["fresh_good1"]);
}

#[test]
fn excluded_watches_do_not_take_affinity_slots_or_change_weights() {
    let mut library = Library::default();
    let blocked = Channel {
        id: "UCblocked".into(),
        name: "Blocked".into(),
        avatar: None,
    };
    library.push_subscription(blocked.clone());
    assert!(library.block_channel(blocked));
    assert!(library.hide_video("hidden-watch".into()));
    let mut history = vec![watched("hidden-watch", "UCside", 0.0)];
    history
        .extend((0..AFFINITY_WATCHES).map(|i| watched(&format!("blocked-{i}"), "UCblocked", 0.0)));
    history.extend([
        watched("first", "UCgood", 0.0),
        watched("second", "UCgood", 0.0),
        watched("third", "UCside", 0.0),
    ]);
    library.set_history(history);

    let taste = taste_for_library(&library);
    assert_eq!(taste.channels.len(), 2);
    assert_eq!(taste.channels["UCgood"], 1.0);
    assert_eq!(taste.channels["UCside"], 0.5);
    assert!(taste.watched.contains("hidden-watch"));
    assert!(taste.watched.contains("blocked-0"));
}

#[test]
fn preset_topics_interleave_with_history_without_duplicates() {
    let history = [
        (
            1.0,
            vec![
                video("clash1", "UCclash"),
                video("clash2", "UCclash"),
                video("overlap", "UCtech"),
            ],
        ),
        (0.9, vec![video("clash1", "UCclash")]),
        (0.8, vec![video("clash1", "UCclash")]),
    ];
    let topics = [vec![
        video("tech1", "UCtech1"),
        video("overlap", "UCtech"),
        video("tech2", "UCtech2"),
    ]];
    let preferences = Recommendations {
        topics: vec![RecommendationTopic::Computing],
        ..Recommendations::default()
    };
    let ids: Vec<String> = rank_combined(&history, &topics, &Taste::default(), &preferences, 0)
        .into_iter()
        .map(|video| video.id)
        .collect();
    // Topic and history alternate cleanly and duplicate video IDs appear once.
    assert_eq!(ids, ["tech1", "clash1", "overlap", "clash2", "tech2"]);
}

#[test]
fn discover_penalizes_multi_seed_familiar_channels() {
    let history = [
        (1.0, vec![video("fam", "UCfam"), video("fresh", "UCnew")]),
        (0.9, vec![video("fam", "UCfam")]),
        (0.8, vec![video("fam", "UCfam")]),
    ];
    let taste = Taste {
        channels: HashMap::from([("UCfam".into(), 1.0)]),
        ..Taste::default()
    };
    let preferences = Recommendations {
        channels: RecommendationChannels::Discover,
        ..Recommendations::default()
    };
    let ids: Vec<String> = rank_with(&history, &taste, &preferences, 0)
        .into_iter()
        .map(|video| video.id)
        .collect();
    assert_eq!(ids, ["fresh", "fam"]);
}

#[test]
fn short_preset_keywords_require_word_boundaries() {
    let mut false_positive = video("daily", "UCa");
    false_positive.title = "Daily main rain train".into();
    let mut real_ai = video("real_ai", "UCb");
    real_ai.title = "Building local AI agents".into();
    let history = [(1.0, vec![false_positive, real_ai])];
    let preferences = Recommendations {
        topics: vec![RecommendationTopic::Computing],
        ..Recommendations::default()
    };
    assert_eq!(
        rank_with(&history, &Taste::default(), &preferences, 0)[0].id,
        "real_ai"
    );
}

#[test]
fn fewer_views_and_recent_overcome_multi_seed_bias() {
    let now = 365 * 86_400;
    let mut viral_old = video("viral_old", "UCa");
    viral_old.views = Some(8_000_000);
    viral_old.published_at = Some(now - 300 * 86_400);
    let mut small_recent = video("small_recent", "UCb");
    small_recent.views = Some(5_000);
    small_recent.published_at = Some(now - 2 * 86_400);
    let history = [
        (1.0, vec![viral_old.clone(), small_recent]),
        (0.9, vec![viral_old.clone()]),
        (0.8, vec![viral_old]),
    ];
    for priority in [
        RecommendationPriority::Recent,
        RecommendationPriority::FewerViews,
    ] {
        let preferences = Recommendations {
            priority,
            ..Recommendations::default()
        };
        assert_eq!(
            rank_with(&history, &Taste::default(), &preferences, now)[0].id,
            "small_recent",
            "priority {priority:?} should promote small_recent over multi-seed viral_old"
        );
    }
}

#[test]
fn interleave_enforces_per_channel_limit_in_balanced_and_familiar() {
    let history = [(
        1.0,
        vec![
            video("h1", "UCsame"),
            video("h2", "UCsame"),
            video("h_other", "UCother"),
        ],
    )];
    let topics = [
        vec![video("t1", "UCsame"), video("t2", "UCsame")],
        vec![video("t3", "UCsame"), video("t_other", "UCtopic")],
    ];
    for channels in [
        RecommendationChannels::Balanced,
        RecommendationChannels::Familiar,
    ] {
        let preferences = Recommendations {
            channels,
            ..Recommendations::default()
        };
        let ranked = rank_combined(&history, &topics, &Taste::default(), &preferences, 0);
        let top_same = ranked
            .iter()
            .take(4)
            .filter(|v| v.channel_id.as_deref() == Some("UCsame"))
            .count();
        assert_eq!(
            top_same, PER_CHANNEL,
            "channel cap violated in {channels:?}: {ranked:?}"
        );
    }
}

#[test]
fn rank_topics_boosts_custom_interests_and_handles_empty_buckets() {
    let mut generic = video("generic", "UCa");
    generic.title = "General programming news".into();
    let mut rust_video = video("rust_vid", "UCb");
    rust_video.title = "Writing fast Rust code".into();
    let history = [(1.0, vec![video("hist1", "UCh1"), video("hist2", "UCh2")])];
    // Second topic bucket is empty, so active_topics == 1 (1:1 interleave).
    let topics = [vec![generic, rust_video], Vec::new()];
    let preferences = Recommendations {
        interests: "rust".into(),
        ..Recommendations::default()
    };
    let ids: Vec<String> = rank_combined(&history, &topics, &Taste::default(), &preferences, 0)
        .into_iter()
        .map(|v| v.id)
        .collect();
    assert_eq!(ids, ["rust_vid", "hist1", "generic", "hist2"]);
}

#[test]
fn discover_interleave_keeps_unknown_channels_and_dedups_known_ones() {
    let mut no_ch_1 = video("anon1", "");
    no_ch_1.channel_id = None;
    let mut no_ch_2 = video("anon2", "");
    no_ch_2.channel_id = None;
    let history = [(1.0, vec![video("h_dup", "UCx"), no_ch_2])];
    let topics = [vec![video("t_dup", "UCx"), no_ch_1]];
    let preferences = Recommendations {
        channels: RecommendationChannels::Discover,
        ..Recommendations::default()
    };
    let ids: Vec<String> = rank_combined(&history, &topics, &Taste::default(), &preferences, 0)
        .into_iter()
        .map(|v| v.id)
        .collect();
    // UCx appears only once across lanes, while ownerless videos remain distinct.
    assert_eq!(ids, ["t_dup", "anon2", "anon1"]);
}

#[test]
fn empty_history_with_multiple_topics_spreads_across_topics() {
    let topics = [
        vec![video("a1", "UCa"), video("a2", "UCa2")],
        vec![video("b1", "UCb"), video("b2", "UCb2")],
    ];
    let ids: Vec<String> = rank_combined(
        &[] as &[(f64, Vec<Video>)],
        &topics,
        &Taste::default(),
        &Recommendations::default(),
        0,
    )
    .into_iter()
    .map(|v| v.id)
    .collect();
    assert_eq!(ids, ["a1", "b1", "a2", "b2"]);
}
