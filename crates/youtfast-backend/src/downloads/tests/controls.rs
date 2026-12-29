use super::*;

#[tokio::test]
async fn pause_preserves_partial_files_and_cancel_removes_them() {
    let runner = Arc::new(FakeRunner::new(
        DownloadTools {
            ytdlp: true,
            ffmpeg: true,
        },
        Box::new(move |_args, _on_line, mut cancel| {
            Box::pin(async move {
                let _ = cancel.wait_for(|&c| c).await;
                Err(DownloadError::Interrupted)
            })
        }),
    ));
    let removed = runner.removed_partials.clone();

    let (cmd_tx, cmd_rx) = async_mpsc::unbounded_channel();
    let (ev_tx, mut ev_rx) = async_mpsc::unbounded_channel();
    let dirs = test_dirs();
    let config = ManagerConfig {
        dirs: dirs.clone(),
        gate: RequestGate::default(),
        spacing: zero_spacing,
        progress_interval: Duration::ZERO,
    };
    let handle = tokio::spawn(run_manager(cmd_rx, config, runner, move |ev| {
        let _ = ev_tx.send(ev);
    }));

    cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();
    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Started {
            id: "00000000001".into()
        }
    );
    cmd_tx
        .send(ManagerCommand::Control(DownloadControl::Pause(
            "00000000001".into(),
        )))
        .unwrap();
    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Paused {
            id: "00000000001".into()
        }
    );
    assert!(removed.lock().unwrap().is_empty());

    cmd_tx.send(ManagerCommand::Enqueue(job(2))).unwrap();
    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Started {
            id: "00000000002".into()
        }
    );
    cmd_tx
        .send(ManagerCommand::Control(DownloadControl::Cancel(
            "00000000002".into(),
        )))
        .unwrap();
    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Cancelled {
            id: "00000000002".into()
        }
    );
    assert_eq!(
        *removed.lock().unwrap(),
        vec![dirs.downloads_partial("00000000002")]
    );

    drop(cmd_tx);
    handle.await.unwrap();
}

#[tokio::test]
async fn a_pause_does_not_undo_a_cancel_still_under_way() {
    let runner = Arc::new(FakeRunner::new(
        DownloadTools {
            ytdlp: true,
            ffmpeg: true,
        },
        Box::new(move |_args, _on_line, mut cancel| {
            Box::pin(async move {
                let _ = cancel.wait_for(|&c| c).await;
                Err(DownloadError::Interrupted)
            })
        }),
    ));
    let removed = runner.removed_partials.clone();

    let (cmd_tx, cmd_rx) = async_mpsc::unbounded_channel();
    let (ev_tx, mut ev_rx) = async_mpsc::unbounded_channel();
    let dirs = test_dirs();
    let config = ManagerConfig {
        dirs: dirs.clone(),
        gate: RequestGate::default(),
        spacing: zero_spacing,
        progress_interval: Duration::ZERO,
    };
    let handle = tokio::spawn(run_manager(cmd_rx, config, runner, move |ev| {
        let _ = ev_tx.send(ev);
    }));

    let id = || "00000000001".to_owned();
    for pause in [DownloadControl::Pause(id()), DownloadControl::PauseAll] {
        cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Started { id: id() }
        );
        // Both are queued before the stopped job can report back.
        cmd_tx
            .send(ManagerCommand::Control(DownloadControl::Cancel(id())))
            .unwrap();
        cmd_tx.send(ManagerCommand::Control(pause)).unwrap();
        assert_eq!(
            next_download_event(&mut ev_rx).await,
            DownloadEvent::Cancelled { id: id() }
        );
    }
    assert_eq!(
        *removed.lock().unwrap(),
        vec![dirs.downloads_partial("00000000001"); 2]
    );

    drop(cmd_tx);
    handle.await.unwrap();
}

#[tokio::test]
async fn reorder_changes_pending_start_order_without_affecting_active_job() {
    let release_first = Arc::new(Notify::new());
    let release_clone = release_first.clone();
    let started = Arc::new(Mutex::new(Vec::<String>::new()));
    let started_clone = started.clone();

    let runner = Arc::new(FakeRunner::new(
        DownloadTools {
            ytdlp: true,
            ffmpeg: true,
        },
        Box::new(move |args, mut on_line, _cancel| {
            let release_first = release_clone.clone();
            let started = started_clone.clone();
            Box::pin(async move {
                started.lock().unwrap().push(args.id.clone());
                on_line(Line::Progress {
                    status: "downloading".into(),
                    downloaded: Some(100),
                    total: Some(200),
                    estimate: None,
                    speed: Some(100.0),
                    eta: Some(1),
                });
                if args.id == "00000000001" {
                    release_first.notified().await;
                }
                Ok(DownloadOutput {
                    path: args.home.join(format!("{}.m4a", args.id)),
                    subtitles: Vec::new(),
                })
            })
        }),
    ));

    let (cmd_tx, cmd_rx) = async_mpsc::unbounded_channel();
    let (ev_tx, mut ev_rx) = async_mpsc::unbounded_channel();
    let config = ManagerConfig {
        dirs: test_dirs(),
        gate: RequestGate::default(),
        spacing: zero_spacing,
        progress_interval: Duration::ZERO,
    };
    let handle = tokio::spawn(run_manager(cmd_rx, config, runner, move |ev| {
        let _ = ev_tx.send(ev);
    }));

    // Job 1 starts immediately; jobs 2, 3, 4 wait in queue.
    for n in 1..=4 {
        cmd_tx.send(ManagerCommand::Enqueue(job(n))).unwrap();
    }
    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Started {
            id: "00000000001".into()
        }
    );

    // Reorder pending jobs to 4, 2, 3 (ignoring active job 1 and unknown ids).
    cmd_tx
        .send(ManagerCommand::Control(DownloadControl::Reorder(vec![
            "00000000001".into(),
            "00000000004".into(),
            "00000000002".into(),
            "unknown0000".into(),
        ])))
        .unwrap();

    release_first.notify_one();

    let mut finished = Vec::new();
    while finished.len() < 4 {
        if let DownloadEvent::Finished { id, .. } = next_download_event(&mut ev_rx).await {
            finished.push(id);
        }
    }
    assert_eq!(
        *started.lock().unwrap(),
        vec!["00000000001", "00000000004", "00000000002", "00000000003"]
    );
    assert_eq!(
        finished,
        vec!["00000000001", "00000000004", "00000000002", "00000000003"]
    );

    drop(cmd_tx);
    handle.await.unwrap();
}

#[tokio::test]
async fn speed_limit_divides_across_parallel_setting_for_newly_started_jobs() {
    let seen_rates = Arc::new(Mutex::new(Vec::<(String, Option<u64>)>::new()));
    let seen_clone = seen_rates.clone();

    let runner = Arc::new(FakeRunner::new(
        DownloadTools {
            ytdlp: true,
            ffmpeg: false,
        },
        Box::new(move |args, _on_line, _cancel| {
            let seen = seen_clone.clone();
            Box::pin(async move {
                seen.lock()
                    .unwrap()
                    .push((args.id.clone(), args.rate_limit_bytes_per_sec));
                Ok(DownloadOutput {
                    path: args.home.join(format!("{}.m4a", args.id)),
                    subtitles: vec![args.home.join(format!("{}.en.vtt", args.id))],
                })
            })
        }),
    ));

    let (cmd_tx, cmd_rx) = async_mpsc::unbounded_channel();
    let (ev_tx, mut ev_rx) = async_mpsc::unbounded_channel();
    let config = ManagerConfig {
        dirs: test_dirs(),
        gate: RequestGate::default(),
        spacing: zero_spacing,
        progress_interval: Duration::ZERO,
    };
    let handle = tokio::spawn(run_manager(cmd_rx, config, runner, move |ev| {
        let _ = ev_tx.send(ev);
    }));

    cmd_tx
        .send(ManagerCommand::Control(DownloadControl::SetSpeedLimit(
            DownloadSpeedLimit::Mb2,
        )))
        .unwrap();
    cmd_tx
        .send(ManagerCommand::Control(DownloadControl::SetParallel(2)))
        .unwrap();
    cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();

    let got_subs = loop {
        if let DownloadEvent::Finished { id, subtitles, .. } = next_download_event(&mut ev_rx).await
            && id == "00000000001"
        {
            break subtitles;
        }
    };
    assert_eq!(
        got_subs,
        vec![PathBuf::from("/downloads/00000000001.en.vtt")]
    );
    assert_eq!(
        *seen_rates.lock().unwrap(),
        vec![("00000000001".into(), Some(1_000_000))]
    );

    drop(cmd_tx);
    handle.await.unwrap();
}
#[tokio::test]
async fn pause_then_immediate_re_enqueue_restarts_without_dropping_job() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let release_cancel = Arc::new(Notify::new());
    let attempts_clone = attempts.clone();
    let release_clone = release_cancel.clone();

    let runner = Arc::new(FakeRunner::new(
        DownloadTools {
            ytdlp: true,
            ffmpeg: true,
        },
        Box::new(move |args, mut on_line, mut cancel| {
            let n = attempts_clone.fetch_add(1, Ordering::SeqCst);
            let release = release_clone.clone();
            Box::pin(async move {
                if n == 0 {
                    let _ = cancel.wait_for(|&c| c).await;
                    // Delay exit until re-enqueue has arrived while still active.
                    release.notified().await;
                    return Err(DownloadError::Interrupted);
                }
                on_line(Line::Progress {
                    status: "downloading".into(),
                    downloaded: Some(100),
                    total: Some(100),
                    estimate: None,
                    speed: Some(100.0),
                    eta: Some(0),
                });
                Ok(DownloadOutput {
                    path: args.home.join(format!("{}.m4a", args.id)),
                    subtitles: Vec::new(),
                })
            })
        }),
    ));

    let (cmd_tx, cmd_rx) = async_mpsc::unbounded_channel();
    let (ev_tx, mut ev_rx) = async_mpsc::unbounded_channel();
    let config = ManagerConfig {
        dirs: test_dirs(),
        gate: RequestGate::default(),
        spacing: zero_spacing,
        progress_interval: Duration::ZERO,
    };
    let handle = tokio::spawn(run_manager(cmd_rx, config, runner, move |ev| {
        let _ = ev_tx.send(ev);
    }));

    cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();
    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Started {
            id: "00000000001".into()
        }
    );

    // Pause and immediately re-enqueue while the first task is still shutting down.
    cmd_tx
        .send(ManagerCommand::Control(DownloadControl::Pause(
            "00000000001".into(),
        )))
        .unwrap();
    cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();
    // CheckTools is handled after Enqueue, while the first runner is still blocked.
    cmd_tx.send(ManagerCommand::CheckTools).unwrap();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), ev_rx.recv())
            .await
            .unwrap(),
        Some(Event::DownloadTools(_))
    ));
    release_cancel.notify_one();

    // The second run starts and finishes without emitting a stale Paused event.
    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Started {
            id: "00000000001".into()
        }
    );
    assert!(matches!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Progress { id, .. } if id == "00000000001"
    ));
    assert!(matches!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Finished { id, .. } if id == "00000000001"
    ));
    assert_eq!(attempts.load(Ordering::SeqCst), 2);

    drop(cmd_tx);
    handle.await.unwrap();
}

#[tokio::test]
async fn background_enqueue_stays_queued_during_pause_after_retry_with_empty_queue() {
    let runner = Arc::new(FakeRunner::new(
        DownloadTools {
            ytdlp: true,
            ffmpeg: true,
        },
        Box::new(move |args, _on_line, _cancel| {
            Box::pin(async move {
                Ok(DownloadOutput {
                    path: args.home.join(format!("{}.m4a", args.id)),
                    subtitles: Vec::new(),
                })
            })
        }),
    ));

    let gate = RequestGate::default();
    gate.begin(RequestIntent::Background).unwrap().limited(None);
    let (cmd_tx, cmd_rx) = async_mpsc::unbounded_channel();
    let (ev_tx, mut ev_rx) = async_mpsc::unbounded_channel();
    let config = ManagerConfig {
        dirs: test_dirs(),
        gate: gate.clone(),
        spacing: zero_spacing,
        progress_interval: Duration::ZERO,
    };
    let handle = tokio::spawn(run_manager(cmd_rx, config, runner, move |ev| {
        let _ = ev_tx.send(ev);
    }));

    cmd_tx
        .send(ManagerCommand::Control(DownloadControl::RetryNow))
        .unwrap();
    cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();

    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Waiting {
            id: "00000000001".into()
        }
    );

    drop(cmd_tx);
    handle.await.unwrap();
}

#[tokio::test]
async fn spacing_deadline_that_passes_during_a_command_still_starts_the_next_job() {
    fn short_spacing() -> Duration {
        Duration::from_millis(150)
    }
    let mut runner = FakeRunner::new(
        DownloadTools {
            ytdlp: true,
            ffmpeg: true,
        },
        Box::new(move |_args, _on_line, mut cancel| {
            Box::pin(async move {
                let _ = cancel.wait_for(|&c| c).await;
                Err(DownloadError::Interrupted)
            })
        }),
    );
    // Each tool check outlasts the spacing, as a slow `yt-dlp --version` can.
    runner.tools_delay = Duration::from_millis(400);
    let runner = Arc::new(runner);

    let (cmd_tx, cmd_rx) = async_mpsc::unbounded_channel();
    let (ev_tx, mut ev_rx) = async_mpsc::unbounded_channel();
    let config = ManagerConfig {
        dirs: test_dirs(),
        gate: RequestGate::default(),
        spacing: short_spacing,
        progress_interval: Duration::ZERO,
    };
    let handle = tokio::spawn(run_manager(cmd_rx, config, runner, move |ev| {
        let _ = ev_tx.send(ev);
    }));

    cmd_tx
        .send(ManagerCommand::Control(DownloadControl::SetParallel(2)))
        .unwrap();
    cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();
    cmd_tx.send(ManagerCommand::Enqueue(job(2))).unwrap();
    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Started {
            id: "00000000001".into()
        }
    );
    // Job 2 waits for the spacing; the check keeps the manager busy past it.
    cmd_tx.send(ManagerCommand::CheckTools).unwrap();

    // Job 1 never finishes on its own, so job 2 can only start from the timer.
    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Started {
            id: "00000000002".into()
        }
    );

    drop(cmd_tx);
    handle.await.unwrap();
}

#[tokio::test]
async fn a_download_that_finishes_as_it_is_stopped_is_kept_or_deleted() {
    // yt-dlp moves the final file into place just as the stop arrives.
    let runner = Arc::new(FakeRunner::new(
        DownloadTools {
            ytdlp: true,
            ffmpeg: false,
        },
        Box::new(move |args, _on_line, mut cancel| {
            Box::pin(async move {
                let _ = cancel.wait_for(|&c| c).await;
                Ok(DownloadOutput {
                    path: args.home.join(format!("{}.m4a", args.id)),
                    subtitles: vec![args.home.join(format!("{}.en.vtt", args.id))],
                })
            })
        }),
    ));
    let removed = runner.removed_files.clone();

    let (cmd_tx, cmd_rx) = async_mpsc::unbounded_channel();
    let (ev_tx, mut ev_rx) = async_mpsc::unbounded_channel();
    let config = ManagerConfig {
        dirs: test_dirs(),
        gate: RequestGate::default(),
        spacing: zero_spacing,
        progress_interval: Duration::ZERO,
    };
    let handle = tokio::spawn(run_manager(cmd_rx, config, runner, move |ev| {
        let _ = ev_tx.send(ev);
    }));

    // A late pause: the record keeps the finished file instead of Paused.
    cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();
    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Started {
            id: "00000000001".into()
        }
    );
    cmd_tx
        .send(ManagerCommand::Control(DownloadControl::Pause(
            "00000000001".into(),
        )))
        .unwrap();
    assert!(matches!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Finished { id, .. } if id == "00000000001"
    ));
    assert!(removed.lock().unwrap().is_empty());

    // A late cancel: the app forgot the record, so its files are deleted.
    cmd_tx.send(ManagerCommand::Enqueue(job(2))).unwrap();
    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Started {
            id: "00000000002".into()
        }
    );
    cmd_tx
        .send(ManagerCommand::Control(DownloadControl::Cancel(
            "00000000002".into(),
        )))
        .unwrap();
    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Cancelled {
            id: "00000000002".into()
        }
    );
    assert_eq!(
        *removed.lock().unwrap(),
        [
            PathBuf::from("/downloads/00000000002.m4a"),
            PathBuf::from("/downloads/00000000002.en.vtt"),
        ]
    );

    drop(cmd_tx);
    handle.await.unwrap();
}
