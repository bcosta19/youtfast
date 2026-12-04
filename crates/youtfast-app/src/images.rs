//! One bounded download supplies both display and disk. Animations use their
//! own adaptive decoder; ordinary thumbnails retain egui's image loader.

mod animation;
pub use animation::install as install_animation_loader;

use egui::{Context, Id, Image, Ui};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use youtfast_i18n::{Locale, gettext as tr};
use youtfast_youtube::thumbs::Failure;

const KEEP: f64 = 60.0;
#[derive(Clone, Default)]
struct Drawn(HashMap<String, f64>);
static CACHE: Mutex<Option<Cache>> = Mutex::new(None);
struct Failed {
    reason: Failure,
    attempt: u32,
    retry_at: Option<f64>,
    manual_after: f64,
}
#[derive(Default)]
struct ImageEntry {
    asked: bool,
    loaded: bool,
    /// `memory_uri` of this url, worked out once.
    uri: Option<String>,
    failed: Option<Failed>,
    refreshed: bool,
    repaired: bool,
}
struct Cache {
    dir: PathBuf,
    entries: HashMap<Arc<str>, ImageEntry>,
    wanted: Vec<(String, bool)>,
    expired: Vec<(String, bool)>,
}
impl Cache {
    fn entry_mut<'a>(
        entries: &'a mut HashMap<Arc<str>, ImageEntry>,
        url: &str,
    ) -> &'a mut ImageEntry {
        if !entries.contains_key(url) {
            entries.insert(Arc::from(url), ImageEntry::default());
        }
        entries.get_mut(url).expect("entry inserted")
    }

    /// Drops retained state for an unseen image and returns its display URI.
    fn forget(&mut self, url: &str) -> String {
        self.entries
            .remove(url)
            .and_then(|entry| entry.uri)
            .unwrap_or_else(|| memory_uri(&self.dir, url))
    }

    /// Queues `url` for the backend; false when it is already on its way
    /// or waiting to be retried.
    fn request(&mut self, url: &str, now: f64) -> bool {
        if let Some(entry) = self.entries.get_mut(url) {
            if entry.asked
                || entry
                    .failed
                    .as_ref()
                    .is_some_and(|f| f.retry_at.is_none_or(|at| now < at))
            {
                return false;
            }
            entry.asked = true;
        } else {
            self.entries.insert(
                Arc::from(url),
                ImageEntry {
                    asked: true,
                    ..ImageEntry::default()
                },
            );
        }
        self.wanted.push((url.to_owned(), false));
        true
    }
    fn completed(&mut self, url: &str, result: &Result<Arc<[u8]>, Failure>, now: f64, seen: bool) {
        if !seen {
            if let Some(entry) = self.entries.get_mut(url) {
                entry.asked = false;
                entry.failed = None;
            }
            return;
        }
        match result {
            Ok(_) => {
                let entry = Self::entry_mut(&mut self.entries, url);
                entry.asked = false;
                entry.failed = None;
            }
            Err(reason) => {
                let entry = Self::entry_mut(&mut self.entries, url);
                entry.asked = false;
                let attempt = entry.failed.as_ref().map_or(0, |f| f.attempt)
                    + u32::from(*reason != Failure::Paused);
                let retry_delay = reason.retry_delay(attempt);
                entry.failed = Some(Failed {
                    reason: *reason,
                    attempt,
                    retry_at: retry_delay.map(|delay| now + delay),
                    manual_after: now
                        + match reason {
                            Failure::RateLimited(seconds) => (*seconds).max(30) as f64,
                            Failure::Paused => retry_delay.unwrap_or_default(),
                            _ => 0.0,
                        },
                });
                if *reason == Failure::Access && !entry.refreshed {
                    entry.refreshed = true;
                    self.expired.push((url.to_owned(), false));
                }
            }
        }
    }
    fn retry(&mut self, url: &str, now: f64, repair: bool) -> bool {
        if let Some(entry) = self.entries.get_mut(url) {
            if entry.asked
                || entry.failed.as_ref().is_some_and(|f| now < f.manual_after)
                || (repair && entry.repaired)
            {
                return false;
            }
            if repair {
                entry.repaired = true;
            }
            if entry
                .failed
                .as_ref()
                .is_some_and(|f| f.reason == Failure::Access)
            {
                self.expired.push((url.to_owned(), true));
            }
            entry.failed = None;
            entry.loaded = false;
            entry.asked = true;
        } else {
            self.entries.insert(
                Arc::from(url),
                ImageEntry {
                    asked: true,
                    repaired: repair,
                    ..ImageEntry::default()
                },
            );
        }
        self.wanted.push((url.to_owned(), true));
        true
    }
}
pub fn init(dir: PathBuf) {
    // Directory creation and all disk reads/writes belong to the backend.
    *CACHE.lock().unwrap() = Some(Cache {
        dir,
        entries: HashMap::new(),
        wanted: Vec::new(),
        expired: Vec::new(),
    });
}
pub fn drain_wanted() -> Vec<(String, bool)> {
    CACHE
        .lock()
        .unwrap()
        .as_mut()
        .map_or_else(Vec::new, |c| std::mem::take(&mut c.wanted))
}
pub fn drain_expired() -> Vec<(String, bool)> {
    CACHE
        .lock()
        .unwrap()
        .as_mut()
        .map_or_else(Vec::new, |c| std::mem::take(&mut c.expired))
}

/// Whether `url` has finished loading into memory and is ready to draw.
pub fn is_loaded(url: &str) -> bool {
    CACHE
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|c| c.entries.get(url).is_some_and(|entry| entry.loaded))
}

/// Drops every in-memory image entry whose URL starts with `prefix`.
pub fn evict_prefix(ctx: &Context, prefix: &str) {
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Drawn>(id())
            .0
            .retain(|url, _| !url.starts_with(prefix));
    });
    let forgotten: Vec<String> = {
        let mut guard = CACHE.lock().unwrap();
        let Some(cache) = guard.as_mut() else {
            return;
        };
        let dir = &cache.dir;
        let mut uris = Vec::new();
        cache.entries.retain(|url, entry| {
            if url.starts_with(prefix) {
                if entry.loaded || entry.uri.is_some() {
                    uris.push(entry.uri.take().unwrap_or_else(|| memory_uri(dir, url)));
                }
                false
            } else {
                true
            }
        });
        cache.wanted.retain(|(url, _)| !url.starts_with(prefix));
        cache.expired.retain(|(url, _)| !url.starts_with(prefix));
        uris
    };
    if !forgotten.is_empty() {
        animation::install(ctx);
        for uri in forgotten {
            animation::forget(ctx, &uri);
            ctx.forget_image(&uri);
        }
    }
}
fn id() -> Id {
    Id::new("youtfast-remote-images")
}
/// How many remote images are kept as drawn this minute: what the views'
/// tests check to see that only visible rows ask for thumbnails.
pub fn drawn_count(ctx: &Context) -> usize {
    ctx.data(|data| {
        data.get_temp::<Drawn>(id())
            .map_or(0, |drawn| drawn.0.len())
    })
}
fn memory_uri(dir: &std::path::Path, url: &str) -> String {
    format!(
        "bytes://thumbnail/{}",
        youtfast_youtube::thumbs::path(dir, url)
            .file_name()
            .unwrap()
            .to_string_lossy()
    )
}
/// Only the backend accesses files or the network, including a disk cache hit.
pub fn remote(ui: &Ui, url: &str) -> Image<'static> {
    remote_with_status(ui, url).0
}

/// Like [`remote`], and also returns the current load status (`Ok(uri)` once
/// loaded or `Err(failure)`) under the same cache lock.
pub fn remote_with_status(ui: &Ui, url: &str) -> (Image<'static>, Option<Result<String, Failure>>) {
    #[cfg(feature = "demo")]
    if ui
        .ctx()
        .data(|d| d.get_temp::<bool>(egui::Id::new("synthetic-images")))
        .unwrap_or(false)
    {
        return (
            Image::from_bytes(
                "bytes://youtfast-demo.svg",
                include_bytes!("../../../assets/demo-thumbnail.svg"),
            ),
            None,
        );
    }
    let ctx = ui.ctx();
    let now = ctx.input(|input| input.time);
    ctx.data_mut(|data| {
        let drawn = &mut data.get_temp_mut_or_default::<Drawn>(id()).0;
        // Most frames redraw a url already listed: no new key to allocate.
        match drawn.get_mut(url) {
            Some(seen) => *seen = now,
            None => {
                drawn.insert(url.to_owned(), now);
            }
        }
    });
    if let Some(cache) = CACHE.lock().unwrap().as_mut() {
        let loaded_uri = if let Some(entry) = cache.entries.get_mut(url)
            && entry.loaded
        {
            let uri = entry
                .uri
                .get_or_insert_with(|| memory_uri(&cache.dir, url))
                .clone();
            Some(uri)
        } else {
            None
        };
        if let Some(uri) = loaded_uri {
            return (Image::new(uri.clone()), Some(Ok(uri)));
        }
        // The next pass hands the request to the backend; it should not
        // wait for unrelated input to come.
        if cache.request(url, now) {
            ctx.request_repaint();
        }
        let failed = cache.entries.get(url).and_then(|e| e.failed.as_ref());
        if let Some(retry) = failed.and_then(|f| f.retry_at) {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(
                (retry - now).clamp(0.1, 60.0),
            ));
        }
        let status = failed.map(|f| Err(f.reason));
        return (
            Image::from_bytes(
                "bytes://youtfast-thumbnail-pending.svg",
                &b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\"/>"[..],
            ),
            status,
        );
    }
    (
        Image::from_bytes(
            "bytes://youtfast-thumbnail-pending.svg",
            &b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\"/>"[..],
        ),
        None,
    )
}

pub fn attachment(ui: &mut Ui, url: &str, rect: egui::Rect, locale: Locale) {
    let (image, status) = remote_with_status(ui, url);
    match status {
        Some(Ok(uri)) => match ui.ctx().try_load_bytes(&uri) {
            Ok(egui::load::BytesPoll::Ready { bytes, .. })
                if egui::has_gif_magic_header(&bytes) || egui::has_webp_header(&bytes) =>
            {
                animation::install(ui.ctx());
                let bytes = match bytes {
                    egui::load::Bytes::Shared(bytes) => bytes,
                    egui::load::Bytes::Static(bytes) => Arc::from(bytes),
                };
                if let Some(repair) = animation::show(ui, &uri, bytes, rect, locale) {
                    retry(ui.ctx(), url, repair);
                }
            }
            _ => {
                if ui
                    .ctx()
                    .try_load_image(&uri, egui::load::SizeHint::default())
                    .is_err()
                {
                    let manual = ui
                        .put(
                            rect,
                            egui::Button::new(tr(locale, "Image data invalid · Retry")),
                        )
                        .clicked();
                    retry(ui.ctx(), url, !manual);
                } else {
                    ui.put(
                        rect,
                        image
                            .fit_to_exact_size(rect.size())
                            .corner_radius(8)
                            .alt_text(tr(locale, "Comment image")),
                    );
                }
            }
        },
        Some(Err(reason)) => {
            let label = match reason {
                Failure::Access => "Image unavailable · Retry source",
                Failure::Unavailable => "Image removed or unavailable · Retry",
                Failure::RateLimited(_) | Failure::Paused => {
                    "Image temporarily limited · Retry later"
                }
                Failure::TooLarge => "Image exceeds safety limits · Retry",
                Failure::Invalid => "Image data invalid · Retry",
                _ => "Could not load image · Retry",
            };
            if ui.put(rect, egui::Button::new(tr(locale, label))).clicked() {
                retry(ui.ctx(), url, false);
            }
        }
        None => {
            ui.put(rect, egui::Label::new(tr(locale, "Loading image…")));
        }
    }
}
fn retry(ctx: &Context, url: &str, repair: bool) {
    if let Some(c) = CACHE.lock().unwrap().as_mut()
        && c.retry(url, ctx.input(|i| i.time), repair)
    {
        let uri = memory_uri(&c.dir, url);
        animation::install(ctx);
        animation::forget(ctx, &uri);
        ctx.forget_image(&uri);
        ctx.request_repaint();
    }
}
pub fn completed(ctx: &Context, url: &str, result: Result<Arc<[u8]>, Failure>) {
    let now = ctx.input(|input| input.time);
    let seen = ctx.data(|data| {
        data.get_temp::<Drawn>(id())
            .is_some_and(|drawn| drawn.0.contains_key(url))
    });
    if let Some(cache) = CACHE.lock().unwrap().as_mut() {
        cache.completed(url, &result, now, seen);
        let dir = &cache.dir;
        if seen && let Ok(bytes) = result {
            let entry = Cache::entry_mut(&mut cache.entries, url);
            let uri = entry.uri.get_or_insert_with(|| memory_uri(dir, url));
            ctx.include_bytes(uri.clone(), bytes);
            entry.loaded = true;
        }
        if let Some(retry) = cache
            .entries
            .get(url)
            .and_then(|entry| entry.failed.as_ref())
            .and_then(|f| f.retry_at)
        {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(
                (retry - now).clamp(0.1, 60.0),
            ));
        }
    }
}
pub fn forget_unseen(ctx: &Context) {
    animation::install(ctx);
    animation::sweep(ctx);
    let now = ctx.input(|input| input.time);
    let stale = ctx.data_mut(|data| {
        take_stale(
            &mut data.get_temp_mut_or_default::<Drawn>(id()).0,
            now,
            KEEP,
        )
    });
    if let Some(c) = CACHE.lock().unwrap().as_mut() {
        for url in stale {
            let uri = c.forget(&url);
            animation::forget(ctx, &uri);
            ctx.forget_image(&uri);
        }
    }
}
fn take_stale(drawn: &mut HashMap<String, f64>, now: f64, keep: f64) -> Vec<String> {
    let stale: Vec<_> = drawn
        .iter()
        .filter(|(_, at)| now - **at > keep)
        .map(|(url, _)| url.clone())
        .collect();
    for url in &stale {
        drawn.remove(url);
    }
    stale
}

#[cfg(test)]
mod tests {
    use super::*;
    static TEST_LOCK: Mutex<()> = Mutex::new(());
    fn cache() -> Cache {
        Cache {
            dir: PathBuf::new(),
            entries: HashMap::new(),
            wanted: Vec::new(),
            expired: Vec::new(),
        }
    }
    #[test]
    fn retries_are_bounded_respect_server_delay_and_ignore_late_failures() {
        let mut c = cache();
        for (now, expected) in [(0.0, 1), (11.0, 2), (32.0, 3)] {
            c.request("synthetic", now);
            c.request("synthetic", now);
            assert_eq!(c.wanted.len(), expected);
            c.completed("synthetic", &Err(Failure::Server), now, true);
        }
        c.request("synthetic", 1000.0);
        assert_eq!(c.wanted.len(), 3);
        c.completed("late", &Err(Failure::Network), 1000.0, false);
        assert!(!c.entries.contains_key("late"));
        c.completed("limited", &Err(Failure::RateLimited(300)), 0.0, true);
        c.request("limited", 299.0);
        assert!(!c.retry("limited", 299.0, false));
        c.request("limited", 300.0);
        assert_eq!(c.wanted.last(), Some(&("limited".to_owned(), false)));
    }
    #[test]
    fn a_url_is_queued_once_while_on_its_way() {
        let mut c = cache();
        assert!(c.request("synthetic", 0.0));
        assert!(!c.request("synthetic", 0.0));
        assert_eq!(c.wanted.len(), 1);
    }
    #[test]
    fn expired_source_and_corrupt_cache_are_retried_only_once() {
        let mut c = cache();
        for _ in 0..2 {
            c.completed("expired", &Err(Failure::Access), 0.0, true);
        }
        assert_eq!(c.expired, [("expired".to_owned(), false)]);
        assert!(c.retry("bad", 0.0, true));
        c.completed("bad", &Err(Failure::Invalid), 0.0, true);
        assert!(!c.retry("bad", 0.0, true));
    }
    #[test]
    fn only_unseen_images_are_forgotten() {
        let mut c = cache();
        for url in ["old", "recent"] {
            c.entries.insert(
                Arc::from(url),
                ImageEntry {
                    loaded: true,
                    uri: Some(memory_uri(&c.dir, url)),
                    ..ImageEntry::default()
                },
            );
        }
        let mut drawn = HashMap::from([("old".to_owned(), 10.0), ("recent".to_owned(), 100.0)]);
        let stale = take_stale(&mut drawn, 120.0, 60.0);
        assert_eq!(stale, ["old"]);
        for url in stale {
            assert_eq!(c.forget(&url), memory_uri(&c.dir, &url));
        }
        assert!(!c.entries.contains_key("old"));
        let recent = c.entries.get("recent").unwrap();
        assert!(recent.loaded);
        assert!(recent.uri.is_some());
        assert!(drawn.contains_key("recent"));
    }

    #[test]
    fn evict_prefix_clears_only_matching_urls_from_cache_and_failures() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let ctx = Context::default();
        init(PathBuf::from("cache"));
        let dearrow_url = "https://dearrow-thumb.ajay.app/api/v1/getThumbnail?videoID=abc";
        let yt_url = "https://i.ytimg.com/vi/abc/mqdefault.jpg";

        if let Some(c) = CACHE.lock().unwrap().as_mut() {
            c.entries.insert(
                Arc::from(dearrow_url),
                ImageEntry {
                    loaded: true,
                    uri: Some(memory_uri(&c.dir, dearrow_url)),
                    ..ImageEntry::default()
                },
            );
            c.entries.insert(
                Arc::from("https://dearrow-thumb.ajay.app/api/v1/getThumbnail?videoID=def"),
                ImageEntry {
                    failed: Some(Failed {
                        reason: Failure::Unavailable,
                        attempt: 1,
                        retry_at: None,
                        manual_after: 0.0,
                    }),
                    ..ImageEntry::default()
                },
            );
            c.wanted.push((dearrow_url.to_owned(), false));
            c.entries.insert(
                Arc::from(yt_url),
                ImageEntry {
                    loaded: true,
                    uri: Some(memory_uri(&c.dir, yt_url)),
                    ..ImageEntry::default()
                },
            );
        }

        evict_prefix(&ctx, "https://dearrow-thumb.ajay.app/");
        assert!(!is_loaded(dearrow_url));
        assert!(
            CACHE
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .entries
                .values()
                .all(|entry| entry.failed.is_none())
        );
        assert!(is_loaded(yt_url));
        assert!(drain_wanted().is_empty());
    }
}
