use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Whether a process is gone or only waiting to be reaped.
#[cfg(target_os = "linux")]
fn exited(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |stat| {
        stat.rsplit_once(')')
            .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z'))
    })
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn stopping_a_download_stops_the_processes_yt_dlp_started() {
    // A stand-in for yt-dlp that starts a long-running helper, as yt-dlp
    // starts ffmpeg and a one-file launcher starts the real downloader.
    let mut command = Command::new("sh");
    command
        .args(["-c", "sleep 30 & echo $!; wait"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    own_process_group(&mut command);
    let mut child = command.spawn().expect("sh runs");
    let stdout = child.stdout.take().expect("piped stdout");
    let helper: u32 = BufReader::new(stdout)
        .lines()
        .next_line()
        .await
        .expect("readable stdout")
        .expect("helper pid line")
        .trim()
        .parse()
        .expect("numeric pid");
    assert!(!exited(helper));

    stop_tree(&mut child).await;

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !exited(helper) {
        assert!(
            std::time::Instant::now() < deadline,
            "the helper outlived its stopped parent"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn sample_args(quality: DownloadQuality, ffmpeg: bool) -> DownloadArgs {
    DownloadArgs {
        id: "dQw4w9WgXcQ".into(),
        quality,
        ffmpeg,
        home: PathBuf::from("/downloads/home"),
        temp: PathBuf::from("/downloads/temp"),
        thumbnails: PathBuf::from("/downloads/thumbs"),
        subtitles: false,
        subtitle_languages: Vec::new(),
        rate_limit_bytes_per_sec: None,
    }
}

fn as_strings(args: &[OsString]) -> Vec<String> {
    args.iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect()
}

#[test]
fn args_are_always_signed_out_and_place_url_after_double_dash() {
    for (quality, ffmpeg) in [
        (DownloadQuality::Video(1080), true),
        (DownloadQuality::Video(720), true),
        (DownloadQuality::Single, false),
        (DownloadQuality::Audio, false),
    ] {
        let argv = as_strings(&sample_args(quality, ffmpeg).args().unwrap());
        assert!(argv.contains(&"--ignore-config".to_owned()));
        assert!(argv.contains(&"--no-playlist".to_owned()));
        assert!(
            !argv
                .iter()
                .any(|a| a.contains("cookie") || a.contains("Cookie")),
            "unexpected cookie flag in {argv:?}"
        );
        let len = argv.len();
        assert_eq!(argv[len - 2], "--");
        assert_eq!(argv[len - 1], "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
    }
}

#[test]
fn args_match_format_and_reject_missing_ffmpeg_or_invalid_id() {
    let v1080 = as_strings(
        &sample_args(DownloadQuality::Video(1080), true)
            .args()
            .unwrap(),
    );
    assert!(v1080.contains(&"bv*[height<=1080]+ba/b[height<=1080]/b".to_owned()));
    assert!(v1080.contains(&"res:1080,ext:mp4:m4a".to_owned()));
    assert!(v1080.contains(&"mp4/mkv".to_owned()));

    let single = as_strings(&sample_args(DownloadQuality::Single, false).args().unwrap());
    assert!(single.contains(&"b[vcodec!=none][acodec!=none]/b".to_owned()));
    assert!(!single.contains(&"--merge-output-format".to_owned()));

    let audio = as_strings(&sample_args(DownloadQuality::Audio, false).args().unwrap());
    assert!(audio.contains(&"ba[ext=m4a]/ba".to_owned()));

    assert_eq!(
        sample_args(DownloadQuality::Video(720), false).args(),
        Err(DownloadError::FfmpegMissing)
    );

    let mut bad = sample_args(DownloadQuality::Audio, false);
    bad.id = "--exec=evil".into();
    assert_eq!(bad.args(), Err(DownloadError::Other));
}

#[test]
fn parse_line_handles_progress_meta_done_merger_and_errors() {
    let progress = parse_line("yf:progress downloading 1048576 NA 5242880 524288.5 8").unwrap();
    assert_eq!(
        progress,
        Line::Progress {
            status: "downloading".into(),
            downloaded: Some(1_048_576),
            total: None,
            estimate: Some(5_242_880),
            speed: Some(524_288.5),
            eta: Some(8),
        }
    );

    let meta = parse_line(
        r#"yf:meta {"id":"dQw4w9WgXcQ","title":"Sample","channel":"Creator","channel_id":"UC12345","duration":213.0,"view_count":999,"upload_date":"20240515","description":"Hello","chapters":[{"title":"Intro","start_time":0.0},{"title":"Main","start_time":42.5}],"filesize_approx":12345678}"#,
    )
    .unwrap();
    let Line::Meta(meta) = meta else {
        panic!("expected meta");
    };
    assert_eq!(meta.filesize_approx, Some(12_345_678));
    let offline = meta.to_offline_meta();
    assert_eq!(offline.upload_date.as_deref(), Some("2024-05-15"));
    assert_eq!(offline.views, Some(999));
    assert_eq!(offline.channel_id.as_deref(), Some("UC12345"));
    assert_eq!(offline.chapters.len(), 2);
    assert_eq!(offline.chapters[1].name, "Main");

    let done =
        parse_line(r#"yf:done "/home/user/Videos/YouTFast/My Video [dQw4w9WgXcQ].mp4""#).unwrap();
    assert_eq!(
        done,
        Line::Done(PathBuf::from(
            "/home/user/Videos/YouTFast/My Video [dQw4w9WgXcQ].mp4"
        ))
    );

    assert_eq!(
        parse_line("[Merger] Merging formats into \"out.mp4\""),
        Some(Line::Merging)
    );

    let cases = [
        (
            "ERROR: [youtube] dQw4w9WgXcQ: Sign in to confirm you're not a bot",
            DownloadError::BotCheck,
        ),
        (
            "ERROR: unable to download video data: HTTP Error 429: Too Many Requests",
            DownloadError::RateLimited,
        ),
        (
            "ERROR: [youtube] id: Sign in to confirm your age",
            DownloadError::SignInRequired,
        ),
        (
            "ERROR: [youtube] id: Join this channel to get access to members-only content",
            DownloadError::SignInRequired,
        ),
        (
            "ERROR: [youtube] id: Private video. Sign in if you've been granted access",
            DownloadError::Unavailable,
        ),
        (
            "ERROR: [youtube] id: Video unavailable. The uploader has not made this video available in your country",
            DownloadError::Unavailable,
        ),
        (
            "ERROR: unable to download video data: HTTP Error 403: Forbidden",
            DownloadError::Forbidden,
        ),
        (
            "ERROR: [youtube] id: nsig extraction failed",
            DownloadError::Extraction,
        ),
        (
            "ERROR: unable to write data: [Errno 28] No space left on device",
            DownloadError::DiskFull,
        ),
        (
            "ERROR: unable to open for writing: [Errno 13] Permission denied",
            DownloadError::FolderUnwritable,
        ),
        (
            "ERROR: Unable to download webpage: Connection timed out",
            DownloadError::Network,
        ),
        (
            "ERROR: something completely unexpected",
            DownloadError::Other,
        ),
    ];
    for (line, expected) in cases {
        assert_eq!(
            parse_line(line),
            Some(Line::Error(expected)),
            "line: {line}"
        );
    }
}

#[test]
fn progress_tracker_combines_single_and_merged_streams_below_one() {
    let mut single = ProgressTracker::default();
    let half = single.update(
        "downloading",
        Some(500),
        Some(1000),
        None,
        Some(250.0),
        Some(2),
    );
    assert_eq!(half.downloaded, 500);
    assert_eq!(half.total, Some(1000));
    assert_eq!(half.fraction, Some(0.5));

    let done = single.update("finished", Some(1000), Some(1000), None, None, None);
    assert_eq!(done.downloaded, 1000);
    assert!(done.fraction.unwrap() < 1.0);

    let mut merged = ProgressTracker::default();
    merged.set_expected_total(Some(1500));
    let v_mid = merged.update(
        "downloading",
        Some(500),
        Some(1000),
        None,
        Some(500.0),
        Some(1),
    );
    assert_eq!(v_mid.downloaded, 500);
    assert_eq!(v_mid.total, Some(1500));
    let v_done = merged.update("finished", Some(1000), Some(1000), None, None, None);
    assert_eq!(v_done.downloaded, 1000);
    // Repeated finished line for the same stream does not double-count.
    let v_done_again = merged.update("finished", Some(1000), Some(1000), None, None, None);
    assert_eq!(v_done_again.downloaded, 1000);

    let a_mid = merged.update(
        "downloading",
        Some(250),
        Some(500),
        None,
        Some(250.0),
        Some(1),
    );
    assert_eq!(a_mid.downloaded, 1250);
    assert_eq!(a_mid.total, Some(1500));
    assert!((a_mid.fraction.unwrap() - (1250.0 / 1500.0)).abs() < 0.01);

    let a_done = merged.update("finished", Some(500), Some(500), None, None, None);
    assert_eq!(a_done.downloaded, 1500);
    assert!(a_done.fraction.unwrap() < 1.0);
}

#[tokio::test]
#[ignore = "live network download; run explicitly when checking yt-dlp end to end"]
async fn live_audio_download_of_creative_commons_short() {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!(
            "live-download-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
    let args = DownloadArgs {
        // Caminandes 2: Gran Dillama, Blender Foundation, CC BY-SA 3.0.
        id: "Z4C82eyhwgU".into(),
        quality: DownloadQuality::Audio,
        ffmpeg: false,
        home: root.join("home"),
        temp: root.join("temp"),
        thumbnails: root.join("thumbs"),
        subtitles: false,
        subtitle_languages: Vec::new(),
        rate_limit_bytes_per_sec: None,
    };
    let (_tx, rx) = watch::channel(false);
    let mut saw_meta = false;
    let output = run(
        &args,
        |line| {
            if matches!(line, Line::Meta(_)) {
                saw_meta = true;
            }
        },
        rx,
    )
    .await
    .expect("live audio download succeeded");
    assert!(output.path.is_file());
    assert!(saw_meta);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn args_matrix_covers_subtitles_chapters_and_rate_limits() {
    use youtfast_core::download::DownloadSpeedLimit;

    // 1. Subtitles OFF, ffmpeg OFF: no subtitle flags, no --embed-chapters.
    let off_no_ff = as_strings(&sample_args(DownloadQuality::Single, false).args().unwrap());
    assert!(!off_no_ff.contains(&"--embed-chapters".to_owned()));
    assert!(!off_no_ff.contains(&"--write-subs".to_owned()));
    assert!(!off_no_ff.contains(&"--embed-subs".to_owned()));

    // 2. Subtitles OFF, ffmpeg ON: --embed-chapters present, no subtitle flags.
    let off_ff = as_strings(
        &sample_args(DownloadQuality::Video(1080), true)
            .args()
            .unwrap(),
    );
    assert!(off_ff.contains(&"--embed-chapters".to_owned()));
    assert!(!off_ff.contains(&"--write-subs".to_owned()));
    assert!(!off_ff.contains(&"--embed-subs".to_owned()));

    // 3. Subtitles ON, ffmpeg ON: --write-subs, --write-auto-subs, --sub-langs, --sub-format vtt/best, --embed-subs, --embed-chapters, no sidecar print.
    let mut on_ff_args = sample_args(DownloadQuality::Video(720), true);
    on_ff_args.subtitles = true;
    on_ff_args.subtitle_languages = vec!["pt".into(), "en".into()];
    let on_ff = as_strings(&on_ff_args.args().unwrap());
    assert!(on_ff.contains(&"--embed-chapters".to_owned()));
    assert!(on_ff.contains(&"--write-subs".to_owned()));
    assert!(on_ff.contains(&"--write-auto-subs".to_owned()));
    assert!(on_ff.contains(&"--sub-langs".to_owned()));
    assert!(on_ff.contains(&"pt(-[a-zA-Z0-9]+)?,en(-[a-zA-Z0-9]+)?,.*-orig,-live_chat".to_owned()));
    assert!(on_ff.contains(&"--sub-format".to_owned()));
    assert!(on_ff.contains(&"vtt/best".to_owned()));
    assert!(on_ff.contains(&"--embed-subs".to_owned()));
    assert!(!on_ff.iter().any(|a| a.contains("yf:subs")));

    // 4. Subtitles ON, ffmpeg OFF: sidecar .vtt flags + yf:subs print, no --embed-subs, no --embed-chapters.
    let mut on_no_ff_args = sample_args(DownloadQuality::Single, false);
    on_no_ff_args.subtitles = true;
    on_no_ff_args.subtitle_languages = vec!["en".into()];
    let on_no_ff = as_strings(&on_no_ff_args.args().unwrap());
    assert!(!on_no_ff.contains(&"--embed-chapters".to_owned()));
    assert!(on_no_ff.contains(&"--write-subs".to_owned()));
    assert!(on_no_ff.contains(&"--write-auto-subs".to_owned()));
    assert!(on_no_ff.contains(&"en(-[a-zA-Z0-9]+)?,.*-orig,-live_chat".to_owned()));
    assert!(on_no_ff.contains(&"vtt/best".to_owned()));
    assert!(!on_no_ff.contains(&"--embed-subs".to_owned()));
    assert!(on_no_ff.iter().any(|a| a.contains("yf:subs")));

    // 5. Rate limit -r across 1, 2, 3 parallel jobs.
    for (parallel, expected) in [(1u8, "5000000"), (2u8, "2500000"), (3u8, "1666666")] {
        let mut limited = sample_args(DownloadQuality::Audio, false);
        limited.rate_limit_bytes_per_sec = DownloadSpeedLimit::Mb5.per_job_bytes_per_sec(parallel);
        let argv = as_strings(&limited.args().unwrap());
        let pos = argv.iter().position(|a| a == "-r").expect("missing -r");
        assert_eq!(argv[pos + 1], expected, "parallel={parallel}");
    }
    let unlimited = as_strings(&sample_args(DownloadQuality::Audio, false).args().unwrap());
    assert!(!unlimited.contains(&"-r".to_owned()));
}

#[test]
fn parse_subtitles_and_find_sidecar_subtitles_extract_only_matching_tracks() {
    let parsed = parse_line(
        r#"yf:subs {"en":{"ext":"vtt","filepath":"/dl/Clip [dQw4w9WgXcQ].en.vtt"},"pt-orig":{"ext":"vtt","filepath":"/dl/Clip [dQw4w9WgXcQ].pt-orig.vtt"}}"#,
    )
    .unwrap();
    assert_eq!(
        parsed,
        Line::Subtitles(vec![
            PathBuf::from("/dl/Clip [dQw4w9WgXcQ].en.vtt"),
            PathBuf::from("/dl/Clip [dQw4w9WgXcQ].pt-orig.vtt"),
        ])
    );
    assert_eq!(parse_line("yf:subs null"), None);
    assert_eq!(parse_line("yf:subs NA"), None);

    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target")
        .join(format!(
            "sidecar-subs-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
    std::fs::create_dir_all(&dir).unwrap();
    let video = dir.join("Clip [dQw4w9WgXcQ].mp4");
    let en = dir.join("Clip [dQw4w9WgXcQ].en.vtt");
    let pt = dir.join("Clip [dQw4w9WgXcQ].pt-BR.vtt");
    let other = dir.join("Other [aaaaaaaaaaa].en.vtt");
    let thumb = dir.join("Clip [dQw4w9WgXcQ].webp");
    for file in [&video, &en, &pt, &other, &thumb] {
        std::fs::write(file, b"test").unwrap();
    }
    assert_eq!(find_sidecar_subtitles(&video), vec![en, pt]);
    let _ = std::fs::remove_dir_all(&dir);
}
