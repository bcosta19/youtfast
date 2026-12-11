//! Disposable on-disk cache for public local recommendation candidate pages.
//!
//! Only unauthenticated candidate listings (related videos from public watch
//! pages and signed-out topic searches) are stored here, written atomically
//! with owner-only permissions under the cache directory.

use std::io::Read as _;
use std::path::Path;

use serde::{Deserialize, Serialize};

use youtfast_core::model::Video;

/// Format version of the persisted local recommendation cache.
pub const VERSION: u32 = 1;
/// Hard ceiling on cache file size read from or written to disk (4 MiB).
pub const MAX_CACHE_BYTES: u64 = 4 * 1024 * 1024;
/// Maximum number of candidate pages kept in one snapshot.
pub const MAX_PAGES: usize = 64;

/// Serializable identifier for a cached local recommendation candidate page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CachedCandidateKey {
    Seed {
        id: String,
    },
    Topic {
        query: String,
        date: String,
        length: String,
    },
}

/// One cached candidate page and the Unix timestamp (seconds) when it was fetched.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CachedCandidatePage {
    pub key: CachedCandidateKey,
    pub videos: Vec<Video>,
    pub stored_at: i64,
}

/// Versioned snapshot written to `recommendations.json` in the cache directory.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecommendationCacheSnapshot {
    pub version: u32,
    pub pages: Vec<CachedCandidatePage>,
}

/// Reads and validates a persisted recommendation cache snapshot, returning
/// `None` if the file is missing, non-regular, oversized, corrupt, or from
/// another version.
pub fn load(path: &Path) -> Option<RecommendationCacheSnapshot> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_CACHE_BYTES {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_CACHE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    parse_snapshot(&bytes)
}

/// Parses a serialized recommendation cache snapshot while enforcing the format
/// version, byte cap, and page limit.
pub fn parse_snapshot(bytes: &[u8]) -> Option<RecommendationCacheSnapshot> {
    if bytes.len() as u64 > MAX_CACHE_BYTES {
        return None;
    }
    let mut snapshot: RecommendationCacheSnapshot = serde_json::from_slice(bytes).ok()?;
    if snapshot.version != VERSION {
        return None;
    }
    if snapshot.pages.len() > MAX_PAGES {
        let drop_count = snapshot.pages.len() - MAX_PAGES;
        snapshot.pages.drain(..drop_count);
    }
    Some(snapshot)
}

#[derive(Serialize)]
struct BorrowedSnapshot<'a> {
    version: u32,
    pages: &'a [CachedCandidatePage],
}

fn encode_bounded(
    snapshot: &RecommendationCacheSnapshot,
    max_bytes: u64,
) -> std::io::Result<Vec<u8>> {
    let total = snapshot.pages.len();
    let mut start = total.saturating_sub(MAX_PAGES);
    loop {
        let bytes = serde_json::to_vec(&BorrowedSnapshot {
            version: snapshot.version,
            pages: &snapshot.pages[start..],
        })
        .map_err(std::io::Error::other)?;
        if bytes.len() as u64 <= max_bytes || start >= total {
            return Ok(bytes);
        }
        // Drop oldest entries so an oversized snapshot still updates disk with
        // the newest candidate pages rather than freezing stale data.
        let step = ((total - start) / 4).max(1);
        start = (start + step).min(total);
    }
}

/// Atomically writes `snapshot` to `path` as a disposable `0o600` cache file,
/// pruning oldest pages if needed to stay within [`MAX_CACHE_BYTES`].
///
/// # Errors
///
/// Returns an I/O error if serialization or atomic file replacement fails.
pub fn save(path: &Path, snapshot: &RecommendationCacheSnapshot) -> std::io::Result<()> {
    let bytes = encode_bounded(snapshot, MAX_CACHE_BYTES)?;
    crate::paths::write_atomic_cache(path, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_cache_path(name: &str) -> std::path::PathBuf {
        let dir = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
            .join("target")
            .join(format!("rec-cache-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("recommendations.json")
    }

    #[test]
    fn round_trip_persists_and_loads_candidate_pages() {
        let path = unique_cache_path("round-trip");
        let snapshot = RecommendationCacheSnapshot {
            version: VERSION,
            pages: vec![
                CachedCandidatePage {
                    key: CachedCandidateKey::Seed {
                        id: "seed0000001".into(),
                    },
                    videos: vec![Video::from_id("rel00000001".into())],
                    stored_at: 1_700_000_000,
                },
                CachedCandidatePage {
                    key: CachedCandidateKey::Topic {
                        query: "rust".into(),
                        date: "month".into(),
                        length: "medium".into(),
                    },
                    videos: vec![Video::from_id("top00000001".into())],
                    stored_at: 1_700_000_010,
                },
            ],
        };
        save(&path, &snapshot).unwrap();
        let loaded = load(&path).expect("saved snapshot should load");
        assert_eq!(loaded, snapshot);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn rejects_wrong_version_and_corrupt_bytes() {
        assert!(parse_snapshot(b"not json").is_none());
        let wrong_version = serde_json::to_vec(&RecommendationCacheSnapshot {
            version: VERSION + 1,
            pages: Vec::new(),
        })
        .unwrap();
        assert!(parse_snapshot(&wrong_version).is_none());
    }

    #[test]
    fn encode_bounded_prunes_oldest_pages_to_fit_byte_limit() {
        let pages: Vec<CachedCandidatePage> = (0..6)
            .map(|i| CachedCandidatePage {
                key: CachedCandidateKey::Seed {
                    id: format!("seed-{i}"),
                },
                videos: vec![Video {
                    title: format!("Title {i} {}", "x".repeat(80)),
                    ..Video::from_id(format!("vid-{i}"))
                }],
                stored_at: 1_700_000_000 + i,
            })
            .collect();
        let snapshot = RecommendationCacheSnapshot {
            version: VERSION,
            pages,
        };
        let encoded = encode_bounded(&snapshot, 800).unwrap();
        assert!(encoded.len() <= 800);
        let parsed = parse_snapshot(&encoded).unwrap();
        assert!(!parsed.pages.is_empty());
        assert_eq!(
            parsed.pages.last().unwrap().key,
            CachedCandidateKey::Seed {
                id: "seed-5".into()
            }
        );
    }
}
