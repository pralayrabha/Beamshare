//! Beamshare reusable cross-platform wireless peer-to-peer file sharing engine.
//!
//! Organized into independent modules decoupled from any UI framework:
//! - `device_discovery` (mDNS/DNS-SD + UDP hotspot fallback + BLE status)
//! - `device_identity` (persistent ID & TLS certificate fingerprint)
//! - `connection_manager` (TCP + TLS 1.3 peer connections, approval & cancel)
//! - `pairing_manager` (receiver approval queue & CSPRNG session tokens)
//! - `file_picker` (file/folder metadata, MIME labels, safe path sanitization)
//! - `transfer_manager` (chunked resume state, progress, cancel temp cleanup)
//! - `transfer_protocol` (length-prefixed TLS JSON + binary frames)
//! - `encryption` (`rustls` + `rcgen` TLS 1.3 & fingerprint pinning)
//! - `file_verification` (streaming SHA-256 verification)
//! - `notification_manager` (unified event & notification bus)
//! - `settings` (persistent user preferences)

pub mod connection_manager;
pub mod device_discovery;
pub mod device_identity;
pub mod encryption;
pub mod file_picker;
pub mod file_verification;
pub mod notification_manager;
pub mod pairing_manager;
pub mod settings;
pub mod transfer_manager;
pub mod transfer_protocol;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

pub use connection_manager::ConnectionManager;
pub use device_discovery::{
    ble_discovery_status, detect_local_ipv4_interfaces, BleDiscoveryStatus, DeviceDiscovery,
    DiscoveredDevice,
};
pub use device_identity::DeviceIdentity;
pub use file_picker::{inspect_paths, SelectedFile};
pub use notification_manager::{BeamshareEvent, IncomingRequestNotice, NotificationManager};
pub use pairing_manager::PairingManager;
pub use settings::{default_config_dir, AppSettings, SettingsPatch, SettingsStore, ThemeMode};
pub use transfer_manager::{TransferDirection, TransferManager, TransferSnapshot, TransferState};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineStatus {
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub cert_fingerprint: String,
    pub transfer_port: u16,
    pub visibility_enabled: bool,
    pub local_ips: Vec<String>,
    pub download_dir: String,
    pub theme: ThemeMode,
    pub ble: BleDiscoveryStatus,
}

/// Top-level reusable Beamshare engine embedded inside Tauri (Windows/Linux/Android) or CLI.
pub struct BeamshareEngine {
    pub identity: Arc<DeviceIdentity>,
    pub settings: Arc<SettingsStore>,
    pub discovery: Arc<DeviceDiscovery>,
    pub pairing: Arc<PairingManager>,
    pub transfers: Arc<TransferManager>,
    pub connections: Arc<ConnectionManager>,
    pub notifier: NotificationManager,
    pub transfer_port: u16,
    shutdown: CancellationToken,
}

impl BeamshareEngine {
    /// Start the Beamshare networking engine with persisted identity and settings.
    pub async fn start(config_dir: Option<PathBuf>) -> Result<Arc<Self>, BeamshareError> {
        let cfg_dir = config_dir.unwrap_or_else(default_config_dir);
        let settings = Arc::new(SettingsStore::load_or_default(&cfg_dir));
        let cur = settings.get().await;
        let local_ips: Vec<String> = detect_local_ipv4_interfaces()
            .into_iter()
            .map(|i| i.ip.to_string())
            .collect();
        let identity = Arc::new(DeviceIdentity::load_or_create(
            &cfg_dir,
            cur.device_name.clone(),
            &local_ips,
        )?);
        Self::start_with_components(identity, settings).await
    }

    /// Start an isolated in-memory engine (useful for tests & multi-node local simulations).
    pub async fn start_in_memory(settings_val: AppSettings) -> Result<Arc<Self>, BeamshareError> {
        let local_ips: Vec<String> = detect_local_ipv4_interfaces()
            .into_iter()
            .map(|i| i.ip.to_string())
            .collect();
        let identity = Arc::new(DeviceIdentity::generate_ephemeral(
            settings_val.device_name.clone(),
            &local_ips,
        )?);
        let settings = Arc::new(SettingsStore::in_memory(settings_val));
        Self::start_with_components(identity, settings).await
    }

    async fn start_with_components(
        identity: Arc<DeviceIdentity>,
        settings: Arc<SettingsStore>,
    ) -> Result<Arc<Self>, BeamshareError> {
        let cur = settings.get().await;
        tokio::fs::create_dir_all(&cur.download_dir)
            .await
            .map_err(|e| BeamshareError::Io(format!("create download dir: {e}")))?;

        let notifier = NotificationManager::new();
        let listener = TcpListener::bind(("0.0.0.0", cur.transfer_port))
            .await
            .map_err(|e| BeamshareError::Io(format!("bind transfer port {}: {e}", cur.transfer_port)))?;
        let bound_port = listener
            .local_addr()
            .map_err(|e| BeamshareError::Io(e.to_string()))?
            .port();

        let discovery = Arc::new(DeviceDiscovery::new(
            identity.device_id.clone(),
            cur.device_name.clone(),
            identity.platform.clone(),
            identity.cert_fingerprint.clone(),
            bound_port,
            cur.discovery_port,
            cur.enable_mdns,
            cur.enable_udp_fallback,
            notifier.clone(),
        ));
        let pairing = Arc::new(PairingManager::new());
        let transfers = Arc::new(TransferManager::new(notifier.clone()));
        let connections = Arc::new(ConnectionManager::new(
            identity.clone(),
            settings.clone(),
            discovery.clone(),
            pairing.clone(),
            transfers.clone(),
            notifier.clone(),
        ));

        let shutdown = CancellationToken::new();
        discovery.clone().start(shutdown.clone()).await;
        if cur.visibility_enabled {
            discovery.set_visibility(true).await;
        }

        let conn_clone = connections.clone();
        let sd_clone = shutdown.clone();
        tokio::spawn(async move {
            let _ = conn_clone.serve(listener, sd_clone).await;
        });

        Ok(Arc::new(Self {
            identity,
            settings,
            discovery,
            pairing,
            transfers,
            connections,
            notifier,
            transfer_port: bound_port,
            shutdown,
        }))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<BeamshareEvent> {
        self.notifier.subscribe()
    }

    pub async fn status(&self) -> EngineStatus {
        let cur = self.settings.get().await;
        let ips = detect_local_ipv4_interfaces()
            .into_iter()
            .map(|i| i.ip.to_string())
            .collect();
        EngineStatus {
            device_id: self.identity.device_id.clone(),
            device_name: cur.device_name,
            platform: self.identity.platform.clone(),
            cert_fingerprint: self.identity.short_fingerprint(),
            transfer_port: self.transfer_port,
            visibility_enabled: self.discovery.is_visible().await,
            local_ips: ips,
            download_dir: cur.download_dir.display().to_string(),
            theme: cur.theme,
            ble: ble_discovery_status(),
        }
    }

    pub async fn set_visibility(&self, enabled: bool) -> Result<bool, BeamshareError> {
        self.settings
            .update(SettingsPatch {
                visibility_enabled: Some(enabled),
                ..Default::default()
            })
            .await?;
        self.discovery.set_visibility(enabled).await;
        if !enabled {
            // Immediately clear/reject any unanswered pending requests when hiding device.
            for id in self.pairing.reject_all_pending().await {
                self.notifier.emit(BeamshareEvent::IncomingRequestCleared {
                    request_id: id,
                    reason: "Device visibility turned off".into(),
                });
            }
        }
        self.notifier
            .emit(BeamshareEvent::VisibilityChanged { enabled });
        Ok(enabled)
    }

    pub async fn update_settings(&self, patch: SettingsPatch) -> Result<AppSettings, BeamshareError> {
        let vis_change = patch.visibility_enabled;
        let name_change = patch.device_name.clone();
        let next = self.settings.update(patch).await?;
        if let Some(name) = name_change {
            self.discovery.set_device_name(name).await;
        }
        if let Some(vis) = vis_change {
            self.discovery.set_visibility(vis).await;
            self.notifier
                .emit(BeamshareEvent::VisibilityChanged { enabled: vis });
        }
        Ok(next)
    }

    pub async fn list_devices(&self) -> Vec<DiscoveredDevice> {
        self.discovery.list_devices().await
    }

    pub async fn add_manual_device(&self, ip: String, port: u16, name: Option<String>) -> DiscoveredDevice {
        self.discovery.add_manual_device(ip, port, name).await
    }

    pub fn inspect_files(&self, paths: &[PathBuf]) -> Result<Vec<SelectedFile>, BeamshareError> {
        inspect_paths(paths)
    }

    pub async fn respond_to_request(&self, request_id: &str, accept: bool) -> Result<(), BeamshareError> {
        self.pairing.respond_to_request(request_id, accept).await
    }

    pub async fn list_pending_requests(&self) -> Vec<IncomingRequestNotice> {
        self.pairing.list_pending().await
    }

    pub async fn list_transfers(&self) -> Vec<TransferSnapshot> {
        self.transfers.list_transfers().await
    }

    pub async fn cancel_transfer(&self, transfer_id: &str) -> bool {
        self.connections.cancel(transfer_id).await
    }

    pub async fn shutdown(&self) {
        self.shutdown.cancel();
        self.discovery.shutdown().await;
    }
}

pub fn is_existing_path(p: &Path) -> bool {
    p.exists()
}

#[derive(Debug, thiserror::Error)]
pub enum BeamshareError {
    #[error("I/O error: {0}")]
    Io(String),
    #[error("Invalid path: {0}")]
    InvalidPath(String),
    #[error("Bad request: {0}")]
    BadRequest(String),
    #[error("Not found: {0}")]
    NotFound(String),
    #[error("Unauthorized: {0}")]
    Unauthorized(String),
    #[error("Rejected: {0}")]
    Rejected(String),
    #[error("Cancelled: {0}")]
    Cancelled(String),
    #[error("Timeout: {0}")]
    Timeout(String),
    #[error("Checksum mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("Encryption/TLS error: {0}")]
    Crypto(String),
    #[error("Protocol error: {0}")]
    Protocol(String),
}
