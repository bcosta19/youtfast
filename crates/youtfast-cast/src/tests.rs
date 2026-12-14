use super::*;

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::catt::helper_candidates;

fn device() -> Device {
    Device {
        protocol: Protocol::GoogleCast,
        host: "192.168.1.20".parse().unwrap(),
        // Never used as a command, argument or shell expression.
        name: "TV; $(untrusted name)".into(),
    }
}

fn sponsor() -> youtfast_core::model::Segment {
    youtfast_core::model::Segment {
        category: "sponsor".into(),
        start: 10.0,
        end: 30.25,
        action: youtfast_core::model::SegmentAction::Skip,
    }
}

#[test]
fn automatic_skips_require_a_valid_matching_segment_and_tv_telemetry() {
    let segments = [sponsor()];
    let categories = youtfast_core::model::SponsorCategories::default();
    let base = serde_json::json!({"content_id":"abcdefghijk", "player_state":"PLAYING",
            "current_time":12.0, "stream_type":"BUFFERED", "supported_media_commands":2});
    let target = |info: &serde_json::Value| {
        cast_sponsor_target(
            &serde_json::to_vec(info).unwrap(),
            "abcdefghijk",
            &segments,
            &categories,
        )
        .unwrap()
    };
    assert_eq!(target(&base), Some(30.25));
    for (key, value) in [
        ("content_id", serde_json::json!("another_one")),
        ("player_state", serde_json::json!("PAUSED")),
        ("player_state", serde_json::json!("BUFFERING")),
        ("current_time", serde_json::Value::Null),
        ("current_time", serde_json::json!(-1)),
        ("current_time", serde_json::json!(30.25)),
        ("stream_type", serde_json::json!("LIVE")),
        ("supported_media_commands", serde_json::json!(0)),
    ] {
        let mut info = base.clone();
        info[key] = value;
        assert_eq!(target(&info), None, "unexpected seek for {key}");
    }
    for key in [
        "content_id",
        "player_state",
        "current_time",
        "stream_type",
        "supported_media_commands",
    ] {
        let mut info = base.clone();
        info.as_object_mut().unwrap().remove(key);
        assert_eq!(target(&info), None);
    }
    let mut segment = sponsor();
    segment.category = "intro".into();
    assert_eq!(
        sponsor_target(12.0, std::slice::from_ref(&segment), &categories),
        None
    );
    let mut custom = categories;
    custom.set(
        youtfast_core::model::SponsorCategory::Intro,
        youtfast_core::model::SponsorBehavior::AutoSkip,
    );
    assert_eq!(
        sponsor_target(12.0, std::slice::from_ref(&segment), &custom),
        Some(30.25)
    );
    let mut mute = sponsor();
    mute.action = youtfast_core::model::SegmentAction::Mute;
    assert_eq!(sponsor_target(12.0, &[mute], &categories), None);
    for position in [f64::NAN, f64::INFINITY, -1.0, 9.0, 29.0, 30.25] {
        assert_eq!(sponsor_target(position, &segments, &categories), None);
    }
    let mut invalid = sponsor();
    invalid.end = f64::INFINITY;
    assert_eq!(sponsor_target(12.0, &[invalid], &categories), None);
}

#[test]
fn discovery_is_bounded_deduplicated_and_limited_to_local_cast_targets() {
    let json = br#"{
            "a": {"host":"192.168.1.20","port":8009,"friendly_name":"  Living\nroom  "},
            "b": {"host":"192.168.1.20","port":8009,"friendly_name":"Duplicate"},
            "c": {"host":"8.8.8.8","port":8009,"friendly_name":"Public"},
            "d": {"host":"127.0.0.1","port":8009,"friendly_name":"Loopback"},
            "e": {"host":"192.168.1.30","port":80,"friendly_name":"Other port"},
            "f": {"host":"fd00::1","port":8009,"friendly_name":"Bedroom"}
        }"#;
    let found = devices(json).unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].name, "Bedroom");
    assert_eq!(found[1].name, "Livingroom");
    let entries: BTreeMap<_, _> = (1..=200)
            .map(|i| {
                (
                    i.to_string(),
                    serde_json::json!({"host":format!("192.168.1.{i}"), "port":8009, "friendly_name":"X".repeat(500)}),
                )
            })
            .collect();
    let found = devices(&serde_json::to_vec(&entries).unwrap()).unwrap();
    assert_eq!(found.len(), 128);
    assert!(found.iter().all(|d| d.name.len() == 100));
}

#[test]
fn speakers_are_not_listed_as_tvs_but_screens_are() {
    let json = br#"{
            "a": {"host":"192.168.1.20","port":8009,"friendly_name":"Kitchen","model_name":"Google Nest Mini"},
            "b": {"host":"192.168.1.21","port":8009,"friendly_name":"Hub","model_name":"Google Home Hub"},
            "c": {"host":"192.168.1.22","port":8009,"friendly_name":"TV","model_name":"BRAVIA 4K"},
            "d": {"host":"192.168.1.23","port":8009,"friendly_name":"Old"}
        }"#;
    let names: Vec<_> = devices(json).unwrap().into_iter().map(|d| d.name).collect();
    assert_eq!(names, ["Hub", "Old", "TV"]);
}

#[test]
fn both_routes_remain_selectable_for_a_tv_with_cast_and_dial() {
    let native = Device {
        host: "192.168.1.20".parse().unwrap(),
        name: "Living room TV".into(),
        protocol: Protocol::YouTube {
            endpoint: url::Url::parse("http://192.168.1.20:8008/apps/YouTube").unwrap(),
        },
    };
    let mut other = device();
    other.host = "192.168.1.30".parse().unwrap();
    let (devices, helper_missing) =
        merge_discovery(Ok(vec![device(), other.clone()]), Ok(vec![native.clone()]));
    assert!(!helper_missing);
    let found = devices.unwrap();
    assert_eq!(found.len(), 3);
    assert!(found.contains(&other));
    assert!(found.iter().any(|device| device.host == native.host
        && device.protocol == native.protocol
        && device.name == "Living room TV (YouTube TV)"));
    assert!(found.iter().any(|device| device.host == native.host
        && device.protocol == Protocol::GoogleCast
        && device.name.ends_with(" (Google Cast)")));
    assert_eq!(
        merge_discovery(Err(Error::MissingHelper), Ok(vec![native.clone()])),
        (Ok(vec![native]), true)
    );
}

#[test]
fn failed_native_discovery_is_not_reported_as_an_empty_success() {
    assert_eq!(
        merge_discovery(Ok(Vec::new()), Err(Error::Unavailable)),
        (Err(Error::Unavailable), false)
    );
    assert_eq!(
        merge_discovery(Ok(vec![device()]), Err(Error::Unavailable)),
        (Ok(vec![device()]), false)
    );
    assert_eq!(
        merge_discovery(Ok(Vec::new()), Ok(Vec::new())),
        (Ok(Vec::new()), false)
    );
}

#[test]
fn a_missing_helper_is_guidance_not_the_search_error() {
    // The search still succeeds, so the picker keeps its other routes.
    assert_eq!(
        merge_discovery(Err(Error::MissingHelper), Ok(Vec::new())),
        (Ok(Vec::new()), true)
    );
    // A native discovery failure is never blamed on the missing helper.
    assert_eq!(
        merge_discovery(Err(Error::MissingHelper), Err(Error::Unavailable)),
        (Err(Error::Unavailable), true)
    );
}

#[test]
fn helper_candidates_follow_pip_and_pipx_layout_newest_python_first() {
    let dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .join(format!("target/cast-candidates-{}", std::process::id()));
    let appdata = dir.join("appdata");
    for version in ["Python312", "Python313", "Python27"] {
        std::fs::create_dir_all(appdata.join("Python").join(version).join("Scripts")).unwrap();
    }
    let home = dir.join("home");
    assert_eq!(
        helper_candidates(&appdata, &home),
        [
            appdata.join("Python").join("Python313").join("Scripts"),
            appdata.join("Python").join("Python312").join("Scripts"),
            home.join(".local").join("bin"),
        ]
    );
    assert_eq!(
        helper_candidates(&dir.join("missing"), &home),
        [home.join(".local").join("bin")]
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn linked_tvs_are_reached_without_a_local_address_and_others_still_need_one() {
    let linked = Device {
        host: std::net::Ipv4Addr::UNSPECIFIED.into(),
        name: "TV".into(),
        protocol: Protocol::Linked {
            screen: "synthetic".into(),
        },
    };
    assert!(reachable(&linked));
    assert!(start_args(&linked, "abcdefghijk", 0).is_ok());
    let mut public = device();
    public.host = "8.8.8.8".parse().unwrap();
    assert!(!reachable(&public));
}

#[test]
fn checks_are_spaced_by_the_time_to_the_next_segment() {
    let categories = youtfast_core::model::SponsorCategories::default();
    let mut later = sponsor();
    later.start = 100.0;
    later.end = 120.0;
    let segments = [sponsor(), later];
    assert_eq!(next_segment_in(0.0, &segments, &categories), Some(10.0));
    assert_eq!(next_segment_in(12.0, &segments, &categories), Some(88.0));
    assert_eq!(next_segment_in(130.0, &segments, &categories), None);
    assert_eq!(next_segment_in(f64::NAN, &segments, &categories), None);
}

#[test]
fn discovery_never_turns_a_host_name_or_broken_json_into_a_command() {
    for json in [
        b"not json".as_slice(),
        br#"{"TV":{"host":"--help","port":8009,"friendly_name":"TV"}}"#,
        br#"{"TV":{"host":"example.com","port":8009,"friendly_name":"TV"}}"#,
    ] {
        assert_eq!(devices(json), Err(Error::InvalidResponse));
    }
    assert_eq!(devices(b"{}"), Ok(Vec::new()));
}

#[test]
fn sending_builds_only_a_canonical_youtube_url_without_credentials_or_playlists() {
    let args = start_args(&device(), "abcdefghijk", 84).unwrap();
    assert_eq!(
        args,
        [
            "--device",
            "192.168.1.20",
            "cast",
            "--no-playlist",
            "--no-subs",
            "--seek-to",
            "84",
            "https://www.youtube.com/watch?v=abcdefghijk"
        ]
    );
    for id in ["--help", "abcdefghij&", "https://example.com", "../../file"] {
        assert_eq!(start_args(&device(), id, 0), Err(Error::InvalidRequest));
    }
    let mut public = device();
    public.host = "8.8.8.8".parse().unwrap();
    assert_eq!(
        start_args(&public, "abcdefghijk", 0),
        Err(Error::InvalidRequest)
    );
    assert_eq!(
        control_args(&device(), Control::Forward),
        ["--device", "192.168.1.20", "ffwd", "10"]
    );
}

#[test]
fn confirmation_requires_the_requested_video_and_playing_state() {
    for content in ["abcdefghijk", "https://www.youtube.com/watch?v=abcdefghijk"] {
        let json = serde_json::json!({"content_id":content,"player_state":"PLAYING", "ignored":"private helper data"});
        assert!(confirmed(&serde_json::to_vec(&json).unwrap(), "abcdefghijk").unwrap());
    }
    for json in [
        br#"{}"#.as_slice(),
        br#"{"content_id":"abcdefghijk","player_state":"BUFFERING"}"#,
        br#"{"content_id":"abcdefghijk","player_state":"PAUSED"}"#,
        br#"{"content_id":"another_one","player_state":"PLAYING"}"#,
    ] {
        assert!(!confirmed(json, "abcdefghijk").unwrap());
    }
    assert_eq!(
        confirmed(b"private helper error", "abcdefghijk"),
        Err(Error::InvalidResponse)
    );
}

#[tokio::test]
async fn missing_helper_is_an_actionable_fixed_error() {
    let result = run(Path::new("target/nonexistent-catt-test/helper"), &[]).await;
    assert_eq!(result, Err(Error::MissingHelper));
    assert!(Error::MissingHelper.message().contains("Install catt"));
}

#[tokio::test]
async fn a_search_without_the_helper_still_succeeds_with_guidance() {
    let reply = execute(
        Path::new("target/nonexistent-catt-test/catt"),
        Request::Scan,
    )
    .await;
    let Reply::Scanned {
        devices,
        helper_missing,
    } = reply
    else {
        panic!("search reply missing")
    };
    assert_eq!(devices, Ok(Vec::new()));
    assert!(helper_missing);
}

#[cfg(unix)]
mod process {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(body: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let dir = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).join(format!(
                "target/cast-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let source = dir.join("catt.py");
            std::fs::write(&source, format!("#!/usr/bin/env python3\n{body}\n")).unwrap();
            // The executable is written by another process. A write
            // descriptor held here would be inherited by any child a
            // parallel test forks meanwhile, and running the helper
            // would then fail with ETXTBSY ("text file busy").
            let installed = std::process::Command::new("install")
                .args(["-m", "700"])
                .arg(&source)
                .arg(dir.join("catt"))
                .status()
                .unwrap();
            assert!(installed.success());
            Self(dir)
        }

        fn helper(&self) -> PathBuf {
            self.0.join("catt")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn helper_contract_covers_discovery_send_confirmation_and_control() {
        let fixture = Fixture::new(
            r#"
import sys, json
args = sys.argv[1:]
if args == ['scan', '--json-output']:
    print(json.dumps({'TV': {'host':'192.168.1.20', 'port':8009, 'friendly_name':'TV'}}))
else:
    assert args[:2] == ['--device', '192.168.1.20']
    if args[2] == 'cast':
        assert args[3:] == ['--no-playlist', '--no-subs', '--seek-to', '84', 'https://www.youtube.com/watch?v=abcdefghijk']
    elif args[2:] == ['info', '--json-output']:
        print(json.dumps({'content_id':'abcdefghijk', 'player_state':'PLAYING'}))
    else:
        assert args[2:] == ['pause']
"#,
        );
        let Reply::Scanned {
            devices: Ok(found),
            helper_missing: false,
        } = execute(&fixture.helper(), Request::Scan).await
        else {
            panic!("discovery failed")
        };
        assert_eq!(found.len(), 1);
        let reply = execute(
            &fixture.helper(),
            Request::Start {
                device: found[0].clone(),
                video: "abcdefghijk".into(),
                seconds: 84,
            },
        )
        .await;
        assert!(matches!(reply, Reply::Started { result: Ok(()), .. }));
        let reply = execute(
            &fixture.helper(),
            Request::Control {
                device: found[0].clone(),
                control: Control::Pause,
            },
        )
        .await;
        assert!(matches!(reply, Reply::Controlled { result: Ok(()), .. }));
    }

    #[tokio::test]
    async fn sponsor_monitor_checks_cancellation_after_reading_tv_position() {
        let fixture = Fixture::new(
            r#"
import sys, json, time
from pathlib import Path
root = Path(__file__).parent
args = sys.argv[1:]
assert args[:2] == ['--device', '192.168.1.20']
if args[2:] == ['info', '--json-output']:
    (root / 'checking').touch()
    deadline = time.monotonic() + 5
    while not (root / 'release').exists():
        assert time.monotonic() < deadline, 'telemetry was not released'
        time.sleep(0.01)
    print(json.dumps({'content_id':'abcdefghijk', 'player_state':'PLAYING', 'current_time':12,
        'stream_type':'BUFFERED', 'supported_media_commands':2}))
else:
    assert args[2:] == ['seek', '31']
    (root / 'sought').touch()
"#,
        );
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        for allow_seek in [false, true] {
            let enabled = Arc::new(AtomicBool::new(true));
            let helper = fixture.helper();
            let check = execute(
                &helper,
                Request::CheckSponsor {
                    device: device(),
                    video: "abcdefghijk".into(),
                    segments: vec![sponsor()],
                    categories: youtfast_core::model::SponsorCategories::default(),
                    enabled: Arc::clone(&enabled),
                },
            );
            let release_telemetry = async {
                let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
                while !fixture.0.join("checking").exists() {
                    assert!(
                        tokio::time::Instant::now() < deadline,
                        "helper did not start"
                    );
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                if !allow_seek {
                    enabled.store(false, Ordering::Relaxed);
                }
                std::fs::write(fixture.0.join("release"), "").unwrap();
            };
            let (reply, ()) = tokio::join!(check, release_telemetry);
            let Reply::SponsorChecked(result) = reply else {
                panic!("wrong reply")
            };
            assert_eq!(result.unwrap().skipped, allow_seek.then_some(30.25));
            assert_eq!(fixture.0.join("sought").exists(), allow_seek);
            std::fs::remove_file(fixture.0.join("checking")).unwrap();
            std::fs::remove_file(fixture.0.join("release")).unwrap();
        }
    }

    #[test]
    fn lan_cast_control_cancels_sponsor_checks_even_during_youtube_pause() {
        let fixture = Fixture::new(
            r#"
import sys, json, time
from pathlib import Path
args = sys.argv[1:]
if args[2:] == ['info', '--json-output']:
    Path(__file__).with_name('checking').touch()
    time.sleep(30)
    print('{}')
elif args[2:] == ['stop']:
    pass
else:
    raise AssertionError('unexpected command')
"#,
        );
        let gate = RequestGate::default();
        gate.begin(youtfast_youtube::backoff::RequestIntent::Background)
            .unwrap()
            .limited(None);
        let worker =
            Worker::start_program(egui::Context::default(), fixture.helper(), false, gate).unwrap();
        worker
            .send(Request::CheckSponsor {
                device: device(),
                video: "abcdefghijk".into(),
                segments: vec![sponsor()],
                categories: youtfast_core::model::SponsorCategories::default(),
                enabled: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
            })
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !fixture.0.join("checking").exists() {
            assert!(std::time::Instant::now() < deadline, "helper did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        worker
            .send(Request::Control {
                device: device(),
                control: Control::Stop,
            })
            .unwrap();
        loop {
            if worker.poll().any(|reply| {
                matches!(
                    reply,
                    Reply::Controlled {
                        control: Control::Stop,
                        result: Ok(())
                    }
                )
            }) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "stop waited for background telemetry"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[tokio::test]
    async fn helper_failures_and_excess_output_never_escape_as_raw_diagnostics() {
        let fixture = Fixture::new(
            "import sys\nprint('synthetic private diagnostic', file=sys.stderr)\nsys.exit(1)",
        );
        assert_eq!(run(&fixture.helper(), &[]).await, Err(Error::Failed));
        let fixture = Fixture::new("print('x' * 300000)");
        assert_eq!(
            run(&fixture.helper(), &[]).await,
            Err(Error::InvalidResponse)
        );
    }

    #[tokio::test]
    async fn cancelling_a_stalled_helper_kills_it_before_late_side_effects() {
        let fixture = Fixture::new(
            "import pathlib, time\ntime.sleep(0.5)\npathlib.Path(__file__).with_name('late').touch()",
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(50), run(&fixture.helper(), &[]))
                .await
                .is_err()
        );
        tokio::time::sleep(Duration::from_millis(650)).await;
        assert!(!fixture.0.join("late").exists());
    }

    #[test]
    fn closing_worker_waits_for_pending_helper_cancellation() {
        let fixture = Fixture::new(
            "import pathlib, time\npathlib.Path(__file__).with_name('started').touch()\ntime.sleep(0.5)\npathlib.Path(__file__).with_name('late').touch()",
        );
        let worker = Worker::start_program(
            egui::Context::default(),
            fixture.helper(),
            false,
            RequestGate::default(),
        )
        .unwrap();
        assert!(worker.send(Request::Scan).is_ok());
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !fixture.0.join("started").exists() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(worker);
        std::thread::sleep(Duration::from_millis(650));
        assert!(!fixture.0.join("late").exists());
    }
}
