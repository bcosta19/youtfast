//! Ignored benchmark comparing Baseline, Phase 1 (Snapshot + Direct URL),
//! Phase 2 (K=3 LRU Warm Pool), and Naive 1:1 (K=10) on real `libmpv`
//! instances, measuring both wall-clock tab-switch latency and isolated
//! Linux `RssAnon` memory.
//!
//! Run with:
//! `cargo test --release -p youtfast-app tab_switch_phase_benchmarks -- --ignored --nocapture`

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use youtfast_core::model::{
    CommentRow, Details, Fetch, Quality, Resolution, Segment, SegmentAction, Span,
};
use youtfast_logic::warm_pool::WarmPool;
use youtfast_mpv::{self as mpv, Mpv};
use youtfast_youtube::ytdlp;

use crate::{
    CachedStreams, PlaybackSnapshot, PlayingContext, State, TAB_STASH_COMMENTS_MAX, TabSnapshot,
    WatchSnapshot,
};

const CHILD_SCENARIO_ENV: &str = "YOUTFAST_TAB_BENCH_SCENARIO";
const FIXTURE_URL_ENV: &str = "YOUTFAST_TAB_BENCH_URL";
const WARM_AHEAD: &str = "24MiB";
const WARM_BACK: &str = "8MiB";
const ACTIVE_AHEAD: &str = "150MiB";
const ACTIVE_BACK: &str = "50MiB";

struct RemoveOnDrop(PathBuf);
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

struct StopServer(Arc<AtomicBool>);
impl Drop for StopServer {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn synthetic_comment(id: &str) -> CommentRow {
    CommentRow {
        id: id.into(),
        author: Some("@benchmark".into()),
        author_id: Some("UCbench0000000000000001".into()),
        author_avatar: None,
        text: Vec::new(),
        image: None,
        published: "1 day ago".into(),
        likes: Some(42),
        replies: 2,
        replies_token: None,
        pinned: false,
        by_owner: false,
        hearted: false,
    }
}

fn populated_state(comments_count: usize) -> State {
    let mut state = State::default();
    state.settings.sponsorblock = true;
    state.details = Fetch::Ready(Details {
        id: "bench000001".into(),
        title: "Benchmark Video Title".into(),
        description: vec![Span::Text("Synthetic description text ".repeat(40))],
        ..Details::default()
    });
    let rows: Vec<CommentRow> = (0..comments_count)
        .map(|i| synthetic_comment(&format!("c{i}")))
        .collect();
    state.comments = Fetch::Ready(rows);
    for i in 0..10.min(comments_count) {
        state.replies.insert(
            format!("c{i}"),
            Fetch::Ready(vec![
                synthetic_comment(&format!("r{i}_a")),
                synthetic_comment(&format!("r{i}_b")),
            ]),
        );
    }
    state.segments = vec![
        Segment {
            start: 15.0,
            end: 45.0,
            category: "sponsor".into(),
            action: SegmentAction::Skip,
        },
        Segment {
            start: 120.0,
            end: 135.0,
            category: "selfpromo".into(),
            action: SegmentAction::Skip,
        },
    ];
    state.segments_loaded = true;
    state.resolutions = vec![
        Resolution::from_size(1920, 1080, 60),
        Resolution::from_size(1280, 720, 60),
        Resolution::from_size(854, 480, 30),
    ];
    state.watch_scroll_offset = 640.0;
    state
}

fn synthetic_tab_snapshot(idx: usize) -> TabSnapshot {
    let mut state = populated_state(TAB_STASH_COMMENTS_MAX);
    let watch = WatchSnapshot {
        details: match std::mem::take(&mut state.details) {
            Fetch::Ready(d) => Some(d),
            _ => None,
        },
        comments: match std::mem::take(&mut state.comments) {
            Fetch::Ready(c) => Some(c),
            _ => None,
        },
        replies: std::mem::take(&mut state.replies),
        segments: std::mem::take(&mut state.segments),
        segments_loaded: true,
        resolutions: std::mem::take(&mut state.resolutions),
        scroll_offset: 640.0,
        ..WatchSnapshot::default()
    };
    TabSnapshot {
        playing: PlayingContext::default(),
        playback: PlaybackSnapshot {
            position: Some(42.0 + idx as f64),
            paused: false,
            audio_only: false,
            manual_speed: None,
        },
        watch,
        cached_streams: Some(CachedStreams {
            streams: ytdlp::StreamUrls {
                primary_url: format!(
                    "https://rr1---sn-bench.googlevideo.com/videoplayback?expire=2000000000&id={idx}"
                ),
                audio_url: Some(format!(
                    "https://rr2---sn-bench.googlevideo.com/videoplayback?expire=2000000000&id={idx}"
                )),
                user_agent: Some("Mozilla/5.0 Benchmark".into()),
                expires_at: 2_000_000_000,
            },
            quality: Quality::Max(1080),
            audio_only: false,
        }),
    }
}

/// Generates a real 1080p H.264/AAC MP4 (~40-45 MiB, 30 s) with ffmpeg so mpv
/// fills its HTTP demuxer cache and decoder buffers realistically in `RssAnon`.
fn write_1080p_mp4_fixture(path: &Path) {
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=1920x1080:rate=30:duration=25",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=25",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "30",
            "-b:v",
            "14M",
            "-minrate",
            "14M",
            "-maxrate",
            "14M",
            "-bufsize",
            "28M",
            "-c:a",
            "aac",
            "-movflags",
            "+faststart",
        ])
        .arg(path)
        .status()
        .expect("run ffmpeg to create 1080p benchmark clip");
    assert!(
        status.success(),
        "ffmpeg failed creating 1080p benchmark clip"
    );
}

/// Generates a real H.264/MP4 clip (~10 s, 720p) with ffmpeg for HTTP seek/load benchmarks.
fn write_mp4_fixture(path: &Path) {
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=1280x720:rate=30:duration=10",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=10",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "30",
            "-c:a",
            "aac",
            "-movflags",
            "+faststart",
        ])
        .arg(path)
        .status()
        .expect("run ffmpeg to create benchmark clip");
    assert!(status.success(), "ffmpeg failed creating benchmark clip");
}

fn spawn_http_file_server(
    bytes: Arc<Vec<u8>>,
    filename: &str,
) -> (String, StopServer, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let bytes = Arc::clone(&bytes);
                    std::thread::spawn(move || {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 4096];
                        let Ok(n) = stream.read(&mut buf) else {
                            return;
                        };
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let total = bytes.len();
                        let range = req.lines().find_map(|line| {
                            let rest = line
                                .strip_prefix("Range: bytes=")
                                .or_else(|| line.strip_prefix("range: bytes="))?;
                            let (s, e) = rest.trim().split_once('-')?;
                            let start = s.parse::<usize>().ok()?;
                            let end = if e.is_empty() {
                                total.saturating_sub(1)
                            } else {
                                e.parse::<usize>().ok()?.min(total.saturating_sub(1))
                            };
                            (start <= end && start < total).then_some((start, end))
                        });
                        if let Some((start, end)) = range {
                            let slice = &bytes[start..=end];
                            let hdr = format!(
                                "HTTP/1.1 206 Partial Content\r\nContent-Type: video/mp4\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                slice.len()
                            );
                            let _ = stream.write_all(hdr.as_bytes());
                            let _ = stream.write_all(slice);
                        } else {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nAccept-Ranges: bytes\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                            );
                            let _ = stream.write_all(hdr.as_bytes());
                            let _ = stream.write_all(&bytes);
                        }
                    });
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
    });
    (
        format!("http://{addr}/{filename}"),
        StopServer(stop),
        handle,
    )
}

#[cfg(target_os = "linux")]
fn rss_anon_kib() -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    status
        .lines()
        .find_map(|line| {
            line.strip_prefix("RssAnon:")
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|value| value.parse::<usize>().ok())
        })
        .expect("RssAnon present in /proc/self/status")
}

fn new_headless_mpv(ctx: &egui::Context, ahead: &str, back: &str) -> Mpv {
    let player = Mpv::new(ctx, 1080, 0.0, Vec::new()).expect("create mpv");
    player.set_buffer_limits(ahead, back).unwrap();
    player
}

fn wait_loaded(player: &mut Mpv) -> Duration {
    let t0 = Instant::now();
    let deadline = t0 + Duration::from_secs(10);
    while Instant::now() < deadline {
        let events = player.poll();
        for event in events {
            match event {
                mpv::Event::Loaded(_) => return t0.elapsed(),
                mpv::Event::Failed(_, failure) => {
                    panic!("mpv failed while loading benchmark fixture: {failure:?}");
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("mpv timed out waiting for Event::Loaded");
}

fn wait_idle(player: &mut Mpv) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if player.poll().contains(&mpv::Event::Idle) {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wait_buffered_settle(player: &mut Mpv, ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        let _ = player.poll();
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(target_os = "linux")]
fn run_rss_child(scenario: &str, url: &str) {
    mpv::configure_allocator();
    let ctx = egui::Context::default();
    let baseline = rss_anon_kib();

    let open_cached = |ahead: &str, back: &str| {
        let mut p = new_headless_mpv(&ctx, ahead, back);
        p.load_direct(&mpv::DirectLoad {
            primary_url: url,
            audio_url: None,
            user_agent: None,
            sub_files: &[],
            start: None,
            paused: true,
        })
        .unwrap();
        let _ = wait_loaded(&mut p);
        wait_buffered_settle(&mut p, 450);
        p
    };

    match scenario {
        "baseline_10tabs" => {
            // 1 active Mpv, 10 tabs (no rich snapshots)
            let active = open_cached(ACTIVE_AHEAD, ACTIVE_BACK);
            let rss = rss_anon_kib();
            println!(
                "RSS_RESULT scenario={scenario} baseline_kib={baseline} peak_kib={rss} delta_kib={}",
                rss.saturating_sub(baseline)
            );
            drop(active);
        }
        "phase1_10tabs" => {
            // 1 active Mpv + 10 TabSnapshots (100 comments + replies + StreamUrls each)
            let snapshots: Vec<TabSnapshot> = (0..10).map(synthetic_tab_snapshot).collect();
            let active = open_cached(ACTIVE_AHEAD, ACTIVE_BACK);
            let rss = rss_anon_kib();
            println!(
                "RSS_RESULT scenario={scenario} baseline_kib={baseline} peak_kib={rss} delta_kib={}",
                rss.saturating_sub(baseline)
            );
            std::hint::black_box(&snapshots);
            drop(active);
        }
        "phase2_k3_10tabs" | "current_10tabs" => {
            let warm = if scenario == "current_10tabs" {
                crate::watch::MAX_WARM_SLOTS
            } else {
                2
            };
            let snapshots: Vec<TabSnapshot> = (0..10).map(synthetic_tab_snapshot).collect();
            let mut players = Vec::new();
            for i in 0..=warm {
                let p = open_cached(ACTIVE_AHEAD, ACTIVE_BACK);
                if i < warm {
                    // Demote to warm: pause + shrink demuxer budget
                    p.set_paused(true).unwrap();
                    let (ahead, back) = if scenario == "current_10tabs" {
                        (
                            crate::watch::WARM_BUFFER_AHEAD,
                            crate::watch::WARM_BUFFER_BACK,
                        )
                    } else {
                        (WARM_AHEAD, WARM_BACK)
                    };
                    p.set_buffer_limits(ahead, back).unwrap();
                }
                players.push(p);
            }
            for p in &mut players {
                wait_buffered_settle(p, 200);
            }
            let peak_rss = rss_anon_kib();

            // Expire all inactive players.
            for p in players.iter_mut().take(warm) {
                p.stop().unwrap();
                wait_idle(p);
            }
            let after_ttl_rss = rss_anon_kib();
            println!(
                "RSS_RESULT scenario={scenario} baseline_kib={baseline} peak_kib={peak_rss} delta_kib={} after_ttl_kib={after_ttl_rss} after_ttl_delta_kib={}",
                peak_rss.saturating_sub(baseline),
                after_ttl_rss.saturating_sub(baseline)
            );
            std::hint::black_box(&snapshots);
            drop(players);
        }
        "naive_10tabs" => {
            // Naive 1-to-1: 10 live Mpv instances each keeping full 150/50 MiB buffer
            let mut players = Vec::new();
            for _ in 0..10 {
                let p = open_cached(ACTIVE_AHEAD, ACTIVE_BACK);
                players.push(p);
            }
            let rss = rss_anon_kib();
            println!(
                "RSS_RESULT scenario={scenario} baseline_kib={baseline} peak_kib={rss} delta_kib={}",
                rss.saturating_sub(baseline)
            );
            drop(players);
        }
        other => panic!("unknown benchmark scenario: {other}"),
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "empirical benchmark comparing baseline, Phase 1, Phase 2 (K=3), and Naive 1:1"]
fn tab_switch_phase_benchmarks() {
    if let Ok(scenario) = std::env::var(CHILD_SCENARIO_ENV) {
        let url = std::env::var(FIXTURE_URL_ENV).expect("fixture url env");
        run_rss_child(&scenario, &url);
        return;
    }

    let target_dir = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let pid = std::process::id();

    // 1) Pure Rust microbenchmarks (Snapshot capture/restore, ytdl_loaded parse, WarmPool)
    println!("\n=== 1. PURE RUST MICROBENCHMARKS ===");
    let iters = 1_000usize;
    let mut state = populated_state(TAB_STASH_COMMENTS_MAX);
    let t0 = Instant::now();
    for _ in 0..iters {
        let snap = WatchSnapshot {
            details: match std::mem::take(&mut state.details) {
                Fetch::Ready(d) => Some(d),
                _ => None,
            },
            comments: match std::mem::take(&mut state.comments) {
                Fetch::Ready(c) => Some(c),
                _ => None,
            },
            replies: std::mem::take(&mut state.replies),
            segments: std::mem::take(&mut state.segments),
            segments_loaded: std::mem::take(&mut state.segments_loaded),
            resolutions: std::mem::take(&mut state.resolutions),
            scroll_offset: state.watch_scroll_offset,
            ..WatchSnapshot::default()
        };
        if let Some(d) = snap.details {
            state.details = Fetch::Ready(d);
        }
        if let Some(c) = snap.comments {
            state.comments = Fetch::Ready(c);
        }
        state.replies = snap.replies;
        state.segments = snap.segments;
        state.segments_loaded = snap.segments_loaded;
        state.resolutions = snap.resolutions;
    }
    let snap_us = t0.elapsed().as_secs_f64() * 1e6 / iters as f64;
    println!("TabSnapshot move round-trip (100 comments + 10 replies): {snap_us:.2} us/switch");

    // Synthetic ~400 KB yt-dlp JSON with 80 formats + split requested_formats
    let mut formats = String::new();
    for i in 0..80 {
        if i > 0 {
            formats.push(',');
        }
        formats.push_str(&format!(
            r#"{{"format_id":"f{i}","vcodec":"vp9","acodec":"none","width":1920,"height":1080,"fps":60,"url":"https://rr1.example.invalid/v?expire=2000000000&pad={}"}}"#,
            "x".repeat(4000)
        ));
    }
    let big_json = format!(
        r#"{{"id":"dQw4w9WgXcQ","title":"Bench","channel":"Ch","channel_id":"UC123","duration":300,"view_count":999,"live_status":"not_live","requested_formats":[{{"url":"https://rr1.example.invalid/v?expire=2000000000","protocol":"https","vcodec":"vp9","acodec":"none","http_headers":{{"User-Agent":"UA"}}}},{{"url":"https://rr2.example.invalid/a?expire=2000000000","protocol":"https","vcodec":"none","acodec":"opus"}}],"formats":[{formats}]}}"#
    );
    let t0 = Instant::now();
    for _ in 0..50 {
        let parsed = ytdlp::ytdl_loaded(&big_json);
        std::hint::black_box(parsed);
    }
    let parse_ms = t0.elapsed().as_secs_f64() * 1e3 / 50.0;
    println!(
        "ytdl_loaded single-pass parse ({} KiB JSON, incl. StreamUrls): {parse_ms:.2} ms",
        big_json.len() / 1024
    );

    let mut pool = WarmPool::new(2);
    let _ = pool.demote_and_acquire("a".into(), 0usize, 1);
    let _ = pool.demote_and_acquire("b".into(), 1usize, 2);
    let mut active = ("c".to_owned(), 2usize);
    let t0 = Instant::now();
    for i in 0..100_000u64 {
        let target = if i % 2 == 0 { "a" } else { "b" };
        let next = pool
            .swap_warm(target, active.0.clone(), active.1, i + 10)
            .unwrap();
        active = (target.to_owned(), next);
    }
    let pool_ns = t0.elapsed().as_nanos() as f64 / 100_000.0;
    println!("WarmPool::swap_warm (K=3): {pool_ns:.1} ns/op");

    // 2) Real libmpv HTTP tab-switch latency benchmark (Phase 1 load_direct vs Phase 2 warm swap)
    println!("\n=== 2. REAL LIBMPV TAB-SWITCH LATENCY (localhost HTTP 720p MP4) ===");
    let mp4_path = target_dir.join(format!("tab_bench_{pid}.mp4"));
    let _rm_mp4 = RemoveOnDrop(mp4_path.clone());
    write_mp4_fixture(&mp4_path);
    let mp4_bytes = Arc::new(std::fs::read(&mp4_path).unwrap());
    let (http_url, _stop_srv, srv_thread) = spawn_http_file_server(mp4_bytes, "video.mp4");

    let ctx = egui::Context::default();
    let mut p_active = new_headless_mpv(&ctx, ACTIVE_AHEAD, ACTIVE_BACK);
    let mut p_warm = new_headless_mpv(&ctx, ACTIVE_AHEAD, ACTIVE_BACK);

    // Prime both players
    p_active
        .load_direct(&mpv::DirectLoad {
            primary_url: &http_url,
            audio_url: None,
            user_agent: None,
            sub_files: &[],
            start: Some(3.0),
            paused: false,
        })
        .unwrap();
    let _ = wait_loaded(&mut p_active);
    p_warm
        .load_direct(&mpv::DirectLoad {
            primary_url: &http_url,
            audio_url: None,
            user_agent: None,
            sub_files: &[],
            start: Some(6.0),
            paused: true,
        })
        .unwrap();
    let _ = wait_loaded(&mut p_warm);
    p_warm.set_buffer_limits(WARM_AHEAD, WARM_BACK).unwrap();

    // Measure Phase 1 (COLD load_direct seeking to start=5.0s, skipping yt-dlp) across 10 runs
    let mut cold_direct_ms = Vec::new();
    for i in 0..10 {
        let t0 = Instant::now();
        p_active
            .load_direct(&mpv::DirectLoad {
                primary_url: &http_url,
                audio_url: None,
                user_agent: None,
                sub_files: &[],
                start: Some(2.0 + (i % 5) as f64),
                paused: false,
            })
            .unwrap();
        let _ = wait_loaded(&mut p_active);
        cold_direct_ms.push(t0.elapsed().as_secs_f64() * 1e3);
    }

    // Measure Phase 2 (WARM swap: pause outgoing + shrink + swap + expand + unpause) across 10 runs
    let mut warm_swap_ms = Vec::new();
    for _ in 0..10 {
        let t0 = Instant::now();
        p_active.set_paused(true).unwrap();
        p_active.set_buffer_limits(WARM_AHEAD, WARM_BACK).unwrap();
        std::mem::swap(&mut p_active, &mut p_warm);
        p_active
            .set_buffer_limits(ACTIVE_AHEAD, ACTIVE_BACK)
            .unwrap();
        p_active.set_paused(false).unwrap();
        let _ = p_active.poll();
        warm_swap_ms.push(t0.elapsed().as_secs_f64() * 1e3);
    }
    cold_direct_ms.sort_by(f64::total_cmp);
    warm_swap_ms.sort_by(f64::total_cmp);
    println!(
        "Phase 1 (COLD load_direct over localhost HTTP, 10 runs): median={:.2} ms, min={:.2} ms, max={:.2} ms",
        cold_direct_ms[5], cold_direct_ms[0], cold_direct_ms[9]
    );
    println!(
        "Phase 2 (WARM K=3 swap + buffer resize + unpause, 10 runs): median={:.3} ms, min={:.3} ms, max={:.3} ms",
        warm_swap_ms[5], warm_swap_ms[0], warm_swap_ms[9]
    );

    drop(p_active);
    drop(p_warm);
    drop(_stop_srv);
    srv_thread.join().unwrap();

    // 3) Isolated-process Linux RssAnon memory benchmark across 10 open tabs
    println!("\n=== 3. ISOLATED PROCESS MEMORY (Linux /proc/self/status RssAnon, 10 Tabs) ===");
    let hd_mp4_path = target_dir.join(format!("tab_bench_1080p_{pid}.mp4"));
    let _rm_hd = RemoveOnDrop(hd_mp4_path.clone());
    write_1080p_mp4_fixture(&hd_mp4_path);
    let hd_bytes = Arc::new(std::fs::read(&hd_mp4_path).unwrap());
    println!(
        "1080p H.264 benchmark fixture size: {:.1} MiB",
        hd_bytes.len() as f64 / (1024.0 * 1024.0)
    );
    let (hd_url, _stop_hd_srv, hd_srv_thread) = spawn_http_file_server(hd_bytes, "hd.mp4");

    let exe = std::env::current_exe().unwrap();
    for scenario in [
        "baseline_10tabs",
        "phase1_10tabs",
        "phase2_k3_10tabs",
        "current_10tabs",
        "naive_10tabs",
    ] {
        let output = std::process::Command::new(&exe)
            .args([
                "--exact",
                "watch_bench::tab_switch_phase_benchmarks",
                "--nocapture",
                "--ignored",
            ])
            .env(CHILD_SCENARIO_ENV, scenario)
            .env(FIXTURE_URL_ENV, &hd_url)
            .output()
            .expect("spawn rss benchmark child");
        assert!(
            output.status.success(),
            "scenario {scenario} failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            if line.starts_with("RSS_RESULT ") {
                println!("{line}");
            }
        }
    }
    drop(_stop_hd_srv);
    hd_srv_thread.join().unwrap();
}
