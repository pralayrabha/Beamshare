use std::net::Ipv4Addr;

use if_addrs::{get_if_addrs, IfAddr};
use mdns_sd::{ServiceDaemon, ServiceInfo};
use shared::SERVICE_TYPE;
use tracing::{info, warn};

/// Picks the preferred non-loopback IPv4 address (prioritizing Wi-Fi / hotspot interfaces).
pub fn detect_local_ipv4() -> Option<Ipv4Addr> {
    let addrs = get_if_addrs().ok()?;
    let mut fallback = None;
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
            if [
                "rmnet", "ccmni", "pdp", "ppp", "tun", "tap", "dummy", "veth", "docker", "br-",
                "virbr",
            ]
            .iter()
            .any(|p| name.contains(p))
            {
                continue;
            }
            if name.starts_with("wlan")
                || name.starts_with("ap")
                || name.starts_with("swlan")
                || name.starts_with("softap")
                || name.starts_with("eth")
            {
                return Some(ip);
            }
            if fallback.is_none() {
                fallback = Some(ip);
            }
        }
    }
    fallback
}

/// Returns the OS platform string advertised in mDNS TXT records.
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

/// Broadcasts `_phonestream._tcp.local.` via mDNS/DNS-SD so clients discover this device automatically.
pub fn register_mdns(device_name: &str, port: u16) -> Option<ServiceDaemon> {
    let daemon = match ServiceDaemon::new() {
        Ok(d) => d,
        Err(e) => {
            warn!("Failed to start mDNS daemon: {e}");
            return None;
        }
    };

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
    let instance_name = if safe_instance.trim().is_empty() {
        fallback_name.to_string()
    } else {
        safe_instance.trim().to_string()
    };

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
    let host_name = format!("{host_label}.local.");

    let ip_str = detect_local_ipv4()
        .map(|ip| ip.to_string())
        .unwrap_or_default();

    let port_str = port.to_string();
    let platform = current_platform();
    let props = [
        ("device", instance_name.as_str()),
        ("platform", platform),
        ("port", port_str.as_str()),
        ("v", "1"),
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
            if ip_str.is_empty() {
                info = info.enable_addr_auto();
            }
            if let Err(e) = daemon.register(info) {
                warn!("Failed to register mDNS service {SERVICE_TYPE}: {e}");
            } else {
                info!("mDNS advertising {instance_name}.{SERVICE_TYPE} ({ip_str}:{port}, {platform})");
            }
        }
        Err(e) => {
            warn!("Failed to build mDNS ServiceInfo: {e}");
        }
    }

    Some(daemon)
}
