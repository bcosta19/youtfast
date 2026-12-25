//! Pre-fix baseline measurements for `youtfast-app`, `youtfast-storage`,
//! `youtfast-logic`, `youtfast-core`, `youtfast-i18n`, and `youtfast-backend`.
//!
//! Run with:
//! `cargo test --release -p youtfast-app --test perf_baseline -- --ignored --nocapture --test-threads=1`

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::Instant;

use youtfast_app::State;
use youtfast_backend::{Command, Event, Payload, Request};
use youtfast_core::model::{Channel, Listing, Video};
use youtfast_core::util::{self, Today};
use youtfast_i18n::Locale;
use youtfast_logic::recommend;
use youtfast_storage::library::{Library, Watched};
use youtfast_storage::settings::{RecommendationTopic, Recommendations};

const CHILD_ENV: &str = "YOUTFAST_PERF_CHILD";
const HOUR: i64 = 3600;

struct RemoveDirOnDrop(PathBuf);
impl Drop for RemoveDirOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn synthetic_video(index: usize, published_at: Option<i64>) -> Video {
    let mut video = Video::from_id(format!("{index:011}"));
    video.title = format!("Video {index} systems rust audio engineering walkthrough");
    video.channel = Some(format!("Channel {}", index % 100));
    video.channel_id = Some(format!("UC{:022}", index % 100));
    video.duration = Some(60.0 + (index % 60) as f64 * 25.0);
    video.views = Some(10_000 + index as u64 * 173);
    video.published_at = published_at;
    video.published = Some("2 days ago".to_owned());
    video
}

fn large_library(subs: usize, watch_later: usize, history: usize, playlists: usize) -> Library {
    let now = util::now();
    let mut library = Library::default();
    library.set_subscriptions(
        (0..subs)
            .map(|i| Channel {
                id: format!("UC{i:022}"),
                name: format!("Channel {i}"),
                avatar: None,
            })
            .collect(),
    );
    library.set_history(
        (0..history)
            .map(|i| Watched {
                video: synthetic_video(i, Some(now - i as i64 * HOUR)),
                at: now - i as i64 * HOUR,
                position: 42.0,
                finished: false,
            })
            .collect(),
    );
    library.set_watch_later(
        (0..watch_later)
            .map(|i| synthetic_video(i, Some(now - i as i64 * HOUR)))
            .collect(),
    );
    for p in 0..playlists {
        if let Some(id) = library.create_playlist(&format!("Playlist {p}")) {
            for v in 0..50 {
                let _ = library.add_to_playlist(&id, synthetic_video(p * 100 + v, None));
            }
        }
    }
    library
}

#[cfg(target_os = "linux")]
fn run_browser_profiles_child() {
    let iters = 20usize;
    for _ in 0..2 {
        let profiles = youtfast_storage::account::browser_profiles();
        assert!(!profiles.is_empty());
    }
    let mut last_count = 0usize;
    let start = Instant::now();
    for _ in 0..iters {
        let profiles = youtfast_storage::account::browser_profiles();
        last_count = profiles.len();
        std::hint::black_box(profiles);
    }
    let mean_ms = start.elapsed().as_secs_f64() * 1_000.0 / iters as f64;
    println!(
        "\nPERF_RESULT browser_profiles_2mb mean={mean_ms:.3}ms iters={iters} profiles={last_count}"
    );
}

#[cfg(target_os = "linux")]
fn measure_browser_profiles_2mb() {
    let target_dir = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let xdg_dir = target_dir.join(format!("perf_xdg_{}", std::process::id()));
    let _cleanup = RemoveDirOnDrop(xdg_dir.clone());
    let chromium_dir = xdg_dir.join("chromium");
    std::fs::create_dir_all(&chromium_dir).unwrap();

    // Build a ~2 MiB valid Chromium `Local State` JSON with 10 profiles + extra padding.
    let mut info_cache = String::from("{");
    for i in 0..10 {
        if i > 0 {
            info_cache.push(',');
        }
        let folder = if i == 0 {
            "Default".to_owned()
        } else {
            format!("Profile {i}")
        };
        info_cache.push_str(&format!(
            r#""{folder}":{{"name":"User {i}","gaia_name":"User {i}","user_name":"user{i}@example.invalid"}}"#
        ));
    }
    info_cache.push('}');

    let mut padding = String::from("[");
    let entry = r#"{"key":"value_0123456789abcdef","flags":[1,2,3,4,5,6,7,8]}"#;
    for i in 0..32_000 {
        if i > 0 {
            padding.push(',');
        }
        padding.push_str(entry);
    }
    padding.push(']');

    let local_state = format!(r#"{{"profile":{{"info_cache":{info_cache}}},"padding":{padding}}}"#);
    assert!(local_state.len() >= 1_800_000);
    std::fs::write(chromium_dir.join("Local State"), local_state).unwrap();

    let exe = std::env::current_exe().unwrap();
    let output = std::process::Command::new(exe)
        .args([
            "--exact",
            "app_perf_baseline",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, "browser_profiles")
        .env("XDG_CONFIG_HOME", &xdg_dir)
        .output()
        .expect("spawn browser_profiles benchmark child");
    assert!(
        output.status.success(),
        "browser_profiles child failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut found_result = false;
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if let Some((_, rest)) = line.split_once("PERF_RESULT ") {
            println!("perf_baseline {rest}");
            found_result = true;
        }
    }
    assert!(found_result, "missing PERF_RESULT line from child process");
}

#[test]
#[ignore = "a measurement, not a check; run with --release -p youtfast-app --test perf_baseline -- --ignored --nocapture --test-threads=1"]
fn app_perf_baseline() {
    #[cfg(target_os = "linux")]
    if std::env::var(CHILD_ENV).as_deref() == Ok("browser_profiles") {
        run_browser_profiles_child();
        return;
    }

    // 1. Today::at + Today::bucket over 400 timestamps x 1,000 frames.
    let now = util::now();
    let timestamps: Vec<Option<i64>> = (0..400).map(|i| Some(now - i as i64 * 3 * HOUR)).collect();
    let t0 = Instant::now();
    let mut bucket_sink = 0usize;
    for _ in 0..1_000 {
        let today = Today::at(now);
        for &ts in &timestamps {
            bucket_sink += today.bucket(ts) as usize;
        }
    }
    std::hint::black_box(bucket_sink);
    let today_ms = t0.elapsed().as_secs_f64() * 1_000.0;
    println!(
        "perf_baseline today_bucket total={today_ms:.3}ms per_400_videos={:.4}ms",
        today_ms / 1_000.0
    );

    // 2. Library::clone at large scale (20k subs, 5k watch_later, 1k history, 50 playlists x 50).
    let lib_for_clone = large_library(20_000, 5_000, 1_000, 50);
    let t0 = Instant::now();
    for _ in 0..20 {
        std::hint::black_box(lib_for_clone.clone());
    }
    let clone_ms = t0.elapsed().as_secs_f64() * 1_000.0 / 20.0;
    println!("perf_baseline library_clone mean={clone_ms:.3}ms iters=20");

    // 3. State::device_only_subscriptions (20,000 local x 2,000 account).
    let state = State {
        library: lib_for_clone,
        account_subscriptions: Listing::Ready(
            (0..2_000)
                .map(|i| Channel {
                    id: format!("UC{:022}", i * 2),
                    name: format!("Channel {}", i * 2),
                    avatar: None,
                })
                .collect(),
        ),
        ..Default::default()
    };
    let t0 = Instant::now();
    let mut dev_only_len = 0usize;
    for _ in 0..5 {
        let res = state.device_only_subscriptions();
        dev_only_len = res.len();
        std::hint::black_box(res);
    }
    let dev_only_ms = t0.elapsed().as_secs_f64() * 1_000.0 / 5.0;
    println!(
        "perf_baseline device_only_subscriptions mean={dev_only_ms:.3}ms iters=5 kept={dev_only_len}"
    );

    // 4. Library membership scans (20k subs, 5k watch_later, 200 playlists x 500 videos).
    let mut scan_lib = large_library(20_000, 5_000, 0, 0);
    for p in 0..200 {
        if let Some(id) = scan_lib.create_playlist(&format!("Scan playlist {p}")) {
            for v in 0..500 {
                let _ = scan_lib.add_to_playlist(&id, synthetic_video(p * 1_000 + v, None));
            }
        }
    }
    let t0 = Instant::now();
    let mut hits = 0usize;
    for _ in 0..500 {
        hits += usize::from(scan_lib.is_subscribed("UCmissing000000000000000"));
    }
    let subs_scan_ms = t0.elapsed().as_secs_f64() * 1_000.0;
    let t0 = Instant::now();
    for _ in 0..500 {
        hits += usize::from(scan_lib.in_watch_later("missing0000"));
    }
    let wl_scan_ms = t0.elapsed().as_secs_f64() * 1_000.0;
    let t0 = Instant::now();
    for _ in 0..500 {
        hits += usize::from(scan_lib.in_any_playlist("missing0000"));
    }
    let pl_scan_ms = t0.elapsed().as_secs_f64() * 1_000.0;
    assert_eq!(hits, 0);
    println!(
        "perf_baseline library_membership_scans subs_500={subs_scan_ms:.3}ms watch_later_500={wl_scan_ms:.3}ms playlists_500={pl_scan_ms:.3}ms"
    );

    // 5. Synchronous browser_profiles on ~2 MiB Local State.
    #[cfg(target_os = "linux")]
    measure_browser_profiles_2mb();

    // 6. util.rs + youtfast_i18n::format allocations.
    let t0 = Instant::now();
    let mut len_sum = 0usize;
    let locale = Locale::default();
    for i in 0..10_000u64 {
        len_sum += util::views(1_234_567 + i, locale).len();
        len_sum += util::compact(987_654 + i).len();
        len_sum += util::thousands(123_456_789 + i).len();
        len_sum += util::duration(3_725.0 + (i % 60) as f64).len();
        let count_str = i.to_string();
        len_sum += youtfast_i18n::format(
            locale,
            "Notifications: {count} new",
            &[("count", count_str.as_str())],
        )
        .len();
    }
    std::hint::black_box(len_sum);
    let fmt_ms = t0.elapsed().as_secs_f64() * 1_000.0;
    println!("perf_baseline util_and_i18n_format total_10k={fmt_ms:.3}ms");

    // 7. recommend::rank_combined (12 seeds x 30 + 5 topics x 30, active topics/interests/muted).
    let seeds: Vec<(f64, Vec<Video>)> = (0..12)
        .map(|s| {
            let weight = 1.0 / (1.0 + s as f64 * 0.25);
            let vids = (0..30)
                .map(|v| synthetic_video(1_000 + s * 30 + v, Some(now - v as i64 * HOUR)))
                .collect();
            (weight, vids)
        })
        .collect();
    let topics: Vec<Vec<Video>> = (0..5)
        .map(|t| {
            (0..30)
                .map(|v| synthetic_video(5_000 + t * 30 + v, Some(now - v as i64 * HOUR)))
                .collect()
        })
        .collect();
    let taste = recommend::taste(
        &state.library.history()[..200],
        &state.library.subscriptions()[..100],
    );
    let preferences = Recommendations {
        topics: vec![
            RecommendationTopic::Computing,
            RecommendationTopic::Science,
            RecommendationTopic::Education,
            RecommendationTopic::Podcasts,
        ],
        interests: "rust systems audio".to_owned(),
        muted: "drama clickbait prank".to_owned(),
        ..Default::default()
    };
    let t0 = Instant::now();
    let mut ranked_count = 0usize;
    for _ in 0..50 {
        let ranked = recommend::rank_combined(&seeds, &topics, &taste, &preferences, now);
        ranked_count = ranked.len();
        std::hint::black_box(ranked);
    }
    let rec_ms = t0.elapsed().as_secs_f64() * 1_000.0 / 50.0;
    println!(
        "perf_baseline recommend_rank_combined mean={rec_ms:.3}ms iters=50 ranked={ranked_count}"
    );

    // 8. Protocol enum sizes and mpsc Event::Thumbnail throughput.
    let cmd_sz = std::mem::size_of::<Command>();
    let evt_sz = std::mem::size_of::<Event>();
    let req_sz = std::mem::size_of::<Request>();
    let pay_sz = std::mem::size_of::<Payload>();
    let (tx, rx) = mpsc::channel::<Event>();
    let empty_bytes: Arc<[u8]> = Arc::from([]);
    let t0 = Instant::now();
    for _ in 0..10_000 {
        tx.send(Event::Thumbnail {
            url: String::new(),
            result: Ok(Arc::clone(&empty_bytes)),
        })
        .unwrap();
    }
    for _ in 0..10_000 {
        std::hint::black_box(rx.recv().unwrap());
    }
    let mpsc_ms = t0.elapsed().as_secs_f64() * 1_000.0;
    // Also exercise HashSet usage in a non-trivial check.
    let _seen: HashSet<&str> = HashSet::new();
    println!(
        "perf_baseline protocol_sizes_and_mpsc Command={cmd_sz}B Event={evt_sz}B Request={req_sz}B Payload={pay_sz}B mpsc_10k={mpsc_ms:.3}ms"
    );
}
