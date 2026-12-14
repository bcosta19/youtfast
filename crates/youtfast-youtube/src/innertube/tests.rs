use super::*;
use youtfast_core::model::Span;

#[tokio::test]
async fn rss_refresh_finishes_one_probe_before_fanning_out() {
    use crate::backoff::{RequestGate, RequestIntent, Status};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    for succeeds in [false, true] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let gate = RequestGate::default();
        gate.begin(RequestIntent::Background).unwrap().limited(None);
        gate.elapse_pause();
        // A broken gate must not send the fallback channel browse to YouTube.
        let fallback_proxy = reqwest::Proxy::custom(move |url| {
            (url.host_str() != Some("127.0.0.1")).then(|| format!("http://{addr}"))
        });
        let rp = Client::with_gate(http().proxy(fallback_proxy), gate.clone())
            .unwrap()
            .for_user_request();
        let channels: Vec<_> = (0..4)
            .map(|n| Channel {
                id: format!("UC{n}"),
                ..Channel::default()
            })
            .collect();
        let cache = RssCache::default();
        let serve = async {
            let mut requested = Vec::new();
            for n in 0..if succeeds { 4 } else { 1 } {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(socket.read_u8().await.unwrap());
                }
                let head = String::from_utf8(request).unwrap();
                requested.push(head.split_whitespace().nth(1).unwrap().to_owned());
                if n == 0 {
                    assert!(gate.status() != Status::Ready);
                    assert!(
                        tokio::time::timeout(Duration::from_millis(20), listener.accept())
                            .await
                            .is_err()
                    );
                }
                let (status, body) = if succeeds {
                    ("200 OK", "<feed/>")
                } else {
                    ("503 Service Unavailable", "")
                };
                socket.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            }
            requested.sort();
            requested
        };
        let refresh = feed_with_rss(&rp, channels, false, &cache, |client, id| async move {
            let url = format!("http://{addr}/{id}");
            rss::fetch_url(&client, &id, url).await
        });
        let (result, requested) = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(refresh, serve)
        })
        .await
        .unwrap();
        if succeeds {
            assert!(result.is_ok());
            assert_eq!(requested, ["/UC0", "/UC1", "/UC2", "/UC3"]);
            assert_eq!(cache.lock().unwrap().len(), 4);
            assert_eq!(gate.status(), Status::Ready);
        } else {
            assert_eq!(result.unwrap_err(), YOUTUBE_RATE_LIMITED);
            assert_eq!(requested, ["/UC0"]);
            assert!(
                tokio::time::timeout(Duration::from_millis(20), listener.accept())
                    .await
                    .is_err()
            );
        }
    }
}

#[test]
fn a_channel_tab_fills_its_own_videos_but_not_a_collaborators() {
    let owner = Owner {
        id: "UCowner".into(),
        name: "Owner".into(),
        avatar: Some("https://yt3.ggpht.com/owner".into()),
    };
    let mut own = Video::from_id("aaaaaaaaaaa".into());
    owner.fill(&mut own);
    assert_eq!(own.channel_id.as_deref(), Some("UCowner"));
    assert_eq!(own.channel.as_deref(), Some("Owner"));
    assert_eq!(
        own.channel_avatar.as_deref(),
        Some("https://yt3.ggpht.com/owner")
    );
    let mut other = Video::from_id("bbbbbbbbbbb".into());
    other.channel_id = Some("UCother".into());
    other.channel = Some("Other".into());
    owner.fill(&mut other);
    assert_eq!(other.channel.as_deref(), Some("Other"));
    assert_eq!(other.channel_avatar, None);
}

#[tokio::test]
async fn a_failed_visitor_data_fetch_is_an_error_not_a_crash() {
    // Requests go through a proxy nothing listens on, so the fetch fails
    // without leaving this machine. The release build aborts on any
    // panic, so the failure has to come back as an error.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let client = reqwest::ClientBuilder::new().proxy(reqwest::Proxy::all(proxy).unwrap());
    let rp = Client::new(client).unwrap();
    assert!(rp.get_visitor_data().await.is_err());
}

#[test]
fn certificates_are_checked_by_the_platform_verifier() {
    assert!(platform_tls().is_some());
}

#[tokio::test]
#[ignore = "manual public network check of a refused certificate"]
async fn a_self_signed_certificate_is_named_as_such() {
    let error = http()
        .build()
        .unwrap()
        .get("https://self-signed.badssl.com/")
        .send()
        .await
        .unwrap_err();
    assert_eq!(
        text(Error::from(error)),
        youtfast_core::privacy::UNTRUSTED_CERTIFICATE
    );
}

#[tokio::test]
#[ignore = "manual public network check through the platform verifier"]
async fn youtube_answers_through_the_platform_verifier() {
    let rp = Client::new(http()).unwrap();
    assert!(!suggestions(&rp, "rust").await.unwrap().is_empty());
}

fn from_json(json: &str) -> Value {
    serde_json::from_str(json).unwrap()
}

fn span(component: &Value, watching_id: &str) -> Span {
    watch::span_from_synthetic_component(component, watching_id).unwrap()
}

#[test]
fn a_timestamp_on_the_video_being_watched_seeks() {
    let component = from_json(
        r#"{"YouTube":{"text":"12:34","target":{"Video":{"id":"aaaaaaaaaaa","start_time":754}}}}"#,
    );
    assert_eq!(
        span(&component, "aaaaaaaaaaa"),
        Span::Seek {
            text: "12:34".to_owned(),
            seconds: 754
        }
    );
}

#[test]
fn a_video_link_without_a_start_time_opens_the_video() {
    let component = from_json(
        r#"{"YouTube":{"text":"watch it","target":{"Video":{"id":"bbbbbbbbbbb","start_time":0}}}}"#,
    );
    assert_eq!(
        span(&component, "aaaaaaaaaaa"),
        Span::Video {
            text: "watch it".to_owned(),
            id: "bbbbbbbbbbb".to_owned()
        }
    );
}

#[test]
fn a_timestamp_at_the_start_seeks_without_reopening() {
    let component = from_json(
        r#"{"YouTube":{"text":"0:00","target":{"Video":{"id":"aaaaaaaaaaa","start_time":0}}}}"#,
    );
    assert_eq!(
        span(&component, "aaaaaaaaaaa"),
        Span::Seek {
            text: "0:00".to_owned(),
            seconds: 0,
        }
    );
}

#[test]
fn channel_and_other_targets_become_their_spans() {
    let component =
        from_json(r#"{"YouTube":{"text":"the channel","target":{"Channel":{"id":"UCx"}}}}"#);
    assert_eq!(
        span(&component, ""),
        Span::Channel {
            text: "the channel".to_owned(),
            id: "UCx".to_owned()
        }
    );
    let component =
        from_json(r#"{"YouTube":{"text":"a playlist","target":{"Playlist":{"id":"PLx"}}}}"#);
    match span(&component, "") {
        Span::Link { url, .. } => {
            assert_eq!(url, "https://www.youtube.com/playlist?list=PLx")
        }
        other => panic!("a playlist link is a web link, got {other:?}"),
    }
}

#[test]
fn a_bot_check_is_not_a_dead_session() {
    let status = |code, msg: &str| Error::HttpStatus(code, msg.to_owned().into());
    assert!(is_signed_out(&Error::Auth(AuthError::NoLogin)));
    assert!(is_signed_out(&status(401, "")));
    // An empty or plainly credential 403 still means the session.
    assert!(is_signed_out(&status(403, "")));
    assert!(is_signed_out(&status(403, "Invalid credentials")));
    // YouTube's own words for a bot check or rate limit do not.
    assert!(!is_signed_out(&status(
        403,
        "Sign in to confirm you're not a bot"
    )));
    assert!(!is_signed_out(&status(
        403,
        "Too many requests; rate limited"
    )));
    assert!(!is_signed_out(&status(500, "")));
}

#[test]
fn interleaving_gives_every_channel_a_turn() {
    assert_eq!(
        interleave(vec![vec!["a1", "a2", "a3"], vec!["b1"], vec!["c1", "c2"],]),
        vec!["a1", "b1", "c1", "a2", "c2", "a3"]
    );
    assert!(interleave::<i32>(vec![vec![], vec![]]).is_empty());
}

#[test]
fn a_small_avatar_is_the_smallest_wide_enough() {
    let thumbnail = |width: u32| -> Value {
        serde_json::from_str(&format!(
            r#"{{"url":"//yt3.ggpht.com/{width}","width":{width},"height":{width}}}"#
        ))
        .unwrap()
    };
    let set = Value::Array(vec![thumbnail(176), thumbnail(48), thumbnail(88)]);
    assert_eq!(
        items::at_least_value(Some(&set), 64).as_deref(),
        Some("https://yt3.ggpht.com/88")
    );
    // None wide enough: the largest there is.
    let small = Value::Array(vec![thumbnail(32), thumbnail(48)]);
    assert_eq!(
        items::at_least_value(Some(&small), 64).as_deref(),
        Some("https://yt3.ggpht.com/48")
    );
    let empty = Value::Array(vec![]);
    assert_eq!(items::at_least_value(Some(&empty), 64), None);
}

#[test]
fn comment_timestamps_seek_only_within_the_watched_video() {
    let item = serde_json::json!({
        "id": "synthetic-comment",
        "text": [
            {"YouTube": {"text": "0:47", "target": {"Video": {
                "id": "aaaaaaaaaaa", "start_time": 47
            }}}},
            {"Text": {"text": " great moment\n"}},
            {"YouTube": {"text": "0:00", "target": {"Video": {
                "id": "aaaaaaaaaaa", "start_time": 0
            }}}},
            {"YouTube": {"text": "another video", "target": {"Video": {
                "id": "bbbbbbbbbbb", "start_time": 47
            }}}}
        ],
        "author": null, "publish_date": null, "publish_date_txt": "1 day ago",
        "like_count": 0, "reply_count": 0,
        "replies": {"items": [], "ctoken": null, "count": 0, "endpoint": "browse"},
        "by_owner": false, "pinned": false, "hearted": false
    });
    assert_eq!(
        watch::parse_legacy_comment(&item, None, "aaaaaaaaaaa")
            .unwrap()
            .text,
        [
            Span::Seek {
                text: "0:47".into(),
                seconds: 47
            },
            Span::Text(" great moment\n".into()),
            Span::Seek {
                text: "0:00".into(),
                seconds: 0
            },
            Span::Video {
                text: "another video".into(),
                id: "bbbbbbbbbbb".into()
            },
        ]
    );
}

#[test]
fn comment_attachments_keep_text_and_choose_a_small_display_source() {
    let mut json = serde_json::json!({
        "id": "synthetic-comment", "text": [{"Text": {"text": "hello"}}],
        "author": null, "publish_date": null, "publish_date_txt": "1 day ago",
        "like_count": 0, "reply_count": 0,
        "replies": {"items": [], "ctoken": null, "count": 0, "endpoint": "browse"},
        "by_owner": false, "pinned": false, "hearted": false
    });
    assert_eq!(
        watch::parse_legacy_comment(&json, None, "aaaaaaaaaaa")
            .unwrap()
            .image,
        None
    );
    json["image"] = serde_json::json!([
        {"url": "//example.invalid/large.gif", "width": 1280, "height": 720},
        {"url": "//example.invalid/display.gif", "width": 320, "height": 180},
        {"url": "//example.invalid/tiny.gif", "width": 100, "height": 56}
    ]);
    let mapped = watch::parse_legacy_comment(&json, None, "aaaaaaaaaaa").unwrap();
    assert_eq!(mapped.text, [Span::Text("hello".into())]);
    assert_eq!(
        mapped.image.as_deref(),
        Some("https://example.invalid/display.gif")
    );
    json["text"] = serde_json::json!([]);
    let image_only = watch::parse_legacy_comment(&json, None, "aaaaaaaaaaa").unwrap();
    assert!(image_only.text.is_empty());
    assert!(image_only.image.is_some());
}

#[test]
fn text_and_web_stay_themselves() {
    let component = from_json(r#"{"Text":{"text":"hello"}}"#);
    assert_eq!(span(&component, ""), Span::Text("hello".to_owned()));
    let component = from_json(r#"{"Web":{"text":"a page","url":"https://example.com"}}"#);
    assert_eq!(
        span(&component, ""),
        Span::Link {
            text: "a page".to_owned(),
            url: "https://example.com".to_owned()
        }
    );
}
