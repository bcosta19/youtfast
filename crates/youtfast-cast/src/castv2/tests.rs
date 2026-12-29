use super::wire::{encode_bytes, encode_varint};
use super::*;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn read_client_msg(stream: &mut tokio::io::DuplexStream) -> (Message, Value) {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len).await.unwrap();
    let size = u32::from_be_bytes(len) as usize;
    let mut buf = vec![0u8; size];
    stream.read_exact(&mut buf).await.unwrap();
    let msg = decode_message(&buf).unwrap();
    let json: Value = serde_json::from_str(msg.payload.as_deref().unwrap()).unwrap();
    (msg, json)
}

async fn write_server_msg(
    stream: &mut tokio::io::DuplexStream,
    source: &str,
    destination: &str,
    namespace: &str,
    payload: &Value,
) {
    let body = encode_message(
        source,
        destination,
        namespace,
        &serde_json::to_string(payload).unwrap(),
    )
    .unwrap();
    stream
        .write_all(&(body.len() as u32).to_be_bytes())
        .await
        .unwrap();
    stream.write_all(&body).await.unwrap();
    stream.flush().await.unwrap();
}

#[test]
fn protobuf_decodes_independent_wire_fixture_and_rejects_malformed_input() {
    // Hand-assembled CastMessage wire bytes:
    // field 1 (varint 0): 0x08 0x00
    // field 2 (len 1 "a"): 0x12 0x01 0x61
    // field 3 (len 1 "b"): 0x1a 0x01 0x62
    // field 4 (len 3 "c:d"): 0x22 0x03 'c' ':' 'd'
    // field 5 (varint 0): 0x28 0x00
    // field 6 (len 2 "{}"): 0x32 0x02 '{' '}'
    let fixture = [
        0x08, 0x00, 0x12, 0x01, b'a', 0x1a, 0x01, b'b', 0x22, 0x03, b'c', b':', b'd', 0x28, 0x00,
        0x32, 0x02, b'{', b'}',
    ];
    let decoded = decode_message(&fixture).unwrap();
    assert_eq!(
        decoded,
        Message {
            source: "a".into(),
            destination: "b".into(),
            namespace: "c:d".into(),
            payload: Some("{}".into()),
        }
    );
    assert_eq!(encode_message("a", "b", "c:d", "{}").unwrap(), fixture);

    // Unknown fields (varint, 64-bit, bytes, 32-bit) are skipped safely.
    let mut extended = fixture.to_vec();
    encode_varint(9 << 3, &mut extended);
    encode_varint(42, &mut extended);
    encode_varint((10 << 3) | 1, &mut extended);
    extended.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
    encode_bytes(11, b"extra", &mut extended);
    encode_varint((12 << 3) | 5, &mut extended);
    extended.extend_from_slice(&[9, 10, 11, 12]);
    assert_eq!(decode_message(&extended).unwrap(), decoded);

    // Binary payload (payload_type = 1) yields None payload without error.
    let mut binary = Vec::new();
    encode_varint(1 << 3, &mut binary);
    encode_varint(0, &mut binary);
    encode_bytes(2, b"receiver-0", &mut binary);
    encode_bytes(3, b"sender-0", &mut binary);
    encode_bytes(4, b"urn:x-cast:bin", &mut binary);
    encode_varint(5 << 3, &mut binary);
    encode_varint(1, &mut binary);
    encode_bytes(7, &[0xde, 0xad, 0xbe, 0xef], &mut binary);
    assert_eq!(decode_message(&binary).unwrap().payload, None);

    // Reject bad protocol version, field 0, invalid wire type, truncated data, bad UTF-8, varint overflow.
    for bad in [
        &[][..],
        &[0x00],
        &[0x0b],
        &[0x08, 0x01],
        &[
            0x08, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x02,
        ],
        &[0x12, 0x05, b'a', b'b'],
        &[0x08, 0x00, 0x12, 0x02, 0xff, 0xfe],
    ] {
        assert_eq!(decode_message(bad), Err(Error::InvalidResponse));
    }
}

#[test]
fn receiver_status_distinguishes_idle_initializing_and_malformed() {
    let idle = parse_receiver_status(&json!({ "status": { "applications": [] } })).unwrap();
    assert_eq!(idle.youtube, YouTubeState::Absent);

    let init = parse_receiver_status(&json!({
        "status": {
            "applications": [{ "appId": YOUTUBE_APP_ID, "sessionId": "s" }]
        }
    }))
    .unwrap();
    assert_eq!(init.youtube, YouTubeState::Initializing(Some("s".into())));

    for malformed in [
        json!({}),
        json!({ "status": "not-an-object" }),
        json!({ "status": { "applications": "bad" } }),
        json!({ "status": { "applications": ["bad"] } }),
        json!({ "status": { "volume": "bad" } }),
    ] {
        assert_eq!(
            parse_receiver_status(&malformed),
            Err(Error::InvalidResponse),
            "{malformed}"
        );
    }
}

#[test]
fn receiver_capability_and_model_filters_exclude_speakers_and_groups() {
    assert!(is_video_receiver(Some("4101"), Some("Chromecast")));
    assert!(is_video_receiver(Some("198661"), Some("BRAVIA 4K")));
    assert!(!is_video_receiver(Some("198660"), Some("Google Nest Mini")));
    // Multizone speaker group even if bit 0 were set.
    assert!(!is_video_receiver(Some("33"), Some("Home Group")));
    // Missing capability mask falls back to audio-only model list.
    assert!(!is_video_receiver(None, Some("Google Nest Mini")));
    assert!(is_video_receiver(None, Some("Google Home Hub")));
    assert!(is_video_receiver(None, Some("BRAVIA 4K")));
    assert!(is_video_receiver(None, None));
}

#[test]
fn clean_name_strips_control_characters_bounds_length_and_falls_back() {
    assert_eq!(clean_name("  Living\n\troom  "), "Livingroom");
    assert_eq!(clean_name("\n\r\t   "), "Google Cast");
    assert_eq!(clean_name(&"A".repeat(200)).len(), 100);
}

#[tokio::test]
async fn non_local_addresses_are_rejected_without_network_io() {
    for host in [
        "8.8.8.8",
        "127.0.0.1",
        "1.1.1.1",
        "::1",
        "2001:4860:4860::8888",
    ] {
        let ip: IpAddr = host.parse().unwrap();
        assert!(!answers(ip).await, "{host}");
        assert_eq!(
            youtube_screen(ip, Existing::Join, |_| {}).await,
            Err(Error::InvalidRequest)
        );
        assert_eq!(close_youtube(ip, "s").await, Err(Error::InvalidRequest));
        assert_eq!(
            set_volume(ip, Volume::Delta(0.1)).await,
            Err(Error::InvalidRequest)
        );
    }
}

#[tokio::test]
async fn oversized_and_empty_frames_are_rejected() {
    for length in [0u32, (MAX_FRAME as u32) + 1] {
        let (client, mut server) = tokio::io::duplex(64);
        let mut channel = Channel::new(client);
        server.write_all(&length.to_be_bytes()).await.unwrap();
        assert_eq!(channel.read_frame().await, Err(Error::InvalidResponse));
    }
}

#[tokio::test]
async fn partial_frame_header_and_body_survive_deadline_cancellation() {
    let (client, mut server) = tokio::io::duplex(4096);
    let mut channel = Channel::new(client);
    let body = encode_message(
        RECEIVER_ID,
        SENDER_ID,
        NS_RECEIVER,
        r#"{"type":"RECEIVER_STATUS","requestId":1,"status":{}}"#,
    )
    .unwrap();
    let mut wire = Vec::new();
    wire.extend_from_slice(&(body.len() as u32).to_be_bytes());
    wire.extend_from_slice(&body);

    // Send only 2 header bytes before first deadline expires.
    server.write_all(&wire[..2]).await.unwrap();
    let first = channel
        .recv_until_outcome(Instant::now() + Duration::from_millis(25), |_, _| {
            Ok(Some(()))
        })
        .await;
    assert!(matches!(first, Ok(RecvOutcome::Deadline)));

    // Send rest of header + half the payload before second deadline expires.
    let mid = 4 + body.len() / 2;
    server.write_all(&wire[2..mid]).await.unwrap();
    let second = channel
        .recv_until_outcome(Instant::now() + Duration::from_millis(25), |_, _| {
            Ok(Some(()))
        })
        .await;
    assert!(matches!(second, Ok(RecvOutcome::Deadline)));

    // Complete the frame; channel decodes cleanly without desync.
    server.write_all(&wire[mid..]).await.unwrap();
    let done = channel
        .recv_until_outcome(Instant::now() + Duration::from_secs(2), |_, json| {
            Ok((json["type"] == "RECEIVER_STATUS").then_some(()))
        })
        .await;
    assert!(matches!(done, Ok(RecvOutcome::Matched(()))));
}

#[tokio::test]
async fn receiver_close_fails_immediately_instead_of_timing_out() {
    let (client, mut server) = tokio::io::duplex(4096);
    let mut channel = Channel::new(client);
    let server_task = async {
        let _ = read_client_msg(&mut server).await;
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_CONNECTION,
            &json!({ "type": "CLOSE" }),
        )
        .await;
    };
    let (res, ()) = tokio::join!(
        channel.probe(Instant::now() + Duration::from_secs(5)),
        server_task
    );
    assert_eq!(res, Err(Error::ConnectionExpired));
}

#[tokio::test]
async fn probe_answers_pings_and_ignores_unsolicited_status_before_matching_reply() {
    let (client, mut server) = tokio::io::duplex(4096);
    let mut channel = Channel::new(client);
    let server_task = async {
        let (msg, json) = read_client_msg(&mut server).await;
        assert_eq!(msg.namespace, NS_RECEIVER);
        assert_eq!(json["type"], "GET_STATUS");
        let rid = json["requestId"].as_u64().unwrap();
        // Unsolicited broadcast status must be ignored for GET_STATUS.
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({ "type": "RECEIVER_STATUS", "requestId": 0, "status": {} }),
        )
        .await;
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_HEARTBEAT,
            &json!({ "type": "PING" }),
        )
        .await;
        let (pong, pong_json) = read_client_msg(&mut server).await;
        assert_eq!(pong.namespace, NS_HEARTBEAT);
        assert_eq!(pong_json["type"], "PONG");
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({ "type": "RECEIVER_STATUS", "requestId": rid, "status": {} }),
        )
        .await;
    };
    let (res, ()) = tokio::join!(
        channel.probe(Instant::now() + Duration::from_secs(5)),
        server_task
    );
    assert_eq!(res, Ok(()));
}

#[tokio::test]
async fn youtube_screen_joins_running_app_and_returns_session_id() {
    let (client, mut server) = tokio::io::duplex(4096);
    let mut channel = Channel::new(client);
    let server_task = async {
        let (_, json) = read_client_msg(&mut server).await;
        assert_eq!(json["type"], "GET_STATUS");
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({
                "type": "RECEIVER_STATUS",
                "requestId": json["requestId"],
                "status": {
                    "applications": [{
                        "appId": YOUTUBE_APP_ID,
                        "sessionId": "sess-1",
                        "transportId": "yt-transport-1",
                    }]
                }
            }),
        )
        .await;
        let (conn, conn_json) = read_client_msg(&mut server).await;
        assert_eq!(conn.destination, "yt-transport-1");
        assert_eq!(conn.namespace, NS_CONNECTION);
        assert_eq!(conn_json["type"], "CONNECT");
        let (mdx, mdx_json) = read_client_msg(&mut server).await;
        assert_eq!(mdx.destination, "yt-transport-1");
        assert_eq!(mdx.namespace, NS_MDX);
        assert_eq!(mdx_json["type"], "getMdxSessionStatus");
        write_server_msg(
            &mut server,
            "yt-transport-1",
            SENDER_ID,
            NS_MDX,
            &json!({
                "type": "mdxSessionStatus",
                "data": { "screenId": "synthetic-cast-screen" }
            }),
        )
        .await;
    };
    let mut launched: Vec<String> = Vec::new();
    let (res, ()) = tokio::join!(
        channel.youtube_screen(Existing::Join, |id| launched.push(id.to_owned())),
        server_task
    );
    assert_eq!(
        res,
        Ok(YouTubeScreen {
            screen_id: "synthetic-cast-screen".to_owned(),
            session_id: "sess-1".to_owned(),
            origin: ScreenOrigin::Joined,
        })
    );
    assert!(launched.is_empty(), "a joined session is not ours to close");
}

#[tokio::test]
async fn a_relaunch_leaves_a_session_opened_meanwhile_alone() {
    let (client, mut server) = tokio::io::duplex(4096);
    let mut channel = Channel::new(client);
    let server_task = async {
        let (_, req) = read_client_msg(&mut server).await;
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({
                "type": "RECEIVER_STATUS",
                "requestId": req["requestId"],
                "status": {
                    "applications": [{
                        "appId": YOUTUBE_APP_ID,
                        "sessionId": "someone-elses-session",
                        "transportId": "yt-t-other",
                    }]
                }
            }),
        )
        .await;
    };
    let mut launched: Vec<String> = Vec::new();
    let (res, ()) = tokio::join!(
        channel.youtube_screen(Existing::Refuse, |id| launched.push(id.to_owned())),
        server_task
    );
    assert_eq!(res, Err(Error::ConnectionExpired));
    assert!(launched.is_empty());
    assert!(Existing::Only("ours").allows("ours"));
    assert!(!Existing::Only("ours").allows("someone-elses-session"));
}

/// The TV shows no YouTube, takes our launch, then reports sessions under these
/// `requestId`s (`None` answers the launch) before closing the connection.
async fn launch_with_statuses(
    existing: Existing<'_>,
    statuses: &[(Option<u64>, &str, &str)],
) -> (Result<YouTubeScreen, Error>, Vec<String>) {
    let (client, mut server) = tokio::io::duplex(4096);
    let mut channel = Channel::new(client);
    let server_task = async move {
        let (_, req) = read_client_msg(&mut server).await;
        let empty = json!({
            "type": "RECEIVER_STATUS",
            "requestId": req["requestId"],
            "status": { "applications": [] }
        });
        write_server_msg(&mut server, RECEIVER_ID, SENDER_ID, NS_RECEIVER, &empty).await;
        let (_, launch) = read_client_msg(&mut server).await;
        assert_eq!(launch["type"], "LAUNCH");
        for (id, session, transport) in statuses {
            let status = json!({
                "type": "RECEIVER_STATUS",
                "requestId": id.map_or(launch["requestId"].clone(), |id| json!(id)),
                "status": {
                    "applications": [{
                        "appId": YOUTUBE_APP_ID,
                        "sessionId": session,
                        "transportId": transport,
                    }]
                }
            });
            write_server_msg(&mut server, RECEIVER_ID, SENDER_ID, NS_RECEIVER, &status).await;
        }
    };
    let mut launched: Vec<String> = Vec::new();
    let (res, ()) = tokio::join!(
        channel.youtube_screen(existing, |id| launched.push(id.to_owned())),
        server_task
    );
    (res, launched)
}

#[tokio::test]
async fn only_the_answer_to_our_launch_is_our_session() {
    for unrelated in [0, 9999] {
        // Another sender's session shows up first: it is never claimed.
        let (_, launched) =
            launch_with_statuses(Existing::Join, &[(Some(unrelated), "theirs", "yt-t")]).await;
        assert!(launched.is_empty(), "{unrelated}");
        // Reconnecting waits past it for the answer.
        for existing in [Existing::Refuse, Existing::Only("before")] {
            let (_, launched) = launch_with_statuses(
                existing,
                &[(Some(unrelated), "theirs", "yt-t"), (None, "ours", "yt-t")],
            )
            .await;
            assert_eq!(launched, ["ours"], "{unrelated}");
        }
    }
}

#[tokio::test]
async fn a_broadcast_can_complete_only_the_session_named_by_our_launch() {
    for existing in [Existing::Join, Existing::Only("old"), Existing::Refuse] {
        let (_, launched) = launch_with_statuses(
            existing,
            &[
                (None, "ours", ""),
                (Some(0), "theirs", "other"),
                (Some(0), "ours", "ready"),
            ],
        )
        .await;
        assert_eq!(launched, ["ours"]);
        for statuses in [
            [(None, "ours", ""), (Some(0), "theirs", "ready")],
            [(None, "", ""), (Some(0), "unknown", "ready")],
            [(None, "ours", ""), (Some(42), "ours", "ready")],
        ] {
            let (_, launched) = launch_with_statuses(existing, &statuses).await;
            assert!(launched.is_empty(), "{statuses:?}");
        }
    }
}

#[tokio::test]
async fn youtube_screen_launches_app_and_retries_empty_mdx_status() {
    let (client, mut server) = tokio::io::duplex(4096);
    let mut channel = Channel::new(client);
    let server_task = async {
        let (_, status_req) = read_client_msg(&mut server).await;
        assert_eq!(status_req["type"], "GET_STATUS");
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({
                "type": "RECEIVER_STATUS",
                "requestId": status_req["requestId"],
                "status": { "applications": [] }
            }),
        )
        .await;
        let (_, launch_req) = read_client_msg(&mut server).await;
        assert_eq!(launch_req["type"], "LAUNCH");
        assert_eq!(launch_req["appId"], YOUTUBE_APP_ID);
        // Intermediate idle status before YouTube has a transportId.
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({ "type": "RECEIVER_STATUS", "requestId": 0, "status": { "applications": [] } }),
        )
        .await;
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({
                "type": "RECEIVER_STATUS",
                "requestId": launch_req["requestId"],
                "status": {
                    "applications": [{
                        "appId": YOUTUBE_APP_ID,
                        "sessionId": "sess-2",
                        "transportId": "yt-transport-2",
                    }]
                }
            }),
        )
        .await;
        let (conn, _) = read_client_msg(&mut server).await;
        assert_eq!(conn.destination, "yt-transport-2");
        assert_eq!(conn.namespace, NS_CONNECTION);
        let (_, mdx_first) = read_client_msg(&mut server).await;
        assert_eq!(mdx_first["type"], "getMdxSessionStatus");
        // Empty screenId while app initializes.
        write_server_msg(
            &mut server,
            "yt-transport-2",
            SENDER_ID,
            NS_MDX,
            &json!({ "type": "mdxSessionStatus", "data": {} }),
        )
        .await;
        // Second ready mdxSessionStatus arrives during wait.
        write_server_msg(
            &mut server,
            "yt-transport-2",
            SENDER_ID,
            NS_MDX,
            &json!({
                "type": "mdxSessionStatus",
                "data": { "screenId": "fresh-screen-id" }
            }),
        )
        .await;
    };
    let mut launched: Vec<String> = Vec::new();
    let (res, ()) = tokio::join!(
        channel.youtube_screen(Existing::Join, |id| launched.push(id.to_owned())),
        server_task
    );
    assert_eq!(
        res,
        Ok(YouTubeScreen {
            screen_id: "fresh-screen-id".to_owned(),
            session_id: "sess-2".to_owned(),
            origin: ScreenOrigin::Launched,
        })
    );
    assert_eq!(launched, ["sess-2"]);
}

#[tokio::test]
async fn youtube_screen_reports_launch_error_and_transport_close() {
    let (client, mut server) = tokio::io::duplex(4096);
    let mut channel = Channel::new(client);
    let server_task = async {
        let (_, status_req) = read_client_msg(&mut server).await;
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({ "type": "RECEIVER_STATUS", "requestId": status_req["requestId"], "status": {} }),
        )
        .await;
        let (_, launch_req) = read_client_msg(&mut server).await;
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({ "type": "LAUNCH_ERROR", "requestId": launch_req["requestId"], "reason": "NOT_ALLOWED" }),
        )
        .await;
    };
    let (res, ()) = tokio::join!(channel.youtube_screen(Existing::Join, |_| {}), server_task);
    assert_eq!(res, Err(Error::Failed));

    let (client, mut server) = tokio::io::duplex(4096);
    let mut channel = Channel::new(client);
    let server_task = async {
        let (_, status_req) = read_client_msg(&mut server).await;
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({
                "type": "RECEIVER_STATUS",
                "requestId": status_req["requestId"],
                "status": {
                    "applications": [{
                        "appId": YOUTUBE_APP_ID,
                        "sessionId": "s",
                        "transportId": "yt-t",
                    }]
                }
            }),
        )
        .await;
        let _ = read_client_msg(&mut server).await; // CONNECT
        let _ = read_client_msg(&mut server).await; // getMdxSessionStatus
        write_server_msg(
            &mut server,
            "yt-t",
            SENDER_ID,
            NS_CONNECTION,
            &json!({ "type": "CLOSE" }),
        )
        .await;
    };
    let (res, ()) = tokio::join!(channel.youtube_screen(Existing::Join, |_| {}), server_task);
    assert_eq!(res, Err(Error::ConnectionExpired));
}

#[tokio::test]
async fn close_youtube_checks_session_ownership_and_leaves_other_apps_alone() {
    // When another app is running, STOP is never sent.
    let (client, mut server) = tokio::io::duplex(4096);
    let mut channel = Channel::new(client);
    let server_task = async {
        let (_, req) = read_client_msg(&mut server).await;
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({
                "type": "RECEIVER_STATUS",
                "requestId": req["requestId"],
                "status": {
                    "applications": [{
                        "appId": "OTHER_APP",
                        "sessionId": "other-sess",
                        "transportId": "other-t",
                    }]
                }
            }),
        )
        .await;
    };
    let (res, ()) = tokio::join!(channel.close_youtube("yt-sess-9"), server_task);
    assert_eq!(res, Ok(Closed::Ended));

    // When another sender replaced the YouTube session, ours already ended:
    // the call says so at once and no STOP is sent.
    let (client, mut server) = tokio::io::duplex(4096);
    let mut channel = Channel::new(client);
    let server_task = async {
        let (_, req) = read_client_msg(&mut server).await;
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({
                "type": "RECEIVER_STATUS",
                "requestId": req["requestId"],
                "status": {
                    "applications": [{
                        "appId": YOUTUBE_APP_ID,
                        "sessionId": "someone-elses-session",
                        "transportId": "yt-t-other",
                    }]
                }
            }),
        )
        .await;
    };
    let (res, ()) = tokio::join!(channel.close_youtube("yt-sess-9"), server_task);
    assert_eq!(res, Ok(Closed::Replaced));

    // When our YouTube session is still running, STOP uses its sessionId.
    let (client, mut server) = tokio::io::duplex(4096);
    let mut channel = Channel::new(client);
    let server_task = async {
        let (_, req) = read_client_msg(&mut server).await;
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({
                "type": "RECEIVER_STATUS",
                "requestId": req["requestId"],
                "status": {
                    "applications": [{
                        "appId": YOUTUBE_APP_ID,
                        "sessionId": "yt-sess-9",
                        "transportId": "yt-t-9",
                    }]
                }
            }),
        )
        .await;
        let (_, stop_req) = read_client_msg(&mut server).await;
        assert_eq!(stop_req["type"], "STOP");
        assert_eq!(stop_req["sessionId"], "yt-sess-9");
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({
                "type": "RECEIVER_STATUS",
                "requestId": stop_req["requestId"],
                "status": { "applications": [] }
            }),
        )
        .await;
    };
    let (res, ()) = tokio::join!(channel.close_youtube("yt-sess-9"), server_task);
    assert_eq!(res, Ok(Closed::Ended));
}

#[tokio::test]
async fn set_volume_clamps_steps_rejects_fixed_and_correlates_replies() {
    // Delta +0.10 from 0.95 clamps to 1.0 and unmutes; stale broadcast ignored.
    let (client, mut server) = tokio::io::duplex(4096);
    let mut channel = Channel::new(client);
    let server_task = async {
        let (_, req) = read_client_msg(&mut server).await;
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({
                "type": "RECEIVER_STATUS",
                "requestId": req["requestId"],
                "status": { "volume": { "level": 0.95, "muted": true, "controlType": "attenuation" } }
            }),
        )
        .await;
        let (_, vol_req) = read_client_msg(&mut server).await;
        assert_eq!(vol_req["type"], "SET_VOLUME");
        assert_eq!(vol_req["volume"]["level"], 1.0);
        assert_eq!(vol_req["volume"]["muted"], false);
        // Unrelated broadcast with old volume must not confirm the command.
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({
                "type": "RECEIVER_STATUS",
                "requestId": 0,
                "status": { "volume": { "level": 0.50, "muted": false } }
            }),
        )
        .await;
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({
                "type": "RECEIVER_STATUS",
                "requestId": vol_req["requestId"],
                "status": { "volume": { "level": 1.0, "muted": false } }
            }),
        )
        .await;
    };
    let (res, ()) = tokio::join!(channel.set_volume(Volume::Delta(0.10)), server_task);
    assert_eq!(res, Ok(Some(1.0)));

    // Fixed volume receiver returns VolumeUnavailable without sending SET_VOLUME.
    let (client, mut server) = tokio::io::duplex(4096);
    let mut channel = Channel::new(client);
    let server_task = async {
        let (_, req) = read_client_msg(&mut server).await;
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({
                "type": "RECEIVER_STATUS",
                "requestId": req["requestId"],
                "status": { "volume": { "level": 1.0, "controlType": "fixed" } }
            }),
        )
        .await;
    };
    let (res, ()) = tokio::join!(channel.set_volume(Volume::Delta(-0.10)), server_task);
    assert_eq!(res, Err(Error::VolumeUnavailable));

    // Absolute volume level and mute toggle.
    let (client, mut server) = tokio::io::duplex(4096);
    let mut channel = Channel::new(client);
    let server_task = async {
        let (_, req) = read_client_msg(&mut server).await;
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({
                "type": "RECEIVER_STATUS",
                "requestId": req["requestId"],
                "status": { "volume": { "level": 0.4, "muted": false } }
            }),
        )
        .await;
        let (_, vol_req) = read_client_msg(&mut server).await;
        assert_eq!(vol_req["volume"], json!({ "level": 0.75, "muted": false }));
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({
                "type": "RECEIVER_STATUS",
                "requestId": vol_req["requestId"],
                "status": { "volume": { "level": 0.75, "muted": false } }
            }),
        )
        .await;
        let (_, req2) = read_client_msg(&mut server).await;
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({
                "type": "RECEIVER_STATUS",
                "requestId": req2["requestId"],
                "status": { "volume": { "level": 0.75, "muted": false } }
            }),
        )
        .await;
        let (_, mute_req) = read_client_msg(&mut server).await;
        assert_eq!(mute_req["volume"], json!({ "muted": true }));
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_RECEIVER,
            &json!({
                "type": "RECEIVER_STATUS",
                "requestId": 0,
                "status": { "volume": { "level": 0.75, "muted": true } }
            }),
        )
        .await;
    };
    let (res, ()) = tokio::join!(
        async {
            let level = channel.set_volume(Volume::Level(0.75)).await?;
            assert_eq!(level, Some(0.75));
            channel.set_volume(Volume::Muted(true)).await
        },
        server_task
    );
    assert_eq!(res, Ok(Some(0.75)));
}

#[tokio::test]
async fn heartbeat_write_timeout_aborts_mdx_polling_instead_of_reusing_stream() {
    // Tiny duplex buffer: once server stops draining, client's PONG write stalls
    // and hits the deadline, returning Err(Error::TimedOut) instead of looping.
    let (client, mut server) = tokio::io::duplex(16);
    let mut channel = Channel::new(client);
    let server_task = async {
        // Drain the initial getMdxSessionStatus request.
        let _ = read_client_msg(&mut server).await;
        // Send a PING, then intentionally do NOT read the client's PONG.
        write_server_msg(
            &mut server,
            RECEIVER_ID,
            SENDER_ID,
            NS_HEARTBEAT,
            &json!({ "type": "PING" }),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    let (res, ()) = tokio::join!(
        channel.fetch_mdx_screen("yt-t", Instant::now() + Duration::from_millis(120)),
        server_task
    );
    assert_eq!(res, Err(Error::TimedOut));
}
