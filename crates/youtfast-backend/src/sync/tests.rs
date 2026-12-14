use super::*;
use crate::test_support::test_context;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use youtfast_core::model::Video;
use youtfast_storage::sync::{ERR_KEY_REJECTED, generate_pairing_key};

#[tokio::test]
async fn listener_and_client_exchange_libraries_only_with_matching_keys() {
    let mut server_lib = Library::default();
    server_lib.record_watch(Video::from_id("server00001".into()), 200);
    // Large enough to exercise multiple encrypted records.
    for n in 0..300 {
        let mut video = Video::from_id(format!("{n:011}"));
        video.title = "Synthetic title ".repeat(10);
        server_lib.record_watch(video, i64::from(n));
    }
    let (ctx, events, _fixture) = test_context(server_lib);
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = tcp.local_addr().unwrap().port();
    let key = generate_pairing_key();
    ctx.sync.active().settings = DeviceSync {
        enabled: true,
        port,
        pairing_key: key.clone(),
        ..DeviceSync::default()
    };
    let (shutdown, receiver) = oneshot::channel();
    let server = tokio::spawn(serve_loop(tcp, None, port, ctx.clone(), receiver));
    let mut client_lib = Library::default();
    client_lib.record_watch(Video::from_id("client00001".into()), 100);
    let wrong = DeviceSync {
        enabled: true,
        port: 39999,
        peer_address: format!("127.0.0.1:{port}"),
        pairing_key: generate_pairing_key(),
        ..DeviceSync::default()
    };
    assert_eq!(
        sync_with_address(&wrong, client_lib.clone(), Vec::new())
            .await
            .unwrap_err(),
        ERR_KEY_REJECTED
    );
    assert!(events.try_recv().is_err());

    let settings = DeviceSync {
        pairing_key: key,
        ..wrong
    };
    let reply = sync_with_address(&settings, client_lib.clone(), Vec::new())
        .await
        .unwrap();
    client_lib.merge_sync(*reply);
    assert!(client_lib.watched("server00001"));
    assert!(client_lib.watched("client00001"));
    assert_eq!(client_lib.history().len(), 302);
    let (_, event) = events.try_recv().unwrap();
    let Event::DeviceSyncIncoming {
        snapshot,
        generation: 0,
    } = event
    else {
        panic!("expected an authenticated library snapshot");
    };
    assert!(snapshot.history.iter().any(|w| w.video.id == "client00001"));
    assert_eq!(
        ctx.sync.active().peers,
        vec!["127.0.0.1:39999".parse().unwrap()]
    );
    let _ = shutdown.send(());
    server.await.unwrap();
}

struct Device {
    addr: SocketAddr,
    ctx: Context,
    _stop: oneshot::Sender<()>,
}

/// A listening device on loopback, answering announcements on its port too.
async fn listening_device(key: &str, video: &str) -> Device {
    let mut library = Library::default();
    library.record_watch(Video::from_id(video.into()), 100);
    let (ctx, _events, _fixture) = test_context(library);
    let (tcp, udp) = loopback_tcp_and_udp_on_one_port().await;
    let addr = tcp.local_addr().unwrap();
    ctx.sync.active().settings = DeviceSync {
        enabled: true,
        port: addr.port(),
        pairing_key: key.to_owned(),
        ..DeviceSync::default()
    };
    let (stop, receiver) = oneshot::channel();
    tokio::spawn(serve_loop(
        tcp,
        Some(udp),
        addr.port(),
        ctx.clone(),
        receiver,
    ));
    Device {
        addr,
        ctx,
        _stop: stop,
    }
}

/// A TCP listener and a UDP socket on the same free loopback port. The
/// port the system picks for TCP can still be refused for UDP: on Windows
/// it may fall in a range reserved for UDP only (WSAEACCES, 10013), so try
/// other ports instead of failing the test.
async fn loopback_tcp_and_udp_on_one_port() -> (TcpListener, UdpSocket) {
    let mut last_error = None;
    for _ in 0..32 {
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        match UdpSocket::bind(tcp.local_addr().unwrap()).await {
            Ok(udp) => return (tcp, udp),
            Err(error) => last_error = Some(error),
        }
    }
    panic!("no loopback port took both TCP and UDP: {last_error:?}");
}

fn round(known: Vec<SocketAddr>) -> Round {
    Round {
        known,
        suggested: Vec::new(),
        search: false,
        own: Vec::new(),
    }
}

#[tokio::test]
async fn found_peers_sync_only_with_devices_sharing_the_key() {
    let key = generate_pairing_key();
    let paired = listening_device(&key, "paired00001").await;
    let stranger = listening_device(&generate_pairing_key(), "strange0001").await;
    let closed = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let settings = DeviceSync {
        enabled: true,
        pairing_key: key,
        ..DeviceSync::default()
    };

    let known = vec![stranger.addr, closed, paired.addr];
    let (result, found) = sync_with_found_peers(&settings, round(known), Library::default()).await;
    let snapshots = result.unwrap();
    assert_eq!(snapshots.len(), 1);
    assert!(
        snapshots[0]
            .history
            .iter()
            .any(|w| w.video.id == "paired00001")
    );
    let found = found.unwrap();
    assert_eq!(found.reached, vec![paired.addr]);
    assert!(!found.searched);

    // Nothing known and the last search still fresh: no device is contacted.
    let (result, found) =
        sync_with_found_peers(&settings, round(Vec::new()), Library::default()).await;
    assert_eq!(result.unwrap_err(), ERR_NO_PEERS_FOUND);
    let found = found.unwrap();
    assert!(found.reached.is_empty() && !found.searched);
}

#[tokio::test]
async fn a_round_meets_the_devices_a_reached_device_shares() {
    let key = generate_pairing_key();
    let hub = listening_device(&key, "hubvideo001").await;
    let far = listening_device(&key, "farvideo001").await;
    let stranger = listening_device(&generate_pairing_key(), "strange0001").await;
    // The hub met `far` before; it also lists a device with another key.
    hub.ctx.sync.active().peers = vec![far.addr, stranger.addr];
    let settings = DeviceSync {
        enabled: true,
        pairing_key: key,
        ..DeviceSync::default()
    };

    let (result, found) =
        sync_with_found_peers(&settings, round(vec![hub.addr]), Library::default()).await;
    let videos: Vec<String> = result
        .unwrap()
        .iter()
        .flat_map(|snapshot| snapshot.history.iter().map(|w| w.video.id.clone()))
        .collect();
    assert!(videos.contains(&"hubvideo001".to_owned()));
    assert!(videos.contains(&"farvideo001".to_owned()));
    assert!(!videos.contains(&"strange0001".to_owned()));
    let mut reached = found.unwrap().reached;
    reached.sort();
    let mut expected = vec![hub.addr, far.addr];
    expected.sort();
    assert_eq!(reached, expected);
}

#[tokio::test]
async fn an_inbound_exchange_queues_the_devices_the_peer_shares() {
    let key = generate_pairing_key();
    let device = listening_device(&key, "device00001").await;
    let other: SocketAddr = "127.0.0.1:40001".parse().unwrap();
    let settings = DeviceSync {
        enabled: true,
        port: 40000,
        peer_address: device.addr.to_string(),
        pairing_key: key,
        ..DeviceSync::default()
    };
    sync_with_address(&settings, Library::default(), vec![other])
        .await
        .unwrap();
    // The listener records the exchange just after replying.
    for _ in 0..100 {
        if !device.ctx.sync.active().suggested.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let active = device.ctx.sync.active();
    assert_eq!(active.peers, vec!["127.0.0.1:40000".parse().unwrap()]);
    assert_eq!(active.suggested, vec![other]);
}

#[tokio::test]
async fn a_device_with_a_chosen_address_neither_shares_nor_queues_devices() {
    let key = generate_pairing_key();
    let device = listening_device(&key, "device00001").await;
    {
        let mut active = device.ctx.sync.active();
        active.settings.peer_address = "127.0.0.1:40002".into();
        active.peers = vec!["127.0.0.1:40003".parse().unwrap()];
    }
    let settings = DeviceSync {
        enabled: true,
        port: 40000,
        peer_address: device.addr.to_string(),
        pairing_key: key,
        ..DeviceSync::default()
    };
    let reply = sync_with_address(
        &settings,
        Library::default(),
        vec!["127.0.0.1:40001".parse().unwrap()],
    )
    .await
    .unwrap();
    assert!(reply.peers.is_empty());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(device.ctx.sync.active().suggested.is_empty());
}

#[tokio::test]
async fn local_network_queries_find_only_devices_sharing_the_key() {
    let key = generate_pairing_key();
    let paired = listening_device(&key, "paired00001").await;
    let stranger = listening_device(&generate_pairing_key(), "strange0001").await;
    let normalized = normalize_pairing_key(&key).unwrap();
    let found = lan::query(&[paired.addr, stranger.addr], 40000, &normalized).await;
    assert_eq!(found, vec![paired.addr]);
}

#[tokio::test]
async fn an_unverified_listener_receives_only_the_empty_handshake() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let peer_address = listener.local_addr().unwrap().to_string();
    let unverified = async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut hello = [0; 48];
        stream.read_exact(&mut hello).await.unwrap();
        stream.write_all(&[0; 48]).await.unwrap();
        let mut remainder = Vec::new();
        stream.read_to_end(&mut remainder).await.unwrap();
        assert!(remainder.is_empty());
    };
    let mut library = Library::default();
    library.record_watch(Video::from_id("video000001".into()), 100);
    let settings = DeviceSync {
        peer_address,
        pairing_key: generate_pairing_key(),
        ..DeviceSync::default()
    };
    let ((), result) = tokio::join!(
        unverified,
        sync_with_address(&settings, library, Vec::new())
    );
    assert_eq!(result.unwrap_err(), ERR_KEY_REJECTED);
}

#[tokio::test]
async fn disabling_sync_cancels_an_outbound_handshake_without_reporting_completion() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (ctx, events, _fixture) = test_context(Library::default());
    ctx.sync.active().settings = DeviceSync {
        enabled: true,
        pairing_key: generate_pairing_key(),
        peer_address: listener.local_addr().unwrap().to_string(),
        ..DeviceSync::default()
    };
    let client = tokio::spawn({
        let ctx = ctx.clone();
        async move { sync_now(&ctx, true, 0).await }
    });
    let (mut socket, _) = listener.accept().await.unwrap();
    let mut hello = [0; 48];
    socket.read_exact(&mut hello).await.unwrap();
    configure(&ctx, DeviceSync::default(), 1).await;
    tokio::time::timeout(Duration::from_secs(1), client)
        .await
        .unwrap()
        .unwrap();
    // The manual sync can refresh local addresses before disabling it.
    // That event is independent of the outbound handshake's completion.
    while let Ok((_, event)) = events.try_recv() {
        assert!(matches!(
            event,
            Event::DeviceSyncAddresses { generation: 0, .. }
        ));
    }
    assert_eq!(socket.read(&mut [0]).await.unwrap(), 0);
}

#[tokio::test]
async fn rotating_the_key_closes_authenticated_sessions_from_the_previous_generation() {
    let (ctx, events, _fixture) = test_context(Library::default());
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = tcp.local_addr().unwrap();
    let settings = DeviceSync {
        enabled: true,
        port: addr.port(),
        pairing_key: generate_pairing_key(),
        ..DeviceSync::default()
    };
    ctx.sync.active().settings = settings.clone();
    let (shutdown, receiver) = oneshot::channel();
    let task = tokio::spawn(serve_loop(tcp, None, addr.port(), ctx.clone(), receiver));
    *ctx.sync.listener.lock().await = Some(RunningListener {
        port: addr.port(),
        shutdown,
        task,
    });
    let socket = TcpStream::connect(addr).await.unwrap();
    let key = normalize_pairing_key(&settings.pairing_key).unwrap();
    let mut peer = SecurePeer::handshake(socket, &key, true).await.unwrap();

    let rotated = DeviceSync {
        pairing_key: generate_pairing_key(),
        ..settings
    };
    configure(&ctx, rotated, 1).await;
    let result = tokio::time::timeout(Duration::from_secs(1), peer.receive()).await;
    assert!(matches!(result, Ok(Err(ERR_UNREACHABLE))));
    assert!(events.try_recv().is_err());
    configure(&ctx, DeviceSync::default(), 2).await;
}

#[tokio::test]
async fn public_target_is_rejected_before_connecting() {
    let settings = DeviceSync {
        enabled: true,
        peer_address: "8.8.8.8:38452".into(),
        pairing_key: generate_pairing_key(),
        ..DeviceSync::default()
    };
    assert_eq!(
        sync_with_address(&settings, Library::default(), Vec::new())
            .await
            .unwrap_err(),
        ERR_PRIVATE_ONLY
    );
}
