use super::tests::video;
use super::*;

#[test]
fn device_playlists_crud_reorder_and_deduplication() {
    let mut library = Library::default();
    assert_eq!(library.create_playlist("   "), None);
    let first = library.create_playlist("  Rust Talks  ").unwrap();
    let second = library.create_playlist("Systems").unwrap();
    assert!(DevicePlaylist::is_local_id(&first));
    assert!(DevicePlaylist::is_local_id(&second));
    assert_ne!(first, second);
    assert!(!DevicePlaylist::is_local_id("PL123456"));
    assert_eq!(library.playlist(&first).unwrap().name, "Rust Talks");

    assert!(library.rename_playlist(&first, "  Rust Deep Dives  "));
    assert!(!library.rename_playlist(&first, "   "));
    assert!(!library.rename_playlist("local-999", "Missing"));
    assert_eq!(library.playlist(&first).unwrap().name, "Rust Deep Dives");

    let v1 = video("vid00000001");
    let v2 = video("vid00000002");
    let v3 = video("vid00000003");
    assert!(library.add_to_playlist(&first, v1.clone()));
    assert!(!library.add_to_playlist(&first, v1.clone())); // deduplicates
    assert!(library.add_to_playlist(&first, v2.clone()));
    assert!(library.set_in_playlist(&first, v3.clone(), true));
    assert!(library.in_playlist(&first, "vid00000001"));
    assert!(library.in_playlist(&first, "vid00000003"));

    assert!(library.move_playlist_video(&first, 2, 0));
    assert!(!library.move_playlist_video(&first, 0, 0));
    assert!(!library.move_playlist_video(&first, 9, 0));
    let order: Vec<&str> = library
        .playlist(&first)
        .unwrap()
        .videos
        .iter()
        .map(|v| v.id.as_str())
        .collect();
    assert_eq!(order, ["vid00000003", "vid00000001", "vid00000002"]);

    assert!(library.set_in_playlist(&first, v1, false));
    assert!(!library.in_playlist(&first, "vid00000001"));
    assert!(library.remove_from_playlist(&first, "vid00000003"));
    assert!(!library.remove_from_playlist(&first, "vid00000003"));
    assert_eq!(library.playlist(&first).unwrap().videos.len(), 1);

    assert!(library.delete_playlist(&first));
    assert!(!library.delete_playlist(&first));
    assert!(library.playlist(&first).is_none());
    // New IDs remain unique even after deleting an earlier playlist.
    let third = library.create_playlist("After delete").unwrap();
    assert_ne!(third, second);
}

#[test]
fn deleted_playlist_ids_are_not_reused_even_after_reload() {
    let mut library: Library =
        serde_json::from_str(r#"{"playlists":[{"id":"local-12","name":"Legacy"}]}"#).unwrap();
    let id = library.playlists().next().unwrap().id.clone();
    assert!(DevicePlaylist::is_sync_id(&id));
    assert!(library.delete_playlist(&id));
    let mut restored: Library =
        serde_json::from_slice(&serde_json::to_vec(&library).unwrap()).unwrap();
    assert_ne!(restored.create_playlist("After reload").unwrap(), id);
    assert!(restored.playlist(&id).is_none());
    assert!(restored.sync.deleted_playlists.contains_key(&id));
}

#[test]
fn independent_new_and_legacy_playlists_survive_first_sync() {
    let mut laptop: Library = serde_json::from_str(
        r#"{
        "playlists":[{"id":"local-1","name":"Laptop legacy"}],
        "sync":{"playlists_at":{"local-1":10},"deleted_playlists":{"local-2":20}}
    }"#,
    )
    .unwrap();
    let mut desktop: Library = serde_json::from_str(
        r#"{
        "playlists":[{"id":"local-1","name":"Desktop legacy"}],
        "playlist_high_water":18446744073709551615
    }"#,
    )
    .unwrap();
    let legacy = laptop.playlists().next().unwrap().id.clone();
    assert!(DevicePlaylist::is_sync_id(&legacy));
    assert_eq!(laptop.sync.playlists_at[&legacy], 10);
    assert!(laptop.sync.deleted_playlists.is_empty());
    let persisted: Library =
        serde_json::from_str(&serde_json::to_string(&laptop).unwrap()).unwrap();
    assert!(persisted.playlist(&legacy).is_some());
    let laptop_new = laptop.create_playlist("Laptop new").unwrap();
    let desktop_new = desktop.create_playlist("Desktop new").unwrap();
    laptop.add_to_playlist(&laptop_new, video("aaaaaaaaaaa"));
    desktop.add_to_playlist(&desktop_new, video("bbbbbbbbbbb"));
    laptop.merge_sync(desktop.sync_snapshot(38452));
    desktop.merge_sync(laptop.sync_snapshot(38452));
    for peer in [&laptop, &desktop] {
        assert_eq!(peer.playlists().count(), 4);
        assert!(peer.in_playlist(&laptop_new, "aaaaaaaaaaa"));
        assert!(peer.in_playlist(&desktop_new, "bbbbbbbbbbb"));
    }
}

#[test]
fn device_playlists_enforce_bounds_and_sanitize_on_load() {
    let mut library = Library::default();
    for i in 0..PLAYLISTS_LIMIT {
        assert!(
            library.create_playlist(&format!("Playlist {i}")).is_some(),
            "playlist {i} should fit"
        );
    }
    assert!(!library.can_create_playlist());
    assert_eq!(library.playlists.len(), PLAYLISTS_LIMIT);
    assert_eq!(library.create_playlist("Overflow"), None);

    let first_id = library.playlists[0].id.clone();
    for i in 0..PLAYLIST_VIDEOS_LIMIT {
        assert!(library.add_to_playlist(&first_id, video(&format!("{i:011}"))));
    }
    assert_eq!(
        library.playlist(&first_id).unwrap().videos.len(),
        PLAYLIST_VIDEOS_LIMIT
    );
    assert!(!library.add_to_playlist(&first_id, video("overflowvid")));
    assert!(library.playlist(&first_id).unwrap().is_full());
    assert!(library.remove_from_playlist(&first_id, "00000000000"));
    assert!(!library.playlist(&first_id).unwrap().is_full());

    // Legacy library JSON without `playlists` loads cleanly.
    let legacy: Library =
        serde_json::from_str(r#"{"subscriptions":[],"history":[],"watch_later":[]}"#).unwrap();
    assert!(legacy.playlists.is_empty());

    // Oversized or invalid playlists on disk are sanitized and clamped on load.
    let dir = std::env::var("CARGO_TARGET_TMPDIR")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../../target").to_owned());
    std::fs::create_dir_all(&dir).unwrap();
    let path = Path::new(&dir).join(format!(
        "library-playlists-sanitize-{}.json",
        youtfast_core::util::now()
    ));
    let mut raw_playlists = vec![
        DevicePlaylist::new(
            "PL_not_local".into(),
            "Invalid prefix".into(),
            vec![video("aaaaaaaaaaa")],
        ),
        DevicePlaylist::new(
            "local-".into(),
            "Empty suffix".into(),
            vec![video("aaaaaaaaaaa")],
        ),
        DevicePlaylist::new("local-1".into(), "   ".into(), vec![video("aaaaaaaaaaa")]),
    ];
    let mut oversized_videos: Vec<Video> = (0..PLAYLIST_VIDEOS_LIMIT + 10)
        .map(|i| video(&format!("v{i:010}")))
        .collect();
    oversized_videos.insert(1, oversized_videos[0].clone()); // duplicate
    oversized_videos.insert(2, Video::from_id(String::new())); // empty id
    raw_playlists.push(DevicePlaylist::new(
        "local-1".into(),
        "  Valid Kept  ".into(),
        oversized_videos,
    ));
    raw_playlists.push(DevicePlaylist::new(
        "local-1".into(),
        "Duplicate ID".into(),
        vec![video("bbbbbbbbbbb")],
    ));
    for i in 2..(PLAYLISTS_LIMIT + 5) {
        raw_playlists.push(DevicePlaylist::new(
            format!("local-{i}"),
            format!("List {i}"),
            Vec::new(),
        ));
    }
    let disk_lib = Library {
        playlists: Arc::new(raw_playlists.into_iter().map(Arc::new).collect()),
        ..Library::default()
    };
    disk_lib.save(&path).unwrap();
    let loaded = Library::load(&path).unwrap();
    assert_eq!(loaded.playlists.len(), PLAYLISTS_LIMIT);
    assert!(DevicePlaylist::is_sync_id(&loaded.playlists[0].id));
    assert_eq!(loaded.playlists[0].name, "Valid Kept");
    assert_eq!(loaded.playlists[0].videos.len(), PLAYLIST_VIDEOS_LIMIT);
    let loaded_again = Library::load(&path).unwrap();
    assert_eq!(loaded_again.playlists[0].id, loaded.playlists[0].id);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn playback_snapshots_share_unchanged_device_playlists() {
    let mut library = Library::default();
    let first = library.create_playlist("First").unwrap();
    let second = library.create_playlist("Second").unwrap();
    let mut saved = video("aaaaaaaaaaa");
    library.add_to_playlist(&first, saved.clone());
    library.add_to_playlist(&second, video("bbbbbbbbbbb"));
    library.record_watch(saved.clone(), 1);

    let snapshot = library.clone();
    assert!(Arc::ptr_eq(&snapshot.subscriptions, &library.subscriptions));
    assert!(Arc::ptr_eq(&snapshot.history, &library.history));
    assert!(Arc::ptr_eq(&snapshot.watch_later, &library.watch_later));
    assert!(Arc::ptr_eq(&snapshot.watched_ids, &library.watched_ids));
    assert!(Arc::ptr_eq(&snapshot.sync, &library.sync));
    library.set_position(&saved.id, 10.0, 100.0);
    library.update_video(&saved);
    assert!(Arc::ptr_eq(&snapshot.playlists, &library.playlists));
    assert!(!Arc::ptr_eq(&snapshot.history, &library.history));

    saved.title = "Updated title".into();
    library.update_video(&saved);
    assert!(!Arc::ptr_eq(&snapshot.playlists, &library.playlists));
    assert!(!std::ptr::eq(
        snapshot.playlist(&first).unwrap(),
        library.playlist(&first).unwrap(),
    ));
    assert!(std::ptr::eq(
        snapshot.playlist(&second).unwrap(),
        library.playlist(&second).unwrap(),
    ));
    assert_ne!(snapshot.playlist(&first).unwrap().videos[0], saved);
    assert_eq!(library.playlist(&first).unwrap().videos[0], saved);
    assert!(library.in_any_playlist(&saved.id));
    assert!(!library.in_any_playlist("missing0000"));
}

#[test]
fn merging_import_combines_device_playlists() {
    let mut library = Library::default();
    let id = library.create_playlist("Local").unwrap();
    library.add_to_playlist(&id, video("aaaaaaaaaaa"));
    library.merge(Import {
        subscriptions: Vec::new(),
        history: Vec::new(),
        watch_later: Vec::new(),
        playlists: vec![
            DevicePlaylist::new(
                id.clone(),
                "Local".into(),
                vec![video("aaaaaaaaaaa"), video("bbbbbbbbbbb")],
            ),
            DevicePlaylist::new(
                "local-2".into(),
                "Imported".into(),
                vec![video("ccccccccccc")],
            ),
            DevicePlaylist::new(
                "PLyoutube".into(),
                "Ignored".into(),
                vec![video("ddddddddddd")],
            ),
        ],
    });
    assert_eq!(library.playlists.len(), 2);
    assert_eq!(library.playlist(&id).unwrap().videos.len(), 2);
    let imported = library.playlists().find(|p| p.name == "Imported").unwrap();
    assert!(DevicePlaylist::is_sync_id(&imported.id));
    assert_eq!(imported.videos.len(), 1);
}
