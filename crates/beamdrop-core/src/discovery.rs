use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::{broadcast, RwLock};

use crate::config::{detect_network_interfaces, platform_label, DEFAULT_HTTP_PORT};
use crate::transfer::{TransferEvent, TransferManager};
use crate::BeamDropError;

const DISCOVERY_MAGIC: &str = "beamdrop-v1";
const PEER_TTL: Duration = Duration::from_secs(18);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BeaconPacket {
    pub magic: String,
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub http_port: u16,
    pub peer_port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerInfo {
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub ip: String,
    pub http_port: u16,
    pub peer_port: u16,
    pub discovered_via: String,
    #[serde(skip)]
    pub last_seen: Option<Instant>,
}

/// Discovers nearby BeamDrop devices via UDP broadcast AND hotspot gateway probing.
pub struct DiscoveryService {
    device_id: String,
    device_name: String,
    ports: RwLock<(u16, u16)>,
    discovery_port: u16,
    peers: RwLock<HashMap<String, PeerInfo>>,
}

impl DiscoveryService {
    pub fn new(
        device_id: String,
        device_name: String,
        http_port: u16,
        peer_port: u16,
        discovery_port: u16,
    ) -> Self {
        Self {
            device_id,
            device_name,
            ports: RwLock::new((http_port, peer_port)),
            discovery_port,
            peers: RwLock::new(HashMap::new()),
        }
    }

    pub async fn update_ports(&self, http_port: u16, peer_port: u16) {
        *self.ports.write().await = (http_port, peer_port);
    }

    pub async fn update_device_name(&self, name: String) {
        // Store updated name inside beacon dynamically is not mutated here; leave simple.
        let _ = name;
    }

    pub async fn list_peers(&self) -> Vec<PeerInfo> {
        let mut peers = self.peers.write().await;
        let now = Instant::now();
        peers.retain(|_, p| {
            p.discovered_via == "manual"
                || p.last_seen
                    .map(|seen| now.duration_since(seen) < PEER_TTL)
                    .unwrap_or(false)
        });
        let mut out: Vec<PeerInfo> = peers.values().cloned().collect();
        out.sort_by(|a, b| a.device_name.cmp(&b.device_name));
        out
    }

    /// Manually probe an IP (e.g. `192.168.43.1` or `192.168.43.1:45891`) via lightweight HTTP/1.1 GET /api/info.
    pub async fn probe_manual(&self, target: &str) -> Result<PeerInfo, BeamDropError> {
        let trimmed = target
            .trim()
            .trim_start_matches("http://")
            .trim_start_matches("https://")
            .split('/')
            .next()
            .unwrap_or("")
            .trim();
        if trimmed.is_empty() {
            return Err(BeamDropError::BadRequest("enter an IP address such as 192.168.43.1".into()));
        }

        let (ip_str, port) = if let Some((host, p)) = trimmed.rsplit_once(':') {
            let port = p
                .parse::<u16>()
                .map_err(|_| BeamDropError::BadRequest("invalid port number".into()))?;
            (host.trim_matches(['[', ']']).to_string(), port)
        } else {
            (trimmed.to_string(), DEFAULT_HTTP_PORT)
        };

        let mut peer = probe_http_peer(&ip_str, port, "manual").await?;
        if peer.device_id == self.device_id {
            return Err(BeamDropError::BadRequest("that address points to this device".into()));
        }
        peer.last_seen = Some(Instant::now());
        self.peers
            .write()
            .await
            .insert(peer.device_id.clone(), peer.clone());
        Ok(peer)
    }

    pub async fn run(
        self: Arc<Self>,
        transfers: Arc<TransferManager>,
        shutdown_rx: &mut broadcast::Receiver<()>,
    ) {
        let bind_addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, self.discovery_port);
        let socket = match UdpSocket::bind(bind_addr).await {
            Ok(s) => {
                let _ = s.set_broadcast(true);
                Some(s)
            }
            Err(_) => {
                // Port already in use on this machine (e.g. another instance); fall back to ephemeral send socket.
                match UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).await {
                    Ok(s) => {
                        let _ = s.set_broadcast(true);
                        Some(s)
                    }
                    Err(_) => None,
                }
            }
        };

        let mut tick = tokio::time::interval(Duration::from_millis(2500));
        let mut gateway_tick = 0u64;
        let mut buf = [0u8; 2048];

        loop {
            if let Some(ref sock) = socket {
                tokio::select! {
                    _ = shutdown_rx.recv() => break,
                    _ = tick.tick() => {
                        self.send_beacons(sock).await;
                        gateway_tick += 1;
                        if gateway_tick % 2 == 1 {
                            self.probe_hotspot_gateways(&transfers).await;
                        }
                    }
                    recv = sock.recv_from(&mut buf) => {
                        if let Ok((len, from)) = recv {
                            if let Ok(pkt) = serde_json::from_slice::<BeaconPacket>(&buf[..len]) {
                                if pkt.magic == DISCOVERY_MAGIC && pkt.device_id != self.device_id {
                                    let peer = PeerInfo {
                                        device_id: pkt.device_id.clone(),
                                        device_name: pkt.device_name,
                                        platform: pkt.platform,
                                        ip: from.ip().to_string(),
                                        http_port: pkt.http_port,
                                        peer_port: pkt.peer_port,
                                        discovered_via: "udp-broadcast".to_string(),
                                        last_seen: Some(Instant::now()),
                                    };
                                    let mut peers = self.peers.write().await;
                                    let changed = !peers.contains_key(&peer.device_id);
                                    peers.insert(peer.device_id.clone(), peer);
                                    drop(peers);
                                    if changed {
                                        transfers.emit(TransferEvent::PeersUpdated);
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                tokio::select! {
                    _ = shutdown_rx.recv() => break,
                    _ = tick.tick() => {
                        self.probe_hotspot_gateways(&transfers).await;
                    }
                }
            }
        }
    }

    async fn send_beacons(&self, sock: &UdpSocket) {
        let (http_port, peer_port) = *self.ports.read().await;
        let pkt = BeaconPacket {
            magic: DISCOVERY_MAGIC.to_string(),
            device_id: self.device_id.clone(),
            device_name: self.device_name.clone(),
            platform: platform_label(),
            http_port,
            peer_port,
        };
        let Ok(bytes) = serde_json::to_vec(&pkt) else {
            return;
        };

        // Always send global broadcast + per-interface subnet broadcast.
        let _ = sock
            .send_to(&bytes, SocketAddrV4::new(Ipv4Addr::BROADCAST, self.discovery_port))
            .await;
        for iface in detect_network_interfaces() {
            if let Some(bcast) = iface.broadcast {
                if let Ok(addr) = bcast.parse::<Ipv4Addr>() {
                    let _ = sock
                        .send_to(&bytes, SocketAddrV4::new(addr, self.discovery_port))
                        .await;
                }
            }
        }
    }

    async fn probe_hotspot_gateways(&self, transfers: &TransferManager) {
        let (http_port, _) = *self.ports.read().await;
        let mut candidates = Vec::new();
        for iface in detect_network_interfaces() {
            if let Some(gw) = iface.gateway_candidate {
                candidates.push(gw);
            }
        }
        candidates.dedup();

        let probe_port = if http_port == 0 {
            DEFAULT_HTTP_PORT
        } else {
            http_port
        };

        for gw in candidates {
            if let Ok(mut peer) = probe_http_peer(&gw, probe_port, "hotspot-gateway").await {
                if peer.device_id == self.device_id {
                    continue;
                }
                peer.last_seen = Some(Instant::now());
                let mut peers = self.peers.write().await;
                let changed = !peers.contains_key(&peer.device_id);
                peers.insert(peer.device_id.clone(), peer);
                drop(peers);
                if changed {
                    transfers.emit(TransferEvent::PeersUpdated);
                }
            }
        }
    }
}

/// One-shot discovery scan for CLI `beamdrop discover`.
pub async fn discover_once(timeout: Duration) -> Vec<PeerInfo> {
    let mut found: HashMap<String, PeerInfo> = HashMap::new();

    // 1. Check hotspot gateway candidates immediately (works even when UDP broadcast is blocked).
    for iface in detect_network_interfaces() {
        if let Some(gw) = iface.gateway_candidate {
            if let Ok(peer) = probe_http_peer(&gw, DEFAULT_HTTP_PORT, "hotspot-gateway").await {
                found.insert(peer.device_id.clone(), peer);
            }
        }
    }

    // 2. Listen briefly for UDP beacons.
    if let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).await {
        let _ = sock.set_broadcast(true);
        let deadline = tokio::time::Instant::now() + timeout;
        let mut buf = [0u8; 2048];
        if let Ok(listen) = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, crate::config::DEFAULT_DISCOVERY_PORT)).await {
            while tokio::time::Instant::now() < deadline {
                let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
                match tokio::time::timeout(rem, listen.recv_from(&mut buf)).await {
                    Ok(Ok((len, from))) => {
                        if let Ok(pkt) = serde_json::from_slice::<BeaconPacket>(&buf[..len]) {
                            if pkt.magic == DISCOVERY_MAGIC {
                                found.entry(pkt.device_id.clone()).or_insert(PeerInfo {
                                    device_id: pkt.device_id,
                                    device_name: pkt.device_name,
                                    platform: pkt.platform,
                                    ip: from.ip().to_string(),
                                    http_port: pkt.http_port,
                                    peer_port: pkt.peer_port,
                                    discovered_via: "udp-broadcast".to_string(),
                                    last_seen: Some(Instant::now()),
                                });
                            }
                        }
                    }
                    _ => break,
                }
            }
        }
        let _ = sock;
    }

    let mut out: Vec<PeerInfo> = found.into_values().collect();
    out.sort_by(|a, b| a.device_name.cmp(&b.device_name));
    out
}

#[derive(Debug, Deserialize)]
struct RemoteInfoResponse {
    device_id: String,
    device_name: String,
    platform: String,
    http_port: u16,
    peer_port: u16,
}

/// Minimal zero-dependency HTTP/1.1 GET /api/info probe (avoids pulling in reqwest/OpenSSL).
pub async fn probe_http_peer(ip: &str, port: u16, via: &str) -> Result<PeerInfo, BeamDropError> {
    let addr: SocketAddr = format!("{}:{}", ip, port)
        .parse()
        .map_err(|_| BeamDropError::BadRequest(format!("invalid address {}:{}", ip, port)))?;
    let mut stream = tokio::time::timeout(Duration::from_millis(900), TcpStream::connect(addr))
        .await
        .map_err(|_| BeamDropError::Io("connection timed out".into()))?
        .map_err(|e| BeamDropError::Io(e.to_string()))?;

    let req = format!(
        "GET /api/info HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\n\r\n",
        ip, port
    );
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| BeamDropError::Io(e.to_string()))?;

    let mut resp = Vec::with_capacity(2048);
    let _ = tokio::time::timeout(Duration::from_millis(1200), stream.read_to_end(&mut resp)).await;
    let text = String::from_utf8_lossy(&resp);
    let (_, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| BeamDropError::Protocol("invalid HTTP response".into()))?;
    let info: RemoteInfoResponse = serde_json::from_str(body.trim())
        .map_err(|_| BeamDropError::Protocol("target is not a BeamDrop device".into()))?;

    Ok(PeerInfo {
        device_id: info.device_id,
        device_name: info.device_name,
        platform: info.platform,
        ip: ip.to_string(),
        http_port: info.http_port,
        peer_port: info.peer_port,
        discovered_via: via.to_string(),
        last_seen: Some(Instant::now()),
    })
}
