use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use android_server::mdns::{
    bind_discovery_udp_socket, detect_broadcast_addrs, detect_local_ipv4_addrs, UdpDiscoveryPacket,
};
use mdns_sd::{ServiceDaemon, ServiceEvent};
use shared::{DISCOVERY_UDP_PORT, SERVICE_TYPE};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredPhone {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub platform: String,
    pub tls: bool,
    pub tls_fp: String,
}

impl DiscoveredPhone {
    #[allow(dead_code)]
    pub fn addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

#[derive(Debug, Clone)]
struct EntryMeta {
    phone: DiscoveredPhone,
    last_seen: Instant,
    from_udp: bool,
}

const UDP_ENTRY_TTL: Duration = Duration::from_secs(12);

/// Continuously discovers X-Share devices via both `_xshare._tcp.local.` mDNS-SD
/// and UDP LAN/hotspot broadcast beacons (`DISCOVERY_UDP_PORT`).
pub struct DiscoveryHandle {
    devices: Arc<Mutex<HashMap<String, EntryMeta>>>,
    daemon: Option<ServiceDaemon>,
    stop_udp: Arc<AtomicBool>,
    udp_thread: Option<JoinHandle<()>>,
}

impl DiscoveryHandle {
    pub fn start() -> Self {
        let devices: Arc<Mutex<HashMap<String, EntryMeta>>> = Arc::new(Mutex::new(HashMap::new()));
        let daemon = ServiceDaemon::new().ok();

        if let Some(ref d) = daemon {
            if let Ok(rx) = d.browse(SERVICE_TYPE) {
                let map = devices.clone();
                thread::spawn(move || {
                    while let Ok(event) = rx.recv() {
                        match event {
                            ServiceEvent::ServiceResolved(info) => {
                                let fullname = info.get_fullname().to_string();
                                let port = info.get_port();
                                let name = info
                                    .get_property_val_str("device")
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_string)
                                    .unwrap_or_else(|| {
                                        fullname
                                            .split('.')
                                            .next()
                                            .unwrap_or("Remote Device")
                                            .to_string()
                                    });
                                let platform = info
                                    .get_property_val_str("platform")
                                    .map(|s| s.to_ascii_lowercase())
                                    .unwrap_or_default();
                                let tls = info
                                    .get_property_val_str("tls")
                                    .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
                                    .unwrap_or(false);
                                let tls_fp = info
                                    .get_property_val_str("tls_fp")
                                    .map(|s| s.trim().to_ascii_lowercase())
                                    .unwrap_or_default();
                                // Prefer IPv4 addresses for reliability over local hotspots.
                                let host = info
                                    .get_addresses()
                                    .iter()
                                    .find(|a| a.is_ipv4())
                                    .or_else(|| info.get_addresses().iter().next())
                                    .map(|a| a.to_string());
                                if let Some(h) = host {
                                    let key = format!("{h}:{port}");
                                    if let Ok(mut g) = map.lock() {
                                        g.insert(
                                            key,
                                            EntryMeta {
                                                phone: DiscoveredPhone {
                                                    name,
                                                    host: h,
                                                    port,
                                                    platform,
                                                    tls: tls || !tls_fp.is_empty(),
                                                    tls_fp,
                                                },
                                                last_seen: Instant::now(),
                                                from_udp: false,
                                            },
                                        );
                                    }
                                }
                            }
                            ServiceEvent::ServiceRemoved(_, fullname) => {
                                let short = fullname.split('.').next().unwrap_or("");
                                if let Ok(mut g) = map.lock() {
                                    g.retain(|_, v| v.from_udp || v.phone.name != short);
                                }
                            }
                            _ => {}
                        }
                    }
                });
            }
        }

        let stop_udp = Arc::new(AtomicBool::new(false));
        let udp_thread = {
            let map = devices.clone();
            let stop_flag = stop_udp.clone();
            thread::Builder::new()
                .name("xshare-udp-discover".into())
                .spawn(move || {
                    let Ok((sock, _)) = bind_discovery_udp_socket(false) else {
                        return;
                    };
                    let probe_bytes = serde_json::to_vec(&UdpDiscoveryPacket {
                        app: "xshare".into(),
                        kind: "probe".into(),
                        name: String::new(),
                        platform: String::new(),
                        port: 0,
                        ip: String::new(),
                        tls: false,
                        tls_fp: String::new(),
                    })
                    .unwrap_or_default();
                    let mut buf = [0u8; 1024];
                    let mut last_probe = Instant::now() - Duration::from_secs(10);

                    while !stop_flag.load(Ordering::Relaxed) {
                        if last_probe.elapsed() >= Duration::from_millis(1500) {
                            if !probe_bytes.is_empty() {
                                for bcast in detect_broadcast_addrs() {
                                    let dest = SocketAddr::V4(SocketAddrV4::new(bcast, DISCOVERY_UDP_PORT));
                                    let _ = sock.send_to(&probe_bytes, dest);
                                }
                            }
                            // Expire stale UDP beacons so stopped devices vanish promptly.
                            if let Ok(mut g) = map.lock() {
                                g.retain(|_, v| !v.from_udp || v.last_seen.elapsed() < UDP_ENTRY_TTL);
                            }
                            last_probe = Instant::now();
                        }

                        match sock.recv_from(&mut buf) {
                            Ok((n, src)) if n > 0 => {
                                if let Ok(pkt) = serde_json::from_slice::<UdpDiscoveryPacket>(&buf[..n]) {
                                    if pkt.app == "xshare" && pkt.kind == "beacon" && pkt.port > 0 {
                                        let host = match src.ip() {
                                            IpAddr::V4(v4) if !v4.is_unspecified() && !v4.is_loopback() => {
                                                v4.to_string()
                                            }
                                            _ => pkt.ip.clone(),
                                        };
                                        if host.is_empty() {
                                            continue;
                                        }
                                        let name = if pkt.name.trim().is_empty() {
                                            "Remote Device".to_string()
                                        } else {
                                            pkt.name.trim().to_string()
                                        };
                                        let platform = pkt.platform.to_ascii_lowercase();
                                        let tls_fp = pkt.tls_fp.trim().to_ascii_lowercase();
                                        let key = format!("{host}:{}", pkt.port);
                                        if let Ok(mut g) = map.lock() {
                                            g.insert(
                                                key,
                                                EntryMeta {
                                                    phone: DiscoveredPhone {
                                                        name,
                                                        host,
                                                        port: pkt.port,
                                                        platform,
                                                        tls: pkt.tls || !tls_fp.is_empty(),
                                                        tls_fp,
                                                    },
                                                    last_seen: Instant::now(),
                                                    from_udp: true,
                                                },
                                            );
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                })
                .ok()
        };

        Self {
            devices,
            daemon,
            stop_udp,
            udp_thread,
        }
    }

    pub fn list(&self) -> Vec<DiscoveredPhone> {
        let own_ips: Vec<String> = detect_local_ipv4_addrs()
            .into_iter()
            .map(|ip| ip.to_string())
            .collect();
        let mut list: Vec<DiscoveredPhone> = self
            .devices
            .lock()
            .map(|mut g| {
                g.retain(|_, v| !v.from_udp || v.last_seen.elapsed() < UDP_ENTRY_TTL);
                g.values()
                    .filter(|v| !own_ips.contains(&v.phone.host))
                    .map(|v| v.phone.clone())
                    .collect()
            })
            .unwrap_or_default();
        list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        list
    }
}

impl Drop for DiscoveryHandle {
    fn drop(&mut self) {
        self.stop_udp.store(true, Ordering::Relaxed);
        if let Some(d) = self.daemon.take() {
            let _ = d.shutdown();
        }
        if let Some(handle) = self.udp_thread.take() {
            let _ = handle.join();
        }
    }
}
