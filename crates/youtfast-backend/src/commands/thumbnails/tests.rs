use super::*;
use crate::{Command, ThumbnailInterest, commands::handle, context::DEARROW_LOOKUPS};
use std::path::Path;
use std::sync::mpsc;
use youtfast_storage::paths::Dirs;
use youtfast_youtube::backoff::RequestIntent;

#[tokio::test]
async fn revoking_dearrow_consent_prevents_queued_http_requests() {
    use std::io::{ErrorKind, Write as _};
    use std::net::{TcpListener, TcpStream};

    for (turns, path) in [
        (DEARROW_LOOKUPS, "/api/branding/abcd"),
        (
            youtfast_youtube::thumbs::DOWNLOADS,
            "/api/v1/getThumbnail?videoID=synthetic",
        ),
    ] {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        server.set_nonblocking(true).unwrap();
        let address = server.local_addr().unwrap();
        let permits = tokio::sync::Semaphore::new(turns);
        let held = permits.acquire_many(turns as u32).await.unwrap();
        let consent = DeArrowConsent::granted();
        let cancel = consent.clone();
        let request = async {
            dearrow_request(permits.acquire().await, &consent, move || {
                write!(TcpStream::connect(address)?, "GET {path} HTTP/1.0\r\n\r\n")
            })
            .await
        };
        tokio::pin!(request);
        tokio::select! {
            biased;
            _ = &mut request => panic!("request did not wait for a permit: {path}"),
            () = tokio::task::yield_now() => {}
        }
        cancel.revoke();
        drop(held);
        assert!(request.await.is_none(), "revoked {path} ran");
        assert_eq!(server.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    }
}

#[tokio::test]
async fn kept_thumbnails_answer_during_a_pause_while_downloads_hold_every_turn() {
    let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .join("target")
        .join(format!("kept-thumbnail-turns-{}", std::process::id()));
    let dirs = Dirs {
        data: root.join("data"),
        config: root.join("config"),
        cache: root.join("cache"),
    };
    let url = "https://i.ytimg.com/vi/synthetic/mqdefault.jpg".to_owned();
    let kept = youtfast_youtube::thumbs::path(&dirs.cache.join("thumbnails"), &url);
    std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
    let mut png = Vec::new();
    image::ImageEncoder::write_image(
        image::codecs::png::PngEncoder::new(&mut png),
        &[0, 0, 0, 255],
        1,
        1,
        image::ExtendedColorType::Rgba8,
    )
    .unwrap();
    std::fs::write(&kept, &png).unwrap();
    let (outgoing, events) = mpsc::channel();
    let context = Context::new(
        dirs,
        outgoing,
        egui::Context::default(),
        tokio::sync::mpsc::unbounded_channel().0,
    )
    .unwrap();
    context
        .rp
        .gate()
        .begin(RequestIntent::Background)
        .unwrap()
        .limited(None);
    // Slow downloads hold every turn.
    let _turns = context
        .thumb_sem
        .clone()
        .acquire_many_owned(youtfast_youtube::thumbs::DOWNLOADS as u32)
        .await
        .unwrap();
    async fn next_event(events: &mpsc::Receiver<(u64, Event)>) -> Event {
        loop {
            if let Ok((_, event)) = events.try_recv() {
                break event;
            }
            tokio::task::yield_now().await;
        }
    }
    let (owner, cancelled) = ThumbnailInterest::pair();
    owner.cancel();
    let obsolete = "https://i.ytimg.com/vi/old/obsolete.jpg";
    handle(
        Command::CacheThumbnails(vec![(obsolete.into(), true, cancelled)]),
        context.clone(),
    )
    .await;
    let event = tokio::time::timeout(std::time::Duration::from_secs(2), next_event(&events))
        .await
        .expect("obsolete download should not wait behind held turns");
    assert!(matches!(event,Event::ThumbnailCancelled(id) if id == obsolete));
    assert!(!context.thumb_pending.lock().unwrap().contains(obsolete));
    // A forgotten community thumbnail leaves the same queue.
    let (owner, forgotten) = ThumbnailInterest::pair();
    drop(owner);
    let community = "https://dearrow-thumb.ajay.app/api/v1/getThumbnail?videoID=synthetic";
    handle(
        Command::DeArrowThumbnails {
            urls: vec![(community.into(), false, forgotten)],
            consent: DeArrowConsent::granted(),
        },
        context.clone(),
    )
    .await;
    let event = tokio::time::timeout(std::time::Duration::from_secs(2), next_event(&events))
        .await
        .expect("an obsolete community thumbnail should not wait behind held turns");
    assert!(matches!(event, Event::ThumbnailCancelled(id) if id == community));
    let (_owner, interest) = ThumbnailInterest::pair();
    handle(
        Command::CacheThumbnails(vec![(url.clone(), false, interest)]),
        context,
    )
    .await;
    let answer = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Ok((_, event)) = events.try_recv() {
                break event;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("a kept thumbnail answers without a download turn");
    assert!(matches!(
        answer,
        Event::Thumbnail { url: answered, result: Ok(bytes) }
            if answered == url && bytes.as_ref() == png.as_slice()
    ));
    std::fs::remove_dir_all(root).unwrap();
}
