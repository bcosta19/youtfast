use super::tests::{channel, video};
use super::*;

#[test]
fn device_sync_does_not_share_or_replace_account_id_reservations() {
    let mut peer = Library::default();
    assert_eq!(peer.reserve_account_id(), Some(1));
    assert_eq!(peer.reserve_account_id(), Some(2));
    let snapshot = peer.sync_snapshot(38452);
    let json = serde_json::to_value(&snapshot).unwrap();
    assert!(json.get("last_account_id").is_none());

    let mut local = Library::default();
    assert_eq!(local.reserve_account_id(), Some(1));
    local.merge_sync(snapshot);
    assert_eq!(local.reserve_account_id(), Some(2));
}

#[test]
fn sync_snapshot_strips_accounts_alerts_and_avatars() {
    let mut library = Library::default();
    let mut ch = channel("UC1", "Channel One");
    ch.avatar = Some("https://private.invalid/avatar.png".into());
    library.toggle_subscription(ch);
    let mut v = video("vid00000001");
    v.channel_avatar = Some("https://private.invalid/v-avatar.png".into());
    library.record_watch(v.clone(), 100);
    library.toggle_watch_later(v.clone());
    let pl = library.create_playlist("List").unwrap();
    library.add_to_playlist(&pl, v);
    library.accounts.push(Account {
        id: 1,
        name: "Secret".into(),
        source: AccountSource::Browser("firefox:secret".into()),
    });
    library.active_account = Some(1);
    library.alerts_seen_at = Some(500);
    library.alerts_notified_at = Some(600);

    let snap = library.sync_snapshot(38452);
    let bytes = crate::sync::to_sync_json_bytes(&snap).unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    assert!(!text.contains("accounts"));
    assert!(!text.contains("active_account"));
    assert!(!text.contains("alerts_seen_at"));
    assert!(!text.contains("firefox:secret"));
    assert!(!text.contains("private.invalid"));
    let parsed = crate::sync::parse_sync_bytes(&bytes).unwrap();
    assert_eq!(parsed.listen_port, 38452);
    assert_eq!(parsed.subscriptions.len(), 1);
    assert_eq!(parsed.subscriptions[0].avatar, None);
    assert_eq!(parsed.history[0].video.channel_avatar, None);
    assert_eq!(parsed.watch_later[0].channel_avatar, None);
    assert_eq!(parsed.playlists[0].videos[0].channel_avatar, None);
}

#[test]
fn merge_sync_is_commutative_idempotent_and_syncs_resume_finished_and_deletions() {
    let mut laptop = Library::default();
    let mut desktop = Library::default();

    let mut ch1 = channel("UC_keep", "Keep");
    ch1.avatar = Some("https://example.invalid/keep.png".into());
    let ch2 = channel("UC_drop", "Drop");
    laptop.toggle_subscription(ch1.clone());
    laptop.toggle_subscription(ch2.clone());
    let laptop_sync = Arc::make_mut(&mut laptop.sync);
    laptop_sync.subscribed_at.insert("UC_keep".into(), 10);
    laptop_sync.subscribed_at.insert("UC_drop".into(), 10);

    // Laptop watches video A and pauses at 120s.
    let mut vid_a = video("aaaaaaaaaaa");
    vid_a.duration = Some(600.0);
    laptop.record_watch(vid_a.clone(), 100);
    laptop.set_position(&vid_a.id, 120.0, 600.0);
    Arc::make_mut(&mut laptop.sync)
        .position_at
        .insert(vid_a.id.clone(), 110);

    // Laptop adds Watch later and a device playlist.
    laptop.toggle_watch_later(video("wl000000001"));
    Arc::make_mut(&mut laptop.sync)
        .watch_later_at
        .insert("wl000000001".into(), 10);
    let pl_id = laptop.create_playlist("Sync List").unwrap();
    laptop.add_to_playlist(&pl_id, video("pl000000001"));
    Arc::make_mut(&mut laptop.sync)
        .playlists_at
        .insert(pl_id.clone(), 10);
    laptop.hide_video("hidden00001".into());
    Arc::make_mut(&mut laptop.sync)
        .hidden_at
        .insert("hidden00001".into(), 10);
    laptop.block_channel(channel("UC_bad", "Bad"));
    Arc::make_mut(&mut laptop.sync)
        .blocked_at
        .insert("UC_bad".into(), 10);

    // First sync: desktop receives everything from laptop.
    let outcome = desktop.merge_sync(laptop.sync_snapshot(38452));
    assert!(outcome.changed);
    assert!(outcome.history_changed);
    assert!(outcome.subscriptions_changed);
    assert!(outcome.filters_changed);
    assert!(outcome.playlists_changed);
    assert!(desktop.watched(&vid_a.id));
    assert_eq!(desktop.resume_position(&vid_a.id), Some(120.0));
    assert!(desktop.is_subscribed("UC_keep"));
    assert!(desktop.is_subscribed("UC_drop"));
    assert!(desktop.in_watch_later("wl000000001"));
    assert!(desktop.in_playlist(&pl_id, "pl000000001"));
    assert!(desktop.is_video_hidden("hidden00001"));
    assert!(desktop.is_channel_blocked("UC_bad"));

    // Second identical sync is idempotent and preserves laptop avatars.
    let repeat = desktop.merge_sync(laptop.sync_snapshot(38452));
    assert!(!repeat.changed);

    // Desktop finishes video A, unsubscribes UC_drop, removes wl000000001,
    // renames playlist, and unblocks UC_bad at newer timestamps.
    desktop.mark_finished(&vid_a.id);
    Arc::make_mut(&mut desktop.sync)
        .position_at
        .insert(vid_a.id.clone(), 200);
    desktop.toggle_subscription(ch2);
    Arc::make_mut(&mut desktop.sync)
        .unsubscribed_at
        .insert("UC_drop".into(), 200);
    desktop.toggle_watch_later(video("wl000000001"));
    Arc::make_mut(&mut desktop.sync)
        .removed_watch_later
        .insert("wl000000001".into(), 200);
    desktop.rename_playlist(&pl_id, "Renamed Sync List");
    Arc::make_mut(&mut desktop.sync)
        .playlists_at
        .insert(pl_id.clone(), 200);
    desktop.unblock_channel("UC_bad");
    Arc::make_mut(&mut desktop.sync)
        .unblocked_at
        .insert("UC_bad".into(), 200);

    // Laptop merges desktop's updates.
    let back = laptop.merge_sync(desktop.sync_snapshot(38452));
    assert!(back.changed);
    assert!(back.history_changed);
    assert_eq!(laptop.resume_position(&vid_a.id), None);
    assert!(laptop.watched(&vid_a.id));
    assert!(laptop.is_subscribed("UC_keep"));
    assert_eq!(
        laptop.subscriptions[0].avatar.as_deref(),
        Some("https://example.invalid/keep.png")
    );
    assert!(!laptop.is_subscribed("UC_drop"));
    assert!(!laptop.in_watch_later("wl000000001"));
    assert_eq!(laptop.playlist(&pl_id).unwrap().name, "Renamed Sync List");
    assert!(!laptop.is_channel_blocked("UC_bad"));
}

#[test]
fn a_same_tick_rewatch_survives_clear_and_removal_on_the_peer() {
    // Simulate a source clock ahead of the current wall clock, so both
    // tombstones advance past the supplied watch time deterministically.
    let now = 4_000_000_000;
    let watched = video("aaaaaaaaaaa");
    for clear_all in [false, true] {
        let mut source = Library::default();
        let mut peer = Library::default();
        source.record_watch(watched.clone(), now);
        if clear_all {
            source.clear_history();
        } else {
            assert!(source.remove_history(&watched.id));
        }
        peer.merge_sync(source.sync_snapshot(38452));
        assert!(!peer.watched(&watched.id));
        source.record_watch(watched.clone(), now);
        peer.merge_sync(source.sync_snapshot(38452));
        assert!(peer.watched(&watched.id));
    }
}

#[test]
fn resume_sync_metadata_does_not_outlive_retained_history() {
    let mut library = Library::default();
    for i in 0..=HISTORY_LIMIT {
        let id = format!("{i:011}");
        library.record_watch(Video::from_id(id.clone()), i as i64);
        library.set_position(&id, 60.0, 300.0);
    }
    let evicted = "00000000000";
    assert!(!library.watched(evicted));
    assert!(!library.sync.position_at.contains_key(evicted));
    assert_eq!(library.sync.position_at.len(), HISTORY_LIMIT);

    // Clean old files that already contain orphaned resume metadata.
    Arc::make_mut(&mut library.sync)
        .position_at
        .insert(evicted.into(), 100);
    let round_trip: Library =
        serde_json::from_str(&serde_json::to_string(&library).unwrap()).unwrap();
    assert!(!round_trip.sync.position_at.contains_key(evicted));
}

#[test]
fn merge_sync_handles_history_removals_clear_and_rewatch() {
    let mut a = Library::default();
    let mut b = Library::default();
    a.record_watch(video("aaaaaaaaaaa"), 100);
    a.record_watch(video("bbbbbbbbbbb"), 120);
    b.merge_sync(a.sync_snapshot(38452));

    // Remove one video on B at 200.
    b.remove_history("aaaaaaaaaaa");
    Arc::make_mut(&mut b.sync)
        .removed_history
        .insert("aaaaaaaaaaa".into(), 200);
    a.merge_sync(b.sync_snapshot(38452));
    assert!(!a.watched("aaaaaaaaaaa"));
    assert!(a.watched("bbbbbbbbbbb"));

    // Re-watching on A at 300 revives it on both.
    a.record_watch(video("aaaaaaaaaaa"), 300);
    b.merge_sync(a.sync_snapshot(38452));
    assert!(b.watched("aaaaaaaaaaa"));

    // Clearing history on A at 400 clears entries <= 400 on B, while keeping newer watch at 500.
    b.record_watch(video("ccccccccccc"), 500);
    a.clear_history();
    Arc::make_mut(&mut a.sync).history_cleared_at = Some(400);
    b.merge_sync(a.sync_snapshot(38452));
    assert!(!b.watched("aaaaaaaaaaa"));
    assert!(!b.watched("bbbbbbbbbbb"));
    assert!(b.watched("ccccccccccc"));

    // Commutativity check in reverse order.
    a.merge_sync(b.sync_snapshot(38452));
    assert_eq!(a.history().len(), 1);
    assert_eq!(a.history()[0].video.id, "ccccccccccc");
}
