use super::*;

#[tokio::test]
async fn concurrency_limit_and_duplicate_suppression() {
    let active_now = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(Notify::new());

    let active_clone = active_now.clone();
    let max_clone = max_active.clone();
    let release_clone = release.clone();

    let runner = Arc::new(FakeRunner::new(
        DownloadTools {
            ytdlp: true,
            ffmpeg: true,
        },
        Box::new(move |args, mut on_line, _cancel| {
            let active_now = active_clone.clone();
            let max_active = max_clone.clone();
            let release = release_clone.clone();
            Box::pin(async move {
                let cur = active_now.fetch_add(1, Ordering::SeqCst) + 1;
                max_active.fetch_max(cur, Ordering::SeqCst);
                on_line(Line::Progress {
                    status: "downloading".into(),
                    downloaded: Some(512),
                    total: Some(1024),
                    estimate: None,
                    speed: Some(512.0),
                    eta: Some(1),
                });
                release.notified().await;
                active_now.fetch_sub(1, Ordering::SeqCst);
                Ok(DownloadOutput {
                    path: args.home.join(format!("{}.m4a", args.id)),
                    subtitles: Vec::new(),
                })
            })
        }),
    ));

    let (cmd_tx, cmd_rx) = async_mpsc::unbounded_channel();
    let (ev_tx, mut ev_rx) = async_mpsc::unbounded_channel();
    let gate = RequestGate::default();
    let config = ManagerConfig {
        dirs: test_dirs(),
        gate,
        spacing: zero_spacing,
        progress_interval: Duration::ZERO,
    };
    let handle = tokio::spawn(run_manager(cmd_rx, config, runner, move |ev| {
        let _ = ev_tx.send(ev);
    }));

    // Concurrency 1: enqueue two jobs plus a duplicate of the first.
    cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();
    cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();
    cmd_tx.send(ManagerCommand::Enqueue(job(2))).unwrap();

    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Started {
            id: "00000000001".into()
        }
    );
    // Progress arrives for job 1 while job 2 stays queued.
    assert!(matches!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Progress { id, .. } if id == "00000000001"
    ));
    assert_eq!(max_active.load(Ordering::SeqCst), 1);

    // Increase concurrency to 2 -> job 2 starts immediately alongside job 1.
    cmd_tx
        .send(ManagerCommand::Control(DownloadControl::SetParallel(2)))
        .unwrap();
    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Started {
            id: "00000000002".into()
        }
    );
    assert!(matches!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Progress { id, .. } if id == "00000000002"
    ));
    assert_eq!(max_active.load(Ordering::SeqCst), 2);

    release.notify_waiters();
    let mut finished = Vec::new();
    for _ in 0..2 {
        if let DownloadEvent::Finished { id, bytes, .. } = next_download_event(&mut ev_rx).await {
            assert_eq!(bytes, 2048);
            finished.push(id);
        }
    }
    finished.sort();
    assert_eq!(finished, vec!["00000000001", "00000000002"]);

    drop(cmd_tx);
    handle.await.unwrap();
}

#[tokio::test]
async fn bot_check_limits_gate_requeues_front_and_retry_now_resumes() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_clone = attempts.clone();

    let runner = Arc::new(FakeRunner::new(
        DownloadTools {
            ytdlp: true,
            ffmpeg: true,
        },
        Box::new(move |args, mut on_line, _cancel| {
            let n = attempts_clone.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                if n == 0 {
                    return Err(DownloadError::BotCheck);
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
    let gate = RequestGate::default();
    let gate_for_test = gate.clone();
    let config = ManagerConfig {
        dirs: test_dirs(),
        gate,
        spacing: zero_spacing,
        progress_interval: Duration::ZERO,
    };
    let handle = tokio::spawn(run_manager(cmd_rx, config, runner, move |ev| {
        let _ = ev_tx.send(ev);
    }));

    cmd_tx.send(ManagerCommand::Enqueue(job(1))).unwrap();
    cmd_tx.send(ManagerCommand::Enqueue(job(2))).unwrap();

    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Started {
            id: "00000000001".into()
        }
    );
    // Job 1 hits BotCheck -> re-queued at front, gate paused, both waiting.
    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Waiting {
            id: "00000000001".into()
        }
    );
    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Waiting {
            id: "00000000002".into()
        }
    );
    assert!(matches!(gate_for_test.status(), Status::PausedUntil(_)));

    // Simulate deadline expiry by running a fresh UserInitiated permit after an expired gate.
    // Here we verify that opening the gate directly (e.g. another probe succeeded) wakes the queue in order.
    // Force gate back to Ready via a fresh gate? Instead, let's test the paused->Ready transition
    // by completing a probe via `begin_at` with future timestamp!
    let probe = gate_for_test
        .begin_at(
            RequestIntent::UserInitiated,
            std::time::Instant::now() + Duration::from_secs(3600),
        )
        .expect("probe after deadline");
    probe.success();
    assert_eq!(gate_for_test.status(), Status::Ready);

    // Both leave "waiting for YouTube" in queue order before anything starts,
    // so a job that keeps waiting for a free slot does not stay marked.
    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Queued {
            id: "00000000001".into()
        }
    );
    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Queued {
            id: "00000000002".into()
        }
    );

    // Job 1 (re-queued at front) starts first and completes, followed by job 2.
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
    assert_eq!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Started {
            id: "00000000002".into()
        }
    );
    assert!(matches!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Progress { id, .. } if id == "00000000002"
    ));
    assert!(matches!(
        next_download_event(&mut ev_rx).await,
        DownloadEvent::Finished { id, .. } if id == "00000000002"
    ));

    drop(cmd_tx);
    handle.await.unwrap();
}
