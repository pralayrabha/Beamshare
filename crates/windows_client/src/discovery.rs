use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread;

use mdns_sd::{ServiceDaemon, ServiceEvent};
use shared::SERVICE_TYPE;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredPhone {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub platform: String,
}

impl DiscoveredPhone {
    #[allow(dead_code)]
    pub fn addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

/// Continuously browses `_phonestream._tcp.local.` in the background via `mdns-sd`.
pub struct DiscoveryHandle {
    devices: Arc<Mutex<HashMap<String, DiscoveredPhone>>>,
    daemon: Option<ServiceDaemon>,
}

impl DiscoveryHandle {
    pub fn start() -> Self {
        let devices = Arc::new(Mutex::new(HashMap::new()));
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
                                // Prefer IPv4 addresses for reliability over local hotspots.
                                let host = info
                                    .get_addresses()
                                    .iter()
                                    .find(|a| a.is_ipv4())
                                    .or_else(|| info.get_addresses().iter().next())
                                    .map(|a| a.to_string());
                                if let Some(h) = host {
                                    if let Ok(mut g) = map.lock() {
                                        g.insert(
                                            fullname,
                                            DiscoveredPhone {
                                                name,
                                                host: h,
                                                port,
                                                platform,
                                            },
                                        );
                                    }
                                }
                            }
                            ServiceEvent::ServiceRemoved(_, fullname) => {
                                if let Ok(mut g) = map.lock() {
                                    g.remove(&fullname);
                                }
                            }
                            _ => {}
                        }
                    }
                });
            }
        }

        Self { devices, daemon }
    }

    pub fn list(&self) -> Vec<DiscoveredPhone> {
        let mut list: Vec<DiscoveredPhone> = self
            .devices
            .lock()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default();
        list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        list
    }
}

impl Drop for DiscoveryHandle {
    fn drop(&mut self) {
        if let Some(d) = self.daemon.take() {
            let _ = d.shutdown();
        }
    }
}
