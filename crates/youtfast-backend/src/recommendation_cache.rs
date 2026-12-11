//! Public candidate pages for local recommendations, kept in memory and
//! persisted as a disposable cache across restarts, before any local filtering
//! or ranking.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use youtfast_core::model::Video;
use youtfast_core::util;
use youtfast_storage::recommendations::{
    self, CachedCandidateKey, CachedCandidatePage, RecommendationCacheSnapshot,
};
use youtfast_youtube::innertube::{SearchDate, SearchLength, SearchOptions};

const CANDIDATE_CAPACITY: usize = recommendations::MAX_PAGES;
const CANDIDATE_TTL: Duration = Duration::from_secs(30 * 60);
/// Stale pages within this window can still supply an immediate preview while
/// fresh replacements are fetched in the background.
const STALE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// Tolerate minor wall-clock skew when reading persisted timestamps.
const MAX_FUTURE_SKEW_SECS: i64 = 5 * 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CandidateKey {
    Seed {
        id: String,
    },
    Topic {
        query: String,
        options: SearchOptions,
    },
}

#[derive(Default)]
pub(super) struct RecommendationCache {
    pages: Mutex<CandidatePages>,
    /// Serializes disk writes so concurrent recommendation loads cannot
    /// overwrite a newer snapshot with an older one.
    disk_write: Mutex<()>,
}

#[derive(Default)]
struct CandidatePages {
    pages: VecDeque<CandidatePage>,
}

struct CandidatePage {
    key: CandidateKey,
    videos: Arc<[Video]>,
    recorded_at: Instant,
    elapsed_at_load: Duration,
}

impl CandidatePage {
    fn age(&self, now: Instant) -> Duration {
        self.elapsed_at_load
            .saturating_add(now.saturating_duration_since(self.recorded_at))
    }
}

impl CandidatePages {
    fn get(&self, key: &CandidateKey, now: Instant) -> Option<Arc<[Video]>> {
        self.pages
            .iter()
            .find(|page| &page.key == key && page.age(now) < CANDIDATE_TTL)
            .map(|page| Arc::clone(&page.videos))
    }

    fn get_stale(&self, key: &CandidateKey, now: Instant) -> Option<Arc<[Video]>> {
        self.pages
            .iter()
            .find(|page| &page.key == key && page.age(now) < STALE_TTL)
            .map(|page| Arc::clone(&page.videos))
    }

    fn insert(&mut self, key: CandidateKey, videos: Arc<[Video]>, now: Instant) {
        self.insert_with_age(key, videos, now, Duration::ZERO);
    }

    fn insert_with_age(
        &mut self,
        key: CandidateKey,
        videos: Arc<[Video]>,
        now: Instant,
        elapsed_at_load: Duration,
    ) {
        self.pages
            .retain(|page| page.key != key && page.age(now) < STALE_TTL);
        if self.pages.len() == CANDIDATE_CAPACITY {
            self.pages.pop_front();
        }
        self.pages.push_back(CandidatePage {
            key,
            videos,
            recorded_at: now,
            elapsed_at_load,
        });
    }

    fn load_snapshot(
        &mut self,
        snapshot: RecommendationCacheSnapshot,
        now: Instant,
        now_unix: i64,
    ) {
        let stale_secs = STALE_TTL.as_secs() as i64;
        for entry in snapshot.pages {
            let delta = now_unix.saturating_sub(entry.stored_at);
            if delta < -MAX_FUTURE_SKEW_SECS || delta >= stale_secs {
                continue;
            }
            let age = Duration::from_secs(delta.max(0) as u64);
            let Some(key) = candidate_key_from_stored(entry.key) else {
                continue;
            };
            self.insert_with_age(key, entry.videos.into(), now, age);
        }
    }

    fn to_snapshot(&self, now: Instant, now_unix: i64) -> RecommendationCacheSnapshot {
        let pages = self
            .pages
            .iter()
            .filter_map(|page| {
                let age = page.age(now);
                if age >= STALE_TTL {
                    return None;
                }
                Some(CachedCandidatePage {
                    key: candidate_key_to_stored(&page.key),
                    videos: page.videos.to_vec(),
                    stored_at: now_unix.saturating_sub(age.as_secs() as i64),
                })
            })
            .collect();
        RecommendationCacheSnapshot {
            version: recommendations::VERSION,
            pages,
        }
    }
}

fn date_to_str(date: SearchDate) -> &'static str {
    match date {
        SearchDate::Any => "any",
        SearchDate::Hour => "hour",
        SearchDate::Day => "day",
        SearchDate::Week => "week",
        SearchDate::Month => "month",
        SearchDate::Year => "year",
    }
}

fn date_from_str(raw: &str) -> Option<SearchDate> {
    Some(match raw {
        "any" => SearchDate::Any,
        "hour" => SearchDate::Hour,
        "day" => SearchDate::Day,
        "week" => SearchDate::Week,
        "month" => SearchDate::Month,
        "year" => SearchDate::Year,
        _ => return None,
    })
}

fn length_to_str(length: SearchLength) -> &'static str {
    match length {
        SearchLength::Any => "any",
        SearchLength::Short => "short",
        SearchLength::Medium => "medium",
        SearchLength::Long => "long",
    }
}

fn length_from_str(raw: &str) -> Option<SearchLength> {
    Some(match raw {
        "any" => SearchLength::Any,
        "short" => SearchLength::Short,
        "medium" => SearchLength::Medium,
        "long" => SearchLength::Long,
        _ => return None,
    })
}

fn candidate_key_to_stored(key: &CandidateKey) -> CachedCandidateKey {
    match key {
        CandidateKey::Seed { id } => CachedCandidateKey::Seed { id: id.clone() },
        CandidateKey::Topic { query, options } => CachedCandidateKey::Topic {
            query: query.clone(),
            date: date_to_str(options.date).to_owned(),
            length: length_to_str(options.length).to_owned(),
        },
    }
}

fn candidate_key_from_stored(key: CachedCandidateKey) -> Option<CandidateKey> {
    match key {
        CachedCandidateKey::Seed { id } => Some(CandidateKey::Seed { id }),
        CachedCandidateKey::Topic {
            query,
            date,
            length,
        } => Some(CandidateKey::Topic {
            query,
            options: SearchOptions {
                date: date_from_str(&date)?,
                length: length_from_str(&length)?,
                ..SearchOptions::default()
            },
        }),
    }
}

impl RecommendationCache {
    pub(super) fn get(&self, key: &CandidateKey) -> Option<Arc<[Video]>> {
        self.pages.lock().unwrap().get(key, Instant::now())
    }

    pub(super) fn get_stale(&self, key: &CandidateKey) -> Option<Arc<[Video]>> {
        self.pages.lock().unwrap().get_stale(key, Instant::now())
    }

    pub(super) fn store(&self, key: CandidateKey, videos: Arc<[Video]>) {
        self.pages
            .lock()
            .unwrap()
            .insert(key, videos, Instant::now());
    }

    pub(super) fn load_from_disk(&self, path: &Path) {
        let Some(snapshot) = recommendations::load(path) else {
            return;
        };
        let now = Instant::now();
        let now_unix = util::now();
        self.pages
            .lock()
            .unwrap()
            .load_snapshot(snapshot, now, now_unix);
    }

    pub(super) fn save_to_disk(&self, path: &Path) {
        let _write_guard = self.disk_write.lock().unwrap();
        let snapshot = self
            .pages
            .lock()
            .unwrap()
            .to_snapshot(Instant::now(), util::now());
        if let Err(error) = recommendations::save(path, &snapshot) {
            log::warn!("could not save the recommendation cache: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed(id: impl Into<String>) -> CandidateKey {
        CandidateKey::Seed { id: id.into() }
    }

    fn topic(query: &str, date: SearchDate, length: SearchLength) -> CandidateKey {
        CandidateKey::Topic {
            query: query.into(),
            options: SearchOptions {
                date,
                length,
                ..SearchOptions::default()
            },
        }
    }

    #[test]
    fn candidate_cache_expires_at_ttl() {
        let mut pages = CandidatePages::default();
        let key = seed("seed");
        let now = Instant::now();
        pages.insert(key.clone(), Arc::from([]), now);
        assert!(
            pages
                .get(&key, now + CANDIDATE_TTL - Duration::from_secs(1))
                .is_some()
        );
        assert!(pages.get(&key, now + CANDIDATE_TTL).is_none());
        assert!(pages.get_stale(&key, now + CANDIDATE_TTL).is_some());
        assert!(pages.get_stale(&key, now + STALE_TTL).is_none());
    }

    #[test]
    fn candidate_cache_evicts_oldest_insert_even_when_recently_read() {
        let mut pages = CandidatePages::default();
        let now = Instant::now();
        for i in 0..CANDIDATE_CAPACITY {
            pages.insert(seed(i.to_string()), Arc::from([]), now);
        }
        assert!(pages.get(&seed("0"), now).is_some());
        pages.insert(seed("new"), Arc::from([]), now);
        assert_eq!(pages.pages.len(), CANDIDATE_CAPACITY);
        assert!(pages.get(&seed("0"), now).is_none());
        assert!(pages.get(&seed("1"), now).is_some());
        assert!(pages.get(&seed("new"), now).is_some());
    }

    #[test]
    fn candidate_cache_separates_topic_query_date_and_duration() {
        let mut pages = CandidatePages::default();
        let now = Instant::now();
        let variants = [
            topic("cats", SearchDate::Month, SearchLength::Short),
            topic("cats", SearchDate::Any, SearchLength::Short),
            topic("cats", SearchDate::Month, SearchLength::Medium),
            topic("dogs", SearchDate::Month, SearchLength::Short),
        ];
        for (i, key) in variants.iter().enumerate() {
            pages.insert(key.clone(), Arc::from([Video::from_id(i.to_string())]), now);
        }
        for (i, key) in variants.iter().enumerate() {
            assert_eq!(pages.get(key, now).unwrap()[0].id, i.to_string());
        }
    }

    #[test]
    fn snapshot_preserves_fresh_and_stale_ages_across_restarts() {
        let now = Instant::now();
        let now_unix = 1_700_000_000;
        let fresh_key = seed("fresh");
        let stale_key = topic("rust", SearchDate::Month, SearchLength::Long);
        let expired_key = seed("expired");
        let snapshot = RecommendationCacheSnapshot {
            version: recommendations::VERSION,
            pages: vec![
                CachedCandidatePage {
                    key: CachedCandidateKey::Seed { id: "fresh".into() },
                    videos: vec![Video::from_id("v-fresh".into())],
                    stored_at: now_unix - 10 * 60,
                },
                CachedCandidatePage {
                    key: CachedCandidateKey::Topic {
                        query: "rust".into(),
                        date: "month".into(),
                        length: "long".into(),
                    },
                    videos: vec![Video::from_id("v-stale".into())],
                    stored_at: now_unix - 2 * 60 * 60,
                },
                CachedCandidatePage {
                    key: CachedCandidateKey::Seed {
                        id: "expired".into(),
                    },
                    videos: vec![Video::from_id("v-old".into())],
                    stored_at: now_unix - 25 * 60 * 60,
                },
            ],
        };
        let mut pages = CandidatePages::default();
        pages.load_snapshot(snapshot, now, now_unix);
        assert_eq!(pages.get(&fresh_key, now).unwrap()[0].id, "v-fresh");
        assert!(pages.get(&stale_key, now).is_none());
        assert_eq!(pages.get_stale(&stale_key, now).unwrap()[0].id, "v-stale");
        assert!(pages.get_stale(&expired_key, now).is_none());

        let exported = pages.to_snapshot(now + Duration::from_secs(60), now_unix + 60);
        assert_eq!(exported.pages.len(), 2);
        assert_eq!(exported.pages[0].stored_at, now_unix - 10 * 60);
        assert_eq!(exported.pages[1].stored_at, now_unix - 2 * 60 * 60);
    }
}
