use super::*;

use std::net::Ipv4Addr;

use super::network::collect_sync_endpoints;

#[test]
fn pairing_keys_decode_to_32_bytes_and_reject_legacy_keys() {
    let key = generate_pairing_key();
    assert_eq!(key.len(), 71);
    assert_eq!(key.split('-').count(), 8);
    let decoded = normalize_pairing_key(&key).unwrap();
    assert_eq!(
        normalize_pairing_key(&format!(
            "  {}  ",
            key.replace('-', " ").to_ascii_uppercase()
        )),
        Some(decoded)
    );
    assert!(normalize_pairing_key("abcd-efgh-ijkl-mnop").is_none());
    assert!(normalize_pairing_key(&format!("{key}00")).is_none());
    assert!(normalize_pairing_key(&("x".to_owned() + &key[1..])).is_none());
}

#[test]
fn private_and_mesh_ip_checks_accept_tailscale_netbird_and_lan_and_reject_public() {
    for addr in [
        "127.0.0.1",
        "10.0.0.5",
        "172.16.4.12",
        "192.168.1.42",
        "169.254.1.10",
        "100.64.0.1",
        "100.100.100.100",
        "100.127.255.254",
        "::1",
        "fd7a:115c:a1e0::1",
        "fe80::1",
        "::ffff:100.64.0.9",
    ] {
        let ip: IpAddr = addr.parse().unwrap();
        assert!(is_private_or_mesh_ip(ip), "{addr} should be allowed");
    }
    for addr in [
        "0.0.0.0",
        "1.1.1.1",
        "8.8.8.8",
        "100.63.255.255",
        "100.128.0.1",
        "2001:4860:4860::8888",
        "::ffff:8.8.8.8",
    ] {
        let ip: IpAddr = addr.parse().unwrap();
        assert!(!is_private_or_mesh_ip(ip), "{addr} should be rejected");
    }
}

#[test]
fn parse_peer_target_accepts_mesh_lan_and_hostnames_and_rejects_public_or_invalid() {
    assert_eq!(
        parse_peer_target("100.64.0.2", DEFAULT_SYNC_PORT),
        Ok(("100.64.0.2".into(), DEFAULT_SYNC_PORT))
    );
    assert_eq!(
        parse_peer_target("http://192.168.1.50:40000", DEFAULT_SYNC_PORT),
        Ok(("192.168.1.50".into(), 40000))
    );
    assert_eq!(
        parse_peer_target("desktop.tail1234.ts.net", DEFAULT_SYNC_PORT),
        Ok(("desktop.tail1234.ts.net".into(), DEFAULT_SYNC_PORT))
    );
    assert_eq!(
        parse_peer_target("[fd7a:115c:a1e0::1]:39000", DEFAULT_SYNC_PORT),
        Ok(("fd7a:115c:a1e0::1".into(), 39000))
    );
    assert_eq!(
        parse_peer_target("fd7a:115c:a1e0::1", DEFAULT_SYNC_PORT),
        Ok(("fd7a:115c:a1e0::1".into(), DEFAULT_SYNC_PORT))
    );
    assert_eq!(
        parse_peer_target("8.8.8.8:38452", DEFAULT_SYNC_PORT),
        Err(ERR_PRIVATE_ONLY)
    );
    assert_eq!(
        parse_peer_target("https://100.64.0.2:38452", DEFAULT_SYNC_PORT),
        Err(ERR_PEER_MISSING)
    );
    assert_eq!(
        parse_peer_target("100.64.0.2/path", DEFAULT_SYNC_PORT),
        Err(ERR_PEER_MISSING)
    );
    assert_eq!(
        parse_peer_target("100.64.0.2:0", DEFAULT_SYNC_PORT),
        Err(ERR_PEER_MISSING)
    );
    assert_eq!(
        parse_peer_target("   ", DEFAULT_SYNC_PORT),
        Err(ERR_PEER_MISSING)
    );
}

#[test]
fn snapshot_parsing_rejects_wrong_version_trailing_data_and_oversized_payloads() {
    let wrong_version = br#"{"version": 99}"#;
    assert_eq!(
        parse_sync_bytes(wrong_version).unwrap_err(),
        ERR_INCOMPATIBLE_VERSION
    );
    let trailing = br#"{"version": 1} extra"#;
    assert_eq!(
        parse_sync_bytes(trailing).unwrap_err(),
        ERR_INVALID_RESPONSE
    );
    let too_big = format!("{{\"version\":1}}{}", " ".repeat(20));
    assert_eq!(
        parse_sync_limited(too_big.as_bytes(), 14).unwrap_err(),
        ERR_SIZE_LIMIT
    );
}

#[test]
fn mesh_status_parsers_keep_reachable_private_peers_once() {
    let tailscale = br#"{
            "Self": {"TailscaleIPs": ["100.85.31.24"], "Online": true},
            "Peer": {
                "nodekey:a": {"TailscaleIPs": ["fd7a:115c:a1e0::1", "100.95.0.2"], "Online": true},
                "nodekey:b": {"TailscaleIPs": ["100.95.0.3"], "Online": false},
                "nodekey:c": {"TailscaleIPs": ["fd7a:115c:a1e0::4"], "Online": true},
                "nodekey:d": {"TailscaleIPs": ["8.8.8.8"], "Online": true},
                "nodekey:e": {"Online": true, "Future": 1}
            }
        }"#;
    let ips =
        |list: &[&str]| -> Vec<IpAddr> { list.iter().map(|ip| ip.parse().unwrap()).collect() };
    assert_eq!(tailscale_self_ips(tailscale), ips(&["100.85.31.24"]));
    assert_eq!(
        tailscale_peer_ips(tailscale),
        ips(&["100.95.0.2", "fd7a:115c:a1e0::4"])
    );
    assert!(tailscale_self_ips(br#"{"Self": null}"#).is_empty());
    assert!(tailscale_peer_ips(br#"{"Peer": null}"#).is_empty());
    assert!(tailscale_peer_ips(b"not json").is_empty());

    let netbird = br#"{
            "netbirdIp": "100.90.0.1/16",
            "peers": {"total": 3, "connected": 1, "details": [
                {"fqdn": "a.netbird.cloud", "netbirdIp": "100.90.0.2", "status": "Connected"},
                {"fqdn": "b.netbird.cloud", "netbirdIp": "100.90.0.3/32", "status": "Idle"},
                {"fqdn": "c.netbird.cloud", "netbirdIp": "1.1.1.1", "status": "Connected"},
                {"fqdn": "d.netbird.cloud", "status": "Connecting"}
            ]}
        }"#;
    assert_eq!(netbird_self_ips(netbird), ips(&["100.90.0.1"]));
    assert_eq!(
        netbird_peer_ips(netbird),
        ips(&["100.90.0.2", "100.90.0.3"])
    );
    assert!(netbird_self_ips(br#"{"netbirdIp": "8.8.8.8/32"}"#).is_empty());
    assert!(netbird_peer_ips(br#"{"peers": {"details": null}}"#).is_empty());
}

#[test]
fn container_filter_hides_virtual_bridges_and_keeps_real_lan_and_vpn_interfaces() {
    for hidden in [
        "docker0",
        "docker_gwbridge",
        "podman0",
        "br-9f8a7b6c5d4e",
        "BR-ABCDEF123456",
        "veth12ab34",
        "virbr0",
        "lxcbr0",
        "lxdbr0",
        "incusbr0",
        "cni0",
        "flannel.1",
        "cali12345",
        "cilium_host",
        "kube-ipvs0",
        "vboxnet0",
        "vmnet8",
        "vEthernet (WSL (Hyper-V firewall))",
        "vEthernet (DockerNAT)",
        "vEthernet (Default Switch)",
    ] {
        assert!(
            is_container_interface(hidden),
            "{hidden} should be filtered as container/VM bridge"
        );
    }
    for kept in [
        "eth0",
        "enp3s0",
        "en0",
        "wlan0",
        "wlp2s0",
        "br0",
        "br-lan",
        "br-0123456789az",
        "br-abcd1234",
        "Wi-Fi",
        "Ethernet",
        "tailscale0",
        "Tailscale",
        "wt0",
        "NetBird",
        "wg0",
        "ztkl9ab123",
        "utun4",
        "vEthernet (External)",
    ] {
        assert!(
            !is_container_interface(kept),
            "{kept} should not be filtered"
        );
    }
}

#[test]
fn sync_interface_classification_and_mesh_refinement_identify_vpns_and_sort_them() {
    let lan = Ipv4Addr::new(192, 168, 1, 20);
    let mesh_ts = Ipv4Addr::new(100, 85, 31, 24);
    let mesh_nb = Ipv4Addr::new(100, 90, 0, 1);
    let wg_ip = Ipv4Addr::new(10, 10, 0, 2);
    let zt_ip = Ipv4Addr::new(10, 147, 20, 5);
    let ovpn_ip = Ipv4Addr::new(10, 8, 0, 4);

    assert_eq!(
        classify_sync_interface("tailscale0", mesh_ts, true),
        SyncNetwork::Tailscale
    );
    assert_eq!(
        classify_sync_interface("Tailscale", mesh_ts, true),
        SyncNetwork::Tailscale
    );
    assert_eq!(
        classify_sync_interface("wt0", mesh_nb, true),
        SyncNetwork::NetBird
    );
    assert_eq!(
        classify_sync_interface("NetBird", mesh_nb, true),
        SyncNetwork::NetBird
    );
    assert_eq!(
        classify_sync_interface("wg0", wg_ip, true),
        SyncNetwork::WireGuard
    );
    assert_eq!(
        classify_sync_interface("wg-home", wg_ip, true),
        SyncNetwork::WireGuard
    );
    assert_eq!(
        classify_sync_interface("WireGuard Tunnel", wg_ip, true),
        SyncNetwork::WireGuard
    );
    assert_eq!(
        classify_sync_interface("ztkl9ab123", zt_ip, false),
        SyncNetwork::ZeroTier
    );
    assert_eq!(
        classify_sync_interface("ZeroTier One [8056c2e21c000001]", zt_ip, false),
        SyncNetwork::ZeroTier
    );
    assert_eq!(
        classify_sync_interface("tun0", ovpn_ip, true),
        SyncNetwork::Vpn
    );
    assert_eq!(
        classify_sync_interface("utun4", mesh_ts, true),
        SyncNetwork::Vpn
    );
    assert_eq!(
        classify_sync_interface("wlp2s0", lan, false),
        SyncNetwork::LocalNetwork
    );
    assert_eq!(
        classify_sync_interface("Wi-Fi", lan, false),
        SyncNetwork::LocalNetwork
    );

    let mut collected = collect_sync_endpoints([
        ("lo", IpAddr::V4(Ipv4Addr::LOCALHOST), true, false),
        (
            "docker0",
            IpAddr::V4(Ipv4Addr::new(172, 17, 0, 1)),
            false,
            false,
        ),
        (
            "br-abcd1234ef56",
            IpAddr::V4(Ipv4Addr::new(172, 18, 0, 1)),
            false,
            false,
        ),
        ("br-lan", IpAddr::V4(lan), false, false),
        ("utun3", IpAddr::V4(mesh_nb), false, true),
        ("utun4", IpAddr::V4(mesh_ts), false, true),
        ("wg0", IpAddr::V4(wg_ip), false, true),
        ("eth0", IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)), false, false),
    ]);
    assert_eq!(
        collected,
        vec![
            LocalSyncAddress {
                ip: IpAddr::V4(wg_ip),
                network: SyncNetwork::WireGuard,
            },
            LocalSyncAddress {
                ip: IpAddr::V4(mesh_ts),
                network: SyncNetwork::Vpn,
            },
            LocalSyncAddress {
                ip: IpAddr::V4(mesh_nb),
                network: SyncNetwork::Vpn,
            },
            LocalSyncAddress {
                ip: IpAddr::V4(lan),
                network: SyncNetwork::LocalNetwork,
            },
        ]
    );

    apply_mesh_identities(
        &mut collected,
        &[IpAddr::V4(mesh_ts)],
        &[IpAddr::V4(mesh_nb)],
    );
    assert_eq!(
        collected,
        vec![
            LocalSyncAddress {
                ip: IpAddr::V4(mesh_ts),
                network: SyncNetwork::Tailscale,
            },
            LocalSyncAddress {
                ip: IpAddr::V4(mesh_nb),
                network: SyncNetwork::NetBird,
            },
            LocalSyncAddress {
                ip: IpAddr::V4(wg_ip),
                network: SyncNetwork::WireGuard,
            },
            LocalSyncAddress {
                ip: IpAddr::V4(lan),
                network: SyncNetwork::LocalNetwork,
            },
        ]
    );
    assert_eq!(collected[0].endpoint(38452), "100.85.31.24:38452");
}

#[test]
fn announcements_verify_only_with_the_same_key_and_the_query_they_answer() {
    let key = normalize_pairing_key(&generate_pairing_key()).unwrap();
    let other = normalize_pairing_key(&generate_pairing_key()).unwrap();
    let (query, nonce) = announce_query(38452, &key);
    assert_eq!(read_announce_query(&query, &key), Some((38452, nonce)));
    assert_eq!(read_announce_query(&query, &other), None);
    // A fresh nonce each time: the same device and key are not linkable.
    assert_ne!(query, announce_query(38452, &key).0);

    let reply = announce_reply(40000, &key, &nonce);
    assert_eq!(read_announce_reply(&reply, &key, &nonce), Some(40000));
    // A reply to an earlier query, replayed, does not answer this one.
    let (_, later) = announce_query(38452, &key);
    assert_eq!(read_announce_reply(&reply, &key, &later), None);
    assert_eq!(read_announce_query(&reply, &key), None);

    let mut forged = reply;
    forged[9..11].copy_from_slice(&38452u16.to_be_bytes());
    assert_eq!(read_announce_reply(&forged, &key, &nonce), None);
    assert_eq!(
        read_announce_query(&query[..ANNOUNCE_BYTES - 1], &key),
        None
    );
}

#[test]
fn shared_peers_keep_only_private_endpoints_and_older_snapshots_still_parse() {
    let mut snapshot = crate::library::Library::default().sync_snapshot(38452);
    snapshot.peers = vec![
        "100.95.0.2:38452".parse().unwrap(),
        "100.95.0.2:38452".parse().unwrap(),
        "8.8.8.8:38452".parse().unwrap(),
        "192.168.1.5:80".parse().unwrap(),
    ];
    snapshot
        .peers
        .extend((0..40).map(|n| SocketAddr::new([10, 0, 0, n].into(), 38452)));
    let parsed = parse_sync_bytes(&to_sync_json_bytes(&snapshot).unwrap()).unwrap();
    assert_eq!(parsed.peers.len(), MAX_SHARED_PEERS);
    assert_eq!(parsed.peers[0], "100.95.0.2:38452".parse().unwrap());
    assert!(
        parsed
            .peers
            .iter()
            .all(|peer| peer.ip().is_ipv4() && peer.port() == 38452)
    );
    assert!(!parsed.peers.contains(&"8.8.8.8:38452".parse().unwrap()));

    // 0.10.0 sends no peers.
    let older = format!("{{\"version\":{SYNC_VERSION},\"listen_port\":38452}}");
    assert!(parse_sync_bytes(older.as_bytes()).unwrap().peers.is_empty());
}
