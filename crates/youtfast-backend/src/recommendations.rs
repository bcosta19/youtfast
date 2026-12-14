//! Local and account recommendations, candidate search and incremental ranking.

use crate::loading::LOAD_OVERDUE;
use crate::recommendation_cache::{CandidateKey, RecommendationCache};
use crate::recommendation_requests::RecommendationRequests;
use crate::{
    Context, Event, ForYouRequest, Payload, RecommendationCacheMode, Slot, TopicSearchConsent,
    YouTubeRequestStatus,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::time::Instant;
use youtfast_core::model::{PageItems, Video};
use youtfast_youtube::innertube::{self, Client};

/// Leave time to rank and deliver the completed candidate batches.
const RECOMMENDATION_RANK_BUDGET: Duration = Duration::from_secs(1);
/// Emit one early local recommendation batch once this many non-empty
/// candidate pages have arrived (matching the first wave of `MAX_IN_FLIGHT`)
/// while slower lookups are still running.
const PARTIAL_READY_BATCHES: usize = 3;

pub(super) async fn for_you(
    context: &Context,
    request: ForYouRequest,
    deadline: Option<Instant>,
    worker: &Context,
    slot: Slot,
    generation: u64,
) -> Result<Payload, String> {
    let rp = &context.rp;
    let ForYouRequest {
        account,
        cache_mode,
        seeds,
        taste,
        preferences,
        topic_search_consent,
    } = request;
    if account {
        match innertube::recommended(rp).await {
            Ok((videos, more)) if !videos.is_empty() => {
                return Ok(Payload::ForYou {
                    videos,
                    more,
                    from_account: true,
                    partial: false,
                });
            }
            Ok(_) => log::info!("the account has no recommendations; making some here"),
            Err(error) if error == youtfast_core::privacy::YOUTUBE_RATE_LIMITED => {
                return Err(error);
            }
            Err(error) => log::warn!("the account's recommendations failed: {error}"),
        }
    }
    let rp = rp.clone();
    let public = rp.public_client();
    let requests = context.recommendation_requests.clone();
    let consent = topic_search_consent.clone();
    let candidate_deadline = deadline.expect("For you has a deadline") - RECOMMENDATION_RANK_BUDGET;
    let latest_start = candidate_deadline - innertube::client::REQUEST_TIMEOUT;
    let partial_worker = worker.clone();
    let lookup = CandidateLookup {
        cache: context.recommendation_cache.clone(),
        cache_mode,
        fetched_any: Arc::new(AtomicBool::new(false)),
    };
    let videos = local_recommendations_gated(
        Some(&rp),
        &lookup,
        seeds,
        taste,
        &preferences,
        &topic_search_consent,
        candidate_deadline,
        move |videos| {
            partial_worker.send(Event::Loaded {
                slot,
                generation,
                result: Ok(Payload::ForYou {
                    videos,
                    more: None,
                    from_account: false,
                    partial: true,
                }),
            });
        },
        move |key| {
            fetch_recommendation_candidate(
                public.clone(),
                requests.clone(),
                consent.clone(),
                key,
                latest_start,
            )
        },
    )
    .await?;
    if lookup.fetched_any.load(Ordering::Relaxed) {
        let cache = context.recommendation_cache.clone();
        let path = context.dirs.recommendations_cache();
        tokio::task::spawn_blocking(move || {
            cache.save_to_disk(&path);
        });
    }
    Ok(Payload::ForYou {
        videos,
        more: None,
        from_account: false,
        partial: false,
    })
}

/// Maps local recommendation duration and priority preferences onto YouTube
/// search options so topic discovery fetches matching candidates directly.
fn topic_search_options(
    preferences: &youtfast_storage::settings::Recommendations,
) -> innertube::SearchOptions {
    use youtfast_storage::settings::{RecommendationDuration, RecommendationPriority};
    let length = match preferences.duration {
        RecommendationDuration::Any => innertube::SearchLength::Any,
        RecommendationDuration::Short => innertube::SearchLength::Short,
        RecommendationDuration::Medium => innertube::SearchLength::Medium,
        RecommendationDuration::Long => innertube::SearchLength::Long,
    };
    let date = match preferences.priority {
        RecommendationPriority::Recent => innertube::SearchDate::Month,
        RecommendationPriority::Balanced | RecommendationPriority::FewerViews => {
            innertube::SearchDate::Any
        }
    };
    innertube::SearchOptions {
        kind: innertube::SearchKind::Videos,
        order: innertube::SearchOrder::Relevance,
        date,
        length,
        live: false,
    }
}

/// Drops a strict upload-date filter when a narrow topic query returns no usable candidates,
/// keeping the chosen duration constraint intact.
fn relaxed_topic_search_options(
    options: innertube::SearchOptions,
) -> Option<innertube::SearchOptions> {
    (options.date != innertube::SearchDate::Any).then_some(innertube::SearchOptions {
        date: innertube::SearchDate::Any,
        ..options
    })
}

async fn fetch_recommendation_candidate(
    public: Client,
    requests: Arc<RecommendationRequests>,
    consent: TopicSearchConsent,
    key: CandidateKey,
    latest_start: Instant,
) -> Result<Vec<Video>, String> {
    match key {
        // Seed lookups always use the signed-out client so cached candidate
        // pages stay public and independent of the active account session.
        CandidateKey::Seed { id } => requests
            .fetch(latest_start, innertube::details(&public, &id))
            .await
            .map(|details| details.related),
        CandidateKey::Topic { query, options } => {
            // Presets and opted-in interests always use a signed-out client derived from the
            // shared YouTube request gate.
            let (items, _) = requests
                .fetch(latest_start, async {
                    // Waiting for the limiter does not authorize a search.
                    if !consent.is_current() {
                        return Err("Topic search authorization was revoked".to_owned());
                    }
                    innertube::search_filtered(&public, &query, options).await
                })
                .await?;
            Ok(match items {
                PageItems::Videos(mut videos) => {
                    videos.truncate(25);
                    videos
                }
                _ => Vec::new(),
            })
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct CandidateLookup {
    cache: Arc<RecommendationCache>,
    cache_mode: RecommendationCacheMode,
    fetched_any: Arc<AtomicBool>,
}

impl CandidateLookup {
    async fn get_or_fetch<F: Future<Output = Result<Vec<Video>, String>>>(
        &self,
        key: CandidateKey,
        fetch: impl FnOnce(CandidateKey) -> F,
    ) -> Result<Arc<[Video]>, String> {
        if self.cache_mode != RecommendationCacheMode::Refresh {
            if let Some(videos) = self.cache.get(&key) {
                return Ok(videos);
            }
            if self.cache_mode == RecommendationCacheMode::CacheOnly {
                return Ok(self.cache.get_stale(&key).unwrap_or_else(|| Arc::from([])));
            }
        }
        let videos: Arc<[Video]> = fetch(key.clone()).await?.into();
        self.cache.store(key, Arc::clone(&videos));
        self.fetched_any.store(true, Ordering::Relaxed);
        Ok(videos)
    }

    fn cached_preview(
        &self,
        seeds: &[youtfast_logic::recommend::Seed],
        topic_work: &[(usize, String)],
        options: innertube::SearchOptions,
        ranking: &RankingContext<'_>,
    ) -> Option<Vec<Video>> {
        let mut history_related = Vec::new();
        for seed in seeds {
            let key = CandidateKey::Seed {
                id: seed.id.clone(),
            };
            if let Some(videos) = self.cache.get_stale(&key) {
                history_related.push((seed.weight, videos));
            }
        }
        let mut topic_batches = Vec::new();
        if ranking.topic_search_consent.is_current() {
            for (index, query) in topic_work {
                let primary_key = CandidateKey::Topic {
                    query: query.clone(),
                    options,
                };
                let mut chosen = self.cache.get_stale(&primary_key);
                if let Some(fallback_options) = relaxed_topic_search_options(options)
                    && !chosen.as_deref().is_some_and(|videos| {
                        youtfast_logic::recommend::has_eligible_candidates(
                            videos,
                            ranking.taste,
                            ranking.preferences,
                        )
                    })
                    && let Some(fallback) = self.cache.get_stale(&CandidateKey::Topic {
                        query: query.clone(),
                        options: fallback_options,
                    })
                {
                    chosen = Some(fallback);
                }
                if let Some(videos) = chosen {
                    topic_batches.push((*index, videos));
                }
            }
        }
        if history_related.is_empty() && topic_batches.is_empty() {
            return None;
        }
        let videos = rank_snapshot(&history_related, &topic_batches, ranking);
        (!videos.is_empty()).then_some(videos)
    }
}

pub(super) async fn search_topic_pages<F: Future<Output = Result<Vec<Video>, String>>>(
    candidates: &CandidateLookup,
    query: &str,
    options: innertube::SearchOptions,
    consent: &TopicSearchConsent,
    has_eligible: impl Fn(&[Video]) -> bool,
    fetch: impl Fn(CandidateKey) -> F,
) -> Result<Arc<[Video]>, String> {
    let key = |options| CandidateKey::Topic {
        query: query.to_owned(),
        options,
    };
    let request = async |options| {
        tokio::select! {
            biased;
            () = consent.revoked() => Ok(Arc::from([])),
            result = candidates.get_or_fetch(key(options), &fetch) => result,
        }
    };
    let videos = request(options).await?;
    if let Some(fallback) = relaxed_topic_search_options(options)
        && !has_eligible(&videos)
    {
        return request(fallback).await;
    }
    Ok(videos)
}

enum LocalCandidateBatch {
    History(f64, Result<Arc<[Video]>, String>),
    Topic(usize, Result<Arc<[Video]>, String>),
}

/// The seeds' related videos and any active topic searches share a paced request
/// budget. A failing source is skipped if any usable videos remain.
#[cfg(test)]
async fn local_recommendations<F, Fut>(
    candidates: &CandidateLookup,
    seeds: Vec<youtfast_logic::recommend::Seed>,
    taste: youtfast_logic::recommend::Taste,
    preferences: &youtfast_storage::settings::Recommendations,
    topic_search_consent: &TopicSearchConsent,
    deadline: Instant,
    fetch: F,
) -> Result<Vec<Video>, String>
where
    F: Fn(CandidateKey) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Vec<Video>, String>> + Send,
{
    local_recommendations_gated(
        None,
        candidates,
        seeds,
        taste,
        preferences,
        topic_search_consent,
        deadline,
        |_| {},
        fetch,
    )
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper separating optional YouTube circuit probing and partial streaming from unit-tested recommendation ranking"
)]
async fn local_recommendations_gated<F, Fut>(
    rp: Option<&Client>,
    candidates: &CandidateLookup,
    seeds: Vec<youtfast_logic::recommend::Seed>,
    taste: youtfast_logic::recommend::Taste,
    preferences: &youtfast_storage::settings::Recommendations,
    topic_search_consent: &TopicSearchConsent,
    deadline: Instant,
    mut on_partial: impl FnMut(Vec<Video>),
    fetch: F,
) -> Result<Vec<Video>, String>
where
    F: Fn(CandidateKey) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Vec<Video>, String>> + Send,
{
    let now = youtfast_core::util::now();
    let queries: Vec<String> = preferences
        .topic_queries(!seeds.is_empty())
        .into_iter()
        .map(str::to_owned)
        .collect();
    if seeds.is_empty() && queries.is_empty() {
        return Ok(Vec::new());
    }
    let options = topic_search_options(preferences);
    let taste = Arc::new(taste);
    let fetch = Arc::new(fetch);

    let mut topic_work: Vec<(usize, String)> = queries.into_iter().enumerate().collect();
    let mut seed_work = seeds;
    let mut precollected = Vec::new();

    let ranking = RankingContext {
        taste: &taste,
        preferences,
        now,
        topic_search_consent,
    };

    let topic_needs_network = |query: &str| {
        if !ranking.topic_search_consent.is_current() {
            return false;
        }
        if candidates.cache_mode == RecommendationCacheMode::Refresh {
            return true;
        }
        let Some(primary) = candidates.cache.get(&CandidateKey::Topic {
            query: query.to_owned(),
            options,
        }) else {
            return true;
        };
        if let Some(fallback) = relaxed_topic_search_options(options)
            && !youtfast_logic::recommend::has_eligible_candidates(
                &primary,
                ranking.taste,
                ranking.preferences,
            )
        {
            return candidates
                .cache
                .get(&CandidateKey::Topic {
                    query: query.to_owned(),
                    options: fallback,
                })
                .is_none();
        }
        false
    };
    let seed_needs_network = |id: &str| {
        candidates.cache_mode == RecommendationCacheMode::Refresh
            || candidates
                .cache
                .get(&CandidateKey::Seed { id: id.to_owned() })
                .is_none()
    };

    let needs_network = match candidates.cache_mode {
        RecommendationCacheMode::CacheOnly => false,
        RecommendationCacheMode::Refresh | RecommendationCacheMode::PreferCache => {
            topic_work
                .iter()
                .any(|(_, query)| topic_needs_network(query))
                || seed_work.iter().any(|seed| seed_needs_network(&seed.id))
        }
    };

    let mut preview_emitted = false;
    if candidates.cache_mode == RecommendationCacheMode::PreferCache
        && needs_network
        && let Some(preview) = candidates.cached_preview(&seed_work, &topic_work, options, &ranking)
    {
        on_partial(preview);
        preview_emitted = true;
    }

    if needs_network && let Some(rp) = rp {
        rp.check_paused().map_err(innertube::text)?;
        // When the circuit is half-open, probe with one uncached candidate
        // first and fan out the rest only if the probe succeeds.
        if rp.gate().status() != YouTubeRequestStatus::Ready {
            if let Some(pos) = topic_work
                .iter()
                .position(|(_, query)| topic_needs_network(query))
            {
                let (index, query) = topic_work.remove(pos);
                let videos = search_topic_pages(
                    candidates,
                    &query,
                    options,
                    topic_search_consent,
                    |videos| {
                        youtfast_logic::recommend::has_eligible_candidates(
                            videos,
                            &taste,
                            preferences,
                        )
                    },
                    |key| fetch(key),
                )
                .await;
                rp.check_paused().map_err(innertube::text)?;
                precollected.push(LocalCandidateBatch::Topic(index, videos));
            } else if let Some(pos) = seed_work
                .iter()
                .position(|seed| seed_needs_network(&seed.id))
            {
                let seed = seed_work.remove(pos);
                let key = CandidateKey::Seed { id: seed.id };
                let related = candidates.get_or_fetch(key, |key| fetch(key)).await;
                rp.check_paused().map_err(innertube::text)?;
                precollected.push(LocalCandidateBatch::History(seed.weight, related));
            }
        }
    }

    let mut tasks = tokio::task::JoinSet::new();
    for batch in precollected {
        tasks.spawn(std::future::ready(batch));
    }
    for (index, query) in topic_work {
        let candidates = candidates.clone();
        let fetch = fetch.clone();
        let consent = topic_search_consent.clone();
        let taste = taste.clone();
        let preferences = preferences.clone();
        tasks.spawn(async move {
            let videos = search_topic_pages(
                &candidates,
                &query,
                options,
                &consent,
                |videos| {
                    youtfast_logic::recommend::has_eligible_candidates(videos, &taste, &preferences)
                },
                |key| fetch(key),
            )
            .await;
            LocalCandidateBatch::Topic(index, videos)
        });
    }
    for seed in seed_work {
        let candidates = candidates.clone();
        let fetch = fetch.clone();
        tasks.spawn(async move {
            let key = CandidateKey::Seed { id: seed.id };
            let related = candidates.get_or_fetch(key, |key| fetch(key)).await;
            LocalCandidateBatch::History(seed.weight, related)
        });
    }

    rank_local_candidates_with_partial(tasks, &ranking, deadline, preview_emitted, on_partial).await
}

struct RankingContext<'a> {
    taste: &'a youtfast_logic::recommend::Taste,
    preferences: &'a youtfast_storage::settings::Recommendations,
    now: i64,
    topic_search_consent: &'a TopicSearchConsent,
}

fn rank_snapshot(
    history_related: &[(f64, Arc<[Video]>)],
    topic_batches: &[(usize, Arc<[Video]>)],
    ranking: &RankingContext<'_>,
) -> Vec<Video> {
    let mut history_sorted = history_related.to_vec();
    history_sorted.sort_by(|a, b| b.0.total_cmp(&a.0));
    let topics: Vec<Arc<[Video]>> = if ranking.topic_search_consent.is_current() {
        let mut sorted = topic_batches.to_vec();
        sorted.sort_by_key(|(index, _)| *index);
        sorted.into_iter().map(|(_, videos)| videos).collect()
    } else {
        Vec::new()
    };
    youtfast_logic::recommend::rank_combined(
        &history_sorted,
        &topics,
        ranking.taste,
        ranking.preferences,
        ranking.now,
    )
}

#[cfg(test)]
async fn rank_local_candidates(
    tasks: tokio::task::JoinSet<LocalCandidateBatch>,
    taste: &youtfast_logic::recommend::Taste,
    preferences: &youtfast_storage::settings::Recommendations,
    now: i64,
    topic_search_consent: &TopicSearchConsent,
    deadline: Instant,
) -> Result<Vec<Video>, String> {
    let ranking = RankingContext {
        taste,
        preferences,
        now,
        topic_search_consent,
    };
    rank_local_candidates_with_partial(tasks, &ranking, deadline, false, |_| {}).await
}

async fn rank_local_candidates_with_partial(
    mut tasks: tokio::task::JoinSet<LocalCandidateBatch>,
    ranking: &RankingContext<'_>,
    deadline: Instant,
    mut emitted_partial: bool,
    mut on_partial: impl FnMut(Vec<Video>),
) -> Result<Vec<Video>, String> {
    let mut failure = None;
    let mut topic_failure = None;
    let mut history_related = Vec::new();
    let mut topic_batches = Vec::new();
    let mut non_empty_batches = 0usize;
    loop {
        let done = match tokio::time::timeout_at(deadline, tasks.join_next()).await {
            Ok(Some(done)) => done,
            Ok(None) => break,
            Err(_) => {
                failure.get_or_insert_with(|| LOAD_OVERDUE.to_owned());
                break;
            }
        };
        match done {
            Ok(LocalCandidateBatch::History(weight, Ok(videos))) => {
                if !videos.is_empty() {
                    non_empty_batches += 1;
                }
                history_related.push((weight, videos));
            }
            Ok(LocalCandidateBatch::History(_, Err(error))) => {
                log::warn!("a seed's related videos failed: {error}");
                failure = Some(error);
            }
            Ok(LocalCandidateBatch::Topic(index, Ok(videos))) => {
                if !videos.is_empty() {
                    non_empty_batches += 1;
                }
                topic_batches.push((index, videos));
            }
            Ok(LocalCandidateBatch::Topic(_, Err(error))) => {
                topic_failure = Some(error);
            }
            Err(error) => log::warn!("a seed's lookup stopped: {error}"),
        }
        if !emitted_partial && !tasks.is_empty() && non_empty_batches >= PARTIAL_READY_BATCHES {
            let partial = rank_snapshot(&history_related, &topic_batches, ranking);
            if !partial.is_empty() {
                on_partial(partial);
                emitted_partial = true;
            }
        }
    }
    // The order the answers came in is not the seeds' or topics': keep both stable.
    history_related.sort_by(|a, b| b.0.total_cmp(&a.0));
    topic_batches.sort_by_key(|(index, _)| *index);
    let topics: Vec<Arc<[Video]>> = if !ranking.topic_search_consent.is_current() {
        Vec::new()
    } else {
        if topic_failure.is_some() {
            failure = topic_failure;
        }
        topic_batches
            .into_iter()
            .map(|(_, videos)| videos)
            .collect()
    };
    let videos = youtfast_logic::recommend::rank_combined(
        &history_related,
        &topics,
        ranking.taste,
        ranking.preferences,
        ranking.now,
    );
    if videos.is_empty()
        && let Some(error) = failure
    {
        return Err(error);
    }
    Ok(videos)
}

#[cfg(test)]
mod tests;
