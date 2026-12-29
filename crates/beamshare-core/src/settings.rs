use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use crate::BeamshareError;

pub const DEFAULT_TRANSFER_PORT: u16 = 47700;
pub const DEFAULT_DISCOVERY_PORT: u16 = 47701;
pub const DEFAULT_CHUNK_SIZE: usize = 512 * 1024; // 512 KiB (peak cache-friendly TLS/SHA-256 speed)
pub const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 60;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub device_name: String,
    pub download_dir: PathBuf,
    /// When false, device is hidden and rejects all incoming connection requests.
    pub visibility_enabled: bool,
    pub transfer_port: u16,
    pub discovery_port: u16,
    pub chunk_size: usize,
    pub request_timeout_secs: u64,
    pub theme: ThemeMode,
    pub enable_mdns: bool,
    pub enable_udp_fallback: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            device_name: default_device_name(),
            download_dir: default_download_dir(),
            // Never auto-expose or auto-accept until the user enables visibility or receiving mode.
            visibility_enabled: false,
            transfer_port: DEFAULT_TRANSFER_PORT,
            discovery_port: DEFAULT_DISCOVERY_PORT,
            chunk_size: DEFAULT_CHUNK_SIZE,
            request_timeout_secs: DEFAULT_REQUEST_TIMEOUT_SECS,
            theme: ThemeMode::System,
            enable_mdns: true,
            enable_udp_fallback: true,
        }
    }
}

pub fn default_config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Beamshare")
}

pub fn default_download_dir() -> PathBuf {
    if let Some(dl) = dirs::download_dir() {
        return dl.join("Beamshare");
    }
    if let Some(home) = dirs::home_dir() {
        return home.join("Downloads").join("Beamshare");
    }
    PathBuf::from("./Beamshare")
}

pub fn default_device_name() -> String {
    for var in ["HOSTNAME", "COMPUTERNAME", "USER", "USERNAME"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return trimmed.chars().take(40).collect();
            }
        }
    }
    if let Ok(host) = std::fs::read_to_string("/etc/hostname") {
        let trimmed = host.trim();
        if !trimmed.is_empty() {
            return trimmed.chars().take(40).collect();
        }
    }
    "Beamshare Device".to_string()
}

pub fn platform_name() -> String {
    #[cfg(target_os = "android")]
    {
        "android".to_string()
    }
    #[cfg(target_os = "windows")]
    {
        "windows".to_string()
    }
    #[cfg(target_os = "linux")]
    {
        "linux".to_string()
    }
    #[cfg(target_os = "macos")]
    {
        "macos".to_string()
    }
    #[cfg(not(any(
        target_os = "android",
        target_os = "windows",
        target_os = "linux",
        target_os = "macos"
    )))]
    {
        std::env::consts::OS.to_string()
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct SettingsPatch {
    pub device_name: Option<String>,
    pub download_dir: Option<PathBuf>,
    pub visibility_enabled: Option<bool>,
    pub theme: Option<ThemeMode>,
    pub request_timeout_secs: Option<u64>,
    pub enable_mdns: Option<bool>,
    pub enable_udp_fallback: Option<bool>,
}

/// Manages persistent Beamshare application settings on disk.
pub struct SettingsStore {
    path: Option<PathBuf>,
    current: RwLock<AppSettings>,
}

impl SettingsStore {
    pub fn load_or_default(config_dir: &Path) -> Self {
        let path = config_dir.join("settings.json");
        let mut loaded = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<AppSettings>(&raw).ok())
            .unwrap_or_default();
        // Existing installs may persist legacy 64-256 KiB or cache-thrashing 4 MiB chunk sizes;
        // normalize to the tuned 512 KiB chunk size for optimal pipelined LAN throughput.
        if loaded.chunk_size < DEFAULT_CHUNK_SIZE || loaded.chunk_size > 2 * 1024 * 1024 {
            loaded.chunk_size = DEFAULT_CHUNK_SIZE;
        }
        Self {
            path: Some(path),
            current: RwLock::new(loaded),
        }
    }

    pub fn in_memory(settings: AppSettings) -> Self {
        Self {
            path: None,
            current: RwLock::new(settings),
        }
    }

    pub async fn get(&self) -> AppSettings {
        self.current.read().await.clone()
    }

    pub async fn update(&self, patch: SettingsPatch) -> Result<AppSettings, BeamshareError> {
        let mut next = self.current.write().await;
        if let Some(name) = patch.device_name {
            let trimmed: String = name.trim().chars().take(48).collect();
            if trimmed.is_empty() {
                return Err(BeamshareError::BadRequest("Device name cannot be empty".into()));
            }
            next.device_name = trimmed;
        }
        if let Some(dir) = patch.download_dir {
            tokio::fs::create_dir_all(&dir)
                .await
                .map_err(|e| BeamshareError::Io(format!("create download dir {:?}: {}", dir, e)))?;
            next.download_dir = dir;
        }
        if let Some(vis) = patch.visibility_enabled {
            next.visibility_enabled = vis;
        }
        if let Some(theme) = patch.theme {
            next.theme = theme;
        }
        if let Some(t) = patch.request_timeout_secs {
            next.request_timeout_secs = t.clamp(15, 300);
        }
        if let Some(v) = patch.enable_mdns {
            next.enable_mdns = v;
        }
        if let Some(v) = patch.enable_udp_fallback {
            next.enable_udp_fallback = v;
        }

        let snapshot = next.clone();
        drop(next);
        self.persist(&snapshot).await?;
        Ok(snapshot)
    }

    async fn persist(&self, settings: &AppSettings) -> Result<(), BeamshareError> {
        let Some(ref path) = self.path else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| BeamshareError::Io(e.to_string()))?;
        }
        let json = serde_json::to_vec_pretty(settings)
            .map_err(|e| BeamshareError::Io(e.to_string()))?;
        let tmp = path.with_extension("json.tmp");
        tokio::fs::write(&tmp, &json)
            .await
            .map_err(|e| BeamshareError::Io(e.to_string()))?;
        tokio::fs::rename(&tmp, path)
            .await
            .map_err(|e| BeamshareError::Io(e.to_string()))?;
        Ok(())
    }
}
