use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use if_addrs::{get_if_addrs, IfAddr};
use mdns_sd::{ServiceDaemon, ServiceInfo};
use serde::{Deserialize, Serialize};
use shared::{DISCOVERY_UDP_PORT, SERVICE_TYPE};
use socket2::{Domain, Protocol, Socket, Type};
use tracing::{info, warn};

const IGNORED_IFACE_SUBSTRS: &[&str] = &[
    "rmnet",
    "ccmni",
    "pdp",
    "ppp",
    "tun",
    "tap",
    "dummy",
    "veth",
    "docker",
    "br-",
    "virbr",
    "vethernet",
    "vmware",
    "virtualbox",
    "vbox",
    "tailscale",
    "zerotier",
    "wg",
    "bluetooth",
    "wsl",
];

fn is_ignored_iface(name_lower: &str) -> bool {
    IGNORED_IFACE_SUBSTRS.iter().any(|p| name_lower.contains(p))
}

fn is_ap_iface(name_lower: &str) -> bool {
    name_lower.starts_with("ap")
        || name_lower.starts_with("p2p")
        || name_lower.starts_with("swlan")
        || name_lower.starts_with("softap")
        || name_lower.starts_with("local area connection*")
}

fn is_direct_ap_ipv4(ip: Ipv4Addr) -> bool {
    matches!(
        ip.octets(),
        [192, 168, 137, 1] | [192, 168, 49, 1] | [192, 168, 43, 1]
    )
}

fn is_preferred_iface(name_lower: &str) -> bool {
    name_lower.starts_with("wlan")
        || name_lower.starts_with("wi-fi")
        || name_lower.starts_with("wifi")
        || name_lower.starts_with("wireless")
        || name_lower.starts_with("eth")
}

/// Returns true if an IPv4 address belongs to a local Wi-Fi Direct / mobile hotspot AP gateway.
pub fn detect_ap_ipv4() -> Option<Ipv4Addr> {
    let Ok(addrs) = get_if_addrs() else {
        return None;
    };
    let mut iface_match = None;
    for iface in addrs {
        if iface.is_loopback() {
            continue;
        }
        if let IfAddr::V4(v4) = iface.addr {
            let ip = v4.ip;
            if ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() || ip.is_multicast() {
                continue;
            }
            let name = iface.name.to_ascii_lowercase();
            if is_ignored_iface(&name) {
                continue;
            }
            if is_direct_ap_ipv4(ip) {
                return Some(ip);
            }
            if iface_match.is_none()
                && (is_ap_iface(&name) && matches!(ip.octets(), [192, 168, 137, _] | [192, 168, 49, _] | [192, 168, 43, _]))
            {
                iface_match = Some(ip);
            }
        }
    }
    iface_match
}

/// Returns all usable non-loopback IPv4 addresses (AP/Wi-Fi Direct first, then Wi-Fi/LAN).
pub fn detect_local_ipv4_addrs() -> Vec<Ipv4Addr> {
    let Ok(addrs) = get_if_addrs() else {
        return Vec::new();
    };
    let mut ap_tier = Vec::new();
    let mut preferred = Vec::new();
    let mut fallback = Vec::new();
    for iface in addrs {
        if iface.is_loopback() {
            continue;
        }
        if let IfAddr::V4(v4) = iface.addr {
            let ip = v4.ip;
            if ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() || ip.is_multicast() {
                continue;
            }
            let name = iface.name.to_ascii_lowercase();
            if is_ignored_iface(&name) {
                continue;
            }
            if is_direct_ap_ipv4(ip) || is_ap_iface(&name) {
                if !ap_tier.contains(&ip) {
                    ap_tier.push(ip);
                }
            } else if is_preferred_iface(&name) {
                if !preferred.contains(&ip) {
                    preferred.push(ip);
                }
            } else if !fallback.contains(&ip) {
                fallback.push(ip);
            }
        }
    }
    ap_tier.extend(preferred);
    ap_tier.extend(fallback);
    ap_tier
}

/// Returns directed broadcast IPv4 addresses for active LAN / hotspot interfaces plus `255.255.255.255`.
pub fn detect_broadcast_addrs() -> Vec<Ipv4Addr> {
    let mut out = vec![Ipv4Addr::BROADCAST];
    let Ok(addrs) = get_if_addrs() else {
        return out;
    };
    for iface in addrs {
        if iface.is_loopback() {
            continue;
        }
        if let IfAddr::V4(v4) = iface.addr {
            let ip = v4.ip;
            if ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() || ip.is_multicast() {
                continue;
            }
            let name = iface.name.to_ascii_lowercase();
            if is_ignored_iface(&name) {
                continue;
            }
            let ip_u32 = u32::from(ip);
            let mask_u32 = u32::from(v4.netmask);
            if mask_u32 != 0 && mask_u32 != u32::MAX {
                let bcast = Ipv4Addr::from(ip_u32 | !mask_u32);
                if !out.contains(&bcast) {
                    out.push(bcast);
                }
            }
        }
    }
    out
}

/// Picks the preferred non-loopback IPv4 address (prioritizing Wi-Fi Direct / hotspot AP, then Wi-Fi / LAN).
pub fn detect_local_ipv4() -> Option<Ipv4Addr> {
    detect_local_ipv4_addrs().into_iter().next()
}

/// Returns the OS platform string advertised in mDNS TXT records and UDP beacons.
pub fn current_platform() -> &'static str {
    #[cfg(target_os = "android")]
    {
        "android"
    }
    #[cfg(target_os = "windows")]
    {
        "windows"
    }
    #[cfg(target_os = "linux")]
    {
        "linux"
    }
    #[cfg(target_os = "macos")]
    {
        "macos"
    }
    #[cfg(not(any(
        target_os = "android",
        target_os = "windows",
        target_os = "linux",
        target_os = "macos"
    )))]
    {
        std::env::consts::OS
    }
}

fn clean_instance_name(device_name: &str) -> String {
    let safe_instance: String = device_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == ' ')
        .collect();
    let fallback_name = match current_platform() {
        "windows" => "Windows-PC",
        "linux" => "Linux-PC",
        "macos" => "Mac-PC",
        _ => "Android-Phone",
    };
    if safe_instance.trim().is_empty() {
        fallback_name.to_string()
    } else {
        safe_instance.trim().to_string()
    }
}

/// Broadcasts `_xshare._tcp.local.` via mDNS/DNS-SD so clients discover this device automatically.
pub fn register_mdns(device_name: &str, port: u16) -> Option<ServiceDaemon> {
    register_mdns_with_tls(device_name, port, "")
}

/// Broadcasts `_xshare._tcp.local.` with optional public TLS certificate fingerprint (zero secrets).
pub fn register_mdns_with_tls(device_name: &str, port: u16, tls_fp: &str) -> Option<ServiceDaemon> {
    let daemon = match ServiceDaemon::new() {
        Ok(d) => d,
        Err(e) => {
            warn!("Failed to start mDNS daemon: {e}");
            return None;
        }
    };

    let instance_name = clean_instance_name(device_name);

    let host_label: String = instance_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let host_label = host_label.trim_matches('-');
    let host_label = if host_label.is_empty() { "xshare-device" } else { host_label };
    let host_name = format!("{host_label}.local.");

    let ips = detect_local_ipv4_addrs();
    let ip_str = ips
        .iter()
        .map(|ip| ip.to_string())
        .collect::<Vec<_>>()
        .join(",");

    let port_str = port.to_string();
    let platform = current_platform();
    let tls_flag = if tls_fp.is_empty() { "0" } else { "1" };
    let tls_fp_short: String = tls_fp.chars().take(32).collect();
    let props = [
        ("device", instance_name.as_str()),
        ("platform", platform),
        ("port", port_str.as_str()),
        ("v", "2"),
        ("tls", tls_flag),
        ("tls_fp", tls_fp_short.as_str()),
    ];

    match ServiceInfo::new(
        SERVICE_TYPE,
        &instance_name,
        &host_name,
        ip_str.as_str(),
        port,
        &props[..],
    ) {
        Ok(mut info) => {
            if ips.is_empty() {
                info = info.enable_addr_auto();
            }
            if let Err(e) = daemon.register(info) {
                warn!("Failed to register mDNS service {SERVICE_TYPE}: {e}");
            } else {
                info!("mDNS advertising {instance_name}.{SERVICE_TYPE} ({ip_str}:{port}, {platform}, tls={tls_flag})");
            }
        }
        Err(e) => {
            warn!("Failed to build mDNS ServiceInfo: {e}");
        }
    }

    Some(daemon)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UdpDiscoveryPacket {
    pub app: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub ip: String,
    #[serde(default)]
    pub tls: bool,
    #[serde(default)]
    pub tls_fp: String,
}

/// Binds a reusable UDP broadcast socket on `DISCOVERY_UDP_PORT` (falling back to ephemeral port if busy).
pub fn bind_discovery_udp_socket(prefer_fixed_port: bool) -> std::io::Result<(UdpSocket, bool)> {
    if prefer_fixed_port {
        if let Ok(sock) = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)) {
            let _ = sock.set_reuse_address(true);
            #[cfg(all(unix, not(any(target_os = "solaris", target_os = "illumos"))))]
            let _ = sock.set_reuse_port(true);
            let _ = sock.set_broadcast(true);
            let _ = sock.set_read_timeout(Some(Duration::from_millis(300)));
            let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, DISCOVERY_UDP_PORT));
            if sock.bind(&addr.into()).is_ok() {
                return Ok((sock.into(), true));
            }
        }
    }
    let sock = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))?;
    let _ = sock.set_broadcast(true);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(300)));
    Ok((sock, false))
}

/// UDP broadcast beacon + probe responder running alongside mDNS so discovery works
/// even on mobile hotspots or Windows Public Wi-Fi where multicast DNS packets are blocked.
pub struct DiscoveryBeacon {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl DiscoveryBeacon {
    pub fn start(device_name: &str, port: u16) -> Option<Self> {
        Self::start_with_tls(device_name, port, "")
    }

    pub fn start_with_tls(device_name: &str, port: u16, tls_fp: &str) -> Option<Self> {
        let (socket, bound_fixed) = match bind_discovery_udp_socket(true) {
            Ok(s) => s,
            Err(e) => {
                warn!("Failed to start UDP discovery beacon: {e}");
                return None;
            }
        };
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let name = clean_instance_name(device_name);
        let platform = current_platform().to_string();
        let tls_flag = !tls_fp.is_empty();
        let tls_fp_short: String = tls_fp.chars().take(32).collect();

        let thread = thread::Builder::new()
            .name("xshare-udp-beacon".into())
            .spawn(move || {
                let mut buf = [0u8; 1024];
                let mut last_bcast = Instant::now() - Duration::from_secs(10);
                let build_payload = || {
                    let ip = detect_local_ipv4()
                        .map(|i| i.to_string())
                        .unwrap_or_default();
                    let pkt = UdpDiscoveryPacket {
                        app: "xshare".into(),
                        kind: "beacon".into(),
                        name: name.clone(),
                        platform: platform.clone(),
                        port,
                        ip,
                        tls: tls_flag,
                        tls_fp: tls_fp_short.clone(),
                    };
                    serde_json::to_vec(&pkt).ok()
                };

                while !stop_flag.load(Ordering::Relaxed) {
                    if last_bcast.elapsed() >= Duration::from_millis(1500) {
                        if let Some(payload) = build_payload() {
                            for bcast in detect_broadcast_addrs() {
                                let dest = SocketAddr::V4(SocketAddrV4::new(bcast, DISCOVERY_UDP_PORT));
                                let _ = socket.send_to(&payload, dest);
                            }
                        }
                        last_bcast = Instant::now();
                    }

                    if bound_fixed {
                        match socket.recv_from(&mut buf) {
                            Ok((n, src)) if n > 0 => {
                                if let Ok(pkt) = serde_json::from_slice::<UdpDiscoveryPacket>(&buf[..n]) {
                                    if pkt.app == "xshare" && pkt.kind == "probe" {
                                        if let Some(payload) = build_payload() {
                                            let _ = socket.send_to(&payload, src);
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    } else {
                        thread::sleep(Duration::from_millis(250));
                    }
                }
            })
            .ok()?;

        info!("UDP discovery beacon active on port {DISCOVERY_UDP_PORT} (fixed={bound_fixed})");
        Some(Self {
            stop,
            thread: Some(thread),
        })
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for DiscoveryBeacon {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
