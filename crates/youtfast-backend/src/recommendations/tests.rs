use super::*;
use crate::loading::{LOAD_DEADLINE, watched};

#[tokio::test]
async fn failed_topic_is_retryable_unless_some_candidates_can_be_ranked() {
    use youtfast_logic::recommend::Taste;
    use youtfast_storage::settings::Recommendations;

    const ERROR: &str = "YouTube is limiting requests. Retry later.";
    let taste = Taste::default();
    let preferences = Recommendations {
        muted: "promo".into(),
        ..Recommendations::default()
    };
    let mut muted = Video::from_id("muted".into());
    muted.title = "Promo".into();
    for videos in [vec![], vec![muted], vec![Video::from_id("usable".into())]] {
        let usable = videos.iter().any(|video| video.id == "usable");
        let mut tasks = tokio::task::JoinSet::new();
        tasks.spawn(async { LocalCandidateBatch::Topic(0, Err(ERROR.into())) });
        tasks.spawn(async { LocalCandidateBatch::Topic(1, Ok(videos.into())) });
        let result = rank_local_candidates(
            tasks,
            &taste,
            &preferences,
            0,
            &TopicSearchConsent::granted(),
            Instant::now() + LOAD_DEADLINE,
        )
        .await;
        if usable {
            assert_eq!(result.unwrap()[0].id, "usable");
        } else {
            assert_eq!(result.unwrap_err(), ERROR);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn local_recommendations_rank_the_fast_topic_when_seeds_use_the_budget() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use youtfast_logic::recommend::{Seed, Taste};
    use youtfast_storage::settings::{RecommendationTopic, Recommendations};

    for usable in [true, false] {
        let deadline = Instant::now() + LOAD_DEADLINE;
        let candidate_deadline = deadline - RECOMMENDATION_RANK_BUDGET;
        let latest_start = candidate_deadline - innertube::client::REQUEST_TIMEOUT;
        let requests = Arc::new(RecommendationRequests::default());
        let topic_done = Arc::new(tokio::sync::Semaphore::new(0));
        let seed_starts = Arc::new(AtomicUsize::new(0));
        let starts = seed_starts.clone();
        let seeds = (0..8)
            .map(|id| Seed {
                id: id.to_string(),
                weight: 1.0,
            })
            .collect();
        let result = watched(
            async move {
                local_recommendations(
                    &CandidateLookup::default(),
                    seeds,
                    Taste::default(),
                    &Recommendations {
                        topics: vec![RecommendationTopic::Science],
                        ..Recommendations::default()
                    },
                    &TopicSearchConsent::granted(),
                    candidate_deadline,
                    move |key| {
                        let (requests, topic_done, seed_starts) =
                            (requests.clone(), topic_done.clone(), starts.clone());
                        async move {
                            if matches!(key, CandidateKey::Topic { .. }) {
                                return requests
                                    .fetch(latest_start, async {
                                        topic_done.add_permits(8);
                                        Ok(if usable {
                                            vec![Video::from_id("fast-topic".into())]
                                        } else {
                                            Vec::new()
                                        })
                                    })
                                    .await;
                            }
                            topic_done.acquire().await.unwrap().forget();
                            requests
                                .fetch(latest_start, async {
                                    seed_starts.fetch_add(1, Ordering::SeqCst);
                                    std::future::pending().await
                                })
                                .await
                        }
                    },
                )
                .await
            },
            Some(deadline),
        )
        .await;
        assert!(
            Instant::now() < deadline,
            "must finish before the outer watchdog"
        );
        assert_eq!(
            seed_starts.load(Ordering::SeqCst),
            3,
            "no queued seed may start late"
        );
        if usable {
            assert_eq!(result.unwrap()[0].id, "fast-topic");
        } else {
            assert_eq!(result.unwrap_err(), LOAD_OVERDUE);
        }
    }
}

#[tokio::test]
async fn revoked_topic_search_cannot_retry_a_pending_month_request() {
    use innertube::{SearchDate, SearchOptions};
    let consent = TopicSearchConsent::granted();
    let revoke = consent.clone();
    let options = SearchOptions {
        date: SearchDate::Month,
        ..SearchOptions::default()
    };
    let (started, ready) = tokio::sync::oneshot::channel();
    let (finish, answer) = tokio::sync::oneshot::channel();
    let started = std::cell::RefCell::new(Some((started, answer)));
    let candidates = CandidateLookup::default();
    let request = search_topic_pages(
        &candidates,
        "synthetic",
        options,
        &consent,
        |videos| !videos.is_empty(),
        |key| {
            let CandidateKey::Topic { options, .. } = key else {
                unreachable!()
            };
            assert_eq!(options.date, SearchDate::Month, "revoked search retried");
            let (started, answer) = started.borrow_mut().take().unwrap();
            async move {
                started.send(()).unwrap();
                answer.await.unwrap();
                Ok(Vec::new())
            }
        },
    );
    let (videos, ()) = tokio::join!(request, async {
        ready.await.unwrap();
        revoke.revoke();
        finish.send(()).unwrap();
    });
    assert!(videos.unwrap().is_empty());
}

#[tokio::test]
async fn recent_topic_search_retries_when_a_nonempty_page_has_no_eligible_candidates() {
    use innertube::{SearchDate, SearchLength, SearchOptions};
    use youtfast_logic::recommend::{Taste, has_eligible_candidates};
    use youtfast_storage::settings::{RecommendationDuration, Recommendations};

    let consent = TopicSearchConsent::granted();
    let options = SearchOptions {
        date: SearchDate::Month,
        length: SearchLength::Medium,
        ..SearchOptions::default()
    };
    let taste = Taste::default();
    let preferences = Recommendations {
        duration: RecommendationDuration::Medium,
        muted: "promo".into(),
        ..Recommendations::default()
    };
    let searches = std::cell::RefCell::new(Vec::new());
    let videos = search_topic_pages(
        &CandidateLookup::default(),
        "synthetic",
        options,
        &consent,
        |videos| has_eligible_candidates(videos, &taste, &preferences),
        |key| {
            let CandidateKey::Topic { options, .. } = key else {
                unreachable!()
            };
            searches.borrow_mut().push(options);
            let mut video = Video::from_id("synthetic".into());
            video.duration = Some(270.0);
            video.title = if options.date == SearchDate::Month {
                "Muted promo".into()
            } else {
                "Useful video".into()
            };
            std::future::ready(Ok(vec![video]))
        },
    )
    .await
    .unwrap();
    assert_eq!(videos[0].title, "Useful video");
    assert_eq!(
        searches.into_inner(),
        [
            options,
            SearchOptions {
                date: SearchDate::Any,
                ..options
            }
        ]
    );
}

#[tokio::test]
async fn local_recommendations_rerank_seed_and_topic_cache_without_fetching() {
    use youtfast_logic::recommend::{Seed, Taste};
    use youtfast_storage::settings::{
        RecommendationChannels, RecommendationPriority, RecommendationTopic, Recommendations,
    };

    let candidates = CandidateLookup::default();
    let seeds = vec![Seed {
        id: "seed".into(),
        weight: 1.0,
    }];
    let mut preferences = Recommendations {
        topics: vec![RecommendationTopic::Science],
        ..Recommendations::default()
    };
    let fetches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let fetch = {
        let count = fetches.clone();
        move |key| {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let mut video = match key {
                CandidateKey::Seed { .. } => Video::from_id("related".into()),
                CandidateKey::Topic { .. } => Video::from_id("topic".into()),
            };
            video.title = if video.id == "topic" {
                "Promo"
            } else {
                "Useful"
            }
            .into();
            std::future::ready(Ok(vec![video]))
        }
    };
    let videos = local_recommendations(
        &candidates,
        seeds.clone(),
        Taste::default(),
        &preferences,
        &TopicSearchConsent::granted(),
        Instant::now() + LOAD_DEADLINE,
        fetch.clone(),
    )
    .await
    .unwrap();
    assert_eq!(fetches.load(std::sync::atomic::Ordering::Relaxed), 2);
    assert_eq!(videos.len(), 2);
    let candidates = CandidateLookup {
        cache_mode: RecommendationCacheMode::CacheOnly,
        ..candidates
    };
    preferences.channels = RecommendationChannels::Discover;
    preferences.priority = RecommendationPriority::FewerViews;
    preferences.interests = "useful".into(); // Local boost only; search is not opted in.
    preferences.muted = "promo".into();
    let videos = local_recommendations(
        &candidates,
        seeds,
        Taste::default(),
        &preferences,
        &TopicSearchConsent::granted(),
        Instant::now() + LOAD_DEADLINE,
        fetch,
    )
    .await
    .unwrap();
    assert_eq!(
        fetches.load(std::sync::atomic::Ordering::Relaxed),
        2,
        "local ranking must not fetch candidates"
    );
    assert_eq!(
        videos
            .iter()
            .map(|video| video.id.as_str())
            .collect::<Vec<_>>(),
        ["related"]
    );
}

#[tokio::test]
async fn local_recommendations_fetch_only_new_topics_and_ignore_deselected_pages() {
    use youtfast_logic::recommend::Taste;
    use youtfast_storage::settings::{RecommendationTopic, Recommendations};

    let candidates = CandidateLookup::default();
    let mut preferences = Recommendations {
        topics: vec![RecommendationTopic::Science, RecommendationTopic::Music],
        ..Recommendations::default()
    };
    let fetched_queries = Arc::new(std::sync::Mutex::new(Vec::new()));
    let fetch = {
        let fetched_queries = fetched_queries.clone();
        move |key| {
            let CandidateKey::Topic { query, .. } = key else {
                unreachable!()
            };
            fetched_queries.lock().unwrap().push(query.clone());
            std::future::ready(Ok(vec![Video::from_id(query)]))
        }
    };
    let initial = local_recommendations(
        &candidates,
        Vec::new(),
        Taste::default(),
        &preferences,
        &TopicSearchConsent::granted(),
        Instant::now() + LOAD_DEADLINE,
        fetch.clone(),
    )
    .await
    .unwrap();
    assert_eq!(initial.len(), 2);
    fetched_queries.lock().unwrap().clear();
    preferences.topics = vec![RecommendationTopic::Music, RecommendationTopic::Gaming];
    let updated = local_recommendations(
        &candidates,
        Vec::new(),
        Taste::default(),
        &preferences,
        &TopicSearchConsent::granted(),
        Instant::now() + LOAD_DEADLINE,
        fetch.clone(),
    )
    .await
    .unwrap();
    assert_eq!(
        *fetched_queries.lock().unwrap(),
        [RecommendationTopic::Gaming.search_query()]
    );
    assert_eq!(updated.len(), 2);
    assert!(
        updated
            .iter()
            .any(|video| video.id == RecommendationTopic::Gaming.search_query())
    );
    assert!(
        updated
            .iter()
            .any(|video| video.id == RecommendationTopic::Music.search_query())
    );
    assert!(
        updated
            .iter()
            .all(|video| video.id != RecommendationTopic::Science.search_query())
    );

    preferences.topics.push(RecommendationTopic::History);
    fetched_queries.lock().unwrap().clear();
    let revoked = TopicSearchConsent::granted();
    revoked.clone().revoke();
    let videos = local_recommendations(
        &candidates,
        Vec::new(),
        Taste::default(),
        &preferences,
        &revoked,
        Instant::now() + LOAD_DEADLINE,
        fetch,
    )
    .await
    .unwrap();
    assert!(videos.is_empty(), "revoked topic must not use cached pages");
    assert!(
        fetched_queries.lock().unwrap().is_empty(),
        "revoked topic must not fetch"
    );
}

#[tokio::test]
async fn candidate_lookup_does_not_store_errors() {
    let candidates = CandidateLookup::default();
    let key = CandidateKey::Seed { id: "seed".into() };
    let result = candidates
        .get_or_fetch(key.clone(), |_| std::future::ready(Err("failed".into())))
        .await;
    assert_eq!(result.unwrap_err(), "failed");
    assert!(candidates.cache.get(&key).is_none());
}

#[tokio::test]
async fn explicit_retry_fetches_an_uncached_fallback_after_it_failed() {
    use innertube::{SearchDate, SearchOptions};

    let candidates = CandidateLookup::default();
    let consent = TopicSearchConsent::granted();
    let month = SearchOptions {
        date: SearchDate::Month,
        ..SearchOptions::default()
    };
    let starts = std::cell::RefCell::new(Vec::new());
    let fetch = |key| {
        let CandidateKey::Topic { options, .. } = key else {
            unreachable!()
        };
        let mut starts = starts.borrow_mut();
        starts.push(options.date);
        std::future::ready(match (options.date, starts.len()) {
            (SearchDate::Month, 1) => Ok(vec![Video::from_id("unusable".into())]),
            (SearchDate::Any, 2) => Err("Could not load search results".into()),
            (SearchDate::Any, 3) => Ok(vec![Video::from_id("usable".into())]),
            other => panic!("unexpected request: {other:?}"),
        })
    };
    let load = || {
        search_topic_pages(
            &candidates,
            "synthetic",
            month,
            &consent,
            |videos| videos.iter().any(|video| video.id == "usable"),
            fetch,
        )
    };
    assert_eq!(load().await.unwrap_err(), "Could not load search results");
    assert_eq!(load().await.unwrap()[0].id, "usable");
    assert_eq!(
        starts.into_inner(),
        [SearchDate::Month, SearchDate::Any, SearchDate::Any]
    );
}

#[tokio::test]
async fn cached_month_page_uses_only_cached_fallback_after_ranking_change() {
    use youtfast_logic::recommend::Taste;
    use youtfast_storage::settings::{
        RecommendationPriority, RecommendationTopic, Recommendations,
    };

    let candidates = CandidateLookup::default();
    let mut preferences = Recommendations {
        topics: vec![RecommendationTopic::Science],
        priority: RecommendationPriority::Recent,
        ..Recommendations::default()
    };
    let consent = TopicSearchConsent::granted();
    let initial = local_recommendations(
        &candidates, Vec::new(), Taste::default(), &preferences, &consent, Instant::now() + LOAD_DEADLINE, |key| {
            assert!(matches!(key, CandidateKey::Topic { options, .. } if options.date == innertube::SearchDate::Month));
            let mut promo = Video::from_id("promo".into());
            promo.title = "Promo".into();
            std::future::ready(Ok(vec![promo]))
        },
    ).await.unwrap();
    assert_eq!(initial[0].id, "promo");

    preferences.muted = "promo".into();
    let candidates = CandidateLookup {
        cache_mode: RecommendationCacheMode::CacheOnly,
        ..candidates
    };
    let ranking_only =
        |_| std::future::ready(Err("cached Month page must not fetch an Any page".into()));
    let reranked = local_recommendations(
        &candidates,
        Vec::new(),
        Taste::default(),
        &preferences,
        &consent,
        Instant::now() + LOAD_DEADLINE,
        ranking_only,
    )
    .await
    .unwrap();
    assert!(reranked.is_empty());

    let fallback = CandidateKey::Topic {
        query: RecommendationTopic::Science.search_query().into(),
        options: relaxed_topic_search_options(topic_search_options(&preferences)).unwrap(),
    };
    candidates
        .cache
        .store(fallback, Arc::from([Video::from_id("cached_any".into())]));
    let reranked = local_recommendations(
        &candidates,
        Vec::new(),
        Taste::default(),
        &preferences,
        &consent,
        Instant::now() + LOAD_DEADLINE,
        ranking_only,
    )
    .await
    .unwrap();
    assert_eq!(reranked[0].id, "cached_any");
}

#[test]
fn topic_search_options_forward_duration_and_recency_to_youtube() {
    use youtfast_storage::settings::{
        RecommendationDuration, RecommendationPriority, Recommendations,
    };

    let defaults = topic_search_options(&Recommendations::default());
    assert_eq!(defaults.kind, innertube::SearchKind::Videos);
    assert_eq!(defaults.length, innertube::SearchLength::Any);
    assert_eq!(defaults.date, innertube::SearchDate::Any);
    assert_eq!(defaults.order, innertube::SearchOrder::Relevance);

    let long_recent = topic_search_options(&Recommendations {
        duration: RecommendationDuration::Long,
        priority: RecommendationPriority::Recent,
        ..Recommendations::default()
    });
    assert_eq!(long_recent.length, innertube::SearchLength::Long);
    assert_eq!(long_recent.date, innertube::SearchDate::Month);
    assert_eq!(long_recent.order, innertube::SearchOrder::Relevance);
    let relaxed = relaxed_topic_search_options(long_recent).expect("recent date relaxes");
    assert_eq!(relaxed.length, innertube::SearchLength::Long);
    assert_eq!(relaxed.date, innertube::SearchDate::Any);
    assert_eq!(relaxed_topic_search_options(defaults), None);

    let short = topic_search_options(&Recommendations {
        duration: RecommendationDuration::Short,
        ..Recommendations::default()
    });
    assert_eq!(short.length, innertube::SearchLength::Short);
}

#[tokio::test]
async fn partial_local_recommendations_emit_before_slow_seeds_finish() {
    use youtfast_logic::recommend::{Seed, Taste};
    use youtfast_storage::settings::Recommendations;

    let (release_slow, slow_gate) = tokio::sync::oneshot::channel::<()>();
    let slow_gate = Arc::new(tokio::sync::Mutex::new(Some(slow_gate)));
    let (partial_tx, mut partial_rx) = tokio::sync::mpsc::unbounded_channel();
    let seeds: Vec<Seed> = (0..4)
        .map(|i| Seed {
            id: format!("seed-{i}"),
            weight: 1.0 / (1.0 + i as f64),
        })
        .collect();
    let task = tokio::spawn(async move {
        local_recommendations_gated(
            None,
            &CandidateLookup::default(),
            seeds,
            Taste::default(),
            &Recommendations::default(),
            &TopicSearchConsent::granted(),
            Instant::now() + LOAD_DEADLINE,
            move |videos| {
                let _ = partial_tx.send(videos);
            },
            move |key| {
                let slow_gate = slow_gate.clone();
                async move {
                    let CandidateKey::Seed { id, .. } = key else {
                        unreachable!()
                    };
                    if id == "seed-3"
                        && let Some(gate) = slow_gate.lock().await.take()
                    {
                        let _ = gate.await;
                    }
                    Ok(vec![Video::from_id(format!("vid-{id}"))])
                }
            },
        )
        .await
    });

    let partial = tokio::time::timeout(Duration::from_secs(2), partial_rx.recv())
        .await
        .expect("partial batch should arrive before slow seed finishes")
        .expect("partial videos should be emitted");
    assert_eq!(partial.len(), 3);
    assert!(partial.iter().all(|v| v.id != "vid-seed-3"));

    release_slow.send(()).unwrap();
    let final_videos = task.await.unwrap().unwrap();
    assert_eq!(final_videos.len(), 4);
    assert!(final_videos.iter().any(|v| v.id == "vid-seed-3"));
    assert!(
        partial_rx.try_recv().is_err(),
        "at most one partial batch should be emitted"
    );
}

#[tokio::test]
async fn stale_persisted_cache_serves_immediate_preview_while_refreshing() {
    use youtfast_logic::recommend::{Seed, Taste};
    use youtfast_storage::recommendations::{
        CachedCandidateKey, CachedCandidatePage, RecommendationCacheSnapshot, VERSION,
    };
    use youtfast_storage::settings::Recommendations;

    let dir = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .join("target")
        .join(format!("rec-stale-swr-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("recommendations.json");
    let stale_snapshot = RecommendationCacheSnapshot {
        version: VERSION,
        pages: vec![CachedCandidatePage {
            key: CachedCandidateKey::Seed {
                id: "seed-0".into(),
            },
            videos: vec![Video::from_id("stale-video".into())],
            stored_at: youtfast_core::util::now() - 2 * 60 * 60,
        }],
    };
    youtfast_storage::recommendations::save(&path, &stale_snapshot).unwrap();

    let cache = Arc::new(RecommendationCache::default());
    cache.load_from_disk(&path);
    // CacheOnly ranking edits must still see stale cached candidates
    // instead of blanking For you.
    let cache_only_lookup = CandidateLookup {
        cache: cache.clone(),
        cache_mode: RecommendationCacheMode::CacheOnly,
        fetched_any: Arc::new(AtomicBool::new(false)),
    };
    let reranked = local_recommendations(
        &cache_only_lookup,
        vec![Seed {
            id: "seed-0".into(),
            weight: 1.0,
        }],
        Taste::default(),
        &Recommendations::default(),
        &TopicSearchConsent::granted(),
        Instant::now() + LOAD_DEADLINE,
        |_| std::future::ready(Err("CacheOnly must not fetch".into())),
    )
    .await
    .unwrap();
    assert_eq!(reranked[0].id, "stale-video");

    let candidates = CandidateLookup {
        cache: cache.clone(),
        cache_mode: RecommendationCacheMode::PreferCache,
        fetched_any: Arc::new(AtomicBool::new(false)),
    };

    let (release_fetch, fetch_gate) = tokio::sync::oneshot::channel::<()>();
    let fetch_gate = Arc::new(tokio::sync::Mutex::new(Some(fetch_gate)));
    let (partial_tx, mut partial_rx) = tokio::sync::mpsc::unbounded_channel();
    let seeds = vec![Seed {
        id: "seed-0".into(),
        weight: 1.0,
    }];
    let lookup_for_task = candidates.clone();
    let task = tokio::spawn(async move {
        local_recommendations_gated(
            None,
            &lookup_for_task,
            seeds,
            Taste::default(),
            &Recommendations::default(),
            &TopicSearchConsent::granted(),
            Instant::now() + LOAD_DEADLINE,
            move |videos| {
                let _ = partial_tx.send(videos);
            },
            move |_| {
                let fetch_gate = fetch_gate.clone();
                async move {
                    if let Some(gate) = fetch_gate.lock().await.take() {
                        let _ = gate.await;
                    }
                    Ok(vec![Video::from_id("fresh-video".into())])
                }
            },
        )
        .await
    });

    let preview = tokio::time::timeout(Duration::from_secs(2), partial_rx.recv())
        .await
        .expect("stale preview should arrive before network completes")
        .expect("stale preview should be emitted");
    assert_eq!(preview[0].id, "stale-video");

    release_fetch.send(()).unwrap();
    let final_videos = task.await.unwrap().unwrap();
    assert_eq!(final_videos[0].id, "fresh-video");
    assert!(candidates.fetched_any.load(Ordering::Relaxed));

    // Explicit Refresh bypasses the now-fresh cache entry.
    let refresh_lookup = CandidateLookup {
        cache,
        cache_mode: RecommendationCacheMode::Refresh,
        fetched_any: Arc::new(AtomicBool::new(false)),
    };
    let refreshed = local_recommendations_gated(
        None,
        &refresh_lookup,
        vec![Seed {
            id: "seed-0".into(),
            weight: 1.0,
        }],
        Taste::default(),
        &Recommendations::default(),
        &TopicSearchConsent::granted(),
        Instant::now() + LOAD_DEADLINE,
        |_| {},
        |_| std::future::ready(Ok(vec![Video::from_id("refreshed-video".into())])),
    )
    .await
    .unwrap();
    assert_eq!(refreshed[0].id, "refreshed-video");
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn revoked_topic_consent_does_not_trigger_network_or_paused_error() {
    use youtfast_logic::recommend::{Seed, Taste};
    use youtfast_storage::settings::{RecommendationTopic, Recommendations};
    use youtfast_youtube::backoff::{RequestGate, RequestIntent};

    let gate = RequestGate::default();
    gate.begin(RequestIntent::Background)
        .unwrap()
        .limited(Some(Duration::from_secs(120)));
    let paused_client =
        innertube::Client::with_gate(innertube::http(), gate).expect("paused client");

    let cache = Arc::new(RecommendationCache::default());
    cache.store(
        CandidateKey::Seed {
            id: "seed-0".into(),
        },
        Arc::from([Video::from_id("cached-seed".into())]),
    );
    let revoked = TopicSearchConsent::granted();
    revoked.clone().revoke();
    let lookup = CandidateLookup {
        cache,
        cache_mode: RecommendationCacheMode::PreferCache,
        fetched_any: Arc::new(AtomicBool::new(false)),
    };
    let videos = local_recommendations_gated(
        Some(&paused_client),
        &lookup,
        vec![Seed {
            id: "seed-0".into(),
            weight: 1.0,
        }],
        Taste::default(),
        &Recommendations {
            topics: vec![RecommendationTopic::Science],
            ..Recommendations::default()
        },
        &revoked,
        Instant::now() + LOAD_DEADLINE,
        |_| {},
        |_| std::future::ready(Err("revoked topic must not trigger network".into())),
    )
    .await
    .unwrap();
    assert_eq!(videos[0].id, "cached-seed");
}
