use super::*;

fn server(responses: Vec<(u16, Vec<u8>)>) -> (String, std::thread::JoinHandle<usize>) {
    server_headers(responses, "")
}
fn server_headers(
    responses: Vec<(u16, Vec<u8>)>,
    headers: &str,
) -> (String, std::thread::JoinHandle<usize>) {
    let headers = headers.to_owned();
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/thumbnail", listener.local_addr().unwrap());
    let worker = std::thread::spawn(move || {
        let mut count = 0;
        for (status, body) in responses {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                .unwrap();
            let _ = stream.read(&mut [0; 8192]);
            let header = format!(
                "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n",
                body.len()
            );
            let _ = stream
                .write_all(header.as_bytes())
                .and_then(|()| stream.write_all(&body));
            count += 1;
        }
        count
    });
    (url, worker)
}

fn png() -> Vec<u8> {
    use image::ImageEncoder;
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(&[0, 0, 0, 0], 1, 1, image::ExtendedColorType::Rgba8)
        .unwrap();
    bytes
}

#[test]
fn a_paused_circuit_blocks_uncached_youtube_images_but_not_other_images() {
    let downloads = YouTubeDownloads::default();
    let gate = RequestGate::default();
    gate.begin(RequestIntent::Background).unwrap().limited(None);
    for url in [
        "https://i.ytimg.com/vi/synthetic/mqdefault.jpg",
        "https://i9.ytimg.com/sb/synthetic/M1.jpg",
        "https://yt3.ggpht.com/synthetic",
        "https://yt3.googleusercontent.com/synthetic",
    ] {
        assert_eq!(
            downloads.fetch::<()>(&gate, url, || panic!("CDN request during pause")),
            Err(Failure::Paused)
        );
    }
    assert_eq!(
        downloads.fetch(&gate, "https://example.invalid/image", || Ok(())),
        Ok(())
    );
    assert_eq!(Failure::Paused.retry_delay(3), Some(30.0));
}

#[test]
fn a_cdn_429_shares_its_retry_after_without_opening_the_main_circuit() {
    let downloads = YouTubeDownloads::default();
    let gate = RequestGate::default();
    let now = Instant::now();
    let thumbnail = "https://i.ytimg.com/vi/synthetic/mqdefault.jpg";
    let avatar = "https://yt3.ggpht.com/synthetic";
    assert_eq!(
        downloads.fetch_with_clock::<()>(
            &gate,
            thumbnail,
            || now,
            || Err(Failure::RateLimited(180))
        ),
        Err(Failure::RateLimited(180))
    );
    assert!(gate.begin(RequestIntent::Background).is_ok());
    assert_eq!(
        downloads.fetch_with_clock::<()>(
            &gate,
            avatar,
            || now + Duration::from_secs(179),
            || panic!("CDN deadline ignored")
        ),
        Err(Failure::Paused)
    );
    assert_eq!(
        downloads.fetch_with_clock(&gate, avatar, || now + Duration::from_secs(180), || Ok(())),
        Ok(())
    );
}

#[test]
fn an_oversized_response_is_rejected_without_a_partial_file() {
    let (url, worker) = server(vec![(200, vec![0; MAX_BYTES as usize + 100])]);
    let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .join("target")
        .join(format!("oversized-thumbnail-{}", std::process::id()));
    assert!(fetch(&url, &path).is_err());
    assert!(!path.exists());
    assert_eq!(worker.join().unwrap(), 1);
}

#[test]
fn transient_failures_retry_and_one_download_supplies_display_and_disk() {
    let image = png();
    let (url, worker) = server(vec![(503, Vec::new()), (200, image.clone())]);
    let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .join("target")
        .join(format!("retry-thumbnail-{}", std::process::id()));
    assert!(fetch(&url, &path).is_err());
    assert!(!path.exists());
    let displayed = fetch(&url, &path).unwrap();
    assert_eq!(displayed.as_ref(), image);
    assert_eq!(std::fs::read(&path).unwrap(), image);
    assert_eq!(worker.join().unwrap(), 2);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_thumbnail_still_being_generated_can_be_retried() {
    let (url, worker) = server(vec![(204, Vec::new()), (200, png())]);
    let failure = fetch_in_memory(&url).unwrap_err();
    assert_eq!(failure, Failure::Pending);
    assert!(failure.retry_delay(0).is_some());
    assert_eq!(fetch_in_memory(&url).unwrap().as_ref(), png());
    assert_eq!(worker.join().unwrap(), 2);
}

#[test]
fn disk_failures_do_not_discard_the_display_bytes() {
    let (url, worker) = server(vec![(200, png())]);
    let dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .join("target")
        .join(format!("thumbnail-write-failure-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    assert!(fetch(&url, &dir).is_ok());
    assert_eq!(worker.join().unwrap(), 1);
    assert!(dir.is_dir());
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn pruning_enforces_both_file_count_and_total_bytes() {
    let dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .join("target")
        .join(format!("prune-thumbnails-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    for index in 0..4 {
        std::fs::write(dir.join(index.to_string()), [0; 20]).unwrap();
    }
    prune_locked(&dir, 3, 45);
    let files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(files.len(), 2);
    for entry in files {
        std::fs::remove_file(entry.path()).unwrap();
    }
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn a_url_always_gets_the_same_safe_name() {
    let dir = Path::new("cache");
    let name = path(dir, "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg");
    assert_eq!(
        name,
        path(dir, "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg")
    );
    assert_ne!(
        name,
        path(dir, "https://i.ytimg.com/vi/other/hqdefault.jpg")
    );
    // No slash, no query: it is one file name in one directory.
    assert_eq!(name.components().count(), 2);
}
#[test]
fn corrupt_cache_is_repaired_but_valid_cache_needs_no_network() {
    let bytes = png();
    let (url, worker) = server(vec![(200, bytes.clone())]);
    let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .join("target")
        .join(format!("corrupt-thumbnail-{}", std::process::id()));
    std::fs::write(&path, b"broken").unwrap();
    assert_eq!(load_or_fetch(&url, &path, false).unwrap().as_ref(), bytes);
    assert_eq!(worker.join().unwrap(), 1);
    assert_eq!(
        load_or_fetch("http://127.0.0.1:1/unreachable", &path, false)
            .unwrap()
            .as_ref(),
        bytes
    );
    std::fs::remove_file(path).unwrap();
}
#[test]
fn http_failures_are_classified_and_retry_after_supports_dates() {
    let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .join("target")
        .join(format!("failed-thumbnail-{}", std::process::id()));
    for (code, expected) in [
        (403, Failure::Access),
        (410, Failure::Access),
        (404, Failure::Unavailable),
        (429, Failure::RateLimited(30)),
        (503, Failure::Server),
    ] {
        let (url, worker) = server(vec![(code, Vec::new())]);
        assert_eq!(fetch(&url, &path).err(), Some(expected));
        assert_eq!(worker.join().unwrap(), 1);
        assert!(!path.exists());
    }
    assert_eq!(retry_after(Some("300")), 300);
    let future = jiff::Timestamp::now()
        .checked_add(std::time::Duration::from_secs(600))
        .unwrap()
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
        .strftime("%a, %d %b %Y %H:%M:%S GMT")
        .to_string();
    assert!((598..=600).contains(&retry_after(Some(&future))));
    assert_eq!(retry_after(Some("invalid")), 30);
}
#[test]
fn only_a_regular_file_within_the_limits_that_decodes_is_kept() {
    let dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .join("target")
        .join(format!("kept-thumbnails-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let image = png();
    std::fs::write(dir.join("valid"), &image).unwrap();
    std::fs::write(dir.join("corrupt"), b"broken").unwrap();
    std::fs::write(dir.join("large"), vec![0; MAX_BYTES as usize + 1]).unwrap();
    std::fs::create_dir(dir.join("folder")).unwrap();
    assert_eq!(
        cached(&dir.join("valid")).as_deref(),
        Some(image.as_slice())
    );
    for name in ["corrupt", "large", "folder", "missing"] {
        assert!(cached(&dir.join(name)).is_none(), "{name}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Answers `bodies` in turn on the first connection it accepts, keeping
/// it open; returns how many it answered and how many connections came.
fn keep_alive_server(bodies: Vec<Vec<u8>>) -> (String, std::thread::JoinHandle<(usize, usize)>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let mut answered = 0;
        for body in bodies {
            let mut head = Vec::new();
            let mut byte = [0; 1];
            while !head.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
                head.push(byte[0]);
            }
            if !head.ends_with(b"\r\n\r\n") {
                break;
            }
            let header = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
            stream.write_all(header.as_bytes()).unwrap();
            stream.write_all(&body).unwrap();
            answered += 1;
        }
        listener.set_nonblocking(true).unwrap();
        let others = std::iter::from_fn(|| listener.accept().ok()).count();
        (answered, 1 + others)
    });
    (url, worker)
}

#[test]
fn downloads_reuse_their_connection() {
    let image = png();
    let (url, worker) = keep_alive_server(vec![image.clone(), image.clone()]);
    let dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .join("target")
        .join(format!("keep-alive-thumbnails-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    for (page, file) in [("first", "a"), ("second", "b")] {
        let bytes = fetch(&format!("{url}{page}"), &dir.join(file)).unwrap();
        assert_eq!(bytes.as_ref(), image);
    }
    assert_eq!(worker.join().unwrap(), (2, 1));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn response_headers_control_disk_storage_and_retry_delay() {
    let image = png();
    let (url, worker) = server_headers(
        vec![(200, image.clone()), (429, Vec::new())],
        "Cache-Control: no-store\r\nRetry-After: 120\r\n",
    );
    let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .join("target")
        .join(format!("no-store-thumbnail-{}", std::process::id()));
    assert_eq!(fetch(&url, &path).unwrap().as_ref(), image);
    assert!(!path.exists());
    assert_eq!(fetch(&url, &path).err(), Some(Failure::RateLimited(120)));
    assert_eq!(worker.join().unwrap(), 2);
}

#[test]
fn dearrow_thumbnails_are_memory_only_and_never_written_to_disk() {
    assert!(is_memory_only(
        "https://dearrow-thumb.ajay.app/api/v1/getThumbnail?videoID=dQw4w9WgXcQ"
    ));
    assert!(is_memory_only(
        "https://dearrow-thumb.ajay.app/api/v1/getThumbnail?videoID=dQw4w9WgXcQ&time=12.5"
    ));
    assert!(!is_memory_only(
        "https://i.ytimg.com/vi/dQw4w9WgXcQ/mqdefault.jpg"
    ));

    let image = png();
    let (url, worker) = server(vec![(200, image.clone())]);
    let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .join("target")
        .join(format!("dearrow-memory-only-{}", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let bytes = fetch_in_memory(&url).unwrap();
    assert_eq!(bytes.as_ref(), image);
    assert!(!path.exists());
    assert_eq!(worker.join().unwrap(), 1);
}

#[test]
fn cache_index_evicts_oldest_entries_when_count_or_bytes_exceed_budget() {
    let dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .join("target")
        .join(format!("cache-index-evict-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let p1 = dir.join("0000000000000001");
    let p2 = dir.join("0000000000000002");
    let p3 = dir.join("0000000000000003");
    std::fs::write(&p1, vec![1u8; 60]).unwrap();
    std::fs::write(&p2, vec![2u8; 60]).unwrap();
    std::fs::write(&p3, vec![3u8; 60]).unwrap();

    let mut index = CacheIndex::default();
    index.insert(p1.clone(), t0, 60);
    index.insert(p2.clone(), t0 + Duration::from_secs(1), 60);
    index.insert(p3.clone(), t0 + Duration::from_secs(2), 60);
    index.evict_to(2, 1_000);
    assert!(!p1.exists());
    assert!(p2.exists() && p3.exists());
    assert_eq!(index.total_bytes, 120);

    index.evict_to(10, 80);
    assert!(!p2.exists());
    assert!(p3.exists());
    assert_eq!(index.total_bytes, 60);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn cache_index_keeps_counting_a_file_it_could_not_delete_and_retries_it() {
    let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let p1 = PathBuf::from("0000000000000001");
    let p2 = PathBuf::from("0000000000000002");
    let p3 = PathBuf::from("0000000000000003");
    let mut index = CacheIndex::default();
    index.insert(p1.clone(), t0, 60);
    index.insert(p2.clone(), t0 + Duration::from_secs(1), 60);
    index.insert(p3.clone(), t0 + Duration::from_secs(2), 60);

    // The oldest file is held open: it stays indexed and the next one
    // goes instead, so the pass still ends within the limits it can reach.
    let mut tried = Vec::new();
    index.evict_with(2, 1_000, |path| {
        tried.push(path.to_path_buf());
        if path == p1 {
            Err(std::io::ErrorKind::PermissionDenied.into())
        } else {
            Ok(())
        }
    });
    assert_eq!(tried, [p1.clone(), p2.clone()]);
    assert!(index.entries.contains_key(&p1) && index.entries.contains_key(&p3));
    assert!(!index.entries.contains_key(&p2));
    assert_eq!(index.total_bytes, 120);
    assert_eq!(index.order.len(), 2);

    // Every deletion fails: the pass stops instead of looping, and the
    // files are all still counted.
    index.evict_with(0, 0, |_| Err(std::io::ErrorKind::PermissionDenied.into()));
    assert_eq!(index.entries.len(), 2);
    assert_eq!(index.total_bytes, 120);

    // The lock is released: the next pass deletes the oldest first.
    let mut tried = Vec::new();
    index.evict_with(1, 1_000, |path| {
        tried.push(path.to_path_buf());
        Ok(())
    });
    assert_eq!(tried, std::slice::from_ref(&p1));
    assert_eq!(index.entries.len(), 1);
    assert!(index.entries.contains_key(&p3));
    assert_eq!(index.total_bytes, 60);

    // A file someone else already removed is simply forgotten.
    index.evict_with(0, 0, |_| Err(std::io::ErrorKind::NotFound.into()));
    assert!(index.entries.is_empty() && index.order.is_empty());
    assert_eq!(index.total_bytes, 0);
}
