use std::net::Ipv4Addr;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const DEFAULT_DISCOVERY_PORT: u16 = 45890;
pub const DEFAULT_HTTP_PORT: u16 = 45891;
pub const DEFAULT_PEER_PORT: u16 = 45892;
pub const DEFAULT_CHUNK_SIZE: usize = 1024 * 1024; // 1 MiB
pub const MAX_CHUNK_SIZE: usize = 16 * 1024 * 1024; // 16 MiB

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BeamDropConfig {
    pub device_id: String,
    pub device_name: String,
    pub http_port: u16,
    pub peer_port: u16,
    pub discovery_port: u16,
    pub receive_dir: PathBuf,
    pub chunk_size: usize,
    pub require_manual_approval: bool,
    pub auto_rotate_pin: bool,
    pub enable_discovery: bool,
}

impl Default for BeamDropConfig {
    fn default() -> Self {
        Self {
            device_id: Uuid::new_v4().to_string(),
            device_name: default_device_name(),
            http_port: DEFAULT_HTTP_PORT,
            peer_port: DEFAULT_PEER_PORT,
            discovery_port: DEFAULT_DISCOVERY_PORT,
            receive_dir: default_receive_dir(),
            chunk_size: DEFAULT_CHUNK_SIZE,
            require_manual_approval: false,
            auto_rotate_pin: true,
            enable_discovery: true,
        }
    }
}

pub fn default_device_name() -> String {
    for var in ["HOSTNAME", "COMPUTERNAME", "USER", "USERNAME"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                if var == "USER" || var == "USERNAME" {
                    return format!("{}-device", trimmed);
                }
                return trimmed.chars().take(48).collect();
            }
        }
    }
    if let Ok(content) = std::fs::read_to_string("/etc/hostname") {
        let trimmed = content.trim();
        if !trimmed.is_empty() {
            return trimmed.chars().take(48).collect();
        }
    }
    format!("BeamDrop-{}", &Uuid::new_v4().to_string()[..4].to_uppercase())
}

pub fn default_receive_dir() -> PathBuf {
    if let Ok(home) = std::env::var("HOME") {
        let downloads = PathBuf::from(&home).join("Downloads");
        if downloads.exists() {
            return downloads.join("BeamDrop");
        }
        return PathBuf::from(home).join("BeamDrop");
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        return PathBuf::from(profile).join("Downloads").join("BeamDrop");
    }
    PathBuf::from("./BeamDrop")
}

pub fn platform_label() -> String {
    #[cfg(target_os = "android")]
    {
        "android".to_string()
    }
    #[cfg(target_os = "windows")]
    {
        "windows".to_string()
    }
    #[cfg(target_os = "macos")]
    {
        "macos".to_string()
    }
    #[cfg(target_os = "linux")]
    {
        "linux".to_string()
    }
    #[cfg(not(any(
        target_os = "android",
        target_os = "windows",
        target_os = "macos",
        target_os = "linux"
    )))]
    {
        std::env::consts::OS.to_string()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InterfaceInfo {
    pub name: String,
    pub ip: String,
    pub netmask: String,
    pub broadcast: Option<String>,
    pub gateway_candidate: Option<String>,
    pub is_hotspot_likely: bool,
    pub label: String,
    pub score: i32,
}

/// Detect local IPv4 interfaces and rank mobile hotspot / Wi-Fi LAN interfaces first.
pub fn detect_network_interfaces() -> Vec<InterfaceInfo> {
    let Ok(addrs) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for iface in addrs {
        if iface.is_loopback() {
            continue;
        }
        let if_addrs::IfAddr::V4(v4) = iface.addr else {
            continue;
        };
        let ip = v4.ip;
        if ip.is_unspecified() || ip.is_link_local() || ip.is_multicast() {
            continue;
        }
        let mask = v4.netmask;
        let broadcast = v4
            .broadcast
            .or_else(|| compute_broadcast(ip, mask))
            .map(|b| b.to_string());
        let gateway_candidate = compute_gateway_candidate(ip, mask).map(|g| g.to_string());

        let (score, is_hotspot_likely, label) = score_interface(&iface.name, ip);
        out.push(InterfaceInfo {
            name: iface.name,
            ip: ip.to_string(),
            netmask: mask.to_string(),
            broadcast,
            gateway_candidate,
            is_hotspot_likely,
            label,
            score,
        });
    }

    out.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.ip.cmp(&b.ip)));
    out
}

fn compute_broadcast(ip: Ipv4Addr, mask: Ipv4Addr) -> Option<Ipv4Addr> {
    let mask_u = u32::from(mask);
    if mask_u == 0 || mask_u == u32::MAX {
        return None;
    }
    let bcast = u32::from(ip) | !mask_u;
    Some(Ipv4Addr::from(bcast))
}

fn compute_gateway_candidate(ip: Ipv4Addr, mask: Ipv4Addr) -> Option<Ipv4Addr> {
    let mask_u = u32::from(mask);
    let ip_u = u32::from(ip);
    if mask_u == 0 || mask_u >= 0xFFFF_FFFC {
        return None;
    }
    let network = ip_u & mask_u;
    let candidate = network + 1;
    if candidate == ip_u {
        // This device itself is likely the hotspot host (.1).
        return None;
    }
    Some(Ipv4Addr::from(candidate))
}

fn score_interface(name: &str, ip: Ipv4Addr) -> (i32, bool, String) {
    let lower = name.to_ascii_lowercase();
    let octets = ip.octets();

    // Penalize virtual/container bridges strongly.
    let virtual_names = [
        "docker", "br-", "veth", "virbr", "vmnet", "vboxnet", "tun", "tap", "wg", "tailscale",
        "zt", "wsl", "hyper-v", "loopback", "rmnet", "ccmni", "pdp",
    ];
    if virtual_names.iter().any(|p| lower.contains(p)) {
        return (-50, false, "Virtual / Tunnel".to_string());
    }

    let mut score = 0i32;
    let mut is_hotspot = false;
    let mut label = "Local Network".to_string();

    // Known mobile hotspot subnets.
    if octets[0] == 192 && octets[1] == 168 && octets[2] == 43 {
        score += 120;
        is_hotspot = true;
        label = "Android Wi-Fi Hotspot".to_string();
    } else if octets[0] == 192 && octets[1] == 168 && octets[2] == 137 {
        score += 120;
        is_hotspot = true;
        label = "Windows Mobile Hotspot".to_string();
    } else if octets[0] == 172 && octets[1] == 20 && octets[2] == 10 {
        score += 115;
        is_hotspot = true;
        label = "iOS Personal Hotspot".to_string();
    } else if octets[0] == 192 && octets[1] == 168 && octets[2] == 42 {
        score += 105;
        is_hotspot = true;
        label = "USB Tethering".to_string();
    } else if octets[0] == 192 && octets[1] == 168 {
        score += 70;
        label = "Wi-Fi / Hotspot LAN".to_string();
    } else if octets[0] == 10 {
        score += 55;
        label = "Private LAN".to_string();
    } else if octets[0] == 172 && (16..=31).contains(&octets[1]) {
        if octets[1] == 17 {
            score -= 20;
            label = "Container Bridge".to_string();
        } else {
            score += 40;
            label = "Private LAN".to_string();
        }
    }

    // Interface name hints.
    if lower.starts_with("ap")
        || lower.contains("swlan")
        || lower.contains("softap")
        || lower.contains("hotspot")
        || lower.contains("rndis")
        || lower.contains("wi-fi direct")
        || lower.contains("p2p")
    {
        score += 40;
        is_hotspot = true;
        if label == "Wi-Fi / Hotspot LAN" || label == "Local Network" {
            label = "Mobile Hotspot".to_string();
        }
    } else if lower.starts_with("wlan") || lower.starts_with("wi-fi") || lower.starts_with("wlp") || lower.starts_with("en") {
        score += 20;
    }

    // If IP ends with .1 on a private /24, often this device is hosting the hotspot.
    if octets[3] == 1 && (octets[0] == 192 && octets[1] == 168 || octets[0] == 172 && octets[1] == 20) {
        score += 15;
        is_hotspot = true;
    }

    (score, is_hotspot, label)
}
