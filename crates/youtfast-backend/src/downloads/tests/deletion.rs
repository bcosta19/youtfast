use super::super::files::delete_files;
use super::*;
use crate::Command;
#[tokio::test]
async fn deletion_removes_every_file_tries_past_errors_and_keeps_neighbors() {
    let fixture = crate::test_support::Fixture::new("delete-files");
    let dir = fixture.dirs().data;
    let directory = dir.join("directory");
    std::fs::create_dir_all(&directory).unwrap();
    let media = dir.join("video.mp4");
    let subtitles = dir.join("video.en.vtt");
    let thumbnail = dir.join("thumbnail.webp");
    let neighbor = dir.join("neighbor.mp4");
    for file in [&media, &subtitles, &thumbnail, &neighbor] {
        std::fs::write(file, b"fixture").unwrap();
    }

    let result = delete_files(vec![
        directory.clone(),
        dir.join("already-missing"),
        media.clone(),
        subtitles.clone(),
        thumbnail.clone(),
    ])
    .await;
    assert_eq!(result, Err("Could not delete the downloaded file."));
    assert!(directory.is_dir());
    assert!(neighbor.is_file());
    assert!(!media.exists() && !subtitles.exists() && !thumbnail.exists());
    assert_eq!(
        delete_files(vec![media, subtitles, thumbnail]).await,
        Ok(())
    );
}

#[tokio::test]
async fn each_removal_reports_its_own_result_and_partial_cleanup_is_retryable() {
    let (mut ctx, _, fixture) = crate::test_support::test_context(crate::Library::default());
    let dirs = fixture.dirs();
    let failed_id = "00000000001";
    let partial = dirs.downloads_partial(failed_id);
    std::fs::create_dir_all(partial.parent().unwrap()).unwrap();
    // A file where the partial directory should be forces a portable failure.
    std::fs::write(&partial, b"unexpected file").unwrap();
    std::fs::create_dir_all(&dirs.data).unwrap();
    let first = dirs.data.join("first.mp4");
    let second = dirs.data.join("second.mp4");
    let untouched = dirs.data.join("finished-during-confirmation.mp4");
    for file in [&first, &second, &untouched] {
        std::fs::write(file, b"fixture").unwrap();
    }
    let runner = Arc::new(FakeRunner::new(
        DownloadTools::default(),
        Box::new(|_, _, _| panic!("deleting stored files must not start yt-dlp")),
    ));
    let (commands, commands_rx) = async_mpsc::unbounded_channel();
    ctx.downloads_cmd = commands;
    let (events, mut events_rx) = async_mpsc::unbounded_channel();
    let manager = tokio::spawn(run_manager(
        commands_rx,
        ManagerConfig::production(dirs, RequestGate::default()),
        runner,
        move |event| {
            let _ = events.send(event);
        },
    ));
    for (id, files, partial) in [
        (failed_id, vec![first.clone()], true),
        ("00000000002", vec![second.clone()], false),
    ] {
        crate::commands::handle(
            Command::DeleteDownload {
                id: id.into(),
                files,
                partial,
            },
            ctx.clone(),
        )
        .await;
    }
    assert_eq!(
        next_download_event(&mut events_rx).await,
        DownloadEvent::DeleteFailed {
            id: failed_id.into(),
            retry_files: vec![first.clone()],
        }
    );
    assert_eq!(
        next_download_event(&mut events_rx).await,
        DownloadEvent::Deleted {
            id: "00000000002".into(),
        }
    );
    assert!(!first.exists() && !second.exists());
    assert!(untouched.is_file() && partial.is_file());
    std::fs::remove_file(&partial).unwrap();
    std::fs::create_dir(&partial).unwrap();
    std::fs::write(partial.join("resume.part"), b"partial").unwrap();
    crate::commands::handle(
        Command::DeleteDownload {
            id: failed_id.into(),
            files: vec![first],
            partial: true,
        },
        ctx.clone(),
    )
    .await;
    assert_eq!(
        next_download_event(&mut events_rx).await,
        DownloadEvent::Deleted {
            id: failed_id.into()
        }
    );
    assert!(!partial.exists() && untouched.is_file());
    drop(ctx);
    manager.await.unwrap();
}

async fn remove_with_racing_completion(
    finish_before_removal: bool,
    runner_returns_interrupted: bool,
) {
    let fixture = crate::test_support::Fixture::new("removal-race");
    let dirs = fixture.dirs();
    let id = "00000000001";
    let partial = dirs.downloads_partial(id);
    std::fs::create_dir_all(&partial).unwrap();
    std::fs::write(partial.join("file.part"), b"partial").unwrap();
    std::fs::create_dir_all(&dirs.data).unwrap();
    let media = dirs.data.join("race.mp4");
    let subtitle = dirs.data.join("race.en.vtt");
    let neighbor = dirs.data.join("neighbor");
    std::fs::write(&media, b"media").unwrap();
    std::fs::write(&neighbor, b"keep").unwrap();
    // A sidecar recorded as a directory forces a retry without permissions tricks.
    std::fs::create_dir(&subtitle).unwrap();

    let cancelled = Arc::new(Notify::new());
    let finish = Arc::new(Notify::new());
    let runner = Arc::new(FakeRunner::new(
        DownloadTools {
            ytdlp: true,
            ffmpeg: true,
        },
        Box::new({
            let media = media.clone();
            let subtitle = subtitle.clone();
            let cancelled = cancelled.clone();
            let finish = finish.clone();
            move |_, mut on_line, mut cancel| {
                let (media, subtitle) = (media.clone(), subtitle.clone());
                let (cancelled, finish) = (cancelled.clone(), finish.clone());
                Box::pin(async move {
                    if !finish_before_removal {
                        cancel.wait_for(|value| *value).await.unwrap();
                        cancelled.notify_one();
                    }
                    finish.notified().await;
                    on_line(Line::Done(media.clone()));
                    on_line(Line::Subtitles(vec![subtitle.clone()]));
                    if runner_returns_interrupted {
                        Err(DownloadError::Interrupted)
                    } else {
                        Ok(DownloadOutput {
                            path: media,
                            subtitles: vec![subtitle],
                        })
                    }
                })
            }
        }),
    ));
    let (commands, commands_rx) = async_mpsc::unbounded_channel();
    let (events, mut events_rx) = async_mpsc::unbounded_channel();
    let manager = tokio::spawn(run_manager(
        commands_rx,
        ManagerConfig::production(dirs, RequestGate::default()),
        runner,
        move |event| {
            let _ = events.send(event);
        },
    ));
    commands.send(ManagerCommand::Enqueue(job(1))).unwrap();
    assert!(matches!(
        next_download_event(&mut events_rx).await,
        DownloadEvent::Started { .. }
    ));
    if finish_before_removal {
        finish.notify_one();
        assert!(matches!(
            next_download_event(&mut events_rx).await,
            DownloadEvent::Finished { .. }
        ));
    }
    commands
        .send(ManagerCommand::Delete {
            id: id.into(),
            files: Vec::new(),
            partial: true,
        })
        .unwrap();
    if !finish_before_removal {
        tokio::time::timeout(Duration::from_secs(3), cancelled.notified())
            .await
            .unwrap();
        assert!(events_rx.try_recv().is_err());
        assert!(partial.is_dir() && media.is_file());
        commands.send(ManagerCommand::Enqueue(job(1))).unwrap();
        commands.send(ManagerCommand::CheckTools).unwrap();
        let barrier = tokio::time::timeout(Duration::from_secs(3), events_rx.recv()).await;
        assert!(matches!(barrier, Ok(Some(Event::DownloadTools(_)))));
        finish.notify_one();
    }
    let DownloadEvent::DeleteFailed {
        id: failed_id,
        retry_files,
    } = next_download_event(&mut events_rx).await
    else {
        panic!("expected per-id failure")
    };
    assert_eq!(failed_id, id);
    assert!(retry_files.contains(&media) && retry_files.contains(&subtitle));
    assert!(!partial.exists() && !media.exists());
    assert!(subtitle.is_dir() && neighbor.is_file());
    std::fs::remove_dir(&subtitle).unwrap();
    std::fs::write(&subtitle, b"subtitle").unwrap();
    commands
        .send(ManagerCommand::Delete {
            id: id.into(),
            files: retry_files,
            partial: true,
        })
        .unwrap();
    assert_eq!(
        next_download_event(&mut events_rx).await,
        DownloadEvent::Deleted { id: id.into() }
    );
    assert!(!subtitle.exists() && neighbor.is_file());
    drop(commands);
    manager.await.unwrap();
}

#[tokio::test]
async fn removal_finds_a_completion_the_app_has_not_acknowledged() {
    remove_with_racing_completion(true, false).await;
}

#[tokio::test]
async fn removal_waits_and_deletes_files_from_a_completion_that_wins_against_cancel() {
    remove_with_racing_completion(false, false).await;
}

#[tokio::test]
async fn removal_keeps_paths_reported_by_a_runner_that_returns_interrupted() {
    remove_with_racing_completion(false, true).await;
}
