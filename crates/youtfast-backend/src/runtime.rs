use crate::{
    Backend, Command, Context, Event,
    commands::handle,
    dispatch::{AccountWrites, dispatch},
    downloads,
    persistence::{SaveGate, Writers},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;
use tokio::sync::mpsc as async_mpsc;
use youtfast_storage::paths::Dirs;
use youtfast_youtube::innertube;

/// Samples `memory_pressure` every ten seconds, handing it the previous
/// answer so the platform check can hold pressure until memory recovers.
async fn monitor_memory(
    ctx: egui::Context,
    low_memory: Arc<AtomicBool>,
    memory_pressure: fn(bool) -> bool,
) {
    let mut previous = false;
    loop {
        let low = tokio::task::spawn_blocking(move || memory_pressure(previous))
            .await
            .unwrap_or(previous);
        if low != previous {
            low_memory.store(low, Ordering::Relaxed);
            ctx.request_repaint();
            previous = low;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}

impl Backend {
    /// Starts the runtime. It stops when the Backend is dropped.
    pub fn start(
        waker: egui::Context,
        dirs: Dirs,
        memory_pressure: fn(bool) -> bool,
    ) -> anyhow::Result<Self> {
        let (commands, mut incoming) = async_mpsc::unbounded_channel::<(u64, Command)>();
        let (outgoing, events) = mpsc::channel();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("youtfast-worker")
            .enable_all()
            .build()?;
        let (downloads_cmd, downloads_rx) = async_mpsc::unbounded_channel();
        let library_gate = Arc::new(SaveGate::default());
        let settings_gate = Arc::new(SaveGate::default());
        let downloads_gate = Arc::new(SaveGate::default());
        let mut context = Context::new(dirs, outgoing, waker, downloads_cmd)?;
        let backend = Self {
            commands,
            events,
            epoch: std::cell::Cell::new(0),
            youtube_gate: context.rp.gate().clone(),
            waker: context.waker.clone(),
            low_memory: Arc::default(),
            library_saves: context.library_saves.clone(),
            settings_saves: context.settings_saves.clone(),
            downloads_saves: context.downloads_saves.clone(),
            library_gate,
            settings_gate,
            downloads_gate,
        };
        let low_memory = backend.low_memory.clone();
        let writers = Writers::subscribe(&backend);
        std::thread::Builder::new()
            .name("youtfast-backend".into())
            .spawn(move || {
                runtime.block_on(async move {
                    tokio::spawn(monitor_memory(
                        context.waker.clone(),
                        low_memory,
                        memory_pressure,
                    ));
                    {
                        // The thumbnail cache is bounded once per run; stale
                        // update folders from interrupted runs are pruned too.
                        let dir = context.dirs.cache.join("thumbnails");
                        let cache_dir = context.dirs.cache.clone();
                        tokio::task::spawn_blocking(move || {
                            let _ = std::fs::create_dir_all(&dir);
                            youtfast_youtube::thumbs::prune(&dir);
                            youtfast_desktop::updater::cleanup_stale_staging(
                                &cache_dir,
                                youtfast_desktop::updater::CURRENT_VERSION,
                            );
                        });
                    }
                    writers.spawn(&context);
                    {
                        let dl_context = context.clone();
                        let dl_config = downloads::ManagerConfig::production(
                            context.dirs.clone(),
                            context.rp.gate().clone(),
                        );
                        tokio::spawn(downloads::run_manager(
                            downloads_rx,
                            dl_config,
                            Arc::new(downloads::RealRunner),
                            move |event| dl_context.send(event),
                        ));
                    }
                    let mut youtube_status = context.rp.gate().subscribe();
                    let youtube_context = context.clone();
                    tokio::spawn(async move {
                        loop {
                            let status = *youtube_status.borrow_and_update();
                            youtube_context.send(Event::YouTubeRequests(status));
                            if youtube_status.changed().await.is_err() {
                                break;
                            }
                        }
                    });
                    {
                        // Load persisted public recommendation candidates before
                        // serving the first startup command so local For you can
                        // hit cache immediately without blocking the UI thread.
                        let rec_cache = context.recommendation_cache.clone();
                        let rec_path = context.dirs.recommendations_cache();
                        let _ = tokio::task::spawn_blocking(move || {
                            rec_cache.load_from_disk(&rec_path);
                        })
                        .await;
                    }
                    let mut writes = AccountWrites::default();
                    while let Some((epoch, command)) = incoming.recv().await {
                        if command.changes_session() || matches!(command, Command::RemoveAccount(_))
                        {
                            writes.wait().await;
                        }
                        if command.changes_session() {
                            context.epoch = epoch;
                            for (_, task) in context.loads.lock().unwrap().drain() {
                                task.abort();
                            }
                            match context.rp.fresh_session() {
                                Ok(client) => context.rp = client,
                                Err(_) => {
                                    innertube::sign_out(&context.rp).await;
                                    if matches!(command, Command::ResetSession) {
                                        continue;
                                    }
                                    context.send(match &command {
                                        Command::SignOut => Event::SignedOut,
                                        Command::Switch(account) => Event::SessionUnavailable {
                                            id: account.id,
                                            error: "Could not start the YouTube session.".into(),
                                        },
                                        _ => Event::SignInFailed(
                                            "Could not start the YouTube session.".into(),
                                        ),
                                    });
                                    continue;
                                }
                            }
                        }
                        if command.account_write() {
                            writes.push(handle(command, context.clone()));
                        } else {
                            dispatch(command.ordered(), handle(command, context.clone())).await;
                        }
                    }
                });
            })?;
        Ok(backend)
    }
}
