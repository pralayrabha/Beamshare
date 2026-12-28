use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::{Deserialize, Serialize};
use tokio::net::UdpSocket;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::notification_manager::{BeamshareEvent, NotificationManager};

pub const MDNS_SERVICE_TYPE: &str = "_beamshare._tcp.local.";
const UDP_MAGIC: &str = "beamshare-v1";
const PEER_TTL: Duration = Duration::from_secs(18);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredDevice {
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub ip: String,
    pub port: u16,
    /// Short or full SHA-256 TLS certificate fingerprint from discovery TXT/beacon.
    pub cert_fingerprint: Option<String>,
    /// `"mdns"`, `"udp"`, or `"manual"`.
    pub discovered_via: String,
    #[serde(skip)]
    pub last_seen: Option<Instant>,
}

/// Status of optional Bluetooth Low Energy (BLE) discovery integration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BleDiscoveryStatus {
    pub supported: bool,
    pub active: bool,
    pub note: String,
}

pub fn ble_discovery_status() -> BleDiscoveryStatus {
    BleDiscoveryStatus {
        supported: cfg!(target_os = "android"),
        active: false,
        note: "BLE proximity advertising/scanning requires OS Bluetooth runtime permissions; Wi-Fi mDNS/DNS-SD and local subnet discovery are active.".to_string(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UdpBeacon {
    magic: String,
    device_id: String,
    device_name: String,
    platform: String,
    port: u16,
    cert_fingerprint: String,
    visible: bool,
}

#[derive(Debug, Clone)]
pub struct LocalInterface {
    pub name: String,
    pub ip: Ipv4Addr,
    pub broadcast: Option<Ipv4Addr>,
}

pub fn detect_local_ipv4_interfaces() -> Vec<LocalInterface> {
    let Ok(addrs) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for iface in addrs {
        if iface.is_loopback() {
            continue;
        }
        let lower = iface.name.to_ascii_lowercase();
        if [
            "docker", "br-", "veth", "virbr", "vmnet", "vboxnet", "tun", "tap", "wsl", "rmnet",
            "ccmni", "pdp", "ppp", "dummy",
        ]
        .iter()
        .any(|p| lower.contains(p))
        {
            continue;
        }
        if let if_addrs::IfAddr::V4(v4) = iface.addr {
            if v4.ip.is_unspecified() || v4.ip.is_link_local() || v4.ip.is_multicast() {
                continue;
            }
            let mask_u = u32::from(v4.netmask);
            let bcast = v4.broadcast.or_else(|| {
                if mask_u == 0 || mask_u == u32::MAX {
                    None
                } else {
                    Some(Ipv4Addr::from(u32::from(v4.ip) | !mask_u))
                }
            });
            out.push(LocalInterface {
                name: iface.name,
                ip: v4.ip,
                broadcast: bcast,
            });
        }
    }
    out
}

/// Manages mDNS / DNS-SD (`_beamshare._tcp.local.`) advertising/browsing plus
/// UDP broadcast fallback for offline mobile hotspots that drop multicast.
pub struct DeviceDiscovery {
    device_id: String,
    device_name: RwLock<String>,
    platform: String,
    cert_fingerprint: String,
    transfer_port: RwLock<u16>,
    discovery_port: u16,
    enable_mdns: bool,
    enable_udp: bool,
    visible: RwLock<bool>,
    peers: RwLock<HashMap<String, DiscoveredDevice>>,
    mdns_daemon: RwLock<Option<ServiceDaemon>>,
    mdns_fullname: RwLock<Option<String>>,
    notifier: NotificationManager,
}

impl DeviceDiscovery {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        device_id: String,
        device_name: String,
        platform: String,
        cert_fingerprint: String,
        transfer_port: u16,
        discovery_port: u16,
        enable_mdns: bool,
        enable_udp: bool,
        notifier: NotificationManager,
    ) -> Self {
        Self {
            device_id,
            device_name: RwLock::new(device_name),
            platform,
            cert_fingerprint,
            transfer_port: RwLock::new(transfer_port),
            discovery_port,
            enable_mdns,
            enable_udp,
            visible: RwLock::new(false),
            peers: RwLock::new(HashMap::new()),
            mdns_daemon: RwLock::new(None),
            mdns_fullname: RwLock::new(None),
            notifier,
        }
    }

    pub async fn set_transfer_port(&self, port: u16) {
        *self.transfer_port.write().await = port;
    }

    pub async fn set_device_name(&self, name: String) {
        *self.device_name.write().await = name;
        if *self.visible.read().await {
            self.register_mdns().await;
        }
    }

    pub async fn set_visibility(&self, enabled: bool) {
        *self.visible.write().await = enabled;
        if enabled {
            self.register_mdns().await;
        } else {
            self.unregister_mdns().await;
        }
    }

    pub async fn is_visible(&self) -> bool {
        *self.visible.read().await
    }

    pub async fn add_manual_device(&self, ip: String, port: u16, name: Option<String>) -> DiscoveredDevice {
        let dev = DiscoveredDevice {
            device_id: format!("manual-{}:{}", ip, port),
            device_name: name.unwrap_or_else(|| format!("Device ({})", ip)),
            platform: "unknown".to_string(),
            ip: ip.clone(),
            port,
            cert_fingerprint: None,
            discovered_via: "manual".to_string(),
            last_seen: Some(Instant::now()),
        };
        self.peers.write().await.insert(dev.device_id.clone(), dev.clone());
        self.emit_peers().await;
        dev
    }

    pub async fn list_devices(&self) -> Vec<DiscoveredDevice> {
        let mut peers = self.peers.write().await;
        let now = Instant::now();
        peers.retain(|_, p| {
            p.discovered_via == "manual"
                || p.last_seen
                    .map(|seen| now.duration_since(seen) < PEER_TTL)
                    .unwrap_or(false)
        });
        let mut list: Vec<DiscoveredDevice> = peers.values().cloned().collect();
        list.sort_by(|a, b| a.device_name.cmp(&b.device_name));
        list
    }

    async fn emit_peers(&self) {
        let list = self.list_devices().await;
        self.notifier
            .emit(BeamshareEvent::DevicesUpdated { devices: list });
    }

    /// Start mDNS browsing and optional UDP hotspot discovery loop.
    pub async fn start(self: Arc<Self>, cancel: CancellationToken) {
        if self.enable_mdns {
            match ServiceDaemon::new() {
                Ok(daemon) => {
                    if let Ok(receiver) = daemon.browse(MDNS_SERVICE_TYPE) {
                        let me = self.clone();
                        let mdns_cancel = cancel.clone();
                        tokio::spawn(async move {
                            loop {
                                if mdns_cancel.is_cancelled() {
                                    break;
                                }
                                let ev = tokio::task::spawn_blocking({
                                    let r = receiver.clone();
                                    move || r.recv_timeout(Duration::from_millis(400))
                                })
                                .await;
                                match ev {
                                    Ok(Ok(ServiceEvent::ServiceResolved(info))) => {
                                        me.handle_mdns_resolved(info).await;
                                    }
                                    Ok(Ok(ServiceEvent::ServiceRemoved(_, fullname))) => {
                                        me.handle_mdns_removed(&fullname).await;
                                    }
                                    _ => {}
                                }
                            }
                        });
                    }
                    *self.mdns_daemon.write().await = Some(daemon);
                    if *self.visible.read().await {
                        self.register_mdns().await;
                    }
                    info!("mDNS/DNS-SD discovery active for {}", MDNS_SERVICE_TYPE);
                }
                Err(e) => {
                    warn!("mDNS daemon unavailable (using UDP fallback): {e}");
                }
            }
        }

        if self.enable_udp {
            let me = self.clone();
            tokio::spawn(async move {
                me.run_udp_loop(cancel).await;
            });
        }
    }

    async fn register_mdns(&self) {
        let Some(daemon) = self.mdns_daemon.read().await.clone() else {
            return;
        };
        self.unregister_mdns().await;

        let name = self.device_name.read().await.clone();
        let port = *self.transfer_port.read().await;
        let instance_name = format!(
            "{}-{}",
            name.chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == ' ')
                .collect::<String>()
                .trim()
                .replace(' ', "-"),
            &self.device_id[..self.device_id.len().min(4)]
        );
        let host_label = format!("beamshare-{}.local.", &self.device_id[..self.device_id.len().min(8)]);
        let ip = detect_local_ipv4_interfaces()
            .first()
            .map(|i| i.ip.to_string())
            .unwrap_or_else(|| "127.0.0.1".to_string());
        let short_fp: String = self.cert_fingerprint.chars().take(16).collect();
        let mut props = HashMap::new();
        props.insert("id".to_string(), self.device_id.clone());
        props.insert("name".to_string(), name);
        props.insert("platform".to_string(), self.platform.clone());
        props.insert("fp".to_string(), short_fp);
        props.insert("v".to_string(), "1".to_string());

        if let Ok(info) = ServiceInfo::new(
            MDNS_SERVICE_TYPE,
            &instance_name,
            &host_label,
            &ip,
            port,
            props,
        ) {
            let fullname = info.get_fullname().to_string();
            if let Err(e) = daemon.register(info) {
                warn!("mDNS register failed: {e}");
            } else {
                *self.mdns_fullname.write().await = Some(fullname);
                debug!("Registered mDNS service {}", instance_name);
            }
        }
    }

    async fn unregister_mdns(&self) {
        let fullname = self.mdns_fullname.write().await.take();
        if let (Some(daemon), Some(name)) = (self.mdns_daemon.read().await.clone(), fullname) {
            let _ = daemon.unregister(&name);
        }
    }

    async fn handle_mdns_resolved(&self, info: ServiceInfo) {
        let props = info.get_properties();
        let id = props.get_property_val_str("id").unwrap_or("").to_string();
        if id.is_empty() || id == self.device_id {
            return;
        }
        let name = props
            .get_property_val_str("name")
            .unwrap_or("Beamshare Device")
            .to_string();
        let platform = props
            .get_property_val_str("platform")
            .unwrap_or("unknown")
            .to_string();
        let fp = props
            .get_property_val_str("fp")
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let Some(ip) = info
            .get_addresses_v4()
            .into_iter()
            .next()
            .map(|a| a.to_string())
        else {
            return;
        };
        let port = info.get_port();
        let dev = DiscoveredDevice {
            device_id: id.clone(),
            device_name: name,
            platform,
            ip,
            port,
            cert_fingerprint: fp,
            discovered_via: "mdns".to_string(),
            last_seen: Some(Instant::now()),
        };
        self.peers.write().await.insert(id, dev);
        self.emit_peers().await;
    }

    async fn handle_mdns_removed(&self, fullname: &str) {
        let _ = fullname;
        self.emit_peers().await;
    }

    async fn run_udp_loop(self: Arc<Self>, cancel: CancellationToken) {
        let socket = match UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, self.discovery_port)).await {
            Ok(s) => {
                let _ = s.set_broadcast(true);
                s
            }
            Err(_) => match UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).await {
                Ok(s) => {
                    let _ = s.set_broadcast(true);
                    s
                }
                Err(_) => return,
            },
        };

        let mut tick = tokio::time::interval(Duration::from_secs(2));
        let mut buf = [0u8; 2048];
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = tick.tick() => {
                    if *self.visible.read().await {
                        let beacon = UdpBeacon {
                            magic: UDP_MAGIC.to_string(),
                            device_id: self.device_id.clone(),
                            device_name: self.device_name.read().await.clone(),
                            platform: self.platform.clone(),
                            port: *self.transfer_port.read().await,
                            cert_fingerprint: self.cert_fingerprint.chars().take(16).collect(),
                            visible: true,
                        };
                        if let Ok(bytes) = serde_json::to_vec(&beacon) {
                            let _ = socket.send_to(&bytes, SocketAddrV4::new(Ipv4Addr::BROADCAST, self.discovery_port)).await;
                            for iface in detect_local_ipv4_interfaces() {
                                if let Some(bc) = iface.broadcast {
                                    let _ = socket.send_to(&bytes, SocketAddrV4::new(bc, self.discovery_port)).await;
                                }
                            }
                        }
                    }
                    // Prune expired peers periodically.
                    self.emit_peers().await;
                }
                recv = socket.recv_from(&mut buf) => {
                    if let Ok((len, from)) = recv {
                        if let Ok(b) = serde_json::from_slice::<UdpBeacon>(&buf[..len]) {
                            if b.magic == UDP_MAGIC && b.device_id != self.device_id {
                                if b.visible {
                                    let dev = DiscoveredDevice {
                                        device_id: b.device_id.clone(),
                                        device_name: b.device_name,
                                        platform: b.platform,
                                        ip: from.ip().to_string(),
                                        port: b.port,
                                        cert_fingerprint: if b.cert_fingerprint.is_empty() {
                                            None
                                        } else {
                                            Some(b.cert_fingerprint)
                                        },
                                        discovered_via: "udp".to_string(),
                                        last_seen: Some(Instant::now()),
                                    };
                                    self.peers.write().await.insert(b.device_id, dev);
                                } else {
                                    self.peers.write().await.remove(&b.device_id);
                                }
                                self.emit_peers().await;
                            }
                        }
                    }
                }
            }
        }
    }

    /// Graceful shutdown: unregister mDNS service cleanly.
    pub async fn shutdown(&self) {
        self.unregister_mdns().await;
        if let Some(daemon) = self.mdns_daemon.write().await.take() {
            let _ = daemon.shutdown();
        }
    }
}
