//! Thumbnails kept on disk (`~/.cache/youtfast/thumbnails`): a URL fetched
//! once answers from a file from then on, so coming back to a page does
//! not re-fetch every image it draws. The files are cache, never state:
//! losing them only costs a fetch.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use crate::backoff::{RequestGate, RequestIntent};

/// How many thumbnails stay: past this the oldest are pruned, at startup and
/// after each new file.
const KEEP: usize = 2000;
const MAX_BYTES: u64 = 4 * 1024 * 1024;
const DISK_BYTES: u64 = 128 * 1024 * 1024;
/// How many thumbnails download at once; each keeps its connection open
/// for the next one (see `agent`).
pub const DOWNLOADS: usize = 4;

/// Per-directory in-memory index of cached thumbnails so cache misses update
/// and prune in O(log K) instead of re-reading and stat'ing the whole folder.
static DISK: LazyLock<Mutex<HashMap<PathBuf, CacheIndex>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone, Copy)]
struct EntryMeta {
    modified: SystemTime,
    seq: u64,
    bytes: u64,
}

#[derive(Default)]
struct CacheIndex {
    entries: HashMap<PathBuf, EntryMeta>,
    order: BTreeSet<(SystemTime, u64, PathBuf)>,
    total_bytes: u64,
    next_seq: u64,
}

impl CacheIndex {
    fn from_dir(dir: &Path) -> Self {
        let mut index = Self::default();
        let Ok(read) = std::fs::read_dir(dir) else {
            return index;
        };
        for entry in read.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !is_cache_filename(name) {
                continue;
            }
            if !entry.file_type().is_ok_and(|ft| ft.is_file()) {
                continue;
            }
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            let Ok(modified) = metadata.modified() else {
                continue;
            };
            index.insert(entry.path(), modified, metadata.len());
        }
        index
    }

    fn insert(&mut self, path: PathBuf, modified: SystemTime, bytes: u64) {
        if let Some(prev) = self.entries.remove(&path) {
            self.order.remove(&(prev.modified, prev.seq, path.clone()));
            self.total_bytes = self.total_bytes.saturating_sub(prev.bytes);
        }
        let seq = self.next_seq;
        self.next_seq += 1;
        self.total_bytes += bytes;
        self.order.insert((modified, seq, path.clone()));
        self.entries.insert(
            path,
            EntryMeta {
                modified,
                seq,
                bytes,
            },
        );
    }

    fn remove(&mut self, path: &Path) {
        if let Some(prev) = self.entries.remove(path) {
            self.order
                .remove(&(prev.modified, prev.seq, path.to_path_buf()));
            self.total_bytes = self.total_bytes.saturating_sub(prev.bytes);
        }
    }

    fn evict_to(&mut self, keep: usize, budget: u64) {
        self.evict_with(keep, budget, |path| std::fs::remove_file(path));
    }

    /// Deletes the oldest files until the index fits. A file is forgotten
    /// only once it is gone from disk: one that could not be deleted keeps
    /// counting toward the limits and is tried again on the next pass.
    fn evict_with(
        &mut self,
        keep: usize,
        budget: u64,
        mut remove: impl FnMut(&Path) -> std::io::Result<()>,
    ) {
        let mut undeleted = Vec::new();
        while self.entries.len() > keep || self.total_bytes > budget {
            let Some(key) = self.order.pop_first() else {
                break;
            };
            match remove(&key.2) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    undeleted.push(key);
                }
                _ => {
                    if let Some(meta) = self.entries.remove(&key.2) {
                        self.total_bytes = self.total_bytes.saturating_sub(meta.bytes);
                    }
                }
            }
        }
        self.order.extend(undeleted);
    }
}

fn is_cache_filename(name: &str) -> bool {
    !name.is_empty() && name.len() <= 16 && name.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Where `url`'s bytes belong: a file named by the URL's hash.
pub fn path(dir: &Path, url: &str) -> PathBuf {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(url, &mut hash);
    dir.join(format!("{:x}", std::hash::Hasher::finish(&hash)))
}

/// Controlled failures never retain a URL, response body or dependency error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Network,
    Access,
    Unavailable,
    RateLimited(u64),
    Paused,
    Pending,
    Server,
    TooLarge,
    Invalid,
}
impl Failure {
    pub fn code(self) -> &'static str {
        match self {
            Self::Network => "image: download failed",
            Self::Access => "image: HTTP access denied",
            Self::Unavailable => "image: unavailable",
            Self::RateLimited(_) => "image: rate limited",
            Self::Paused => "image: YouTube requests paused",
            Self::Pending => "image: not generated yet",
            Self::Server => "image: server error",
            Self::TooLarge => "image: response too large",
            Self::Invalid => "image: invalid data",
        }
    }
    pub fn retry_delay(self, attempt: u32) -> Option<f64> {
        if self == Self::Paused {
            return Some(30.0);
        }
        if attempt >= 3 {
            return None;
        }
        match self {
            Self::Network | Self::Pending | Self::Server => {
                Some(2.0_f64.powi(attempt as i32) * 5.0)
            }
            Self::RateLimited(seconds) => Some(seconds.max(30) as f64),
            _ => None,
        }
    }
}

/// CDN throttling pauses image misses without turning an image-only error
/// into a pause of playback or the data API.
#[derive(Default)]
pub struct YouTubeDownloads {
    cdn_deadline: Mutex<Option<Instant>>,
}

impl YouTubeDownloads {
    pub fn fetch<T>(
        &self,
        gate: &RequestGate,
        url: &str,
        download: impl FnOnce() -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        self.fetch_with_clock(gate, url, Instant::now, download)
    }

    fn fetch_with_clock<T>(
        &self,
        gate: &RequestGate,
        url: &str,
        now: impl Fn() -> Instant,
        download: impl FnOnce() -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let parsed = url::Url::parse(url).ok();
        let cdn = parsed
            .as_ref()
            .and_then(url::Url::host_str)
            .is_some_and(|host| {
                host == "ytimg.com"
                    || host.ends_with(".ytimg.com")
                    || matches!(
                        host,
                        "yt3.ggpht.com"
                            | "yt3.googleusercontent.com"
                            | "yt4.ggpht.com"
                            | "yt4.googleusercontent.com"
                    )
            });
        if !cdn {
            return download();
        }
        if self
            .cdn_deadline
            .lock()
            .unwrap()
            .is_some_and(|deadline| deadline > now())
        {
            return Err(Failure::Paused);
        }
        let _permit = gate
            .begin(RequestIntent::Background)
            .map_err(|_| Failure::Paused)?;
        let result = download();
        if let Err(Failure::RateLimited(seconds)) = result {
            let now = now();
            let until = now
                .checked_add(Duration::from_secs(seconds.max(30)))
                .unwrap_or(now + Duration::from_secs(30));
            let mut deadline = self.cdn_deadline.lock().unwrap();
            *deadline = (*deadline).max(Some(until));
        }
        result
    }
}

/// Outcome of checking the local disk cache for one thumbnail.
pub enum CacheLookup {
    Hit(Arc<[u8]>),
    Miss,
    Corrupt,
}

/// Checks `path` in the local disk cache without touching the network.
pub fn lookup_cached(path: &Path) -> CacheLookup {
    use std::io::Read;
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return CacheLookup::Miss;
    };
    if !meta.is_file() {
        return CacheLookup::Miss;
    }
    if meta.len() > MAX_BYTES {
        return CacheLookup::Corrupt;
    }
    let Ok(file) = std::fs::File::open(path) else {
        return CacheLookup::Miss;
    };
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    if file.take(MAX_BYTES + 1).read_to_end(&mut bytes).is_err() {
        return CacheLookup::Corrupt;
    }
    match validate(&bytes) {
        Ok(()) => CacheLookup::Hit(bytes.into()),
        Err(_) => CacheLookup::Corrupt,
    }
}

/// The kept copy at `path`, when it is a regular file that passes the same
/// checks as a download. Reading one needs no download turn.
pub fn cached(path: &Path) -> Option<Arc<[u8]>> {
    match lookup_cached(path) {
        CacheLookup::Hit(bytes) => Some(bytes),
        CacheLookup::Miss | CacheLookup::Corrupt => None,
    }
}

/// Returns whether `url` must stay in memory only and never touch the disk cache
/// (e.g. DeArrow thumbnails from `dearrow-thumb.ajay.app`).
pub fn is_memory_only(url: &str) -> bool {
    url::Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(str::to_owned))
        .is_some_and(|host| host.eq_ignore_ascii_case("dearrow-thumb.ajay.app"))
}

/// Downloads and validates a thumbnail strictly in memory without reading or
/// writing any disk cache files.
pub fn fetch_in_memory(url: &str) -> Result<std::sync::Arc<[u8]>, Failure> {
    let (bytes, _) = download(url)?;
    Ok(bytes.into())
}

/// A cache hit and a network response follow the same bounded validation path.
/// A corrupt regular cache entry is repaired once; no other files are touched.
pub fn load_or_fetch(
    url: &str,
    path: &Path,
    refresh: bool,
) -> Result<std::sync::Arc<[u8]>, Failure> {
    if is_memory_only(url) {
        return fetch_in_memory(url);
    }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if !meta.is_file() {
            return fetch(url, path);
        }
        if !refresh && let Some(bytes) = cached(path) {
            return Ok(bytes);
        }
        let mut disk = DISK.lock().unwrap();
        let _ = std::fs::remove_file(path);
        if let Some(dir) = path.parent()
            && let Some(index) = disk.get_mut(dir)
        {
            index.remove(path);
        }
        log::debug!("image: cache repaired");
    }
    fetch(url, path)
}

pub fn fetch(url: &str, path: &Path) -> Result<std::sync::Arc<[u8]>, Failure> {
    if is_memory_only(url) {
        return fetch_in_memory(url);
    }
    let (bytes, store) = download(url)?;
    if store {
        let mut disk = DISK.lock().unwrap();
        let write_result = match youtfast_storage::paths::write_atomic_cache(path, &bytes) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if let Some(dir) = path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                youtfast_storage::paths::write_atomic_cache(path, &bytes)
            }
            other => other,
        };
        if write_result.is_ok()
            && let Some(dir) = path.parent()
        {
            let index = disk
                .entry(dir.to_path_buf())
                .or_insert_with(|| CacheIndex::from_dir(dir));
            if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(is_cache_filename)
            {
                index.insert(path.to_path_buf(), SystemTime::now(), bytes.len() as u64);
            }
            index.evict_to(KEEP, DISK_BYTES);
        }
    }
    Ok(bytes.into())
}

fn retry_after(value: Option<&str>) -> u64 {
    value
        .and_then(|value| crate::backoff::retry_after(value, jiff::Timestamp::now()))
        .map_or(30, |delay| delay.as_secs())
}
/// One HTTP client for every thumbnail: its connections stay open between
/// downloads, so a page of thumbnails does not pay a TLS handshake each.
fn download(url: &str) -> Result<(Vec<u8>, bool), Failure> {
    static CLIENT: std::sync::LazyLock<Option<reqwest::Client>> = std::sync::LazyLock::new(|| {
        let timeout = std::time::Duration::from_secs(20);
        youtfast_http::client(timeout, timeout, reqwest::redirect::Policy::limited(10))
    });
    let client = CLIENT.as_ref().ok_or(Failure::Network)?;
    let response = youtfast_http::send(client.get(url)).map_err(|_| Failure::Network)?;
    let status = response.status().as_u16();
    if status == 204 {
        return Err(Failure::Pending);
    }
    if !(200..300).contains(&status) {
        return Err(match status {
            401 | 403 | 410 => Failure::Access,
            429 => Failure::RateLimited(retry_after(
                response
                    .headers()
                    .get("retry-after")
                    .and_then(|h| h.to_str().ok()),
            )),
            500..=599 => Failure::Server,
            _ => Failure::Unavailable,
        });
    }
    let store = !response
        .headers()
        .get("cache-control")
        .and_then(|h| h.to_str().ok())
        .is_some_and(|header| {
            header
                .split(',')
                .any(|v| v.trim().eq_ignore_ascii_case("no-store"))
        });
    let bytes = youtfast_http::bounded(response, MAX_BYTES).map_err(|error| match error {
        youtfast_http::Failure::TooLarge => Failure::TooLarge,
        _ => Failure::Network,
    })?;
    validate(&bytes)?;
    Ok((bytes, store))
}
fn validate(bytes: &[u8]) -> Result<(), Failure> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Failure::TooLarge);
    }
    let (width, height) = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| Failure::Invalid)?
        .into_dimensions()
        .map_err(|_| Failure::Invalid)?;
    if width == 0
        || height == 0
        || width > 4096
        || height > 4096
        || u64::from(width) * u64::from(height) > 4_000_000
    {
        return Err(Failure::TooLarge);
    }
    Ok(())
}

/// Keeps the newest `KEEP` files; the rest, oldest first, are deleted.
/// Runs once, off the interface thread, at startup.
pub fn prune(dir: &Path) {
    let mut disk = DISK.lock().unwrap();
    let mut index = CacheIndex::from_dir(dir);
    index.evict_to(KEEP, DISK_BYTES);
    disk.insert(dir.to_path_buf(), index);
}

#[cfg(test)]
fn prune_locked(dir: &Path, keep: usize, budget: u64) {
    let mut index = CacheIndex::from_dir(dir);
    index.evict_to(keep, budget);
}

#[cfg(test)]
mod tests;
