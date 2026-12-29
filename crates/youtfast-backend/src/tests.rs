use super::*;
use crate::dispatch::{AccountWrites, dispatch};
use std::path::PathBuf;
use youtfast_core::model::{AccountSource, Channel, PageItems, Rating, Video};
use youtfast_storage::library::Account;
use youtfast_youtube::innertube::{self, Client};

fn drain(backend: &Backend) -> Vec<Event> {
    let mut pending = backend.poll();
    std::iter::from_fn(|| pending.next_for(backend)).collect()
}

#[test]
fn signing_in_from_the_picker_invalidates_the_rest_of_the_private_batch() {
    let (backend, outgoing, _incoming) = scoped_backend(1);
    let path = PathBuf::from("synthetic.txt");
    for event in [
        Event::CookiesPicked {
            pick: 1,
            path: path.clone(),
        },
        Event::Rating {
            id: "same-video".into(),
            result: Ok(Rating::Like),
        },
        Event::SaveTargets {
            id: "same-video".into(),
            result: Ok(Vec::new()),
        },
        Event::AccountRemoved(3),
        Event::SignedIn(1),
    ] {
        outgoing.send((1, event)).unwrap();
    }
    let mut pending = backend.poll();
    let Some(Event::CookiesPicked { path, .. }) = pending.next_for(&backend) else {
        panic!("missing file selection");
    };
    backend.send(Command::AddAccount {
        account: Account {
            id: 2,
            name: "Second".into(),
            source: AccountSource::File,
        },
        method: SignInMethod::File(path),
    });
    assert!(matches!(
        pending.next_for(&backend),
        Some(Event::AccountRemoved(3))
    ));
    assert!(pending.next_for(&backend).is_none());
}

#[test]
fn search_requests_keep_filters_kind_generation_and_session_epoch() {
    let (backend, _outgoing, mut incoming) = scoped_backend(7);
    for &kind in innertube::SearchKind::ALL {
        let options = innertube::SearchOptions {
            kind,
            order: innertube::SearchOrder::Date,
            date: innertube::SearchDate::Day,
            length: innertube::SearchLength::Medium,
            live: true,
        };
        backend.send(Command::Load {
            slot: Slot::Search,
            generation: 42,
            allow_probe: true,
            request: Request::Search {
                query: "Consulta sintética".into(),
                options,
            },
        });
        let Ok((
            epoch,
            Command::Load {
                slot,
                generation,
                allow_probe: true,
                request:
                    Request::Search {
                        query,
                        options: received,
                    },
            },
        )) = incoming.try_recv()
        else {
            panic!("search request lost")
        };
        assert_eq!((epoch, slot, generation), (7, Slot::Search, 42));
        assert_eq!(query, "Consulta sintética");
        assert_eq!(received, options);
    }
}

#[test]
fn account_changes_drop_search_results_and_playing_playlist_pages_from_old_sessions() {
    let (backend, outgoing, _incoming) = scoped_backend(2);
    for epoch in [1, 2] {
        for &kind in innertube::SearchKind::ALL {
            let items = match kind {
                innertube::SearchKind::Videos => {
                    PageItems::Videos(vec![Video::from_id("synthetic".into())])
                }
                innertube::SearchKind::Channels => PageItems::Channels(vec![Channel::default()]),
                innertube::SearchKind::Playlists => PageItems::Playlists(vec![]),
            };
            outgoing
                .send((
                    epoch,
                    Event::Loaded {
                        slot: Slot::Search,
                        generation: epoch,
                        result: Ok(Payload::Search {
                            items,
                            channel_meta: Vec::new(),
                            more: None,
                        }),
                    },
                ))
                .unwrap();
        }
        outgoing
            .send((
                epoch,
                Event::PlayingPlaylist {
                    generation: 1,
                    id: "playlist".into(),
                    result: Ok((vec![Video::from_id("synthetic".into())], None)),
                },
            ))
            .unwrap();
    }
    let events = drain(&backend);
    assert_eq!(events.len(), 4);
    assert!(
        events
            .iter()
            .filter_map(|event| match event {
                Event::Loaded { generation, .. } => Some(*generation),
                _ => None,
            })
            .all(|generation| generation == 2)
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, Event::PlayingPlaylist { .. }))
            .count(),
        1
    );
}

#[test]
fn authentication_failure_invalidates_the_entire_search_and_playlist_batch() {
    let (backend, outgoing, mut incoming) = scoped_backend(3);
    outgoing
        .send((
            3,
            Event::Loaded {
                slot: Slot::Search,
                generation: 1,
                result: Ok(Payload::Search {
                    items: PageItems::Channels(vec![Channel::default()]),
                    channel_meta: Vec::new(),
                    more: None,
                }),
            },
        ))
        .unwrap();
    outgoing
        .send((3, Event::SessionExpired("Sessão expirada".into())))
        .unwrap();
    outgoing
        .send((
            3,
            Event::PlayingPlaylist {
                generation: 1,
                id: "playlist".into(),
                result: Ok((Vec::new(), None)),
            },
        ))
        .unwrap();
    let events = drain(&backend);
    assert_eq!(events.len(), 1);
    assert!(matches!(events[0], Event::SessionExpired(_)));
    assert!(matches!(incoming.try_recv(), Ok((4, Command::SignOut))));
}

#[test]
fn search_and_playing_playlist_failures_are_controlled_before_the_interface() {
    let error = "Cookie: SAPISID=synthetic-secret https://youtube.com/private";
    let events = [
        Event::Loaded {
            slot: Slot::Search,
            generation: 1,
            result: Err(error.into()),
        },
        Event::PlayingPlaylist {
            generation: 1,
            id: "playlist".into(),
            result: Err(error.into()),
        },
    ];
    for event in events {
        let message = match event.sanitize() {
            Event::Loaded {
                result: Err(error), ..
            }
            | Event::PlayingPlaylist {
                result: Err(error), ..
            } => error,
            _ => panic!("expected a controlled failure"),
        };
        assert!(!message.contains("synthetic-secret") && !message.contains("https://"));
    }
}

type ScopedBackend = (
    Backend,
    mpsc::Sender<(u64, Event)>,
    async_mpsc::UnboundedReceiver<(u64, Command)>,
);

pub(crate) fn scoped_backend(epoch: u64) -> ScopedBackend {
    let (commands, incoming) = async_mpsc::unbounded_channel();
    let (outgoing, events) = mpsc::channel();
    (
        Backend {
            commands,
            events,
            epoch: std::cell::Cell::new(epoch),
            youtube_gate: RequestGate::default(),
            waker: egui::Context::default(),
            low_memory: Arc::default(),
            library_saves: Arc::new(watch::channel(PendingWrite::default()).0),
            settings_saves: Arc::new(watch::channel(PendingWrite::default()).0),
            downloads_saves: Arc::new(watch::channel(PendingWrite::default()).0),
            library_gate: Arc::new(SaveGate::default()),
            settings_gate: Arc::new(SaveGate::default()),
            downloads_gate: Arc::new(SaveGate::default()),
        },
        outgoing,
        incoming,
    )
}

#[test]
fn a_playback_limit_pauses_inner_tube_even_across_session_epochs() {
    let (backend, outgoing, _) = scoped_backend(7);
    let rp = Client::with_gate(innertube::http(), backend.youtube_gate.clone()).unwrap();
    backend.begin_playback(true).unwrap().limited(None);
    let status = backend.youtube_gate.status();
    outgoing.send((6, Event::YouTubeRequests(status))).unwrap();
    assert!(matches!(
        drain(&backend).as_slice(),
        [Event::YouTubeRequests(YouTubeRequestStatus::PausedUntil(_))]
    ));
    assert!(backend.begin_playback(true).is_err());
    assert_eq!(rp.check_paused(), Err(innertube::Error::RateLimited));
}

#[test]
fn failed_authentication_invalidates_private_responses_before_and_after_it_in_the_batch() {
    for failure in [
        Event::SessionExpired("expired".into()),
        Event::SignInFailed("failed".into()),
    ] {
        let (backend, outgoing, mut incoming) = scoped_backend(1);
        outgoing
            .send((
                1,
                Event::Rating {
                    id: "before-failure".into(),
                    result: Ok(Rating::Like),
                },
            ))
            .unwrap();
        outgoing.send((1, failure)).unwrap();
        outgoing
            .send((
                1,
                Event::Rating {
                    id: "same-video".into(),
                    result: Ok(Rating::Like),
                },
            ))
            .unwrap();
        outgoing
            .send((
                1,
                Event::SaveTargets {
                    id: "same-video".into(),
                    result: Ok(Vec::new()),
                },
            ))
            .unwrap();
        outgoing.send((0, Event::CheckAlerts)).unwrap();
        assert_eq!(drain(&backend).len(), 2);
        assert!(matches!(incoming.try_recv(), Ok((2, Command::SignOut))));
    }
}

#[test]
fn temporary_restore_failure_invalidates_batch_without_forgetting_selection() {
    let (backend, outgoing, mut incoming) = scoped_backend(1);
    outgoing
        .send((
            1,
            Event::Rating {
                id: "stale".into(),
                result: Ok(Rating::Like),
            },
        ))
        .unwrap();
    outgoing
        .send((
            1,
            Event::SessionUnavailable {
                id: 7,
                error: "offline".into(),
            },
        ))
        .unwrap();
    outgoing
        .send((
            1,
            Event::Rating {
                id: "stale".into(),
                result: Ok(Rating::Like),
            },
        ))
        .unwrap();
    let events = drain(&backend);
    assert!(matches!(
        events.as_slice(),
        [Event::SessionUnavailable { id: 7, .. }]
    ));
    assert!(matches!(
        incoming.try_recv(),
        Ok((2, Command::ResetSession))
    ));
    assert!(Command::ResetSession.changes_session());
}

#[test]
fn private_external_errors_are_sanitized_before_reaching_the_interface() {
    let error = "https://youtube.com/private Cookie: SAPISID=synthetic-secret";
    let events = [
        Event::Loaded {
            slot: Slot::History,
            generation: 1,
            result: Err(error.into()),
        },
        Event::Details {
            generation: 1,
            result: Box::new(Err(error.into())),
        },
        Event::RateFailed {
            id: "video".into(),
            previous: Rating::None,
            error: error.into(),
        },
        Event::SignInFailed(error.into()),
    ];
    for event in events {
        let event = event.sanitize();
        let error = match event {
            Event::Loaded {
                result: Err(error), ..
            }
            | Event::RateFailed { error, .. }
            | Event::SignInFailed(error) => error,
            Event::Details { result, .. } => result.unwrap_err(),
            _ => panic!("unexpected event"),
        };
        assert!(!error.contains("synthetic-secret") && !error.contains("https://"));
    }
}

#[test]
fn changing_accounts_drops_old_private_responses_even_for_the_same_video() {
    let (backend, outgoing, _incoming) = scoped_backend(2);
    for epoch in [1, 2] {
        outgoing
            .send((
                epoch,
                Event::Rating {
                    id: "same-video".into(),
                    result: Ok(Rating::Like),
                },
            ))
            .unwrap();
        outgoing
            .send((
                epoch,
                Event::SaveTargets {
                    id: "same-video".into(),
                    result: Ok(Vec::new()),
                },
            ))
            .unwrap();
        outgoing
            .send((epoch, Event::SignedIn(epoch as u32)))
            .unwrap();
        outgoing
            .send((
                epoch,
                Event::Loaded {
                    slot: Slot::History,
                    generation: 1,
                    result: Ok(Payload::Videos(Vec::new())),
                },
            ))
            .unwrap();
    }
    outgoing.send((0, Event::CheckAlerts)).unwrap();
    assert_eq!(drain(&backend).len(), 5);
}

#[tokio::test]
async fn account_writes_are_ordered_without_blocking_independent_work() {
    let steps = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (release, wait) = tokio::sync::oneshot::channel();
    let (started, ready) = tokio::sync::oneshot::channel();
    let mut writes = AccountWrites::default();
    let history = steps.clone();
    writes.push(async move {
        history.lock().unwrap().push("write-A");
        started.send(()).unwrap();
        wait.await.unwrap();
        history.lock().unwrap().push("finished-A");
    });
    ready.await.unwrap();
    let second = steps.clone();
    writes.push(async move { second.lock().unwrap().push("write-B") });
    let independent = steps.clone();
    dispatch(
        true,
        async move { independent.lock().unwrap().push("load") },
    )
    .await;
    assert_eq!(*steps.lock().unwrap(), ["write-A", "load"]);
    release.send(()).unwrap();
    writes.wait().await;
    steps.lock().unwrap().push("switch-B");
    assert_eq!(
        *steps.lock().unwrap(),
        ["write-A", "load", "finished-A", "write-B", "switch-B"]
    );
    assert!(
        Command::Rate {
            id: "x".into(),
            rating: Rating::Like,
            previous: Rating::None
        }
        .account_write()
    );
    assert!(
        Command::SetSaved {
            id: "x".into(),
            playlist: "p".into(),
            saved: true
        }
        .account_write()
    );
    assert!(
        Command::MarkWatched {
            id: "synthetic".into(),
            session: 1
        }
        .account_write()
    );
    assert!(!Event::HistoryMarked.current(1, 2));
    assert!(Event::HistoryMarked.current(2, 2));
    assert!(Command::SignOut.ordered());
    assert!(
        Command::Switch(Account {
            id: 2,
            name: "B".into(),
            source: AccountSource::File
        })
        .ordered()
    );
}

#[test]
fn download_manager_commands_keep_their_send_order() {
    let job = DownloadJob {
        id: "00000000001".into(),
        video: Video::from_id("00000000001".into()),
        quality: youtfast_core::download::DownloadQuality::Audio,
        folder: PathBuf::from("/downloads"),
        notify: false,
        language: youtfast_i18n::Locale::default(),
        subtitles: false,
        subtitle_languages: Vec::new(),
    };
    assert!(Command::Download(Box::new(job)).ordered());
    assert!(Command::DownloadControl(DownloadControl::Cancel("00000000001".into())).ordered());
    assert!(Command::DownloadControl(DownloadControl::SetParallel(2)).ordered());
    assert!(Command::CheckDownloadTools.ordered());
}

#[test]
fn protocol_enums_stay_compact() {
    // The same bounds hold on Windows, where `PathBuf` is 8 bytes wider:
    // box a variant that carries paths rather than raise them.
    let req = std::mem::size_of::<Request>();
    let pay = std::mem::size_of::<Payload>();
    let cmd = std::mem::size_of::<Command>();
    let evt = std::mem::size_of::<Event>();
    assert!(req <= 128, "Request is {req}B");
    assert!(pay <= 128, "Payload is {pay}B");
    assert!(cmd <= 160, "Command is {cmd}B");
    assert!(evt <= 176, "Event is {evt}B");
}
