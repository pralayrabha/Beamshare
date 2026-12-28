//! Core offline hotspot file transfer engine for BeamDrop.
//!
//! Provides local hotspot interface detection, UDP broadcast & gateway peer
//! discovery, one-time 6-digit PIN + QR pairing, chunked multi-file/folder
//! transfer with persistent resume bitmaps and SHA-256 verification, an
//! embedded zero-install HTTP + SSE web UI, and an end-to-end encrypted
//! X25519 + HKDF-SHA256 + ChaCha20-Poly1305 native peer protocol.

pub mod config;
pub mod crypto;
pub mod discovery;
pub mod path_safe;
pub mod peer_protocol;
pub mod qr;
pub mod server;
pub mod transfer;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tracing::{info, warn};

pub use config::{
    detect_network_interfaces, default_receive_dir, BeamDropConfig, InterfaceInfo,
    DEFAULT_CHUNK_SIZE, DEFAULT_DISCOVERY_PORT, DEFAULT_HTTP_PORT, DEFAULT_PEER_PORT,
};
pub use crypto::{PairingManager, PairingStatus, PairedSession};
pub use discovery::{DiscoveryService, PeerInfo};
pub use peer_protocol::{send_encrypted_to_peer, PeerSendOptions, PeerSendProgress, PeerSendResult};
pub use server::AppState;
pub use transfer::{
    FileTransferState, SharedItem, TransferEvent, TransferManager, TransferPurpose, TransferRecord,
    TransferStatus,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeStatus {
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub version: String,
    pub http_port: u16,
    pub peer_port: u16,
    pub discovery_port: u16,
    pub receive_dir: String,
    pub primary_ip: Option<String>,
    pub connect_url: String,
    pub pair_url: String,
    pub pin: String,
    pub host_token: String,
    pub require_manual_approval: bool,
    pub auto_rotate_pin: bool,
    pub has_wifi_or_hotspot: bool,
    pub has_hotspot_active: bool,
    pub interfaces: Vec<InterfaceInfo>,
    pub paired_device_count: usize,
}

/// Running BeamDrop server handle (HTTP web UI + UDP discovery + encrypted TCP peer listener).
pub struct RunningNode {
    pub state: Arc<AppState>,
    pub http_addr: SocketAddr,
    pub peer_addr: SocketAddr,
    shutdown_tx: broadcast::Sender<()>,
    tasks: Vec<JoinHandle<()>>,
}

impl RunningNode {
    /// Start the HTTP web server, UDP/gateway discovery service, and encrypted peer TCP listener.
    pub async fn start(config: BeamDropConfig) -> Result<Self, BeamDropError> {
        tokio::fs::create_dir_all(&config.receive_dir)
            .await
            .map_err(|e| BeamDropError::Io(format!("create receive dir {:?}: {}", config.receive_dir, e)))?;

        let (shutdown_tx, _) = broadcast::channel(8);
        let pairing = Arc::new(PairingManager::new(config.auto_rotate_pin));
        let transfers = Arc::new(TransferManager::new(
            config.receive_dir.clone(),
            config.chunk_size,
            config.require_manual_approval,
        ));
        let discovery = Arc::new(DiscoveryService::new(
            config.device_id.clone(),
            config.device_name.clone(),
            config.http_port,
            config.peer_port,
            config.discovery_port,
        ));

        let http_listener = tokio::net::TcpListener::bind(("0.0.0.0", config.http_port))
            .await
            .map_err(|e| BeamDropError::Io(format!("bind HTTP port {}: {}", config.http_port, e)))?;
        let http_addr = http_listener
            .local_addr()
            .map_err(|e| BeamDropError::Io(e.to_string()))?;

        let peer_listener = tokio::net::TcpListener::bind(("0.0.0.0", config.peer_port))
            .await
            .map_err(|e| BeamDropError::Io(format!("bind peer port {}: {}", config.peer_port, e)))?;
        let peer_addr = peer_listener
            .local_addr()
            .map_err(|e| BeamDropError::Io(e.to_string()))?;

        // Ensure discovery advertises the actual bound ports (important when port=0 in tests).
        discovery.update_ports(http_addr.port(), peer_addr.port()).await;

        let state = Arc::new(AppState::new(
            config.clone(),
            http_addr.port(),
            peer_addr.port(),
            pairing.clone(),
            transfers.clone(),
            discovery.clone(),
            shutdown_tx.clone(),
        ));

        let mut tasks = Vec::new();

        // 1. Encrypted native TCP peer server (X25519 + HKDF-SHA256 + ChaCha20-Poly1305)
        {
            let p_pairing = pairing.clone();
            let p_transfers = transfers.clone();
            let d_id = config.device_id.clone();
            let d_name = config.device_name.clone();
            let mut rx = shutdown_tx.subscribe();
            tasks.push(tokio::spawn(async move {
                if let Err(err) = peer_protocol::serve_encrypted_peers(
                    peer_listener,
                    d_id,
                    d_name,
                    p_pairing,
                    p_transfers,
                    &mut rx,
                )
                .await
                {
                    warn!("encrypted peer listener exited with error: {}", err);
                }
            }));
        }

        // 2. UDP broadcast + hotspot gateway discovery service
        if config.enable_discovery {
            let d_service = discovery.clone();
            let d_transfers = transfers.clone();
            let mut rx = shutdown_tx.subscribe();
            tasks.push(tokio::spawn(async move {
                d_service.run(d_transfers, &mut rx).await;
            }));
        }

        // 3. HTTP + SSE web UI server
        {
            let app = server::build_router(state.clone());
            let mut rx = shutdown_tx.subscribe();
            tasks.push(tokio::spawn(async move {
                let serve = axum::serve(
                    http_listener,
                    app.into_make_service_with_connect_info::<SocketAddr>(),
                )
                .with_graceful_shutdown(async move {
                    let _ = rx.recv().await;
                });
                if let Err(err) = serve.await {
                    warn!("HTTP server exited with error: {}", err);
                }
            }));
        }

        info!(
            "BeamDrop started: HTTP http://0.0.0.0:{} | Encrypted Peer TCP 0.0.0.0:{} | Receive dir: {}",
            http_addr.port(),
            peer_addr.port(),
            config.receive_dir.display()
        );

        Ok(Self {
            state,
            http_addr,
            peer_addr,
            shutdown_tx,
            tasks,
        })
    }

    pub async fn status(&self) -> NodeStatus {
        self.state.node_status().await
    }

    pub fn subscribe_shutdown(&self) -> broadcast::Receiver<()> {
        self.shutdown_tx.subscribe()
    }

    pub fn trigger_shutdown(&self) {
        let _ = self.shutdown_tx.send(());
    }

    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(());
        for task in self.tasks {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(3), task).await;
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum BeamDropError {
    #[error("I/O error: {0}")]
    Io(String),
    #[error("Invalid path: {0}")]
    InvalidPath(String),
    #[error("Authentication failed: {0}")]
    Auth(String),
    #[error("Rate limited: retry in {0}s")]
    RateLimited(u64),
    #[error("Checksum mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("Not found: {0}")]
    NotFound(String),
    #[error("Bad request: {0}")]
    BadRequest(String),
    #[error("Transfer rejected or cancelled: {0}")]
    Cancelled(String),
    #[error("Protocol error: {0}")]
    Protocol(String),
    #[error("Crypto error: {0}")]
    Crypto(String),
}

pub fn share_local_path(path: PathBuf) -> PathBuf {
    path
}
