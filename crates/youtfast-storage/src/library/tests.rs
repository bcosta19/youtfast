use super::*;

#[test]
fn removing_one_history_entry_removes_its_resume_without_changing_the_others() {
    let mut library = Library::default();
    library.record_watch(Video::from_id("aaaaaaaaaaa".into()), 1);
    library.set_position("aaaaaaaaaaa", 45.0, 300.0);
    library.record_watch(Video::from_id("bbbbbbbbbbb".into()), 2);
    library.set_position("bbbbbbbbbbb", 90.0, 300.0);
    assert!(library.remove_history("aaaaaaaaaaa"));
    assert!(!library.watched("aaaaaaaaaaa"));
    assert_eq!(library.resume_position("aaaaaaaaaaa"), None);
    assert!(library.watched("bbbbbbbbbbb"));
    assert_eq!(library.resume_position("bbbbbbbbbbb"), Some(90.0));
    assert!(!library.remove_history("aaaaaaaaaaa"));
    assert_eq!(library.history().len(), 1);
}

#[test]
fn local_history_search_matches_title_or_channel_without_changing_watch_order() {
    let mut library = Library::default();
    let mut first = Video::from_id("aaaaaaaaaaa".into());
    first.title = "Introdução ao Rust".into();
    first.channel = Some("Escola de programação".into());
    let mut second = Video::from_id("bbbbbbbbbbb".into());
    second.title = "Astronomia".into();
    second.channel = Some("Ciência".into());
    library.record_watch(first, 1);
    library.record_watch(second, 2);
    assert_eq!(
        library.history_matching(" RUST ").next().unwrap().video.id,
        "aaaaaaaaaaa"
    );
    assert_eq!(
        library.history_matching("CIÊNCIA").next().unwrap().video.id,
        "bbbbbbbbbbb"
    );
    assert_eq!(library.history_matching("não existe").count(), 0);
    assert_eq!(
        library
            .history_matching(" ")
            .map(|row| row.video.id.as_str())
            .collect::<Vec<_>>(),
        ["bbbbbbbbbbb", "aaaaaaaaaaa"]
    );
}

#[test]
fn a_large_import_deduplicates_keeps_recent_history_and_preserves_resume_positions() {
    let mut library = Library::default();
    library.push_history(Watched {
        video: Video::from_id("00000019999".into()),
        at: 19_999,
        position: 42.0,
        finished: false,
    });
    let history = (0..20_000)
        .flat_map(|index| {
            let watched = ImportedWatch {
                video: Video::from_id(format!("{index:011}")),
                at: index,
                position: None,
            };
            [watched.clone(), watched]
        })
        .collect();
    let channel = Channel {
        id: "UC_x5XG1OV2P6uZZ5FSM9Ttw".into(),
        name: "Synthetic".into(),
        avatar: None,
    };
    assert_eq!(
        library.merge(Import {
            subscriptions: vec![channel.clone(), channel],
            history,
            playlists: Vec::new(),
            ..Import::default()
        }),
        (1, HISTORY_LIMIT - 1)
    );
    assert_eq!(library.history().len(), HISTORY_LIMIT);
    assert_eq!(library.history()[0].at, 19_999);
    assert_eq!(library.history()[0].position, 42.0);
    assert_eq!(library.history().last().unwrap().at, 19_000);
    assert!(library.watched("00000019999"));
    assert!(!library.watched("00000000000"));
}

#[test]
fn import_counts_only_new_rows_that_stay_in_a_full_history() {
    let mut library = Library::default();
    library.set_history(
        (0..HISTORY_LIMIT)
            .map(|index| Watched {
                video: video(&format!("{index:011}")),
                at: index as i64,
                position: 0.0,
                finished: false,
            })
            .collect(),
    );
    let old = ImportedWatch {
        video: video("older000001"),
        at: -1,
        position: None,
    };
    assert_eq!(
        library.merge(Import {
            history: vec![old.clone()],
            ..Import::default()
        }),
        (0, 0)
    );
    let recent = ImportedWatch {
        video: video("newer000001"),
        at: HISTORY_LIMIT as i64,
        position: None,
    };
    assert_eq!(
        library.merge(Import {
            history: vec![old, recent],
            ..Import::default()
        }),
        (0, 1)
    );
    assert_eq!(library.history.len(), HISTORY_LIMIT);
    assert!(library.watched("newer000001"));
    assert!(!library.watched("older000001"));
}

pub(super) fn video(id: &str) -> Video {
    Video {
        title: format!("Video {id}"),
        ..Video::from_id(id.to_owned())
    }
}

pub(super) fn channel(id: &str, name: &str) -> Channel {
    Channel {
        id: id.to_owned(),
        name: name.to_owned(),
        avatar: None,
    }
}

#[test]
fn subscriptions_toggle_and_stay_sorted() {
    let mut library = Library::default();
    assert!(library.toggle_subscription(channel("UC2", "beta")));
    assert!(library.toggle_subscription(channel("UC1", "Alpha")));
    let names: Vec<&str> = library
        .subscriptions()
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(names, ["Alpha", "beta"]);
    assert!(library.is_subscribed("UC1"));
    assert!(library.is_subscribed("UC2"));
    assert!(!library.toggle_subscription(channel("UC2", "beta")));
    assert!(!library.is_subscribed("UC2"));
}

#[test]
fn history_moves_to_top_and_keeps_position() {
    let mut library = Library::default();
    library.record_watch(video("aaaaaaaaaaa"), 1);
    library.set_position("aaaaaaaaaaa", 120.0, 600.0);
    library.record_watch(video("bbbbbbbbbbb"), 2);
    library.record_watch(video("aaaaaaaaaaa"), 3);
    assert_eq!(library.history().len(), 2);
    assert_eq!(library.history()[0].video.id, "aaaaaaaaaaa");
    assert_eq!(library.history()[0].at, 3);
    assert_eq!(library.resume_position("aaaaaaaaaaa"), Some(120.0));
}

#[test]
fn resume_skips_the_edges() {
    let mut library = Library::default();
    library.record_watch(video("aaaaaaaaaaa"), 1);
    library.set_position("aaaaaaaaaaa", 5.0, 600.0);
    assert_eq!(library.resume_position("aaaaaaaaaaa"), None);
    library.set_position("aaaaaaaaaaa", 590.0, 600.0);
    assert_eq!(library.resume_position("aaaaaaaaaaa"), None);
    assert_eq!(library.history()[0].position, 0.0);
    // A live stream has no duration; anything past the start resumes.
    library.set_position("aaaaaaaaaaa", 300.0, 0.0);
    assert_eq!(library.resume_position("aaaaaaaaaaa"), Some(300.0));
}

#[test]
fn a_single_account_file_migrates_to_named_accounts() {
    let dir = std::env::var("CARGO_TARGET_TMPDIR")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../../target").to_owned());
    std::fs::create_dir_all(&dir).unwrap();
    let path = Path::new(&dir).join(format!(
        "library-migrate-{}.json",
        youtfast_core::util::now()
    ));
    std::fs::write(
        &path,
        r#"{"subscriptions":[],"history":[],"watch_later":[],"account":{"Browser":"chromium"}}"#,
    )
    .unwrap();
    let library = Library::load(&path).unwrap();
    assert_eq!(
        library.accounts,
        vec![Account {
            id: 1,
            name: "My account".to_owned(),
            source: AccountSource::Browser("chromium".into()),
        }]
    );
    assert_eq!(library.active_account, Some(1));
    // And saving writes accounts, never the old field again.
    library.save(&path).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains(r#""accounts""#));
    assert!(!text.contains(r#""account":{"#));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn account_names_are_unique() {
    let mut library = Library::default();
    assert!(!library.account_name_taken("one"));
    library.accounts.push(Account {
        id: 1,
        name: "one".to_owned(),
        source: AccountSource::File,
    });
    assert!(library.account_name_taken("one"));
}

#[test]
fn watch_later_toggles() {
    let mut library = Library::default();
    assert!(library.toggle_watch_later(video("aaaaaaaaaaa")));
    assert!(library.in_watch_later("aaaaaaaaaaa"));
    assert!(!library.toggle_watch_later(video("aaaaaaaaaaa")));
    assert!(!library.in_watch_later("aaaaaaaaaaa"));
    assert!(library.watch_later().is_empty());
}

#[test]
fn merging_a_takeout_skips_what_is_known() {
    let mut library = Library::default();
    library.toggle_subscription(channel("UC1", "Alpha"));
    library.record_watch(video("aaaaaaaaaaa"), 10);
    let import = Import {
        subscriptions: Vec::from([channel("UC1", "Alpha"), channel("UC2", "Beta")]),
        history: vec![
            ImportedWatch {
                video: video("aaaaaaaaaaa"),
                at: 5,
                position: None,
            },
            ImportedWatch {
                video: video("bbbbbbbbbbb"),
                at: 20,
                position: None,
            },
        ],
        playlists: Vec::new(),
        ..Import::default()
    };
    assert_eq!(library.merge(import), (1, 1));
    assert_eq!(library.subscriptions().len(), 2);
    assert!(library.is_subscribed("UC2"));
    let order: Vec<&str> = library
        .history()
        .iter()
        .map(|w| w.video.id.as_str())
        .collect();
    assert_eq!(order, ["bbbbbbbbbbb", "aaaaaaaaaaa"]);
    assert_eq!(library.history()[1].at, 10);
}

#[test]
fn watched_follows_the_history_through_every_change() {
    let mut library = Library::default();
    assert!(!library.watched("aaaaaaaaaaa"));
    library.record_watch(video("aaaaaaaaaaa"), 1);
    assert!(library.watched("aaaaaaaaaaa"));
    // A Takeout merge and a reload see it too.
    library.merge(Import {
        subscriptions: Vec::new(),
        history: vec![ImportedWatch {
            video: video("bbbbbbbbbbb"),
            at: 2,
            position: Some(30.0),
        }],
        playlists: Vec::new(),
        ..Import::default()
    });
    assert!(library.watched("bbbbbbbbbbb"));
    assert_eq!(library.resume_position("bbbbbbbbbbb"), Some(30.0));
    let json = serde_json::to_string(&library).unwrap();
    let mut read: Library = serde_json::from_str(&json).unwrap();
    read.reindex_watched();
    assert!(read.watched("aaaaaaaaaaa"));
    assert!(read.watched("bbbbbbbbbbb"));
    assert!(!read.watched("ccccccccccc"));
    // Clearing leaves nothing watched.
    library.clear_history();
    assert!(!library.watched("aaaaaaaaaaa"));
    assert!(!library.watched("bbbbbbbbbbb"));
}

#[test]
fn round_trips_and_reads_older_files() {
    let mut library = Library::default();
    library.toggle_subscription(channel("UC1", "Alpha"));
    library.accounts.push(Account {
        id: 1,
        name: "My account".to_owned(),
        source: AccountSource::Browser("chromium".into()),
    });
    library.active_account = Some(1);
    let json = serde_json::to_string(&library).unwrap();
    let read: Library = serde_json::from_str(&json).unwrap();
    assert_eq!(read.subscriptions, library.subscriptions);
    assert_eq!(read.accounts, library.accounts);
    assert_eq!(read.active_account, library.active_account);
    // Fields added later default when an older file lacks them.
    let old: Library = serde_json::from_str(
        r#"{"history": [{"video": {"id": "aaaaaaaaaaa", "title": "Old"}, "at": 1}]}"#,
    )
    .unwrap();
    assert_eq!(old.history[0].position, 0.0);
    assert!(!old.history[0].finished);
    assert!(old.subscriptions.is_empty());
}

#[test]
fn resume_positions_follow_the_index_and_the_stamp_follows_the_rows() {
    let mut library = Library::default();
    let stamp = library.history_stamp();
    library.record_watch(video("aaaaaaaaaaa"), 1);
    assert_ne!(library.history_stamp(), stamp);
    let stamp = library.history_stamp();
    library.set_position("aaaaaaaaaaa", 10.0, 600.0);
    assert_eq!(library.watch_progress("aaaaaaaaaaa"), Some(10.0));
    assert_eq!(library.resume_position("aaaaaaaaaaa"), None);
    library.set_position("aaaaaaaaaaa", 100.0, 600.0);
    assert_eq!(library.watch_progress("aaaaaaaaaaa"), Some(100.0));
    assert_eq!(library.resume_position("aaaaaaaaaaa"), Some(100.0));
    assert!(!library.watched_entry("aaaaaaaaaaa").unwrap().finished);
    library.mark_finished("aaaaaaaaaaa");
    assert_eq!(library.watch_progress("aaaaaaaaaaa"), None);
    assert_eq!(library.resume_position("aaaaaaaaaaa"), None);
    assert!(library.watched_entry("aaaaaaaaaaa").unwrap().finished);
    assert!(library.watched("aaaaaaaaaaa"));
    // A position is not a row: views keep what they cached.
    assert_eq!(library.history_stamp(), stamp);
    library.set_position("aaaaaaaaaaa", 100.0, 600.0);
    assert!(!library.watched_entry("aaaaaaaaaaa").unwrap().finished);
    library.remove_history("aaaaaaaaaaa");
    assert_eq!(library.resume_position("aaaaaaaaaaa"), None);
    assert!(!library.watched("aaaaaaaaaaa"));
    assert_ne!(library.history_stamp(), stamp);
}

#[test]
fn removing_middle_history_entry_keeps_remaining_indices_valid() {
    let mut library = Library::default();
    library.record_watch(video("aaaaaaaaaaa"), 1);
    library.record_watch(video("bbbbbbbbbbb"), 2);
    library.record_watch(video("ccccccccccc"), 3);
    assert!(library.remove_history("bbbbbbbbbbb"));
    assert_eq!(library.watched_entry("aaaaaaaaaaa").unwrap().at, 1);
    assert_eq!(library.watched_entry("ccccccccccc").unwrap().at, 3);
    library.set_position("aaaaaaaaaaa", 75.0, 300.0);
    library.mark_finished("ccccccccccc");
    assert_eq!(library.resume_position("aaaaaaaaaaa"), Some(75.0));
    assert_eq!(library.resume_position("ccccccccccc"), None);
    assert!(library.watched_entry("ccccccccccc").unwrap().finished);
}

#[test]
fn merging_watch_later_preserves_existing_deduplicates_and_respects_limit() {
    let mut library = Library::default();
    library.toggle_watch_later(video("existing001"));
    let import = Import {
        watch_later: (0..crate::backup::WATCH_LATER_LIMIT + 5)
            .map(|i| {
                if i == 0 {
                    video("existing001")
                } else {
                    video(&format!("wl{i:09}"))
                }
            })
            .collect(),
        ..Import::default()
    };
    let (subs, hist, watch_later) = library.merge_with_watch_later(import);
    assert_eq!((subs, hist), (0, 0));
    assert_eq!(watch_later, crate::backup::WATCH_LATER_LIMIT - 1);
    assert_eq!(
        library.watch_later().len(),
        crate::backup::WATCH_LATER_LIMIT
    );
    assert_eq!(library.watch_later()[0].id, "existing001");
    assert_eq!(library.watch_later()[1].id, "wl000000001");
    assert!(library.in_watch_later("wl000000001"));
}

#[test]
fn hidden_videos_and_blocked_channels_deduplicate_stay_bounded_and_round_trip() {
    let mut library = Library::default();
    assert!(!library.hide_video(String::new()));
    assert!(!library.clear_hidden_videos());
    assert!(!library.block_channel(channel("", "Empty")));
    assert!(!library.unblock_channel("UCmissing"));

    for i in 0..(HIDDEN_VIDEOS_LIMIT + 5) {
        assert!(library.hide_video(format!("vid{i:08}")));
    }
    assert!(!library.hide_video("vid00000010".into()));
    assert_eq!(library.hidden_videos.len(), HIDDEN_VIDEOS_LIMIT);
    // Oldest 5 (0..5) were dropped.
    for i in 0..5 {
        assert!(!library.is_video_hidden(&format!("vid{i:08}")));
    }
    assert!(library.is_video_hidden("vid00000005"));

    for i in 0..(BLOCKED_CHANNELS_LIMIT + 3) {
        assert!(library.block_channel(channel(&format!("UC_{i}"), &format!("Channel {i}"))));
    }
    assert!(!library.block_channel(channel("UC_10", "Channel 10")));
    assert_eq!(library.blocked_channels.len(), BLOCKED_CHANNELS_LIMIT);
    for i in 0..3 {
        assert!(!library.is_channel_blocked(&format!("UC_{i}")));
    }
    assert!(library.is_channel_blocked("UC_3"));

    let mut v_from_blocked = video("fresh000001");
    v_from_blocked.channel_id = Some("UC_3".into());
    assert!(library.is_hidden(&v_from_blocked));
    let v_hidden = video("vid00000005");
    assert!(library.is_hidden(&v_hidden));
    let mut v_clean = video("clean000001");
    v_clean.channel_id = Some("UC_clean".into());
    assert!(!library.is_hidden(&v_clean));

    // Round-trip through JSON keeps indexes synced.
    let json = serde_json::to_string(&library).unwrap();
    let mut reloaded: Library = serde_json::from_str(&json).unwrap();
    assert!(reloaded.is_video_hidden("vid00000005"));
    assert!(reloaded.is_channel_blocked("UC_3"));
    assert!(reloaded.is_hidden(&v_from_blocked));
    assert!(reloaded.unblock_channel("UC_3"));
    assert!(!reloaded.is_channel_blocked("UC_3"));
    assert!(!reloaded.is_hidden(&v_from_blocked));
    assert!(reloaded.clear_hidden_videos());
    assert!(!reloaded.is_video_hidden("vid00000005"));

    // Older library.json without hidden_videos / blocked_channels loads cleanly.
    let old: Library = serde_json::from_str(r#"{"subscriptions":[]}"#).unwrap();
    assert!(old.hidden_videos.is_empty());
    assert!(old.blocked_channels.is_empty());
}

#[test]
fn load_normalizes_oversized_duplicate_filters_and_save_keeps_them_normalized() {
    let dir = std::env::var("CARGO_TARGET_TMPDIR")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../../target").to_owned());
    std::fs::create_dir_all(&dir).unwrap();
    let path = Path::new(&dir).join(format!("library-feed-filters-{}.json", std::process::id()));
    let hidden_videos: Vec<_> = (0..HIDDEN_VIDEOS_LIMIT + 3)
        .flat_map(|i| [format!("vid{i}"), format!("vid{i}")])
        .chain([String::new()])
        .collect();
    let blocked_channels: Vec<_> = (0..BLOCKED_CHANNELS_LIMIT + 3)
        .flat_map(|i| {
            let id = format!("UC_{i}");
            [channel(&id, "Older"), channel(&id, "Latest")]
        })
        .chain([channel("", "Empty")])
        .collect();
    let json = serde_json::json!({
        "hidden_videos": hidden_videos,
        "blocked_channels": blocked_channels,
    });
    std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();

    let library = Library::load(&path).unwrap();
    assert_eq!(library.hidden_videos().len(), HIDDEN_VIDEOS_LIMIT);
    assert_eq!(library.hidden_videos()[0], "vid3");
    assert_eq!(library.blocked_channels().len(), BLOCKED_CHANNELS_LIMIT);
    assert_eq!(library.blocked_channels()[0], channel("UC_3", "Latest"));
    assert!(library.is_video_hidden("vid3"));
    assert!(library.is_channel_blocked("UC_3"));
    assert!(!library.is_video_hidden("vid2"));
    assert!(!library.is_channel_blocked("UC_2"));
    assert!(!library.is_video_hidden(""));
    assert!(!library.is_channel_blocked(""));

    library.save(&path).unwrap();
    let reloaded = Library::load(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(reloaded.hidden_videos(), library.hidden_videos());
    assert_eq!(reloaded.blocked_channels(), library.blocked_channels());
    assert!(reloaded.is_video_hidden("vid3"));
    assert!(reloaded.is_channel_blocked("UC_3"));
}

#[test]
fn account_id_reservations_survive_account_removal_failed_sign_in_and_reload() {
    let old = r#"{"accounts":[{"id":7,"name":"Fixture","source":"File"}]}"#;
    let mut library: Library = serde_json::from_str(old).unwrap();
    library.accounts.clear();
    assert_eq!(library.reserve_account_id(), Some(8));
    // The reservation exists on its own even when no credential was saved.
    let mut reloaded: Library =
        serde_json::from_value(serde_json::to_value(library).unwrap()).unwrap();
    assert!(reloaded.accounts.is_empty());
    assert_eq!(reloaded.reserve_account_id(), Some(9));
    let mut exhausted: Library =
        serde_json::from_value(serde_json::json!({"last_account_id": u32::MAX})).unwrap();
    assert_eq!(exhausted.reserve_account_id(), None);
}

#[test]
fn open_tabs_round_trip_and_normalize_without_sync_or_backup() {
    // Legacy files without `open_tabs` load cleanly and omit the field when empty.
    let legacy: Library = serde_json::from_str("{}").unwrap();
    assert!(legacy.open_tabs().is_empty());
    let serialized_empty = serde_json::to_value(&legacy).unwrap();
    assert!(serialized_empty.get("open_tabs").is_none());

    let mut tabs = vec![
        Video::from_id(String::new()),
        Video::from_id("first".into()),
        Video::from_id("second".into()),
        Video::from_id("first".into()),
    ];
    tabs.extend((0..OPEN_TABS_LIMIT + 5).map(|i| Video::from_id(format!("v{i}"))));

    let mut library = Library::default();
    assert!(library.set_open_tabs(tabs.clone()));
    assert!(!library.set_open_tabs(tabs));
    assert_eq!(library.open_tabs().len(), OPEN_TABS_LIMIT);
    assert_eq!(library.open_tabs()[0].id, "first");
    assert_eq!(library.open_tabs()[1].id, "second");

    // Round-trip through JSON keeps order and bounds.
    let raw = serde_json::to_string(&library).unwrap();
    let reloaded: Library = serde_json::from_str(&raw).unwrap();
    assert_eq!(reloaded.open_tabs(), library.open_tabs());

    // Backups omit `open_tabs`.
    let backup = crate::backup::to_json(&library).unwrap();
    assert!(!backup.contains("open_tabs"));
    assert!(!backup.contains("\"first\""));

    // Device sync snapshots omit `open_tabs`, and merging keeps local tabs intact.
    let snapshot = library.sync_snapshot(0);
    let snapshot_json = serde_json::to_string(&snapshot).unwrap();
    assert!(!snapshot_json.contains("open_tabs"));
    assert!(!snapshot_json.contains("\"first\""));

    let mut peer = Library::default();
    peer.set_open_tabs(vec![Video::from_id("peer-only".into())]);
    let peer_snapshot = peer.sync_snapshot(0);
    let _ = library.merge_sync(peer_snapshot);
    assert_eq!(library.open_tabs()[0].id, "first");
}
