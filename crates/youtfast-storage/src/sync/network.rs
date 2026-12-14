//! Local network and VPN address discovery for device sync: classifies this
//! computer's interfaces and reads Tailscale and NetBird status reports.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use serde::Deserialize;

/// Whether `ip` lies in `100.64.0.0/10` (CGNAT range used by Tailscale and NetBird).
pub fn is_cgnat_mesh_v4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 100 && (octets[1] & 0b1100_0000) == 64
}

/// Whether `ip` belongs to a loopback, private LAN, link-local, ULA, or
/// Tailscale/NetBird mesh address range.
pub fn is_private_or_mesh_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback() || v4.is_private() || v4.is_link_local() || is_cgnat_mesh_v4(v4)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                is_private_or_mesh_ip(IpAddr::V4(v4))
            } else {
                v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local()
            }
        }
    }
}

/// Which network or VPN carries a local sync address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SyncNetwork {
    Tailscale,
    NetBird,
    WireGuard,
    ZeroTier,
    Vpn,
    LocalNetwork,
}

impl SyncNetwork {
    /// Display name for tooltips and accessibility labels.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Tailscale => "Tailscale",
            Self::NetBird => "NetBird",
            Self::WireGuard => "WireGuard",
            Self::ZeroTier => "ZeroTier",
            Self::Vpn => "VPN",
            Self::LocalNetwork => "Local network",
        }
    }
}

/// A reachable local address for device sync and its detected network.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LocalSyncAddress {
    pub ip: IpAddr,
    pub network: SyncNetwork,
}

impl LocalSyncAddress {
    /// Formats this address with `port` as `ip:port` (or `[ip]:port` for IPv6).
    #[must_use]
    pub fn endpoint(self, port: u16) -> String {
        SocketAddr::new(self.ip, port).to_string()
    }
}

/// Whether an interface name belongs to a local container or VM bridge that
/// other computers cannot reach directly.
#[must_use]
pub fn is_container_interface(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if lower.starts_with("vethernet") {
        return lower.contains("wsl")
            || lower.contains("docker")
            || lower.contains("default switch");
    }
    // Docker's default bridge names are `br-` plus 12 hex digits. A LAN
    // bridge can also start with `br-` (for example, `br-lan`).
    if lower
        .strip_prefix("br-")
        .is_some_and(|id| id.len() == 12 && id.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return true;
    }
    const PREFIXES: &[&str] = &[
        "docker", "podman", "veth", "virbr", "lxc", "lxdbr", "incusbr", "cni", "flannel", "cali",
        "cilium", "kube-", "vboxnet", "vmnet",
    ];
    PREFIXES.iter().any(|prefix| lower.starts_with(prefix))
}

/// Classifies a local IPv4 interface by its adapter name, point-to-point flag,
/// and address range. On macOS, where VPN tunnels share `utunN` names,
/// Tailscale and NetBird are refined by [`apply_mesh_identities`].
#[must_use]
pub fn classify_sync_interface(name: &str, ip: Ipv4Addr, is_p2p: bool) -> SyncNetwork {
    let lower = name.trim().to_ascii_lowercase();
    if lower.contains("tailscale") {
        return SyncNetwork::Tailscale;
    }
    if lower.contains("netbird") || is_indexed_prefix(&lower, "wt") {
        return SyncNetwork::NetBird;
    }
    if lower.contains("wireguard")
        || lower == "wg"
        || lower
            .strip_prefix("wg")
            .and_then(|rest| rest.as_bytes().first())
            .is_some_and(|b| b.is_ascii_digit() || matches!(b, b'-' | b'_'))
    {
        return SyncNetwork::WireGuard;
    }
    if lower.contains("zerotier")
        || lower
            .strip_prefix("zt")
            .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return SyncNetwork::ZeroTier;
    }
    if lower.contains("openvpn")
        || lower.contains("mullvad")
        || lower.contains("proton")
        || lower.contains("nordlynx")
        || lower.contains("nebula")
        || lower.contains("headscale")
        || lower.contains("vpn")
        || is_indexed_prefix(&lower, "tun")
        || is_indexed_prefix(&lower, "tap")
        || is_indexed_prefix(&lower, "utun")
        || is_indexed_prefix(&lower, "ppp")
        || lower.starts_with("ipsec")
        || is_p2p
        || is_cgnat_mesh_v4(ip)
    {
        return SyncNetwork::Vpn;
    }
    SyncNetwork::LocalNetwork
}

fn is_indexed_prefix(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

fn sort_sync_addresses(addresses: &mut Vec<LocalSyncAddress>) {
    addresses.sort_by_key(|entry| (entry.ip, entry.network));
    addresses.dedup_by_key(|entry| entry.ip);
    addresses.sort_by_key(|entry| {
        let ip_rank = match entry.ip {
            IpAddr::V4(v4) => (
                !is_cgnat_mesh_v4(v4),
                !v4.octets().starts_with(&[192, 168]),
                v4.octets()[0] != 10,
            ),
            IpAddr::V6(_) => (true, true, true),
        };
        (entry.network, ip_rank, entry.ip)
    });
}

pub(super) fn collect_sync_endpoints<'a>(
    interfaces: impl IntoIterator<Item = (&'a str, IpAddr, bool, bool)>,
) -> Vec<LocalSyncAddress> {
    let mut addresses: Vec<LocalSyncAddress> = interfaces
        .into_iter()
        .filter_map(|(name, ip, is_loopback, is_p2p)| match ip {
            IpAddr::V4(v4)
                if !is_loopback
                    && is_private_or_mesh_ip(IpAddr::V4(v4))
                    && !is_container_interface(name) =>
            {
                Some(LocalSyncAddress {
                    ip: IpAddr::V4(v4),
                    network: classify_sync_interface(name, v4, is_p2p),
                })
            }
            _ => None,
        })
        .collect();
    sort_sync_addresses(&mut addresses);
    addresses
}

/// Non-loopback local IPv4 addresses reachable over VPN or LAN, excluding
/// container/VM bridges, classified by detected network and sorted with VPNs
/// before RFC 1918 LAN addresses.
#[must_use]
pub fn local_sync_endpoints() -> Vec<LocalSyncAddress> {
    let interfaces = if_addrs::get_if_addrs().unwrap_or_default();
    collect_sync_endpoints(interfaces.iter().map(|interface| {
        (
            interface.name.as_str(),
            interface.ip(),
            interface.is_loopback(),
            interface.is_p2p(),
        )
    }))
}

/// Refines [`LocalSyncAddress`] entries using local IPs reported by
/// `tailscale status --json` and `netbird status --json`, then re-sorts them.
pub fn apply_mesh_identities(
    addresses: &mut Vec<LocalSyncAddress>,
    tailscale_ips: &[IpAddr],
    netbird_ips: &[IpAddr],
) {
    for entry in addresses.iter_mut() {
        if tailscale_ips.contains(&entry.ip) {
            entry.network = SyncNetwork::Tailscale;
        } else if netbird_ips.contains(&entry.ip) {
            entry.network = SyncNetwork::NetBird;
        }
    }
    sort_sync_addresses(addresses);
}

/// Non-loopback local IPv4 addresses reachable over Tailscale, NetBird, or LAN,
/// sorted with mesh addresses (`100.64.0.0/10`) first, then RFC 1918 LAN.
pub fn local_sync_addresses() -> Vec<IpAddr> {
    let mut addresses: Vec<Ipv4Addr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|interface| match interface.ip() {
            IpAddr::V4(ip) if !interface.is_loopback() && is_private_or_mesh_ip(IpAddr::V4(ip)) => {
                Some(ip)
            }
            _ => None,
        })
        .collect();
    addresses.sort_by_key(|ip| {
        (
            !is_cgnat_mesh_v4(*ip),
            !ip.octets().starts_with(&[192, 168]),
            ip.octets()[0] != 10,
            *ip,
        )
    });
    addresses.dedup();
    addresses.into_iter().map(IpAddr::V4).collect()
}

/// This computer's own addresses from `tailscale status --json`, keeping only
/// mesh and private addresses.
#[must_use]
pub fn tailscale_self_ips(json: &[u8]) -> Vec<IpAddr> {
    #[derive(Deserialize)]
    struct Status {
        #[serde(rename = "Self", default)]
        self_node: Option<SelfNode>,
    }
    #[derive(Deserialize)]
    struct SelfNode {
        #[serde(rename = "TailscaleIPs", default)]
        ips: Option<Vec<IpAddr>>,
    }
    let Ok(status) = serde_json::from_slice::<Status>(json) else {
        return Vec::new();
    };
    let mut found: Vec<IpAddr> = status
        .self_node
        .and_then(|node| node.ips)
        .unwrap_or_default()
        .into_iter()
        .filter(|ip| is_private_or_mesh_ip(*ip))
        .collect();
    found.sort();
    found.dedup();
    found
}

/// This computer's own address from `netbird status --json`, keeping only mesh
/// and private addresses.
#[must_use]
pub fn netbird_self_ips(json: &[u8]) -> Vec<IpAddr> {
    #[derive(Deserialize)]
    struct Status {
        #[serde(rename = "netbirdIp", default)]
        ip: Option<String>,
    }
    let Ok(status) = serde_json::from_slice::<Status>(json) else {
        return Vec::new();
    };
    status
        .ip
        .as_deref()
        .and_then(|raw| raw.split('/').next())
        .and_then(|raw| raw.parse::<IpAddr>().ok())
        .filter(|ip| is_private_or_mesh_ip(*ip))
        .into_iter()
        .collect()
}

/// Online peers in `tailscale status --json`, one address each (IPv4 first),
/// keeping only mesh and private addresses. Unknown or missing fields yield
/// no peers rather than an error: discovery is best-effort.
pub fn tailscale_peer_ips(json: &[u8]) -> Vec<IpAddr> {
    #[derive(Deserialize)]
    struct Status {
        #[serde(rename = "Peer", default)]
        peer: Option<HashMap<String, Peer>>,
    }
    #[derive(Deserialize)]
    struct Peer {
        #[serde(rename = "TailscaleIPs", default)]
        ips: Option<Vec<IpAddr>>,
        #[serde(rename = "Online", default)]
        online: bool,
    }
    let Ok(status) = serde_json::from_slice::<Status>(json) else {
        return Vec::new();
    };
    let mut found: Vec<IpAddr> = status
        .peer
        .unwrap_or_default()
        .into_values()
        .filter(|peer| peer.online)
        .filter_map(|peer| {
            let ips: Vec<IpAddr> = peer
                .ips
                .unwrap_or_default()
                .into_iter()
                .filter(|ip| is_private_or_mesh_ip(*ip))
                .collect();
            ips.iter().find(|ip| ip.is_ipv4()).or(ips.first()).copied()
        })
        .collect();
    found.sort();
    found
}

/// Peers in `netbird status --json` with mesh or private addresses. Every
/// listed peer is kept: with lazy connections a reachable peer reads `Idle`.
pub fn netbird_peer_ips(json: &[u8]) -> Vec<IpAddr> {
    #[derive(Deserialize)]
    struct Status {
        #[serde(default)]
        peers: Option<Peers>,
    }
    #[derive(Deserialize)]
    struct Peers {
        #[serde(default)]
        details: Option<Vec<Peer>>,
    }
    #[derive(Deserialize)]
    struct Peer {
        #[serde(rename = "netbirdIp", default)]
        ip: String,
    }
    let Ok(status) = serde_json::from_slice::<Status>(json) else {
        return Vec::new();
    };
    let mut found: Vec<IpAddr> = status
        .peers
        .and_then(|peers| peers.details)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|peer| peer.ip.split('/').next()?.parse().ok())
        .filter(|ip| is_private_or_mesh_ip(*ip))
        .collect();
    found.sort();
    found
}
