//! Pre-fix baseline measurements for `youtfast-youtube` (`thumbs`, `innertube::http`,
//! `innertube::watch`, `innertube::items`, and `serde_json` `from_str` vs `from_slice`).
//!
//! Run with:
//! `cargo test --release -p youtfast-youtube --test perf_baseline -- --ignored --nocapture --test-threads=1`

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use image::ImageEncoder;
use serde_json::{Value, json};
use youtfast_youtube::{innertube, thumbs};

struct RemoveDirOnDrop(PathBuf);
impl Drop for RemoveDirOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tiny_png() -> Vec<u8> {
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(&[12, 34, 56, 255], 1, 1, image::ExtendedColorType::Rgba8)
        .unwrap();
    bytes
}

fn spawn_png_server(png: Arc<Vec<u8>>, expected: usize) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        for _ in 0..expected {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut req_buf = [0u8; 4096];
            let _ = stream.read(&mut req_buf);
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                png.len()
            );
            let _ = stream
                .write_all(header.as_bytes())
                .and_then(|()| stream.write_all(&png));
        }
    });
    (format!("http://{addr}"), handle)
}

fn synthetic_lockup(index: usize) -> Value {
    let id = format!("vid{index:08}");
    let ch_id = format!("UC{:022}", index % 50);
    json!({
        "lockupViewModel": {
            "contentType": "LOCKUP_CONTENT_TYPE_VIDEO",
            "contentId": id,
            "contentImage": {
                "thumbnailViewModel": {
                    "overlays": [{
                        "thumbnailOverlayBadgeViewModel": {
                            "thumbnailBadges": [{
                                "thumbnailBadgeViewModel": { "text": "12:34" }
                            }]
                        }
                    }]
                }
            },
            "metadata": {
                "lockupMetadataViewModel": {
                    "title": { "content": format!("Video {index} title about systems programming") },
                    "image": {
                        "decoratedAvatarViewModel": {
                            "avatar": {
                                "avatarViewModel": {
                                    "image": {
                                        "sources": [{ "url": "https://yt3.ggpht.com/avatar", "width": 68 }]
                                    }
                                }
                            }
                        }
                    },
                    "metadata": {
                        "contentMetadataViewModel": {
                            "metadataRows": [
                                {
                                    "metadataParts": [{
                                        "text": {
                                            "content": format!("Channel {}", index % 50),
                                            "commandRuns": [{
                                                "onTap": {
                                                    "innertubeCommand": {
                                                        "browseEndpoint": { "browseId": ch_id }
                                                    }
                                                }
                                            }]
                                        }
                                    }]
                                },
                                {
                                    "metadataParts": [
                                        { "text": { "content": "1,234,567 views" } },
                                        { "text": { "content": "2 days ago" } }
                                    ]
                                }
                            ]
                        }
                    }
                }
            }
        }
    })
}

fn synthetic_attributed_text(runs_count: usize) -> Value {
    let mut content = String::new();
    let mut command_runs = Vec::with_capacity(runs_count);
    for i in 0..runs_count {
        if i > 0 {
            content.push_str(" • ");
        }
        let start = content.encode_utf16().count();
        if i % 2 == 0 {
            let link = format!("https://example.invalid/item/{i}");
            let len = link.encode_utf16().count();
            content.push_str(&link);
            command_runs.push(json!({
                "startIndex": start,
                "length": len,
                "onTap": { "innertubeCommand": { "urlEndpoint": { "url": link } } }
            }));
        } else {
            let ts = format!("{}:{:02}", i % 59, i % 60);
            let len = ts.encode_utf16().count();
            content.push_str(&ts);
            command_runs.push(json!({
                "startIndex": start,
                "length": len,
                "onTap": {
                    "innertubeCommand": {
                        "watchEndpoint": { "videoId": "dQw4w9WgXcQ", "startTimeSeconds": i * 5 }
                    }
                }
            }));
        }
    }
    json!({
        "content": content,
        "commandRuns": command_runs
    })
}

fn synthetic_next_payload() -> Value {
    let chapters: Vec<Value> = (0..30)
        .map(|i| {
            json!({
                "macroMarkersListItemRenderer": {
                    "title": { "simpleText": format!("Chapter {i}") },
                    "onTap": { "watchEndpoint": { "startTimeSeconds": i * 45 } }
                }
            })
        })
        .collect();
    let related: Vec<Value> = (0..20)
        .map(|i| json!({ "itemSectionRenderer": { "contents": [synthetic_lockup(i)] } }))
        .collect();
    json!({
        "responseContext": { "visitorData": "CgtTeW50aGV0aWNEYXRh" },
        "contents": {
            "twoColumnWatchNextResults": {
                "results": {
                    "results": {
                        "contents": [
                            {
                                "videoPrimaryInfoRenderer": {
                                    "title": { "simpleText": "Synthetic Benchmark Video Title" },
                                    "viewCount": {
                                        "videoViewCountRenderer": {
                                            "viewCount": { "simpleText": "1,234,567 views" },
                                            "isLive": false
                                        }
                                    },
                                    "dateText": { "simpleText": "Oct 4, 2026" },
                                    "videoActions": {
                                        "menuRenderer": {
                                            "topLevelButtons": [{
                                                "segmentedLikeDislikeButtonViewModel": {
                                                    "likeButtonViewModel": {
                                                        "likeButtonViewModel": {
                                                            "toggleButtonViewModel": {
                                                                "toggleButtonViewModel": {
                                                                    "defaultButtonViewModel": {
                                                                        "buttonViewModel": { "title": "42,500" }
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }]
                                        }
                                    }
                                }
                            },
                            {
                                "videoSecondaryInfoRenderer": {
                                    "owner": {
                                        "videoOwnerRenderer": {
                                            "title": { "simpleText": "Synthetic Channel" },
                                            "navigationEndpoint": { "browseEndpoint": { "browseId": "UC0000000000000000000001" } },
                                            "subscriberCountText": { "simpleText": "1,500,000 subscribers" },
                                            "thumbnail": { "thumbnails": [{ "url": "https://yt3.ggpht.com/a", "width": 88 }] }
                                        }
                                    },
                                    "attributedDescription": synthetic_attributed_text(200)
                                }
                            }
                        ]
                    }
                },
                "secondaryResults": {
                    "secondaryResults": { "results": related }
                }
            }
        },
        "engagementPanels": [
            {
                "engagementPanelSectionListRenderer": {
                    "panelIdentifier": "engagement-panel-macro-markers-description-chapters",
                    "content": { "macroMarkersListRenderer": { "contents": chapters } }
                }
            },
            {
                "engagementPanelSectionListRenderer": {
                    "panelIdentifier": "engagement-panel-comments-section",
                    "header": {
                        "engagementPanelTitleHeaderRenderer": {
                            "contextualInfo": { "simpleText": "1,234" }
                        }
                    },
                    "content": {
                        "sectionListRenderer": {
                            "contents": [{
                                "continuationItemRenderer": {
                                    "continuationEndpoint": {
                                        "continuationCommand": { "token": "synthetic-comments-token" }
                                    }
                                }
                            }]
                        }
                    }
                }
            }
        ]
    })
}

#[test]
#[ignore = "a measurement, not a check; run with --release -p youtfast-youtube --test perf_baseline -- --ignored --nocapture --test-threads=1"]
fn youtube_perf_baseline() {
    // 1. Thumbnail disk cache: 2,000 existing files + 50 cold concurrent misses across 4 threads.
    let target_dir = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let cache_dir = target_dir.join(format!("perf_thumbs_{}", std::process::id()));
    let _cleanup = RemoveDirOnDrop(cache_dir.clone());
    std::fs::create_dir_all(&cache_dir).unwrap();

    let png = Arc::new(tiny_png());
    let mut cached_paths = Vec::with_capacity(200);
    for i in 0..2_000 {
        let p = cache_dir.join(format!("seed_{i:04}.img"));
        std::fs::write(&p, png.as_slice()).unwrap();
        if i < 200 {
            cached_paths.push(p);
        }
    }

    let misses = 50usize;
    let (base_url, server_handle) = spawn_png_server(Arc::clone(&png), misses);
    let urls: Arc<Vec<String>> = Arc::new(
        (0..misses)
            .map(|i| format!("{base_url}/t/{i}.png"))
            .collect(),
    );
    let next_idx = Arc::new(AtomicUsize::new(0));

    let t0 = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..thumbs::DOWNLOADS {
            let urls = Arc::clone(&urls);
            let next_idx = Arc::clone(&next_idx);
            let dir = &cache_dir;
            s.spawn(move || {
                loop {
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= urls.len() {
                        break;
                    }
                    let url = &urls[idx];
                    let path = thumbs::path(dir, url);
                    thumbs::fetch(url, &path).expect("thumbnail fetch succeeds");
                }
            });
        }
    });
    let fetch_total_ms = t0.elapsed().as_secs_f64() * 1_000.0;
    server_handle.join().unwrap();
    println!(
        "perf_baseline thumbs_fetch_cold_2000_cache total={fetch_total_ms:.2}ms mean_per_miss={:.2}ms misses={misses}",
        fetch_total_ms / misses as f64
    );

    // 2. Thumbnail disk cache hits: 200 calls to thumbs::cached.
    let t0 = Instant::now();
    let mut hit_bytes = 0usize;
    for path in &cached_paths {
        let bytes = thumbs::cached(path).expect("cached hit");
        hit_bytes += bytes.len();
    }
    assert!(hit_bytes > 0);
    let cached_ms = t0.elapsed().as_secs_f64() * 1_000.0;
    println!(
        "perf_baseline thumbs_cached_hits total_200={cached_ms:.3}ms mean={:.4}ms",
        cached_ms / cached_paths.len() as f64
    );

    // 3. Repeated OS TLS certificate store loading in innertube::http().
    let t0 = Instant::now();
    for _ in 0..20 {
        let client = innertube::http().build().expect("innertube http build");
        std::hint::black_box(client);
    }
    let tls_ms = t0.elapsed().as_secs_f64() * 1_000.0;
    println!(
        "perf_baseline innertube_http_tls_init total_20={tls_ms:.2}ms mean={:.2}ms",
        tls_ms / 20.0
    );

    // 4. Multi-pass watch::parse_details on a synthetic next payload.
    let next_doc = synthetic_next_payload();
    let t0 = Instant::now();
    for _ in 0..50 {
        let details = innertube::watch::parse_details(&next_doc, "dQw4w9WgXcQ");
        assert!(!details.title.is_empty());
        assert_eq!(details.chapters.len(), 30);
        assert!(!details.description.is_empty());
        std::hint::black_box(details);
    }
    let details_ms = t0.elapsed().as_secs_f64() * 1_000.0 / 50.0;
    println!("perf_baseline innertube_parse_details mean={details_ms:.3}ms iters=50");

    // 5. items::collect_videos_and_ctoken on 200 lockupViewModel items.
    let lockups: Vec<Value> = (0..200)
        .map(|i| json!({ "richItemRenderer": { "content": synthetic_lockup(i) } }))
        .collect();
    let browse_doc = json!({
        "contents": {
            "twoColumnBrowseResultsRenderer": {
                "tabs": [{
                    "tabRenderer": {
                        "content": {
                            "richGridRenderer": { "contents": lockups }
                        }
                    }
                }]
            }
        }
    });
    let t0 = Instant::now();
    for _ in 0..50 {
        let (videos, _) = innertube::items::collect_videos_and_ctoken(&browse_doc);
        assert_eq!(videos.len(), 200);
        std::hint::black_box(videos);
    }
    let lockup_ms = t0.elapsed().as_secs_f64() * 1_000.0 / 50.0;
    println!(
        "perf_baseline innertube_collect_videos_lockups mean={lockup_ms:.3}ms iters=50 items=200"
    );

    // 6. items::spans_from_value on 500 attributed commandRuns.
    let attr = synthetic_attributed_text(500);
    let t0 = Instant::now();
    for _ in 0..200 {
        let spans = innertube::items::spans_from_value(Some(&attr), "dQw4w9WgXcQ");
        assert!(!spans.is_empty());
        std::hint::black_box(spans);
    }
    let spans_ms = t0.elapsed().as_secs_f64() * 1_000.0 / 200.0;
    println!("perf_baseline innertube_spans_attributed mean={spans_ms:.3}ms iters=200 runs=500");

    // 7. serde_json String::from_utf8 + from_str vs from_slice on ~1.5 MiB JSON.
    let big_items: Vec<Value> = (0..1_200).map(synthetic_lockup).collect();
    let big_bytes = serde_json::to_vec(&json!({ "items": big_items })).unwrap();
    let t0 = Instant::now();
    for _ in 0..20 {
        let text = String::from_utf8(big_bytes.clone()).unwrap();
        let val: Value = serde_json::from_str(&text).unwrap();
        std::hint::black_box(val);
    }
    let via_text_ms = t0.elapsed().as_secs_f64() * 1_000.0 / 20.0;
    let t0 = Instant::now();
    for _ in 0..20 {
        let val: Value = serde_json::from_slice(&big_bytes).unwrap();
        std::hint::black_box(val);
    }
    let via_slice_ms = t0.elapsed().as_secs_f64() * 1_000.0 / 20.0;
    println!(
        "perf_baseline serde_json_1500kib size_kib={} text_from_str={via_text_ms:.3}ms slice_from_slice={via_slice_ms:.3}ms",
        big_bytes.len() / 1024
    );
}
