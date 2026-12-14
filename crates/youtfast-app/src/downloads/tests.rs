use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use youtfast_core::download::{DownloadError, DownloadTools};
use youtfast_core::model::Chapter;
use youtfast_storage::downloads::OfflineMeta;

fn video(n: usize) -> Video {
    let id = format!("{n:011}");
    let mut v = Video::from_id(id);
    v.title = format!("Video {n}");
    v.channel = Some("Channel".into());
    v
}

fn finished_record(n: usize, path: PathBuf) -> DownloadRecord {
    record(
        n,
        DownloadState::Finished {
            path,
            bytes: 1,
            finished_at: 0,
        },
    )
}

#[test]
fn unknown_ids_send_no_removal_or_cancel_and_a_status_makes_cancel_known() {
    let mut state = State::default();
    let id = "00000000001";
    assert!(state.remove_download(id.into(), false).is_none());
    assert!(state.remove_download(id.into(), true).is_none());
    assert_eq!(state.cancel_download(id), None);
    state
        .download_status
        .insert(id.to_owned(), DownloadStatus::Merging);
    assert!(state.remove_download(id.into(), false).is_none());
    assert!(state.download_status.contains_key(id));
    assert_eq!(state.cancel_download(id), Some(false));
    assert_eq!(state.cancel_download(id), None);
    state.downloads.insert(record(1, DownloadState::Paused));
    assert_eq!(state.cancel_download(id), Some(true));
    assert!(!state.downloads.contains(id));
}

#[test]
fn forgetting_a_finished_record_sends_no_file_deletion() {
    let mut state = State::default();
    let item = finished_record(1, "kept.mp4".into());
    let id = item.id.clone();
    state.downloads.insert(item);
    assert!(matches!(
        state.remove_download(id.clone(), false),
        Some(Removal::Forget)
    ));
    assert!(!state.downloads.contains(&id));
    assert!(state.deleting.is_empty());
}

#[test]
fn deletion_blocks_duplicate_actions_and_a_late_result_cannot_forget_a_replacement() {
    let mut state = State::default();
    let item = record(
        1,
        DownloadState::Failed {
            error: youtfast_core::download::DownloadError::Other,
        },
    );
    let id = item.id.clone();
    state.downloads.insert(item.clone());
    assert!(matches!(
        state.remove_download(id.clone(), false),
        Some(Removal::Delete(Command::DeleteDownload {
            partial: true,
            ..
        }))
    ));
    assert_eq!(state.downloads.get(&id), Some(&item));
    assert!(!state.batch_download_eligible(&item.video));
    assert!(state.remove_download(id.clone(), true).is_none());
    assert!(state.cancel_download(&id).is_none());
    assert_eq!(
        state.download_button_state(&id),
        DownloadButtonState::Deleting
    );
    assert!(state.download_deleted(&id));
    assert!(state.batch_download_eligible(&item.video));
    assert!(state.downloads.insert(record(1, DownloadState::Queued)));
    assert!(!state.download_deleted(&id));
    assert!(!state.download_delete_failed(&id, vec!["old.mp4".into()]));
    assert!(state.downloads.contains(&id));
}

#[test]
fn clear_finished_keeps_its_count_and_settles_each_original_member_separately() {
    let mut state = State {
        view: View::Downloads,
        ..Default::default()
    };
    for n in 1..=2 {
        state
            .downloads
            .insert(finished_record(n, format!("{n}.mp4").into()));
    }
    state.request_clear_finished_downloads();
    assert_eq!(state.clear_finished_confirmation_count(), Some(2));
    state
        .downloads
        .insert(finished_record(3, "late.mp4".into()));
    state.request_clear_finished_downloads();
    assert_eq!(state.clear_finished_confirmation_count(), Some(2));
    let commands = state.confirm_clear_finished_downloads();
    assert_eq!(commands.len(), 2);
    for (command, n) in commands.into_iter().zip(1..=2) {
        let expected = format!("{n:011}");
        assert!(
            matches!(command, Command::DeleteDownload { id, files, partial: false }
            if id == expected && files == [PathBuf::from(format!("{n}.mp4"))])
        );
        assert!(state.downloads.contains(&expected));
    }
    assert!(state.download_deleted("00000000001"));
    let sidecar = PathBuf::from("retry.vtt");
    assert!(state.download_delete_failed("00000000002", vec![sidecar.clone()]));
    assert!(state.downloads.contains("00000000002"));
    assert!(state.downloads.contains("00000000003"));
    assert!(matches!(state.remove_download("00000000002".into(), true),
        Some(Removal::Delete(Command::DeleteDownload { files, .. })) if files.contains(&sidecar)));
}

#[test]
fn cancelling_clear_finished_or_leaving_downloads_discards_the_snapshot() {
    let mut state = State {
        view: View::Downloads,
        ..Default::default()
    };
    state
        .downloads
        .insert(finished_record(1, "kept.mp4".into()));
    state.request_clear_finished_downloads();
    state.dismiss_clear_finished_downloads();
    assert!(state.confirm_clear_finished_downloads().is_empty());
    state.request_clear_finished_downloads();
    state.view = View::Home;
    state.dismiss_clear_finished_after_navigation();
    state.view = View::Downloads;
    assert!(state.confirm_clear_finished_downloads().is_empty());
    assert!(state.downloads.contains("00000000001"));
    assert!(state.deleting.is_empty());
}

#[test]
fn a_restarted_finished_record_with_missing_media_can_stream_or_be_deleted() {
    let mut state = State::default();
    let fixture = crate::test_support::Fixture::new();
    let missing = fixture.path("missing.mp4");
    let path = fixture.path("downloads.json");
    let item = finished_record(1, missing.clone());
    let id = item.id.clone();
    state.downloads.insert(item);
    assert!(state.remove_download(id.clone(), true).is_some());
    state.downloads.save(&path).unwrap();
    let mut restarted = State {
        downloads: youtfast_storage::downloads::Downloads::load(&path).unwrap(),
        ..Default::default()
    };
    assert!(restarted.deleting.is_empty());
    assert!(restarted.local_download_file(&id).is_none());
    assert!(matches!(restarted.remove_download(id, true),
        Some(Removal::Delete(Command::DeleteDownload { files, partial: false, .. })) if files == [missing]));
}

#[test]
fn a_queued_download_is_requeued_after_restart_during_removal() {
    let mut state = State::default();
    state.settings.downloads.enabled = true;
    state.downloads.insert(record(1, DownloadState::Queued));
    let id = "00000000001";
    assert!(state.remove_download(id.into(), false).is_some());
    assert!(state.queued_downloads_to_start().is_empty());
    let fixture = crate::test_support::Fixture::new();
    let path = fixture.path("downloads.json");
    state.downloads.save(&path).unwrap();
    let mut restarted = State {
        downloads: youtfast_storage::downloads::Downloads::load(&path).unwrap(),
        ..Default::default()
    };
    restarted.settings.downloads.enabled = true;
    assert_eq!(restarted.queued_downloads_to_start()[0].id, id);
}

fn record(n: usize, state: DownloadState) -> DownloadRecord {
    let v = video(n);
    DownloadRecord {
        id: v.id.clone(),
        video: v,
        quality: DownloadQuality::Audio,
        added_at: n as i64,
        state,
        meta: None,
        thumbnail: None,
        subtitles: Vec::new(),
        deletion_retry_files: Vec::new(),
    }
}

#[test]
fn download_all_dedupes_skips_existing_and_caps_at_200() {
    let mut state = State::default();
    state.downloads.insert(record(
        0,
        DownloadState::Finished {
            path: PathBuf::from("done.m4a"),
            bytes: 100,
            finished_at: 1,
        },
    ));
    state.downloads.insert(record(1, DownloadState::Queued));
    state.downloads.insert(record(2, DownloadState::Paused));
    state.downloads.insert(record(
        3,
        DownloadState::Failed {
            error: DownloadError::Network,
        },
    ));

    let mut input = vec![video(0), video(1), video(2), video(3), video(3)];
    for n in 4..260 {
        input.push(video(n));
    }

    let batch = state.prepare_download_batch(input, Some(DownloadQuality::Video(720)));
    assert_eq!(batch.quality, DownloadQuality::Video(720));
    assert_eq!(batch.videos.len(), MAX_BATCH_DOWNLOAD);
    assert_eq!(batch.videos[0].id, "00000000003");
    assert!(!batch.videos.iter().any(|v| v.id == "00000000000"));
    assert!(!batch.videos.iter().any(|v| v.id == "00000000001"));
    assert!(!batch.videos.iter().any(|v| v.id == "00000000002"));
}

#[test]
fn batches_skip_live_and_upcoming_streams() {
    let state = State::default();
    let mut live = video(1);
    live.live = true;
    let batch = state.prepare_download_batch(vec![video(0), live, video(2)], None);
    let ids: Vec<&str> = batch.videos.iter().map(|v| v.id.as_str()).collect();
    assert_eq!(ids, ["00000000000", "00000000002"]);
}

#[test]
fn requeued_job_leaves_waiting_but_keeps_a_newer_status() {
    let mut state = State::default();
    state.downloads.insert(record(1, DownloadState::Queued));
    state.downloads.insert(record(2, DownloadState::Queued));
    state
        .download_status
        .insert("00000000001".into(), DownloadStatus::Waiting);
    state.download_status.insert(
        "00000000002".into(),
        DownloadStatus::Downloading(DownloadProgress::default()),
    );
    assert!(state.downloads_waiting());

    state.release_waiting_download("00000000001");
    state.release_waiting_download("00000000002");

    assert!(!state.downloads_waiting());
    assert_eq!(
        state.download_button_state("00000000001"),
        DownloadButtonState::Queued
    );
    assert!(matches!(
        state.download_button_state("00000000002"),
        DownloadButtonState::Downloading(_)
    ));
}

#[test]
fn startup_requeues_only_queued_records_when_enabled() {
    let mut state = State::default();
    state.downloads.insert(record(1, DownloadState::Queued));
    state.downloads.insert(record(2, DownloadState::Paused));
    state.downloads.insert(record(
        3,
        DownloadState::Finished {
            path: PathBuf::from("ok.mp4"),
            bytes: 500,
            finished_at: 5,
        },
    ));
    state.downloads.insert(record(
        4,
        DownloadState::Failed {
            error: DownloadError::Other,
        },
    ));

    // Disabled by default -> nothing starts.
    assert!(state.queued_downloads_to_start().is_empty());

    state.settings.downloads.notice_accepted = true;
    state.settings.downloads.enabled = true;
    let jobs = state.queued_downloads_to_start();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].id, "00000000001");
}

#[test]
fn offline_details_and_local_file_resolution_work_without_network() {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!(
            "app-offline-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("sample.mp4");
    std::fs::write(&file, b"mp4").unwrap();

    let mut rec = record(
        7,
        DownloadState::Finished {
            path: file.clone(),
            bytes: 3,
            finished_at: 99,
        },
    );
    rec.meta = Some(OfflineMeta {
        description: "Saved offline text".into(),
        chapters: vec![Chapter {
            name: "Start".into(),
            seconds: 0,
        }],
        upload_date: Some("2025-01-10".into()),
        views: Some(4200),
        channel_id: Some("UCtest123".into()),
    });

    let mut state = State::default();
    state.downloads.insert(rec);
    assert_eq!(state.local_download_file("00000000007"), Some(file.clone()));

    let details = state.offline_details_for("00000000007").unwrap();
    assert_eq!(details.title, "Video 7");
    assert_eq!(details.views, 4200);
    assert_eq!(details.published_date.as_deref(), Some("2025-01-10"));
    assert_eq!(details.channel.id, "UCtest123");
    assert_eq!(details.chapters.len(), 1);
    assert_eq!(
        details.description,
        vec![Span::Text("Saved offline text".into())]
    );

    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(state.local_download_file("00000000007"), None);
}

#[test]
fn effective_quality_falls_back_to_single_without_ffmpeg() {
    let mut state = State::default();
    state.settings.downloads.quality = DownloadQuality::Video(1080);
    state.download_tools = Some(DownloadTools {
        ytdlp: true,
        ffmpeg: false,
    });
    assert_eq!(
        state.effective_download_quality(None),
        DownloadQuality::Single
    );
    assert_eq!(
        state.effective_download_quality(Some(DownloadQuality::Audio)),
        DownloadQuality::Audio
    );
}

#[test]
fn move_download_reorders_pending_queue_without_touching_active_jobs() {
    let mut state = State::default();
    for n in 1..=4 {
        state.downloads.insert(record(n, DownloadState::Queued));
    }
    // Mark job 1 as active (Downloading).
    state.download_status.insert(
        "00000000001".into(),
        DownloadStatus::Downloading(DownloadProgress::default()),
    );

    // Moving an active job is a no-op.
    assert_eq!(state.move_download("00000000001", 2), None);

    // Move job 4 (queued index 2) to top of pending queue (index 0).
    let order = state.move_download("00000000004", 0).unwrap();
    assert_eq!(order, ["00000000004", "00000000002", "00000000003"]);
    assert_eq!(state.downloads.items[0].id, "00000000001");

    // Move job 4 down to index 1.
    let order = state.move_download("00000000004", 1).unwrap();
    assert_eq!(order, ["00000000002", "00000000004", "00000000003"]);

    // Move job 3 up to index 1.
    let order = state.move_download("00000000003", 1).unwrap();
    assert_eq!(order, ["00000000002", "00000000003", "00000000004"]);
}

#[test]
fn make_download_job_carries_subtitle_preferences_and_local_subtitles_filter_existing_files() {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!(
            "app-subs-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
    std::fs::create_dir_all(&dir).unwrap();
    let existing = dir.join("clip.en.vtt");
    let missing = dir.join("clip.fr.vtt");
    std::fs::write(&existing, b"WEBVTT\n").unwrap();

    let mut state = State::default();
    state.settings.captions = Some("pt-BR".into());
    let mut rec = record(9, DownloadState::Queued);
    rec.subtitles = vec![existing.clone(), missing];
    state.downloads.insert(rec.clone());

    let off_job = state.make_download_job(&rec);
    assert!(!off_job.subtitles);
    assert!(off_job.subtitle_languages.is_empty());

    state.settings.downloads.save_subtitles = true;
    let on_job = state.make_download_job(&rec);
    assert!(on_job.subtitles);
    assert!(on_job.subtitle_languages.contains(&"pt".to_owned()));
    assert!(on_job.subtitle_languages.contains(&"en".to_owned()));

    assert_eq!(
        state.local_download_subtitles("00000000009"),
        vec![existing.to_string_lossy().into_owned()]
    );
    let _ = std::fs::remove_dir_all(&dir);
}
